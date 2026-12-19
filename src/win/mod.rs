//! The Windows app: a tray icon, one small layered window per loaded skin,
//! the translucent taskbar, and a tiny watchdog process that puts the
//! taskbar back if the app is ever ended by force.

mod helper;
mod media;
mod sample;
mod sys;
mod taskbar;
mod wallpaper;

use glassmeter::draw::{Backdrop, R};
use glassmeter::engine::{parse_bangs, Bang, Context, Engine};
use glassmeter::fonts::Fonts;
use glassmeter::render::{self, Hit, Images};
use glassmeter::settings::*;
use glassmeter::sysdata::{Media, Needs};
use glassmeter::util::Names;
use std::cell::RefCell;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicIsize, Ordering};
use std::sync::mpsc::{channel, Sender};
use std::sync::{Arc, Mutex};
use std::time::Instant;
use tiny_skia::Pixmap;
use windows::core::{w, HSTRING, PCWSTR};
use windows::Win32::Foundation::*;
use windows::Win32::Graphics::Gdi::*;
use windows::Win32::System::Com::{CoInitializeEx, COINIT_APARTMENTTHREADED};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::System::RemoteDesktop::{WTSRegisterSessionNotification, NOTIFY_FOR_THIS_SESSION};
use windows::Win32::System::Threading::*;
use windows::Win32::UI::Accessibility::{SetWinEventHook, UnhookWinEvent, HWINEVENTHOOK};
use windows::Win32::UI::Input::KeyboardAndMouse::{GetKeyState, ReleaseCapture, SetCapture, TrackMouseEvent, TME_LEAVE, TRACKMOUSEEVENT, VK_CONTROL, VK_MENU};
use windows::Win32::UI::Shell::*;
use windows::Win32::UI::WindowsAndMessaging::*;

include!(concat!(env!("OUT_DIR"), "/samples.rs"));

const APP_NAME: &str = "Glassmeter";
const SKIN_CLASS: PCWSTR = w!("Glassmeter.Skin");
const HUB_CLASS: PCWSTR = w!("Glassmeter.Hub");
const GUIDE_NAME: &str = "How to write skins.txt";

const WM_MOUSELEAVE: u32 = 0x02A3;
const WM_TRAY: u32 = WM_APP + 1;
const WM_MEDIA: u32 = WM_APP + 2;
const WM_FOREGROUND: u32 = WM_APP + 3;
const WM_WALLPAPER: u32 = WM_APP + 4;
const WM_RUN: u32 = WM_APP + 5;
const WM_SHOW_MENU: u32 = WM_APP + 6;
const WM_QUIT_APP: u32 = WM_APP + 7;
const WM_MOVED: u32 = WM_APP + 8;

const T_BAR: usize = 1;
const T_BAR_SOON: usize = 2;
const T_TRIM: usize = 3;
const T_WALL: usize = 4;
const T_SCREENS: usize = 5;
const T_SKIN_BASE: usize = 1000;

static HUB: AtomicIsize = AtomicIsize::new(0);
/// Set while the app itself moves desktop-layer skins in the stacking order.
static PLACING: AtomicBool = AtomicBool::new(false);
/// A window-move event is waiting to be looked at.
static MOVE_PENDING: AtomicBool = AtomicBool::new(false);

struct SkinWin {
    config: String,
    file: String,
    hwnd: HWND,
    eng: Engine,
    /// Top-left corner of the skin (not its shadow) on screen.
    pos: POINT,
    /// Window size in device pixels.
    size: SIZE,
    margin_px: i32,
    scale: f32,
    hits: Vec<Hit>,
    hover: Option<String>,
    inside: bool,
    mem_dc: HDC,
    dib: HBITMAP,
    old_bmp: HGDIOBJ,
    bits: *mut u8,
    dib_size: (i32, i32),
    timer: usize,
    last: Option<Pixmap>,
    last_alpha: u8,
}

impl SkinWin {
    fn free(&mut self) {
        unsafe {
            let _ = KillTimer(Some(hub()), self.timer);
            if !self.mem_dc.is_invalid() {
                SelectObject(self.mem_dc, self.old_bmp);
                let _ = DeleteObject(self.dib.into());
                let _ = DeleteDC(self.mem_dc);
                self.mem_dc = HDC::default();
            }
            let _ = DestroyWindow(self.hwnd);
        }
    }

    fn rect(&self) -> R {
        let w = self.size.cx - 2 * self.margin_px;
        let h = self.size.cy - 2 * self.margin_px;
        R::new(self.pos.x, self.pos.y, w.max(1), h.max(1))
    }
}

struct Drag {
    hwnd: HWND,
    grab: POINT,
    start: POINT,
    moved: bool,
}

#[derive(Clone)]
enum Act {
    LoadVariant(String, String),
    Unload(String),
    Refresh(String),
    Edit(String),
    OpenFolder(String),
    Layer(String, Layer),
    Drag(String),
    Snap(String),
    ClickThrough(String),
    Opacity(String, u8),
    BarEnabled,
    BarMode(BarMode),
    BarColor([u8; 3]),
    BarAlpha(u8),
    BarMax(Option<BarMode>),
    BarStart(Option<BarMode>),
    Win11Helper,
    OpenSkins,
    RefreshAll,
    PauseFull,
    Autostart,
    Watchdog,
    Guide,
    About,
    Quit,
}

struct App {
    hub: HWND,
    icon: HICON,
    settings: Settings,
    skins_dir: PathBuf,
    wins: Vec<SkinWin>,
    fonts: Fonts,
    images: Images,
    names: Names,
    sampler: sample::Sampler,
    needs: Needs,
    media: Option<media::Snapshot>,
    media_at: Instant,
    media_tx: Option<Sender<media::Cmd>>,
    media_shared: media::Shared,
    backdrops: Vec<Backdrop>,
    wall_out: Arc<Mutex<Option<Vec<Backdrop>>>>,
    wall_loading: bool,
    bars: taskbar::Bars,
    max_hooks: Vec<HWINEVENTHOOK>,
    drag: Option<Drag>,
    locked: bool,
    fullscreen: bool,
    on_top: bool,
    tray_added: bool,
    taskbar_created: u32,
    next_timer: usize,
    runs: Vec<(String, String, PathBuf)>,
    cover_at: usize,
    clean_exit: HANDLE,
    shut: bool,
}

thread_local! {
    static APP: RefCell<Option<App>> = const { RefCell::new(None) };
}

fn with<T>(f: impl FnOnce(&mut App) -> T) -> Option<T> {
    APP.with(|c| c.try_borrow_mut().ok().and_then(|mut g| g.as_mut().map(f)))
}

fn hub() -> HWND {
    HWND(HUB.load(Ordering::Relaxed) as _)
}

fn post(msg: u32, wp: usize) {
    unsafe {
        let _ = PostMessageW(Some(hub()), msg, WPARAM(wp), LPARAM(0));
    }
}

fn clean_exit_name(pid: u32) -> HSTRING {
    HSTRING::from(format!("Local\\Glassmeter.CleanExit.{pid}"))
}

/// The watchdog: waits for the app's process to end, and if it ended
/// without putting things back (crash, Task Manager), puts the taskbar back.
fn watchdog(pid: u32) {
    unsafe {
        let Ok(parent) = OpenProcess(PROCESS_SYNCHRONIZE, false, pid) else { return };
        let Ok(ev) = CreateEventW(None, true, false, &clean_exit_name(pid)) else { return };
        WaitForSingleObject(parent, INFINITE);
        if WaitForSingleObject(ev, 0) != WAIT_OBJECT_0 {
            taskbar::emergency_restore();
        }
        let _ = CloseHandle(ev);
        let _ = CloseHandle(parent);
    }
}

fn start_watchdog() {
    let Ok(exe) = std::env::current_exe() else { return };
    let cmd = format!("\"{}\" --watchdog {}", exe.display(), std::process::id());
    let mut wide: Vec<u16> = cmd.encode_utf16().chain(std::iter::once(0)).collect();
    let si = STARTUPINFOW { cb: std::mem::size_of::<STARTUPINFOW>() as u32, ..Default::default() };
    let mut pi = PROCESS_INFORMATION::default();
    unsafe {
        if CreateProcessW(PCWSTR::null(), Some(windows::core::PWSTR(wide.as_mut_ptr())), None, None, false, CREATE_NO_WINDOW | IDLE_PRIORITY_CLASS, None, PCWSTR::null(), &si, &mut pi).is_ok() {
            let _ = CloseHandle(pi.hThread);
            let _ = CloseHandle(pi.hProcess);
        }
    }
}

fn load_settings() -> (Settings, bool) {
    match std::fs::read_to_string(sys::settings_path()) {
        Ok(t) => (Settings::from_json(&t), true),
        Err(_) => (Settings::default(), false),
    }
}

