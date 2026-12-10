// Copyright 2026 The Perpendiculars Authors
// SPDX-License-Identifier: Apache-2.0

//! The engine's agent link against the real guest tools session, over a
//! Unix socket standing in for QEMU's virtio-serial chardev.

use std::os::unix::net::UnixListener;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use perp_engine::agent::AgentLink;
use perp_proto::{Message, ShutdownMode, feature};
use perp_service::session::{self, Guest, GuestInfo, Timing};

#[derive(Default)]
struct FakeWindows {
    times: Mutex<Vec<i64>>,
    shutdowns: Mutex<Vec<ShutdownMode>>,
}

impl Guest for FakeWindows {
    fn info(&self) -> GuestInfo {
        GuestInfo {
            os_name: "Windows 11 Pro".into(),
            os_version: "24H2".into(),
            os_build: "26100.2605".into(),
            hostname: "PERP-E2E".into(),
            ip_addresses: vec!["10.0.2.15".into()],
            boot_drivers: vec!["viostor".into()],
        }
    }
    fn set_time(&self, unix_ms: i64) -> Result<(), String> {
        self.times.lock().unwrap().push(unix_ms);
        Ok(())
    }
    fn shutdown(&self, mode: ShutdownMode) -> Result<(), String> {
        self.shutdowns.lock().unwrap().push(mode);
        Ok(())
    }
}

fn wait_for(what: &str, mut ok: impl FnMut() -> bool) {
    let deadline = Instant::now() + Duration::from_secs(10);
    while !ok() {
        assert!(Instant::now() < deadline, "timed out waiting for {what}");
        std::thread::sleep(Duration::from_millis(20));
    }
}

fn quiet(_: String) {}

#[test]
fn engine_and_guest_tools_agree() {
    let dir = tempfile::tempdir().unwrap();
    let socket = dir.path().join("agent.sock");
    let listener = UnixListener::bind(&socket).unwrap();
    let link = AgentLink::start(socket, quiet);
    let windows = Arc::new(FakeWindows::default());

    let timing = Timing {
        hello_retry: Duration::from_millis(100),
        info_refresh: Duration::from_secs(60),
    };
    let guest = windows.clone();
    std::thread::spawn(move || {
        let (stream, _) = listener.accept().unwrap();
        let reader = stream.try_clone().unwrap();
        let _ = session::run(reader, stream, guest, &timing, None);
    });

    wait_for("the handshake and guest info", || {
        let s = link.state();
        s.connected && s.hostname.is_some()
    });
    let s = link.state();
    assert!(
        s.software
            .unwrap()
            .starts_with("Perpendiculars Guest Tools")
    );
    assert_eq!(s.os_name.as_deref(), Some("Windows 11 Pro"));
    assert_eq!(s.os_build.as_deref(), Some("26100.2605"));
    assert_eq!(s.ip_addresses, vec!["10.0.2.15".to_string()]);
    assert_eq!(s.boot_drivers, vec!["viostor".to_string()]);
    for f in [feature::GUEST_INFO, feature::TIME_SYNC, feature::SHUTDOWN] {
        assert!(link.has(f), "{f} not agreed");
    }

    link.send(&Message::TimeSync {
        unix_ms: 1_800_000_000_000,
    })
    .unwrap();
    wait_for("the clock to be set", || {
        windows.times.lock().unwrap().as_slice() == [1_800_000_000_000]
    });

    link.send(&Message::Shutdown {
        mode: ShutdownMode::PowerOff,
    })
    .unwrap();
    wait_for("the shutdown request", || {
        windows.shutdowns.lock().unwrap().as_slice() == [ShutdownMode::PowerOff]
    });
    link.stop();
}
