//! Compares the engine with reference results of the Python version, and times it.
//!
//!     engine_check <reference folder> parts <song>
//!     engine_check <reference folder> whole <song> [threads] [keep]
//!     engine_check <reference folder> edges

use player::engine::convert::convert;
use player::engine::fit::Fit;
use player::engine::lines::Melodies;
use player::engine::score::{Catch, Contour};
use player::engine::tune::{Reader, WAYS, bands, finalists, find_line, tones_struck};
use player::engine::types::{BINS, Event, Grid, Note, PITCHES, Piece, SPAN, SR};
use rayon::prelude::*;
use serde_json::Value;
use std::sync::Mutex;
use std::sync::atomic::AtomicBool;
use std::time::Instant;

fn floats(path: &str) -> Vec<f32> {
    let bytes = std::fs::read(path).unwrap_or_else(|e| panic!("{path}: {e}"));
    bytes.chunks_exact(4).map(|b| f32::from_le_bytes([b[0], b[1], b[2], b[3]])).collect()
}

fn json(path: &str) -> Value {
    serde_json::from_slice(&std::fs::read(path).unwrap_or_else(|e| panic!("{path}: {e}"))).unwrap()
}

fn list(value: &Value) -> &[Value] {
    value.as_array().map_or(&[], Vec::as_slice)
}

fn same_notes(notes: &[Note], wanted: &Value) -> bool {
    let wanted = list(wanted);
    let same = |(n, w): (&Note, &Value)| {
        let w = |i: usize| w[i].as_f64().unwrap();
        f64::from(n.start) == w(0)
            && f64::from(n.end) == w(1)
            && n.pitch == w(2)
            && (n.strength - w(3)).abs() < 1e-5 * w(3).abs() + 1e-9
    };
    notes.len() == wanted.len() && notes.iter().zip(wanted).all(same)
}

