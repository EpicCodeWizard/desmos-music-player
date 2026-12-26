//! Graphs must be the same, byte for byte, as those of the original page (public/js/export/graph.js), which made
//! server_graph.json. Set GRAPHS to test another file made the same way.

use player::desmos::{build_graph, thumbnail};
use player::engine::types::{Line, Piece};
use serde_json::Value;

fn lines(value: &Value) -> Vec<Line> {
    let number = |v: &Value| v.as_f64().unwrap();
    let piece = |p: &Value| Piece { start: number(&p[0]), end: number(&p[1]), height: number(&p[2]) };
    let line = |l: &Value| l.as_array().unwrap().iter().map(piece).collect();
    value.as_array().unwrap().iter().map(line).collect()
}

#[test]
fn graphs_match_the_original() {
    let file = std::env::var("GRAPHS").unwrap_or("tests/server_graph.json".into());
    let cases: Value = serde_json::from_slice(&std::fs::read(file).unwrap()).unwrap();
    for case in cases.as_array().unwrap() {
        let title = case["title"].as_str().unwrap();
        let graph =
            build_graph(title, &lines(&case["lines"]), case["seconds"].as_f64().unwrap(), case["volume"].as_f64().unwrap());
        assert_eq!(graph.text, case["text"], "{title}");
        assert_eq!(graph.state, case["state"], "{title}");
        assert_eq!(graph.speed, case["speed"], "{title}");
        assert_eq!(graph.window, case["window"].as_f64().unwrap(), "{title}");
    }
}

#[test]
fn thumbnails_draw_anything() {
    let odd = Piece { start: -1.0, end: 999.0, height: 50.0 };
    let png = thumbnail(&[vec![odd], vec![], vec![Piece { height: -3.0, ..odd }]], 5.0);
    assert!(png.starts_with(b"\x89PNG") && png.len() < 5000);
}
