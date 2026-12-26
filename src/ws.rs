//! WebSocket frames (RFC 6455). Uploads are handed on in small pieces, so a big frame never sits in memory,
//! and a quiet socket holds no buffers.

use std::collections::VecDeque;
use std::io;
use std::sync::atomic::{AtomicBool, Ordering::Relaxed};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use tokio::io::{AsyncWriteExt, Interest};
use tokio::net::tcp::{OwnedReadHalf, OwnedWriteHalf};
use tokio::sync::Notify;
use tokio::time::timeout;

const CHUNK: usize = 64 * 1024;
/// Longest text message. The page's are all short.
const MAX_TEXT: usize = 8 * 1024;
const PING_EVERY: Duration = Duration::from_secs(25);
/// Longer than two pings, so a socket that is still silent is dead.
const DEAD_AFTER: Duration = Duration::from_secs(60);
/// A page nobody touches is let go, because the host can only sleep without open sockets.
const IDLE_AFTER: Duration = Duration::from_secs(30 * 60);

const TEXT: u8 = 1;
const BINARY: u8 = 2;
const CLOSE: u8 = 8;
const PING: u8 = 9;
const PONG: u8 = 10;

pub enum Incoming<'a> {
    Text(String),
    /// The next bytes of a binary message.
    Bytes(&'a [u8]),
}

pub enum Failure {
    /// Closed, lost or silent during a conversion.
    Gone,
    Idle,
    /// The other side broke the rules: the close code to tell it.
    Broken(u16),
}

impl From<io::Error> for Failure {
    fn from(_: io::Error) -> Self {
        Failure::Gone
    }
}

pub struct Reader {
    socket: OwnedReadHalf,
    outbox: Arc<Outbox>,
    buffer: Vec<u8>,
    /// Bytes of `buffer` already used.
    used: usize,
    /// Payload still to come in the current data frame.
    left: u64,
    last_frame: bool,
    mask: [u8; 4],
    /// The kind of the message being read, or 0 between messages.
    message: u8,
    text: Vec<u8>,
    heard: Instant,
}

impl Reader {
    pub fn new(socket: OwnedReadHalf, buffer: Vec<u8>, outbox: Arc<Outbox>) -> Self {
        Self {
            socket,
            outbox,
            buffer,
            used: 0,
            left: 0,
            last_frame: true,
            mask: [0; 4],
            message: 0,
            text: Vec::new(),
            heard: Instant::now(),
        }
    }

