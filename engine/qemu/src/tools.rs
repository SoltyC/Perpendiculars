// Copyright 2026 The Perpendiculars Authors
// SPDX-License-Identifier: Apache-2.0

//! Finds QEMU, swtpm and UEFI firmware.
//!
//! Search order for each: an environment override, the Perpendiculars app
//! bundle (once it ships them), then common install locations (Homebrew on
//! macOS, distribution packages on Linux).
//!
//! Firmware comes first from Perpendiculars' own build
//! (`tools/firmware/build-edk2.sh`): EDK2 with Secure Boot, and Microsoft's
//! keys enrolled. It is looked for in the app (`Contents/Resources/firmware`)
//! and in a `firmware` folder beside the programs (the preview download).
//! QEMU's own aarch64 firmware, which Homebrew ships, has no Secure Boot.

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
    /// `perp-sandbox`, which runs the helpers in their Seatbelt profiles
    /// (docs/decisions/0005-protecting-the-mac.md). macOS only; without it
    /// they run unconfined.
    pub sandbox: Option<PathBuf>,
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
            sandbox: find_sandbox(),
        })
    }
}

/// `PERP_SANDBOX` (empty: none), else on macOS `perp-sandbox` beside this
/// program (the app's `Contents/MacOS`, the preview download).
pub fn find_sandbox() -> Option<PathBuf> {
    if let Some(p) = std::env::var_os("PERP_SANDBOX") {
        return (!p.is_empty()).then(|| PathBuf::from(p));
    }
    if !cfg!(target_os = "macos") {
        return None;
    }
    let exe = std::env::current_exe().ok()?;
    let p = exe.parent()?.join("perp-sandbox");
    p.is_file().then_some(p)
}

/// Directories searched after `PATH`, for apps started outside a shell
/// (where Homebrew is often missing from `PATH`).
const EXTRA_BIN_DIRS: &[&str] = &["/opt/homebrew/bin", "/usr/local/bin", "/usr/bin"];

