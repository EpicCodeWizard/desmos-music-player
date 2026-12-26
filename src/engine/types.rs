//! What the parts of the engine pass to each other.

pub const SR: usize = 44_100;
pub const MAX_SECONDS: f64 = 160.0;
pub const STEPS_PER_SECOND: usize = 100;
/// Pitch bins per semitone.
pub const PER: usize = 5;
/// The lowest pitch considered, as a MIDI number (A1, 55 Hz).
pub const LOW_MIDI: f64 = 33.0;
pub const PITCHES: usize = 66 * PER;
/// The spectrum reaches higher than the pitches, to see their overtones.
pub const BINS: usize = 88 * PER;
/// Semitones that fit on the screen.
pub const SPAN: f64 = 11.9;
pub const MAX_LINES: usize = 6;

/// Values over time, one row of `cols` per step.
#[derive(Clone, Debug, Default)]
pub struct Grid {
    pub cols: usize,
    pub data: Vec<f32>,
}

impl Grid {
    pub fn steps(&self) -> usize {
        self.data.len() / self.cols
    }
    pub fn row(&self, step: usize) -> &[f32] {
        &self.data[step * self.cols..(step + 1) * self.cols]
    }
}

/// A line traced through a grid of pitches.
#[derive(Clone, Debug)]
pub struct Curve {
    pub on: Vec<bool>,
    /// Pitch bin at each step, counted from the lowest bin searched. Only valid where `on`.
    pub path: Vec<u16>,
    pub power: Vec<f64>,
}

/// Start and end in steps, pitch in semitones (MIDI).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Note {
    pub start: u32,
    pub end: u32,
    pub pitch: f64,
    pub strength: f64,
}

/// A flat piece of a line on Desmos's screen. Times in seconds, height in semitones, 0 to SPAN.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Piece {
    pub start: f64,
    pub end: f64,
    pub height: f64,
}

pub type Line = Vec<Piece>;

/// What a conversion shows while it works. Borrowed, so nothing is copied unless someone listens.
pub enum Event<'a> {
    Progress { done: f32, message: &'a str },
    /// Strength of every bin for steps `from..`; `scale` is a loud value.
    Spectrum { from: usize, steps: usize, part: &'a Grid, scale: f32 },
    /// The fit after `round` of `rounds`, on evenly spread moments of the song.
    Round { round: u32, rounds: u32, explained: f32, part: &'a Grid },
    Reading { done: usize, total: usize, found: usize, score: f64, notes: &'a [Note] },
    Played { done: usize, total: usize, score: f64, notes: &'a [Note], lead: &'a [Piece] },
    Harmony { done: usize, total: usize, score: f64, lines: &'a [Line] },
}

/// Called from several threads at once.
pub type Watch<'a> = &'a (dyn Fn(Event) + Sync);

pub struct Version {
    pub accuracy: f64,
    pub best: bool,
    /// The automatic amount of detail, 0 to 100.
    pub detail: u8,
    /// The lines at the automatic detail.
    pub auto: Vec<Line>,
    /// The lines at every detail from 0 to 100, as indexes into `shapes`.
    pub levels: Vec<u16>,
    pub shapes: Vec<Vec<Line>>,
}

/// A finished conversion. Versions have 1, 2, 3... lines.
pub struct Song {
    pub seconds: f64,
    pub versions: Vec<Version>,
}
