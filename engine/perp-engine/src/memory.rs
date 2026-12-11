// Copyright 2026 The Perpendiculars Authors
// SPDX-License-Identifier: Apache-2.0

//! Giving memory back to macOS when it runs short.
//!
//! The VM's RAM is ordinary memory of the QEMU process, so a Mac that runs
//! short swaps it out like any other (the first M4 night filled the disk
//! with swap). Windows knows better what it can spare: when macOS reports
//! memory pressure, the engine asks Windows' balloon driver (virtio-win's
//! Balloon, installed at setup) to hand back a quarter of the VM's memory
//! at a time, down to a floor Windows still runs well in; once the Mac has
//! been calm for a minute it gives it back, a step at a time. Separately,
//! QEMU's balloon has free page reporting on, so Windows tells QEMU about
//! pages it freed by itself where the driver supports it.
//!
//! Not yet known: whether macOS takes the pages back. QEMU 11.1 frees
//! them with `madvise(MADV_DONTNEED)`, which on macOS only marks them
//! inactive and leaves QEMU's footprint as it was (Go's runtime uses
//! `MADV_FREE_REUSABLE` on macOS for that reason). Measure it on a Mac
//! (CHECKLIST row "Memory given back under pressure") before patching
//! QEMU: see docs/HANDOFF.md.
//!
//! `PERP_BALLOON=0` turns this off; `PERP_MEMORY_PRESSURE=normal|warning|
//! critical` stands in for the Mac's reading (tests).

use std::time::{Duration, Instant};

const MIB: u64 = 1 << 20;
const GIB: u64 = 1 << 30;

/// How often the engine reads the Mac's memory pressure.
pub const CHECK_INTERVAL: Duration = Duration::from_secs(5);
/// At most one step down per this long under a warning (the driver needs
/// time to get there, and macOS time to notice).
const STEP_INTERVAL: Duration = Duration::from_secs(30);
/// How long the Mac must be calm before Windows gets memory back.
const CALM_FOR: Duration = Duration::from_secs(60);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Pressure {
    Normal,
    Warning,
    Critical,
}

impl Pressure {
    fn parse(s: &str) -> Option<Self> {
        match s.trim().to_ascii_lowercase().as_str() {
            "normal" => Some(Self::Normal),
            "warning" | "warn" => Some(Self::Warning),
            "critical" => Some(Self::Critical),
            _ => None,
        }
    }
}

/// Whether the engine manages the balloon (`PERP_BALLOON=0` says no).
pub fn enabled() -> bool {
    std::env::var("PERP_BALLOON").map_or(true, |v| v != "0")
}

/// The Mac's memory pressure, as Activity Monitor shows it.
pub fn host_pressure() -> Option<Pressure> {
    if let Ok(s) = std::env::var("PERP_MEMORY_PRESSURE") {
        return Pressure::parse(&s);
    }
    os_pressure()
}

#[cfg(target_os = "macos")]
fn os_pressure() -> Option<Pressure> {
    // kern.memorystatus_vm_pressure_level: 1 normal, 2 warning, 4 critical
    // (the levels of DISPATCH_SOURCE_TYPE_MEMORYPRESSURE).
    let name = c"kern.memorystatus_vm_pressure_level";
    let mut level: libc::c_int = 0;
    let mut len = std::mem::size_of::<libc::c_int>();
    // SAFETY: a valid name, and an int-sized buffer with its length.
    let r = unsafe {
        libc::sysctlbyname(
            name.as_ptr(),
            (&mut level as *mut libc::c_int).cast(),
            &mut len,
            std::ptr::null_mut(),
            0,
        )
    };
    if r != 0 {
        return None;
    }
    Some(match level {
        4 => Pressure::Critical,
        2 => Pressure::Warning,
        _ => Pressure::Normal,
    })
}

#[cfg(not(target_os = "macos"))]
fn os_pressure() -> Option<Pressure> {
    let meminfo = std::fs::read_to_string("/proc/meminfo").ok()?;
    pressure_from_meminfo(&meminfo)
}

/// Linux (development): from the share of memory still available.
#[cfg_attr(target_os = "macos", allow(dead_code))]
fn pressure_from_meminfo(meminfo: &str) -> Option<Pressure> {
    let field = |name: &str| {
        meminfo
            .lines()
            .find_map(|l| l.strip_prefix(name)?.strip_prefix(':'))
            .and_then(|v| v.split_whitespace().next()?.parse::<u64>().ok())
    };
    let total = field("MemTotal")?;
    let available = field("MemAvailable")?;
    if total == 0 {
        return None;
    }
    Some(if available * 20 < total {
        Pressure::Critical
    } else if available * 10 < total {
        Pressure::Warning
    } else {
        Pressure::Normal
    })
}

/// What Windows is asked to keep.
#[derive(Debug)]
pub struct Balloon {
    ram: u64,
    floor: u64,
    step: u64,
    target: u64,
    last_change: Option<Instant>,
    calm_since: Option<Instant>,
}

