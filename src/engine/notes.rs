//! From a traced line to a clean list of notes, with more or less detail.

use super::types::{BINS, Curve, Grid, LOW_MIDI, Note, PER};
use std::f64::consts::TAU;

/// Least weight a note needs to stay. Anything above a third of a usual note is part of
/// the tune, not a blip, so the tuning may not go further.
pub const DETAILS: [f64; 7] = [0.0, 0.05, 0.1, 0.15, 0.2, 0.25, 0.3];

const OCTAVE: i64 = 12 * PER as i64;
/// A fifth, and a little for notes between two semitones.
const WIDEST_STEP: f64 = 7.5;
/// An octave, and a little.
const WIDEST_LEAP: f64 = 12.5;

impl Note {
    fn len(&self) -> f64 {
        f64::from(self.end - self.start)
    }
}

/// The value `percent` of the way through the sorted values. Reorders them.
fn percentile(values: &mut [f64], percent: usize) -> f64 {
    let at = (values.len() - 1) as f64 * percent as f64 / 100.0;
    let (_, &mut low, above) = values.select_nth_unstable_by(at as usize, f64::total_cmp);
    let next = above.iter().copied().min_by(f64::total_cmp);
    next.map_or(low, |next| low + (next - low) * at.fract())
}

pub fn median(values: impl Iterator<Item = f64>, scratch: &mut Vec<f64>) -> f64 {
    scratch.clear();
    scratch.extend(values);
    percentile(scratch, 50)
}

/// Stretches where `on` holds, as start..end.
pub fn runs(size: usize, on: impl Fn(usize) -> bool) -> impl Iterator<Item = (usize, usize)> {
    let mut at = 0;
    std::iter::from_fn(move || {
        let start = (at..size).find(|&i| on(i))?;
        at = (start..size).find(|&i| !on(i)).unwrap_or(size);
        Some((start, at))
    })
}

/// Turns a traced line into notes; `low` is the pitch of its lowest bin.
pub fn to_notes(curve: &Curve, low: f64) -> Vec<Note> {
    let Curve { on, path, power } = curve;
    let mut scratch: Vec<f64> = (0..on.len()).filter(|&t| on[t]).map(|t| power[t]).collect();
    if scratch.is_empty() {
        return Vec::new();
    }
    let level = percentile(&mut scratch, 75) + 1e-9;
    let at = |t: usize| power.get(t).copied().unwrap_or(0.0);
    let soft = |t: usize| (at(t.wrapping_sub(1)) + at(t) + at(t + 1)) / 3.0;

    let mut out = Vec::new();
    for (start, end) in runs(on.len(), |t| on[t]) {
        let mut a = start;
        for t in start + 1..=end {
            if t < end && path[t].abs_diff(path[t - 1]) <= 4 {
                if t - a <= 9 || end - t <= 6 {
                    continue;
                }
                let (after, before) = (soft((t + 3).min(end - 1)), soft(a.max(t - 4)));
                let again = after - before > 0.45 * level && after > 1.5 * before;
                if !again {
                    continue;
                }
            }
            if t - a >= 4 {
                let middle = median(path[a..t].iter().map(|&p| f64::from(p)), &mut scratch);
                out.push(Note {
                    start: a as u32,
                    end: t as u32,
                    pitch: low + middle / PER as f64,
                    strength: power[a..t].iter().copied().fold(f64::MIN, f64::max),
                });
            }
            a = t;
        }
    }
    out
}

/// How much louder bin `p` gets around step `a`.
fn rise(spectrum: &Grid, a: usize, p: i64) -> f64 {
    if p < 3 || p + 3 > BINS as i64 {
        return 0.0;
    }
    let (p, before) = (p as usize, a.min(14));
    let level = |t| spectrum.row(t)[p - 2..p + 3].iter().copied().fold(f32::MIN, f32::max);
    let floor = match before {
        0..=2 => 0.0,
        _ => (a - before..a - 2).map(level).fold(f32::MAX, f32::min),
    };
    let top = (a..spectrum.steps().min(a + 16)).map(level).fold(f32::MIN, f32::max);
    (f64::from(top) - f64::from(floor)).max(0.0)
}

