//! Text shaping and drawing (shared with Glass Island and Glass Widgets).
//!
//! Text is shaped with rustybuzz (so Urdu, Arabic, Hindi and other scripts
//! join correctly), split across fallback fonts per character, ordered with
//! the Unicode bidi algorithm, and drawn as anti-aliased outlines with
//! tiny-skia. Finished lines are cached as small images, so a song title is
//! only drawn once.

use rustybuzz::ttf_parser::{GlyphId, OutlineBuilder};
use rustybuzz::{Direction, Face, UnicodeBuffer};
use std::collections::HashMap;
use std::rc::Rc;
use tiny_skia::{FillRule, Paint, PathBuilder, Pixmap, Transform};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Weight {
    Regular,
    Semibold,
    Light,
}

pub struct FontSet {
    /// First font is the main one for this weight; the rest are fallbacks.
    regular: Vec<Face<'static>>,
    semibold: Vec<Face<'static>>,
    light: Vec<Face<'static>>,
}

/// A line of text drawn into a small image. `baseline` and `left` say where
/// the text origin sits inside the image.
pub struct TextImage {
    pub pix: Option<Pixmap>,
    pub width: f32,
    pub left: i32,
    pub baseline: i32,
}

#[derive(Hash, PartialEq, Eq, Clone)]
struct Key {
    text: String,
    size: u32,
    weight: Weight,
    rgba: u32,
    max: i32,
}

pub struct TextEngine {
    fonts: FontSet,
    cache: HashMap<Key, Rc<TextImage>>,
}

struct Glyph {
    font: usize,
    id: u16,
    x: f32,
    y: f32,
}

impl FontSet {
    /// Builds a font set from font file bytes and collection indices. Font data
    /// is kept for the life of the app. Fonts that fail to parse are skipped.
    pub fn new(regular: Vec<(Vec<u8>, u32)>, semibold: Vec<(Vec<u8>, u32)>, light: Vec<(Vec<u8>, u32)>) -> FontSet {
        let leak = |l: Vec<(Vec<u8>, u32)>| -> Vec<(&'static [u8], u32)> {
            l.into_iter().map(|(d, i)| (&*Box::leak(d.into_boxed_slice()), i)).collect()
        };
        FontSet::from_static(leak(regular), leak(semibold), leak(light))
    }

