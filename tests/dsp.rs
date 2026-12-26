//! Checks the number crunching on made-up sounds and pictures.

use player::engine::dsp::*;
use player::engine::types::*;
use rayon::prelude::*;
use std::sync::Mutex;

/// Numbers that look random but are the same every time.
fn noise(seed: u32) -> impl FnMut() -> f32 {
    let mut state = seed;
    move || {
        state = state.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
        (state >> 8) as f32 / (1 << 24) as f32
    }
}

fn tone(hz: f64, seconds: f64) -> Vec<f32> {
    let turn = std::f64::consts::TAU * hz / SR as f64;
    (0..(seconds * SR as f64) as usize).map(|i| (0.3 * (turn * i as f64).sin()) as f32).collect()
}

/// A line of `count` notes of `length` seconds each, none like the one before.
fn tune(count: usize, length: f64, seed: u32) -> Line {
    let (mut random, mut height) = (noise(seed), 0.0);
    let piece = |i: usize| {
        height = (height + 1.0 + (random() * 9.0).floor() as f64) % 12.0;
        Piece { start: i as f64 * length, end: (i + 1) as f64 * length, height: height.min(SPAN) }
    };
    (0..count).map(piece).collect()
}

fn same(a: &Option<Curve>, b: &Option<Curve>) -> bool {
    match (a, b) {
        (Some(a), Some(b)) => {
            let bits = |c: &Curve| c.power.iter().map(|v| v.to_bits()).collect::<Vec<_>>();
            a.on == b.on && a.path == b.path && bits(a) == bits(b)
        }
        (a, b) => a.is_none() && b.is_none(),
    }
}

#[test]
fn hears_the_pitch_of_a_tone() {
    let found = analyze(&tone(440.0, 1.0), &|_| ());
    assert_eq!(found.strength.steps(), 100);
    assert_eq!(found.spectrum.data.len(), 100 * BINS);
    let row = found.strength.row(50);
    let loudest = (0..PITCHES).max_by(|&a, &b| row[a].total_cmp(&row[b])).unwrap();
    assert_eq!(loudest, (69 - 33) * PER);
    assert!((0.0..1.0).contains(&found.explained));
}

#[test]
fn reports_what_it_does() {
    let (rounds, parts, progress) = (Mutex::new(Vec::new()), Mutex::new(0), Mutex::new(Vec::new()));
    analyze(&tone(330.0, 4.0), &|event| match event {
        Event::Round { round, part, .. } => {
            assert_eq!(part.steps(), 300);
            rounds.lock().unwrap().push(round);
        }
        Event::Spectrum { part, .. } => *parts.lock().unwrap() += part.steps(),
        Event::Progress { done, .. } => progress.lock().unwrap().push(done),
        _ => {}
    });
    assert_eq!(*rounds.lock().unwrap(), [1, 2, 3, 4, 6, 8, 12, 16, 24, 32, 48, 64, 90, 120]);
    assert_eq!(*parts.lock().unwrap(), 400);
    assert!(progress.lock().unwrap().iter().all(|p| (0.02..=0.25).contains(p)));
}

#[test]
fn copes_with_silence_and_scraps() {
    for samples in [0, 1, 500, 44_100] {
        let found = analyze(&vec![0.0; samples], &|_| ());
        assert!(found.strength.data.iter().all(|v| v.is_finite()));
        assert!(found.explained.is_finite());
        let struck = attention(&found.strength);
        assert!(struck.data.iter().all(|v| v.is_finite()));
        find_curve(&struck, 0, PITCHES, 0.12, 0.8);
    }
    let listener = Listener::new(50);
    assert!(listener.listen(&[]).is_none());
    assert!(listener.listen(&[vec![]]).is_none());
}

/// The search as tracer.py does it, trying every step from every pitch to every other.
fn slow_curve(a: &Grid, low: usize, width: usize, quiet: f32, jump: f64) -> Vec<Option<usize>> {
    let steps = a.steps();
    let at = |t: usize, p: usize| a.row(t)[low + p];
    let mut tops: Vec<f32> = (0..steps).map(|t| (0..width).map(|p| at(t, p)).fold(0.0, f32::max)).collect();
    tops.sort_by(f32::total_cmp);
    let place = (steps - 1) as f64 * 0.9;
    let (i, next) = (place as usize, (place as usize + 1).min(steps - 1));
    let loud = (tops[i] as f64 + (tops[next] as f64 - tops[i] as f64) * place.fract() + 1e-9) as f32;
    let blur = |t: usize, p: usize| {
        let (before, after) = (if p > 0 { at(t, p - 1) } else { 0.0 }, if p + 1 < width { at(t, p + 1) } else { 0.0 });
        at(t, p) + 0.7 * (before + after)
    };
    let mut score = vec![0.0f64; width + 1];
    let mut back = vec![vec![0; width + 1]; steps];
    for t in 0..steps {
        let mut top = 0;
        for p in 0..width {
            if score[p] > score[top] {
                top = p;
            }
        }
        let mut new = score.clone();
        for p in 0..width {
            let mut best = (score[p], p);
            if score[width] - 0.5 * jump > best.0 {
                best = (score[width] - 0.5 * jump, width);
            }
            for q in (0..width).filter(|&q| q != p) {
                let d = q.abs_diff(p);
                let v = score[q] - if d <= PER { 0.35 * d as f64 } else { jump + 0.012 * d as f64 };
                if v > best.0 {
                    best = (v, q);
                }
            }
            let sound = if t == 0 || t + 1 == steps { blur(t, p) } else { (blur(t - 1, p) + blur(t, p) + blur(t + 1, p)) / 3.0 };
            new[p] = best.0 + ((sound / loud).min(1.5).sqrt() - quiet) as f64;
            back[t][p] = best.1;
        }
        let rest = score[top] - 0.5 * jump;
        (new[width], back[t][width]) = if score[width] >= rest { (score[width], width) } else { (rest, top) };
        score = new;
    }
    let mut p = 0;
    for q in 1..=width {
        if score[q] > score[p] {
            p = q;
        }
    }
    let mut path = vec![None; steps];
    for t in (0..steps).rev() {
        path[t] = (p < width).then_some(p);
        p = back[t][p];
    }
    path
}

