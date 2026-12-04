//! The overlay's animation and drawing, ported 1:1 from the old WebView overlay
//! (ui/src/overlay.ts + overlay.css, kept as the reference / browser demo).
//!
//! Layout (logical px): a 440×180 transparent window; the 280×64 black pill sits
//! centred, 58 px above the window's bottom. Layers, back to front: a blurred
//! rotating conic "neon" glow, a 1.5 px conic ring, the pill with a faint inner
//! violet glow, the sound-wave bars (scrolling neon gradient + soft shadow) or
//! the error message, and the white flash on "done". The whole group springs in
//! and fades out with the CSS transitions' curves.
//!
//! Everything is rendered on the CPU into a premultiplied RGBA pixmap.

use tiny_skia::{
    BlendMode, Color, FillRule, FilterQuality, GradientStop, LinearGradient, Paint, PathBuilder, Pixmap,
    PixmapPaint, Point, RadialGradient, Rect, Shader, SpreadMode, Transform,
};

use super::{text, Phase};

pub const WIDTH: f32 = 440.0;
pub const HEIGHT: f32 = 180.0;
/// Pill box inside the window.
const PILL_W: f32 = 280.0;
const PILL_H: f32 = 64.0;
const PILL_X: f32 = (WIDTH - PILL_W) / 2.0;
const PILL_Y: f32 = HEIGHT - 58.0 - PILL_H;
const PILL_R: f32 = 32.0;
/// Exit transition length (the window is hidden after it).
pub const EXIT_SECS: f64 = 0.34;

const BARS: usize = 36;
const BAR_W: f32 = 3.0;
const GAP: f32 = 3.55;
const MAX_H: f32 = 44.0;
const MIN_H: f32 = 3.0;

type Rgb = [f32; 3];
const VIOLET: Rgb = [168.0, 85.0, 247.0];
const PINK: Rgb = [255.0, 61.0, 187.0];
const ORANGE: Rgb = [255.0, 138.0, 61.0];
const TEAL: Rgb = [34.0, 229.0, 212.0];
const BLUE: Rgb = [59.0, 130.0, 246.0];
const COLORS: [Rgb; 5] = [VIOLET, PINK, ORANGE, TEAL, BLUE];
/// `--neon` conic stops, and the error variant.
const NEON: [Rgb; 6] = [VIOLET, PINK, ORANGE, TEAL, BLUE, VIOLET];
const NEON_ERROR: [Rgb; 5] = [
    [255.0, 59.0, 92.0],
    [255.0, 122.0, 138.0],
    [255.0, 45.0, 85.0],
    [255.0, 143.0, 107.0],
    [255.0, 59.0, 92.0],
];
const SHADOW: Rgb = [196.0, 120.0, 255.0];
const MESSAGE: Rgb = [255.0, 194.0, 205.0];

// ---------------------------------------------------------------------------
// CSS timing
// ---------------------------------------------------------------------------

#[derive(Clone, Copy)]
struct Ease(f32, f32, f32, f32);

const LINEAR: Ease = Ease(0.0, 0.0, 1.0, 1.0);
const EASE: Ease = Ease(0.25, 0.1, 0.25, 1.0);
const EASE_IN: Ease = Ease(0.42, 0.0, 1.0, 1.0);
const EASE_OUT: Ease = Ease(0.0, 0.0, 0.58, 1.0);
const EASE_IN_OUT: Ease = Ease(0.42, 0.0, 0.58, 1.0);
/// Entrance spring with a little overshoot.
const SPRING: Ease = Ease(0.34, 1.56, 0.64, 1.0);
const EXIT: Ease = Ease(0.5, 0.0, 0.75, 0.0);

impl Ease {
    /// CSS `cubic-bezier(x1, y1, x2, y2)` at progress `x` (0..1).
    fn at(self, x: f32) -> f32 {
        let Ease(x1, y1, x2, y2) = self;
        let x = x.clamp(0.0, 1.0);
        let bez = |a: f32, b: f32, t: f32| 3.0 * a * t * (1.0 - t).powi(2) + 3.0 * b * t * t * (1.0 - t) + t.powi(3);
        // Newton on x(t) = x, bisection fallback.
        let mut t = x;
        for _ in 0..8 {
            let err = bez(x1, x2, t) - x;
            let d = 3.0 * x1 * (1.0 - t).powi(2) + 6.0 * (x2 - x1) * t * (1.0 - t) + 3.0 * (1.0 - x2) * t * t;
            if err.abs() < 1e-5 {
                return bez(y1, y2, t);
            }
            if d.abs() < 1e-6 {
                break;
            }
            t = (t - err / d).clamp(0.0, 1.0);
        }
        let (mut lo, mut hi) = (0.0f32, 1.0f32);
        for _ in 0..30 {
            t = (lo + hi) / 2.0;
            if bez(x1, x2, t) < x {
                lo = t;
            } else {
                hi = t;
            }
        }
        bez(y1, y2, t)
    }
}

/// A CSS transition of one value: always starts from the current value.
#[derive(Clone, Copy)]
struct Tween {
    from: f32,
    to: f32,
    start: f64,
    dur: f64,
    ease: Ease,
}

impl Tween {
    fn new(v: f32) -> Self {
        Self { from: v, to: v, start: 0.0, dur: 0.0, ease: LINEAR }
    }

    fn at(&self, now: f64) -> f32 {
        if self.dur <= 0.0 || now >= self.start + self.dur {
            return self.to;
        }
        let p = ((now - self.start) / self.dur).max(0.0) as f32;
        self.from + (self.to - self.from) * self.ease.at(p)
    }

