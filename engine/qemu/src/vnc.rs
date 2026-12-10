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
//! socket is private), raw and copy-rect pixels, desktop resizing both ways
//! (the guest's mode changes; the window's size goes to the guest with
//! `SetDesktopSize`, which QEMU forwards to virtio-gpu).

use std::io::{self, BufReader, Read, Write};
use std::os::unix::net::UnixStream;
use std::path::Path;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::{Arc, Mutex};

use perp_engine_api::framebuffer::{FramebufferWriter, MAX_CURSOR, Rect};

const ENC_RAW: i32 = 0;
const ENC_COPY_RECT: i32 = 1;
const ENC_DESKTOP_SIZE: i32 = -223;
const ENC_QEMU_EXT_KEY: i32 = -258;
const ENC_EXT_DESKTOP_SIZE: i32 = -308;
/// The guest's pointer, with alpha. QEMU sends it for displays with a
/// pointer of their own (virtio-gpu) and never draws that pointer into the
/// screen: a client that does not ask for it shows none.
const ENC_ALPHA_CURSOR: i32 = -314;

/// Replies to [`VncInput::request_size`] (RFB `ExtendedDesktopSize`).
pub mod resize {
    /// Done (QEMU never says this: the guest decides).
    pub const OK: u16 = 0;
    /// QEMU passed the size to the display device (virtio-gpu); the guest
    /// changes its mode, or not.
    pub const FORWARDED: u16 = 4;
    /// The display device has a fixed size (ramfb).
    pub const INVALID_LAYOUT: u16 = 3;
}

/// No reply to a size request yet.
const NO_REPLY: u32 = u32::MAX;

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
    /// The server takes `SetDesktopSize` (it sent `ExtendedDesktopSize`).
    ext_resize: Arc<AtomicBool>,
    /// The status of the last reply to a size request, or [`NO_REPLY`].
    resize_reply: Arc<AtomicU32>,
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

    /// Asks for a screen of `width` × `height` pixels. QEMU passes it to the
    /// display device; see [`Self::resize_reply`] for its answer.
    pub fn request_size(&self, width: u16, height: u16) -> io::Result<()> {
        if !self.ext_resize.load(Ordering::Acquire) {
            return Err(io::Error::new(
                io::ErrorKind::Unsupported,
                "the VNC server does not take screen sizes",
            ));
        }
        self.resize_reply.store(NO_REPLY, Ordering::Release);
        let mut m = vec![251u8, 0];
        m.extend_from_slice(&width.to_be_bytes());
        m.extend_from_slice(&height.to_be_bytes());
        m.extend_from_slice(&[1, 0]); // one screen
        m.extend_from_slice(&0u32.to_be_bytes()); // its id
        m.extend_from_slice(&0u16.to_be_bytes()); // x
        m.extend_from_slice(&0u16.to_be_bytes()); // y
        m.extend_from_slice(&width.to_be_bytes());
        m.extend_from_slice(&height.to_be_bytes());
        m.extend_from_slice(&0u32.to_be_bytes()); // flags
        self.send(&m)
    }

    /// The server's answer to the last [`Self::request_size`] (see
    /// [`resize`]), once it came.
    pub fn resize_reply(&self) -> Option<u16> {
        match self.resize_reply.load(Ordering::Acquire) {
            NO_REPLY => None,
            status => Some(status as u16),
        }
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
        let encodings = [
            ENC_RAW,
            ENC_COPY_RECT,
            ENC_DESKTOP_SIZE,
            ENC_QEMU_EXT_KEY,
            ENC_EXT_DESKTOP_SIZE,
            ENC_ALPHA_CURSOR,
        ];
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
                ext_resize: Arc::new(AtomicBool::new(false)),
                resize_reply: Arc::new(AtomicU32::new(NO_REPLY)),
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
                    ENC_RAW => self.read_raw(fb, rect, pixels)?,
                    ENC_COPY_RECT => {
                        let sx = read_u16(&mut self.reader)?;
                        let sy = read_u16(&mut self.reader)?;
                        fb.copy_within(sx.into(), sy.into(), rect);
                    }
                    ENC_DESKTOP_SIZE => self.resized(fb, w, h),
                    ENC_EXT_DESKTOP_SIZE => {
                        // x: why (1 = our request), y: the status; then
                        // the screen layout, which a single screen ignores.
                        let screens = read_u8(&mut self.reader)?;
                        skip(&mut self.reader, 3 + 16 * screens as usize)?;
                        self.input.ext_resize.store(true, Ordering::Release);
                        if x == 1 {
                            self.input.resize_reply.store(y.into(), Ordering::Release);
                        }
                        if (w, h) != (self.width, self.height) {
                            self.resized(fb, w, h);
                        }
                    }
                    ENC_QEMU_EXT_KEY => self.input.ext_keys.store(true, Ordering::Release),
                    ENC_ALPHA_CURSOR => {
                        // x, y: the hot spot. Then how the pixels come (QEMU:
                        // raw) and 32-bit pixels, BGRA on a little-endian
                        // host (QEMU's cursor words, 0xAARRGGBB).
                        let how = read_u32(&mut self.reader)? as i32;
                        if how != ENC_RAW {
                            return Err(bad(&format!("pointer pixels as encoding {how}")));
                        }
                        let len = w as usize * h as usize * 4;
                        if u32::from(w) > MAX_CURSOR || u32::from(h) > MAX_CURSOR {
                            // Too big to show (the file has no room): the
                            // Mac keeps the last pointer.
                            skip(&mut self.reader, len)?;
                        } else {
                            pixels.resize(len, 0);
                            self.reader.read_exact(pixels)?;
                            fb.set_cursor(w.into(), h.into(), x.into(), y.into(), pixels);
                        }
                    }
                    other => return Err(bad(&format!("unexpected VNC encoding {other}"))),
                }
            }
            Ok(())
        })();
        fb.end();
        result
    }
}

