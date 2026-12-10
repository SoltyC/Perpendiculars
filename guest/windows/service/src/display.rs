// Copyright 2026 The Perpendiculars Authors
// SPDX-License-Identifier: Apache-2.0

//! The screen's resolution, set to the Mac window's size.
//!
//! With a virtio-gpu display the engine asks QEMU for the window's size
//! (VNC `SetDesktopSize`); QEMU tells virtio-win's `viogpudo`, which offers
//! that size as a display mode. Windows does not switch to it by itself:
//! the agent does, on the virtio GPU (not on the first display, which can
//! be the Basic Display Adapter), and reports the mode back
//! (`DisplayChanged`).
//!
//! Requests can come faster than Windows changes modes (a window being
//! dragged): a worker thread applies only the latest.

use std::sync::{Arc, Condvar, Mutex};
use std::time::Duration;

/// virtio-gpu's PCI vendor and device ids, as Windows writes them in a
/// display device's id (`PCI\VEN_1AF4&DEV_1050&...`).
pub const VIRTIO_GPU_ID: &str = "VEN_1AF4&DEV_1050";

/// How long the driver may take to offer a new size as a mode after QEMU
/// told it.
pub const MODE_WAIT: Duration = Duration::from_secs(5);

/// The display device is the virtio GPU.
pub fn is_virtio_gpu(device_id: &str) -> bool {
    device_id.to_ascii_uppercase().contains(VIRTIO_GPU_ID)
}

/// The mode to use for `want` among `modes`: that size if offered,
/// otherwise the biggest one that fits inside it (by area), otherwise none.
pub fn choose_mode(modes: &[(u32, u32)], want: (u32, u32)) -> Option<(u32, u32)> {
    if modes.contains(&want) {
        return Some(want);
    }
    modes
        .iter()
        .copied()
        .filter(|&(w, h)| w <= want.0 && h <= want.1)
        .max_by_key(|&(w, h)| (u64::from(w) * u64::from(h), w))
}

/// The request waiting for the worker, and the worker's wake-up.
type Pending = Arc<(Mutex<Option<(u32, u32)>>, Condvar)>;

/// Applies resolutions on a worker thread, the latest request only.
pub struct Resolution {
    shared: Pending,
}

impl Resolution {
    /// `apply` sets a resolution and returns the one in effect;
    /// `report` passes that on to the Mac.
    pub fn start<A, R>(apply: A, report: R) -> Self
    where
        A: Fn(u32, u32) -> Result<(u32, u32), String> + Send + 'static,
        R: Fn(u32, u32) + Send + 'static,
    {
        let shared: Pending = Arc::new((Mutex::new(None), Condvar::new()));
        let worker = Arc::clone(&shared);
        std::thread::Builder::new()
            .name("resolution".into())
            .spawn(move || {
                let (pending, wake) = &*worker;
                loop {
                    let (width, height) = {
                        let mut p = pending.lock().unwrap_or_else(|e| e.into_inner());
                        loop {
                            if let Some(size) = p.take() {
                                break size;
                            }
                            p = wake.wait(p).unwrap_or_else(|e| e.into_inner());
                        }
                    };
                    match apply(width, height) {
                        Ok((w, h)) => {
                            crate::log::info(&format!(
                                "screen: {w}×{h} (the Mac window is {width}×{height})"
                            ));
                            report(w, h);
                        }
                        Err(e) => crate::log::info(&format!(
                            "screen: could not change to {width}×{height}: {e}"
                        )),
                    }
                }
            })
            .expect("starting the resolution thread");
        Self { shared }
    }

    /// Asks for `width` × `height`, replacing a request not yet applied.
    pub fn request(&self, width: u32, height: u32) {
        let (pending, wake) = &*self.shared;
        *pending.lock().unwrap_or_else(|e| e.into_inner()) = Some((width, height));
        wake.notify_one();
    }
}

#[cfg(windows)]
pub use win::apply;

#[cfg(windows)]
mod win {
    use std::ptr::{null, null_mut};
    use std::time::Instant;

    use windows_sys::Win32::Graphics::Gdi::{
        CDS_UPDATEREGISTRY, ChangeDisplaySettingsExW, DEVMODEW, DISP_CHANGE_SUCCESSFUL,
        DISPLAY_DEVICEW, DM_PELSHEIGHT, DM_PELSWIDTH, ENUM_CURRENT_SETTINGS, EnumDisplayDevicesW,
        EnumDisplaySettingsW,
    };

    use super::{MODE_WAIT, choose_mode, is_virtio_gpu};

    fn text(buf: &[u16]) -> String {
        let end = buf.iter().position(|&c| c == 0).unwrap_or(buf.len());
        String::from_utf16_lossy(&buf[..end])
    }

    /// The virtio GPU's display (`\\.\DISPLAYn`), NUL-terminated.
    fn virtio_display() -> Option<Vec<u16>> {
        for i in 0.. {
            let mut dd: DISPLAY_DEVICEW = unsafe { std::mem::zeroed() };
            dd.cb = std::mem::size_of::<DISPLAY_DEVICEW>() as u32;
            if unsafe { EnumDisplayDevicesW(null(), i, &mut dd, 0) } == 0 {
                return None;
            }
            if is_virtio_gpu(&text(&dd.DeviceID)) {
                let end = dd
                    .DeviceName
                    .iter()
                    .position(|&c| c == 0)
                    .unwrap_or(dd.DeviceName.len());
                let mut name = dd.DeviceName[..end].to_vec();
                name.push(0);
                return Some(name);
            }
        }
        None
    }

