use player::engine::convert::convert;
use player::engine::fit::Fit;
use player::engine::lines::{Arrangement, draw};
use player::engine::notes::{DETAILS, clean_tune, detail_steps, simplify, steadiness, to_notes};
use player::engine::score::{Catch, Contour};
use player::engine::types::{Curve, Event, Grid, Note, PER, PITCHES, SPAN, SR};
use std::f32::consts::TAU;
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, Ordering::Relaxed};

/// Repeatable random numbers from 0 to 1.
struct Dice(u32);

impl Dice {
    fn roll(&mut self) -> f64 {
        self.0 = self.0.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
        f64::from(self.0 >> 8) / f64::from(1 << 24)
    }
    fn up_to(&mut self, most: usize) -> usize {
        (self.roll() * most as f64) as usize
    }
}

fn note(start: u32, end: u32, pitch: f64, strength: f64) -> Note {
    Note { start, end, pitch, strength }
}

/// Eighty notes with leaps, repeats, blips and soft ones.
fn busy_tune() -> Vec<Note> {
    let (mut dice, mut at) = (Dice(7), 0);
    let mut one = |_| {
        let start = at + if dice.roll() < 0.2 { 30 } else { 0 };
        at = start + 6 + dice.up_to(50) as u32;
        note(start, at, 55.0 + dice.up_to(20) as f64, 0.2 + 3.0 * dice.roll())
    };
    (0..80).map(&mut one).collect()
}

fn random_curve(dice: &mut Dice, size: usize, bins: usize) -> Curve {
    let mut curve = Curve { on: vec![], path: vec![], power: vec![] };
    while curve.on.len() < size {
        let (long, on, bin) = (1 + dice.up_to(60), dice.roll() < 0.8, dice.up_to(bins - 2) as u16);
        for _ in 0..long.min(size - curve.on.len()) {
            curve.on.push(on);
            curve.path.push(bin + dice.up_to(2) as u16);
            curve.power.push(if on && dice.roll() < 0.95 { 5.0 * dice.roll() } else { 0.0 });
        }
    }
    curve
}

/// The definition of the contour score, one pair of moments at a time.
fn slow_contour(tune: &Curve, heard: &Curve) -> f64 {
    let (mut good, mut total) = (0.0, 0.0);
    let pitch = |curve: &Curve, t: usize| f64::from(curve.path[t]) / PER as f64;
    for lag in (5..=200).step_by(5) {
        for a in 0..tune.on.len().saturating_sub(lag) {
            let b = a + lag;
            if !tune.on[a] || !tune.on[b] {
                continue;
            }
            let weight = (tune.power[a] * tune.power[b]).powf(0.25) * (-0.01 * lag as f64).exp();
            total += weight;
            if !heard.on[a] || !heard.on[b] {
                continue;
            }
            let (want, got) = (pitch(tune, b) - pitch(tune, a), pitch(heard, b) - pitch(heard, a));
            let (w, g) = (want.abs(), got.abs());
            good += weight
                * if (got - want).abs() < 0.35 {
                    1.0
                } else if w < 0.5 || g == 0.0 {
                    0.0
                } else if got * want < 0.0 {
                    -0.66
                } else {
                    0.66 * (g.min(w) / g.max(w)).sqrt() * (1.0 - (-(g / 0.4).powi(2)).exp())
                };
        }
    }
    f64::max(0.0, 100.0 * good / total)
}

#[test]
fn contour_matches_its_definition() {
    let mut dice = Dice(1);
    for size in [8, 150, 201, 1500] {
        let (tune, heard) = (random_curve(&mut dice, size, 330), random_curve(&mut dice, size, 60));
        let contour = Contour::new(&tune);
        for heard in [&heard, &tune] {
            let (fast, slow) = (contour.of_curve(heard), slow_contour(&tune, heard));
            assert!((fast - slow).abs() < 1e-6 || slow.is_nan(), "{size}: {fast} is not {slow}");
        }
        assert!(contour.of_curve(&heard) <= contour.limit);
    }
}

