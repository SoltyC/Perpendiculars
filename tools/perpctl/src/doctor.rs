// Copyright 2026 The Perpendiculars Authors
// SPDX-License-Identifier: Apache-2.0

//! `perpctl doctor`: checks that this Mac has what Perpendiculars needs and
//! says how to fix what is missing.

use std::path::Path;
use std::process::Command;

use perp_qemu::tools::qemu_version;
use perp_vm::size::{GIB, format_size};
use perp_vm::{HostInfo, paths};
use serde::Serialize;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Status {
    Ok,
    /// Works, with something missing or slower.
    Warning,
    /// VMs can't start until this is fixed.
    Missing,
}

#[derive(Debug, Clone, Serialize)]
pub struct Check {
    pub id: &'static str,
    pub title: &'static str,
    pub status: Status,
    pub detail: String,
    /// What to do about it, e.g. a command to run.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub fix: Option<String>,
}

fn check(
    id: &'static str,
    title: &'static str,
    status: Status,
    detail: impl Into<String>,
) -> Check {
    Check {
        id,
        title,
        status,
        detail: detail.into(),
        fix: None,
    }
}

impl Check {
    fn fix(mut self, fix: impl Into<String>) -> Self {
        self.fix = Some(fix.into());
        self
    }
}

/// The oldest QEMU with what the engine uses (hvf on arm64, ramfb, NVMe
/// boot, the QMP commands).
const MIN_QEMU: (u32, u32) = (8, 2);
/// Space for a Windows install and its updates.
const MIN_FREE: u64 = 64 * GIB;

