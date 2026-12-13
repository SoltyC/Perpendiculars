// Copyright 2026 The Perpendiculars Authors
// SPDX-License-Identifier: Apache-2.0

//! The guest agent protocol (docs/ARCHITECTURE.md §7).
//!
//! The Mac side and the Windows guest tools talk over a byte stream: the
//! virtio-serial port `org.perpendiculars.agent.0` today, virtio-vsock later.
//! This crate has no I/O of its own beyond [`Channel`], so both sides (and
//! tests) share exactly the same encoding.
//!
//! # Framing
//!
//! ```text
//! u32 LE  header length
//! u32 LE  payload length
//! header  JSON object with a "type" field (a [`Message`])
//! payload raw bytes (clipboard data, cursor pixels); may be empty
//! ```
//!
//! JSON headers keep the protocol easy to debug and extend; binary payloads
//! keep large data (images, files) cheap.
//!
//! # Compatibility
//!
//! Each side sends [`Message::Hello`] first. Features both sides list are
//! enabled. Messages of unknown type are passed up as [`Incoming::Unknown`]
//! and should be ignored, so newer tools work with older hosts and back.

use std::io::{self, Read, Write};

use serde::{Deserialize, Serialize};

/// Bumped only for incompatible framing or handshake changes. New messages
/// and features do not need a bump: they are negotiated.
pub const PROTOCOL_VERSION: u32 = 1;

/// Largest header accepted.
pub const MAX_HEADER: usize = 1024 * 1024;
/// Largest payload accepted (a large clipboard image, a cursor).
pub const MAX_PAYLOAD: usize = 64 * 1024 * 1024;

const PREFIX: usize = 8;

/// Feature names exchanged in [`Hello`].
pub mod feature {
    pub const GUEST_INFO: &str = "guest-info";
    pub const TIME_SYNC: &str = "time-sync";
    pub const SHUTDOWN: &str = "shutdown";
    pub const DISPLAY: &str = "display";
    pub const CLIPBOARD: &str = "clipboard";
    pub const CURSOR: &str = "cursor";
    pub const SHARED_FOLDERS: &str = "shared-folders";
    /// The Mac sends new guest tools; the service installs them and
    /// restarts ([`super::Message::ToolsFile`]).
    pub const TOOLS_UPDATE: &str = "tools-update";
    /// The Mac lists the apps in Windows' Start menu and opens apps and
    /// files in the signed-in user's session ([`super::Message::ListApps`],
    /// [`super::Message::Open`]). The agent adds it: no one signed in, no
    /// apps.
    pub const APPS: &str = "apps";
    /// The Mac types text and presses keys as Windows sees them, and lists
    /// and brings forward windows, in the signed-in user's session
    /// ([`super::Message::TypeText`], [`super::Message::PressKeys`],
    /// [`super::Message::ListWindows`], [`super::Message::FocusWindow`]).
    /// The agent adds it.
    pub const INPUT: &str = "input";

    /// Everything this version of the protocol knows.
    pub const ALL: &[&str] = &[
        GUEST_INFO,
        TIME_SYNC,
        SHUTDOWN,
        DISPLAY,
        CLIPBOARD,
        CURSOR,
        SHARED_FOLDERS,
        TOOLS_UPDATE,
        APPS,
        INPUT,
    ];
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Role {
    Host,
    Guest,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Hello {
    pub protocol_version: u32,
    pub role: Role,
    /// e.g. "Perpendiculars Guest Tools 0.2.0"
    pub software: String,
    pub features: Vec<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ShutdownMode {
    PowerOff,
    Reboot,
}

/// Clipboard formats, named after what they carry rather than any one OS's
/// clipboard identifiers.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ClipFormat {
    /// UTF-8 text.
    Text,
    /// HTML fragment, UTF-8.
    Html,
    /// Rich Text Format.
    Rtf,
    /// PNG image.
    Png,
}

/// What the guest tools answer [`Message::ListApps`] and [`Message::Open`]
/// with when no one is signed in to Windows.
pub const NO_USER: &str = "no one is signed in to Windows";

/// An app in Windows' Start menu.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WindowsApp {
    /// What the Start menu calls it, e.g. "Microsoft Edge".
    pub name: String,
    /// Windows' application ID (an AppUserModelID, or a path for older
    /// desktop programs): `shell:AppsFolder\<id>` starts it.
    pub id: String,
}

/// What [`Message::Open`] opens.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum OpenTarget {
    /// An app, by its [`WindowsApp::id`].
    App { id: String },
    /// A file or folder, by its Windows path (`Z:\Documents\a.docx` or
    /// `\\10.0.2.4\Home\a.docx`), with the app Windows uses for it.
    Path { path: String },
}