impl Balloon {
    /// For a VM with `ram` bytes of memory.
    pub fn new(ram: u64) -> Self {
        // Half of it, but no less than 3 GiB (Windows 11 pages heavily
        // below that), and never more than it has.
        let floor = (ram / 2).max(3 * GIB).min(ram);
        let step = (ram / 4 / MIB * MIB).max(MIB);
        Self {
            ram,
            floor,
            step,
            target: ram,
            last_change: None,
            calm_since: None,
        }
    }

    /// The memory Windows is asked to keep.
    #[cfg(test)]
    pub fn target(&self) -> u64 {
        self.target
    }

    /// The least Windows is ever asked to keep.
    #[cfg(test)]
    pub fn floor(&self) -> u64 {
        self.floor
    }

    /// The new amount to ask Windows to keep, if it changes.
    pub fn update(&mut self, pressure: Pressure, now: Instant) -> Option<u64> {
        let stepped = |at: Option<Instant>| at.is_none_or(|t| now - t >= STEP_INTERVAL);
        let next = match pressure {
            Pressure::Critical => {
                self.calm_since = None;
                self.floor
            }
            Pressure::Warning => {
                self.calm_since = None;
                if !stepped(self.last_change) {
                    return None;
                }
                self.target.saturating_sub(self.step).max(self.floor)
            }
            Pressure::Normal => {
                if self.target >= self.ram {
                    self.calm_since = None;
                    return None;
                }
                let calm = *self.calm_since.get_or_insert(now);
                if now - calm < CALM_FOR || !stepped(self.last_change) {
                    return None;
                }
                (self.target + self.step).min(self.ram)
            }
        };
        if next == self.target {
            return None;
        }
        self.target = next;
        self.last_change = Some(now);
        Some(next)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn gives_back_under_pressure_and_takes_back_when_calm() {
        let t0 = Instant::now();
        let at = |s: u64| t0 + Duration::from_secs(s);
        let mut b = Balloon::new(8 * GIB);
        assert_eq!(b.floor(), 4 * GIB);

        // Calm Mac, full VM: nothing to do.
        assert_eq!(b.update(Pressure::Normal, at(0)), None);
        // A warning: a quarter at a time, not faster than every 30 s.
        assert_eq!(b.update(Pressure::Warning, at(5)), Some(6 * GIB));
        assert_eq!(b.update(Pressure::Warning, at(10)), None);
        assert_eq!(b.update(Pressure::Warning, at(35)), Some(4 * GIB));
        // ...never below the floor.
        assert_eq!(b.update(Pressure::Warning, at(70)), None);
        assert_eq!(b.target(), 4 * GIB);

        // Calm again: a minute first, then a step every 30 s.
        assert_eq!(b.update(Pressure::Normal, at(75)), None);
        assert_eq!(b.update(Pressure::Normal, at(130)), None);
        assert_eq!(b.update(Pressure::Normal, at(135)), Some(6 * GIB));
        assert_eq!(b.update(Pressure::Normal, at(150)), None);
        // A warning in between starts the calm minute again.
        assert_eq!(b.update(Pressure::Warning, at(170)), Some(4 * GIB));
        assert_eq!(b.update(Pressure::Normal, at(200)), None);
        assert_eq!(b.update(Pressure::Normal, at(259)), None);
        assert_eq!(b.update(Pressure::Normal, at(260)), Some(6 * GIB));
        assert_eq!(b.update(Pressure::Normal, at(290)), Some(8 * GIB));
        assert_eq!(b.update(Pressure::Normal, at(400)), None);
    }

    #[test]
    fn critical_goes_straight_to_the_floor() {
        let t0 = Instant::now();
        let mut b = Balloon::new(16 * GIB);
        assert_eq!(b.update(Pressure::Critical, t0), Some(8 * GIB));
        assert_eq!(b.update(Pressure::Critical, t0), None);
    }

    #[test]
    fn small_vms_keep_enough_for_windows() {
        let t0 = Instant::now();
        // 4 GiB: the floor is 3 GiB, one step of 1 GiB.
        let mut b = Balloon::new(4 * GIB);
        assert_eq!(b.floor(), 3 * GIB);
        assert_eq!(b.update(Pressure::Critical, t0), Some(3 * GIB));
        // 3 GiB or less: nothing to give.
        let mut tiny = Balloon::new(3 * GIB);
        assert_eq!(tiny.update(Pressure::Critical, t0), None);
        let mut tinier = Balloon::new(2 * GIB);
        assert_eq!(tinier.floor(), 2 * GIB);
        assert_eq!(tinier.update(Pressure::Warning, t0), None);
    }

    #[test]
    fn reads_linux_meminfo() {
        let info = |avail: u64| {
            format!("MemTotal:       16000000 kB\nMemFree: 1 kB\nMemAvailable:   {avail} kB\n")
        };
        assert_eq!(
            pressure_from_meminfo(&info(8_000_000)),
            Some(Pressure::Normal)
        );
        assert_eq!(
            pressure_from_meminfo(&info(1_200_000)),
            Some(Pressure::Warning)
        );
        assert_eq!(
            pressure_from_meminfo(&info(700_000)),
            Some(Pressure::Critical)
        );
        assert_eq!(pressure_from_meminfo("nonsense"), None);
        assert_eq!(Pressure::parse(" Warning\n"), Some(Pressure::Warning));
        assert_eq!(Pressure::parse("high"), None);
    }
}
