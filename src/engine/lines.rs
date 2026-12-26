//! From notes to the lines on the screen, with harmony below the melody.

use super::fit::{Fit, Place};
use super::notes::{DETAILS, median, runs, simplify, steadiness};
use super::score::{Catch, Contour, purity};
use super::types::{Grid, LOW_MIDI, Line, MAX_LINES, Note, PER, PITCHES, Piece, SPAN};
use rayon::prelude::*;

pub const HARMONY_DETAILS: [f64; 8] = [0.05, 0.1, 0.15, 0.2, 0.3, 0.4, 0.5, 0.7];

const MAX_HARMONY: usize = MAX_LINES - 1;
/// Closer than three semitones, two lines blur into one.
const APART: f64 = 2.8;
const OVERTONES: [f64; 6] = [0.0, 12.0, 19.0, 24.0, 28.0, 31.0];
/// Steps for which a melody note may still ring after it ends.
const RINGING: usize = 60;
/// Where the search for the best details starts, as indexes: melody, then every harmony line.
const STARTS: [(u8, u8); 3] = [(3, 0), (3, 3), (6, 5)];

/// Adds a piece; a repeated note needs a short drop before it to be heard.
fn append(line: &mut Line, note: &Note, height: f64, gap: f64) {
    let (start, end) = (f64::from(note.start) * 0.01, f64::from(note.end) * 0.01);
    if let Some(last) = line.last_mut()
        && start - last.end < gap
        && (last.height - height).abs() < 0.05
    {
        last.end = (last.start + 0.03).max(start - 0.028);
    }
    line.push(Piece { start, end, height });
}

pub fn draw(notes: &[Note], place: &Place) -> Line {
    let mut line = Vec::with_capacity(notes.len());
    for note in notes {
        append(&mut line, note, place.at(note.pitch).clamp(0.02, SPAN), 0.001);
    }
    line
}

/// A note struck together with a melody note.
#[derive(Clone, Copy)]
struct Partner {
    height: f64,
    pitch: f64,
    /// Compared with the melody, at most 1.
    strength: f64,
}

type Chord = ([Option<Partner>; MAX_HARMONY], usize);

/// The bins of a note and its overtones.
fn covered(note: &Note) -> impl Iterator<Item = (usize, usize)> {
    OVERTONES.into_iter().map(move |over| {
        let c = ((note.pitch + over - LOW_MIDI) * PER as f64).round_ties_even() as i64;
        let bin = |p: i64| p.clamp(0, PITCHES as i64) as usize;
        (bin(c - 4), bin(c + 5))
    })
}

/// How hard each pitch was struck around the start of note `k`, without the melody and
/// its overtones, so what is left is other instruments.
fn struck_with(attention: &Grid, tune: &[Note], k: usize) -> [f32; PITCHES] {
    let mut top = [0.0; PITCHES];
    let start = tune[k].start as usize;
    for t in start.saturating_sub(5)..attention.steps().min(start + 12) {
        let mut row = [0.0; PITCHES];
        row.copy_from_slice(attention.row(t));
        let first = tune.partition_point(|n| n.end as usize + RINGING <= t);
        for note in tune[first..].iter().take_while(|n| n.start as usize <= t) {
            covered(note).for_each(|(from, to)| row[from..to].fill(0.0));
        }
        top.iter_mut().zip(&row).for_each(|(top, &v)| *top = if v > *top { v } else { *top });
    }
    top
}

