//! From samples to a finished song.

use super::dsp::{self, Listener};
use super::fit::Fit;
use super::lines::{Arrangement, Choice, Melodies, draw};
use super::notes::{detail_steps, steadiness};
use super::score::{Catch, Contour};
use super::tune::{Finalist, Reader, Reading, WAYS, bands, finalists, find_line, tones_struck};
use super::types::{Event, Grid, Line, MAX_LINES, Note, SR, Song, Version, Watch};
use rayon::prelude::*;
use std::cmp::Reverse;
use std::sync::atomic::{AtomicBool, Ordering::Relaxed};
use std::sync::{Arc, Mutex, OnceLock};

const NO_TUNE: &str = "No tune found, so Audio Trace has nothing to play";
/// Most readings to show while they are made.
const READINGS_SHOWN: usize = 50;
const CANCELLED: &str = "Cancelled";

/// Turns 44.1 kHz mono sound into versions with 1, 2, 3... lines.
///
/// `keep` limits the tune to the narrowest band holding this share of it.
pub fn convert(samples: &[f32], keep: Option<f64>, watch: Watch, cancelled: &AtomicBool) -> Result<Song, String> {
    let check = || if cancelled.load(Relaxed) { Err(CANCELLED.to_string()) } else { Ok(()) };
    check()?;
    if samples.iter().all(|v| v.abs() < 1e-5) {
        return Err(NO_TUNE.into());
    }
    let analysis = dsp::analyze(samples, watch);
    check()?;
    let explained = (100.0 * analysis.explained).round();
    watch(Event::Progress { done: 0.25, message: &format!("Notes explain {explained}% of the sound") });

    let attention = dsp::attention(&analysis.strength);
    let line = find_line(&attention, &analysis.spectrum).ok_or(NO_TUNE)?;
    check()?;
    let struck = tones_struck(&attention, &line);
    let (contour, catch) = rayon::join(|| Contour::new(&line), || Catch::new(&struck, 1));

    let bands = bands(&line, keep);
    let reader = Reader {
        attention: &attention,
        spectrum: &analysis.spectrum,
        strength: &analysis.strength,
        contour: &contour,
        catch: &catch,
        known: Default::default(),
    };
    let readings = read_all(&reader, &bands, watch, cancelled);
    check()?;
    drop(reader);
    drop((analysis.spectrum, analysis.strength));
    let compared = Fit::ALL.len() * readings.len();
    let finalists = finalists(readings, &contour, &catch);
    if finalists.is_empty() {
        return Err(NO_TUNE.into());
    }
    let count = finalists.len();
    let message = format!("Compared {compared} readings. Playing the best {count} as Desmos would");
    watch(Event::Progress { done: 0.45, message: &message });

    let leads = finalists.iter().map(|f| {
        let share = catch.line(&f.notes) * steadiness(&f.notes);
        (0, share, vec![draw(&f.notes, &f.fit.place(&f.notes))])
    });
    let judge = Judge {
        contest: Contest::new(leads, 1),
        attention: &attention,
        struck: &struck,
        contour: &contour,
        finalists,
        listener: Listener::new(struck.steps()),
        state: Default::default(),
        watch,
        cancelled,
    };
    let (best, plan) = judge.run().ok_or(CANCELLED)?;
    check()?;
    let versions = finish(&attention, &best, &plan, watch);
    Ok(Song { seconds: samples.len() as f64 / SR as f64, versions })
}

/// Reads the tune in every band, in parallel. The readings keep the order of the bands.
fn read_all(reader: &Reader, bands: &[(usize, usize)], watch: Watch, cancelled: &AtomicBool) -> Vec<Arc<Reading>> {
    // four ways at once is what one core does best
    let jobs: Vec<_> = bands.iter().flat_map(|&band| WAYS.chunks(4).map(move |ways| (band, ways))).collect();
    let found: Vec<OnceLock<Vec<Arc<Reading>>>> = jobs.iter().map(|_| OnceLock::new()).collect();
    let tally = Mutex::new((0, 0));
    let total = bands.len() * WAYS.len();
    let read = |job: usize| {
        if cancelled.load(Relaxed) {
            return;
        }
        let (band, ways) = jobs[job];
        let readings = found[job].get_or_init(|| reader.read(band, ways));
        let mut tally = tally.lock().unwrap();
        let shown = tally.0 * READINGS_SHOWN / total;
        tally.0 += ways.len();
        tally.1 += readings.len() * Fit::ALL.len();
        if tally.0 * READINGS_SHOWN / total == shown {
            return;
        }
        let done = 0.25 + 0.2 * tally.0 as f32 / total as f32;
        watch(Event::Progress { done, message: "Trying different readings of the tune" });
        if let Some(best) = readings.iter().reduce(|a, b| if b.best() > a.best() { b } else { a }) {
            watch(Event::Reading { done: tally.0, total, found: tally.1, score: best.best(), notes: &best.notes });
        }
    };
    // the longest jobs first, so that no core is left with one at the end
    let mut order: Vec<usize> = (0..jobs.len()).collect();
    order.sort_by_key(|&job| Reverse(jobs[job].0.1));
    rayon::scope_fifo(|scope| {
        for job in order {
            let read = &read;
            scope.spawn_fifo(move |_| read(job));
        }
    });
    found.into_iter().filter_map(OnceLock::into_inner).flatten().collect()
}

