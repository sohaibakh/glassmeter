//! Lays out and draws a skin's meters into one image.
//!
//! Meters: String, Bar, Line, Histogram, Roundline, Image and Shape. Units
//! are skin pixels (at 100% Windows scaling); the image is drawn at
//! `scale` device pixels per unit.

use crate::draw::{arc_path, blur, paint, rrect_path, Backdrop};
use crate::engine::{opt_color, Engine, NumFormat, COVER};
use crate::fonts::Fonts;
use crate::text::Weight;
use crate::util::{color, truthy, Rgba};
use std::collections::{HashMap, VecDeque};
use std::path::PathBuf;
use std::rc::Rc;
use tiny_skia::*;

pub const MOUSE_KEYS: [&str; 10] = [
    "LeftMouseUpAction",
    "LeftMouseDownAction",
    "LeftMouseDoubleClickAction",
    "RightMouseUpAction",
    "MiddleMouseUpAction",
    "MouseScrollUpAction",
    "MouseScrollDownAction",
    "MouseOverAction",
    "MouseLeaveAction",
    "X1MouseUpAction",
];

/// A part of the skin that reacts to the mouse.
#[derive(Clone, Debug)]
pub struct Hit {
    pub meter: String,
    /// x, y, w, h in skin units, relative to the skin's top-left corner.
    pub rect: (f32, f32, f32, f32),
    pub actions: Vec<(String, String)>,
}

impl Hit {
    pub fn action(&self, key: &str) -> Option<&str> {
        self.actions.iter().find(|(k, _)| k.eq_ignore_ascii_case(key)).map(|(_, v)| v.as_str())
    }
    pub fn contains(&self, x: f32, y: f32) -> bool {
        let (rx, ry, rw, rh) = self.rect;
        x >= rx && y >= ry && x < rx + rw && y < ry + rh
    }
}

pub struct Frame {
    pub pix: Pixmap,
    /// Size in skin units (without the shadow margin).
    pub size: (f32, f32),
    /// Extra space around the skin for its shadow, in skin units.
    pub margin: f32,
    pub hits: Vec<Hit>,
}

/// Pictures used by Image meters, read once.
#[derive(Default)]
pub struct Images {
    cache: HashMap<PathBuf, Option<Rc<Pixmap>>>,
    pub cover: Option<Rc<Pixmap>>,
}

impl Images {
    pub fn get(&mut self, path: &PathBuf) -> Option<Rc<Pixmap>> {
        if let Some(v) = self.cache.get(path) {
            return v.clone();
        }
        if self.cache.len() > 64 {
            self.cache.clear();
        }
        let v = std::fs::read(path).ok().and_then(|b| Pixmap::decode_png(&b).ok()).map(Rc::new);
        self.cache.insert(path.clone(), v.clone());
        v
    }

    pub fn clear(&mut self) {
        self.cache.clear();
    }

    /// Album art from the media controls (premultiplied RGBA).
    pub fn set_cover(&mut self, data: Option<&[u8]>, side: u32) {
        self.cover = data.and_then(|d| {
            let mut p = Pixmap::new(side, side)?;
            if d.len() == p.data().len() {
                p.data_mut().copy_from_slice(d);
                Some(Rc::new(p))
            } else {
                None
            }
        });
    }
}

#[derive(Clone, Copy, PartialEq)]
enum HAlign {
    Left,
    Center,
    Right,
}

#[derive(Clone, Copy, PartialEq)]
enum VAlign {
    Top,
    Center,
    Bottom,
}

fn parse_align(s: &str) -> (HAlign, VAlign) {
    let l = s.to_ascii_lowercase();
    let h = if l.starts_with("center") {
        HAlign::Center
    } else if l.starts_with("right") {
        HAlign::Right
    } else {
        HAlign::Left
    };
    let v = if l.ends_with("bottom") {
        VAlign::Bottom
    } else if l.len() > 6 && (l.ends_with("center") && l != "center") {
        VAlign::Center
    } else {
        VAlign::Top
    };
    (h, v)
}

struct TextLine {
    text: String,
    width: f32,
}

enum Body {
    Text {
        lines: Vec<TextLine>,
        family: String,
        weight: Weight,
        size: f32,
        color: Rgba,
        align: HAlign,
        line_h: f32,
        ascent: f32,
        effect: Option<(bool, Rgba)>,
        max_w: f32,
    },
    Bar {
        frac: f32,
        color: Rgba,
        vertical: bool,
        flip: bool,
        radius: f32,
    },
    Graph {
        lines: Vec<(Vec<f32>, Rgba)>,
        width: f32,
        fill: bool,
        histogram: bool,
        grid: Option<(usize, Rgba)>,
        flip: bool,
    },
    Ring {
        frac: f32,
        start: f32,
        sweep: f32,
        r_in: f32,
        r_out: f32,
        solid: bool,
        width: f32,
        color: Rgba,
        track: Option<Rgba>,
        round: bool,
    },
    Image {
        img: Option<Rc<Pixmap>>,
        mode: u32,
        alpha: f32,
        radius: f32,
    },
    Shapes(Vec<ShapeItem>),
    Nothing,
}

struct ShapeItem {
    path: Path,
    fill: Option<Fill>,
    stroke: Option<(f32, Rgba)>,
    bounds: (f32, f32, f32, f32),
}

#[derive(Clone)]
enum Fill {
    Solid(Rgba),
    Gradient(f32, Vec<(Rgba, f32)>),
}

struct Placed {
    name: String,
    x: f32,
    y: f32,
    w: f32,
    h: f32,
    bg: Option<Rgba>,
    bg_radius: f32,
    pad: (f32, f32, f32, f32),
    body: Body,
}

fn split4(s: &str) -> Vec<f32> {
    s.split(',').filter_map(|p| p.trim().parse::<f32>().ok()).collect()
}

/// Parses X=/Y=: a number or (formula), optionally ending in r (relative to
/// the previous meter's position) or R (to its far edge).
fn pos(e: &Engine, s: Option<String>) -> (f32, u8) {
    let Some(s) = s else { return (0.0, 0) };
    let t = s.trim();
    let (body, rel) = if let Some(b) = t.strip_suffix('r') {
        (b, b'r')
    } else if let Some(b) = t.strip_suffix('R') {
        (b, b'R')
    } else {
        (t, 0)
    };
    (e.num(body).unwrap_or(0.0) as f32, rel)
}

fn num_opt(e: &Engine, m: &str, k: &str) -> Option<f32> {
    e.opt(m, k).and_then(|v| e.num(&v)).map(|v| v as f32)
}

