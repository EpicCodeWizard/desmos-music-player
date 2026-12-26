//! How well drawn lines carry the tune of the recording.

use super::fit::{Fit, range};
use super::lines::draw;
use super::notes::steadiness;
use super::types::{Curve, Grid, Note, PER, Piece};
use std::array;

const STEP: usize = 5;
const FURTHEST: usize = 200; // compares moments 0.05 to 2 s apart
const RIGHT_WAY: f64 = 0.66;
const TONES: usize = 12;

/// Start and end in steps, height in semitones.
type Flat = (usize, usize, f64);

/// How much of a tune's movement survives in a line.
///
/// Compares every pair of moments up to 2 s apart. Exact intervals count fully. Right
/// direction but wrong size counts up to 0.66, the recognition rate Dowling and Fujitani
/// measured for such tunes. Missing is zero. Going the wrong way costs 0.66, because it
/// plays a different tune.
///
/// Both the tune and the line stay flat for long stretches, so whole stretches are
/// looked up in running totals instead of comparing every pair.
pub struct Contour {
    /// The tune's pitch in semitones.
    pitch: Vec<f64>,
    /// Where the flat stretch around each step ends.
    flat_until: Vec<u32>,
    /// For each distance, the running total of what every moment can earn.
    earned: Vec<f64>,
    lags: usize,
    /// No sound heard on a screen one octave high can score more.
    pub limit: f64,
}

/// How well a step of `got` semitones stands in for others.
struct Likeness {
    got: f64,
    size: f64,
    root: f64,
    clear: f64,
}

impl Likeness {
    fn new(got: f64) -> Self {
        let size = got.abs();
        let clear = if size > 2.5 { 1.0 } else { 1.0 - (-(size / 0.4).powi(2)).exp() };
        Self { got, size, root: size.sqrt(), clear: RIGHT_WAY * clear }
    }

    #[inline]
    fn to(&self, want: f64) -> f64 {
        if (self.got - want).abs() < 0.35 {
            return 1.0;
        }
        let far = want.abs();
        if far < 0.5 || self.size == 0.0 {
            return 0.0;
        }
        if (self.got > 0.0) != (want > 0.0) {
            return -RIGHT_WAY;
        }
        let root = far.sqrt();
        let ratio = if self.size < far { self.root / root } else { root / self.root };
        self.clear * ratio
    }
}

impl Contour {
    pub fn new(line: &Curve) -> Self {
        let size = line.on.len();
        let loud: Vec<f64> =
            (0..size).map(|t| if line.on[t] { line.power[t].sqrt().sqrt() } else { 0.0 }).collect();
        // silent moments earn nothing, so let them continue the stretch before
        let mut last = 0;
        let path: Vec<i32> = (0..size)
            .map(|t| {
                if loud[t] > 0.0 {
                    last = i32::from(line.path[t]);
                }
                last
            })
            .collect();
        let mut flat_until = vec![size as u32; size];
        for t in (0..size.saturating_sub(1)).rev() {
            flat_until[t] = if path[t] == path[t + 1] { flat_until[t + 1] } else { t as u32 + 1 };
        }

        let lags = FURTHEST.min(size.saturating_sub(1)) / STEP;
        let mut earned = vec![0.0; lags * (size + 1)];
        let (mut total, mut most) = (0.0, 0.0);
        for (i, row) in earned.chunks_exact_mut(size + 1).enumerate() {
            let lag = (i + 1) * STEP;
            let fade = (-0.01 * lag as f64).exp();
            let mut sum = 0.0;
            for (a, slot) in row[1..].iter_mut().enumerate() {
                if a + lag < size {
                    let weight = loud[a] * loud[a + lag] * fade;
                    let leap = (path[a + lag] - path[a]).unsigned_abs();
                    let reach = if leap <= 60 { 1.0 } else { RIGHT_WAY * (59.0 / f64::from(leap)).sqrt() };
                    sum += weight;
                    most += weight * reach;
                }
                *slot = sum;
            }
            total += sum;
        }
        let scale = 100.0 / f64::max(total, 1e-9);
        earned.iter_mut().for_each(|v| *v *= scale);
        let pitch = path.iter().map(|&p| f64::from(p) / PER as f64).collect();
        Self { pitch, flat_until, earned, lags, limit: most * scale }
    }

