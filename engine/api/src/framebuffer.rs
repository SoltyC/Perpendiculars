// Copyright 2026 The Perpendiculars Authors
// SPDX-License-Identifier: Apache-2.0

//! The VM's screen as a shared-memory file.
//!
//! The engine writes the guest's framebuffer into a file in the VM's runtime
//! folder; the app maps the same file and shows it. Nothing is copied
//! through a socket, and any engine (QEMU's today, the native one later)
//! can fill it the same way.
//!
//! Layout, all little-endian:
//!
//! ```text
//! 0   magic      "PERPFB01"
//! 8   u32        header size (64): pixels start here
//! 12  u32        format: 1 = 32-bit BGRX (blue first; the 4th byte unused)
//! 16  u64        capacity: bytes available for pixels
//! 24  u64        sequence: odd while the engine writes, then even again
//! 32  u32        width          36  u32  height
//! 40  u32        stride (bytes per row)
//! 44  u32        dirty x        48  u32  dirty y
//! 52  u32        dirty width    56  u32  dirty height
//! 60  u32        cursor serial: 0 while the guest draws its own pointer
//!                into the screen; changes with each new pointer shape
//! 64  pixels     capacity bytes
//! 64 + capacity  the guest's pointer, when the display has one (virtio-gpu):
//!     u32 width  u32 height  u32 hot spot x  u32 hot spot y
//!     then width × height 32-bit pixels, BGRA (straight alpha)
//! ```
//!
//! A reader copies the pixels between two reads of the sequence, and uses
//! them only if both reads are the same even number (a seqlock). A reader
//! that just wants to know whether to redraw compares the sequence with the
//! one it last drew. The pointer is read the same way; readers of older
//! files find a zero serial (the field was reserved) and no pointer.

use std::fs::{File, OpenOptions};
use std::io;
use std::os::unix::fs::OpenOptionsExt;
use std::path::Path;
use std::sync::atomic::{AtomicU64, Ordering};

pub const MAGIC: &[u8; 8] = b"PERPFB01";
pub const HEADER_SIZE: usize = 64;
/// 32-bit pixels, bytes in the order blue, green, red, unused.
pub const FORMAT_BGRX: u32 = 1;
/// The largest screen the file has room for (sparse, so unused room costs
/// nothing): 8K.
pub const MAX_WIDTH: u32 = 7680;
pub const MAX_HEIGHT: u32 = 4320;

const OFF_FORMAT: usize = 12;
const OFF_CAPACITY: usize = 16;
const OFF_SEQUENCE: usize = 24;
const OFF_WIDTH: usize = 32;
const OFF_HEIGHT: usize = 36;
const OFF_STRIDE: usize = 40;
const OFF_DIRTY: usize = 44;
const OFF_CURSOR_SERIAL: usize = 60;
/// The biggest pointer the file has room for (Windows' are 32 to 64 pixels,
/// up to 256 at its largest pointer size).
pub const MAX_CURSOR: u32 = 256;
const CURSOR_HEADER: usize = 16;
const CURSOR_ROOM: usize = CURSOR_HEADER + (MAX_CURSOR * MAX_CURSOR * 4) as usize;
const CAPACITY: usize = MAX_WIDTH as usize * MAX_HEIGHT as usize * 4;

/// A rectangle of the screen.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Rect {
    pub x: u32,
    pub y: u32,
    pub width: u32,
    pub height: u32,
}

impl Rect {
    fn union(self, other: Rect) -> Rect {
        if self.width == 0 || self.height == 0 {
            return other;
        }
        let x = self.x.min(other.x);
        let y = self.y.min(other.y);
        let right = (self.x + self.width).max(other.x + other.width);
        let bottom = (self.y + self.height).max(other.y + other.height);
        Rect {
            x,
            y,
            width: right - x,
            height: bottom - y,
        }
    }
}

