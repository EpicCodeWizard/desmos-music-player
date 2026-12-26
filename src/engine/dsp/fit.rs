//! Explains each moment of a spectrum as a mix of notes with overtones: a non-negative fit
//! with multiplicative Kullback-Leibler updates.

use std::f64::consts::PI;

use super::simd::{larger, mul_add, on_best_cpu};
use super::spectrum::{WINDOWS, bin_hz, hann, hearing_weight};
use crate::engine::types::{BINS, PITCHES, SR};

/// Moments fitted together, each in its own lane.
pub const LANES: usize = 16;
#[derive(Clone, Copy)]
#[repr(align(64))]
pub struct Row(pub [f32; LANES]);
const EMPTY: Row = Row([0.0; LANES]);

pub const OVERTONES: usize = 12;
/// How quickly overtones get weaker, for two kinds of note.
const DECAYS: [f32; 2] = [0.45, 0.8];
/// Notes stay above this, as numbers near the limit of an `f32` are slow.
const LEAST: f32 = 1e-24;
/// How many sums are worked on at once: 6 rows fill the registers of AVX2.
const TILES: [usize; 3] = [6, 3, 1];

/// The spectrum of a pure tone: a few bins from `first`, with their values.
struct Tone {
    first: usize,
    values: Vec<f32>,
}

/// What every note looks like in a spectrum.
///
/// A note is a sum of overtones, and each overtone is a tone smeared over a few bins. Many
/// notes share a tone (one note's 2nd overtone is the 4th of the note below), so smears are
/// kept once per tone.
pub struct Shapes {
    /// From low to high.
    tones: Vec<Tone>,
    /// The tones of each note; `tones.len()` where it is too high to be seen.
    uses: Vec<[u16; OVERTONES]>,
    /// Strength of a note's first tone for a total of 1, for both kinds.
    shares: [Vec<f32>; 2],
    /// How strong each overtone is, for both kinds.
    fades: [[f32; 2]; OVERTONES],
}

/// The spectrum of a Hann window around a pure tone, in 32nds of an FFT bin.
fn lobe(length: usize) -> [f64; 129] {
    let n = length as f64;
    let step = 2.0 * PI / (n - 1.0);
    let ring = |w: f64| if w.abs() < 1e-12 { n } else { (n * w / 2.0).sin() / (w / 2.0).sin() };
    let total: f64 = (0..length).map(|i| hann(length, i)).sum();
    std::array::from_fn(|k| {
        let w = 2.0 * PI * k as f64 / (n * 32.0);
        let sum = 0.5 * ring(w) + 0.25 * (ring(w - step) + ring(w + step));
        if k < 128 { sum.abs() * 2.0 / total } else { 0.0 }
    })
}

