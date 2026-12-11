// Copyright 2026 The Perpendiculars Authors
// SPDX-License-Identifier: Apache-2.0

//! The VM's screen for the app: the engine reads it from QEMU's VNC server
//! (on a private socket) into the shared framebuffer file, and passes the
//! app's keyboard and pointer input back (see `perp_qemu::vnc`).

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use perp_engine_api::framebuffer::{FramebufferReader, FramebufferWriter};
use perp_engine_api::{ApiError, DisplayStatus, InputEvent, keys};
use perp_qemu::vnc::{VncClient, VncInput, resize};

/// How often the engine tries to reach QEMU's VNC server while it is not
/// connected (QEMU creates the socket a moment after it starts).
const RETRY: Duration = Duration::from_millis(250);

pub struct Display {
    framebuffer: PathBuf,
    reader: FramebufferReader,
    input: Mutex<Option<VncInput>>,
    stop: AtomicBool,
    /// The display device follows the window's size (virtio-gpu).
    resizable: bool,
    size: Mutex<WantedSize>,
}

/// The size the app's window asked for, and whether QEMU has it yet.
#[derive(Default)]
struct WantedSize {
    wanted: Option<(u32, u32)>,
    /// Windows' scaling to go with it, in percent.
    scale: u32,
    /// Sent to QEMU's VNC server (again after it reconnects).
    sent: bool,
    /// Waiting for QEMU's answer, to log it.
    awaiting_reply: bool,
}

/// Waits until `sequence` (which counts the screen's updates) stays the
/// same for `quiet`, checking every `step`, for up to `timeout`.
fn settle(
    sequence: impl Fn() -> u64,
    quiet: Duration,
    timeout: Duration,
    step: Duration,
) -> (bool, Duration) {
    let start = std::time::Instant::now();
    let mut last = sequence();
    let mut since = start;
    loop {
        let now = std::time::Instant::now();
        if now.duration_since(since) >= quiet {
            return (true, now - start);
        }
        if now.duration_since(start) >= timeout {
            return (false, now - start);
        }
        std::thread::sleep(step);
        let seq = sequence();
        if seq != last {
            last = seq;
            since = std::time::Instant::now();
        }
    }
}

/// Screen sizes Windows is asked for: not smaller than this…
pub const MIN_SIZE: (u32, u32) = (800, 600);
/// …nor bigger than this (virtio-gpu's limit in QEMU's 2D mode is higher).
pub const MAX_SIZE: (u32, u32) = (7680, 4320);
/// Windows' scaling goes from 100% to 500%.
pub const SCALE_RANGE: (u32, u32) = (100, 500);

/// The size to ask Windows for, for a window of `width` × `height`:
/// within the limits, the width a multiple of 8 and the height even (the
/// sizes display drivers take).
pub fn fit_size(width: u32, height: u32) -> (u32, u32) {
    let w = width.clamp(MIN_SIZE.0, MAX_SIZE.0) & !7;
    let h = height.clamp(MIN_SIZE.1, MAX_SIZE.1) & !1;
    (w, h)
}

impl Display {
    /// Creates the framebuffer file and starts copying the screen into it.
    /// With `resizable`, [`Self::want_size`] passes window sizes on.
    pub fn start(
        socket: &Path,
        framebuffer: &Path,
        resizable: bool,
        log: fn(String),
    ) -> std::io::Result<Arc<Self>> {
        let mut writer = FramebufferWriter::create(framebuffer)?;
        let display = Arc::new(Self {
            framebuffer: framebuffer.to_path_buf(),
            reader: FramebufferReader::open(framebuffer)?,
            input: Mutex::new(None),
            stop: AtomicBool::new(false),
            resizable,
            size: Mutex::new(WantedSize {
                scale: 100,
                ..Default::default()
            }),
        });
        let d = Arc::clone(&display);
        let socket = socket.to_path_buf();
        std::thread::Builder::new()
            .name("display".into())
            .spawn(move || {
                let mut said_waiting = false;
                while !d.stop.load(Ordering::Acquire) {
                    let mut client = match VncClient::connect(&socket) {
                        Ok(c) => c,
                        Err(e) => {
                            if !said_waiting {
                                log(format!("display: waiting for QEMU's screen ({e})"));
                                said_waiting = true;
                            }
                            std::thread::sleep(RETRY);
                            continue;
                        }
                    };
                    let (w, h) = client.size();
                    log(format!("display: connected ({w}×{h})"));
                    *d.lock_input() = Some(client.input());
                    d.lock_size().sent = false;
                    let result = client.run(&mut writer, &d.stop);
                    *d.lock_input() = None;
                    match result {
                        Ok(()) => log("display: QEMU closed the screen".into()),
                        Err(e) => log(format!("display: lost the screen ({e})")),
                    }
                    std::thread::sleep(RETRY);
                }
            })?;
        Ok(display)
    }