/// A mapping of the file, read-write for the engine, read-only for readers.
struct Mapping {
    ptr: *mut u8,
    len: usize,
}

// SAFETY: the mapping is plain memory shared between processes; access is
// coordinated by the sequence number, and Rust-side writers hold &mut.
unsafe impl Send for Mapping {}
unsafe impl Sync for Mapping {}

impl Mapping {
    fn new(file: &File, len: usize, writable: bool) -> io::Result<Self> {
        use std::os::fd::AsRawFd;
        let prot = if writable {
            libc::PROT_READ | libc::PROT_WRITE
        } else {
            libc::PROT_READ
        };
        // SAFETY: mapping a file we hold open, with its own length.
        let ptr = unsafe {
            libc::mmap(
                std::ptr::null_mut(),
                len,
                prot,
                libc::MAP_SHARED,
                file.as_raw_fd(),
                0,
            )
        };
        if ptr == libc::MAP_FAILED {
            return Err(io::Error::last_os_error());
        }
        Ok(Self {
            ptr: ptr.cast(),
            len,
        })
    }

    fn u32_at(&self, off: usize) -> u32 {
        // SAFETY: inside the header, which is within the mapping.
        u32::from_le(unsafe { std::ptr::read_volatile(self.ptr.add(off).cast::<u32>()) })
    }

    fn set_u32(&self, off: usize, v: u32) {
        // SAFETY: as above; only the writer calls this.
        unsafe { std::ptr::write_volatile(self.ptr.add(off).cast::<u32>(), v.to_le()) }
    }

    fn sequence(&self) -> &AtomicU64 {
        // SAFETY: 8-aligned (the mapping is page-aligned) and inside the
        // header; AtomicU64 has the same layout as u64.
        unsafe { &*self.ptr.add(OFF_SEQUENCE).cast::<AtomicU64>() }
    }
}

impl Drop for Mapping {
    fn drop(&mut self) {
        // SAFETY: unmapping what `new` mapped.
        unsafe { libc::munmap(self.ptr.cast(), self.len) };
    }
}

/// The engine's side: owns the file and writes the screen into it.
pub struct FramebufferWriter {
    map: Mapping,
    width: u32,
    height: u32,
    dirty: Rect,
}

impl FramebufferWriter {
    /// Makes (or empties) the file at `path`, private to this user.
    pub fn create(path: &Path) -> io::Result<Self> {
        let _ = std::fs::remove_file(path);
        let file = OpenOptions::new()
            .read(true)
            .write(true)
            .create_new(true)
            .mode(0o600)
            .open(path)?;
        let capacity = CAPACITY;
        let len = HEADER_SIZE + capacity + CURSOR_ROOM;
        file.set_len(len as u64)?;
        let map = Mapping::new(&file, len, true)?;
        // SAFETY: the header is within the mapping.
        unsafe { std::ptr::copy_nonoverlapping(MAGIC.as_ptr(), map.ptr, MAGIC.len()) };
        map.set_u32(8, HEADER_SIZE as u32);
        map.set_u32(OFF_FORMAT, FORMAT_BGRX);
        // SAFETY: as above.
        unsafe {
            std::ptr::write_volatile(
                map.ptr.add(OFF_CAPACITY).cast::<u64>(),
                (capacity as u64).to_le(),
            )
        };
        Ok(Self {
            map,
            width: 0,
            height: 0,
            dirty: Rect::default(),
        })
    }

    pub fn size(&self) -> (u32, u32) {
        (self.width, self.height)
    }

    /// Starts a change: readers wait until [`Self::end`].
    pub fn begin(&mut self) {
        self.map.sequence().fetch_add(1, Ordering::AcqRel);
        // The odd sequence must be visible before any pixel written after
        // it (a seqlock writer's fence); the pixels are plain stores.
        std::sync::atomic::fence(Ordering::Release);
        self.dirty = Rect::default();
    }