/// Moves a note down an octave when its overtones say it was read too high.
///
/// A low note rings at 5 times its pitch. The same note an octave up cannot, because
/// that lies between its own overtones. When both octaves are played at once this
/// points at the lower one, which may belong to the other hand, so a move that strands
/// a note far from its neighbours is undone.
pub fn fix_octaves(notes: &mut [Note], spectrum: &Grid) {
    let fifth = (OCTAVE as f64 * 5f64.log2()).round() as i64;
    // the pitch as read, for the notes to move
    let read: Vec<Option<f64>> = notes
        .iter()
        .map(|n| {
            let high = ((n.pitch - LOW_MIDI) * PER as f64).round_ties_even() as i64;
            let (low, a) = (high - OCTAVE, n.start as usize);
            let own = rise(spectrum, a, high) + 1e-9;
            let is_low = rise(spectrum, a, low) > 0.03 * own && rise(spectrum, a, low + fifth) > 0.3 * own;
            is_low.then_some(n.pitch)
        })
        .collect();
    for (note, _) in notes.iter_mut().zip(&read).filter(|(_, read)| read.is_some()) {
        note.pitch -= 12.0;
    }
    if notes.len() < 2 {
        return;
    }
    let mut scratch = Vec::with_capacity(8);
    for (i, read) in read.iter().enumerate().filter_map(|(i, read)| Some((i, (*read)?))) {
        let around = (i.saturating_sub(4)..notes.len().min(i + 5)).filter(|&k| k != i);
        let middle = median(around.map(|k| notes[k].pitch), &mut scratch);
        if (notes[i].pitch - middle).abs() > (read - middle).abs() + 3.0 {
            notes[i].pitch = read;
        }
    }
}

/// Mean strength of a pitch over the first 0.3 s of a note.
fn sounding(strength: &Grid, pitch: f64, during: &Note) -> f64 {
    let c = ((pitch - LOW_MIDI) * PER as f64).round_ties_even().clamp(2.0, (strength.cols - 3) as f64) as usize;
    let steps = during.start as usize..(during.end.min(during.start + 30) as usize).min(strength.steps());
    let count = steps.len().max(1) as f64;
    steps.map(|t| strength.row(t)[c - 2..c + 3].iter().map(|&v| f64::from(v)).sum::<f64>()).sum::<f64>() / count
}

/// Stays on the tune when the other hand strikes a low note under it.
///
/// A new low note draws the line down while the tune still holds a louder one. Broken
/// chords also leave notes ringing, but their steps are a fifth at most. So a note more
/// than a fifth below its neighbour is not the tune if that neighbour sounds louder
/// all the while.
pub fn stay_on_top(notes: &mut Vec<Note>, strength: &Grid) {
    let under = |low: &Note, high: &Note| {
        high.pitch - low.pitch > WIDEST_STEP
            && sounding(strength, high.pitch, low) > sounding(strength, low.pitch, low)
    };
    let mut kept: Vec<Note> = Vec::with_capacity(notes.len());
    for note in notes.iter() {
        match kept.last_mut() {
            Some(last) if note.start - last.end < 6 && under(note, last) => last.end = note.end,
            _ => kept.push(*note),
        }
    }
    // the first note may begin in the middle of the one that comes next
    if let [first, second, ..] = &mut kept[..]
        && second.start - first.end < 6
        && under(first, second)
    {
        first.pitch = second.pitch;
    }
    *notes = kept;
}

/// How far the recording sits from whole semitones.
pub fn tuning(notes: &[Note]) -> f64 {
    let (mut re, mut im) = (0.0, 0.0);
    for n in notes {
        let (sin, cos) = (TAU * n.pitch).sin_cos();
        re += n.strength * n.len() * cos;
        im += n.strength * n.len() * sin;
    }
    im.atan2(re) / TAU
}

