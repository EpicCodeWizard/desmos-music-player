//! One page: its upload, its conversion and the song it made.

use std::collections::HashMap;
use std::fs::File;
use std::io::Write;
use std::net::IpAddr;
use std::path::Path;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use serde_json::Value;
use tokio::net::TcpStream;
use tokio::task::{JoinHandle, spawn_blocking};

use crate::app::{App, DOWNLOADS};
use crate::audio::{self, Cancel, Part, Temp};
use crate::desmos::{self, Graph};
use crate::engine::types::{Event, Line, MAX_SECONDS, SR, STEPS_PER_SECOND, Song, Version};
use crate::engine::{convert, dsp};
use crate::limits::Slot;
use crate::link::{self, News};
use crate::wire;
use crate::ws::{self, Failure, Incoming, Kind, Outbox};

const SOUND_RATE: u32 = 16_000;
const FORGET_AFTER: Duration = Duration::from_secs(120);
const ACK_EVERY: u64 = 1 << 20;
/// The page sends at most 4 MiB ahead, so more than this after a refusal is abuse.
const MOST_UNWANTED: u64 = 8 << 20;
const FAILED: &str = "Something went wrong on the server. Try again.";
const CONFUSED: &str = "The page sent something the server does not understand. Reload the page and try again.";

struct Session {
    app: Arc<App>,
    ip: IpAddr,
    outbox: Arc<Outbox>,
    upload: Option<Upload>,
    /// Bytes that came without an upload to put them in.
    unwanted: u64,
    job: Option<Job>,
    result: Arc<Mutex<Option<Arc<Finished>>>>,
    sounds: Arc<Mutex<Sounds>>,
}

struct Upload {
    file: File,
    temp: Temp,
    got: u64,
    size: u64,
    order: Order,
}

/// Where the sound comes from.
enum Source {
    File(Temp),
    Link(String),
}

/// What to convert, and the right to do it.
struct Order {
    title: String,
    part: Part,
    keep: Option<f64>,
    _slot: Slot,
}

struct Job {
    cancel: Arc<Cancel>,
    task: JoinHandle<()>,
}

struct Finished {
    title: String,
    song: Song,
    /// Addresses of the graphs already saved. Held during a save, so a second click waits for the first.
    saved: tokio::sync::Mutex<HashMap<Choice, String>>,
}

/// The number of lines, and the detail unless it is automatic.
type Choice = (u8, Option<u8>);

/// The sound asked for last. Older ones still waiting are skipped.
#[derive(Default)]
struct Sounds {
    wanted: Option<Choice>,
    working: bool,
}

pub async fn run(stream: TcpStream, early: Vec<u8>, ip: IpAddr, app: Arc<App>) {
    let (read, write) = stream.into_split();
    let outbox = Arc::<Outbox>::default();
    let mut reader = ws::Reader::new(read, early, outbox.clone());
    let mut sender = tokio::spawn(ws::send_all(write, outbox.clone()));
    let mut stopping = app.stopping.clone();
    let mut session = Session {
        app,
        ip,
        outbox: outbox.clone(),
        upload: None,
        unwanted: 0,
        job: None,
        result: Arc::default(),
        sounds: Arc::default(),
    };

    let (code, reason) = loop {
        let incoming = tokio::select! {
            incoming = reader.next() => incoming,
            _ = &mut sender => break (1001, ""),
            _ = stopping.wait_for(|stop| *stop) => break (1001, "The server is restarting. Try again in a minute."),
        };
        match incoming {
            Ok(Incoming::Text(text)) => session.hear(&text).await,
            Ok(Incoming::Bytes(bytes)) => {
                if !session.receive(bytes).await {
                    break (1008, "Too much data");
                }
            }
            Err(Failure::Gone) => {
                sender.abort();
                break (1001, "");
            }
            Err(Failure::Idle) => break (1000, "Closed after 30 minutes without use. Convert the song again."),
            Err(Failure::Broken(code)) => break (code, ""),
        }
    };
    session.upload = None;
    outbox.close(code, reason);
    session.cancel().await;
    if !sender.is_finished() {
        let _ = tokio::time::timeout(Duration::from_secs(5), &mut sender).await;
        sender.abort();
    }
    drop(session);
    give_memory_back();
}