    /// Ends a change and publishes it.
    pub fn end(&mut self) {
        let d = self.dirty;
        for (i, v) in [d.x, d.y, d.width, d.height].into_iter().enumerate() {
            self.map.set_u32(OFF_DIRTY + 4 * i, v);
        }
        self.map.sequence().fetch_add(1, Ordering::AcqRel);
    }

    /// A new screen size (clamped to the maximum); the whole screen is dirty.
    pub fn resize(&mut self, width: u32, height: u32) {
        self.width = width.min(MAX_WIDTH);
        self.height = height.min(MAX_HEIGHT);
        self.map.set_u32(OFF_WIDTH, self.width);
        self.map.set_u32(OFF_HEIGHT, self.height);
        self.map.set_u32(OFF_STRIDE, self.width * 4);
        self.dirty = Rect {
            x: 0,
            y: 0,
            width: self.width,
            height: self.height,
        };
    }

    /// Rows of BGRX pixels for `rect`, `rect.width * 4` bytes each; parts
    /// outside the screen are dropped.
    pub fn write(&mut self, rect: Rect, pixels: &[u8]) {
        let src_stride = rect.width as usize * 4;
        if rect.x >= self.width || rect.y >= self.height || src_stride == 0 {
            return;
        }
        let w = rect.width.min(self.width - rect.x) as usize;
        let h = rect.height.min(self.height - rect.y) as usize;
        let stride = self.width as usize * 4;
        for row in 0..h {
            let src = &pixels[row * src_stride..row * src_stride + w * 4];
            let off = HEADER_SIZE + (rect.y as usize + row) * stride + rect.x as usize * 4;
            // SAFETY: off + w*4 is within width*height*4 <= capacity.
            unsafe { std::ptr::copy_nonoverlapping(src.as_ptr(), self.map.ptr.add(off), w * 4) };
        }
        self.dirty = self.dirty.union(Rect {
            x: rect.x,
            y: rect.y,
            width: w as u32,
            height: h as u32,
        });
    }

    /// The guest's pointer: `width` × `height` BGRA pixels (straight alpha),
    /// the hot spot at (`hot_x`, `hot_y`). Call between [`Self::begin`] and
    /// [`Self::end`]. Bigger than [`MAX_CURSOR`] or empty: ignored.
    pub fn set_cursor(&mut self, width: u32, height: u32, hot_x: u32, hot_y: u32, pixels: &[u8]) {
        let len = width as usize * height as usize * 4;
        if width == 0 || height == 0 || width > MAX_CURSOR || height > MAX_CURSOR {
            return;
        }
        if pixels.len() < len {
            return;
        }
        let base = HEADER_SIZE + CAPACITY;
        for (i, v) in [width, height, hot_x.min(width - 1), hot_y.min(height - 1)]
            .into_iter()
            .enumerate()
        {
            self.map.set_u32(base + 4 * i, v);
        }
        // SAFETY: len <= MAX_CURSOR² × 4, the room after the cursor header.
        unsafe {
            std::ptr::copy_nonoverlapping(
                pixels.as_ptr(),
                self.map.ptr.add(base + CURSOR_HEADER),
                len,
            )
        };
        let serial = self.map.u32_at(OFF_CURSOR_SERIAL).wrapping_add(1).max(1);
        self.map.set_u32(OFF_CURSOR_SERIAL, serial);
    }

    /// Copies a rectangle of the screen to another place (VNC CopyRect).
    pub fn copy_within(&mut self, from_x: u32, from_y: u32, to: Rect) {
        let (w, h) = (self.width, self.height);
        if to.x + to.width > w
            || to.y + to.height > h
            || from_x + to.width > w
            || from_y + to.height > h
        {
            return;
        }
        let mut rows = vec![0u8; to.width as usize * 4 * to.height as usize];
        let stride = w as usize * 4;
        for row in 0..to.height as usize {
            let off = HEADER_SIZE + (from_y as usize + row) * stride + from_x as usize * 4;
            let dst = &mut rows[row * to.width as usize * 4..(row + 1) * to.width as usize * 4];
            // SAFETY: within the screen, checked above.
            unsafe {
                std::ptr::copy_nonoverlapping(self.map.ptr.add(off), dst.as_mut_ptr(), dst.len())
            };
        }
        self.write(to, &rows);
    }
}

