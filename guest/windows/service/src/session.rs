// Copyright 2026 The Perpendiculars Authors
// SPDX-License-Identifier: Apache-2.0

//! One conversation with the Mac over the agent port.
//!
//! The guest always speaks first: it sends `Hello` as soon as the port is
//! open, and again every few seconds until the engine answers (the engine
//! may not be listening yet when Windows opens the port). After the
//! handshake it sends `GuestInfo`, then whenever that information changes,
//! and it carries out the engine's requests.
//!
//! Nothing here is Windows-specific: the platform is behind [`Guest`], so the
//! protocol logic is tested on any OS.

use std::io::{self, Read, Write};
use std::sync::{Arc, Condvar, Mutex};
use std::time::Duration;

use perp_proto::{
    Decoder, Hello, Incoming, Message, PROTOCOL_VERSION, ProtoError, Role, ShutdownMode, encode,
    feature, negotiate,
};

use crate::log;
use crate::relay::{HostSink, Relay};

/// What the guest tools report about Windows.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct GuestInfo {
    pub os_name: String,
    pub os_version: String,
    pub os_build: String,
    pub hostname: String,
    pub ip_addresses: Vec<String>,
    /// virtio drivers Windows loads at boot (see [`BOOT_DRIVERS`]).
    pub boot_drivers: Vec<String>,
    /// [`perp_proto::tools_digest`] of the installed tools, when known.
    pub tools_digest: Option<String>,
}

/// virtio storage drivers whose boot-start install the engine wants to
/// know of: with one, Windows can boot from that kind of disk.
pub const BOOT_DRIVERS: &[&str] = &["viostor"];

impl GuestInfo {
    fn to_message(&self) -> Message {
        Message::GuestInfo {
            os_name: self.os_name.clone(),
            os_version: self.os_version.clone(),
            os_build: self.os_build.clone(),
            hostname: self.hostname.clone(),
            ip_addresses: self.ip_addresses.clone(),
            boot_drivers: self.boot_drivers.clone(),
            tools_digest: self.tools_digest.clone(),
        }
    }
}

/// Why Windows did not start a shutdown.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ShutdownError {
    /// Someone is signed in. To the service, in its own session, that is
    /// another user, and Windows refuses without forcing them off.
    SomeoneSignedIn,
    Failed(String),
}

impl std::fmt::Display for ShutdownError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::SomeoneSignedIn => f.write_str("someone is signed in to Windows"),
            Self::Failed(e) => f.write_str(e),
        }
    }
}

/// The operating system side of the agent.
pub trait Guest: Send + Sync + 'static {
    fn info(&self) -> GuestInfo;
    /// Sets the system clock to `unix_ms` (UTC milliseconds).
    fn set_time(&self, unix_ms: i64) -> Result<(), String>;
    /// Starts a clean shutdown or restart and returns at once.
    fn shutdown(&self, mode: ShutdownMode) -> Result<(), ShutdownError>;
    /// Puts new guest tools (file name, contents) in place of the
    /// installed ones; they take over at [`Guest::restart_tools`].
    fn update_tools(&self, _files: &[(String, Vec<u8>)]) -> Result<(), String> {
        Err("these guest tools cannot update themselves".into())
    }
    /// Restarts the guest tools a moment from now, once the answer to the
    /// update has gone out.
    fn restart_tools(&self) {}
}

/// Features the guest tools implement.
pub const GUEST_FEATURES: &[&str] = &[
    feature::GUEST_INFO,
    feature::TIME_SYNC,
    feature::SHUTDOWN,
    feature::TOOLS_UPDATE,
];

pub fn guest_hello() -> Hello {
    guest_hello_with(None)
}

/// Our Hello, including what a connected agent adds.
pub fn guest_hello_with(relay: Option<&Relay>) -> Hello {
    let mut features: Vec<String> = GUEST_FEATURES.iter().map(|s| s.to_string()).collect();
    if let Some(relay) = relay {
        features.extend(relay.agent_features());
    }
    Hello {
        protocol_version: PROTOCOL_VERSION,
        role: Role::Guest,
        software: format!("Perpendiculars Guest Tools {}", env!("CARGO_PKG_VERSION")),
        features,
    }
}

#[derive(Debug, Clone)]
pub struct Timing {
    /// How long to wait for the engine's `Hello` before saying it again.
    pub hello_retry: Duration,
    /// How often to look for changes to [`GuestInfo`].
    pub info_refresh: Duration,
}

impl Default for Timing {
    fn default() -> Self {
        Self {
            hello_retry: Duration::from_secs(5),
            info_refresh: Duration::from_secs(30),
        }
    }
}