/// Options that compete in simulated sound. Each race has its own winner.
struct Contest {
    options: Vec<Entry>,
    /// Options that look the same sound the same, so they are simulated once.
    sounds: Vec<Sound>,
    /// Best score of every race so far, with its option.
    best: Mutex<Vec<Option<(f64, usize)>>>,
}

struct Entry {
    race: usize,
    /// Everything in the score but how the sound is heard.
    share: f64,
}

struct Sound {
    lines: Vec<Line>,
    options: Vec<usize>,
}

impl Contest {
    fn new(options: impl Iterator<Item = (usize, f64, Vec<Line>)>, races: usize) -> Self {
        let mut contest = Self { options: Vec::new(), sounds: Vec::new(), best: Mutex::new(vec![None; races]) };
        for (i, (race, share, lines)) in options.enumerate() {
            contest.options.push(Entry { race, share });
            match contest.sounds.iter_mut().find(|s| s.lines == lines) {
                Some(sound) => sound.options.push(i),
                None => contest.sounds.push(Sound { lines, options: vec![i] }),
            }
        }
        contest
    }

    /// Whether this sound could still win, if it is heard as well as `limit`.
    fn matters(&self, sound: &Sound, limit: f64) -> bool {
        let best = self.best.lock().unwrap();
        sound.options.iter().any(|&i| {
            let Entry { race, share } = self.options[i];
            best[race].is_none_or(|(top, _)| limit * share * (1.0 + 1e-9) >= top)
        })
    }

    /// Of equal scores the first option wins, whichever was judged first.
    fn enter(&self, sound: &Sound, heard: f64) {
        let mut best = self.best.lock().unwrap();
        for &i in &sound.options {
            let (score, race) = (heard * self.options[i].share, self.options[i].race);
            if best[race].is_none_or(|(top, first)| score > top || (score == top && i < first)) {
                best[race] = Some((score, i));
            }
        }
    }

    fn winner(&self, race: usize) -> Option<(f64, usize)> {
        self.best.lock().unwrap()[race]
    }
}

/// Harmony for one tune: the arrangements worth simulating, for every number of lines.
struct Plan {
    full: Arc<Reading>,
    fit: Fit,
    melodies: Melodies,
    choices: Vec<Choice>,
    contest: Contest,
    /// How many numbers of lines have real harmony, from two lines up.
    counts: usize,
    news: Mutex<News>,
}

/// Judged options that wait to be shown until it is certain that this tune won.
#[derive(Default)]
struct News {
    shown: usize,
    /// Sounds and how they were heard, None if they could not win.
    waiting: Vec<(usize, Option<f64>)>,
}

impl Plan {
    fn new(judge: &Judge, full: Arc<Reading>, fit: Fit) -> Self {
        let melodies = Melodies::new(judge.attention, judge.contour, &full.notes, fit);
        let mut choices = Vec::new();
        let mut races = Vec::new();
        for count in 2..=MAX_LINES {
            let found = melodies.choose(&Catch::new(judge.struck, count), count);
            if found.is_empty() {
                break;
            }
            races.extend(found.iter().map(|_| count - 2));
            choices.extend(found);
        }
        let counts = races.last().map_or(0, |race| race + 1);
        let options = choices.iter().zip(races).map(|(choice, race)| {
            let lines = melodies.melodies[choice.melody].arrangement.lines(&choice.details[1..]);
            (race, choice.share, lines)
        });
        let contest = Contest::new(options, counts);
        Self { full, fit, melodies, choices, contest, counts, news: Default::default() }
    }

