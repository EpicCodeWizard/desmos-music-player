//! Runs the real server and talks to it over real sockets. Needs ffmpeg.

use std::io::{ErrorKind, Read, Write};
use std::net::{TcpListener, TcpStream};
use std::path::PathBuf;
use std::process::{Child, Command};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};

use serde_json::{Value, json};
use tungstenite::client::IntoClientRequest;
use tungstenite::{Message, WebSocket};

const PORT: u16 = 5013;
const HOST: &str = "127.0.0.1:5013";

const NOT_AUDIO: &str = "This is not an audio or video file the server can read";

type Test = Result<(), Box<dyn std::error::Error>>;

#[test]
fn server() {
    let desmos = FakeDesmos::start();
    let _server = Server::start(&desmos.address);
    let tests: &[(&str, &dyn Fn() -> Test)] = &[
        ("files", &files),
        ("wrong origin", &wrong_origin),
        ("whole flow", &whole_flow),
        ("saving", &|| saving(&desmos)),
        ("replacing and cancelling", &cancelling),
        ("leaving during the upload", &leaving_upload),
        ("leaving during the conversion", &leaving_conversion),
        ("bad messages", &bad_messages),
        ("broken frames", &broken_frames),
        ("bad files", &bad_files),
        ("playlists", &playlists),
        ("queue", &queue),
        ("limits", &limits),
    ];
    for (name, test) in tests {
        let began = Instant::now();
        test().unwrap_or_else(|e| panic!("{name}: {e}"));
        assert_eq!(wait_for_empty(), Vec::<PathBuf>::new(), "{name} left files");
        println!("{name}: {:.1} s", began.elapsed().as_secs_f64());
    }
}

struct Server(Child);

impl Server {
    fn start(desmos: &str) -> Self {
        assert!(TcpStream::connect(HOST).is_err(), "port {PORT} is taken");
        std::fs::create_dir_all(temp()).unwrap();
        std::fs::write(temp().join("left by a crash"), "x").unwrap();
        let child = Command::new(env!("CARGO_BIN_EXE_player"))
            .env("PORT", PORT.to_string())
            .env("DESMOS_URL", desmos)
            .env("TRUST_PROXY", "1")
            .env("MAX_UPLOAD_MB", "20")
            .env("MAX_CONVERSIONS_PER_HOUR", "12")
            .env("MAX_SAVES_PER_HOUR", "3")
            .spawn()
            .unwrap();
        let server = Self(child);
        for _ in 0..100 {
            if TcpStream::connect(HOST).is_ok() {
                return server;
            }
            thread::sleep(Duration::from_millis(50));
        }
        panic!("the server did not start");
    }
}

impl Drop for Server {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
        let _ = std::fs::remove_dir_all(temp());
    }
}

fn temp() -> PathBuf {
    std::env::temp_dir().join(format!("desmos-music-player-{PORT}"))
}

/// What is still in the temporary folder after giving the server a moment. ffmpeg would keep its files there too:
/// Windows does not delete a file in use.
fn wait_for_empty() -> Vec<PathBuf> {
    let list = || std::fs::read_dir(temp()).unwrap().map(|e| e.unwrap().path()).collect::<Vec<_>>();
    for _ in 0..100 {
        if list().is_empty() {
            break;
        }
        thread::sleep(Duration::from_millis(50));
    }
    list()
}

/// Takes graphs like Desmos and remembers them.
struct FakeDesmos {
    address: String,
    status: Arc<Mutex<u16>>,
    requests: Arc<Mutex<Vec<(String, Value)>>>,
}

impl FakeDesmos {
    fn start() -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let address = format!("http://{}", listener.local_addr().unwrap());
        let (status, requests) = (Arc::new(Mutex::new(200)), Arc::<Mutex<Vec<(String, Value)>>>::default());
        let fake = Self { address, status: status.clone(), requests: requests.clone() };
        thread::spawn(move || {
            for stream in listener.incoming() {
                let mut stream = stream.unwrap();
                let (head, body) = read_http(&mut stream);
                let mut all = requests.lock().unwrap();
                all.push((head, serde_json::from_slice(&body).unwrap()));
                let reply = format!(r#"{{"hash":"graph{}"}}"#, all.len());
                let status = *status.lock().unwrap();
                write!(stream, "HTTP/1.1 {status} X\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{reply}", reply.len())
                    .unwrap();
            }
        });
        fake
    }
}

