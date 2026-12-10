// Copyright 2026 The Perpendiculars Authors
// SPDX-License-Identifier: Apache-2.0

//! Extracts the ARM64 Windows 11 drivers Perpendiculars needs from the
//! virtio-win ISO (Fedora virtio-win project).
//!
//! The ISO lays drivers out as `<Driver>/<windows version>/<arch>/`, e.g.
//! `NetKVM/w11/ARM64/netkvm.inf`. Names are matched case-insensitively.

use std::io;
use std::path::{Path, PathBuf};
use std::process::Command;

/// Drivers we want, with what each one is for.
pub const WANTED: &[(&str, &str)] = &[
    ("NetKVM", "network (virtio-net)"),
    ("vioserial", "guest tools channel (virtio-serial)"),
    ("Balloon", "returning unused memory to macOS"),
    ("viorng", "random numbers (virtio-rng)"),
    ("viostor", "fast disk (virtio-blk)"),
    ("viogpudo", "display resizing (virtio-gpu)"),
    ("viofs", "shared folders (virtio-fs)"),
];

#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct DriverReport {
    /// Drivers copied, by name.
    pub found: Vec<String>,
    /// Drivers with no ARM64 Windows 11 build on this ISO.
    pub missing: Vec<String>,
}

#[derive(Debug, thiserror::Error)]
pub enum DriverError {
    #[error("no tool to read ISO images: install xorriso (Linux) or run on macOS (hdiutil)")]
    NoIsoTool,
    #[error("{tool} failed: {detail}")]
    Tool { tool: &'static str, detail: String },
    #[error("{context}: {source}")]
    Io { context: String, source: io::Error },
}

fn io_ctx(context: impl Into<String>) -> impl FnOnce(io::Error) -> DriverError {
    let context = context.into();
    move |source| DriverError::Io { context, source }
}

/// Copies every wanted driver's `w11/ARM64` folder from `iso` into
/// `dest/<Driver>/`.
pub fn extract_from_iso(iso: &Path, dest: &Path) -> Result<DriverReport, DriverError> {
    if cfg!(target_os = "macos") {
        let mount = MountedIso::attach(iso)?;
        copy_from_tree(mount.path(), dest)
    } else if which("xorriso").is_some() {
        extract_with_xorriso(iso, dest)
    } else {
        Err(DriverError::NoIsoTool)
    }
}

/// Copies drivers from an already mounted or extracted virtio-win tree.
pub fn copy_from_tree(root: &Path, dest: &Path) -> Result<DriverReport, DriverError> {
    let mut report = DriverReport::default();
    for (name, _) in WANTED {
        match find_ci(root, &[name, "w11", "ARM64"]) {
            Some(src) => {
                copy_dir(&src, &dest.join(name))?;
                report.found.push(name.to_string());
            }
            None => report.missing.push(name.to_string()),
        }
    }
    Ok(report)
}

/// Follows `parts` below `root`, matching each name case-insensitively.
fn find_ci(root: &Path, parts: &[&str]) -> Option<PathBuf> {
    let mut cur = root.to_path_buf();
    for part in parts {
        let entry = std::fs::read_dir(&cur)
            .ok()?
            .filter_map(Result::ok)
            .find(|e| {
                e.file_name().to_string_lossy().eq_ignore_ascii_case(part) && e.path().is_dir()
            })?;
        cur = entry.path();
    }
    Some(cur)
}

pub(crate) fn copy_dir(src: &Path, dest: &Path) -> Result<(), DriverError> {
    std::fs::create_dir_all(dest).map_err(io_ctx(format!("creating {}", dest.display())))?;
    for entry in std::fs::read_dir(src).map_err(io_ctx(format!("reading {}", src.display())))? {
        let entry = entry.map_err(io_ctx(format!("reading {}", src.display())))?;
        let from = entry.path();
        let to = dest.join(entry.file_name());
        let ty = entry
            .file_type()
            .map_err(io_ctx(format!("reading {}", from.display())))?;
        if ty.is_dir() {
            copy_dir(&from, &to)?;
        } else if ty.is_file() {
            std::fs::copy(&from, &to).map_err(io_ctx(format!("copying {}", from.display())))?;
            // Files from read-only media keep read-only permissions; make the
            // copies writable so staging folders can be cleaned up.
            let mut perms = std::fs::metadata(&to)
                .map_err(io_ctx(format!("reading {}", to.display())))?
                .permissions();
            #[allow(clippy::permissions_set_readonly_false)]
            perms.set_readonly(false);
            let _ = std::fs::set_permissions(&to, perms);
        }
    }
    Ok(())
}

fn extract_with_xorriso(iso: &Path, dest: &Path) -> Result<DriverReport, DriverError> {
    // List every ARM64 directory, then extract the w11 ones we want.
    let out = Command::new("xorriso")
        .args([
            "-abort_on",
            "NEVER",
            "-return_with",
            "FAILURE",
            "32",
            "-indev",
        ])
        .arg(iso)
        .args(["-find", "/", "-type", "d", "-name", "*"])
        .output()
        .map_err(io_ctx("running xorriso"))?;
    if !out.status.success() {
        return Err(DriverError::Tool {
            tool: "xorriso",
            detail: String::from_utf8_lossy(&out.stderr).into(),
        });
    }
    let dirs: Vec<String> = String::from_utf8_lossy(&out.stdout)
        .lines()
        .filter_map(|l| {
            l.trim()
                .strip_prefix('\'')
                .and_then(|l| l.strip_suffix('\''))
                .map(str::to_string)
        })
        .collect();

    let mut report = DriverReport::default();
    for (name, _) in WANTED {
        let wanted = format!("/{name}/w11/ARM64");
        match dirs.iter().find(|d| d.eq_ignore_ascii_case(&wanted)) {
            Some(path) => {
                let target = dest.join(name);
                std::fs::create_dir_all(dest)
                    .map_err(io_ctx(format!("creating {}", dest.display())))?;
                let status = Command::new("xorriso")
                    .args(["-osirrox", "on", "-indev"])
                    .arg(iso)
                    .args(["-extract", path])
                    .arg(&target)
                    .output()
                    .map_err(io_ctx("running xorriso"))?;
                if !status.status.success() {
                    return Err(DriverError::Tool {
                        tool: "xorriso",
                        detail: String::from_utf8_lossy(&status.stderr).into(),
                    });
                }
                make_tree_writable(&target);
                report.found.push(name.to_string());
            }
            None => report.missing.push(name.to_string()),
        }
    }
    Ok(report)
}

fn make_tree_writable(dir: &Path) {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let Ok(meta) = std::fs::metadata(dir) else {
            return;
        };
        let mode = meta.permissions().mode() | 0o200 | if meta.is_dir() { 0o700 } else { 0 };
        let _ = std::fs::set_permissions(dir, std::fs::Permissions::from_mode(mode));
        if meta.is_dir()
            && let Ok(entries) = std::fs::read_dir(dir)
        {
            for e in entries.flatten() {
                make_tree_writable(&e.path());
            }
        }
    }
}

