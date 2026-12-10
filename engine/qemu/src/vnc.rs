// Copyright 2026 The Perpendiculars Authors
// SPDX-License-Identifier: Apache-2.0

//! The VM's screen and input through QEMU's VNC server.
//!
//! QEMU serves VNC on a Unix socket in the VM's private runtime folder
//! (never on the network). The engine is the only client: it copies the
//! screen into the shared framebuffer file the app shows
//! ([`perp_engine_api::framebuffer`]), and sends the app's keyboard and
//! pointer input. Keys go as PC scan codes (the "QEMU extended key event"),
//! so Windows applies its own keyboard layout; the pointer is absolute,
//! for the VM's USB tablet.
//!
//! Only what QEMU needs is implemented (RFB 3.8): no authentication (the
//! socket is private), raw and copy-rect pixels, desktop resizing.

use std::io::{self, BufReader, Read, Write};
use std::os::unix::net::UnixStream;
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

use perp_engine_api::framebuffer::{FramebufferWriter, Rect};

const ENC_RAW: i32 = 0;
const ENC_COPY_RECT: i32 = 1;
const ENC_DESKTOP_SIZE: i32 = -223;
const ENC_QEMU_EXT_KEY: i32 = -258;

/// Mouse buttons in [`VncInput::pointer`].
pub const BUTTON_LEFT: u8 = 1;
pub const BUTTON_MIDDLE: u8 = 2;
pub const BUTTON_RIGHT: u8 = 4;
const WHEEL_UP: u8 = 8;
const WHEEL_DOWN: u8 = 16;
const WHEEL_LEFT: u8 = 32;
const WHEEL_RIGHT: u8 = 64;

/// Sends input to the VM. Cheap to clone; usable from any thread.
#[derive(Clone)]
pub struct VncInput {
    stream: Arc<Mutex<UnixStream>>,
    ext_keys: Arc<AtomicBool>,
}

impl VncInput {
    fn send(&self, bytes: &[u8]) -> io::Result<()> {
        self.stream
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .write_all(bytes)
    }

    /// A key, by XT scan code (`0x80 | code` for E0-prefixed keys; see
    /// [`perp_engine_api::keys`]).
    pub fn key(&self, xt: u16, down: bool) -> io::Result<()> {
        if !self.ext_keys.load(Ordering::Acquire) {
            return Err(io::Error::new(
                io::ErrorKind::Unsupported,
                "the VNC server does not take scan codes",
            ));
        }
        let mut m = vec![255u8, 0];
        m.extend_from_slice(&u16::from(down).to_be_bytes());
        m.extend_from_slice(&0u32.to_be_bytes()); // keysym: unused with a keycode
        m.extend_from_slice(&u32::from(xt).to_be_bytes());
        self.send(&m)
    }

    /// The pointer at (x, y) in screen pixels with `buttons` held.
    pub fn pointer(&self, x: u32, y: u32, buttons: u8) -> io::Result<()> {
        let mut m = vec![5u8, buttons & 0x7];
        m.extend_from_slice(&(x.min(u16::MAX as u32) as u16).to_be_bytes());
        m.extend_from_slice(&(y.min(u16::MAX as u32) as u16).to_be_bytes());
        self.send(&m)
    }

    /// Wheel steps: positive `dy` up, positive `dx` right. Each step is a
    /// press and release of a wheel "button".
    pub fn scroll(&self, x: u32, y: u32, buttons: u8, dx: i32, dy: i32) -> io::Result<()> {
        let steps = |n: i32, pos: u8, neg: u8| {
            let b = if n > 0 { pos } else { neg };
            std::iter::repeat_n(b, n.unsigned_abs().min(20) as usize)
        };
        for wheel in steps(dy, WHEEL_UP, WHEEL_DOWN).chain(steps(dx, WHEEL_RIGHT, WHEEL_LEFT)) {
            let mut m = vec![5u8, (buttons & 0x7) | wheel];
            m.extend_from_slice(&(x.min(u16::MAX as u32) as u16).to_be_bytes());
            m.extend_from_slice(&(y.min(u16::MAX as u32) as u16).to_be_bytes());
            m.extend_from_slice(&[5u8, buttons & 0x7]);
            m.extend_from_slice(&(x.min(u16::MAX as u32) as u16).to_be_bytes());
            m.extend_from_slice(&(y.min(u16::MAX as u32) as u16).to_be_bytes());
            self.send(&m)?;
        }
        Ok(())
    }
}

/// A connection to QEMU's VNC server, after the handshake.
pub struct VncClient {
    reader: BufReader<UnixStream>,
    input: VncInput,
    width: u16,
    height: u16,
    pub name: String,
}

impl VncClient {
    pub fn connect(socket: &Path) -> io::Result<Self> {
        Self::handshake(UnixStream::connect(socket)?)
    }

