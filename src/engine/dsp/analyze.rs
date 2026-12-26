//! The notes in a recording.

use std::sync::atomic::{AtomicUsize, Ordering};

use rayon::prelude::*;

use super::fit::{Fit, LANES, Plan, Shapes};
use super::path::percentile;
use super::spectrum::Analyzer;
use crate::engine::types::{BINS, Event, Grid, PITCHES, SR, STEPS_PER_SECOND, Watch};

pub struct Analysis {
    /// Raw and unscaled, `BINS` wide.
    pub spectrum: Grid,
    /// `PITCHES` wide.
    pub strength: Grid,
    /// Share of the sound the notes explain, 0 to 1.
    pub explained: f32,
}

const ROUNDS: u32 = 120;
const SHOWN_ROUNDS: [u32; 14] = [1, 2, 3, 4, 6, 8, 12, 16, 24, 32, 48, 64, 90, 120];
const SHOWN_STEPS: usize = 300;
/// Steps handed to a thread at once.
const PART: usize = 8 * LANES;

pub fn steps_for(samples: usize) -> usize {
    (samples as f64 / SR as f64 / (1.0 / STEPS_PER_SECOND as f64)).ceil().max(8.0) as usize
}

/// The loudest bin of most steps.
pub fn loud(spectrum: &Grid) -> f32 {
    let mut tops: Vec<f32> = spectrum.data.par_chunks(BINS).map(|row| row.iter().copied().fold(0.0, f32::max)).collect();
    (percentile(&mut tops, 95.0) + 1e-7) as f32
}

pub fn analyze(samples: &[f32], watch: Watch) -> Analysis {
    let message = "Finding the notes in the sound";
    watch(Event::Progress { done: 0.02, message });
    let steps = steps_for(samples.len());
    let spectrum = Analyzer::new().spectrum(samples, steps);
    let scale = loud(&spectrum);
    for (i, part) in spectrum.data.chunks(256 * BINS).enumerate() {
        let part = Grid { cols: BINS, data: part.to_vec() };
        watch(Event::Spectrum { from: i * 256, steps, part: &part, scale });
    }
    watch(Event::Progress { done: 0.05, message });

    let shapes = Shapes::new();
    let plan = Plan::new(&shapes, BINS);
    let mut strength = Grid { cols: PITCHES, data: vec![0.0; steps * PITCHES] };

    // evenly spread steps go first and in step with each other, so the fit can be watched
    let count = SHOWN_STEPS.min(steps);
    let shown: Vec<usize> = (0..count).map(|i| i * steps / count).collect();
    let (snapshot, mut missed) = show_fit(&spectrum, scale, &shown, &shapes, &plan, watch);
    for (&step, row) in shown.iter().zip(snapshot.data.chunks(PITCHES)) {
        strength.data[step * PITCHES..][..PITCHES].copy_from_slice(row);
    }

    let is_shown = |step: usize| shown.binary_search(&step).is_ok();
    let (finished, parts) = (AtomicUsize::new(0), steps.div_ceil(PART));
    let sums: Vec<(f64, f64)> = strength
        .data
        .par_chunks_mut(PART * PITCHES)
        .enumerate()
        .map_init(
            || Fit::new(&shapes),
            |fit, (part, rows)| {
                let first = part * PART;
                let todo: Vec<usize> = (first..first + rows.len() / PITCHES).filter(|&t| !is_shown(t)).collect();
                let mut sums = (0.0, 0.0);
                for group in todo.chunks(LANES) {
                    fit.load(group.iter().map(|&t| spectrum.row(t)), scale);
                    fit.start(&shapes, &plan);
                    for _ in 0..ROUNDS {
                        fit.round(&shapes, &plan, 1);
                    }
                    for (lane, step) in group.iter().enumerate() {
                        fit.save(lane, &mut rows[(step - first) * PITCHES..][..PITCHES]);
                    }
                    let (missed, total) = fit.missed(group.len());
                    sums = (sums.0 + missed, sums.1 + total);
                }
                let done = finished.fetch_add(1, Ordering::Relaxed) + 1;
                watch(Event::Progress { done: 0.08 + 0.17 * done as f32 / parts as f32, message });
                sums
            },
        )
        .collect();
    for (m, t) in sums {
        missed = (missed.0 + m, missed.1 + t);
    }
    watch(Event::Progress { done: 0.25, message });
    Analysis { spectrum, strength, explained: (1.0 - missed.0 / missed.1) as f32 }
}

/// Fits the `shown` steps, stopping after more and more rounds to show how it goes.
fn show_fit(spectrum: &Grid, scale: f32, shown: &[usize], shapes: &Shapes, plan: &Plan, watch: Watch) -> (Grid, (f64, f64)) {
    let mut fits: Vec<Fit> = shown
        .par_chunks(LANES)
        .map(|steps| {
            let mut fit = Fit::new(shapes);
            fit.load(steps.iter().map(|&t| spectrum.row(t)), scale);
            fit.start(shapes, plan);
            fit
        })
        .collect();
    let mut part = Grid { cols: PITCHES, data: vec![0.0; shown.len() * PITCHES] };
    let (mut before, mut sums) = (0, (0.0, 0.0));
    for round in SHOWN_ROUNDS {
        sums = fits
            .par_iter_mut()
            .zip(part.data.par_chunks_mut(LANES * PITCHES))
            .map(|(fit, rows)| {
                for _ in before..round {
                    fit.round(shapes, plan, 1);
                }
                for (lane, row) in rows.chunks_mut(PITCHES).enumerate() {
                    fit.save(lane, row);
                }
                fit.missed(rows.len() / PITCHES)
            })
            .collect::<Vec<_>>()
            .into_iter()
            .fold((0.0, 0.0), |a, b| (a.0 + b.0, a.1 + b.1));
        before = round;
        watch(Event::Round { round, rounds: ROUNDS, explained: (1.0 - sums.0 / sums.1) as f32, part: &part });
    }
    (part, sums)
}
