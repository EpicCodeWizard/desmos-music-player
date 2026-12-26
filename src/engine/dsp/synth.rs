//! What Desmos's Audio Trace sounds like, as far as its limits matter here.

use std::f64::consts::TAU;

use rayon::prelude::*;

use super::simd::on_best_cpu;
use crate::engine::types::Line;

/// Pitch updates per second.
pub const TICKS: usize = 250;
/// Desmos: the pitch at the bottom of the graph.
pub const BASE_HZ: f64 = 330.0;
/// Desmos: smoothing of the volume, in seconds.
pub const EASE: f64 = 0.0015;

/// Desmos's waveform where x < 0, which leaves out its extra bright layer:
/// (harmonic, strength, phase).
pub const SHAPE: [(f64, f64, f64); 3] = [(1.0, 0.77, 0.0), (2.0, 0.19, 1.57), (3.0, 0.19, 0.0)];

/// Fixed, so every run sounds the same.
pub const PHASES: [f64; 6] = [
    3.2158701122134374, 5.971939531762716, 0.9057815605287021, 5.960540267916768, 1.9592947975887585, 2.659838524324996,
];

/// A full-level line peaks at 0.57, and how the lines' phases add up is down to chance.
pub fn line_volume(count: usize) -> f64 {
    ((9.8 / (0.57 * count.max(1) as f64)).floor() / 10.0).clamp(0.1, 1.0)
}

/// The tick a time falls on.
pub fn tick(seconds: f64) -> usize {
    (seconds / (1.0 / TICKS as f64)).round_ties_even() as usize
}

/// The height of a line at every tick; NaN where it is silent.
fn raster(line: &Line, size: usize) -> Vec<f64> {
    let mut out = vec![f64::NAN; size];
    for piece in line {
        let (from, to) = (tick(piece.start).min(size), tick(piece.end).min(size));
        if from < to {
            out[from..to].fill(piece.height);
        }
    }
    out
}

/// Samples worked on together.
const WIDE: usize = 8;

/// Adds a sine whose level moves from `goal + extra` to `goal`.
#[inline(always)]
fn sine_body(out: &mut [f32], angle: f64, turn: f64, goal: f64, mut extra: f64, ease: f64) {
    let (mut s, mut c, mut level) = ([0.0; WIDE], [0.0; WIDE], [0.0; WIDE]);
    for i in 0..WIDE {
        (s[i], c[i]) = (angle + turn * i as f64).sin_cos();
        level[i] = extra;
        extra *= ease;
    }
    let (ds, dc) = (turn * WIDE as f64).sin_cos();
    let fall = ease.powi(WIDE as i32);
    for part in out.chunks_mut(WIDE) {
        for ((o, s), level) in part.iter_mut().zip(&s).zip(&level) {
            *o += (s * (goal + level)) as f32;
        }
        for i in 0..WIDE {
            let next = s[i] * dc + c[i] * ds;
            c[i] = c[i] * dc - s[i] * ds;
            s[i] = next;
            level[i] *= fall;
        }
    }
}
on_best_cpu!(fn add_sine(out: &mut [f32], angle: f64, turn: f64, goal: f64, extra: f64, ease: f64) = sine_body, sine_body);

/// Simulates Audio Trace: every line at full level, silent below the screen.
pub fn play_lines(lines: &[Line], seconds: f64, rate: u32) -> Vec<f32> {
    let samples = (seconds * rate as f64).round() as usize;
    let size = (samples as f64 / rate as f64 * TICKS as f64).ceil() as usize;
    let edge = |tick: usize| (tick as f64 * rate as f64 / TICKS as f64).round_ties_even() as usize;
    let ease = (-1.0 / (EASE * rate as f64)).exp();
    let drawn: Vec<Vec<f64>> = lines.iter().map(|line| raster(line, size)).collect();

    // each thread makes a stretch of the sound; where the sines are by then is quick to work out
    let voices: Vec<(usize, usize)> = (0..lines.len()).flat_map(|line| (0..SHAPE.len()).map(move |h| (line, h))).collect();
    let mut out = vec![0.0f32; samples];
    let long = 64;
    let mut stretches = Vec::new();
    let mut rest = &mut out[..];
    for from in (0..size).step_by(long) {
        let to = (from + long).min(size);
        let (part, after) = rest.split_at_mut((edge(to).min(samples)) - edge(from).min(samples));
        stretches.push((from, to, part));
        rest = after;
    }
    // where every sine starts each stretch: its angle and level
    let starts: Vec<Vec<(f64, f64)>> = voices
        .par_iter()
        .map(|&(line, h)| {
            let (harmonic, strength, phase) = SHAPE[h];
            let mut at = (PHASES[line % PHASES.len()] * harmonic + phase, 0.0);
            let mut starts = Vec::with_capacity(size / long + 1);
            for (t, &height) in drawn[line].iter().enumerate() {
                if t % long == 0 {
                    starts.push(at);
                }
                let count = edge(t + 1) - edge(t);
                at = after_tick(at, height, harmonic, strength, count, ease, rate);
            }
            starts
        })
        .collect();
    let volume = line_volume(lines.len()) as f32;
    stretches.into_par_iter().enumerate().for_each(|(i, (from, to, part))| {
        for (&(line, h), starts) in voices.iter().zip(&starts) {
            let (harmonic, strength, _) = SHAPE[h];
            let mut at = starts[i];
            for t in from..to {
                let (a, b) = (edge(t) - edge(from), edge(t + 1) - edge(from));
                let height = drawn[line][t];
                let goal = if height.is_nan() { 0.0 } else { 0.5 * strength };
                if goal > 0.0 || at.1 > 1e-6 {
                    let end = b.min(part.len());
                    add_sine(&mut part[a.min(end)..end], at.0, turn(height, harmonic, rate), goal, at.1 - goal, ease);
                }
                at = after_tick(at, height, harmonic, strength, b - a, ease, rate);
            }
        }
        part.iter_mut().for_each(|v| *v *= volume);
    });
    out
}

/// The angle and level of a sine after one tick of `count` samples.
fn after_tick(at: (f64, f64), height: f64, harmonic: f64, strength: f64, count: usize, ease: f64, rate: u32) -> (f64, f64) {
    let (angle, mut level) = at;
    let goal = if height.is_nan() { 0.0 } else { 0.5 * strength };
    if goal > 0.0 || level > 1e-6 {
        level = goal + (level - goal) * ease.powi(count as i32);
    }
    ((angle + turn(height, harmonic, rate) * count as f64) % TAU, level)
}

/// How far a sine turns per sample. A silent line turns as if it was at the bottom.
fn turn(height: f64, harmonic: f64, rate: u32) -> f64 {
    let height = if height.is_nan() { 0.0 } else { height };
    TAU * BASE_HZ * (height / 12.0).exp2() * harmonic / rate as f64
}