pub fn run(guest_tools_found: bool) -> Vec<Check> {
    let host = HostInfo::detect();
    let mut checks = Vec::new();

    let apple_silicon = cfg!(all(target_os = "macos", target_arch = "aarch64"));
    checks.push(if apple_silicon {
        check(
            "mac",
            "Mac",
            Status::Ok,
            format!("{}, {} cores, {}", host.chip, host.total_cores, format_size(host.memory_bytes)),
        )
    } else {
        check(
            "mac",
            "Mac",
            Status::Warning,
            format!(
                "{}: not a Mac with Apple silicon, so VMs run in slow software emulation (fine for development)",
                host.chip
            ),
        )
    });

    if cfg!(target_os = "macos") {
        checks.push(match macos_version() {
            Some((major, minor)) if major >= 14 => {
                check("macos", "macOS", Status::Ok, format!("{major}.{minor}"))
            }
            Some((major, minor)) => check(
                "macos",
                "macOS",
                Status::Missing,
                format!("{major}.{minor}: Perpendiculars needs macOS 14 Sonoma or later"),
            )
            .fix("Update macOS in System Settings → General → Software Update"),
            None => check("macos", "macOS", Status::Warning, "version unknown"),
        });
        checks.push(if hv_support() {
            check(
                "hypervisor",
                "Hypervisor",
                Status::Ok,
                "Hypervisor.framework is available",
            )
        } else {
            check(
                "hypervisor",
                "Hypervisor",
                Status::Missing,
                "Hypervisor.framework is not available (is this Mac itself a virtual machine?)",
            )
        });
    } else {
        let kvm = Path::new("/dev/kvm").exists();
        checks.push(check(
            "hypervisor",
            "Hypervisor",
            if kvm { Status::Ok } else { Status::Warning },
            if kvm {
                "KVM is available"
            } else {
                "no KVM: software emulation"
            },
        ));
    }

    let brew = |pkg: &str| {
        if cfg!(target_os = "macos") {
            format!("brew install {pkg}")
        } else {
            format!("install {pkg} with your package manager")
        }
    };
    match perp_qemu::QemuTools::discover() {
        Ok(tools) => {
            let version = qemu_version(&tools.qemu);
            checks.push(match version {
                Some(v) if new_enough(v) => check(
                    "qemu",
                    "QEMU",
                    Status::Ok,
                    format!("{}.{} ({})", v.0, v.1, tools.qemu.display()),
                ),
                Some(v) => check(
                    "qemu",
                    "QEMU",
                    Status::Missing,
                    format!(
                        "{}.{} is too old: {}.{} or later is needed",
                        v.0, v.1, MIN_QEMU.0, MIN_QEMU.1
                    ),
                )
                .fix("brew upgrade qemu"),
                None => check(
                    "qemu",
                    "QEMU",
                    Status::Warning,
                    format!("{} (version unknown)", tools.qemu.display()),
                ),
            });
            checks.push(if tools.firmware.secure_boot_keys {
                check(
                    "firmware",
                    "UEFI firmware",
                    Status::Ok,
                    format!(
                        "Secure Boot with Microsoft's keys ({})",
                        tools.firmware.code.display()
                    ),
                )
            } else if !perp_qemu::tools::own_firmware_first(
                perp_qemu::Platform::detect().accelerator,
                std::env::var("PERP_OWN_FIRMWARE").ok().as_deref(),
            ) {
                // Chosen on purpose: ours hangs under Hypervisor.framework.
                check(
                    "firmware",
                    "UEFI firmware",
                    Status::Warning,
                    format!(
                        "{}: QEMU's, without Secure Boot, so it is off in Windows (Windows 11 \
                         installs anyway). Perpendiculars' own firmware, with Secure Boot, does \
                         not start under Hypervisor.framework yet",
                        tools.firmware.code.display()
                    ),
                )
            } else {
                check(
                    "firmware",
                    "UEFI firmware",
                    Status::Warning,
                    format!(
                        "{}: no Secure Boot, so it is off in Windows (Windows 11 installs anyway)",
                        tools.firmware.code.display()
                    ),
                )
                .fix(
                    "use perpctl from Perpendiculars.app or the preview download, which bring \
                     their own firmware (or build it: tools/firmware/build-edk2.sh)",
                )
            });
            let version = perp_qemu::tools::qemu_version_text(&tools.qemu).unwrap_or_default();
            let platform = perp_qemu::Platform::detect().with_qemu(&version);
            checks.push(if platform.block_host_loopback {
                check(
                    "host-loopback",
                    "Mac's own services",
                    Status::Ok,
                    "Windows can't reach services that listen only on this Mac's localhost \
                     (unless a VM allows it: perpctl set --reach-mac on)",
                )
            } else {
                check(
                    "host-loopback",
                    "Mac's own services",
                    Status::Warning,
                    "this QEMU lets Windows reach services that listen only on this Mac's \
                     localhost, through 10.0.2.2",
                )
                .fix(
                    "use perpctl from Perpendiculars.app or the preview download, which bring \
                     their own QEMU (or build it: tools/bundle/build-qemu.sh)",
                )
            });
            if cfg!(target_os = "macos") {
                checks.push(if platform.audio_input {
                    check(
                        "microphone",
                        "Microphone",
                        Status::Ok,
                        "Windows records from the Mac's input (macOS asks first)",
                    )
                } else {
                    check(
                        "microphone",
                        "Microphone",
                        Status::Warning,
                        "this QEMU only plays sound: Windows gets no microphone",
                    )
                    .fix(
                        "use perpctl from Perpendiculars.app or the preview download, which bring \
                         their own QEMU (or build it: tools/bundle/build-qemu.sh)",
                    )
                });
            }
            if cfg!(target_os = "macos") {
                checks.push(match &tools.sandbox {
                    Some(p) => check(
                        "sandbox",
                        "Sandbox",
                        Status::Ok,
                        format!(
                            "QEMU, swtpm and Samba run in their own sandboxes ({})",
                            p.display()
                        ),
                    ),
                    None => check(
                        "sandbox",
                        "Sandbox",
                        Status::Warning,
                        "perp-sandbox not found: QEMU, swtpm and Samba run with your full access",
                    )
                    .fix(
                        "use perpctl from Perpendiculars.app or the preview download, which \
                         bring perp-sandbox beside it",
                    ),
                });
            }
            checks.push(match &tools.swtpm {
                Some(p) => check("swtpm", "TPM (swtpm)", Status::Ok, p.display().to_string()),
                None => check(
                    "swtpm",
                    "TPM (swtpm)",
                    Status::Missing,
                    "not found: Windows 11 needs a TPM",
                )
                .fix(brew("swtpm")),
            });
        }
        Err(e) => {
            checks.push(
                check("qemu", "QEMU", Status::Missing, e.to_string()).fix(brew("qemu swtpm")),
            );
        }
    }

    let iso_tool = if cfg!(target_os = "macos") {
        Some("hdiutil")
    } else {
        perp_unattend::drivers::which("xorriso").map(|_| "xorriso")
    };
    checks.push(match iso_tool {
        Some(t) => check("iso", "Setup disc tool", Status::Ok, t),
        None => check(
            "iso",
            "Setup disc tool",
            Status::Missing,
            "xorriso not found: it builds the setup disc",
        )
        .fix(brew("xorriso")),
    });

    checks.push(match perp_qemu::smb::SmbTools::discover() {
        Some(t) => check(
            "samba",
            "Shared folders (Samba)",
            Status::Ok,
            t.smbd.display().to_string(),
        ),
        None => check(
            "samba",
            "Shared folders (Samba)",
            Status::Warning,
            "not found: VMs run, but can't see Mac folders",
        )
        .fix(brew("samba")),
    });

    checks.push(if guest_tools_found {
        check(
            "guest-tools",
            "Guest tools",
            Status::Ok,
            "found; new VMs get them",
        )
    } else {
        check(
            "guest-tools",
            "Guest tools",
            Status::Warning,
            "not found beside perpctl or in the app: new VMs install without shared clipboard, folders or clean shutdown",
        )
        .fix("pass --guest-tools to perpctl create, or set PERP_GUEST_TOOLS")
    });

    let library = paths::library_dir();
    checks.push(match paths::free_space(&library) {
        Some(free) if free >= MIN_FREE => check(
            "disk-space",
            "Free space",
            Status::Ok,
            format!("{} free for VMs", format_size(free)),
        ),
        Some(free) => check(
            "disk-space",
            "Free space",
            Status::Warning,
            format!(
                "only {} free; Windows needs about {}",
                format_size(free),
                format_size(MIN_FREE)
            ),
        ),
        None => check("disk-space", "Free space", Status::Warning, "unknown"),
    });

    checks
}