fn find_program(env: &str, name: &str) -> Option<PathBuf> {
    if let Some(p) = std::env::var_os(env).map(PathBuf::from) {
        return p.is_file().then_some(p);
    }
    if let Some(p) = bundled(name) {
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

/// `QEMU emulator version 9.2.0` → (9, 2).
pub fn parse_qemu_version(text: &str) -> Option<(u32, u32)> {
    let rest = text.split("version ").nth(1)?;
    let mut parts = rest.split(|c: char| !c.is_ascii_digit());
    let major = parts.next()?.parse().ok()?;
    let minor = parts.next()?.parse().ok()?;
    Some((major, minor))
}

/// The (major, minor) version `qemu --version` reports.
pub fn qemu_version(qemu: &Path) -> Option<(u32, u32)> {
    parse_qemu_version(&qemu_version_text(qemu)?)
}

/// What `qemu --version` prints.
pub fn qemu_version_text(qemu: &Path) -> Option<String> {
    let out = std::process::Command::new(qemu)
        .arg("--version")
        .output()
        .ok()?;
    Some(String::from_utf8_lossy(&out.stdout).into_owned())
}

/// Whether `qemu --version` says the build has one of our patches
/// (`tools/bundle/patches/qemu/NNNN-<patch>.patch`): our builds say
/// `(perpendiculars: coreaudio-input ...)`.
pub fn has_patch(version_text: &str, patch: &str) -> bool {
    version_text
        .lines()
        .next()
        .and_then(|l| l.split("(perpendiculars: ").nth(1))
        .and_then(|rest| rest.split(')').next())
        .is_some_and(|list| list.split_whitespace().any(|p| p == patch))
}

/// A program Perpendiculars brings itself (QEMU, swtpm, Samba, built by
/// `tools/bundle/bundle-macos-tools.py`).
pub fn bundled(name: &str) -> Option<PathBuf> {
    let exe = std::env::current_exe().ok()?;
    bundled_tool_dirs(&exe)
        .into_iter()
        .map(|d| d.join(name))
        .find(|p| p.is_file())
}

/// Where the bundled programs may be, for a program at `exe`: the app's
/// `Contents/Resources/qemu/bin`, or `qemu/bin` beside it (the preview
/// download).
pub fn bundled_tool_dirs(exe: &Path) -> Vec<PathBuf> {
    let Some(dir) = exe.parent() else {
        return Vec::new();
    };
    let mut dirs = Vec::new();
    if dir.file_name() == Some(std::ffi::OsStr::new("MacOS"))
        && let Some(contents) = dir.parent()
    {
        dirs.push(contents.join("Resources/qemu/bin"));
    }
    dirs.push(dir.join("qemu/bin"));
    dirs
}

/// Perpendiculars' own firmware build: code, and variables with Microsoft's
/// Secure Boot keys enrolled.
pub const OWN_FIRMWARE_CODE: &str = "perp-aarch64-code.fd";
pub const OWN_FIRMWARE_VARS: &str = "perp-aarch64-vars-ms.fd";

/// Where our own firmware may be, for a program at `exe`: in the app's
/// `Contents/Resources/firmware`, or a `firmware` folder beside it.
pub fn own_firmware_dirs(exe: &Path) -> Vec<PathBuf> {
    let Some(dir) = exe.parent() else {
        return Vec::new();
    };
    let mut dirs = Vec::new();
    if dir.file_name() == Some(std::ffi::OsStr::new("MacOS"))
        && let Some(contents) = dir.parent()
    {
        dirs.push(contents.join("Resources/firmware"));
    }
    dirs.push(dir.join("firmware"));
    dirs
}

/// A variable store with Microsoft's keys, judging by its name
/// (`AAVMF_VARS.ms.fd`, `perp-aarch64-vars-ms.fd`).
fn has_ms_keys(vars: &Path) -> bool {
    let name = vars
        .file_name()
        .map(|n| n.to_string_lossy().to_lowercase())
        .unwrap_or_default();
    name.ends_with(".ms.fd") || name.ends_with("-ms.fd")
}

fn find_firmware(qemu: &Path) -> Option<Firmware> {
    if let (Some(code), Some(vars)) = (
        std::env::var_os("PERP_FIRMWARE_CODE"),
        std::env::var_os("PERP_FIRMWARE_VARS"),
    ) {
        let vars_template = PathBuf::from(vars);
        return Some(Firmware {
            code: code.into(),
            secure_boot_keys: has_ms_keys(&vars_template),
            vars_template,
        });
    }
    let mut candidates: Vec<(PathBuf, PathBuf, bool)> = Vec::new();
    if let Ok(exe) = std::env::current_exe() {
        for dir in own_firmware_dirs(&exe) {
            candidates.push((
                dir.join(OWN_FIRMWARE_CODE),
                dir.join(OWN_FIRMWARE_VARS),
                true,
            ));
        }
    }
    // QEMU's own share directory: <prefix>/bin/qemu → <prefix>/share/qemu.
    let real_qemu = std::fs::canonicalize(qemu).unwrap_or_else(|_| qemu.to_path_buf());
    let qemu_share = |q: &Path| {
        q.parent()
            .and_then(Path::parent)
            .map(|p| p.join("share/qemu"))
    };
    for share in [qemu_share(qemu), qemu_share(&real_qemu)]
        .into_iter()
        .flatten()
    {
        // Newer QEMU ships an aarch64 variable store; older ones only the
        // arm one, which has the same layout.
        for vars in ["edk2-aarch64-vars.fd", "edk2-arm-vars.fd"] {
            candidates.push((share.join("edk2-aarch64-code.fd"), share.join(vars), false));
        }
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

#[cfg(test)]
mod tests {
    #[test]
    fn reads_qemu_versions() {
        assert_eq!(
            parse_qemu_version("QEMU emulator version 9.2.0\nCopyright (c) 2003-2024"),
            Some((9, 2))
        );
        assert_eq!(
            parse_qemu_version("QEMU emulator version 8.2.2 (Debian 1:8.2.2+ds-0ubuntu1)"),
            Some((8, 2))
        );
        assert_eq!(
            parse_qemu_version("QEMU emulator version 10.1.0"),
            Some((10, 1))
        );
        assert_eq!(parse_qemu_version("nonsense"), None);
        assert_eq!(
            parse_qemu_version("QEMU emulator version 11.1.3 (perpendiculars: coreaudio-input)"),
            Some((11, 1))
        );
    }

    #[test]
    fn reads_our_patches() {
        let ours = "QEMU emulator version 11.1.3 (perpendiculars: coreaudio-input foo)\nCopyright";
        assert!(has_patch(ours, "coreaudio-input"));
        assert!(has_patch(ours, "foo"));
        assert!(!has_patch(ours, "coreaudio"));
        assert!(!has_patch(
            "QEMU emulator version 11.1.3 (perpendiculars)",
            "coreaudio-input"
        ));
        assert!(!has_patch(
            "QEMU emulator version 10.1.0",
            "coreaudio-input"
        ));
        assert!(!has_patch(
            "QEMU emulator version 8.2.2 (Debian 1:8.2.2+ds-0ubuntu1)",
            "coreaudio-input"
        ));
    }

    use super::*;

    #[test]
    fn looks_for_our_firmware_in_the_app_and_beside_perpctl() {
        assert_eq!(
            own_firmware_dirs(Path::new(
                "/Applications/Perpendiculars.app/Contents/MacOS/perp-engine"
            )),
            [
                PathBuf::from("/Applications/Perpendiculars.app/Contents/Resources/firmware"),
                PathBuf::from("/Applications/Perpendiculars.app/Contents/MacOS/firmware"),
            ]
        );
        assert_eq!(
            own_firmware_dirs(Path::new("/Users/ada/preview/perpctl")),
            [PathBuf::from("/Users/ada/preview/firmware")]
        );
    }

    #[test]
    fn looks_for_bundled_programs_in_the_app_and_beside_perpctl() {
        assert_eq!(
            bundled_tool_dirs(Path::new(
                "/Applications/Perpendiculars.app/Contents/MacOS/perp-engine"
            )),
            [
                PathBuf::from("/Applications/Perpendiculars.app/Contents/Resources/qemu/bin"),
                PathBuf::from("/Applications/Perpendiculars.app/Contents/MacOS/qemu/bin"),
            ]
        );
        assert_eq!(
            bundled_tool_dirs(Path::new("/Users/ada/preview/perpctl")),
            [PathBuf::from("/Users/ada/preview/qemu/bin")]
        );
    }

    #[test]
    fn knows_stores_with_microsoft_keys_by_name() {
        assert!(has_ms_keys(Path::new("/usr/share/AAVMF/AAVMF_VARS.ms.fd")));
        assert!(has_ms_keys(Path::new("/x/perp-aarch64-vars-ms.fd")));
        assert!(!has_ms_keys(Path::new("/usr/share/AAVMF/AAVMF_VARS.fd")));
        assert!(!has_ms_keys(Path::new(
            "/opt/homebrew/share/qemu/edk2-arm-vars.fd"
        )));
    }
}
