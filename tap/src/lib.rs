//! Glassmeter's helper for the Windows 11 taskbar.
//!
//! Windows 11 draws the taskbar with XAML, and its own background rectangles
//! ("BackgroundFill" and "BackgroundStroke" inside Taskbar.TaskbarBackground)
//! cover the effect Glassmeter sets on the taskbar window. Windows' XAML
//! diagnostics (the same route Visual Studio's Live Visual Tree and
//! TranslucentTB use) loads this DLL into Explorer; it watches the taskbar's
//! visual tree and sets those two rectangles' Opacity to 0 while Glassmeter
//! asks, and back as it was when Glassmeter stops or exits for any reason.
//!
//! Glassmeter talks to it through a message-only window, "Glassmeter.TapWindow".
//! The helper never unloads itself (code that XAML may still call must stay
//! in memory), but once Glassmeter is gone it stops watching and does nothing
//! until Explorer restarts or Glassmeter starts again.

#![allow(non_snake_case)]

use std::collections::{HashMap, HashSet};
use std::ffi::c_void;
use std::panic::{catch_unwind, AssertUnwindSafe};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Mutex;
use windows::core::{implement, interface, w, Interface, Ref, BOOL, BSTR, GUID, HRESULT, IUnknown, PCWSTR};
use windows::Win32::Foundation::*;
use windows::Win32::System::Com::*;
use windows::Win32::System::Ole::*;
use windows::Win32::System::Threading::*;
use windows::Win32::UI::WindowsAndMessaging::*;
use windows::UI::Core::{CoreDispatcher, CoreDispatcherPriority, DispatchedHandler};

/// Must match the app (src/win/helper.rs).
pub const CLSID_TAP: GUID = GUID::from_u128(0x6f2f5c3a_8b9e_4c71_9d2a_5e7c1b3a9f42);
const MSG_HELLO: u32 = WM_APP + 0x101;
const MSG_BACKGROUND: u32 = WM_APP + 0x102;
const MSG_UNLOAD: u32 = WM_APP + 0x103;