    fn go(&mut self, to: f32, now: f64, dur: f64, ease: Ease) {
        if to == self.to && self.dur > 0.0 {
            return;
        }
        self.from = self.at(now);
        self.to = to;
        self.start = now;
        self.dur = dur;
        self.ease = ease;
    }

    fn set(&mut self, v: f32) {
        *self = Self::new(v);
    }
}

/// A CSS `@keyframes` track: (offset, value), eased per segment.
fn keyframes(frames: &[(f32, f32)], p: f32, ease: Ease) -> f32 {
    let p = p.clamp(0.0, 1.0);
    for w in frames.windows(2) {
        let ((a, va), (b, vb)) = (w[0], w[1]);
        if p <= b {
            let k = if b > a { ease.at((p - a) / (b - a)) } else { 1.0 };
            return va + (vb - va) * k;
        }
    }
    frames.last().map(|f| f.1).unwrap_or(0.0)
}

// ---------------------------------------------------------------------------
// State
// ---------------------------------------------------------------------------

pub struct Scene {
    /// `phase` in overlay.ts: what the waves do.
    phase: Phase,
    /// `data-phase` on the stage: what the CSS shows (stays during the exit).
    data_phase: Phase,
    /// The `.enter` class.
    entered: bool,
    exit_ends: Option<f64>,
    ty: Tween,
    scale: Tween,
    opacity: Tween,
    canvas_op: Tween,
    msg_op: Tween,
    msg_ty: Tween,
    /// When `data_phase` last changed (restarts the done / error keyframes).
    anim_since: f64,
    phase_since: f64,
    target_level: f32,
    level: f32,
    last_level_at: f64,
    collapse: f32,
    heights: [f32; BARS],
    glow_lvl: f32,
    /// Rotation of the conic gradient, degrees (runs while shown, 5 s per turn).
    angle: f64,
    last: Option<f64>,
    message: Option<String>,
    painter: Painter,
}

impl Default for Scene {
    fn default() -> Self {
        Self {
            phase: Phase::Hidden,
            data_phase: Phase::Hidden,
            entered: false,
            exit_ends: None,
            ty: Tween::new(26.0),
            scale: Tween::new(0.84),
            opacity: Tween::new(0.0),
            canvas_op: Tween::new(1.0),
            msg_op: Tween::new(0.0),
            msg_ty: Tween::new(4.0),
            anim_since: 0.0,
            phase_since: 0.0,
            target_level: 0.0,
            level: 0.0,
            last_level_at: 0.0,
            collapse: 0.0,
            heights: [MIN_H; BARS],
            glow_lvl: 0.0,
            angle: 0.0,
            last: None,
            message: None,
            painter: Painter::default(),
        }
    }
}

impl Scene {
    /// `setPhase` in overlay.ts. `Hidden` starts the exit animation.
    pub fn set_phase(&mut self, next: Phase, message: Option<String>, now: f64) {
        if next == Phase::Hidden {
            if self.entered {
                self.entered = false;
                self.ty.go(18.0, now, 0.26, EXIT);
                self.scale.go(0.9, now, 0.26, EXIT);
                self.opacity.go(0.0, now, 0.24, EASE_IN);
                self.exit_ends = Some(now + EXIT_SECS);
            }
            return;
        }
        if !self.entered {
            // Fresh entrance: reset the waves and replay the spring from the start state.
            self.heights = [MIN_H; BARS];
            self.level = 0.0;
            self.target_level = 0.0;
            self.collapse = if next == Phase::Transcribing { 1.0 } else { 0.0 };
            self.ty.set(26.0);
            self.scale.set(0.84);
            self.opacity.set(0.0);
            self.ty.go(0.0, now, 0.3, SPRING);
            self.scale.go(1.0, now, 0.3, SPRING);
            self.opacity.go(1.0, now, 0.2, EASE_OUT);
            self.entered = true;
            self.exit_ends = None;
            self.last = None;
        }
        if next != self.phase {
            self.phase_since = now;
        }
        if next != self.data_phase {
            self.anim_since = now;
        }
        self.phase = next;
        self.data_phase = next;
        self.message = message;
        let error = next == Phase::Error;
        self.canvas_op.go(if error { 0.0 } else { 1.0 }, now, 0.2, EASE);
        self.msg_op.go(if error { 1.0 } else { 0.0 }, now, 0.2, EASE);
        self.msg_ty.go(if error { 0.0 } else { 4.0 }, now, 0.2, EASE);
    }

    /// A new microphone level (0..1) arrived at `at`.
    pub fn set_level(&mut self, level: f32, at: f64) {
        self.target_level = level.clamp(0.0, 1.0);
        self.last_level_at = at;
    }

