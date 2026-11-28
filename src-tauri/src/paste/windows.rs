use windows::Win32::{
    Foundation::HWND,
    UI::{
        Input::KeyboardAndMouse::{GetAsyncKeyState, VK_CONTROL, VK_LWIN, VK_MENU, VK_RWIN, VK_SHIFT},
        WindowsAndMessaging::{
            GetForegroundWindow, GetWindowTextW, GetWindowThreadProcessId, SetForegroundWindow,
        },
    },
};

use super::FocusTarget;

pub fn modifiers_down() -> bool {
    [VK_SHIFT, VK_CONTROL, VK_MENU, VK_LWIN, VK_RWIN]
        .iter()
        // SAFETY: plain key-state query.
        .any(|vk| unsafe { GetAsyncKeyState(vk.0 as i32) } as u16 & 0x8000 != 0)
}

pub fn foreground() -> Option<FocusTarget> {
    // SAFETY: Win32 queries on the foreground window handle.
    unsafe {
        let hwnd = GetForegroundWindow();
        if hwnd.0.is_null() {
            return None;
        }
        let mut buf = [0u16; 256];
        let n = GetWindowTextW(hwnd, &mut buf);
        let name = String::from_utf16_lossy(&buf[..n.max(0) as usize]);
        Some(FocusTarget {
            hwnd: hwnd.0 as isize,
            name: if name.is_empty() { format!("hwnd {:?}", hwnd.0) } else { name },
        })
    }
}

pub fn is_own_window(hwnd: isize) -> bool {
    let mut pid = 0u32;
    // SAFETY: hwnd may be stale; the call then just returns 0.
    unsafe { GetWindowThreadProcessId(HWND(hwnd as *mut _), Some(&mut pid)) };
    pid == std::process::id()
}

pub fn activate(hwnd: isize) {
    // SAFETY: SetForegroundWindow tolerates invalid handles.
    let ok = unsafe { SetForegroundWindow(HWND(hwnd as *mut _)) };
    if !ok.as_bool() {
        tracing::warn!("SetForegroundWindow failed");
    }
}
