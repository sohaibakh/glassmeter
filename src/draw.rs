//! Drawing helpers (from Glass Widgets): paths, blur, and the small blurred
//! copy of the wallpaper used for frosted skin backgrounds.

use tiny_skia::*;

pub type Rgba = [u8; 4];

/// A screen rectangle in screen pixels.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct R {
    pub x: i32,
    pub y: i32,
    pub w: i32,
    pub h: i32,
}

impl R {
    pub fn new(x: i32, y: i32, w: i32, h: i32) -> R {
        R { x, y, w, h }
    }
    pub fn r(&self) -> i32 {
        self.x + self.w
    }
    pub fn b(&self) -> i32 {
        self.y + self.h
    }
    pub fn contains(&self, x: i32, y: i32) -> bool {
        x >= self.x && y >= self.y && x < self.r() && y < self.b()
    }
    pub fn overlaps(&self, o: &R) -> bool {
        self.x < o.r() && o.x < self.r() && self.y < o.b() && o.y < self.b()
    }
}

pub fn paint(c: Rgba) -> Paint<'static> {
    let mut p = Paint::default();
    p.set_color_rgba8(c[0], c[1], c[2], c[3]);
    p.anti_alias = true;
    p
}

pub fn rrect_path(x: f32, y: f32, w: f32, h: f32, r: f32) -> Option<Path> {
    let r = r.min(w / 2.0).min(h / 2.0).max(0.0);
    let k = 0.5523 * r;
    let mut pb = PathBuilder::new();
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
    pb.finish()
}

/// An arc as cubic curves. Angles in radians, 0 = 3 o'clock, clockwise.
pub fn arc_path(cx: f32, cy: f32, r: f32, start: f32, sweep: f32) -> Option<Path> {
    let mut pb = PathBuilder::new();
    let n = ((sweep.abs() / (std::f32::consts::FRAC_PI_2)).ceil() as usize).max(1);
    let step = sweep / n as f32;
    let k = 4.0 / 3.0 * (step / 4.0).tan();
    let mut a = start;
    pb.move_to(cx + r * a.cos(), cy + r * a.sin());
    for _ in 0..n {
        let b = a + step;
        let (c1x, c1y) = (cx + r * (a.cos() - k * a.sin()), cy + r * (a.sin() + k * a.cos()));
        let (c2x, c2y) = (cx + r * (b.cos() + k * b.sin()), cy + r * (b.sin() - k * b.cos()));
        pb.cubic_to(c1x, c1y, c2x, c2y, cx + r * b.cos(), cy + r * b.sin());
        a = b;
    }
    pb.finish()
}

// ----- blur -----

/// Box blur on premultiplied RGBA, `passes` times (3 passes looks close to
/// a Gaussian blur).
pub fn blur(data: &mut [u8], w: usize, h: usize, r: usize, passes: usize) {
    if r == 0 || w == 0 || h == 0 {
        return;
    }
    let mut tmp = vec![0u8; data.len()];
    for _ in 0..passes {
        blur_dir(data, &mut tmp, w, h, r, true);
        blur_dir(&tmp, data, w, h, r, false);
    }
}

fn blur_dir(src: &[u8], dst: &mut [u8], w: usize, h: usize, r: usize, horizontal: bool) {
    let (len, lines) = if horizontal { (w, h) } else { (h, w) };
    let idx = |line: usize, i: usize| if horizontal { (line * w + i) * 4 } else { (i * w + line) * 4 };
    let div = (2 * r + 1) as u32;
    for line in 0..lines {
        let mut sum = [0u32; 4];
        // Edges repeat the end pixel.
        for k in 0..=2 * r {
            let i = (k as isize - r as isize).clamp(0, len as isize - 1) as usize;
            let o = idx(line, i);
            for c in 0..4 {
                sum[c] += src[o + c] as u32;
            }
        }
        for i in 0..len {
            let o = idx(line, i);
            for c in 0..4 {
                dst[o + c] = ((sum[c] + div / 2) / div) as u8;
            }
            let out_i = (i as isize - r as isize).clamp(0, len as isize - 1) as usize;
            let in_i = (i + r + 1).min(len - 1);
            let (oo, io) = (idx(line, out_i), idx(line, in_i));
            for c in 0..4 {
                sum[c] = sum[c] + src[io + c] as u32 - src[oo + c] as u32;
            }
        }
    }
}

/// Makes colours a little richer, like light through tinted glass.
pub fn saturate(data: &mut [u8], amount: f32) {
    for px in data.chunks_exact_mut(4) {
        let (r, g, b) = (px[0] as f32, px[1] as f32, px[2] as f32);
        let l = 0.299 * r + 0.587 * g + 0.114 * b;
        let a = px[3] as f32;
        let f = |v: f32| (l + (v - l) * amount).clamp(0.0, a) as u8;
        px[0] = f(r);
        px[1] = f(g);
        px[2] = f(b);
    }
}

// ----- wallpaper -----

/// How Windows lays the wallpaper on a screen.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Fit {
    Center,
    Tile,
    Stretch,
    Fit,
    Fill,
    Span,
}

