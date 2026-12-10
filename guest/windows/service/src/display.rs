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
//! On a Retina Mac the window's size comes in pixels with a scaling
//! (200%): the agent sets Windows' scaling for that display too, as
//! Settings > Display > Scale does, so text is as big as on the Mac and
//! sharp.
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

/// Windows' scaling steps, in percent (Settings > Display > Scale).
pub const SCALE_STEPS: [u32; 12] = [100, 125, 150, 175, 200, 225, 250, 300, 350, 400, 450, 500];

/// The step for `want` percent: the biggest not above it (so Windows is
/// never bigger than asked), 100% at least.
pub fn scale_step(want: u32) -> usize {
    SCALE_STEPS.iter().rposition(|&s| s <= want).unwrap_or(0)
}

/// Windows sets scaling relative to the step it recommends for a display:
/// `min_rel` is 100%'s place (0 or less) and `max_rel` the biggest it
/// allows at the current resolution. Returns the relative value for `want`
/// percent, within those, and the percent it means.
pub fn relative_scale(want: u32, min_rel: i32, max_rel: i32) -> (i32, u32) {
    let recommended = -min_rel;
    let rel = (scale_step(want) as i32 - recommended).clamp(min_rel, max_rel.max(min_rel));
    (rel, scale_of(rel, min_rel))
}

/// The percent a relative scaling value means.
pub fn scale_of(rel: i32, min_rel: i32) -> u32 {
    let i = (rel - min_rel).clamp(0, SCALE_STEPS.len() as i32 - 1);
    SCALE_STEPS[i as usize]
}

/// A display request: width, height (pixels) and scaling (percent).
pub type DisplayRequest = (u32, u32, u32);

/// The request waiting for the worker, and the worker's wake-up.
type Pending = Arc<(Mutex<Option<DisplayRequest>>, Condvar)>;

/// Applies resolutions on a worker thread, the latest request only.
pub struct Resolution {
    shared: Pending,
}

