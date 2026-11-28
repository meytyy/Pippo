//! Updates from GitHub Releases (`latest.json`, signed with the updater key).
//!
//! A check runs shortly after launch and then every few hours; when a newer
//! version exists a small window offers to install it. «Проверить обновления» in
//! the tray runs the same check on demand.

use std::time::Duration;

use parking_lot::Mutex;
use serde::Serialize;
use tauri::{AppHandle, Emitter, Manager, WebviewUrl, WebviewWindowBuilder};
use tauri_plugin_updater::{Update, UpdaterExt};

const WINDOW_LABEL: &str = "update";
const FIRST_CHECK: Duration = Duration::from_secs(20);
const CHECK_EVERY: Duration = Duration::from_secs(6 * 60 * 60);

#[derive(Debug, Clone, Serialize, Default)]
#[serde(rename_all = "camelCase")]
pub struct UpdateStatus {
    /// "checking" | "available" | "latest" | "downloading" | "installing" | "error"
    pub state: &'static str,
    pub current: &'static str,
    pub version: Option<String>,
    pub notes: Option<String>,
    pub downloaded: u64,
    pub total: Option<u64>,
    pub error: Option<String>,
}

#[derive(Default)]
struct Inner {
    status: UpdateStatus,
    pending: Option<Update>,
    /// Version the user already saw (and postponed) in an automatic check.
    shown: Option<String>,
}

static INNER: Mutex<Option<Inner>> = Mutex::new(None);

fn with<R>(f: impl FnOnce(&mut Inner) -> R) -> R {
    let mut guard = INNER.lock();
    f(guard.get_or_insert_with(|| Inner {
        status: UpdateStatus {
            state: "latest",
            current: env!("CARGO_PKG_VERSION"),
            ..Default::default()
        },
        ..Default::default()
    }))
}

fn set_status(app: &AppHandle, f: impl FnOnce(&mut UpdateStatus)) {
    let status = with(|i| {
        f(&mut i.status);
        i.status.clone()
    });
    let _ = app.emit("pippo://update", status);
}

pub fn status() -> UpdateStatus {
    with(|i| i.status.clone())
}

/// Periodic background checks (release builds only: a dev build would always
/// look outdated or point at unrelated releases).
pub fn spawn_checker(app: &AppHandle) {
    if cfg!(debug_assertions) {
        return;
    }
    let app = app.clone();
    tauri::async_runtime::spawn(async move {
        tokio::time::sleep(FIRST_CHECK).await;
        loop {
            check(&app, false).await;
            tokio::time::sleep(CHECK_EVERY).await;
        }
    });
}

/// Checks for an update. `manual` opens the window even when there is nothing
/// new (so the user gets an answer); automatic checks stay silent then.
pub async fn check(app: &AppHandle, manual: bool) {
    if matches!(status().state, "downloading" | "installing") {
        if manual {
            open_window(app);
        }
        return;
    }
    if manual {
        set_status(app, |s| {
            s.state = "checking";
            s.error = None;
        });
        open_window(app);
    }
    let result = match app.updater() {
        Ok(updater) => updater.check().await,
        Err(e) => Err(e),
    };
    match result {
        Ok(Some(update)) => {
            let version = update.version.clone();
            tracing::info!("update available: {} → {version}", update.current_version);
            let already_shown = with(|i| i.shown.as_deref() == Some(version.as_str()));
            set_status(app, |s| {
                s.state = "available";
                s.version = Some(version.clone());
                s.notes = update.body.clone().filter(|b| !b.trim().is_empty());
                s.error = None;
            });
            with(|i| {
                i.pending = Some(update);
                i.shown = Some(version);
            });
            // Automatic checks pop the window once per version; «Позже» is respected
            // until the next launch.
            if manual || !already_shown {
                open_window(app);
            }
        }
        Ok(None) => {
            tracing::info!("no update available");
            with(|i| i.pending = None);
            set_status(app, |s| {
                s.state = "latest";
                s.version = None;
                s.notes = None;
            });
        }
        Err(e) => {
            tracing::warn!("update check failed: {e}");
            if manual {
                set_status(app, |s| {
                    s.state = "error";
                    s.error = Some(friendly_error(&e.to_string()));
                });
            } else {
                // A silent background failure must not leave a stale "checking".
                set_status(app, |s| s.state = if s.version.is_some() { "available" } else { "latest" });
            }
        }
    }
}

fn friendly_error(e: &str) -> String {
    let l = e.to_lowercase();
    if l.contains("signature") {
        "подпись обновления не совпадает — установка отменена".into()
    } else if l.contains("network") || l.contains("connect") || l.contains("dns") || l.contains("timed out") {
        "нет соединения с сервером обновлений".into()
    } else if l.contains("404") || l.contains("not found") {
        "опубликованных версий пока нет".into()
    } else {
        format!("не удалось проверить обновления: {e}")
    }
}

/// Downloads, verifies and installs the pending update, then restarts.
pub async fn install(app: &AppHandle) -> Result<(), String> {
    let Some(update) = with(|i| i.pending.take()) else {
        return Err("нет доступного обновления".into());
    };
    set_status(app, |s| {
        s.state = "downloading";
        s.downloaded = 0;
        s.total = None;
        s.error = None;
    });
    let progress_app = app.clone();
    let done_app = app.clone();
    let mut downloaded: u64 = 0;
    let mut last_emit = std::time::Instant::now();
    let result = update
        .download_and_install(
            move |chunk, total| {
                downloaded += chunk as u64;
                if last_emit.elapsed() >= Duration::from_millis(100) {
                    last_emit = std::time::Instant::now();
                    set_status(&progress_app, |s| {
                        s.downloaded = downloaded;
                        s.total = total;
                    });
                }
            },
            move || set_status(&done_app, |s| s.state = "installing"),
        )
        .await;
    match result {
        Ok(()) => {
            tracing::info!("update installed, restarting");
            // Windows: the installer already closed the app. macOS: relaunch the new bundle.
            app.restart();
        }
        Err(e) => {
            tracing::warn!("update install failed: {e}");
            let msg = friendly_error(&e.to_string());
            set_status(app, |s| {
                s.state = "error";
                s.error = Some(msg.clone());
            });
            Err(msg)
        }
    }
}

pub fn close_window(app: &AppHandle) {
    if let Some(w) = app.get_webview_window(WINDOW_LABEL) {
        let _ = w.close();
    }
}

fn open_window(app: &AppHandle) {
    let app = app.clone();
    let handle = app.clone();
    let _ = handle.run_on_main_thread(move || {
        if let Some(w) = app.get_webview_window(WINDOW_LABEL) {
            let _ = w.unminimize();
            let _ = w.show();
            let _ = w.set_focus();
            return;
        }
        let built = WebviewWindowBuilder::new(&app, WINDOW_LABEL, WebviewUrl::App("update.html".into()))
            .title("Обновление Pippo")
            .inner_size(420.0, 330.0)
            .resizable(false)
            .maximizable(false)
            .minimizable(false)
            .center()
            .always_on_top(true)
            .visible(false) // shown by the page once styled
            .background_color(tauri::window::Color(0, 0, 0, 255))
            .theme(Some(tauri::Theme::Dark));
        #[cfg(target_os = "macos")]
        let built = built
            .title_bar_style(tauri::TitleBarStyle::Overlay)
            .hidden_title(true);
        match built.build() {
            Ok(w) => {
                let _ = w.set_focus();
            }
            Err(e) => tracing::error!("update window: {e}"),
        }
    });
}
