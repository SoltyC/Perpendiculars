// Copyright 2026 The Perpendiculars Authors
// SPDX-License-Identifier: Apache-2.0

//! Facts about the Mac we run on, used to pick VM defaults.
//!
//! Features are never decided by chip name (see docs/ARCHITECTURE.md §8);
//! the chip name is only shown to people.

use serde::Serialize;

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct HostInfo {
    pub chip: String,
    pub performance_cores: u32,
    pub efficiency_cores: u32,
    pub total_cores: u32,
    pub memory_bytes: u64,
}

impl HostInfo {
    pub fn detect() -> Self {
        imp::detect()
    }
}

#[cfg(target_os = "macos")]
mod imp {
    use super::HostInfo;
    use std::ffi::CString;

    fn sysctl_u64(name: &str) -> Option<u64> {
        let cname = CString::new(name).ok()?;
        let mut buf = [0u8; 8];
        let mut len: libc::size_t = buf.len();
        // SAFETY: buf is valid for `len` bytes; sysctlbyname writes at most len.
        let rc = unsafe {
            libc::sysctlbyname(
                cname.as_ptr(),
                buf.as_mut_ptr().cast(),
                &mut len,
                std::ptr::null_mut(),
                0,
            )
        };
        match (rc, len) {
            (0, 4) => Some(u32::from_ne_bytes(buf[..4].try_into().ok()?) as u64),
            (0, 8) => Some(u64::from_ne_bytes(buf)),
            _ => None,
        }
    }

    fn sysctl_string(name: &str) -> Option<String> {
        let cname = CString::new(name).ok()?;
        let mut buf = vec![0u8; 256];
        let mut len: libc::size_t = buf.len();
        // SAFETY: as above.
        let rc = unsafe {
            libc::sysctlbyname(
                cname.as_ptr(),
                buf.as_mut_ptr().cast(),
                &mut len,
                std::ptr::null_mut(),
                0,
            )
        };
        if rc != 0 {
            return None;
        }
        buf.truncate(len);
        let s = String::from_utf8_lossy(&buf)
            .trim_end_matches('\0')
            .to_string();
        Some(s)
    }

    pub fn detect() -> HostInfo {
        let total = sysctl_u64("hw.ncpu").unwrap_or(4) as u32;
        let perf = sysctl_u64("hw.perflevel0.physicalcpu").unwrap_or(total as u64) as u32;
        let eff = sysctl_u64("hw.perflevel1.physicalcpu").unwrap_or(0) as u32;
        HostInfo {
            chip: sysctl_string("machdep.cpu.brand_string").unwrap_or_else(|| "Unknown".into()),
            performance_cores: perf,
            efficiency_cores: eff,
            total_cores: total,
            memory_bytes: sysctl_u64("hw.memsize").unwrap_or(8 << 30),
        }
    }
}

#[cfg(not(target_os = "macos"))]
mod imp {
    //! Non-Mac hosts are only used for development and tests.
    use super::HostInfo;

    pub fn detect() -> HostInfo {
        let total = std::thread::available_parallelism()
            .map(|n| n.get() as u32)
            .unwrap_or(4);
        let memory_bytes = std::fs::read_to_string("/proc/meminfo")
            .ok()
            .and_then(|m| {
                m.lines()
                    .find(|l| l.starts_with("MemTotal:"))
                    .and_then(|l| l.split_whitespace().nth(1))
                    .and_then(|kb| kb.parse::<u64>().ok())
            })
            .map(|kb| kb * 1024)
            .unwrap_or(8 << 30);
        HostInfo {
            chip: format!("{} (development host)", std::env::consts::ARCH),
            performance_cores: total,
            efficiency_cores: 0,
            total_cores: total,
            memory_bytes,
        }
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn detect_is_sane() {
        let h = super::HostInfo::detect();
        assert!(h.total_cores >= 1);
        assert!(h.memory_bytes > 0);
        assert!(h.performance_cores <= h.total_cores);
    }
}