#[repr(C)]
#[derive(Clone, Copy)]
pub struct SourceInfo {
    file: *mut u16,
    line: u32,
    column: u32,
    char_pos: u32,
    hash: *mut u16,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct VisualElement {
    handle: u64,
    src: SourceInfo,
    type_name: *mut u16,
    name: *mut u16,
    num_children: u32,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct ParentChildRelation {
    parent: u64,
    child: u64,
    child_index: u32,
}

#[repr(C)]
pub struct PropertyChainSource {
    handle: u64,
    target_type: *mut u16,
    name: *mut u16,
    source: i32,
    src: SourceInfo,
}

#[repr(C)]
pub struct PropertyChainValue {
    index: u32,
    ty: *mut u16,
    declaring_type: *mut u16,
    value_type: *mut u16,
    item_type: *mut u16,
    value: *mut u16,
    overridden: BOOL,
    metadata_bits: i64,
    property_name: *mut u16,
    chain_index: u32,
}

#[interface("A593B11A-D17F-48BB-8F66-83910731C8A5")]
unsafe trait IVisualTreeService: IUnknown {
    unsafe fn AdviseVisualTreeChange(&self, cb: *mut c_void) -> HRESULT;
    unsafe fn UnadviseVisualTreeChange(&self, cb: *mut c_void) -> HRESULT;
    unsafe fn GetEnums(&self, count: *mut u32, enums: *mut *mut c_void) -> HRESULT;
    unsafe fn CreateInstance(&self, type_name: *const u16, value: *const u16, out: *mut u64) -> HRESULT;
    unsafe fn GetPropertyValuesChain(&self, h: u64, src_count: *mut u32, srcs: *mut *mut PropertyChainSource, prop_count: *mut u32, props: *mut *mut PropertyChainValue) -> HRESULT;
    unsafe fn SetProperty(&self, h: u64, value: u64, index: u32) -> HRESULT;
    unsafe fn ClearProperty(&self, h: u64, index: u32) -> HRESULT;
}

#[interface("18C9E2B6-3F43-4116-9F2B-FF935D7770D2")]
unsafe trait IXamlDiagnostics: IUnknown {
    unsafe fn GetDispatcher(&self, out: *mut *mut c_void) -> HRESULT;
}

#[interface("AA7A8931-80E4-4FEC-8F3B-553F87B4966E")]
unsafe trait IVisualTreeServiceCallback: IUnknown {
    unsafe fn OnVisualTreeChange(&self, relation: ParentChildRelation, element: VisualElement, mutation: i32) -> HRESULT;
}

#[interface("BAD9EB88-AE77-4397-B948-5FA2DB0A19EA")]
unsafe trait IVisualTreeServiceCallback2: IVisualTreeServiceCallback {
    unsafe fn OnElementStateChanged(&self, element: u64, state: i32, context: *const u16) -> HRESULT;
}

/// Lets COM pointers cross threads. The XAML diagnostics objects are
/// free-threaded; anything that touches the tree is sent to the UI thread.
struct Shared<T>(T);
unsafe impl<T> Send for Shared<T> {}
unsafe impl<T> Sync for Shared<T> {}

struct Changed {
    index: u32,
    value_type: String,
    /// The value it had when it was set on the element itself.
    original: Option<String>,
}

#[derive(Default)]
struct State {
    service: Option<Shared<IVisualTreeService>>,
    dispatcher: Option<Shared<CoreDispatcher>>,
    callback: Option<Shared<IVisualTreeServiceCallback>>,
    advised: bool,
    parents: HashMap<u64, u64>,
    backgrounds: HashSet<u64>,
    targets: HashSet<u64>,
    changed: HashMap<u64, Changed>,
    /// Glassmeter wants the bar's own background hidden.
    hidden: bool,
}

static STATE: Mutex<Option<State>> = Mutex::new(None);
static STARTED: AtomicBool = AtomicBool::new(false);

fn with<R>(f: impl FnOnce(&mut State) -> R) -> Option<R> {
    let mut g = STATE.lock().ok()?;
    Some(f(g.get_or_insert_with(State::default)))
}

unsafe fn bstr_str(p: *const u16) -> String {
    if p.is_null() {
        return String::new();
    }
    let bytes = *(p as *const u32).offset(-1) as usize;
    String::from_utf16_lossy(std::slice::from_raw_parts(p, bytes / 2))
}

unsafe fn free_bstr(p: *mut u16) {
    if !p.is_null() {
        drop(BSTR::from_raw(p));
    }
}

unsafe fn free_source(s: &SourceInfo) {
    free_bstr(s.file);
    free_bstr(s.hash);
}

/// (property index, value type, own value if set on the element itself)
unsafe fn find_property(svc: &IVisualTreeService, h: u64, name: &str) -> Option<(u32, String, Option<String>)> {
    let (mut ns, mut np) = (0u32, 0u32);
    let (mut srcs, mut props): (*mut PropertyChainSource, *mut PropertyChainValue) = (std::ptr::null_mut(), std::ptr::null_mut());
    if svc.GetPropertyValuesChain(h, &mut ns, &mut srcs, &mut np, &mut props).is_err() {
        return None;
    }
    let sources = if srcs.is_null() { &[][..] } else { std::slice::from_raw_parts(srcs, ns as usize) };
    let values = if props.is_null() { &[][..] } else { std::slice::from_raw_parts(props, np as usize) };
    let mut found = None;
    for v in values {
        if found.is_none() && bstr_str(v.property_name) == name {
            // BaseValueSourceLocal = 4: a value set on the element itself.
            let local = sources.get(v.chain_index as usize).map(|s| s.source == 4).unwrap_or(false);
            found = Some((v.index, bstr_str(v.value_type), if local && !v.overridden.as_bool() { Some(bstr_str(v.value)) } else { None }));
        }
    }
    for v in values {
        for p in [v.ty, v.declaring_type, v.value_type, v.item_type, v.value, v.property_name] {
            free_bstr(p);
        }
    }
    for s in sources {
        free_bstr(s.target_type);
        free_bstr(s.name);
        free_source(&s.src);
    }
    if !srcs.is_null() {
        CoTaskMemFree(Some(srcs as *const c_void));
    }
    if !props.is_null() {
        CoTaskMemFree(Some(props as *const c_void));
    }
    found
}

unsafe fn set_value(svc: &IVisualTreeService, h: u64, index: u32, value_type: &str, value: &str) -> bool {
    // The chain names the type; some builds want the short or long form.
    let short = value_type.rsplit('.').next().unwrap_or(value_type).to_string();
    let long = format!("Windows.Foundation.{short}");
    for ty in [value_type, short.as_str(), long.as_str()] {
        let t = BSTR::from(ty);
        let v = BSTR::from(value);
        let mut vh = 0u64;
        if svc.CreateInstance(t.as_ptr(), v.as_ptr(), &mut vh).is_ok() && svc.SetProperty(h, vh, index).is_ok() {
            return true;
        }
    }
    false
}

/// Hides one background rectangle: Opacity 0, or Visibility Collapsed if
/// Opacity can't be set on this build.
unsafe fn hide_one(svc: &IVisualTreeService, h: u64) -> Option<Changed> {
    for (prop, value) in [("Opacity", "0"), ("Visibility", "Collapsed")] {
        if let Some((index, vt, original)) = find_property(svc, h, prop) {
            if set_value(svc, h, index, &vt, value) {
                return Some(Changed { index, value_type: vt, original });
            }
        }
    }
    None
}

/// Runs on the UI thread: hides or shows the background rectangles.
fn apply_on_ui() {
    let _ = catch_unwind(AssertUnwindSafe(|| {
        with(|s| unsafe {
            let Some(svc) = s.service.as_ref().map(|x| x.0.clone()) else { return };
            let targets: Vec<u64> = s.targets.iter().copied().collect();
            for h in targets {
                if s.hidden {
                    if !s.changed.contains_key(&h) {
                        if let Some(c) = hide_one(&svc, h) {
                            s.changed.insert(h, c);
                        }
                    }
                } else if let Some(c) = s.changed.remove(&h) {
                    match &c.original {
                        Some(o) => {
                            set_value(&svc, h, c.index, &c.value_type, o);
                        }
                        None => {
                            let _ = svc.ClearProperty(h, c.index);
                        }
                    }
                }
            }
        });
    }));
}

/// Sends `apply_on_ui` to the XAML thread.
fn apply_later() {
    let d = with(|s| s.dispatcher.as_ref().map(|d| d.0.clone())).flatten();
    if let Some(d) = d {
        let _ = d.RunAsync(
            CoreDispatcherPriority::Normal,
            &DispatchedHandler::new(|| {
                apply_on_ui();
                Ok(())
            }),
        );
    }
}

#[implement(IVisualTreeServiceCallback2, IVisualTreeServiceCallback)]
struct Watcher;

impl IVisualTreeServiceCallback_Impl for Watcher_Impl {
    unsafe fn OnVisualTreeChange(&self, relation: ParentChildRelation, element: VisualElement, mutation: i32) -> HRESULT {
        let _ = catch_unwind(AssertUnwindSafe(|| {
            let h = element.handle;
            let mut hide_now = false;
            with(|s| {
                if mutation == 0 {
                    s.parents.insert(h, relation.parent);
                    let ty = bstr_str(element.type_name);
                    if ty == "Taskbar.TaskbarBackground" {
                        s.backgrounds.insert(h);
                    } else if ty.ends_with("Shapes.Rectangle") {
                        let name = bstr_str(element.name);
                        if name == "BackgroundFill" || name == "BackgroundStroke" {
                            // Only the ones that belong to the taskbar's background.
                            let mut p = relation.parent;
                            for _ in 0..4 {
                                if s.backgrounds.contains(&p) {
                                    s.targets.insert(h);
                                    hide_now = s.hidden;
                                    break;
                                }
                                match s.parents.get(&p) {
                                    Some(&pp) => p = pp,
                                    None => break,
                                }
                            }
                        }
                    }
                } else {
                    s.parents.remove(&h);
                    s.backgrounds.remove(&h);
                    s.targets.remove(&h);
                    s.changed.remove(&h);
                }
            });
            // Callbacks come on the UI thread, so a new bar is fixed at once.
            if hide_now {
                apply_on_ui();
            }
        }));
        S_OK
    }
}

impl IVisualTreeServiceCallback2_Impl for Watcher_Impl {
    unsafe fn OnElementStateChanged(&self, _element: u64, _state: i32, _context: *const u16) -> HRESULT {
        S_OK
    }
}

fn advise() {
    let (svc, cb) = match with(|s| (s.advised, s.service.as_ref().map(|x| x.0.clone()), s.callback.as_ref().map(|x| x.0.clone()))) {
        Some((false, Some(svc), Some(cb))) => (svc, cb),
        _ => return,
    };
    // Blocks while XAML replays the tree on its UI thread, so the state
    // lock must not be held here.
    let ok = unsafe { svc.AdviseVisualTreeChange(cb.as_raw()).is_ok() };
    with(|s| s.advised = ok);
}

fn unadvise() {
    let (svc, cb) = match with(|s| (s.advised, s.service.as_ref().map(|x| x.0.clone()), s.callback.as_ref().map(|x| x.0.clone()))) {
        Some((true, Some(svc), Some(cb))) => (svc, cb),
        _ => return,
    };
    unsafe {
        let _ = svc.UnadviseVisualTreeChange(cb.as_raw());
    }
    with(|s| {
        s.advised = false;
        s.parents.clear();
        s.backgrounds.clear();
        s.targets.clear();
    });
}

thread_local! {
    static OWNER: std::cell::Cell<HANDLE> = const { std::cell::Cell::new(HANDLE(std::ptr::null_mut())) };
}

fn set_hidden(hidden: bool) {
    with(|s| s.hidden = hidden);
    apply_later();
}

/// Glassmeter is gone (quit, crashed or ended): put the bar back and stop watching.
fn owner_gone() {
    set_hidden(false);
    OWNER.with(|o| {
        let h = o.replace(HANDLE(std::ptr::null_mut()));
        if !h.is_invalid() && !h.0.is_null() {
            unsafe {
                let _ = CloseHandle(h);
            }
        }
    });
    // Give the UI thread a moment to put the rectangles back before the
    // tree records are dropped.
    std::thread::sleep(std::time::Duration::from_millis(400));
    unadvise();
}

unsafe extern "system" fn wndproc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    let r = catch_unwind(AssertUnwindSafe(|| match msg {
        MSG_HELLO => {
            if let Ok(h) = OpenProcess(PROCESS_SYNCHRONIZE, false, wp.0 as u32) {
                OWNER.with(|o| {
                    let old = o.replace(h);
                    if !old.0.is_null() {
                        let _ = CloseHandle(old);
                    }
                });
            }
            advise();
            Some(LRESULT(1))
        }
        MSG_BACKGROUND => {
            set_hidden(wp.0 == 0);
            Some(LRESULT(1))
        }
        MSG_UNLOAD => {
            owner_gone();
            Some(LRESULT(1))
        }
        _ => None,
    }));
    match r {
        Ok(Some(v)) => v,
        _ => DefWindowProcW(hwnd, msg, wp, lp),
    }
}

fn worker() {
    let _ = catch_unwind(AssertUnwindSafe(|| unsafe {
        let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
        let hinst: HINSTANCE = windows::Win32::System::LibraryLoader::GetModuleHandleW(None).map(|m| m.into()).unwrap_or_default();
        let class = w!("Glassmeter.TapWindow");
        let wc = WNDCLASSW { lpfnWndProc: Some(wndproc), hInstance: hinst, lpszClassName: class, ..Default::default() };
        RegisterClassW(&wc);
        let Ok(_hwnd) = CreateWindowExW(WINDOW_EX_STYLE(0), class, PCWSTR::null(), WINDOW_STYLE(0), 0, 0, 0, 0, Some(HWND_MESSAGE), None, Some(hinst), None) else {
            return;
        };
        let mut msg = MSG::default();
        loop {
            let owner = OWNER.with(|o| o.get());
            let has_owner = !owner.0.is_null();
            let handles = [owner];
            let r = MsgWaitForMultipleObjects(if has_owner { Some(&handles[..]) } else { None }, false, INFINITE, QS_ALLINPUT);
            if has_owner && r == WAIT_OBJECT_0 {
                owner_gone();
                continue;
            }
            while PeekMessageW(&mut msg, None, 0, 0, PM_REMOVE).as_bool() {
                if msg.message == WM_QUIT {
                    return;
                }
                let _ = TranslateMessage(&msg);
                DispatchMessageW(&msg);
            }
        }
    }));
}

#[implement(IObjectWithSite)]
struct Tap;

impl IObjectWithSite_Impl for Tap_Impl {
    fn SetSite(&self, site: Ref<IUnknown>) -> windows::core::Result<()> {
        let r = catch_unwind(AssertUnwindSafe(|| -> windows::core::Result<()> {
            let Some(site) = site.as_ref() else { return Ok(()) };
            if STARTED.swap(true, Ordering::SeqCst) {
                return Ok(()); // Already watching from an earlier connection.
            }
            let svc: IVisualTreeService = site.cast()?;
            let diag: IXamlDiagnostics = site.cast()?;
            let mut disp: *mut c_void = std::ptr::null_mut();
            let dispatcher = unsafe {
                if diag.GetDispatcher(&mut disp).is_ok() && !disp.is_null() {
                    let insp = windows::core::IInspectable::from_raw(disp);
                    insp.cast::<CoreDispatcher>().ok()
                } else {
                    None
                }
            };
            let cb: IVisualTreeServiceCallback2 = Watcher.into();
            let cb: IVisualTreeServiceCallback = cb.cast()?;
            with(|s| {
                s.service = Some(Shared(svc));
                s.dispatcher = dispatcher.map(Shared);
                s.callback = Some(Shared(cb));
            });
            std::thread::spawn(worker);
            Ok(())
        }));
        match r {
            Ok(v) => v,
            Err(_) => Err(E_FAIL.into()),
        }
    }

