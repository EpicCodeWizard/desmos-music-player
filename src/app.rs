//! Settings and what all connections share.

use std::net::SocketAddr;
use std::path::PathBuf;
use std::str::FromStr;
use std::sync::Arc;
use std::thread::available_parallelism;
use std::time::Duration;

use tokio::net::TcpListener;
use tokio::sync::{Semaphore, watch};

use crate::account::Account;
use crate::limits::{Queue, Visitors};
use crate::{audio, http};

const MAX_CONNECTIONS: u32 = 1000;
/// Videos fetched at the same time.
pub const DOWNLOADS: usize = 2;

pub struct Config {
    pub port: u16,
    pub max_upload_mb: u64,
    pub jobs: usize,
    pub threads: usize,
    pub max_queue: usize,
    pub active_per_ip: u32,
    pub conversions_per_hour: usize,
    pub saves_per_hour: usize,
    /// Believe the address headers. Anyone can forge them unless a proxy sets them.
    pub trust_proxy: bool,
    pub desmos: String,
    pub yt_dlp: String,
    /// The text of a cookies.txt file.
    pub youtube_cookies: String,
    /// Folders, separated by colons, whose files need not stay in memory after a download.
    pub forget: String,
}

fn env<T: FromStr>(name: &str, default: T) -> T {
    std::env::var(name).ok().and_then(|v| v.parse().ok()).unwrap_or(default)
}

/// Takes the cookies out of reach of the programs this one starts, which read files and pages from strangers.
///
/// # Safety
/// No other thread may be running.
pub unsafe fn hide_secrets() {
    // SAFETY: up to the caller
    unsafe { std::env::remove_var("YOUTUBE_COOKIES") };
    // the system keeps a copy of the first environment, readable by programs of the same user unless this is off
    #[cfg(target_os = "linux")]
    // SAFETY: only changes a flag of this process
    unsafe {
        libc::prctl(libc::PR_SET_DUMPABLE, 0, 0, 0, 0);
    }
}

impl Config {
    pub fn from_env() -> Self {
        let cores = available_parallelism().map_or(1, |n| n.get());
        Self {
            port: env("PORT", 5002),
            max_upload_mb: env("MAX_UPLOAD_MB", 500),
            jobs: env("JOBS", 1).max(1),
            threads: env("THREADS", cores).max(1),
            max_queue: env("MAX_QUEUE", 20),
            active_per_ip: env("MAX_ACTIVE_PER_IP", 2),
            conversions_per_hour: env("MAX_CONVERSIONS_PER_HOUR", 30),
            saves_per_hour: env("MAX_SAVES_PER_HOUR", 30),
            trust_proxy: env("TRUST_PROXY", std::env::var_os("RAILWAY_ENVIRONMENT_ID").is_some() as u8) == 1,
            desmos: env("DESMOS_URL", "https://www.desmos.com".to_string()),
            yt_dlp: env("YT_DLP", "yt-dlp".to_string()),
            youtube_cookies: env("YOUTUBE_COOKIES", String::new()),
            forget: env("FORGET_FILES", String::new()),
        }
    }
}

pub struct App {
    pub config: Config,
    pub queue: Arc<Queue>,
    pub visitors: Arc<Visitors>,
    /// Simulated sounds and saves being made.
    pub small_jobs: Semaphore,
    pub downloads: Semaphore,
    pub account: Option<Account>,
    pub temp: PathBuf,
    pub stopping: watch::Receiver<bool>,
}

/// Serves until `stop` finishes, then gives open connections a few seconds to clean up.
pub async fn run(mut config: Config, stop: impl Future<Output = ()>) -> std::io::Result<()> {
    let listener = TcpListener::bind(SocketAddr::from(([0, 0, 0, 0], config.port))).await?;
    // named after the port, which only one server can have, so whatever is left in it is abandoned
    let temp = std::env::temp_dir().join(format!("desmos-music-player-{}", config.port));
    audio::empty_folder(&temp)?;
    let (stop_all, stopping) = watch::channel(false);
    println!("Listening on port {}", config.port);
    let app = Arc::new(App {
        queue: Queue::new(config.jobs),
        visitors: Arc::default(),
        small_jobs: Semaphore::new(2),
        downloads: Semaphore::new(DOWNLOADS),
        account: Account::new(&std::mem::take(&mut config.youtube_cookies)),
        temp,
        stopping,
        config,
    });

    let places = Arc::new(Semaphore::new(MAX_CONNECTIONS as usize));
    let accept = async {
        loop {
            let place = places.clone().acquire_owned().await.expect("never closed");
            match listener.accept().await {
                Ok((stream, peer)) => {
                    let app = app.clone();
                    tokio::spawn(async move {
                        http::serve(stream, peer.ip(), app).await;
                        drop(place);
                    });
                }
                // out of file handles, most likely: wait for some to close
                Err(_) => tokio::time::sleep(Duration::from_millis(100)).await,
            }
        }
    };
    tokio::select! { _ = accept => {}, _ = stop => {} }
    drop(listener);
    let _ = stop_all.send(true);
    let _ = tokio::time::timeout(Duration::from_secs(8), places.acquire_many(MAX_CONNECTIONS)).await;
    let _ = std::fs::remove_dir_all(&app.temp);
    Ok(())
}