impl Session {
    async fn hear(&mut self, text: &str) {
        let message: Value = serde_json::from_str(text).unwrap_or_default();
        match message["type"].as_str() {
            Some("convert") => {
                self.cancel().await;
                *self.result.lock().unwrap() = None;
                let begun = match message["link"].as_str() {
                    Some(link) => self.begin_link(link, &message),
                    None => self.begin_upload(&message),
                };
                match begun {
                    Ok(()) => self.outbox.set_busy(true),
                    Err(problem) => self.complain("convert", &problem),
                }
            }
            Some("cancel") => self.cancel().await,
            Some("sound") => match self.choose(&message) {
                Ok((_, choice)) => self.play(choice),
                Err(problem) => self.complain("sound", problem),
            },
            Some("save") => match self.choose(&message) {
                Ok((finished, choice)) => self.save(finished, choice),
                Err(problem) => self.complain("save", problem),
            },
            _ => self.complain("convert", CONFUSED),
        }
    }

    fn complain(&self, about: &str, problem: &str) {
        self.outbox.push(Kind::Text, wire::error(about, problem));
    }

    fn begin_link(&mut self, link: &str, message: &Value) -> Result<(), String> {
        link::check(link)?;
        let order = self.order(String::new(), message)?;
        self.start(Source::Link(link.into()), order);
        Ok(())
    }

    /// Makes room for a file.
    fn begin_upload(&mut self, message: &Value) -> Result<(), String> {
        let most = self.app.config.max_upload_mb;
        let name = message["name"].as_str().ok_or(CONFUSED)?;
        let size = message["size"].as_u64().ok_or(CONFUSED)?;
        if size == 0 {
            return Err("This file is empty".into());
        }
        if size > most << 20 {
            return Err(format!("This file is too big. The limit is {most} MB."));
        }
        let order = self.order(title_of(name), message)?;
        let temp = Temp::new(&self.app.temp);
        let file = File::create(&temp.0).map_err(|_| FAILED)?;
        self.unwanted = 0;
        self.upload = Some(Upload { file, temp, got: 0, size, order });
        Ok(())
    }

    /// Checks a request to convert and whether this visitor may make it.
    fn order(&self, title: String, message: &Value) -> Result<Order, String> {
        let config = &self.app.config;
        let number = |name: &str| match &message[name] {
            Value::Null => Ok(None),
            value => value.as_f64().map(Some).ok_or(CONFUSED),
        };
        let start = number("start")?.unwrap_or(0.0).max(0.0);
        let seconds = number("duration")?.unwrap_or(MAX_SECONDS);
        let keep = number("keep")?;
        if !(0.1..=MAX_SECONDS).contains(&seconds) {
            return Err("The duration must be between 0.1 and 160 seconds".into());
        }
        if keep.is_some_and(|k| !(0.1..=1.0).contains(&k)) {
            return Err("The range to keep must be between 0.1 and 1".into());
        }
        if self.app.queue.waiting() >= config.max_queue {
            return Err("Too many people are converting right now. Try again in a few minutes.".into());
        }
        let slot = self.app.visitors.take(self.ip, config.active_per_ip, |v| &mut v.active);
        let slot = slot.ok_or("You are already converting in another tab. Wait for it to finish.")?;
        if !self.app.visitors.allow(self.ip, config.conversions_per_hour, |v| &mut v.conversions) {
            return Err("You have converted many songs in the last hour. Try again later.".into());
        }
        Ok(Order { title, part: Part { start, seconds }, keep, _slot: slot })
    }

    fn start(&mut self, source: Source, order: Order) {
        let cancel = Arc::<Cancel>::default();
        let work = work(self.app.clone(), self.outbox.clone(), self.result.clone(), cancel.clone(), source, order);
        self.job = Some(Job { cancel, task: tokio::spawn(work) });
    }

