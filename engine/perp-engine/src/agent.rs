// Copyright 2026 The Perpendiculars Authors
// SPDX-License-Identifier: Apache-2.0

//! The engine's end of the guest tools channel.
//!
//! QEMU exposes the virtio-serial port `org.perpendiculars.agent.0` as a Unix
//! socket. A background thread keeps a connection to it and speaks
//! [`perp_proto`]. The guest tools always speak first (a `Hello` each time
//! they open the port, e.g. after Windows restarts); the engine answers with
//! its own `Hello`. Speaking only in reply means nothing stale sits in the
//! channel while Windows is not listening.

use std::os::unix::net::UnixStream;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use perp_proto::{
    Channel, Hello, Incoming, Message, PROTOCOL_VERSION, Role, encode, feature, negotiate,
};

/// What the engine knows about the guest tools.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct AgentState {
    pub connected: bool,
    pub software: Option<String>,
    pub features: Vec<String>,
    pub os_name: Option<String>,
    pub os_version: Option<String>,
    pub os_build: Option<String>,
    pub hostname: Option<String>,
    pub ip_addresses: Vec<String>,
}

pub struct AgentLink {
    state: Arc<Mutex<AgentState>>,
    writer: Arc<Mutex<Option<UnixStream>>>,
    stop: Arc<AtomicBool>,
}

/// Features the engine implements on the host side.
const HOST_FEATURES: &[&str] = &[feature::GUEST_INFO, feature::TIME_SYNC, feature::SHUTDOWN];

pub fn host_hello() -> Hello {
    Hello {
        protocol_version: PROTOCOL_VERSION,
        role: Role::Host,
        software: format!("Perpendiculars engine {}", env!("CARGO_PKG_VERSION")),
        features: HOST_FEATURES.iter().map(|s| s.to_string()).collect(),
    }
}

impl AgentLink {
    /// Starts the background thread that (re)connects to `socket`.
    pub fn start(socket: PathBuf, log: fn(String)) -> Self {
        let link = Self {
            state: Arc::default(),
            writer: Arc::default(),
            stop: Arc::new(AtomicBool::new(false)),
        };
        let (state, writer, stop) = (link.state.clone(), link.writer.clone(), link.stop.clone());
        std::thread::spawn(move || {
            while !stop.load(Ordering::SeqCst) {
                let Ok(stream) = UnixStream::connect(&socket) else {
                    std::thread::sleep(Duration::from_millis(500));
                    continue;
                };
                if let Ok(w) = stream.try_clone() {
                    *writer.lock().unwrap_or_else(|e| e.into_inner()) = Some(w);
                }
                let mut channel = Channel::new(stream);
                while let Ok(frame) = channel.recv() {
                    handle(&state, &writer, frame.message, log);
                }
                *writer.lock().unwrap_or_else(|e| e.into_inner()) = None;
                state.lock().unwrap_or_else(|e| e.into_inner()).connected = false;
                std::thread::sleep(Duration::from_millis(200));
            }
        });
        link
    }

    pub fn state(&self) -> AgentState {
        self.state.lock().unwrap_or_else(|e| e.into_inner()).clone()
    }

    /// True when the guest tools are connected and both sides support `feature`.
    pub fn has(&self, feature: &str) -> bool {
        let s = self.state.lock().unwrap_or_else(|e| e.into_inner());
        s.connected && s.features.iter().any(|f| f == feature)
    }

    /// Sends a message to the guest tools, if they are connected.
    pub fn send(&self, message: &Message) -> Result<(), String> {
        if !self.state().connected {
            return Err("the guest tools are not running in Windows".into());
        }
        send_raw(&self.writer, message)
    }

    /// Windows closed the port (QMP `VSERPORT_CHANGE` with `open: false`):
    /// the tools stopped or Windows is restarting.
    pub fn guest_port_closed(&self) {
        let mut s = self.state.lock().unwrap_or_else(|e| e.into_inner());
        s.connected = false;
    }

    pub fn stop(&self) {
        self.stop.store(true, Ordering::SeqCst);
        if let Some(w) = self
            .writer
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .as_ref()
        {
            let _ = w.shutdown(std::net::Shutdown::Both);
        }
    }
}

fn send_raw(writer: &Mutex<Option<UnixStream>>, message: &Message) -> Result<(), String> {
    use std::io::Write;
    let bytes = encode(message, &[]).map_err(|e| e.to_string())?;
    let mut guard = writer.lock().unwrap_or_else(|e| e.into_inner());
    let w = guard.as_mut().ok_or("not connected to the guest channel")?;
    w.write_all(&bytes).map_err(|e| e.to_string())
}

