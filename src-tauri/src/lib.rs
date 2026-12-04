//! Pippo — voice input into any text field.

pub mod audio;
pub mod commands;
pub mod controller;
pub mod diag;
pub mod hotkey;
pub mod logging;
pub mod overlay;
pub mod paste;
pub mod permissions;
pub mod settings;
pub mod sounds;
pub mod transcribe;
pub mod tray;
pub mod updater;

use std::sync::Arc;

use parking_lot::Mutex;
use tauri::{AppHandle, Emitter, Manager, WebviewUrl, WebviewWindowBuilder};

use crate::{
    audio::Recorder,
    controller::Phase,
    paste::FocusTarget,
    settings::SettingsStore,
    transcribe::{
        local::LocalWhisper,
        worker::WhisperWorker,
        models::{ModelId, ModelManager},
    },
};

/// `None` while running, then the detected language (if any).
pub type ProbeResult = Option<Option<&'static str>>;

pub struct AppState {
    pub settings: SettingsStore,
    pub recorder: Recorder,
    /// whisper.cpp runs in a worker process that exits when the model is unloaded.
    pub whisper: Arc<WhisperWorker>,
    pub models: ModelManager,
    pub phase: Mutex<Phase>,
    pub focus: Mutex<Option<FocusTarget>>,
    /// Keychain reads can be slow / prompt on macOS, so cache the key.
    api_key: Mutex<Option<Option<String>>>,
    /// Recording counter, so a late language probe never leaks into the next take.
    session: std::sync::atomic::AtomicU64,
    /// Language probe of the current recording: (session, result). `None` result =
    /// the probe is still running.
    pub probed_language: Mutex<Option<(u64, ProbeResult)>>,
    /// Accessibility trust when the process started. macOS drops synthetic key
    /// events from a process that was granted the permission after launch.
    pub ax_at_launch: bool,
}

impl AppState {
    pub fn api_key(&self) -> Option<String> {
        let mut cache = self.api_key.lock();
        cache.get_or_insert_with(settings::api_key).clone()
    }

    pub fn forget_api_key(&self) {
        *self.api_key.lock() = None;
    }

    pub fn next_session(&self) -> u64 {
        *self.probed_language.lock() = None;
        self.session.fetch_add(1, std::sync::atomic::Ordering::SeqCst) + 1
    }

    pub fn session(&self) -> u64 {
        self.session.load(std::sync::atomic::Ordering::SeqCst)
    }
}

/// Logs hardware / threads / model (so a log from a slow machine says why), then
/// applies the recommended model. Off the main thread; nothing here initialises
/// ggml or a GPU driver.
fn startup_report_and_auto_model(app: &AppHandle) {
    let app = app.clone();
    std::thread::spawn(move || {
        let state = app.state::<AppState>();
        let s = state.settings.get();
        let hw = diag::Hardware::detect();
        hw.log(LocalWhisper::threads());
        let rec = ModelId::recommended();
        tracing::info!(
            "engine {:?}, model {:?} ({}, {}), auto {}, recommended {:?}, gpu setting {}",
            s.engine,
            s.model,
            state.models.path(s.model).file_name().and_then(|n| n.to_str()).unwrap_or("?"),
            if state.models.is_downloaded(s.model) { "downloaded" } else { "not downloaded" },
            s.model_auto,
            rec,
            s.use_gpu
        );
        tracing::info!("memory at startup: {:.0} MB", diag::mb(diag::memory().current));
        apply_recommended_model(&app);
        warm_up_after_update(&app);
    });
}