fn read_http(stream: &mut TcpStream) -> (String, Vec<u8>) {
    let mut head = Vec::new();
    while !head.ends_with(b"\r\n\r\n") {
        let mut byte = [0];
        stream.read_exact(&mut byte).unwrap();
        head.push(byte[0]);
    }
    let head = String::from_utf8(head).unwrap().to_lowercase();
    let length = head.lines().find_map(|l| l.strip_prefix("content-length: ")).map_or(0, |n| n.parse().unwrap());
    let mut body = vec![0; length];
    stream.read_exact(&mut body).unwrap();
    (head, body)
}

fn get(request: &str) -> Result<(String, Vec<u8>), Box<dyn std::error::Error>> {
    let mut stream = TcpStream::connect(HOST)?;
    stream.set_read_timeout(Some(Duration::from_secs(5)))?;
    // in one piece, because the server hangs up on nonsense at once
    stream.write_all(format!("{request}\r\nHost: {HOST}\r\nConnection: close\r\n\r\n").as_bytes())?;
    let mut all = Vec::new();
    stream.read_to_end(&mut all)?;
    let end = all.windows(4).position(|w| w == b"\r\n\r\n").ok_or("no head")?;
    Ok((String::from_utf8(all[..end].to_vec())?, all[end + 4..].to_vec()))
}

struct Page(WebSocket<TcpStream>);

impl Page {
    /// Every address counts as another visitor.
    fn open(ip: &str) -> Self {
        Self::open_from(ip, Some("http://127.0.0.1:5013")).unwrap()
    }

    fn open_from(ip: &str, origin: Option<&str>) -> Result<Self, String> {
        let mut request = format!("ws://{HOST}/ws").into_client_request().unwrap();
        request.headers_mut().insert("x-real-ip", ip.parse().unwrap());
        if let Some(origin) = origin {
            request.headers_mut().insert("origin", origin.parse().unwrap());
        }
        let stream = TcpStream::connect(HOST).unwrap();
        stream.set_read_timeout(Some(Duration::from_secs(40))).unwrap();
        tungstenite::client(request, stream).map(|(socket, _)| Self(socket)).map_err(|e| e.to_string())
    }

    fn say(&mut self, message: Value) {
        self.0.send(Message::text(message.to_string())).unwrap();
    }

    fn convert(&mut self, name: &str, file: &[u8]) {
        self.say(json!({"type": "convert", "name": name, "size": file.len(), "start": 0}));
        for part in file.chunks(100_001) {
            self.0.send(Message::binary(part.to_vec())).unwrap();
        }
    }

    fn next(&mut self) -> Result<Message, Box<dyn std::error::Error>> {
        Ok(match self.0.read()? {
            Message::Binary(bytes) if bytes[0] == 5 => {
                let json = miniz_oxide::inflate::decompress_to_vec(&bytes[1..]).map_err(|e| e.to_string())?;
                Message::text(String::from_utf8(json)?)
            }
            message => message,
        })
    }

    /// Reads until a message of this type and gives everything on the way too.
    fn until(&mut self, kind: &str) -> Result<(Value, Vec<Message>), Box<dyn std::error::Error>> {
        let mut before = Vec::new();
        loop {
            let message = self.next()?;
            if let Message::Text(text) = &message {
                let value: Value = serde_json::from_str(text)?;
                if value["type"] == kind {
                    return Ok((value, before));
                }
                if value["type"] == "error" {
                    return Err(text.to_string().into());
                }
            }
            before.push(message);
        }
    }

    fn error(&mut self) -> Result<String, Box<dyn std::error::Error>> {
        match self.until("error") {
            Ok((value, _)) => Ok(value["message"].as_str().ok_or("no message")?.into()),
            Err(e) => Err(e),
        }
    }

    fn binary(&mut self) -> Result<Vec<u8>, Box<dyn std::error::Error>> {
        loop {
            if let Message::Binary(bytes) = self.next()? {
                return Ok(bytes.into());
            }
        }
    }
}