    fn lock_input(&self) -> std::sync::MutexGuard<'_, Option<VncInput>> {
        self.input.lock().unwrap_or_else(|e| e.into_inner())
    }

    fn lock_size(&self) -> std::sync::MutexGuard<'_, WantedSize> {
        self.size.lock().unwrap_or_else(|e| e.into_inner())
    }

    pub fn resizable(&self) -> bool {
        self.resizable
    }

    /// The app's window is `width` × `height` pixels: asks Windows for that
    /// size (see [`fit_size`]) through QEMU, at the next [`Self::tick`].
    /// Returns the size asked for.
    /// `scale_percent` (Windows' scaling, 200 on Retina) goes to the guest
    /// tools with the size; see [`Self::wanted_display`].
    pub fn want_size(
        &self,
        width: u32,
        height: u32,
        scale_percent: u32,
    ) -> Result<(u32, u32, u32), ApiError> {
        if !self.resizable {
            return Err(ApiError::new(
                "fixed_size",
                "this VM's display has a fixed size; perpctl set --resizable-display changes that",
            ));
        }
        let size = fit_size(width, height);
        let scale = scale_percent.clamp(SCALE_RANGE.0, SCALE_RANGE.1);
        let mut s = self.lock_size();
        s.scale = scale;
        if s.wanted != Some(size) {
            s.wanted = Some(size);
            s.sent = false;
        }
        Ok((size.0, size.1, scale))
    }

    /// The size and scaling (percent) the app asked for last, for the
    /// guest tools.
    pub fn wanted_display(&self) -> Option<(u32, u32, u32)> {
        let s = self.lock_size();
        s.wanted.map(|(w, h)| (w, h, s.scale))
    }

    /// Sends a wanted size QEMU does not have yet (QEMU's VNC server takes
    /// sizes only after it has said so, a moment after connecting). Called
    /// from the engine's loop.
    pub fn tick(&self, log: fn(String)) {
        let mut s = self.lock_size();
        let Some(input) = self.lock_input().clone() else {
            return;
        };
        if s.awaiting_reply
            && let Some(status) = input.resize_reply()
        {
            s.awaiting_reply = false;
            log(match status {
                resize::FORWARDED => {
                    "display: QEMU passed the size to Windows' display driver".into()
                }
                other => format!("display: QEMU did not take the size (status {other})"),
            });
        }
        let Some((w, h)) = s.wanted.filter(|_| !s.sent) else {
            return;
        };
        match input.request_size(w as u16, h as u16) {
            Ok(()) => {
                s.sent = true;
                s.awaiting_reply = true;
                log(format!("display: asked for {w}×{h}"));
            }
            Err(e) if e.kind() == std::io::ErrorKind::Unsupported => {} // not yet
            Err(e) => {
                s.sent = true;
                log(format!("display: could not ask for {w}×{h}: {e}"));
            }
        }
    }

    /// Stops reconnecting (the connection itself ends when QEMU does).
    pub fn stop(&self) {
        self.stop.store(true, Ordering::Release);
    }

    /// Waits until the screen has not changed for `quiet`, or `timeout`
    /// passed: whether it settled, and how long that took.
    pub fn wait_settled(&self, quiet: Duration, timeout: Duration) -> (bool, Duration) {
        settle(
            || self.reader.sequence(),
            quiet,
            timeout,
            Duration::from_millis(20),
        )
    }

    pub fn status(&self) -> DisplayStatus {
        let (width, height) = self.reader.size();
        DisplayStatus {
            framebuffer: self.framebuffer.display().to_string(),
            width,
            height,
            connected: self.lock_input().is_some(),
            resizable: self.resizable,
        }
    }

    /// Sends the app's input to the VM. Keys the PC keyboard has no
    /// equivalent for are dropped; positions are clamped to the screen.
    pub fn input(&self, events: &[InputEvent]) -> Result<(), ApiError> {
        let Some(input) = self.lock_input().clone() else {
            return Err(ApiError::new(
                "no_display",
                "the VM's screen is not connected yet",
            ));
        };
        let (w, h) = self.reader.size();
        let clamp = |x: u32, y: u32| (x.min(w.saturating_sub(1)), y.min(h.saturating_sub(1)));
        let failed = |e: std::io::Error| ApiError::new("display", e.to_string());
        for ev in events {
            match *ev {
                InputEvent::Key { mac_keycode, down } => {
                    if let Some(xt) = keys::mac_to_xt(mac_keycode) {
                        input.key(xt, down).map_err(failed)?;
                    }
                }
                InputEvent::Pointer { x, y, buttons } => {
                    let (x, y) = clamp(x, y);
                    input.pointer(x, y, buttons).map_err(failed)?;
                }
                InputEvent::Scroll {
                    x,
                    y,
                    buttons,
                    dx,
                    dy,
                } => {
                    let (x, y) = clamp(x, y);
                    input.scroll(x, y, buttons, dx, dy).map_err(failed)?;
                }
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn settles_once_the_screen_stops_changing() {
        use std::sync::atomic::AtomicU64;
        let ms = Duration::from_millis;
        // Changes for the first 100 ms, then not. Settled means still for
        // the quiet time after the last change it saw (on a slow machine
        // that can be well before 100 ms).
        let start = std::time::Instant::now();
        let n = AtomicU64::new(0);
        let last_change = std::sync::Mutex::new(Duration::ZERO);
        let changing = || {
            if start.elapsed() < ms(100) {
                *last_change.lock().unwrap() = start.elapsed();
                n.fetch_add(1, Ordering::Relaxed) + 1
            } else {
                n.load(Ordering::Relaxed)
            }
        };
        let (settled, waited) = settle(changing, ms(80), ms(2000), ms(5));
        assert!(settled);
        let last = *last_change.lock().unwrap();
        assert!(
            waited >= last + ms(80),
            "{waited:?} after a change at {last:?}"
        );
        // Never still: gives up at the timeout.
        let m = AtomicU64::new(0);
        let (settled, waited) =
            settle(|| m.fetch_add(1, Ordering::Relaxed), ms(50), ms(150), ms(5));
        assert!(!settled);
        assert!(waited >= ms(150));
    }

    #[test]
    fn sizes_windows_can_take() {
        assert_eq!(fit_size(1512, 945), (1512, 944));
        assert_eq!(fit_size(1517, 900), (1512, 900));
        assert_eq!(fit_size(300, 200), MIN_SIZE);
        assert_eq!(fit_size(20_000, 10_000), MAX_SIZE);
    }

    #[test]
    fn a_fixed_display_refuses_sizes() {
        let tmp = tempfile::tempdir().unwrap();
        let socket = tmp.path().join("missing.sock");
        let fb = tmp.path().join("screen.fb");
        let fixed = Display::start(&socket, &fb, false, |_| {}).unwrap();
        let e = fixed.want_size(1280, 720, 100).unwrap_err();
        assert_eq!(e.code, "fixed_size");
        assert!(!fixed.status().resizable);
        fixed.stop();

        let fb = tmp.path().join("screen2.fb");
        let gpu = Display::start(&socket, &fb, true, |_| {}).unwrap();
        assert_eq!(gpu.wanted_display(), None);
        assert_eq!(gpu.want_size(1513, 901, 100).unwrap(), (1512, 900, 100));
        // Retina: the window's pixels, at 200%; scaling stays in range.
        assert_eq!(gpu.want_size(3024, 1888, 200).unwrap(), (3024, 1888, 200));
        assert_eq!(gpu.wanted_display(), Some((3024, 1888, 200)));
        assert_eq!(gpu.want_size(3024, 1888, 50).unwrap().2, 100);
        assert_eq!(gpu.want_size(3024, 1888, 900).unwrap().2, 500);
        gpu.want_size(1513, 901, 100).unwrap();
        assert_eq!(gpu.wanted_display(), Some((1512, 900, 100)));
        assert!(gpu.status().resizable);
        // Nothing to send to yet: it waits.
        gpu.tick(|_| {});
        gpu.stop();
    }
}
