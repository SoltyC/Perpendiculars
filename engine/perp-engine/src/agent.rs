// Copyright 2026 The Perpendiculars Authors
// SPDX-License-Identifier: Apache-2.0

//! The engine's end of the guest tools channel.
//!
//! QEMU exposes the virtio-serial port `org.perpendiculars.agent.0` as a Unix
//! socket. A background thread keeps a connection to it and speaks
//! [`perp_proto`]. The guest tools always speak first (a `Hello` each time
//! they open the port, e.g. after Windows restarts, or when what they can do
//! changes); the engine answers with its own `Hello`. Speaking only in reply
//! means nothing stale sits in the channel while Windows is not listening.
//!
//! With a clipboard (the Mac's pasteboard), a second thread shares it with
//! Windows through [`perp_clipboard::ClipSync`]. With shared folders, the
//! engine tells the guest tools after each handshake where the file server
//! is and how to log on, and they map the drives.

use std::collections::HashMap;
use std::os::unix::net::UnixStream;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Condvar, Mutex, MutexGuard};
use std::time::{Duration, Instant};

use perp_clipboard::{ClipSync, LocalClipboard, is_clipboard_message};
use perp_proto::{
    Channel, Hello, Incoming, MappedFolder, Message, OpenTarget, PROTOCOL_VERSION, Role,
    SharedFolder, ShutdownMode, WindowsApp, encode, feature, negotiate,
};

use crate::apps::{PathError, ShareLocation, windows_path};

/// How often the Mac's clipboard is checked for changes.
const CLIPBOARD_POLL: Duration = Duration::from_millis(250);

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
    /// virtio drivers Windows loads at boot ("viostor": it can boot from a
    /// virtio disk).
    pub boot_drivers: Vec<String>,
    /// The resolution Windows reported last (resizable displays).
    /// Width, height and scaling (percent).
    pub display_mode: Option<(u32, u32, u32)>,
    /// What Windows made of the shared folders.
    pub shared_folders: Vec<MappedFolder>,
    /// [`perp_proto::tools_digest`] of the tools installed in Windows.
    pub tools_digest: Option<String>,
    /// The guest tools' answer to the last update: ok, and why not.
    pub tools_answer: Option<(bool, String)>,
    /// Windows said it is shutting down, since the last
    /// [`AgentLink::request_shutdown`].
    pub shutdown_started: bool,
}

/// Why new guest tools were not installed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum UpdateError {
    /// The guest tools are not running in Windows.
    NotConnected,
    /// They are too old to be updated this way.
    Unsupported,
    /// They tried and said why it failed.
    Failed(String),
    /// No answer in time.
    NoAnswer,
}

impl std::fmt::Display for UpdateError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::NotConnected => write!(f, "the guest tools are not running in Windows"),
            Self::Unsupported => write!(
                f,
                "the guest tools in Windows are too old to update themselves: install them again from the guest tools disc"
            ),
            Self::Failed(why) => write!(f, "Windows could not install them: {why}"),
            Self::NoAnswer => write!(f, "the guest tools did not answer"),
        }
    }
}

/// Why Windows' apps could not be listed or opened.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AppsError {
    /// The guest tools are not running in Windows.
    NotConnected,
    /// No agent offers this feature (`apps` or `input`): no one is signed
    /// in, or the tools are older than it.
    Unsupported(&'static str),
    /// The guest tools said no one is signed in.
    NoUser,
    /// A Mac file Windows cannot reach.
    Path(PathError),
    /// Windows tried and said why it failed.
    Failed(String),
    /// No answer in time.
    NoAnswer,
}

impl std::fmt::Display for AppsError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::NotConnected => write!(f, "the guest tools are not running in Windows"),
            Self::Unsupported(what) => write!(
                f,
                "the guest tools offer no {}: no one is signed in to Windows, or the tools need updating (perpctl update-tools)",
                if *what == feature::INPUT {
                    "typing or windows"
                } else {
                    "apps"
                }
            ),
            Self::NoUser => write!(f, "{}", perp_proto::NO_USER),
            Self::Path(e) => write!(f, "{e}"),
            Self::Failed(why) => write!(f, "{why}"),
            Self::NoAnswer => write!(f, "Windows did not answer"),
        }
    }
}

/// Where the Mac's shared folders are served and how to log on.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SharedFolders {
    pub server: String,
    pub user: String,
    pub password: String,
    pub folders: Vec<SharedFolder>,
    /// The Mac folder behind each share (not sent: for Windows paths of
    /// Mac files).
    pub locations: Vec<ShareLocation>,
}

impl SharedFolders {
    fn message(&self) -> Message {
        Message::SharedFolders {
            server: self.server.clone(),
            user: self.user.clone(),
            password: self.password.clone(),
            folders: self.folders.clone(),
        }
    }
}