fn meter_measures(e: &Engine, m: &str) -> Vec<usize> {
    let mut out = Vec::new();
    for i in 1..=16 {
        let key = if i == 1 { "MeasureName".to_string() } else { format!("MeasureName{i}") };
        match e.opt(m, &key) {
            Some(n) => {
                if let Some(idx) = e.measure_index(n.trim()) {
                    out.push(idx);
                } else {
                    out.push(usize::MAX);
                }
            }
            None if i > 1 => break,
            None => {}
        }
    }
    while out.last() == Some(&usize::MAX) {
        out.pop();
    }
    out
}

fn num_format(e: &Engine, m: &str) -> NumFormat {
    NumFormat {
        percentual: e.opt(m, "Percentual").map(|v| truthy(&v)).unwrap_or(false),
        autoscale: e.opt(m, "AutoScale").and_then(|v| v.trim().chars().next()).and_then(|c| c.to_digit(10)).unwrap_or(0),
        decimals: e.opt(m, "NumOfDecimals").and_then(|v| v.trim().parse::<usize>().ok()).map(|d| d.min(10)),
        scale: e.opt(m, "Scale").and_then(|v| v.trim().parse::<f64>().ok()).filter(|v| *v != 0.0).unwrap_or(1.0),
        force_number: false,
    }
}

/// Saves the current values of every Line and Histogram meter's measures.
/// Call once per update, after `Engine::update`.
pub fn sample_graphs(e: &mut Engine) {
    let meters = e.meters.clone();
    for m in meters {
        let ty = e.opt(&m, "Meter").unwrap_or_default().to_ascii_lowercase();
        if ty != "line" && ty != "histogram" {
            continue;
        }
        let w = num_opt(e, &m, "W").unwrap_or(100.0).clamp(2.0, 4000.0) as usize;
        let ids = meter_measures(e, &m);
        let vals: Vec<f64> = ids.iter().map(|&i| if i == usize::MAX { 0.0 } else { e.states[i].value }).collect();
        let h = e.history.entry(m.to_ascii_lowercase()).or_default();
        h.resize_with(vals.len(), VecDeque::new);
        for (q, v) in h.iter_mut().zip(vals) {
            q.push_back(v);
            while q.len() > w {
                q.pop_front();
            }
        }
    }
}

fn gradient_stops(e: &Engine, meter: &str, name: &str) -> Option<Fill> {
    // MyGradient=180 | 255,0,0 ; 0.0 | 0,0,255 ; 1.0
    let def = e.opt(meter, name)?;
    let mut parts = def.split('|');
    let angle: f32 = parts.next()?.trim().parse().ok()?;
    let mut stops = Vec::new();
    for p in parts {
        let mut it = p.split(';');
        let c = color(it.next()?)?;
        let off: f32 = it.next().and_then(|o| o.trim().parse().ok()).unwrap_or(0.0);
        stops.push((c, off.clamp(0.0, 1.0)));
    }
    if stops.len() < 2 {
        return None;
    }
    Some(Fill::Gradient(angle, stops))
}

fn parse_shape(e: &Engine, meter: &str, def: &str) -> Option<ShapeItem> {
    let mut segs: Vec<String> = def.split('|').map(|s| s.trim().to_string()).collect();
    // Extend Name1, Name2: more modifiers from other options of the meter.
    let mut i = 1;
    while i < segs.len() {
        if let Some(rest) = segs[i].strip_prefix("Extend").or_else(|| segs[i].strip_prefix("extend")) {
            let names: Vec<String> = rest.split(',').map(|s| s.trim().to_string()).collect();
            segs.remove(i);
            for n in names.iter().rev() {
                if let Some(v) = e.opt(meter, n) {
                    for (j, s) in v.split('|').enumerate() {
                        segs.insert(i + j, s.trim().to_string());
                    }
                }
            }
        } else {
            i += 1;
        }
    }
    let first = segs.first()?;
    let (kind, args) = first.split_once(char::is_whitespace).unwrap_or((first.as_str(), ""));
    let a: Vec<f32> = args.split(',').filter_map(|p| e.num(p.trim()).map(|v| v as f32)).collect();
    let (path, bounds) = match kind.to_ascii_lowercase().as_str() {
        "rectangle" if a.len() >= 4 => {
            let r = a.get(4).copied().unwrap_or(0.0);
            (rrect_path(a[0], a[1], a[2], a[3], r)?, (a[0], a[1], a[2], a[3]))
        }
        "ellipse" if a.len() >= 3 => {
            let (rx, ry) = (a[2], a.get(3).copied().unwrap_or(a[2]));
            let rect = Rect::from_xywh(a[0] - rx, a[1] - ry, rx * 2.0, ry * 2.0)?;
            (PathBuilder::from_oval(rect)?, (a[0] - rx, a[1] - ry, rx * 2.0, ry * 2.0))
        }
        "line" if a.len() >= 4 => {
            let mut pb = PathBuilder::new();
            pb.move_to(a[0], a[1]);
            pb.line_to(a[2], a[3]);
            (pb.finish()?, (a[0].min(a[2]), a[1].min(a[3]), (a[2] - a[0]).abs(), (a[3] - a[1]).abs()))
        }
        "arc" if a.len() >= 4 => {
            // Arc cx, cy, radius, start degrees, sweep degrees (Glassmeter's own form).
            let (s, w) = (a[3].to_radians(), a.get(4).copied().unwrap_or(360.0).to_radians());
            (arc_path(a[0], a[1], a[2], s, w)?, (a[0] - a[2], a[1] - a[2], a[2] * 2.0, a[2] * 2.0))
        }
        "path" => {
            // Path MyPath, with MyPath=x,y | LineTo x,y | CurveTo x,y,cx,cy[,cx2,cy2] | ClosePath 1
            let def = e.opt(meter, args.trim())?;
            let mut pb = PathBuilder::new();
            let (mut minx, mut miny, mut maxx, mut maxy) = (f32::MAX, f32::MAX, f32::MIN, f32::MIN);
            let mut grow = |x: f32, y: f32| {
                minx = minx.min(x);
                miny = miny.min(y);
                maxx = maxx.max(x);
                maxy = maxy.max(y);
            };
            for (i, seg) in def.split('|').enumerate() {
                let seg = seg.trim();
                let (k, v) = if i == 0 { ("moveto", seg) } else { seg.split_once(char::is_whitespace).unwrap_or((seg, "")) };
                let n: Vec<f32> = v.split(',').filter_map(|p| e.num(p.trim()).map(|v| v as f32)).collect();
                match k.to_ascii_lowercase().as_str() {
                    "moveto" if n.len() >= 2 => {
                        pb.move_to(n[0], n[1]);
                        grow(n[0], n[1]);
                    }
                    "lineto" if n.len() >= 2 => {
                        pb.line_to(n[0], n[1]);
                        grow(n[0], n[1]);
                    }
                    "curveto" if n.len() >= 6 => {
                        pb.cubic_to(n[2], n[3], n[4], n[5], n[0], n[1]);
                        grow(n[0], n[1]);
                    }
                    "curveto" if n.len() >= 4 => {
                        pb.quad_to(n[2], n[3], n[0], n[1]);
                        grow(n[0], n[1]);
                    }
                    "closepath" if truthy(v) => pb.close(),
                    _ => {}
                }
            }
            (pb.finish()?, (minx, miny, (maxx - minx).max(0.0), (maxy - miny).max(0.0)))
        }
        _ => return None,
    };
    let mut fill = Some(Fill::Solid([255, 255, 255, 255]));
    let mut sw = 1.0f32;
    let mut sc: Rgba = [0, 0, 0, 255];
    if kind.eq_ignore_ascii_case("line") || kind.eq_ignore_ascii_case("arc") {
        fill = None;
    }
    for s in &segs[1..] {
        let (k, v) = s.split_once(char::is_whitespace).unwrap_or((s.as_str(), ""));
        match k.to_ascii_lowercase().as_str() {
            "fill" => {
                let (fk, fv) = v.trim().split_once(char::is_whitespace).unwrap_or((v.trim(), ""));
                match fk.to_ascii_lowercase().as_str() {
                    "color" => fill = color(fv).map(Fill::Solid),
                    "lineargradient" => fill = gradient_stops(e, meter, fv.trim()),
                    _ => {}
                }
            }
            "strokewidth" => sw = v.trim().parse().unwrap_or(1.0),
            "stroke" => {
                let (_, cv) = v.trim().split_once(char::is_whitespace).unwrap_or(("", v));
                if let Some(c) = color(cv) {
                    sc = c;
                }
            }
            _ => {}
        }
    }
    let stroke = if sw > 0.0 && sc[3] > 0 { Some((sw, sc)) } else { None };
    let grow = stroke.map(|s| s.0 / 2.0).unwrap_or(0.0);
    let b = (bounds.0 - grow, bounds.1 - grow, bounds.2 + grow * 2.0, bounds.3 + grow * 2.0);
    Some(ShapeItem { path, fill, stroke, bounds: b })
}

