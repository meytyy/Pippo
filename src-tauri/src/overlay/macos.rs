//! macOS: a borderless, non-activating NSPanel whose layer shows the frames.
//!
//! * `NSWindowStyleMaskNonactivatingPanel` from creation (+ `_setPreventsActivation:`)
//!   so showing it never activates Pippo; a borderless panel never becomes key;
//! * joins all Spaces, floats over full-screen apps, ignores the mouse;
//! * shown with `orderFrontRegardless`, never `makeKeyAndOrderFront`.
//!
//! AppKit objects live on the main thread; the render thread hands over finished
//! frames as CGImages (latest-wins, at most one hop queued).

use std::{
    cell::RefCell,
    ffi::c_void,
    ptr::NonNull,
    sync::{mpsc, Arc},
    time::{Duration, Instant},
};

use anyhow::Context;
use objc2::{
    msg_send,
    rc::Retained,
    runtime::{AnyObject, NSObjectProtocol},
    sel, MainThreadMarker, MainThreadOnly,
};
use objc2_app_kit::{
    NSBackingStoreType, NSColor, NSEvent, NSPanel, NSScreen, NSWindowCollectionBehavior, NSWindowStyleMask,
};
use objc2_core_graphics::{
    kCGColorSpaceSRGB, CGBitmapInfo, CGColorRenderingIntent, CGColorSpace, CGDataProvider, CGImage,
    CGImageAlphaInfo,
};
use objc2_foundation::{NSPoint, NSRect, NSSize};
use parking_lot::Mutex;
use tauri::AppHandle;

use super::{Surface, BOTTOM_MARGIN, HEIGHT, PILL_BOTTOM_INSET, WIDTH};

/// Above normal and floating windows, the Dock and full-screen apps.
const OVERLAY_LEVEL: isize = 101; // NSPopUpMenuWindowLevel
const FRAME: Duration = Duration::from_micros(16_667);

thread_local! {
    /// The panel, on the main thread only.
    static PANEL: RefCell<Option<Retained<NSPanel>>> = const { RefCell::new(None) };
}

struct Frame {
    image: objc2_core_foundation::CFRetained<CGImage>,
    scale: f64,
}

// SAFETY: CGImage is immutable and thread-safe (CoreGraphics guarantees it).
unsafe impl Send for Frame {}

pub struct Panel {
    app: AppHandle,
    /// Latest frame waiting for the main thread.
    pending: Arc<Mutex<Option<Frame>>>,
    colorspace: objc2_core_foundation::CFRetained<CGColorSpace>,
}

// SAFETY: only the CGColorSpace (thread-safe CF object) is not Send by type.
unsafe impl Send for Panel {}

fn with_panel(f: impl FnOnce(&NSPanel, MainThreadMarker)) {
    let Some(mtm) = MainThreadMarker::new() else { return };
    PANEL.with(|p| {
        if let Some(panel) = p.borrow().as_ref() {
            f(panel, mtm);
        }
    });
}

impl Panel {
    /// Must be called on the main thread (from `setup`).
    pub fn create(app: &AppHandle) -> anyhow::Result<Self> {
        let mtm = MainThreadMarker::new().context("overlay must be created on the main thread")?;
        let rect = NSRect::new(NSPoint::new(0.0, 0.0), NSSize::new(WIDTH as f64, HEIGHT as f64));
        let panel: Retained<NSPanel> = NSPanel::initWithContentRect_styleMask_backing_defer(
            NSPanel::alloc(mtm),
            rect,
            NSWindowStyleMask::Borderless | NSWindowStyleMask::NonactivatingPanel,
            NSBackingStoreType::Buffered,
            false,
        );
        let prevents = sel!(_setPreventsActivation:);
        if panel.respondsToSelector(prevents) {
            // SAFETY: selector exists (checked above) and takes a BOOL.
            unsafe {
                let _: () = msg_send![&*panel, _setPreventsActivation: true];
            }
        }
        // SAFETY: we keep our own strong reference; AppKit must not free it on close.
        unsafe { panel.setReleasedWhenClosed(false) };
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
        panel.setBackgroundColor(Some(&NSColor::clearColor()));
        let view = panel.contentView().context("overlay content view")?;
        view.setWantsLayer(true);
        PANEL.with(|p| *p.borrow_mut() = Some(panel));
        tracing::info!("overlay: native non-activating NSPanel");
        Ok(Self {
            app: app.clone(),
            pending: Arc::new(Mutex::new(None)),
            colorspace: CGColorSpace::with_name(Some(unsafe { kCGColorSpaceSRGB }))
                .or_else(CGColorSpace::new_device_rgb)
                .context("sRGB colour space")?,
        })
    }