#[test]
fn finds_the_same_lines_as_a_full_search() {
    let settings: Vec<(f32, f32)> = [0.06, 0.12, 0.22].iter().flat_map(|&q| [0.4, 0.8, 1.6].map(|j| (q, j))).collect();
    for seed in 0..6 {
        let mut random = noise(seed);
        // some ridges that move, on top of faint noise; even seeds have many equal values
        let mut data = vec![0.0; 400 * PITCHES];
        for t in 0..400 {
            for p in 0..PITCHES {
                data[t * PITCHES + p] = if seed % 2 == 0 { 0.0 } else { 0.05 * random() };
            }
            for ridge in 0..4 {
                let p = 20 + 17 * ((t / 23 + ridge * 5) % 11) + ridge;
                data[t * PITCHES + p] = if seed % 2 == 0 { 1.0 } else { 0.5 + random() };
            }
        }
        let grid = Grid { cols: PITCHES, data };
        let (low, width) = (5 + seed as usize, [60, 110, 200][seed as usize % 3]);
        for (curve, &(quiet, jump)) in find_curves(&grid, low, width, &settings).iter().zip(&settings) {
            let mut wanted = slow_curve(&grid, low, width, quiet, (jump as f64 * 1e6).round() / 1e6);
            for run in wanted.chunk_by_mut(|a, b| a.is_some() == b.is_some()) {
                if run.len() < 6 {
                    run.fill(None);
                }
            }
            let curve = curve.as_ref().unwrap();
            let got: Vec<Option<usize>> = curve.on.iter().zip(&curve.path).map(|(&on, &p)| on.then_some(p as usize)).collect();
            assert!(got == wanted, "seed {seed}, quiet {quiet}, jump {jump}");
            assert!(same(&Some(curve.clone()), &find_curve(&grid, low, width, quiet, jump)));
        }
    }
}

#[test]
fn plays_lines_like_desmos() {
    assert_eq!([1, 2, 3, 6].map(line_volume), [1.0, 0.8, 0.5, 0.2]);
    let line = vec![Piece { start: 0.2, end: 0.5, height: 0.0 }];
    let sound = play_lines(&[line], 1.0, 44_100);
    assert_eq!(sound.len(), 44_100);
    assert!(sound[..8_820].iter().all(|&v| v == 0.0));
    assert!(sound[24_000..].iter().all(|&v| v.abs() < 1e-3));
    let top = sound.iter().copied().fold(0.0, f32::max);
    assert!((0.3..0.6).contains(&top), "{top}");
    // 330 Hz goes up through zero 33 times in a tenth of a second
    let rises = sound[13_230..17_640].windows(2).filter(|w| w[0] < 0.0 && w[1] >= 0.0).count();
    assert!((32..=34).contains(&rises), "{rises}");
    assert_eq!(play_lines(&[tune(3, 0.2, 1)], 0.5, 48_000).len(), 24_000);
}

#[test]
fn hears_the_notes_that_are_played() {
    let line = tune(12, 0.3, 7);
    let heard = Listener::new(360).listen(&[line.clone()]).unwrap();
    for piece in &line {
        let middle = ((piece.start + piece.end) * 50.0) as usize;
        assert!(heard.on[middle]);
        assert!((heard.path[middle] as f64 / PER as f64 - piece.height).abs() <= 0.21);
    }
}

#[test]
fn quick_listening_agrees_with_the_exact_way() {
    let (steps, seconds) = (600, 6.0);
    let listener = Listener::new(steps);
    for lines in [vec![tune(24, 0.25, 3)], vec![tune(40, 0.15, 4)], vec![tune(20, 0.3, 5), tune(20, 0.3, 6)]] {
        let quick = listener.listen(&lines).unwrap();
        let exact = listen_exactly(&play_lines(&lines, seconds, SR as u32), steps).unwrap();
        let place = |c: &Curve, t: usize| c.on[t].then_some(c.path[t]);
        let off = (0..steps).filter(|&t| place(&quick, t) != place(&exact, t)).count();
        assert!(off <= steps / 50, "{off} of {steps} steps differ");
    }
}

/// What is heard may not depend on the number of threads, on what was heard before, or on
/// what is worked out at the same time.
#[test]
fn always_hears_the_same() {
    let mut options: Vec<Vec<Line>> = (0..12).map(|i| vec![tune(20, 0.2, i % 7)]).collect();
    options.extend((0..8).map(|i| vec![tune(20, 0.2, i % 5), tune(20, 0.2, 50 + i % 3), tune(10, 0.4, 90)]));
    let alone: Vec<Option<Curve>> = options.iter().map(|lines| Listener::new(400).listen(lines)).collect();
    for threads in [1, 3, 16] {
        let pool = rayon::ThreadPoolBuilder::new().num_threads(threads).build().unwrap();
        for _ in 0..3 {
            let listener = Listener::new(400);
            let heard: Vec<_> = pool.install(|| options.par_iter().rev().map(|lines| listener.listen(lines)).collect());
            assert!(heard.iter().rev().zip(&alone).all(|(a, b)| same(a, b)), "{threads} threads");
        }
    }
}