#[derive(Default)]
struct State {
    /// Features agreed with the engine; `None` until the handshake.
    features: Option<Vec<String>>,
    /// Set when the engine said Hello (again): send GuestInfo now.
    info_due: bool,
    /// Our Hello awaits the engine's answer. A Hello from the engine when
    /// none does comes from an engine that is new to us (the VM was
    /// suspended and resumed): we say Hello back so it learns our features.
    hello_pending: bool,
    /// New guest tools received so far.
    staged: crate::update::Staged,
    done: bool,
}

struct Shared<W> {
    writer: Mutex<W>,
    state: Mutex<State>,
    wake: Condvar,
    relay: Option<Arc<Relay>>,
}

impl<W: Write> Shared<W> {
    fn send(&self, message: &Message) -> io::Result<()> {
        self.send_with(message, &[])
    }

    fn send_with(&self, message: &Message, payload: &[u8]) -> io::Result<()> {
        let bytes = encode(message, payload).map_err(io::Error::other)?;
        let mut w = self.writer.lock().unwrap_or_else(|e| e.into_inner());
        w.write_all(&bytes)?;
        w.flush()
    }

    fn hello(&self) -> Hello {
        guest_hello_with(self.relay.as_deref())
    }

    fn send_hello(&self) -> io::Result<()> {
        self.state().hello_pending = true;
        self.send(&Message::Hello(self.hello()))
    }

    fn state(&self) -> std::sync::MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(|e| e.into_inner())
    }

    fn has(&self, feature: &str) -> bool {
        self.state()
            .features
            .as_ref()
            .is_some_and(|f| f.iter().any(|x| x == feature))
    }
}

impl<W: Write + Send> HostSink for Shared<W> {
    fn send(&self, message: &Message, payload: &[u8]) -> io::Result<()> {
        if self.state().features.is_none() {
            return Ok(()); // not until the handshake
        }
        self.send_with(message, payload)
    }

    fn features_changed(&self) {
        let _ = self.send_hello();
    }
}

/// Talks to the engine until the port closes or an error occurs.
///
/// `reader` and `writer` are the two directions of the same port; reads and
/// writes happen on different threads. With a `relay`, messages for the
/// per-user agent are passed to it.
pub fn run<R, W>(
    mut reader: R,
    writer: W,
    guest: Arc<dyn Guest>,
    timing: &Timing,
    relay: Option<Arc<Relay>>,
) -> Result<(), ProtoError>
where
    R: Read,
    W: Write + Send + 'static,
{
    let shared = Arc::new(Shared {
        writer: Mutex::new(writer),
        state: Mutex::default(),
        wake: Condvar::new(),
        relay: relay.clone(),
    });
    // Join the relay before the first Hello: an agent that connects in
    // between would otherwise find no engine to announce its features to,
    // and the engine would never hear of the clipboard.
    if let Some(relay) = &relay {
        relay.set_host(Some(shared.clone()));
    }
    if let Err(e) = shared.send_hello() {
        if let Some(relay) = &relay {
            relay.set_host(None);
        }
        return Err(e.into());
    }

    let helper = {
        let (shared, guest, timing) = (shared.clone(), guest.clone(), timing.clone());
        std::thread::spawn(move || background(&shared, guest.as_ref(), &timing))
    };

    let result = read_loop(&mut reader, &shared, guest.as_ref());
    if let Some(relay) = &relay {
        relay.set_host(None);
    }

    shared.state().done = true;
    shared.wake.notify_all();
    let _ = helper.join();
    result
}

/// Repeats `Hello` until the engine answers, then keeps `GuestInfo` current.
fn background<W: Write>(shared: &Shared<W>, guest: &dyn Guest, timing: &Timing) {
    let mut last_sent: Option<GuestInfo> = None;
    let mut state = shared.state();
    loop {
        if state.done {
            return;
        }
        let Some(features) = state.features.clone() else {
            let (s, timeout) = shared
                .wake
                .wait_timeout(state, timing.hello_retry)
                .unwrap_or_else(|e| e.into_inner());
            state = s;
            if timeout.timed_out() && state.features.is_none() && !state.done {
                drop(state);
                if shared.send_hello().is_err() {
                    return;
                }
                state = shared.state();
            }
            continue;
        };
        if state.info_due {
            state.info_due = false;
            last_sent = None;
        }
        drop(state);

        if features.iter().any(|f| f == feature::GUEST_INFO) {
            let info = guest.info();
            if last_sent.as_ref() != Some(&info) {
                if shared.send(&info.to_message()).is_err() {
                    return;
                }
                last_sent = Some(info);
            }
        }

        state = shared.state();
        if state.done || state.info_due {
            continue;
        }
        state = shared
            .wake
            .wait_timeout(state, timing.info_refresh)
            .unwrap_or_else(|e| e.into_inner())
            .0;
    }
}