/// A window on the signed-in user's desktop.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WindowsWindow {
    /// Windows' handle for it, for [`Message::FocusWindow`].
    pub handle: u64,
    pub title: String,
    /// The program's file name, e.g. "notepad.exe".
    pub process: String,
    pub pid: u32,
    /// Where it is, in the screen's pixels (the screenshots' too).
    pub x: i32,
    pub y: i32,
    pub width: u32,
    pub height: u32,
    /// It has the keyboard.
    pub focused: bool,
    pub minimized: bool,
}

/// A Mac folder offered to Windows.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SharedFolder {
    /// SMB share name: `\\<server>\<share>`.
    pub share: String,
    /// What File Explorer calls the drive, e.g. "Mac Home".
    pub label: String,
    pub read_only: bool,
}

/// What became of one [`SharedFolder`] in Windows.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MappedFolder {
    pub share: String,
    /// The drive letter it got, e.g. "Z:".
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub drive: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum Message {
    /// First message from each side.
    Hello(Hello),
    Ping {
        seq: u64,
    },
    Pong {
        seq: u64,
    },

    /// Guest → host, after the handshake and when anything changes.
    GuestInfo {
        os_name: String,
        os_version: String,
        os_build: String,
        hostname: String,
        ip_addresses: Vec<String>,
        /// virtio drivers Windows loads at boot (e.g. "viostor"): what the
        /// VM could boot from. Older tools do not send it.
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        boot_drivers: Vec<String>,
        /// [`tools_digest`] of the installed guest tools, so the Mac can tell
        /// whether its own copy is different. Older tools do not send it.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        tools_digest: Option<String>,
    },

    /// Host → guest: set the clock (after the Mac wakes from sleep).
    TimeSync {
        unix_ms: i64,
    },

    /// Host → guest: shut down or restart cleanly.
    Shutdown {
        mode: ShutdownMode,
    },
    /// Guest → host: the shutdown request was accepted and is under way.
    ShutdownStarted,

    /// Host → guest: the window is now this size (pixels) and scale
    /// (100 = 1x, 200 = Retina). The guest picks the closest mode it can.
    SetDisplay {
        width: u32,
        height: u32,
        scale_percent: u32,
    },
    /// Guest → host: the display mode in effect.
    DisplayChanged {
        width: u32,
        height: u32,
        scale_percent: u32,
    },

    /// Either side: "my clipboard now holds these formats". `serial`
    /// increases with every grab so stale requests can be spotted.
    ClipboardGrab {
        serial: u64,
        formats: Vec<ClipFormat>,
    },
    /// Either side: "send me this format of your clipboard".
    ClipboardRequest {
        serial: u64,
        format: ClipFormat,
    },
    /// Reply to [`Message::ClipboardRequest`]; the data is the payload.
    ClipboardData {
        serial: u64,
        format: ClipFormat,
    },
    /// Either side: the clipboard was emptied.
    ClipboardRelease {
        serial: u64,
    },

    /// Host → guest: the Mac folders to map as drives, served over SMB at
    /// `server` inside the VM's private network. Sent after each handshake;
    /// an empty list removes the drives.
    SharedFolders {
        server: String,
        user: String,
        password: String,
        folders: Vec<SharedFolder>,
    },
    /// Guest → host: the result of [`Message::SharedFolders`].
    SharedFoldersMapped {
        results: Vec<MappedFolder>,
    },

    /// Host → guest: one file of new guest tools (`perp-service.exe` or
    /// `perp-agent.exe`), as the payload, with its SHA-256 (hex). The guest
    /// keeps it until [`Message::ToolsInstall`].
    ToolsFile {
        name: String,
        sha256: String,
    },
    /// Host → guest: install the files just sent and restart the guest
    /// tools with them.
    ToolsInstall {
        /// What the Mac calls this build, for the log.
        version: String,
    },
    /// Guest → host: the answer to [`Message::ToolsInstall`]. On success
    /// the tools restart right after sending it.
    ToolsInstalled {
        ok: bool,
        detail: String,
    },

    /// Host → guest: list the apps in the signed-in user's Start menu.
    /// `request` comes back in the answer.
    ListApps {
        request: u64,
    },
    /// Guest → host: the answer to [`Message::ListApps`]; `error` says why
    /// the list is empty when it could not be read.
    Apps {
        request: u64,
        apps: Vec<WindowsApp>,
        #[serde(default, skip_serializing_if = "String::is_empty")]
        error: String,
    },
    /// Host → guest: open an app or a file for the signed-in user.
    Open {
        request: u64,
        target: OpenTarget,
    },
    /// Guest → host: the answer to [`Message::Open`].
    Opened {
        request: u64,
        ok: bool,
        #[serde(default, skip_serializing_if = "String::is_empty")]
        detail: String,
    },

    /// Host → guest: type this text in the window that has the keyboard,
    /// as characters (whatever the keyboard layout). Line breaks press
    /// Enter, tabs Tab.
    TypeText {
        request: u64,
        text: String,
    },
    /// Host → guest: press these keys together and let go, like
    /// `["ctrl", "shift", "esc"]` ([`KEY_NAMES`]).
    PressKeys {
        request: u64,
        keys: Vec<String>,
    },
    /// Host → guest: list the windows on the user's desktop.
    ListWindows {
        request: u64,
    },
    /// Guest → host: the answer to [`Message::ListWindows`], front to back.
    Windows {
        request: u64,
        windows: Vec<WindowsWindow>,
        #[serde(default, skip_serializing_if = "String::is_empty")]
        error: String,
    },
    /// Host → guest: bring this window to the front with the keyboard
    /// (restoring it if minimized).
    FocusWindow {
        request: u64,
        handle: u64,
    },
    /// Guest → host: the answer to [`Message::TypeText`],
    /// [`Message::PressKeys`] and [`Message::FocusWindow`].
    InputDone {
        request: u64,
        ok: bool,
        #[serde(default, skip_serializing_if = "String::is_empty")]
        detail: String,
    },

    /// Guest → host: pointer shape, RGBA8 pixels as payload.
    CursorShape {
        width: u32,
        height: u32,
        hot_x: u32,
        hot_y: u32,
    },
}

