//! Windows: our own layered popup window, owned by the overlay thread.
//!
//! `WS_EX_LAYERED | WS_EX_TRANSPARENT | WS_EX_NOACTIVATE | WS_EX_TOOLWINDOW |
//! WS_EX_TOPMOST`: per-pixel alpha via `UpdateLayeredWindow`, click-through, never
//! activated (the foreground window keeps keyboard focus), not in the taskbar or
//! Alt+Tab, above other windows. Shown with `SW_SHOWNOACTIVATE`. Frames are paced
//! by `DwmFlush` (the compositor's vsync).

use std::{
    sync::Arc,
    time::{Duration, Instant},
};

use anyhow::{bail, Context};
use windows::{
    core::w,
    Win32::{
        Foundation::{COLORREF, HWND, LPARAM, LRESULT, POINT, SIZE, WPARAM},
        Graphics::{
            Dwm::DwmFlush,
            Gdi::{
                CreateCompatibleDC, CreateDIBSection, DeleteDC, DeleteObject, GetDC, GetMonitorInfoW,
                MonitorFromPoint, ReleaseDC, SelectObject, AC_SRC_ALPHA, AC_SRC_OVER, BITMAPINFO, BITMAPINFOHEADER,
                BI_RGB, BLENDFUNCTION, DIB_RGB_COLORS, HBITMAP, HDC, HGDIOBJ, MONITORINFO, MONITOR_DEFAULTTONEAREST,
            },
        },
        System::{
            LibraryLoader::GetModuleHandleW,
            Threading::{
                CreateWaitableTimerExW, SetWaitableTimer, WaitForSingleObject, CREATE_WAITABLE_TIMER_HIGH_RESOLUTION,
                INFINITE, TIMER_ALL_ACCESS,
            },
        },
        UI::{
            HiDpi::{GetDpiForMonitor, SetThreadDpiAwarenessContext, DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2, MDT_EFFECTIVE_DPI},
            WindowsAndMessaging::{
                CreateWindowExW, DefWindowProcW, DispatchMessageW, GetCursorPos, MsgWaitForMultipleObjects,
                PeekMessageW, PostMessageW, RegisterClassExW, SetWindowPos, ShowWindow, TranslateMessage,
                UpdateLayeredWindow, HTTRANSPARENT, HWND_TOPMOST, MA_NOACTIVATE, MSG, PM_REMOVE, QS_ALLINPUT,
                SWP_NOACTIVATE, SWP_NOMOVE, SWP_NOSIZE, SWP_SHOWWINDOW, SW_HIDE, SW_SHOWNOACTIVATE, ULW_ALPHA,
                WM_APP, WM_MOUSEACTIVATE, WM_NCHITTEST, WNDCLASSEXW, WS_EX_LAYERED, WS_EX_NOACTIVATE,
                WS_EX_TOOLWINDOW, WS_EX_TOPMOST, WS_EX_TRANSPARENT, WS_POPUP,
            },
        },
    },
};

use super::{Shared, Surface, BOTTOM_MARGIN, HEIGHT, PILL_BOTTOM_INSET, WIDTH};

const FRAME: Duration = Duration::from_micros(16_667);
/// Posted by other threads to wake the overlay thread.
const WM_WAKE: u32 = WM_APP + 1;

unsafe extern "system" fn wndproc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    match msg {
        WM_NCHITTEST => LRESULT(HTTRANSPARENT as isize),
        WM_MOUSEACTIVATE => LRESULT(MA_NOACTIVATE as isize),
        // SAFETY: forwarding the arguments we were given.
        _ => unsafe { DefWindowProcW(hwnd, msg, wp, lp) },
    }
}

struct Dib {
    dc: HDC,
    bitmap: HBITMAP,
    old: HGDIOBJ,
    bits: *mut u8,
    w: u32,
    h: u32,
}

impl Drop for Dib {
    fn drop(&mut self) {
        // SAFETY: objects created in `Dib::new`, owned here.
        unsafe {
            SelectObject(self.dc, self.old);
            let _ = DeleteObject(self.bitmap.into());
            let _ = DeleteDC(self.dc);
        }
    }
}

