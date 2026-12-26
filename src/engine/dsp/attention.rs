//! Which pitches were just struck.

use super::simd::{larger, mul_add, on_best_cpu, smaller};
use crate::engine::types::{Grid, PER, STEPS_PER_SECOND};

const LAG: usize = 4;
const OVERTONES: [usize; 5] = [12, 19, 24, 28, 31];
/// Share of a note its overtones may wobble by.
const WOBBLE: f32 = 0.15;
/// Numbers far below this are slow to calculate with.
const SILENT: f32 = 1e-20;
/// Room on both sides of a row, so that neighbours need no special cases.
const EDGE: usize = 3;

/// How hard each pitch was just struck; notes still ringing fade out quickly.
///
/// If ringing counted, a soft note after loud ones would be lost, and with it every
/// pattern of broken chords.
pub fn attention(strength: &Grid) -> Grid {
    let steps = strength.steps();
    let mut out = Grid { cols: strength.cols, data: vec![0.0; strength.data.len()] };
    let mut ear = Ear::new(strength.cols);
    for (t, out) in out.data.chunks_mut(strength.cols).enumerate() {
        let around = (t > 0 && t + 1 < steps).then(|| [strength.row(t - 1), strength.row(t + 1)]);
        ear.hear(strength.row(t), around, out);
    }
    out
}

/// Works out attention step by step.
pub struct Ear {
    cols: usize,
    step: usize,
    tilt: Vec<f32>,
    /// The loudest of three neighbours, for the last few steps.
    near: Vec<f32>,
    level: Vec<f32>,
    struck: Vec<f32>,
    two: Vec<f32>,
    four: Vec<f32>,
    recent: Vec<f32>,
    limit: Vec<f32>,
}

impl Ear {
    pub fn new(cols: usize) -> Self {
        let wide = || vec![0.0; cols + 2 * EDGE];
        Ear {
            cols,
            step: 0,
            // tunes usually sit on top, so lean 1.5 dB per octave towards higher pitches
            tilt: (0..cols).map(|p| (0.25 * p as f64 / PER as f64 / 12.0).exp2() as f32).collect(),
            near: vec![0.0; LAG * cols],
            level: wide(),
            struck: wide(),
            two: wide(),
            four: wide(),
            recent: vec![0.0; cols],
            limit: vec![0.0; cols],
        }
    }

    /// The next step, with the ones before and after it unless it is the first or last.
    pub fn hear(&mut self, now: &[f32], around: Option<[&[f32]; 2]>, out: &mut [f32]) {
        hear(self, now, around, out);
    }
}

#[inline(always)]
fn hear_body<const FMA: bool>(ear: &mut Ear, now: &[f32], around: Option<[&[f32]; 2]>, out: &mut [f32]) {
    let hop = 1.0 / STEPS_PER_SECOND as f32;
    let (fade, memory) = ((-hop / 0.05).exp(), (-hop / 1.2).exp());
    let cols = ear.cols;
    let level = &mut ear.level[EDGE..][..cols];
    match around {
        Some([before, after]) => {
            for (((l, a), b), c) in level.iter_mut().zip(before).zip(now).zip(after) {
                *l = (a + b + c) / 3.0;
            }
        }
        None => level.copy_from_slice(now),
    }

    // a rise is measured against the pitch and its neighbours a few steps ago
    let level = &ear.level[EDGE..][..cols];
    let past = &mut ear.near[ear.step % LAG * cols..][..cols];
    let share = if ear.step >= LAG { 1.0 / LAG as f32 } else { 0.0 };
    ear.step += 1;
    for ((s, &l), &before) in ear.struck[EDGE..][..cols].iter_mut().zip(level).zip(past.iter()) {
        let rise = larger(0.0, l - before) * share;
        let now = smaller(mul_add::<FMA>(*s, fade, rise), l);
        *s = if now > SILENT { now } else { 0.0 };
    }
    for (((n, a), b), c) in past.iter_mut().zip(&ear.level[EDGE - 1..]).zip(level).zip(&ear.level[EDGE + 1..]) {
        *n = larger(*b, larger(*a, *c));
    }

    // While a note rings, its overtones swell and beat, which looks like the same note being
    // played an octave higher. A real strike there is far stronger.
    // First the loudest of 2, then 4, then 7 neighbours:
    widest(&ear.struck, 1, &mut ear.two);
    widest(&ear.two, 2, &mut ear.four);
    for ((r, &a), &b) in ear.recent.iter_mut().zip(&ear.four).zip(&ear.four[EDGE..]) {
        *r = larger(larger(a, b), *r * memory);
    }
    ear.limit.fill(0.0);
    for up in OVERTONES.map(|o| o * PER).into_iter().filter(|&up| up < cols) {
        for (l, &r) in ear.limit[up..].iter_mut().zip(&ear.recent) {
            *l = larger(*l, r);
        }
    }
    for (((o, &s), &l), &k) in out.iter_mut().zip(&ear.struck[EDGE..]).zip(&ear.limit).zip(&ear.tilt) {
        *o = if s > WOBBLE * l { s * k } else { 0.0 };
    }
}
on_best_cpu!(fn hear(ear: &mut Ear, now: &[f32], around: Option<[&[f32]; 2]>, out: &mut [f32])
    = hear_body::<true>, hear_body::<false>);

/// The larger of every value and the one `step` after it.
#[inline(always)]
fn widest(from: &[f32], step: usize, to: &mut [f32]) {
    for ((to, &a), &b) in to.iter_mut().zip(from).zip(&from[step..]) {
        *to = larger(a, b);
    }
}
