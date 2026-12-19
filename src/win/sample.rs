//! Reads the system for the loaded skins: processor, memory, drives,
//! network, battery, uptime and the time. Only what skins ask for is read,
//! and each read is a few cheap system calls.

use glassmeter::sysdata::{Battery, Disk, Needs, SysData};
use std::time::Instant;
use windows::core::HSTRING;
use windows::Win32::Foundation::{FILETIME, SYSTEMTIME};
use windows::Win32::NetworkManagement::IpHelper::{FreeMibTable, GetIfTable2, MIB_IF_TABLE2};
use windows::Win32::NetworkManagement::Ndis::IF_OPER_STATUS;
use windows::Win32::Storage::FileSystem::GetDiskFreeSpaceExW;
use windows::Win32::System::Power::{GetSystemPowerStatus, SYSTEM_POWER_STATUS};
use windows::Win32::System::SystemInformation::{GetLocalTime, GetSystemTime, GetTickCount64, GlobalMemoryStatusEx, MEMORYSTATUSEX};
use windows::Win32::System::Threading::GetSystemTimes;
use windows::Win32::System::Time::SystemTimeToFileTime;

#[derive(Default)]
pub struct Sampler {
    pub data: SysData,
    cpu_last: Option<(u64, u64)>,
    net_last: Option<(u64, u64, Instant)>,
    disk_at: Option<Instant>,
    last: Option<Instant>,
}

fn ft(f: FILETIME) -> u64 {
    ((f.dwHighDateTime as u64) << 32) | f.dwLowDateTime as u64
}

fn st_secs(st: &SYSTEMTIME) -> i64 {
    let mut f = FILETIME::default();
    unsafe {
        let _ = SystemTimeToFileTime(st, &mut f);
    }
    (ft(f) / 10_000_000) as i64
}

impl Sampler {
    /// Reads again unless the last read was moments ago (several skins
    /// updating at once share one read).
    pub fn refresh(&mut self, needs: &Needs) {
        if let Some(t) = self.last {
            if t.elapsed().as_millis() < 200 {
                return;
            }
        }
        self.last = Some(Instant::now());
        let d = &mut self.data;
        unsafe {
            let local = GetLocalTime();
            d.now = super::sys::now();
            let utc = GetSystemTime();
            d.utc_offset_min = ((st_secs(&local) - st_secs(&utc)) as f64 / 60.0).round() as i32;
            d.uptime = GetTickCount64() / 1000;

            if needs.cpu {
                let (mut idle, mut kernel, mut user) = (FILETIME::default(), FILETIME::default(), FILETIME::default());
                if GetSystemTimes(Some(&mut idle), Some(&mut kernel), Some(&mut user)).is_ok() {
                    let now = (ft(kernel) + ft(user), ft(idle));
                    if let Some((t0, i0)) = self.cpu_last {
                        let dt = now.0.saturating_sub(t0);
                        let di = now.1.saturating_sub(i0);
                        if dt > 0 {
                            d.cpu = ((1.0 - di as f64 / dt as f64) * 100.0).clamp(0.0, 100.0);
                        }
                    }
                    self.cpu_last = Some(now);
                }
            }
            if needs.mem {
                let mut m = MEMORYSTATUSEX { dwLength: std::mem::size_of::<MEMORYSTATUSEX>() as u32, ..Default::default() };
                if GlobalMemoryStatusEx(&mut m).is_ok() {
                    d.mem_total = m.ullTotalPhys as f64;
                    d.mem_used = (m.ullTotalPhys - m.ullAvailPhys) as f64;
                    d.commit_total = m.ullTotalPageFile as f64;
                    d.commit_used = (m.ullTotalPageFile - m.ullAvailPageFile) as f64;
                    d.swap_total = (d.commit_total - d.mem_total).max(0.0);
                    d.swap_used = (d.commit_used - d.mem_used).clamp(0.0, d.swap_total);
                }
            }
            // Drive sizes change slowly: read at most every 5 seconds.
            if !needs.disks.is_empty() && self.disk_at.map(|t| t.elapsed().as_secs() >= 5).unwrap_or(true) {
                self.disk_at = Some(Instant::now());
                d.disks.clear();
                for drive in &needs.disks {
                    let (mut free, mut total) = (0u64, 0u64);
                    let root = format!("{drive}\\");
                    if GetDiskFreeSpaceExW(&HSTRING::from(root), Some(&mut free), Some(&mut total), None).is_ok() {
                        d.disks.push((drive.clone(), Disk { total: total as f64, free: free as f64 }));
                    }
                }
            }
            if needs.net {
                let mut table: *mut MIB_IF_TABLE2 = std::ptr::null_mut();
                if GetIfTable2(&mut table).is_ok() && !table.is_null() {
                    let n = (*table).NumEntries as usize;
                    let rows = std::slice::from_raw_parts((*table).Table.as_ptr(), n);
                    let (mut rx, mut tx) = (0u64, 0u64);
                    for r in rows {
                        let flags = r.InterfaceAndOperStatusFlags._bitfield;
                        let hardware = flags & 1 != 0;
                        let filter = flags & 2 != 0;
                        if hardware && !filter && r.OperStatus == IF_OPER_STATUS(1) && r.Type != 24 {
                            rx += r.InOctets;
                            tx += r.OutOctets;
                        }
                    }
                    FreeMibTable(table as *const _);
                    let now = Instant::now();
                    if let Some((r0, t0, at)) = self.net_last {
                        let secs = now.duration_since(at).as_secs_f64().max(0.05);
                        d.net_in = rx.saturating_sub(r0) as f64 / secs;
                        d.net_out = tx.saturating_sub(t0) as f64 / secs;
                    }
                    self.net_last = Some((rx, tx, now));
                }
            }
            if needs.battery {
                let mut p = SYSTEM_POWER_STATUS::default();
                d.battery = if GetSystemPowerStatus(&mut p).is_ok() && p.BatteryFlag != 255 && p.BatteryFlag & 128 == 0 && p.BatteryLifePercent <= 100 {
                    Some(Battery {
                        percent: p.BatteryLifePercent as f64,
                        plugged: p.ACLineStatus == 1,
                        charging: p.BatteryFlag & 8 != 0,
                        secs_left: if p.BatteryLifeTime == u32::MAX { None } else { Some(p.BatteryLifeTime as u64) },
                    })
                } else {
                    None
                };
            }
        }
    }

    /// Forget rates after a pause, so the first reading isn't a spike.
    pub fn restart(&mut self) {
        self.cpu_last = None;
        self.net_last = None;
        self.last = None;
    }
}