/// The notes struck with melody note `k`, strongest first.
///
/// Every line is as loud as the tune, so a note that starts on its own, or sits above
/// the tune, is heard as part of it. Harmony therefore starts and stops with the melody
/// and stays below it.
fn chord(attention: &Grid, tune: &[Note], k: usize, usual: f64, place: &Place) -> Chord {
    let top = struck_with(attention, tune, k);
    let (melody, level, lead) = (tune[k].pitch, tune[k].strength.max(usual), place.at(tune[k].pitch));
    let mut order = Vec::with_capacity(PITCHES);
    for c in 0..PITCHES {
        let near = &top[c.saturating_sub(3)..PITCHES.min(c + 4)];
        let near: f64 = near.iter().map(|&v| f64::from(v)).sum();
        if near / level >= 0.05 {
            order.push((near, top[c], c));
        }
    }
    // a lone peak spreads evenly over its neighbours, so ties go to the peak itself
    order.sort_unstable_by(|a, b| b.0.total_cmp(&a.0).then(b.1.total_cmp(&a.1)).then(a.2.cmp(&b.2)));

    let (mut chosen, mut count) = ([None::<Partner>; MAX_HARMONY], 0);
    for &(near, _, c) in order.iter().take(200) {
        if count == MAX_HARMONY {
            break;
        }
        let pitch = (LOW_MIDI + c as f64 / PER as f64).round_ties_even();
        let height = lead - (melody - pitch) % 12.0;
        let clear = lead - height >= APART
            && chosen[..count].iter().flatten().all(|other| (height - other.height).abs() >= APART);
        if pitch < melody && height >= 0.1 && clear {
            chosen[count] = Some(Partner { height, pitch, strength: (near / level).min(1.0) });
            count += 1;
        }
    }
    (chosen, count)
}

/// A melody with everything that could be played below it.
pub struct Arrangement {
    pub tune: Vec<Note>,
    pub lead: Line,
    chords: Vec<Chord>,
}

impl Arrangement {
    pub fn new(attention: &Grid, tune: Vec<Note>, fit: Fit, with_harmony: bool) -> Self {
        let place = fit.place(&tune);
        let usual = median(tune.iter().map(|n| n.strength), &mut Vec::new());
        let notes = if with_harmony { tune.len() } else { 0 };
        let chords =
            (0..notes).into_par_iter().map(|k| chord(attention, &tune, k, usual, &place)).collect();
        Self { lead: draw(&tune, &place), tune, chords }
    }

    /// The notes of harmony line `i` at least `detail` as strong as the tune.
    /// Needs two melody notes in a row, so nothing cuts in by itself.
    fn harmony(&self, i: usize, detail: f64) -> impl Iterator<Item = (&Note, Partner)> {
        let partner = move |k: usize| self.chords[k].0[i].filter(|p| p.strength >= detail);
        runs(self.chords.len(), move |k| partner(k).is_some())
            .filter(|(start, end)| end - start >= 2)
            .flat_map(|(start, end)| start..end)
            .filter_map(move |k| Some((&self.tune[k], partner(k)?)))
    }

    /// The melody and a line for each detail, without those that stay empty.
    pub fn lines(&self, details: &[u8]) -> Vec<Line> {
        let mut lines = vec![self.lead.clone()];
        for (i, &detail) in details.iter().enumerate() {
            let mut line = Vec::new();
            for (note, partner) in self.harmony(i, HARMONY_DETAILS[detail as usize]) {
                append(&mut line, note, partner.height, 0.03);
            }
            if !line.is_empty() {
                lines.push(line);
            }
        }
        lines
    }
}

/// A melody at one level of detail, with the parts of its score that stay the same.
pub struct Melody {
    pub arrangement: Arrangement,
    heard: f64,
    pub steady: f64,
}

/// The best tune at every level of detail, to add harmony to.
pub struct Melodies {
    pub melodies: Vec<Melody>,
    /// Which melody belongs to each of `DETAILS`.
    of_detail: [u8; DETAILS.len()],
}

/// One harmony line at one detail.
#[derive(Clone, Copy, Default)]
struct Backing {
    notes: usize,
    /// Seconds of sound that do not belong there.
    wrong: f64,
    caught: f64,
}

/// An arrangement worth simulating. `details` has the melody's first.
pub struct Choice {
    pub melody: usize,
    pub details: Vec<u8>,
    /// Everything in the score but how the simulated sound is heard.
    pub share: f64,
}