fn new_enough(version: (u32, u32)) -> bool {
    version >= MIN_QEMU
}

fn macos_version() -> Option<(u32, u32)> {
    let out = Command::new("sw_vers")
        .arg("-productVersion")
        .output()
        .ok()?;
    let text = String::from_utf8_lossy(&out.stdout);
    let mut parts = text.trim().split('.');
    let major = parts.next()?.parse().ok()?;
    let minor = parts.next().and_then(|m| m.parse().ok()).unwrap_or(0);
    Some((major, minor))
}

#[cfg(target_os = "macos")]
fn hv_support() -> bool {
    let mut value: libc::c_int = 0;
    let mut size = std::mem::size_of::<libc::c_int>();
    // SAFETY: a NUL-terminated name and a buffer of the size given.
    let r = unsafe {
        libc::sysctlbyname(
            c"kern.hv_support".as_ptr(),
            (&raw mut value).cast(),
            &mut size,
            std::ptr::null_mut(),
            0,
        )
    };
    r == 0 && value == 1
}

#[cfg(not(target_os = "macos"))]
fn hv_support() -> bool {
    false
}

/// Prints the checks; returns whether VMs can start.
pub fn print(checks: &[Check]) -> bool {
    let (text, ready) = render(checks);
    print!("{text}");
    ready
}

/// The checks as `print` shows them, and whether nothing needs fixing.
pub fn render(checks: &[Check]) -> (String, bool) {
    use std::fmt::Write as _;
    let mut out = String::new();
    for c in checks {
        let mark = match c.status {
            Status::Ok => "ok  ",
            Status::Warning => "note",
            Status::Missing => "FIX ",
        };
        let _ = writeln!(out, "{mark} {:<24} {}", c.title, c.detail);
        if let Some(fix) = &c.fix
            && c.status != Status::Ok
        {
            let _ = writeln!(out, "     {:<24} → {fix}", "");
        }
    }
    let ready = checks.iter().all(|c| c.status != Status::Missing);
    out.push('\n');
    out.push_str(if ready {
        "Ready to run Windows VMs.\n"
    } else {
        "Fix the items marked FIX, then run perpctl doctor again.\n"
    });
    (out, ready)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn knows_which_qemu_is_new_enough() {
        assert!(new_enough((9, 2)) && new_enough((10, 0)) && new_enough((8, 2)));
        assert!(!new_enough((8, 1)) && !new_enough((7, 9)));
    }

    #[test]
    fn runs_every_check() {
        let checks = run(false);
        for id in [
            "mac",
            "hypervisor",
            "iso",
            "samba",
            "guest-tools",
            "disk-space",
        ] {
            assert!(checks.iter().any(|c| c.id == id), "{id}");
        }
        assert!(checks.iter().any(|c| c.id == "qemu"));
        let json = serde_json::to_string(&checks).unwrap();
        assert!(json.contains("\"status\":"));
    }
}
