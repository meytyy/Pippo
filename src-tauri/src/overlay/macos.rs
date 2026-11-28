//! Turns Tauri's NSWindow into a non-activating NSPanel.
//!
//! * the class of the existing window is swapped for an NSPanel subclass whose
//!   `canBecomeKeyWindow`/`canBecomeMainWindow` return NO;
//! * `NSWindowStyleMaskNonactivatingPanel` + `_setPreventsActivation:` make sure
//!   showing it never activates Pippo (the frontmost app keeps keyboard focus);
//! * it joins all Spaces, floats over full-screen apps and ignores the mouse;
//! * it is shown with `orderFrontRegardless`, never `makeKeyAndOrderFront`.

use anyhow::{anyhow, Context};
use objc2::{
    define_class, msg_send,
    runtime::{AnyClass, AnyObject, NSObjectProtocol},
    sel, ClassType, MainThreadOnly,
};
use objc2_app_kit::{NSPanel, NSResponder, NSWindow, NSWindowCollectionBehavior, NSWindowStyleMask};
use objc2_foundation::NSObject;
use tauri::WebviewWindow;

define_class!(
    #[unsafe(super(NSPanel, NSWindow, NSResponder, NSObject))]
    #[thread_kind = MainThreadOnly]
    #[name = "PippoOverlayPanel"]
    struct OverlayPanel;

    unsafe impl NSObjectProtocol for OverlayPanel {}

    impl OverlayPanel {
        #[unsafe(method(canBecomeKeyWindow))]
        fn can_become_key_window(&self) -> bool {
            false
        }

        #[unsafe(method(canBecomeMainWindow))]
        fn can_become_main_window(&self) -> bool {
            false
        }
    }
);

extern "C" {
    fn object_setClass(obj: *mut AnyObject, cls: *const AnyClass) -> *const AnyClass;
}

/// Above normal and floating windows, the Dock and full-screen apps.
const OVERLAY_LEVEL: isize = 101; // NSPopUpMenuWindowLevel

fn panel_of(window: &WebviewWindow) -> anyhow::Result<&'static NSPanel> {
    let ns = window.ns_window().context("ns_window")? as *const NSPanel;
    if ns.is_null() {
        return Err(anyhow!("null NSWindow"));
    }
    // SAFETY: the pointer is the live NSWindow owned by tao for the app's lifetime;
    // after `make_panel` its class is an NSPanel subclass.
    Ok(unsafe { &*ns })
}

/// Must be called on the main thread (from `setup`).
pub fn make_panel(window: &WebviewWindow) -> anyhow::Result<()> {
    let raw = window.ns_window().context("ns_window")? as *mut AnyObject;
    if raw.is_null() {
        return Err(anyhow!("null NSWindow"));
    }
    // SAFETY: OverlayPanel adds no ivars, so re-classing the NSWindow instance is
    // layout-compatible (same technique as tauri-nspanel).
    unsafe {
        object_setClass(raw, OverlayPanel::class());
    }
    let panel = panel_of(window)?;
    panel.setStyleMask(NSWindowStyleMask::Borderless | NSWindowStyleMask::NonactivatingPanel);
    // Re-classing skips NSPanel's init, and setStyleMask: alone does not update the
    // WindowServer's "prevents activation" tag — set it explicitly when available.
    let prevents = sel!(_setPreventsActivation:);
    if panel.respondsToSelector(prevents) {
        // SAFETY: selector exists (checked above) and takes a BOOL.
        unsafe {
            let _: () = msg_send![panel, _setPreventsActivation: true];
        }
    }
    panel.setFloatingPanel(true);
    panel.setBecomesKeyOnlyIfNeeded(true);
    panel.setWorksWhenModal(true);
    panel.setHidesOnDeactivate(false);
    panel.setLevel(OVERLAY_LEVEL);
    panel.setCollectionBehavior(
        NSWindowCollectionBehavior::CanJoinAllSpaces
            | NSWindowCollectionBehavior::FullScreenAuxiliary
            | NSWindowCollectionBehavior::Stationary
            | NSWindowCollectionBehavior::IgnoresCycle,
    );
    panel.setIgnoresMouseEvents(true);
    panel.setHasShadow(false);
    panel.setOpaque(false);
    tracing::info!("overlay converted to non-activating NSPanel");
    Ok(())
}

pub fn show(window: &WebviewWindow) {
    let w = window.clone();
    let _ = window.run_on_main_thread(move || {
        if let Ok(panel) = panel_of(&w) {
            panel.orderFrontRegardless();
        }
    });
}

pub fn hide(window: &WebviewWindow) {
    let w = window.clone();
    let _ = window.run_on_main_thread(move || {
        if let Ok(panel) = panel_of(&w) {
            panel.orderOut(None);
        }
    });
}