    fn on_main<T: Send + 'static>(&self, f: impl FnOnce() -> T + Send + 'static) -> Option<T> {
        let (tx, rx) = mpsc::channel();
        self.app
            .run_on_main_thread(move || {
                let _ = tx.send(f());
            })
            .ok()?;
        rx.recv_timeout(Duration::from_millis(500)).ok()
    }
}

unsafe extern "C-unwind" fn release_bytes(info: *mut c_void, _data: NonNull<c_void>, _size: usize) {
    // SAFETY: `info` is the Box<Vec<u8>> leaked in `present`.
    drop(unsafe { Box::from_raw(info as *mut Vec<u8>) });
}

impl Surface for Panel {
    fn place(&mut self) -> f32 {
        self.on_main(|| {
            let mut scale = 2.0;
            with_panel(|panel, mtm| {
                let mouse = NSEvent::mouseLocation();
                let screens = NSScreen::screens(mtm);
                let screen = screens
                    .iter()
                    .find(|s| {
                        let f = s.frame();
                        mouse.x >= f.origin.x
                            && mouse.x < f.origin.x + f.size.width
                            && mouse.y >= f.origin.y
                            && mouse.y < f.origin.y + f.size.height
                    })
                    .or_else(|| NSScreen::mainScreen(mtm));
                let Some(screen) = screen else { return };
                let area = screen.visibleFrame();
                scale = screen.backingScaleFactor();
                let x = (area.origin.x + (area.size.width - WIDTH as f64) / 2.0).round();
                // Bottom-left origin: the window's bottom edge is PILL_BOTTOM_INSET below the pill.
                let y = area.origin.y + BOTTOM_MARGIN - PILL_BOTTOM_INSET;
                let rect = NSRect::new(NSPoint::new(x, y), NSSize::new(WIDTH as f64, HEIGHT as f64));
                panel.setFrame_display(rect, false);
            });
            scale as f32
        })
        .unwrap_or(2.0)
    }

    fn show(&mut self) {
        let _ = self.app.run_on_main_thread(|| with_panel(|panel, _| panel.orderFrontRegardless()));
    }

    fn present(&mut self, frame: &tiny_skia::Pixmap, scale: f32) {
        let (w, h) = (frame.width() as usize, frame.height() as usize);
        let bytes = Box::into_raw(Box::new(frame.data().to_vec()));
        // SAFETY: the provider owns `bytes` until `release_bytes`; length matches.
        let image = unsafe {
            let provider = CGDataProvider::with_data(
                bytes as *mut c_void,
                (*bytes).as_ptr() as *const c_void,
                (*bytes).len(),
                Some(release_bytes),
            );
            let Some(provider) = provider else {
                drop(Box::from_raw(bytes));
                return;
            };
            CGImage::new(
                w,
                h,
                8,
                32,
                w * 4,
                Some(&self.colorspace),
                CGBitmapInfo(CGImageAlphaInfo::PremultipliedLast.0),
                Some(&provider),
                std::ptr::null(),
                false,
                CGColorRenderingIntent::RenderingIntentDefault,
            )
        };
        let Some(image) = image else { return };
        let queued = self.pending.lock().replace(Frame { image, scale: scale as f64 }).is_some();
        if queued {
            return; // a hop is already on its way and will take the newest frame
        }
        let pending = self.pending.clone();
        let _ = self.app.run_on_main_thread(move || {
            let Some(frame) = pending.lock().take() else { return };
            with_panel(|panel, _| {
                let Some(layer) = panel.contentView().and_then(|v| v.layer()) else { return };
                // SAFETY: a CGImage is a valid `contents` object for CALayer.
                unsafe {
                    let obj = &*(objc2_core_foundation::CFRetained::as_ptr(&frame.image).as_ptr() as *const AnyObject);
                    layer.setContents(Some(obj));
                }
                layer.setContentsScale(frame.scale);
            });
        });
    }

    fn hide(&mut self) {
        self.pending.lock().take();
        let _ = self.app.run_on_main_thread(|| {
            with_panel(|panel, _| {
                panel.orderOut(None);
                if let Some(layer) = panel.contentView().and_then(|v| v.layer()) {
                    // SAFETY: nil contents is valid.
                    unsafe { layer.setContents(None) };
                }
            })
        });
    }

    fn wait(&mut self) {
        std::thread::park();
    }

    fn pace(&mut self, frame_started: Instant) {
        if let Some(rest) = FRAME.checked_sub(frame_started.elapsed()) {
            std::thread::sleep(rest);
        }
    }
}
