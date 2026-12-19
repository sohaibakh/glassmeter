//! One reading of the system, shared by every skin. The Windows side fills
//! it in, reading only what loaded skins ask for; the preview fills it with
//! made-up values.

use crate::util::DateTime;
use std::sync::Arc;

#[derive(Clone, Debug, Default)]
pub struct Disk {
    pub total: f64,
    pub free: f64,
}

#[derive(Clone, Debug, Default)]
pub struct Battery {
    pub percent: f64,
    pub plugged: bool,
    pub charging: bool,
    pub secs_left: Option<u64>,
}

#[derive(Clone, Debug, Default)]
pub struct Media {
    pub title: String,
    pub artist: String,
    pub player: String,
    pub playing: bool,
    pub position: f64,
    pub duration: f64,
    /// Square album art, premultiplied RGBA, side length `art_size`.
    pub art: Option<Arc<Vec<u8>>>,
    pub art_size: u32,
}

#[derive(Clone, Debug, Default)]
pub struct SysData {
    /// Whole-processor use, 0 to 100.
    pub cpu: f64,
    pub mem_total: f64,
    pub mem_used: f64,
    /// Committed memory (RAM + page file), as Task Manager's "Committed".
    pub commit_total: f64,
    pub commit_used: f64,
    pub swap_total: f64,
    pub swap_used: f64,
    /// Drive letter in upper case ("C:") and its sizes in bytes.
    pub disks: Vec<(String, Disk)>,
    /// Bytes per second over all physical network adapters.
    pub net_in: f64,
    pub net_out: f64,
    pub battery: Option<Battery>,
    pub uptime: u64,
    pub now: DateTime,
    /// Local time minus UTC, in minutes.
    pub utc_offset_min: i32,
    pub media: Option<Media>,
}

impl SysData {
    pub fn disk(&self, drive: &str) -> Option<&Disk> {
        let d = norm_drive(drive);
        self.disks.iter().find(|(n, _)| *n == d).map(|(_, x)| x)
    }
}

pub fn norm_drive(d: &str) -> String {
    let d = d.trim().trim_end_matches(['\\', '/']).to_ascii_uppercase();
    if d.len() == 1 {
        format!("{d}:")
    } else {
        d
    }
}

/// What the loaded skins need, so nothing else is read.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Needs {
    pub cpu: bool,
    pub mem: bool,
    pub net: bool,
    pub battery: bool,
    pub media: bool,
    pub disks: Vec<String>,
}

impl Needs {
    pub fn add(&mut self, o: &Needs) {
        self.cpu |= o.cpu;
        self.mem |= o.mem;
        self.net |= o.net;
        self.battery |= o.battery;
        self.media |= o.media;
        for d in &o.disks {
            if !self.disks.contains(d) {
                self.disks.push(d.clone());
            }
        }
    }
}
