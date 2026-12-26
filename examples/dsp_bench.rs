//! Times each stage and checks it against values from the Python version:
//! `cargo run --release --example dsp_bench -- <folder> <song> [exact]`
//!
//! The folder holds jstest/<song>_in.f32 (the sound), ref/<song>_{S,X,A,y}.f32, and
//! dsp/<song>.{cand,best,paths} (arrangements to listen to, the one that ref y plays, and
//! lines through ref A).
//! With `exact`, listening is compared with the version without shortcuts.

use std::alloc::{GlobalAlloc, Layout, System};
use std::sync::atomic::{AtomicUsize, Ordering::Relaxed};
use std::time::Instant;

use player::engine::dsp::*;
use player::engine::types::*;
use rayon::prelude::*;

/// Keeps count of memory in use.
struct Counting;
static NOW: AtomicUsize = AtomicUsize::new(0);
static PEAK: AtomicUsize = AtomicUsize::new(0);

// SAFETY: hands everything to the system's allocator
unsafe impl GlobalAlloc for Counting {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        PEAK.fetch_max(NOW.fetch_add(layout.size(), Relaxed) + layout.size(), Relaxed);
        unsafe { System.alloc(layout) }
    }
    unsafe fn alloc_zeroed(&self, layout: Layout) -> *mut u8 {
        PEAK.fetch_max(NOW.fetch_add(layout.size(), Relaxed) + layout.size(), Relaxed);
        unsafe { System.alloc_zeroed(layout) }
    }
    unsafe fn dealloc(&self, at: *mut u8, layout: Layout) {
        NOW.fetch_sub(layout.size(), Relaxed);
        unsafe { System.dealloc(at, layout) }
    }
}
#[global_allocator]
static MEMORY: Counting = Counting;

/// Runs a stage with one thread and with all, and prints its time and extra memory.
fn stage<T: Send>(name: &str, run: impl Fn() -> T + Sync) -> T {
    let one = rayon::ThreadPoolBuilder::new().num_threads(1).build().unwrap();
    let time = |wide: bool| {
        let (mut best, mut memory, mut kept) = (f64::MAX, 0, None);
        for _ in 0..3 {
            drop(kept.take());
            let before = NOW.load(Relaxed);
            PEAK.store(before, Relaxed);
            let start = Instant::now();
            kept = Some(if wide { run() } else { one.install(&run) });
            best = best.min(start.elapsed().as_secs_f64() * 1000.0);
            memory = PEAK.load(Relaxed) - before;
        }
        (best, memory as f64 / 1e6, kept.unwrap())
    };
    let (slow, small, _) = time(false);
    let (fast, large, out) = time(true);
    println!("  {name:<28} 1 thread {slow:8.1} ms {small:6.1} MB   all {fast:7.1} ms {large:6.1} MB");
    out
}

fn floats(path: String) -> Vec<f32> {
    let bytes = std::fs::read(&path).unwrap_or_else(|e| panic!("{path}: {e}"));
    bytes.chunks_exact(4).map(|b| f32::from_le_bytes(b.try_into().unwrap())).collect()
}

fn compare(name: &str, got: &[f32], want: &[f32], cols: usize) {
    let top = want.iter().copied().fold(0.0, f32::max);
    let (mut worst, mut own) = (0.0f32, 0.0f32);
    for (g, w) in got.chunks(cols).zip(want.chunks(cols)) {
        let off = g.iter().zip(w).map(|(a, b)| (a - b).abs()).fold(0.0, f32::max);
        let peak = w.iter().copied().fold(0.0, f32::max);
        worst = worst.max(off);
        if peak > top * 1e-3 {
            own = own.max(off / peak);
        }
    }
    println!("  {name:<28} off by at most {:.1e} of the top, {own:.1e} of a step's own top", worst / top);
}

struct Tune {
    path: Vec<i32>,
    power: Vec<f64>,
}