impl Shapes {
    /// Takes a millisecond or two, so it is made when needed and dropped after.
    pub fn new() -> Self {
        let lobes = WINDOWS.map(|w| (lobe(w.length), w.length as f64 * 32.0 / SR as f64));
        let bins: Vec<(f64, f64, usize)> = (0..BINS)
            .map(|b| {
                let hz = bin_hz(b as f64);
                (hz, hearing_weight(hz), WINDOWS.iter().position(|w| (w.from..w.to).contains(&hz)).unwrap())
            })
            .collect();
        // half the longest reach of a lobe, which is that of the shortest window
        let widest = 128.0 * SR as f64 / (WINDOWS[0].length as f64 * 32.0);
        let smear = |hz: f64| {
            let first = bins.partition_point(|b| b.0 < hz - widest);
            let mut tone = Tone { first, values: Vec::new() };
            for (n, &(at, weight, window)) in bins[first..].iter().take_while(|b| b.0 < hz + widest).enumerate() {
                let (lobe, scale) = &lobes[window];
                let off = (at - hz).abs() * scale;
                let i = off as usize;
                let value = if off > 127.0 { 0.0 } else { (lobe[i] + (lobe[i + 1] - lobe[i]) * off.fract()) * weight };
                if value != 0.0 {
                    tone.values.resize(n, 0.0);
                    tone.values.push(value as f32);
                }
            }
            let skip = tone.values.iter().position(|&v| v != 0.0).unwrap_or(0);
            tone.values.drain(..skip);
            tone.first += skip;
            tone
        };

        // doubling a frequency moves it 12 semitones up, so tones differ only in the odd part
        let octave = 12 * crate::engine::types::PER;
        let mut found: Vec<(f64, usize, usize, usize)> = Vec::new();
        for odd in (1..OVERTONES).step_by(2) {
            let ups = (OVERTONES / odd).ilog2() as usize;
            for place in 0..PITCHES + ups * octave {
                found.push((odd as f64 * bin_hz(place as f64), odd, place, ups));
            }
        }
        found.sort_by(|a, b| a.0.total_cmp(&b.0));
        let mut uses = vec![[u16::MAX; OVERTONES]; PITCHES];
        let mut tones = Vec::new();
        for (hz, odd, place, ups) in found {
            let tone = smear(hz);
            if tone.values.is_empty() {
                continue;
            }
            for up in 0..=ups {
                if let Some(pitch) = place.checked_sub(up * octave).filter(|&p| p < PITCHES) {
                    uses[pitch][(odd << up) - 1] = tones.len() as u16;
                }
            }
            tones.push(tone);
        }
        let none = tones.len() as u16;
        uses.iter_mut().flatten().for_each(|u| *u = (*u).min(none));
        let sums: Vec<f64> = tones.iter().map(|t| t.values.iter().map(|&v| v as f64).sum()).chain([0.0]).collect();
        let shares = DECAYS.map(|decay| {
            let total = |uses: &[u16; OVERTONES]| -> f64 {
                uses.iter().enumerate().map(|(h, &u)| (decay as f64).powi(h as i32) * sums[u as usize]).sum()
            };
            uses.iter().map(|u| (1.0 / total(u)) as f32).collect()
        });
        let fades = std::array::from_fn(|h| DECAYS.map(|decay| decay.powi(h as i32)));
        Shapes { tones, uses, shares, fades }
    }
}

/// `count` neighbouring sums over the inputs `from` to `to`. The values are stored input by input.
struct Tile {
    out: u16,
    count: u16,
    from: u16,
    to: u16,
    values: u32,
}

/// The shapes of all notes, laid out in the order they are used.
pub struct Plan {
    notes: Vec<(u16, [u16; OVERTONES])>,
    tones: usize,
    to_bins: Vec<Tile>,
    to_tones: Vec<Tile>,
    values: Vec<f32>,
}

impl Plan {
    /// Leaves out bins from `bins` on, for sounds with nothing there.
    pub fn new(shapes: &Shapes, bins: usize) -> Self {
        let mut notes: Vec<(u16, [u16; OVERTONES])> = (0..PITCHES).map(|p| (p as u16, shapes.uses[p])).collect();
        let used: Vec<&Tone> = shapes.tones.iter().take_while(|t| t.first < bins).collect();
        for tone in notes.iter_mut().flat_map(|n| &mut n.1) {
            *tone = (*tone).min(used.len() as u16);
        }

        let tone_ends: Vec<(usize, usize)> = used.iter().map(|t| (t.first, (t.first + t.values.len()).min(bins))).collect();
        let mut bin_ends = vec![(usize::MAX, 0); BINS];
        for (i, &(from, to)) in tone_ends.iter().enumerate() {
            for ends in &mut bin_ends[from..to] {
                *ends = (ends.0.min(i), i + 1);
            }
        }
        let value = |tone: usize, bin: usize| {
            bin.checked_sub(used[tone].first).and_then(|i| used[tone].values.get(i)).copied().unwrap_or(0.0)
        };
        let mut values = Vec::new();
        let to_bins = tiles(&bin_ends, &mut values, |bin, tone| value(tone, bin));
        let to_tones = tiles(&tone_ends, &mut values, value);
        Plan { notes, tones: used.len(), to_bins, to_tones, values }
    }
}

/// Groups neighbouring outputs that need nearly the same inputs.
fn tiles(ends: &[(usize, usize)], values: &mut Vec<f32>, value: impl Fn(usize, usize) -> f32) -> Vec<Tile> {
    let mut out = Vec::new();
    let mut i = 0;
    while i < ends.len() {
        let span = |count: usize| {
            let group = &ends[i..i + count];
            (group.iter().map(|e| e.0).min().unwrap(), group.iter().map(|e| e.1).max().unwrap())
        };
        let fits = |&count: &usize| {
            let Some(group) = ends.get(i..i + count) else { return false };
            let needed: usize = group.iter().map(|e| e.1.saturating_sub(e.0)).sum();
            let (from, to) = span(count);
            to.saturating_sub(from) * count <= needed + needed / 4
        };
        let count = TILES.into_iter().find(fits).unwrap_or(1);
        let (from, to) = span(count);
        if from < to {
            let tile = Tile { out: i as u16, count: count as u16, from: from as u16, to: to as u16, values: values.len() as u32 };
            for input in from..to {
                values.extend((i..i + count).map(|output| value(output, input)));
            }
            out.push(tile);
        }
        i += count;
    }
    out
}

