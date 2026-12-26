//! How a listener would hear an arrangement.
//!
//! The straight way is to make the sound, take its spectrum, and find the notes in it, for
//! every step. But a step only depends on the pieces of line around it, and those repeat: held
//! notes sound the same all along, songs repeat themselves, and the arrangements that are
//! compared share most of their notes. So each different moment is worked out once.

use std::collections::HashMap;
use std::f64::consts::TAU;
use std::hash::{BuildHasher, Hasher};
use std::sync::{Arc, Mutex, OnceLock};

use rayon::prelude::*;
use rustfft::{Fft as Transform, FftPlanner, num_complex::Complex32};

use super::analyze::loud;
use super::attention::{Ear, attention};
use super::fit::{Fit, LANES, Plan, Shapes};
use super::path::find_curve;
use super::simd::{larger, on_best_cpu};
use super::spectrum::{Analyzer, bin_hz, centre, hann, hearing_weight};
use super::synth::{BASE_HZ, EASE, PHASES, SHAPE, TICKS, tick};
use crate::engine::types::{BINS, Curve, Grid, Line, PER, PITCHES, SR};

/// Rounds of the fit.
const ROUNDS: u32 = 60;
/// The same, but once the fit has settled in, every second round counts double. The plain round
/// after it takes back what went too far.
const STRIDES: [u32; 42] = {
    let mut out = [1; 42];
    let mut i = 6;
    while i < 42 {
        out[i] = 2;
        i += 2;
    }
    out
};
/// Nothing sounds above this.
const HIGHEST: f64 = 2700.0;
/// The silence up to here still tells the fit which notes are not there. Higher bins are left out.
const SILENT_TO: f64 = 3500.0;
/// The bin where Audio Trace's screen starts, and the bins on it.
const SCREEN: usize = 155;
const HEIGHT: usize = 12 * PER;
/// Pitches above the screen matter while finding notes, but not after.
const KEPT: usize = SCREEN + HEIGHT + 5;

/// Samples on each side of a step that can be heard in it.
const REACH: i32 = 4096;
/// Changes further away than this only touch notes far below the ones played.
const NEAR: i32 = 2048;
/// How finely the waves are placed, for one line and for several. It decides how overtones that
/// are close to each other add up. One line has them only where notes change, but several lines
/// have them all the time.
const ANGLES: [f64; 2] = [8.0, 256.0];
/// Level of a line that is on.
const LEVEL: f32 = 0.5;
/// How many samples Desmos takes to ease the level.
const FADE: f32 = (EASE * SR as f64) as f32;
/// Moments to remember at most, about 50 MB. That is several minutes of music.
const MOST: usize = 60_000;
/// Every how many samples the sound is made. Its highest overtone is below 2000 Hz.
const GAP: usize = 8;
const NFFT: usize = 16384 / GAP;
const POINTS: usize = 2 * REACH as usize / GAP;

/// A flat piece of a line, in samples from the step being heard.
#[derive(Clone, Copy, PartialEq)]
struct Part {
    line: u16,
    from: i32,
    to: i32,
    height: f64,
    /// How far its wave goes per sample, in turns.
    turn: f64,
    /// Where the wave is at `from`, in turns.
    angle: f64,
}

/// Strength of the lowest `KEPT` pitches at one moment.
type Notes = Box<[f32; KEPT]>;
/// Notes that some thread is finding, or has found.
type Heard = Arc<OnceLock<Notes>>;

pub struct Listener {
    steps: usize,
    tools: Tools,
    known: Mutex<HashMap<u64, Heard, PlainHash>>,
    /// Work space not in use right now.
    spare: Mutex<Vec<Work>>,
}

/// The keys are already hashes.
#[derive(Default, Clone, Copy)]
struct PlainHash;
impl BuildHasher for PlainHash {
    type Hasher = Plain;
    fn build_hasher(&self) -> Plain {
        Plain(0)
    }
}
struct Plain(u64);
impl Hasher for Plain {
    fn finish(&self) -> u64 {
        self.0
    }
    fn write(&mut self, _: &[u8]) {}
    fn write_u64(&mut self, v: u64) {
        self.0 = v;
    }
}

/// Memory reused from moment to moment.
struct Work {
    fit: Fit,
    spectra: Vec<f32>,
    wave: Vec<Complex32>,
    scratch: Vec<Complex32>,
}