/// A snapshot of the screen.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Frame {
    pub sequence: u64,
    pub width: u32,
    pub height: u32,
    /// BGRX, `width * 4` bytes per row.
    pub pixels: Vec<u8>,
}

/// The guest's pointer (see [`FramebufferWriter::set_cursor`]).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Cursor {
    pub serial: u32,
    pub width: u32,
    pub height: u32,
    pub hot_x: u32,
    pub hot_y: u32,
    /// BGRA, straight alpha, `width * 4` bytes per row.
    pub pixels: Vec<u8>,
}

/// The reader's side (tests and tools; the app reads the file in Swift).
pub struct FramebufferReader {
    map: Mapping,
}

impl FramebufferReader {
    pub fn open(path: &Path) -> io::Result<Self> {
        let file = File::open(path)?;
        let len = file.metadata()?.len() as usize;
        if len < HEADER_SIZE {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "not a framebuffer",
            ));
        }
        let map = Mapping::new(&file, len, false)?;
        // SAFETY: at least HEADER_SIZE bytes are mapped.
        let magic = unsafe { std::slice::from_raw_parts(map.ptr, 8) };
        if magic != MAGIC {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "not a framebuffer",
            ));
        }
        Ok(Self { map })
    }

    pub fn sequence(&self) -> u64 {
        self.map.sequence().load(Ordering::Acquire)
    }

    /// The screen's size now (0×0 before the first frame).
    pub fn size(&self) -> (u32, u32) {
        (self.map.u32_at(OFF_WIDTH), self.map.u32_at(OFF_HEIGHT))
    }

    /// The guest's pointer, or None while it draws its own into the screen.
    pub fn cursor(&self) -> Option<Cursor> {
        let base = HEADER_SIZE + CAPACITY;
        if self.map.len < base + CURSOR_ROOM {
            return None;
        }
        loop {
            let before = self.sequence();
            if before % 2 == 1 {
                std::thread::yield_now();
                continue;
            }
            let serial = self.map.u32_at(OFF_CURSOR_SERIAL);
            let [width, height, hot_x, hot_y] = [0, 1, 2, 3].map(|i| self.map.u32_at(base + 4 * i));
            let len = width.min(MAX_CURSOR) as usize * height.min(MAX_CURSOR) as usize * 4;
            let mut pixels = vec![0u8; len];
            // SAFETY: len is within the pointer's room.
            unsafe {
                std::ptr::copy_nonoverlapping(
                    self.map.ptr.add(base + CURSOR_HEADER),
                    pixels.as_mut_ptr(),
                    len,
                )
            };
            std::sync::atomic::fence(Ordering::Acquire);
            if self.sequence() == before {
                return (serial != 0 && len > 0).then_some(Cursor {
                    serial,
                    width,
                    height,
                    hot_x,
                    hot_y,
                    pixels,
                });
            }
        }
    }

    /// A consistent copy of the screen, or None if it has no size yet.
    pub fn frame(&self) -> Option<Frame> {
        loop {
            let before = self.sequence();
            if before % 2 == 1 {
                std::thread::yield_now();
                continue;
            }
            let width = self.map.u32_at(OFF_WIDTH);
            let height = self.map.u32_at(OFF_HEIGHT);
            let len = (width as usize * height as usize * 4).min(self.map.len - HEADER_SIZE);
            let mut pixels = vec![0u8; len];
            // SAFETY: len is within the mapping.
            unsafe {
                std::ptr::copy_nonoverlapping(
                    self.map.ptr.add(HEADER_SIZE),
                    pixels.as_mut_ptr(),
                    len,
                )
            };
            std::sync::atomic::fence(Ordering::Acquire);
            if self.sequence() == before {
                return (width > 0 && height > 0).then_some(Frame {
                    sequence: before,
                    width,
                    height,
                    pixels,
                });
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn writes_and_reads_a_screen() {
        let tmp = tempfile::tempdir().unwrap();
        let path = tmp.path().join("screen.fb");
        let mut w = FramebufferWriter::create(&path).unwrap();
        let r = FramebufferReader::open(&path).unwrap();
        assert_eq!(r.frame(), None);
        assert_eq!(
            std::fs::metadata(&path).unwrap().permissions().mode() & 0o777,
            0o600
        );

        w.begin();
        w.resize(4, 2);
        w.write(
            Rect {
                x: 1,
                y: 1,
                width: 2,
                height: 1,
            },
            &[1, 2, 3, 0, 4, 5, 6, 0],
        );
        w.end();
        let f = r.frame().unwrap();
        assert_eq!((f.width, f.height, f.sequence), (4, 2, 2));
        assert_eq!(&f.pixels[16 + 4..16 + 12], &[1, 2, 3, 0, 4, 5, 6, 0]);
        assert!(f.pixels[..16].iter().all(|b| *b == 0));

        // Off-screen parts are dropped; copies move pixels.
        w.begin();
        w.write(
            Rect {
                x: 3,
                y: 0,
                width: 2,
                height: 1,
            },
            &[9; 8],
        );
        w.copy_within(
            1,
            1,
            Rect {
                x: 0,
                y: 0,
                width: 2,
                height: 1,
            },
        );
        w.end();
        let f = r.frame().unwrap();
        assert_eq!(f.sequence, 4);
        assert_eq!(&f.pixels[..8], &[1, 2, 3, 0, 4, 5, 6, 0]);
        assert_eq!(&f.pixels[12..16], &[9, 9, 9, 9]);

        // The header says where it changed.
        assert_eq!(r.map.u32_at(OFF_DIRTY), 0);
        assert_eq!(r.map.u32_at(OFF_DIRTY + 8), 4);
        assert!(FramebufferReader::open(&tmp.path().join("nope")).is_err());
    }

    #[test]
    fn carries_the_guests_pointer() {
        let tmp = tempfile::tempdir().unwrap();
        let path = tmp.path().join("screen.fb");
        let mut w = FramebufferWriter::create(&path).unwrap();
        let r = FramebufferReader::open(&path).unwrap();
        // Until the guest has a pointer of its own, it draws one.
        assert_eq!(r.cursor(), None);

        let arrow: Vec<u8> = (0..2 * 3 * 4).map(|i| i as u8).collect();
        w.begin();
        w.set_cursor(2, 3, 1, 9, &arrow);
        w.end();
        let c = r.cursor().unwrap();
        // The hot spot stays inside the pointer.
        assert_eq!(
            (c.serial, c.width, c.height, c.hot_x, c.hot_y),
            (1, 2, 3, 1, 2)
        );
        assert_eq!(c.pixels, arrow);
        assert_eq!(r.sequence(), 2);

        // Each new shape has a new serial; impossible ones are ignored.
        w.begin();
        w.set_cursor(1, 1, 0, 0, &[1, 2, 3, 4]);
        w.set_cursor(MAX_CURSOR + 1, 1, 0, 0, &[0; 4 * (MAX_CURSOR as usize + 1)]);
        w.set_cursor(0, 0, 0, 0, &[]);
        w.set_cursor(2, 2, 0, 0, &[0; 4]);
        w.end();
        let c = r.cursor().unwrap();
        assert_eq!((c.serial, c.width, c.height), (2, 1, 1));
        assert_eq!(c.pixels, [1, 2, 3, 4]);
    }

    use std::os::unix::fs::PermissionsExt;
}