/// Where the picture goes on an area of `aw` x `ah`: x, y, width, height.
/// Tile and Center keep the picture's own size.
pub fn wallpaper_rect(fit: Fit, iw: f32, ih: f32, aw: f32, ah: f32) -> (f32, f32, f32, f32) {
    match fit {
        Fit::Stretch => (0.0, 0.0, aw, ah),
        Fit::Fit => {
            let k = (aw / iw).min(ah / ih);
            ((aw - iw * k) / 2.0, (ah - ih * k) / 2.0, iw * k, ih * k)
        }
        Fit::Fill | Fit::Span => {
            let k = (aw / iw).max(ah / ih);
            ((aw - iw * k) / 2.0, (ah - ih * k) / 2.0, iw * k, ih * k)
        }
        Fit::Center => ((aw - iw) / 2.0, (ah - ih) / 2.0, iw, ih),
        Fit::Tile => (0.0, 0.0, iw, ih),
    }
}

/// The blurred wallpaper of one screen, small, plus where that screen is.
pub struct Backdrop {
    pub img: Pixmap,
    /// Screen rectangle in screen pixels: x, y, width, height.
    pub screen: (i32, i32, i32, i32),
}

/// Width of the small blurred copy of a screen's wallpaper.
pub const BACKDROP_W: u32 = 400;

impl Backdrop {
    /// `small` is the screen's wallpaper shrunk to about BACKDROP_W wide.
    pub fn new(mut small: Pixmap, screen: (i32, i32, i32, i32)) -> Backdrop {
        let (w, h) = (small.width() as usize, small.height() as usize);
        let r = (w / 70).max(2);
        blur(small.data_mut(), w, h, r, 3);
        saturate(small.data_mut(), 1.35);
        Backdrop { img: small, screen }
    }

    /// A plain colour backdrop for when there is no picture.
    pub fn solid(c: [u8; 3], screen: (i32, i32, i32, i32)) -> Backdrop {
        let mut p = Pixmap::new(16, 9).unwrap();
        p.fill(Color::from_rgba8(c[0], c[1], c[2], 255));
        Backdrop { img: p, screen }
    }

    pub fn contains(&self, x: i32, y: i32) -> bool {
        let (sx, sy, sw, sh) = self.screen;
        x >= sx && y >= sy && x < sx + sw && y < sy + sh
    }
}

/// Builds the small picture of one screen from the decoded wallpaper,
/// already scaled to its place. `placed` is (image, x, y) in small pixels;
/// for Tile the image repeats from (x, y).
pub fn compose_small(w: u32, h: u32, bg: [u8; 3], placed: Option<(&Pixmap, f32, f32)>, tile: bool) -> Pixmap {
    let mut p = Pixmap::new(w.max(1), h.max(1)).unwrap();
    p.fill(Color::from_rgba8(bg[0], bg[1], bg[2], 255));
    if let Some((img, x, y)) = placed {
        let spread = if tile { SpreadMode::Repeat } else { SpreadMode::Pad };
        let pat = Pattern::new(img.as_ref(), spread, FilterQuality::Bilinear, 1.0, Transform::from_translate(x, y));
        let paint = Paint { shader: pat, ..Paint::default() };
        let rect = if tile {
            Rect::from_xywh(0.0, 0.0, w as f32, h as f32)
        } else {
            Rect::from_xywh(x, y, img.width() as f32, img.height() as f32)
        };
        if let Some(r) = rect {
            p.fill_rect(r, &paint, Transform::identity(), None);
        }
    }
    p
}


#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn blur_keeps_flat_colour_and_spreads_a_dot() {
        let mut d = vec![100u8; 10 * 10 * 4];
        blur(&mut d, 10, 10, 2, 3);
        assert!(d.iter().all(|&v| v == 100));
        let mut d = vec![0u8; 21 * 21 * 4];
        let c = (10 * 21 + 10) * 4;
        d[c..c + 4].copy_from_slice(&[255, 255, 255, 255]);
        blur(&mut d, 21, 21, 1, 1);
        assert!(d[c + 3] > 0 && d[c + 3] < 255);
        assert!(d[c + 4 + 3] > 0);
    }

    #[test]
    fn wallpaper_fill_covers_and_fit_fits() {
        let (x, y, w, h) = wallpaper_rect(Fit::Fill, 1000.0, 1000.0, 1920.0, 1080.0);
        assert_eq!((w, h), (1920.0, 1920.0));
        assert_eq!(x, 0.0);
        assert!(y < 0.0);
        let (x, _, w, h) = wallpaper_rect(Fit::Fit, 1000.0, 1000.0, 1920.0, 1080.0);
        assert_eq!((w, h), (1080.0, 1080.0));
        assert_eq!(x, 420.0);
    }

    #[test]
    fn arc_and_rrect_build() {
        assert!(arc_path(10.0, 10.0, 5.0, 0.0, 4.0).is_some());
        assert!(rrect_path(0.0, 0.0, 10.0, 4.0, 100.0).is_some());
    }
}
