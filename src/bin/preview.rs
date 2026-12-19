//! Draws the sample skins with the app's own skin code and made-up readings,
//! on a made-up desktop, plus mock-ups of the taskbar looks. These are
//! mock-ups, not screenshots from Windows.
//! Usage: preview <skins-dir> <out-dir>

use glassmeter::draw::{self, Backdrop};
use glassmeter::engine::{Context, Engine};
use glassmeter::fonts::{FileFonts, Fonts, Style};
use glassmeter::render::{self, Images};
use glassmeter::sysdata::{Battery, Disk, Media, SysData};
use glassmeter::text::Weight;
use glassmeter::util::{DateTime, Names};
use std::path::PathBuf;
use std::sync::Arc;
use tiny_skia::*;

const BACKDROP_W: u32 = 400;

fn fonts() -> Fonts {
    let i = |n: &str| format!("/usr/share/fonts/opentype/inter/Inter-{n}.otf");
    let fam = |f: &str, s: Style, n: &str| (f.to_string(), s, i(n));
    Fonts::new(Box::new(FileFonts {
        families: vec![
            fam("Segoe UI", Style::Regular, "Regular"),
            fam("Segoe UI", Style::Bold, "Bold"),
            fam("Segoe UI", Style::Semibold, "SemiBold"),
            fam("Segoe UI", Style::Light, "Light"),
            fam("Segoe UI Light", Style::Regular, "Light"),
            fam("Segoe UI Semibold", Style::Regular, "SemiBold"),
            fam("Segoe UI Semibold", Style::Bold, "Bold"),
        ],
        fallback_files: vec!["/usr/share/fonts/truetype/dejavu/DejaVuSans.ttf".into()],
        default: "Segoe UI".into(),
    }))
}

fn grad(p0: (f32, f32), p1: (f32, f32), stops: &[(f32, [u8; 3])]) -> Shader<'static> {
    LinearGradient::new(
        Point::from_xy(p0.0, p0.1),
        Point::from_xy(p1.0, p1.1),
        stops.iter().map(|(t, c)| GradientStop::new(*t, Color::from_rgba8(c[0], c[1], c[2], 255))).collect(),
        SpreadMode::Pad,
        Transform::identity(),
    )
    .unwrap()
}

fn ridge(w: f32, h: f32, base: f32, amp: f32, seed: f32) -> Path {
    let mut pb = PathBuilder::new();
    pb.move_to(0.0, h);
    let n = 96;
    for i in 0..=n {
        let x = w * i as f32 / n as f32;
        let t = x / w * 6.28;
        let y = base - amp * (0.55 * (t * 1.3 + seed).sin() + 0.3 * (t * 3.1 + seed * 2.0).sin() + 0.15 * (t * 7.7 + seed).sin());
        pb.line_to(x, y);
    }
    pb.line_to(w, h);
    pb.close();
    pb.finish().unwrap()
}

/// A made-up wallpaper: a night sunset over mountains, or a day lake.
fn wallpaper(w: u32, h: u32, sunset: bool) -> Pixmap {
    let (wf, hf) = (w as f32, h as f32);
    let mut p = Pixmap::new(w, h).unwrap();
    let mut paint = Paint { anti_alias: true, ..Paint::default() };
    paint.shader = if sunset {
        grad((0.0, 0.0), (0.0, hf * 0.75), &[(0.0, [20, 26, 70]), (0.45, [104, 60, 138]), (0.8, [236, 116, 96]), (1.0, [255, 184, 120])])
    } else {
        grad((0.0, 0.0), (0.0, hf * 0.7), &[(0.0, [70, 132, 220]), (0.6, [160, 198, 238]), (1.0, [248, 224, 204])])
    };
    p.fill_rect(Rect::from_xywh(0.0, 0.0, wf, hf).unwrap(), &paint, Transform::identity(), None);
    let (sx, sy, sr) = if sunset { (wf * 0.36, hf * 0.6, hf * 0.08) } else { (wf * 0.24, hf * 0.2, hf * 0.06) };
    for i in (1..=14).rev() {
        let g = i as f32 * hf * 0.018;
        paint.set_color_rgba8(255, 220, 160, (16.0 * (1.0 - i as f32 / 15.0)) as u8 + 2);
        p.fill_path(&PathBuilder::from_circle(sx, sy, sr + g).unwrap(), &paint, FillRule::Winding, Transform::identity(), None);
    }
    paint.set_color_rgba8(255, 230, 180, 255);
    p.fill_path(&PathBuilder::from_circle(sx, sy, sr).unwrap(), &paint, FillRule::Winding, Transform::identity(), None);
    let layers: [([u8; 3], f32, f32, f32); 4] = if sunset {
        [([130, 72, 128], 0.62, 0.1, 0.7), ([84, 48, 104], 0.7, 0.12, 2.1), ([50, 32, 78], 0.8, 0.1, 3.7), ([24, 18, 46], 0.9, 0.07, 5.2)]
    } else {
        [([118, 158, 190], 0.6, 0.09, 0.9), ([68, 128, 140], 0.7, 0.1, 2.4), ([38, 104, 96], 0.8, 0.08, 4.0), ([22, 72, 62], 0.9, 0.06, 5.5)]
    };
    for (c, base, amp, seed) in layers {
        paint.set_color_rgba8(c[0], c[1], c[2], 255);
        p.fill_path(&ridge(wf, hf, hf * base, hf * amp, seed), &paint, FillRule::Winding, Transform::identity(), None);
    }
    p
}