fn weight_of(e: &Engine, m: &str) -> Weight {
    let style = e.opt(m, "StringStyle").unwrap_or_default().to_ascii_lowercase();
    let fw = e.opt(m, "FontWeight").and_then(|v| v.trim().parse::<i32>().ok());
    match fw {
        Some(w) if w <= 350 => Weight::Light,
        Some(w) if w >= 550 => Weight::Semibold,
        Some(_) => Weight::Regular,
        None if style.contains("bold") => Weight::Semibold,
        None => Weight::Regular,
    }
}

fn case(s: String, how: &str) -> String {
    match how.trim().to_ascii_lowercase().as_str() {
        "upper" => s.to_uppercase(),
        "lower" => s.to_lowercase(),
        "proper" => s
            .split(' ')
            .map(|w| {
                let mut c = w.chars();
                match c.next() {
                    Some(f) => f.to_uppercase().collect::<String>() + &c.as_str().to_lowercase(),
                    None => String::new(),
                }
            })
            .collect::<Vec<_>>()
            .join(" "),
        _ => s,
    }
}

/// Works out where every visible meter goes and what it shows.
fn layout(e: &Engine, fonts: &mut Fonts, images: &mut Images) -> Vec<Placed> {
    let mut out: Vec<Placed> = Vec::new();
    let (mut px, mut py, mut pw, mut ph) = (0.0f32, 0.0f32, 0.0f32, 0.0f32);
    let mut pbox = (0.0f32, 0.0f32, 0.0f32, 0.0f32);
    for m in &e.meters {
        if e.is_hidden(m) {
            continue;
        }
        let ty = e.opt(m, "Meter").unwrap_or_default().to_ascii_lowercase();
        let (xv, xr) = pos(e, e.opt(m, "X"));
        let (yv, yr) = pos(e, e.opt(m, "Y"));
        let ax = match xr {
            b'r' => px + xv,
            b'R' => pbox.0 + pbox.2 + xv,
            _ => xv,
        };
        let ay = match yr {
            b'r' => py + yv,
            b'R' => pbox.1 + pbox.3 + yv,
            _ => yv,
        };
        let _ = (pw, ph);
        let w_opt = num_opt(e, m, "W");
        let h_opt = num_opt(e, m, "H");
        let pad = e.opt(m, "Padding").map(|p| split4(&p)).filter(|v| v.len() == 4).map(|v| (v[0], v[1], v[2], v[3])).unwrap_or((0.0, 0.0, 0.0, 0.0));
        let ids = meter_measures(e, m);
        let frac = |k: usize| -> f32 { ids.get(k).filter(|&&i| i != usize::MAX).map(|&i| e.states[i].fraction() as f32).unwrap_or(0.0) };
        let radius = num_opt(e, m, "CornerRadius").unwrap_or(0.0);
        let (mut w, mut h) = (w_opt.unwrap_or(0.0), h_opt.unwrap_or(0.0));
        let (mut bx, mut by) = (ax, ay);
        let body = match ty.as_str() {
            "string" => {
                let f = num_format(e, m);
                let mut text = e.opt(m, "Text").unwrap_or_else(|| if ids.is_empty() { String::new() } else { "%1".into() });
                for (k, &i) in ids.iter().enumerate().rev() {
                    let v = if i == usize::MAX { String::new() } else { e.measure_text(i, &f) };
                    text = text.replace(&format!("%{}", k + 1), &v);
                }
                text = format!("{}{}{}", e.opt(m, "Prefix").unwrap_or_default(), text, e.opt(m, "Postfix").unwrap_or_default());
                text = case(text, &e.opt(m, "StringCase").unwrap_or_default());
                let family = e.opt(m, "FontFace").unwrap_or_else(|| "Segoe UI".into());
                let size = num_opt(e, m, "FontSize").unwrap_or(10.0).max(1.0) * 4.0 / 3.0;
                let weight = weight_of(e, m);
                let col = opt_color(e, m, "FontColor").unwrap_or([0, 0, 0, 255]);
                let (ha, va) = parse_align(&e.opt(m, "StringAlign").unwrap_or_default());
                let clip = e.opt(m, "ClipString").and_then(|v| v.trim().parse::<u32>().ok()).unwrap_or(0);
                let effect = match e.opt(m, "StringEffect").unwrap_or_default().to_ascii_lowercase().as_str() {
                    "shadow" => Some((false, opt_color(e, m, "FontEffectColor").unwrap_or([0, 0, 0, 160]))),
                    "border" => Some((true, opt_color(e, m, "FontEffectColor").unwrap_or([0, 0, 0, 255]))),
                    _ => None,
                };
                let te = fonts.engine(&family);
                let (asc, desc) = te.line_metrics_pub(weight, size);
                let line_h = (asc + desc) * 1.0;
                let max_w = if w_opt.is_some() && clip > 0 { (w - pad.0 - pad.2).max(1.0) } else { 100000.0 };
                let mut raw_lines: Vec<String> = Vec::new();
                for para in text.split('\n') {
                    if clip == 2 && w_opt.is_some() {
                        raw_lines.extend(te.wrap(para, size, weight, max_w));
                    } else {
                        raw_lines.push(para.to_string());
                    }
                }
                let lines: Vec<TextLine> = raw_lines
                    .into_iter()
                    .map(|t| {
                        let t = if clip >= 1 && w_opt.is_some() { te.fit(&t, size, weight, max_w) } else { t };
                        let width = te.measure(&t, size, weight);
                        TextLine { text: t, width }
                    })
                    .collect();
                let tw = lines.iter().map(|l| l.width).fold(0.0, f32::max);
                let th = line_h * lines.len().max(1) as f32;
                if w_opt.is_none() {
                    w = tw + pad.0 + pad.2;
                }
                if h_opt.is_none() {
                    h = th + pad.1 + pad.3;
                }
                bx = match ha {
                    HAlign::Left => ax,
                    HAlign::Center => ax - w / 2.0,
                    HAlign::Right => ax - w,
                };
                by = match va {
                    VAlign::Top => ay,
                    VAlign::Center => ay - h / 2.0,
                    VAlign::Bottom => ay - h,
                };
                Body::Text { lines, family, weight, size, color: col, align: ha, line_h, ascent: asc, effect, max_w }
            }
            "bar" => {
                let vertical = !e.opt(m, "BarOrientation").unwrap_or_default().eq_ignore_ascii_case("horizontal");
                Body::Bar {
                    frac: frac(0),
                    color: opt_color(e, m, "BarColor").unwrap_or([0, 255, 0, 255]),
                    vertical,
                    flip: e.opt(m, "Flip").map(|v| truthy(&v)).unwrap_or(false),
                    radius,
                }
            }
            "line" | "histogram" => {
                let histogram = ty == "histogram";
                let auto = e.opt(m, "AutoScale").map(|v| truthy(&v)).unwrap_or(false);
                let hist = e.history.get(&m.to_ascii_lowercase());
                let mut lines = Vec::new();
                let count = if histogram { ids.len().min(2).max(1) } else { ids.len().max(1) };
                let peak = hist.map(|h| h.iter().flat_map(|q| q.iter()).fold(0.0f64, |a, &b| a.max(b))).unwrap_or(0.0);
                for k in 0..count {
                    let key = if histogram {
                        if k == 0 { "PrimaryColor".to_string() } else { "SecondaryColor".to_string() }
                    } else if k == 0 {
                        "LineColor".to_string()
                    } else {
                        format!("LineColor{}", k + 1)
                    };
                    let col = opt_color(e, m, &key).unwrap_or(if histogram { [0, 255, 0, 255] } else { [255, 255, 255, 255] });
                    let (mn, mx) = ids.get(k).filter(|&&i| i != usize::MAX).map(|&i| (e.states[i].min, e.states[i].max)).unwrap_or((0.0, 1.0));
                    let mx = if auto { peak.max(mn + 1e-9) } else { mx };
                    let vals: Vec<f32> = hist
                        .and_then(|h| h.get(k))
                        .map(|q| q.iter().map(|&v| if (mx - mn).abs() < 1e-12 { 0.0 } else { ((v - mn) / (mx - mn)).clamp(0.0, 1.0) as f32 }).collect())
                        .unwrap_or_default();
                    lines.push((vals, col));
                }
                let grid = if e.opt(m, "HorizontalLines").map(|v| truthy(&v)).unwrap_or(false) {
                    Some((num_opt(e, m, "HorizontalLinesCount").unwrap_or(4.0).clamp(1.0, 50.0) as usize, opt_color(e, m, "HorizontalColor").unwrap_or([255, 255, 255, 40])))
                } else {
                    None
                };
                Body::Graph {
                    lines,
                    width: num_opt(e, m, "LineWidth").unwrap_or(1.0).max(0.2),
                    fill: e.opt(m, "Fill").map(|v| truthy(&v)).unwrap_or(false),
                    histogram,
                    grid,
                    flip: e.opt(m, "Flip").map(|v| truthy(&v)).unwrap_or(false),
                }
            }
            "roundline" => {
                if w_opt.is_none() || h_opt.is_none() {
                    let r = num_opt(e, m, "LineLength").unwrap_or(20.0);
                    w = w_opt.unwrap_or(r * 2.0);
                    h = h_opt.unwrap_or(r * 2.0);
                }
                Body::Ring {
                    frac: frac(0),
                    start: num_opt(e, m, "StartAngle").unwrap_or(0.0),
                    sweep: num_opt(e, m, "RotationAngle").unwrap_or(std::f32::consts::TAU),
                    r_in: num_opt(e, m, "LineStart").unwrap_or(0.0),
                    r_out: num_opt(e, m, "LineLength").unwrap_or(20.0),
                    solid: e.opt(m, "Solid").map(|v| truthy(&v)).unwrap_or(false),
                    width: num_opt(e, m, "LineWidth").unwrap_or(1.0),
                    color: opt_color(e, m, "LineColor").unwrap_or([255, 255, 255, 255]),
                    track: opt_color(e, m, "TrackColor"),
                    round: e.opt(m, "LineCap").map(|v| v.eq_ignore_ascii_case("round")).unwrap_or(false),
                }
            }
            "image" => {
                let mut name = e.opt(m, "ImageName").unwrap_or_default();
                if let Some(&i) = ids.first().filter(|&&i| i != usize::MAX) {
                    let t = e.states[i].text.clone().unwrap_or_default();
                    name = if name.is_empty() { t } else { name.replace("%1", &t) };
                }
                let img = if name == COVER {
                    images.cover.clone()
                } else if name.trim().is_empty() {
                    None
                } else {
                    let mut p = PathBuf::from(name.trim());
                    if p.is_relative() {
                        p = e.ctx.skin_dir().join(p);
                    }
                    if p.extension().is_none() {
                        p.set_extension("png");
                    }
                    images.get(&p)
                };
                if let Some(i) = &img {
                    let (iw, ih) = (i.width() as f32, i.height() as f32);
                    match (w_opt, h_opt) {
                        (None, None) => {
                            w = iw;
                            h = ih;
                        }
                        (Some(ww), None) => h = ww * ih / iw,
                        (None, Some(hh)) => w = hh * iw / ih,
                        _ => {}
                    }
                }
                Body::Image {
                    img,
                    mode: e.opt(m, "PreserveAspectRatio").and_then(|v| v.trim().parse().ok()).unwrap_or(0),
                    alpha: num_opt(e, m, "ImageAlpha").unwrap_or(255.0).clamp(0.0, 255.0) / 255.0,
                    radius,
                }
            }
            "shape" => {
                let mut items = Vec::new();
                for i in 1..=64 {
                    let key = if i == 1 { "Shape".to_string() } else { format!("Shape{i}") };
                    match e.opt(m, &key) {
                        Some(d) => {
                            if let Some(s) = parse_shape(e, m, &d) {
                                items.push(s);
                            }
                        }
                        None if i > 1 => break,
                        None => {}
                    }
                }
                if w_opt.is_none() || h_opt.is_none() {
                    let r = items.iter().map(|s| s.bounds.0 + s.bounds.2).fold(0.0f32, f32::max);
                    let b = items.iter().map(|s| s.bounds.1 + s.bounds.3).fold(0.0f32, f32::max);
                    w = w_opt.unwrap_or(r);
                    h = h_opt.unwrap_or(b);
                }
                Body::Shapes(items)
            }
            _ => Body::Nothing,
        };
        let bg = opt_color(e, m, "SolidColor").filter(|c| c[3] > 0);
        px = ax;
        py = ay;
        pw = w;
        ph = h;
        pbox = (bx, by, w, h);
        out.push(Placed { name: m.clone(), x: bx, y: by, w, h, bg, bg_radius: radius, pad, body });
    }
    out
}