impl Resolution {
    /// `apply` sets a resolution and scaling and returns the ones in
    /// effect; `report` passes those on to the Mac.
    pub fn start<A, R>(apply: A, report: R) -> Self
    where
        A: Fn(u32, u32, u32) -> Result<DisplayRequest, String> + Send + 'static,
        R: Fn(u32, u32, u32) + Send + 'static,
    {
        let shared: Pending = Arc::new((Mutex::new(None), Condvar::new()));
        let worker = Arc::clone(&shared);
        std::thread::Builder::new()
            .name("resolution".into())
            .spawn(move || {
                let (pending, wake) = &*worker;
                loop {
                    let (width, height, scale) = {
                        let mut p = pending.lock().unwrap_or_else(|e| e.into_inner());
                        loop {
                            if let Some(size) = p.take() {
                                break size;
                            }
                            p = wake.wait(p).unwrap_or_else(|e| e.into_inner());
                        }
                    };
                    match apply(width, height, scale) {
                        Ok((w, h, s)) => {
                            crate::log::info(&format!(
                                "screen: {w}×{h} at {s}% (the Mac window is {width}×{height} at {scale}%)"
                            ));
                            report(w, h, s);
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

    /// Asks for `width` × `height` at `scale` percent, replacing a request
    /// not yet applied.
    pub fn request(&self, width: u32, height: u32, scale: u32) {
        let (pending, wake) = &*self.shared;
        *pending.lock().unwrap_or_else(|e| e.into_inner()) = Some((width, height, scale));
        wake.notify_one();
    }
}

#[cfg(windows)]
pub use win::apply;

#[cfg(windows)]
mod win {
    use std::ptr::{null, null_mut};
    use std::time::Instant;

    use windows_sys::Win32::Devices::Display::{
        DISPLAYCONFIG_DEVICE_INFO_GET_SOURCE_NAME, DISPLAYCONFIG_DEVICE_INFO_HEADER,
        DISPLAYCONFIG_MODE_INFO, DISPLAYCONFIG_PATH_INFO, DISPLAYCONFIG_SOURCE_DEVICE_NAME,
        DisplayConfigGetDeviceInfo, DisplayConfigSetDeviceInfo, GetDisplayConfigBufferSizes,
        QDC_ONLY_ACTIVE_PATHS, QueryDisplayConfig,
    };
    use windows_sys::Win32::Foundation::{ERROR_INSUFFICIENT_BUFFER, ERROR_SUCCESS, LUID};
    use windows_sys::Win32::Graphics::Gdi::{
        CDS_UPDATEREGISTRY, ChangeDisplaySettingsExW, DEVMODEW, DISP_CHANGE_SUCCESSFUL,
        DISPLAY_DEVICEW, DM_PELSHEIGHT, DM_PELSWIDTH, ENUM_CURRENT_SETTINGS, EnumDisplayDevicesW,
        EnumDisplaySettingsW,
    };

    use super::{DisplayRequest, MODE_WAIT, choose_mode, is_virtio_gpu, relative_scale, scale_of};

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
    /// size, then Windows' scaling to `scale` percent (as close as Windows
    /// allows at that size). Returns what is in effect.
    pub fn apply(width: u32, height: u32, scale: u32) -> Result<DisplayRequest, String> {
        let device = virtio_display().ok_or(
            "no virtio GPU display (is virtio-win's viogpudo driver installed?)".to_string(),
        )?;
        let (w, h) = set_mode(&device, width, height)?;
        // After the mode: the biggest scaling Windows allows depends on it.
        let s = match set_scale(&device, scale) {
            Ok(s) => s,
            Err(e) => {
                crate::log::info(&format!("screen: could not set scaling to {scale}%: {e}"));
                get_scale(&device)
                    .map(|g| scale_of(g.cur_rel, g.min_rel))
                    .unwrap_or(100)
            }
        };
        Ok((w, h, s))
    }

    /// `DisplayConfigGetDeviceInfo`'s undocumented DPI requests, as
    /// Settings uses them: scaling relative to the recommended step.
    const GET_DPI_SCALE: i32 = -3;
    const SET_DPI_SCALE: i32 = -4;

    #[repr(C)]
    struct DpiScaleGet {
        header: DISPLAYCONFIG_DEVICE_INFO_HEADER,
        min_rel: i32,
        cur_rel: i32,
        max_rel: i32,
    }

    #[repr(C)]
    struct DpiScaleSet {
        header: DISPLAYCONFIG_DEVICE_INFO_HEADER,
        rel: i32,
    }

    fn header<T>(kind: i32, adapter: LUID, id: u32) -> DISPLAYCONFIG_DEVICE_INFO_HEADER {
        DISPLAYCONFIG_DEVICE_INFO_HEADER {
            r#type: kind,
            size: std::mem::size_of::<T>() as u32,
            adapterId: adapter,
            id,
        }
    }

    /// The display source (adapter and id) whose GDI name is `device`.
    fn source_of(device: &[u16]) -> Option<(LUID, u32)> {
        let want = text(device);
        let mut paths: Vec<DISPLAYCONFIG_PATH_INFO> = Vec::new();
        // The configuration can change between the two calls: try again.
        for _ in 0..3 {
            let (mut np, mut nm) = (0u32, 0u32);
            if unsafe { GetDisplayConfigBufferSizes(QDC_ONLY_ACTIVE_PATHS, &mut np, &mut nm) }
                != ERROR_SUCCESS
            {
                return None;
            }
            paths = vec![DISPLAYCONFIG_PATH_INFO::default(); np as usize];
            let mut modes = vec![DISPLAYCONFIG_MODE_INFO::default(); nm as usize];
            let rc = unsafe {
                QueryDisplayConfig(
                    QDC_ONLY_ACTIVE_PATHS,
                    &mut np,
                    paths.as_mut_ptr(),
                    &mut nm,
                    modes.as_mut_ptr(),
                    null_mut(),
                )
            };
            if rc == ERROR_SUCCESS {
                paths.truncate(np as usize);
                break;
            }
            paths.clear();
            if rc != ERROR_INSUFFICIENT_BUFFER {
                return None;
            }
        }
        paths.iter().find_map(|p| {
            let (adapter, id) = (p.sourceInfo.adapterId, p.sourceInfo.id);
            let mut name = DISPLAYCONFIG_SOURCE_DEVICE_NAME {
                header: header::<DISPLAYCONFIG_SOURCE_DEVICE_NAME>(
                    DISPLAYCONFIG_DEVICE_INFO_GET_SOURCE_NAME,
                    adapter,
                    id,
                ),
                ..Default::default()
            };
            let ok = unsafe { DisplayConfigGetDeviceInfo(&mut name.header) } == 0;
            (ok && text(&name.viewGdiDeviceName) == want).then_some((adapter, id))
        })
    }

    struct Scaling {
        adapter: LUID,
        id: u32,
        min_rel: i32,
        cur_rel: i32,
        max_rel: i32,
    }

    fn get_scale(device: &[u16]) -> Result<Scaling, String> {
        let (adapter, id) = source_of(device).ok_or("the display is not active")?;
        let mut get = DpiScaleGet {
            header: header::<DpiScaleGet>(GET_DPI_SCALE, adapter, id),
            min_rel: 0,
            cur_rel: 0,
            max_rel: 0,
        };
        let rc = unsafe { DisplayConfigGetDeviceInfo(&mut get.header) };
        if rc != 0 {
            return Err(format!("reading the scaling failed ({rc})"));
        }
        Ok(Scaling {
            adapter,
            id,
            min_rel: get.min_rel,
            cur_rel: get.cur_rel,
            max_rel: get.max_rel,
        })
    }

    /// Sets the display's scaling as close to `want` percent as Windows
    /// allows; returns the scaling in effect.
    fn set_scale(device: &[u16], want: u32) -> Result<u32, String> {
        let g = get_scale(device)?;
        let (rel, percent) = relative_scale(want, g.min_rel, g.max_rel);
        if rel != g.cur_rel {
            let set = DpiScaleSet {
                header: header::<DpiScaleSet>(SET_DPI_SCALE, g.adapter, g.id),
                rel,
            };
            let rc = unsafe { DisplayConfigSetDeviceInfo(&set.header) };
            if rc != 0 {
                return Err(format!("Windows refused {percent}% ({rc})"));
            }
        }
        Ok(percent)
    }

    fn set_mode(device: &[u16], width: u32, height: u32) -> Result<(u32, u32), String> {
        let want = (width, height);
        let deadline = Instant::now() + MODE_WAIT;
        let mode = loop {
            let offered = modes(device);
            match choose_mode(&offered, want) {
                Some(m) if m == want => break m,
                best if Instant::now() >= deadline => {
                    break best
                        .ok_or(format!("the driver offers no mode up to {width}×{height}"))?;
                }
                _ => std::thread::sleep(std::time::Duration::from_millis(250)),
            }
        };
        let mut dm = current(device).ok_or("cannot read the current mode")?;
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
    fn scaling_steps() {
        assert_eq!(SCALE_STEPS[scale_step(100)], 100);
        assert_eq!(SCALE_STEPS[scale_step(200)], 200);
        assert_eq!(SCALE_STEPS[scale_step(190)], 175);
        assert_eq!(SCALE_STEPS[scale_step(50)], 100);
        assert_eq!(SCALE_STEPS[scale_step(900)], 500);
        // Windows recommends 150% (100% is two steps below) and allows up
        // to 225% (three above): 200% is two steps up.
        assert_eq!(relative_scale(200, -2, 3), (2, 200));
        assert_eq!(relative_scale(100, -2, 3), (-2, 100));
        // 300% is more than it allows: its biggest, 225%.
        assert_eq!(relative_scale(300, -2, 3), (3, 225));
        // Recommending 100%, allowing 175%: Retina gets 175%.
        assert_eq!(relative_scale(200, 0, 3), (3, 175));
        assert_eq!(scale_of(0, -4), 200);
        // Nonsense from Windows stays within the table.
        assert_eq!(relative_scale(200, 3, -9), (3, 100));
    }

    #[test]
    fn applies_the_latest_request_only() {
        let (applied_tx, applied) = mpsc::channel();
        let (reported_tx, reported) = mpsc::channel();
        let gate = Arc::new(Mutex::new(()));
        let held = gate.lock().unwrap();
        let worker_gate = Arc::clone(&gate);
        let r = Resolution::start(
            move |w, h, s| {
                applied_tx.send((w, h, s)).unwrap();
                drop(worker_gate.lock().unwrap());
                if w > 4000 {
                    Err("too big".into())
                } else {
                    // Windows allows at most 150% at this size.
                    Ok((w, h, s.min(150)))
                }
            },
            move |w, h, s| reported_tx.send((w, h, s)).unwrap(),
        );
        r.request(1000, 700, 100);
        // The worker is busy with the first: the next two collapse.
        let wait = Duration::from_secs(5);
        assert_eq!(applied.recv_timeout(wait), Ok((1000, 700, 100)));
        r.request(1100, 700, 100);
        r.request(1200, 800, 200);
        drop(held);
        assert_eq!(reported.recv_timeout(wait), Ok((1000, 700, 100)));
        assert_eq!(applied.recv_timeout(wait), Ok((1200, 800, 200)));
        assert_eq!(reported.recv_timeout(wait), Ok((1200, 800, 150)));
        // A failure is logged, not reported.
        r.request(5000, 800, 100);
        assert_eq!(applied.recv_timeout(wait), Ok((5000, 800, 100)));
        assert!(reported.recv_timeout(Duration::from_millis(200)).is_err());
    }
}