/// What the engine shares with Windows besides the basics.
#[derive(Default)]
pub struct AgentOptions {
    pub clipboard: Option<Box<dyn LocalClipboard + Send>>,
    pub shared_folders: Option<SharedFolders>,
    /// The display follows the Mac window's size (virtio-gpu): the guest
    /// tools may be asked to set Windows' resolution.
    pub display: bool,
}

/// The clipboard being shared and its sync state.
struct Clip {
    sync: ClipSync,
    local: Box<dyn LocalClipboard + Send>,
}

struct Inner {
    state: Mutex<AgentState>,
    writer: Mutex<Option<UnixStream>>,
    clip: Option<Mutex<Clip>>,
    shares: Option<SharedFolders>,
    display: bool,
    stop: AtomicBool,
    log: fn(String),
    /// Requests waiting for the guest's answer, by number: `None` until it
    /// comes.
    pending: Mutex<HashMap<u64, Option<Message>>>,
    answered: Condvar,
    next_request: AtomicU64,
}

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

pub struct AgentLink {
    inner: Arc<Inner>,
}

/// Features the engine implements, with or without a clipboard, shared
/// folders and a resizable display. Only features both sides list are
/// used, so each one the engine sends messages for must be here.
fn host_features(clipboard: bool, shared_folders: bool, display: bool) -> Vec<String> {
    let mut f = vec![
        feature::GUEST_INFO,
        feature::TIME_SYNC,
        feature::SHUTDOWN,
        feature::TOOLS_UPDATE,
        feature::APPS,
        feature::INPUT,
    ];
    if clipboard {
        f.push(feature::CLIPBOARD);
    }
    if shared_folders {
        f.push(feature::SHARED_FOLDERS);
    }
    if display {
        f.push(feature::DISPLAY);
    }
    f.into_iter().map(String::from).collect()
}

pub fn host_hello(clipboard: bool, shared_folders: bool, display: bool) -> Hello {
    Hello {
        protocol_version: PROTOCOL_VERSION,
        role: Role::Host,
        software: format!("Perpendiculars engine {}", env!("CARGO_PKG_VERSION")),
        features: host_features(clipboard, shared_folders, display),
    }
}

impl AgentLink {
    /// Starts the background thread that (re)connects to `socket`.
    pub fn start(socket: PathBuf, log: fn(String)) -> Self {
        Self::start_with_clipboard(socket, log, None)
    }

    /// Like [`AgentLink::start`], also sharing `clipboard` with Windows.
    pub fn start_with_clipboard(
        socket: PathBuf,
        log: fn(String),
        clipboard: Option<Box<dyn LocalClipboard + Send>>,
    ) -> Self {
        Self::start_with(
            socket,
            log,
            AgentOptions {
                clipboard,
                shared_folders: None,
                display: false,
            },
        )
    }

    /// Like [`AgentLink::start`], with a clipboard and shared folders.
    pub fn start_with(socket: PathBuf, log: fn(String), options: AgentOptions) -> Self {
        let inner = Arc::new(Inner {
            state: Mutex::default(),
            writer: Mutex::default(),
            clip: options.clipboard.map(|local| {
                Mutex::new(Clip {
                    sync: ClipSync::new(Role::Host),
                    local,
                })
            }),
            shares: options.shared_folders,
            display: options.display,
            stop: AtomicBool::new(false),
            log,
            pending: Mutex::default(),
            answered: Condvar::new(),
            next_request: AtomicU64::new(1),
        });
        let reader = inner.clone();
        std::thread::spawn(move || reader.connect_loop(&socket));
        if inner.clip.is_some() {
            let poller = inner.clone();
            std::thread::spawn(move || poller.clipboard_loop());
        }
        Self { inner }
    }

    pub fn state(&self) -> AgentState {
        lock(&self.inner.state).clone()
    }

    /// True when the guest tools are connected and both sides support `feature`.
    pub fn has(&self, feature: &str) -> bool {
        self.inner.has(feature)
    }

    /// Sends a message to the guest tools, if they are connected.
    pub fn send(&self, message: &Message) -> Result<(), String> {
        if !self.state().connected {
            return Err("the guest tools are not running in Windows".into());
        }
        self.inner.send(message, &[])
    }

    /// Asks Windows to shut down or restart; `state().shutdown_started`
    /// turns true when it has begun.
    pub fn request_shutdown(&self, mode: ShutdownMode) -> Result<(), String> {
        lock(&self.inner.state).shutdown_started = false;
        self.send(&Message::Shutdown { mode })
    }