#[test]
fn a_line_scores_like_the_curve_it_draws() {
    let mut dice = Dice(3);
    let contour = Contour::new(&random_curve(&mut dice, 3000, 100));
    let tune: Vec<Note> = busy_tune().into_iter().map(|n| Note { pitch: 60.0 + n.pitch % 11.0, ..n }).collect();
    let mut curve = Curve { on: vec![false; 3000], path: vec![0; 3000], power: vec![0.0; 3000] };
    for pair in tune.windows(2).chain([&tune[tune.len() - 1..]]) {
        let n = pair[0];
        let repeated = pair.get(1).is_some_and(|next| next.start == n.end && next.pitch == n.pitch);
        let end = if repeated { n.end - 3 } else { n.end };
        for t in n.start as usize..end as usize {
            (curve.on[t], curve.path[t]) = (true, (n.pitch as u16 - 60) * PER as u16);
        }
    }
    let drawn = contour.of_line(&draw(&tune, &Fit::ExactSteps.place(&tune)));
    assert!((drawn - contour.of_curve(&curve)).abs() < 1e-6);
}

#[test]
fn catching_everything_is_a_full_score() {
    let mut struck = Grid { cols: 12, data: vec![0.0; 12 * 100] };
    for t in 0..100 {
        struck.data[t * 12 + if t < 50 { 0 } else { 4 }] = 1.0;
        struck.data[t * 12 + 7] = 0.5;
    }
    let melody = [note(0, 50, 60.0, 1.0), note(50, 100, 64.0, 1.0)];
    assert!((Catch::new(&struck, 1).line(&melody) - 1.0).abs() < 1e-6);
    let two = Catch::new(&struck, 2);
    assert!((two.line(&melody) + two.line(&[note(0, 100, 55.0, 1.0)]) - 1.0).abs() < 1e-6);
    assert_eq!(two.line(&[note(0, 100, 61.0, 1.0)]), 0.0);
}

#[test]
fn a_traced_line_becomes_notes() {
    let (mut on, mut path) = (vec![true; 100], vec![40; 100]);
    path[50..].fill(60);
    on[95..].fill(false);
    let power = on.iter().map(|&on| if on { 2.0 } else { 0.0 }).collect();
    let notes = to_notes(&Curve { on, path, power }, 33.0);
    assert_eq!(notes, [note(0, 50, 41.0, 2.0), note(50, 95, 45.0, 2.0)]);
}

#[test]
fn flickers_are_absorbed_and_gaps_closed() {
    let read = [note(0, 20, 60.1, 1.0), note(20, 24, 65.1, 1.0), note(24, 50, 62.1, 1.0), note(60, 90, 64.1, 1.0)];
    let tune = clean_tune(&read, 0.1, 25);
    let spans: Vec<_> = tune.iter().map(|n| (n.start, n.end, n.pitch)).collect();
    assert_eq!(spans, [(0, 24, 60.0), (24, 60, 62.0), (60, 90, 64.0)]);
    assert_eq!(clean_tune(&read, 0.1, 5)[1].end, 50);
}

#[test]
fn less_detail_means_fewer_notes() {
    let tune = busy_tune();
    let levels = simplify(&tune);
    assert_eq!(levels[0], (0, tune.clone()));
    assert!(levels.windows(2).all(|l| l[0].0 < l[1].0 && l[0].1.len() >= l[1].1.len()));
    assert!(levels.iter().all(|(level, _)| usize::from(*level) < DETAILS.len()));

    let mut sizes = Vec::new();
    let mut last = Vec::new();
    detail_steps(&tune, |notes| {
        sizes.push(notes.len());
        last = notes.to_vec();
    });
    assert_eq!(sizes, (1..=tune.len()).rev().collect::<Vec<_>>());
    assert_eq!((last[0].start, last[0].end), (tune[0].start, tune[tune.len() - 1].end));

    let share = steadiness(&tune);
    assert!(share > 0.0 && share <= 1.0);
}

