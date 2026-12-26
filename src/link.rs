//! Gets the sound of an online video with yt-dlp, exactly as the site has it.

use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::time::Duration;

use tokio::io::{AsyncBufReadExt, BufReader};
use tokio::process::{Child, Command};

use crate::account::{Account, video_address};
use crate::audio::{Cancel, Temp, read_complaint};

const TIME_LIMIT: Duration = Duration::from_secs(300);
const LONGEST_LINK: usize = 2000;
const COOKIES: &str = "cookies";

/// What one download may use.
pub struct Limits<'a> {
    pub program: &'a str,
    pub folder: &'a Path,
    pub max_mb: u64,
    pub account: Option<&'a Account>,
}

/// Why a try failed, and whether the site took the server for a bot.
struct Failure {
    reason: String,
    refused: bool,
}

impl<T: Into<String>> From<T> for Failure {
    fn from(reason: T) -> Self {
        Self { reason: reason.into(), refused: false }
    }
}

/// yt-dlp also takes searches and other shorthand. Only plain web addresses are let through.
pub fn check(link: &str) -> Result<(), &'static str> {
    let lower = link.get(..8).unwrap_or(link).to_ascii_lowercase();
    let web = lower.starts_with("http://") || lower.starts_with("https://");
    if !web || link.len() > LONGEST_LINK || link.chars().any(|c| c.is_whitespace() || c.is_control()) {
        return Err("This is not a link. It should start with https://");
    }
    Ok(())
}

/// A folder of its own for each download, since yt-dlp may leave pieces when it is stopped.
struct Workplace(PathBuf);

impl Drop for Workplace {
    fn drop(&mut self) {
        // Windows may hold on to a file for a moment after the program that used it has ended
        for _ in 0..50 {
            match fs::remove_dir_all(&self.0) {
                Err(e) if e.kind() != io::ErrorKind::NotFound => std::thread::sleep(Duration::from_millis(5)),
                _ => break,
            }
        }
    }
}

/// The best sound the site offers, not converted, and the title. `report` hears the share that has arrived.
pub async fn fetch(
    link: &str,
    limits: &Limits<'_>,
    cancel: &Cancel,
    mut report: impl FnMut(f64),
) -> Result<(Temp, String), String> {
    // from here on, the account only meets an address written by this server
    let known = limits.account.and_then(|account| Some((account, video_address(link)?)));
    if let Some((account, address)) = &known
        && account.was_refused()
    {
        return match attempt(address, Some(account), limits, cancel, &mut report).await {
            Ok(done) => Ok(done),
            Err(failure) => {
                account.set_refused(false);
                Err(failure.reason)
            }
        };
    }
    match (attempt(link, None, limits, cancel, &mut report).await, known) {
        (Err(Failure { refused: true, .. }), Some((account, address))) => {
            let signed_in = attempt(&address, Some(account), limits, cancel, &mut report).await;
            account.set_refused(signed_in.is_ok());
            signed_in.map_err(|f| f.reason)
        }
        (ended, _) => ended.map_err(|f| f.reason),
    }
}

async fn attempt(
    link: &str,
    account: Option<&Account>,
    limits: &Limits<'_>,
    cancel: &Cancel,
    report: impl FnMut(f64),
) -> Result<(Temp, String), Failure> {
    let file = Temp::new(limits.folder);
    let place = Workplace(file.0.with_extension("d"));
    fs::create_dir(&place.0).map_err(|_| "The server could not store the video. Try again later.")?;
    let mut command = yt_dlp(link, account.is_some(), limits, &place.0);
    let cookies = place.0.join(COOKIES);
    if let Some(account) = account {
        account.write(&cookies).map_err(|_| "The server could not store the video. Try again later.")?;
    }
    let mut child = command.spawn().map_err(|_| "The server is missing yt-dlp")?;
    let most = limits.max_mb << 20;
    let ended = tokio::select! {
        ended = follow(&mut child, most, report) => ended,
        _ = cancel.wait() => Err("Cancelled".into()),
        _ = tokio::time::sleep(TIME_LIMIT) => Err("Downloading this video took too long. Try a shorter one.".into()),
    };
    if ended.is_err() {
        // also waits for the end, because Windows cannot delete a file in use
        let _ = child.kill().await;
    }
    let title = ended?;
    if let Some(account) = account {
        account.renew(&cookies);
    }
    // it ends well without a file when it skips a video
    fs::rename(place.0.join("sound"), &file.0)
        .map_err(|_| format!("This video can't be used. It is live, or bigger than {} MB.", limits.max_mb))?;
    Ok((file, title))
}