    fn devmode() -> DEVMODEW {
        let mut dm: DEVMODEW = unsafe { std::mem::zeroed() };
        dm.dmSize = std::mem::size_of::<DEVMODEW>() as u16;
        dm
    }

    fn modes(device: &[u16]) -> Vec<(u32, u32)> {
        let mut out = Vec::new();
        for i in 0.. {
            let mut dm = devmode();
            if unsafe { EnumDisplaySettingsW(device.as_ptr(), i, &mut dm) } == 0 {
                break;
            }
            let size = (dm.dmPelsWidth, dm.dmPelsHeight);
            if !out.contains(&size) {
                out.push(size);
            }
        }
        out
    }

    fn current(device: &[u16]) -> Option<DEVMODEW> {
        let mut dm = devmode();
        (unsafe { EnumDisplaySettingsW(device.as_ptr(), ENUM_CURRENT_SETTINGS, &mut dm) } != 0)
            .then_some(dm)
    }

    /// Sets the virtio GPU's display to `width` × `height`, or the closest
    /// mode inside it once the driver has had [`MODE_WAIT`] to offer that
    /// size. Returns the mode in effect.
    pub fn apply(width: u32, height: u32) -> Result<(u32, u32), String> {
        let device = virtio_display().ok_or(
            "no virtio GPU display (is virtio-win's viogpudo driver installed?)".to_string(),
        )?;
        let want = (width, height);
        let deadline = Instant::now() + MODE_WAIT;
        let mode = loop {
            let offered = modes(&device);
            match choose_mode(&offered, want) {
                Some(m) if m == want => break m,
                best if Instant::now() >= deadline => {
                    break best
                        .ok_or(format!("the driver offers no mode up to {width}×{height}"))?;
                }
                _ => std::thread::sleep(std::time::Duration::from_millis(250)),
            }
        };
        let mut dm = current(&device).ok_or("cannot read the current mode")?;
        if (dm.dmPelsWidth, dm.dmPelsHeight) == mode {
            return Ok(mode);
        }
        dm.dmPelsWidth = mode.0;
        dm.dmPelsHeight = mode.1;
        dm.dmFields = DM_PELSWIDTH | DM_PELSHEIGHT;
        let rc = unsafe {
            ChangeDisplaySettingsExW(device.as_ptr(), &dm, null_mut(), CDS_UPDATEREGISTRY, null())
        };
        if rc != DISP_CHANGE_SUCCESSFUL {
            return Err(format!("ChangeDisplaySettingsEx returned {rc}"));
        }
        Ok(mode)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::mpsc;

    #[test]
    fn recognises_the_virtio_gpu() {
        assert!(is_virtio_gpu(
            r"PCI\VEN_1AF4&DEV_1050&SUBSYS_11001AF4&REV_01"
        ));
        assert!(is_virtio_gpu(r"pci\ven_1af4&dev_1050"));
        assert!(!is_virtio_gpu(r"ROOT\BasicDisplay"));
        assert!(!is_virtio_gpu(r"PCI\VEN_1AF4&DEV_1041")); // virtio-net
    }

    #[test]
    fn picks_the_size_or_the_biggest_that_fits() {
        let modes = [(800, 600), (1024, 768), (1280, 800), (1920, 1080)];
        assert_eq!(choose_mode(&modes, (1280, 800)), Some((1280, 800)));
        assert_eq!(choose_mode(&modes, (1512, 944)), Some((1280, 800)));
        assert_eq!(choose_mode(&modes, (1100, 1000)), Some((1024, 768)));
        assert_eq!(choose_mode(&modes, (640, 480)), None);
        assert_eq!(choose_mode(&[], (1280, 800)), None);
    }

    #[test]
    fn applies_the_latest_request_only() {
        let (applied_tx, applied) = mpsc::channel();
        let (reported_tx, reported) = mpsc::channel();
        let gate = Arc::new(Mutex::new(()));
        let held = gate.lock().unwrap();
        let worker_gate = Arc::clone(&gate);
        let r = Resolution::start(
            move |w, h| {
                applied_tx.send((w, h)).unwrap();
                drop(worker_gate.lock().unwrap());
                if w > 4000 {
                    Err("too big".into())
                } else {
                    Ok((w, h))
                }
            },
            move |w, h| reported_tx.send((w, h)).unwrap(),
        );
        r.request(1000, 700);
        // The worker is busy with the first: the next two collapse.
        let wait = Duration::from_secs(5);
        assert_eq!(applied.recv_timeout(wait), Ok((1000, 700)));
        r.request(1100, 700);
        r.request(1200, 800);
        drop(held);
        assert_eq!(reported.recv_timeout(wait), Ok((1000, 700)));
        assert_eq!(applied.recv_timeout(wait), Ok((1200, 800)));
        assert_eq!(reported.recv_timeout(wait), Ok((1200, 800)));
        // A failure is logged, not reported.
        r.request(5000, 800);
        assert_eq!(applied.recv_timeout(wait), Ok((5000, 800)));
        assert!(reported.recv_timeout(Duration::from_millis(200)).is_err());
    }
}