    fn GetSite(&self, _riid: *const GUID, ppv: *mut *mut c_void) -> windows::core::Result<()> {
        unsafe {
            if !ppv.is_null() {
                *ppv = std::ptr::null_mut();
            }
        }
        Err(E_NOINTERFACE.into())
    }
}

#[implement(IClassFactory)]
struct Factory;

impl IClassFactory_Impl for Factory_Impl {
    fn CreateInstance(&self, outer: Ref<IUnknown>, riid: *const GUID, ppv: *mut *mut c_void) -> windows::core::Result<()> {
        if outer.as_ref().is_some() {
            return Err(CLASS_E_NOAGGREGATION.into());
        }
        let tap: IUnknown = Tap.into();
        unsafe { tap.query(riid, ppv).ok() }
    }

    fn LockServer(&self, _lock: BOOL) -> windows::core::Result<()> {
        Ok(())
    }
}

#[no_mangle]
pub unsafe extern "system" fn DllGetClassObject(clsid: *const GUID, riid: *const GUID, ppv: *mut *mut c_void) -> HRESULT {
    if ppv.is_null() || clsid.is_null() {
        return E_POINTER;
    }
    *ppv = std::ptr::null_mut();
    if *clsid != CLSID_TAP {
        return CLASS_E_CLASSNOTAVAILABLE;
    }
    match catch_unwind(|| {
        let f: IUnknown = Factory.into();
        f.query(riid, ppv)
    }) {
        Ok(hr) => hr,
        Err(_) => E_FAIL,
    }
}

#[no_mangle]
pub extern "system" fn DllCanUnloadNow() -> HRESULT {
    // Stay loaded: XAML may still hold our objects.
    S_FALSE
}
