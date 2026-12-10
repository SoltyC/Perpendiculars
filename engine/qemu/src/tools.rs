// Copyright 2026 The Perpendiculars Authors
// SPDX-License-Identifier: Apache-2.0

//! Finds QEMU, swtpm and UEFI firmware.
//!
//! Search order for each: an environment override, the Perpendiculars app
//! bundle (once it ships them), then common install locations (Homebrew on
//! macOS, distribution packages on Linux).

use std::path::{Path, PathBuf};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Firmware {
    /// Read-only UEFI code (pflash unit 0).
    pub code: PathBuf,
    /// Template copied into each VM as its own variable store (pflash unit 1).
    pub vars_template: PathBuf,
    /// The template has Microsoft's Secure Boot keys enrolled, so Secure Boot
    /// is on from the first boot.
    pub secure_boot_keys: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct QemuTools {
    pub qemu: PathBuf,
    pub swtpm: Option<PathBuf>,
    pub firmware: Firmware,
}

#[derive(Debug, thiserror::Error)]
pub enum ToolsError {
    #[error("QEMU (qemu-system-aarch64) not found. On a Mac: brew install qemu. Or set PERP_QEMU.")]
    QemuNotFound,
    #[error(
        "UEFI firmware for aarch64 not found. Homebrew's qemu package includes it; or set PERP_FIRMWARE_CODE and PERP_FIRMWARE_VARS."
    )]
    FirmwareNotFound,
}

impl QemuTools {
    pub fn discover() -> Result<Self, ToolsError> {
        let qemu =
            find_program("PERP_QEMU", "qemu-system-aarch64").ok_or(ToolsError::QemuNotFound)?;
        let swtpm = find_program("PERP_SWTPM", "swtpm");
        let firmware = find_firmware(&qemu).ok_or(ToolsError::FirmwareNotFound)?;
        Ok(Self {
            qemu,
            swtpm,
            firmware,
        })
    }
}

/// Directories searched after `PATH`, for apps started outside a shell
/// (where Homebrew is often missing from `PATH`).
const EXTRA_BIN_DIRS: &[&str] = &["/opt/homebrew/bin", "/usr/local/bin", "/usr/bin"];

fn find_program(env: &str, name: &str) -> Option<PathBuf> {
    if let Some(p) = std::env::var_os(env).map(PathBuf::from) {
        return p.is_file().then_some(p);
    }
    if let Some(p) = bundled(name).filter(|p| p.is_file()) {
        return Some(p);
    }
    let path_dirs = std::env::var_os("PATH")
        .map(|p| std::env::split_paths(&p).collect::<Vec<_>>())
        .unwrap_or_default();
    path_dirs
        .into_iter()
        .chain(EXTRA_BIN_DIRS.iter().map(PathBuf::from))
        .map(|d| d.join(name))
        .find(|p| p.is_file())
}

/// `<exe dir>/../Resources/qemu/bin/<name>` inside a .app bundle.
fn bundled(name: &str) -> Option<PathBuf> {
    let exe = std::env::current_exe().ok()?;
    Some(
        exe.parent()?
            .parent()?
            .join("Resources/qemu/bin")
            .join(name),
    )
}

fn find_firmware(qemu: &Path) -> Option<Firmware> {
    if let (Some(code), Some(vars)) = (
        std::env::var_os("PERP_FIRMWARE_CODE"),
        std::env::var_os("PERP_FIRMWARE_VARS"),
    ) {
        return Some(Firmware {
            code: code.into(),
            vars_template: vars.into(),
            secure_boot_keys: false,
        });
    }
    // QEMU's own share directory: <prefix>/bin/qemu → <prefix>/share/qemu.
    let real_qemu = std::fs::canonicalize(qemu).unwrap_or_else(|_| qemu.to_path_buf());
    let qemu_share = |q: &Path| {
        q.parent()
            .and_then(Path::parent)
            .map(|p| p.join("share/qemu"))
    };
    let mut candidates: Vec<(PathBuf, PathBuf, bool)> = Vec::new();
    for share in [qemu_share(qemu), qemu_share(&real_qemu)]
        .into_iter()
        .flatten()
    {
        candidates.push((
            share.join("edk2-aarch64-code.fd"),
            share.join("edk2-arm-vars.fd"),
            false,
        ));
    }
    candidates.extend([
        // Debian/Ubuntu: firmware with Microsoft keys enrolled, then plain.
        (
            "/usr/share/AAVMF/AAVMF_CODE.ms.fd".into(),
            "/usr/share/AAVMF/AAVMF_VARS.ms.fd".into(),
            true,
        ),
        (
            "/usr/share/AAVMF/AAVMF_CODE.fd".into(),
            "/usr/share/AAVMF/AAVMF_VARS.fd".into(),
            false,
        ),
        // Fedora
        (
            "/usr/share/edk2/aarch64/QEMU_EFI-silent-pflash.raw".into(),
            "/usr/share/edk2/aarch64/vars-template-pflash.raw".into(),
            false,
        ),
        (
            "/usr/share/qemu/edk2-aarch64-code.fd".into(),
            "/usr/share/qemu/edk2-arm-vars.fd".into(),
            false,
        ),
    ]);
    candidates
        .into_iter()
        .find(|(c, v, _)| c.is_file() && v.is_file())
        .map(|(code, vars_template, secure_boot_keys)| Firmware {
            code,
            vars_template,
            secure_boot_keys,
        })
}
