//! Ways to fit a tune on a screen one octave high.

use super::types::{Note, SPAN};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Fit {
    ExactSteps,
    EvenSqueeze,
    OctaveFolding,
}

impl Fit {
    pub const ALL: [Fit; 3] = [Fit::ExactSteps, Fit::EvenSqueeze, Fit::OctaveFolding];

    pub fn name(self) -> &'static str {
        match self {
            Fit::ExactSteps => "exact steps",
            Fit::EvenSqueeze => "even squeeze",
            Fit::OctaveFolding => "octave folding",
        }
    }

    pub fn place(self, notes: &[Note]) -> Place {
        match self {
            Fit::ExactSteps => exact_steps(notes),
            Fit::EvenSqueeze => even_squeeze(notes),
            Fit::OctaveFolding => octave_folding(notes),
        }
    }
}

/// Turns a pitch into a height on the screen, in semitones.
pub enum Place {
    Steps { low: f64, spots: Vec<f64>, margin: f64 },
    Even { low: f64, scale: f64, margin: f64 },
    Folded { low: f64 },
}

impl Place {
    pub fn at(&self, pitch: f64) -> f64 {
        match self {
            Place::Steps { low, spots, margin } => {
                let last = spots.len() - 1;
                let at = (pitch - low).clamp(0.0, last as f64);
                let k = (at as usize).min(last - 1);
                spots[k] + (spots[k + 1] - spots[k]) * (at - k as f64) + margin
            }
            Place::Even { low, scale, margin } => ((pitch - low) * scale + margin).clamp(0.0, SPAN),
            Place::Folded { low } => (pitch - low).rem_euclid(12.0),
        }
    }
}

/// Lowest and highest pitch.
pub fn range(notes: &[Note]) -> (f64, f64) {
    let start = (f64::INFINITY, f64::NEG_INFINITY);
    notes.iter().fold(start, |(low, high), n| (low.min(n.pitch), high.max(n.pitch)))
}

/// Keeps the steps the tune uses most at one semitone; narrows the rare ones.
fn exact_steps(notes: &[Note]) -> Place {
    let (low, high) = range(notes);
    let n = (high - low).max(1.0) as usize;
    let mut cost = vec![1e-3; n];
    for pair in notes.windows(2) {
        let (a, b) = (pair[0].pitch - low, pair[1].pitch - low);
        let (from, to) = (a.min(b) as usize, a.max(b) as usize);
        if to > from {
            let usual = (-f64::from(pair[1].start - pair[0].start) * 0.01 / 1.5).exp();
            cost[from..to].iter_mut().for_each(|c| *c += usual / (to - from) as f64);
        }
    }
    let mut width = vec![1.0; n];
    let floor = (SPAN / n as f64 * 0.9).min(0.3);
    let mut extra = n as f64 - SPAN;
    let mut order: Vec<usize> = (0..n).collect();
    order.sort_by(|&a, &b| cost[a].total_cmp(&cost[b]));
    for k in order {
        if extra <= 0.0 {
            break;
        }
        let cut = extra.min(1.0 - floor);
        width[k] -= cut;
        extra -= cut;
    }
    let mut spots = Vec::with_capacity(n + 1);
    spots.push(0.0);
    for k in 0..n {
        spots.push(spots[k] + width[k]);
    }
    let margin = (SPAN - spots[n]) / 2.0;
    Place::Steps { low, spots, margin }
}

fn even_squeeze(notes: &[Note]) -> Place {
    let (low, high) = range(notes);
    let scale = (SPAN / (high - low).max(1.0)).min(1.0);
    Place::Even { low, scale, margin: (SPAN - (high - low) * scale) / 2.0 }
}

/// Exact pitch; whole phrases move by an octave when they do not fit.
fn octave_folding(notes: &[Note]) -> Place {
    let (lowest, highest) = range(notes);
    let (mut most, mut low) = (None, 0.0);
    for from in lowest as i64 - 2..=highest as i64 {
        let from = from as f64;
        let fits = |n: &&Note| n.pitch >= from && n.pitch <= from + 11.0;
        let inside: u32 = notes.iter().filter(fits).map(|n| n.end - n.start).sum();
        if most.is_none_or(|most| inside > most) {
            (most, low) = (Some(inside), from);
        }
    }
    Place::Folded { low }
}