    pub fn handshake(stream: UnixStream) -> io::Result<Self> {
        let mut reader = BufReader::new(stream.try_clone()?);
        let mut w = stream;

        let mut version = [0u8; 12];
        reader.read_exact(&mut version)?;
        if !version.starts_with(b"RFB 003.") {
            return Err(bad("not a VNC server"));
        }
        w.write_all(b"RFB 003.008\n")?;

        let n = read_u8(&mut reader)?;
        if n == 0 {
            let reason = read_string(&mut reader)?;
            return Err(bad(&format!("the VNC server refused: {reason}")));
        }
        let mut types = vec![0u8; n as usize];
        reader.read_exact(&mut types)?;
        if !types.contains(&1) {
            return Err(bad(
                "the VNC server wants a password (only private sockets are supported)",
            ));
        }
        w.write_all(&[1])?;
        if read_u32(&mut reader)? != 0 {
            let reason = read_string(&mut reader).unwrap_or_default();
            return Err(bad(&format!("VNC security handshake failed: {reason}")));
        }

        w.write_all(&[1])?; // shared: other viewers may stay connected
        let width = read_u16(&mut reader)?;
        let height = read_u16(&mut reader)?;
        let mut server_format = [0u8; 16];
        reader.read_exact(&mut server_format)?;
        let name = read_string(&mut reader)?;

        // 32 bits per pixel, little-endian, red in bits 16-23: bytes B G R X.
        let mut m = vec![0u8, 0, 0, 0];
        m.extend_from_slice(&[32, 24, 0, 1]);
        m.extend_from_slice(&255u16.to_be_bytes());
        m.extend_from_slice(&255u16.to_be_bytes());
        m.extend_from_slice(&255u16.to_be_bytes());
        m.extend_from_slice(&[16, 8, 0, 0, 0, 0]);
        let encodings = [ENC_RAW, ENC_COPY_RECT, ENC_DESKTOP_SIZE, ENC_QEMU_EXT_KEY];
        m.extend_from_slice(&[2, 0]);
        m.extend_from_slice(&(encodings.len() as u16).to_be_bytes());
        for e in encodings {
            m.extend_from_slice(&e.to_be_bytes());
        }
        m.extend_from_slice(&update_request(false, width, height));
        w.write_all(&m)?;

        Ok(Self {
            reader,
            input: VncInput {
                stream: Arc::new(Mutex::new(w)),
                ext_keys: Arc::new(AtomicBool::new(false)),
            },
            width,
            height,
            name,
        })
    }

    pub fn input(&self) -> VncInput {
        self.input.clone()
    }

    pub fn size(&self) -> (u16, u16) {
        (self.width, self.height)
    }

    /// Copies the screen into `fb` until the connection closes (`Ok`), it
    /// fails, or `stop` is set (checked between updates).
    pub fn run(&mut self, fb: &mut FramebufferWriter, stop: &AtomicBool) -> io::Result<()> {
        fb.begin();
        fb.resize(self.width.into(), self.height.into());
        fb.end();
        let mut pixels = Vec::new();
        while !stop.load(Ordering::Acquire) {
            let kind = match read_u8(&mut self.reader) {
                Ok(k) => k,
                Err(e) if e.kind() == io::ErrorKind::UnexpectedEof => return Ok(()),
                Err(e) => return Err(e),
            };
            match kind {
                0 => {
                    self.update(fb, &mut pixels)?;
                    self.input
                        .send(&update_request(true, self.width, self.height))?;
                }
                1 => {
                    // Colour map entries: unused with true colour.
                    let mut head = [0u8; 5];
                    self.reader.read_exact(&mut head)?;
                    let n = u16::from_be_bytes([head[3], head[4]]) as usize;
                    skip(&mut self.reader, n * 6)?;
                }
                2 => {} // bell
                3 => {
                    // Clipboard text: the guest tools share the clipboard.
                    skip(&mut self.reader, 3)?;
                    let len = read_u32(&mut self.reader)? as usize;
                    skip(&mut self.reader, len)?;
                }
                other => return Err(bad(&format!("unknown VNC message {other}"))),
            }
        }
        Ok(())
    }

