//! Inserting text at the cursor of the *frontmost* application.
//!
//! Strategy: save clipboard → put text → simulate Cmd/Ctrl+V → wait ~150 ms →
//! restore the previous clipboard. Falls back to typing the text if the paste
//! path fails.

#[cfg(target_os = "macos")]
mod macos;
#[cfg(windows)]
mod windows;

use std::time::{Duration, Instant};

use anyhow::{anyhow, Context};
use arboard::{Clipboard, ImageData};
use enigo::{Direction, Enigo, Keyboard, Settings as EnigoSettings};

use crate::settings::PasteMethod;

/// The app that had keyboard focus when recording started.
#[derive(Debug, Clone)]
pub struct FocusTarget {
    #[cfg(target_os = "macos")]
    pub pid: i32,
    #[cfg(windows)]
    pub hwnd: isize,
    pub name: String,
}

pub fn capture_focus() -> Option<FocusTarget> {
    #[cfg(target_os = "macos")]
    return macos::frontmost();
    #[cfg(windows)]
    return windows::foreground();
    #[allow(unreachable_code)]
    None
}

/// Makes sure focus is where the user was typing. If our own process somehow
/// became frontmost (it should not — the overlay is non-activating), focus is
/// handed back to the original app. If the user deliberately switched to another
/// app meanwhile, we respect that and paste there.
pub fn ensure_focus(target: Option<&FocusTarget>) {
    let Some(target) = target else { return };
    // Our own window (e.g. the onboarding test field) is a legitimate target.
    if is_own_process(target) {
        return;
    }
    let current = capture_focus();
    let ours = current.as_ref().is_none_or(is_own_process);
    if ours {
        tracing::warn!("focus is on Pippo, restoring {}", target.name);
        #[cfg(target_os = "macos")]
        macos::activate(target.pid);
        #[cfg(windows)]
        windows::activate(target.hwnd);
        std::thread::sleep(Duration::from_millis(120));
    } else if let Some(cur) = current {
        if cur.name != target.name {
            tracing::info!("focus moved {} → {}, pasting into the latter", target.name, cur.name);
        }
    }
}

fn is_own_process(t: &FocusTarget) -> bool {
    #[cfg(target_os = "macos")]
    return t.pid as u32 == std::process::id();
    #[cfg(windows)]
    return windows::is_own_window(t.hwnd);
    #[allow(unreachable_code)]
    {
        let _ = t;
        false
    }
}

/// Waits (up to `max`) until the user has released Shift/Ctrl/Alt/Cmd, so a
/// still-held hotkey modifier cannot turn Cmd+V into Cmd+Option+V.
fn wait_modifiers_released(max: Duration) {
    let deadline = Instant::now() + max;
    while modifiers_down() && Instant::now() < deadline {
        std::thread::sleep(Duration::from_millis(10));
    }
}

fn modifiers_down() -> bool {
    #[cfg(target_os = "macos")]
    return macos::modifiers_down();
    #[cfg(windows)]
    return windows::modifiers_down();
    #[allow(unreachable_code)]
    false
}

pub fn insert_text(text: &str, method: PasteMethod) -> anyhow::Result<()> {
    if text.is_empty() {
        return Ok(());
    }
    wait_modifiers_released(Duration::from_millis(600));
    match method {
        PasteMethod::Type => type_text(text),
        PasteMethod::Clipboard => match paste_via_clipboard(text) {
            Ok(()) => Ok(()),
            Err(e) => {
                tracing::warn!("clipboard paste failed ({e:#}), typing instead");
                type_text(text)
            }
        },
    }
}

enum Saved {
    Text(String),
    Image(ImageData<'static>),
    Empty,
}

fn paste_via_clipboard(text: &str) -> anyhow::Result<()> {
    let mut cb = Clipboard::new().map_err(|e| anyhow!("clipboard: {e}"))?;
    let saved = match cb.get_text() {
        Ok(t) => Saved::Text(t),
        Err(_) => match cb.get_image() {
            Ok(img) => Saved::Image(img.to_owned_img()),
            Err(_) => Saved::Empty,
        },
    };

    set_transient_text(&mut cb, text)?;
    // Give the pasteboard server a moment to publish the change.
    std::thread::sleep(Duration::from_millis(25));

    let mut enigo = new_enigo()?;
    send_paste_shortcut(&mut enigo)?;

    // Let the target app read the clipboard before we put the old content back.
    std::thread::sleep(Duration::from_millis(150));
    let still_ours = cb.get_text().map(|t| t == text).unwrap_or(false);
    if still_ours {
        let restored = match saved {
            Saved::Text(t) => cb.set_text(t),
            Saved::Image(img) => cb.set_image(img),
            Saved::Empty => cb.clear(),
        };
        if let Err(e) = restored {
            tracing::warn!("could not restore clipboard: {e}");
        }
    }
    Ok(())
}

fn set_transient_text(cb: &mut Clipboard, text: &str) -> anyhow::Result<()> {
    let set = cb.set();
    #[cfg(target_os = "macos")]
    let set = {
        use arboard::SetExtApple;
        set.exclude_from_history()
    };
    #[cfg(windows)]
    let set = {
        use arboard::SetExtWindows;
        set.exclude_from_history().exclude_from_cloud()
    };
    set.text(text).map_err(|e| anyhow!("clipboard set: {e}"))
}

fn new_enigo() -> anyhow::Result<Enigo> {
    let settings = EnigoSettings {
        // We drive the Accessibility prompt ourselves from onboarding.
        open_prompt_to_get_permissions: false,
        ..Default::default()
    };
    Enigo::new(&settings).map_err(|e| {
        if cfg!(target_os = "macos") {
            anyhow!("нет доступа Accessibility — разрешите Pippo в Системных настройках ({e})")
        } else {
            anyhow!("не удалось эмулировать клавиатуру: {e}")
        }
    })
}

fn send_paste_shortcut(enigo: &mut Enigo) -> anyhow::Result<()> {
    #[cfg(target_os = "macos")]
    {
        // Physical "V" key (kVK_ANSI_V = 9): layout independent, so it also works
        // with Russian or Dvorak keyboard layouts active.
        const KVK_ANSI_V: u16 = 9;
        enigo.key(enigo::Key::Meta, Direction::Press).context("cmd down")?;
        let r = enigo.raw(KVK_ANSI_V, Direction::Click).context("v");
        enigo.key(enigo::Key::Meta, Direction::Release).context("cmd up")?;
        r?;
    }
    #[cfg(windows)]
    {
        enigo.key(enigo::Key::Control, Direction::Press).context("ctrl down")?;
        let r = enigo.key(enigo::Key::V, Direction::Click).context("v");
        enigo.key(enigo::Key::Control, Direction::Release).context("ctrl up")?;
        r?;
    }
    #[cfg(not(any(target_os = "macos", windows)))]
    {
        let _ = enigo;
        return Err(anyhow!("unsupported platform"));
    }
    #[allow(unreachable_code)]
    Ok(())
}

fn type_text(text: &str) -> anyhow::Result<()> {
    let mut enigo = new_enigo()?;
    enigo.text(text).map_err(|e| anyhow!("ввод текста: {e}"))
}