impl Work {
    fn new(tools: &Tools) -> Self {
        Work {
            fit: Fit::new(&tools.shapes),
            spectra: vec![0.0; LANES * BINS],
            wave: Vec::with_capacity(NFFT),
            scratch: vec![Complex32::default(); tools.fft.get_inplace_scratch_len()],
        }
    }

    fn transform(&mut self, fft: &dyn Transform<f32>, sound: impl Iterator<Item = Complex32>) {
        self.wave.clear();
        self.wave.extend(sound);
        self.wave.resize(NFFT, Complex32::default());
        fft.process_with_scratch(&mut self.wave, &mut self.scratch);
    }

    /// The strength of bins, for the sound in the real part (0) or in the imaginary part (1).
    fn sizes<const PART: usize>(&self, places: &[Place], out: &mut [f32]) {
        let sign = if PART == 0 { 1.0 } else { -1.0 };
        let size = |k: usize| {
            let (z, m) = (self.wave[k], self.wave[NFFT - k]);
            0.5 * ((z.re + sign * m.re).powi(2) + (z.im - sign * m.im).powi(2)).sqrt()
        };
        for (out, place) in out.iter_mut().zip(places) {
            *out = size(place.below) * place.shares[0] + size(place.below + 1) * place.shares[1];
        }
    }
}

/// The two results of the FFT a bin lies between, and its share of each.
struct Place {
    below: usize,
    shares: [f32; 2],
}

struct Tools {
    shapes: Shapes,
    all: Plan,
    fft: Arc<dyn Transform<f32>>,
    /// The three windows the sound is seen through, longest first.
    windows: Vec<[f32; 3]>,
    places: Vec<Place>,
    /// How many bins use the longest window, and how many the one after it.
    low: usize,
    middle: usize,
}

impl Tools {
    fn new() -> Self {
        let shapes = Shapes::new();
        let window = |length: usize, i: usize| {
            let at = (i * GAP) as i32 - REACH + length as i32 / 2;
            let total = 0.5 * (length - 1) as f64;
            if (0..length as i32).contains(&at) { (hann(length, at as usize) * 2.0 * GAP as f64 / total) as f32 } else { 0.0 }
        };
        let windows = (0..POINTS).map(|i| [8192, 4096, 2048].map(|length| window(length, i))).collect();
        let tones: Vec<f64> = (0..BINS).map(|b| bin_hz(b as f64)).take_while(|&hz| hz < HIGHEST).collect();
        let places = tones
            .iter()
            .map(|&hz| {
                let (at, weight) = (hz * (NFFT * GAP) as f64 / SR as f64, hearing_weight(hz));
                Place { below: at as usize, shares: [((1.0 - at.fract()) * weight) as f32, (at.fract() * weight) as f32] }
            })
            .collect();
        let low = tones.partition_point(|&hz| hz < 200.0);
        let middle = tones.partition_point(|&hz| hz < 1000.0) - low;
        let all = Plan::new(&shapes, (0..BINS).take_while(|&b| bin_hz(b as f64) < SILENT_TO).count());
        Tools { shapes, all, fft: FftPlanner::new().plan_fft_forward(NFFT), windows, places, low, middle }
    }

    /// The spectrum of one moment. Sound has no imaginary part, so one FFT does both short
    /// windows. The long one gets its own: shared with another moment, rounding would make the
    /// result depend on which one that is.
    fn spectrum(&self, parts: &[Part], out: &mut [f32], work: &mut Work) {
        let mut sound = [0.0; POINTS];
        for line in parts.chunk_by(|a, b| a.line == b.line) {
            add_line(line, &mut sound);
        }
        let (low, high) = self.places.split_at(self.low);
        let inner = POINTS / 4..POINTS * 3 / 4;
        let (inside, windows) = (&sound[inner.clone()], &self.windows[inner]);
        work.transform(&*self.fft, inside.iter().zip(windows).map(|(s, w)| Complex32::new(s * w[1], s * w[2])));
        let (first, second) = out[self.low..].split_at_mut(self.middle);
        work.sizes::<0>(&high[..self.middle], first);
        work.sizes::<1>(&high[self.middle..], second);
        work.transform(&*self.fft, sound.iter().zip(&self.windows).map(|(s, w)| Complex32::new(s * w[0], 0.0)));
        work.sizes::<0>(low, out);
    }

