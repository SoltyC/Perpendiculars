// Copyright 2026 The Perpendiculars Authors
// SPDX-License-Identifier: Apache-2.0

//! Where Perpendiculars keeps VMs and runtime files.

use std::io;
use std::path::PathBuf;

/// Folder holding VM bundles.
///
/// `PERP_HOME` overrides it (tests, custom locations). Otherwise
/// `~/Library/Application Support/Perpendiculars/VMs` on macOS and
/// `$XDG_DATA_HOME/perpendiculars/vms` elsewhere.
pub fn library_dir() -> PathBuf {
    if let Some(dir) = std::env::var_os("PERP_HOME") {
        return PathBuf::from(dir).join("VMs");
    }
    let home = std::env::var_os("HOME")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("."));
    if cfg!(target_os = "macos") {
        home.join("Library/Application Support/Perpendiculars/VMs")
    } else {
        std::env::var_os("XDG_DATA_HOME")
            .map(PathBuf::from)
            .unwrap_or_else(|| home.join(".local/share"))
            .join("perpendiculars/vms")
    }
}

/// Where the app keeps what it downloads for VMs (the drivers ISO, and a
/// Windows ISO saved there): beside the VM library.
pub fn downloads_dir() -> PathBuf {
    let library = library_dir();
    library
        .parent()
        .map(|p| p.join("Downloads"))
        .unwrap_or_else(|| library.join("Downloads"))
}

/// Folder for sockets and pid files of running VMs.
///
/// Unix socket paths are limited to 104 bytes on macOS, and VM bundles live
/// under long paths, so sockets go in a short per-user folder instead:
/// `PERP_RUNTIME_DIR`, or `/tmp/perpendiculars-<uid>`. It is created with
/// mode 0700 and must be owned by the current user.
pub fn runtime_dir() -> io::Result<PathBuf> {
    let dir = match std::env::var_os("PERP_RUNTIME_DIR") {
        Some(d) => PathBuf::from(d),
        // SAFETY: getuid has no preconditions.
        None => PathBuf::from(format!("/tmp/perpendiculars-{}", unsafe { libc::getuid() })),
    };
    ensure_private_dir(&dir)?;
    // As the kernel sees it (`/tmp` is `/private/tmp` on a Mac), which is
    // what sandbox profiles name.
    std::fs::canonicalize(&dir)
}

#[cfg(unix)]
pub fn ensure_private_dir(dir: &std::path::Path) -> io::Result<()> {
    use std::os::unix::fs::{DirBuilderExt, MetadataExt, PermissionsExt};
    match std::fs::DirBuilder::new()
        .recursive(true)
        .mode(0o700)
        .create(dir)
    {
        Ok(()) => {}
        Err(e) if e.kind() == io::ErrorKind::AlreadyExists => {}
        Err(e) => return Err(e),
    }
    let meta = std::fs::symlink_metadata(dir)?;
    // SAFETY: getuid has no preconditions.
    let uid = unsafe { libc::getuid() };
    if !meta.is_dir() || meta.uid() != uid {
        return Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            format!("{} is not a directory owned by you", dir.display()),
        ));
    }
    if meta.permissions().mode() & 0o077 != 0 {
        std::fs::set_permissions(dir, std::fs::Permissions::from_mode(0o700))?;
    }
    Ok(())
}

/// Free bytes on the volume holding `path` (or its nearest existing
/// parent), as an unprivileged process may use them.
#[cfg(unix)]
pub fn free_space(path: &std::path::Path) -> Option<u64> {
    use std::ffi::CString;
    use std::os::unix::ffi::OsStrExt;
    let existing = path.ancestors().find(|p| p.exists())?;
    let c = CString::new(existing.as_os_str().as_bytes()).ok()?;
    // SAFETY: statvfs fills the struct for a valid path.
    let mut st: libc::statvfs = unsafe { std::mem::zeroed() };
    if unsafe { libc::statvfs(c.as_ptr(), &mut st) } != 0 {
        return None;
    }
    #[allow(clippy::unnecessary_cast)] // the field types differ between systems
    Some(st.f_bavail as u64 * st.f_frsize as u64)
}

#[cfg(all(test, unix))]
mod free_space_tests {
    #[test]
    fn measures_an_existing_parent() {
        let tmp = tempfile::tempdir().unwrap();
        let here = super::free_space(tmp.path()).unwrap();
        assert!(here > 0);
        // A path that doesn't exist yet: its volume.
        assert!(super::free_space(&tmp.path().join("not/yet")).is_some());
    }
}