    /// Advances to `now`. `false` once the exit animation has finished (hide the window).
    pub fn tick(&mut self, now: f64) -> bool {
        if let Some(end) = self.exit_ends {
            if now >= end {
                self.exit_ends = None;
                self.data_phase = Phase::Hidden;
                self.phase = Phase::Hidden;
                self.glow_lvl = 0.0;
                self.message = None;
                return false;
            }
        }
        if self.data_phase == Phase::Hidden {
            return false;
        }
        let dt = self.last.map(|l| (now - l).clamp(0.0, 0.05)).unwrap_or(0.016) as f32;
        self.last = Some(now);
        let t = now as f32;

        // Level envelope: attack ~35 ms, release ~300 ms; events stopped → fall back.
        if now - self.last_level_at > 0.25 {
            self.target_level *= 0.9f32.powf(dt * 60.0);
        }
        let tau = if self.target_level > self.level { 0.035 } else { 0.3 };
        self.level += (self.target_level - self.level) * (1.0 - (-dt / tau).exp());

        let want = if matches!(self.phase, Phase::Transcribing | Phase::Done) { 1.0 } else { 0.0 };
        self.collapse += (want - self.collapse) * (1.0 - (-dt / 0.12).exp());

        // Glow follows the voice; while transcribing it breathes on its own.
        self.glow_lvl = match self.phase {
            Phase::Transcribing => 0.22 + 0.14 * (0.5 + 0.5 * (t * 4.0).sin()),
            Phase::Done => 1.0,
            _ => self.level,
        };
        self.angle = (self.angle + dt as f64 * 72.0) % 360.0;

        // Bars.
        let sweep = (((now - self.phase_since) * 0.95) % 1.5 - 0.25) as f32;
        let k_rise = 1.0 - (-dt / 0.03).exp();
        let k_fall = 1.0 - (-dt / 0.11).exp();
        let level = self.level;
        for (i, h) in self.heights.iter_mut().enumerate() {
            let fi = i as f32;
            let u = (fi + 0.5) / BARS as f32;
            let env = 0.3 + 0.7 * (std::f32::consts::PI * u).sin().powf(1.4);
            let wobble = 0.62 + 0.38 * (t * 6.3 + fi * 0.77).sin() * (t * 2.1 - fi * 0.43).cos();
            let breath = (1.0 - level) * 1.8 * (0.5 + 0.5 * (t * 2.4 - fi * 0.32).sin());
            let live = MIN_H + breath + (MAX_H - MIN_H) * level.powf(0.8) * env * wobble;
            let d = u - sweep;
            let bump = (-(d * d) / (2.0 * 0.075 * 0.075)).exp();
            let shimmer = 4.0 + 13.0 * bump;
            let target = live * (1.0 - self.collapse) + shimmer * self.collapse;
            *h += (target - *h) * if target > *h { k_rise } else { k_fall };
        }
        true
    }

    /// Draws the current state into `out` (sized WIDTH×HEIGHT × `dpr`, cleared here).
    pub fn render(&mut self, out: &mut Pixmap, dpr: f32, now: f64) {
        self.render_inner(out, dpr, now, &mut |_| {});
    }

    #[cfg(test)]
    fn render_timed(&mut self, out: &mut Pixmap, dpr: f32, now: f64, parts: &mut [std::time::Duration; 6]) {
        let start = std::time::Instant::now();
        let mut last = start;
        self.render_inner(out, dpr, now, &mut |i| {
            let t = std::time::Instant::now();
            parts[i] += t - last;
            last = t;
        });
        parts[4] += last.elapsed();
        parts[5] += start.elapsed();
    }

    fn render_inner(&mut self, out: &mut Pixmap, dpr: f32, now: f64, mark: &mut dyn FnMut(usize)) {
        let p = &mut self.painter;
        p.ensure(out.width(), out.height(), dpr);
        let Some(mut layer) = p.layer.take() else { return };
        layer.fill(Color::TRANSPARENT);
        let t = now as f32;
        let since = (now - self.anim_since) as f32;
        let error = self.data_phase == Phase::Error;
        let lvl = self.glow_lvl;

        // Glow: opacity / scale from --lvl, overridden by the done burst and error pulse.
        let mut glow_op = 0.32 + lvl * 0.6;
        let mut glow_scale = 0.98 + lvl * 0.07;
        if self.data_phase == Phase::Done && since < 0.42 {
            let q = since / 0.42;
            glow_op = keyframes(&[(0.0, 0.5), (0.3, 1.0), (1.0, 0.4)], q, EASE_OUT);
            glow_scale = keyframes(&[(0.0, glow_scale), (0.3, 1.12), (1.0, 1.0)], q, EASE_OUT);
        }
        if error {
            let q = (since % 1.2) / 1.2;
            glow_op = keyframes(&[(0.0, 0.3), (0.5, 0.75), (1.0, 0.3)], q, EASE_IN_OUT);
            glow_scale = keyframes(&[(0.0, 0.98), (0.5, 1.05), (1.0, 0.98)], q, EASE_IN_OUT);
        }
        let palette: &[Rgb] = if error { &NEON_ERROR } else { &NEON };
        let angle = self.angle as f32;
        p.glow(&mut layer, palette, angle, glow_op, glow_scale);
        mark(0);
        p.ring_and_pill(&mut layer, palette, angle, 0.75 + lvl * 0.25);
        mark(1);

        let canvas_op = self.canvas_op.at(now);
        if canvas_op > 0.003 {
            p.bars(&mut layer, &self.heights, self.collapse, t, (now - self.phase_since) as f32, canvas_op);
        }
        mark(2);
        let msg_op = self.msg_op.at(now);
        if msg_op > 0.003 {
            if let Some(msg) = self.message.as_deref() {
                p.message(&mut layer, msg, msg_op, self.msg_ty.at(now));
            }
        }
        if self.data_phase == Phase::Done && since < 0.42 {
            let q = since / 0.42;
            let op = keyframes(&[(0.0, 0.0), (0.25, 0.55), (1.0, 0.0)], q, EASE_OUT);
            let s = 0.6 + 0.55 * EASE_OUT.at(q);
            p.flash(&mut layer, op, s);
        }

        mark(3);
        let layer = &*p.layer.insert(layer);

        // The capsule's enter / exit transform (origin: bottom centre of the pill) + opacity.
        let (ty, s, op) = (self.ty.at(now), self.scale.at(now), self.opacity.at(now));
        out.fill(Color::TRANSPARENT);
        if op <= 0.002 {
            return;
        }
        let identity = ty.abs() < 0.01 && (s - 1.0).abs() < 0.0005;
        if identity && op >= 0.999 {
            out.data_mut().copy_from_slice(layer.data());
            return;
        }
        let (ox, oy) = ((PILL_X + PILL_W / 2.0) * dpr, (PILL_Y + PILL_H) * dpr);
        let tr = Transform::from_translate(-ox, -oy)
            .post_scale(s, s)
            .post_translate(ox, oy + ty * dpr);
        let paint = PixmapPaint {
            opacity: op,
            blend_mode: BlendMode::SourceOver,
            quality: if identity { FilterQuality::Nearest } else { FilterQuality::Bilinear },
        };
        out.draw_pixmap(0, 0, layer.as_ref(), &paint, tr, None);
    }

