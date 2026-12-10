// Copyright 2026 The Perpendiculars Authors
// SPDX-License-Identifier: Apache-2.0

//! Copying VM files cheaply.
//!
//! On APFS `clonefile` makes a copy-on-write clone: a 128 GB disk is copied
//! at once and the two files share blocks until one of them changes. Linux
//! filesystems that can do the same (Btrfs, XFS) are asked through
//! `FICLONE`. Anywhere else the file is copied, skipping holes and blocks of
//! zeros so a sparse disk stays sparse.

use std::fs::{self, File, OpenOptions};
use std::io::{self, Read, Seek, SeekFrom, Write};
use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
use std::path::Path;

/// How a file was copied.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CopyKind {
    /// Copy-on-write clone: instant, shares space until changed.
    Cloned,
    /// Ordinary copy of the data (holes kept).
    Copied,
}

/// Copies `src` to `dst`, which must not exist. Clones when the filesystem
/// can, otherwise makes a sparse copy. Keeps the file's permission bits.
pub fn clone_file(src: &Path, dst: &Path) -> io::Result<CopyKind> {
    if fs::symlink_metadata(dst).is_ok() {
        return Err(io::Error::new(
            io::ErrorKind::AlreadyExists,
            format!("{} already exists", dst.display()),
        ));
    }
    if std::env::var_os("PERP_NO_CLONEFILE").is_none() && try_clone(src, dst)? {
        return Ok(CopyKind::Cloned);
    }
    sparse_copy(src, dst)?;
    Ok(CopyKind::Copied)
}

/// Copies a folder tree (regular files and folders; anything else, such as
/// sockets, is skipped). `dst` must not exist.
pub fn clone_dir(src: &Path, dst: &Path) -> io::Result<CopyKind> {
    fs::create_dir(dst)?;
    let mode = fs::metadata(src)?.permissions().mode();
    fs::set_permissions(dst, fs::Permissions::from_mode(mode))?;
    let mut kind = CopyKind::Cloned;
    for entry in fs::read_dir(src)? {
        let entry = entry?;
        let ty = entry.file_type()?;
        let to = dst.join(entry.file_name());
        let k = if ty.is_dir() {
            clone_dir(&entry.path(), &to)?
        } else if ty.is_file() {
            clone_file(&entry.path(), &to)?
        } else {
            continue;
        };
        if k == CopyKind::Copied {
            kind = CopyKind::Copied;
        }
    }
    Ok(kind)
}

#[cfg(target_os = "macos")]
fn try_clone(src: &Path, dst: &Path) -> io::Result<bool> {
    use std::ffi::CString;
    use std::os::unix::ffi::OsStrExt;
    let s = CString::new(src.as_os_str().as_bytes())?;
    let d = CString::new(dst.as_os_str().as_bytes())?;
    // SAFETY: both are valid NUL-terminated paths.
    if unsafe { libc::clonefile(s.as_ptr(), d.as_ptr(), 0) } == 0 {
        return Ok(true);
    }
    let e = io::Error::last_os_error();
    match e.raw_os_error() {
        // Not APFS, or across volumes: fall back to copying.
        Some(libc::ENOTSUP) | Some(libc::EXDEV) => Ok(false),
        _ => Err(e),
    }
}

#[cfg(target_os = "linux")]
fn try_clone(src: &Path, dst: &Path) -> io::Result<bool> {
    use std::os::fd::AsRawFd;
    let from = File::open(src)?;
    let mode = from.metadata()?.permissions().mode();
    let to = OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(mode & 0o7777)
        .open(dst)?;
    // SAFETY: both descriptors are open; FICLONE takes the source fd.
    let r = unsafe { libc::ioctl(to.as_raw_fd(), libc::FICLONE, from.as_raw_fd()) };
    if r == 0 {
        return Ok(true);
    }
    drop(to);
    let _ = fs::remove_file(dst);
    Ok(false)
}

#[cfg(not(any(target_os = "macos", target_os = "linux")))]
fn try_clone(_src: &Path, _dst: &Path) -> io::Result<bool> {
    Ok(false)
}

const CHUNK: usize = 1 << 20;

