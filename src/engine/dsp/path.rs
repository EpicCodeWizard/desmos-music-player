//! The line through a picture of pitches that captures the most sound.

use std::collections::VecDeque;

use super::simd::{Lanes, larger, on_best_cpu, smaller};
use crate::engine::types::{Curve, Grid, PER};

/// Cost of gliding one bin.
const SLOPE: f64 = 0.35;
/// Extra cost per bin of a jump.
const FAR: f64 = 0.012;
/// Sums that differ by less may differ only in how they were rounded.
const SLACK: f64 = 1e-9;
/// Steps between attempts to settle the oldest part of the line.
const BLOCK: usize = 128;

/// The value at `percent` of the sorted values, between two of them if needed.
pub fn percentile(values: &mut [f32], percent: f64) -> f64 {
    let at = (values.len() - 1) as f64 * percent / 100.0;
    let (_, &mut low, above) = values.select_nth_unstable_by(at as usize, f32::total_cmp);
    let next = above.iter().copied().min_by(f32::total_cmp).unwrap_or(low);
    low as f64 + (next as f64 - low as f64) * at.fract()
}

/// The part of a grid being searched, as how strongly each point attracts the line.
#[derive(Clone, Copy)]
struct Picture<'a> {
    grid: &'a Grid,
    low: usize,
    width: usize,
    loud: f32,
}

impl<'a> Picture<'a> {
    fn new(grid: &'a Grid, low: usize, width: usize) -> Self {
        let mut tops = vec![0.0; grid.steps()];
        find_tops(grid, low, width, &mut tops);
        Picture { grid, low, width, loud: (percentile(&mut tops, 90.0) + 1e-9) as f32 }
    }

    /// Step `t`, with a share of the neighbouring bins.
    #[inline(always)]
    fn blur(&self, t: usize, out: &mut [f32]) {
        let row = &self.grid.row(t)[self.low..][..self.width];
        let out = &mut out[..self.width];
        for i in 1..self.width - 1 {
            out[i] = row[i] + 0.7 * (row[i - 1] + row[i + 1]);
        }
        out[0] = row[0] + 0.7 * row[1];
        out[self.width - 1] = row[self.width - 1] + 0.7 * row[self.width - 2];
    }
}

#[inline(always)]
fn tops_body(grid: &Grid, low: usize, width: usize, tops: &mut [f32]) {
    for (t, top) in tops.iter_mut().enumerate() {
        let mut best = [0.0f32; 8];
        let row = &grid.row(t)[low..][..width];
        for v in row.chunks(8) {
            for (b, &v) in best.iter_mut().zip(v) {
                *b = larger(v, *b);
            }
        }
        *top = best.into_iter().fold(0.0, larger);
    }
}
on_best_cpu!(fn find_tops(grid: &Grid, low: usize, width: usize, tops: &mut [f32]) = tops_body, tops_body);

/// Where each line came from. Lines soon share their past, and that part is settled and dropped,
/// so this stays small however long the song is.
struct Trail {
    states: usize,
    lanes: usize,
    /// `back[t][state][lane]`: the state before.
    blocks: VecDeque<Vec<u16>>,
    first: usize,
    spare: Vec<Vec<u16>>,
    settled: Vec<usize>,
    paths: Vec<Vec<u16>>,
    seen: Vec<u32>,
    mark: u32,
}

impl Trail {
    fn new(steps: usize, states: usize, lanes: usize) -> Self {
        Trail {
            states,
            lanes,
            blocks: VecDeque::new(),
            first: 0,
            spare: Vec::new(),
            settled: vec![0; lanes],
            paths: vec![vec![0; steps]; lanes],
            seen: vec![0; states],
            mark: 0,
        }
    }