/// Snaps to semitones, absorbs flickers, and joins notes into an unbroken line.
pub fn clean_tune(notes: &[Note], off: f64, hold: u32) -> Vec<Note> {
    let mut out: Vec<Note> = Vec::with_capacity(notes.len());
    for n in notes {
        let pitch = (n.pitch - off).round_ties_even();
        match out.last_mut() {
            Some(last) if n.start - last.end < 6 && last.pitch == pitch && n.start - last.start < 9 => {
                last.end = n.end;
                last.strength = n.strength.max(last.strength);
            }
            Some(last) if n.end - n.start < 5 => last.end = n.end,
            _ => out.push(Note { pitch, ..*n }),
        }
    }
    for i in 1..out.len() {
        if out[i].start - out[i - 1].end <= hold {
            out[i - 1].end = out[i].start;
        }
    }
    out
}

/// How much each note matters: strength times length, 1 being a usual note.
///
/// Both are needed. A soft note of full length can be part of the pattern, and a quick
/// one can be an ornament. Quick and soft together is a stray blip.
fn weights<'a>(notes: &'a [Note], scratch: &mut Vec<f64>) -> impl Iterator<Item = f64> + use<'a> {
    let length = median(notes.iter().map(Note::len), scratch);
    let strength = median(notes.iter().map(|n| n.strength), scratch) + 1e-9;
    notes.iter().map(move |n| (n.strength / strength).min(1.5) * (n.len() / length).min(1.0))
}

/// True when `b` is only `a` still ringing, not a new strike of the same note.
fn rings_on(a: &Note, b: &Note) -> bool {
    b.pitch == a.pitch && b.start - a.end < 6 && (b.strength < 0.5 * a.strength || a.end - a.start < 12)
}

fn weakest(notes: &[Note], scratch: &mut Vec<f64>) -> (usize, f64) {
    let first = (0, f64::INFINITY);
    weights(notes, scratch).enumerate().fold(first, |least, w| if w.1 < least.1 { w } else { least })
}

/// The tune without the notes that weigh less than each of `DETAILS`; the note before
/// a dropped one holds on. Pairs of (index into `DETAILS`, notes), without repeats.
pub fn simplify(notes: &[Note]) -> Vec<(u8, Vec<Note>)> {
    let mut found = vec![(0, notes.to_vec())];
    let (mut out, mut scratch, mut level) = (notes.to_vec(), Vec::new(), 1);
    while level < DETAILS.len() {
        for i in (1..out.len()).rev() {
            if rings_on(&out[i - 1], &out[i]) {
                out[i - 1].end = out[i].end;
                out[i - 1].strength = out[i - 1].strength.max(out[i].strength);
                out.remove(i);
            }
        }
        let (k, weight) = weakest(&out, &mut scratch);
        let kept = if out.len() == 1 { f64::INFINITY } else { weight };
        if kept >= DETAILS[level] {
            if found.last().is_none_or(|(_, last)| *last != out) {
                found.push((level as u8, out.clone()));
            }
            level = DETAILS.iter().position(|&least| least > kept).unwrap_or(DETAILS.len());
            if level == DETAILS.len() {
                break;
            }
        }
        if k > 0 && out[k].start - out[k - 1].end < 6 {
            out[k - 1].end = out[k].end;
        }
        out.remove(k);
    }
    found
}

/// Shows the tune with every number of notes, from all of them down to one flat line.
/// Goes in the order simplify() does: false repeats, then whatever matters least.
pub fn detail_steps(notes: &[Note], mut show: impl FnMut(&[Note])) {
    let (mut out, mut scratch) = (notes.to_vec(), Vec::new());
    while out.len() > 1 {
        show(&out);
        let ringing = (1..out.len()).rev().find(|&i| rings_on(&out[i - 1], &out[i]));
        let k = ringing.unwrap_or_else(|| weakest(&out, &mut scratch).0);
        if ringing.is_some() {
            out[k - 1].strength = out[k - 1].strength.max(out[k].strength);
        }
        if k > 0 && out[k].start - out[k - 1].end < 6 {
            out[k - 1].end = out[k].end;
        } else if k == 0 && out[1].start - out[0].end < 6 {
            out[1].start = out[0].start;
        }
        out.remove(k);
    }
    let mut by_pitch: Vec<(f64, f64)> = notes.iter().map(|n| (n.pitch, n.len())).collect();
    by_pitch.sort_by(|a, b| a.0.total_cmp(&b.0));
    let half = by_pitch.iter().map(|n| n.1).sum::<f64>() / 2.0;
    let mut so_far = 0.0;
    let middle = by_pitch.iter().find(|n| {
        so_far += n.1;
        so_far >= half
    });
    out[0] = Note {
        start: notes[0].start,
        end: notes[notes.len() - 1].end,
        pitch: middle.map_or(notes[0].pitch, |n| n.0),
        strength: out[0].strength,
    };
    show(&out);
}