/// Linux keeps the files of ended programs in memory, and yt-dlp and Deno are big. Lets go of all files in `folders`.
#[cfg(target_os = "linux")]
pub fn forget_files(folders: &str) {
    use std::os::fd::AsRawFd;
    let mut left: Vec<PathBuf> = folders.split(':').filter(|f| !f.is_empty()).map(PathBuf::from).collect();
    while let Some(folder) = left.pop() {
        for entry in fs::read_dir(folder).into_iter().flatten().flatten() {
            let Ok(kind) = entry.file_type() else { continue };
            if kind.is_dir() {
                left.push(entry.path());
            } else if kind.is_file()
                && let Ok(file) = fs::File::open(entry.path())
            {
                // SAFETY: the file is open, and this is only advice
                unsafe { libc::posix_fadvise(file.as_raw_fd(), 0, 0, libc::POSIX_FADV_DONTNEED) };
            }
        }
    }
}

#[cfg(not(target_os = "linux"))]
pub fn forget_files(_: &str) {}

fn yt_dlp(link: &str, signed_in: bool, limits: &Limits, place: &Path) -> Command {
    let mut command = Command::new(limits.program);
    command
        .args(["--ignore-config", "--no-plugin-dirs", "--no-cache-dir", "--no-playlist", "--playlist-items", "1"])
        // YouTube needs one of these to work out its addresses
        .args(["--js-runtimes", "deno", "--js-runtimes", "node"])
        .args(["-f", "bestaudio/best", "--fixup", "never", "--no-part", "--no-mtime", "--concurrent-fragments", "4"])
        .args(["--max-filesize", &format!("{}M", limits.max_mb), "--socket-timeout", "20"])
        .args(["--no-simulate", "--newline", "--progress", "--print", "before_dl:title %(title)s"])
        .args(["--progress-template", "download:got %(progress.downloaded_bytes)s %(progress.total_bytes,progress.total_bytes_estimate)s"])
        .current_dir(place)
        .env("PYTHONIOENCODING", "utf-8")
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true);
    if signed_in {
        // nothing that only this account can see
        let open = "!is_live & availability!=?private & availability!=?subscriber_only & availability!=?premium_only";
        command.args(["--use-extractors", "youtube", "--match-filters", open, "--cookies", COOKIES]);
    } else {
        // the generic one opens any address, which could be one inside the server's own network
        command.args(["--use-extractors", "default,-generic", "--match-filters", "!is_live"]);
    }
    // after the two dashes, nothing is an option
    command.args(["-o", "sound", "--", link]);
    command
}

/// Reads what yt-dlp says until it ends. Gives the title.
async fn follow(child: &mut Child, most: u64, mut report: impl FnMut(f64)) -> Result<String, Failure> {
    const LOST: &str = "The download stopped. Try again.";
    let (news, errors) = (child.stdout.take().expect("piped"), child.stderr.take().expect("piped"));
    let listen = async {
        let (mut lines, mut title) = (BufReader::new(news).lines(), String::new());
        while let Some(line) = lines.next_line().await.map_err(|_| LOST)? {
            if let Some(name) = line.strip_prefix("title ") {
                title = name.into();
            } else if let Some((got, all)) = progress(&line) {
                if got > most as f64 {
                    return Err(format!("This video is too big. The limit is {} MB.", most >> 20).into());
                }
                if let Some(all) = all {
                    report((got / all).min(1.0));
                }
            }
        }
        Ok::<_, Failure>(title)
    };
    let complaint = async { read_complaint(errors).await.map_err(|_| LOST.into()) };
    let (title, complaint) = tokio::try_join!(listen, complaint)?;
    let status = child.wait().await.map_err(|_| LOST)?;
    if status.success() { Ok(title) } else { Err(explain(&String::from_utf8_lossy(&complaint))) }
}

