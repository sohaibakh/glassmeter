//! Now playing, from Windows' media controls (the same source as the media
//! flyout above the volume slider). Runs on its own thread.

use std::sync::mpsc::{Receiver, RecvTimeoutError};
use std::sync::{Arc, Mutex};
use std::time::Duration;
use windows::Foundation::TypedEventHandler;
use windows::Graphics::Imaging::*;
use windows::Media::Control::*;
use windows::Win32::Foundation::{HWND, LPARAM, WPARAM};
use windows::Win32::System::Com::{CoInitializeEx, COINIT_MULTITHREADED};
use windows::Win32::System::SystemInformation::GetSystemTimeAsFileTime;
use windows::Win32::UI::WindowsAndMessaging::PostMessageW;

pub enum Cmd {
    PlayPause,
    Next,
    Prev,
    Refresh,
}

#[derive(Clone)]
pub struct Snapshot {
    pub title: String,
    pub artist: String,
    pub app: String,
    pub playing: bool,
    pub position: f32,
    pub duration: f32,
    pub can_prev: bool,
    pub can_next: bool,
    /// 96 x 96 premultiplied RGBA, when the app shares album art.
    pub art: Option<Arc<Vec<u8>>>,
}

/// The latest result, picked up by the window thread. `Some(None)` means
/// nothing is playing any more.
pub type Shared = Arc<Mutex<Option<Option<Snapshot>>>>;

pub const ART: u32 = 96;

fn filetime_now() -> i64 {
    let ft = unsafe { GetSystemTimeAsFileTime() };
    ((ft.dwHighDateTime as i64) << 32) | ft.dwLowDateTime as i64
}

fn read_art(props: &GlobalSystemMediaTransportControlsSessionMediaProperties) -> windows::core::Result<Vec<u8>> {
    let stream = props.Thumbnail()?.OpenReadAsync()?.join()?;
    let decoder = BitmapDecoder::CreateAsync(&stream)?.join()?;
    let (w, h) = (decoder.OrientedPixelWidth()?.max(1), decoder.OrientedPixelHeight()?.max(1));
    // Scale so the short side is ART pixels, then crop the middle square.
    let k = ART as f64 / w.min(h) as f64;
    let (sw, sh) = (((w as f64 * k).round() as u32).max(ART), ((h as f64 * k).round() as u32).max(ART));
    let t = BitmapTransform::new()?;
    t.SetScaledWidth(sw)?;
    t.SetScaledHeight(sh)?;
    t.SetInterpolationMode(BitmapInterpolationMode::Fant)?;
    t.SetBounds(BitmapBounds { X: (sw - ART) / 2, Y: (sh - ART) / 2, Width: ART, Height: ART })?;
    let data = decoder
        .GetPixelDataTransformedAsync(
            BitmapPixelFormat::Rgba8,
            BitmapAlphaMode::Premultiplied,
            &t,
            ExifOrientationMode::RespectExifOrientation,
            ColorManagementMode::DoNotColorManage,
        )?
        .join()?;
    let px = data.DetachPixelData()?;
    let v: Vec<u8> = px.to_vec();
    if v.len() == (ART * ART * 4) as usize {
        Ok(v)
    } else {
        Err(windows::core::Error::empty())
    }
}