impl VncClient {
    /// A raw rectangle, read a band of rows at a time: its size comes from
    /// the stream, so it is never allocated whole (65535 × 65535 would be
    /// 16 GiB). The framebuffer clips what lies outside the screen.
    fn read_raw(
        &mut self,
        fb: &mut FramebufferWriter,
        rect: Rect,
        pixels: &mut Vec<u8>,
    ) -> io::Result<()> {
        let row_bytes = rect.width as usize * 4;
        if row_bytes == 0 || rect.height == 0 {
            return Ok(());
        }
        let band = (RAW_BAND_BYTES / row_bytes).max(1) as u32;
        let mut row = 0;
        while row < rect.height {
            let rows = band.min(rect.height - row);
            pixels.resize(rows as usize * row_bytes, 0);
            self.reader.read_exact(pixels)?;
            fb.write(
                Rect {
                    y: rect.y + row,
                    height: rows,
                    ..rect
                },
                pixels,
            );
            row += rows;
        }
        Ok(())
    }

    fn resized(&mut self, fb: &mut FramebufferWriter, w: u16, h: u16) {
        self.width = w;
        self.height = h;
        fb.resize(w.into(), h.into());
    }
}

/// The most pixel data held at once for a raw rectangle (a band of rows).
const RAW_BAND_BYTES: usize = 4 << 20;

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

            // SetPixelFormat (20) + SetEncodings (4 + 24) + update request (10).
            let mut setup = [0u8; 58];
            s.read_exact(&mut setup).unwrap();
            assert_eq!(setup[0], 0);
            assert_eq!(&setup[4..8], &[32, 24, 0, 1]);
            assert_eq!(setup[20], 2);
            assert_eq!(&setup[40..44], &ENC_EXT_DESKTOP_SIZE.to_be_bytes());
            assert_eq!(&setup[44..48], &ENC_ALPHA_CURSOR.to_be_bytes());
            assert_eq!(setup[48], 3);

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
            // The guest's pointer, 2 × 1 with the hot spot at (1, 0), as
            // QEMU sends it: a message of its own, pixels raw.
            let mut up = vec![0u8, 0];
            up.extend_from_slice(&1u16.to_be_bytes());
            up.extend(rect(1, 0, 2, 1, ENC_ALPHA_CURSOR));
            up.extend_from_slice(&ENC_RAW.to_be_bytes());
            up.extend_from_slice(&[10, 20, 30, 255, 0, 0, 0, 0]);
            s.write_all(&up).unwrap();
            // The extended form, as QEMU sends it after SetEncodings: the
            // client may ask for sizes now.
            let ext = |reason: u16, status: u16, w: u16, h: u16| {
                let mut up = vec![0u8, 0];
                up.extend_from_slice(&1u16.to_be_bytes());
                up.extend(rect(reason, status, w, h, ENC_EXT_DESKTOP_SIZE));
                up.extend_from_slice(&[1, 0, 0, 0]);
                up.extend_from_slice(&[0u8; 16]);
                up
            };
            s.write_all(&ext(0, 0, 8, 6)).unwrap();
            // Wait for the size request, then answer it as QEMU does with
            // virtio-gpu: forwarded, the size unchanged for now; then the
            // guest's new mode.
            // Everything the client sends is kept for the test to check.
            let mut seen = vec![];
            loop {
                let Ok(kind) = read_u8(&mut s) else {
                    return seen; // the client gave up early
                };
                let len = match kind {
                    3 => 9,
                    5 => 5,
                    251 => 23,
                    255 => 11,
                    other => panic!("unexpected client message {other}"),
                };
                let mut body = vec![0u8; len];
                if s.read_exact(&mut body).is_err() {
                    return seen;
                }
                seen.push(kind);
                seen.extend(body);
                if kind == 251 {
                    break;
                }
            }
            s.write_all(&ext(1, resize::FORWARDED, 8, 6)).unwrap();
            s.write_all(&ext(0, 0, 10, 4)).unwrap();
            std::thread::sleep(std::time::Duration::from_millis(300));
            s.shutdown(std::net::Shutdown::Write).unwrap();
            s.read_to_end(&mut seen).unwrap();
            seen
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
            // Once the server has said it takes sizes.
            for _ in 0..100 {
                if input.request_size(10, 4).is_ok() {
                    break;
                }
                std::thread::sleep(std::time::Duration::from_millis(5));
            }
            drop(input);
        });
        let watcher = vnc.input();
        assert_eq!(watcher.resize_reply(), None);
        vnc.run(&mut fb, &stop).unwrap();
        typing.join().unwrap();
        drop(vnc);
        // QEMU forwarded the size; then the guest changed its mode.
        assert_eq!(watcher.resize_reply(), Some(resize::FORWARDED));
        drop(watcher); // the last handle: the server sees the end
        let sent = server.join().unwrap();

        let frame = reader.frame().unwrap();
        assert_eq!((frame.width, frame.height), (10, 4));
        assert_eq!(vnc_size_after_resize(&frame), 10 * 4 * 4);
        let cursor = reader.cursor().unwrap();
        assert_eq!(
            (cursor.width, cursor.height, cursor.hot_x, cursor.hot_y),
            (2, 1, 1, 0)
        );
        assert_eq!(cursor.pixels, [10, 20, 30, 255, 0, 0, 0, 0]);

        // Update requests, then: A down, keypad Enter up, a click, a wheel step.
        let mut expected = vec![];
        expected.extend_from_slice(&[255, 0, 0, 1, 0, 0, 0, 0, 0, 0, 0, 0x1e]);
        expected.extend_from_slice(&[255, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0x9c]);
        expected.extend_from_slice(&[5, 1, 0, 3, 0, 1]);
        expected.extend_from_slice(&[5, 16, 0, 3, 0, 1, 5, 0, 0, 3, 0, 1]);
        // SetDesktopSize: 10 × 4, one screen (id 0) at 0,0 of 10 × 4.
        expected.extend_from_slice(&[251, 0, 0, 10, 0, 4, 1, 0]);
        expected.extend_from_slice(&[0, 0, 0, 0, 0, 0, 0, 0, 0, 10, 0, 4, 0, 0, 0, 0]);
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
                251 => {
                    out.extend_from_slice(&bytes[i..i + 24]);
                    i += 24;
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

    /// Runs the client against a server that does the handshake (a 4 × 2
    /// screen), sends `stream` and hangs up. Returns how `run` ended.
    fn run_against(fb: &mut FramebufferWriter, stream: Vec<u8>) -> io::Result<()> {
        let (client, server) = UnixStream::pair().unwrap();
        let server = std::thread::spawn(move || {
            let mut s = server;
            let _ = (|| -> io::Result<()> {
                s.write_all(b"RFB 003.008\n")?;
                let mut v = [0u8; 12];
                s.read_exact(&mut v)?;
                s.write_all(&[1, 1])?;
                read_u8(&mut s)?;
                s.write_all(&0u32.to_be_bytes())?;
                read_u8(&mut s)?;
                let mut init = vec![0, 4, 0, 2];
                init.extend_from_slice(&[0u8; 16]);
                init.extend_from_slice(&0u32.to_be_bytes());
                s.write_all(&init)?;
                s.write_all(&stream)?;
                s.shutdown(std::net::Shutdown::Write)?;
                // Until the client hangs up.
                io::copy(&mut s, &mut io::sink())?;
                Ok(())
            })();
        });
        let result =
            VncClient::handshake(client).and_then(|mut vnc| vnc.run(fb, &AtomicBool::new(false)));
        server.join().unwrap();
        result
    }

    fn rect(x: u16, y: u16, w: u16, h: u16, enc: i32) -> Vec<u8> {
        let mut r = vec![];
        for v in [x, y, w, h] {
            r.extend_from_slice(&v.to_be_bytes());
        }
        r.extend_from_slice(&enc.to_be_bytes());
        r
    }

    fn update(rects: &[Vec<u8>]) -> Vec<u8> {
        let mut up = vec![0u8, 0];
        up.extend_from_slice(&(rects.len() as u16).to_be_bytes());
        for r in rects {
            up.extend_from_slice(r);
        }
        up
    }

    /// Sizes come from the stream: a rectangle or pointer of 65535 × 65535
    /// (16 GiB of pixels) must not be allocated up front. Here the stream
    /// ends right after the claim; the client gives up without trying.
    #[test]
    fn huge_sizes_are_not_allocated() {
        let tmp = tempfile::tempdir().unwrap();
        let mut fb = FramebufferWriter::create(&tmp.path().join("screen.fb")).unwrap();
        let raw = update(&[rect(0, 0, 65535, 65535, ENC_RAW)]);
        let e = run_against(&mut fb, raw).unwrap_err();
        assert_eq!(e.kind(), io::ErrorKind::UnexpectedEof);

        let mut cursor = update(&[rect(0, 0, 65535, 65535, ENC_ALPHA_CURSOR)]);
        cursor.extend_from_slice(&ENC_RAW.to_be_bytes());
        let e = run_against(&mut fb, cursor).unwrap_err();
        assert_eq!(e.kind(), io::ErrorKind::UnexpectedEof);

        // A pointer too big to show is skipped, and what follows still
        // arrives: a raw rectangle bigger than the screen, clipped.
        let mut stream = update(&[rect(0, 0, 300, 1, ENC_ALPHA_CURSOR)]);
        stream.extend_from_slice(&ENC_RAW.to_be_bytes());
        stream.extend(vec![7u8; 300 * 4]);
        stream.extend(update(&[rect(2, 1, 3, 2, ENC_RAW)]));
        stream.extend((0..3 * 2 * 4).map(|i| i as u8));
        run_against(&mut fb, stream).unwrap();
        let tmp_reader = FramebufferReader::open(&tmp.path().join("screen.fb")).unwrap();
        let f = tmp_reader.frame().unwrap();
        // Row 1, columns 2 and 3: the first two pixels of the rectangle.
        assert_eq!(
            &f.pixels[(4 + 2) * 4..(4 + 4) * 4],
            &[0, 1, 2, 3, 4, 5, 6, 7]
        );
        assert!(tmp_reader.cursor().is_none());
    }

    /// Damaged streams (bytes changed, cut short, inserted) end the
    /// client with an error or cleanly, never a panic or a hang.
    #[test]
    fn survives_damaged_streams() {
        let tmp = tempfile::tempdir().unwrap();
        let mut fb = FramebufferWriter::create(&tmp.path().join("screen.fb")).unwrap();
        let mut good = update(&[
            rect(0, 0, 0, 0, ENC_QEMU_EXT_KEY),
            rect(1, 1, 2, 1, ENC_RAW),
        ]);
        good.extend_from_slice(&[1, 2, 3, 0, 4, 5, 6, 0]);
        let mut copy = rect(0, 0, 2, 1, ENC_COPY_RECT);
        copy.extend_from_slice(&[0, 1, 0, 1]);
        good.extend(update(&[copy]));
        good.extend_from_slice(&[2]);
        good.extend_from_slice(&[3, 0, 0, 0, 0, 0, 0, 2, b'h', b'i']);
        good.extend_from_slice(&[1, 0, 0, 0, 0, 1, 0, 0, 0, 0, 0, 0]);
        good.extend(update(&[rect(0, 0, 8, 6, ENC_DESKTOP_SIZE)]));
        let mut ext = rect(0, 0, 6, 4, ENC_EXT_DESKTOP_SIZE);
        ext.extend_from_slice(&[1, 0, 0, 0]);
        ext.extend_from_slice(&[0u8; 16]);
        good.extend(update(&[ext]));
        let mut cursor = rect(1, 0, 2, 1, ENC_ALPHA_CURSOR);
        cursor.extend_from_slice(&ENC_RAW.to_be_bytes());
        cursor.extend_from_slice(&[10, 20, 30, 255, 0, 0, 0, 0]);
        good.extend(update(&[cursor]));
        run_against(&mut fb, good.clone()).unwrap();

        // xorshift: the same streams every run.
        let mut seed = 0x9e37_79b9_7f4a_7c15u64;
        let mut next = move || {
            seed ^= seed << 13;
            seed ^= seed >> 7;
            seed ^= seed << 17;
            seed
        };
        for _ in 0..1500 {
            let mut s = good.clone();
            for _ in 0..1 + next() % 4 {
                let at = next() as usize % s.len();
                match next() % 3 {
                    0 => s[at] = next() as u8,
                    1 => s.truncate(at),
                    _ => s.insert(at, next() as u8),
                }
                if s.is_empty() {
                    break;
                }
            }
            let _ = run_against(&mut fb, s);
        }
    }
}