/// The first model load of a new build compiles the GPU shaders (Metal: ~8 s),
/// which would land on the first dictation after an update. So once per version,
/// a minute after launch, load the model in the worker and let it exit: the
/// compiled shaders stay in the system cache, the memory goes back right away.
fn warm_up_after_update(app: &AppHandle) {
    let state = app.state::<AppState>();
    let s = state.settings.get();
    let version = env!("CARGO_PKG_VERSION");
    if s.warmed_version == version
        || s.engine != settings::EngineKind::Local
        || !s.onboarding_done
        || !state.models.is_downloaded(s.model)
    {
        return;
    }
    let app = app.clone();
    tauri::async_runtime::spawn(async move {
        tokio::time::sleep(std::time::Duration::from_secs(60)).await;
        let state = app.state::<AppState>();
        if *state.phase.lock() != Phase::Idle || state.whisper.is_loaded() {
            return; // the user is dictating: that load does the job
        }
        let path = state.models.path(state.settings.get().model);
        let whisper = state.whisper.clone();
        let started = std::time::Instant::now();
        let res = tauri::async_runtime::spawn_blocking(move || whisper.ensure_loaded(&path)).await;
        if *state.phase.lock() == Phase::Idle {
            state.whisper.unload();
        }
        match res {
            Ok(Ok(())) => {
                tracing::info!("post-update warm-up (shader compile) in {:?}", started.elapsed());
                let _ = state.settings.update(|s| s.warmed_version = version.to_string());
            }
            Ok(Err(e)) => tracing::warn!("post-update warm-up: {e:#}"),
            Err(e) => tracing::warn!("post-update warm-up: {e}"),
        }
    });
}

/// If the model follows the recommendation, switches to the best model for this
/// hardware (downloading it in the background first if needed). Also replaces a
/// legacy unquantised download of the current model with the quantised file.
pub fn apply_recommended_model(app: &AppHandle) {
    let app = app.clone();
    std::thread::spawn(move || {
        let state = app.state::<AppState>();
        let s = state.settings.get();
        let rec = ModelId::recommended();
        // Before onboarding the user downloads the model there.
        if s.engine != settings::EngineKind::Local || !s.onboarding_done {
            return;
        }
        let switch_to = (s.model_auto && rec != s.model).then_some(rec);
        if let Some(id) = switch_to.filter(|id| state.models.is_downloaded(*id)) {
            select_model(&app, id);
        }
        let current = state.settings.get().model;
        let mut fetch = Vec::new();
        if let Some(id) = switch_to.filter(|id| !state.models.is_downloaded(*id)) {
            fetch.push(id);
        }
        if state.models.needs_upgrade(current) {
            fetch.push(current);
        }
        if fetch.is_empty() {
            return;
        }
        tauri::async_runtime::spawn(async move {
            for id in fetch {
                let state = app.state::<AppState>();
                let emitter = app.clone();
                tracing::info!("background download of {id:?}");
                let res = state
                    .models
                    .download(id, move |p| {
                        let _ = emitter.emit("pippo://download", p);
                    })
                    .await;
                match res {
                    Ok(()) => {
                        state.models.remove_legacy(id);
                        let s = state.settings.get();
                        if s.model_auto && s.model != id && ModelId::recommended() == id {
                            select_model(&app, id);
                        } else if s.model == id {
                            // Same model, new file: load it next time.
                            state.whisper.unload();
                        }
                    }
                    Err(e) => tracing::warn!("background download of {id:?}: {e:#}"),
                }
            }
        });
    });
}

/// Switches the active model (keeping `model_auto`) and tells the UI.
fn select_model(app: &AppHandle, id: ModelId) {
    let state = app.state::<AppState>();
    if *state.phase.lock() != Phase::Idle {
        // Never swap the model under a running dictation; next launch will do it.
        return;
    }
    match state.settings.update(|s| s.model = id) {
        Ok(saved) => {
            tracing::info!("model switched to {id:?} (recommended for this hardware)");
            state.whisper.unload();
            let _ = app.emit("pippo://settings", &saved);
        }
        Err(e) => tracing::warn!("switch model: {e:#}"),
    }
}

const SETTINGS_LABEL: &str = "settings";

