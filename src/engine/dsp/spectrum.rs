//! How loud each pitch bin is at every step.

use std::f64::consts::PI;

use rayon::prelude::*;
use rustfft::{Fft, FftPlanner, num_complex::Complex32};
use std::sync::Arc;

use super::simd::{mul_add, on_best_cpu};
use crate::engine::types::{BINS, Grid, PER, SR};

const NFFT: usize = 16384;
/// Steps worked on at once by one thread.
const CHUNK: usize = 64;
const LOWEST_HZ: f64 = 55.0;

pub fn bin_hz(bin: f64) -> f64 {
    LOWEST_HZ * (bin / PER as f64 / 12.0).exp2()
}

/// A-weighting: how loud each frequency sounds to people.
pub fn hearing_weight(hz: f64) -> f64 {
    let f2 = hz.max(1.0).powi(2);
    let sq = |v: f64| v * v;
    sq(12194.0) * f2 * f2 / ((f2 + sq(20.6)) * (f2 + sq(12194.0)) * ((f2 + sq(107.7)) * (f2 + sq(737.9))).sqrt()) * 1.26
}

/// Long windows tell low notes apart, short ones catch quick high notes.
pub struct Window {
    pub from: f64,
    pub to: f64,
    pub length: usize,
}
pub const WINDOWS: [Window; 3] = [
    Window { from: 1000.0, to: f64::INFINITY, length: 2048 },
    Window { from: 200.0, to: 1000.0, length: 4096 },
    Window { from: 0.0, to: 200.0, length: 8192 },
];

pub fn hann(length: usize, at: usize) -> f64 {
    0.5 - 0.5 * (2.0 * PI * at as f64 / (length - 1) as f64).cos()
}

/// A low-pass that drops every second sample: flat up to `keep` Hz, and 110 dB down where the
/// halved rate would fold sound back below `keep`. Half the taps of such a filter are zero.
fn half_band(keep: f64, rate: f64) -> Vec<f32> {
    let beta = 0.1102 * (110.0 - 8.7);
    let reach = ((110.0 - 8.0) / 14.36 / (0.5 - 2.0 * keep / rate) / 2.0).ceil();
    let bessel = |v: f64| {
        let (mut sum, mut term) = (1.0, 1.0);
        for k in 1..40 {
            term *= (v / 2.0 / k as f64).powi(2);
            sum += term;
        }
        sum
    };
    let taps: Vec<f64> = (1..=reach as usize)
        .step_by(2)
        .map(|n| {
            let sign = if n % 4 == 1 { 1.0 } else { -1.0 };
            let shape = bessel(beta * (1.0 - (n as f64 / (reach + 1.0)).powi(2)).sqrt()) / bessel(beta);
            sign / (PI * n as f64) * shape
        })
        .collect();
    let total: f64 = taps.iter().sum();
    taps.iter().map(|v| (v / total / 4.0) as f32).collect()
}

/// A stretch of sound at a lowered rate: sample `i` belongs to place `start + i * gap`.
struct Sound {
    samples: Vec<f32>,
    start: isize,
    gap: usize,
}

struct Scratch {
    now: Sound,
    even: Vec<f32>,
    odd: Vec<f32>,
    spare: Vec<f32>,
    wave: Vec<Complex32>,
    fft: Vec<Complex32>,
}

#[inline(always)]
fn filter_body<const FMA: bool>(taps: &[f32], even: &[f32], odd: &[f32], out: &mut [f32]) {
    let n = taps.len();
    // in blocks, so the sums stay in the nearest cache
    for (block, out) in out.chunks_mut(512).enumerate() {
        let at = block * 512;
        let middle = &odd[at + n - 1..][..out.len()];
        for (o, m) in out.iter_mut().zip(middle) {
            *o = 0.5 * m;
        }
        for (k, &tap) in taps.iter().enumerate() {
            let before = &even[at + n - 1 - k..][..out.len()];
            let after = &even[at + n + k..][..out.len()];
            for ((o, b), a) in out.iter_mut().zip(before).zip(after) {
                *o = mul_add::<FMA>(tap, b + a, *o);
            }
        }
    }
}
on_best_cpu!(fn filter(taps: &[f32], even: &[f32], odd: &[f32], out: &mut [f32]) = filter_body::<true>, filter_body::<false>);

impl Scratch {
    /// Halves the rate of `now`.
    fn halve(&mut self, taps: &[f32]) {
        let pairs = self.now.samples.len() / 2;
        self.even.clear();
        self.odd.clear();
        self.even.extend(self.now.samples.chunks_exact(2).map(|p| p[0]));
        self.odd.extend(self.now.samples.chunks_exact(2).map(|p| p[1]));
        self.spare.clear();
        self.spare.resize(pairs + 1 - 2 * taps.len(), 0.0);
        filter(taps, &self.even, &self.odd, &mut self.spare);
        std::mem::swap(&mut self.spare, &mut self.now.samples);
        self.now.start += (self.now.gap * (2 * taps.len() - 1)) as isize;
        self.now.gap *= 2;
    }
}

/// The two results of the FFT a bin lies between, and its share of each.
struct Place {
    bin: usize,
    low: usize,
    shares: [f32; 2],
}

struct Band {
    length: usize,
    step: usize,
    filters: Vec<Vec<f32>>,
    fft: Arc<dyn Fft<f32>>,
    /// The window as seen by every `step`th sample, for each place the first one can have.
    windows: Vec<f32>,
    places: Vec<Place>,
}