    /// The notes in some moments. What is found in one does not depend on the others.
    fn hear(&self, moments: &[&[Part]], work: &mut Work) -> Vec<Notes> {
        work.spectra.fill(0.0);
        let mut spectra = std::mem::take(&mut work.spectra);
        for (parts, out) in moments.iter().zip(spectra.chunks_mut(BINS)) {
            self.spectrum(parts, out, work);
        }
        let tops: Vec<f32> = spectra.chunks(BINS).map(|x| x.iter().copied().fold(1e-7, larger)).collect();
        for (x, top) in spectra.chunks_mut(BINS).zip(&tops) {
            x.iter_mut().for_each(|v| *v /= top);
        }
        let fit = &mut work.fit;
        fit.load(spectra.chunks(BINS), 1.0);
        fit.start(&self.shapes, &self.all);
        for stride in STRIDES {
            fit.round(&self.shapes, &self.all, stride);
        }
        work.spectra = spectra;
        let notes = |(lane, top): (usize, &f32)| {
            let mut row = Box::new([0.0; KEPT]);
            work.fit.save(lane, &mut row[..]);
            row.iter_mut().for_each(|v| *v *= top);
            row
        };
        tops.iter().enumerate().take(moments.len()).map(notes).collect()
    }
}

/// Turns per sample of a silent line, whose wave goes on as if at the bottom of the screen.
const IDLE: f64 = BASE_HZ / SR as f64;

fn turns_per_sample(height: f64) -> f64 {
    BASE_HZ * (height / 12.0).exp2() / SR as f64
}

/// Adds the sound of one line.
fn add_line(parts: &[Part], sound: &mut [f32; POINTS]) {
    let index = |at: i32| ((at + REACH + GAP as i32 - 1) / GAP as i32) as usize;
    let mut level = if parts[0].from <= -REACH { LEVEL } else { 0.0 };
    // `goal` is the level the sound moves to; a wave goes on in silence, as if at the bottom
    let mut play = |from: i32, to: i32, angle: f64, turn: f64, goal: f32| {
        let (first, last) = (index(from), index(to));
        let late = (first * GAP) as i32 - REACH - from;
        let extra = (level - goal) * (-late as f32 / FADE).exp();
        level = goal + (level - goal) * (-(to - from) as f32 / FADE).exp();
        if first < last && (goal > 0.0 || extra > 1e-6) {
            add_wave(&mut sound[first..last], (angle + turn * late as f64).fract(), turn * GAP as f64, goal, extra);
        }
    };
    for (i, part) in parts.iter().enumerate() {
        play(part.from, part.to, part.angle, part.turn, LEVEL);
        let next = parts.get(i + 1).map_or(REACH, |p| p.from);
        if part.to < next {
            play(part.to, next, part.angle + part.turn * (part.to - part.from) as f64, IDLE, 0.0);
        }
    }
}

/// Adds Desmos's wave, `angle` and `turn` in whole turns, at a level that moves from
/// `goal + extra` to `goal`.
#[inline(always)]
fn wave_body(out: &mut [f32], angle: f64, turn: f64, goal: f32, extra: f32) {
    let sines = |turns: f64| {
        let (s, c) = (TAU * turns).sin_cos();
        (s as f32, c as f32)
    };
    let (mut s, mut c, mut level) = ([0.0f32; 8], [0.0f32; 8], [0.0f32; 8]);
    let fall = (-(GAP as f32) / FADE).exp();
    let mut now = extra;
    for i in 0..8 {
        (s[i], c[i]) = sines(angle + turn * i as f64);
        level[i] = now;
        now *= fall;
    }
    let ((ds, dc), fall) = (sines(8.0 * turn), fall.powi(8));
    let [(_, one, _), (_, two, _), (_, three, _)] = SHAPE.map(|(h, strength, phase)| (h, strength as f32, phase));
    let (sin_two, cos_two) = (SHAPE[1].2.sin() as f32, SHAPE[1].2.cos() as f32);
    for part in out.chunks_mut(8) {
        let mut wave = [0.0f32; 8];
        for i in 0..8 {
            let (s, c) = (s[i], c[i]);
            // double and triple angles
            let second = 2.0 * s * c * cos_two + (1.0 - 2.0 * s * s) * sin_two;
            let third = s * (3.0 - 4.0 * s * s);
            wave[i] = (one * s + two * second + three * third) * (goal + level[i]);
        }
        for (out, wave) in part.iter_mut().zip(&wave) {
            *out += wave;
        }
        for i in 0..8 {
            (s[i], c[i]) = (s[i] * dc + c[i] * ds, c[i] * dc - s[i] * ds);
            level[i] *= fall;
        }
    }
}
on_best_cpu!(fn add_wave(out: &mut [f32], angle: f64, turn: f64, goal: f32, extra: f32) = wave_body, wave_body);

