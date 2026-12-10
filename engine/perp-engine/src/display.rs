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
use perp_qemu::vnc::{VncClient, VncInput};

/// How often the engine tries to reach QEMU's VNC server while it is not
/// connected (QEMU creates the socket a moment after it starts).
const RETRY: Duration = Duration::from_millis(250);

pub struct Display {
    framebuffer: PathBuf,
    reader: FramebufferReader,
    input: Mutex<Option<VncInput>>,
    stop: AtomicBool,
}

impl Display {
    /// Creates the framebuffer file and starts copying the screen into it.
    pub fn start(socket: &Path, framebuffer: &Path, log: fn(String)) -> std::io::Result<Arc<Self>> {
        let mut writer = FramebufferWriter::create(framebuffer)?;
        let display = Arc::new(Self {
            framebuffer: framebuffer.to_path_buf(),
            reader: FramebufferReader::open(framebuffer)?,
            input: Mutex::new(None),
            stop: AtomicBool::new(false),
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

    /// Stops reconnecting (the connection itself ends when QEMU does).
    pub fn stop(&self) {
        self.stop.store(true, Ordering::Release);
    }

    pub fn status(&self) -> DisplayStatus {
        let (width, height) = self.reader.size();
        DisplayStatus {
            framebuffer: self.framebuffer.display().to_string(),
            width,
            height,
            connected: self.lock_input().is_some(),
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