/// The score of tracer.py: how much of the tune's movement survives, 0 to 100.
fn contour(tune: &Tune, heard: &Option<Curve>) -> f64 {
    let Some(heard) = heard else { return 0.0 };
    let (mut good, mut total) = (0.0, 0.0);
    for lag in (5..201).step_by(5) {
        for a in 0..tune.path.len().saturating_sub(lag) {
            let b = a + lag;
            if tune.path[a] < 0 || tune.path[b] < 0 {
                continue;
            }
            let w = (tune.power[a] * tune.power[b]).powf(0.25) * (-(lag as f64) * 0.01).exp();
            total += w;
            if !heard.on[a] || !heard.on[b] {
                continue;
            }
            let want = (tune.path[b] - tune.path[a]) as f64 / PER as f64;
            let got = (heard.path[b] as f64 - heard.path[a] as f64) / PER as f64;
            let (g, h) = (got.abs(), want.abs());
            good += w * if (got - want).abs() < 0.35 {
                1.0
            } else if h < 0.5 || got == 0.0 {
                0.0
            } else if got * want < 0.0 {
                -0.66
            } else {
                0.66 * (g.min(h) / g.max(h).max(1e-6)).sqrt() * (1.0 - (-(g / 0.4).powi(2)).exp())
            };
        }
    }
    (100.0 * good / f64::max(total, 1e-9)).max(0.0)
}

fn differing(curve: &Option<Curve>, path: &[i32]) -> usize {
    let Some(c) = curve else { return path.len() };
    path.iter().zip(c.on.iter().zip(&c.path)).filter(|(want, (on, p))| **want != if **on { **p as i32 } else { -1 }).count()
}

fn read_tune(lines: &mut std::str::Lines, steps: usize) -> Tune {
    let row = |line: &str| {
        let (p, w) = line.split_once(' ').unwrap();
        (p.parse::<i32>().unwrap(), w.parse::<f64>().unwrap())
    };
    let (path, power) = lines.take(steps).map(row).unzip();
    Tune { path, power }
}

fn read_line(line: &str) -> Line {
    let v: Vec<f64> = line.split(' ').map(|v| v.parse().unwrap()).collect();
    v.chunks(3).map(|p| Piece { start: p[0], end: p[1], height: p[2] }).collect()
}