/// The bytes that have arrived, and how many there will be if the site tells.
fn progress(line: &str) -> Option<(f64, Option<f64>)> {
    let (got, all) = line.strip_prefix("got ")?.split_once(' ')?;
    Some((got.parse().ok()?, all.parse().ok().filter(|all| *all > 0.0)))
}

/// Never the site's own words, which could hold something private.
fn explain(complaint: &str) -> Failure {
    let error = complaint.lines().rfind(|l| l.starts_with("ERROR:")).unwrap_or_default();
    let says = |words: &[&str]| words.iter().any(|w| error.contains(w));
    let refused = says(&["not a bot", "HTTP Error 429"]);
    let reason = if says(&["Unsupported URL", "No suitable extractor"]) {
        "The server can't get videos from this site."
    } else if refused {
        "The site is refusing downloads from this server right now."
    } else if says(&["Private video", "Sign in", "log in", "login", "members-only", "cookies"]) {
        "This video needs an account to watch."
    } else if says(&["DRM"]) {
        "This video is copy protected."
    } else if says(&["Requested format is not available", "No video formats"]) {
        "This link has no sound the server can use."
    } else {
        "This video could not be downloaded. Check that the link opens without signing in."
    };
    Failure { reason: format!("{reason} You can choose a file instead."), refused }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_web_addresses() {
        assert!(check("https://www.youtube.com/watch?v=jNQXAC9IVRw").is_ok());
        assert!(check("HTTP://example.com/ö").is_ok());
        for bad in ["", "ytsearch:cats", "file:///etc/passwd", "--exec=x", "https://a b", "youtube.com/watch", "ööööö"] {
            assert!(check(bad).is_err(), "{bad}");
        }
        assert!(check(&format!("https://{}", "a".repeat(LONGEST_LINK))).is_err());
    }

    #[test]
    fn a_link_is_never_an_option() {
        let limits = Limits { program: "x", folder: Path::new("."), max_mb: 1, account: None };
        for signed_in in [false, true] {
            let command = yt_dlp("https://a/--exec", signed_in, &limits, Path::new("."));
            let args: Vec<_> = command.as_std().get_args().map(|a| a.to_str().unwrap()).collect();
            assert_eq!(args[args.len() - 2..], ["--", "https://a/--exec"]);
            assert_eq!(args.iter().filter(|a| **a == "--").count(), 1);
            assert_eq!(args.contains(&"--cookies"), signed_in);
        }
    }

    #[test]
    fn reads_progress() {
        assert_eq!(progress("got 1024 4096"), Some((1024.0, Some(4096.0))));
        assert_eq!(progress("got 1024 4096.5"), Some((1024.0, Some(4096.5))));
        assert_eq!(progress("got 1024 NA"), Some((1024.0, None)));
        assert_eq!(progress("title got 1 2"), None);
    }

    #[test]
    fn explains_plainly() {
        let bot = "WARNING: x\nERROR: [youtube] a: Sign in to confirm you’re not a bot. Use --cookies\n";
        assert!(explain(bot).refused && !explain("").refused);
        assert!(explain(bot).reason.starts_with("The site is refusing"));
        assert!(explain("ERROR: Unsupported URL: https://example.com").reason.starts_with("The server can't get"));
        assert!(explain("ERROR: [youtube] a: Private video. Sign in").reason.starts_with("This video needs an account"));
        assert!(explain("").reason.starts_with("This video could not"));
    }
}