fn handle(
    state: &Mutex<AgentState>,
    writer: &Mutex<Option<UnixStream>>,
    message: Incoming,
    log: fn(String),
) {
    let Incoming::Known(message) = message else {
        return;
    };
    match message {
        Message::Hello(theirs) => match negotiate(&host_hello(), &theirs) {
            Ok(n) => {
                if send_raw(writer, &Message::Hello(host_hello())).is_ok() {
                    log(format!(
                        "guest tools connected: {} ({})",
                        theirs.software,
                        n.features.join(", ")
                    ));
                    let mut s = state.lock().unwrap_or_else(|e| e.into_inner());
                    *s = AgentState {
                        connected: true,
                        software: Some(theirs.software),
                        features: n.features,
                        ..AgentState::default()
                    };
                }
            }
            Err(e) => log(format!("guest tools refused: {e}")),
        },
        Message::GuestInfo {
            os_name,
            os_version,
            os_build,
            hostname,
            ip_addresses,
        } => {
            let mut s = state.lock().unwrap_or_else(|e| e.into_inner());
            s.os_name = Some(os_name);
            s.os_version = Some(os_version);
            s.os_build = Some(os_build);
            s.hostname = Some(hostname);
            s.ip_addresses = ip_addresses;
        }
        Message::Ping { seq } => {
            let _ = send_raw(writer, &Message::Pong { seq });
        }
        Message::ShutdownStarted => log("guest tools: Windows is shutting down".into()),
        _ => {}
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use perp_proto::ShutdownMode;
    use std::os::unix::net::UnixListener;
    use std::time::Instant;

    fn quiet(_: String) {}

    fn wait_for(link: &AgentLink, what: &str, f: impl Fn(&AgentState) -> bool) {
        let deadline = Instant::now() + Duration::from_secs(5);
        while !f(&link.state()) {
            assert!(
                Instant::now() < deadline,
                "timed out waiting for {what}: {:?}",
                link.state()
            );
            std::thread::sleep(Duration::from_millis(10));
        }
    }

    #[test]
    fn handshake_info_commands_and_reconnect() {
        let tmp = tempfile::tempdir().unwrap();
        let sock = tmp.path().join("agent.sock");
        // Stands in for QEMU's chardev socket, with a fake Windows agent behind it.
        let listener = UnixListener::bind(&sock).unwrap();
        let link = AgentLink::start(sock.clone(), quiet);
        assert!(
            link.send(&Message::Ping { seq: 1 }).is_err(),
            "nothing is sent before the guest says hello"
        );

        let (stream, _) = listener.accept().unwrap();
        let mut guest = Channel::new(stream);
        guest
            .send(
                &Message::Hello(Hello {
                    protocol_version: PROTOCOL_VERSION,
                    role: Role::Guest,
                    software: "Perpendiculars Guest Tools 0.1.0".into(),
                    features: vec![
                        feature::SHUTDOWN.into(),
                        feature::GUEST_INFO.into(),
                        feature::CLIPBOARD.into(),
                    ],
                }),
                &[],
            )
            .unwrap();
        match guest.recv().unwrap().message {
            Incoming::Known(Message::Hello(h)) => assert_eq!(h.role, Role::Host),
            other => panic!("expected the host's hello, got {other:?}"),
        }
        wait_for(&link, "connection", |s| s.connected);
        assert!(link.has(feature::SHUTDOWN));
        assert!(
            !link.has(feature::CLIPBOARD),
            "not implemented on the host yet"
        );

        guest
            .send(
                &Message::GuestInfo {
                    os_name: "Windows 11 Pro".into(),
                    os_version: "25H2".into(),
                    os_build: "26200.1".into(),
                    hostname: "WINDOWS-11".into(),
                    ip_addresses: vec!["10.0.2.15".into()],
                },
                &[],
            )
            .unwrap();
        wait_for(&link, "guest info", |s| {
            s.hostname.as_deref() == Some("WINDOWS-11")
        });

        link.send(&Message::Shutdown {
            mode: ShutdownMode::PowerOff,
        })
        .unwrap();
        assert_eq!(
            guest.recv().unwrap().message,
            Incoming::Known(Message::Shutdown {
                mode: ShutdownMode::PowerOff
            })
        );
        guest.send(&Message::Ping { seq: 9 }, &[]).unwrap();
        assert_eq!(
            guest.recv().unwrap().message,
            Incoming::Known(Message::Pong { seq: 9 })
        );

        link.guest_port_closed();
        assert!(!link.state().connected);

        // QEMU restarts the socket: the link reconnects by itself.
        drop(guest);
        let (stream, _) = listener.accept().unwrap();
        let mut guest = Channel::new(stream);
        let n = guest
            .handshake(Hello {
                protocol_version: PROTOCOL_VERSION,
                role: Role::Guest,
                software: "again".into(),
                features: vec![feature::TIME_SYNC.into()],
            })
            .unwrap();
        assert_eq!(n.features, vec![feature::TIME_SYNC.to_string()]);
        wait_for(&link, "reconnection", |s| {
            s.connected && s.software.as_deref() == Some("again")
        });
        link.stop();
    }

    #[test]
    fn refuses_wrong_protocol_version() {
        let tmp = tempfile::tempdir().unwrap();
        let sock = tmp.path().join("agent.sock");
        let listener = UnixListener::bind(&sock).unwrap();
        let link = AgentLink::start(sock, quiet);
        let (stream, _) = listener.accept().unwrap();
        let mut guest = Channel::new(stream);
        guest
            .send(
                &Message::Hello(Hello {
                    protocol_version: PROTOCOL_VERSION + 1,
                    role: Role::Guest,
                    software: "future".into(),
                    features: vec![],
                }),
                &[],
            )
            .unwrap();
        std::thread::sleep(Duration::from_millis(200));
        assert!(!link.state().connected);
        link.stop();
    }
}