#[test]
fn one_note_can_be_simplified_and_fitted() {
    let tune = [note(0, 30, 60.0, 1.0)];
    assert_eq!(simplify(&tune).len(), 1);
    let mut steps = 0;
    detail_steps(&tune, |_| steps += 1);
    assert_eq!(steps, 1);
    for fit in Fit::ALL {
        assert!((0.0..=SPAN).contains(&fit.place(&tune).at(60.0)));
    }
}

#[test]
fn every_fit_stays_on_screen() {
    let tune = busy_tune();
    for fit in Fit::ALL {
        let line = draw(&tune, &fit.place(&tune));
        assert_eq!(line.len(), tune.len());
        assert!(line.iter().all(|p| p.end > p.start && (0.0..=SPAN).contains(&p.height)));
        assert!(line.windows(2).all(|p| p[0].end <= p[1].start));
    }
}

#[test]
fn harmony_stays_below_the_melody() {
    let mut dice = Dice(5);
    let tune = busy_tune();
    let size = tune[tune.len() - 1].end as usize;
    let attention = Grid { cols: PITCHES, data: (0..size * PITCHES).map(|_| dice.roll() as f32).collect() };
    let arrangement = Arrangement::new(&attention, tune, Fit::ExactSteps, true);
    let lines = arrangement.lines(&[0; 5]);
    assert!(lines.len() > 1);
    for piece in lines[1..].iter().flatten() {
        let melody = lines[0].iter().find(|p| p.start == piece.start).expect("starts with the melody");
        assert!(melody.height - piece.height >= 2.8 && piece.height >= 0.0);
    }
}

/// Plucked notes with a few overtones, half a second each.
fn song(pitches: &[f32]) -> Vec<f32> {
    let long = SR / 2;
    (0..pitches.len() * long)
        .map(|i| {
            let (hz, t) = (440.0 * 2f32.powf((pitches[i / long] - 69.0) / 12.0), (i % long) as f32 / SR as f32);
            let wave: f32 = (1..5).map(|k| (TAU * hz * k as f32 * t).sin() / (k * k) as f32).sum();
            0.6 * wave * (-3.0 * t).exp() * (t * 200.0).min(1.0)
        })
        .collect()
}

#[test]
fn a_simple_tune_is_found() {
    let pitches = [64.0, 67.0, 69.0, 72.0, 69.0, 67.0, 64.0, 62.0];
    let played = Mutex::new(0);
    let furthest = Mutex::new(0f32);
    let watch = |event: Event| match event {
        Event::Played { .. } => *played.lock().unwrap() += 1,
        Event::Progress { done, .. } => {
            let mut furthest = furthest.lock().unwrap();
            *furthest = furthest.max(done);
        }
        _ => (),
    };
    let song = convert(&song(&pitches), None, &watch, &AtomicBool::new(false)).unwrap();
    assert_eq!(song.seconds, 4.0);
    let version = &song.versions[0];
    let heights: Vec<f64> = version.auto[0].iter().map(|p| p.height).collect();
    let steps: Vec<i32> = heights.windows(2).map(|h| (h[1] - h[0]).round() as i32).collect();
    assert_eq!(steps, [3, 2, 3, -3, -2, -3, -2]);
    assert!(version.accuracy > 60.0, "{}", version.accuracy);
    assert_eq!(version.levels.len(), 101);
    assert!(version.levels.iter().all(|&l| usize::from(l) < version.shapes.len()));
    assert_eq!(song.versions.iter().filter(|v| v.best).count(), 1);
    assert!(*played.lock().unwrap() > 0);
    assert_eq!(*furthest.lock().unwrap(), 1.0);
}

#[test]
fn silence_has_no_tune() {
    let result = convert(&vec![0.0; SR], None, &|_| (), &AtomicBool::new(false));
    assert_eq!(result.err().as_deref(), Some("No tune found, so Audio Trace has nothing to play"));
}

#[test]
fn stops_when_cancelled() {
    let cancelled = AtomicBool::new(false);
    let watch = |event: Event| {
        if let Event::Reading { .. } = event {
            cancelled.store(true, Relaxed);
        }
    };
    assert_eq!(convert(&song(&[60.0, 64.0, 67.0]), None, &watch, &cancelled).err().as_deref(), Some("Cancelled"));
}