/// Works out the angles of a line's waves from the pieces alone, given where they are at the
/// step itself. Returns that place, rounded, so that nearly equal moments become equal.
fn settle_waves(parts: &mut [Part], alone: bool) -> u8 {
    let (mut angle, mut middle, mut real) = (0.0, 0.0, 0.0);
    for i in 0..parts.len() {
        let part = parts[i];
        let w = part.turn;
        let next = parts.get(i + 1).map_or(REACH, |p| p.from);
        if i == 0 {
            real = part.angle;
        }
        parts[i].angle = angle;
        middle += w * (part.to.min(0) - part.from.min(0)) as f64 + IDLE * (next.min(0) - part.to.min(0)) as f64;
        angle += w * (part.to - part.from) as f64 + IDLE * (next - part.to) as f64;
    }
    // the wave of a held note looks the same wherever it is
    let held = alone && parts.iter().any(|p| p.from <= -NEAR && p.to >= NEAR);
    let angles = ANGLES[!alone as usize];
    let place = if held { 0.0 } else { ((real + middle).rem_euclid(1.0) * angles).round() % angles };
    parts.iter_mut().for_each(|p| p.angle += place / angles - middle);
    place as u8
}

impl Listener {
    pub fn new(steps: usize) -> Self {
        Listener { steps, tools: Tools::new(), known: Mutex::default(), spare: Mutex::default() }
    }

    /// The line a listener would follow in the sound of these lines, if there is one.
    pub fn listen(&self, lines: &[Line]) -> Option<Curve> {
        let lines = lines.iter().enumerate().map(|(i, line)| flat_parts(line, i));
        let lines: Vec<Vec<Part>> = lines.filter(|parts| !parts.is_empty()).collect();
        let mut starts = vec![0; lines.len()];
        let (mut parts, mut ends) = (Vec::new(), Vec::new());
        let mut mine: Vec<(usize, Heard)> = Vec::new();
        let mut moments: Vec<Heard> = Vec::with_capacity(self.steps);
        for step in 0..self.steps {
            let middle = centre(step) as i32;
            let begin = parts.len();
            let mut places = 0u64;
            for (line, start) in lines.iter().zip(&mut starts) {
                while *start < line.len() && line[*start].to <= middle - REACH {
                    *start += 1;
                }
                for part in line[*start..].iter().take_while(|p| p.from < middle + REACH) {
                    let from = (part.from - middle).max(-REACH);
                    let angle = part.angle + part.turn * (from - (part.from - middle)) as f64;
                    parts.push(Part { from, to: (part.to - middle).min(REACH), angle: angle.fract(), ..*part });
                }
                let i = parts.len() - parts[begin..].iter().rev().take_while(|p| p.line == line[0].line).count();
                places = places << 8 | settle_waves(&mut parts[i..], lines.len() == 1) as u64;
            }
            let key = key_of(&parts[begin..], places);
            let mut known = self.known.lock().unwrap();
            if let Some(heard) = known.get(&key) {
                moments.push(heard.clone());
                parts.truncate(begin);
                continue;
            }
            let heard = Heard::default();
            if known.len() < MOST {
                known.insert(key, heard.clone());
            }
            moments.push(heard.clone());
            mine.push((begin, heard));
            ends.push(parts.len());
        }
        let todo: Vec<(&[Part], &Heard)> =
            mine.iter().zip(&ends).map(|((begin, heard), &end)| (&parts[*begin..end], heard)).collect();
        todo.par_chunks(LANES).for_each(|group| {
            let work = self.spare.lock().unwrap().pop();
            let mut work = work.unwrap_or_else(|| Work::new(&self.tools));
            let parts: Vec<&[Part]> = group.iter().map(|g| g.0).collect();
            for (found, (_, heard)) in self.tools.hear(&parts, &mut work).into_iter().zip(group) {
                let _ = heard.set(found);
            }
            self.spare.lock().unwrap().push(work);
        });

        // Another thread may still be working on some, and may need this one's help.
        let notes = |step: usize| -> &[f32] {
            loop {
                match moments[step].get() {
                    Some(notes) => return &notes[..],
                    None if rayon::yield_now() == Some(rayon::Yield::Executed) => {}
                    None => std::thread::yield_now(),
                }
            }
        };
        let mut ear = Ear::new(KEPT);
        let mut struck = [0.0; KEPT];
        let mut screen = Grid { cols: HEIGHT, data: Vec::with_capacity(self.steps * HEIGHT) };
        for step in 0..self.steps {
            let around = (step > 0 && step + 1 < self.steps).then(|| [notes(step - 1), notes(step + 1)]);
            ear.hear(notes(step), around, &mut struck);
            screen.data.extend_from_slice(&struck[SCREEN..][..HEIGHT]);
        }
        find_curve(&screen, 0, HEIGHT, 0.12, 0.8)
    }
}