pub fn run() {
    let args: Vec<String> = std::env::args().collect();
    if let Some(i) = args.iter().position(|a| a == "--watchdog") {
        if let Some(pid) = args.get(i + 1).and_then(|p| p.parse().ok()) {
            watchdog(pid);
        }
        return;
    }
    let quit = args.iter().any(|a| a == "--quit" || a == "--restore");
    unsafe {
        let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
        let _mutex = CreateMutexW(None, true, w!("Local\\Glassmeter.Running"));
        if GetLastError() == ERROR_ALREADY_EXISTS {
            if let Ok(h) = FindWindowW(HUB_CLASS, PCWSTR::null()) {
                let _ = PostMessageW(Some(h), if quit { WM_QUIT_APP } else { WM_SHOW_MENU }, WPARAM(0), LPARAM(0));
            }
            return;
        }
        if quit {
            // Not running: just make sure the taskbar looks as Windows draws it.
            taskbar::emergency_restore();
            return;
        }
        let hinst: HINSTANCE = GetModuleHandleW(None).map(|m| m.into()).unwrap_or_default();
        let icon = LoadImageW(Some(hinst), PCWSTR(1 as _), IMAGE_ICON, 0, 0, LR_DEFAULTSIZE | LR_SHARED).map(|h| HICON(h.0)).unwrap_or_default();
        let wc = WNDCLASSW {
            lpfnWndProc: Some(skin_proc),
            hInstance: hinst,
            lpszClassName: SKIN_CLASS,
            hCursor: LoadCursorW(None, IDC_ARROW).unwrap_or_default(),
            hIcon: icon,
            style: CS_DBLCLKS,
            ..Default::default()
        };
        RegisterClassW(&wc);
        let wc2 = WNDCLASSW { lpszClassName: HUB_CLASS, lpfnWndProc: Some(hub_proc), style: WNDCLASS_STYLES(0), ..wc };
        RegisterClassW(&wc2);
        let Ok(hub) = CreateWindowExW(WS_EX_TOOLWINDOW, HUB_CLASS, w!("Glassmeter"), WS_POPUP, 0, 0, 0, 0, None, None, Some(hinst), None) else {
            return;
        };
        HUB.store(hub.0 as isize, Ordering::Relaxed);

        let (settings, existed) = load_settings();
        if settings.watchdog {
            start_watchdog();
        }
        let clean_exit = CreateEventW(None, true, false, &clean_exit_name(std::process::id())).unwrap_or_default();
        let _ = SetWinEventHook(EVENT_SYSTEM_FOREGROUND, EVENT_SYSTEM_FOREGROUND, None, Some(on_foreground), 0, 0, WINEVENT_OUTOFCONTEXT | WINEVENT_SKIPOWNPROCESS);
        let _ = WTSRegisterSessionNotification(hub, NOTIFY_FOR_THIS_SESSION);

        let skins_dir = if settings.skins_dir.trim().is_empty() { sys::documents_dir().join("Glassmeter").join("Skins") } else { PathBuf::from(&settings.skins_dir) };
        let mut app = App {
            hub,
            icon,
            settings,
            skins_dir,
            wins: Vec::new(),
            fonts: Fonts::new(Box::new(sys::SystemFonts::new())),
            images: Images::default(),
            names: sys::names(),
            sampler: sample::Sampler::default(),
            needs: Needs::default(),
            media: None,
            media_at: Instant::now(),
            media_tx: None,
            media_shared: Arc::new(Mutex::new(None)),
            backdrops: Vec::new(),
            wall_out: Arc::new(Mutex::new(None)),
            wall_loading: false,
            bars: taskbar::Bars::new(),
            max_hooks: Vec::new(),
            drag: None,
            locked: false,
            fullscreen: false,
            on_top: false,
            tray_added: false,
            taskbar_created: RegisterWindowMessageW(w!("TaskbarCreated")),
            next_timer: T_SKIN_BASE,
            runs: Vec::new(),
            cover_at: 0,
            clean_exit,
            shut: false,
        };
        app.add_tray();
        app.first_run(!existed);
        app.load_all();
        app.apply_taskbar(true);
        let _ = SetTimer(Some(hub), T_TRIM, 60_000, None);
        app.save();
        APP.with(|c| *c.borrow_mut() = Some(app));

        let mut msg = MSG::default();
        while GetMessageW(&mut msg, None, 0, 0).as_bool() {
            let _ = TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }
        with(|a| a.shutdown());
    }
}

unsafe extern "system" fn on_foreground(_: HWINEVENTHOOK, _: u32, _: HWND, _: i32, _: i32, _: u32, _: u32) {
    post(WM_FOREGROUND, 0);
}

unsafe extern "system" fn on_window_moved(_: HWINEVENTHOOK, ev: u32, h: HWND, obj: i32, child: i32, _: u32, _: u32) {
    // Only whole top-level windows matter (maximise, restore, minimise).
    if ev == EVENT_OBJECT_LOCATIONCHANGE && (obj != OBJID_WINDOW.0 || child != 0 || h.is_invalid() || GetParent(h).is_ok_and(|p| !p.is_invalid())) {
        return;
    }
    if !MOVE_PENDING.swap(true, Ordering::Relaxed) {
        post(WM_MOVED, 0);
    }
}

unsafe extern "system" fn skin_proc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    match msg {
        WM_MOUSEACTIVATE => return LRESULT(MA_NOACTIVATE as isize),
        WM_WINDOWPOSCHANGING => {
            // Desktop skins stay on the desktop: only the app may change
            // where they sit in the stacking order.
            let desktop = GetWindowLongPtrW(hwnd, GWLP_USERDATA) == 1;
            if desktop && !PLACING.load(Ordering::Relaxed) {
                if let Some(p) = (lp.0 as *mut WINDOWPOS).as_mut() {
                    p.flags |= SWP_NOZORDER;
                }
            }
            return DefWindowProcW(hwnd, msg, wp, lp);
        }
        WM_CLOSE => return LRESULT(0),
        WM_DPICHANGED => return LRESULT(0),
        _ => {}
    }
    if let Some(Some(r)) = with(|a| a.skin_msg(hwnd, msg, wp, lp)) {
        return r;
    }
    DefWindowProcW(hwnd, msg, wp, lp)
}

unsafe extern "system" fn hub_proc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    match msg {
        WM_TRAY => {
            let ev = (lp.0 as u32) & 0xFFFF;
            if ev == WM_RBUTTONUP || ev == WM_LBUTTONUP || ev == WM_CONTEXTMENU {
                show_menu(None);
            }
            return LRESULT(0);
        }
        WM_SHOW_MENU => {
            show_menu(None);
            return LRESULT(0);
        }
        WM_RUN => {
            // Programs and addresses from skin actions, run outside the app's state.
            let list = with(|a| std::mem::take(&mut a.runs)).unwrap_or_default();
            for (target, args, dir) in list {
                sys::shell_open(&target, &args, Some(&dir));
            }
            return LRESULT(0);
        }
        WM_QUIT_APP => {
            with(|a| a.shutdown());
            PostQuitMessage(0);
            return LRESULT(0);
        }
        WM_CLOSE => return LRESULT(0),
        WM_QUERYENDSESSION => return LRESULT(1),
        WM_ENDSESSION => {
            if wp.0 != 0 {
                with(|a| a.shutdown());
            }
            return LRESULT(0);
        }
        _ => {}
    }
    if let Some(Some(r)) = with(|a| a.hub_msg(msg, wp, lp)) {
        return r;
    }
    DefWindowProcW(hwnd, msg, wp, lp)
}

// ----- skins on disk -----

/// Every folder under the skins folder that holds .ini files, with them.
fn find_configs(dir: &Path) -> Vec<(String, Vec<String>)> {
    fn walk(base: &Path, dir: &Path, depth: usize, out: &mut Vec<(String, Vec<String>)>) {
        if depth > 5 {
            return;
        }
        let Ok(rd) = std::fs::read_dir(dir) else { return };
        let mut entries: Vec<_> = rd.flatten().collect();
        entries.sort_by_key(|e| e.file_name().to_string_lossy().to_ascii_lowercase());
        let mut inis = Vec::new();
        let mut subdirs = Vec::new();
        for e in entries {
            let p = e.path();
            let name = e.file_name().to_string_lossy().to_string();
            if p.is_dir() {
                if !name.starts_with('@') {
                    subdirs.push(p);
                }
            } else if name.to_ascii_lowercase().ends_with(".ini") {
                inis.push(name);
            }
        }
        if !inis.is_empty() && dir != base {
            let rel = dir.strip_prefix(base).map(|r| r.to_string_lossy().replace('/', "\\")).unwrap_or_default();
            out.push((rel, inis));
        }
        for s in subdirs {
            walk(base, &s, depth + 1, out);
        }
    }
    let mut out = Vec::new();
    walk(dir, dir, 0, &mut out);
    out
}

fn guide_text() -> &'static str {
    include_str!("../../SKINS.md")
}

impl App {
    fn save(&self) {
        let _ = std::fs::create_dir_all(sys::settings_dir());
        let _ = std::fs::write(sys::settings_path(), self.settings.to_json());
    }

