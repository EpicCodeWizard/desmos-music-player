//! A YouTube account for the times YouTube takes the server for a bot.
//!
//! Its cookies are only ever used with an address written here from a checked video id, never with a visitor's text.

use std::fs::OpenOptions;
use std::io::{self, Write};
use std::path::Path;
use std::sync::Mutex;
use std::time::{Duration, Instant};

const HEADER: &str = "# Netscape HTTP Cookie File\n";
/// After being turned away, sign in right from the start for this long.
const REMEMBER: Duration = Duration::from_secs(600);

pub struct Account {
    cookies: Mutex<String>,
    refused: Mutex<Option<Instant>>,
}

impl Account {
    /// Takes the text of a cookies.txt file. None without a YouTube sign-in in it.
    pub fn new(text: &str) -> Option<Self> {
        let cookies = youtube_only(text)?;
        Some(Self { cookies: Mutex::new(cookies), refused: Mutex::default() })
    }

    /// Writes the cookies to a new file that only this server's user can read.
    pub fn write(&self, file: &Path) -> io::Result<()> {
        let mut options = OpenOptions::new();
        options.write(true).create_new(true);
        #[cfg(unix)]
        std::os::unix::fs::OpenOptionsExt::mode(&mut options, 0o600);
        options.open(file)?.write_all(self.cookies.lock().unwrap().as_bytes())
    }

    /// Keeps what YouTube renewed, so that the sign-in lasts longer.
    pub fn renew(&self, file: &Path) {
        if let Some(new) = std::fs::read_to_string(file).ok().and_then(|text| youtube_only(&text)) {
            *self.cookies.lock().unwrap() = new;
        }
    }

    pub fn set_refused(&self, refused: bool) {
        *self.refused.lock().unwrap() = refused.then(Instant::now);
    }

    pub fn was_refused(&self) -> bool {
        self.refused.lock().unwrap().is_some_and(|at| at.elapsed() < REMEMBER)
    }
}

/// The cookies for youtube.com and nothing else, whatever the file held.
fn youtube_only(text: &str) -> Option<String> {
    let mut kept = String::from(HEADER);
    let mut signed_in = false;
    for line in text.lines() {
        let fields: Vec<&str> = line.strip_prefix("#HttpOnly_").unwrap_or(line).split('\t').collect();
        let [site, _, _, _, _, name, _] = fields[..] else { continue };
        if site == "youtube.com" || site.ends_with(".youtube.com") {
            signed_in |= name == "LOGIN_INFO";
            kept.push_str(line);
            kept.push('\n');
        }
    }
    signed_in.then_some(kept)
}

/// The address of the one video a YouTube link is for, written anew. Nothing of the link but the id is in it.
pub fn video_address(link: &str) -> Option<String> {
    let (scheme, rest) = link.split_once("://")?;
    if !scheme.eq_ignore_ascii_case("https") && !scheme.eq_ignore_ascii_case("http") {
        return None;
    }
    let rest = rest.split('#').next()?;
    let (place, query) = rest.split_once('?').unwrap_or((rest, ""));
    let (host, path) = place.split_once('/')?;
    let id = match host.to_ascii_lowercase().as_str() {
        "youtu.be" => path.trim_end_matches('/'),
        "youtube.com" | "www.youtube.com" | "m.youtube.com" | "music.youtube.com" => {
            match path.trim_end_matches('/').split_once('/') {
                None if path.trim_end_matches('/') == "watch" => query.split('&').find_map(|p| p.strip_prefix("v="))?,
                Some(("shorts" | "live" | "embed" | "v", id)) => id,
                _ => return None,
            }
        }
        _ => return None,
    };
    let plain = |c: u8| c.is_ascii_alphanumeric() || c == b'-' || c == b'_';
    (id.len() == 11 && id.bytes().all(plain)).then(|| format!("https://www.youtube.com/watch?v={id}"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rewrites_video_links() {
        for link in [
            "https://www.youtube.com/watch?v=jNQXAC9IVRw",
            "HTTP://YouTube.com/watch?list=WL&v=jNQXAC9IVRw&t=3#x",
            "https://youtu.be/jNQXAC9IVRw?si=abc",
            "https://m.youtube.com/shorts/jNQXAC9IVRw/",
            "https://music.youtube.com/watch?v=jNQXAC9IVRw&x=--exec",
        ] {
            assert_eq!(video_address(link).as_deref(), Some("https://www.youtube.com/watch?v=jNQXAC9IVRw"), "{link}");
        }
    }

    #[test]
    fn never_signs_in_for_anything_else() {
        for link in [
            "https://evil.com/watch?v=jNQXAC9IVRw",
            "https://youtube.com.evil.com/watch?v=jNQXAC9IVRw",
            "https://youtube.com@evil.com/watch?v=jNQXAC9IVRw",
            "https://evil.com\\@youtube.com/watch?v=jNQXAC9IVRw",
            "https://evil.com#@youtube.com/watch?v=jNQXAC9IVRw",
            "https://youtube.com:80@evil.com/watch?v=jNQXAC9IVRw",
            "https://evilyoutube.com/watch?v=jNQXAC9IVRw",
            "https://www.youtube.com/redirect?q=https://evil.com&v=jNQXAC9IVRw",
            "https://www.youtube.com/watch?v=jNQXAC9IVR",
            "https://www.youtube.com/watch?v=--cookies%2Fx",
            "https://www.youtube.com/watch?v=jNQXAC9IVR\n",
            "https://www.youtube.com/watch?v=jNQXAC9IVR/",
            "https://www.youtube.com/watch?v=../../../ab",
            "https://www.youtube.com/playlist?list=WL",
            "https://www.youtube.com/feed/history",
            "https://youtu.be/a/jNQXAC9IVRw",
            "file://youtube.com/watch?v=jNQXAC9IVRw",
            ":ythistory",
        ] {
            assert_eq!(video_address(link), None, "{link}");
        }
    }

    #[test]
    fn keeps_only_youtube_cookies() {
        let line = |site: &str, name: &str| format!("{site}\tTRUE\t/\tTRUE\t0\t{name}\tsecret\n");
        let text = line(".youtube.com", "LOGIN_INFO") + &line(".google.com", "SID") + &line("evilyoutube.com", "A") + "junk\n";
        assert_eq!(youtube_only(&text), Some(HEADER.to_string() + &line(".youtube.com", "LOGIN_INFO")));
        assert_eq!(youtube_only(&line(".google.com", "LOGIN_INFO")), None);
        assert_eq!(youtube_only(""), None);
    }
}