    fn tune(&self) -> Tune {
        (Arc::as_ptr(&self.full).addr(), self.fit)
    }

    fn show(&self, watch: Watch) {
        let mut news = self.news.lock().unwrap();
        let News { shown, waiting } = &mut *news;
        for (k, heard) in waiting.drain(..) {
            let Sound { lines, options } = &self.contest.sounds[k];
            let total = self.choices.len();
            *shown += options.len();
            let done = 0.75 + 0.15 * *shown as f32 / total as f32;
            let message = format!("Tuning the detail of {} lines", lines.len());
            watch(Event::Progress { done, message: &message });
            if let Some(heard) = heard {
                let score = heard * self.contest.options[options[0]].share;
                watch(Event::Harmony { done: *shown, total, score, lines });
            }
        }
    }
}

/// Simulates the finalists, and harmony for the tune that is ahead while cores are free.
struct Judge<'a> {
    contest: Contest,
    finalists: Vec<Finalist>,
    attention: &'a Grid,
    struck: &'a Grid,
    contour: &'a Contour,
    listener: Listener,
    state: Mutex<State>,
    watch: Watch<'a>,
    cancelled: &'a AtomicBool,
}

#[derive(Default)]
struct State {
    started: usize,
    done: usize,
    /// Tunes that harmony has been started for.
    claimed: Vec<Tune>,
    plans: Vec<Arc<Plan>>,
    /// The winner, once it is known.
    chosen: Option<Tune>,
}

/// A reading, by its address, and how it is fitted.
type Tune = (usize, Fit);

/// The winner, before it is turned into a version.
struct Best {
    score: f64,
    notes: usize,
    lead: Line,
}

impl Judge<'_> {
    /// None if cancelled.
    fn run(self) -> Option<(Best, Arc<Plan>)> {
        rayon::scope_fifo(|scope| {
            for sound in &self.contest.sounds {
                scope.spawn_fifo(|scope| self.judge_lead(scope, sound));
            }
        });
        let (score, i) = self.contest.winner(0)?;
        let sound = self.contest.sounds.iter().find(|s| s.options.contains(&i))?;
        let best = Best { score, notes: self.finalists[i].notes.len(), lead: sound.lines[0].clone() };
        let state = self.state.into_inner().unwrap();
        let plan = state.plans.into_iter().find(|plan| Some(plan.tune()) == state.chosen)?;
        Some((best, plan))
    }

    /// How well the tune comes through, or None if the sound cannot win anyway.
    fn hear(&self, contest: &Contest, sound: &Sound) -> Option<f64> {
        if self.cancelled.load(Relaxed) || !contest.matters(sound, self.contour.limit) {
            return None;
        }
        let heard = self.listener.listen(&sound.lines).map_or(0.0, |curve| self.contour.of_curve(&curve));
        contest.enter(sound, heard);
        Some(heard)
    }

    fn judge_lead<'s>(&'s self, scope: &rayon::ScopeFifo<'s>, sound: &'s Sound) {
        self.state.lock().unwrap().started += 1;
        let heard = self.hear(&self.contest, sound);
        if self.cancelled.load(Relaxed) {
            return;
        }
        let total = self.finalists.len();
        let mut state = self.state.lock().unwrap();
        for &i in &sound.options {
            state.done += 1;
            let done = 0.45 + 0.3 * state.done as f32 / total as f32;
            let Finalist { notes, fit, .. } = &self.finalists[i];
            let Some(heard) = heard else {
                (self.watch)(Event::Progress { done, message: "Skipped a reading that cannot win" });
                continue;
            };
            let score = heard * self.contest.options[i].share;
            let message = format!("{} notes, {}: {score:.1}%", notes.len(), fit.name());
            (self.watch)(Event::Progress { done, message: &message });
            (self.watch)(Event::Played { done: state.done, total, score, notes, lead: &sound.lines[0] });
        }
        let last = state.done == total;
        let all_started = state.started == self.contest.sounds.len();
        drop(state);
        if all_started {
            self.add_harmony(scope, last);
        }
    }

    /// Starts judging harmony for the tune that is ahead, unless that has been done.
    fn add_harmony<'s>(&'s self, scope: &rayon::ScopeFifo<'s>, last: bool) {
        let Some((_, i)) = self.contest.winner(0) else { return };
        let Finalist { notes, full, fit, .. } = &self.finalists[i];
        let tune = (Arc::as_ptr(full).addr(), *fit);
        let mut state = self.state.lock().unwrap();
        if last {
            let message = format!("Tune chosen: {} of {} notes", notes.len(), full.notes.len());
            (self.watch)(Event::Progress { done: 0.75, message: &message });
            state.chosen = Some(tune);
            if let Some(plan) = state.plans.iter().find(|plan| plan.tune() == tune) {
                plan.show(self.watch);
            }
        }
        if state.claimed.contains(&tune) {
            return;
        }
        state.claimed.push(tune);
        drop(state); // a plan is made in parallel, which must not happen under a lock
        let plan = Arc::new(Plan::new(self, full.clone(), *fit));
        self.state.lock().unwrap().plans.push(plan.clone());
        for k in 0..plan.contest.sounds.len() {
            let plan = plan.clone();
            scope.spawn_fifo(move |_| self.judge_harmony(&plan, k));
        }
    }

    fn judge_harmony(&self, plan: &Plan, k: usize) {
        let chosen = || self.state.lock().unwrap().chosen;
        if chosen().is_some_and(|tune| tune != plan.tune()) {
            return;
        }
        let sound = &plan.contest.sounds[k];
        let heard = self.hear(&plan.contest, sound);
        plan.news.lock().unwrap().waiting.push((k, heard));
        if !self.cancelled.load(Relaxed) && chosen() == Some(plan.tune()) {
            plan.show(self.watch);
        }
    }
}