    /// Copies the sample skins out the first time, and loads a few.
    fn first_run(&mut self, new: bool) {
        let _ = std::fs::create_dir_all(&self.skins_dir);
        if !self.settings.samples_installed {
            for (rel, data) in SAMPLES {
                let p = rel.split('\\').fold(self.skins_dir.clone(), |p, part| p.join(part));
                if !p.exists() {
                    if let Some(parent) = p.parent() {
                        let _ = std::fs::create_dir_all(parent);
                    }
                    let _ = std::fs::write(&p, data);
                }
            }
            self.settings.samples_installed = true;
        }
        let guide = self.skins_dir.join(GUIDE_NAME);
        if !guide.exists() {
            let _ = std::fs::write(&guide, guide_text().replace('\n', "\r\n"));
        }
        if new && self.settings.skins.is_empty() {
            for (c, f) in [("Glass\\Clock", "Clock.ini"), ("Glass\\System", "System.ini"), ("Glass\\Network", "Network.ini"), ("Glass\\Music", "Music.ini")] {
                self.settings.skins.push(SkinState { config: c.into(), file: f.into(), ..Default::default() });
            }
        }
    }

    fn context(&self, config: &str, file: &str) -> Context {
        let mon = sys::monitors().into_iter().next();
        let (screen, work) = match mon {
            Some(m) => ((m.rect.w, m.rect.h), (m.work.x, m.work.y, m.work.w, m.work.h)),
            None => ((1920, 1080), (0, 0, 1920, 1040)),
        };
        Context {
            skins_dir: self.skins_dir.clone(),
            config: config.into(),
            file: file.into(),
            program_dir: std::env::current_exe().ok().and_then(|p| p.parent().map(|p| p.to_path_buf())).unwrap_or_default(),
            settings_dir: sys::settings_dir(),
            screen,
            work,
        }
    }

    fn load_all(&mut self) {
        let list: Vec<SkinState> = self.settings.skins.clone();
        for s in list {
            self.open(&s.config, &s.file, false);
        }
        self.after_skins_changed();
    }

    /// Loads a skin (replacing another variant of the same folder).
    fn open(&mut self, config: &str, file: &str, save: bool) {
        if let Some(i) = self.wins.iter().position(|w| w.config.eq_ignore_ascii_case(config)) {
            let mut w = self.wins.remove(i);
            w.free();
        }
        let ctx = self.context(config, file);
        let eng = match Engine::load(ctx, self.names.clone()) {
            Ok(e) => e,
            Err(_) => {
                self.settings.skins.retain(|s| !s.config.eq_ignore_ascii_case(config));
                if save {
                    self.save();
                }
                return;
            }
        };
        for f in eng.local_fonts() {
            self.fonts.add_local(&f);
        }
        if self.settings.skin(config).is_none() {
            self.settings.skins.push(SkinState { config: config.into(), file: file.into(), ..Default::default() });
        }
        let st = self.settings.skin_mut(config).unwrap();
        st.file = file.into();
        let st = st.clone();
        let hwnd = unsafe {
            let mut ex = WS_EX_LAYERED | WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE;
            if st.click_through {
                ex |= WS_EX_TRANSPARENT;
            }
            if st.layer == Layer::OnTop {
                ex |= WS_EX_TOPMOST;
            }
            let hinst: HINSTANCE = GetModuleHandleW(None).map(|m| m.into()).unwrap_or_default();
            match CreateWindowExW(ex, SKIN_CLASS, &HSTRING::from(config), WS_POPUP, st.x, st.y, 1, 1, None, None, Some(hinst), None) {
                Ok(h) => h,
                Err(_) => return,
            }
        };
        unsafe {
            SetWindowLongPtrW(hwnd, GWLP_USERDATA, if st.layer == Layer::Desktop { 1 } else { 0 });
        }
        let timer = self.next_timer;
        self.next_timer += 1;
        let mut eng = eng;
        self.sampler.refresh(&eng.needs());
        let mut data = self.sampler.data.clone();
        data.media = self.media_now();
        eng.update(&data);
        render::sample_graphs(&mut eng);
        let w = SkinWin {
            config: config.into(),
            file: file.into(),
            hwnd,
            eng,
            pos: POINT { x: st.x, y: st.y },
            size: SIZE { cx: 1, cy: 1 },
            margin_px: 0,
            scale: 1.0,
            hits: Vec::new(),
            hover: None,
            inside: false,
            mem_dc: HDC::default(),
            dib: HBITMAP::default(),
            old_bmp: HGDIOBJ::default(),
            bits: std::ptr::null_mut(),
            dib_size: (0, 0),
            timer,
            last: None,
            last_alpha: 0,
        };
        self.wins.push(w);
        let i = self.wins.len() - 1;
        self.redraw(i);
        if !st.placed {
            self.place_new(i);
        }
        self.keep_on_screen(i);
        unsafe {
            let _ = ShowWindow(hwnd, SW_SHOWNOACTIVATE);
        }
        let ms = self.wins[i].eng.update_ms();
        if ms > 0 {
            unsafe {
                let _ = SetTimer(Some(self.hub), timer, ms, None);
            }
        }
        if save {
            self.after_skins_changed();
            self.save();
        }
    }

    fn unload(&mut self, config: &str) {
        if let Some(i) = self.wins.iter().position(|w| w.config.eq_ignore_ascii_case(config)) {
            let mut w = self.wins.remove(i);
            w.free();
        }
        self.settings.skins.retain(|s| !s.config.eq_ignore_ascii_case(config));
        self.after_skins_changed();
        self.save();
    }

    fn refresh(&mut self, config: &str) {
        let Some(w) = self.wins.iter().find(|w| w.config.eq_ignore_ascii_case(config)) else { return };
        let file = w.file.clone();
        self.images.clear();
        self.open(config, &file, true);
    }

    fn refresh_all(&mut self) {
        self.fonts.forget();
        self.images.clear();
        let list: Vec<(String, String)> = self.wins.iter().map(|w| (w.config.clone(), w.file.clone())).collect();
        for (c, f) in list {
            self.open(&c, &f, false);
        }
        self.after_skins_changed();
        self.save();
    }

    /// What the loaded skins need, and the helpers that serve them.
    fn after_skins_changed(&mut self) {
        let mut n = Needs::default();
        for w in &self.wins {
            n.add(&w.eng.needs());
        }
        self.needs = n;
        if self.needs.media && self.media_tx.is_none() {
            let (tx, rx) = channel();
            let (tx2, sh) = (tx.clone(), self.media_shared.clone());
            let h = self.hub.0 as isize;
            std::thread::spawn(move || media::run(h, WM_MEDIA, rx, tx2, sh));
            self.media_tx = Some(tx);
        }
        let blur = self.wins.iter().any(|w| render::skin_look(&w.eng).blur);
        if blur && self.backdrops.is_empty() && !self.wall_loading {
            self.load_wallpaper();
        }
        self.place_z();
    }

    fn media_now(&self) -> Option<Media> {
        let m = self.media.as_ref()?;
        let mut pos = m.position as f64;
        if m.playing {
            pos += self.media_at.elapsed().as_secs_f64();
            if m.duration > 0.0 {
                pos = pos.min(m.duration as f64);
            }
        }
        Some(Media {
            title: m.title.clone(),
            artist: m.artist.clone(),
            player: m.app.clone(),
            playing: m.playing,
            position: pos,
            duration: m.duration as f64,
            art: m.art.clone(),
            art_size: media::ART,
        })
    }

    fn paused(&self) -> bool {
        self.locked || (self.fullscreen && self.settings.pause_fullscreen)
    }

    fn tick(&mut self, i: usize) {
        // Once-a-second skins tick just after each whole second, so a
        // clock's seconds never skip.
        if self.wins[i].eng.update_ms() == 1000 {
            let ms = unsafe { windows::Win32::System::SystemInformation::GetLocalTime() }.wMilliseconds as u32;
            unsafe {
                let _ = SetTimer(Some(self.hub), self.wins[i].timer, 1000 - ms.min(999) + 15, None);
            }
        }
        if self.paused() {
            return;
        }
        self.sampler.refresh(&self.needs);
        let mut data = self.sampler.data.clone();
        data.media = self.media_now();
        let w = &mut self.wins[i];
        w.eng.update(&data);
        render::sample_graphs(&mut w.eng);
        self.redraw(i);
    }

    // ----- drawing -----

