#[global_allocator]
static ALLOCATOR: mimalloc::MiMalloc = mimalloc::MiMalloc;

fn main() -> std::io::Result<()> {
    // SAFETY: nothing else runs yet
    unsafe { libmimalloc_sys::mi_option_set(libmimalloc_sys::mi_option_purge_delay, 0) };
    let config = player::app::Config::from_env();
    // SAFETY: nothing else runs yet
    unsafe { player::app::hide_secrets() };
    // one thread is plenty for the network: conversions run on their own
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .thread_keep_alive(std::time::Duration::from_secs(1))
        .build()?
        .block_on(player::app::run(config, stop_signal()))
}

#[cfg(unix)]
async fn stop_signal() {
    use tokio::signal::unix::{SignalKind, signal};
    let mut terminate = signal(SignalKind::terminate()).expect("signals work");
    tokio::select! {
        _ = terminate.recv() => {}
        _ = tokio::signal::ctrl_c() => {}
    }
}

#[cfg(not(unix))]
async fn stop_signal() {
    let _ = tokio::signal::ctrl_c().await;
}