/// Arrangements to listen to, each with what its score is multiplied by.
fn read_options(lines: &mut std::str::Lines) -> Vec<(f64, Vec<Line>)> {
    let count: usize = lines.next().unwrap().parse().unwrap();
    (0..count)
        .map(|_| {
            let (n, share) = lines.next().unwrap().split_once(' ').unwrap();
            (share.parse().unwrap(), lines.take(n.parse().unwrap()).map(read_line).collect())
        })
        .collect()
}

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let (root, song) = (&args[0], &args[1]);
    let sound = floats(format!("{root}/jstest/{song}_in.f32"));
    let reference = |k: &str| floats(format!("{root}/ref/{song}_{k}.f32"));
    println!("{song}: {:.1} s, {} threads", sound.len() as f64 / SR as f64, rayon::current_num_threads());

    let found = stage("analyze", || analyze(&sound, &|_| ()));
    let steps = found.strength.steps();
    let text = std::fs::read_to_string(format!("{root}/dsp/{song}.cand")).unwrap();
    let mut lines = text.lines();
    let mut head = lines.next().unwrap().split(' ');
    assert_eq!(head.next().unwrap().parse::<usize>().unwrap(), steps);
    println!("  explained {:.6}, reference {}", found.explained, head.next().unwrap());
    compare("spectrum", &found.spectrum.data, &reference("X"), BINS);
    compare("strength", &found.strength.data, &reference("S"), PITCHES);
    let known = Grid { cols: PITCHES, data: reference("A") };
    let own = stage("attention", || attention(&found.strength));
    compare("attention", &own.data, &known.data, PITCHES);

    let paths = std::fs::read_to_string(format!("{root}/dsp/{song}.paths")).unwrap();
    let mut wanted = paths.lines().skip(1);
    let mut cases = Vec::new();
    let ints = |line: &str| -> Vec<i32> { line.split(' ').map(|v| v.parse().unwrap()).collect() };
    for _ in 0..45 {
        let place: Vec<f64> = wanted.next().unwrap().split(' ').map(|v| v.parse().unwrap()).collect();
        cases.push((place[0] as usize, place[1] as usize, (place[2] as f32, place[3] as f32), ints(wanted.next().unwrap())));
    }
    for (name, grid) in [("reference attention", &known), ("own attention", &own)] {
        let mut wrong = 0;
        for group in cases.chunk_by(|a, b| (a.0, a.1) == (b.0, b.1)) {
            let settings: Vec<(f32, f32)> = group.iter().map(|c| c.2).collect();
            let curves = find_curves(grid, group[0].0, group[0].1, &settings);
            wrong += curves.iter().zip(group).map(|(c, g)| differing(c, &g.3)).sum::<usize>();
        }
        println!("  45 lines through {name}: {wrong} of {} steps differ", 45 * steps);
    }
    let settings: Vec<(f32, f32)> = [0.06, 0.12, 0.22].iter().flat_map(|&q| [0.4, 0.8, 1.6].map(|j| (q, j))).collect();
    stage("find_curve, everywhere", || find_curve(&own, 0, PITCHES, 0.12, 0.8));
    stage("find_curves, 45 bands x 9", || {
        (0..45).into_par_iter().map(|i| find_curves(&own, i, 60 + 10 * (i % 19), &settings).len()).sum::<usize>()
    });

    let tune = read_tune(&mut lines, steps);
    let options = read_options(&mut lines);
    let count = options.len();

    let seconds = sound.len() as f64 / SR as f64;
    let y = reference("y");
    let best = read_line(&std::fs::read_to_string(format!("{root}/dsp/{song}.best")).unwrap());
    let played = stage("play_lines", || play_lines(std::slice::from_ref(&best), seconds, SR as u32));
    let off = played.iter().zip(&y).map(|(a, b)| (a - b).abs()).fold(0.0, f32::max);
    println!("  sound                        {} samples like the reference: {}, off by at most {off:.1e}", played.len(), played.len() == y.len());
    let heard = listen_exactly(&y, steps);
    println!("  exact listening to the reference sound: {} steps differ", differing(&heard, &ints(wanted.next().unwrap())));

    let heard = stage(&format!("listen to {count} arrangements"), || {
        let listener = Listener::new(steps);
        options.par_iter().map(|(_, lines)| listener.listen(lines)).collect::<Vec<_>>()
    });
    if args.len() > 2 {
        let start = Instant::now();
        let exact: Vec<f64> = options.iter().map(|(_, l)| contour(&tune, &listen_exactly(&play_lines(l, seconds, SR as u32), steps))).collect();
        println!("  exact listening took {:.0} ms", start.elapsed().as_secs_f64() * 1000.0);
        let quick: Vec<f64> = heard.iter().map(|h| contour(&tune, h)).collect();
        let best = |scores: &[f64], from: usize, to: usize| {
            (from..to).max_by(|&a, &b| (scores[a] * options[a].0).total_cmp(&(scores[b] * options[b].0)).then(b.cmp(&a))).unwrap()
        };
        for (i, (q, e)) in quick.iter().zip(&exact).enumerate() {
            println!("    {i:2} lines {} exact {e:7.3} quick {q:7.3} off {:+.3}", options[i].1.len(), q - e);
        }
        let worst = quick.iter().zip(&exact).map(|(q, e)| (q - e).abs()).fold(0.0, f64::max);
        println!("  worst {worst:.3}");
        let mut from = 0;
        for group in options.chunk_by(|a, b| a.1.len() == b.1.len()) {
            let (e, q) = (best(&exact, from, from + group.len()), best(&quick, from, from + group.len()));
            println!("  {} lines: exact picks {e}, quick picks {q}", group[0].1.len());
            from += group.len();
        }
    }
}
