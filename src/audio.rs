//! Reads audio out of any file with ffmpeg, kept away from everything but that file.

use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering::Relaxed};
use std::time::Duration;

use tokio::io::{AsyncRead, AsyncReadExt};
use tokio::process::{Child, Command};
use tokio::sync::Notify;

use crate::engine::types::{MAX_SECONDS, SR};

const TIME_LIMIT: Duration = Duration::from_secs(120);

/// Real containers only. Playlists (hls, concat, dash, sdp, imf...) could open other files and addresses.
const FORMATS: &str = "aac,ac3,aiff,amr,amrnb,amrwb,ape,asf,au,avi,caf,dsf,dts,dtshd,dv,eac3,flac,flv,gsm,gxf,\
    iff,loas,matroska,webm,mlp,mov,mp4,mp3,mpc,mpc8,mpeg,mpegts,mxf,nut,ogg,oma,qcp,rm,shn,sox,tak,truehd,tta,\
    voc,w64,wav,wtv,wv,xwma";

/// Tells a conversion to stop, whichever thread it is on.
#[derive(Default)]
pub struct Cancel {
    pub flag: AtomicBool,
    told: Notify,
}

impl Cancel {
    pub fn now(&self) {
        self.flag.store(true, Relaxed);
        self.told.notify_waiters();
    }

    pub fn is_set(&self) -> bool {
        self.flag.load(Relaxed)
    }

    pub async fn wait(&self) {
        let told = self.told.notified();
        if !self.is_set() {
            told.await;
        }
    }
}

/// A file that is deleted when dropped.
pub struct Temp(pub PathBuf);

impl Temp {
    pub fn new(folder: &Path) -> Self {
        static NEXT: AtomicU64 = AtomicU64::new(0);
        Self(folder.join(NEXT.fetch_add(1, Relaxed).to_string()))
    }
}

impl Drop for Temp {
    fn drop(&mut self) {
        // Windows may hold on to a file for a moment after the program that used it has ended
        for _ in 0..50 {
            match fs::remove_file(&self.0) {
                Err(e) if e.kind() != io::ErrorKind::NotFound => std::thread::sleep(Duration::from_millis(5)),
                _ => break,
            }
        }
    }
}

/// Makes the folder, without anything a crash left in it.
pub fn empty_folder(folder: &Path) -> io::Result<()> {
    let _ = fs::remove_dir_all(folder);
    fs::create_dir_all(folder)
}

/// Which seconds of the file to use.
pub struct Part {
    pub start: f64,
    pub seconds: f64,
}

/// The part as mono samples with a peak of 0.9.
pub async fn decode(file: &Path, part: &Part, cancel: &Cancel) -> Result<Vec<f32>, String> {
    let mut command = ffmpeg(file, part);
    command.args(["-ac", "1", "-ar", &SR.to_string(), "-f", "f32le", "-"]).stdout(Stdio::piped());
    let mut samples = Vec::with_capacity((part.seconds * SR as f64) as usize + 1);
    run(command, file, cancel, &mut samples).await?;

    if samples.len() < SR / 20 {
        return Err("There is no audio at that position in the file".into());
    }
    let peak = samples.iter().fold(0f32, |top, v| top.max(v.abs()));
    if peak < 1e-5 {
        return Err("The audio is silent".into());
    }
    samples.iter_mut().for_each(|v| *v = *v / peak * 0.9);
    Ok(samples)
}

/// The part as an AAC file, for the page to play.
///
/// This is a second run because encoding takes longer than decoding, and the conversion need not wait for it.
pub async fn original(file: &Path, folder: &Path, part: &Part, cancel: &Cancel) -> Result<Vec<u8>, String> {
    let out = Temp::new(folder);
    let mut command = ffmpeg(file, part);
    command
        .args(["-af", "aformat=sample_rates=44100|48000:channel_layouts=mono|stereo", "-c:a", "aac", "-b:a", "128k"])
        .args(["-map_metadata", "-1", "-map_chapters", "-1", "-movflags", "+faststart", "-f", "ipod"])
        .arg(&out.0)
        .stdout(Stdio::null());
    run(command, file, cancel, &mut Vec::new()).await?;
    fs::read(&out.0).map_err(|e| e.to_string())
}