impl Dib {
    fn new(w: u32, h: u32) -> anyhow::Result<Self> {
        // SAFETY: plain GDI object creation; failures are checked.
        unsafe {
            let screen = GetDC(None);
            let dc = CreateCompatibleDC(Some(screen));
            ReleaseDC(None, screen);
            if dc.is_invalid() {
                bail!("CreateCompatibleDC failed");
            }
            let info = BITMAPINFO {
                bmiHeader: BITMAPINFOHEADER {
                    biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
                    biWidth: w as i32,
                    biHeight: -(h as i32), // top-down
                    biPlanes: 1,
                    biBitCount: 32,
                    biCompression: BI_RGB.0,
                    ..Default::default()
                },
                ..Default::default()
            };
            let mut bits = std::ptr::null_mut();
            let bitmap = match CreateDIBSection(Some(dc), &info, DIB_RGB_COLORS, &mut bits, None, 0) {
                Ok(b) if !bits.is_null() => b,
                _ => {
                    let _ = DeleteDC(dc);
                    bail!("CreateDIBSection failed");
                }
            };
            let old = SelectObject(dc, bitmap.into());
            Ok(Self { dc, bitmap, old, bits: bits as *mut u8, w, h })
        }
    }
}

pub struct LayeredWindow {
    hwnd: HWND,
    dib: Option<Dib>,
    pos: POINT,
    /// High-resolution timer for frame pacing when DwmFlush is unavailable.
    timer: Option<windows::Win32::Foundation::HANDLE>,
}

impl LayeredWindow {
    /// Creates the window on the calling (overlay) thread, which must pump its messages.
    pub fn create(shared: &Arc<Shared>) -> anyhow::Result<Self> {
        // SAFETY: window class registration and creation with valid, static arguments.
        let hwnd = unsafe {
            let _ = SetThreadDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
            let instance = GetModuleHandleW(None).context("module handle")?;
            let class = WNDCLASSEXW {
                cbSize: std::mem::size_of::<WNDCLASSEXW>() as u32,
                lpfnWndProc: Some(wndproc),
                hInstance: instance.into(),
                lpszClassName: w!("PippoOverlay"),
                ..Default::default()
            };
            if RegisterClassExW(&class) == 0 {
                bail!("RegisterClassExW failed");
            }
            CreateWindowExW(
                WS_EX_LAYERED | WS_EX_TRANSPARENT | WS_EX_NOACTIVATE | WS_EX_TOOLWINDOW | WS_EX_TOPMOST,
                w!("PippoOverlay"),
                w!("Pippo"),
                WS_POPUP,
                0,
                0,
                1,
                1,
                None,
                None,
                Some(instance.into()),
                None,
            )
            .context("CreateWindowExW")?
        };
        let raw = hwnd.0 as isize;
        let _ = shared.waker.set(Box::new(move || {
            // SAFETY: PostMessageW is thread-safe; a stale handle just fails.
            unsafe {
                let _ = PostMessageW(Some(HWND(raw as *mut _)), WM_WAKE, WPARAM(0), LPARAM(0));
            }
        }));
        // SAFETY: plain timer creation; None on failure (pre-1803 Windows).
        let timer = unsafe {
            CreateWaitableTimerExW(None, windows::core::PCWSTR::null(), CREATE_WAITABLE_TIMER_HIGH_RESOLUTION, TIMER_ALL_ACCESS.0).ok()
        };
        tracing::info!("overlay: native layered window (WS_EX_NOACTIVATE)");
        Ok(Self { hwnd, dib: None, pos: POINT::default(), timer })
    }

    fn pump(&self) {
        let mut msg = MSG::default();
        // SAFETY: standard message loop for windows owned by this thread.
        unsafe {
            while PeekMessageW(&mut msg, None, 0, 0, PM_REMOVE).as_bool() {
                let _ = TranslateMessage(&msg);
                DispatchMessageW(&msg);
            }
        }
    }

    fn sleep_until(&self, deadline: Instant) {
        let Some(rest) = deadline.checked_duration_since(Instant::now()) else { return };
        if let Some(timer) = self.timer {
            // Relative due time in 100 ns units (negative).
            let due = -(rest.as_nanos() as i64 / 100).max(1);
            // SAFETY: valid timer handle owned by us.
            unsafe {
                if SetWaitableTimer(timer, &due, 0, None, None, false).is_ok() {
                    WaitForSingleObject(timer, INFINITE);
                    return;
                }
            }
        }
        std::thread::sleep(rest);
    }
}

