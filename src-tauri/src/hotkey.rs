//! Global hotkey (toggle or push-to-talk) + a temporary Escape-to-cancel shortcut
//! that only exists while recording.

use std::str::FromStr;

use anyhow::anyhow;
use parking_lot::Mutex;
use tauri::{plugin::TauriPlugin, AppHandle, Manager, Runtime};
use tauri_plugin_global_shortcut::{Code, GlobalShortcutExt, Shortcut, ShortcutState};

use crate::{
    controller::{self, Command},
    settings::RecordMode,
    AppState,
};

static CURRENT: Mutex<Option<Shortcut>> = Mutex::new(None);

fn cancel_shortcut() -> Shortcut {
    Shortcut::new(None, Code::Escape)
}

pub fn plugin<R: Runtime>() -> TauriPlugin<R> {
    tauri_plugin_global_shortcut::Builder::new()
        .with_handler(|app, shortcut, event| {
            let app = app.app_handle();
            handle(app, shortcut, event.state());
        })
        .build()
}

fn handle<R: Runtime>(app: &AppHandle<R>, shortcut: &Shortcut, state: ShortcutState) {
    if *shortcut == cancel_shortcut() {
        if state == ShortcutState::Pressed {
            controller::send(Command::Cancel);
        }
        return;
    }
    let Some(st) = app.try_state::<AppState>() else { return };
    let mode = st.settings.get().mode;
    match (mode, state) {
        (RecordMode::Toggle, ShortcutState::Pressed) => controller::send(Command::Toggle),
        (RecordMode::PushToTalk, ShortcutState::Pressed) => controller::send(Command::Start),
        (RecordMode::PushToTalk, ShortcutState::Released) => controller::send(Command::Stop),
        _ => {}
    }
}

pub fn parse(accel: &str) -> anyhow::Result<Shortcut> {
    Shortcut::from_str(accel).map_err(|e| anyhow!("неверная комбинация «{accel}»: {e}"))
}

/// Registers `accel` as the main hotkey, replacing the previous one. On failure the
/// previous hotkey is restored.
pub fn apply<R: Runtime>(app: &AppHandle<R>, accel: &str) -> anyhow::Result<()> {
    let new = parse(accel)?;
    if new == cancel_shortcut() {
        return Err(anyhow!("Escape зарезервирован для отмены записи"));
    }
    let gs = app.global_shortcut();
    let mut current = CURRENT.lock();
    if *current == Some(new) && gs.is_registered(new) {
        return Ok(());
    }
    if let Some(old) = current.take() {
        let _ = gs.unregister(old);
    }
    match gs.register(new) {
        Ok(()) => {
            tracing::info!("hotkey registered: {accel}");
            *current = Some(new);
            Ok(())
        }
        Err(e) => Err(anyhow!("комбинация «{accel}» занята другой программой ({e})")),
    }
}

/// Temporarily disables the main hotkey (while the user records a new one).
pub fn suspend<R: Runtime>(app: &AppHandle<R>) {
    if let Some(cur) = *CURRENT.lock() {
        let _ = app.global_shortcut().unregister(cur);
    }
}

pub fn resume<R: Runtime>(app: &AppHandle<R>) {
    if let Some(cur) = *CURRENT.lock() {
        let gs = app.global_shortcut();
        if !gs.is_registered(cur) {
            if let Err(e) = gs.register(cur) {
                tracing::warn!("re-register hotkey: {e}");
            }
        }
    }
}

pub fn register_cancel<R: Runtime>(app: &AppHandle<R>) {
    let gs = app.global_shortcut();
    if !gs.is_registered(cancel_shortcut()) {
        if let Err(e) = gs.register(cancel_shortcut()) {
            tracing::debug!("escape not registered: {e}");
        }
    }
}

pub fn unregister_cancel<R: Runtime>(app: &AppHandle<R>) {
    let gs = app.global_shortcut();
    if gs.is_registered(cancel_shortcut()) {
        let _ = gs.unregister(cancel_shortcut());
    }
}