fn fill_paint(f: &Fill, bounds: (f32, f32, f32, f32)) -> Paint<'static> {
    match f {
        Fill::Solid(c) => paint(*c),
        Fill::Gradient(angle, stops) => {
            let (x, y, w, h) = bounds;
            let (cx, cy) = (x + w / 2.0, y + h / 2.0);
            let a = angle.to_radians();
            let half = (w * a.cos().abs() + h * a.sin().abs()) / 2.0;
            let (dx, dy) = (a.cos() * half, a.sin() * half);
            let st: Vec<GradientStop> = stops.iter().map(|(c, o)| GradientStop::new(*o, Color::from_rgba8(c[0], c[1], c[2], c[3]))).collect();
            match LinearGradient::new(Point::from_xy(cx - dx, cy - dy), Point::from_xy(cx + dx, cy + dy), st, SpreadMode::Pad, Transform::identity()) {
                Some(sh) => Paint { shader: sh, anti_alias: true, ..Paint::default() },
                None => paint(stops[0].0),
            }
        }
    }
}

/// Skin-wide background options.
pub struct SkinLook {
    pub color: Option<Rgba>,
    pub color2: Option<(Rgba, f32)>,
    pub radius: f32,
    pub border: Option<(Rgba, f32)>,
    pub blur: bool,
    pub shadow: bool,
    pub width: Option<f32>,
    pub height: Option<f32>,
}