/// The key names [`Message::PressKeys`] takes: modifiers, then the keys
/// Windows names by what they do (not where they are), then letters,
/// digits and F1–F24, which are also accepted.
pub const KEY_NAMES: &[&str] = &[
    "ctrl",
    "shift",
    "alt",
    "win",
    "enter",
    "esc",
    "tab",
    "space",
    "backspace",
    "delete",
    "insert",
    "home",
    "end",
    "pageup",
    "pagedown",
    "up",
    "down",
    "left",
    "right",
    "capslock",
    "printscreen",
    "menu",
    "volumeup",
    "volumedown",
    "volumemute",
];

/// The start of the guest tools' answer to typing or keys when a window
/// running as administrator has the keyboard: Windows does not let them
/// reach it (the Mac's keys, by position, still can).
pub const INPUT_ELEVATED: &str = "a window running as administrator has the keyboard";

/// Whether [`Message::PressKeys`] takes `name`: one of [`KEY_NAMES`], a
/// letter, a digit, or F1–F24.
pub fn is_key_name(name: &str) -> bool {
    if KEY_NAMES.contains(&name) {
        return true;
    }
    let b = name.as_bytes();
    if b.len() == 1 {
        return b[0].is_ascii_lowercase() || b[0].is_ascii_digit();
    }
    name.strip_prefix('f')
        .and_then(|n| n.parse::<u8>().ok())
        .is_some_and(|n| (1..=24).contains(&n))
}