    /// The links to fill in at step `t`.
    fn links(&mut self, t: usize) -> &mut [u16] {
        let row = self.states * self.lanes;
        if t % BLOCK == 0 {
            if t > 0 {
                self.settle(t - 1);
            }
            self.blocks.push_back(self.spare.pop().unwrap_or_else(|| vec![0; BLOCK * row]));
        }
        &mut self.blocks.back_mut().unwrap()[t % BLOCK * row..][..row]
    }

    fn before(&self, t: usize, state: u16, lane: usize) -> u16 {
        let t = t - self.first;
        self.blocks[t / BLOCK][(t % BLOCK * self.states + state as usize) * self.lanes + lane]
    }

    /// Writes the line that is in `state` at step `last`, back to where it is settled.
    fn write(&mut self, last: usize, mut state: u16, lane: usize) {
        for t in (self.settled[lane]..=last).rev() {
            self.paths[lane][t] = state;
            state = self.before(t, state, lane);
        }
        self.settled[lane] = last + 1;
    }

    /// Settles all steps that every possible line up to step `last` agrees on.
    fn settle(&mut self, last: usize) {
        for lane in 0..self.lanes {
            let mut alive: Vec<u16> = (0..self.states as u16).collect();
            let mut t = last;
            while alive.len() > 1 && t > self.settled[lane] {
                self.mark += 1;
                let mut kept = 0;
                for i in 0..alive.len() {
                    let state = self.before(t, alive[i], lane);
                    if self.seen[state as usize] != self.mark {
                        self.seen[state as usize] = self.mark;
                        alive[kept] = state;
                        kept += 1;
                    }
                }
                alive.truncate(kept);
                t -= 1;
            }
            if alive.len() == 1 {
                self.write(t, alive[0], lane);
            }
        }
        let done = *self.settled.iter().min().unwrap();
        while self.first + BLOCK <= done {
            self.spare.extend(self.blocks.pop_front());
            self.first += BLOCK;
        }
    }
}

/// The best place to glide from on one side, while going through the pitches.
#[derive(Clone, Copy)]
struct Glide<V> {
    /// The score there, and the place.
    from: (V, V),
    /// What it is worth here, and the same for the second best. Both a little off from rounding.
    worth: V,
    second: V,
}

impl<V: Lanes> Glide<V> {
    #[inline(always)]
    fn new() -> Self {
        let nothing = V::splat(f64::NEG_INFINITY);
        Glide { from: (nothing, V::splat(0.0)), worth: nothing, second: nothing }
    }

    /// Goes one pitch further, past one with this score.
    #[inline(always)]
    fn pass(&mut self, score: V, place: V, slope: V) {
        self.from = V::choose(score, self.worth, (score, place), self.from);
        self.second = self.second.max(self.worth.min(score)).sub(slope);
        self.worth = self.worth.max(score).sub(slope);
    }

    /// The better of `best` and gliding a certain distance. None if it takes the exact values
    /// to tell which place is better, as loud neighbours often tie.
    #[inline(always)]
    fn compare(&self, best: (V, V), distance: V) -> Option<(V, V)> {
        if self.second.any_above(best.0.max(self.worth).sub(V::splat(SLACK))) {
            return None;
        }
        let v = self.from.0.sub(distance.mul(V::splat(SLOPE)));
        Some(v.best(self.from.1, best))
    }
}