/// A tune of half-second notes with a few overtones, as 16-bit mono.
fn tune(seconds: f64) -> Vec<u8> {
    let rate = 44_100;
    let count = (seconds * rate as f64) as usize;
    let scale = [0, 4, 7, 12, 9, 5, 2, 7];
    let samples = (0..count).flat_map(|i| {
        let t = i as f64 / rate as f64;
        let step = scale[(t * 2.0) as usize * 3 % 8] + (t / 4.0) as i32 % 3;
        let turn = std::f64::consts::TAU * 220.0 * (step as f64 / 12.0).exp2() * t;
        let sound = turn.sin() + 0.5 * (2.0 * turn).sin() + 0.25 * (3.0 * turn).sin();
        ((sound * 9000.0 * (1.0 - t * 2.0 % 1.0 * 0.7)) as i16).to_le_bytes()
    });
    wav(rate, samples.collect())
}

fn wav(rate: u32, data: Vec<u8>) -> Vec<u8> {
    let mut file = b"RIFF".to_vec();
    file.extend((36 + data.len() as u32).to_le_bytes());
    file.extend(b"WAVEfmt \x10\0\0\0\x01\0\x01\0");
    file.extend(rate.to_le_bytes());
    file.extend((rate * 2).to_le_bytes());
    file.extend(b"\x02\0\x10\0data");
    file.extend((data.len() as u32).to_le_bytes());
    file.extend(data);
    file
}

fn files() -> Test {
    let (head, page) = get("GET / HTTP/1.1")?;
    assert!(head.starts_with("HTTP/1.1 200") && head.contains("no-cache") && head.contains("nosniff"), "{head}");
    assert!(head.contains("Content-Security-Policy: default-src 'none'"));
    let page = String::from_utf8(page)?;
    let script = page.split("src=\"").nth(1).and_then(|s| s.split('"').next()).ok_or("no script")?;
    let (head, body) = get(&format!("GET /{script} HTTP/1.1"))?;
    assert!(head.contains("immutable") && head.contains("text/javascript"), "{head}");
    let (small_head, small) = get(&format!("GET /{script} HTTP/1.1\r\nAccept-Encoding: gzip, br"))?;
    assert!(small_head.contains("Content-Encoding: br") && small.len() < body.len(), "{small_head}");
    // a page from another build
    let (head, _) = get("GET /v/0/js/main.js HTTP/1.1")?;
    assert!(head.contains("no-cache"), "{head}");
    let etag = head.lines().find_map(|l| l.strip_prefix("ETag: ")).ok_or("no etag")?;
    let (head, body) = get(&format!("GET /js/main.js HTTP/1.1\r\nIf-None-Match: {etag}"))?;
    assert!(head.starts_with("HTTP/1.1 304") && body.is_empty(), "{head}");
    assert!(get("GET /health HTTP/1.1")?.1 == b"ok");
    for (request, status) in [
        ("GET /../Cargo.toml HTTP/1.1", "404"),
        ("GET /v/x HTTP/1.1", "404"),
        ("POST / HTTP/1.1\r\nContent-Length: 0", "405"),
        ("GET /ws HTTP/1.1", "426"),
        ("nonsense", "400"),
    ] {
        assert!(get(request)?.0.starts_with(&format!("HTTP/1.1 {status}")), "{request}");
    }
    let huge = format!("GET / HTTP/1.1\r\nX: {}", "x".repeat(200_000));
    assert!(get(&huge).map_or(true, |(head, _)| head.starts_with("HTTP/1.1 400")));
    Ok(())
}

fn wrong_origin() -> Test {
    for origin in [None, Some("https://evil.example"), Some("http://127.0.0.1:5000"), Some("null")] {
        let refused = Page::open_from("10.0.0.1", origin).err().ok_or("accepted")?;
        assert!(refused.contains("403"), "{refused}");
    }
    Ok(())
}