    /// Stores a piece of the file and starts converting after the last. False if there is far too much.
    async fn receive(&mut self, bytes: &[u8]) -> bool {
        let Some(upload) = &mut self.upload else {
            // still on its way when the upload was refused or cancelled
            self.unwanted += bytes.len() as u64;
            return self.unwanted <= MOST_UNWANTED;
        };
        let bytes = &bytes[..bytes.len().min((upload.size - upload.got) as usize)];
        // straight to the system's file cache, which is quicker than handing it to another thread
        if upload.file.write_all(bytes).is_err() {
            self.cancel().await;
            self.complain("convert", "The server could not store the file. Try again later.");
            return true;
        }
        let before = upload.got / ACK_EVERY;
        upload.got += bytes.len() as u64;
        if upload.got / ACK_EVERY > before {
            self.outbox.push(Kind::Got, wire::got(upload.got / ACK_EVERY * ACK_EVERY));
        }
        if upload.got == upload.size
            && let Some(Upload { temp, order, .. }) = self.upload.take()
        {
            self.start(Source::File(temp), order);
        }
        true
    }

    /// Stops the upload or the conversion, and waits until nothing of it is left.
    async fn cancel(&mut self) {
        self.upload = None;
        if let Some(job) = self.job.take() {
            job.cancel.now();
            let _ = job.task.await;
        }
        self.outbox.forget_work();
        self.outbox.set_busy(false);
    }

    fn choose(&self, message: &Value) -> Result<(Arc<Finished>, Choice), &'static str> {
        let finished = self.result.lock().unwrap().clone().ok_or("Convert a song first")?;
        let version = message["version"].as_u64().ok_or(CONFUSED)?;
        let detail = match &message["detail"] {
            Value::Null => None,
            value => Some(value.as_u64().filter(|d| *d <= 100).ok_or(CONFUSED)? as u8),
        };
        if version == 0 || version > finished.song.versions.len() as u64 {
            return Err("There is no version with that many lines");
        }
        Ok((finished, (version as u8, detail)))
    }

    fn play(&self, choice: Choice) {
        let mut sounds = self.sounds.lock().unwrap();
        sounds.wanted = Some(choice);
        if !std::mem::replace(&mut sounds.working, true) {
            tokio::spawn(play_wanted(self.app.clone(), self.outbox.clone(), self.result.clone(), self.sounds.clone()));
        }
    }

    fn save(&self, finished: Arc<Finished>, choice: Choice) {
        let (app, outbox, ip) = (self.app.clone(), self.outbox.clone(), self.ip);
        tokio::spawn(async move {
            let answer = match save(&app, ip, finished.clone(), choice).await {
                Ok(url) => wire::saved(choice.0, finished.detail(choice), &url),
                Err(problem) => wire::error("save", &problem),
            };
            outbox.push(Kind::Text, answer);
        });
    }
}

/// The name without its folder and ending, short and in one line.
fn title_of(name: &str) -> String {
    let name = name.rsplit(['/', '\\']).next().unwrap_or("");
    let stem = Path::new(name).file_stem().map(|s| s.to_string_lossy()).unwrap_or_default();
    clean_title(&stem)
}

fn clean_title(text: &str) -> String {
    let title: String = text.chars().filter(|c| !c.is_control()).take(80).collect();
    if title.trim().is_empty() { "Song".into() } else { title }
}

impl Finished {
    fn version(&self, choice: Choice) -> &Version {
        &self.song.versions[choice.0 as usize - 1]
    }

    fn detail(&self, choice: Choice) -> u8 {
        choice.1.unwrap_or(self.version(choice).detail)
    }

    fn lines(&self, choice: Choice) -> &[Line] {
        let version = self.version(choice);
        let shape = choice.1.and_then(|d| version.shapes.get(*version.levels.get(d as usize)? as usize));
        shape.unwrap_or(&version.auto)
    }