pub fn skin_look(e: &Engine) -> SkinLook {
    let mode = e.skin_opt("BackgroundMode").and_then(|v| v.trim().parse::<i32>().ok());
    let col = e.skin_opt("SolidColor").and_then(|v| color(&v));
    let blur = e.skin_opt("Blur").map(|v| truthy(&v)).unwrap_or(false);
    // Rainmeter draws SolidColor only with BackgroundMode=2; Glassmeter also
    // draws it when BackgroundMode isn't given.
    let bg = if mode.map(|m| m == 2).unwrap_or(true) || blur { col } else { None };
    SkinLook {
        color: bg,
        color2: e.skin_opt("SolidColor2").and_then(|v| color(&v)).map(|c| (c, e.skin_opt("GradientAngle").and_then(|a| a.trim().parse().ok()).unwrap_or(0.0))),
        radius: e.skin_opt("CornerRadius").and_then(|v| e.num(&v)).unwrap_or(0.0) as f32,
        border: e.skin_opt("BorderColor").and_then(|v| color(&v)).map(|c| (c, e.skin_opt("BorderWidth").and_then(|v| e.num(&v)).unwrap_or(1.0) as f32)),
        blur,
        shadow: e.skin_opt("Shadow").map(|v| truthy(&v)).unwrap_or(false),
        width: e.skin_opt("SkinWidth").and_then(|v| e.num(&v)).map(|v| v as f32),
        height: e.skin_opt("SkinHeight").and_then(|v| e.num(&v)).map(|v| v as f32),
    }
}

pub const SHADOW_MARGIN: f32 = 14.0;

