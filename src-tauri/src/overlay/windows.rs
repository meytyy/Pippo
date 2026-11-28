//! Windows: WS_EX_NOACTIVATE | WS_EX_TOOLWINDOW | WS_EX_TOPMOST | WS_EX_TRANSPARENT,
//! shown with SW_SHOWNOACTIVATE so the foreground window keeps focus.

use anyhow::Context;
use tauri::WebviewWindow;
use windows::Win32::{
    Foundation::HWND,
    UI::WindowsAndMessaging::{
        GetWindowLongPtrW, SetWindowLongPtrW, SetWindowPos, ShowWindow, GWL_EXSTYLE, HWND_TOPMOST,
        SWP_NOACTIVATE, SWP_NOMOVE, SWP_NOSIZE, SWP_SHOWWINDOW, SW_HIDE, SW_SHOWNOACTIVATE, WS_EX_APPWINDOW,
        WS_EX_LAYERED, WS_EX_NOACTIVATE, WS_EX_TOOLWINDOW, WS_EX_TOPMOST, WS_EX_TRANSPARENT,
    },
};

fn hwnd(window: &WebviewWindow) -> anyhow::Result<HWND> {
    let raw = window.hwnd().context("hwnd")?;
    Ok(HWND(raw.0))
}

pub fn make_tool_window(window: &WebviewWindow) -> anyhow::Result<()> {
    let hwnd = hwnd(window)?;
    // SAFETY: valid top-level window owned by this process.
    unsafe {
        let ex = GetWindowLongPtrW(hwnd, GWL_EXSTYLE);
        let new = (ex
            | (WS_EX_NOACTIVATE.0 | WS_EX_TOOLWINDOW.0 | WS_EX_TOPMOST.0 | WS_EX_TRANSPARENT.0 | WS_EX_LAYERED.0)
                as isize)
            & !(WS_EX_APPWINDOW.0 as isize);
        SetWindowLongPtrW(hwnd, GWL_EXSTYLE, new);
    }
    Ok(())
}

pub fn show(window: &WebviewWindow) {
    // tao recomputes GWL_EXSTYLE from its own flags on some state changes; re-assert ours.
    if let Err(e) = make_tool_window(window) {
        tracing::warn!("overlay styles: {e:#}");
    }
    let Ok(hwnd) = hwnd(window) else { return };
    // SAFETY: valid window handle; flags never activate the window.
    unsafe {
        let _ = ShowWindow(hwnd, SW_SHOWNOACTIVATE);
        let _ = SetWindowPos(
            hwnd,
            Some(HWND_TOPMOST),
            0,
            0,
            0,
            0,
            SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE | SWP_SHOWWINDOW,
        );
    }
}

/// Hide directly (not through tao) so tao never rewrites our extended styles.
pub fn hide(window: &WebviewWindow) {
    let Ok(hwnd) = hwnd(window) else { return };
    // SAFETY: valid window handle.
    unsafe {
        let _ = ShowWindow(hwnd, SW_HIDE);
    }
}