    /// Frees the drawing buffers (while hidden).
    pub fn release(&mut self) {
        self.painter = Painter::default();
    }
}

// ---------------------------------------------------------------------------
// Drawing
// ---------------------------------------------------------------------------

/// Conic colour lookup: `LUT` entries over a full turn.
const LUT: usize = 1024;

#[derive(Default)]
struct Painter {
    dpr: f32,
    layer: Option<Pixmap>,
    /// Glow, at quarter logical resolution: premultiplied RGBA f32.
    glow_buf: Vec<f32>,
    glow_tmp: Vec<f32>,
    /// Bar shadow alpha, half logical resolution.
    shadow: Vec<f32>,
    shadow_tmp: Vec<f32>,
    lut_neon: Vec<Rgb>,
    lut_error: Vec<Rgb>,
    pill: Option<PillCache>,
    text: Option<(String, f32, Option<text::Rendered>)>,
}

const GLOW_DIV: f32 = 4.0;
const GLOW_W: usize = (WIDTH / GLOW_DIV) as usize;
const GLOW_H: usize = (HEIGHT / GLOW_DIV) as usize;
/// Shadow buffer: canvas (pill box) + 10 px margin, at 1/2 logical px.
const SH_MARGIN: f32 = 10.0;
const SH_DIV: f32 = 2.0;
const SH_W: usize = ((PILL_W + 2.0 * SH_MARGIN) / SH_DIV) as usize;
const SH_H: usize = ((PILL_H + 2.0 * SH_MARGIN) / SH_DIV) as usize;

fn build_lut(stops: &[Rgb]) -> Vec<Rgb> {
    let seg = (stops.len() - 1) as f32;
    (0..LUT)
        .map(|i| {
            let f = i as f32 / LUT as f32 * seg;
            let k = (f.floor() as usize).min(stops.len() - 2);
            let w = f - k as f32;
            let (a, b) = (stops[k], stops[k + 1]);
            [a[0] + (b[0] - a[0]) * w, a[1] + (b[1] - a[1]) * w, a[2] + (b[2] - a[2]) * w]
        })
        .collect()
}

/// Signed distance to a rounded rect centred at the origin.
fn sd_round_rect(x: f32, y: f32, hx: f32, hy: f32, r: f32) -> f32 {
    let qx = x.abs() - hx + r;
    let qy = y.abs() - hy + r;
    let ox = qx.max(0.0);
    let oy = qy.max(0.0);
    (ox * ox + oy * oy).sqrt() + qx.max(qy).min(0.0) - r
}

/// CSS conic angle (0 = up, clockwise) of (dx, dy) as a turn fraction minus `from` degrees.
#[inline]
fn conic_index(dx: f32, dy: f32, from_deg: f32) -> usize {
    let a = dx.atan2(-dy) / std::f32::consts::TAU; // -0.5..0.5
    let f = (a - from_deg / 360.0).rem_euclid(1.0);
    ((f * LUT as f32) as usize).min(LUT - 1)
}

/// erfc approximation (Abramowitz–Stegun 7.1.26), for x >= 0.
fn erfc(x: f32) -> f32 {
    let t = 1.0 / (1.0 + 0.327_591_1 * x);
    let y = t * (0.254_829_6 + t * (-0.284_496_7 + t * (1.421_413_8 + t * (-1.453_152 + t * 1.061_405_4))));
    y * (-x * x).exp()
}

/// Three box blurs ≈ gaussian of `sigma` (in buffer px), on interleaved `ch` channels.
fn blur(buf: &mut [f32], tmp: &mut Vec<f32>, w: usize, h: usize, ch: usize, sigma: f32) {
    if sigma < 0.3 {
        return;
    }
    let size = ((12.0 * sigma * sigma / 3.0 + 1.0).sqrt()).round().max(1.0) as usize;
    let r = (size / 2).max(1);
    tmp.resize(buf.len(), 0.0);
    for _ in 0..3 {
        box_pass(buf, tmp, w, h, ch, r, true);
        box_pass(tmp, buf, w, h, ch, r, false);
    }
}

fn box_pass(src: &[f32], dst: &mut [f32], w: usize, h: usize, ch: usize, r: usize, horizontal: bool) {
    let (n, lines) = if horizontal { (w, h) } else { (h, w) };
    let idx = |line: usize, i: usize| if horizontal { (line * w + i) * ch } else { (i * w + line) * ch };
    let norm = 1.0 / (2 * r + 1) as f32;
    let mut acc = [0f32; 4];
    for line in 0..lines {
        acc[..ch].fill(0.0);
        for i in 0..=r.min(n - 1) {
            let s = idx(line, i);
            for c in 0..ch {
                acc[c] += src[s + c];
            }
        }
        for i in 0..n {
            let d = idx(line, i);
            for c in 0..ch {
                dst[d + c] = acc[c] * norm;
            }
            if i + r + 1 < n {
                let s = idx(line, i + r + 1);
                for c in 0..ch {
                    acc[c] += src[s + c];
                }
            }
            if i >= r {
                let s = idx(line, i - r);
                for c in 0..ch {
                    acc[c] -= src[s + c];
                }
            }
        }
    }
}