/// Draws the skin. `backdrop` and `win_at` (where the skin's top-left
/// corner is on screen, device pixels) are for the frosted background.
pub fn render(e: &Engine, fonts: &mut Fonts, images: &mut Images, scale: f32, backdrop: Option<&Backdrop>, win_at: (i32, i32)) -> Frame {
    let placed = layout(e, fonts, images);
    let look = skin_look(e);
    let mut sw = placed.iter().map(|p| p.x + p.w).fold(0.0f32, f32::max);
    let mut sh = placed.iter().map(|p| p.y + p.h).fold(0.0f32, f32::max);
    if let Some(w) = look.width {
        sw = w;
    }
    if let Some(h) = look.height {
        sh = h;
    }
    // A typo like X=100000 shouldn't make a giant window.
    sw = sw.ceil().clamp(1.0, 4000.0);
    sh = sh.ceil().clamp(1.0, 4000.0);
    let margin = if look.shadow { SHADOW_MARGIN } else { 0.0 };
    let pw = ((sw + margin * 2.0) * scale).ceil().max(1.0) as u32;
    let ph = ((sh + margin * 2.0) * scale).ceil().max(1.0) as u32;
    let mut pix = Pixmap::new(pw.min(6000), ph.min(6000)).unwrap_or_else(|| Pixmap::new(1, 1).unwrap());
    let base = Transform::from_row(scale, 0.0, 0.0, scale, margin * scale, margin * scale);

    // Background.
    let has_bg = look.color.is_some() || look.blur;
    if has_bg {
        let r = look.radius.min(sw / 2.0).min(sh / 2.0);
        if let Some(path) = rrect_path(0.0, 0.0, sw, sh, r) {
            if look.shadow {
                if let Some(sp) = rrect_path(2.0, 5.0, sw - 4.0, sh - 2.0, r) {
                    pix.fill_path(&sp, &paint([0, 0, 0, 90]), FillRule::Winding, base, None);
                    let (iw, ih) = (pix.width() as usize, pix.height() as usize);
                    blur(pix.data_mut(), iw, ih, (5.0 * scale).round() as usize, 3);
                }
                let mut clear = Paint::default();
                clear.blend_mode = BlendMode::Clear;
                clear.anti_alias = true;
                pix.fill_path(&path, &clear, FillRule::Winding, base, None);
            }
            if look.blur {
                if let Some(b) = backdrop {
                    let (bx, by, bw, bh) = b.screen;
                    let fx = bw as f32 / b.img.width() as f32;
                    let fy = bh as f32 / b.img.height() as f32;
                    let ox = win_at.0 as f32 + margin * scale;
                    let oy = win_at.1 as f32 + margin * scale;
                    let t = Transform::from_row(fx, 0.0, 0.0, fy, bx as f32 - ox + margin * scale, by as f32 - oy + margin * scale);
                    let pat = Pattern::new(b.img.as_ref(), SpreadMode::Pad, FilterQuality::Bilinear, 1.0, t);
                    let p = Paint { shader: pat, anti_alias: true, ..Paint::default() };
                    pix.fill_path(&path, &p, FillRule::Winding, base, None);
                }
            }
            if let Some(c) = look.color {
                let mut c = c;
                if look.blur && backdrop.is_none() {
                    c[3] = c[3].max(200);
                }
                let f = match look.color2 {
                    Some((c2, angle)) => Fill::Gradient(angle, vec![(c, 0.0), (c2, 1.0)]),
                    None => Fill::Solid(c),
                };
                pix.fill_path(&path, &fill_paint(&f, (0.0, 0.0, sw, sh)), FillRule::Winding, base, None);
            }
            if let Some((bc, bw)) = look.border {
                if let Some(rim) = rrect_path(bw / 2.0, bw / 2.0, sw - bw, sh - bw, (r - bw / 2.0).max(0.0)) {
                    pix.stroke_path(&rim, &paint(bc), &Stroke { width: bw, ..Stroke::default() }, base, None);
                }
            }
        }
    }

    let mut hits = Vec::new();
    for p in &placed {
        draw_meter(&mut pix, p, fonts, base, scale, margin);
        let actions: Vec<(String, String)> = MOUSE_KEYS.iter().filter_map(|k| e.opt(&p.name, k).map(|v| (k.to_string(), v))).collect();
        if !actions.is_empty() {
            hits.push(Hit { meter: p.name.clone(), rect: (p.x, p.y, p.w.max(1.0), p.h.max(1.0)), actions });
        }
    }
    // Skin-wide actions catch clicks anywhere on the skin.
    let skin_actions: Vec<(String, String)> = MOUSE_KEYS.iter().filter_map(|k| e.skin_opt(k).map(|v| (k.to_string(), v))).collect();
    if !skin_actions.is_empty() {
        hits.push(Hit { meter: String::new(), rect: (0.0, 0.0, sw, sh), actions: skin_actions });
    }
    Frame { pix, size: (sw, sh), margin, hits }
}

