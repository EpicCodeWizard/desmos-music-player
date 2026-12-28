//! Writes lines as a Desmos graph and saves it there.

use std::hash::{BuildHasher, RandomState};
use std::time::Duration;

use base64::prelude::{BASE64_STANDARD, Engine};
use serde_json::Value;

use crate::engine::types::{Line, Piece};

/// Seconds a "vertical" line takes.
const RISE: f64 = 0.0015;
const COLORS: [&str; 5] = ["#c74440", "#2d70b3", "#388c46", "#6042a6", "#fa7e19"];
/// Speeds that fit windows of 0.625, 1.25, 2.5... seconds. Hear Graph takes 5 s at 1x.
const SPEEDS: [&str; 9] = ["8x", "4x", "2x", "1x", "1/2x", "1/4x", "1/8x", "1/16x", "1/32x"];

pub struct Graph {
    /// The equations, one per line.
    pub text: String,
    /// What Desmos calls the state of a graph, as JSON.
    pub state: String,
    pub speed: &'static str,
    /// Seconds from the left edge of the graph to the right one.
    pub window: f64,
}

fn pick_window(seconds: f64) -> (f64, &'static str) {
    let k = ((seconds / 5.0).log2() - 1e-9).ceil().clamp(-3.0, 5.0);
    (5.0 * k.exp2(), SPEEDS[(k + 3.0) as usize])
}

/// Four decimals without trailing zeros.
fn number(v: f64) -> String {
    // adding 0 turns -0 into 0
    let text = format!("{:.4}", v + 0.0);
    text.trim_end_matches('0').trim_end_matches('.').into()
}

fn list(values: impl Iterator<Item = f64>) -> String {
    let numbers: Vec<String> = values.map(number).collect();
    format!("\\left[{}\\right]", numbers.join(","))
}

/// One outline: unbroken while it sounds, dropping below the screen to rest.
fn outline(line: &[Piece], left: f64) -> String {
    let (mut xs, mut ys) = (Vec::new(), Vec::new());
    for (i, &Piece { start, end, height }) in line.iter().enumerate() {
        let y = height / 12.0;
        let joined = i > 0 && start - line[i - 1].end < 0.001;
        if joined {
            *xs.last_mut().expect("the piece before") = start;
        } else {
            xs.push(start - RISE);
            ys.push(-0.5);
        }
        xs.extend([if joined { start + RISE } else { start }, end]);
        ys.extend([y, y]);
        if line.get(i + 1).is_none_or(|next| next.start - end >= 0.001) {
            xs.push(end + RISE);
            ys.push(-0.5);
        }
    }
    format!("\\operatorname{{polygon}}\\left({},{}\\right)", list(xs.iter().map(|x| x + left)), list(ys.into_iter()))
}

