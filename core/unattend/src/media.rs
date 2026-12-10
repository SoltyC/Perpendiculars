// Copyright 2026 The Perpendiculars Authors
// SPDX-License-Identifier: Apache-2.0

//! The Perpendiculars setup disc.
//!
//! ```text
//! PERPSETUP/
//! ├─ autounattend.xml        found by Windows Setup on any removable drive
//! ├─ $WinPeDriver$/<Driver>/ loaded by Windows Setup from any drive
//! ├─ perp/setup.cmd          run once at first logon
//! ├─ perp/README.txt
//! └─ PerpendicularsTools.msi guest tools (when available)
//! ```

use std::io;
use std::path::Path;
use std::process::Command;

use crate::drivers::{self, DriverError};

pub const VOLUME_NAME: &str = "PERPSETUP";
pub const DRIVER_FOLDER: &str = "$WinPeDriver$";

#[derive(Debug, thiserror::Error)]
pub enum MediaError {
    #[error("no tool to build ISO images: install xorriso (Linux) or run on macOS (hdiutil)")]
    NoIsoTool,
    #[error("{tool} failed: {detail}")]
    Tool { tool: &'static str, detail: String },
    #[error(transparent)]
    Drivers(#[from] DriverError),
    #[error("{context}: {source}")]
    Io { context: String, source: io::Error },
}

fn io_ctx(context: impl Into<String>) -> impl FnOnce(io::Error) -> MediaError {
    let context = context.into();
    move |source| MediaError::Io { context, source }
}

/// First-logon script. Windows batch files want CRLF line endings.
const SETUP_CMD: &str = r#"@echo off
rem Perpendiculars first-logon setup. Runs once, from the setup disc.
setlocal
set "LOG=%SystemRoot%\Temp\perpendiculars-setup.log"
set "DISC=%~d0"
echo [%date% %time%] Perpendiculars setup started from %DISC% >> "%LOG%"

rem Install any drivers Windows Setup did not already pick up.
if exist "%DISC%\$WinPeDriver$" pnputil /add-driver "%DISC%\$WinPeDriver$\*.inf" /subdirs /install >> "%LOG%" 2>&1

rem Hibernation is pointless in a VM and wastes disk space.
powercfg /hibernate off >> "%LOG%" 2>&1
rem The Mac decides when the VM sleeps.
powercfg /change standby-timeout-ac 0 >> "%LOG%" 2>&1
powercfg /change monitor-timeout-ac 0 >> "%LOG%" 2>&1

rem Guest tools, when the setup disc carries them.
if exist "%DISC%\PerpendicularsTools.msi" msiexec /i "%DISC%\PerpendicularsTools.msi" /qn /norestart >> "%LOG%" 2>&1

echo [%date% %time%] Perpendiculars setup finished >> "%LOG%"
endlocal
"#;

const README: &str = "Perpendiculars setup disc\r\n\r\n\
This disc was made by Perpendiculars to install Windows without questions.\r\n\
It holds the answers for Windows Setup (autounattend.xml), drivers for the\r\n\
virtual hardware, and a script that runs once when you first log on.\r\n\
autounattend.xml contains your account password in Windows' reversible\r\n\
encoding, so Perpendiculars deletes this disc once setup is finished.\r\n";

/// What goes on the setup disc.
#[derive(Debug, Default)]
pub struct SetupMediaContents<'a> {
    /// `autounattend.xml`, or `None` for a manual install.
    pub answer_xml: Option<&'a str>,
    /// A virtio-win ISO to take drivers from.
    pub virtio_win_iso: Option<&'a Path>,
    /// Guest tools installer, once it exists.
    pub guest_tools_msi: Option<&'a Path>,
}

/// Lays out the setup disc in `staging` (which must be empty or not exist).
pub fn stage(
    staging: &Path,
    contents: &SetupMediaContents<'_>,
) -> Result<drivers::DriverReport, MediaError> {
    let perp = staging.join("perp");
    std::fs::create_dir_all(&perp).map_err(io_ctx(format!("creating {}", perp.display())))?;
    if let Some(xml) = contents.answer_xml {
        write(&staging.join("autounattend.xml"), xml)?;
    }
    write(&perp.join("setup.cmd"), &SETUP_CMD.replace('\n', "\r\n"))?;
    write(&perp.join("README.txt"), README)?;
    let report = match contents.virtio_win_iso {
        Some(iso) => drivers::extract_from_iso(iso, &staging.join(DRIVER_FOLDER))?,
        None => drivers::DriverReport::default(),
    };
    if let Some(msi) = contents.guest_tools_msi {
        let to = staging.join("PerpendicularsTools.msi");
        std::fs::copy(msi, &to).map_err(io_ctx(format!("copying {}", msi.display())))?;
    }
    Ok(report)
}

/// Builds an ISO 9660 + Joliet image of `staging` at `out` (replacing it),
/// readable only by the current user.
pub fn build_iso(staging: &Path, out: &Path) -> Result<(), MediaError> {
    let _ = std::fs::remove_file(out);
    let output = if cfg!(target_os = "macos") {
        Command::new("hdiutil")
            .args([
                "makehybrid",
                "-quiet",
                "-iso",
                "-joliet",
                "-default-volume-name",
                VOLUME_NAME,
                "-o",
            ])
            .arg(out)
            .arg(staging)
            .output()
            .map_err(io_ctx("running hdiutil"))
            .map(|o| ("hdiutil", o))?
    } else if drivers::which("xorriso").is_some() {
        Command::new("xorriso")
            .args([
                "-as",
                "mkisofs",
                "-quiet",
                "-J",
                "-joliet-long",
                "-R",
                "-V",
                VOLUME_NAME,
                "-o",
            ])
            .arg(out)
            .arg(staging)
            .output()
            .map_err(io_ctx("running xorriso"))
            .map(|o| ("xorriso", o))?
    } else {
        return Err(MediaError::NoIsoTool);
    };
    let (tool, output) = output;
    if !output.status.success() {
        return Err(MediaError::Tool {
            tool,
            detail: String::from_utf8_lossy(&output.stderr).into(),
        });
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(out, std::fs::Permissions::from_mode(0o600))
            .map_err(io_ctx(format!("securing {}", out.display())))?;
    }
    Ok(())
}

fn write(path: &Path, text: &str) -> Result<(), MediaError> {
    std::fs::write(path, text).map_err(io_ctx(format!("writing {}", path.display())))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn stages_layout_with_crlf_script() {
        let tmp = tempfile::tempdir().unwrap();
        let staging = tmp.path().join("stage");
        let report = stage(
            &staging,
            &SetupMediaContents {
                answer_xml: Some("<unattend/>"),
                ..Default::default()
            },
        )
        .unwrap();
        assert!(report.found.is_empty());
        assert_eq!(
            std::fs::read_to_string(staging.join("autounattend.xml")).unwrap(),
            "<unattend/>"
        );
        let cmd = std::fs::read_to_string(staging.join("perp/setup.cmd")).unwrap();
        assert!(cmd.starts_with("@echo off\r\n"));
        assert!(!cmd.replace("\r\n", "").contains('\n'));
        assert!(cmd.contains(r"pnputil /add-driver"));
    }

    #[test]
    fn builds_iso_with_xorriso() {
        if cfg!(target_os = "macos") || drivers::which("xorriso").is_none() {
            eprintln!("skipping: xorriso not installed");
            return;
        }
        let tmp = tempfile::tempdir().unwrap();
        let staging = tmp.path().join("stage");
        stage(
            &staging,
            &SetupMediaContents {
                answer_xml: Some("<unattend/>"),
                ..Default::default()
            },
        )
        .unwrap();
        std::fs::create_dir_all(staging.join(DRIVER_FOLDER).join("NetKVM")).unwrap();
        std::fs::write(staging.join(DRIVER_FOLDER).join("NetKVM/netkvm.inf"), "x").unwrap();
        let iso = tmp.path().join("setup.iso");
        build_iso(&staging, &iso).unwrap();

        // List the ISO's Joliet names and check the layout Windows expects.
        let out = Command::new("xorriso")
            .args(["-indev"])
            .arg(&iso)
            .args(["-find", "/", "-type", "f"])
            .output()
            .unwrap();
        let listing = String::from_utf8_lossy(&out.stdout);
        assert!(listing.contains("'/autounattend.xml'"), "{listing}");
        assert!(
            listing.contains("'/$WinPeDriver$/NetKVM/netkvm.inf'"),
            "{listing}"
        );
        assert!(listing.contains("'/perp/setup.cmd'"), "{listing}");
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            assert_eq!(
                std::fs::metadata(&iso).unwrap().permissions().mode() & 0o777,
                0o600
            );
        }
    }
}