/// Finds `tool` on `PATH`.
pub fn which(tool: &str) -> Option<PathBuf> {
    std::env::var_os("PATH")?
        .to_str()?
        .split(':')
        .map(|d| Path::new(d).join(tool))
        .find(|p| p.is_file())
}

/// An ISO attached with `hdiutil`, detached on drop.
pub(crate) struct MountedIso {
    mount_point: tempfile_dir::TempDir,
}

impl MountedIso {
    pub(crate) fn attach(iso: &Path) -> Result<Self, DriverError> {
        let mount_point = tempfile_dir::TempDir::new().map_err(io_ctx("creating mount point"))?;
        let out = Command::new("hdiutil")
            .args([
                "attach",
                "-readonly",
                "-nobrowse",
                "-noautoopen",
                "-mountpoint",
            ])
            .arg(mount_point.path())
            .arg(iso)
            .output()
            .map_err(io_ctx("running hdiutil"))?;
        if !out.status.success() {
            return Err(DriverError::Tool {
                tool: "hdiutil",
                detail: String::from_utf8_lossy(&out.stderr).into(),
            });
        }
        Ok(Self { mount_point })
    }

    pub(crate) fn path(&self) -> &Path {
        self.mount_point.path()
    }
}

impl Drop for MountedIso {
    fn drop(&mut self) {
        let _ = Command::new("hdiutil")
            .args(["detach", "-quiet"])
            .arg(self.mount_point.path())
            .status();
    }
}

