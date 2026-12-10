// Copyright 2026 The Perpendiculars Authors
// SPDX-License-Identifier: Apache-2.0

//! Host-specific QEMU backends.

use std::fmt;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Accelerator {
    /// Apple Hypervisor.framework: the real thing on Apple silicon.
    Hvf,
    /// Linux KVM on an arm64 host (development only).
    Kvm,
    /// Software emulation: slow, used by tests on non-ARM hosts.
    Tcg,
}

impl Accelerator {
    pub fn parse(s: &str) -> Option<Self> {
        match s.to_ascii_lowercase().as_str() {
            "hvf" => Some(Self::Hvf),
            "kvm" => Some(Self::Kvm),
            "tcg" => Some(Self::Tcg),
            _ => None,
        }
    }

    pub fn qemu_accel(self) -> &'static str {
        match self {
            Self::Hvf => "hvf",
            Self::Kvm => "kvm",
            Self::Tcg => "tcg,thread=multi",
        }
    }

    /// Hardware accelerators pass the host CPU through; TCG emulates the
    /// most capable CPU it can.
    pub fn qemu_cpu(self) -> &'static str {
        match self {
            Self::Hvf | Self::Kvm => "host",
            Self::Tcg => "max",
        }
    }
}

impl fmt::Display for Accelerator {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::Hvf => "hvf (Apple Hypervisor.framework)",
            Self::Kvm => "kvm",
            Self::Tcg => "tcg (software emulation, slow)",
        })
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Platform {
    pub accelerator: Accelerator,
    /// QEMU `-display` backend for windowed VMs.
    pub window_display: &'static str,
    /// QEMU `-audiodev` driver.
    pub audio_driver: &'static str,
    /// Whether that driver records. QEMU's own CoreAudio driver only plays
    /// (it has no input voices: "Can not open 'adc'"); ours records (the
    /// `coreaudio-input` patch in `tools/bundle/patches/qemu`). See
    /// [`Platform::with_qemu`].
    pub audio_input: bool,
}

/// Our QEMU patch that lets the CoreAudio driver record.
pub const COREAUDIO_INPUT_PATCH: &str = "coreaudio-input";

impl Platform {
    /// Detects the host. `PERP_ACCEL=hvf|kvm|tcg` overrides the accelerator.
    pub fn detect() -> Self {
        let accelerator = std::env::var("PERP_ACCEL")
            .ok()
            .and_then(|s| Accelerator::parse(&s))
            .unwrap_or_else(default_accelerator);
        if cfg!(target_os = "macos") {
            Self {
                accelerator,
                window_display: "cocoa",
                audio_driver: "coreaudio",
                audio_input: false,
            }
        } else {
            Self {
                accelerator,
                window_display: "gtk",
                audio_driver: "none",
                audio_input: false,
            }
        }
    }
}

impl Platform {
    /// The platform with what this QEMU can do (from `qemu --version`):
    /// on the Mac, a microphone with our build of QEMU.
    /// `PERP_AUDIO_INPUT=0|1` overrides.
    pub fn with_qemu(&self, version_text: &str) -> Self {
        let records = match std::env::var("PERP_AUDIO_INPUT").ok().as_deref() {
            Some("1") => true,
            Some("0") => false,
            _ => {
                self.audio_input
                    || (self.audio_driver == "coreaudio"
                        && crate::tools::has_patch(version_text, COREAUDIO_INPUT_PATCH))
            }
        };
        Self {
            audio_input: records,
            ..self.clone()
        }
    }
}

fn default_accelerator() -> Accelerator {
    if cfg!(all(target_os = "macos", target_arch = "aarch64")) {
        Accelerator::Hvf
    } else if cfg!(all(target_os = "linux", target_arch = "aarch64"))
        && std::path::Path::new("/dev/kvm").exists()
    {
        Accelerator::Kvm
    } else {
        Accelerator::Tcg
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_microphone_with_our_qemu_on_the_mac() {
        if std::env::var_os("PERP_AUDIO_INPUT").is_some() {
            return;
        }
        let mac = Platform {
            accelerator: Accelerator::Hvf,
            window_display: "cocoa",
            audio_driver: "coreaudio",
            audio_input: false,
        };
        let ours = "QEMU emulator version 11.1.3 (perpendiculars: coreaudio-input)";
        let brew = "QEMU emulator version 11.1.3";
        assert!(mac.with_qemu(ours).audio_input);
        assert!(!mac.with_qemu(brew).audio_input);
        assert!(
            !mac.with_qemu("QEMU emulator version 11.1.3 (perpendiculars)")
                .audio_input
        );
        // Only CoreAudio is what the patch changes.
        let none = Platform {
            audio_driver: "none",
            ..mac.clone()
        };
        assert!(!none.with_qemu(ours).audio_input);
        assert_eq!(mac.with_qemu(ours).audio_driver, "coreaudio");
    }
}
