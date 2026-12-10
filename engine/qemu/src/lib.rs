// Copyright 2026 The Perpendiculars Authors
// SPDX-License-Identifier: Apache-2.0

//! The QEMU engine (docs/decisions/0001-hypervisor-backend.md).
//!
//! - [`platform`]: which accelerator, display and audio backends this host has.
//! - [`tools`]: finds QEMU, swtpm and UEFI firmware.
//! - [`args`]: turns a VM config into a QEMU command line (pure, unit-tested).
//! - [`qmp`]: QEMU Machine Protocol client.
//! - [`smb`]: shared folders, served by Samba inside the VM's network.
//! - [`usb`]: the Mac's USB devices, passed through to the VM.
//! - [`vm`]: runs one VM: firmware variables, TPM, QEMU, QMP.

pub mod args;
pub mod image;
pub mod platform;
pub mod qmp;
pub mod smb;
pub mod tools;
pub mod usb;
pub mod vm;
pub mod vnc;

pub use platform::{Accelerator, Platform};
pub use tools::{Firmware, QemuTools};
pub use vm::{LaunchOptions, PendingSave, QemuVm, RunState, VmError};