    fn update(&mut self, fb: &mut FramebufferWriter, pixels: &mut Vec<u8>) -> io::Result<()> {
        skip(&mut self.reader, 1)?;
        let rects = read_u16(&mut self.reader)?;
        fb.begin();
        let result = (|| {
            for _ in 0..rects {
                let x = read_u16(&mut self.reader)?;
                let y = read_u16(&mut self.reader)?;
                let w = read_u16(&mut self.reader)?;
                let h = read_u16(&mut self.reader)?;
                let encoding = read_u32(&mut self.reader)? as i32;
                let rect = Rect {
                    x: x.into(),
                    y: y.into(),
                    width: w.into(),
                    height: h.into(),
                };
                match encoding {
                    ENC_RAW => {
                        pixels.resize(w as usize * h as usize * 4, 0);
                        self.reader.read_exact(pixels)?;
                        fb.write(rect, pixels);
                    }
                    ENC_COPY_RECT => {
                        let sx = read_u16(&mut self.reader)?;
                        let sy = read_u16(&mut self.reader)?;
                        fb.copy_within(sx.into(), sy.into(), rect);
                    }
                    ENC_DESKTOP_SIZE => {
                        self.width = w;
                        self.height = h;
                        fb.resize(w.into(), h.into());
                    }
                    ENC_QEMU_EXT_KEY => self.input.ext_keys.store(true, Ordering::Release),
                    other => return Err(bad(&format!("unexpected VNC encoding {other}"))),
                }
            }
            Ok(())
        })();
        fb.end();
        result
    }
}

fn update_request(incremental: bool, width: u16, height: u16) -> Vec<u8> {
    let mut m = vec![3u8, u8::from(incremental), 0, 0, 0, 0];
    m.extend_from_slice(&width.to_be_bytes());
    m.extend_from_slice(&height.to_be_bytes());
    m
}

fn bad(msg: &str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, msg.to_string())
}

fn read_u8(r: &mut impl Read) -> io::Result<u8> {
    let mut b = [0u8; 1];
    r.read_exact(&mut b)?;
    Ok(b[0])
}

fn read_u16(r: &mut impl Read) -> io::Result<u16> {
    let mut b = [0u8; 2];
    r.read_exact(&mut b)?;
    Ok(u16::from_be_bytes(b))
}

fn read_u32(r: &mut impl Read) -> io::Result<u32> {
    let mut b = [0u8; 4];
    r.read_exact(&mut b)?;
    Ok(u32::from_be_bytes(b))
}

fn read_string(r: &mut impl Read) -> io::Result<String> {
    let len = read_u32(r)? as usize;
    if len > 1 << 20 {
        return Err(bad("VNC string too long"));
    }
    let mut s = vec![0u8; len];
    r.read_exact(&mut s)?;
    Ok(String::from_utf8_lossy(&s).into_owned())
}