/// Draws every version at every level of detail.
fn finish(attention: &Grid, best: &Best, plan: &Plan, watch: Watch) -> Vec<Version> {
    if plan.counts < MAX_LINES - 1 {
        let message = format!("The recording has no real harmony for {} lines", plan.counts + 2);
        watch(Event::Progress { done: 0.9, message: &message });
    }
    let full = &plan.full.notes;
    let most = full.len() - 1;
    let sizes: Vec<usize> = (0..=100).map(|p| 1 + (f64::from(p) / 100.0 * most as f64).round() as usize).collect();
    let mut steps: Vec<Vec<Note>> = Vec::new();
    detail_steps(full, |notes| {
        if sizes.contains(&notes.len()) {
            steps.push(notes.to_vec());
        }
    });
    let with_harmony = plan.counts > 0;
    let steps: Vec<(usize, Arrangement)> = steps
        .into_par_iter()
        .map(|notes| (notes.len(), Arrangement::new(attention, notes, plan.fit, with_harmony)))
        .collect();

    let winners = (0..plan.counts).filter_map(|race| {
        let (score, i) = plan.contest.winner(race)?;
        let choice = &plan.choices[i];
        let melody = &plan.melodies.melodies[choice.melody].arrangement;
        let harmony = &choice.details[1..];
        Some((score, melody.tune.len(), harmony, melody.lines(harmony)))
    });
    let first = (best.score, best.notes, &[][..], vec![best.lead.clone()]);
    let mut versions: Vec<Version> = std::iter::once(first)
        .chain(winners)
        .map(|(score, notes, harmony, auto)| {
            let mut shapes: Vec<Vec<Line>> = Vec::new();
            let shape_of: Vec<(usize, u16)> = steps
                .iter()
                .map(|(size, step)| {
                    let lines = step.lines(harmony);
                    let known = shapes.iter().position(|shape| *shape == lines);
                    let index = known.unwrap_or_else(|| {
                        shapes.push(lines);
                        shapes.len() - 1
                    });
                    (*size, index as u16)
                })
                .collect();
            let find = |size: &usize| shape_of.iter().find(|s| s.0 == *size).map_or(0, |s| s.1);
            Version {
                accuracy: (score * 10.0).round() / 10.0,
                best: false,
                detail: (100.0 * (notes - 1) as f64 / most.max(1) as f64).round() as u8,
                auto,
                levels: sizes.iter().map(find).collect(),
                shapes,
            }
        })
        .collect();

    // an extra line has to earn its place; on a tie, fewer lines win
    let top = versions.iter().map(|v| v.accuracy).fold(0.0, f64::max);
    if let Some(version) = versions.iter_mut().find(|v| v.accuracy == top) {
        version.best = true;
    }
    let scores: Vec<String> = versions
        .iter()
        .enumerate()
        .map(|(i, v)| format!("{} line{}: {}%", i + 1, if i == 0 { "" } else { "s" }, v.accuracy))
        .collect();
    watch(Event::Progress { done: 1.0, message: &scores.join(", ") });
    versions
}
