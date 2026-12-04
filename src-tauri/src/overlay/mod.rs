//! The recording overlay: a transparent, click-through, *non-activating* window
//! at the bottom centre of the screen. It must never take keyboard focus, or the
//! text would be pasted into the wrong place.
//!
//! Native, no WebView: the animation ([`scene`]) is rendered on the CPU by one
//! thread, ~60 fps while visible and fully asleep while hidden, into a plain
//! window: an NSPanel layer on macOS, a layered `WS_EX_NOACTIVATE` window on
//! Windows.

#[cfg(target_os = "macos")]
mod macos;
mod scene;
mod text;
#[cfg(windows)]
mod windows;

use std::{
    collections::VecDeque,
    sync::{
        atomic::{AtomicU32, AtomicU64, Ordering},
        Arc, OnceLock,
    },
    time::{Duration, Instant},
};

use parking_lot::Mutex;
use serde::Serialize;
use tauri::AppHandle;

pub use scene::{HEIGHT, WIDTH};

/// Distance from the bottom of the usable screen area to the bottom of the pill.
pub const BOTTOM_MARGIN: f64 = 80.0;
/// Distance from the pill's bottom edge to the window's bottom edge.
pub const PILL_BOTTOM_INSET: f64 = 58.0;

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

enum Cmd {
    Show(Phase),
    Phase(Phase, Option<String>),
    Hide,
}

/// A platform window the render thread draws into.
trait Surface {
    /// Positions the window at the bottom centre of the monitor under the mouse
    /// cursor; returns that monitor's scale factor.
    fn place(&mut self) -> f32;
    fn show(&mut self);
    /// Puts a premultiplied RGBA frame of WIDTH×HEIGHT × `scale` on screen.
    fn present(&mut self, frame: &tiny_skia::Pixmap, scale: f32);
    fn hide(&mut self);
    /// Sleeps until [`Shared::wake`] (or forever); pumps window messages meanwhile.
    fn wait(&mut self);
    /// Waits for the next frame (vsync where available).
    fn pace(&mut self, frame_started: Instant);
}

struct Shared {
    cmds: Mutex<VecDeque<Cmd>>,
    waker: OnceLock<Box<dyn Fn() + Send + Sync>>,
    /// Latest mic level (f32 bits) and when it arrived (µs since `epoch`).
    level: AtomicU32,
    level_at: AtomicU64,
    epoch: Instant,
}

impl Shared {
    fn send(&self, cmd: Cmd) {
        self.cmds.lock().push_back(cmd);
        if let Some(wake) = self.waker.get() {
            wake();
        }
    }
}

static SHARED: OnceLock<Arc<Shared>> = OnceLock::new();

/// Creates the overlay window and its render thread. Call on the main thread.
pub fn create(app: &AppHandle) -> anyhow::Result<()> {
    let shared = Arc::new(Shared {
        cmds: Mutex::new(VecDeque::new()),
        waker: OnceLock::new(),
        level: AtomicU32::new(0),
        level_at: AtomicU64::new(0),
        epoch: Instant::now(),
    });
    let _ = SHARED.set(shared.clone());

    #[cfg(target_os = "macos")]
    {
        let surface = macos::Panel::create(app)?;
        let thread = std::thread::Builder::new()
            .name("overlay".into())
            .spawn(move || run(surface, shared))?;
        let t = thread.thread().clone();
        if let Some(s) = SHARED.get() {
            let _ = s.waker.set(Box::new(move || t.unpark()));
            // A command sent before the waker existed must not be missed.
            (s.waker.get().expect("waker"))();
        }
    }
    #[cfg(windows)]
    {
        let _ = app;
        std::thread::Builder::new().name("overlay".into()).spawn(move || {
            match windows::LayeredWindow::create(&shared) {
                Ok(surface) => run(surface, shared),
                Err(e) => tracing::error!("overlay window: {e:#}"),
            }
        })?;
    }
    #[cfg(not(any(target_os = "macos", windows)))]
    {
        let _ = (app, shared);
    }
    Ok(())
}

#[cfg_attr(not(any(target_os = "macos", windows)), allow(dead_code))]
fn run(mut surface: impl Surface, shared: Arc<Shared>) {
    let mut scene = scene::Scene::default();
    let mut frame: Option<tiny_skia::Pixmap> = None;
    let mut scale = 1.0f32;
    let mut visible = false;
    let mut last_level_at = 0u64;
    let secs = |i: Instant| i.duration_since(shared.epoch).as_secs_f64();
    loop {
        if !visible {
            // Nothing to animate: free the buffers and sleep until a command arrives.
            frame = None;
            scene.release();
            while shared.cmds.lock().is_empty() {
                surface.wait();
            }
        }
        let started = Instant::now();
        let now = secs(started);
        let cmds: Vec<Cmd> = shared.cmds.lock().drain(..).collect();
        for cmd in cmds {
            match cmd {
                Cmd::Show(phase) => {
                    scale = surface.place();
                    scene.set_phase(phase, None, now);
                    if !visible {
                        surface.show();
                        visible = true;
                    }
                }
                Cmd::Phase(phase, message) => scene.set_phase(phase, message, now),
                Cmd::Hide => scene.set_phase(Phase::Hidden, None, now),
            }
        }
        if !visible {
            continue;
        }
        let at = shared.level_at.load(Ordering::Acquire);
        if at != last_level_at {
            last_level_at = at;
            scene.set_level(f32::from_bits(shared.level.load(Ordering::Acquire)), at as f64 / 1e6);
        }
        if !scene.tick(now) {
            surface.hide();
            visible = false;
            continue;
        }
        let (w, h) = ((WIDTH * scale).round() as u32, (HEIGHT * scale).round() as u32);
        if frame.as_ref().is_none_or(|f| f.width() != w || f.height() != h) {
            frame = tiny_skia::Pixmap::new(w, h);
        }
        if let Some(f) = frame.as_mut() {
            scene.render(f, scale, now);
            surface.present(f, scale);
        }
        surface.pace(started);
    }
}

fn send(cmd: Cmd) {
    match SHARED.get() {
        Some(s) => s.send(cmd),
        None => tracing::error!("overlay not created"),
    }
}

/// Shows the overlay without activating Pippo and switches it to `phase`.
pub fn show(_app: &AppHandle, phase: Phase) {
    SHOW_GENERATION.fetch_add(1, Ordering::SeqCst);
    send(Cmd::Show(phase));
}

pub fn set_phase(_app: &AppHandle, phase: Phase, message: Option<String>) {
    send(Cmd::Phase(phase, message));
}

/// After `delay`, plays the exit animation and hides the window (unless it was re-shown meanwhile).
pub fn hide_after(_app: &AppHandle, delay: Duration) {
    let generation = SHOW_GENERATION.load(Ordering::SeqCst);
    if delay.is_zero() {
        send(Cmd::Hide);
        return;
    }
    tauri::async_runtime::spawn(async move {
        tokio::time::sleep(delay).await;
        if SHOW_GENERATION.load(Ordering::SeqCst) == generation {
            send(Cmd::Hide);
        }
    });
}

/// Forwards the live microphone level (0..1) to the overlay (~60×/s, lock-free).
pub fn send_level(_app: &AppHandle, level: f32) {
    if let Some(s) = SHARED.get() {
        s.level.store(level.to_bits(), Ordering::Release);
        let at = s.epoch.elapsed().as_micros() as u64;
        s.level_at.store(at.max(1), Ordering::Release);
    }
}