    /// Sends new guest tools (file name, contents) and has Windows install
    /// them, waiting up to `wait` for the answer. On success the tools
    /// restart and connect again a few seconds later.
    pub fn update_tools(
        &self,
        files: &[(String, Vec<u8>)],
        version: &str,
        wait: Duration,
    ) -> Result<(), UpdateError> {
        if !self.state().connected {
            return Err(UpdateError::NotConnected);
        }
        if !self.has(feature::TOOLS_UPDATE) {
            return Err(UpdateError::Unsupported);
        }
        lock(&self.inner.state).tools_answer = None;
        let lost = |_| UpdateError::NotConnected;
        for (name, data) in files {
            let header = Message::ToolsFile {
                name: name.clone(),
                sha256: perp_proto::sha256_hex(data),
            };
            self.inner.send(&header, data).map_err(lost)?;
        }
        let install = Message::ToolsInstall {
            version: version.into(),
        };
        self.inner.send(&install, &[]).map_err(lost)?;
        let deadline = std::time::Instant::now() + wait;
        loop {
            if let Some((ok, detail)) = lock(&self.inner.state).tools_answer.take() {
                return if ok {
                    Ok(())
                } else {
                    Err(UpdateError::Failed(detail))
                };
            }
            if std::time::Instant::now() >= deadline {
                return Err(UpdateError::NoAnswer);
            }
            std::thread::sleep(Duration::from_millis(50));
        }
    }

    /// The apps in the signed-in user's Start menu, waiting up to `wait`.
    pub fn list_apps(&self, wait: Duration) -> Result<Vec<WindowsApp>, AppsError> {
        match self.ask(feature::APPS, |request| Message::ListApps { request }, wait)? {
            Message::Apps { apps, error, .. } if error.is_empty() => Ok(apps),
            Message::Apps { error, .. } => Err(apps_failure(error)),
            _ => Err(AppsError::NoAnswer),
        }
    }

    /// Opens `target` for the signed-in user, waiting up to `wait` for
    /// Windows to say it did.
    pub fn open(&self, target: OpenTarget, wait: Duration) -> Result<(), AppsError> {
        match self.ask(
            feature::APPS,
            |request| Message::Open { request, target },
            wait,
        )? {
            Message::Opened { ok: true, .. } => Ok(()),
            Message::Opened { detail, .. } => Err(apps_failure(detail)),
            _ => Err(AppsError::NoAnswer),
        }
    }

    /// The Windows path of a Mac file in a shared folder: on its drive once
    /// the guest tools mapped it, on the file server before.
    pub fn windows_path(&self, file: &Path) -> Result<String, AppsError> {
        let not_shared = || AppsError::Path(PathError::NotShared(file.to_path_buf()));
        let shares = self.inner.shares.as_ref().ok_or_else(not_shared)?;
        let file = std::fs::canonicalize(file)
            .map_err(|e| AppsError::Failed(format!("cannot open {}: {e}", file.display())))?;
        let mapped = lock(&self.inner.state).shared_folders.clone();
        windows_path(&file, &shares.locations, &mapped, &shares.server).map_err(AppsError::Path)
    }

    /// Types `text` as characters in the signed-in user's session.
    pub fn type_text(&self, text: String, wait: Duration) -> Result<(), AppsError> {
        let answer = self.ask(
            feature::INPUT,
            |request| Message::TypeText { request, text },
            wait,
        )?;
        input_done(answer)
    }

    /// Presses Windows' virtual keys, by name, together.
    pub fn press_keys(&self, keys: Vec<String>, wait: Duration) -> Result<(), AppsError> {
        let answer = self.ask(
            feature::INPUT,
            |request| Message::PressKeys { request, keys },
            wait,
        )?;
        input_done(answer)
    }

    /// The windows on the signed-in user's desktop, front to back.
    pub fn list_windows(
        &self,
        wait: Duration,
    ) -> Result<Vec<perp_proto::WindowsWindow>, AppsError> {
        match self.ask(
            feature::INPUT,
            |request| Message::ListWindows { request },
            wait,
        )? {
            Message::Windows { windows, error, .. } if error.is_empty() => Ok(windows),
            Message::Windows { error, .. } => Err(apps_failure(error)),
            _ => Err(AppsError::NoAnswer),
        }
    }

    /// Brings a window to the front.
    pub fn focus_window(&self, handle: u64, wait: Duration) -> Result<(), AppsError> {
        let answer = self.ask(
            feature::INPUT,
            |request| Message::FocusWindow { request, handle },
            wait,
        )?;
        input_done(answer)
    }

    fn ask(
        &self,
        feature: &'static str,
        message: impl FnOnce(u64) -> Message,
        wait: Duration,
    ) -> Result<Message, AppsError> {
        if !self.state().connected {
            return Err(AppsError::NotConnected);
        }
        if !self.has(feature) {
            return Err(AppsError::Unsupported(feature));
        }
        let request = self.inner.next_request.fetch_add(1, Ordering::SeqCst);
        lock(&self.inner.pending).insert(request, None);
        let answer = self
            .inner
            .send(&message(request), &[])
            .map_err(|_| AppsError::NotConnected)
            .and_then(|()| self.inner.wait_for(request, wait));
        lock(&self.inner.pending).remove(&request);
        answer
    }

    /// Says Hello first. After a resume the guest tools think they are
    /// still connected and wait; a Hello they did not ask for makes them
    /// say Hello back.
    pub fn greet(&self) {
        let ours = self.inner.hello();
        let _ = self.inner.send(&Message::Hello(ours), &[]);
    }