impl Melodies {
    pub fn new(attention: &Grid, contour: &Contour, full: &[Note], fit: Fit) -> Self {
        let levels = simplify(full);
        let mut of_detail = [0; DETAILS.len()];
        for (i, (level, _)) in levels.iter().enumerate() {
            of_detail[*level as usize..].fill(i as u8);
        }
        let melodies = levels
            .into_par_iter()
            .map(|(_, tune)| {
                let arrangement = Arrangement::new(attention, tune, fit, true);
                let heard = contour.of_line(&arrangement.lead);
                let steady = steadiness(&arrangement.tune);
                Melody { arrangement, heard, steady }
            })
            .collect();
        Self { melodies, of_detail }
    }

    /// Sets the detail of every line, one at a time, until no change helps.
    /// Returns the best settings, best first; none if there is no real harmony.
    pub fn choose(&self, catch: &Catch, count: usize) -> Vec<Choice> {
        let tables: Vec<_> = self.melodies.iter().map(|m| backings(&m.arrangement, catch, count - 1)).collect();
        // (score, share), or nothing where a harmony line is too short
        let build = |details: &[u8]| {
            let melody = self.of_detail[details[0] as usize] as usize;
            let (Melody { arrangement, heard, steady }, (lead, table)) = (&self.melodies[melody], &tables[melody]);
            let (mut caught, mut wrong) = (*lead, 0.0);
            for (line, &detail) in table.iter().zip(&details[1..]) {
                let backing = line[detail as usize];
                if backing.notes < arrangement.tune.len().min(4) {
                    return None;
                }
                caught += backing.caught;
                wrong += backing.wrong;
            }
            let share = caught * steady * purity(&arrangement.tune, wrong);
            Some((heard * share, share))
        };

        type Seen = Vec<(Vec<u8>, Option<(f64, f64)>)>;
        let mut seen: Seen = Vec::new();
        let look = |seen: &Seen, details: &[u8]| seen.iter().find(|s| s.0 == details).map(|s| s.1);
        for (first, others) in STARTS {
            let mut now = vec![others; count];
            now[0] = first;
            loop {
                let before = now.clone();
                for k in 0..count {
                    let options = if k == 0 { DETAILS.len() } else { HARMONY_DETAILS.len() };
                    for detail in 0..options as u8 {
                        let mut trial = now.clone();
                        trial[k] = detail;
                        let result = look(&seen, &trial).unwrap_or_else(|| {
                            let built = build(&trial);
                            seen.push((trial.clone(), built));
                            built
                        });
                        let best = look(&seen, &now).flatten();
                        if result.is_some_and(|new| best.is_none_or(|best| new.0 > best.0)) {
                            now = trial;
                        }
                    }
                }
                if now == before {
                    break;
                }
            }
        }
        let mut found: Vec<_> = seen.into_iter().filter_map(|(details, built)| Some((details, built?))).collect();
        found.sort_by(|a, b| b.1.0.total_cmp(&a.1.0));
        found.truncate(4);
        let choice = |(details, (_, share)): (Vec<u8>, (f64, f64))| {
            Choice { melody: self.of_detail[details[0] as usize] as usize, details, share }
        };
        found.into_iter().map(choice).collect()
    }
}

/// What the melody catches, and every harmony line at every detail.
fn backings(arrangement: &Arrangement, catch: &Catch, lines: usize) -> (f64, Vec<[Backing; 8]>) {
    let backing = |i, detail| {
        arrangement.harmony(i, detail).fold(Backing::default(), |sum, (note, partner)| {
            let seconds = f64::from(note.end - note.start) * 0.01;
            Backing {
                notes: sum.notes + 1,
                wrong: sum.wrong + seconds * (1.0 - partner.strength),
                caught: sum.caught + catch.note(&Note { pitch: partner.pitch, ..*note }),
            }
        })
    };
    let table = (0..lines).map(|i| HARMONY_DETAILS.map(|detail| backing(i, detail))).collect();
    (catch.line(&arrangement.tune), table)
}