    fn graph(&self, choice: Choice) -> Graph {
        let lines = self.lines(choice);
        desmos::build_graph(&self.title, lines, self.song.seconds, dsp::line_volume(lines.len()))
    }
}

/// Waits its turn, converts and reports, whatever happens.
async fn work(
    app: Arc<App>,
    outbox: Arc<Outbox>,
    result: Arc<Mutex<Option<Arc<Finished>>>>,
    cancel: Arc<Cancel>,
    source: Source,
    mut order: Order,
) {
    let file = match source {
        Source::File(file) => file,
        Source::Link(link) => match download(&app, &outbox, &cancel, &link).await {
            Ok((file, title)) => {
                order.title = clean_title(&title);
                file
            }
            Err(problem) => {
                if !cancel.is_set() {
                    outbox.push(Kind::Text, wire::error("convert", &problem));
                    outbox.set_busy(false);
                }
                return;
            }
        },
    };
    let mut ticket = app.queue.join();
    tokio::select! {
        _ = ticket.turn(|ahead| outbox.push(Kind::Waiting, wire::waiting(ahead))) => {}
        _ = cancel.wait() => return,
    }
    outbox.push(Kind::Text, wire::progress(0.01, "Reading the audio"));
    let original = async {
        if let Ok(sound) = audio::original(&file.0, &app.temp, &order.part, &cancel).await {
            outbox.push(Kind::Binary, wire::with_type(3, &sound));
        }
    };
    let song = async {
        let ended = make_song(&app, &outbox, &cancel, &file.0, &order).await;
        // the next in the queue need not wait for the original to be encoded
        drop(ticket);
        if cancel.is_set() {
            return;
        }
        outbox.forget_work();
        match ended {
            Ok((song, news)) => {
                let title = order.title.clone();
                outbox.push(Kind::Binary, news);
                *result.lock().unwrap() = Some(Arc::new(Finished { title, song, saved: Default::default() }));
            }
            Err(problem) => {
                outbox.push(Kind::Text, wire::error("convert", &problem));
                cancel.now();
            }
        }
    };
    tokio::join!(song, original);
    outbox.set_busy(false);
    give_memory_back();
}

async fn download(app: &Arc<App>, outbox: &Outbox, cancel: &Cancel, link: &str) -> Result<(Temp, String), String> {
    let _turn = tokio::select! {
        turn = app.downloads.acquire() => turn,
        _ = cancel.wait() => return Err("Cancelled".into()),
    };
    outbox.push(Kind::Text, wire::progress(0.0, "Finding the video"));
    let limits = link::Limits { program: &app.config.yt_dlp, folder: &app.temp, max_mb: app.config.max_upload_mb, account: app.account.as_ref() };
    let mut shown = 0.0;
    let report = |news: News| match news {
        News::Step(step) => {
            shown = 0.0;
            outbox.push(Kind::Text, wire::progress(0.0, &step));
        }
        News::Share(done) if done >= shown + 0.01 => {
            shown = done;
            outbox.push(Kind::Text, wire::progress(done as f32, "Downloading the sound"));
        }
        News::Share(_) => {}
    };
    let fetched = link::fetch(link, &limits, cancel, report).await;
    let app = app.clone();
    tokio::spawn(async move {
        // the next link starts sooner while the programs are still in memory
        tokio::time::sleep(FORGET_AFTER).await;
        if app.downloads.available_permits() == DOWNLOADS {
            let _ = spawn_blocking(move || link::forget_files(&app.config.forget)).await;
        }
    });
    fetched
}

