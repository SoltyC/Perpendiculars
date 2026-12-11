// Copyright 2026 The Perpendiculars Authors
// SPDX-License-Identifier: Apache-2.0

//! Perpendiculars guest tools: `perp-service`.
//!
//! A Windows service (`PerpService`, running as SYSTEM) that opens the
//! VirtIO serial port `org.perpendiculars.agent.0` and speaks [`perp_proto`]
//! with the engine on the Mac: it reports what Windows is running, keeps the
//! clock right after the Mac sleeps, and shuts Windows down cleanly when
//! asked. Only one process can hold the port, so the per-user `perp-agent`
//! (clipboard, shared folders, the screen's resolution) reaches the Mac
//! through this service.

#[cfg(windows)]
pub mod agent;
pub mod apps;
pub mod disk;
pub mod display;
pub mod formats;
pub mod input;
pub mod log;
pub mod relay;
pub mod session;
pub mod shares;
pub mod update;
#[cfg(windows)]
pub mod win;

/// The port's name, as QEMU's `virtserialport name=` gives it.
pub const PORT_NAME: &str = "org.perpendiculars.agent.0";

/// The addresses Windows would use to reach the outside world: the source
/// address of a route to a documentation address, found without sending a
/// packet.
pub fn primary_addresses() -> Vec<String> {
    use std::net::UdpSocket;
    let mut out = Vec::new();
    for (bind, target) in [("0.0.0.0:0", "192.0.2.1:9"), ("[::]:0", "[2001:db8::1]:9")] {
        if let Ok(sock) = UdpSocket::bind(bind)
            && sock.connect(target).is_ok()
            && let Ok(addr) = sock.local_addr()
            && !addr.ip().is_unspecified()
        {
            out.push(addr.ip().to_string());
        }
    }
    out
}