    fn redraw(&mut self, i: usize) {
        let media_art = self.media.as_ref().and_then(|m| m.art.clone());
        let at = media_art.as_ref().map(|a| Arc::as_ptr(a) as usize).unwrap_or(0);
        if at != self.cover_at {
            self.cover_at = at;
            self.images.set_cover(media_art.as_deref().map(|v| v.as_slice()), media::ART);
        }
        let w = &self.wins[i];
        let mon = sys::monitor_for(R::new(w.pos.x, w.pos.y, 10, 10));
        let scale = mon.dpi as f32 / 96.0;
        let look_blur = render::skin_look(&w.eng).blur;
        let backdrop = if look_blur { self.backdrops.iter().find(|b| b.contains(w.pos.x + 5, w.pos.y + 5)).or(self.backdrops.first()) } else { None };
        let frame = render::render(&w.eng, &mut self.fonts, &mut self.images, scale, backdrop, (w.pos.x, w.pos.y));
        let alpha = self.settings.skin(&w.config).map(|s| s.opacity).unwrap_or(100).clamp(10, 100);
        let alpha = (alpha as u32 * 255 / 100) as u8;
        let w = &mut self.wins[i];
        w.scale = scale;
        w.hits = frame.hits;
        w.margin_px = (frame.margin * scale).round() as i32;
        let (pw, ph) = (frame.pix.width() as i32, frame.pix.height() as i32);
        let same = w.last.as_ref().map(|l| l.width() as i32 == pw && l.height() as i32 == ph && l.data() == frame.pix.data()).unwrap_or(false);
        if same && w.last_alpha == alpha && w.size.cx == pw && w.size.cy == ph {
            return; // Nothing changed on screen.
        }
        w.size = SIZE { cx: pw, cy: ph };
        if w.dib_size != (pw, ph) || w.mem_dc.is_invalid() {
            unsafe {
                if !w.mem_dc.is_invalid() {
                    SelectObject(w.mem_dc, w.old_bmp);
                    let _ = DeleteObject(w.dib.into());
                    let _ = DeleteDC(w.mem_dc);
                }
                let screen = GetDC(None);
                w.mem_dc = CreateCompatibleDC(Some(screen));
                ReleaseDC(None, screen);
                let bmi = BITMAPINFO {
                    bmiHeader: BITMAPINFOHEADER {
                        biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
                        biWidth: pw,
                        biHeight: -ph,
                        biPlanes: 1,
                        biBitCount: 32,
                        biCompression: BI_RGB.0,
                        ..Default::default()
                    },
                    ..Default::default()
                };
                let mut bits: *mut std::ffi::c_void = std::ptr::null_mut();
                w.dib = CreateDIBSection(Some(w.mem_dc), &bmi, DIB_RGB_COLORS, &mut bits, None, 0).unwrap_or_default();
                w.bits = bits as *mut u8;
                w.old_bmp = SelectObject(w.mem_dc, w.dib.into());
                w.dib_size = (pw, ph);
            }
        }
        if w.bits.is_null() {
            return;
        }
        let n = (pw * ph) as usize;
        let src = frame.pix.data();
        // tiny-skia gives premultiplied RGBA; Windows wants premultiplied BGRA.
        let dst = unsafe { std::slice::from_raw_parts_mut(w.bits as *mut u32, n) };
        for (d, s) in dst.iter_mut().zip(src.chunks_exact(4)) {
            let p = u32::from_le_bytes([s[0], s[1], s[2], s[3]]);
            *d = (p & 0xFF00_FF00) | ((p >> 16) & 0xFF) | ((p & 0xFF) << 16);
        }
        let blend = BLENDFUNCTION { BlendOp: AC_SRC_OVER as u8, BlendFlags: 0, SourceConstantAlpha: alpha, AlphaFormat: AC_SRC_ALPHA as u8 };
        let zero = POINT::default();
        let at = POINT { x: w.pos.x - w.margin_px, y: w.pos.y - w.margin_px };
        unsafe {
            let _ = UpdateLayeredWindow(w.hwnd, None, Some(&at), Some(&w.size), Some(w.mem_dc), Some(&zero), COLORREF(0), Some(&blend), ULW_ALPHA);
        }
        w.last = Some(frame.pix);
        w.last_alpha = alpha;
    }

    fn redraw_all(&mut self) {
        for i in 0..self.wins.len() {
            self.wins[i].last = None;
            self.redraw(i);
        }
    }

    // ----- placement -----

    /// A first spot for a skin: down the right side of the main screen.
    fn place_new(&mut self, i: usize) {
        let mon = sys::monitors().into_iter().next();
        let work = mon.map(|m| m.work).unwrap_or(R::new(0, 0, 1920, 1040));
        let s = mon.map(|m| m.dpi as f32 / 96.0).unwrap_or(1.0);
        let r = self.wins[i].rect();
        let margin = (36.0 * s) as i32;
        let gap = (18.0 * s) as i32;
        let taken: Vec<R> = self.wins.iter().enumerate().filter(|(j, _)| *j != i).map(|(_, w)| w.rect()).collect();
        let mut x = work.r() - margin - r.w;
        let mut spot = None;
        while x >= work.x + margin && spot.is_none() {
            let mut y = work.y + margin;
            while y + r.h <= work.b() - margin {
                let cand = R::new(x, y, r.w, r.h);
                if let Some(hit) = taken.iter().find(|t| R::new(t.x - gap + 1, t.y - gap + 1, t.w + 2 * gap - 2, t.h + 2 * gap - 2).overlaps(&cand)) {
                    y = hit.b() + gap;
                } else {
                    spot = Some((x, y));
                    break;
                }
            }
            x -= r.w + gap;
        }
        let (x, y) = spot.unwrap_or((work.x + margin, work.y + margin));
        self.move_to(i, x, y);
        let cfg = self.wins[i].config.clone();
        if let Some(st) = self.settings.skin_mut(&cfg) {
            st.placed = true;
        }
    }

    fn keep_on_screen(&mut self, i: usize) {
        let r = self.wins[i].rect();
        let mons = sys::monitors();
        let visible = mons.iter().any(|m| m.work.overlaps(&R::new(r.x + 10, r.y + 10, (r.w - 20).max(1), (r.h - 20).max(1))));
        if !visible {
            self.place_new(i);
        }
    }

    fn move_to(&mut self, i: usize, x: i32, y: i32) {
        let w = &mut self.wins[i];
        let old_scale = w.scale;
        w.pos = POINT { x, y };
        unsafe {
            let _ = SetWindowPos(w.hwnd, None, x - w.margin_px, y - w.margin_px, 0, 0, SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE);
        }
        let mon = sys::monitor_for(R::new(x, y, 10, 10));
        let frosted = render::skin_look(&w.eng).blur;
        if (mon.dpi as f32 / 96.0 - old_scale).abs() > 0.01 || frosted {
            // Another screen scale, or the frosted background must follow.
            w.last = None;
            self.redraw(i);
        }
    }

    /// Desktop skins sit just above the desktop, behind every window. While
    /// the desktop itself is shown (Windows+D), they come to the front too.
    fn place_z(&mut self) {
        let ours: Vec<HWND> = self.wins.iter().filter(|w| self.settings.skin(&w.config).map(|s| s.layer == Layer::Desktop).unwrap_or(true)).map(|w| w.hwnd).collect();
        if ours.is_empty() {
            return;
        }
        let Some(desk) = sys::desktop_window() else { return };
        let set = |after: HWND| unsafe {
            PLACING.store(true, Ordering::Relaxed);
            for h in &ours {
                let _ = SetWindowPos(*h, Some(after), 0, 0, 0, 0, SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE | SWP_NOOWNERZORDER);
            }
            PLACING.store(false, Ordering::Relaxed);
        };
        if sys::desktop_in_front(desk, &ours) {
            if !self.on_top {
                set(HWND_TOPMOST);
                self.on_top = true;
            }
            return;
        }
        if self.on_top {
            set(HWND_NOTOPMOST);
            self.on_top = false;
        }
        unsafe {
            let mut above = GetWindow(desk, GW_HWNDPREV).unwrap_or_default();
            let mut count = 0;
            while !above.is_invalid() && ours.contains(&above) {
                count += 1;
                above = GetWindow(above, GW_HWNDPREV).unwrap_or_default();
            }
            if count == ours.len() {
                return;
            }
            let topmost = !above.is_invalid() && (GetWindowLongPtrW(above, GWL_EXSTYLE) as u32 & WS_EX_TOPMOST.0) != 0;
            set(if above.is_invalid() || topmost { HWND_TOP } else { above });
        }
    }

    // ----- mouse -----

    fn local(w: &SkinWin, lp: LPARAM) -> (f32, f32) {
        let x = (lp.0 & 0xFFFF) as i16 as f32;
        let y = ((lp.0 >> 16) & 0xFFFF) as i16 as f32;
        ((x - w.margin_px as f32) / w.scale, (y - w.margin_px as f32) / w.scale)
    }

    fn hit_at(w: &SkinWin, x: f32, y: f32, key: &str) -> Option<(String, String)> {
        // Later meters are drawn on top, so they win; the skin-wide entry is last.
        w.hits.iter().rev().filter(|h| !h.meter.is_empty()).chain(w.hits.iter().filter(|h| h.meter.is_empty())).find(|h| h.contains(x, y) && h.action(key).is_some()).map(|h| (h.meter.clone(), h.action(key).unwrap().to_string()))
    }