/// The highest-scoring line for each of `V::COUNT` settings; `width` where it rests.
///
/// Glides reach `PER` bins and jumps go further. Beyond that a glide costs more than a jump (for
/// any jump below 2), so the best glide from any distance will do, and one sweep each way finds
/// it. Of equal ways the one from the lowest pitch counts.
#[inline(always)]
fn best_paths<V: Lanes>(picture: &Picture, settings: &[(f32, f32)]) -> Vec<Vec<u16>> {
    let (steps, width) = (picture.grid.steps(), picture.width);
    let mut numbers = [[0.0f64; 4]; 3];
    for (i, &(quiet, jump)) in settings.iter().enumerate() {
        // the decimal number that was meant, as ties depend on it
        let jump = (jump as f64 * 1e6).round() / 1e6;
        (numbers[0][i], numbers[1][i], numbers[2][i]) = (quiet as f64, jump, 0.5 * jump);
    }
    let [quiet, jump, rest] = [0, 1, 2].map(|i| V::load(&numbers[i]));
    let (slope, far, nothing) = (V::splat(SLOPE), V::splat(FAR), V::splat(f64::NEG_INFINITY));
    let falls: [V; PER + 1] = std::array::from_fn(|d| V::splat(SLOPE * d as f64));
    // every pitch, and what a jump of that many bins costs on top
    let places: Vec<(V, V)> = (0..=width).map(|p| (V::splat(p as f64), V::splat(FAR * p as f64))).collect();
    let resting_place = places[width].0;

    let mut score = vec![V::splat(0.0); width + 1];
    let mut next = score.clone();
    // for every pitch, where best to glide or jump from on the right
    let mut right = vec![(Glide::new(), (nothing, nothing)); width];
    let mut trail = Trail::new(steps, width + 1, V::COUNT);
    let mut blurs = [vec![0.0f32; width], vec![0.0; width], vec![0.0; width]];
    let mut sound = vec![0.0f32; width];
    picture.blur(0, &mut blurs[1]);
    if steps > 1 {
        picture.blur(1, &mut blurs[2]);
    }
    for t in 0..steps {
        let edge = t == 0 || t + 1 == steps;
        let [before, now, after] = &blurs;
        for (((s, a), b), c) in sound.iter_mut().zip(before).zip(now).zip(after) {
            let v = if edge { *b } else { (a + b + c) / 3.0 };
            *s = smaller(v / picture.loud, 1.5).sqrt();
        }
        blurs.rotate_left(1);
        if t + 2 < steps {
            picture.blur(t + 2, &mut blurs[2]);
        }
        let links = trail.links(t);

        // from the highest pitch to the lowest; the later of equals wins, hence the swapped order
        let (states, resting) = (&score[..width], score[width]);
        let mut top = (nothing, places[0].0);
        let (mut glide, mut jumper, mut worth) = (Glide::new(), (nothing, nothing), nothing);
        for (p, ((right, &s), &(place, _))) in right.iter_mut().zip(states).zip(&places).enumerate().rev() {
            if let (Some(&s), Some(&(place, away))) = (states.get(p + PER + 1), places.get(p + PER + 1)) {
                let v = s.sub(away);
                jumper = V::choose(worth, v, jumper, (s, place));
                worth = worth.max(v);
            }
            *right = (glide, jumper);
            top = top.0.best(top.1, (s, place));
            glide.pass(s, place, slope);
        }
        // and back, working out the new scores
        let silent = resting.sub(rest);
        let (mut glide, mut jumper, mut worth) = (Glide::new(), (nothing, nothing), nothing);
        let rows = states.iter().zip(&mut next).zip(&right).zip(&sound).zip(links.chunks_exact_mut(V::COUNT));
        for (p, ((((&s, next), (glide_right, jump_right)), &sound), link)) in rows.enumerate() {
            let place = places[p].0;
            let from_afar = |best: (V, V), (s, at): (V, V), distance: V| {
                let v = s.sub(jump.add(distance.mul(far)));
                v.best(at, best)
            };
            let mut best = silent.best(resting_place, (s, place));
            if p > PER {
                let q = p - PER - 1;
                let v = states[q].add(places[q].1);
                jumper = V::choose(v, worth, (states[q], places[q].0), jumper);
                worth = worth.max(v);
                best = from_afar(best, jumper, place.sub(jumper.1));
            }
            let near = glide.compare(best, place.sub(glide.from.1));
            best = match near.and_then(|best| glide_right.compare(best, glide_right.from.1.sub(place))) {
                Some(best) => best,
                None => {
                    let mut best = best;
                    for q in p.saturating_sub(PER)..(p + PER + 1).min(width) {
                        let v = states[q].sub(falls[q.abs_diff(p)]);
                        best = v.best(places[q].0, best);
                    }
                    best
                }
            };
            if p + PER + 1 < width {
                best = from_afar(best, *jump_right, jump_right.1.sub(place));
            }
            best.1.store_u16(link);
            glide.pass(s, place, slope);
            *next = best.0.add(V::splat(sound as f64).sub(quiet).rounded());
        }
        let fall = top.0.sub(rest);
        let (stay, from) = fall.best(top.1, (resting, resting_place));
        next[width] = stay;
        from.store_u16(&mut links[width * V::COUNT..]);
        std::mem::swap(&mut score, &mut next);
    }

    let mut best = [(f64::NEG_INFINITY, 0); 4];
    let mut values = [0.0; 4];
    for (p, s) in score.iter().enumerate() {
        s.store(&mut values);
        for (b, &v) in best.iter_mut().zip(&values) {
            if v > b.0 {
                *b = (v, p as u16);
            }
        }
    }
    for (lane, &(_, state)) in best.iter().enumerate().take(V::COUNT) {
        trail.write(steps - 1, state, lane);
    }
    trail.paths
}

