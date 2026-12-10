// Copyright 2026 The Perpendiculars Authors
// SPDX-License-Identifier: Apache-2.0

//! The engine's agent link against the real guest tools session, over a
//! Unix socket standing in for QEMU's virtio-serial chardev.

use std::os::unix::net::UnixListener;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use perp_engine::agent::{AgentLink, AgentOptions};
use perp_proto::{
    Channel, Hello, Incoming, Message, PROTOCOL_VERSION, Role, ShutdownMode, feature,
};
use perp_service::relay::Relay;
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

/// The resizable display end to end: the engine offers the feature, the
/// service passes it on for its per-user agent, and `SetDisplay` reaches
/// the agent. Each side's own tests use a peer offering every feature, so
/// only this test sees what the real engine offers.
#[test]
fn display_requests_reach_the_agent() {
    let dir = tempfile::tempdir().unwrap();
    let socket = dir.path().join("agent.sock");
    let listener = UnixListener::bind(&socket).unwrap();
    let link = AgentLink::start_with(
        socket,
        quiet,
        AgentOptions {
            display: true,
            ..AgentOptions::default()
        },
    );
    let relay = Arc::new(Relay::new());
    let timing = Timing {
        hello_retry: Duration::from_millis(100),
        info_refresh: Duration::from_secs(60),
    };
    {
        let relay = relay.clone();
        std::thread::spawn(move || {
            let (stream, _) = listener.accept().unwrap();
            let reader = stream.try_clone().unwrap();
            let guest = Arc::new(FakeWindows::default());
            let _ = session::run(reader, stream, guest, &timing, Some(relay));
        });
    }
    wait_for("the handshake", || link.state().connected);
    assert!(
        !link.has(feature::DISPLAY),
        "no agent yet, so no display feature"
    );

    // The per-user agent connects to the service over its pipe.
    let (service_end, agent_end) = std::os::unix::net::UnixStream::pair().unwrap();
    {
        let relay = relay.clone();
        let writer = service_end.try_clone().unwrap();
        std::thread::spawn(move || relay.serve_agent(service_end, Box::new(writer)));
    }
    let mut agent = Channel::new(agent_end);
    agent
        .send(
            &Message::Hello(Hello {
                protocol_version: PROTOCOL_VERSION,
                role: Role::Guest,
                software: "Perpendiculars Agent test".into(),
                features: vec![feature::DISPLAY.into()],
            }),
            &[],
        )
        .unwrap();
    wait_for("the display feature", || link.has(feature::DISPLAY));

    // A Retina window: its pixels, and the scaling, reach the agent.
    link.send(&Message::SetDisplay {
        width: 3024,
        height: 1888,
        scale_percent: 200,
    })
    .unwrap();
    loop {
        match agent.recv().unwrap().message {
            Incoming::Known(Message::SetDisplay {
                width,
                height,
                scale_percent,
            }) => {
                assert_eq!((width, height, scale_percent), (3024, 1888, 200));
                break;
            }
            Incoming::Known(other) => panic!("the agent got {other:?}"),
            Incoming::Unknown { .. } => {}
        }
    }
    link.stop();
}