fn small_copy(p: &Pixmap, w: u32) -> Pixmap {
    let h = (w as f32 * p.height() as f32 / p.width() as f32).round() as u32;
    let mut sm = Pixmap::new(w, h).unwrap();
    let k = w as f32 / p.width() as f32;
    let pat = Pattern::new(p.as_ref(), SpreadMode::Pad, FilterQuality::Bilinear, 1.0, Transform::from_scale(k, k));
    sm.fill_rect(Rect::from_xywh(0.0, 0.0, w as f32, h as f32).unwrap(), &Paint { shader: pat, ..Paint::default() }, Transform::identity(), None);
    sm
}

fn art() -> Arc<Vec<u8>> {
    let mut p = Pixmap::new(96, 96).unwrap();
    let mut paint = Paint { shader: grad((0.0, 0.0), (96.0, 96.0), &[(0.0, [255, 94, 98]), (1.0, [120, 60, 220])]), anti_alias: true, ..Paint::default() };
    p.fill_rect(Rect::from_xywh(0.0, 0.0, 96.0, 96.0).unwrap(), &paint, Transform::identity(), None);
    paint.shader = Shader::SolidColor(Color::from_rgba8(255, 230, 160, 200));
    p.fill_path(&PathBuilder::from_circle(62.0, 38.0, 18.0).unwrap(), &paint, FillRule::Winding, Transform::identity(), None);
    paint.shader = Shader::SolidColor(Color::from_rgba8(30, 10, 60, 160));
    p.fill_path(&ridge(96.0, 96.0, 70.0, 12.0, 1.0), &paint, FillRule::Winding, Transform::identity(), None);
    Arc::new(p.data().to_vec())
}

fn sys_at(i: usize, playing: bool) -> SysData {
    let t = i as f64;
    let gb = 1073741824.0;
    SysData {
        cpu: (22.0 + 12.0 * (t * 0.35).sin() + 7.0 * (t * 1.7).cos() + if (150..158).contains(&(i % 200)) { 30.0 } else { 0.0 }).clamp(1.0, 99.0),
        mem_total: 16.0 * gb,
        mem_used: 9.3 * gb,
        commit_total: 24.0 * gb,
        commit_used: 13.0 * gb,
        swap_total: 8.0 * gb,
        swap_used: 1.0 * gb,
        disks: vec![("C:".into(), Disk { total: 476.0 * gb, free: 131.0 * gb })],
        net_in: ((1.2 + 1.0 * (t * 0.21).sin() + 0.5 * (t * 0.9).cos()).max(0.05) * 1048576.0) * if (60..80).contains(&(i % 150)) { 3.0 } else { 1.0 },
        net_out: (90.0 + 60.0 * (t * 0.5).sin().abs()) * 1024.0,
        battery: Some(Battery { percent: 76.0, plugged: true, charging: true, secs_left: None }),
        uptime: 3 * 3600 + 25 * 60 + i as u64,
        now: DateTime { year: 2026, month: 12, day: 19, weekday: 6, hour: 21, minute: 41, second: 27 },
        utc_offset_min: 300,
        media: if playing {
            Some(Media { title: "Golden Hour Drive".into(), artist: "Nadia & The Lanterns".into(), player: "Spotify".into(), playing: true, position: 83.0, duration: 214.0, art: Some(art()), art_size: 96 })
        } else {
            None
        },
    }
}

struct Loaded {
    eng: Engine,
}