/// The tune finding alone, fed with the reference's own pictures of the sound.
fn parts(folder: &str, song: &str) {
    let grid = |name: &str, cols| Grid { cols, data: floats(&format!("{folder}/ref/{song}_{name}.f32")) };
    let (attention, spectrum, strength) = (grid("A", PITCHES), grid("x", BINS), grid("S", PITCHES));
    let wanted = json(&format!("{folder}/ref/{song}.json"));
    let all = json(&format!("{folder}/jstest2/ref2/{song}.json"));

    let start = Instant::now();
    let line = find_line(&attention, &spectrum).expect("a tune");
    let line_time = start.elapsed();
    let path = list(&wanted["path"]).iter().enumerate();
    let off = path.filter(|(t, p)| p.as_i64() != Some(if line.on[*t] { i64::from(line.path[*t]) } else { -1 }));
    let struck = tones_struck(&attention, &line);
    let reference = grid("struck", 12);
    let error = struck.data.iter().zip(&reference.data).map(|(a, b)| (a - b).abs()).fold(0.0, f32::max);
    println!("{song}: line found in {line_time:.2?}, all in {:.2?}", start.elapsed());
    println!("  path differs at {} steps, struck by {error:.1e}", off.count());

    let start = Instant::now();
    let (contour, catch) = (Contour::new(&line), Catch::new(&struck, 1));
    println!("  scoring set up in {:.2?}, heard at most {:.2}", start.elapsed(), contour.limit);
    let reader = Reader {
        attention: &attention,
        spectrum: &spectrum,
        strength: &strength,
        contour: &contour,
        catch: &catch,
        known: Default::default(),
    };
    let start = Instant::now();
    let readings: Vec<_> = bands(&line, None).par_iter().flat_map_iter(|&band| reader.read(band, &WAYS)).collect();
    let (time, unique) = (start.elapsed(), reader.known.lock().unwrap().len());
    println!("  {} readings in {time:.2?}, {unique} differ", 3 * readings.len());
    assert_eq!(all["tried"].as_u64(), Some(3 * readings.len() as u64));

    let mut ranked: Vec<_> =
        readings.iter().flat_map(|r| Fit::ALL.iter().zip(r.scores()).map(move |(fit, score)| (score, fit, r))).collect();
    ranked.sort_by(|a, b| b.0.total_cmp(&a.0));
    let (mut worst, mut other, mut first) = (0f64, 0, None);
    for (i, ((score, fit, r), w)) in ranked.iter().zip(list(&all["all"])).enumerate() {
        worst = worst.max((score - w[0].as_f64().unwrap()).abs());
        if w[1].as_str() != Some(fit.name()) || !same_notes(&r.notes, &w[3]) {
            other += 1;
            first.get_or_insert(i);
        }
    }
    println!("  scores within {worst:.1e} by rank, {other} other readings, first at {first:?}");

    let kept = std::fs::read(format!("{folder}/jstest2/ref2/keep.json")).unwrap();
    let kept: Value = serde_json::from_slice(&kept).unwrap();
    for keep in [0.6, 0.9] {
        let wanted = list(&kept[format!("{song} {keep} r")]);
        let found: Vec<_> = bands(&line, Some(keep)).into_iter().flat_map(|band| reader.read(band, &WAYS)).collect();
        let mut scores: Vec<f64> = found.iter().flat_map(|r| r.scores()).collect();
        scores.sort_by(|a, b| b.total_cmp(a));
        let worst = scores.iter().zip(wanted).map(|(a, b)| (a - b[0].as_f64().unwrap()).abs()).fold(0.0, f64::max);
        println!("  keep {keep}: {} readings, wanted {}, within {worst:.1e}", scores.len(), wanted.len());
    }

    let start = Instant::now();
    for r in &readings {
        for fit in Fit::ALL {
            std::hint::black_box(player::engine::score::quick_score(&contour, &catch, &r.notes, fit));
        }
    }
    println!("  {:.1} us per quick score", start.elapsed().as_secs_f64() * 1e6 / (3 * readings.len()) as f64);
    let start = Instant::now();
    let best = finalists(readings.clone(), &contour, &catch);
    println!("  {} finalists in {:.2?}", best.len(), start.elapsed());

    let (full, fit) = (&ranked[0].2.notes, *ranked[0].1);
    let start = Instant::now();
    let melodies = Melodies::new(&attention, &contour, full, fit);
    println!("  melodies in {:.2?}", start.elapsed());
    for count in 2..=6 {
        let start = Instant::now();
        let choices = melodies.choose(&Catch::new(&struck, count), count);
        let time = start.elapsed();
        let wanted = list(&all["tune"][count.to_string()]["top"]);
        let mut wrong = usize::from(choices.len() != wanted.len());
        for (c, w) in choices.iter().zip(wanted) {
            let details: Vec<f64> = list(&w["details"]).iter().map(|d| d.as_f64().unwrap()).collect();
            let mine: Vec<f64> = (0..count)
                .map(|i| {
                    let d = c.details[i] as usize;
                    if i == 0 { player::engine::notes::DETAILS[d] } else { player::engine::lines::HARMONY_DETAILS[d] }
                })
                .collect();
            let melody = &melodies.melodies[c.melody].arrangement;
            let lines = melody.lines(&c.details[1..]);
            let same_lines = lines.len() == list(&w["lines"]).len()
                && lines.iter().zip(list(&w["lines"])).all(|(a, b)| {
                    a.len() == list(b).len()
                        && a.iter().zip(list(b)).all(|(p, q)| {
                            [p.start, p.end, p.height]
                                .iter()
                                .enumerate()
                                .all(|(i, v)| (v - q[i].as_f64().unwrap()).abs() < 1e-9)
                        })
                });
            if details != mine || !same_notes(&melody.tune, &w["tune"]) || !same_lines {
                wrong += 1;
            }
        }
        println!("  {count} lines: {} choices, {wrong} differ, {time:.2?}", choices.len());
    }
}

