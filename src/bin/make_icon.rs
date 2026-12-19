//! Draws the app icon (res/app.ico): a glass gauge ring. Usage: make-icon <out.ico>

use glassmeter::draw::{arc_path, rrect_path};
use tiny_skia::*;

fn draw(size: u32) -> Pixmap {
    let s = size as f32;
    let mut p = Pixmap::new(size, size).unwrap();
    let grad = |x0, y0, x1, y1, a: Color, b: Color| {
        LinearGradient::new(Point::from_xy(x0, y0), Point::from_xy(x1, y1), vec![GradientStop::new(0.0, a), GradientStop::new(1.0, b)], SpreadMode::Pad, Transform::identity()).unwrap()
    };
    let blue = Color::from_rgba8(96, 170, 255, 255);
    let pink = Color::from_rgba8(255, 120, 180, 255);
    let tray = size <= 32;
    if !tray {
        let bg = rrect_path(s * 0.04, s * 0.04, s * 0.92, s * 0.92, s * 0.22).unwrap();
        let paint = Paint { shader: grad(0.0, 0.0, s, s, Color::from_rgba8(30, 36, 80, 255), Color::from_rgba8(110, 60, 140, 255)), anti_alias: true, ..Paint::default() };
        p.fill_path(&bg, &paint, FillRule::Winding, Transform::identity(), None);
        let rim = Paint { shader: Shader::SolidColor(Color::from_rgba8(255, 255, 255, 60)), anti_alias: true, ..Paint::default() };
        p.stroke_path(&bg, &rim, &Stroke { width: (s * 0.012).max(1.0), ..Stroke::default() }, Transform::identity(), None);
    }
    let (cx, cy) = (s / 2.0, s / 2.0);
    let r = if tray { s * 0.36 } else { s * 0.28 };
    let w = if tray { s * 0.2 } else { s * 0.085 };
    let start = std::f32::consts::FRAC_PI_2 + 0.6;
    let full = std::f32::consts::TAU - 1.2;
    let track = Paint { shader: Shader::SolidColor(Color::from_rgba8(255, 255, 255, if tray { 110 } else { 70 })), anti_alias: true, ..Paint::default() };
    let st = Stroke { width: w, line_cap: LineCap::Round, ..Stroke::default() };
    p.stroke_path(&arc_path(cx, cy, r, start, full).unwrap(), &track, &st, Transform::identity(), None);
    let val = Paint { shader: grad(cx - r, cy + r, cx + r, cy - r, blue, pink), anti_alias: true, ..Paint::default() };
    p.stroke_path(&arc_path(cx, cy, r, start, full * 0.7).unwrap(), &val, &st, Transform::identity(), None);
    if !tray {
        let dot = Paint { shader: Shader::SolidColor(Color::from_rgba8(255, 255, 255, 235)), anti_alias: true, ..Paint::default() };
        p.fill_path(&PathBuilder::from_circle(cx, cy, s * 0.06).unwrap(), &dot, FillRule::Winding, Transform::identity(), None);
    }
    p
}

fn main() {
    let out = std::env::args().nth(1).unwrap_or_else(|| "res/app.ico".into());
    let sizes = [16u32, 20, 24, 32, 48, 64, 128, 256];
    let pngs: Vec<Vec<u8>> = sizes.iter().map(|&s| draw(s).encode_png().unwrap()).collect();
    let mut ico = Vec::new();
    ico.extend_from_slice(&[0, 0, 1, 0]);
    ico.extend_from_slice(&(sizes.len() as u16).to_le_bytes());
    let mut offset = 6 + 16 * sizes.len() as u32;
    for (s, png) in sizes.iter().zip(&pngs) {
        let b = if *s >= 256 { 0 } else { *s as u8 };
        ico.extend_from_slice(&[b, b, 0, 0, 1, 0, 32, 0]);
        ico.extend_from_slice(&(png.len() as u32).to_le_bytes());
        ico.extend_from_slice(&offset.to_le_bytes());
        offset += png.len() as u32;
    }
    for png in &pngs {
        ico.extend_from_slice(png);
    }
    std::fs::write(&out, ico).unwrap();
    draw(256).save_png("/tmp/icon-256.png").unwrap();
    draw(32).save_png("/tmp/icon-32.png").unwrap();
    println!("wrote {out}");
}