/// A hash of everything that can be heard.
fn key_of(parts: &[Part], places: u64) -> u64 {
    let mut key = 0x9e37_79b9_7f4a_7c15u64;
    let mut mix = |v: u64| {
        key = (key ^ v).wrapping_mul(0xff51_afd7_ed55_8ccd);
        key ^= key >> 32;
    };
    mix(places);
    for part in parts {
        mix((part.line as u64) << 48 | ((part.from + REACH) as u64) << 24 | (part.to + REACH) as u64);
        mix(part.height.to_bits());
    }
    key
}

/// The pieces of a line on the grid of moments when Desmos updates it, joined where the height
/// stays the same.
fn flat_parts(line: &Line, number: usize) -> Vec<Part> {
    let edge = |tick: usize| (tick as f64 * SR as f64 / TICKS as f64).round_ties_even() as i32;
    let mut out: Vec<Part> = Vec::with_capacity(line.len());
    for piece in line {
        let (from, to) = (edge(tick(piece.start)), edge(tick(piece.end)));
        // a later piece replaces what it overlaps
        while out.last().is_some_and(|last| last.from >= from) {
            out.pop();
        }
        if let Some(last) = out.last_mut() {
            last.to = last.to.min(from);
            if last.to == from && last.height == piece.height {
                last.to = to;
                continue;
            }
        }
        if from < to {
            out.push(Part { line: number as u16, from, to, height: piece.height, turn: turns_per_sample(piece.height), angle: 0.0 });
        }
    }
    let (mut at, mut angle) = (0, PHASES[number % PHASES.len()] / TAU);
    for part in &mut out {
        angle += IDLE * (part.from - at) as f64;
        part.angle = angle;
        angle += part.turn * (part.to - part.from) as f64;
        at = part.to;
    }
    out
}

/// Hears a recording of an arrangement without shortcuts, to check the `Listener` against.
#[doc(hidden)]
pub fn listen_exactly(samples: &[f32], steps: usize) -> Option<Curve> {
    let spectrum = Analyzer::new().spectrum(samples, steps);
    let scale = loud(&spectrum);
    let shapes = Shapes::new();
    let plan = Plan::new(&shapes, BINS);
    let mut strength = Grid { cols: PITCHES, data: vec![0.0; steps * PITCHES] };
    let parts = strength.data.par_chunks_mut(LANES * PITCHES).zip(spectrum.data.par_chunks(LANES * BINS));
    parts.for_each_init(
        || Fit::new(&shapes),
        |fit, (out, x)| {
            fit.load(x.chunks(BINS), scale);
            fit.start(&shapes, &plan);
            for _ in 0..ROUNDS {
                fit.round(&shapes, &plan, 1);
            }
            for (lane, row) in out.chunks_mut(PITCHES).enumerate() {
                fit.save(lane, row);
            }
        },
    );
    find_curve(&attention(&strength), SCREEN, HEIGHT, 0.12, 0.8)
}