    /// Windows closed the port (QMP `VSERPORT_CHANGE` with `open: false`):
    /// the tools stopped or Windows is restarting.
    pub fn guest_port_closed(&self) {
        lock(&self.inner.state).connected = false;
    }

    pub fn stop(&self) {
        self.inner.stop.store(true, Ordering::SeqCst);
        if let Some(w) = lock(&self.inner.writer).as_ref() {
            let _ = w.shutdown(std::net::Shutdown::Both);
        }
    }
}

fn input_done(answer: Message) -> Result<(), AppsError> {
    match answer {
        Message::InputDone { ok: true, .. } => Ok(()),
        Message::InputDone { detail, .. } => Err(apps_failure(detail)),
        _ => Err(AppsError::NoAnswer),
    }
}

/// Why the guest tools said no.
fn apps_failure(why: String) -> AppsError {
    if why == perp_proto::NO_USER {
        AppsError::NoUser
    } else {
        AppsError::Failed(why)
    }
}

impl Inner {
    /// Waits for the answer to `request`.
    fn wait_for(&self, request: u64, wait: Duration) -> Result<Message, AppsError> {
        let deadline = Instant::now() + wait;
        let mut pending = lock(&self.pending);
        loop {
            if let Some(answer) = pending.get_mut(&request).and_then(Option::take) {
                return Ok(answer);
            }
            let left = deadline.saturating_duration_since(Instant::now());
            if left.is_zero() {
                return Err(AppsError::NoAnswer);
            }
            pending = self
                .answered
                .wait_timeout(pending, left)
                .unwrap_or_else(|e| e.into_inner())
                .0;
        }
    }

    /// Hands an answer to the request waiting for it (none: too late).
    fn answer(&self, request: u64, message: Message) {
        if let Some(slot) = lock(&self.pending).get_mut(&request) {
            *slot = Some(message);
            self.answered.notify_all();
        }
    }

    fn hello(&self) -> Hello {
        host_hello(self.clip.is_some(), self.shares.is_some(), self.display)
    }

    fn has(&self, feature: &str) -> bool {
        let s = lock(&self.state);
        s.connected && s.features.iter().any(|f| f == feature)
    }

    fn send(&self, message: &Message, payload: &[u8]) -> Result<(), String> {
        use std::io::Write;
        let bytes = encode(message, payload).map_err(|e| e.to_string())?;
        let mut guard = lock(&self.writer);
        let w = guard.as_mut().ok_or("not connected to the guest channel")?;
        w.write_all(&bytes).map_err(|e| e.to_string())
    }

    fn connect_loop(&self, socket: &std::path::Path) {
        while !self.stop.load(Ordering::SeqCst) {
            let Ok(stream) = UnixStream::connect(socket) else {
                std::thread::sleep(Duration::from_millis(500));
                continue;
            };
            if let Ok(w) = stream.try_clone() {
                *lock(&self.writer) = Some(w);
            }
            let mut channel = Channel::new(stream);
            while let Ok(frame) = channel.recv() {
                self.handle(frame.message, &frame.payload);
            }
            *lock(&self.writer) = None;
            lock(&self.state).connected = false;
            std::thread::sleep(Duration::from_millis(200));
        }
    }

    fn clipboard_loop(&self) {
        while !self.stop.load(Ordering::SeqCst) {
            std::thread::sleep(CLIPBOARD_POLL);
            if !self.has(feature::CLIPBOARD) {
                continue;
            }
            if let Some(clip) = &self.clip {
                let mut c = lock(clip);
                let Clip { sync, local } = &mut *c;
                for out in sync.poll(local.as_mut()) {
                    let _ = self.send(&out.message, &out.payload);
                }
            }
        }
    }