    /// Same as `new`, for font data that already lives for the whole app
    /// (on Windows the font files are memory-mapped, so a large fallback font
    /// only costs memory for the parts that are used).
    pub fn from_static(regular: Vec<(&'static [u8], u32)>, semibold: Vec<(&'static [u8], u32)>, light: Vec<(&'static [u8], u32)>) -> FontSet {
        fn load(list: Vec<(&'static [u8], u32)>) -> Vec<Face<'static>> {
            list.into_iter().filter_map(|(data, idx)| Face::from_slice(data, idx)).collect()
        }
        let regular = load(regular);
        let mut semibold = load(semibold);
        if semibold.is_empty() {
            semibold = regular.clone();
        }
        let mut light = load(light);
        if light.is_empty() {
            light = regular.clone();
        }
        FontSet { regular, semibold, light }
    }

    pub fn is_empty(&self) -> bool {
        self.regular.is_empty()
    }

    fn chain(&self, w: Weight) -> &[Face<'static>] {
        match w {
            Weight::Regular => &self.regular,
            Weight::Semibold => &self.semibold,
            Weight::Light => &self.light,
        }
    }
}

fn pick_font(chain: &[Face<'static>], fallbacks: &[Face<'static>], c: char) -> usize {
    if c.is_whitespace() || c.is_control() {
        return 0;
    }
    for (i, f) in chain.iter().enumerate() {
        if f.glyph_index(c).is_some() {
            return i;
        }
    }
    for (i, f) in fallbacks.iter().enumerate().skip(1) {
        if f.glyph_index(c).is_some() {
            return chain.len() + i - 1;
        }
    }
    0
}

/// Marks and joiners stay with the font of the letter before them.
fn sticks_to_previous(c: char) -> bool {
    matches!(c as u32, 0x0300..=0x036F | 0x064B..=0x065F | 0x0670 | 0x06D6..=0x06ED | 0x0900..=0x0903
        | 0x093A..=0x094F | 0x200C | 0x200D | 0xFE00..=0xFE0F | 0x1F3FB..=0x1F3FF)
}

struct PathSink {
    pb: PathBuilder,
    s: f32,
    x: f32,
    y: f32,
}

impl OutlineBuilder for PathSink {
    fn move_to(&mut self, x: f32, y: f32) {
        self.pb.move_to(self.x + x * self.s, self.y - y * self.s);
    }
    fn line_to(&mut self, x: f32, y: f32) {
        self.pb.line_to(self.x + x * self.s, self.y - y * self.s);
    }
    fn quad_to(&mut self, x1: f32, y1: f32, x: f32, y: f32) {
        self.pb
            .quad_to(self.x + x1 * self.s, self.y - y1 * self.s, self.x + x * self.s, self.y - y * self.s);
    }
    fn curve_to(&mut self, x1: f32, y1: f32, x2: f32, y2: f32, x: f32, y: f32) {
        self.pb.cubic_to(
            self.x + x1 * self.s,
            self.y - y1 * self.s,
            self.x + x2 * self.s,
            self.y - y2 * self.s,
            self.x + x * self.s,
            self.y - y * self.s,
        );
    }
    fn close(&mut self) {
        self.pb.close();
    }
}

impl TextEngine {
    pub fn new(fonts: FontSet) -> TextEngine {
        TextEngine { fonts, cache: HashMap::new() }
    }

    fn face(&self, w: Weight, i: usize) -> &Face<'static> {
        let chain = self.fonts.chain(w);
        if i < chain.len() {
            &chain[i]
        } else {
            &self.fonts.regular[i - chain.len() + 1]
        }
    }

    /// Shapes one line; returns glyphs in visual order and the total advance,
    /// in pixels at `size`.
    fn shape(&self, text: &str, size: f32, w: Weight) -> (Vec<Glyph>, f32) {
        let mut out = Vec::new();
        if self.fonts.is_empty() || text.is_empty() {
            return (out, 0.0);
        }
        let chain = self.fonts.chain(w);
        let fallbacks = &self.fonts.regular;
        let bidi = unicode_bidi::BidiInfo::new(text, None);
        let mut pen = 0.0f32;
        for para in &bidi.paragraphs {
            let line = para.range.clone();
            let (levels, runs) = bidi.visual_runs(para, line);
            for run in runs {
                if run.is_empty() {
                    continue;
                }
                let rtl = levels[run.start].is_rtl();
                // Split the bidi run into pieces that use one font each (logical order).
                let mut pieces: Vec<(usize, std::ops::Range<usize>)> = Vec::new();
                let slice = &text[run.clone()];
                let mut cur_font = usize::MAX;
                let mut start = run.start;
                for (off, c) in slice.char_indices() {
                    let idx = run.start + off;
                    let f = if cur_font != usize::MAX && (sticks_to_previous(c) || c.is_whitespace()) {
                        cur_font
                    } else {
                        pick_font(chain, fallbacks, c)
                    };
                    if f != cur_font {
                        if cur_font != usize::MAX && idx > start {
                            pieces.push((cur_font, start..idx));
                        }
                        cur_font = f;
                        start = idx;
                    }
                }
                if cur_font != usize::MAX {
                    pieces.push((cur_font, start..run.end));
                }
                if rtl {
                    pieces.reverse();
                }
                for (fi, range) in pieces {
                    let face = self.face(w, fi);
                    let scale = size / face.units_per_em() as f32;
                    let mut buf = UnicodeBuffer::new();
                    buf.push_str(&text[range]);
                    buf.set_direction(if rtl { Direction::RightToLeft } else { Direction::LeftToRight });
                    buf.guess_segment_properties();
                    let shaped = rustybuzz::shape(face, &[], buf);
                    for (info, pos) in shaped.glyph_infos().iter().zip(shaped.glyph_positions()) {
                        out.push(Glyph {
                            font: fi,
                            id: info.glyph_id as u16,
                            x: pen + pos.x_offset as f32 * scale,
                            y: -(pos.y_offset as f32) * scale,
                        });
                        pen += pos.x_advance as f32 * scale;
                    }
                }
            }
        }
        (out, pen)
    }

    /// Width of a line in the same units as `size`.
    pub fn measure(&self, text: &str, size: f32, w: Weight) -> f32 {
        self.shape(text, size, w).1
    }

    /// Cuts the text with an ellipsis so it fits in `max` (same units as `size`).
    pub fn fit(&self, text: &str, size: f32, w: Weight, max: f32) -> String {
        let text = clean(text);
        if self.measure(&text, size, w) <= max {
            return text;
        }
        let chars: Vec<(usize, char)> = text.char_indices().collect();
        let (mut lo, mut hi) = (0usize, chars.len());
        while lo < hi {
            let mid = (lo + hi + 1) / 2;
            let cut = format!("{}…", text[..chars[mid].0].trim_end());
            if self.measure(&cut, size, w) <= max {
                lo = mid;
            } else {
                hi = mid - 1;
            }
        }
        if lo == 0 {
            return "…".into();
        }
        format!("{}…", text[..chars[lo].0].trim_end())
    }

    /// Splits text into lines that fit `max` (same units as `size`), keeping
    /// the user's own line breaks. Very long words are cut.
    pub fn wrap(&self, text: &str, size: f32, w: Weight, max: f32) -> Vec<String> {
        let mut out = Vec::new();
        for para in text.split('\n') {
            let para = para.trim_end_matches('\r');
            let mut line = String::new();
            for word in para.split(' ') {
                let candidate = if line.is_empty() { word.to_string() } else { format!("{line} {word}") };
                if self.measure(&candidate, size, w) <= max || line.is_empty() && word.is_empty() {
                    line = candidate;
                    continue;
                }
                if !line.is_empty() {
                    out.push(std::mem::take(&mut line));
                }
                // A single word wider than the line: cut it into pieces.
                let mut rest = word.to_string();
                while self.measure(&rest, size, w) > max && rest.chars().count() > 1 {
                    let chars: Vec<char> = rest.chars().collect();
                    let mut n = chars.len() - 1;
                    while n > 1 && self.measure(&chars[..n].iter().collect::<String>(), size, w) > max {
                        n -= 1;
                    }
                    out.push(chars[..n].iter().collect());
                    rest = chars[n..].iter().collect();
                }
                line = rest;
            }
            out.push(line);
        }
        out
    }

    pub fn line_metrics_pub(&self, w: Weight, size: f32) -> (f32, f32) {
        self.line_metrics(w, size)
    }

    fn line_metrics(&self, w: Weight, size: f32) -> (f32, f32) {
        let f = self.face(w, 0);
        let s = size / f.units_per_em() as f32;
        (f.ascender() as f32 * s, -(f.descender() as f32) * s)
    }

    /// A drawn line of text, `size` in device pixels, cut to `max_w` pixels.
    pub fn image(&mut self, text: &str, size: f32, w: Weight, rgba: [u8; 4], max_w: f32) -> Rc<TextImage> {
        let key = Key {
            text: text.to_string(),
            size: (size * 64.0) as u32,
            weight: w,
            rgba: u32::from_be_bytes(rgba),
            max: max_w as i32,
        };
        if let Some(img) = self.cache.get(&key) {
            return img.clone();
        }
        if self.cache.len() > 300 {
            self.cache.clear();
        }
        let fitted = self.fit(text, size, w, max_w);
        let (glyphs, width) = self.shape(&fitted, size, w);
        let (asc, desc) = self.line_metrics(w, size);
        let pad = 2i32;
        let iw = (width.ceil() as i32 + pad * 2).max(1);
        let ih = ((asc + desc).ceil() as i32 + pad * 2 + 2).max(1);
        let baseline = pad + asc.round() as i32;
        let mut pix = Pixmap::new(iw as u32, ih as u32);
        if let Some(p) = pix.as_mut() {
            let mut paint = Paint::default();
            paint.set_color_rgba8(rgba[0], rgba[1], rgba[2], rgba[3]);
            paint.anti_alias = true;
            for g in &glyphs {
                let face = self.face(w, g.font);
                let s = size / face.units_per_em() as f32;
                let mut sink = PathSink { pb: PathBuilder::new(), s, x: pad as f32 + g.x, y: baseline as f32 + g.y };
                if face.outline_glyph(GlyphId(g.id), &mut sink).is_some() {
                    if let Some(path) = sink.pb.finish() {
                        p.fill_path(&path, &paint, FillRule::Winding, Transform::identity(), None);
                    }
                }
            }
        }
        let img = Rc::new(TextImage { pix, width, left: pad, baseline });
        self.cache.insert(key, img.clone());
        img
    }
}

/// Removes line breaks and runs of spaces, which a one-line pill can't show.
pub fn clean(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut last_space = true;
    for c in text.chars() {
        let c = if c.is_whitespace() || c.is_control() { ' ' } else { c };
        if c == ' ' {
            if !last_space {
                out.push(' ');
            }
            last_space = true;
        } else {
            out.push(c);
            last_space = false;
        }
    }
    out.trim_end().to_string()
}

#[cfg(test)]
pub mod tests {
    use super::*;

    pub fn test_fonts() -> Option<FontSet> {
        let reg = std::fs::read("/usr/share/fonts/opentype/inter/Inter-Regular.otf")
            .or_else(|_| std::fs::read("/usr/share/fonts/truetype/dejavu/DejaVuSans.ttf"))
            .ok()?;
        let semi = std::fs::read("/usr/share/fonts/opentype/inter/Inter-SemiBold.otf").unwrap_or(reg.clone());
        let mut regular = vec![(reg, 0)];
        if let Ok(dv) = std::fs::read("/usr/share/fonts/truetype/dejavu/DejaVuSans.ttf") {
            regular.push((dv, 0));
        }
        Some(FontSet::new(regular, vec![(semi, 0)], vec![]))
    }

    #[test]
    fn clean_collapses_whitespace() {
        assert_eq!(clean("  Hello\n\tworld  "), "Hello world");
        assert_eq!(clean(""), "");
    }

    #[test]
    fn fit_adds_ellipsis_only_when_needed() {
        let Some(f) = test_fonts() else { return };
        let t = TextEngine::new(f);
        let short = t.fit("Hi", 14.0, Weight::Regular, 200.0);
        assert_eq!(short, "Hi");
        let long = t.fit("A very long song title that will never fit in the pill", 14.0, Weight::Regular, 120.0);
        assert!(long.ends_with('…'), "{long}");
        assert!(t.measure(&long, 14.0, Weight::Regular) <= 120.0);
    }

    #[test]
    fn measure_grows_with_text_and_size() {
        let Some(f) = test_fonts() else { return };
        let t = TextEngine::new(f);
        let a = t.measure("12:30", 14.0, Weight::Semibold);
        let b = t.measure("12:30 PM", 14.0, Weight::Semibold);
        let c = t.measure("12:30", 28.0, Weight::Semibold);
        assert!(a > 10.0 && b > a);
        assert!((c / a - 2.0).abs() < 0.05);
    }

    #[test]
    fn right_to_left_text_shapes() {
        let Some(f) = test_fonts() else { return };
        let mut t = TextEngine::new(f);
        // Urdu, falls back to DejaVu Sans which has Arabic letters.
        let img = t.image("دل دل پاکستان", 16.0, Weight::Regular, [255, 255, 255, 255], 400.0);
        assert!(img.width > 20.0);
        assert!(img.pix.is_some());
    }
}
