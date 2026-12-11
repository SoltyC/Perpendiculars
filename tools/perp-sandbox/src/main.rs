// Copyright 2026 The Perpendiculars Authors
// SPDX-License-Identifier: Apache-2.0

//! Runs a program inside one of Perpendiculars' Seatbelt profiles: see the
//! library's documentation.

use std::os::unix::process::CommandExt;
use std::process::{Command, ExitCode};

use perp_sandbox::{apply, find_program, parameters, parse_args, profile};

fn main() -> ExitCode {
    match run() {
        Ok(never) => match never {},
        Err(e) => {
            eprintln!("perp-sandbox: {e}");
            ExitCode::from(126)
        }
    }
}

fn run() -> Result<std::convert::Infallible, String> {
    let inv = parse_args(std::env::args_os().skip(1))?;
    let program = find_program(&inv.program)?;
    let params = parameters(&inv, &program)?;

    // A crashing helper must not write the VM's memory to /cores.
    set_limit(libc::RLIMIT_CORE, 0, "core dumps")?;
    if let Some(n) = inv.max_open_files {
        set_limit(libc::RLIMIT_NOFILE, n, "open files")?;
    }

    let text = profile(&inv.profile).ok_or("unknown profile")?;
    apply(text, &params).map_err(|e| format!("the {} profile: {e}", inv.profile))?;

    // Becomes the program; open fds (sockets and logs from the engine)
    // pass through. Only returns on failure.
    let err = Command::new(&program).args(&inv.args).exec();
    Err(format!("{}: {err}", program.display()))
}

#[cfg(all(target_os = "linux", target_env = "gnu"))]
type Resource = libc::__rlimit_resource_t;
#[cfg(not(all(target_os = "linux", target_env = "gnu")))]
type Resource = libc::c_int;

/// Lowers a limit, soft and hard, to `value` (never raises it).
fn set_limit(resource: Resource, value: u64, what: &str) -> Result<(), String> {
    let mut limit = libc::rlimit {
        rlim_cur: 0,
        rlim_max: 0,
    };
    // SAFETY: getrlimit and setrlimit with a valid struct.
    #[allow(clippy::unnecessary_cast)]
    let rc = unsafe {
        if libc::getrlimit(resource, &mut limit) == 0 {
            let value = (value as libc::rlim_t).min(limit.rlim_max);
            limit.rlim_cur = value;
            limit.rlim_max = value;
            libc::setrlimit(resource, &limit)
        } else {
            -1
        }
    };
    if rc != 0 {
        return Err(format!(
            "limiting {what}: {}",
            std::io::Error::last_os_error()
        ));
    }
    Ok(())
}
