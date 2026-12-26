//! Just enough HTTP/1.1 for a few embedded files and the WebSocket handshake.

use std::io::{self, ErrorKind};
use std::net::IpAddr;
use std::sync::Arc;
use std::time::Duration;

use base64::prelude::{BASE64_STANDARD, Engine};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;
use tokio::time::timeout;

use crate::app::App;
use crate::limits::same_visitor;
use crate::session;

struct Asset {
    path: &'static str,
    kind: &'static str,
    etag: &'static str,
    plain: &'static [u8],
    brotli: &'static [u8],
}

include!(concat!(env!("OUT_DIR"), "/assets.rs"));

const MAX_HEAD: usize = 16 * 1024;
const MAX_SOCKETS_PER_IP: u32 = 50;
const IDLE: Duration = Duration::from_secs(90);
const SLOWEST: Duration = Duration::from_secs(60);

const SAFETY: &str = "X-Content-Type-Options: nosniff\r\n\
    Referrer-Policy: no-referrer\r\n\
    Content-Security-Policy: default-src 'none'; script-src 'self'; style-src 'self'; connect-src 'self'; \
    img-src 'self' data: blob:; media-src 'self' blob:; font-src 'self'; base-uri 'none'; form-action 'none'; \
    frame-src https://www.youtube-nocookie.com; frame-ancestors 'none'\r\n";

/// The parts of a request that matter here.
#[derive(Default)]
struct Request {
    /// Bytes of the head, including the blank line.
    length: usize,
    get: bool,
    head: bool,
    path: String,
    has_body: bool,
    close: bool,
    brotli: bool,
    host: String,
    origin: String,
    etags: String,
    websocket: bool,
    key: String,
    real_ip: Option<IpAddr>,
    forwarded_for: Option<IpAddr>,
}

struct Answer {
    status: &'static str,
    headers: String,
    body: &'static [u8],
}

impl Answer {
    fn text(status: &'static str, body: &'static str) -> Self {
        Self { status, headers: "Content-Type: text/plain\r\nCache-Control: no-store\r\n".into(), body: body.as_bytes() }
    }
}

pub async fn serve(mut stream: TcpStream, peer: IpAddr, app: Arc<App>) {
    let _ = stream.set_nodelay(true);
    let mut buffer = Vec::new();
    let mut stopping = app.stopping.clone();
    loop {
        let request = tokio::select! {
            r = timeout(IDLE, read_request(&mut stream, &mut buffer)) => r,
            _ = stopping.wait_for(|stop| *stop) => return,
        };
        let request = match request {
            Ok(Ok(Some(request))) => request,
            Ok(Err(e)) if e.kind() == ErrorKind::InvalidData => {
                let _ = send(&mut stream, Answer::text("400 Bad Request", "Bad request"), false, true).await;
                return;
            }
            _ => return,
        };
        buffer.drain(..request.length);

        let answer = if request.path == "/ws" {
            match upgrade(&request) {
                Ok(accept) => {
                    let ip = same_visitor(visitor(&request, peer, app.config.trust_proxy));
                    let Some(_socket) = app.visitors.take(ip, MAX_SOCKETS_PER_IP, |v| &mut v.sockets) else {
                        let _ = send(&mut stream, Answer::text("429 Too Many Requests", "Too many tabs"), false, true).await;
                        return;
                    };
                    let head = format!(
                        "HTTP/1.1 101 Switching Protocols\r\nUpgrade: websocket\r\nConnection: Upgrade\r\nSec-WebSocket-Accept: {accept}\r\n\r\n"
                    );
                    if stream.write_all(head.as_bytes()).await.is_ok() {
                        // boxed so that plain requests do not carry the size of a session
                        Box::pin(session::run(stream, buffer, ip, app)).await;
                    }
                    return;
                }
                Err(answer) => answer,
            }
        } else {
            route(&request)
        };
        // a body would be taken for the next request
        let close = request.close || request.has_body;
        if send(&mut stream, answer, request.head, close).await.is_err() || close {
            return;
        }
    }
}

async fn read_request(stream: &mut TcpStream, buffer: &mut Vec<u8>) -> io::Result<Option<Request>> {
    loop {
        if let Some(request) = parse(buffer)? {
            return Ok(Some(request));
        }
        if buffer.len() > MAX_HEAD {
            return Err(ErrorKind::InvalidData.into());
        }
        stream.readable().await?;
        buffer.reserve(2048);
        if stream.read_buf(buffer).await? == 0 {
            return Ok(None);
        }
    }
}