fn whole_flow() -> Test {
    let mut page = Page::open("10.0.1.1");
    page.say(json!({"type": "sound", "version": 1}));
    assert_eq!(page.error()?, "Convert a song first");
    // 30 s of 16-bit mono is 2.6 MB
    let file = tune(30.0);
    page.say(json!({"type": "convert", "name": "C:\\music\\My song.v2.wav", "size": file.len(), "start": 1, "duration": 6.5}));
    for part in file.chunks(700_000) {
        page.0.send(Message::binary(part.to_vec()))?;
    }
    let (song, before) = page.until("song")?;
    assert_eq!((&song["title"], &song["seconds"], &song["steps"]), (&json!("My song.v2"), &json!(6.5), &json!(650)));
    assert!(before.iter().any(|m| m.to_text().is_ok_and(|t| t == r#"{"type":"got","bytes":2097152}"#)), "{before:?}");
    let first = |kind: u8| move |m: &Message| matches!(m, Message::Binary(b) if b[0] == kind);
    assert!(!before.iter().any(|m| first(1)(m) || first(2)(m)));

    let (done, news) = page.until("done")?;
    let wave = news.iter().find(|m| first(2)(m)).ok_or("no wave")?.clone().into_data();
    assert!(wave.len() == 901 && wave.iter().max() == Some(&230), "{:?}", wave.iter().max());
    let mut covered = 0;
    for picture in news.iter().filter(|m| first(1)(m)).map(|m| m.clone().into_data()) {
        let size = |at: usize| u16::from_le_bytes([picture[at], picture[at + 1]]) as usize;
        let (left, width, rows) = (size(5), size(7), size(9));
        assert!(left + width <= 900 && picture.len() == 11 + width * rows);
        assert_eq!(rows, if picture[1] == 0 { 440 } else { 330 });
        covered += if picture[1] == 0 { width } else { 0 };
    }
    assert_eq!(covered, 900);
    for kind in ["progress", "reading", "played"] {
        let named = |m: &Message| m.to_text().is_ok_and(|t| t.starts_with(&format!(r#"{{"type":"{kind}""#)));
        assert!(news.iter().any(named), "no {kind}");
    }
    let versions = done["versions"].as_array().ok_or("no versions")?;
    assert!(!versions.is_empty());
    for version in versions {
        let (levels, shapes) = (version["levels"].as_array().unwrap(), version["shapes"].as_array().unwrap());
        assert_eq!(levels.len(), 101);
        assert!(levels.iter().all(|l| (l.as_u64().unwrap() as usize) < shapes.len()));
    }
    if !news.iter().any(first(3)) {
        assert_eq!(&page.binary()?[..1], &[3]);
    }
    let sound = news.iter().find(|m| first(3)(m));
    assert!(sound.is_none_or(|m| &m.clone().into_data()[5..12] == b"ftypM4A"));

    page.say(json!({"type": "sound", "version": 1, "detail": 40}));
    let (graph, _) = page.until("graph")?;
    assert_eq!((&graph["detail"], &graph["speed"], &graph["window"]), (&json!(40), &json!("1/2x"), &json!(10)));
    assert!(graph["text"].as_str().unwrap().contains("polygon"));
    let sound = page.binary()?;
    assert_eq!(&sound[..7], &[4, 1, 40, 128, 62, 0, 0]);
    assert_eq!(sound.len(), 7 + 2 * 104_000);
    // only the last of a quick series has to be answered
    for detail in 0..=30 {
        page.say(json!({"type": "sound", "version": 1, "detail": detail}));
    }
    while page.until("graph")?.0["detail"] != 30 {}
    for (message, answer) in [
        (json!({"type": "sound", "version": 0}), "There is no version with that many lines"),
        (json!({"type": "sound", "version": 300}), "There is no version with that many lines"),
        (json!({"type": "sound", "version": 1, "detail": 101}), "The page sent something the server does not understand. Reload the page and try again."),
    ] {
        page.say(message);
        assert_eq!(page.error()?, answer);
    }
    Ok(())
}

fn saving(desmos: &FakeDesmos) -> Test {
    let mut page = Page::open("10.0.2.1");
    page.convert("tune.wav", &tune(3.0));
    page.until("done")?;
    let mut save = |detail: Value| {
        // a state from the page must be ignored
        page.say(json!({"type": "save", "version": 1, "detail": detail, "state": {"evil": true}}));
        page.until("saved").map(|(v, _)| v["url"].as_str().unwrap().to_string()).map_err(|e| e.to_string())
    };
    assert_eq!(save(json!(50))?, "https://www.desmos.com/calculator/graph1");
    assert_eq!(save(json!(50))?, "https://www.desmos.com/calculator/graph1");
    assert_eq!(save(Value::Null)?, "https://www.desmos.com/calculator/graph2");
    *desmos.status.lock().unwrap() = 413;
    assert!(save(json!(20)).unwrap_err().contains("the graph is too big"));
    *desmos.status.lock().unwrap() = 200;
    assert!(save(json!(21)).unwrap_err().contains("many graphs"));
    assert_eq!(save(json!(50))?, "https://www.desmos.com/calculator/graph1");

    let requests = desmos.requests.lock().unwrap();
    assert_eq!(requests.len(), 3);
    let (head, body) = &requests[0];
    assert!(head.starts_with("post /api/v1/calculator-shared/save http/1.1"), "{head}");
    assert!(head.contains("user-agent: desmos-music-player"), "{head}");
    assert!(!["cookie:", "origin:", "referer:"].iter().any(|h| head.contains(h)), "{head}");
    let state: Value = serde_json::from_str(body["state"].as_str().unwrap())?;
    assert_eq!(state["version"], 11);
    assert!(body["thumbnailData"].as_str().unwrap().starts_with("data:image/png;base64,iVBORw0KGgo"));
    let name = body["hash"].as_str().unwrap();
    assert!(name.len() == 10 && name.bytes().all(|b| b.is_ascii_alphanumeric()));
    assert_eq!((&body["type"], &body["product"], &body["lang"]), (&json!("quick-link"), &json!("graphing"), &json!("en")));
    Ok(())
}

fn cancelling() -> Test {
    let mut page = Page::open("10.0.3.1");
    page.convert("long.wav", &tune(60.0));
    page.until("song")?;
    page.say(json!({"type": "cancel"}));
    // during the upload
    page.say(json!({"type": "convert", "name": "a.wav", "size": 5_000_000}));
    page.0.send(Message::binary(vec![0; 2_000_000]))?;
    page.say(json!({"type": "cancel"}));
    page.0.send(Message::binary(vec![0; 100]))?;
    // a second file in the middle of the first
    page.convert("long.wav", &tune(60.0));
    page.convert("short.wav", &tune(2.0));
    let mut titles = Vec::new();
    loop {
        let message = page.next()?;
        let Ok(text) = message.to_text() else { continue };
        let value: Value = serde_json::from_str(text)?;
        match value["type"].as_str() {
            Some("song") => titles.push(value["title"].clone()),
            Some("error") => return Err(text.to_string().into()),
            Some("done") => {
                assert_eq!(value["title"], "short");
                break;
            }
            _ => {}
        }
    }
    assert_eq!(titles.last(), Some(&json!("short")));
    Ok(())
}

fn leaving_upload() -> Test {
    let mut page = Page::open("10.0.4.1");
    page.say(json!({"type": "convert", "name": "a.wav", "size": 5_000_000}));
    page.0.send(Message::binary(vec![0; 2_000_000]))?;
    page.until("got")?;
    assert_eq!(std::fs::read_dir(temp())?.count(), 1);
    Ok(()) // the socket is dropped without a goodbye
}

fn leaving_conversion() -> Test {
    // while ffmpeg runs, and later
    for wait in [0, 30, 100, 1000] {
        let mut page = Page::open("10.0.5.1");
        page.convert("a.wav", &tune(100.0));
        page.until("progress")?;
        thread::sleep(Duration::from_millis(wait));
        drop(page);
        wait_for_empty();
    }
    let mut page = Page::open("10.0.5.1");
    page.convert("a.wav", &tune(2.0));
    page.until("done")?;
    Ok(())
}

fn bad_messages() -> Test {
    let mut page = Page::open("10.0.6.1");
    let confused = "The page sent something the server does not understand. Reload the page and try again.";
    for text in ["", "{", "null", "[1]", "{}", r#"{"type":5}"#, r#"{"type":"convert"}"#, r#"{"type":"convert","name":"a","size":-1}"#,
        r#"{"type":"convert","name":"a","size":1e30}"#, r#"{"type":"convert","name":"a","size":9,"start":"x"}"#]
    {
        page.0.send(Message::text(text))?;
        assert_eq!(page.error()?, confused, "{text}");
    }
    for (more, answer) in [
        (json!({"duration": 0}), "The duration must be between 0.1 and 160 seconds"),
        (json!({"duration": 161}), "The duration must be between 0.1 and 160 seconds"),
        (json!({"keep": 0}), "The range to keep must be between 0.1 and 1"),
        (json!({"size": 0}), "This file is empty"),
        (json!({"link": "file:///etc/passwd"}), "This is not a link. It should start with https://"),
        (json!({"link": "ytsearch:cats"}), "This is not a link. It should start with https://"),
        (json!({"size": 20_971_521}), "This file is too big. The limit is 20 MB."),
        (json!({"size": u64::MAX}), "This file is too big. The limit is 20 MB."),
    ] {
        let mut message = json!({"type": "convert", "name": "a", "size": 9});
        message.as_object_mut().unwrap().extend(more.as_object().unwrap().clone());
        page.say(message);
        assert_eq!(page.error()?, answer);
        // the page may have sent some of the file already
        page.0.send(Message::binary(vec![0; 9]))?;
    }
    page.convert("a.wav", &tune(2.0));
    page.until("done")?;

    page.0.send(Message::text("x".repeat(9000)))?;
    let closed = loop {
        match page.next() {
            Ok(Message::Close(frame)) => break frame.ok_or("no code")?.code,
            Ok(_) => {}
            Err(e) => return Err(e),
        }
    };
    assert_eq!(u16::from(closed), 1009);
    // bytes nobody asked for
    let mut page = Page::open("10.0.6.2");
    let refused = (0..20).any(|_| page.0.send(Message::binary(vec![0; 1 << 20])).is_err());
    assert!(refused || page.next().is_ok_and(|m| m.is_close()));
    Ok(())
}

fn broken_frames() -> Test {
    let frames: [&[u8]; 7] = [
        b"\x81\x02hi",                               // not masked
        b"\xf1\x82\0\0\0\0hi",                       // reserved bits
        b"\x83\x80\0\0\0\0",                         // unknown kind
        b"\x80\x80\0\0\0\0",                         // goes on with nothing
        b"\x09\x80\0\0\0\0",                         // a ping in pieces
        b"\x89\xfe\x01\0\0\0\0\0",                   // a long ping
        b"\x01\x80\0\0\0\0\x82\x80\0\0\0\0",         // a message within a message
    ];
    for frame in frames {
        let mut page = Page::open("10.0.7.1");
        page.0.get_mut().write_all(frame)?;
        match page.next()? {
            Message::Close(Some(close)) => assert_eq!(u16::from(close.code), 1002, "{frame:?}"),
            other => return Err(format!("{frame:?}: {other:?}").into()),
        }
    }
    // a ping between the pieces of a message, one byte at a time
    let mut page = Page::open("10.0.7.1");
    for byte in b"\x01\x81\0\0\0\0{\x89\x82\x01\x02\x03\x04ik\x80\x81\0\0\0\0}" {
        page.0.get_mut().write_all(&[*byte])?;
        thread::sleep(Duration::from_millis(1));
    }
    assert_eq!(page.next()?, Message::Pong(b"hi"[..].to_vec().into()));
    page.error()?;
    Ok(())
}

fn make(args: &[&str], name: &str) -> Vec<u8> {
    let path = std::env::temp_dir().join(format!("player-test-{name}"));
    assert!(Command::new("ffmpeg").args(["-v", "error", "-y"]).args(args).arg(&path).status().unwrap().success());
    let bytes = std::fs::read(&path).unwrap();
    let _ = std::fs::remove_file(path);
    bytes
}

fn bad_files() -> Test {
    let silent = wav(44_100, vec![0; 88_200]);
    let video = make(&["-f", "lavfi", "-i", "testsrc=d=1:s=64x64"], "video.mp4");
    let mut page = Page::open("10.0.8.1");
    page.convert("a.wav", &silent);
    assert_eq!(page.error()?, "The audio is silent");
    page.convert("a.mp4", &video);
    assert_eq!(page.error()?, "This file has no audio");
    page.convert("a.wav", b"this is not audio at all, just a line of text");
    assert_eq!(page.error()?, NOT_AUDIO);
    let short = tune(1.0);
    page.say(json!({"type": "convert", "name": "a.wav", "size": short.len(), "start": 100}));
    page.0.send(Message::binary(short))?;
    assert_eq!(page.error()?, "There is no audio at that position in the file");
    // more channels and a higher rate than the page's copy can have
    let wide = make(&["-f", "lavfi", "-i", "sine=f=330:d=2:r=192000", "-af", "aformat=channel_layouts=7.1"], "wide.flac");
    page.convert("a.flac", &wide);
    let (_, news) = page.until("done")?;
    if !news.iter().any(|m| matches!(m, Message::Binary(b) if b[0] == 3)) {
        assert_eq!(page.binary()?[0], 3);
    }
    Ok(())
}

fn playlists() -> Test {
    let secret = std::env::temp_dir().join("player-test-secret.wav");
    std::fs::write(&secret, tune(2.0))?;
    let secret = secret.to_str().unwrap().replace('\\', "/");
    let web = TcpListener::bind("127.0.0.1:0")?;
    web.set_nonblocking(true)?;
    let url = format!("http://{}/a.wav", web.local_addr()?);
    let mut files = Vec::new();
    for target in [&url, &secret, &format!("file:{secret}")] {
        files.push(format!("#EXTM3U\n#EXT-X-TARGETDURATION:2\n#EXTINF:2,\n{target}\n#EXT-X-ENDLIST\n"));
        files.push(format!("ffconcat version 1.0\nfile '{target}'\n"));
        files.push(format!("<?xml version=\"1.0\"?><MPD xmlns=\"urn:mpeg:dash:schema:mpd:2011\" type=\"static\"><Period><AdaptationSet><Representation id=\"1\" bandwidth=\"1\"><BaseURL>{target}</BaseURL></Representation></AdaptationSet></Period></MPD>"));
    }
    files.push("v=0\nc=IN IP4 127.0.0.1\nm=audio 5555 RTP/AVP 0\n".into());
    for (i, file) in files.iter().enumerate() {
        let mut page = Page::open(&format!("10.0.9.{i}"));
        page.convert(["a.m3u8", "a.wav", "a.mpd"][i % 3], file.as_bytes());
        assert_eq!(page.error()?, NOT_AUDIO, "{file}");
    }
    assert_eq!(web.accept().unwrap_err().kind(), ErrorKind::WouldBlock);
    std::fs::remove_file(secret)?;
    Ok(())
}

fn queue() -> Test {
    let long = tune(60.0);
    let mut pages: Vec<Page> = (0..3).map(|i| Page::open(&format!("10.0.10.{i}"))).collect();
    pages[0].convert("0.wav", &long);
    pages[0].until("song")?;
    pages[1].convert("1.wav", &long);
    assert_eq!(pages[1].until("waiting")?.0["ahead"], 1);
    pages[2].convert("2.wav", &tune(2.0));
    assert_eq!(pages[2].until("waiting")?.0["ahead"], 2);
    // someone in the middle gives up
    pages[1].say(json!({"type": "cancel"}));
    assert_eq!(pages[2].until("waiting")?.0["ahead"], 1);
    drop(pages.remove(0));
    assert_eq!(pages[1].until("done")?.0["title"], "2");
    Ok(())
}

fn limits() -> Test {
    let upload = json!({"type": "convert", "name": "a", "size": 9});
    let mut pages: Vec<Page> = (0..3).map(|_| Page::open("10.0.11.1")).collect();
    pages[0].say(upload.clone());
    thread::sleep(Duration::from_millis(100));
    pages[1].say(upload.clone());
    thread::sleep(Duration::from_millis(100));
    pages[2].say(upload.clone());
    assert!(pages[2].error()?.contains("another tab"));
    drop(pages);
    thread::sleep(Duration::from_millis(200));
    let mut page = Page::open("10.0.11.1");
    for _ in 0..10 {
        page.say(upload.clone());
    }
    page.say(upload);
    assert!(page.error()?.contains("many songs"));
    Ok(())
}