#[inline]
fn over(px: &mut [u8], r: f32, g: f32, b: f32, a: f32) {
    // `px` premultiplied RGBA8; (r, g, b) premultiplied 0..255, a 0..1.
    let k = 1.0 - a;
    px[0] = (r + px[0] as f32 * k).min(255.0) as u8;
    px[1] = (g + px[1] as f32 * k).min(255.0) as u8;
    px[2] = (b + px[2] as f32 * k).min(255.0) as u8;
    px[3] = (a * 255.0 + px[3] as f32 * k).min(255.0) as u8;
}

fn rounded_rect(pb: &mut PathBuilder, x: f32, y: f32, w: f32, h: f32, r: f32) {
    let r = r.min(w / 2.0).min(h / 2.0);
    let k = r * 0.552_284_8;
    pb.move_to(x + r, y);
    pb.line_to(x + w - r, y);
    pb.cubic_to(x + w - r + k, y, x + w, y + r - k, x + w, y + r);
    pb.line_to(x + w, y + h - r);
    pb.cubic_to(x + w, y + h - r + k, x + w - r + k, y + h, x + w - r, y + h);
    pb.line_to(x + r, y + h);
    pb.cubic_to(x + r - k, y + h, x, y + h - r + k, x, y + h - r);
    pb.line_to(x, y + r);
    pb.cubic_to(x, y + r - k, x + r - k, y, x + r, y);
    pb.close();
}

struct PillPixel {
    idx: u32,
    /// Ring coverage (before its opacity), pill coverage.
    ring: f32,
    pill: f32,
    /// Conic angle as a turn fraction (unrotated).
    frac: f32,
    /// Pill colour (black + inset glow), premultiplied 0..255.
    rgb: [f32; 3],
}

struct PillCache {
    dpr: f32,
    w: usize,
    pixels: Vec<PillPixel>,
}

impl PillCache {
    fn new(dpr: f32, w: usize, h: usize) -> Self {
        let (cx, cy) = (PILL_X + PILL_W / 2.0, PILL_Y + PILL_H / 2.0);
        let (hx, hy) = (PILL_W / 2.0, PILL_H / 2.0);
        let x0 = ((PILL_X - 3.0) * dpr).floor().max(0.0) as usize;
        let x1 = (((PILL_X + PILL_W + 3.0) * dpr).ceil() as usize).min(w);
        let y0 = ((PILL_Y - 3.0) * dpr).floor().max(0.0) as usize;
        let y1 = (((PILL_Y + PILL_H + 3.0) * dpr).ceil() as usize).min(h);
        let inset_sigma = 9.0 * std::f32::consts::SQRT_2;
        let mut pixels = Vec::new();
        for py in y0..y1 {
            let y = (py as f32 + 0.5) / dpr - cy;
            for px in x0..x1 {
                let x = (px as f32 + 0.5) / dpr - cx;
                let d = sd_round_rect(x, y, hx, hy, PILL_R);
                let outer = (0.5 - (d - 1.5) * dpr).clamp(0.0, 1.0);
                if outer <= 0.0 {
                    continue;
                }
                let pill = (0.5 - d * dpr).clamp(0.0, 1.0);
                // Share of a gaussian (σ 9) centred here that falls outside the pill.
                let inset = 0.12 * 0.5 * erfc((-d).max(0.0) / inset_sigma) * pill;
                let a = x.atan2(-y) / std::f32::consts::TAU;
                pixels.push(PillPixel {
                    idx: (py * w + px) as u32,
                    ring: outer - pill,
                    pill,
                    frac: a.rem_euclid(1.0),
                    rgb: [VIOLET[0] * inset, VIOLET[1] * inset, VIOLET[2] * inset],
                });
            }
        }
        Self { dpr, w, pixels }
    }
}

impl Painter {
    fn ensure(&mut self, w: u32, h: u32, dpr: f32) {
        let fits = self.layer.as_ref().is_some_and(|l| l.width() == w && l.height() == h);
        if !fits || self.dpr != dpr {
            self.layer = Pixmap::new(w, h);
            self.dpr = dpr;
            self.text = None;
        }
        if self.lut_neon.is_empty() {
            self.lut_neon = build_lut(&NEON);
            self.lut_error = build_lut(&NEON_ERROR);
        }
    }