fn parse(bytes: &[u8]) -> io::Result<Option<Request>> {
    let mut headers = [httparse::EMPTY_HEADER; 64];
    let mut parsed = httparse::Request::new(&mut headers);
    let status = parsed.parse(bytes).map_err(|_| ErrorKind::InvalidData)?;
    let httparse::Status::Complete(length) = status else { return Ok(None) };

    let mut r = Request { length, close: parsed.version == Some(0), ..Default::default() };
    r.get = parsed.method == Some("GET");
    r.head = parsed.method == Some("HEAD");
    r.path = parsed.path.unwrap_or("").split('?').next().unwrap_or("").into();
    for header in parsed.headers.iter() {
        let Ok(value) = str::from_utf8(header.value) else { continue };
        let has = |word: &str| value.split(',').any(|part| part.split(';').next().unwrap_or("").trim().eq_ignore_ascii_case(word));
        match header.name.to_ascii_lowercase().as_str() {
            "content-length" => r.has_body |= value.trim() != "0",
            "transfer-encoding" => r.has_body = true,
            "connection" => r.close |= has("close"),
            "accept-encoding" => r.brotli = has("br"),
            "host" => r.host = value.into(),
            "origin" => r.origin = value.into(),
            "if-none-match" => r.etags = value.into(),
            "upgrade" => r.websocket = has("websocket"),
            "sec-websocket-key" => r.key = value.into(),
            "x-real-ip" => r.real_ip = value.trim().parse().ok(),
            // the last hop is the one our own proxy saw
            "x-forwarded-for" => r.forwarded_for = value.rsplit(',').next().and_then(|ip| ip.trim().parse().ok()),
            _ => {}
        }
    }
    Ok(Some(r))
}

fn route(request: &Request) -> Answer {
    if !request.get && !request.head {
        return Answer::text("405 Method Not Allowed", "Method not allowed");
    }
    if request.path == "/health" {
        return Answer::text("200 OK", "ok");
    }
    let path = request.path.trim_start_matches('/');
    // an old page may ask for its own build: give it today's file, but do not let that be cached for good
    let (build, name) = match path.strip_prefix("v/").and_then(|rest| rest.split_once('/')) {
        Some((build, name)) => (Some(build), name),
        None => (None, if path.is_empty() { "index.html" } else { path }),
    };
    let Some(asset) = ASSETS.iter().find(|a| a.path == name) else {
        return Answer::text("404 Not Found", "Not found");
    };
    let cache = if build == Some(BUILD) { "public, max-age=31536000, immutable" } else { "no-cache" };
    let mut headers = format!("Cache-Control: {cache}\r\nETag: {}\r\nVary: Accept-Encoding\r\n{SAFETY}", asset.etag);
    if request.etags.contains(asset.etag) {
        return Answer { status: "304 Not Modified", headers, body: b"" };
    }
    headers += &format!("Content-Type: {}\r\n", asset.kind);
    if request.brotli {
        headers += "Content-Encoding: br\r\n";
    }
    Answer { status: "200 OK", headers, body: if request.brotli { asset.brotli } else { asset.plain } }
}

async fn send(stream: &mut TcpStream, answer: Answer, head_only: bool, close: bool) -> io::Result<()> {
    let Answer { status, headers, body } = answer;
    let connection = if close { "Connection: close\r\n" } else { "" };
    // a 304 has no body, and must not claim that the file is empty
    let length = if status.starts_with("304") { String::new() } else { format!("Content-Length: {}\r\n", body.len()) };
    let mut bytes = format!("HTTP/1.1 {status}\r\n{headers}{connection}{length}\r\n").into_bytes();
    if !head_only {
        bytes.extend_from_slice(body);
    }
    timeout(SLOWEST, stream.write_all(&bytes)).await?
}

/// Checks a WebSocket handshake and gives the key to answer with.
fn upgrade(request: &Request) -> Result<String, Answer> {
    if !request.get || !request.websocket || request.key.len() != 24 {
        return Err(Answer::text("426 Upgrade Required", "This address is for WebSockets"));
    }
    // browsers let any site open a socket here, and say which site it was
    let origin = request.origin.split_once("://").map(|(_, host)| host);
    if request.host.is_empty() || !origin.is_some_and(|o| o.eq_ignore_ascii_case(&request.host)) {
        return Err(Answer::text("403 Forbidden", "Wrong origin"));
    }
    let mut sha = sha1_smol::Sha1::new();
    sha.update(request.key.as_bytes());
    sha.update(b"258EAFA5-E914-47DA-95CA-C5AB0DC85B11");
    Ok(BASE64_STANDARD.encode(sha.digest().bytes()))
}

fn visitor(request: &Request, peer: IpAddr, trust_proxy: bool) -> IpAddr {
    let told = request.real_ip.or(request.forwarded_for).filter(|_| trust_proxy);
    told.unwrap_or(peer)
}
