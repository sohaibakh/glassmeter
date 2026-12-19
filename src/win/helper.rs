//! Starts and talks to the Windows 11 taskbar helper (the `tap` folder),
//! which hides the bar's own XAML background from inside Explorer so the
//! translucent effect shows. It is loaded the way TranslucentTB loads its
//! helper: through Windows' XAML diagnostics (InitializeXamlDiagnosticsEx).
//!
//! The helper watches this app's process: when the app quits, crashes or is
//! ended from Task Manager, the helper puts the taskbar's background back on
//! its own.

use super::sys;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU8, Ordering};
use windows::core::{s, w, GUID, HRESULT, HSTRING, PCWSTR};
use windows::Win32::Foundation::*;
use windows::Win32::System::LibraryLoader::{GetProcAddress, LoadLibraryW};
use windows::Win32::UI::WindowsAndMessaging::*;

/// Must match tap/src/lib.rs.
const CLSID_TAP: GUID = GUID::from_u128(0x6f2f5c3a_8b9e_4c71_9d2a_5e7c1b3a9f42);
const MSG_HELLO: u32 = WM_APP + 0x101;
const MSG_BACKGROUND: u32 = WM_APP + 0x102;
const MSG_UNLOAD: u32 = WM_APP + 0x103;

#[cfg(has_tap)]
static DLL: &[u8] = include_bytes!("../../res/GlassmeterTap.dll");
#[cfg(not(has_tap))]
static DLL: &[u8] = &[];

/// 0 = nothing asked, 1 = show the bar's background, 2 = hide it.
static WANT: AtomicU8 = AtomicU8::new(0);
static BUSY: AtomicBool = AtomicBool::new(false);
static FAILED: AtomicBool = AtomicBool::new(false);

pub fn available() -> bool {
    !DLL.is_empty()
}

/// True when starting the helper failed (shown in the menu).
pub fn failed() -> bool {
    FAILED.load(Ordering::Relaxed)
}

fn tap_window() -> Option<HWND> {
    unsafe { FindWindowExW(Some(HWND_MESSAGE), None, w!("Glassmeter.TapWindow"), PCWSTR::null()).ok() }
}

fn dll_path() -> Option<PathBuf> {
    // A name per build, since a loaded file can't be replaced.
    let mut h: u64 = 0xcbf29ce484222325;
    for b in DLL {
        h ^= *b as u64;
        h = h.wrapping_mul(0x100000001b3);
    }
    let base = std::env::var_os("LOCALAPPDATA").map(PathBuf::from)?;
    let dir = base.join("Glassmeter");
    std::fs::create_dir_all(&dir).ok()?;
    let p = dir.join(format!("GlassmeterTap-{:08x}.dll", h as u32));
    let ok = std::fs::metadata(&p).map(|m| m.len() == DLL.len() as u64).unwrap_or(false);
    if !ok {
        std::fs::write(&p, DLL).ok()?;
    }
    Some(p)
}

type Ixde = unsafe extern "system" fn(PCWSTR, u32, PCWSTR, PCWSTR, GUID, PCWSTR) -> HRESULT;

fn explorer_pid() -> Option<u32> {
    unsafe {
        let bar = FindWindowW(w!("Shell_TrayWnd"), PCWSTR::null()).ok()?;
        let mut pid = 0u32;
        GetWindowThreadProcessId(bar, Some(&mut pid));
        (pid != 0).then_some(pid)
    }
}

fn inject() -> bool {
    let Some(path) = dll_path() else { return false };
    let Some(pid) = explorer_pid() else { return false };
    unsafe {
        let Ok(lib) = LoadLibraryW(w!("Windows.UI.Xaml.dll")) else { return false };
        let Some(f) = GetProcAddress(lib, s!("InitializeXamlDiagnosticsEx")) else { return false };
        let f: Ixde = std::mem::transmute(f);
        let dll = HSTRING::from(path.as_os_str());
        for i in 1..=10 {
            let name = HSTRING::from(format!("VisualDiagConnection{i}"));
            let hr = f(PCWSTR(name.as_ptr()), pid, w!(""), PCWSTR(dll.as_ptr()), CLSID_TAP, PCWSTR::null());
            if hr.is_ok() {
                return true;
            }
        }
    }
    false
}

fn send_wanted(win: HWND) {
    unsafe {
        let _ = SendMessageTimeoutW(win, MSG_HELLO, WPARAM(std::process::id() as usize), LPARAM(0), SMTO_ABORTIFHUNG, 3000, None);
        match WANT.load(Ordering::SeqCst) {
            1 => {
                let _ = PostMessageW(Some(win), MSG_BACKGROUND, WPARAM(1), LPARAM(0));
            }
            2 => {
                let _ = PostMessageW(Some(win), MSG_BACKGROUND, WPARAM(0), LPARAM(0));
            }
            _ => {}
        }
    }
}

/// Shows or hides the taskbar's own background. Hiding starts the helper
/// if it isn't running yet (on a short-lived thread, so nothing waits).
pub fn show_background(show: bool) {
    WANT.store(if show { 1 } else { 2 }, Ordering::SeqCst);
    if let Some(win) = tap_window() {
        send_wanted(win);
        return;
    }
    if show || !available() || sys::build_number() < 22000 {
        return;
    }
    if BUSY.swap(true, Ordering::SeqCst) {
        return;
    }
    std::thread::spawn(|| {
        let ok = inject();
        let mut sent = false;
        if ok {
            for _ in 0..50 {
                if let Some(win) = tap_window() {
                    send_wanted(win);
                    sent = true;
                    break;
                }
                std::thread::sleep(std::time::Duration::from_millis(100));
            }
        }
        FAILED.store(!sent, Ordering::Relaxed);
        BUSY.store(false, Ordering::SeqCst);
    });
}

/// Tells the helper to put everything back and stop watching.
pub fn unload() {
    if let Some(win) = tap_window() {
        unsafe {
            let _ = SendMessageTimeoutW(win, MSG_BACKGROUND, WPARAM(1), LPARAM(0), SMTO_ABORTIFHUNG, 2000, None);
            let _ = SendMessageTimeoutW(win, MSG_UNLOAD, WPARAM(0), LPARAM(0), SMTO_ABORTIFHUNG, 3000, None);
        }
    }
}