    /// 0 to 100, for a line of flat pieces in order of time.
    fn score(&self, line: &[Flat]) -> f64 {
        let size = self.pitch.len() + 1;
        let mut good = 0.0;
        for (i, &(start, end, height)) in line.iter().enumerate() {
            for &(from, to, other) in &line[i..] {
                if from >= end + FURTHEST {
                    break;
                }
                let like = Likeness::new(other - height);
                let nearest = if from < end { 1 } else { (from - end) / STEP + 1 };
                let furthest = ((to - start - 1) / STEP).min(self.lags);
                for n in nearest..=furthest {
                    let lag = n * STEP;
                    let earned = &self.earned[(n - 1) * size..n * size];
                    let (mut a, last) = (start.max(from.saturating_sub(lag)), end.min(to - lag));
                    while a < last {
                        let b = a + lag;
                        let next = (self.flat_until[a] as usize)
                            .min(self.flat_until[b] as usize - lag)
                            .min(last);
                        good += (earned[next] - earned[a]) * like.to(self.pitch[b] - self.pitch[a]);
                        a = next;
                    }
                }
            }
        }
        good.max(0.0)
    }

    pub fn of_line(&self, line: &[Piece]) -> f64 {
        let size = self.pitch.len();
        let step = |time: f64| ((time / 0.01).round_ties_even() as usize).min(size);
        let flat: Vec<Flat> = line.iter().map(|p| (step(p.start), step(p.end), p.height)).collect();
        self.score(&flat)
    }

    /// For a line traced through a simulated recording.
    pub fn of_curve(&self, heard: &Curve) -> f64 {
        let mut flat: Vec<Flat> = Vec::new();
        for t in (0..self.pitch.len().min(heard.on.len())).filter(|&t| heard.on[t]) {
            let height = f64::from(heard.path[t]) / PER as f64;
            match flat.last_mut() {
                Some(last) if last.1 == t && last.2 == height => last.1 = t + 1,
                _ => flat.push((t, t + 1, height)),
            }
        }
        self.score(&flat)
    }
}

/// Share of what is heard that belongs there, given seconds of wrong sound.
pub fn purity(tune: &[Note], wrong: f64) -> f64 {
    let right = f64::from(tune.iter().map(|n| n.end - n.start).sum::<u32>()) * 0.01;
    right / (right + wrong)
}

/// Finds the share of the notes struck in the recording that some lines play.
///
/// Looks at the recording itself, not at the line we traced, so a pattern the tracing
/// missed costs points. Each moment is compared with the best that this many lines could
/// do. Octaves are ignored here; the contour checks them.
pub struct Catch {
    /// Running total over time for each of the 12 tones.
    caught: Vec<[f64; TONES]>,
}

impl Catch {
    /// `struck` has 12 columns, `count` is the number of lines.
    pub fn new(struck: &Grid, count: usize) -> Self {
        let mut caught = Vec::with_capacity(struck.steps() + 1);
        let (mut sums, mut total) = ([0.0; TONES], 0.0);
        caught.push(sums);
        for row in struck.data.chunks_exact(TONES) {
            let mut sorted: [f32; TONES] = array::from_fn(|i| row[i]);
            sorted.sort_unstable_by(f32::total_cmp);
            let top: f64 = sorted[TONES - count..].iter().map(|&v| f64::from(v)).sum();
            let share = 1.0 / (top + 1e-9).sqrt();
            total += top.sqrt();
            for (sum, &v) in sums.iter_mut().zip(row) {
                *sum += f64::from(v) * share;
            }
            caught.push(sums);
        }
        let scale = if total > 0.0 { 1.0 / total } else { 0.0 };
        caught.as_flattened_mut().iter_mut().for_each(|v| *v *= scale);
        Self { caught }
    }

    pub fn note(&self, note: &Note) -> f64 {
        let tone = note.pitch.rem_euclid(12.0) as usize % TONES;
        let at = |t: u32| self.caught[(t as usize).min(self.caught.len() - 1)][tone];
        at(note.end) - at(note.start)
    }

    pub fn line(&self, notes: &[Note]) -> f64 {
        notes.iter().map(|n| self.note(n)).sum()
    }
}

/// The score without simulating the sound, to pick what is worth simulating.
pub fn quick_score(contour: &Contour, catch: &Catch, notes: &[Note], fit: Fit) -> f64 {
    contour.of_line(&draw(notes, &fit.place(notes))) * catch.line(notes) * steadiness(notes)
}

/// quick_score() for every fit.
pub fn quick_scores(contour: &Contour, catch: &Catch, notes: &[Note]) -> [f64; 3] {
    let share = catch.line(notes) * steadiness(notes);
    let of = |fit: Fit| contour.of_line(&draw(notes, &fit.place(notes))) * share;
    let (low, high) = range(notes);
    let exact = of(Fit::ExactSteps);
    // a tune that fits as it is needs no squeezing
    let even = if (1.0..=11.0).contains(&(high - low)) { exact } else { of(Fit::EvenSqueeze) };
    [exact, even, of(Fit::OctaveFolding)]
}