/// Seconds of processor time and the most memory used so far, in MB.
#[cfg(windows)]
fn usage() -> (f64, f64) {
    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn GetCurrentProcess() -> isize;
        fn GetProcessTimes(process: isize, made: *mut u64, gone: *mut u64, kernel: *mut u64, user: *mut u64) -> i32;
        fn K32GetProcessMemoryInfo(process: isize, counters: *mut usize, size: u32) -> i32;
    }
    let (mut times, mut memory) = ([0u64; 4], [0usize; 9]);
    let [made, gone, kernel, user] = &mut times;
    // SAFETY: plain system calls that fill in the buffers given, whose sizes match
    unsafe {
        GetProcessTimes(GetCurrentProcess(), made, gone, kernel, user);
        K32GetProcessMemoryInfo(GetCurrentProcess(), memory.as_mut_ptr(), size_of_val(&memory) as u32);
    }
    ((times[2] + times[3]) as f64 / 1e7, memory[1] as f64 / 1e6)
}

#[cfg(not(windows))]
fn usage() -> (f64, f64) {
    (f64::NAN, f64::NAN)
}

/// A whole conversion against the final result of the Python version.
fn whole(folder: &str, song: &str, threads: usize, keep: Option<f64>) {
    rayon::ThreadPoolBuilder::new().num_threads(threads).build_global().unwrap();
    let samples = floats(&format!("{folder}/jstest/{song}_in.f32"));
    let start = Instant::now();
    let events = Mutex::new([0usize; 4]);
    type Stage = (String, f32, f64, (f64, f64));
    let stages: Mutex<Vec<Stage>> = Mutex::default();
    let watch = |event: Event| match event {
        Event::Progress { done, message } => {
            let mut stages = stages.lock().unwrap();
            if stages.last().is_none_or(|s| s.0 != message) {
                stages.push((message.to_string(), done, start.elapsed().as_secs_f64(), usage()));
            }
        }
        Event::Spectrum { .. } | Event::Round { .. } => events.lock().unwrap()[0] += 1,
        Event::Reading { .. } => events.lock().unwrap()[1] += 1,
        Event::Played { .. } => events.lock().unwrap()[2] += 1,
        Event::Harmony { .. } => events.lock().unwrap()[3] += 1,
    };
    let (cpu, before) = usage();
    let result = convert(&samples, keep, &watch, &AtomicBool::new(false));
    let time = start.elapsed().as_secs_f64();
    let (after, peak) = usage();
    let cpu = after - cpu;
    println!("{song}: {threads} threads (0 is all), {time:.3} s, {cpu:.2} s CPU, peak {peak:.0} MB ({before:.0} before)");
    if std::env::var_os("STAGES").is_some() {
        stages.into_inner().unwrap().iter().for_each(|(m, done, t, (cpu, mb))| println!("  {t:.3} s {cpu:.2} s CPU {mb:.0} MB {done:.3} {m}"));
        println!("  events {:?}", events.into_inner().unwrap());
    }
    let song_made = match result {
        Ok(song) => song,
        Err(message) => return println!("  {message}"),
    };
    if keep.is_some() {
        for v in &song_made.versions {
            println!("  {}%, detail {}, {} pieces", v.accuracy, v.detail, v.auto[0].len());
        }
        return;
    }

    let wanted = json(&format!("{folder}/n5_{song}/r.json"));
    let versions = list(&wanted["versions"]);
    println!("  {} versions, wanted {}", song_made.versions.len(), versions.len());
    for (mine, wanted) in song_made.versions.iter().zip(versions) {
        let lines = list(&wanted["plot"]["lines"]);
        let close = |a: f64, b: &Value, by: f64| (a - b.as_f64().unwrap()).abs() < by;
        let same = |(p, q): (&Piece, &Value)| {
            close(p.start, &q[0], 1e-3) && close(p.end, &q[1], 1e-3) && close(p.height / 12.0, &q[2], 1e-4)
        };
        let equal = mine.auto.len() == lines.len()
            && mine.auto.iter().zip(lines).all(|(a, b)| {
                a.len() == list(b).len() && a.iter().zip(list(b)).all(same)
            });
        println!(
            "  {} lines: {}% ({}%), detail {} ({}), best {} ({}), {} shapes, graph {}",
            mine.auto.len(),
            mine.accuracy,
            wanted["accuracy"],
            mine.detail,
            wanted["detail"],
            mine.best,
            wanted["best"],
            mine.shapes.len(),
            if equal { "equal" } else { "DIFFERENT" }
        );
    }
}