/// Adds up `inputs`, weighted by `values`, into `N` outputs at once.
#[inline(always)]
fn add_up<const FMA: bool, const N: usize>(inputs: &[Row], values: &[f32], out: &mut [Row]) {
    #[cfg(target_arch = "x86_64")]
    if FMA {
        use std::arch::x86_64::*;
        assert!(values.len() == inputs.len() * N && out.len() == N);
        // SAFETY: FMA is only set in code compiled for, and run on, processors with AVX2 and
        // FMA. A `Row` is 16 aligned floats, and the assertion keeps `values` in bounds.
        unsafe {
            let mut sums = [[_mm256_setzero_ps(); 2]; N];
            for (i, input) in inputs.iter().enumerate() {
                let input = [_mm256_load_ps(input.0.as_ptr()), _mm256_load_ps(input.0.as_ptr().add(8))];
                for (n, sum) in sums.iter_mut().enumerate() {
                    let value = _mm256_broadcast_ss(values.get_unchecked(i * N + n));
                    sum[0] = _mm256_fmadd_ps(input[0], value, sum[0]);
                    sum[1] = _mm256_fmadd_ps(input[1], value, sum[1]);
                }
            }
            for (o, sum) in out.iter_mut().zip(sums) {
                _mm256_store_ps(o.0.as_mut_ptr(), sum[0]);
                _mm256_store_ps(o.0.as_mut_ptr().add(8), sum[1]);
            }
        }
        return;
    }
    let mut sums = [[0.0f32; LANES]; N];
    for (input, values) in inputs.iter().zip(values.chunks_exact(N)) {
        for (sum, &value) in sums.iter_mut().zip(values) {
            for (s, i) in sum.iter_mut().zip(&input.0) {
                *s += i * value;
            }
        }
    }
    for (o, sum) in out.iter_mut().zip(sums) {
        o.0 = sum;
    }
}

#[inline(always)]
fn multiply<const FMA: bool>(tiles: &[Tile], values: &[f32], inputs: &[Row], out: &mut [Row]) {
    for tile in tiles {
        let (from, to, count) = (tile.from as usize, tile.to as usize, tile.count as usize);
        let values = &values[tile.values as usize..][..(to - from) * count];
        let (inputs, out) = (&inputs[from..to], &mut out[tile.out as usize..][..count]);
        match count {
            6 => add_up::<FMA, 6>(inputs, values, out),
            3 => add_up::<FMA, 3>(inputs, values, out),
            _ => add_up::<FMA, 1>(inputs, values, out),
        }
    }
}

/// The fit of up to `LANES` moments.
pub struct Fit {
    /// The spectra to explain, one lane each.
    pub x: Vec<Row>,
    model: Vec<Row>,
    ratio: Vec<Row>,
    /// Both kinds of every note.
    notes: Vec<[Row; 2]>,
    level: Vec<Row>,
    gain: Vec<Row>,
}

impl Fit {
    pub fn new(shapes: &Shapes) -> Self {
        let tones = shapes.tones.len() + 1;
        Fit {
            x: vec![EMPTY; BINS],
            model: vec![EMPTY; BINS],
            ratio: vec![EMPTY; BINS],
            notes: vec![[EMPTY; 2]; PITCHES],
            level: vec![EMPTY; tones],
            gain: vec![EMPTY; tones],
        }
    }

    /// Starts with all notes equally strong. `plan` must have every note that may be needed.
    pub fn start(&mut self, shapes: &Shapes, plan: &Plan) {
        let mut energy = EMPTY;
        for x in &self.x {
            for (e, x) in energy.0.iter_mut().zip(&x.0) {
                *e += x / (2 * PITCHES) as f32;
            }
        }
        self.notes.fill([EMPTY; 2]);
        for (p, _) in &plan.notes {
            self.notes[*p as usize] = [energy; 2];
        }
        explain(self, shapes, plan);
    }