    /// Safe to cancel: everything read so far stays in the reader.
    pub async fn next(&mut self) -> Result<Incoming<'_>, Failure> {
        loop {
            if self.left == 0 {
                if self.last_frame && std::mem::take(&mut self.message) == TEXT {
                    let text = String::from_utf8(std::mem::take(&mut self.text));
                    return text.map(Incoming::Text).map_err(|_| Failure::Broken(1007));
                }
                while !self.read_head()? {
                    self.fill().await?;
                }
                continue;
            }
            if self.used == self.buffer.len() {
                self.fill().await?;
            }
            let from = self.used;
            let size = (self.buffer.len() - from).min(usize::try_from(self.left).unwrap_or(usize::MAX));
            self.used += size;
            self.left -= size as u64;
            let part = &mut self.buffer[from..from + size];
            unmask(part, self.mask);
            self.mask.rotate_left(size % 4);
            if self.message == BINARY {
                return Ok(Incoming::Bytes(&self.buffer[from..from + size]));
            }
            if self.text.len() + size > MAX_TEXT {
                return Err(Failure::Broken(1009));
            }
            self.text.extend_from_slice(part);
        }
    }

    /// Reads the head of the next data frame, answering control frames before it. False if more bytes are needed.
    fn read_head(&mut self) -> Result<bool, Failure> {
        const RULES: Failure = Failure::Broken(1002);
        loop {
            let bytes = &self.buffer[self.used..];
            let &[first, second, ..] = bytes else { return Ok(false) };
            let (last, code, short) = (first & 0x80 != 0, first & 0x0f, second & 0x7f);
            if first & 0x70 != 0 || second & 0x80 == 0 {
                return Err(RULES);
            }
            let wide = match short {
                126 => 2,
                127 => 8,
                _ => 0,
            };
            let Some(head) = bytes.get(..2 + wide + 4) else { return Ok(false) };
            let long = head[2..2 + wide].iter().fold(0, |n, &b| n << 8 | b as u64);
            let length = if wide == 0 { short as u64 } else { long };
            let mask: [u8; 4] = head[2 + wide..].try_into().expect("four bytes");
            let start = self.used + head.len();

            if code < CLOSE {
                match (code, self.message) {
                    (TEXT | BINARY, 0) => self.message = code,
                    (0, 1..) => {}
                    _ => return Err(RULES),
                }
                (self.used, self.left, self.mask, self.last_frame) = (start, length, mask, last);
                return Ok(true);
            }
            if !last || wide != 0 {
                return Err(RULES);
            }
            let end = start + length as usize;
            if self.buffer.len() < end {
                return Ok(false);
            }
            self.used = end;
            match code {
                CLOSE => return Err(Failure::Broken(1000)),
                PING => {
                    let mut body = self.buffer[start..end].to_vec();
                    unmask(&mut body, mask);
                    self.outbox.push(Kind::Pong, body);
                }
                PONG => {}
                _ => return Err(RULES),
            }
        }
    }

    async fn fill(&mut self) -> Result<(), Failure> {
        self.buffer.drain(..std::mem::take(&mut self.used));
        loop {
            self.buffer.reserve(CHUNK);
            match self.socket.try_read_buf(&mut self.buffer) {
                Ok(0) => return Err(Failure::Gone),
                Ok(_) => {
                    self.heard = Instant::now();
                    return Ok(());
                }
                Err(e) if e.kind() != io::ErrorKind::WouldBlock => return Err(Failure::Gone),
                Err(_) => {}
            }
            self.buffer.shrink_to_fit();
            let (limit, failure) =
                if self.outbox.is_busy() { (DEAD_AFTER, Failure::Gone) } else { (IDLE_AFTER, Failure::Idle) };
            let rest = limit.saturating_sub(self.heard.elapsed());
            if rest.is_zero() {
                return Err(failure);
            }
            // after the wait, look again: the work may have ended meanwhile
            if let Ok(ready) = timeout(rest, self.socket.ready(Interest::READABLE)).await {
                ready?;
            }
        }
    }
}

fn unmask(bytes: &mut [u8], mask: [u8; 4]) {
    let wide = u32::from_ne_bytes(mask);
    let (words, rest) = bytes.as_chunks_mut();
    for word in words {
        *word = (u32::from_ne_bytes(*word) ^ wide).to_ne_bytes();
    }
    for (byte, key) in rest.iter_mut().zip(mask) {
        *byte ^= key;
    }
}

#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Kind {
    /// Text that has to arrive.
    Text,
    /// Bytes that have to arrive.
    Binary,
    /// Of these, only the newest is worth sending.
    Got,
    Waiting,
    Progress,
    Reading,
    Played,
    Harmony,
    /// Left out while the connection is behind.
    Picture,
    /// A graph and its sound. A newer pair replaces them.
    Graph,
    Sound,
    Pong,
}

impl Kind {
    fn code(self) -> u8 {
        match self {
            Kind::Binary | Kind::Picture | Kind::Graph | Kind::Sound => BINARY,
            Kind::Pong => PONG,
            _ => TEXT,
        }
    }

    fn only_newest(self) -> bool {
        !matches!(self, Kind::Text | Kind::Binary | Kind::Picture)
    }

    fn about_work(self) -> bool {
        use Kind::*;
        matches!(self, Waiting | Progress | Reading | Played | Harmony | Picture)
    }
}

/// No pictures are added while this many bytes are waiting.
const BEHIND: usize = 1 << 20;
const TOO_MANY: usize = 1000;

/// Messages waiting to be sent.
#[derive(Default)]
pub struct Outbox {
    state: Mutex<Queued>,
    ready: Notify,
    /// A conversion is queued or running.
    busy: AtomicBool,
}