/// Gives the song and the message about it, written here to keep that work off the network's thread.
async fn make_song(
    app: &App,
    outbox: &Arc<Outbox>,
    cancel: &Arc<Cancel>,
    file: &Path,
    order: &Order,
) -> Result<(Song, Vec<u8>), String> {
    let samples = audio::decode(file, &order.part, cancel).await?;
    let seconds = samples.len() as f64 / SR as f64;
    outbox.push(Kind::Text, wire::song(&order.title, seconds, steps_of(seconds)));
    outbox.push(Kind::Binary, wire::with_type(2, &audio::wave(&samples)));

    let (outbox, cancel, keep) = (outbox.clone(), cancel.clone(), order.keep);
    let title = order.title.clone();
    let reporter = wire::Reporter::default();
    let convert = move || {
        let watch = |event: Event| {
            if !cancel.is_set()
                && let Some((kind, body)) = reporter.encode(event)
            {
                outbox.push(kind, body);
            }
        };
        let song = convert::convert(&samples, keep, &watch, &cancel.flag)?;
        let news = wire::done(&title, steps_of(song.seconds), &song);
        Ok((song, news))
    };
    on_all_cores(app.config.threads, convert).await?
}

/// Runs on a pool of threads that is gone afterwards, so an idle server has none.
async fn on_all_cores<T: Send + 'static>(threads: usize, task: impl FnOnce() -> T + Send + 'static) -> Result<T, String> {
    let run = move || rayon::ThreadPoolBuilder::new().num_threads(threads).build().map(|pool| pool.install(task));
    spawn_blocking(run).await.map_err(|_| FAILED)?.map_err(|_| FAILED.into())
}

/// The steps of the engine's grid. Divides as the engine does, to round the same way.
fn steps_of(seconds: f64) -> usize {
    (seconds / (1.0 / STEPS_PER_SECOND as f64)).ceil().max(8.0) as usize
}

fn give_memory_back() {
    tokio::spawn(async {
        // by now the threads of the conversion are gone, and what they left can go too
        tokio::time::sleep(Duration::from_secs(2)).await;
        // SAFETY: may be called at any time
        unsafe { libmimalloc_sys::mi_collect(true) };
    });
}

async fn play_wanted(
    app: Arc<App>,
    outbox: Arc<Outbox>,
    result: Arc<Mutex<Option<Arc<Finished>>>>,
    sounds: Arc<Mutex<Sounds>>,
) {
    loop {
        let choice = {
            let mut sounds = sounds.lock().unwrap();
            let Some(choice) = sounds.wanted.take() else {
                sounds.working = false;
                break;
            };
            choice
        };
        let Some(finished) = result.lock().unwrap().clone() else { continue };
        if choice.0 as usize > finished.song.versions.len() {
            continue;
        }
        let _turn = app.small_jobs.acquire().await;
        let made = on_all_cores(app.config.threads, move || {
            let (detail, graph) = (finished.detail(choice), finished.graph(choice));
            let lines = finished.lines(choice);
            let volume = dsp::line_volume(lines.len());
            let samples = dsp::play_lines(lines, finished.song.seconds, SOUND_RATE);
            let facts = wire::graph(choice.0, detail, volume, &graph);
            (facts, wire::sound(choice.0, detail, SOUND_RATE, &samples))
        });
        match made.await {
            Ok((facts, sound)) => {
                outbox.push(Kind::Graph, facts);
                outbox.push(Kind::Sound, sound);
            }
            Err(problem) => outbox.push(Kind::Text, wire::error("sound", &problem)),
        }
    }
    give_memory_back();
}

/// Saves a graph once and gives its address.
async fn save(app: &App, ip: IpAddr, finished: Arc<Finished>, choice: Choice) -> Result<String, String> {
    let mut saved = finished.saved.lock().await;
    if let Some(url) = saved.get(&choice) {
        return Ok(url.clone());
    }
    if !app.visitors.allow(ip, app.config.saves_per_hour, |v| &mut v.saves) {
        return Err("You have saved many graphs in the last hour. Copy the equations instead, or try again later.".into());
    }
    let _turn = app.small_jobs.acquire().await;
    let (graph, site) = (finished.graph(choice), app.config.desmos.clone());
    let picture = desmos::thumbnail(finished.lines(choice), graph.window);
    let url = spawn_blocking(move || desmos::save(&site, &graph.state, &picture)).await.map_err(|_| FAILED)??;
    saved.insert(choice, url.clone());
    Ok(url)
}