/// Minimal temporary directory (avoids a runtime dependency on `tempfile`).
pub(crate) mod tempfile_dir {
    use std::path::{Path, PathBuf};

    pub struct TempDir(PathBuf);

    impl TempDir {
        pub fn new() -> std::io::Result<Self> {
            let base = std::env::temp_dir();
            for attempt in 0..100u32 {
                let nanos = std::time::SystemTime::now()
                    .duration_since(std::time::UNIX_EPOCH)
                    .map(|d| d.subsec_nanos())
                    .unwrap_or(0);
                let dir = base.join(format!("perp-{}-{nanos:x}-{attempt}", std::process::id()));
                match std::fs::create_dir(&dir) {
                    Ok(()) => return Ok(Self(dir)),
                    Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => continue,
                    Err(e) => return Err(e),
                }
            }
            Err(std::io::Error::other(
                "could not create a temporary directory",
            ))
        }

        pub fn path(&self) -> &Path {
            &self.0
        }
    }

    impl Drop for TempDir {
        fn drop(&mut self) {
            // Only removes the (now empty) mount point; never recurses into a
            // still-mounted image.
            let _ = std::fs::remove_dir(&self.0);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fake_virtio_tree(root: &Path) {
        for (drv, arch) in [
            ("NetKVM", "ARM64"),
            ("NetKVM", "amd64"),
            ("vioserial", "ARM64"),
            ("Balloon", "amd64"),
        ] {
            let dir = root.join(drv).join("w11").join(arch);
            std::fs::create_dir_all(&dir).unwrap();
            std::fs::write(
                dir.join(format!("{}.inf", drv.to_lowercase())),
                "[Version]\n",
            )
            .unwrap();
        }
        // Lower-case variant to check case-insensitive matching.
        let dir = root.join("viorng").join("W11").join("arm64");
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("viorng.inf"), "[Version]\n").unwrap();
    }

    #[test]
    fn copies_arm64_drivers_from_tree() {
        let tmp = tempfile::tempdir().unwrap();
        let src = tmp.path().join("iso");
        let dest = tmp.path().join("out");
        fake_virtio_tree(&src);
        let report = copy_from_tree(&src, &dest).unwrap();
        assert_eq!(report.found, vec!["NetKVM", "vioserial", "viorng"]);
        assert!(report.missing.contains(&"Balloon".to_string()));
        assert!(dest.join("NetKVM/netkvm.inf").is_file());
        assert!(!dest.join("NetKVM/amd64").exists());
        assert!(dest.join("viorng/viorng.inf").is_file());
    }

    #[test]
    fn extracts_from_real_iso_with_xorriso() {
        if cfg!(target_os = "macos") || which("xorriso").is_none() {
            eprintln!("skipping: xorriso not installed");
            return;
        }
        let tmp = tempfile::tempdir().unwrap();
        let src = tmp.path().join("iso-src");
        fake_virtio_tree(&src);
        let iso = tmp.path().join("virtio-win.iso");
        let st = Command::new("xorriso")
            .args(["-as", "mkisofs", "-quiet", "-J", "-R", "-o"])
            .arg(&iso)
            .arg(&src)
            .status()
            .unwrap();
        assert!(st.success());
        let dest = tmp.path().join("out");
        let report = extract_from_iso(&iso, &dest).unwrap();
        assert_eq!(report.found, vec!["NetKVM", "vioserial", "viorng"]);
        assert!(dest.join("NetKVM/netkvm.inf").is_file());
        assert!(dest.join("viorng/viorng.inf").is_file());
    }
}
