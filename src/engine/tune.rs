//! Finds the tune: reads the recording in many ways and picks readings worth simulating.

use super::dsp;
use super::fit::Fit;
use super::notes::{clean_tune, fix_octaves, median, simplify, stay_on_top, to_notes, tuning};
use super::score::{Catch, Contour, quick_score, quick_scores};
use super::types::{Curve, Grid, LOW_MIDI, Note, PER, PITCHES};
use rayon::prelude::*;
use std::collections::{HashMap, HashSet};
use std::hash::{DefaultHasher, Hash, Hasher};
use std::sync::{Arc, Mutex, OnceLock};

/// Readings of the tune to simulate in full.
const TRIALS: usize = 24;
const HOLDS: [u32; 3] = [25, 60, 150];
/// Semitones in the widest band searched.
const WIDEST: usize = 48;
/// Every way of looking at a band of pitches: (quiet, jump).
pub const WAYS: [(f32, f32); 9] = [
    (0.06, 0.4),
    (0.06, 0.8),
    (0.06, 1.6),
    (0.12, 0.4),
    (0.12, 0.8),
    (0.12, 1.6),
    (0.22, 0.4),
    (0.22, 0.8),
    (0.22, 1.6),
];

/// The strongest line in the whole recording, or None if it has no tune.
pub fn find_line(attention: &Grid, spectrum: &Grid) -> Option<Curve> {
    let mut line = dsp::find_curve(attention, 0, PITCHES, 0.12, 0.8)?;
    let mut notes = to_notes(&line, LOW_MIDI);
    fix_octaves(&mut notes, spectrum);
    let mut scratch = Vec::new();
    for n in &notes {
        let path = &mut line.path[n.start as usize..n.end as usize];
        let read = median(path.iter().map(|&p| f64::from(p)), &mut scratch);
        if read - (n.pitch - LOW_MIDI) * PER as f64 > 6.0 * PER as f64 {
            path.iter_mut().for_each(|p| *p = p.saturating_sub(12 * PER as u16));
        }
    }
    Some(line)
}

/// How hard each of the 12 tones was struck at every step.
pub fn tones_struck(attention: &Grid, line: &Curve) -> Grid {
    let off = tuning(&to_notes(line, LOW_MIDI));
    let tones: Vec<(usize, usize, usize)> = (0..PITCHES / PER)
        .map(|semi| {
            let c = ((semi as f64 + off) * PER as f64).round_ties_even().clamp(0.0, PITCHES as f64 - 1.0) as usize;
            ((semi + LOW_MIDI as usize) % 12, c.saturating_sub(3), PITCHES.min(c + 4))
        })
        .collect();
    let mut data = vec![0f32; attention.steps() * 12];
    data.par_chunks_exact_mut(12).with_min_len(256).enumerate().for_each(|(t, struck)| {
        let row = attention.row(t);
        for &(tone, from, to) in &tones {
            struck[tone] = struck[tone].max(row[from..to].iter().sum());
        }
    });
    Grid { cols: 12, data }
}

/// The order a Python set of up to three numbers goes through; it settles ties between readings.
fn set_order(values: [usize; 3]) -> impl Iterator<Item = usize> {
    let mut table = [None; 8];
    for v in values {
        let (mut i, mut rest) = (v & 7, v);
        while table[i].is_some_and(|other| other != v) {
            rest >>= 5;
            i = (i * 5 + 1 + rest) & 7;
        }
        table[i] = Some(v);
    }
    table.into_iter().flatten()
}

/// Bands of pitch to look for the tune in, as (lowest bin, width). With `keep`, only the
/// narrowest that hold this share of the sound.
pub fn bands(line: &Curve, keep: Option<f64>) -> Vec<(usize, usize)> {
    let mut share = [0.0; PITCHES];
    for t in (0..line.on.len()).filter(|&t| line.on[t]) {
        share[usize::from(line.path[t])] += line.power[t].sqrt();
    }
    let mut total = [0.0; PITCHES + 1];
    for p in 0..PITCHES {
        total[p + 1] = total[p] + share[p];
    }
    let all = f64::max(total[PITCHES], f64::MIN_POSITIVE);

    let mut found = Vec::new();
    for width in (12..=WIDEST).step_by(2).map(|semis| semis * PER) {
        let inside: Vec<f64> = (0..=PITCHES - width).map(|a| total[a + width] / all - total[a] / all).collect();
        let cover = inside.iter().copied().fold(f64::MIN, f64::max);
        // a tune spread wider than the widest band gets that one
        if width < WIDEST * PER && keep.is_some_and(|keep| cover < keep.min(0.999)) {
            continue;
        }
        let good: Vec<usize> = (0..inside.len()).filter(|&a| inside[a] >= cover - 0.04).collect();
        let ends = [good[0], good[good.len() / 2], good[good.len() - 1]];
        found.extend(set_order(ends).map(|a| (a, width)));
        if keep.is_some() || cover > 0.999 {
            break;
        }
    }
    found
}

/// One way to read the tune, with its score for every fit.
pub struct Reading {
    pub notes: Vec<Note>,
    scores: OnceLock<[f64; 3]>,
}

