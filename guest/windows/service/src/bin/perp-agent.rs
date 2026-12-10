// Copyright 2026 The Perpendiculars Authors
// SPDX-License-Identifier: Apache-2.0

//! `perp-agent`: the per-user guest tools (clipboard sharing). Started at
//! logon; it has no window.

#![cfg_attr(windows, windows_subsystem = "windows")]

fn main() {
    #[cfg(windows)]
    std::process::exit(perp_service::agent::run());
    #[cfg(not(windows))]
    {
        eprintln!("perp-agent runs inside Windows");
        std::process::exit(1);
    }
}
