//! Tauri commands used by the settings / onboarding window.

use serde::Serialize;
use serde_json::Value;
use tauri::{AppHandle, Emitter, Manager, State};
use tauri_plugin_autostart::ManagerExt;

use crate::{
    audio::{self, MicInfo},
    controller::{self, Command, Phase},
    hotkey, permissions,
    settings::{self, Settings},
    transcribe::models::{ModelId, ModelInfo},
    AppState,
};

type CmdResult<T> = Result<T, String>;

fn err(e: impl std::fmt::Display) -> String {
    e.to_string()
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct AppInfo {
    settings: Settings,
    platform: &'static str,
    version: &'static str,
    default_hotkey: &'static str,
    has_api_key: bool,
    phase: Phase,
    downloading: Option<ModelId>,
}

#[tauri::command]
pub fn get_state(state: State<'_, AppState>) -> AppInfo {
    AppInfo {
        settings: state.settings.get(),
        platform: if cfg!(target_os = "macos") { "macos" } else if cfg!(windows) { "windows" } else { "linux" },
        version: env!("CARGO_PKG_VERSION"),
        default_hotkey: settings::default_hotkey(),
        has_api_key: state.api_key().is_some(),
        phase: *state.phase.lock(),
        downloading: state.models.downloading(),
    }
}

/// Applies a partial settings object (only the keys present are changed).
#[tauri::command]
pub fn update_settings(app: AppHandle, state: State<'_, AppState>, patch: Value) -> CmdResult<Settings> {
    let before = state.settings.get();
    let patch_sets_model_auto = patch.get("modelAuto").is_some();
    let mut merged = serde_json::to_value(&before).map_err(err)?;
    if let (Value::Object(dst), Value::Object(src)) = (&mut merged, patch) {
        for (k, v) in src {
            dst.insert(k, v);
        }
    }
    let mut next: Settings = serde_json::from_value(merged).map_err(|e| format!("неверные настройки: {e}"))?;
    if next.model != before.model && !patch_sets_model_auto {
        // An explicit choice: stop following the hardware recommendation.
        next.model_auto = false;
    }

    if next.hotkey != before.hotkey {
        hotkey::apply(&app, &next.hotkey).map_err(err)?;
    }
    if next.autostart != before.autostart {
        apply_autostart(&app, next.autostart);
    }
    state.whisper.set_use_gpu(next.use_gpu);
    if next.model != before.model || next.engine != before.engine || next.use_gpu != before.use_gpu {
        // Free the old model right away instead of waiting for the idle timer.
        state.whisper.unload();
    }
    let saved = state.settings.update(|s| *s = next).map_err(err)?;
    let _ = app.emit("pippo://settings", &saved);
    if saved.model_auto && !before.model_auto {
        crate::apply_recommended_model(&app);
    }
    Ok(saved)
}

pub fn apply_autostart(app: &AppHandle, enabled: bool) {
    // Never register a login item pointing at a dev build in target/debug.
    if cfg!(debug_assertions) {
        tracing::info!("autostart={enabled} (not applied in debug builds)");
        return;
    }
    let al = app.autolaunch();
    let res = if enabled { al.enable() } else { al.disable() };
    if let Err(e) = res {
        tracing::warn!("autostart {enabled}: {e}");
    }
}

#[tauri::command]
pub fn list_microphones() -> Vec<MicInfo> {
    audio::list_microphones()
}

#[tauri::command]
pub fn list_models(state: State<'_, AppState>) -> Vec<ModelInfo> {
    state.models.list()
}

#[tauri::command]
pub async fn download_model(app: AppHandle, id: ModelId) -> CmdResult<()> {
    let state = app.state::<AppState>();
    let emitter = app.clone();
    state
        .models
        .download(id, move |p| {
            let _ = emitter.emit("pippo://download", p);
        })
        .await
        .map_err(|e| format!("{e:#}"))
}

#[tauri::command]
pub fn cancel_download(state: State<'_, AppState>) {
    state.models.cancel();
}

#[tauri::command]
pub fn delete_model(state: State<'_, AppState>, id: ModelId) -> CmdResult<()> {
    if state.settings.get().model == id {
        state.whisper.unload();
    }
    state.models.delete(id).map_err(err)
}

#[tauri::command]
pub fn set_api_key(state: State<'_, AppState>, key: String) -> CmdResult<bool> {
    settings::set_api_key(&key).map_err(err)?;
    state.forget_api_key();
    Ok(state.api_key().is_some())
}

#[tauri::command]
pub fn get_permissions(app: AppHandle, state: State<'_, AppState>) -> permissions::Permissions {
    let p = permissions::check();
    // Key events posted by a process that became trusted after launch are silently
    // dropped by macOS, so restart once the user flips the switch.
    if cfg!(target_os = "macos")
        && !state.ax_at_launch
        && p.accessibility == permissions::Status::Granted
        && *state.phase.lock() == Phase::Idle
    {
        tracing::info!("accessibility granted after launch, restarting");
        std::thread::spawn(move || {
            std::thread::sleep(std::time::Duration::from_millis(400));
            app.restart();
        });
    }
    p
}

#[tauri::command]
pub fn request_permission(kind: String) {
    match kind.as_str() {
        "microphone" => {
            if permissions::check().microphone == permissions::Status::NotDetermined {
                permissions::request_microphone();
            } else {
                permissions::open_settings("microphone");
            }
        }
        _ => {
            permissions::prompt_accessibility();
            permissions::open_settings("accessibility");
        }
    }
}

/// While the user records a new hotkey the current one must not fire.
#[tauri::command]
pub fn hotkey_capture(app: AppHandle, active: bool) {
    if active {
        hotkey::suspend(&app);
    } else {
        hotkey::resume(&app);
    }
}

#[tauri::command]
pub fn toggle_recording() {
    controller::send(Command::Toggle);
}

#[tauri::command]
pub fn open_logs(app: AppHandle) {
    if let Ok(dir) = app.path().app_log_dir() {
        let opener = if cfg!(windows) { "explorer" } else { "open" };
        let _ = std::process::Command::new(opener).arg(dir).spawn();
    }
}

#[tauri::command]
pub fn get_update_status() -> crate::updater::UpdateStatus {
    crate::updater::status()
}

#[tauri::command]
pub async fn check_updates(app: AppHandle) {
    crate::updater::check(&app, true).await;
}

#[tauri::command]
pub async fn install_update(app: AppHandle) -> CmdResult<()> {
    crate::updater::install(&app).await
}

#[tauri::command]
pub fn close_update_window(app: AppHandle) {
    crate::updater::close_window(&app);
}