impl Surface for LayeredWindow {
    fn place(&mut self) -> f32 {
        // SAFETY: plain queries with valid out-pointers.
        unsafe {
            let mut cursor = POINT::default();
            let _ = GetCursorPos(&mut cursor);
            let monitor = MonitorFromPoint(cursor, MONITOR_DEFAULTTONEAREST);
            let mut info = MONITORINFO {
                cbSize: std::mem::size_of::<MONITORINFO>() as u32,
                ..Default::default()
            };
            if !GetMonitorInfoW(monitor, &mut info).as_bool() {
                return 1.0;
            }
            let (mut dx, mut dy) = (96u32, 96u32);
            let scale = if GetDpiForMonitor(monitor, MDT_EFFECTIVE_DPI, &mut dx, &mut dy).is_ok() {
                dx as f32 / 96.0
            } else {
                1.0
            };
            let area = info.rcWork;
            let w = (WIDTH * scale).round() as i32;
            let h = (HEIGHT * scale).round() as i32;
            let pill_bottom = area.bottom - (BOTTOM_MARGIN as f32 * scale) as i32;
            self.pos = POINT {
                x: area.left + (area.right - area.left - w) / 2,
                y: pill_bottom + (PILL_BOTTOM_INSET as f32 * scale) as i32 - h,
            };
            scale
        }
    }

    fn show(&mut self) {
        // SAFETY: valid window handle; flags never activate the window.
        unsafe {
            let _ = ShowWindow(self.hwnd, SW_SHOWNOACTIVATE);
            let _ = SetWindowPos(
                self.hwnd,
                Some(HWND_TOPMOST),
                0,
                0,
                0,
                0,
                SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE | SWP_SHOWWINDOW,
            );
        }
    }

    fn present(&mut self, frame: &tiny_skia::Pixmap, _scale: f32) {
        let (w, h) = (frame.width(), frame.height());
        if self.dib.as_ref().is_none_or(|d| d.w != w || d.h != h) {
            self.dib = None;
            match Dib::new(w, h) {
                Ok(d) => self.dib = Some(d),
                Err(e) => {
                    tracing::warn!("overlay: {e:#}");
                    return;
                }
            }
        }
        let Some(dib) = self.dib.as_ref() else { return };
        // RGBA → BGRA (both premultiplied, as UpdateLayeredWindow wants).
        // SAFETY: the DIB holds exactly w*h*4 bytes.
        let dst = unsafe { std::slice::from_raw_parts_mut(dib.bits, (w * h * 4) as usize) };
        for (d, s) in dst.chunks_exact_mut(4).zip(frame.data().chunks_exact(4)) {
            d[0] = s[2];
            d[1] = s[1];
            d[2] = s[0];
            d[3] = s[3];
        }
        let size = SIZE { cx: w as i32, cy: h as i32 };
        let src = POINT::default();
        let blend = BLENDFUNCTION {
            BlendOp: AC_SRC_OVER as u8,
            BlendFlags: 0,
            SourceConstantAlpha: 255,
            AlphaFormat: AC_SRC_ALPHA as u8,
        };
        // SAFETY: valid window and memory DC with the bitmap selected.
        unsafe {
            if let Err(e) = UpdateLayeredWindow(
                self.hwnd,
                None,
                Some(&self.pos),
                Some(&size),
                Some(dib.dc),
                Some(&src),
                COLORREF(0),
                Some(&blend),
                ULW_ALPHA,
            ) {
                tracing::debug!("UpdateLayeredWindow: {e}");
            }
        }
    }

    fn hide(&mut self) {
        // SAFETY: valid window handle.
        unsafe {
            let _ = ShowWindow(self.hwnd, SW_HIDE);
        }
        self.dib = None;
    }

    fn wait(&mut self) {
        // SAFETY: waits for any message to this thread (incl. WM_WAKE), then pumps.
        unsafe {
            MsgWaitForMultipleObjects(None, false, INFINITE, QS_ALLINPUT);
        }
        self.pump();
    }

    fn pace(&mut self, frame_started: Instant) {
        self.pump();
        // Vsync via the compositor; if it returns early (or fails), top up to ~60 fps.
        // SAFETY: no arguments.
        let _ = unsafe { DwmFlush() };
        if frame_started.elapsed() < FRAME / 2 {
            self.sleep_until(frame_started + FRAME);
        }
    }
}
