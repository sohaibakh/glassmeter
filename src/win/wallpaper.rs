//! Reads each screen's wallpaper and makes a small blurred copy of it, so
//! the frosted glass shows the real wallpaper behind each widget. Runs on
//! a short-lived thread when the app starts and when the wallpaper or the
//! screens change.

use glassmeter::draw::{compose_small, wallpaper_rect, Backdrop, Fit, R};

pub const BACKDROP_W: u32 = 400;
use tiny_skia::Pixmap;
use windows::core::{HSTRING, PWSTR};
use windows::Win32::Foundation::{GENERIC_READ, RECT};
use windows::Win32::Graphics::Imaging::*;
use windows::Win32::System::Com::*;
use windows::Win32::UI::Shell::*;

struct Screen {
    rect: R,
    path: String,
}

fn take(p: PWSTR) -> String {
    if p.is_null() {
        return String::new();
    }
    let s = unsafe { p.to_string().unwrap_or_default() };
    unsafe { CoTaskMemFree(Some(p.0 as *const _)) };
    s
}

fn rr(rc: RECT) -> R {
    R::new(rc.left, rc.top, rc.right - rc.left, rc.bottom - rc.top)
}

fn fit_of(p: DESKTOP_WALLPAPER_POSITION) -> Fit {
    match p {
        DWPOS_CENTER => Fit::Center,
        DWPOS_TILE => Fit::Tile,
        DWPOS_STRETCH => Fit::Stretch,
        DWPOS_FIT => Fit::Fit,
        DWPOS_SPAN => Fit::Span,
        _ => Fit::Fill,
    }
}

/// The picture Windows last set as wallpaper, used when the settings above
/// give no file (a slideshow or Spotlight, for example).
fn transcoded() -> Option<String> {
    let desk_value = {
        use windows::core::w;
        use windows::Win32::System::Registry::*;
        let mut buf = [0u16; 520];
        let mut len = (buf.len() * 2) as u32;
        unsafe { RegGetValueW(HKEY_CURRENT_USER, w!("Control Panel\\Desktop"), w!("WallPaper"), RRF_RT_REG_SZ, None, Some(buf.as_mut_ptr() as *mut _), Some(&mut len)) }
            .is_ok()
            .then(|| super::sys::from_wide(&buf))
            .unwrap_or_default()
    };
    if desk_value.trim().is_empty() {
        return None; // a plain colour
    }
    if std::path::Path::new(&desk_value).exists() {
        return Some(desk_value);
    }
    let p = std::path::PathBuf::from(std::env::var_os("APPDATA")?).join("Microsoft\\Windows\\Themes\\TranscodedWallpaper");
    p.exists().then(|| p.display().to_string())
}

/// Decodes a picture straight to the given size, as premultiplied RGBA.
fn decode(factory: &IWICImagingFactory, path: &str, mut size: impl FnMut(u32, u32) -> (u32, u32)) -> Option<Pixmap> {
    unsafe {
        let dec = factory.CreateDecoderFromFilename(&HSTRING::from(path), None, GENERIC_READ, WICDecodeMetadataCacheOnDemand).ok()?;
        let frame = dec.GetFrame(0).ok()?;
        let (mut iw, mut ih) = (0u32, 0u32);
        frame.GetSize(&mut iw, &mut ih).ok()?;
        if iw == 0 || ih == 0 {
            return None;
        }
        let (w, h) = size(iw, ih);
        let (w, h) = (w.clamp(1, 4096), h.clamp(1, 4096));
        let scaler = factory.CreateBitmapScaler().ok()?;
        scaler.Initialize(&frame, w, h, WICBitmapInterpolationModeFant).ok()?;
        let conv = factory.CreateFormatConverter().ok()?;
        conv.Initialize(&scaler, &GUID_WICPixelFormat32bppPRGBA, WICBitmapDitherTypeNone, None, 0.0, WICBitmapPaletteTypeCustom).ok()?;
        let mut pix = Pixmap::new(w, h)?;
        conv.CopyPixels(std::ptr::null(), w * 4, pix.data_mut()).ok()?;
        Some(pix)
    }
}

