//! Compresses web/ and lists it as `ASSETS`, so the binary needs no files beside it.

use std::collections::hash_map::DefaultHasher;
use std::fmt::Write;
use std::fs;
use std::hash::{Hash, Hasher};
use std::path::{Path, PathBuf};

fn main() {
    println!("cargo:rerun-if-changed=web");
    let web = Path::new(&std::env::var("CARGO_MANIFEST_DIR").unwrap()).join("web");
    let out = PathBuf::from(std::env::var("OUT_DIR").unwrap());
    let mut paths = Vec::new();
    list(&web, &mut paths);
    paths.sort();
    let mut files: Vec<(String, Vec<u8>)> = paths
        .iter()
        .map(|p| (p.strip_prefix(&web).unwrap().to_str().unwrap().replace('\\', "/"), fs::read(p).unwrap()))
        .collect();

    // everything but the page lives under an address that changes with each build, so it can be cached for good
    let build = hash(&files);
    if let Some((_, page)) = files.iter_mut().find(|(name, _)| name == "index.html") {
        let text = String::from_utf8(std::mem::take(page)).unwrap();
        *page = ["js/", "css/"]
            .iter()
            .fold(text, |t, dir| t.replace(&format!("=\"{dir}"), &format!("=\"v/{build}/{dir}")))
            .into_bytes();
    }

    let mut code = String::from("static ASSETS: &[Asset] = &[\n");
    for (i, (name, bytes)) in files.iter().enumerate() {
        let (plain, small) = (out.join(format!("{i}.raw")), out.join(format!("{i}.br")));
        fs::write(&plain, bytes).unwrap();
        fs::write(&small, compress(bytes)).unwrap();
        let (kind, etag) = (kind(name), format!("\"{}\"", hash(bytes)));
        writeln!(
            code,
            "Asset {{ path: {name:?}, kind: {kind:?}, etag: {etag:?}, plain: include_bytes!({plain:?}), brotli: include_bytes!({small:?}) }},",
        )
        .unwrap();
    }
    writeln!(code, "];\nconst BUILD: &str = {build:?};").unwrap();
    fs::write(out.join("assets.rs"), code).unwrap();
}

fn list(dir: &Path, found: &mut Vec<PathBuf>) {
    for entry in fs::read_dir(dir).unwrap() {
        let path = entry.unwrap().path();
        if path.is_dir() { list(&path, found) } else { found.push(path) }
    }
}

fn hash(value: &impl Hash) -> String {
    let mut hasher = DefaultHasher::new();
    value.hash(&mut hasher);
    format!("{:016x}", hasher.finish())
}

fn compress(bytes: &[u8]) -> Vec<u8> {
    let mut small = Vec::new();
    let params = brotli::enc::BrotliEncoderParams { quality: 11, lgwin: 22, ..Default::default() };
    brotli::BrotliCompress(&mut &bytes[..], &mut small, &params).unwrap();
    small
}

fn kind(name: &str) -> &'static str {
    match name.rsplit('.').next().unwrap() {
        "html" => "text/html; charset=utf-8",
        "js" => "text/javascript; charset=utf-8",
        "css" => "text/css; charset=utf-8",
        "svg" => "image/svg+xml",
        "png" => "image/png",
        "ico" => "image/x-icon",
        "woff2" => "font/woff2",
        "json" => "application/json",
        "txt" => "text/plain; charset=utf-8",
        _ => "application/octet-stream",
    }
}
