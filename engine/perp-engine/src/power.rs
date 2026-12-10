// Copyright 2026 The Perpendiculars Authors
// SPDX-License-Identifier: Apache-2.0

//! The VM's power profile ([`PowerProfile`]) at work.
//!
//! - `battery`: while the Mac runs on battery, QEMU goes into macOS's
//!   background band (`PRIO_DARWIN_BG`): its threads run on the efficiency
//!   cores and its disk access is throttled. Back on the power adapter it
//!   runs normally again.
//! - `performance`: `caffeinate -i -w <engine>` keeps the Mac from going to
//!   sleep by itself until the engine exits.
//!
//! `PERP_POWER_SOURCE=battery|ac` stands in for the Mac's reading (tests,
//! and Linux, which has none).

use std::process::{Child, Command};
use std::time::Duration;

use perp_vm::config::PowerProfile;

/// How often the engine looks at the power source.
pub const CHECK_INTERVAL: Duration = Duration::from_secs(30);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Source {
    /// A power adapter (or a UPS).
    Ac,
    Battery,
}

/// Where the Mac's power comes from, if known.
pub fn source() -> Option<Source> {
    if let Ok(v) = std::env::var("PERP_POWER_SOURCE") {
        return match v.as_str() {
            "battery" => Some(Source::Battery),
            "ac" => Some(Source::Ac),
            _ => None,
        };
    }
    if !cfg!(target_os = "macos") {
        return None;
    }
    let out = Command::new("/usr/bin/pmset")
        .args(["-g", "ps"])
        .output()
        .ok()?;
    parse_pmset(&String::from_utf8_lossy(&out.stdout))
}

/// `pmset -g ps`: "Now drawing from 'Battery Power'" or "'AC Power'".
fn parse_pmset(text: &str) -> Option<Source> {
    let line = text.lines().find(|l| l.contains("drawing from"))?;
    if line.contains("'Battery Power'") {
        Some(Source::Battery)
    } else if line.contains("'AC Power'") || line.contains("'UPS Power'") {
        Some(Source::Ac)
    } else {
        None
    }
}

/// Whether QEMU belongs in the background band now.
pub fn wants_background(profile: PowerProfile, source: Option<Source>) -> bool {
    profile == PowerProfile::Battery && source == Some(Source::Battery)
}

/// Moves process `pid` into the background band, or out of it.
pub fn set_background(pid: u32, on: bool) -> std::io::Result<()> {
    #[cfg(target_vendor = "apple")]
    let (which, value) = (
        libc::PRIO_DARWIN_PROCESS,
        if on { libc::PRIO_DARWIN_BG } else { 0 },
    );
    // Elsewhere (tests): a lower scheduling priority.
    #[cfg(not(target_vendor = "apple"))]
    let (which, value) = (libc::PRIO_PROCESS, if on { 10 } else { 0 });
    // SAFETY: setpriority takes plain integers and touches no memory.
    let rc = unsafe { libc::setpriority(which as _, pid as libc::id_t, value) };
    if rc == 0 {
        Ok(())
    } else {
        Err(std::io::Error::last_os_error())
    }
}

/// For `performance`: keeps the Mac awake until this process exits. `None`
/// where there is no `caffeinate` (not a Mac).
pub fn keep_awake() -> Option<std::io::Result<Child>> {
    let caffeinate = std::path::Path::new("/usr/bin/caffeinate");
    caffeinate.exists().then(|| {
        Command::new(caffeinate)
            .args(["-i", "-w", &std::process::id().to_string()])
            .spawn()
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_pmset() {
        let battery = "Now drawing from 'Battery Power'\n -InternalBattery-0 (id=1234)\t87%; discharging; 5:12 remaining present: true\n";
        assert_eq!(parse_pmset(battery), Some(Source::Battery));
        let ac = "Now drawing from 'AC Power'\n -InternalBattery-0 (id=1234)\t100%; charged; 0:00 remaining present: true\n";
        assert_eq!(parse_pmset(ac), Some(Source::Ac));
        // A desktop Mac.
        assert_eq!(
            parse_pmset("Now drawing from 'AC Power'\n"),
            Some(Source::Ac)
        );
        assert_eq!(parse_pmset(""), None);
    }

    #[test]
    fn only_the_battery_profile_on_battery_slows_down() {
        use PowerProfile::*;
        assert!(wants_background(Battery, Some(Source::Battery)));
        assert!(!wants_background(Battery, Some(Source::Ac)));
        assert!(!wants_background(Battery, None));
        assert!(!wants_background(Balanced, Some(Source::Battery)));
        assert!(!wants_background(Performance, Some(Source::Battery)));
    }

    #[test]
    fn moves_a_process_to_the_background_and_back() {
        let mut child = Command::new("sleep").arg("5").spawn().unwrap();
        set_background(child.id(), true).unwrap();
        // Raising a priority back may need privileges outside a Mac.
        let back = set_background(child.id(), false);
        if cfg!(target_vendor = "apple") {
            back.unwrap();
        }
        child.kill().unwrap();
        let _ = child.wait();
    }
}