#[cfg(target_arch = "x86_64")]
#[inline(always)]
fn four_body(picture: &Picture, settings: &[(f32, f32)]) -> Vec<Vec<u16>> {
    best_paths::<std::arch::x86_64::__m256d>(picture, settings)
}
#[cfg(not(target_arch = "x86_64"))]
use four_plain as four_body;

fn four_plain(picture: &Picture, settings: &[(f32, f32)]) -> Vec<Vec<u16>> {
    settings.iter().flat_map(|s| best_paths::<f64>(picture, std::slice::from_ref(s))).collect()
}
on_best_cpu!(fn four_paths(picture: &Picture, settings: &[(f32, f32)]) -> Vec<Vec<u16>> = four_body, four_plain);
on_best_cpu!(fn one_path(picture: &Picture, settings: &[(f32, f32)]) -> Vec<Vec<u16>>
    = best_paths::<f64>, best_paths::<f64>);

/// Drops stretches too short to be a note, and adds up the sound along the line.
fn finish(picture: &Picture, mut path: Vec<u16>) -> Option<Curve> {
    let width = picture.width;
    let mut on: Vec<bool> = path.iter().map(|&p| p as usize != width).collect();
    for run in on.chunk_by_mut(|a, b| a == b) {
        if run.len() < 6 {
            run.fill(false);
        }
    }
    if on.iter().filter(|&&v| v).count() < 10 {
        return None;
    }
    let mut power = vec![0.0; path.len()];
    for t in 0..path.len() {
        if on[t] {
            let p = path[t] as usize;
            let row = &picture.grid.row(t)[picture.low..][..width];
            power[t] = row[p.saturating_sub(3)..(p + 4).min(width)].iter().map(|&v| v as f64).sum();
        } else {
            path[t] = 0;
        }
    }
    Some(Curve { on, path, power })
}

/// The line that captures the most sound between pitch bins `low` and `low + width`, for every
/// setting of (loudness a line must have, cost of a jump).
pub fn find_curves(a: &Grid, low: usize, width: usize, settings: &[(f32, f32)]) -> Vec<Option<Curve>> {
    if a.data.is_empty() || width <= PER {
        return vec![None; settings.len()];
    }
    let picture = Picture::new(a, low, width);
    let groups = settings.chunks_exact(4);
    let rest = groups.remainder().chunks(1);
    let paths = groups.flat_map(|four| four_paths(&picture, four)).chain(rest.flat_map(|one| one_path(&picture, one)));
    paths.map(|path| finish(&picture, path)).collect()
}

pub fn find_curve(a: &Grid, low: usize, width: usize, quiet: f32, jump: f32) -> Option<Curve> {
    find_curves(a, low, width, &[(quiet, jump)]).pop()?
}