    /// `.glow`: the conic gradient on the pill box grown by 3 px (radius 35),
    /// scaled by `scale` about its centre, blurred (σ 16 px), at `opacity`.
    fn glow(&mut self, layer: &mut Pixmap, palette: &[Rgb], angle: f32, opacity: f32, scale: f32) {
        let (cx, cy) = (PILL_X + PILL_W / 2.0, PILL_Y + PILL_H / 2.0);
        let (hx, hy, r) = (PILL_W / 2.0 + 3.0, PILL_H / 2.0 + 3.0, 35.0);
        self.glow_buf.resize(GLOW_W * GLOW_H * 4, 0.0);
        let lut = if palette.len() == NEON_ERROR.len() { &self.lut_error } else { &self.lut_neon };
        let aa = GLOW_DIV / scale;
        for j in 0..GLOW_H {
            for i in 0..GLOW_W {
                let x = (i as f32 + 0.5) * GLOW_DIV - cx;
                let y = (j as f32 + 0.5) * GLOW_DIV - cy;
                let (lx, ly) = (x / scale, y / scale);
                let d = sd_round_rect(lx, ly, hx, hy, r);
                let cov = (0.5 - d / aa).clamp(0.0, 1.0);
                let o = (j * GLOW_W + i) * 4;
                if cov <= 0.0 {
                    self.glow_buf[o..o + 4].fill(0.0);
                    continue;
                }
                let c = lut[conic_index(lx, ly, angle)];
                self.glow_buf[o] = c[0] * cov;
                self.glow_buf[o + 1] = c[1] * cov;
                self.glow_buf[o + 2] = c[2] * cov;
                self.glow_buf[o + 3] = cov;
            }
        }
        blur(&mut self.glow_buf, &mut self.glow_tmp, GLOW_W, GLOW_H, 4, 16.0 * scale / GLOW_DIV);
        // Bilinear upscale straight into the (still empty) layer: the blurred glow
        // is smooth, and writing beats blending a 4× bicubic resample by ~20×.
        let (w, h) = (layer.width() as usize, layer.height() as usize);
        let k = 1.0 / (GLOW_DIV * self.dpr);
        let cols: Vec<(usize, usize, f32)> = (0..w)
            .map(|x| {
                let u = ((x as f32 + 0.5) * k - 0.5).clamp(0.0, (GLOW_W - 1) as f32);
                let i0 = u.floor() as usize;
                (i0, (i0 + 1).min(GLOW_W - 1), u - i0 as f32)
            })
            .collect();
        let mut row = vec![0f32; GLOW_W * 4];
        let data = layer.data_mut();
        for y in 0..h {
            let v = ((y as f32 + 0.5) * k - 0.5).clamp(0.0, (GLOW_H - 1) as f32);
            let j0 = v.floor() as usize;
            let j1 = (j0 + 1).min(GLOW_H - 1);
            let fy = v - j0 as f32;
            let (r0, r1) = (&self.glow_buf[j0 * GLOW_W * 4..][..GLOW_W * 4], &self.glow_buf[j1 * GLOW_W * 4..][..GLOW_W * 4]);
            for ((o, a), b) in row.iter_mut().zip(r0).zip(r1) {
                *o = (a + (b - a) * fy) * opacity;
            }
            let line = &mut data[y * w * 4..][..w * 4];
            for (px, &(i0, i1, fx)) in line.chunks_exact_mut(4).zip(&cols) {
                let (a, b) = (&row[i0 * 4..i0 * 4 + 4], &row[i1 * 4..i1 * 4 + 4]);
                let al = (a[3] + (b[3] - a[3]) * fx).clamp(0.0, 1.0) * 255.0;
                px[3] = al as u8;
                for c in 0..3 {
                    px[c] = ((a[c] + (b[c] - a[c]) * fx).min(al)) as u8;
                }
            }
        }
    }

    /// `.ring` (1.5 px conic border around the pill) and `.pill` (black, with an
    /// inset violet glow: rgba(168,85,247,.12) blurred 18 px). The geometry is
    /// static, so coverage / colour / conic angle per pixel are computed once per
    /// scale; each frame only rotates the ring colours and composites.
    fn ring_and_pill(&mut self, layer: &mut Pixmap, palette: &[Rgb], angle: f32, ring_op: f32) {
        let w = layer.width() as usize;
        if self.pill.as_ref().is_none_or(|c| c.dpr != self.dpr || c.w != w) {
            self.pill = Some(PillCache::new(self.dpr, w, layer.height() as usize));
        }
        let lut = if palette.len() == NEON_ERROR.len() { &self.lut_error } else { &self.lut_neon };
        let Some(cache) = self.pill.as_ref() else { return };
        let rot = angle / 360.0;
        let data = layer.data_mut();
        for px in &cache.pixels {
            let ring = px.ring * ring_op;
            let (mut r, mut g, mut b) = (px.rgb[0], px.rgb[1], px.rgb[2]);
            if ring > 0.0 {
                let f = (px.frac - rot).rem_euclid(1.0);
                let c = lut[((f * LUT as f32) as usize).min(LUT - 1)];
                r += c[0] * ring;
                g += c[1] * ring;
                b += c[2] * ring;
            }
            let o = px.idx as usize * 4;
            over(&mut data[o..o + 4], r, g, b, ring + px.pill);
        }
    }

