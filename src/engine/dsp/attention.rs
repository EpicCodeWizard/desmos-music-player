//! Which pitches were just struck.

use super::simd::{larger, on_best_cpu, smaller};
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
    let mut out = Grid { cols: strength.cols, data: vec![0.0; strength.data.len()] };
    attend(strength, &mut out);
    out
}

on_best_cpu!(fn attend(strength: &Grid, out: &mut Grid) = attend_body, attend_body);

#[inline(always)]
fn attend_body(strength: &Grid, out: &mut Grid) {
    let (cols, steps) = (strength.cols, strength.steps());
    let hop = 1.0 / STEPS_PER_SECOND as f64;
    let (fade, memory) = ((-hop / 0.05).exp() as f32, (-hop / 1.2).exp() as f32);
    // tunes usually sit on top, so lean 1.5 dB per octave towards higher pitches
    let tilt: Vec<f32> = (0..cols).map(|p| (0.25 * p as f64 / PER as f64 / 12.0).exp2() as f32).collect();

    // the loudest of three neighbours, for the last few steps
    let mut near = vec![0.0f32; LAG * cols];
    let (mut soft, mut struck) = (vec![0.0f32; cols + 2 * EDGE], vec![0.0f32; cols + 2 * EDGE]);
    let (mut two, mut four) = (struck.clone(), struck.clone());
    let (mut recent, mut limit) = (vec![0.0f32; cols], vec![0.0f32; cols]);
    for t in 0..steps {
        let row = strength.row(t);
        let level = &mut soft[EDGE..][..cols];
        if t == 0 || t + 1 == steps {
            level.copy_from_slice(row);
        } else {
            for (((l, a), b), c) in level.iter_mut().zip(strength.row(t - 1)).zip(row).zip(strength.row(t + 1)) {
                *l = (a + b + c) / 3.0;
            }
        }
        let level = &soft[EDGE..][..cols];
        let past = &mut near[t % LAG * cols..][..cols];
        for ((s, &l), &before) in struck[EDGE..][..cols].iter_mut().zip(level).zip(past.iter()) {
            let rise = if t >= LAG { larger(0.0, l - before) / LAG as f32 } else { 0.0 };
            let now = smaller(*s * fade + rise, l);
            *s = if now > SILENT { now } else { 0.0 };
        }
        for (((n, a), b), c) in past.iter_mut().zip(&soft[EDGE - 1..]).zip(level).zip(&soft[EDGE + 1..]) {
            *n = larger(*b, larger(*a, *c));
        }

        // While a note rings, its overtones swell and beat, which looks like the same note
        // being played an octave higher. A real strike there is far stronger.
        // the loudest of 2, then 4, then 7 neighbours
        widest(&struck, 1, &mut two);
        widest(&two, 2, &mut four);
        let (four, struck) = (&four[..cols + EDGE], &struck[..cols + 2 * EDGE]);
        for ((r, &a), &b) in recent.iter_mut().zip(four).zip(&four[EDGE..]) {
            *r = larger(larger(a, b), *r * memory);
        }
        limit.fill(0.0);
        for up in OVERTONES.map(|o| o * PER) {
            if up < cols {
                for (l, &r) in limit[up..].iter_mut().zip(&recent) {
                    *l = larger(*l, r);
                }
            }
        }
        let made = &mut out.data[t * cols..][..cols];
        for (((o, &s), &l), &k) in made.iter_mut().zip(&struck[EDGE..]).zip(&limit).zip(&tilt) {
            *o = if s > WOBBLE * l { s * k } else { 0.0 };
        }
    }
}

/// The larger of every value and the one `step` after it.
#[inline(always)]
fn widest(from: &[f32], step: usize, to: &mut [f32]) {
    for ((to, &a), &b) in to.iter_mut().zip(from).zip(&from[step..]) {
        *to = larger(a, b);
    }
}