    fn skin_msg(&mut self, hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> Option<LRESULT> {
        let i = self.wins.iter().position(|w| w.hwnd == hwnd)?;
        match msg {
            WM_MOUSEMOVE => {
                if self.drag.as_ref().map(|d| d.hwnd == hwnd).unwrap_or(false) {
                    self.drag_move();
                    return Some(LRESULT(0));
                }
                let w = &mut self.wins[i];
                if !w.inside {
                    w.inside = true;
                    let mut tme = TRACKMOUSEEVENT { cbSize: std::mem::size_of::<TRACKMOUSEEVENT>() as u32, dwFlags: TME_LEAVE, hwndTrack: hwnd, dwHoverTime: 0 };
                    unsafe {
                        let _ = TrackMouseEvent(&mut tme);
                    }
                }
                let (x, y) = Self::local(w, lp);
                let over = w.hits.iter().rev().find(|h| !h.meter.is_empty() && h.contains(x, y)).map(|h| h.meter.clone());
                if over != w.hover {
                    let old = std::mem::replace(&mut w.hover, over.clone());
                    let leave = old.and_then(|m| w.hits.iter().find(|h| h.meter == m).and_then(|h| h.action("MouseLeaveAction")).map(|s| s.to_string()));
                    let enter = over.and_then(|m| w.hits.iter().find(|h| h.meter == m).and_then(|h| h.action("MouseOverAction")).map(|s| s.to_string()));
                    if let Some(a) = leave {
                        self.run_action(i, &a);
                    }
                    // The action may have reloaded or closed this skin.
                    if let (Some(a), Some(j)) = (enter, self.wins.iter().position(|w| w.hwnd == hwnd)) {
                        self.run_action(j, &a);
                    }
                }
                Some(LRESULT(0))
            }
            WM_MOUSELEAVE => {
                let w = &mut self.wins[i];
                w.inside = false;
                let leave = w.hover.take().and_then(|m| w.hits.iter().find(|h| h.meter == m).and_then(|h| h.action("MouseLeaveAction")).map(|s| s.to_string()));
                if let Some(a) = leave {
                    self.run_action(i, &a);
                }
                Some(LRESULT(0))
            }
            WM_SETCURSOR => {
                let w = &self.wins[i];
                let clickable = w.hover.as_ref().and_then(|m| w.hits.iter().find(|h| &h.meter == m)).map(|h| h.action("LeftMouseUpAction").is_some() || h.action("LeftMouseDoubleClickAction").is_some()).unwrap_or(false);
                if clickable {
                    unsafe {
                        SetCursor(LoadCursorW(None, IDC_HAND).ok());
                    }
                    return Some(LRESULT(1));
                }
                None
            }
            WM_LBUTTONDOWN => {
                let w = &self.wins[i];
                let (x, y) = Self::local(w, lp);
                if let Some((_, a)) = Self::hit_at(w, x, y, "LeftMouseDownAction") {
                    self.run_action(i, &a);
                }
                let Some(w) = self.wins.iter().find(|w| w.hwnd == hwnd) else { return Some(LRESULT(0)) };
                let mut pt = POINT::default();
                unsafe {
                    let _ = GetCursorPos(&mut pt);
                    SetCapture(hwnd);
                }
                self.drag = Some(Drag { hwnd, grab: POINT { x: pt.x - w.pos.x, y: pt.y - w.pos.y }, start: pt, moved: false });
                Some(LRESULT(0))
            }
            WM_LBUTTONUP => {
                unsafe {
                    let _ = ReleaseCapture();
                }
                let d = self.drag.take();
                if let Some(d) = d {
                    if d.moved && d.hwnd == hwnd {
                        self.drag_end(i);
                        return Some(LRESULT(0));
                    }
                }
                let w = &self.wins[i];
                let (x, y) = Self::local(w, lp);
                if let Some((_, a)) = Self::hit_at(w, x, y, "LeftMouseUpAction") {
                    self.run_action(i, &a);
                }
                let Some(w) = self.wins.iter().find(|w| w.hwnd == hwnd) else { return Some(LRESULT(0)) };
                // A normal-layer skin comes forward when clicked.
                if self.settings.skin(&w.config).map(|s| s.layer == Layer::Normal).unwrap_or(false) {
                    unsafe {
                        let _ = SetWindowPos(hwnd, Some(HWND_TOP), 0, 0, 0, 0, SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE);
                    }
                }
                Some(LRESULT(0))
            }
            WM_LBUTTONDBLCLK => {
                let w = &self.wins[i];
                let (x, y) = Self::local(w, lp);
                if let Some((_, a)) = Self::hit_at(w, x, y, "LeftMouseDoubleClickAction") {
                    self.run_action(i, &a);
                }
                Some(LRESULT(0))
            }
            WM_CAPTURECHANGED => {
                if let Some(d) = self.drag.take() {
                    if d.moved && d.hwnd == hwnd {
                        self.drag_end(i);
                    }
                }
                Some(LRESULT(0))
            }
            WM_RBUTTONUP => {
                let w = &self.wins[i];
                let (x, y) = Self::local(w, lp);
                let ctrl = unsafe { GetKeyState(VK_CONTROL.0 as i32) } < 0;
                if !ctrl {
                    if let Some((_, a)) = Self::hit_at(w, x, y, "RightMouseUpAction") {
                        self.run_action(i, &a);
                        return Some(LRESULT(0));
                    }
                }
                let cfg = w.config.clone();
                post_skin_menu(cfg);
                Some(LRESULT(0))
            }
            WM_MBUTTONUP => {
                let w = &self.wins[i];
                let (x, y) = Self::local(w, lp);
                if let Some((_, a)) = Self::hit_at(w, x, y, "MiddleMouseUpAction") {
                    self.run_action(i, &a);
                }
                Some(LRESULT(0))
            }
            WM_MOUSEWHEEL => {
                let w = &self.wins[i];
                let delta = ((wp.0 >> 16) & 0xFFFF) as i16;
                // Wheel messages carry screen coordinates.
                let sx = (lp.0 & 0xFFFF) as i16 as i32;
                let sy = ((lp.0 >> 16) & 0xFFFF) as i16 as i32;
                let x = (sx - w.pos.x) as f32 / w.scale;
                let y = (sy - w.pos.y) as f32 / w.scale;
                let key = if delta > 0 { "MouseScrollUpAction" } else { "MouseScrollDownAction" };
                if let Some((_, a)) = Self::hit_at(w, x, y, key) {
                    self.run_action(i, &a);
                }
                Some(LRESULT(0))
            }
            _ => None,
        }
    }

    fn drag_move(&mut self) {
        let Some(d) = &mut self.drag else { return };
        let mut pt = POINT::default();
        unsafe {
            let _ = GetCursorPos(&mut pt);
        }
        let hwnd = d.hwnd;
        let Some(i) = self.wins.iter().position(|w| w.hwnd == hwnd) else { return };
        let st = self.settings.skin(&self.wins[i].config).cloned().unwrap_or_default();
        if !d.moved {
            if (pt.x - d.start.x).abs() < 4 && (pt.y - d.start.y).abs() < 4 {
                return;
            }
            if !st.draggable {
                return;
            }
            d.moved = true;
        }
        let grab = d.grab;
        let (mut x, mut y) = (pt.x - grab.x, pt.y - grab.y);
        let alt = unsafe { GetKeyState(VK_MENU.0 as i32) } < 0;
        if st.snap && !alt {
            let r = self.wins[i].rect();
            let mon = sys::monitor_for(R::new(pt.x, pt.y, 1, 1));
            let s = mon.dpi as f32 / 96.0;
            let reach = (14.0 * s) as i32;
            let edge = (24.0 * s) as i32;
            let gap = (16.0 * s) as i32;
            let wk = mon.work;
            // Screen edges, with a little margin.
            for (target, cur) in [(wk.x + edge, x), (wk.r() - edge - r.w, x)] {
                if (cur - target).abs() < reach {
                    x = target;
                }
            }
            for (target, cur) in [(wk.y + edge, y), (wk.b() - edge - r.h, y)] {
                if (cur - target).abs() < reach {
                    y = target;
                }
            }
            // Other skins: line up edges, or sit a gap apart.
            for (j, o) in self.wins.iter().enumerate() {
                if j == i {
                    continue;
                }
                let o = o.rect();
                for target in [o.x, o.r() - r.w, o.r() + gap, o.x - gap - r.w] {
                    if (x - target).abs() < reach {
                        x = target;
                    }
                }
                for target in [o.y, o.b() - r.h, o.b() + gap, o.y - gap - r.h] {
                    if (y - target).abs() < reach {
                        y = target;
                    }
                }
            }
        }
        self.move_to(i, x, y);
    }

    fn drag_end(&mut self, i: usize) {
        let (cfg, pos) = (self.wins[i].config.clone(), self.wins[i].pos);
        if let Some(st) = self.settings.skin_mut(&cfg) {
            st.x = pos.x;
            st.y = pos.y;
            st.placed = true;
        }
        self.wins[i].last = None;
        self.redraw(i);
        self.save();
    }

    // ----- actions -----

    fn run_action(&mut self, i: usize, action: &str) {
        let bangs = parse_bangs(action);
        let (rest, changed) = self.wins[i].eng.apply(bangs);
        let cfg = self.wins[i].config.clone();
        let dir = self.wins[i].eng.ctx.skin_dir();
        if changed {
            self.redraw(i);
        }
        for b in rest {
            match b {
                Bang::Run(t, a) => {
                    self.runs.push((t, a, dir.clone()));
                    post(WM_RUN, 0);
                }
                Bang::Refresh => {
                    self.refresh(&cfg);
                    return;
                }
                Bang::RefreshApp => {
                    self.refresh_all();
                    return;
                }
                Bang::Unload => {
                    self.unload(&cfg);
                    return;
                }
                Bang::Media(c) => {
                    let cmd = match c.as_str() {
                        "playpause" | "play" | "pause" => Some(media::Cmd::PlayPause),
                        "next" => Some(media::Cmd::Next),
                        "previous" | "prev" => Some(media::Cmd::Prev),
                        _ => None,
                    };
                    if let (Some(cmd), Some(tx)) = (cmd, &self.media_tx) {
                        let _ = tx.send(cmd);
                    }
                }
                Bang::ActivateConfig(c, f) => {
                    let file = f.or_else(|| find_configs(&self.skins_dir).into_iter().find(|(n, _)| n.eq_ignore_ascii_case(&c)).and_then(|(_, l)| l.first().cloned()));
                    if let Some(f) = file {
                        self.open(&c, &f, true);
                    }
                    return;
                }
                Bang::DeactivateConfig(c) => {
                    self.unload(&c.unwrap_or(cfg.clone()));
                    return;
                }
                Bang::ToggleConfig(c, f) => {
                    if self.wins.iter().any(|w| w.config.eq_ignore_ascii_case(&c)) {
                        self.unload(&c);
                    } else if let Some(f) = f.or_else(|| find_configs(&self.skins_dir).into_iter().find(|(n, _)| n.eq_ignore_ascii_case(&c)).and_then(|(_, l)| l.first().cloned())) {
                        self.open(&c, &f, true);
                    }
                    return;
                }
                Bang::Move(x, y) => {
                    if let Some(j) = self.wins.iter().position(|w| w.config == cfg) {
                        self.move_to(j, x as i32, y as i32);
                        self.drag_end(j);
                    }
                }
                _ => {}
            }
        }
    }

    // ----- taskbar -----

    fn apply_taskbar(&mut self, force: bool) {
        let o = self.settings.taskbar.clone();
        self.bars.set_start_open(o.enabled && taskbar::start_open());
        self.bars.apply(&o, force);
        unsafe {
            if o.enabled {
                let _ = SetTimer(Some(self.hub), T_BAR, 500, None);
            } else {
                let _ = KillTimer(Some(self.hub), T_BAR);
            }
        }
        // Watch window moves only when a maximised window changes the look.
        let want_hooks = o.enabled && o.maximised.map(|m| m != o.mode).unwrap_or(false);
        if want_hooks && self.max_hooks.is_empty() {
            let flags = WINEVENT_OUTOFCONTEXT | WINEVENT_SKIPOWNPROCESS;
            unsafe {
                self.max_hooks.push(SetWinEventHook(EVENT_SYSTEM_MOVESIZEEND, EVENT_SYSTEM_MINIMIZEEND, None, Some(on_window_moved), 0, 0, flags));
                self.max_hooks.push(SetWinEventHook(EVENT_OBJECT_LOCATIONCHANGE, EVENT_OBJECT_LOCATIONCHANGE, None, Some(on_window_moved), 0, 0, flags));
                self.max_hooks.push(SetWinEventHook(EVENT_OBJECT_DESTROY, EVENT_OBJECT_HIDE, None, Some(on_window_moved), 0, 0, flags));
            }
        } else if !want_hooks && !self.max_hooks.is_empty() {
            for h in self.max_hooks.drain(..) {
                unsafe {
                    let _ = UnhookWinEvent(h);
                }
            }
        }
    }

    fn change_bar(&mut self, f: impl FnOnce(&mut Taskbar)) {
        f(&mut self.settings.taskbar);
        self.apply_taskbar(true);
        self.save();
    }

    // ----- hub messages -----

    fn hub_msg(&mut self, msg: u32, wp: WPARAM, lp: LPARAM) -> Option<LRESULT> {
        if msg == self.taskbar_created && self.taskbar_created != 0 {
            // Explorer restarted: new tray, new (normal) taskbar.
            self.tray_added = false;
            self.add_tray();
            self.bars.forget();
            unsafe {
                let _ = SetTimer(Some(self.hub), T_BAR_SOON, 1500, None);
            }
            return Some(LRESULT(0));
        }
        match msg {
            WM_TIMER => {
                let id = wp.0;
                match id {
                    T_BAR => self.bars.apply(&self.settings.taskbar.clone(), false),
                    T_BAR_SOON => {
                        unsafe {
                            let _ = KillTimer(Some(self.hub), T_BAR_SOON);
                        }
                        self.apply_taskbar(true);
                        self.place_z();
                    }
                    T_TRIM => sys::trim_memory(),
                    T_WALL => {
                        unsafe {
                            let _ = KillTimer(Some(self.hub), T_WALL);
                        }
                        self.load_wallpaper();
                    }
                    T_SCREENS => {
                        unsafe {
                            let _ = KillTimer(Some(self.hub), T_SCREENS);
                        }
                        for i in 0..self.wins.len() {
                            self.keep_on_screen(i);
                        }
                        self.redraw_all();
                        self.load_wallpaper();
                        self.apply_taskbar(true);
                    }
                    _ => {
                        if let Some(i) = self.wins.iter().position(|w| w.timer == id) {
                            self.tick(i);
                        }
                    }
                }
                Some(LRESULT(0))
            }
            WM_MEDIA => {
                let snap = self.media_shared.lock().ok().and_then(|mut g| g.take());
                if let Some(s) = snap {
                    self.media = s;
                    self.media_at = Instant::now();
                    // Update music skins straight away.
                    self.sampler.refresh(&self.needs);
                    let mut data = self.sampler.data.clone();
                    data.media = self.media_now();
                    for i in 0..self.wins.len() {
                        if self.wins[i].eng.uses_media() {
                            self.wins[i].eng.update(&data);
                            self.redraw(i);
                        }
                    }
                }
                Some(LRESULT(0))
            }
            WM_FOREGROUND => {
                let fs = sys::fullscreen_in_front();
                if fs != self.fullscreen {
                    self.fullscreen = fs;
                    if !self.paused() {
                        self.sampler.restart();
                    }
                }
                self.place_z();
                if self.settings.taskbar.enabled {
                    let open = taskbar::start_open();
                    if self.bars.set_start_open(open) || self.settings.taskbar.maximised.is_some() {
                        self.bars.apply(&self.settings.taskbar.clone(), false);
                    }
                }
                Some(LRESULT(0))
            }
            WM_MOVED => {
                MOVE_PENDING.store(false, Ordering::Relaxed);
                if self.settings.taskbar.enabled {
                    self.bars.apply(&self.settings.taskbar.clone(), false);
                }
                Some(LRESULT(0))
            }
            WM_WALLPAPER => {
                let got = self.wall_out.lock().ok().and_then(|mut g| g.take());
                self.wall_loading = false;
                if let Some(b) = got {
                    self.backdrops = b;
                    self.redraw_all();
                }
                Some(LRESULT(0))
            }
            WM_SETTINGCHANGE => {
                // SPI_SETDESKWALLPAPER
                if wp.0 == 0x0014 {
                    unsafe {
                        let _ = SetTimer(Some(self.hub), T_WALL, 800, None);
                    }
                }
                if self.settings.taskbar.enabled {
                    unsafe {
                        let _ = SetTimer(Some(self.hub), T_BAR_SOON, 600, None);
                    }
                }
                let _ = lp;
                Some(LRESULT(0))
            }
            WM_DISPLAYCHANGE | WM_DPICHANGED => {
                unsafe {
                    let _ = SetTimer(Some(self.hub), T_SCREENS, 1000, None);
                }
                Some(LRESULT(0))
            }
            WM_WTSSESSION_CHANGE => {
                // 7 = locked, 8 = unlocked.
                match wp.0 {
                    7 => self.locked = true,
                    8 => {
                        self.locked = false;
                        self.sampler.restart();
                        unsafe {
                            let _ = SetTimer(Some(self.hub), T_BAR_SOON, 800, None);
                        }
                    }
                    _ => {}
                }
                Some(LRESULT(0))
            }
            _ => None,
        }
    }

    fn load_wallpaper(&mut self) {
        if self.wall_loading {
            return;
        }
        if !self.wins.iter().any(|w| render::skin_look(&w.eng).blur) {
            return;
        }
        self.wall_loading = true;
        let mons: Vec<R> = sys::monitors().iter().map(|m| m.rect).collect();
        let out = self.wall_out.clone();
        let h = self.hub.0 as isize;
        std::thread::spawn(move || {
            let b = wallpaper::load(&mons);
            if let Ok(mut g) = out.lock() {
                *g = Some(b);
            }
            unsafe {
                let _ = PostMessageW(Some(HWND(h as _)), WM_WALLPAPER, WPARAM(0), LPARAM(0));
            }
        });
    }

    fn add_tray(&mut self) {
        if self.tray_added {
            return;
        }
        let mut nid = NOTIFYICONDATAW {
            cbSize: std::mem::size_of::<NOTIFYICONDATAW>() as u32,
            hWnd: self.hub,
            uID: 1,
            uFlags: NIF_ICON | NIF_MESSAGE | NIF_TIP,
            uCallbackMessage: WM_TRAY,
            hIcon: self.icon,
            ..Default::default()
        };
        let tip = sys::wide(APP_NAME);
        nid.szTip[..tip.len()].copy_from_slice(&tip);
        self.tray_added = unsafe { Shell_NotifyIconW(NIM_ADD, &nid).as_bool() };
    }

    /// Puts everything back: the taskbar, the tray icon, the skin windows.
    fn shutdown(&mut self) {
        if self.shut {
            return;
        }
        self.shut = true;
        self.bars.restore();
        helper::unload();
        for h in self.max_hooks.drain(..) {
            unsafe {
                let _ = UnhookWinEvent(h);
            }
        }
        let nid = NOTIFYICONDATAW { cbSize: std::mem::size_of::<NOTIFYICONDATAW>() as u32, hWnd: self.hub, uID: 1, ..Default::default() };
        unsafe {
            let _ = Shell_NotifyIconW(NIM_DELETE, &nid);
        }
        self.tray_added = false;
        for w in &mut self.wins {
            w.free();
        }
        self.wins.clear();
        self.save();
        unsafe {
            if !self.clean_exit.is_invalid() {
                let _ = SetEvent(self.clean_exit);
            }
        }
    }
}

// ----- menus -----

fn post_skin_menu(config: String) {
    // Shown after the mouse message returns, so the app isn't busy.
    PENDING_MENU.with(|p| *p.borrow_mut() = Some(config));
    post(WM_SHOW_MENU, 1);
}

thread_local! {
    static PENDING_MENU: RefCell<Option<String>> = const { RefCell::new(None) };
}

struct MenuBuilder {
    acts: Vec<Act>,
}

impl MenuBuilder {
    fn item(&mut self, m: HMENU, label: &str, checked: bool, act: Act) {
        self.acts.push(act);
        let id = 1000 + self.acts.len() - 1;
        let flags = MF_STRING | if checked { MF_CHECKED } else { MF_UNCHECKED };
        unsafe {
            let _ = AppendMenuW(m, flags, id, &HSTRING::from(label));
        }
    }

