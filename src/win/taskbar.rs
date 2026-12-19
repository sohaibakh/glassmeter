//! The translucent taskbar, the way TranslucentTB does it: the taskbar's
//! background effect is set with user32's SetWindowCompositionAttribute
//! (present on Windows 10 and 11 though not in the public headers). Explorer
//! resets it now and then, so it is checked twice a second and set again.
//!
//! On Windows 11 the bar draws its own background on top of that effect, so
//! a small helper (see `helper`) hides that background from inside Explorer.
//!
//! Turning it off sends the bar WM_THEMECHANGED, which makes Explorer draw
//! it exactly as Windows would.

use super::helper;
use super::sys;
use glassmeter::settings::{BarMode, Taskbar as Opts};
use std::sync::OnceLock;
use windows::core::{s, w, BOOL, PCWSTR};
use windows::Win32::Foundation::*;
use windows::Win32::Graphics::Dwm::{DwmGetWindowAttribute, DWMWA_CLOAKED};
use windows::Win32::Graphics::Gdi::{MonitorFromWindow, HMONITOR, MONITOR_DEFAULTTONULL, MONITOR_DEFAULTTOPRIMARY};
use windows::Win32::System::LibraryLoader::{GetModuleHandleW, GetProcAddress};
use windows::Win32::System::Threading::{OpenProcess, QueryFullProcessImageNameW, PROCESS_NAME_WIN32, PROCESS_QUERY_LIMITED_INFORMATION};
use windows::Win32::UI::WindowsAndMessaging::*;

const WCA_ACCENT_POLICY: u32 = 19;
const ACCENT_TRANSPARENT_GRADIENT: u32 = 2;
const ACCENT_BLUR: u32 = 3;
const ACCENT_ACRYLIC: u32 = 4;

#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Accent {
    pub state: u32,
    pub flags: u32,
    /// 0xAABBGGRR
    pub color: u32,
    pub animation: u32,
}

#[repr(C)]
struct Data {
    attrib: u32,
    data: *mut std::ffi::c_void,
    size: usize,
}

type CompFn = unsafe extern "system" fn(HWND, *mut Data) -> BOOL;

fn funcs() -> &'static (Option<CompFn>, Option<CompFn>) {
    static F: OnceLock<(Option<CompFn>, Option<CompFn>)> = OnceLock::new();
    F.get_or_init(|| unsafe {
        let Ok(user32) = GetModuleHandleW(w!("user32.dll")) else { return (None, None) };
        let set = GetProcAddress(user32, s!("SetWindowCompositionAttribute")).map(|f| std::mem::transmute::<_, CompFn>(f));
        let get = GetProcAddress(user32, s!("GetWindowCompositionAttribute")).map(|f| std::mem::transmute::<_, CompFn>(f));
        (set, get)
    })
}

fn set_accent(h: HWND, mut a: Accent) -> bool {
    let Some(f) = funcs().0 else { return false };
    let mut d = Data { attrib: WCA_ACCENT_POLICY, data: &mut a as *mut Accent as *mut _, size: std::mem::size_of::<Accent>() };
    unsafe { f(h, &mut d).as_bool() }
}

fn get_accent(h: HWND) -> Option<Accent> {
    let f = funcs().1?;
    let mut a = Accent::default();
    let mut d = Data { attrib: WCA_ACCENT_POLICY, data: &mut a as *mut Accent as *mut _, size: std::mem::size_of::<Accent>() };
    unsafe { f(h, &mut d).as_bool().then_some(a) }
}

/// Asks Explorer to draw the bar its own way again.
fn give_back(h: HWND) {
    unsafe {
        let _ = SendMessageTimeoutW(h, WM_THEMECHANGED, WPARAM(0), LPARAM(0), SMTO_ABORTIFHUNG | SMTO_NORMAL, 1000, None);
    }
}

fn abgr(rgb: [u8; 3], a: u8) -> u32 {
    (a as u32) << 24 | (rgb[2] as u32) << 16 | (rgb[1] as u32) << 8 | rgb[0] as u32
}

/// The effect for a look, or None for Windows' own look.
pub fn accent_for(mode: BarMode, color: [u8; 3], alpha: u8) -> Option<Accent> {
    let (state, a) = match mode {
        BarMode::Normal => return None,
        BarMode::Clear => (ACCENT_TRANSPARENT_GRADIENT, 0),
        BarMode::Tinted => (ACCENT_TRANSPARENT_GRADIENT, alpha),
        BarMode::Blur => (ACCENT_BLUR, alpha),
        // Acrylic draws wrongly with a fully clear colour.
        BarMode::Acrylic => (ACCENT_ACRYLIC, alpha.max(0x10)),
    };
    Some(Accent { state, flags: 2, color: abgr(color, a), animation: 0 })
}

/// All taskbars: the main one and one per extra screen.
pub fn find_bars() -> Vec<HWND> {
    let mut v = Vec::new();
    unsafe {
        if let Ok(h) = FindWindowW(w!("Shell_TrayWnd"), PCWSTR::null()) {
            v.push(h);
        }
        let mut after: Option<HWND> = None;
        while let Ok(h) = FindWindowExW(None, after, w!("Shell_SecondaryTrayWnd"), PCWSTR::null()) {
            v.push(h);
            after = Some(h);
            if v.len() > 16 {
                break;
            }
        }
    }
    v
}