/// One blurred backdrop per screen. Screens whose wallpaper can't be read
/// get a plain one in the background colour.
pub fn load(monitors: &[R]) -> Vec<Backdrop> {
    unsafe {
        let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
    }
    let out = load_inner(monitors).unwrap_or_default();
    unsafe { CoUninitialize() };
    out
}

fn load_inner(monitors: &[R]) -> Option<Vec<Backdrop>> {
    let factory: IWICImagingFactory = unsafe { CoCreateInstance(&CLSID_WICImagingFactory, None, CLSCTX_INPROC_SERVER).ok()? };
    let mut screens: Vec<Screen> = Vec::new();
    let mut fit = Fit::Fill;
    let mut bg = [24u8, 26, 32];
    if let Ok(dw) = unsafe { CoCreateInstance::<_, IDesktopWallpaper>(&DesktopWallpaper, None, CLSCTX_ALL) } {
        unsafe {
            if let Ok(p) = dw.GetPosition() {
                fit = fit_of(p);
            }
            if let Ok(c) = dw.GetBackgroundColor() {
                bg = [(c.0 & 0xFF) as u8, ((c.0 >> 8) & 0xFF) as u8, ((c.0 >> 16) & 0xFF) as u8];
            }
            let n = dw.GetMonitorDevicePathCount().unwrap_or(0);
            for i in 0..n {
                let Ok(idp) = dw.GetMonitorDevicePathAt(i) else { continue };
                let id = take(idp);
                let hid = HSTRING::from(id.as_str());
                let Ok(rc) = dw.GetMonitorRECT(&hid) else { continue };
                let path = dw.GetWallpaper(&hid).map(take).unwrap_or_default();
                screens.push(Screen { rect: rr(rc), path });
            }
        }
    }
    // Screens the wallpaper settings didn't list get the fallback picture.
    for m in monitors {
        if !screens.iter().any(|s| s.rect == *m) {
            screens.push(Screen { rect: *m, path: String::new() });
        }
    }
    let fallback = transcoded();
    let span = if fit == Fit::Span {
        let x = monitors.iter().map(|m| m.x).min().unwrap_or(0);
        let y = monitors.iter().map(|m| m.y).min().unwrap_or(0);
        let r = monitors.iter().map(|m| m.r()).max().unwrap_or(1);
        let b = monitors.iter().map(|m| m.b()).max().unwrap_or(1);
        Some(R::new(x, y, r - x, b - y))
    } else {
        None
    };

    let mut out = Vec::new();
    for s in &screens {
        if s.rect.w <= 0 || s.rect.h <= 0 {
            continue;
        }
        let k = BACKDROP_W as f32 / s.rect.w as f32;
        let (sw, sh) = (BACKDROP_W, ((s.rect.h as f32 * k).round() as u32).max(1));
        let path = if s.path.trim().is_empty() || !std::path::Path::new(&s.path).exists() { fallback.clone() } else { Some(s.path.clone()) };
        let area = span.unwrap_or(s.rect);
        let mut placed: Option<(Pixmap, f32, f32)> = None;
        if let Some(p) = &path {
            let mut at = (0.0f32, 0.0f32);
            let img = decode(&factory, p, |iw, ih| {
                let (x, y, w, h) = wallpaper_rect(fit, iw as f32, ih as f32, area.w as f32, area.h as f32);
                // From the area's corner to this screen's corner, in small pixels.
                at = ((x + (area.x - s.rect.x) as f32) * k, (y + (area.y - s.rect.y) as f32) * k);
                ((w * k).round().max(1.0) as u32, (h * k).round().max(1.0) as u32)
            });
            if let Some(img) = img {
                placed = Some((img, at.0, at.1));
            }
        }
        let small = compose_small(sw, sh, bg, placed.as_ref().map(|(p, x, y)| (p, *x, *y)), fit == Fit::Tile);
        out.push(Backdrop::new(small, (s.rect.x, s.rect.y, s.rect.w, s.rect.h)));
    }
    Some(out)
}