    fn handle(&self, message: Incoming, payload: &[u8]) {
        let log = self.log;
        let Incoming::Known(message) = message else {
            return;
        };
        if is_clipboard_message(&message) {
            if self.has(feature::CLIPBOARD)
                && let Some(clip) = &self.clip
            {
                let mut c = lock(clip);
                let Clip { sync, local } = &mut *c;
                for out in sync.handle(local.as_mut(), &message, payload) {
                    let _ = self.send(&out.message, &out.payload);
                }
            }
            return;
        }
        match message {
            Message::Hello(theirs) => {
                let ours = self.hello();
                match negotiate(&ours, &theirs) {
                    Ok(n) => {
                        if self.send(&Message::Hello(ours), &[]).is_ok() {
                            log(format!(
                                "guest tools connected: {} ({})",
                                theirs.software,
                                n.features.join(", ")
                            ));
                            if let Some(clip) = &self.clip {
                                lock(clip).sync.reset();
                            }
                            let sharing = n.features.iter().any(|f| f == feature::SHARED_FOLDERS);
                            let mut s = lock(&self.state);
                            // A repeated Hello (the tools' features changed)
                            // keeps what they reported before.
                            let previous = std::mem::take(&mut *s);
                            *s = AgentState {
                                connected: true,
                                software: Some(theirs.software),
                                features: n.features,
                                ..previous
                            };
                            if !sharing {
                                s.shared_folders.clear();
                            }
                            drop(s);
                            if sharing && let Some(shares) = &self.shares {
                                let _ = self.send(&shares.message(), &[]);
                            }
                        }
                    }
                    Err(e) => log(format!("guest tools refused: {e}")),
                }
            }
            Message::GuestInfo {
                os_name,
                os_version,
                os_build,
                hostname,
                ip_addresses,
                boot_drivers,
                tools_digest,
            } => {
                let mut s = lock(&self.state);
                s.boot_drivers = boot_drivers;
                s.tools_digest = tools_digest;
                s.os_name = Some(os_name);
                s.os_version = Some(os_version);
                s.os_build = Some(os_build);
                s.hostname = Some(hostname);
                s.ip_addresses = ip_addresses;
            }
            Message::Ping { seq } => {
                let _ = self.send(&Message::Pong { seq }, &[]);
            }
            Message::ShutdownStarted => {
                lock(&self.state).shutdown_started = true;
                log("guest tools: Windows is shutting down".into());
            }
            Message::DisplayChanged {
                width,
                height,
                scale_percent,
            } => {
                log(format!(
                    "guest tools: Windows' screen is {width}×{height} at {scale_percent}%"
                ));
                lock(&self.state).display_mode = Some((width, height, scale_percent));
            }
            Message::ToolsInstalled { ok, detail } => {
                if ok {
                    log("guest tools: the new tools are installed; they restart now".into());
                } else {
                    log(format!("guest tools: the update failed: {detail}"));
                }
                lock(&self.state).tools_answer = Some((ok, detail));
            }
            Message::Apps { request, .. }
            | Message::Opened { request, .. }
            | Message::Windows { request, .. }
            | Message::InputDone { request, .. } => {
                self.answer(request, message);
            }
            Message::SharedFoldersMapped { results } => {
                for r in &results {
                    match (&r.drive, &r.error) {
                        (Some(d), _) => log(format!("shared folder {} is drive {d}", r.share)),
                        (None, Some(e)) => {
                            log(format!("shared folder {} was not mapped: {e}", r.share))
                        }
                        (None, None) => {}
                    }
                }
                lock(&self.state).shared_folders = results;
            }
            _ => {}
        }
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
            "no clipboard was given to share"
        );

        guest
            .send(
                &Message::GuestInfo {
                    os_name: "Windows 11 Pro".into(),
                    os_version: "25H2".into(),
                    os_build: "26200.1".into(),
                    hostname: "WINDOWS-11".into(),
                    ip_addresses: vec!["10.0.2.15".into()],
                    boot_drivers: vec!["viostor".into()],
                    tools_digest: Some("ef".repeat(32)),
                },
                &[],
            )
            .unwrap();
        wait_for(&link, "guest info", |s| {
            s.hostname.as_deref() == Some("WINDOWS-11")
        });
        assert_eq!(link.state().boot_drivers, vec!["viostor".to_string()]);
        assert_eq!(link.state().tools_digest, Some("ef".repeat(32)));
        assert_eq!(
            link.update_tools(&[], "1", Duration::from_secs(1)),
            Err(UpdateError::Unsupported),
            "these tools did not offer updates"
        );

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
    fn sends_new_guest_tools() {
        let tmp = tempfile::tempdir().unwrap();
        let sock = tmp.path().join("agent.sock");
        let listener = UnixListener::bind(&sock).unwrap();
        let link = Arc::new(AgentLink::start(sock, quiet));
        let files = vec![
            ("perp-service.exe".to_string(), b"service".to_vec()),
            ("perp-agent.exe".to_string(), b"agent".to_vec()),
        ];
        assert_eq!(
            link.update_tools(&files, "2.0", Duration::from_secs(1)),
            Err(UpdateError::NotConnected)
        );

        let (stream, _) = listener.accept().unwrap();
        let mut guest = Channel::new(stream);
        guest
            .handshake(Hello {
                protocol_version: PROTOCOL_VERSION,
                role: Role::Guest,
                software: "tools".into(),
                features: vec![feature::TOOLS_UPDATE.into()],
            })
            .unwrap();
        wait_for(&link, "connection", |s| s.connected);

        for answer in [(false, "disk full"), (true, "")] {
            let updater = {
                let (link, files) = (link.clone(), files.clone());
                std::thread::spawn(move || link.update_tools(&files, "2.0", Duration::from_secs(5)))
            };
            for (name, data) in &files {
                let frame = guest.recv().unwrap();
                assert_eq!(
                    frame.message,
                    Incoming::Known(Message::ToolsFile {
                        name: name.clone(),
                        sha256: perp_proto::sha256_hex(data),
                    })
                );
                assert_eq!(&frame.payload, data);
            }
            assert_eq!(
                guest.recv().unwrap().message,
                Incoming::Known(Message::ToolsInstall {
                    version: "2.0".into()
                })
            );
            guest
                .send(
                    &Message::ToolsInstalled {
                        ok: answer.0,
                        detail: answer.1.into(),
                    },
                    &[],
                )
                .unwrap();
            let result = updater.join().unwrap();
            if answer.0 {
                assert_eq!(result, Ok(()));
            } else {
                assert_eq!(result, Err(UpdateError::Failed("disk full".into())));
            }
        }

        // No answer: the caller is not left waiting.
        let started = Instant::now();
        let updater = {
            let (link, files) = (link.clone(), files.clone());
            std::thread::spawn(move || link.update_tools(&files, "2.0", Duration::from_millis(300)))
        };
        assert_eq!(updater.join().unwrap(), Err(UpdateError::NoAnswer));
        assert!(started.elapsed() < Duration::from_secs(3));
        link.stop();
    }

