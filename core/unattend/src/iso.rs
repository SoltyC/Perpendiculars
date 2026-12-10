// Copyright 2026 The Perpendiculars Authors
// SPDX-License-Identifier: Apache-2.0

//! Looks inside ISO images: mounted with `hdiutil` on macOS, read with
//! `xorriso` elsewhere.

use std::path::{Path, PathBuf};
use std::process::Command;

use crate::drivers::{DriverError, which};

/// Every file in the image, as `/dir/file` paths.
pub fn list_files(iso: &Path) -> Result<Vec<String>, DriverError> {
    if cfg!(target_os = "macos") {
        let mount = crate::drivers::MountedIso::attach(iso)?;
        let mut out = Vec::new();
        walk(mount.path(), mount.path(), &mut out);
        Ok(out)
    } else if which("xorriso").is_some() {
        let out = Command::new("xorriso")
            .args(["-abort_on", "NEVER", "-indev"])
            .arg(iso)
            .args(["-find", "/", "-type", "f"])
            .output()
            .map_err(|source| DriverError::Io {
                context: "running xorriso".into(),
                source,
            })?;
        if !out.status.success() {
            return Err(DriverError::Tool {
                tool: "xorriso",
                detail: String::from_utf8_lossy(&out.stderr).into(),
            });
        }
        Ok(String::from_utf8_lossy(&out.stdout)
            .lines()
            .filter_map(|l| {
                l.trim()
                    .strip_prefix('\'')
                    .and_then(|l| l.strip_suffix('\''))
                    .map(str::to_string)
            })
            .collect())
    } else {
        Err(DriverError::NoIsoTool)
    }
}

fn walk(root: &Path, dir: &Path, out: &mut Vec<String>) {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    for e in entries.flatten() {
        let p: PathBuf = e.path();
        match e.file_type() {
            Ok(t) if t.is_dir() => walk(root, &p, out),
            Ok(t) if t.is_file() => {
                if let Ok(rel) = p.strip_prefix(root) {
                    out.push(format!("/{}", rel.to_string_lossy()));
                }
            }
            _ => {}
        }
    }
}

/// What an ISO looks like, as far as Windows on Apple silicon cares.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WindowsIsoKind {
    /// ARM64 boot loader and an install image: good.
    Arm64,
    /// An x64 (Intel/AMD) Windows ISO: will not boot on Apple silicon.
    X64,
    /// Not recognisably a Windows installer.
    Unknown,
}

pub fn classify_windows_iso(files: &[String]) -> WindowsIsoKind {
    let has = |p: &str| files.iter().any(|f| f.eq_ignore_ascii_case(p));
    let install_image =
        has("/sources/install.wim") || has("/sources/install.esd") || has("/sources/install.swm");
    if has("/efi/boot/bootaa64.efi") && install_image {
        WindowsIsoKind::Arm64
    } else if has("/efi/boot/bootx64.efi") && install_image {
        WindowsIsoKind::X64
    } else {
        WindowsIsoKind::Unknown
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn v(items: &[&str]) -> Vec<String> {
        items.iter().map(|s| s.to_string()).collect()
    }

    #[test]
    fn classifies() {
        assert_eq!(
            classify_windows_iso(&v(&["/EFI/BOOT/BOOTAA64.EFI", "/sources/install.wim"])),
            WindowsIsoKind::Arm64
        );
        assert_eq!(
            classify_windows_iso(&v(&["/efi/boot/bootx64.efi", "/sources/install.esd"])),
            WindowsIsoKind::X64
        );
        assert_eq!(
            classify_windows_iso(&v(&["/readme.txt"])),
            WindowsIsoKind::Unknown
        );
    }

    #[test]
    fn lists_iso_files() {
        if cfg!(target_os = "macos") || which("xorriso").is_none() {
            return;
        }
        let tmp = tempfile::tempdir().unwrap();
        let src = tmp.path().join("src");
        std::fs::create_dir_all(src.join("efi/boot")).unwrap();
        std::fs::create_dir_all(src.join("sources")).unwrap();
        std::fs::write(src.join("efi/boot/bootaa64.efi"), "x").unwrap();
        std::fs::write(src.join("sources/install.wim"), "x").unwrap();
        let iso = tmp.path().join("win.iso");
        assert!(
            Command::new("xorriso")
                .args(["-as", "mkisofs", "-quiet", "-J", "-R", "-o"])
                .arg(&iso)
                .arg(&src)
                .status()
                .unwrap()
                .success()
        );
        let files = list_files(&iso).unwrap();
        assert_eq!(
            classify_windows_iso(&files),
            WindowsIsoKind::Arm64,
            "{files:?}"
        );
    }
}
