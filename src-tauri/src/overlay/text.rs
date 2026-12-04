//! The overlay's one line of text (error messages), drawn from the system UI font's
//! outlines. The font file is read only while a message is rendered and dropped
//! right after; the result is cached as a small pixmap by the scene.

use tiny_skia::{Color, FillRule, Paint, PathBuilder, Pixmap, Transform};
use ttf_parser::{Face, GlyphId, OutlineBuilder, Tag};

pub struct Rendered {
    pub pixmap: Pixmap,
}

fn font_files() -> Vec<std::path::PathBuf> {
    #[cfg(target_os = "macos")]
    {
        vec!["/System/Library/Fonts/SFNS.ttf".into(), "/System/Library/Fonts/Helvetica.ttc".into()]
    }
    #[cfg(windows)]
    {
        let dir = std::path::PathBuf::from(std::env::var_os("WINDIR").unwrap_or_else(|| "C:\\Windows".into())).join("Fonts");
        vec![dir.join("SegUIVar.ttf"), dir.join("segoeui.ttf"), dir.join("arial.ttf")]
    }
    #[cfg(not(any(target_os = "macos", windows)))]
    {
        vec!["/usr/share/fonts/truetype/dejavu/DejaVuSans.ttf".into()]
    }
}

struct Outline<'a> {
    pb: &'a mut PathBuilder,
    x: f32,
    y: f32,
    k: f32,
}

impl OutlineBuilder for Outline<'_> {
    fn move_to(&mut self, x: f32, y: f32) {
        self.pb.move_to(self.x + x * self.k, self.y - y * self.k);
    }
    fn line_to(&mut self, x: f32, y: f32) {
        self.pb.line_to(self.x + x * self.k, self.y - y * self.k);
    }
    fn quad_to(&mut self, x1: f32, y1: f32, x: f32, y: f32) {
        self.pb
            .quad_to(self.x + x1 * self.k, self.y - y1 * self.k, self.x + x * self.k, self.y - y * self.k);
    }
    fn curve_to(&mut self, x1: f32, y1: f32, x2: f32, y2: f32, x: f32, y: f32) {
        self.pb.cubic_to(
            self.x + x1 * self.k,
            self.y - y1 * self.k,
            self.x + x2 * self.k,
            self.y - y2 * self.k,
            self.x + x * self.k,
            self.y - y * self.k,
        );
    }
    fn close(&mut self) {
        self.pb.close();
    }
}

/// `text` at `size_px` (CSS px) × `dpr`, weight 500, letter-spacing 0.01em,
/// line-height 1.25, ellipsised to `max_w` device px.
pub fn render(text: &str, size_px: f32, dpr: f32, max_w: f32, rgb: [f32; 3]) -> Option<Rendered> {
    let data = font_files().into_iter().find_map(|p| std::fs::read(p).ok())?;
    let mut face = match Face::parse(&data, 0) {
        Ok(f) => f,
        Err(e) => {
            tracing::warn!("overlay font: {e}");
            return None;
        }
    };
    let _ = face.set_variation(Tag::from_bytes(b"wght"), 500.0);
    let _ = face.set_variation(Tag::from_bytes(b"opsz"), size_px);
    let k = size_px * dpr / face.units_per_em() as f32;
    let spacing = 0.01 * size_px * dpr;
    let glyph = |c: char| face.glyph_index(c).or_else(|| face.glyph_index('?')).unwrap_or(GlyphId(0));
    let advance = |g: GlyphId| face.glyph_hor_advance(g).unwrap_or(0) as f32 * k + spacing;

    let mut glyphs: Vec<GlyphId> = text.chars().map(glyph).collect();
    let width = |gs: &[GlyphId]| gs.iter().map(|&g| advance(g)).sum::<f32>();
    if width(&glyphs) > max_w {
        let dots = glyph('…');
        while !glyphs.is_empty() && width(&glyphs) + advance(dots) > max_w {
            glyphs.pop();
        }
        glyphs.push(dots);
    }
    let w = width(&glyphs).ceil().max(1.0);
    let line_h = (size_px * 1.25 * dpr).ceil();
    // CSS half-leading: the ascent+descent box is centred in the line box.
    let (asc, desc) = (face.ascender() as f32 * k, face.descender() as f32 * k);
    let baseline = (line_h - (asc - desc)) / 2.0 + asc;

    let mut pb = PathBuilder::new();
    let mut x = 0.0;
    for &g in &glyphs {
        let mut o = Outline { pb: &mut pb, x, y: baseline, k };
        let _ = face.outline_glyph(g, &mut o);
        x += advance(g);
    }
    let path = pb.finish()?;
    let mut pixmap = Pixmap::new(w as u32 + 2, line_h as u32)?;
    let mut paint = Paint::default();
    paint.set_color(Color::from_rgba8(rgb[0] as u8, rgb[1] as u8, rgb[2] as u8, 255));
    paint.anti_alias = true;
    pixmap.fill_path(&path, &paint, FillRule::Winding, Transform::from_translate(1.0, 0.0), None);
    Some(Rendered { pixmap })
}

#[cfg(test)]
mod tests {
    #[test]
    fn renders_cyrillic() {
        let r = super::render("Нет доступа к микрофону", 13.0, 2.0, 472.0, [255.0, 194.0, 205.0]);
        let r = r.expect("rendered");
        assert!(r.pixmap.width() > 100, "width {}", r.pixmap.width());
        assert!(r.pixmap.data().chunks(4).any(|p| p[3] > 200));
    }
}