fn ffmpeg(file: &Path, part: &Part) -> Command {
    let mut command = Command::new("ffmpeg");
    command
        .args(["-v", "error", "-nostdin", "-y", "-filter_threads", "1", "-threads", "1"])
        .args(["-protocol_whitelist", "file,pipe", "-format_whitelist", FORMATS, "-vn", "-sn", "-dn"])
        .args(["-ss", &part.start.to_string(), "-i"])
        .arg(file)
        .args(["-map", "0:a:0", "-t", &part.seconds.to_string(), "-threads", "1"])
        .stdin(Stdio::null())
        .stderr(Stdio::piped())
        .kill_on_drop(true);
    command
}

async fn run(mut command: Command, file: &Path, cancel: &Cancel, samples: &mut Vec<f32>) -> Result<(), String> {
    let mut child = command.spawn().map_err(|_| "The server is missing ffmpeg")?;
    let ended = tokio::select! {
        ended = finish(&mut child, samples) => ended.map_err(|_| "ffmpeg could not read this file"),
        _ = cancel.wait() => Err("Cancelled"),
        _ = tokio::time::sleep(TIME_LIMIT) => Err("Reading this file took too long. Try a shorter part or another format."),
    };
    match ended {
        Ok(None) => Ok(()),
        Ok(Some(complaint)) => Err(explain(&complaint, file)),
        Err(reason) => {
            // also waits for the end, because Windows cannot delete a file in use
            let _ = child.kill().await;
            Err(reason.into())
        }
    }
}

/// Reads everything ffmpeg says. Gives its complaint if it failed.
async fn finish(child: &mut Child, samples: &mut Vec<f32>) -> io::Result<Option<String>> {
    let (sound, errors) = (child.stdout.take(), child.stderr.take().expect("piped"));
    let (sound, complaint) = tokio::join!(read_samples(sound, samples), read_complaint(errors));
    sound?;
    let complaint = complaint?;
    let status = child.wait().await?;
    Ok((!status.success()).then(|| String::from_utf8_lossy(&complaint).into_owned()))
}

async fn read_samples(stream: Option<impl AsyncRead + Unpin>, samples: &mut Vec<f32>) -> io::Result<()> {
    let Some(mut stream) = stream else { return Ok(()) };
    let most = (MAX_SECONDS * SR as f64) as usize;
    let mut bytes = Vec::with_capacity(256 * 1024);
    while stream.read_buf(&mut bytes).await? > 0 {
        let (whole, _) = bytes.as_chunks();
        let new = whole.iter().map(|&b| f32::from_le_bytes(b));
        samples.extend(new.map(|v| if v.is_finite() { v } else { 0.0 }).take(most - samples.len()));
        let used = whole.len() * 4;
        bytes.drain(..used);
    }
    Ok(())
}

/// Keeps the end of the errors, but reads all of them so that the program never waits.
pub async fn read_complaint(mut stream: impl AsyncRead + Unpin) -> io::Result<Vec<u8>> {
    let mut text = Vec::new();
    while stream.read_buf(&mut text).await? > 0 {
        let extra = text.len().saturating_sub(4096);
        text.drain(..extra);
    }
    Ok(text)
}

fn explain(complaint: &str, file: &Path) -> String {
    if complaint.contains("matches no streams") {
        return "This file has no audio".into();
    }
    // not on the list of formats, or in no format ffmpeg knows
    if complaint.contains("whitelist") || complaint.contains("Error opening input") {
        return "This is not an audio or video file the server can read".into();
    }
    let last = complaint.trim().lines().last().unwrap_or("ffmpeg could not read this file");
    last.replace(&*file.to_string_lossy(), "The file")
}

/// The loudest sample in each of 900 equal parts, 0 to 255.
pub fn wave(samples: &[f32]) -> Vec<u8> {
    let bound = |column: usize| column * samples.len() / 900;
    let top = |part: &[f32]| part.iter().fold(0f32, |top, v| top.max(v.abs()));
    (0..900).map(|c| (top(&samples[bound(c)..bound(c + 1)]) * 255.0).round() as u8).collect()
}