/// A decoded frame.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Frame {
    pub message: Incoming,
    pub payload: Vec<u8>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Incoming {
    Known(Message),
    /// A message type this version does not know. Ignore it.
    Unknown {
        type_name: String,
    },
}

#[derive(Debug, thiserror::Error)]
pub enum ProtoError {
    #[error("frame header of {0} bytes is larger than allowed")]
    HeaderTooLarge(usize),
    #[error("frame payload of {0} bytes is larger than allowed")]
    PayloadTooLarge(usize),
    #[error("frame header is not a valid message: {0}")]
    BadHeader(String),
    #[error("peer speaks protocol version {theirs}, we speak {ours}")]
    VersionMismatch { ours: u32, theirs: u32 },
    #[error("peer has the same role ({0:?}) as us")]
    SameRole(Role),
    #[error("expected Hello first, got {0}")]
    NoHello(String),
    #[error("connection closed")]
    Closed,
    #[error(transparent)]
    Io(#[from] io::Error),
}

/// Encodes one frame.
pub fn encode(message: &Message, payload: &[u8]) -> Result<Vec<u8>, ProtoError> {
    let header = serde_json::to_vec(message).map_err(|e| ProtoError::BadHeader(e.to_string()))?;
    if header.len() > MAX_HEADER {
        return Err(ProtoError::HeaderTooLarge(header.len()));
    }
    if payload.len() > MAX_PAYLOAD {
        return Err(ProtoError::PayloadTooLarge(payload.len()));
    }
    let mut out = Vec::with_capacity(PREFIX + header.len() + payload.len());
    out.extend_from_slice(&(header.len() as u32).to_le_bytes());
    out.extend_from_slice(&(payload.len() as u32).to_le_bytes());
    out.extend_from_slice(&header);
    out.extend_from_slice(payload);
    Ok(out)
}

/// Incremental decoder: feed it bytes as they arrive, take frames out.
#[derive(Debug, Default)]
pub struct Decoder {
    buf: Vec<u8>,
}

impl Decoder {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn push(&mut self, bytes: &[u8]) {
        self.buf.extend_from_slice(bytes);
    }

    /// The next complete frame, if one has fully arrived. Size limits are
    /// checked as soon as the prefix is in, before buffering a huge frame.
    pub fn next_frame(&mut self) -> Result<Option<Frame>, ProtoError> {
        if self.buf.len() < PREFIX {
            return Ok(None);
        }
        let header_len = u32::from_le_bytes(self.buf[0..4].try_into().unwrap()) as usize;
        let payload_len = u32::from_le_bytes(self.buf[4..8].try_into().unwrap()) as usize;
        if header_len > MAX_HEADER {
            return Err(ProtoError::HeaderTooLarge(header_len));
        }
        if payload_len > MAX_PAYLOAD {
            return Err(ProtoError::PayloadTooLarge(payload_len));
        }
        let total = PREFIX + header_len + payload_len;
        if self.buf.len() < total {
            return Ok(None);
        }
        let header = &self.buf[PREFIX..PREFIX + header_len];
        let message = decode_header(header)?;
        let payload = self.buf[PREFIX + header_len..total].to_vec();
        self.buf.drain(..total);
        Ok(Some(Frame { message, payload }))
    }