/// Opens (or focuses) the settings window. It is created on demand and destroyed
/// on close, so it costs no memory while Pippo sits in the tray.
pub fn open_settings(app: &AppHandle) {
    let app = app.clone();
    let handle = app.clone();
    let _ = handle.run_on_main_thread(move || {
        if let Some(w) = app.get_webview_window(SETTINGS_LABEL) {
            let _ = w.unminimize();
            let _ = w.show();
            let _ = w.set_focus();
            return;
        }
        let built = WebviewWindowBuilder::new(&app, SETTINGS_LABEL, WebviewUrl::App("settings.html".into()))
            .title("Pippo")
            .inner_size(560.0, 720.0)
            .min_inner_size(480.0, 560.0)
            .resizable(true)
            .center()
            .visible(false) // shown by the page once styled, avoids a white flash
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
            Err(e) => tracing::error!("settings window: {e}"),
        }
    });
}

pub fn run() {
    tauri::Builder::default()
        .plugin(tauri_plugin_single_instance::init(|app, _args, _cwd| {
            open_settings(app);
        }))
        .plugin(tauri_plugin_autostart::init(
            tauri_plugin_autostart::MacosLauncher::LaunchAgent,
            Some(vec!["--autostart"]),
        ))
        .plugin(hotkey::plugin())
        .plugin(tauri_plugin_updater::Builder::new().build())
        .invoke_handler(tauri::generate_handler![
            commands::get_state,
            commands::update_settings,
            commands::list_microphones,
            commands::list_models,
            commands::download_model,
            commands::cancel_download,
            commands::delete_model,
            commands::set_api_key,
            commands::get_permissions,
            commands::request_permission,
            commands::hotkey_capture,
            commands::toggle_recording,
            commands::open_logs,
            commands::get_update_status,
            commands::check_updates,
            commands::install_update,
            commands::close_update_window,
        ])
        .setup(|app| {
            let handle = app.handle().clone();
            let paths = app.path().clone();
            if let Ok(dir) = paths.app_log_dir() {
                logging::init(&dir);
            }
            tracing::info!("Pippo {} starting", env!("CARGO_PKG_VERSION"));

            #[cfg(target_os = "macos")]
            app.set_activation_policy(tauri::ActivationPolicy::Accessory);

            let config_dir = paths.app_config_dir()?;
            let data_dir = paths.app_data_dir()?;
            let store = SettingsStore::load(&config_dir);
            let first_run = !config_dir.join("settings.json").exists();
            let s = store.get();

            app.manage(AppState {
                settings: store,
                recorder: Recorder::default(),
                whisper: {
                    let w = WhisperWorker::default();
                    w.set_use_gpu(s.use_gpu);
                    Arc::new(w)
                },
                models: ModelManager::new(data_dir.join("models")),
                phase: Mutex::new(Phase::Idle),
                focus: Mutex::new(None),
                api_key: Mutex::new(None),
                session: Default::default(),
                probed_language: Mutex::new(None),
                ax_at_launch: permissions::check().accessibility == permissions::Status::Granted,
            });

            if first_run {
                // Persist defaults (incl. the recommended model) and enable autostart.
                let st = app.state::<AppState>();
                if let Err(e) = st.settings.update(|_| {}) {
                    tracing::warn!("save defaults: {e:#}");
                }
                commands::apply_autostart(&handle, s.autostart);
            }

            if let Err(e) = overlay::create(&handle) {
                tracing::error!("overlay: {e:#}");
            }
            if let Err(e) = tray::create(&handle) {
                tracing::error!("tray: {e:#}");
            }
            controller::spawn(handle.clone());
            startup_report_and_auto_model(&handle);
            updater::spawn_checker(&handle);
            if let Err(e) = hotkey::apply(&handle, &s.hotkey) {
                tracing::warn!("hotkey: {e:#}");
            }

            let launched_by_autostart = std::env::args().any(|a| a == "--autostart");
            if !s.onboarding_done || !launched_by_autostart && first_run {
                open_settings(&handle);
            }
            Ok(())
        })
        .build(tauri::generate_context!())
        .unwrap_or_else(|e| {
            eprintln!("failed to start Pippo: {e}");
            std::process::exit(1);
        })
        .run(|_app, event| {
            // Keep running in the tray when the settings window is closed.
            if let tauri::RunEvent::ExitRequested { api, code, .. } = event {
                if code.is_none() {
                    api.prevent_exit();
                }
            }
        });
}
