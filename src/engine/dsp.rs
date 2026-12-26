//! The number crunching: sound to spectrum to notes to lines, and back to sound.

mod analyze;
mod attention;
mod fit;
mod listen;
mod path;
mod simd;
mod spectrum;
mod synth;

pub use analyze::{Analysis, analyze};
pub use attention::attention;
pub use listen::{Listener, NEW, listen_exactly};
pub use path::{find_curve, find_curves};
pub use synth::{line_volume, play_lines};