    /// Bytes waiting for the rest of their frame.
    pub fn buffered(&self) -> usize {
        self.buf.len()
    }
}

fn decode_header(header: &[u8]) -> Result<Incoming, ProtoError> {
    let value: serde_json::Value =
        serde_json::from_slice(header).map_err(|e| ProtoError::BadHeader(e.to_string()))?;
    let type_name = value
        .get("type")
        .and_then(|t| t.as_str())
        .ok_or_else(|| ProtoError::BadHeader("no \"type\" field".into()))?
        .to_string();
    match serde_json::from_value::<Message>(value) {
        Ok(m) => Ok(Incoming::Known(m)),
        // A known type with bad fields is an error; an unknown type is not.
        Err(e) if is_known_type(&type_name) => Err(ProtoError::BadHeader(e.to_string())),
        Err(_) => Ok(Incoming::Unknown { type_name }),
    }
}

fn is_known_type(name: &str) -> bool {
    const KNOWN: &[&str] = &[
        "hello",
        "ping",
        "pong",
        "guest_info",
        "time_sync",
        "shutdown",
        "shutdown_started",
        "set_display",
        "display_changed",
        "clipboard_grab",
        "clipboard_request",
        "clipboard_data",
        "clipboard_release",
        "cursor_shape",
        "shared_folders",
        "shared_folders_mapped",
        "tools_file",
        "tools_install",
        "tools_installed",
        "list_apps",
        "apps",
        "open",
        "opened",
        "type_text",
        "press_keys",
        "list_windows",
        "windows",
        "focus_window",
        "input_done",
    ];
    KNOWN.contains(&name)
}

/// SHA-256 of `data`, as lowercase hex.
pub fn sha256_hex(data: &[u8]) -> String {
    use sha2::{Digest, Sha256};
    Sha256::digest(data)
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect()
}

/// The guest tools files the Mac may replace, by name (nothing with a path).
pub const TOOLS_FILES: &[&str] = &["perp-service.exe", "perp-agent.exe"];

/// One fingerprint for a set of guest tools: `read(name)` gives each of
/// [`TOOLS_FILES`] (`None` if it is missing). The Mac and the guest compute
/// it the same way, so equal digests mean the same files.
pub fn tools_digest(mut read: impl FnMut(&str) -> Option<Vec<u8>>) -> String {
    let mut lines = String::new();
    for name in TOOLS_FILES {
        let hash = read(name).map_or_else(|| "-".to_string(), |data| sha256_hex(&data));
        lines.push_str(&format!("{name}={hash}\n"));
    }
    sha256_hex(lines.as_bytes())
}

/// The result of a handshake.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Negotiated {
    pub peer: Hello,
    /// Features both sides support, in our order.
    pub features: Vec<String>,
}

impl Negotiated {
    pub fn has(&self, feature: &str) -> bool {
        self.features.iter().any(|f| f == feature)
    }
}

/// Checks the peer's Hello against ours.
pub fn negotiate(ours: &Hello, theirs: &Hello) -> Result<Negotiated, ProtoError> {
    if theirs.protocol_version != ours.protocol_version {
        return Err(ProtoError::VersionMismatch {
            ours: ours.protocol_version,
            theirs: theirs.protocol_version,
        });
    }
    if theirs.role == ours.role {
        return Err(ProtoError::SameRole(ours.role));
    }
    let features = ours
        .features
        .iter()
        .filter(|f| theirs.features.contains(f))
        .cloned()
        .collect();
    Ok(Negotiated {
        peer: theirs.clone(),
        features,
    })
}

/// A blocking channel over any byte stream (a serial port, a socket).
pub struct Channel<S> {
    stream: S,
    decoder: Decoder,
}

impl<S: Read + Write> Channel<S> {
    pub fn new(stream: S) -> Self {
        Self {
            stream,
            decoder: Decoder::new(),
        }
    }

    pub fn send(&mut self, message: &Message, payload: &[u8]) -> Result<(), ProtoError> {
        let bytes = encode(message, payload)?;
        self.stream.write_all(&bytes)?;
        self.stream.flush()?;
        Ok(())
    }

    pub fn recv(&mut self) -> Result<Frame, ProtoError> {
        let mut chunk = [0u8; 64 * 1024];
        loop {
            if let Some(frame) = self.decoder.next_frame()? {
                return Ok(frame);
            }
            let n = self.stream.read(&mut chunk)?;
            if n == 0 {
                return Err(ProtoError::Closed);
            }
            self.decoder.push(&chunk[..n]);
        }
    }

