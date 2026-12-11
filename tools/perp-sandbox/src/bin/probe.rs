// Copyright 2026 The Perpendiculars Authors
// SPDX-License-Identifier: Apache-2.0

//! Tries each thing it is told to and says whether it worked, one line
//! each, the action and the result apart by a tab (paths have spaces):
//! `read:PATH`, `write:PATH`, `list:DIR`, `connect:HOST:PORT`,
//! `listen-unix:PATH`, `connect-unix:PATH`, `exec:PATH`, `core-dumps-off:`. The sandbox tests run it with and without a profile.
//! Not shipped.

use std::io::Read;
use std::process::{Command, Stdio};

fn main() {
    // Run by another probe's `exec:` (as `PROBE -c true`): just succeed.
    if std::env::args().nth(1).as_deref() == Some("-c") {
        return;
    }
    for action in std::env::args().skip(1) {
        let (kind, target) = action.split_once(':').unwrap_or((&action, ""));
        let result: std::io::Result<()> = match kind {
            "read" => std::fs::File::open(target).and_then(|mut f| {
                let mut buf = Vec::new();
                f.read_to_end(&mut buf).map(drop)
            }),
            "write" => std::fs::write(target, b"probe"),
            "list" => std::fs::read_dir(target).map(|d| {
                let _ = d.count();
            }),
            "connect" => std::net::TcpStream::connect(target).map(drop),
            "listen-unix" => {
                let _ = std::fs::remove_file(target);
                std::os::unix::net::UnixListener::bind(target).map(drop)
            }
            "connect-unix" => std::os::unix::net::UnixStream::connect(target).map(drop),
            "exec" => Command::new(target)
                .arg("-c")
                .arg("true")
                .stdin(Stdio::null())
                .status()
                .and_then(|s| {
                    if s.success() {
                        Ok(())
                    } else {
                        Err(std::io::Error::other(format!("exited: {s}")))
                    }
                }),
            "core-dumps-off" => core_dumps_off(),
            _ => Err(std::io::Error::other("unknown action")),
        };
        match result {
            Ok(()) => println!("{action}\tok"),
            Err(e) => println!("{action}\tdenied ({e})"),
        }
    }
}

fn core_dumps_off() -> std::io::Result<()> {
    let mut limit = libc::rlimit {
        rlim_cur: 0,
        rlim_max: 0,
    };
    // SAFETY: getrlimit with a valid struct.
    if unsafe { libc::getrlimit(libc::RLIMIT_CORE, &mut limit) } != 0 {
        return Err(std::io::Error::last_os_error());
    }
    if limit.rlim_cur == 0 && limit.rlim_max == 0 {
        Ok(())
    } else {
        Err(std::io::Error::other(format!(
            "limit {} (hard {})",
            limit.rlim_cur, limit.rlim_max
        )))
    }
}
