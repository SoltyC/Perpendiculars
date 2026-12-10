// Copyright 2026 The Perpendiculars Authors
// SPDX-License-Identifier: Apache-2.0

//! `perp-service`: the Perpendiculars guest tools service for Windows.
//!
//! ```text
//! perp-service install    register and start the PerpService service (admin)
//! perp-service uninstall  stop and remove it (admin)
//! perp-service run        run in this console until Ctrl+C (for debugging)
//! perp-service info       print what the service would report to the Mac
//! perp-service service    used by Windows to start the service
//! perp-service restart-service
//!                         restart the service (after an update)
//! ```

const USAGE: &str = "usage: perp-service <install | uninstall | run | info | service | version>";

fn main() {
    let command = std::env::args().nth(1).unwrap_or_default();
    std::process::exit(match command.as_str() {
        "version" | "--version" | "-V" => {
            println!("{}", perp_service::session::guest_hello().software);
            0
        }
        "" | "help" | "--help" | "-h" => {
            println!("{USAGE}");
            0
        }
        other => platform::run(other),
    });
}

#[cfg(windows)]
mod platform {
    use perp_service::session::{Guest, StopSignal};
    use perp_service::{log, win};
    use std::sync::Arc;

    pub fn run(command: &str) -> i32 {
        match command {
            "service" => {
                let _ = log::to_file(win::log_path());
                match win::service::dispatch() {
                    Ok(()) => 0,
                    Err(e) => {
                        log::info(&format!(
                            "could not start as a service ({e}); use `perp-service run` in a console"
                        ));
                        1
                    }
                }
            }
            "install" => report(win::service::install(), "installed and started PerpService"),
            "uninstall" => report(win::service::uninstall(), "removed PerpService"),
            "restart-service" => {
                let _ = log::to_file(win::log_path());
                match win::service::restart() {
                    Ok(()) => {
                        log::info("restarted with the new guest tools");
                        0
                    }
                    Err(e) => {
                        log::info(&format!("could not restart the service: {e}"));
                        1
                    }
                }
            }
            "run" => {
                let stop = Arc::new(StopSignal::default());
                win::run_agent(stop);
                0
            }
            "info" => {
                let info = win::WindowsGuest.info();
                println!("os       {} {}", info.os_name, info.os_version);
                println!("build    {}", info.os_build);
                println!("hostname {}", info.hostname);
                println!("address  {}", info.ip_addresses.join(", "));
                println!("port     {}", win::port_path());
                0
            }
            _ => {
                eprintln!("{}", super::USAGE);
                2
            }
        }
    }

    fn report(result: Result<(), String>, done: &str) -> i32 {
        match result {
            Ok(()) => {
                println!("{done}");
                0
            }
            Err(e) => {
                eprintln!("perp-service: {e}");
                1
            }
        }
    }
}

#[cfg(not(windows))]
mod platform {
    pub fn run(_command: &str) -> i32 {
        eprintln!("perp-service runs inside Windows; this build is for testing only");
        1
    }
}