#[derive(Default)]
struct Queued {
    messages: VecDeque<(Kind, Vec<u8>)>,
    bytes: usize,
    close: Option<(u16, &'static str)>,
}

impl Outbox {
    pub fn push(&self, kind: Kind, body: impl Into<Vec<u8>>) {
        let body = body.into();
        let mut state = self.state.lock().unwrap();
        if state.close.is_some() || kind == Kind::Picture && state.bytes > BEHIND {
            return;
        }
        if kind.only_newest() {
            state.remove(|k| k == kind);
        }
        state.bytes += body.len();
        state.messages.push_back((kind, body));
        if state.messages.len() > TOO_MANY {
            state.close = Some((1008, "Too many messages"));
        }
        drop(state);
        self.ready.notify_one();
    }

    /// Forgets unsent news of work that has ended.
    pub fn forget_work(&self) {
        self.state.lock().unwrap().remove(Kind::about_work);
    }

    /// Pings go out only while busy, so that the host can sleep when nothing happens.
    pub fn set_busy(&self, busy: bool) {
        self.busy.store(busy, Relaxed);
        self.ready.notify_one();
    }

    fn is_busy(&self) -> bool {
        self.busy.load(Relaxed)
    }

    /// Sends what is queued, then closes.
    pub fn close(&self, code: u16, reason: &'static str) {
        self.state.lock().unwrap().close.get_or_insert((code, reason));
        self.ready.notify_one();
    }

    fn pop(&self) -> Next {
        let mut state = self.state.lock().unwrap();
        match state.messages.pop_front() {
            Some((kind, body)) => {
                state.bytes -= body.len();
                Next::Send(kind.code(), body)
            }
            None => {
                state.messages.shrink_to(4);
                state.close.map_or(Next::Wait, |(code, reason)| Next::Close(code, reason))
            }
        }
    }
}

impl Queued {
    fn remove(&mut self, which: impl Fn(Kind) -> bool) {
        self.messages.retain(|(kind, _)| !which(*kind));
        self.bytes = self.messages.iter().map(|(_, body)| body.len()).sum();
    }
}

enum Next {
    Send(u8, Vec<u8>),
    Close(u16, &'static str),
    Wait,
}

/// Sends the outbox until it is closed or the connection stops taking data.
pub async fn send_all(mut socket: OwnedWriteHalf, outbox: Arc<Outbox>) {
    loop {
        let sent = match outbox.pop() {
            Next::Send(code, body) => write_frame(&mut socket, code, &body).await,
            Next::Close(code, reason) => {
                let body = [&code.to_be_bytes(), reason.as_bytes()].concat();
                let _ = write_frame(&mut socket, CLOSE, &body).await;
                let _ = socket.shutdown().await;
                return;
            }
            Next::Wait if outbox.is_busy() => match timeout(PING_EVERY, outbox.ready.notified()).await {
                Ok(()) => Ok(()),
                Err(_) => write_frame(&mut socket, PING, b"").await,
            },
            Next::Wait => {
                outbox.ready.notified().await;
                Ok(())
            }
        };
        if sent.is_err() {
            return;
        }
    }
}

async fn write_frame(socket: &mut OwnedWriteHalf, code: u8, body: &[u8]) -> io::Result<()> {
    // small messages go out in one packet
    let (first, mut rest) = body.split_at(body.len().min(1400));
    let mut head = Vec::with_capacity(10 + first.len());
    head.push(0x80 | code);
    match body.len() {
        n @ ..126 => head.push(n as u8),
        n @ 126..=0xffff => {
            head.push(126);
            head.extend((n as u16).to_be_bytes());
        }
        n => {
            head.push(127);
            head.extend((n as u64).to_be_bytes());
        }
    }
    head.extend_from_slice(first);
    timeout(DEAD_AFTER, socket.write_all(&head)).await??;
    while !rest.is_empty() {
        let sent = timeout(DEAD_AFTER, socket.write(rest)).await??;
        rest = &rest[sent..];
    }
    Ok(())
}