impl Reading {
    pub fn scores(&self) -> [f64; 3] {
        *self.scores.get().expect("every reading is scored when it is found")
    }
    pub fn best(&self) -> f64 {
        self.scores().into_iter().fold(0.0, f64::max)
    }
}

/// Finds readings. Many bands and holds lead to the very same notes, which are scored once.
pub struct Reader<'a> {
    pub attention: &'a Grid,
    pub spectrum: &'a Grid,
    pub strength: &'a Grid,
    pub contour: &'a Contour,
    pub catch: &'a Catch,
    pub known: Mutex<HashMap<u64, Arc<Reading>>>,
}

impl Reader<'_> {
    pub fn read(&self, (low, width): (usize, usize), ways: &[(f32, f32)]) -> Vec<Arc<Reading>> {
        let curves = dsp::find_curves(self.attention, low, width, ways);
        let mut found: Vec<Arc<Reading>> = Vec::with_capacity(ways.len() * HOLDS.len());
        for curve in curves.into_iter().flatten() {
            let mut raw = to_notes(&curve, LOW_MIDI + low as f64 / PER as f64);
            fix_octaves(&mut raw, self.spectrum);
            stay_on_top(&mut raw, self.strength);
            if raw.is_empty() {
                continue;
            }
            let off = tuning(&raw);
            found.extend(HOLDS.map(|hold| self.score(clean_tune(&raw, off, hold))));
        }
        found
    }

    fn score(&self, notes: Vec<Note>) -> Arc<Reading> {
        let mut hasher = DefaultHasher::new();
        for n in &notes {
            (n.start, n.end, n.pitch.to_bits(), n.strength.to_bits()).hash(&mut hasher);
        }
        let new = Arc::new(Reading { notes, scores: OnceLock::new() });
        let known = self.known.lock().unwrap().entry(hasher.finish()).or_insert_with(|| new.clone()).clone();
        let reading = if known.notes == new.notes { known } else { new };
        reading.scores.get_or_init(|| quick_scores(self.contour, self.catch, &reading.notes));
        reading
    }
}

/// A reading at some level of detail.
pub struct Finalist {
    pub notes: Vec<Note>,
    /// The tune before any detail was left out.
    pub full: Arc<Reading>,
    pub fit: Fit,
    pub score: f64,
}

fn alike(a: &[Note], b: &[Note]) -> bool {
    let same = |(a, b): (&Note, &Note)| a.start / 3 == b.start / 3 && a.end / 3 == b.end / 3 && a.pitch == b.pitch;
    a.len() == b.len() && a.iter().zip(b).all(same)
}

/// The first `limit` options that really differ.
fn distinct<T>(options: impl Iterator<Item = T>, limit: usize, of: impl Fn(&T) -> (Fit, &[Note])) -> Vec<T> {
    let mut kept: Vec<T> = Vec::with_capacity(limit);
    for option in options {
        let (fit, notes) = of(&option);
        if !kept.iter().map(&of).any(|other| other.0 == fit && alike(other.1, notes)) {
            kept.push(option);
            if kept.len() == limit {
                break;
            }
        }
    }
    kept
}

/// The best readings of the tune, each at several levels of detail.
pub fn finalists(readings: Vec<Arc<Reading>>, contour: &Contour, catch: &Catch) -> Vec<Finalist> {
    let mut seen = HashSet::new();
    let mut ranked: Vec<(f64, Fit, Arc<Reading>)> = Vec::new();
    for reading in readings {
        if seen.insert(Arc::as_ptr(&reading)) {
            let scores = reading.scores();
            ranked.extend(Fit::ALL.iter().zip(scores).map(|(&fit, score)| (score, fit, reading.clone())));
        }
    }
    ranked.sort_by(|a, b| b.0.total_cmp(&a.0));
    let best = distinct(ranked.into_iter(), 3 * TRIALS, |r| (r.1, &r.2.notes));
    let mut options: Vec<Finalist> = best
        .into_par_iter()
        .flat_map_iter(|(known, fit, full)| {
            simplify(&full.notes).into_iter().map(move |(level, notes)| {
                let score = if level == 0 { known } else { quick_score(contour, catch, &notes, fit) };
                Finalist { notes, full: full.clone(), fit, score }
            })
        })
        .collect();
    options.sort_by(|a, b| b.score.total_cmp(&a.score));
    distinct(options.into_iter(), TRIALS, |o| (o.fit, &o.notes))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn there_is_always_a_band() {
        // as far apart as notes can be
        let path = vec![0, PITCHES as u16 - 1, 150, 160];
        let line = Curve { on: vec![true; 4], path, power: vec![1.0; 4] };
        for keep in [None, Some(1.0), Some(0.75), Some(0.5), Some(0.35)] {
            assert!(!bands(&line, keep).is_empty(), "{keep:?}");
        }
        assert_eq!(bands(&line, Some(1.0))[0].1, WIDEST * PER);
        assert_eq!(bands(&line, Some(0.5))[0].1, 12 * PER);
    }
}
