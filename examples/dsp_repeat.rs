//! Converts a sound again and again with 1, 3 and all threads. Every result must be the same to
//! the last bit: `cargo run --release --example dsp_repeat -- <mono 44.1 kHz f32 file> [times]`

use player::engine::convert::convert;
use player::engine::types::{Line, Song};
use std::hash::{DefaultHasher, Hash, Hasher};
use std::sync::atomic::AtomicBool;
use std::time::Instant;

fn add_lines(lines: &[Line], hash: &mut DefaultHasher) {
    for line in lines {
        line.len().hash(hash);
        for p in line {
            [p.start, p.end, p.height].map(f64::to_bits).hash(hash);
        }
    }
}

fn fingerprint(song: &Song) -> u64 {
    let mut hash = DefaultHasher::new();
    song.seconds.to_bits().hash(&mut hash);
    for v in &song.versions {
        (v.accuracy.to_bits(), v.best, v.detail, &v.levels).hash(&mut hash);
        add_lines(&v.auto, &mut hash);
        v.shapes.iter().for_each(|lines| add_lines(lines, &mut hash));
    }
    hash.finish()
}

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let bytes = std::fs::read(&args[0]).unwrap();
    let samples: Vec<f32> = bytes.chunks_exact(4).map(|b| f32::from_le_bytes(b.try_into().unwrap())).collect();
    let times = args.get(1).map_or(5, |n| n.parse().unwrap());
    let mut first = None;
    for threads in [0, 3, 1] {
        let pool = rayon::ThreadPoolBuilder::new().num_threads(threads).build().unwrap();
        let mut took = Vec::new();
        for _ in 0..times {
            let start = Instant::now();
            let song = pool.install(|| convert(&samples, None, &|_| (), &AtomicBool::new(false))).unwrap();
            took.push(start.elapsed().as_millis());
            let found = fingerprint(&song);
            let scores: Vec<f64> = song.versions.iter().map(|v| v.accuracy).collect();
            assert!(*first.get_or_insert(found) == found, "{} threads differ: {scores:?}", pool.current_num_threads());
            if took.len() == times {
                println!("{} threads: {times} the same, {found:016x}, {scores:?}, ms {took:?}", pool.current_num_threads());
            }
        }
    }
}