    #[test]
    fn hands_shared_folders_to_the_guest() {
        let tmp = tempfile::tempdir().unwrap();
        let sock = tmp.path().join("agent.sock");
        let listener = UnixListener::bind(&sock).unwrap();
        let home = tmp.path().join("home");
        std::fs::create_dir_all(home.join("Documents")).unwrap();
        std::fs::write(home.join("Documents/Q3 plan.docx"), "x").unwrap();
        let offer = SharedFolders {
            server: "10.0.2.4".into(),
            user: "ada".into(),
            password: "pw".into(),
            folders: vec![SharedFolder {
                share: "Home".into(),
                label: "Mac Home".into(),
                read_only: false,
            }],
            locations: vec![ShareLocation {
                share: "Home".into(),
                folder: std::fs::canonicalize(&home).unwrap(),
            }],
        };
        let link = AgentLink::start_with(
            sock,
            quiet,
            AgentOptions {
                clipboard: None,
                shared_folders: Some(offer.clone()),
                display: false,
            },
        );
        let (stream, _) = listener.accept().unwrap();
        let mut guest = Channel::new(stream);
        let hello = |features: &[&str]| Hello {
            protocol_version: PROTOCOL_VERSION,
            role: Role::Guest,
            software: "tools".into(),
            features: features.iter().map(|f| f.to_string()).collect(),
        };

        // Without a user agent (no shared-folders feature) nothing is sent.
        guest.handshake(hello(&[feature::GUEST_INFO])).unwrap();
        let file = home.join("Documents/./Q3 plan.docx");
        assert_eq!(
            link.windows_path(&file).unwrap(),
            r"\\10.0.2.4\Home\Documents\Q3 plan.docx",
            "before the drive is mapped: on the server"
        );
        guest.send(&Message::Ping { seq: 1 }, &[]).unwrap();
        assert_eq!(
            guest.recv().unwrap().message,
            Incoming::Known(Message::Pong { seq: 1 })
        );

        // The agent logs on: the service says hello again with the feature.
        guest
            .send(
                &Message::Hello(hello(&[feature::GUEST_INFO, feature::SHARED_FOLDERS])),
                &[],
            )
            .unwrap();
        assert!(matches!(
            guest.recv().unwrap().message,
            Incoming::Known(Message::Hello(_))
        ));
        assert_eq!(
            guest.recv().unwrap().message,
            Incoming::Known(offer.message())
        );
        guest
            .send(
                &Message::SharedFoldersMapped {
                    results: vec![MappedFolder {
                        share: "Home".into(),
                        drive: Some("Z:".into()),
                        error: None,
                    }],
                },
                &[],
            )
            .unwrap();
        wait_for(&link, "mapped drives", |s| {
            s.shared_folders.first().and_then(|m| m.drive.as_deref()) == Some("Z:")
        });
        assert_eq!(
            link.windows_path(&file).unwrap(),
            r"Z:\Documents\Q3 plan.docx"
        );
        assert!(matches!(
            link.windows_path(tmp.path()),
            Err(AppsError::Path(PathError::NotShared(_)))
        ));
        assert!(matches!(
            link.windows_path(&home.join("missing.txt")),
            Err(AppsError::Failed(_))
        ));

        // The agent logs off: the drives are gone from the status.
        guest
            .send(&Message::Hello(hello(&[feature::GUEST_INFO])), &[])
            .unwrap();
        wait_for(&link, "drives cleared", |s| s.shared_folders.is_empty());
        link.stop();
    }

