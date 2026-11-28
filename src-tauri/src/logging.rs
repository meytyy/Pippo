//! `tracing` → daily-rotated log files in the app log dir (+ stderr in debug).

use std::{path::Path, sync::OnceLock};

use tracing_appender::{non_blocking::WorkerGuard, rolling};
use tracing_subscriber::{fmt, layer::SubscriberExt, util::SubscriberInitExt, EnvFilter};

static GUARD: OnceLock<WorkerGuard> = OnceLock::new();

pub fn init(log_dir: &Path) {
    let _ = std::fs::create_dir_all(log_dir);
    let appender = rolling::Builder::new()
        .rotation(rolling::Rotation::DAILY)
        .filename_prefix("pippo")
        .filename_suffix("log")
        .max_log_files(7)
        .build(log_dir);

    let filter = EnvFilter::try_from_env("PIPPO_LOG").unwrap_or_else(|_| {
        EnvFilter::new("info,whisper_rs=warn,whisper_rs::whisper_logging_hook=warn,ggml=warn")
    });

    let file_layer = appender.ok().map(|appender| {
        let (writer, guard) = tracing_appender::non_blocking(appender);
        let _ = GUARD.set(guard);
        fmt::layer().with_writer(writer).with_ansi(false).with_target(false)
    });
    let stderr_layer = cfg!(debug_assertions).then(|| fmt::layer().with_writer(std::io::stderr).with_target(false));

    let _ = tracing_subscriber::registry()
        .with(filter)
        .with(file_layer)
        .with(stderr_layer)
        .try_init();

    // Route whisper.cpp / ggml logs into tracing instead of stderr.
    whisper_rs::install_logging_hooks();

    std::panic::set_hook(Box::new(|info| {
        tracing::error!("panic: {info}");
    }));
}