fn load(skins: &PathBuf, config: &str, file: &str, playing: bool) -> Loaded {
    let ctx = Context { skins_dir: skins.clone(), config: config.into(), file: file.into(), screen: (1920, 1080), work: (0, 0, 1920, 1032), ..Default::default() };
    let mut eng = Engine::load(ctx, Names::default()).expect("skin");
    for e in &eng.errors {
        eprintln!("{config}: {e}");
    }
    for i in 0..300 {
        eng.update(&sys_at(i, playing));
        render::sample_graphs(&mut eng);
    }
    Loaded { eng }
}

fn draw_skin(desk: &mut Pixmap, l: &Loaded, fonts: &mut Fonts, scale: f32, at: (f32, f32), backdrop: &Backdrop, playing: bool) -> (f32, f32) {
    let mut images = Images::default();
    if playing {
        let a = art();
        images.set_cover(Some(&a), 96);
    }
    let x = (at.0 * scale).round() as i32;
    let y = (at.1 * scale).round() as i32;
    let fr = render::render(&l.eng, fonts, &mut images, scale, Some(backdrop), (x, y));
    let m = (fr.margin * scale).round() as i32;
    desk.draw_pixmap(x - m, y - m, fr.pix.as_ref(), &PixmapPaint::default(), Transform::identity(), None);
    fr.size
}

#[derive(Clone, Copy, PartialEq)]
enum Bar {
    Normal,
    Clear,
    Tinted,
    Blur,
    Acrylic,
}

/// A Windows 11-style taskbar in one of the looks, over the wallpaper.
fn taskbar(desk: &mut Pixmap, wall: &Pixmap, fonts: &mut Fonts, s: f32, look: Bar) {
    let (w, h) = (desk.width() as f32, desk.height() as f32);
    let bar = 48.0 * s;
    let y0 = h - bar;
    let rect = Rect::from_xywh(0.0, y0, w, bar).unwrap();
    match look {
        Bar::Normal => {
            desk.fill_rect(rect, &draw::paint([32, 32, 36, 255]), Transform::identity(), None);
        }
        Bar::Clear => {}
        Bar::Tinted => desk.fill_rect(rect, &draw::paint([0, 0, 0, 0x40]), Transform::identity(), None),
        Bar::Blur | Bar::Acrylic => {
            // Blur the strip of wallpaper under the bar.
            let mut strip = Pixmap::new(w as u32, bar as u32).unwrap();
            strip.draw_pixmap(0, -(y0 as i32), wall.as_ref(), &PixmapPaint::default(), Transform::identity(), None);
            let (sw, sh) = (strip.width() as usize, strip.height() as usize);
            draw::blur(strip.data_mut(), sw, sh, (18.0 * s) as usize, 3);
            desk.draw_pixmap(0, y0 as i32, strip.as_ref(), &PixmapPaint::default(), Transform::identity(), None);
            let tint = if look == Bar::Acrylic { [20, 20, 28, 0x90] } else { [0, 0, 0, 0x30] };
            desk.fill_rect(rect, &draw::paint(tint), Transform::identity(), None);
            if look == Bar::Acrylic {
                // Fine grain, like acrylic.
                let mut seed = 12345u32;
                for yy in 0..bar as u32 {
                    for xx in (0..w as u32).step_by(2) {
                        seed = seed.wrapping_mul(1103515245).wrapping_add(12345);
                        if seed >> 28 == 0 {
                            desk.fill_rect(Rect::from_xywh(xx as f32, y0 + yy as f32, 1.0, 1.0).unwrap(), &draw::paint([255, 255, 255, 14]), Transform::identity(), None);
                        }
                    }
                }
            }
        }
    }
    // A hairline at the top edge, as Windows draws it (not when clear).
    if look != Bar::Clear {
        desk.fill_rect(Rect::from_xywh(0.0, y0, w, 1.0).unwrap(), &draw::paint([255, 255, 255, 22]), Transform::identity(), None);
    }
    // Start button and app icons, centred.
    let icons: [[u8; 3]; 7] = [[0, 120, 215], [255, 200, 60], [240, 240, 245], [60, 170, 90], [230, 70, 60], [120, 90, 220], [30, 185, 215]];
    let n = icons.len() as f32;
    for (i, c) in icons.iter().enumerate() {
        let x = w / 2.0 - n * 22.0 * s + i as f32 * 44.0 * s + 8.0 * s;
        let path = draw::rrect_path(x, y0 + 10.0 * s, 28.0 * s, 28.0 * s, 7.0 * s).unwrap();
        if i == 0 {
            // Start: four squares.
            for (dx, dy) in [(0.0, 0.0), (15.0, 0.0), (0.0, 15.0), (15.0, 15.0)] {
                let r = draw::rrect_path(x + dx * s, y0 + 10.0 * s + dy * s, 13.0 * s, 13.0 * s, 2.0 * s).unwrap();
                desk.fill_path(&r, &draw::paint([c[0], c[1], c[2], 255]), FillRule::Winding, Transform::identity(), None);
            }
            continue;
        }
        desk.fill_path(&path, &draw::paint([c[0], c[1], c[2], 255]), FillRule::Winding, Transform::identity(), None);
        if i == 2 || i == 4 {
            // Running-app dot.
            let d = draw::rrect_path(x + 10.0 * s, y0 + 42.0 * s, 8.0 * s, 3.0 * s, 1.5 * s).unwrap();
            desk.fill_path(&d, &draw::paint([200, 200, 210, 255]), FillRule::Winding, Transform::identity(), None);
        }
    }
    // Clock and tray on the right.
    let te = fonts.engine("Segoe UI");
    for (txt, dy) in [("9:41 PM", 20.0), ("12/19/2026", 37.0)] {
        let img = te.image(txt, 12.0 * s, Weight::Regular, [255, 255, 255, 240], 400.0);
        if let Some(p) = img.pix.as_ref() {
            let x = (w - 16.0 * s - img.width) as i32 - img.left;
            let y = (y0 + dy * s) as i32 - img.baseline;
            desk.draw_pixmap(x, y, p.as_ref(), &PixmapPaint::default(), Transform::identity(), None);
        }
    }
    for i in 0..3 {
        let x = w - 130.0 * s - i as f32 * 26.0 * s;
        let r = draw::rrect_path(x, y0 + 17.0 * s, 14.0 * s, 14.0 * s, 3.0 * s).unwrap();
        desk.fill_path(&r, &draw::paint([255, 255, 255, 200]), FillRule::Winding, Transform::identity(), None);
    }
}