fn cloaked(w: HWND) -> bool {
    let mut c = 0u32;
    unsafe { DwmGetWindowAttribute(w, DWMWA_CLOAKED, &mut c as *mut u32 as *mut _, 4).is_ok() && c != 0 }
}

/// True when a maximised window is on this monitor.
fn maximised_on(mon: HMONITOR) -> bool {
    struct Find {
        mon: HMONITOR,
        hit: bool,
    }
    unsafe extern "system" fn each(w: HWND, lp: LPARAM) -> BOOL {
        let f = &mut *(lp.0 as *mut Find);
        if IsWindowVisible(w).as_bool() && IsZoomed(w).as_bool() && !IsIconic(w).as_bool() && !cloaked(w) && MonitorFromWindow(w, MONITOR_DEFAULTTONULL) == f.mon {
            f.hit = true;
            return FALSE;
        }
        TRUE
    }
    let mut f = Find { mon, hit: false };
    unsafe {
        let _ = EnumWindows(Some(each), LPARAM(&mut f as *mut Find as isize));
    }
    f.hit
}

fn process_name(h: HWND) -> String {
    unsafe {
        let mut pid = 0u32;
        GetWindowThreadProcessId(h, Some(&mut pid));
        let Ok(p) = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid) else { return String::new() };
        let mut buf = [0u16; 512];
        let mut len = buf.len() as u32;
        let ok = QueryFullProcessImageNameW(p, PROCESS_NAME_WIN32, windows::core::PWSTR(buf.as_mut_ptr()), &mut len).is_ok();
        let _ = CloseHandle(p);
        if ok {
            String::from_utf16_lossy(&buf[..len as usize]).rsplit('\\').next().unwrap_or("").to_ascii_lowercase()
        } else {
            String::new()
        }
    }
}

/// True when the Start menu, search or the action centre is open.
pub fn start_open() -> bool {
    unsafe {
        let fg = GetForegroundWindow();
        if fg.is_invalid() {
            return false;
        }
        if sys::class_name(fg) != "Windows.UI.Core.CoreWindow" {
            return false;
        }
        matches!(process_name(fg).as_str(), "startmenuexperiencehost.exe" | "searchhost.exe" | "searchapp.exe" | "searchui.exe" | "shellexperiencehost.exe")
    }
}

pub struct Bars {
    /// (bar, what we last set on it)
    applied: Vec<(HWND, Option<Accent>)>,
    start_open: bool,
    helper_on: bool,
}

impl Bars {
    pub fn new() -> Bars {
        Bars { applied: Vec::new(), start_open: false, helper_on: false }
    }

    pub fn is_on(&self) -> bool {
        self.applied.iter().any(|(_, a)| a.is_some())
    }

    pub fn set_start_open(&mut self, open: bool) -> bool {
        let changed = self.start_open != open;
        self.start_open = open;
        changed
    }

    /// What each bar should look like now.
    fn wanted(&self, o: &Opts, bar: HWND) -> Option<Accent> {
        if !o.enabled {
            return None;
        }
        let mut mode = o.mode;
        if self.start_open {
            if let Some(m) = o.start_open {
                mode = m;
            }
        } else if let Some(m) = o.maximised {
            if m != mode {
                let mon = unsafe { MonitorFromWindow(bar, MONITOR_DEFAULTTOPRIMARY) };
                if maximised_on(mon) {
                    mode = m;
                }
            }
        }
        accent_for(mode, o.color, o.alpha)
    }

    /// Applies the settings to every bar. `force` sets the effect even if
    /// Explorer seems to have it already.
    pub fn apply(&mut self, o: &Opts, force: bool) {
        let bars = find_bars();
        // Bars that went away (screen unplugged, Explorer restarted).
        self.applied.retain(|(h, _)| bars.contains(h));
        for h in bars {
            let want = self.wanted(o, h);
            let idx = match self.applied.iter().position(|(b, _)| *b == h) {
                Some(i) => i,
                None => {
                    self.applied.push((h, None));
                    self.applied.len() - 1
                }
            };
            let had = self.applied[idx].1;
            match want {
                Some(a) => {
                    let current = get_accent(h);
                    let differs = current.map(|c| c.state != a.state || c.color != a.color).unwrap_or(true);
                    if force || had != Some(a) || differs {
                        set_accent(h, a);
                    }
                    self.applied[idx].1 = Some(a);
                }
                None => {
                    if had.is_some() {
                        give_back(h);
                        self.applied[idx].1 = None;
                    }
                }
            }
        }
        // Windows 11: hide the bar's own background while any effect is on.
        let want_helper = o.enabled && o.win11_helper && sys::build_number() >= 22000 && self.is_on();
        if want_helper != self.helper_on {
            if want_helper {
                helper::show_background(false);
            } else {
                helper::show_background(true);
            }
            self.helper_on = want_helper;
        }
    }

    /// Puts every bar back as Windows draws it.
    pub fn restore(&mut self) {
        for (h, a) in self.applied.drain(..) {
            if a.is_some() {
                give_back(h);
            }
        }
        if self.helper_on {
            helper::show_background(true);
            self.helper_on = false;
        }
    }

    /// Forget the bars, after Explorer restarted (its new bars are normal).
    pub fn forget(&mut self) {
        self.applied.clear();
        self.helper_on = false;
    }

    pub fn helper_active(&self) -> bool {
        self.helper_on
    }
}

/// Last-resort undo from the watchdog, without the app's records.
pub fn emergency_restore() {
    for h in find_bars() {
        give_back(h);
    }
    helper::unload();
}