    /// The sound-wave bars (canvas `draw()` in overlay.ts), with their soft shadow.
    fn bars(&mut self, layer: &mut Pixmap, heights: &[f32; BARS], collapse: f32, t: f32, since: f32, canvas_op: f32) {
        let dpr = self.dpr;
        let total = BARS as f32 * BAR_W + (BARS - 1) as f32 * GAP;
        let x0 = (PILL_W - total) / 2.0;
        let mid = PILL_H / 2.0;
        let sweep = (since * 0.95) % 1.5 - 0.25;
        let alpha = |i: usize| {
            let u = (i as f32 + 0.5) / BARS as f32;
            let d = u - sweep;
            let bump = (-(d * d) / (2.0 * 0.075 * 0.075)).exp();
            (1.0 - collapse * (0.62 - 0.62 * bump)) * canvas_op
        };

        // Shadow (shadowBlur 8 → σ 4 px, rgba(196,120,255,.55)) at half resolution.
        self.shadow.clear();
        self.shadow.resize(SH_W * SH_H, 0.0);
        for (i, &h) in heights.iter().enumerate() {
            let h = h.max(MIN_H);
            let a = alpha(i);
            let bx = x0 + i as f32 * (BAR_W + GAP) + SH_MARGIN;
            let (by0, by1) = (mid - h / 2.0 + SH_MARGIN, mid + h / 2.0 + SH_MARGIN);
            let (cx0, cx1) = ((bx / SH_DIV) as usize, (((bx + BAR_W) / SH_DIV).ceil() as usize).min(SH_W));
            let (cy0, cy1) = ((by0 / SH_DIV) as usize, ((by1 / SH_DIV).ceil() as usize).min(SH_H));
            for cy in cy0..cy1 {
                let oy = ((cy as f32 + 1.0) * SH_DIV).min(by1) - (cy as f32 * SH_DIV).max(by0);
                for cx in cx0..cx1 {
                    let ox = ((cx as f32 + 1.0) * SH_DIV).min(bx + BAR_W) - (cx as f32 * SH_DIV).max(bx);
                    let cov = (ox.max(0.0) * oy.max(0.0)) / (SH_DIV * SH_DIV);
                    let v = &mut self.shadow[cy * SH_W + cx];
                    *v = (*v + cov * a).min(1.0);
                }
            }
        }
        blur(&mut self.shadow, &mut self.shadow_tmp, SH_W, SH_H, 1, 4.0 / SH_DIV);
        {
            let w = layer.width() as usize;
            let (cx, cy) = (PILL_X + PILL_W / 2.0, PILL_Y + PILL_H / 2.0);
            let data = layer.data_mut();
            // Only where the bars (+ blur reach) are.
            let reach = heights.iter().fold(MIN_H, |m, &h| m.max(h)) / 2.0 + 3.0 * 4.0;
            let px0 = ((PILL_X + x0 - 12.0) * dpr) as usize;
            let px1 = ((PILL_X + x0 + total + 12.0) * dpr) as usize;
            let py0 = ((PILL_Y + (mid - reach).max(0.0)) * dpr) as usize;
            let py1 = ((PILL_Y + (mid + reach).min(PILL_H)) * dpr) as usize;
            for py in py0..py1 {
                let ly = (py as f32 + 0.5) / dpr;
                let sy = (ly - PILL_Y + SH_MARGIN) / SH_DIV - 0.5;
                let (j0, fy) = (sy.floor(), sy - sy.floor());
                for px in px0..px1 {
                    let lx = (px as f32 + 0.5) / dpr;
                    let sx = (lx - PILL_X + SH_MARGIN) / SH_DIV - 0.5;
                    let (i0, fx) = (sx.floor(), sx - sx.floor());
                    let get = |i: f32, j: f32| {
                        if i < 0.0 || j < 0.0 || i as usize >= SH_W || j as usize >= SH_H {
                            0.0
                        } else {
                            self.shadow[j as usize * SH_W + i as usize]
                        }
                    };
                    let v = get(i0, j0) * (1.0 - fx) * (1.0 - fy)
                        + get(i0 + 1.0, j0) * fx * (1.0 - fy)
                        + get(i0, j0 + 1.0) * (1.0 - fx) * fy
                        + get(i0 + 1.0, j0 + 1.0) * fx * fy;
                    if v < 0.002 {
                        continue;
                    }
                    // Clipped by the pill (overflow: hidden).
                    let d = sd_round_rect(lx - cx, ly - cy, PILL_W / 2.0, PILL_H / 2.0, PILL_R);
                    let a = v * 0.55 * (0.5 - d * dpr).clamp(0.0, 1.0);
                    let o = (py * w + px) * 4;
                    over(&mut data[o..o + 4], SHADOW[0] * a, SHADOW[1] * a, SHADOW[2] * a, a);
                }
            }
        }

        // Bars: neon gradient (two colour cycles over 2·W, scrolled → seamless motion).
        let shift = (t * 38.0) % PILL_W;
        let stops: Vec<GradientStop> = (0..=10)
            .map(|j| {
                let c = COLORS[j % COLORS.len()];
                GradientStop::new(j as f32 / 10.0, Color::from_rgba8(c[0] as u8, c[1] as u8, c[2] as u8, 255))
            })
            .collect();
        let Some(base) = LinearGradient::new(
            Point::from_xy(-shift, 0.0),
            Point::from_xy(2.0 * PILL_W - shift, 0.0),
            stops,
            SpreadMode::Pad,
            Transform::identity(),
        ) else {
            return;
        };
        let to_layer = Transform::from_translate(PILL_X, PILL_Y).post_scale(dpr, dpr);
        for (i, &h) in heights.iter().enumerate() {
            let h = h.max(MIN_H);
            let mut pb = PathBuilder::new();
            rounded_rect(&mut pb, x0 + i as f32 * (BAR_W + GAP), mid - h / 2.0, BAR_W, h, BAR_W / 2.0);
            let Some(path) = pb.finish() else { continue };
            let mut shader: Shader = base.clone();
            shader.apply_opacity(alpha(i));
            let paint = Paint {
                shader,
                anti_alias: true,
                ..Paint::default()
            };
            layer.fill_path(&path, &paint, FillRule::Winding, to_layer, None);
        }
    }

    /// `.message`: 13 px / 500, #ffc2cd, centred, ellipsised at 236 px.
    fn message(&mut self, layer: &mut Pixmap, msg: &str, opacity: f32, ty: f32) {
        let dpr = self.dpr;
        let stale = !matches!(&self.text, Some((m, d, _)) if m == msg && *d == dpr);
        if stale {
            let rendered = text::render(msg, 13.0, dpr, (PILL_W - 44.0) * dpr, MESSAGE);
            self.text = Some((msg.to_string(), dpr, rendered));
        }
        let Some((_, _, Some(r))) = &self.text else { return };
        let line_h = 13.0 * 1.25;
        let x = (PILL_X + PILL_W / 2.0) * dpr - r.pixmap.width() as f32 / 2.0;
        let y = (PILL_Y + PILL_H / 2.0 - line_h / 2.0 + ty) * dpr;
        let paint = PixmapPaint {
            opacity,
            blend_mode: BlendMode::SourceOver,
            quality: FilterQuality::Bilinear,
        };
        layer.draw_pixmap(0, 0, r.pixmap.as_ref(), &paint, Transform::from_translate(x.round(), y.round()), None);
    }