fn draw_meter(pix: &mut Pixmap, p: &Placed, fonts: &mut Fonts, base: Transform, scale: f32, margin: f32) {
    if let Some(bg) = p.bg {
        if let Some(path) = rrect_path(p.x, p.y, p.w, p.h, p.bg_radius) {
            pix.fill_path(&path, &paint(bg), FillRule::Winding, base, None);
        }
    }
    let (x, y, w, h) = (p.x + p.pad.0, p.y + p.pad.1, p.w - p.pad.0 - p.pad.2, p.h - p.pad.1 - p.pad.3);
    match &p.body {
        Body::Text { lines, family, weight, size, color, align, line_h, ascent, effect, max_w } => {
            let te = fonts.engine(family);
            let block_h = line_h * lines.len() as f32;
            let top = y + ((h - block_h) / 2.0).max(0.0) * 0.0;
            for (i, l) in lines.iter().enumerate() {
                if l.text.is_empty() {
                    continue;
                }
                let lx = match align {
                    HAlign::Left => x,
                    HAlign::Center => x + (w - l.width) / 2.0,
                    HAlign::Right => x + w - l.width,
                };
                let base_y = top + line_h * i as f32 + ascent;
                let mut draw = |dx: f32, dy: f32, c: Rgba| {
                    let img = te.image(&l.text, size * scale, *weight, c, max_w * scale + 2.0);
                    if let Some(ip) = img.pix.as_ref() {
                        let px = ((lx + margin) * scale + dx).round() as i32 - img.left;
                        let py = ((base_y + margin) * scale + dy).round() as i32 - img.baseline;
                        pix.draw_pixmap(px, py, ip.as_ref(), &PixmapPaint::default(), Transform::identity(), None);
                    }
                };
                if let Some((border, ec)) = effect {
                    let o = scale.max(1.0);
                    if *border {
                        for (dx, dy) in [(-o, 0.0), (o, 0.0), (0.0, -o), (0.0, o), (-o, -o), (o, o), (-o, o), (o, -o)] {
                            draw(dx, dy, *ec);
                        }
                    } else {
                        draw(o, o, *ec);
                    }
                }
                draw(0.0, 0.0, *color);
            }
        }
        Body::Bar { frac, color, vertical, flip, radius } => {
            let f = frac.clamp(0.0, 1.0);
            if f <= 0.0 || w <= 0.0 || h <= 0.0 {
                return;
            }
            let (bx, by, bw, bh) = if *vertical {
                let bh = h * f;
                if *flip { (x, y, w, bh) } else { (x, y + h - bh, w, bh) }
            } else {
                let bw = w * f;
                if *flip { (x + w - bw, y, bw, h) } else { (x, y, bw, h) }
            };
            let r = radius.min(bw / 2.0).min(bh / 2.0);
            if let Some(path) = rrect_path(bx, by, bw, bh, r) {
                pix.fill_path(&path, &paint(*color), FillRule::Winding, base, None);
            }
        }
        Body::Graph { lines, width, fill, histogram, grid, flip } => {
            if w <= 1.0 || h <= 1.0 {
                return;
            }
            if let Some((n, gc)) = grid {
                for i in 0..=*n {
                    let gy = y + h * i as f32 / *n as f32;
                    let mut pb = PathBuilder::new();
                    pb.move_to(x, gy);
                    pb.line_to(x + w, gy);
                    if let Some(path) = pb.finish() {
                        pix.stroke_path(&path, &paint(*gc), &Stroke { width: 1.0 / scale.max(1.0), ..Stroke::default() }, base, None);
                    }
                }
            }
            let clip_rect = Rect::from_xywh(x, y, w, h);
            for (vals, col) in lines {
                if vals.len() < 2 {
                    continue;
                }
                let n = vals.len();
                let step = 1.0f32;
                let start_x = x + w - (n as f32 - 1.0) * step;
                let yy = |v: f32| if *flip { y + v * h } else { y + h - v * h };
                if *histogram {
                    let mut pb = PathBuilder::new();
                    pb.move_to(start_x - step, yy(0.0));
                    for (i, &v) in vals.iter().enumerate() {
                        let px = start_x + i as f32 * step;
                        pb.line_to(px - step, yy(v));
                        pb.line_to(px, yy(v));
                    }
                    pb.line_to(x + w, yy(0.0));
                    pb.close();
                    if let Some(path) = pb.finish() {
                        pix.fill_path(&path, &paint(*col), FillRule::Winding, base, None);
                    }
                    continue;
                }
                let mut pb = PathBuilder::new();
                for (i, &v) in vals.iter().enumerate() {
                    let px = start_x + i as f32 * step;
                    if i == 0 {
                        pb.move_to(px, yy(v));
                    } else {
                        pb.line_to(px, yy(v));
                    }
                }
                if *fill {
                    let mut fb = PathBuilder::new();
                    fb.move_to(start_x, yy(0.0));
                    for (i, &v) in vals.iter().enumerate() {
                        fb.line_to(start_x + i as f32 * step, yy(v));
                    }
                    fb.line_to(x + w, yy(0.0));
                    fb.close();
                    if let (Some(path), Some(_r)) = (fb.finish(), clip_rect) {
                        let top = Color::from_rgba8(col[0], col[1], col[2], (col[3] as f32 * 0.45) as u8);
                        let bot = Color::from_rgba8(col[0], col[1], col[2], 0);
                        let peak = vals.iter().copied().fold(0.0f32, f32::max).max(0.05);
                        let (y0, y1) = (yy(peak), yy(0.0));
                        let shader = LinearGradient::new(Point::from_xy(0.0, y0), Point::from_xy(0.0, y1), vec![GradientStop::new(0.0, top), GradientStop::new(1.0, bot)], SpreadMode::Pad, Transform::identity());
                        if let Some(s) = shader {
                            let pt = Paint { shader: s, anti_alias: true, ..Paint::default() };
                            pix.fill_path(&path, &pt, FillRule::Winding, base, None);
                        }
                    }
                }
                if let Some(path) = pb.finish() {
                    let st = Stroke { width: *width, line_join: LineJoin::Round, line_cap: LineCap::Round, ..Stroke::default() };
                    pix.stroke_path(&path, &paint(*col), &st, base, None);
                }
            }
        }
        Body::Ring { frac, start, sweep, r_in, r_out, solid, width, color, track, round } => {
            let (cx, cy) = (x + w / 2.0, y + h / 2.0);
            let a = sweep * frac.clamp(0.0, 1.0);
            if *solid {
                let mid = (r_in + r_out) / 2.0;
                let thick = (r_out - r_in).abs().max(0.5);
                let cap = if *round { LineCap::Round } else { LineCap::Butt };
                let st = Stroke { width: thick, line_cap: cap, ..Stroke::default() };
                if let Some(tc) = track {
                    if let Some(path) = arc_path(cx, cy, mid, *start, *sweep) {
                        let tst = Stroke { width: thick, line_cap: if (sweep.abs() - std::f32::consts::TAU).abs() < 0.01 { LineCap::Butt } else { cap }, ..Stroke::default() };
                        pix.stroke_path(&path, &paint(*tc), &tst, base, None);
                    }
                }
                if a.abs() > 0.001 {
                    if let Some(path) = arc_path(cx, cy, mid, *start, a) {
                        pix.stroke_path(&path, &paint(*color), &st, base, None);
                    }
                }
            } else {
                let ang = start + a;
                let mut pb = PathBuilder::new();
                pb.move_to(cx + r_in * ang.cos(), cy + r_in * ang.sin());
                pb.line_to(cx + r_out * ang.cos(), cy + r_out * ang.sin());
                if let Some(path) = pb.finish() {
                    let st = Stroke { width: *width, line_cap: LineCap::Round, ..Stroke::default() };
                    pix.stroke_path(&path, &paint(*color), &st, base, None);
                }
            }
        }
        Body::Image { img, mode, alpha, radius } => {
            let Some(img) = img else { return };
            if w <= 0.0 || h <= 0.0 {
                return;
            }
            let (iw, ih) = (img.width() as f32, img.height() as f32);
            let (kx, ky, ox, oy) = match mode {
                1 => {
                    let k = (w / iw).min(h / ih);
                    (k, k, (w - iw * k) / 2.0, (h - ih * k) / 2.0)
                }
                2 => {
                    let k = (w / iw).max(h / ih);
                    (k, k, (w - iw * k) / 2.0, (h - ih * k) / 2.0)
                }
                _ => (w / iw, h / ih, 0.0, 0.0),
            };
            let (dx, dy, dw, dh) = if *mode == 1 { (x + ox, y + oy, iw * kx, ih * ky) } else { (x, y, w, h) };
            let Some(path) = rrect_path(dx, dy, dw, dh, *radius) else { return };
            let st = Transform::from_row(kx, 0.0, 0.0, ky, x + ox, y + oy);
            let pat = Pattern::new(img.as_ref().as_ref(), SpreadMode::Pad, FilterQuality::Bicubic, *alpha, st);
            let pt = Paint { shader: pat, anti_alias: true, ..Paint::default() };
            pix.fill_path(&path, &pt, FillRule::Winding, base, None);
        }
        Body::Shapes(items) => {
            let t = base.pre_translate(p.x, p.y);
            for s in items {
                if let Some(f) = &s.fill {
                    pix.fill_path(&s.path, &fill_paint(f, s.bounds), FillRule::Winding, t, None);
                }
                if let Some((sw, sc)) = s.stroke {
                    let st = Stroke { width: sw, line_cap: LineCap::Round, line_join: LineJoin::Round, ..Stroke::default() };
                    pix.stroke_path(&s.path, &paint(sc), &st, t, None);
                }
            }
        }
        Body::Nothing => {}
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::engine::Context;
    use crate::fonts::{FileFonts, Style};
    use crate::ini;
    use crate::sysdata::SysData;
    use crate::util::Names;

    fn fonts() -> Fonts {
        let dir = "/usr/share/fonts/opentype/inter/";
        Fonts::new(Box::new(FileFonts {
            families: vec![
                ("Segoe UI".into(), Style::Regular, format!("{dir}Inter-Regular.otf")),
                ("Segoe UI".into(), Style::Bold, format!("{dir}Inter-Bold.otf")),
            ],
            fallback_files: vec![],
            default: "Segoe UI".into(),
        }))
    }

    fn eng(t: &str) -> Engine {
        Engine::from_ini(Context { config: "T".into(), file: "T.ini".into(), ..Default::default() }, ini::parse(t), Names::default())
    }

    #[test]
    fn relative_positions_and_size() {
        let mut e = eng(
            "[Skin]\nSolidColor=0,0,0,128\nCornerRadius=10\n[MeasureCPU]\nMeasure=CPU\n\
             [A]\nMeter=Bar\nMeasureName=MeasureCPU\nX=10\nY=10\nW=100\nH=8\nBarOrientation=Horizontal\n\
             [B]\nMeter=Bar\nMeasureName=MeasureCPU\nX=0r\nY=4R\nW=100\nH=8\n\
             [C]\nMeter=Shape\nX=120\nY=0\nShape=Rectangle 0,0,30,30,6 | Fill Color 255,0,0 | StrokeWidth 0\n",
        );
        e.update(&SysData { cpu: 50.0, ..Default::default() });
        let mut f = fonts();
        let mut im = Images::default();
        let placed = layout(&e, &mut f, &mut im);
        assert_eq!(placed.len(), 3);
        assert_eq!((placed[1].x, placed[1].y), (10.0, 22.0));
        let fr = render(&e, &mut f, &mut im, 2.0, None, (0, 0));
        assert_eq!(fr.size, (150.0, 30.0));
        assert_eq!((fr.pix.width(), fr.pix.height()), (300, 60));
        // Bar A is half full: drawn at its left, not at its right.
        let px = |x: u32, y: u32| fr.pix.pixel(x, y).unwrap();
        assert!(px(40, 28).green() > 200);
        assert!(px(180, 28).green() < 50);
    }

    #[test]
    fn strings_align_and_click_areas() {
        let mut e = eng(
            "[MeasureCPU]\nMeasure=CPU\n[T]\nMeter=String\nMeasureName=MeasureCPU\nText=CPU %1%\nX=100\nY=0\nStringAlign=Right\nFontSize=12\nFontColor=255,255,255\nLeftMouseUpAction=[!Refresh]\n",
        );
        e.update(&SysData { cpu: 42.0, ..Default::default() });
        let mut f = fonts();
        let mut im = Images::default();
        let fr = render(&e, &mut f, &mut im, 1.0, None, (0, 0));
        assert_eq!(fr.hits.len(), 1);
        let (x, _, w, h) = fr.hits[0].rect;
        assert!((x + w - 100.0).abs() < 0.01, "right edge at X");
        assert!(w > 30.0 && h > 12.0);
        assert!(fr.hits[0].contains(x + 1.0, 2.0));
        assert_eq!(fr.hits[0].action("leftmouseupaction"), Some("[!Refresh]"));
    }

    #[test]
    fn graphs_keep_history() {
        let mut e = eng("[MeasureCPU]\nMeasure=CPU\n[G]\nMeter=Line\nMeasureName=MeasureCPU\nW=5\nH=10\nLineColor=255,0,0\n");
        for v in [10.0, 20.0, 30.0, 40.0, 50.0, 60.0, 70.0] {
            e.update(&SysData { cpu: v, ..Default::default() });
            sample_graphs(&mut e);
        }
        let h = &e.history["g"][0];
        assert_eq!(h.len(), 5);
        assert_eq!(h.front(), Some(&30.0));
    }
}

#[cfg(test)]
mod sample_tests {
    use super::*;
    use crate::engine::Context;
    use crate::fonts::{FileFonts, Style};
    use crate::sysdata::{Disk, SysData};
    use crate::util::Names;

    /// Every sample skin loads without errors and draws something.
    #[test]
    fn sample_skins_load_and_draw() {
        let skins = std::fs::canonicalize("skins").unwrap();
        let dir = "/usr/share/fonts/opentype/inter/";
        let mut fonts = Fonts::new(Box::new(FileFonts {
            families: vec![("Segoe UI".into(), Style::Regular, format!("{dir}Inter-Regular.otf"))],
            fallback_files: vec![],
            default: "Segoe UI".into(),
        }));
        let mut count = 0;
        for cfg in ["Glass\\Clock", "Glass\\System", "Glass\\Network", "Glass\\Disks", "Glass\\Battery", "Glass\\Music", "Minimal\\Time"] {
            let folder = cfg.split('\\').fold(skins.clone(), |p, s| p.join(s));
            for f in std::fs::read_dir(&folder).unwrap().flatten() {
                let file = f.file_name().to_string_lossy().to_string();
                if !file.ends_with(".ini") {
                    continue;
                }
                let ctx = Context { skins_dir: skins.clone(), config: cfg.into(), file: file.clone(), screen: (1920, 1080), ..Default::default() };
                let mut e = Engine::load(ctx, Names::default()).unwrap();
                assert!(e.errors.is_empty(), "{cfg}\\{file}: {:?}", e.errors);
                let sys = SysData { cpu: 30.0, mem_total: 8e9, mem_used: 4e9, disks: vec![("C:".into(), Disk { total: 1e11, free: 4e10 })], ..Default::default() };
                e.update(&sys);
                sample_graphs(&mut e);
                let mut im = Images::default();
                let fr = render(&e, &mut fonts, &mut im, 1.0, None, (0, 0));
                assert!(fr.size.0 > 50.0 && fr.size.1 > 40.0, "{cfg}: {:?}", fr.size);
                assert!(fr.pix.data().chunks_exact(4).any(|p| p[3] > 0), "{cfg} drew nothing");
                count += 1;
            }
        }
        assert_eq!(count, 8);
    }
}