/// Everything worked out in advance. Cheap to make, so nothing is kept between songs.
pub struct Analyzer {
    bands: Vec<Band>,
    margin: usize,
}

pub fn centre(step: usize) -> usize {
    (step as f64 * 0.01 * SR as f64) as usize
}

impl Analyzer {
    pub fn new() -> Self {
        let mut planner = FftPlanner::new();
        // low notes do not need all samples, so each band goes on from the lowered rate before
        let steps = [(2, vec![8900.0]), (8, vec![1150.0; 2]), (32, vec![300.0; 2])];
        let mut rate = SR as f64;
        let bands: Vec<Band> = WINDOWS
            .iter()
            .zip(steps)
            .map(|(window, (step, keeps))| {
                let filters = keeps.iter().map(|&keep| { let f = half_band(keep, rate); rate /= 2.0; f }).collect();
                let total: f64 = (0..window.length).map(|i| hann(window.length, i)).sum();
                let windows = (0..step)
                    .flat_map(|first| (first..window.length).step_by(step))
                    .map(|i| (hann(window.length, i) * 2.0 * step as f64 / total) as f32)
                    .collect();
                let places = (0..BINS)
                    .filter(|&b| (window.from..window.to).contains(&bin_hz(b as f64)))
                    .map(|bin| {
                        let hz = bin_hz(bin as f64);
                        let at = hz * NFFT as f64 / SR as f64;
                        let (part, weight) = (at.fract(), hearing_weight(hz));
                        let shares = [((1.0 - part) * weight) as f32, (part * weight) as f32];
                        Place { bin, low: at as usize, shares }
                    })
                    .collect();
                Band { length: window.length, step, filters, fft: planner.plan_fft_forward(NFFT / step), windows, places }
            })
            .collect();
        let reach: usize = bands
            .iter()
            .scan(1, |gap, band| {
                let reach: usize = band.filters.iter().map(|taps| { let r = *gap * 2 * taps.len(); *gap *= 2; r }).sum();
                Some(reach)
            })
            .sum();
        Analyzer { bands, margin: reach + 4096 + 64 }
    }

    /// Fills `out`, one row of `BINS` per step, starting at step `from`.
    fn chunk(&self, x: &[f32], from: usize, out: &mut [f32], work: &mut Scratch) {
        let steps = out.len() / BINS;
        let start = centre(from) as isize - self.margin as isize;
        let end = centre(from + steps) + self.margin;
        let sound = &mut work.now;
        (sound.start, sound.gap) = (start, 1);
        sound.samples.clear();
        sound.samples.resize((-start).max(0) as usize, 0.0);
        let first = (start.max(0) as usize).min(x.len());
        sound.samples.extend_from_slice(&x[first..end.clamp(first, x.len())]);
        sound.samples.resize((end as isize - start) as usize, 0.0);

        for band in &self.bands {
            for taps in &band.filters {
                work.halve(taps);
            }
            for (pair, rows) in out.chunks_mut(2 * BINS).enumerate() {
                self.two_steps(band, from + 2 * pair, rows, work);
            }
        }
    }

    /// One FFT of complex numbers does two steps, as sound has only a real part.
    fn two_steps(&self, band: &Band, step: usize, rows: &mut [f32], work: &mut Scratch) {
        let size = band.length / band.step;
        let slice = |step: usize| {
            let behind = centre(step) as isize - (band.length / 2) as isize - work.now.start;
            let i = behind.div_euclid(band.step as isize) + (behind.rem_euclid(band.step as isize) != 0) as isize;
            let first = (i * band.step as isize - behind) as usize;
            (&work.now.samples[i as usize..][..size], &band.windows[first * size..][..size])
        };
        let ((a, wa), (b, wb)) = (slice(step), slice(step + 1));
        let wave = &mut work.wave[..NFFT / band.step];
        for (i, v) in wave[..size].iter_mut().enumerate() {
            *v = Complex32::new(a[i] * wa[i], b[i] * wb[i]);
        }
        wave[size..].fill(Complex32::default());
        let scratch = band.fft.get_inplace_scratch_len();
        band.fft.process_with_scratch(wave, &mut work.fft[..scratch]);

        let (first, second) = rows.split_at_mut(BINS);
        let put = |row: &mut [f32], sign: f32| {
            for place in &band.places {
                let size_at = |k: usize| {
                    let (z, m) = (wave[k], wave[wave.len() - k]);
                    (0.25 * ((z.re + sign * m.re).powi(2) + (z.im - sign * m.im).powi(2))).sqrt()
                };
                row[place.bin] = size_at(place.low) * place.shares[0] + size_at(place.low + 1) * place.shares[1];
            }
        };
        put(first, 1.0);
        if !second.is_empty() {
            put(second, -1.0);
        }
    }

    /// Loudness-weighted strength of every bin at every step.
    pub fn spectrum(&self, x: &[f32], steps: usize) -> Grid {
        let mut data = vec![0.0; steps * BINS];
        let scratch = self.bands.iter().map(|b| b.fft.get_inplace_scratch_len()).max().unwrap_or(0);
        let make = || Scratch {
            now: Sound { samples: Vec::new(), start: 0, gap: 1 },
            even: Vec::new(),
            odd: Vec::new(),
            spare: Vec::new(),
            wave: vec![Complex32::default(); NFFT / 2],
            fft: vec![Complex32::default(); scratch],
        };
        data.par_chunks_mut(CHUNK * BINS)
            .enumerate()
            .for_each_init(make, |work, (i, out)| self.chunk(x, i * CHUNK, out, work));
        Grid { cols: BINS, data }
    }
}