    /// `.flash`: radial white burst (closest-side ellipse of the 284×68 box), screen-blended.
    fn flash(&self, layer: &mut Pixmap, opacity: f32, scale: f32) {
        if opacity <= 0.002 {
            return;
        }
        let dpr = self.dpr;
        let (cx, cy) = ((PILL_X + PILL_W / 2.0) * dpr, (PILL_Y + PILL_H / 2.0) * dpr);
        let (rx, ry) = (142.0 * scale * dpr, 34.0 * scale * dpr);
        let stops = vec![
            GradientStop::new(0.0, Color::from_rgba(1.0, 1.0, 1.0, 0.9 * opacity).unwrap_or(Color::WHITE)),
            GradientStop::new(1.0, Color::from_rgba(1.0, 1.0, 1.0, 0.0).unwrap_or(Color::TRANSPARENT)),
        ];
        let tr = Transform::from_translate(-cx, -cy)
            .post_scale(1.0, ry / rx)
            .post_translate(cx, cy);
        let Some(shader) = RadialGradient::new(Point::from_xy(cx, cy), Point::from_xy(cx, cy), rx, stops, SpreadMode::Pad, tr)
        else {
            return;
        };
        let Some(rect) = Rect::from_xywh(cx - rx, cy - ry, 2.0 * rx, 2.0 * ry) else { return };
        let paint = Paint {
            shader,
            blend_mode: BlendMode::Screen,
            anti_alias: true,
            ..Paint::default()
        };
        layer.fill_rect(rect, &paint, Transform::identity(), None);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bezier_matches_css() {
        assert!((EASE_OUT.at(0.5) - 0.684).abs() < 0.01);
        assert!((EASE_IN.at(0.5) - 0.315).abs() < 0.01);
        assert!(SPRING.at(0.6) > 1.0, "spring overshoots");
        assert!((LINEAR.at(0.3) - 0.3).abs() < 1e-3);
    }

    #[test]
    fn exit_finishes() {
        let mut s = Scene::default();
        s.set_phase(Phase::Recording, None, 0.0);
        assert!(s.tick(0.1));
        s.set_phase(Phase::Hidden, None, 1.0);
        assert!(s.tick(1.2));
        assert!(!s.tick(1.0 + EXIT_SECS + 0.01));
    }

    /// `cargo test --release --lib overlay_perf -- --ignored --nocapture`
    #[test]
    #[ignore]
    fn overlay_perf() {
        let mut s = Scene::default();
        let dpr = 2.0;
        let mut out = Pixmap::new((WIDTH * dpr) as u32, (HEIGHT * dpr) as u32).unwrap();
        s.set_phase(Phase::Recording, None, 0.0);
        let mut parts = [std::time::Duration::ZERO; 6];
        let n = 120;
        for k in 0..n + 30 {
            let now = k as f64 / 60.0;
            s.set_level(0.7, now);
            s.tick(now);
            if k >= 30 {
                s.render_timed(&mut out, dpr, now, &mut parts);
            }
        }
        let names = ["glow", "ring+pill", "bars", "msg+flash", "composite", "total"];
        for (n_, d) in names.iter().zip(parts) {
            eprintln!("{n_:>10}: {:?}/frame", d / n);
        }
    }

    /// Dumps frames to PNG for eyeballing against the WebView reference:
    /// `cargo test --lib overlay_frames -- --ignored` → $TMPDIR/pippo-overlay-*.png
    #[test]
    #[ignore]
    fn overlay_frames() {
        let dir = std::env::temp_dir();
        let shots: &[(&str, Phase, f64, f32, Option<&str>)] = &[
            ("enter", Phase::Recording, 0.08, 0.5, None),
            ("recording-quiet", Phase::Recording, 1.0, 0.05, None),
            ("recording-loud", Phase::Recording, 1.4, 0.85, None),
            ("transcribing", Phase::Transcribing, 1.0, 0.0, None),
            ("done", Phase::Done, 0.12, 0.0, None),
            ("error", Phase::Error, 0.6, 0.0, Some("Нет доступа к микрофону")),
        ];
        for &(name, phase, at, level, msg) in shots {
            let mut s = Scene::default();
            let dpr = 2.0;
            let mut out = Pixmap::new((WIDTH * dpr) as u32, (HEIGHT * dpr) as u32).unwrap();
            if phase != Phase::Recording {
                s.set_phase(Phase::Recording, None, 0.0);
                for k in 0..30 {
                    s.set_level(0.6, k as f64 / 60.0);
                    s.tick(k as f64 / 60.0);
                }
            }
            let t0 = 0.5;
            s.set_phase(phase, msg.map(str::to_string), t0);
            let frames = (at * 60.0) as usize;
            for k in 0..=frames {
                let now = t0 + k as f64 / 60.0;
                s.set_level(level, now);
                s.tick(now);
            }
            let started = std::time::Instant::now();
            s.render(&mut out, dpr, t0 + at);
            eprintln!("{name}: render {:?}", started.elapsed());
            // Over a dark backdrop like the demo page.
            let mut bg = Pixmap::new(out.width(), out.height()).unwrap();
            bg.fill(Color::from_rgba8(0x1a, 0x1a, 0x1f, 255));
            bg.draw_pixmap(0, 0, out.as_ref(), &PixmapPaint::default(), Transform::identity(), None);
            bg.save_png(dir.join(format!("pippo-overlay-{name}.png"))).unwrap();
        }
    }
}
