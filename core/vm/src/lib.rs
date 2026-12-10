// Copyright 2026 The Perpendiculars Authors
// SPDX-License-Identifier: Apache-2.0

//! VM bundles, configuration and host-based defaults for Perpendiculars.

pub mod bundle;
pub mod clone;
pub mod config;
pub mod host;
pub mod paths;
pub mod size;
pub mod snapshot;

pub use bundle::{BundleError, BundleLock, RuntimePaths, VmBundle};
pub use config::{VmConfig, VmOptions};
pub use host::HostInfo;
pub use snapshot::Snapshot;