    #[test]
    fn lists_and_opens_apps_through_the_guest() {
        let tmp = tempfile::tempdir().unwrap();
        let sock = tmp.path().join("agent.sock");
        let listener = UnixListener::bind(&sock).unwrap();
        let link = Arc::new(AgentLink::start(sock, quiet));
        let (stream, _) = listener.accept().unwrap();
        let mut guest = Channel::new(stream);
        let hello = |features: &[&str]| Hello {
            protocol_version: PROTOCOL_VERSION,
            role: Role::Guest,
            software: "tools".into(),
            features: features.iter().map(|f| f.to_string()).collect(),
        };
        let wait = Duration::from_secs(5);

        // Nobody signed in yet: no agent, no apps feature.
        guest.handshake(hello(&[feature::GUEST_INFO])).unwrap();
        wait_for(&link, "connection", |s| s.connected);
        assert_eq!(
            link.list_apps(wait),
            Err(AppsError::Unsupported(feature::APPS))
        );
        assert_eq!(
            link.type_text("hi".into(), wait),
            Err(AppsError::Unsupported(feature::INPUT))
        );

        guest
            .send(
                &Message::Hello(hello(&[feature::GUEST_INFO, feature::APPS, feature::INPUT])),
                &[],
            )
            .unwrap();
        assert!(matches!(
            guest.recv().unwrap().message,
            Incoming::Known(Message::Hello(_))
        ));
        wait_for(&link, "apps", |s| {
            s.features.iter().any(|f| f == feature::APPS)
        });

        // The guest answers each request by its number.
        let edge = WindowsApp {
            name: "Microsoft Edge".into(),
            id: "MSEdge".into(),
        };
        let lister = {
            let link = link.clone();
            std::thread::spawn(move || link.list_apps(wait))
        };
        let Incoming::Known(Message::ListApps { request }) = guest.recv().unwrap().message else {
            panic!("expected ListApps")
        };
        // A stale answer to someone else is ignored.
        guest
            .send(
                &Message::Apps {
                    request: request + 100,
                    apps: vec![],
                    error: "stale".into(),
                },
                &[],
            )
            .unwrap();
        guest
            .send(
                &Message::Apps {
                    request,
                    apps: vec![edge.clone()],
                    error: String::new(),
                },
                &[],
            )
            .unwrap();
        assert_eq!(lister.join().unwrap(), Ok(vec![edge]));

        let opener = |target: OpenTarget| {
            let link = link.clone();
            std::thread::spawn(move || link.open(target, wait))
        };
        let answer = |guest: &mut Channel<UnixStream>, ok: bool, detail: &str| {
            let Incoming::Known(Message::Open { request, target }) = guest.recv().unwrap().message
            else {
                panic!("expected Open")
            };
            guest
                .send(
                    &Message::Opened {
                        request,
                        ok,
                        detail: detail.into(),
                    },
                    &[],
                )
                .unwrap();
            target
        };
        let t = opener(OpenTarget::App {
            id: "MSEdge".into(),
        });
        assert_eq!(
            answer(&mut guest, true, ""),
            OpenTarget::App {
                id: "MSEdge".into()
            }
        );
        assert_eq!(t.join().unwrap(), Ok(()));

        let t = opener(OpenTarget::Path {
            path: r"Z:\a.xyz".into(),
        });
        answer(
            &mut guest,
            false,
            "no app in Windows opens this kind of file",
        );
        assert_eq!(
            t.join().unwrap(),
            Err(AppsError::Failed(
                "no app in Windows opens this kind of file".into()
            ))
        );

        let t = opener(OpenTarget::App { id: "x".into() });
        answer(&mut guest, false, perp_proto::NO_USER);
        assert_eq!(t.join().unwrap(), Err(AppsError::NoUser));

        // Typing, keys and windows, each answered by its number.
        let typist = {
            let link = link.clone();
            std::thread::spawn(move || link.type_text("Grüße\n".into(), wait))
        };
        let Incoming::Known(Message::TypeText { request, text }) = guest.recv().unwrap().message
        else {
            panic!("expected TypeText")
        };
        assert_eq!(text, "Grüße\n");
        let done = |request, ok, detail: &str| Message::InputDone {
            request,
            ok,
            detail: detail.into(),
        };
        guest.send(&done(request, true, ""), &[]).unwrap();
        assert_eq!(typist.join().unwrap(), Ok(()));

        let keys = {
            let link = link.clone();
            std::thread::spawn(move || link.press_keys(vec!["ctrl".into(), "s".into()], wait))
        };
        let Incoming::Known(Message::PressKeys { request, keys: got }) =
            guest.recv().unwrap().message
        else {
            panic!("expected PressKeys")
        };
        assert_eq!(got, ["ctrl", "s"]);
        let refused = "Windows did not take the input";
        guest.send(&done(request, false, refused), &[]).unwrap();
        assert_eq!(keys.join().unwrap(), Err(AppsError::Failed(refused.into())));

        let notepad = perp_proto::WindowsWindow {
            handle: 7,
            title: "Untitled - Notepad".into(),
            process: "notepad.exe".into(),
            pid: 9,
            x: 10,
            y: 20,
            width: 640,
            height: 480,
            focused: true,
            minimized: false,
        };
        let lister = {
            let link = link.clone();
            std::thread::spawn(move || link.list_windows(wait))
        };
        let Incoming::Known(Message::ListWindows { request }) = guest.recv().unwrap().message
        else {
            panic!("expected ListWindows")
        };
        guest
            .send(
                &Message::Windows {
                    request,
                    windows: vec![notepad.clone()],
                    error: String::new(),
                },
                &[],
            )
            .unwrap();
        assert_eq!(lister.join().unwrap(), Ok(vec![notepad]));

        let focus = {
            let link = link.clone();
            std::thread::spawn(move || link.focus_window(7, wait))
        };
        let Incoming::Known(Message::FocusWindow { request, handle }) =
            guest.recv().unwrap().message
        else {
            panic!("expected FocusWindow")
        };
        assert_eq!(handle, 7);
        guest.send(&done(request, true, ""), &[]).unwrap();
        assert_eq!(focus.join().unwrap(), Ok(()));

        // No answer: the caller is not left waiting, and nothing lingers.
        let started = Instant::now();
        assert_eq!(
            link.list_apps(Duration::from_millis(200)),
            Err(AppsError::NoAnswer)
        );
        assert!(started.elapsed() < Duration::from_secs(3));
        assert!(lock(&link.inner.pending).is_empty());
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

    /// A pasteboard in memory, shared with the test.
    #[derive(Clone, Default)]
    struct FakePasteboard(Arc<Mutex<(u64, perp_clipboard::ClipData)>>);

    impl LocalClipboard for FakePasteboard {
        fn change_count(&mut self) -> Option<u64> {
            Some(self.0.lock().unwrap().0)
        }
        fn read(&mut self) -> Result<perp_clipboard::ClipData, String> {
            Ok(self.0.lock().unwrap().1.clone())
        }
        fn write(&mut self, data: &perp_clipboard::ClipData) -> Result<(), String> {
            let mut g = self.0.lock().unwrap();
            g.0 += 1;
            g.1 = data.clone();
            Ok(())
        }
    }

    #[test]
    fn shares_the_clipboard_both_ways() {
        use perp_proto::ClipFormat;
        let tmp = tempfile::tempdir().unwrap();
        let sock = tmp.path().join("agent.sock");
        let listener = UnixListener::bind(&sock).unwrap();
        let pasteboard = FakePasteboard::default();
        *pasteboard.0.lock().unwrap() = (
            1,
            perp_clipboard::ClipData::from([(ClipFormat::Text, b"copied on the Mac".to_vec())]),
        );
        let link = AgentLink::start_with_clipboard(sock, quiet, Some(Box::new(pasteboard.clone())));
        let (stream, _) = listener.accept().unwrap();
        stream
            .set_read_timeout(Some(Duration::from_secs(5)))
            .unwrap();
        let mut guest = Channel::new(stream);
        let n = guest
            .handshake(Hello {
                protocol_version: PROTOCOL_VERSION,
                role: Role::Guest,
                software: "tools with an agent".into(),
                features: vec![feature::CLIPBOARD.into()],
            })
            .unwrap();
        assert!(n.has(feature::CLIPBOARD));

        // The Mac announces its clipboard; Windows fetches it.
        let Incoming::Known(Message::ClipboardGrab { serial, formats }) =
            guest.recv().unwrap().message
        else {
            panic!("expected the Mac's clipboard to be announced")
        };
        assert_eq!(formats, vec![ClipFormat::Text]);
        guest
            .send(
                &Message::ClipboardRequest {
                    serial,
                    format: ClipFormat::Text,
                },
                &[],
            )
            .unwrap();
        let frame = guest.recv().unwrap();
        assert_eq!(frame.payload, b"copied on the Mac");

        // Windows copies something; the Mac asks for it and stores it.
        guest
            .send(
                &Message::ClipboardGrab {
                    serial: 1,
                    formats: vec![ClipFormat::Html],
                },
                &[],
            )
            .unwrap();
        assert_eq!(
            guest.recv().unwrap().message,
            Incoming::Known(Message::ClipboardRequest {
                serial: 1,
                format: ClipFormat::Html
            })
        );
        guest
            .send(
                &Message::ClipboardData {
                    serial: 1,
                    format: ClipFormat::Html,
                },
                b"<b>hi</b>",
            )
            .unwrap();
        let deadline = Instant::now() + Duration::from_secs(5);
        while !pasteboard
            .0
            .lock()
            .unwrap()
            .1
            .contains_key(&ClipFormat::Html)
        {
            assert!(Instant::now() < deadline, "the Mac never stored the copy");
            std::thread::sleep(Duration::from_millis(10));
        }
        // ...and does not announce it back.
        std::thread::sleep(CLIPBOARD_POLL * 3);
        guest
            .get_ref()
            .set_read_timeout(Some(Duration::from_millis(100)))
            .unwrap();
        assert!(guest.recv().is_err(), "the Mac echoed Windows' copy back");
        link.stop();
    }
}