fn snapshot(
    s: &GlobalSystemMediaTransportControlsSession,
    last: Option<&Snapshot>,
    force_art: bool,
) -> Option<Snapshot> {
    let props = s.TryGetMediaPropertiesAsync().ok()?.join().ok()?;
    let title = props.Title().map(|t| t.to_string_lossy()).unwrap_or_default();
    let artist = props.Artist().map(|t| t.to_string_lossy()).unwrap_or_default();
    let artist = if artist.is_empty() { props.AlbumArtist().map(|t| t.to_string_lossy()).unwrap_or_default() } else { artist };
    let app = pretty_app_name(&s.SourceAppUserModelId().map(|t| t.to_string_lossy()).unwrap_or_default());
    let info = s.GetPlaybackInfo().ok();
    let playing = info
        .as_ref()
        .and_then(|i| i.PlaybackStatus().ok())
        .map(|st| st == GlobalSystemMediaTransportControlsSessionPlaybackStatus::Playing)
        .unwrap_or(false);
    let controls = info.as_ref().and_then(|i| i.Controls().ok());
    let can_prev = controls.as_ref().and_then(|c| c.IsPreviousEnabled().ok()).unwrap_or(true);
    let can_next = controls.as_ref().and_then(|c| c.IsNextEnabled().ok()).unwrap_or(true);
    let (mut position, mut duration) = (0.0f32, 0.0f32);
    if let Ok(tl) = s.GetTimelineProperties() {
        let start = tl.StartTime().map(|t| t.duration).unwrap_or(0);
        let end = tl.EndTime().map(|t| t.duration).unwrap_or(0);
        let pos = tl.Position().map(|t| t.duration).unwrap_or(0);
        let updated = tl.LastUpdatedTime().map(|t| t.universal_time).unwrap_or(0);
        duration = ((end - start) as f64 / 1e7) as f32;
        let mut p = (pos - start) as f64 / 1e7;
        if playing && updated > 0 {
            let since = (filetime_now() - updated) as f64 / 1e7;
            if (0.0..3600.0).contains(&since) {
                p += since;
            }
        }
        position = p.max(0.0) as f32;
        if duration < 1.0 {
            duration = 0.0;
        }
    }
    // Read the art again when the song changes; some apps send it a moment after the title.
    let same_song = last.map(|l| l.title == title && l.artist == artist).unwrap_or(false);
    let old_art = if same_song { last.and_then(|l| l.art.clone()) } else { None };
    let art = if force_art || old_art.is_none() { read_art(&props).ok().map(Arc::new).or(old_art) } else { old_art };
    Some(Snapshot { title, artist, app, playing, position, duration, can_prev, can_next, art })
}

pub fn run(hwnd: isize, msg: u32, rx: Receiver<Cmd>, tx: std::sync::mpsc::Sender<Cmd>, shared: Shared) {
    unsafe {
        let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
    }
    let post = || unsafe {
        let _ = PostMessageW(Some(HWND(hwnd as _)), msg, WPARAM(0), LPARAM(0));
    };
    let mgr = match GlobalSystemMediaTransportControlsSessionManager::RequestAsync().and_then(|op| op.join()) {
        Ok(m) => m,
        Err(_) => return, // Media controls aren't available (very old Windows 10).
    };
    let refresh = {
        let tx = tx.clone();
        move || {
            let _ = tx.send(Cmd::Refresh);
        }
    };
    let r1 = refresh.clone();
    let _ = mgr.CurrentSessionChanged(&TypedEventHandler::new(move |_, _| {
        r1();
        Ok(())
    }));
    let r2 = refresh.clone();
    let _ = mgr.SessionsChanged(&TypedEventHandler::new(move |_, _| {
        r2();
        Ok(())
    }));

    let mut hooked: Option<(GlobalSystemMediaTransportControlsSession, String, [i64; 3])> = None;
    let mut last: Option<Snapshot> = None;
    let mut art_dirty = true;
    let mut first = true;
    let mut last_at = std::time::Instant::now();
    let _ = tx.send(Cmd::Refresh);
    loop {
        let cmd = match rx.recv_timeout(Duration::from_secs(10)) {
            Ok(c) => Some(c),
            Err(RecvTimeoutError::Timeout) => None,
            Err(RecvTimeoutError::Disconnected) => return,
        };
        // Apps send several events at once; wait a moment and take them together.
        if matches!(cmd, Some(Cmd::Refresh)) {
            std::thread::sleep(Duration::from_millis(70));
            while let Ok(c) = rx.try_recv() {
                if !matches!(c, Cmd::Refresh) {
                    handle(&hooked, c);
                }
            }
        } else if let Some(c) = cmd {
            handle(&hooked, c);
            std::thread::sleep(Duration::from_millis(120));
        }

        let current = mgr.GetCurrentSession().ok();
        let id = current.as_ref().and_then(|s| s.SourceAppUserModelId().ok()).map(|h| h.to_string_lossy()).unwrap_or_default();
        let same = hooked.as_ref().map(|(_, hid, _)| *hid == id).unwrap_or(false) && current.is_some();
        if !same {
            if let Some((old, _, tokens)) = hooked.take() {
                let _ = old.RemoveMediaPropertiesChanged(tokens[0]);
                let _ = old.RemovePlaybackInfoChanged(tokens[1]);
                let _ = old.RemoveTimelinePropertiesChanged(tokens[2]);
            }
            if let Some(s) = &current {
                let ra = refresh.clone();
                let rb = refresh.clone();
                let rc = refresh.clone();
                let t0 = s.MediaPropertiesChanged(&TypedEventHandler::new(move |_, _| {
                    ra();
                    Ok(())
                }));
                let t1 = s.PlaybackInfoChanged(&TypedEventHandler::new(move |_, _| {
                    rb();
                    Ok(())
                }));
                let t2 = s.TimelinePropertiesChanged(&TypedEventHandler::new(move |_, _| {
                    rc();
                    Ok(())
                }));
                hooked = Some((s.clone(), id.clone(), [t0.unwrap_or(0), t1.unwrap_or(0), t2.unwrap_or(0)]));
            }
            art_dirty = true;
        }

        let snap = current.as_ref().and_then(|s| snapshot(s, last.as_ref(), art_dirty));
        art_dirty = false;
        let changed = match (&snap, &last) {
            (None, None) => false,
            (Some(a), Some(b)) => {
                a.title != b.title
                    || a.artist != b.artist
                    || a.playing != b.playing
                    || {
                        // Only a jump counts, not the song moving on as expected.
                        let expected = b.position + if b.playing { last_at.elapsed().as_secs_f32() } else { 0.0 };
                        (a.position - expected).abs() > 2.5
                    }
                    || a.duration != b.duration
                    || a.can_next != b.can_next
                    || a.can_prev != b.can_prev
                    || match (&a.art, &b.art) {
                        (None, None) => false,
                        (Some(x), Some(y)) => !Arc::ptr_eq(x, y),
                        _ => true,
                    }
            }
            _ => true,
        };
        if changed || first {
            first = false;
            last = snap.clone();
            last_at = std::time::Instant::now();
            if let Ok(mut g) = shared.lock() {
                *g = Some(snap);
            }
            post();
        }
    }
}

