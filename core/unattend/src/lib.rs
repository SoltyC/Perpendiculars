// Copyright 2026 The Perpendiculars Authors
// SPDX-License-Identifier: Apache-2.0

//! Unattended Windows 11 ARM64 setup for Perpendiculars.
//!
//! - [`answer`] writes `autounattend.xml`: disk layout, edition, optional
//!   product key, local account, OOBE skips, first-logon script.
//! - [`drivers`] pulls the ARM64 Windows 11 drivers out of the virtio-win ISO.
//! - [`media`] lays out the setup disc and builds it into an ISO.
//!
//! Windows Setup finds `autounattend.xml` at the root of any removable drive,
//! and loads drivers from a `$WinPeDriver$` folder at the root of any drive,
//! so the setup disc works whatever drive letter Windows gives it.

pub mod answer;
pub mod drivers;
pub mod iso;
pub mod keyboard;
pub mod media;
pub mod timezone;

pub use answer::{Edition, LocalAccount, Locale, ProductKey, UnattendOptions};
