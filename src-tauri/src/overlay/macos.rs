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
use objc2_core_foundation::{CFDictionary, CFNumber, CFRetained, CFString, CFType};
use objc2_core_graphics::{kCGColorSpaceSRGB, CGColorSpace};
use objc2_io_surface::{
    kIOSurfaceBytesPerElement, kIOSurfaceColorSpace, kIOSurfaceHeight, kIOSurfacePixelFormat, kIOSurfaceWidth,
    IOSurfaceLockOptions, IOSurfaceRef,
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
    surface: CFRetained<IOSurfaceRef>,
    scale: f64,
}

// SAFETY: IOSurface objects are thread-safe (the kernel arbitrates access).
unsafe impl Send for Frame {}

/// Frames go to CoreAnimation as IOSurfaces tagged sRGB: the WindowServer then
/// colour-matches them on the GPU while compositing (a CGImage in a colour space
/// other than the display's is converted by vImage on our main thread every frame).
/// A few rotate so we never write into one that is on screen.
const POOL: usize = 3;
const BGRA: i32 = 0x4247_5241; // 'BGRA'

fn new_surface(w: usize, h: usize, colorspace: &CFType) -> Option<CFRetained<IOSurfaceRef>> {
    // SAFETY: statics are valid CFStrings; plain IOSurface creation.
    unsafe {
        let keys: [&CFString; 4] = [kIOSurfaceWidth, kIOSurfaceHeight, kIOSurfaceBytesPerElement, kIOSurfacePixelFormat];
        let (wv, hv, bv, fv) = (
            CFNumber::new_i32(w as i32),
            CFNumber::new_i32(h as i32),
            CFNumber::new_i32(4),
            CFNumber::new_i32(BGRA),
        );
        let values: [&CFNumber; 4] = [&wv, &hv, &bv, &fv];
        let props = CFDictionary::from_slices(&keys, &values);
        let surface = IOSurfaceRef::new(props.as_opaque())?;
        surface.set_value(kIOSurfaceColorSpace, colorspace);
        Some(surface)
    }
}

pub struct Panel {
    app: AppHandle,
    /// Latest frame waiting for the main thread.
    pending: Arc<Mutex<Option<Frame>>>,
    /// sRGB as an IOSurface colour-space property list.
    colorspace: CFRetained<CFType>,
    surfaces: Vec<CFRetained<IOSurfaceRef>>,
    surface_size: (usize, usize),
    next: usize,
}

// SAFETY: CF objects used here (property list, IOSurfaces) are thread-safe.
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
                .and_then(|cs| cs.property_list())
                .map(|pl| unsafe { CFRetained::cast_unchecked::<CFType>(pl) })
                .context("sRGB colour space")?,
            surfaces: Vec::new(),
            surface_size: (0, 0),
            next: 0,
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
        if self.surface_size != (w, h) {
            self.surfaces = (0..POOL).filter_map(|_| new_surface(w, h, &self.colorspace)).collect();
            self.surface_size = (w, h);
        }
        let n = self.surfaces.len();
        let Some(i) = (0..n).map(|k| (self.next + k) % n).find(|&i| !self.surfaces[i].is_in_use()) else {
            return; // all on screen / in flight: skip this frame
        };
        self.next = (i + 1) % n;
        let surface = self.surfaces[i].clone();
        // SAFETY: locked for CPU writes; the base address spans bytes_per_row × h.
        unsafe {
            if surface.lock(IOSurfaceLockOptions::empty(), std::ptr::null_mut()) != 0 {
                return;
            }
            let stride = surface.bytes_per_row();
            let base = surface.base_address().as_ptr() as *mut u8;
            let dst = std::slice::from_raw_parts_mut(base, stride * h);
            for (drow, srow) in dst.chunks_exact_mut(stride).zip(frame.data().chunks_exact(w * 4)) {
                for (d, s) in drow.chunks_exact_mut(4).zip(srow.chunks_exact(4)) {
                    d[0] = s[2];
                    d[1] = s[1];
                    d[2] = s[0];
                    d[3] = s[3];
                }
            }
            surface.unlock(IOSurfaceLockOptions::empty(), std::ptr::null_mut());
        }
        let image = surface;
        let queued = self.pending.lock().replace(Frame { surface: image, scale: scale as f64 }).is_some();
        if queued {
            return; // a hop is already on its way and will take the newest frame
        }
        let pending = self.pending.clone();
        let _ = self.app.run_on_main_thread(move || {
            let Some(frame) = pending.lock().take() else { return };
            with_panel(|panel, _| {
                let Some(layer) = panel.contentView().and_then(|v| v.layer()) else { return };
                // SAFETY: an IOSurfaceRef (toll-free bridged to IOSurface) is a valid
                // `contents` object for CALayer.
                unsafe {
                    let obj = &*(CFRetained::as_ptr(&frame.surface).as_ptr() as *const AnyObject);
                    layer.setContents(Some(obj));
                }
                layer.setContentsScale(frame.scale);
            });
        });
    }

    fn hide(&mut self) {
        self.pending.lock().take();
        self.surfaces.clear();
        self.surface_size = (0, 0);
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