/// Copies the data regions of `src`, leaving holes (and all-zero chunks)
/// unwritten, then sets the full length.
fn sparse_copy(src: &Path, dst: &Path) -> io::Result<()> {
    let mut from = File::open(src)?;
    let meta = from.metadata()?;
    let len = meta.len();
    let mut to = OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(meta.permissions().mode() & 0o7777)
        .open(dst)?;
    let result = (|| {
        let mut buf = vec![0u8; CHUNK];
        let mut pos = 0u64;
        while pos < len {
            let (data, hole) = match data_region(&from, pos)? {
                Some(r) => r,
                None => break,
            };
            let mut at = data;
            while at < hole.min(len) {
                let want = (hole.min(len) - at).min(CHUNK as u64) as usize;
                from.seek(SeekFrom::Start(at))?;
                from.read_exact(&mut buf[..want])?;
                if buf[..want].iter().any(|&b| b != 0) {
                    to.seek(SeekFrom::Start(at))?;
                    to.write_all(&buf[..want])?;
                }
                at += want as u64;
            }
            pos = hole;
        }
        to.set_len(len)?;
        to.sync_all()
    })();
    if result.is_err() {
        drop(to);
        let _ = fs::remove_file(dst);
    }
    result
}

/// The next data region at or after `pos`: `(start, end)`, or `None` when
/// only a hole is left. Filesystems without SEEK_DATA report the whole rest
/// of the file as data.
fn data_region(file: &File, pos: u64) -> io::Result<Option<(u64, u64)>> {
    use std::os::fd::AsRawFd;
    let fd = file.as_raw_fd();
    let len = file.metadata()?.len();
    // SAFETY: lseek on an open descriptor.
    let data = unsafe { libc::lseek(fd, pos as libc::off_t, libc::SEEK_DATA) };
    if data < 0 {
        let e = io::Error::last_os_error();
        return match e.raw_os_error() {
            Some(libc::ENXIO) => Ok(None),
            Some(libc::EINVAL) | Some(libc::ENOTSUP) => Ok(Some((pos, len))),
            _ => Err(e),
        };
    }
    // SAFETY: as above.
    let hole = unsafe { libc::lseek(fd, data, libc::SEEK_HOLE) };
    if hole < 0 {
        return Ok(Some((data as u64, len)));
    }
    Ok(Some((data as u64, hole as u64)))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::MetadataExt;

    fn sparse_file(path: &Path) {
        let mut f = File::create(path).unwrap();
        f.set_len(256 << 20).unwrap();
        f.seek(SeekFrom::Start(3 << 20)).unwrap();
        f.write_all(b"hello").unwrap();
        f.seek(SeekFrom::Start((200 << 20) + 17)).unwrap();
        f.write_all(&[7u8; 5000]).unwrap();
        fs::set_permissions(path, fs::Permissions::from_mode(0o600)).unwrap();
    }

    fn check_copy(src: &Path, dst: &Path) {
        assert_eq!(fs::read(src).unwrap(), fs::read(dst).unwrap());
        let m = fs::metadata(dst).unwrap();
        assert_eq!(m.permissions().mode() & 0o777, 0o600);
        // A 256 MiB file with ~5 KB of data must stay sparse.
        assert!(
            m.blocks() * 512 < 32 << 20,
            "{} bytes used",
            m.blocks() * 512
        );
    }

    #[test]
    fn clones_or_copies_a_sparse_file() {
        let tmp = tempfile::tempdir().unwrap();
        let src = tmp.path().join("disk.img");
        sparse_file(&src);
        let dst = tmp.path().join("copy.img");
        clone_file(&src, &dst).unwrap();
        check_copy(&src, &dst);
        let again = clone_file(&src, &dst).unwrap_err();
        assert_eq!(again.kind(), io::ErrorKind::AlreadyExists);
    }

    #[test]
    fn sparse_copy_keeps_holes() {
        let tmp = tempfile::tempdir().unwrap();
        let src = tmp.path().join("disk.img");
        sparse_file(&src);
        let dst = tmp.path().join("copy.img");
        sparse_copy(&src, &dst).unwrap();
        check_copy(&src, &dst);

        let empty = tmp.path().join("empty");
        File::create(&empty).unwrap();
        fs::set_permissions(&empty, fs::Permissions::from_mode(0o600)).unwrap();
        sparse_copy(&empty, &tmp.path().join("empty2")).unwrap();
        assert_eq!(fs::metadata(tmp.path().join("empty2")).unwrap().len(), 0);
    }

    #[test]
    fn copies_folders() {
        let tmp = tempfile::tempdir().unwrap();
        let src = tmp.path().join("tpm");
        fs::create_dir_all(src.join("sub")).unwrap();
        fs::write(src.join("tpm2-00.permall"), b"state").unwrap();
        fs::write(src.join("sub/x"), b"x").unwrap();
        let dst = tmp.path().join("tpm2");
        clone_dir(&src, &dst).unwrap();
        assert_eq!(fs::read(dst.join("tpm2-00.permall")).unwrap(), b"state");
        assert_eq!(fs::read(dst.join("sub/x")).unwrap(), b"x");
    }
}
