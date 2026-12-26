//! What the server tells the page: JSON for facts, bytes for pictures and sound.

use std::fmt::Write;
use std::sync::Mutex;
use std::time::{Duration, Instant};

use crate::engine::types::{BINS, Event, Grid, Line, Note, Piece, PITCHES, Song};
use crate::desmos::{Graph, json_text};
use crate::ws::Kind;

const COLUMNS: usize = 900;
/// News of one kind is sent at most this often, unless it is better than all before.
const EVERY: Duration = Duration::from_millis(60);
/// A loud value in the fit, which has no scale of its own.
const LOUD_FIT: f32 = 2.0;

/// Turns what the engine reports into messages, leaving out more than anyone could see.
#[derive(Default)]
pub struct Reporter(Mutex<[Shown; 4]>);

#[derive(Default)]
struct Shown {
    at: Option<Instant>,
    best: Option<f64>,
    message: String,
}

impl Reporter {
    pub fn encode(&self, event: Event) -> Option<(Kind, Vec<u8>)> {
        match event {
            Event::Progress { done, message } => {
                let mut shown = self.0.lock().unwrap();
                let new = shown[0].message != message;
                if new {
                    shown[0].message = message.into();
                }
                let due = shown[0].due(new);
                drop(shown);
                // the page logs every new message, so those must arrive
                due.then(|| (if new { Kind::Text } else { Kind::Progress }, progress(done, message).into()))
            }
            Event::Spectrum { from, steps, part, scale } => picture([0, 0, 0, 0], part, BINS, scale, from, steps),
            Event::Round { round, rounds, explained, part } => {
                let percent = (explained * 100.0).round() as u8;
                picture([1, round as u8, rounds as u8, percent], part, PITCHES, LOUD_FIT, 0, part.steps())
            }
            Event::Reading { done, total, found, score, notes } => self.news(1, Kind::Reading, score, done == total, || {
                let head = format!(r#"{{"type":"reading","done":{done},"total":{total},"found":{found},"score":{},"notes":"#, tidy(score));
                list(head, notes, note) + "}"
            }),
            Event::Played { done, total, score, notes, lead } => self.news(2, Kind::Played, score, done == total, || {
                let head = format!(r#"{{"type":"played","done":{done},"total":{total},"score":{},"notes":"#, tidy(score));
                list(list(head, notes, note) + ",\"lead\":", lead, piece) + "}"
            }),
            Event::Harmony { done, total, score, lines } => self.news(3, Kind::Harmony, score, done == total, || {
                let head = format!(r#"{{"type":"harmony","done":{done},"total":{total},"score":{},"lines":"#, tidy(score));
                list(head, lines, line) + "}"
            }),
        }
    }

    fn news(&self, slot: usize, kind: Kind, score: f64, last: bool, text: impl FnOnce() -> String) -> Option<(Kind, Vec<u8>)> {
        let mut all = self.0.lock().unwrap();
        let shown = &mut all[slot];
        let better = last || shown.best.is_none_or(|best| score > best);
        if better {
            shown.best = Some(score);
        }
        let due = shown.due(better);
        drop(all);
        due.then(|| (kind, text().into()))
    }
}

impl Shown {
    fn due(&mut self, always: bool) -> bool {
        let due = always || self.at.is_none_or(|at| at.elapsed() >= EVERY);
        if due {
            self.at = Some(Instant::now());
        }
        due
    }
}

/// The columns of the picture that begin inside `part`, each the loudest of the steps it covers.
fn picture(about: [u8; 4], part: &Grid, rows: usize, loud: f32, from: usize, steps: usize) -> Option<(Kind, Vec<u8>)> {
    let step_of = |column: usize| column * steps / COLUMNS;
    let mut columns = (0..COLUMNS).skip_while(|&c| step_of(c) < from).take_while(|&c| step_of(c) < from + part.steps());
    let left = columns.next()?;
    let width = 1 + columns.count();

    let mut body = Vec::with_capacity(11 + width * rows);
    body.push(1);
    body.extend(about);
    for size in [left, width, rows] {
        body.extend((size as u16).to_le_bytes());
    }
    let mut top = vec![0f32; rows];
    for column in left..left + width {
        let first = step_of(column) - from;
        let end = (step_of(column + 1) - from).clamp(first + 1, part.steps());
        top.copy_from_slice(&part.row(first)[..rows]);
        for step in first + 1..end {
            top.iter_mut().zip(part.row(step)).for_each(|(top, &v)| *top = top.max(v));
        }
        body.extend(top.iter().map(|v| (255.0 * (v / loud).sqrt()).round() as u8));
    }
    Some((Kind::Picture, body))
}

/// Writes a number with at most three decimals: thousandths of a second or of a semitone cannot be seen.
///
/// By hand, because a long song has half a million of them.
fn number(text: &mut String, v: f64) {
    let whole = (v * 1000.0).round() as i64;
    if whole < 0 {
        text.push('-');
    }
    let (mut rest, mut places) = (whole.unsigned_abs(), 3);
    while places > 0 && rest.is_multiple_of(10) {
        rest /= 10;
        places -= 1;
    }
    let mut digits = [0; 24];
    let mut at = digits.len();
    let mut put = |byte| {
        at -= 1;
        digits[at] = byte;
    };
    for _ in 0..places {
        put(b'0' + (rest % 10) as u8);
        rest /= 10;
    }
    if places > 0 {
        put(b'.');
    }
    loop {
        put(b'0' + (rest % 10) as u8);
        rest /= 10;
        if rest == 0 {
            break;
        }
    }
    text.push_str(str::from_utf8(&digits[at..]).expect("digits"));
}

fn tidy(v: f64) -> String {
    let mut text = String::new();
    number(&mut text, v);
    text
}

fn list<T>(mut text: String, items: &[T], write: impl Fn(&mut String, &T)) -> String {
    write_list(&mut text, items, write);
    text
}

fn write_list<T>(text: &mut String, items: &[T], write: impl Fn(&mut String, &T)) {
    text.push('[');
    for (i, item) in items.iter().enumerate() {
        if i > 0 {
            text.push(',');
        }
        write(text, item);
    }
    text.push(']');
}

fn note(text: &mut String, n: &Note) {
    let _ = write!(text, "[{},{},", n.start, n.end);
    number(text, n.pitch);
    text.push(']');
}

fn piece(text: &mut String, p: &Piece) {
    write_list(text, &[p.start, p.end, p.height], |text, &v| number(text, v));
}

fn line(text: &mut String, line: &Line) {
    write_list(text, line, piece);
}

pub fn got(bytes: u64) -> String {
    format!(r#"{{"type":"got","bytes":{bytes}}}"#)
}

pub fn waiting(ahead: usize) -> String {
    format!(r#"{{"type":"waiting","ahead":{ahead}}}"#)
}

pub fn progress(done: f32, message: &str) -> String {
    format!(r#"{{"type":"progress","done":{},"message":{}}}"#, tidy(done as f64), json_text(message))
}

pub fn error(about: &str, message: &str) -> String {
    format!(r#"{{"type":"error","for":"{about}","message":{}}}"#, json_text(message))
}

pub fn song(title: &str, seconds: f64, steps: usize) -> String {
    format!(r#"{{"type":"song","title":{},"seconds":{seconds},"steps":{steps}}}"#, json_text(title))
}

pub fn done(title: &str, steps: usize, song: &Song) -> Vec<u8> {
    let mut text = format!(
        r#"{{"type":"done","title":{},"seconds":{},"steps":{steps},"versions":"#,
        json_text(title),
        song.seconds
    );
    for (i, v) in song.versions.iter().enumerate() {
        text.push(if i == 0 { '[' } else { ',' });
        let (accuracy, best, detail) = (tidy(v.accuracy), v.best, v.detail);
        let _ = write!(text, r#"{{"lines":{},"accuracy":{accuracy},"best":{best},"detail":{detail},"auto":"#, i + 1);
        write_list(&mut text, &v.auto, line);
        text.push_str(",\"levels\":");
        write_list(&mut text, &v.levels, |text, level| {
            let _ = write!(text, "{level}");
        });
        text.push_str(",\"shapes\":");
        write_list(&mut text, &v.shapes, |text, shape| write_list(text, shape, line));
        text.push('}');
    }
    packed(&(text + "]}"))
}

pub fn graph(version: u8, detail: u8, title: &str, volume: f64, graph: &Graph) -> Vec<u8> {
    let Graph { text, state, speed, window } = graph;
    let title = json_text(title);
    let song = format!(r#"{{"app":"desmos-audio","title":{title},"volume":{volume},"state":{state}}}"#);
    packed(&format!(
        r#"{{"type":"graph","version":{version},"detail":{detail},"text":{},"song":{},"speed":"{speed}","volume":{volume},"window":{window}}}"#,
        json_text(text),
        json_text(&song)
    ))
}

pub fn saved(version: u8, detail: u8, url: &str) -> String {
    format!(r#"{{"type":"saved","version":{version},"detail":{detail},"url":{}}}"#, json_text(url))
}

pub fn sound(version: u8, detail: u8, rate: u32, samples: &[f32]) -> Vec<u8> {
    let mut body = Vec::with_capacity(7 + samples.len() * 2);
    body.extend([4, version, detail]);
    body.extend(rate.to_le_bytes());
    body.extend(samples.iter().flat_map(|v| ((v * 32767.0).round() as i16).to_le_bytes()));
    body
}

/// Long JSON, compressed. A song's shapes repeat each other, and level 4 is the first that searches far enough
/// back to find that: 2 MB become 35 KB in 7 ms, and higher levels gain little.
fn packed(json: &str) -> Vec<u8> {
    with_type(5, &miniz_oxide::deflate::compress_to_vec(json.as_bytes(), 4))
}

pub fn with_type(kind: u8, bytes: &[u8]) -> Vec<u8> {
    [&[kind], bytes].concat()
}