fn read_loop<R: Read, W: Write>(
    reader: &mut R,
    shared: &Shared<W>,
    guest: &dyn Guest,
) -> Result<(), ProtoError> {
    let mut decoder = Decoder::new();
    let mut chunk = vec![0u8; 64 * 1024];
    loop {
        while let Some(frame) = decoder.next_frame()? {
            handle(shared, guest, frame.message, &frame.payload)?;
        }
        let n = reader.read(&mut chunk)?;
        if n == 0 {
            return Ok(());
        }
        decoder.push(&chunk[..n]);
    }
}

fn handle<W: Write>(
    shared: &Shared<W>,
    guest: &dyn Guest,
    message: Incoming,
    payload: &[u8],
) -> Result<(), ProtoError> {
    let Incoming::Known(message) = message else {
        return Ok(());
    };
    if perp_clipboard::is_clipboard_message(&message) {
        if shared.has(feature::CLIPBOARD)
            && let Some(relay) = &shared.relay
        {
            relay.to_agent(&message, payload);
        }
        return Ok(());
    }
    if matches!(message, Message::SetDisplay { .. }) {
        // The resolution is set on the user's desktop.
        if shared.has(feature::DISPLAY)
            && let Some(relay) = &shared.relay
        {
            relay.to_agent(&message, payload);
        }
        return Ok(());
    }
    if let Message::ListApps { request } | Message::Open { request, .. } = message {
        // Apps belong to the signed-in user: the agent lists and opens
        // them. Without one, say so at once rather than leave the Mac
        // waiting.
        let passed = shared.has(feature::APPS)
            && shared
                .relay
                .as_ref()
                .is_some_and(|relay| relay.to_agent(&message, payload));
        if !passed {
            let why = perp_proto::NO_USER.to_string();
            let answer = match message {
                Message::ListApps { .. } => Message::Apps {
                    request,
                    apps: Vec::new(),
                    error: why,
                },
                _ => Message::Opened {
                    request,
                    ok: false,
                    detail: why,
                },
            };
            shared.send(&answer)?;
        }
        return Ok(());
    }
    if let Message::TypeText { request, .. }
    | Message::PressKeys { request, .. }
    | Message::ListWindows { request }
    | Message::FocusWindow { request, .. } = message
    {
        // Typing and windows belong to the signed-in user's desktop.
        let passed = shared.has(feature::INPUT)
            && shared
                .relay
                .as_ref()
                .is_some_and(|relay| relay.to_agent(&message, payload));
        if !passed {
            let why = perp_proto::NO_USER.to_string();
            let answer = match message {
                Message::ListWindows { .. } => Message::Windows {
                    request,
                    windows: Vec::new(),
                    error: why,
                },
                _ => Message::InputDone {
                    request,
                    ok: false,
                    detail: why,
                },
            };
            shared.send(&answer)?;
        }
        return Ok(());
    }
    if matches!(message, Message::SharedFolders { .. }) {
        // Drives belong to the user's logon, so the agent maps them.
        if shared.has(feature::SHARED_FOLDERS)
            && let Some(relay) = &shared.relay
        {
            relay.to_agent(&message, payload);
        }
        return Ok(());
    }
    match message {
        Message::Hello(theirs) => {
            let unsolicited = !std::mem::take(&mut shared.state().hello_pending);
            let agreed = negotiate(&shared.hello(), &theirs)?;
            log::info(&format!(
                "connected to {} (features: {})",
                agreed.peer.software,
                agreed.features.join(", ")
            ));
            let mut state = shared.state();
            state.features = Some(agreed.features);
            state.info_due = true;
            drop(state);
            shared.wake.notify_all();
            if unsolicited {
                log::info("the engine started again (the VM was resumed): saying hello");
                shared.send_hello()?;
            }
        }
        Message::Ping { seq } => shared.send(&Message::Pong { seq })?,
        Message::TimeSync { unix_ms } if shared.has(feature::TIME_SYNC) => {
            if let Err(e) = guest.set_time(unix_ms) {
                log::info(&format!("could not set the clock: {e}"));
            }
        }
        Message::ToolsFile { name, sha256 } if shared.has(feature::TOOLS_UPDATE) => {
            shared.state().staged.add(&name, &sha256, payload);
        }
        Message::ToolsInstall { version } if shared.has(feature::TOOLS_UPDATE) => {
            let staged = shared.state().staged.take();
            let result = staged.and_then(|files| guest.update_tools(&files));
            match &result {
                Ok(()) => log::info(&format!("installed guest tools {version}; restarting")),
                Err(e) => log::info(&format!("could not install guest tools {version}: {e}")),
            }
            shared.send(&Message::ToolsInstalled {
                ok: result.is_ok(),
                detail: result.clone().err().unwrap_or_default(),
            })?;
            if result.is_ok() {
                guest.restart_tools();
            }
        }
        Message::Shutdown { mode } if shared.has(feature::SHUTDOWN) => {
            log::info(&format!("the Mac asked for {mode:?}"));
            match guest.shutdown(mode) {
                Ok(()) => shared.send(&Message::ShutdownStarted)?,
                // In the signed-in user's session the agent can: Windows
                // then shuts down as from their Start menu.
                Err(ShutdownError::SomeoneSignedIn)
                    if shared
                        .relay
                        .as_ref()
                        .is_some_and(|relay| relay.to_agent(&Message::Shutdown { mode }, &[])) =>
                {
                    log::info("someone is signed in: the agent shuts Windows down");
                }
                Err(e) => log::info(&format!("could not start the shutdown: {e}")),
            }
        }
        _ => {}
    }
    Ok(())
}

