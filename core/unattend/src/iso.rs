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

/// Reads one file from the image; `path` as [`list_files`] gives it.
pub fn read_file(iso: &Path, path: &str) -> Result<Vec<u8>, DriverError> {
    if cfg!(target_os = "macos") {
        let mount = crate::drivers::MountedIso::attach(iso)?;
        let file = mount.path().join(path.trim_start_matches('/'));
        std::fs::read(&file).map_err(|source| DriverError::Io {
            context: format!("reading {path} in the image"),
            source,
        })
    } else if which("xorriso").is_some() {
        let tmp =
            crate::drivers::tempfile_dir::TempDir::new().map_err(|source| DriverError::Io {
                context: "creating a temporary folder".into(),
                source,
            })?;
        let target = tmp.path().join("file");
        let out = Command::new("xorriso")
            .args(["-osirrox", "on", "-indev"])
            .arg(iso)
            .args(["-extract", path])
            .arg(&target)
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
        let bytes = std::fs::read(&target).map_err(|source| DriverError::Io {
            context: format!("reading {path} from the image"),
            source,
        });
        let _ = std::fs::remove_file(&target); // the folder goes on drop
        bytes
    } else {
        Err(DriverError::NoIsoTool)
    }
}

/// The display languages a Windows installer carries, from its
/// `sources/lang.ini`, as tags like `en-US`.
pub fn ui_languages(lang_ini: &str) -> Vec<String> {
    let mut in_section = false;
    let mut out = Vec::new();
    for line in lang_ini.lines().map(str::trim) {
        if line.starts_with('[') {
            in_section = line.eq_ignore_ascii_case("[Available UI Languages]");
        } else if in_section && let Some((tag, _)) = line.split_once('=') {
            out.push(normalize_tag(tag.trim()));
        }
    }
    out
}

/// `zh-hans-cn` → `zh-Hans-CN`.
fn normalize_tag(tag: &str) -> String {
    tag.split('-')
        .enumerate()
        .map(|(i, part)| match (i, part.len()) {
            (0, _) => part.to_ascii_lowercase(),
            (_, 2) => part.to_ascii_uppercase(),
            (_, 4) => {
                let mut p = part.to_ascii_lowercase();
                p[..1].make_ascii_uppercase();
                p
            }
            _ => part.to_string(),
        })
        .collect::<Vec<_>>()
        .join("-")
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

/// What an ISO is, for setting up a VM.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum IsoKind {
    /// A Windows 11 installer for ARM64: what a VM installs from.
    WindowsArm64,
    /// A Windows installer for Intel/AMD: no use on Apple silicon.
    WindowsX64,
    /// Fedora's virtio-win, with the ARM64 Windows 11 network driver.
    VirtioWin,
    /// Anything else.
    Other,
}

impl IsoKind {
    pub fn slug(self) -> &'static str {
        match self {
            IsoKind::WindowsArm64 => "windows-arm64",
            IsoKind::WindowsX64 => "windows-x64",
            IsoKind::VirtioWin => "virtio-win",
            IsoKind::Other => "other",
        }
    }
}

/// An ISO looked into.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct IsoInfo {
    pub kind: IsoKind,
    /// A Windows installer's display languages (`en-US`).
    pub languages: Vec<String>,
    /// A virtio-win ISO's ARM64 Windows 11 drivers ([`crate::drivers::WANTED`]
    /// names), and those it lacks.
    pub drivers: Vec<String>,
    pub missing_drivers: Vec<String>,
}

/// The wanted drivers with a `<Driver>/w11/ARM64/` folder among `files`,
/// and those without.
pub fn arm64_drivers(files: &[String]) -> (Vec<String>, Vec<String>) {
    let (mut found, mut missing) = (Vec::new(), Vec::new());
    for (name, _) in crate::drivers::WANTED {
        let prefix = format!("/{name}/w11/arm64/").to_ascii_lowercase();
        if files
            .iter()
            .any(|f| f.to_ascii_lowercase().starts_with(&prefix))
        {
            found.push(name.to_string());
        } else {
            missing.push(name.to_string());
        }
    }
    (found, missing)
}

/// What `files` (an ISO's, as [`list_files`] gives them) make it.
pub fn classify(files: &[String]) -> IsoKind {
    match classify_windows_iso(files) {
        WindowsIsoKind::Arm64 => IsoKind::WindowsArm64,
        WindowsIsoKind::X64 => IsoKind::WindowsX64,
        WindowsIsoKind::Unknown => {
            let (found, _) = arm64_drivers(files);
            if found.iter().any(|d| d == "NetKVM") {
                IsoKind::VirtioWin
            } else {
                IsoKind::Other
            }
        }
    }
}

/// Looks into the ISO at `iso`.
pub fn inspect(iso: &Path) -> Result<IsoInfo, DriverError> {
    let files = list_files(iso)?;
    let kind = classify(&files);
    let mut info = IsoInfo {
        kind,
        languages: Vec::new(),
        drivers: Vec::new(),
        missing_drivers: Vec::new(),
    };
    match kind {
        IsoKind::WindowsArm64 | IsoKind::WindowsX64 => {
            if let Some(ini) = files
                .iter()
                .find(|f| f.eq_ignore_ascii_case("/sources/lang.ini"))
                && let Ok(bytes) = read_file(iso, ini)
            {
                info.languages = ui_languages(&String::from_utf8_lossy(&bytes));
            }
        }
        IsoKind::VirtioWin => {
            (info.drivers, info.missing_drivers) = arm64_drivers(&files);
        }
        IsoKind::Other => {}
    }
    Ok(info)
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
    fn tells_windows_from_drivers() {
        assert_eq!(
            classify(&v(&["/efi/boot/bootaa64.efi", "/sources/install.wim"])),
            IsoKind::WindowsArm64
        );
        assert_eq!(
            classify(&v(&["/EFI/BOOT/BOOTX64.EFI", "/sources/install.wim"])),
            IsoKind::WindowsX64
        );
        let virtio = v(&[
            "/NetKVM/w11/ARM64/netkvm.inf",
            "/NetKVM/w11/amd64/netkvm.inf",
            "/vioserial/w11/ARM64/vioser.inf",
            "/viostor/w10/ARM64/viostor.inf",
        ]);
        assert_eq!(classify(&virtio), IsoKind::VirtioWin);
        let (found, missing) = arm64_drivers(&virtio);
        assert_eq!(found, ["NetKVM", "vioserial"]);
        assert!(missing.contains(&"viostor".to_string()), "w10 only");
        // Drivers, but no ARM64 network driver: not what a VM needs.
        assert_eq!(
            classify(&v(&["/NetKVM/w11/amd64/netkvm.inf"])),
            IsoKind::Other
        );
        assert_eq!(classify(&v(&["/readme.txt"])), IsoKind::Other);
    }

    #[test]
    fn reads_ui_languages_from_lang_ini() {
        // As on Microsoft's English (United States) ARM64 ISO; sources/ also
        // has ca-es, eu-es, ... folders that are not display languages.
        let ini = "\r\n[Available UI Languages]\r\nen-us = 3\r\n\r\n[Fallback Languages]\r\nen-us = en-us\r\n";
        assert_eq!(ui_languages(ini), ["en-US"]);
        let multi = "[Available UI Languages]\nfr-fr = 3\nzh-hans-cn = 2\n";
        assert_eq!(ui_languages(multi), ["fr-FR", "zh-Hans-CN"]);
        assert!(ui_languages("").is_empty());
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