fn skip(r: &mut impl Read, n: usize) -> io::Result<()> {
    io::copy(&mut r.take(n as u64), &mut io::sink()).and_then(|copied| {
        if copied == n as u64 {
            Ok(())
        } else {
            Err(io::ErrorKind::UnexpectedEof.into())
        }
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use perp_engine_api::framebuffer::FramebufferReader;

    /// A tiny VNC server: handshake, one 2x1 raw rectangle, a resize, then
    /// it reads what the client sent.
    fn fake_server(server: UnixStream) -> std::thread::JoinHandle<Vec<u8>> {
        std::thread::spawn(move || {
            let mut s = server;
            s.write_all(b"RFB 003.008\n").unwrap();
            let mut v = [0u8; 12];
            s.read_exact(&mut v).unwrap();
            assert_eq!(&v, b"RFB 003.008\n");
            s.write_all(&[1, 1]).unwrap(); // one security type: None
            assert_eq!(read_u8(&mut s).unwrap(), 1);
            s.write_all(&0u32.to_be_bytes()).unwrap();
            assert_eq!(read_u8(&mut s).unwrap(), 1); // shared
            let mut init = vec![];
            init.extend_from_slice(&4u16.to_be_bytes());
            init.extend_from_slice(&2u16.to_be_bytes());
            init.extend_from_slice(&[0u8; 16]);
            init.extend_from_slice(&4u32.to_be_bytes());
            init.extend_from_slice(b"QEMU");
            s.write_all(&init).unwrap();

            // SetPixelFormat (20) + SetEncodings (4 + 16) + update request (10).
            let mut setup = [0u8; 50];
            s.read_exact(&mut setup).unwrap();
            assert_eq!(setup[0], 0);
            assert_eq!(&setup[4..8], &[32, 24, 0, 1]);
            assert_eq!(setup[20], 2);
            assert_eq!(setup[40], 3);

            let mut up = vec![0u8, 0];
            up.extend_from_slice(&3u16.to_be_bytes());
            let rect = |x: u16, y: u16, w: u16, h: u16, enc: i32| {
                let mut r = vec![];
                for v in [x, y, w, h] {
                    r.extend_from_slice(&v.to_be_bytes());
                }
                r.extend_from_slice(&enc.to_be_bytes());
                r
            };
            up.extend(rect(0, 0, 0, 0, ENC_QEMU_EXT_KEY));
            up.extend(rect(1, 1, 2, 1, ENC_RAW));
            up.extend_from_slice(&[1, 2, 3, 0, 4, 5, 6, 0]);
            up.extend(rect(0, 0, 2, 1, ENC_COPY_RECT));
            up.extend_from_slice(&1u16.to_be_bytes());
            up.extend_from_slice(&1u16.to_be_bytes());
            s.write_all(&up).unwrap();
            s.write_all(&[2]).unwrap(); // bell
            // Clipboard text, ignored.
            s.write_all(&[3, 0, 0, 0, 0, 0, 0, 2, b'h', b'i']).unwrap();
            // Bigger screen.
            let mut up = vec![0u8, 0];
            up.extend_from_slice(&1u16.to_be_bytes());
            up.extend(rect(0, 0, 8, 6, ENC_DESKTOP_SIZE));
            s.write_all(&up).unwrap();
            std::thread::sleep(std::time::Duration::from_millis(300));
            s.shutdown(std::net::Shutdown::Write).unwrap();
            let mut rest = vec![];
            s.read_to_end(&mut rest).unwrap();
            rest
        })
    }

    #[test]
    fn speaks_vnc_and_fills_the_framebuffer() {
        let (client, server) = UnixStream::pair().unwrap();
        let server = fake_server(server);
        let tmp = tempfile::tempdir().unwrap();
        let path = tmp.path().join("screen.fb");
        let mut fb = FramebufferWriter::create(&path).unwrap();

        let mut vnc = VncClient::handshake(client).unwrap();
        assert_eq!(vnc.size(), (4, 2));
        assert_eq!(vnc.name, "QEMU");
        let input = vnc.input();
        let stop = AtomicBool::new(false);
        let reader = FramebufferReader::open(&path).unwrap();
        let typing = std::thread::spawn(move || {
            // Wait for the server's "extended keys" notice before typing.
            for _ in 0..100 {
                if input.key(0x1e, true).is_ok() {
                    break;
                }
                std::thread::sleep(std::time::Duration::from_millis(5));
            }
            input.key(0x9c, false).unwrap();
            input.pointer(3, 1, BUTTON_LEFT).unwrap();
            input.scroll(3, 1, 0, 0, -1).unwrap();
            drop(input);
        });
        vnc.run(&mut fb, &stop).unwrap();
        typing.join().unwrap();
        drop(vnc);
        let sent = server.join().unwrap();

        let frame = reader.frame().unwrap();
        assert_eq!((frame.width, frame.height), (8, 6));
        assert_eq!(vnc_size_after_resize(&frame), 8 * 6 * 4);

        // Update requests, then: A down, keypad Enter up, a click, a wheel step.
        let mut expected = vec![];
        expected.extend_from_slice(&[255, 0, 0, 1, 0, 0, 0, 0, 0, 0, 0, 0x1e]);
        expected.extend_from_slice(&[255, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0x9c]);
        expected.extend_from_slice(&[5, 1, 0, 3, 0, 1]);
        expected.extend_from_slice(&[5, 16, 0, 3, 0, 1, 5, 0, 0, 3, 0, 1]);
        let input_part: Vec<u8> = strip_update_requests(&sent);
        assert_eq!(input_part, expected);
    }

    fn vnc_size_after_resize(f: &perp_engine_api::framebuffer::Frame) -> usize {
        f.pixels.len()
    }

    /// Drops the 10-byte update requests the client sends after updates.
    fn strip_update_requests(bytes: &[u8]) -> Vec<u8> {
        let mut out = vec![];
        let mut i = 0;
        while i < bytes.len() {
            match bytes[i] {
                3 => i += 10,
                255 => {
                    out.extend_from_slice(&bytes[i..i + 12]);
                    i += 12;
                }
                5 => {
                    out.extend_from_slice(&bytes[i..i + 6]);
                    i += 6;
                }
                other => panic!("unexpected byte {other} at {i}"),
            }
        }
        out
    }

    #[test]
    fn copy_rect_and_raw_land_in_the_right_place() {
        let (client, server) = UnixStream::pair().unwrap();
        let server = fake_server(server);
        let tmp = tempfile::tempdir().unwrap();
        let path = tmp.path().join("screen.fb");
        let mut fb = FramebufferWriter::create(&path).unwrap();
        let reader = FramebufferReader::open(&path).unwrap();
        let mut vnc = VncClient::handshake(client).unwrap();
        // Read just the first update by hand.
        assert_eq!(read_u8(&mut vnc.reader).unwrap(), 0);
        let mut pixels = vec![];
        fb.begin();
        fb.resize(4, 2);
        fb.end();
        vnc.update(&mut fb, &mut pixels).unwrap();
        let f = reader.frame().unwrap();
        assert_eq!(&f.pixels[..8], &[1, 2, 3, 0, 4, 5, 6, 0]); // copied to (0,0)
        assert_eq!(&f.pixels[20..28], &[1, 2, 3, 0, 4, 5, 6, 0]); // raw at (1,1)
        drop(vnc);
        let _ = server.join();
    }
}