/// Sleeps that end early when the agent is told to stop.
#[derive(Default)]
pub struct StopSignal {
    stopped: Mutex<bool>,
    wake: Condvar,
}

impl StopSignal {
    pub fn stop(&self) {
        *self.stopped.lock().unwrap_or_else(|e| e.into_inner()) = true;
        self.wake.notify_all();
    }

    pub fn is_stopped(&self) -> bool {
        *self.stopped.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// Waits for `d`; returns true if the agent was stopped meanwhile.
    pub fn sleep(&self, d: Duration) -> bool {
        let guard = self.stopped.lock().unwrap_or_else(|e| e.into_inner());
        let (guard, _) = self
            .wake
            .wait_timeout_while(guard, d, |stopped| !*stopped)
            .unwrap_or_else(|e| e.into_inner());
        *guard
    }
}

/// The agent's main loop: open the port, talk, and reopen it whenever it
/// closes (Windows restarting the driver, the VM being paused and resumed),
/// until `stop` is signalled.
pub fn serve<P, R, W>(
    stop: &StopSignal,
    guest: Arc<dyn Guest>,
    timing: &Timing,
    mut open: impl FnMut() -> io::Result<P>,
    split: impl Fn(P) -> io::Result<(R, W)>,
    relay: Option<Arc<Relay>>,
) where
    R: Read,
    W: Write + Send + 'static,
{
    let mut last_error = String::new();
    while !stop.is_stopped() {
        let halves = open().and_then(&split);
        match halves {
            Ok((reader, writer)) => {
                last_error.clear();
                match run(reader, writer, guest.clone(), timing, relay.clone()) {
                    Ok(()) => log::info("the port closed"),
                    Err(e) => log::info(&format!("connection ended: {e}")),
                }
                if stop.sleep(Duration::from_secs(1)) {
                    break;
                }
            }
            Err(e) => {
                // The port appears once the VirtIO serial driver is loaded;
                // log each distinct failure once rather than every retry.
                let text = e.to_string();
                if text != last_error {
                    log::info(&format!("waiting for the agent port: {text}"));
                    last_error = text;
                }
                if stop.sleep(Duration::from_secs(2)) {
                    break;
                }
            }
        }
    }
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use perp_proto::Channel;
    use std::os::unix::net::UnixStream;
    use std::sync::atomic::{AtomicUsize, Ordering};

    type Files = Vec<(String, Vec<u8>)>;

    #[derive(Default)]
    struct FakeGuest {
        info: Mutex<GuestInfo>,
        times: Mutex<Vec<i64>>,
        shutdowns: Mutex<Vec<ShutdownMode>>,
        info_calls: AtomicUsize,
        /// Each update's files: (name, contents).
        updates: Mutex<Vec<Files>>,
        restarts: AtomicUsize,
    }

    impl Guest for FakeGuest {
        fn info(&self) -> GuestInfo {
            self.info_calls.fetch_add(1, Ordering::SeqCst);
            self.info.lock().unwrap().clone()
        }
        fn set_time(&self, unix_ms: i64) -> Result<(), String> {
            self.times.lock().unwrap().push(unix_ms);
            Ok(())
        }
        fn shutdown(&self, mode: ShutdownMode) -> Result<(), ShutdownError> {
            self.shutdowns.lock().unwrap().push(mode);
            Ok(())
        }
        fn update_tools(&self, files: &[(String, Vec<u8>)]) -> Result<(), String> {
            self.updates.lock().unwrap().push(files.to_vec());
            Ok(())
        }
        fn restart_tools(&self) {
            self.restarts.fetch_add(1, Ordering::SeqCst);
        }
    }

    fn fake() -> Arc<FakeGuest> {
        let g = FakeGuest::default();
        *g.info.lock().unwrap() = GuestInfo {
            os_name: "Windows 11 Pro".into(),
            os_version: "24H2".into(),
            os_build: "26100.2605".into(),
            hostname: "PERP-TEST".into(),
            ip_addresses: vec!["10.0.2.15".into()],
            boot_drivers: vec!["viostor".into()],
            tools_digest: Some("ab".repeat(32)),
        };
        Arc::new(g)
    }

    fn host_hello(features: &[&str]) -> Hello {
        Hello {
            protocol_version: PROTOCOL_VERSION,
            role: Role::Host,
            software: "test engine".into(),
            features: features.iter().map(|s| s.to_string()).collect(),
        }
    }

    fn fast() -> Timing {
        Timing {
            hello_retry: Duration::from_millis(50),
            info_refresh: Duration::from_millis(50),
        }
    }

    fn start(
        guest: Arc<FakeGuest>,
    ) -> (
        Channel<UnixStream>,
        std::thread::JoinHandle<Result<(), ProtoError>>,
    ) {
        let (host, guest_end) = UnixStream::pair().unwrap();
        host.set_read_timeout(Some(Duration::from_secs(5))).unwrap();
        let session = std::thread::spawn(move || {
            let reader = guest_end.try_clone().unwrap();
            run(reader, guest_end, guest, &fast(), None)
        });
        (Channel::new(host), session)
    }

    fn recv(host: &mut Channel<UnixStream>) -> Message {
        match host.recv().unwrap().message {
            Incoming::Known(m) => m,
            other => panic!("unexpected {other:?}"),
        }
    }

    /// Receives until a message other than a repeated Hello arrives.
    fn recv_skip_hello(host: &mut Channel<UnixStream>) -> Message {
        loop {
            match recv(host) {
                Message::Hello(_) => continue,
                m => return m,
            }
        }
    }

    #[test]
    fn speaks_first_and_serves_requests() {
        let guest = fake();
        let (mut host, session) = start(guest.clone());

        let Message::Hello(h) = recv(&mut host) else {
            panic!("the guest must say Hello first")
        };
        assert_eq!(h.role, Role::Guest);
        assert!(h.software.starts_with("Perpendiculars Guest Tools"));

        host.send(&Message::Hello(host_hello(perp_proto::feature::ALL)), &[])
            .unwrap();
        match recv_skip_hello(&mut host) {
            Message::GuestInfo {
                os_name, hostname, ..
            } => {
                assert_eq!(os_name, "Windows 11 Pro");
                assert_eq!(hostname, "PERP-TEST");
            }
            other => panic!("expected GuestInfo, got {other:?}"),
        }

        host.send(&Message::Ping { seq: 7 }, &[]).unwrap();
        assert_eq!(recv_skip_hello(&mut host), Message::Pong { seq: 7 });

        host.send(
            &Message::TimeSync {
                unix_ms: 1_700_000_000_000,
            },
            &[],
        )
        .unwrap();
        host.send(
            &Message::Shutdown {
                mode: ShutdownMode::Reboot,
            },
            &[],
        )
        .unwrap();
        assert_eq!(recv_skip_hello(&mut host), Message::ShutdownStarted);
        assert_eq!(*guest.times.lock().unwrap(), vec![1_700_000_000_000]);
        assert_eq!(*guest.shutdowns.lock().unwrap(), vec![ShutdownMode::Reboot]);

        drop(host);
        session.join().unwrap().unwrap();
    }

    #[test]
    fn installs_new_tools_and_restarts() {
        let guest = fake();
        let (mut host, session) = start(guest.clone());
        recv(&mut host);
        host.send(&Message::Hello(host_hello(perp_proto::feature::ALL)), &[])
            .unwrap();
        match recv_skip_hello(&mut host) {
            Message::GuestInfo { tools_digest, .. } => {
                assert_eq!(tools_digest, Some("ab".repeat(32)))
            }
            other => panic!("expected GuestInfo, got {other:?}"),
        }

        let tools_file = |name: &str, data: &[u8], sha256: String| {
            (
                Message::ToolsFile {
                    name: name.into(),
                    sha256,
                },
                data.to_vec(),
            )
        };
        let install = Message::ToolsInstall {
            version: "9.9.9".into(),
        };

        // A damaged file: nothing is installed.
        let (m, p) = tools_file("perp-agent.exe", b"agent", "00".repeat(32));
        host.send(&m, &p).unwrap();
        host.send(&install, &[]).unwrap();
        match recv_skip_hello(&mut host) {
            Message::ToolsInstalled { ok, detail } => {
                assert!(!ok);
                assert_eq!(detail, "perp-agent.exe arrived damaged");
            }
            other => panic!("expected ToolsInstalled, got {other:?}"),
        }
        assert!(guest.updates.lock().unwrap().is_empty());

        for (name, data) in [
            ("perp-service.exe", &b"service"[..]),
            ("perp-agent.exe", b"agent"),
        ] {
            let (m, p) = tools_file(name, data, perp_proto::sha256_hex(data));
            host.send(&m, &p).unwrap();
        }
        host.send(&install, &[]).unwrap();
        assert_eq!(
            recv_skip_hello(&mut host),
            Message::ToolsInstalled {
                ok: true,
                detail: String::new()
            }
        );
        assert_eq!(
            *guest.updates.lock().unwrap(),
            vec![vec![
                ("perp-agent.exe".to_string(), b"agent".to_vec()),
                ("perp-service.exe".to_string(), b"service".to_vec()),
            ]]
        );
        // The restart comes right after the answer is sent.
        let deadline = std::time::Instant::now() + Duration::from_secs(5);
        while guest.restarts.load(Ordering::SeqCst) == 0 && std::time::Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(10));
        }
        assert_eq!(guest.restarts.load(Ordering::SeqCst), 1);
        drop(host);
        session.join().unwrap().unwrap();
    }

    #[test]
    fn repeats_hello_until_answered() {
        let (mut host, session) = start(fake());
        for _ in 0..3 {
            assert!(matches!(recv(&mut host), Message::Hello(_)));
        }
        drop(host);
        session.join().unwrap().unwrap();
    }

    #[test]
    fn says_hello_to_an_engine_that_is_new_to_it() {
        // A resumed VM: the tools think they are connected, and a new
        // engine says Hello first.
        let (mut host, session) = start(fake());
        recv(&mut host);
        host.send(&Message::Hello(host_hello(&["guest-info"])), &[])
            .unwrap();
        assert!(matches!(
            recv_skip_hello(&mut host),
            Message::GuestInfo { .. }
        ));
        host.send(&Message::Hello(host_hello(&["guest-info"])), &[])
            .unwrap();
        let deadline = std::time::Instant::now() + Duration::from_secs(5);
        loop {
            assert!(std::time::Instant::now() < deadline, "no hello back");
            if matches!(recv(&mut host), Message::Hello(_)) {
                break;
            }
        }
        // Our answer ends it: no hello after that.
        host.send(&Message::Hello(host_hello(&["guest-info"])), &[])
            .unwrap();
        host.get_ref()
            .set_read_timeout(Some(Duration::from_millis(300)))
            .unwrap();
        while let Ok(frame) = host.recv() {
            assert!(
                !matches!(frame.message, Incoming::Known(Message::Hello(_))),
                "hellos back and forth"
            );
        }
        drop(host);
        session.join().unwrap().unwrap();
    }

    #[test]
    fn sends_guest_info_again_when_it_changes() {
        let guest = fake();
        let (mut host, session) = start(guest.clone());
        recv(&mut host);
        host.send(&Message::Hello(host_hello(&["guest-info"])), &[])
            .unwrap();
        assert!(matches!(
            recv_skip_hello(&mut host),
            Message::GuestInfo { .. }
        ));
        guest.info.lock().unwrap().ip_addresses = vec!["192.168.64.5".into()];
        match recv_skip_hello(&mut host) {
            Message::GuestInfo { ip_addresses, .. } => {
                assert_eq!(ip_addresses, vec!["192.168.64.5".to_string()])
            }
            other => panic!("expected GuestInfo, got {other:?}"),
        }
        // Unchanged information is not sent again.
        let calls = guest.info_calls.load(Ordering::SeqCst);
        std::thread::sleep(Duration::from_millis(200));
        assert!(guest.info_calls.load(Ordering::SeqCst) > calls);
        host.get_ref()
            .set_read_timeout(Some(Duration::from_millis(100)))
            .unwrap();
        assert!(host.recv().is_err(), "no repeat of unchanged info");
        drop(host);
        session.join().unwrap().unwrap();
    }

    #[test]
    fn ignores_features_the_engine_did_not_offer() {
        let guest = fake();
        let (mut host, session) = start(guest.clone());
        recv(&mut host);
        host.send(&Message::Hello(host_hello(&["time-sync"])), &[])
            .unwrap();
        host.send(
            &Message::Shutdown {
                mode: ShutdownMode::PowerOff,
            },
            &[],
        )
        .unwrap();
        host.send(&Message::Ping { seq: 1 }, &[]).unwrap();
        // No GuestInfo (not offered) and no ShutdownStarted: just the Pong.
        assert_eq!(recv_skip_hello(&mut host), Message::Pong { seq: 1 });
        assert!(guest.shutdowns.lock().unwrap().is_empty());
        drop(host);
        session.join().unwrap().unwrap();
    }

    #[test]
    fn ends_on_protocol_version_mismatch() {
        let (mut host, session) = start(fake());
        recv(&mut host);
        let mut hello = host_hello(&[]);
        hello.protocol_version = PROTOCOL_VERSION + 1;
        host.send(&Message::Hello(hello), &[]).unwrap();
        assert!(matches!(
            session.join().unwrap(),
            Err(ProtoError::VersionMismatch { .. })
        ));
    }

    #[test]
    fn serve_reopens_the_port() {
        let stop = Arc::new(StopSignal::default());
        let opened = Arc::new(AtomicUsize::new(0));
        let (tx, rx) = std::sync::mpsc::channel();
        let worker = {
            let (stop, opened) = (stop.clone(), opened.clone());
            std::thread::spawn(move || {
                serve(
                    &stop,
                    fake(),
                    &fast(),
                    || {
                        opened.fetch_add(1, Ordering::SeqCst);
                        let (host, guest) = UnixStream::pair()?;
                        tx.send(host).unwrap();
                        Ok(guest)
                    },
                    |s: UnixStream| Ok((s.try_clone()?, s)),
                    None,
                )
            })
        };
        // Close the first connection: the agent opens the port again.
        let first = rx.recv_timeout(Duration::from_secs(5)).unwrap();
        drop(first);
        let second = rx.recv_timeout(Duration::from_secs(5)).unwrap();
        let mut host = Channel::new(second);
        assert!(matches!(recv(&mut host), Message::Hello(_)));
        stop.stop();
        drop(host);
        worker.join().unwrap();
        assert!(opened.load(Ordering::SeqCst) >= 2);
    }

    #[test]
    fn relays_between_the_engine_and_the_user_agent() {
        use perp_proto::ClipFormat;
        let relay = Arc::new(Relay::new());
        let (host_end, guest_end) = UnixStream::pair().unwrap();
        host_end
            .set_read_timeout(Some(Duration::from_secs(5)))
            .unwrap();
        let session = {
            let relay = relay.clone();
            std::thread::spawn(move || {
                let reader = guest_end.try_clone().unwrap();
                run(reader, guest_end, fake(), &fast(), Some(relay))
            })
        };
        let mut host = Channel::new(host_end);
        let has_clipboard = |h: &Hello| {
            h.features
                .iter()
                .any(|f| f == perp_proto::feature::CLIPBOARD)
        };

        let Message::Hello(first) = recv(&mut host) else {
            panic!()
        };
        assert!(!has_clipboard(&first), "no agent yet");
        host.send(&Message::Hello(host_hello(perp_proto::feature::ALL)), &[])
            .unwrap();

        // The user's agent connects and offers the clipboard.
        let (agent_end, service_end) = UnixStream::pair().unwrap();
        agent_end
            .set_read_timeout(Some(Duration::from_secs(5)))
            .unwrap();
        let agent_thread = {
            let relay = relay.clone();
            std::thread::spawn(move || {
                let reader = service_end.try_clone().unwrap();
                relay.serve_agent(reader, Box::new(service_end));
            })
        };
        let mut agent = Channel::new(agent_end);
        agent
            .send(
                &Message::Hello(Hello {
                    protocol_version: PROTOCOL_VERSION,
                    role: Role::Guest,
                    software: "test agent".into(),
                    features: vec![
                        "clipboard".into(),
                        "shared-folders".into(),
                        "display".into(),
                        "apps".into(),
                        "input".into(),
                        "something-else".into(),
                    ],
                }),
                &[],
            )
            .unwrap();
        let again = loop {
            match recv(&mut host) {
                Message::Hello(h) if has_clipboard(&h) => break h,
                _ => continue,
            }
        };
        assert!(!again.features.contains(&"something-else".to_string()));
        host.send(&Message::Hello(host_hello(perp_proto::feature::ALL)), &[])
            .unwrap();

        // Engine -> agent.
        let grab = Message::ClipboardGrab {
            serial: 4,
            formats: vec![ClipFormat::Text],
        };
        // The service may still be taking in the engine's Hello: retry until
        // the clipboard is agreed and the grab comes through.
        agent
            .get_ref()
            .set_read_timeout(Some(Duration::from_millis(200)))
            .unwrap();
        let mut got = None;
        for _ in 0..25 {
            host.send(&grab, &[]).unwrap();
            if let Ok(frame) = agent.recv() {
                got = Some(frame.message);
                break;
            }
        }
        assert_eq!(got, Some(Incoming::Known(grab)));

        // Agent -> engine, payload included.
        agent
            .send(
                &Message::ClipboardData {
                    serial: 1,
                    format: ClipFormat::Text,
                },
                b"from Windows",
            )
            .unwrap();
        let frame = loop {
            let f = host.recv().unwrap();
            if matches!(f.message, Incoming::Known(Message::ClipboardData { .. })) {
                break f;
            }
        };
        assert_eq!(frame.payload, b"from Windows");

        // Shared folders go to the agent, and its answer back.
        let offer = Message::SharedFolders {
            server: "10.0.2.4".into(),
            user: "ada".into(),
            password: "pw".into(),
            folders: vec![perp_proto::SharedFolder {
                share: "Home".into(),
                label: "Mac Home".into(),
                read_only: false,
            }],
        };
        host.send(&offer, &[]).unwrap();
        let got = loop {
            if let Ok(frame) = agent.recv() {
                break frame.message;
            }
        };
        assert_eq!(got, Incoming::Known(offer));
        let mapped = Message::SharedFoldersMapped {
            results: vec![perp_proto::MappedFolder {
                share: "Home".into(),
                drive: Some("Z:".into()),
                error: None,
            }],
        };
        agent.send(&mapped, &[]).unwrap();
        loop {
            if recv(&mut host) == mapped {
                break;
            }
        }

        // The window's size goes to the agent, and the mode it set back.
        let size = Message::SetDisplay {
            width: 1512,
            height: 944,
            scale_percent: 100,
        };
        host.send(&size, &[]).unwrap();
        let got = loop {
            if let Ok(frame) = agent.recv() {
                break frame.message;
            }
        };
        assert_eq!(got, Incoming::Known(size));
        let changed = Message::DisplayChanged {
            width: 1512,
            height: 944,
            scale_percent: 100,
        };
        agent.send(&changed, &[]).unwrap();
        loop {
            if recv(&mut host) == changed {
                break;
            }
        }

        // Apps: the request goes to the agent, the list back.
        let list = Message::ListApps { request: 3 };
        host.send(&list, &[]).unwrap();
        let got = loop {
            if let Ok(frame) = agent.recv() {
                break frame.message;
            }
        };
        assert_eq!(got, Incoming::Known(list.clone()));
        let apps = Message::Apps {
            request: 3,
            apps: vec![perp_proto::WindowsApp {
                name: "Microsoft Edge".into(),
                id: "MSEdge".into(),
            }],
            error: String::new(),
        };
        agent.send(&apps, &[]).unwrap();
        loop {
            if recv(&mut host) == apps {
                break;
            }
        }

        // Typing and windows: to the agent, and its answers back.
        let typing = Message::TypeText {
            request: 5,
            text: "héllo\n".into(),
        };
        host.send(&typing, &[]).unwrap();
        let got = loop {
            if let Ok(frame) = agent.recv() {
                break frame.message;
            }
        };
        assert_eq!(got, Incoming::Known(typing));
        let done = Message::InputDone {
            request: 5,
            ok: true,
            detail: String::new(),
        };
        agent.send(&done, &[]).unwrap();
        loop {
            if recv(&mut host) == done {
                break;
            }
        }
        let windows = Message::Windows {
            request: 6,
            windows: vec![],
            error: String::new(),
        };
        agent.send(&windows, &[]).unwrap();
        loop {
            if recv(&mut host) == windows {
                break;
            }
        }

        // The agent leaves: the clipboard is no longer offered.
        drop(agent);
        agent_thread.join().unwrap();
        loop {
            if let Message::Hello(h) = recv(&mut host)
                && !has_clipboard(&h)
            {
                break;
            }
        }
        // With no one signed in, asking for apps is answered at once.
        host.send(&list, &[]).unwrap();
        loop {
            if let Message::Apps { request, error, .. } = recv(&mut host) {
                assert_eq!(request, 3);
                assert_eq!(error, "no one is signed in to Windows");
                break;
            }
        }
        let open = Message::Open {
            request: 4,
            target: perp_proto::OpenTarget::App {
                id: "MSEdge".into(),
            },
        };
        host.send(&open, &[]).unwrap();
        loop {
            if let Message::Opened { request, ok, .. } = recv(&mut host) {
                assert_eq!((request, ok), (4, false));
                break;
            }
        }
        // Typing and windows too.
        host.send(
            &Message::PressKeys {
                request: 7,
                keys: vec!["ctrl".into(), "c".into()],
            },
            &[],
        )
        .unwrap();
        loop {
            if let Message::InputDone {
                request,
                ok,
                detail,
            } = recv(&mut host)
            {
                assert_eq!((request, ok), (7, false));
                assert_eq!(detail, "no one is signed in to Windows");
                break;
            }
        }
        host.send(&Message::ListWindows { request: 8 }, &[])
            .unwrap();
        loop {
            if let Message::Windows { request, error, .. } = recv(&mut host) {
                assert_eq!(request, 8);
                assert!(!error.is_empty());
                break;
            }
        }
        drop(host);
        session.join().unwrap().unwrap();
    }
}
