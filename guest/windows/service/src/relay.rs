// Copyright 2026 The Perpendiculars Authors
// SPDX-License-Identifier: Apache-2.0

//! The service's link to `perp-agent`, the per-user half of the guest tools.
//!
//! The clipboard and the screen's resolution belong to the logged-in user's
//! desktop, which a service cannot reach, and only one process can hold the agent port. So the agent
//! runs in the user's session, connects to the service over a local pipe
//! and speaks the same frames; the service passes messages through.
//!
//! The agent starts by sending `Hello` with the features it adds. While it
//! is connected the service offers those features to the engine too; when it
//! comes or goes, the service says `Hello` to the engine again so both sides
//! agree on what is available.

use std::io::{self, Read, Write};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};

use perp_proto::{Decoder, Incoming, Message, PROTOCOL_VERSION, encode, feature};

use crate::log;

/// The pipe the agent connects to.
pub const AGENT_PIPE: &str = r"\\.\pipe\perpendiculars-agent";

/// Features an agent may add.
pub const AGENT_FEATURES: &[&str] = &[
    feature::CLIPBOARD,
    feature::SHARED_FOLDERS,
    feature::DISPLAY,
    feature::APPS,
    feature::INPUT,
];

/// The service's connection to the engine, as the relay sees it.
pub trait HostSink: Send + Sync {
    fn send(&self, message: &Message, payload: &[u8]) -> io::Result<()>;
    /// What the guest tools offer changed: say Hello to the engine again.
    fn features_changed(&self);
}

struct AgentConn {
    id: u64,
    writer: Box<dyn Write + Send>,
    features: Vec<String>,
}

#[derive(Default)]
pub struct Relay {
    agent: Mutex<Option<AgentConn>>,
    host: Mutex<Option<Arc<dyn HostSink>>>,
    next_id: AtomicU64,
}

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

/// Messages an agent may send on to the engine.
fn agent_may_send(message: &Message) -> bool {
    matches!(
        message,
        Message::ClipboardGrab { .. }
            | Message::ClipboardRequest { .. }
            | Message::ClipboardData { .. }
            | Message::ClipboardRelease { .. }
            | Message::DisplayChanged { .. }
            | Message::CursorShape { .. }
            | Message::SharedFoldersMapped { .. }
            | Message::Apps { .. }
            | Message::Opened { .. }
            | Message::Windows { .. }
            | Message::InputDone { .. }
            | Message::ShutdownStarted
    )
}

impl Relay {
    pub fn new() -> Self {
        Self::default()
    }

    /// Features the connected agent adds (none without an agent).
    pub fn agent_features(&self) -> Vec<String> {
        lock(&self.agent)
            .as_ref()
            .map(|a| a.features.clone())
            .unwrap_or_default()
    }

    /// The current connection to the engine (`None` between connections).
    pub fn set_host(&self, host: Option<Arc<dyn HostSink>>) {
        *lock(&self.host) = host;
    }

    fn host(&self) -> Option<Arc<dyn HostSink>> {
        lock(&self.host).clone()
    }

    /// Passes a message from the engine to the agent. False without one.
    pub fn to_agent(&self, message: &Message, payload: &[u8]) -> bool {
        let Ok(bytes) = encode(message, payload) else {
            return false;
        };
        let mut agent = lock(&self.agent);
        let Some(conn) = agent.as_mut() else {
            return false;
        };
        if conn
            .writer
            .write_all(&bytes)
            .and_then(|()| conn.writer.flush())
            .is_err()
        {
            *agent = None;
            return false;
        }
        true
    }

    /// Serves one agent connection until it closes. A newer agent
    /// connection replaces an older one.
    pub fn serve_agent<R: Read>(&self, mut reader: R, writer: Box<dyn Write + Send>) {
        let id = self.next_id.fetch_add(1, Ordering::SeqCst);
        let mut decoder = Decoder::new();
        let mut chunk = vec![0u8; 64 * 1024];
        let mut writer = Some(writer);
        loop {
            loop {
                let frame = match decoder.next_frame() {
                    Ok(Some(frame)) => frame,
                    Ok(None) => break,
                    Err(e) => {
                        log::info(&format!("agent sent something unreadable: {e}"));
                        return self.agent_gone(id);
                    }
                };
                let Incoming::Known(message) = frame.message else {
                    continue;
                };
                match message {
                    Message::Hello(hello) if writer.is_some() => {
                        if hello.protocol_version != PROTOCOL_VERSION {
                            log::info(&format!(
                                "agent \"{}\" speaks protocol {}, not {PROTOCOL_VERSION}",
                                hello.software, hello.protocol_version
                            ));
                            return;
                        }
                        let features: Vec<String> = hello
                            .features
                            .into_iter()
                            .filter(|f| AGENT_FEATURES.contains(&f.as_str()))
                            .collect();
                        log::info(&format!(
                            "agent connected: {} ({})",
                            hello.software,
                            features.join(", ")
                        ));
                        *lock(&self.agent) = Some(AgentConn {
                            id,
                            writer: writer.take().expect("checked above"),
                            features,
                        });
                        if let Some(host) = self.host() {
                            host.features_changed();
                        }
                    }
                    m if writer.is_none() && agent_may_send(&m) => {
                        if let Some(host) = self.host() {
                            let _ = host.send(&m, &frame.payload);
                        }
                    }
                    _ => {}
                }
            }
            match reader.read(&mut chunk) {
                Ok(0) | Err(_) => return self.agent_gone(id),
                Ok(n) => decoder.push(&chunk[..n]),
            }
        }
    }

    fn agent_gone(&self, id: u64) {
        let mut agent = lock(&self.agent);
        if agent.as_ref().is_some_and(|a| a.id == id) {
            *agent = None;
            drop(agent);
            log::info("agent disconnected");
            if let Some(host) = self.host() {
                host.features_changed();
            }
        }
    }
}
