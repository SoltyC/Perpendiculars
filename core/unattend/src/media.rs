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
//! ├─ perp/perp-service.exe  guest tools service (when available)
//! └─ perp/perp-agent.exe    guest tools, per user (when available)
//! ```

use std::io;
use std::path::Path;
use std::process::Command;

use crate::drivers::{self, DriverError};

pub const VOLUME_NAME: &str = "PERPSETUP";
pub const DRIVER_FOLDER: &str = "$WinPeDriver$";
pub const GUEST_TOOLS_FILE: &str = "perp-service.exe";
pub const GUEST_AGENT_FILE: &str = "perp-agent.exe";

/// What a Windows executable was built for, from its PE header.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PeMachine {
    Arm64,
    X64,
    X86,
    Other(u16),
}

/// Reads the machine type of a Windows `.exe`; `None` if it isn't one.
pub fn pe_machine(path: &Path) -> io::Result<Option<PeMachine>> {
    use std::io::{Read, Seek, SeekFrom};
    let mut f = std::fs::File::open(path)?;
    let mut dos = [0u8; 64];
    if f.read_exact(&mut dos).is_err() || &dos[..2] != b"MZ" {
        return Ok(None);
    }
    let pe_offset = u32::from_le_bytes([dos[60], dos[61], dos[62], dos[63]]);
    let mut header = [0u8; 6];
    f.seek(SeekFrom::Start(u64::from(pe_offset)))?;
    if f.read_exact(&mut header).is_err() || &header[..4] != b"PE\0\0" {
        return Ok(None);
    }
    Ok(Some(match u16::from_le_bytes([header[4], header[5]]) {
        0xAA64 => PeMachine::Arm64,
        0x8664 => PeMachine::X64,
        0x014C => PeMachine::X86,
        other => PeMachine::Other(other),
    }))
}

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

rem Guest tools, when the setup disc carries them: copy the agent off the
rem disc (it is removed after setup) and register the PerpService service.
set "TOOLS=%ProgramFiles%\Perpendiculars"
if exist "%DISC%\perp\perp-service.exe" mkdir "%TOOLS%" >> "%LOG%" 2>&1
if exist "%DISC%\perp\perp-service.exe" copy /y "%DISC%\perp\perp-service.exe" "%TOOLS%\perp-service.exe" >> "%LOG%" 2>&1
if exist "%DISC%\perp\perp-agent.exe" copy /y "%DISC%\perp\perp-agent.exe" "%TOOLS%\perp-agent.exe" >> "%LOG%" 2>&1
if exist "%TOOLS%\perp-service.exe" "%TOOLS%\perp-service.exe" install >> "%LOG%" 2>&1
rem The agent starts at each logon from now on; start it for this one too.
if exist "%TOOLS%\perp-agent.exe" start "" "%TOOLS%\perp-agent.exe"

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
    /// The guest tools service (`perp-service.exe`, Windows on ARM).
    pub guest_tools_exe: Option<&'a Path>,
    /// The per-user guest tools (`perp-agent.exe`), for clipboard sharing.
    pub guest_agent_exe: Option<&'a Path>,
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
    for (exe, name) in [
        (contents.guest_tools_exe, GUEST_TOOLS_FILE),
        (contents.guest_agent_exe, GUEST_AGENT_FILE),
    ] {
        if let Some(exe) = exe {
            std::fs::copy(exe, perp.join(name))
                .map_err(io_ctx(format!("copying {}", exe.display())))?;
        }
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

    /// A minimal PE header for `machine`.
    fn fake_exe(dir: &Path, name: &str, machine: u16) -> std::path::PathBuf {
        let mut bytes = vec![0u8; 0x80 + 6];
        bytes[..2].copy_from_slice(b"MZ");
        bytes[60..64].copy_from_slice(&0x80u32.to_le_bytes());
        bytes[0x80..0x84].copy_from_slice(b"PE\0\0");
        bytes[0x84..0x86].copy_from_slice(&machine.to_le_bytes());
        let path = dir.join(name);
        std::fs::write(&path, bytes).unwrap();
        path
    }

    #[test]
    fn reads_pe_machine() {
        let dir = tempfile::tempdir().unwrap();
        let arm = fake_exe(dir.path(), "a.exe", 0xAA64);
        let x64 = fake_exe(dir.path(), "b.exe", 0x8664);
        let text = dir.path().join("c.exe");
        std::fs::write(&text, "not a program").unwrap();
        assert_eq!(pe_machine(&arm).unwrap(), Some(PeMachine::Arm64));
        assert_eq!(pe_machine(&x64).unwrap(), Some(PeMachine::X64));
        assert_eq!(pe_machine(&text).unwrap(), None);
    }

    #[test]
    fn stages_guest_agent_and_installs_it_at_first_logon() {
        let dir = tempfile::tempdir().unwrap();
        let exe = fake_exe(dir.path(), "built.exe", 0xAA64);
        let staging = dir.path().join("stage");
        stage(
            &staging,
            &SetupMediaContents {
                guest_tools_exe: Some(&exe),
                guest_agent_exe: Some(&exe),
                ..Default::default()
            },
        )
        .unwrap();
        assert!(staging.join("perp").join(GUEST_TOOLS_FILE).is_file());
        assert!(staging.join("perp").join(GUEST_AGENT_FILE).is_file());
        let cmd = std::fs::read_to_string(staging.join("perp/setup.cmd")).unwrap();
        assert!(
            cmd.contains(r#""%TOOLS%\perp-service.exe" install"#),
            "{cmd}"
        );
        assert!(
            cmd.contains(r#"start "" "%TOOLS%\perp-agent.exe""#),
            "{cmd}"
        );
    }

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