    /// Sends our Hello, waits for the peer's, and negotiates features.
    pub fn handshake(&mut self, ours: Hello) -> Result<Negotiated, ProtoError> {
        self.send(&Message::Hello(ours.clone()), &[])?;
        match self.recv()?.message {
            Incoming::Known(Message::Hello(theirs)) => negotiate(&ours, &theirs),
            Incoming::Known(other) => Err(ProtoError::NoHello(format!("{other:?}"))),
            Incoming::Unknown { type_name } => Err(ProtoError::NoHello(type_name)),
        }
    }

    pub fn get_ref(&self) -> &S {
        &self.stream
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn hello(role: Role, features: &[&str]) -> Hello {
        Hello {
            protocol_version: PROTOCOL_VERSION,
            role,
            software: "test".into(),
            features: features.iter().map(|s| s.to_string()).collect(),
        }
    }

    #[test]
    fn hashes_files() {
        assert_eq!(
            sha256_hex(b"abc"),
            "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
        );
        assert!(TOOLS_FILES.iter().all(|f| !f.contains(['/', '\\', ':'])));
        let a = tools_digest(|name| Some(name.as_bytes().to_vec()));
        let b = tools_digest(|name| (name == "perp-service.exe").then(|| name.as_bytes().to_vec()));
        assert_eq!(a.len(), 64);
        assert_ne!(a, b);
        assert_eq!(a, tools_digest(|name| Some(name.as_bytes().to_vec())));
    }

    #[test]
    fn round_trip_every_message() {
        let messages = vec![
            Message::Hello(hello(Role::Host, feature::ALL)),
            Message::Ping { seq: 1 },
            Message::Pong { seq: 1 },
            Message::GuestInfo {
                os_name: "Windows 11 Pro".into(),
                os_version: "24H2".into(),
                os_build: "26100.2605".into(),
                hostname: "WINDOWS-11".into(),
                ip_addresses: vec!["10.0.2.15".into()],
                boot_drivers: vec!["viostor".into()],
                tools_digest: Some("ab".repeat(32)),
            },
            Message::ToolsFile {
                name: "perp-service.exe".into(),
                sha256: "cd".repeat(32),
            },
            Message::ToolsInstall {
                version: "0.2.0".into(),
            },
            Message::ListApps { request: 7 },
            Message::TypeText {
                request: 8,
                text: "Grüße, 世界 €\n".into(),
            },
            Message::PressKeys {
                request: 9,
                keys: vec!["ctrl".into(), "shift".into(), "esc".into()],
            },
            Message::ListWindows { request: 10 },
            Message::Windows {
                request: 10,
                windows: vec![WindowsWindow {
                    handle: 0x1234,
                    title: "Untitled - Notepad".into(),
                    process: "notepad.exe".into(),
                    pid: 42,
                    x: -8,
                    y: 0,
                    width: 800,
                    height: 600,
                    focused: true,
                    minimized: false,
                }],
                error: String::new(),
            },
            Message::FocusWindow {
                request: 11,
                handle: 0x1234,
            },
            Message::InputDone {
                request: 11,
                ok: false,
                detail: "no such window".into(),
            },
            Message::Apps {
                request: 7,
                apps: vec![WindowsApp {
                    name: "Microsoft Edge".into(),
                    id: "MSEdge".into(),
                }],
                error: String::new(),
            },
            Message::Apps {
                request: 8,
                apps: vec![],
                error: "Get-StartApps failed".into(),
            },
            Message::Open {
                request: 9,
                target: OpenTarget::App {
                    id: "MSEdge".into(),
                },
            },
            Message::Open {
                request: 10,
                target: OpenTarget::Path {
                    path: r"Z:\Documents\Q3 plan.docx".into(),
                },
            },
            Message::Opened {
                request: 10,
                ok: false,
                detail: "no app for .xyz".into(),
            },
            Message::ToolsInstalled {
                ok: false,
                detail: "no".into(),
            },
            Message::TimeSync {
                unix_ms: 1_796_000_000_000,
            },
            Message::Shutdown {
                mode: ShutdownMode::Reboot,
            },
            Message::ShutdownStarted,
            Message::SetDisplay {
                width: 2940,
                height: 1912,
                scale_percent: 200,
            },
            Message::DisplayChanged {
                width: 2940,
                height: 1912,
                scale_percent: 200,
            },
            Message::ClipboardGrab {
                serial: 3,
                formats: vec![ClipFormat::Text, ClipFormat::Png],
            },
            Message::ClipboardRequest {
                serial: 3,
                format: ClipFormat::Png,
            },
            Message::ClipboardData {
                serial: 3,
                format: ClipFormat::Png,
            },
            Message::ClipboardRelease { serial: 4 },
            Message::CursorShape {
                width: 32,
                height: 32,
                hot_x: 1,
                hot_y: 2,
            },
            Message::SharedFolders {
                server: "10.0.2.4".into(),
                user: "ada".into(),
                password: "secret".into(),
                folders: vec![SharedFolder {
                    share: "Home".into(),
                    label: "Mac Home".into(),
                    read_only: false,
                }],
            },
            Message::SharedFoldersMapped {
                results: vec![
                    MappedFolder {
                        share: "Home".into(),
                        drive: Some("Z:".into()),
                        error: None,
                    },
                    MappedFolder {
                        share: "Music".into(),
                        drive: None,
                        error: Some("access denied".into()),
                    },
                ],
            },
        ];
        for m in messages {
            let payload = b"payload bytes";
            let bytes = encode(&m, payload).unwrap();
            let mut d = Decoder::new();
            d.push(&bytes);
            let f = d.next_frame().unwrap().unwrap();
            assert_eq!(f.message, Incoming::Known(m.clone()));
            assert_eq!(f.payload, payload);
            assert_eq!(d.buffered(), 0);
            // Every message type is listed as known.
            let v: serde_json::Value = serde_json::to_value(&m).unwrap();
            assert!(is_known_type(v["type"].as_str().unwrap()), "{v}");
        }
    }

    #[test]
    fn key_names() {
        for k in ["ctrl", "esc", "a", "z", "0", "9", "f1", "f24", "pagedown"] {
            assert!(is_key_name(k), "{k}");
        }
        for k in ["", "A", "f0", "f25", "ctrl+c", "hyper", "ä", "fx"] {
            assert!(!is_key_name(k), "{k}");
        }
    }

    #[test]
    fn wire_format_is_stable() {
        let bytes = encode(&Message::Ping { seq: 7 }, &[0xAB]).unwrap();
        let header = br#"{"type":"ping","seq":7}"#;
        assert_eq!(&bytes[0..4], &(header.len() as u32).to_le_bytes());
        assert_eq!(&bytes[4..8], &1u32.to_le_bytes());
        assert_eq!(&bytes[8..8 + header.len()], header);
        assert_eq!(bytes[8 + header.len()], 0xAB);
    }

    #[test]
    fn decodes_byte_by_byte_and_back_to_back() {
        let mut stream = encode(&Message::Ping { seq: 1 }, &[]).unwrap();
        stream.extend(
            encode(
                &Message::ClipboardData {
                    serial: 9,
                    format: ClipFormat::Text,
                },
                "héllo".as_bytes(),
            )
            .unwrap(),
        );
        let mut d = Decoder::new();
        let mut frames = Vec::new();
        for b in &stream {
            d.push(std::slice::from_ref(b));
            while let Some(f) = d.next_frame().unwrap() {
                frames.push(f);
            }
        }
        assert_eq!(frames.len(), 2);
        assert_eq!(frames[1].payload, "héllo".as_bytes());
    }

    #[test]
    fn unknown_types_are_tolerated_but_bad_known_ones_are_not() {
        let header = br#"{"type":"teleport","to":"mars"}"#;
        let mut frame = Vec::new();
        frame.extend((header.len() as u32).to_le_bytes());
        frame.extend(0u32.to_le_bytes());
        frame.extend(header);
        let mut d = Decoder::new();
        d.push(&frame);
        assert_eq!(
            d.next_frame().unwrap().unwrap().message,
            Incoming::Unknown {
                type_name: "teleport".into()
            }
        );

        let header = br#"{"type":"ping","seq":"not a number"}"#;
        let mut frame = Vec::new();
        frame.extend((header.len() as u32).to_le_bytes());
        frame.extend(0u32.to_le_bytes());
        frame.extend(header);
        d.push(&frame);
        assert!(matches!(d.next_frame(), Err(ProtoError::BadHeader(_))));
    }

    #[test]
    fn guest_info_from_older_guest_tools() {
        // Before boot_drivers existed.
        let header = br#"{"type":"guest_info","os_name":"Windows 11 Pro","os_version":"24H2","os_build":"26100.2605","hostname":"OLD","ip_addresses":[]}"#;
        let mut frame = Vec::new();
        frame.extend((header.len() as u32).to_le_bytes());
        frame.extend(0u32.to_le_bytes());
        frame.extend(header);
        let mut d = Decoder::new();
        d.push(&frame);
        match d.next_frame().unwrap().unwrap().message {
            Incoming::Known(Message::GuestInfo {
                hostname,
                boot_drivers,
                tools_digest,
                ..
            }) => {
                assert_eq!(hostname, "OLD");
                assert!(boot_drivers.is_empty());
                assert_eq!(tools_digest, None);
            }
            other => panic!("expected GuestInfo, got {other:?}"),
        }
    }

    #[test]
    fn rejects_oversized_frames_early() {
        let mut d = Decoder::new();
        let mut prefix = Vec::new();
        prefix.extend(16u32.to_le_bytes());
        prefix.extend(((MAX_PAYLOAD + 1) as u32).to_le_bytes());
        d.push(&prefix);
        assert!(matches!(
            d.next_frame(),
            Err(ProtoError::PayloadTooLarge(_))
        ));
        assert!(matches!(
            encode(&Message::Ping { seq: 0 }, &vec![0; MAX_PAYLOAD + 1]),
            Err(ProtoError::PayloadTooLarge(_))
        ));
    }

    #[test]
    fn negotiation() {
        let host = hello(
            Role::Host,
            &[feature::CLIPBOARD, feature::DISPLAY, feature::TIME_SYNC],
        );
        let guest = hello(
            Role::Guest,
            &[feature::TIME_SYNC, feature::CLIPBOARD, "future-thing"],
        );
        let n = negotiate(&host, &guest).unwrap();
        assert_eq!(n.features, vec![feature::CLIPBOARD, feature::TIME_SYNC]);
        assert!(n.has(feature::CLIPBOARD) && !n.has(feature::DISPLAY));

        let mut old = guest.clone();
        old.protocol_version = 0;
        assert!(matches!(
            negotiate(&host, &old),
            Err(ProtoError::VersionMismatch { .. })
        ));
        assert!(matches!(
            negotiate(&host, &host),
            Err(ProtoError::SameRole(Role::Host))
        ));
    }

    #[test]
    #[cfg(unix)]
    fn channel_handshake_over_a_socket_pair() {
        let (a, b) = std::os::unix::net::UnixStream::pair().unwrap();
        let guest = std::thread::spawn(move || {
            let mut ch = Channel::new(b);
            let n = ch
                .handshake(hello(Role::Guest, &[feature::CLIPBOARD, feature::SHUTDOWN]))
                .unwrap();
            let f = ch.recv().unwrap();
            assert_eq!(
                f.message,
                Incoming::Known(Message::Shutdown {
                    mode: ShutdownMode::PowerOff
                })
            );
            ch.send(&Message::ShutdownStarted, &[]).unwrap();
            n.features
        });
        let mut host = Channel::new(a);
        let n = host.handshake(hello(Role::Host, feature::ALL)).unwrap();
        assert_eq!(n.peer.role, Role::Guest);
        assert_eq!(n.features, vec![feature::SHUTDOWN, feature::CLIPBOARD]);
        host.send(
            &Message::Shutdown {
                mode: ShutdownMode::PowerOff,
            },
            &[],
        )
        .unwrap();
        assert_eq!(
            host.recv().unwrap().message,
            Incoming::Known(Message::ShutdownStarted)
        );
        assert_eq!(
            guest.join().unwrap(),
            vec![feature::CLIPBOARD, feature::SHUTDOWN]
        );
    }
}