/// Sounds that are easy to get wrong.
fn edges(folder: &str) {
    let mut seed = 1u32;
    let mut noise = |loud: f32| {
        seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
        loud * (seed as f32 / u32::MAX as f32 - 0.5)
    };
    let tone = |t: usize| (t as f32 * 440.0 * std::f32::consts::TAU / SR as f32).sin() * 0.9;
    let ode = floats(&format!("{folder}/jstest/ode_in.f32"));
    let peaks = Mutex::new(Vec::new());
    let watch_peak = |event: Event| {
        if let Event::Progress { done, .. } = event {
            peaks.lock().unwrap().push((done, usage().1));
        }
    };
    let cases = [
        ("nothing", Vec::new()),
        ("one sample", vec![0.5]),
        ("0.1 s of a tone", (0..SR / 10).map(tone).collect()),
        ("2 s of silence", vec![0.0; 2 * SR]),
        ("3 s of faint noise", (0..3 * SR).map(|_| noise(1e-4)).collect()),
        ("3 s of loud noise", (0..3 * SR).map(|_| noise(1.8)).collect()),
        ("one note", (0..2 * SR).map(|t| tone(t) * (-(t as f32) / 20_000.0).exp()).collect()),
        ("a steady tone", (0..5 * SR).map(tone).collect()),
        ("160 s of music", ode.iter().copied().cycle().take(160 * SR).collect()),
    ];
    for (name, samples) in cases {
        let start = Instant::now();
        match convert(&samples, None, &watch_peak, &AtomicBool::new(false)) {
            Ok(song) => {
                let scores: Vec<f64> = song.versions.iter().map(|v| v.accuracy).collect();
                let valid = song.versions.iter().all(|v| {
                    v.levels.len() == 101
                        && v.levels.iter().all(|&l| usize::from(l) < v.shapes.len())
                        && v.shapes.iter().flatten().flatten().all(|p| {
                            let in_time = p.end > p.start && p.start >= 0.0 && p.end <= song.seconds + 0.02;
                            in_time && (0.0..=SPAN).contains(&p.height)
                        })
                });
                println!("{name}: {:.2?}, {scores:?}, valid {valid}", start.elapsed());
            }
            Err(message) => println!("{name}: {:.2?}, {message}", start.elapsed()),
        }
        let mut peaks = std::mem::take(&mut *peaks.lock().unwrap());
        peaks.dedup_by_key(|p| p.1 as u32 / 20);
        println!("  peak {:.0} MB, growing at {peaks:.2?}", usage().1);
    }
    let cancelled = AtomicBool::new(false);
    let start = Instant::now();
    let stopped = Mutex::new(None);
    let watch = |event: Event| {
        if let Event::Reading { .. } = event {
            stopped.lock().unwrap().get_or_insert_with(|| start.elapsed());
            cancelled.store(true, std::sync::atomic::Ordering::Relaxed);
        }
    };
    let result = convert(&ode, None, &watch, &cancelled);
    let late = start.elapsed() - stopped.lock().unwrap().unwrap_or_default();
    println!("cancelled: {:?}, {late:.2?} later", result.err());
}

fn main() {
    let args: Vec<String> = std::env::args().collect();
    match args.iter().map(String::as_str).collect::<Vec<_>>()[..] {
        [_, folder, "parts", song] => parts(folder, song),
        [_, folder, "edges"] => edges(folder),
        [_, folder, "whole", song, ref rest @ ..] => {
            let threads = rest.first().map_or(0, |n| n.parse().unwrap());
            whole(folder, song, threads, rest.get(1).map(|keep| keep.parse().unwrap()));
        }
        _ => eprintln!("engine_check <folder> parts|whole|edges [song] [threads] [keep]"),
    }
}