/// How much the line behaves like one tune: the share of its events that are real notes
/// rather than blips and false repeats, less for every leap.
///
/// Tunes hardly ever leap more than an octave. A line that does so again and again is
/// jumping between two hands. A leap spoils the notes on both of its sides, so it counts
/// twice.
pub fn steadiness(notes: &[Note]) -> f64 {
    let good: f64 = weights(notes, &mut Vec::new()).map(|w| (w / 0.25).min(1.0)).sum();
    let repeats = notes.windows(2).filter(|n| rings_on(&n[0], &n[1])).count();
    let leaps = notes.windows(2).filter(|n| (n[1].pitch - n[0].pitch).abs() > WIDEST_LEAP).count();
    good / (notes.len() + repeats) as f64 * (1.0 - leaps as f64 / notes.len() as f64).powi(2)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::engine::types::PITCHES;

    /// What stays of notes given as (start, end, pitch), while the pitches in `sounds` sound throughout.
    fn stays(notes: &[(u32, u32, f64)], sounds: &[(f64, f32)]) -> Vec<(u32, u32, f64)> {
        let mut strength = Grid { cols: PITCHES, data: vec![0.0; 200 * PITCHES] };
        for row in strength.data.chunks_mut(PITCHES) {
            for &(pitch, level) in sounds {
                row[((pitch - LOW_MIDI) * PER as f64) as usize] = level;
            }
        }
        let mut notes: Vec<Note> =
            notes.iter().map(|&(start, end, pitch)| Note { start, end, pitch, strength: 1.0 }).collect();
        stay_on_top(&mut notes, &strength);
        notes.iter().map(|n| (n.start, n.end, n.pitch)).collect()
    }

    #[test]
    fn holds_the_tune_over_the_other_hand() {
        // a quieter A3 under a ringing A4 is the left hand
        let notes = [(0, 50, 69.0), (50, 100, 57.0), (100, 150, 72.0)];
        assert_eq!(stays(&notes, &[(69.0, 2.0), (57.0, 1.0)]), [(0, 100, 69.0), (100, 150, 72.0)]);
        // a louder one is a real leap
        assert_eq!(stays(&notes, &[(69.0, 1.0), (57.0, 2.0)]), notes);
        // the steps of a broken chord are small, however long they ring
        let chord = [(0, 50, 67.0), (50, 100, 62.0), (100, 150, 60.0)];
        assert_eq!(stays(&chord, &[(67.0, 3.0), (62.0, 1.0), (60.0, 1.0)]), chord);
    }

    #[test]
    fn one_hand_is_steadier_than_two() {
        let line = |pitches: [f64; 6]| -> Vec<Note> {
            let note = |(i, &pitch): (usize, &f64)| Note { start: i as u32 * 40, end: i as u32 * 40 + 40, pitch, strength: 1.0 };
            pitches.iter().enumerate().map(note).collect()
        };
        assert_eq!(steadiness(&line([67.0, 69.0, 72.0, 60.0, 76.0, 74.0])), 1.0 * (5.0f64 / 6.0).powi(2));
        assert_eq!(steadiness(&line([67.0, 69.0, 72.0, 60.0, 72.0, 74.0])), 1.0);
        assert!(steadiness(&line([67.0, 53.0, 72.0, 55.0, 76.0, 52.0])) < 0.1);
    }

    #[test]
    fn starts_on_the_tune() {
        assert_eq!(stays(&[(0, 30, 57.0), (30, 60, 69.0)], &[(69.0, 2.0), (57.0, 1.0)])[0], (0, 30, 69.0));
        assert_eq!(stays(&[(0, 30, 57.0)], &[(69.0, 2.0)]), [(0, 30, 57.0)]);
        assert!(stays(&[], &[]).is_empty());
    }
}
