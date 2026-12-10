// Copyright 2026 The Perpendiculars Authors
// SPDX-License-Identifier: Apache-2.0

//! `perp-engine <bundle.perpvm>`: runs one VM. Started by `perpctl start` and
//! the app; not meant to be run by hand.

fn main() {
    let Some(bundle) = std::env::args_os().nth(1) else {
        eprintln!("usage: perp-engine <path to .perpvm bundle>");
        std::process::exit(2);
    };
    if let Err(e) = perp_engine::run(std::path::Path::new(&bundle)) {
        perp_engine::log(format!("error: {e:#}"));
        std::process::exit(1);
    }
    perp_engine::log("engine stopped");
}