fn label(p: &mut Pixmap, fonts: &mut Fonts, txt: &str, x: f32, y: f32, size: f32) {
    let te = fonts.engine("Segoe UI Semibold");
    for (dx, dy, c) in [(1.0, 1.0, [0, 0, 0, 140]), (0.0, 0.0, [255, 255, 255, 250])] {
        let img = te.image(txt, size, Weight::Regular, c, 2000.0);
        if let Some(ip) = img.pix.as_ref() {
            p.draw_pixmap((x + dx) as i32 - img.left, (y + dy) as i32 - img.baseline, ip.as_ref(), &PixmapPaint::default(), Transform::identity(), None);
        }
    }
}

fn main() {
    let args: Vec<String> = std::env::args().collect();
    let skins = std::fs::canonicalize(args.get(1).cloned().unwrap_or_else(|| "skins".into())).expect("skins folder");
    let out = PathBuf::from(args.get(2).cloned().unwrap_or_else(|| "screenshots".into()));
    std::fs::create_dir_all(&out).unwrap();
    let mut fonts = fonts();

    let list: Vec<(&str, &str)> = vec![
        ("Glass\\Clock", "Clock.ini"),
        ("Glass\\System", "System.ini"),
        ("Glass\\Network", "Network.ini"),
        ("Glass\\Music", "Music.ini"),
        ("Glass\\Disks", "Disks.ini"),
        ("Glass\\Battery", "Battery.ini"),
        ("Glass\\Clock", "Clock 12-hour.ini"),
        ("Minimal\\Time", "Time.ini"),
    ];
    let loaded: Vec<Loaded> = list.iter().map(|(c, f)| load(&skins, c, f, true)).collect();

    // Whole desktops.
    for (name, sunset, bar) in [("01-desktop-clear-taskbar.png", true, Bar::Clear), ("02-desktop-blur-taskbar.png", false, Bar::Blur)] {
        let s = 1.0;
        let wall = wallpaper(1920, 1080, sunset);
        let mut desk = wall.clone();
        let backdrop = Backdrop::new(small_copy(&wall, BACKDROP_W), (0, 0, 1920, 1080));
        let x = 1920.0 - 340.0 - 40.0;
        let mut y = 40.0;
        for idx in [0usize, 1, 2, 3] {
            let (_, h) = draw_skin(&mut desk, &loaded[idx], &mut fonts, s, (x + if idx == 3 { 0.0 } else { 40.0 }, y), &backdrop, true);
            y += h + 18.0;
        }
        draw_skin(&mut desk, &loaded[4], &mut fonts, s, (x + 40.0, y), &backdrop, true);
        draw_skin(&mut desk, &loaded[7], &mut fonts, s, (70.0, 60.0), &backdrop, true);
        taskbar(&mut desk, &wall, &mut fonts, s, bar);
        desk.save_png(out.join(name)).unwrap();
        println!("{name}");
    }

    // Taskbar looks, one strip each.
    {
        let wall = wallpaper(1920, 1080, true);
        let looks = [(Bar::Normal, "Normal (Windows' own look)"), (Bar::Clear, "Clear"), (Bar::Tinted, "Tinted"), (Bar::Blur, "Blur"), (Bar::Acrylic, "Acrylic")];
        let strip_h = 150u32;
        let mut sheet = Pixmap::new(1920, strip_h * looks.len() as u32).unwrap();
        // Move the sunset down behind the bar so the looks are easy to tell apart.
        let mut shifted = Pixmap::new(1920, 1080).unwrap();
        shifted.draw_pixmap(0, 330, wall.as_ref(), &PixmapPaint::default(), Transform::identity(), None);
        let wall = shifted;
        for (i, (look, name)) in looks.iter().enumerate() {
            let mut desk = wall.clone();
            taskbar(&mut desk, &wall, &mut fonts, 1.0, *look);
            let mut crop = Pixmap::new(1920, strip_h).unwrap();
            crop.draw_pixmap(0, -(1080 - strip_h as i32), desk.as_ref(), &PixmapPaint::default(), Transform::identity(), None);
            label(&mut crop, &mut fonts, name, 40.0, 60.0, 30.0);
            sheet.draw_pixmap(0, (i as u32 * strip_h) as i32, crop.as_ref(), &PixmapPaint::default(), Transform::identity(), None);
            sheet.fill_rect(Rect::from_xywh(0.0, (i as u32 * strip_h) as f32, 1920.0, 2.0).unwrap(), &draw::paint([0, 0, 0, 255]), Transform::identity(), None);
        }
        sheet.save_png(out.join("03-taskbar-looks.png")).unwrap();
        println!("03-taskbar-looks.png");
    }

    // Each skin up close, at 200%.
    let names = ["10-clock.png", "11-system.png", "12-network.png", "13-music.png", "14-drive.png", "15-battery.png", "16-clock-12-hour.png", "17-minimal-time.png"];
    let wall = wallpaper(1920, 1080, true);
    for (i, n) in names.iter().enumerate() {
        let s = 2.0;
        let big = wallpaper((1920.0 * s) as u32 / 2, (1080.0 * s) as u32 / 2, i % 2 == 0);
        let _ = &wall;
        let backdrop = Backdrop::new(small_copy(&big, BACKDROP_W), (0, 0, big.width() as i32, big.height() as i32));
        let mut tmp = big.clone();
        let (w, h) = draw_skin(&mut tmp, &loaded[i], &mut fonts, s, (300.0, 140.0), &backdrop, true);
        let pad = 34.0;
        let (cw, ch) = (((w + pad * 2.0) * s) as u32, ((h + pad * 2.0) * s) as u32);
        let mut crop = Pixmap::new(cw, ch).unwrap();
        crop.draw_pixmap(-(((300.0 - pad) * s) as i32), -(((140.0 - pad) * s) as i32), tmp.as_ref(), &PixmapPaint::default(), Transform::identity(), None);
        crop.save_png(out.join(n)).unwrap();
        println!("{n}");
    }

    // The music skin with nothing playing.
    {
        let l = load(&skins, "Glass\\Music", "Music.ini", false);
        let s = 2.0;
        let big = wallpaper(1920, 1080, false);
        let backdrop = Backdrop::new(small_copy(&big, BACKDROP_W), (0, 0, 1920, 1080));
        let mut tmp = big.clone();
        let (w, h) = draw_skin(&mut tmp, &l, &mut fonts, s, (300.0, 140.0), &backdrop, false);
        let pad = 34.0;
        let mut crop = Pixmap::new(((w + pad * 2.0) * s) as u32, ((h + pad * 2.0) * s) as u32).unwrap();
        crop.draw_pixmap(-(((300.0 - pad) * s) as i32), -(((140.0 - pad) * s) as i32), tmp.as_ref(), &PixmapPaint::default(), Transform::identity(), None);
        crop.save_png(out.join("18-music-nothing-playing.png")).unwrap();
        println!("18-music-nothing-playing.png");
    }
}