    fn radio(&mut self, m: HMENU, label: &str, on: bool, act: Act) {
        self.item(m, label, false, act);
        if on {
            unsafe {
                let n = GetMenuItemCount(Some(m)) as u32;
                let _ = CheckMenuRadioItem(m, n - 1, n - 1, n - 1, MF_BYPOSITION.0);
            }
        }
    }

    fn gray(&self, m: HMENU, label: &str) {
        unsafe {
            let _ = AppendMenuW(m, MF_STRING | MF_GRAYED, 0, &HSTRING::from(label));
        }
    }

    fn sep(&self, m: HMENU) {
        unsafe {
            let _ = AppendMenuW(m, MF_SEPARATOR, 0, PCWSTR::null());
        }
    }

    fn sub(&self, m: HMENU, child: HMENU, label: &str) {
        unsafe {
            let _ = AppendMenuW(m, MF_POPUP, child.0 as usize, &HSTRING::from(label));
        }
    }

    fn skin_options(&mut self, m: HMENU, config: &str, st: &SkinState, variants: &[String]) {
        if variants.len() > 1 {
            let v = unsafe { CreatePopupMenu().unwrap() };
            for f in variants {
                self.radio(v, f.trim_end_matches(".ini"), f.eq_ignore_ascii_case(&st.file), Act::LoadVariant(config.into(), f.clone()));
            }
            self.sub(m, v, "Variants");
        }
        self.item(m, "Refresh skin", false, Act::Refresh(config.into()));
        self.item(m, "Edit skin", false, Act::Edit(config.into()));
        self.item(m, "Open skin folder", false, Act::OpenFolder(config.into()));
        self.sep(m);
        let pos = unsafe { CreatePopupMenu().unwrap() };
        self.radio(pos, "On the desktop (behind windows)", st.layer == Layer::Desktop, Act::Layer(config.into(), Layer::Desktop));
        self.radio(pos, "Normal (comes forward when clicked)", st.layer == Layer::Normal, Act::Layer(config.into(), Layer::Normal));
        self.radio(pos, "Always on top", st.layer == Layer::OnTop, Act::Layer(config.into(), Layer::OnTop));
        self.sub(m, pos, "Position");
        self.item(m, "Draggable", st.draggable, Act::Drag(config.into()));
        self.item(m, "Snap to edges and other skins", st.snap, Act::Snap(config.into()));
        self.item(m, "Click through (use the tray menu to undo)", st.click_through, Act::ClickThrough(config.into()));
        let tr = unsafe { CreatePopupMenu().unwrap() };
        for p in [100u8, 90, 80, 70, 60, 50, 40, 30] {
            self.radio(tr, &format!("{p}%"), st.opacity == p, Act::Opacity(config.into(), p));
        }
        self.sub(m, tr, "Opacity");
        self.sep(m);
        self.item(m, "Unload skin", false, Act::Unload(config.into()));
    }
}

fn mode_menu(b: &mut MenuBuilder, m: HMENU, current: Option<BarMode>, keep_label: &str, make: impl Fn(Option<BarMode>) -> Act) {
    b.radio(m, keep_label, current.is_none(), make(None));
    for mode in BarMode::ALL {
        b.radio(m, mode.label(), current == Some(mode), make(Some(mode)));
    }
}

fn show_menu(_unused: Option<()>) {
    let skin_menu = PENDING_MENU.with(|p| p.borrow_mut().take());
    let Some((hub, s, dir, loaded, auto, helper_failed, helper_on)) = with(|a| {
        (a.hub, a.settings.clone(), a.skins_dir.clone(), a.wins.iter().map(|w| w.config.clone()).collect::<Vec<_>>(), sys::autostart_enabled(), helper::failed(), a.bars.helper_active())
    }) else {
        return;
    };
    let configs = find_configs(&dir);
    let variants_of = |c: &str| configs.iter().find(|(n, _)| n.eq_ignore_ascii_case(c)).map(|(_, v)| v.clone()).unwrap_or_default();
    let mut b = MenuBuilder { acts: Vec::new() };
    unsafe {
        let menu = CreatePopupMenu().unwrap();
        if let Some(cfg) = &skin_menu {
            b.gray(menu, cfg);
            let st = s.skin(cfg).cloned().unwrap_or_default();
            b.skin_options(menu, cfg, &st, &variants_of(cfg));
            b.sep(menu);
            let app = CreatePopupMenu().unwrap();
            app_menu(&mut b, app, &s, &configs, &loaded, auto, helper_failed, helper_on);
            b.sub(menu, app, APP_NAME);
        } else {
            b.gray(menu, APP_NAME);
            b.sep(menu);
            app_menu(&mut b, menu, &s, &configs, &loaded, auto, helper_failed, helper_on);
        }
        let mut pt = POINT::default();
        let _ = GetCursorPos(&mut pt);
        let _ = SetForegroundWindow(hub);
        let cmd = TrackPopupMenu(menu, TPM_RETURNCMD | TPM_RIGHTBUTTON | TPM_NONOTIFY, pt.x, pt.y, Some(0), hub, None);
        let _ = PostMessageW(Some(hub), WM_NULL, WPARAM(0), LPARAM(0));
        let _ = DestroyMenu(menu);
        let id = cmd.0 as usize;
        if id >= 1000 {
            if let Some(act) = b.acts.get(id - 1000).cloned() {
                do_act(act);
            }
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn app_menu(b: &mut MenuBuilder, menu: HMENU, s: &Settings, configs: &[(String, Vec<String>)], loaded: &[String], auto: bool, helper_failed: bool, helper_on: bool) {
    unsafe {
        // Skins: a folder tree, each skin's .ini files inside.
        let skins = CreatePopupMenu().unwrap();
        let mut folders: Vec<(String, HMENU)> = Vec::new();
        for (cfg, files) in configs {
            let parts: Vec<&str> = cfg.split('\\').collect();
            let mut parent = skins;
            let mut path = String::new();
            for part in &parts[..parts.len() - 1] {
                if !path.is_empty() {
                    path.push('\\');
                }
                path.push_str(part);
                parent = match folders.iter().find(|(p, _)| p.eq_ignore_ascii_case(&path)) {
                    Some((_, m)) => *m,
                    None => {
                        let m = CreatePopupMenu().unwrap();
                        b.sub(parent, m, part);
                        folders.push((path.clone(), m));
                        m
                    }
                };
            }
            let leaf = CreatePopupMenu().unwrap();
            let active = s.skin(cfg).filter(|_| loaded.iter().any(|l| l.eq_ignore_ascii_case(cfg)));
            for f in files {
                let on = active.map(|st| st.file.eq_ignore_ascii_case(f)).unwrap_or(false);
                let act = if on { Act::Unload(cfg.clone()) } else { Act::LoadVariant(cfg.clone(), f.clone()) };
                b.item(leaf, f.trim_end_matches(".ini"), on, act);
            }
            let name = parts.last().copied().unwrap_or(cfg);
            b.sub(parent, leaf, &if active.is_some() { format!("{name}  ●") } else { name.to_string() });
        }
        if configs.is_empty() {
            b.gray(skins, "No skins in the skins folder");
        }
        b.sep(skins);
        b.item(skins, "Open skins folder", false, Act::OpenSkins);
        b.item(skins, "How to write skins", false, Act::Guide);
        b.sub(menu, skins, "Skins");

        // Each loaded skin's options.
        if !loaded.is_empty() {
            let act = CreatePopupMenu().unwrap();
            for cfg in loaded {
                let m = CreatePopupMenu().unwrap();
                let st = s.skin(cfg).cloned().unwrap_or_default();
                let variants = configs.iter().find(|(n, _)| n.eq_ignore_ascii_case(cfg)).map(|(_, v)| v.clone()).unwrap_or_default();
                b.skin_options(m, cfg, &st, &variants);
                b.sub(act, m, cfg);
            }
            b.sub(menu, act, "Loaded skins");
        }

        // Taskbar.
        let t = &s.taskbar;
        let bar = CreatePopupMenu().unwrap();
        b.item(bar, "See-through taskbar", t.enabled, Act::BarEnabled);
        b.sep(bar);
        for mode in BarMode::ALL {
            b.radio(bar, mode.label(), t.mode == mode, Act::BarMode(mode));
        }
        b.sep(bar);
        let col = CreatePopupMenu().unwrap();
        for (name, c) in [("Black", [0u8, 0, 0]), ("Dark grey", [32, 32, 36]), ("White", [255, 255, 255]), ("Blue", [40, 90, 200]), ("Violet", [110, 60, 200]), ("Teal", [20, 140, 140]), ("Pink", [210, 60, 130]), ("Amber", [220, 140, 20])] {
            b.radio(col, name, t.color == c, Act::BarColor(c));
        }
        if let Some(acc) = sys::windows_accent() {
            b.radio(col, "Windows accent colour", t.color == acc, Act::BarColor(acc));
        }
        b.sub(bar, col, "Colour (Tinted, Blur, Acrylic)");
        let strength = CreatePopupMenu().unwrap();
        for (name, a) in [("Faint", 0x20u8), ("Light", 0x40), ("Medium", 0x80), ("Strong", 0xC0)] {
            b.radio(strength, name, t.alpha == a, Act::BarAlpha(a));
        }
        b.sub(bar, strength, "Colour strength");
        b.sep(bar);
        let max = CreatePopupMenu().unwrap();
        mode_menu(b, max, t.maximised, "Same as usual", Act::BarMax);
        b.sub(bar, max, "While a window is maximised");
        let start = CreatePopupMenu().unwrap();
        mode_menu(b, start, t.start_open, "Same as usual", Act::BarStart);
        b.sub(bar, start, "While Start or search is open");
        if sys::build_number() >= 22000 {
            b.sep(bar);
            let label = if !helper::available() {
                "Windows 11 helper (not in this build)".to_string()
            } else if t.win11_helper && helper_failed {
                "Windows 11 helper (couldn't start)".to_string()
            } else if t.win11_helper && helper_on {
                "Windows 11 helper (running)".to_string()
            } else {
                "Windows 11 helper".to_string()
            };
            b.item(bar, &label, t.win11_helper && helper::available(), Act::Win11Helper);
        }
        b.sub(menu, bar, "Taskbar");

        b.sep(menu);
        b.item(menu, "Refresh all skins", false, Act::RefreshAll);
        b.item(menu, "Pause skins while a full-screen app is open", s.pause_fullscreen, Act::PauseFull);
        b.item(menu, "Start with Windows", auto, Act::Autostart);
        b.item(menu, "Put the taskbar back if Glassmeter is ended by force", s.watchdog, Act::Watchdog);
        b.sep(menu);
        b.item(menu, "About", false, Act::About);
        b.item(menu, "Quit and put everything back", false, Act::Quit);
    }
}

fn do_act(act: Act) {
    match act {
        Act::Edit(cfg) => {
            let path = with(|a| a.wins.iter().find(|w| w.config.eq_ignore_ascii_case(&cfg)).map(|w| w.eng.ctx.skin_dir().join(&w.file))).flatten();
            if let Some(p) = path {
                sys::shell_open("notepad.exe", &format!("\"{}\"", p.display()), None);
            }
        }
        Act::OpenFolder(cfg) => {
            let path = with(|a| a.wins.iter().find(|w| w.config.eq_ignore_ascii_case(&cfg)).map(|w| w.eng.ctx.skin_dir())).flatten();
            if let Some(p) = path {
                sys::open_path(&p.display().to_string(), false);
            }
        }
        Act::OpenSkins => {
            if let Some(d) = with(|a| a.skins_dir.clone()) {
                sys::open_path(&d.display().to_string(), false);
            }
        }
        Act::Guide => {
            if let Some(d) = with(|a| a.skins_dir.join(GUIDE_NAME)) {
                if !d.exists() {
                    let _ = std::fs::write(&d, guide_text().replace('\n', "\r\n"));
                }
                sys::shell_open("notepad.exe", &format!("\"{}\"", d.display()), None);
            }
        }
        Act::About => {
            let text = format!(
                "Glassmeter {}\n\nDesktop skins written as simple text files, and a see-through taskbar, in one small Rust app.\n\nSkins folder:\n{}\n\nQuitting from the tray menu puts the taskbar back as Windows draws it.",
                env!("CARGO_PKG_VERSION"),
                with(|a| a.skins_dir.display().to_string()).unwrap_or_default()
            );
            sys::tell(hub(), APP_NAME, &text);
        }
        Act::Autostart => {
            let on = sys::autostart_enabled();
            sys::set_autostart(!on);
        }
        Act::Quit => {
            with(|a| a.shutdown());
            unsafe { PostQuitMessage(0) };
        }
        other => {
            with(move |a| a.menu_act(other));
        }
    }
}

impl App {
    fn menu_act(&mut self, act: Act) {
        let skin_change = |a: &mut App, cfg: &str, f: &dyn Fn(&mut SkinState)| {
            if let Some(st) = a.settings.skin_mut(cfg) {
                f(st);
            }
            a.save();
        };
        match act {
            Act::LoadVariant(c, f) => self.open(&c, &f, true),
            Act::Unload(c) => self.unload(&c),
            Act::Refresh(c) => self.refresh(&c),
            Act::Layer(c, l) => {
                skin_change(self, &c, &|s| s.layer = l);
                if let Some(w) = self.wins.iter().find(|w| w.config.eq_ignore_ascii_case(&c)) {
                    unsafe {
                        SetWindowLongPtrW(w.hwnd, GWLP_USERDATA, if l == Layer::Desktop { 1 } else { 0 });
                        PLACING.store(true, Ordering::Relaxed);
                        let after = if l == Layer::OnTop { HWND_TOPMOST } else { HWND_NOTOPMOST };
                        let _ = SetWindowPos(w.hwnd, Some(after), 0, 0, 0, 0, SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE);
                        PLACING.store(false, Ordering::Relaxed);
                    }
                }
                self.on_top = false;
                self.place_z();
            }
            Act::Drag(c) => skin_change(self, &c, &|s| s.draggable = !s.draggable),
            Act::Snap(c) => skin_change(self, &c, &|s| s.snap = !s.snap),
            Act::ClickThrough(c) => {
                skin_change(self, &c, &|s| s.click_through = !s.click_through);
                let on = self.settings.skin(&c).map(|s| s.click_through).unwrap_or(false);
                if let Some(w) = self.wins.iter().find(|w| w.config.eq_ignore_ascii_case(&c)) {
                    unsafe {
                        let ex = GetWindowLongPtrW(w.hwnd, GWL_EXSTYLE) as u32;
                        let ex = if on { ex | WS_EX_TRANSPARENT.0 } else { ex & !WS_EX_TRANSPARENT.0 };
                        SetWindowLongPtrW(w.hwnd, GWL_EXSTYLE, ex as isize);
                    }
                }
            }
            Act::Opacity(c, p) => {
                skin_change(self, &c, &|s| s.opacity = p);
                if let Some(i) = self.wins.iter().position(|w| w.config.eq_ignore_ascii_case(&c)) {
                    self.redraw(i);
                }
            }
            Act::BarEnabled => self.change_bar(|t| t.enabled = !t.enabled),
            Act::BarMode(m) => self.change_bar(|t| {
                t.mode = m;
                t.enabled = true;
            }),
            Act::BarColor(c) => self.change_bar(|t| t.color = c),
            Act::BarAlpha(a) => self.change_bar(|t| t.alpha = a),
            Act::BarMax(m) => self.change_bar(|t| t.maximised = m),
            Act::BarStart(m) => self.change_bar(|t| t.start_open = m),
            Act::Win11Helper => self.change_bar(|t| t.win11_helper = !t.win11_helper),
            Act::RefreshAll => self.refresh_all(),
            Act::PauseFull => {
                self.settings.pause_fullscreen = !self.settings.pause_fullscreen;
                self.save();
            }
            Act::Watchdog => {
                self.settings.watchdog = !self.settings.watchdog;
                self.save();
                if self.settings.watchdog {
                    start_watchdog();
                }
            }
            _ => {}
        }
    }
}