pub fn build_graph(title: &str, lines: &[Line], seconds: f64, volume: f64) -> Graph {
    let (window, speed) = pick_window(seconds);
    let left = -window + window / 400.0; // just inside the edge
    let mut equations: Vec<String> = lines.iter().map(|line| outline(line, left)).collect();
    if equations.len() > 1 {
        let names: Vec<String> = (1..=equations.len()).map(|i| format!("f_{{{i}}}")).collect();
        equations = names.iter().zip(equations).map(|(name, polygon)| format!("{name}={polygon}")).collect();
        equations.insert(0, format!("\\left[{}\\right]", names.join(",")));
    }

    let percent = (volume * 100.0 + 0.5).floor();
    let note = format!(
        "{title}\n\nAUDIO SETTINGS\nSpeed: {speed}\nVolume: {percent}%\n\n\
         HOW TO PLAY\n1. Click the line under this note.\n2. Press Alt+T (Option+T on a Mac) to turn on Audio Trace.\n\
         3. Set the speed and volume above.\n4. Press Hear Graph. Do not zoom or move the graph."
    );
    let mut state = format!(
        r#"{{"version":11,"graph":{{"squareAxes":false,"viewport":{{"xmin":-{window},"xmax":0,"ymin":0,"ymax":1}}}},"expressions":{{"list":[{{"type":"text","id":"note","text":{}}}"#,
        json_text(&note)
    );
    for (i, latex) in equations.iter().enumerate() {
        let (id, color, hidden) = match i {
            0 => ("play".into(), COLORS[1], ""),
            _ => (format!("v{i}"), COLORS[(i - 1) % 5], r#""hidden":true,"#),
        };
        state += &format!(
            r#",{{"type":"expression","id":"{id}","color":"{color}","latex":{},{hidden}"fill":false,"lines":true,"points":false}}"#,
            json_text(latex)
        );
    }
    state += "]}}";
    Graph { text: equations.join("\n"), state, speed, window }
}

pub fn json_text(text: &str) -> String {
    Value::from(text).to_string()
}

/// Saves a graph the way Desmos's "Share a Snapshot" does, without an account, and gives its address.
///
/// Anyone with the link can open it, and a snapshot can never be changed or deleted.
pub fn save(site: &str, state: &str, thumbnail: &[u8]) -> Result<String, String> {
    const UNREACHABLE: &str = "Could not reach Desmos. Try again in a minute.";
    // It lacks post-quantum keys, which a public graph does not need, and is far smaller than the default.
    // This fails only if an earlier save did it already.
    #[allow(deprecated)]
    let _ = rustls::crypto::ring::default_provider().install_default();
    let agent: ureq::Agent = ureq::Agent::config_builder()
        .timeout_global(Some(Duration::from_secs(60)))
        .http_status_as_error(false)
        .user_agent("desmos-music-player")
        .build()
        .into();
    let body = format!(
        r#"{{"thumbnailData":"data:image/png;base64,{}","hash":"{}","type":"quick-link","state":{},"product":"graphing","lang":"en"}}"#,
        BASE64_STANDARD.encode(thumbnail),
        random_name(),
        json_text(state)
    );
    let mut reply = agent
        .post(format!("{site}/api/v1/calculator-shared/save"))
        .header("Content-Type", "application/json")
        .header("Accept", "application/json")
        .send(&body)
        .map_err(|_| UNREACHABLE)?;
    let status = reply.status().as_u16();
    if !(200..300).contains(&status) {
        let reason = if status == 413 { "the graph is too big".into() } else { format!("error {status}") };
        return Err(format!("Desmos did not accept the graph ({reason}). Copy the equations instead."));
    }
    let text = reply.body_mut().with_config().limit(1 << 20).read_to_string().map_err(|_| UNREACHABLE)?;
    let answer: Value = serde_json::from_str(&text).map_err(|_| UNREACHABLE)?;
    let hash = answer["hash"].as_str().filter(|h| !h.is_empty() && h.bytes().all(|b| b.is_ascii_alphanumeric()));
    Ok(format!("https://www.desmos.com/calculator/{}", hash.ok_or(UNREACHABLE)?))
}

/// Ten random letters and digits.
fn random_name() -> String {
    let mut bits = RandomState::new().hash_one(0);
    let mut digit = || {
        let digit = b"abcdefghijklmnopqrstuvwxyz0123456789"[(bits % 36) as usize];
        bits /= 36;
        digit as char
    };
    (0..10).map(|_| digit()).collect()
}

const SIDE: usize = 400;

/// A small PNG of the graph. Its lines only go across and up, so few colors and no smoothing are enough.
pub fn thumbnail(lines: &[Line], window: f64) -> Vec<u8> {
    let mut picture = Picture(vec![0; SIDE * SIDE]);
    for i in 0..=10 {
        picture.fill(i * SIDE / 10, 0, 1, SIDE, 1);
        picture.fill(0, i * SIDE / 10, SIDE, 1, 1);
    }
    let x = |t: f64| ((t / window + 1.0 / 400.0) * SIDE as f64) as usize;
    let y = |height: f64| (((1.0 - height / 12.0) * SIDE as f64) as usize).min(SIDE - 2);
    for (i, line) in lines.iter().enumerate() {
        let ink = if lines.len() == 1 { 3 } else { 2 + (i % 5) as u8 };
        for (k, piece) in line.iter().enumerate() {
            let (from, to, top) = (x(piece.start), x(piece.end), y(piece.height));
            let before = k.checked_sub(1).map(|b| line[b]).filter(|b| piece.start - b.end < 0.001);
            let joined = line.get(k + 1).is_some_and(|next| next.start - piece.end < 0.001);
            let foot = before.map_or(SIDE, |b| y(b.height));
            picture.fill(from, top, to.saturating_sub(from) + 2, 2, ink);
            picture.fill(from, top.min(foot), 2, top.abs_diff(foot) + 2, ink);
            if !joined {
                picture.fill(to, top, 2, SIDE, ink);
            }
        }
    }
    picture.png()
}

/// One color number for each pixel.
struct Picture(Vec<u8>);

impl Picture {
    fn fill(&mut self, x: usize, y: usize, width: usize, height: usize, ink: u8) {
        let across = x.min(SIDE)..(x + width).min(SIDE);
        for row in self.0.chunks_exact_mut(SIDE).skip(y).take(height) {
            row[across.clone()].fill(ink);
        }
    }

    fn png(&self) -> Vec<u8> {
        let side = (SIDE as u32).to_be_bytes();
        let mut colors = vec![255, 255, 255, 224, 224, 224];
        for color in COLORS {
            let rgb = u32::from_str_radix(&color[1..], 16).expect("a color");
            colors.extend_from_slice(&rgb.to_be_bytes()[1..]);
        }
        let mut rows = Vec::with_capacity(SIDE * (SIDE / 2 + 1));
        for row in self.0.chunks_exact(SIDE) {
            rows.push(0);
            rows.extend(row.as_chunks().0.iter().map(|[a, b]| a << 4 | b));
        }
        let mut file = b"\x89PNG\r\n\x1a\n".to_vec();
        // 4 bits a pixel, looked up in the list of colors
        add_chunk(&mut file, b"IHDR", &[&side[..], &side, &[4, 3, 0, 0, 0]].concat());
        add_chunk(&mut file, b"PLTE", &colors);
        add_chunk(&mut file, b"IDAT", &miniz_oxide::deflate::compress_to_vec_zlib(&rows, 6));
        add_chunk(&mut file, b"IEND", b"");
        file
    }
}

fn add_chunk(file: &mut Vec<u8>, name: &[u8; 4], data: &[u8]) {
    file.extend((data.len() as u32).to_be_bytes());
    let from = file.len();
    file.extend_from_slice(name);
    file.extend_from_slice(data);
    let sum = crc32(&file[from..]);
    file.extend(sum.to_be_bytes());
}

fn crc32(bytes: &[u8]) -> u32 {
    !bytes.iter().fold(!0, |crc, &byte| {
        (0..8).fold(crc ^ byte as u32, |c, _| if c & 1 == 1 { c >> 1 ^ 0xedb8_8320 } else { c >> 1 })
    })
}