fn handle(hooked: &Option<(GlobalSystemMediaTransportControlsSession, String, [i64; 3])>, c: Cmd) {
    let Some((s, _, _)) = hooked else { return };
    let _ = match c {
        Cmd::PlayPause => s.TryTogglePlayPauseAsync().and_then(|o| o.join()),
        Cmd::Next => s.TrySkipNextAsync().and_then(|o| o.join()),
        Cmd::Prev => s.TrySkipPreviousAsync().and_then(|o| o.join()),
        Cmd::Refresh => Ok(true),
    };
}

pub fn pretty_app_name(id: &str) -> String {
    let lower = id.to_lowercase();
    let known = [
        ("spotify", "Spotify"),
        ("chrome", "Chrome"),
        ("msedge", "Edge"),
        ("firefox", "Firefox"),
        ("brave", "Brave"),
        ("opera", "Opera"),
        ("zunemusic", "Media Player"),
        ("zunevideo", "Films & TV"),
        ("vlc", "VLC"),
        ("itunes", "iTunes"),
        ("applemusic", "Apple Music"),
        ("youtube", "YouTube"),
        ("deezer", "Deezer"),
        ("tidal", "TIDAL"),
        ("foobar", "foobar2000"),
        ("musicbee", "MusicBee"),
        ("aimp", "AIMP"),
    ];
    for (k, v) in known {
        if lower.contains(k) {
            return v.to_string();
        }
    }
    let base = id.rsplit(['\\', '/']).next().unwrap_or(id);
    let base = base.split('!').next().unwrap_or(base);
    let base = base.trim_end_matches(".exe").trim_end_matches(".EXE");
    let base = base.split('_').next().unwrap_or(base);
    let base = base.rsplit('.').next().unwrap_or(base);
    let mut c = base.chars();
    match c.next() {
        Some(f) => f.to_uppercase().collect::<String>() + c.as_str(),
        None => String::new(),
    }
}
