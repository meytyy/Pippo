//! The recording overlay: a transparent, click-through, *non-activating* window
//! at the bottom centre of the screen. It must never take keyboard focus, or the
//! text would be pasted into the wrong place.

#[cfg(target_os = "macos")]
mod macos;
#[cfg(windows)]
mod windows;

use std::{
    sync::atomic::{AtomicU64, Ordering},
    time::Duration,
};

use anyhow::Context;
use serde::Serialize;
use tauri::{AppHandle, Emitter, Manager, PhysicalPosition, PhysicalSize, WebviewUrl, WebviewWindowBuilder};

pub const LABEL: &str = "overlay";

/// Window is bigger than the 280×64 pill to leave room for the neon glow.
const WIDTH: f64 = 440.0;
const HEIGHT: f64 = 180.0;
/// Distance from the bottom of the usable screen area to the bottom of the pill.
const BOTTOM_MARGIN: f64 = 80.0;
/// Distance from the pill's bottom edge to the window's bottom edge (see overlay.css).
const PILL_BOTTOM_INSET: f64 = 58.0;
/// Must match the exit animation in overlay.ts.
const EXIT_ANIMATION: Duration = Duration::from_millis(340);

static SHOW_GENERATION: AtomicU64 = AtomicU64::new(0);

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Phase {
    Recording,
    Transcribing,
    Done,
    Error,
    Hidden,
}

#[derive(Debug, Clone, Serialize)]
pub struct OverlayEvent {
    pub phase: Phase,
    pub message: Option<String>,
}

pub fn create(app: &AppHandle) -> anyhow::Result<()> {
    let window = WebviewWindowBuilder::new(app, LABEL, WebviewUrl::App("overlay.html".into()))
        .title("Pippo")
        .inner_size(WIDTH, HEIGHT)
        .decorations(false)
        .transparent(true)
        .shadow(false)
        .resizable(false)
        .always_on_top(true)
        .skip_taskbar(true)
        .visible_on_all_workspaces(true)
        .focused(false)
        .focusable(false)
        .visible(false)
        .build()
        .context("create overlay window")?;
    window
        .set_ignore_cursor_events(true)
        .context("overlay click-through")?;

    #[cfg(target_os = "macos")]
    macos::make_panel(&window)?;
    #[cfg(windows)]
    windows::make_tool_window(&window)?;
    Ok(())
}

/// Moves the overlay to the bottom centre of the monitor under the mouse cursor.
fn position(app: &AppHandle, window: &tauri::WebviewWindow) -> anyhow::Result<()> {
    let monitor = app
        .cursor_position()
        .ok()
        .and_then(|p| app.monitor_from_point(p.x, p.y).ok().flatten())
        .or_else(|| app.primary_monitor().ok().flatten())
        .context("no monitor")?;
    let scale = monitor.scale_factor();
    let area = monitor.work_area();
    let w = (WIDTH * scale).round() as i32;
    let h = (HEIGHT * scale).round() as i32;
    let x = area.position.x + (area.size.width as i32 - w) / 2;
    let pill_bottom = area.position.y + area.size.height as i32 - (BOTTOM_MARGIN * scale) as i32;
    let y = pill_bottom + (PILL_BOTTOM_INSET * scale) as i32 - h;
    window.set_size(PhysicalSize::new(w as u32, h as u32))?;
    window.set_position(PhysicalPosition::new(x, y))?;
    Ok(())
}

fn emit(app: &AppHandle, phase: Phase, message: Option<String>) {
    if let Err(e) = app.emit_to(LABEL, "overlay://state", OverlayEvent { phase, message }) {
        tracing::warn!("overlay emit: {e}");
    }
}

/// Shows the overlay without activating Pippo and switches it to `phase`.
pub fn show(app: &AppHandle, phase: Phase) {
    SHOW_GENERATION.fetch_add(1, Ordering::SeqCst);
    let Some(window) = app.get_webview_window(LABEL) else {
        tracing::error!("overlay window missing");
        return;
    };
    if let Err(e) = position(app, &window) {
        tracing::warn!("overlay position: {e:#}");
    }
    emit(app, phase, None);
    #[cfg(target_os = "macos")]
    macos::show(&window);
    #[cfg(windows)]
    windows::show(&window);
}

pub fn set_phase(app: &AppHandle, phase: Phase, message: Option<String>) {
    emit(app, phase, message);
}

/// Plays the exit animation, then hides the window (unless it was re-shown meanwhile).
pub fn hide_after(app: &AppHandle, delay: Duration) {
    let generation = SHOW_GENERATION.load(Ordering::SeqCst);
    let app = app.clone();
    tauri::async_runtime::spawn(async move {
        tokio::time::sleep(delay).await;
        if SHOW_GENERATION.load(Ordering::SeqCst) != generation {
            return;
        }
        emit(&app, Phase::Hidden, None);
        tokio::time::sleep(EXIT_ANIMATION).await;
        if SHOW_GENERATION.load(Ordering::SeqCst) != generation {
            return;
        }
        if let Some(window) = app.get_webview_window(LABEL) {
            #[cfg(target_os = "macos")]
            macos::hide(&window);
            #[cfg(windows)]
            windows::hide(&window);
            #[cfg(not(any(target_os = "macos", windows)))]
            let _ = window.hide();
        }
    });
}

/// Forwards the live microphone level (0..1) to the overlay.
pub fn send_level(app: &AppHandle, level: f32) {
    let _ = app.emit_to(LABEL, "overlay://level", level);
}