    /// One round of the fit. Afterwards the explanation is up to date with the notes.
    /// A `stride` above 1 changes the notes by as much as that many rounds would, about.
    pub fn round(&mut self, shapes: &Shapes, plan: &Plan, stride: u32) {
        improve(self, shapes, plan, stride);
        explain(self, shapes, plan);
    }

    /// Takes one spectrum per lane. A trace of sound everywhere keeps the fit steady.
    pub fn load<'a>(&mut self, spectra: impl Iterator<Item = &'a [f32]>, scale: f32) {
        for (lane, spectrum) in spectra.enumerate() {
            for (row, &x) in self.x.iter_mut().zip(spectrum) {
                row.0[lane] = (x + 1e-7) / scale;
            }
        }
    }

    /// Empties all lanes, for when fewer are used than before.
    pub fn clear(&mut self) {
        self.x.fill(EMPTY);
    }

    /// The strength of every note in one lane.
    pub fn save(&self, lane: usize, row: &mut [f32]) {
        for (v, [soft, bright]) in row.iter_mut().zip(&self.notes) {
            *v = soft.0[lane] + bright.0[lane];
        }
    }

    /// How much sound is not explained, and how much there is.
    pub fn missed(&self, lanes: usize) -> (f64, f64) {
        let (mut missed, mut total) = (0.0, 0.0);
        for (x, model) in self.x.iter().zip(&self.model) {
            for (x, model) in x.0.iter().zip(&model.0).take(lanes) {
                missed += (x - model).abs() as f64;
                total += *x as f64;
            }
        }
        (missed, total)
    }
}

/// The spectrum the notes would give.
#[inline(always)]
fn explain_body<const FMA: bool>(fit: &mut Fit, shapes: &Shapes, plan: &Plan) {
    fit.level[..=plan.tones].fill(EMPTY);
    for (p, uses) in &plan.notes {
        let p = *p as usize;
        let mut parts = fit.notes[p];
        for (part, share) in parts.iter_mut().zip(&shapes.shares) {
            part.0.iter_mut().for_each(|v| *v *= share[p]);
        }
        for (&tone, fade) in uses.iter().zip(&shapes.fades) {
            let level = &mut fit.level[tone as usize].0;
            for i in 0..LANES {
                level[i] = mul_add::<FMA>(parts[0].0[i], fade[0], mul_add::<FMA>(parts[1].0[i], fade[1], level[i]));
            }
        }
    }
    multiply::<FMA>(&plan.to_bins, &plan.values, &fit.level, &mut fit.model);
}
on_best_cpu!(fn explain(fit: &mut Fit, shapes: &Shapes, plan: &Plan) = explain_body::<true>, explain_body::<false>);

#[inline(always)]
fn improve_body<const FMA: bool>(fit: &mut Fit, shapes: &Shapes, plan: &Plan, stride: u32) {
    for ((ratio, x), model) in fit.ratio.iter_mut().zip(&fit.x).zip(&fit.model) {
        for i in 0..LANES {
            ratio.0[i] = x.0[i] / (model.0[i] + 1e-9);
        }
    }
    multiply::<FMA>(&plan.to_tones, &plan.values, &fit.ratio, &mut fit.gain);
    // stands for all tones too high to be seen
    fit.gain[plan.tones] = EMPTY;
    for (p, uses) in &plan.notes {
        let p = *p as usize;
        let mut sums = [EMPTY; 2];
        for &tone in uses.iter().rev() {
            let gain = &fit.gain[tone as usize].0;
            for (sum, decay) in sums.iter_mut().zip(DECAYS) {
                for i in 0..LANES {
                    sum.0[i] = mul_add::<FMA>(sum.0[i], decay, gain[i]);
                }
            }
        }
        for ((note, sum), share) in fit.notes[p].iter_mut().zip(&sums).zip(&shapes.shares) {
            // the small division pulls towards fewer notes
            let share = share[p] / 1.02;
            let mut change = *sum;
            change.0.iter_mut().for_each(|v| *v *= share);
            for _ in 0..stride {
                for i in 0..LANES {
                    note.0[i] *= change.0[i];
                }
            }
            note.0.iter_mut().for_each(|v| *v = larger(*v, LEAST));
        }
    }
}
on_best_cpu!(fn improve(fit: &mut Fit, shapes: &Shapes, plan: &Plan, stride: u32) = improve_body::<true>, improve_body::<false>);
