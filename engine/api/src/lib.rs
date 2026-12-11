// Copyright 2026 The Perpendiculars Authors
// SPDX-License-Identifier: Apache-2.0

//! The Engine API (docs/ARCHITECTURE.md §4).
//!
//! Every running VM has its own engine process. The app and `perpctl` control
//! it through a Unix socket speaking newline-delimited JSON:
//!
//! ```text
//! → {"id": 1, "method": "status"}
//! ← {"id": 1, "result": {"state": "running", ...}}
//! → {"id": 2, "method": "send_key", "params": {"qcode": "ret"}}
//! ← {"id": 2, "error": {"code": "unsupported", "message": "..."}}
//! ```
//!
//! JSON lines keep the API easy to use from Swift, Rust and a shell
//! (`socat - UNIX-CONNECT:engine.sock`), and identical for every engine.

pub mod framebuffer;
pub mod keys;

use std::io::{self, BufRead, BufReader, Write};
use std::os::unix::net::UnixStream;
use std::path::Path;
use std::time::Duration;

use serde::{Deserialize, Serialize};
use serde_json::Value;

/// Bumped on incompatible changes. Clients check it with [`Request::Hello`].
pub const API_VERSION: u32 = 1;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "method", content = "params", rename_all = "snake_case")]
pub enum Request {
    /// Returns [`HelloResult`].
    Hello,
    /// Returns [`Status`].
    Status,
    Pause,
    Resume,
    /// Virtual power button: the guest shuts down cleanly.
    PowerButton,
    /// Hard reset, like a reset button.
    Reset,
    /// Stops the VM immediately, like pulling the plug.
    ForceStop,
    /// Saves the VM's memory and devices into its bundle and stops it; the
    /// next start carries on from there. Returns at once; the engine exits
    /// when the state is saved (or logs why it could not, and runs on).
    /// "unsupported" for VMs whose devices QEMU cannot save (NVMe disks).
    Suspend,
    /// Presses a key, by QEMU key code ("ret", "esc", "a", ...).
    SendKey {
        qcode: String,
    },
    /// Shuts down (or restarts) cleanly: through the guest tools when they
    /// run, otherwise with the power button (restart needs the tools).
    Shutdown {
        reboot: bool,
    },
    /// Saves what the VM's screen shows to `path` (an absolute path the
    /// engine can write). Returns [`Screenshot`].
    Screenshot {
        path: String,
    },
    /// Keyboard and pointer input for the guest, in order. The app sends
    /// these while its screen view has the focus.
    Input {
        events: Vec<InputEvent>,
    },
    /// The Mac's USB devices and those given to the VM. Returns
    /// [`UsbDevices`].
    UsbDevices,
    /// Gives the VM a USB device of the Mac's. With `bus` and `address`,
    /// only that device; without, any with these IDs, again after it is
    /// plugged back in. Returns [`UsbAttachment`].
    UsbAttach {
        vendor_id: u16,
        product_id: u16,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        bus: Option<u32>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        address: Option<u32>,
    },
    /// Gives a device back to the Mac, by the `id` [`Request::UsbAttach`]
    /// returned.
    UsbDetach {
        id: String,
    },
    /// The app's window shows the screen at `width` × `height` pixels: asks
    /// Windows to change its resolution to fit (resizable displays only,
    /// see [`DisplayStatus::resizable`]; "fixed_size" otherwise). Returns
    /// [`DisplaySize`] at once; Windows changes its mode a moment later,
    /// once its driver and the guest tools have it.
    SetDisplaySize {
        width: u32,
        height: u32,
        /// Windows' scaling, in percent: 200 on a Retina screen, where the
        /// size is in the screen's pixels. Absent (older clients): 100.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        scale_percent: Option<u32>,
    },
    /// Installs the guest tools in `dir` (an absolute path holding
    /// `perp-service.exe` and `perp-agent.exe`) in Windows, through the
    /// running guest tools, which then restart. Waits for Windows' answer.
    /// Returns [`GuestToolsUpdated`]. Errors: "no_tools" (not running),
    /// "unsupported" (tools too old to update themselves), "failed",
    /// "no_answer", "invalid" (the files).
    UpdateGuestTools {
        dir: String,
    },
    /// The apps in the Start menu of whoever is signed in to Windows.
    /// Waits for Windows' answer. Returns [`WindowsApps`]. Errors:
    /// "no_tools" (not running), "unsupported" (no one signed in, or tools
    /// older than apps), "no_user", "failed", "no_answer".
    ListApps,
    /// Opens, for whoever is signed in to Windows, an app (`app`: a
    /// [`WindowsApp::id`]) or Mac files and folders (`paths`: absolute Mac
    /// paths inside shared folders) with the app Windows uses for them.
    /// Exactly one of the two. Returns [`Opened`]. Errors: as
    /// [`Request::ListApps`], plus "not_shared" (a path outside the shared
    /// folders, or a name Windows cannot use) and "invalid".
    Open {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        app: Option<String>,
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        paths: Vec<String>,
    },
    /// Types `text` in Windows as characters, through the guest tools in
    /// the signed-in user's session: right whatever the keyboard layout
    /// (unlike [`Request::Input`], whose keys go by position). Line breaks
    /// press Enter. Waits until Windows took it. Errors: as
    /// [`Request::ListApps`], plus "invalid".
    TypeText {
        text: String,
    },
    /// Presses keys together through the guest tools, by Windows' names:
    /// `["ctrl", "shift", "esc"]` (perp-proto's `KEY_NAMES`, letters,
    /// digits, F1–F24). Errors: as [`Request::TypeText`].
    PressKeys {
        keys: Vec<String>,
    },
    /// The windows on the signed-in user's desktop, front to back. Returns
    /// [`WindowsWindows`]. Errors: as [`Request::ListApps`].
    ListWindows,
    /// Brings a window ([`WindowsWindow::handle`]) to the front with the
    /// keyboard. Errors: as [`Request::ListApps`].
    FocusWindow {
        handle: u64,
    },
    /// Waits until the screen has not changed for `quiet_ms`, or
    /// `timeout_ms` has passed. Returns [`ScreenSettled`]. Errors:
    /// "no_display".
    WaitScreenSettled {
        quiet_ms: u32,
        timeout_ms: u32,
    },
    /// Makes this connection an AI agent's (`perp-mcp`): from now on each
    /// request on it must be within the scopes the owner allowed in the
    /// VM's config, read afresh now, and the app shows that an agent is
    /// using the VM. One agent at a time; the session ends with the
    /// connection. Returns [`AgentSession`]. Errors: "agent_off" (the owner
    /// allows no agents), "agent_busy" (another agent has the VM),
    /// "agent_stopped" (the person pressed Stop).
    AgentBegin {
        /// Who is asking, for the person to see (the MCP client's name).
        client: String,
    },
    /// The person stops the agent: its session ends, and agents are
    /// refused until [`Request::AgentAllow`] or the VM's next start. Not
    /// for agents.
    AgentStop,
    /// Lets agents in again after [`Request::AgentStop`]. Not for agents.
    AgentAllow,
}

/// An AI agent's session (see [`Request::AgentBegin`]).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AgentSession {
    pub client: String,
    /// Seconds since it began.
    pub secs: u64,
    /// What it may do: "observe", "operate", "lifecycle".
    pub scopes: Vec<String>,
}

/// Result of [`Request::ListWindows`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WindowsWindows {
    pub windows: Vec<WindowsWindow>,
}

/// A window on Windows' desktop.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WindowsWindow {
    /// For [`Request::FocusWindow`].
    pub handle: u64,
    pub title: String,
    /// The program's file name, e.g. "notepad.exe".
    pub process: String,
    pub pid: u32,
    /// In the screen's pixels.
    pub x: i32,
    pub y: i32,
    pub width: u32,
    pub height: u32,
    pub focused: bool,
    pub minimized: bool,
}

/// Result of [`Request::WaitScreenSettled`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct ScreenSettled {
    /// False when the time ran out with the screen still changing.
    pub settled: bool,
    pub waited_ms: u64,
}

/// An app in Windows' Start menu.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WindowsApp {
    pub name: String,
    /// Windows' application ID, for [`Request::Open`].
    pub id: String,
}

/// Result of [`Request::ListApps`], sorted by name.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WindowsApps {
    pub apps: Vec<WindowsApp>,
}

/// Result of [`Request::Open`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Opened {
    /// For `paths`, where each one is in Windows, in order.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub windows_paths: Vec<String>,
}

/// Result of [`Request::UpdateGuestTools`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct GuestToolsUpdated {
    /// The installed tools' digest once they restart, as
    /// [`GuestStatus::tools_digest`] will show it.
    pub digest: String,
}

/// Result of [`Request::SetDisplaySize`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DisplaySize {
    /// The size asked of Windows: within limits, and rounded to sizes
    /// display drivers take.
    pub width: u32,
    pub height: u32,
    /// The scaling asked of Windows, in percent.
    #[serde(default = "full_size")]
    pub scale_percent: u32,
}

fn full_size() -> u32 {
    100
}

/// Result of [`Request::UsbDevices`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct UsbDevices {
    /// Plugged into the Mac now (hubs left out).
    pub devices: Vec<UsbDevice>,
    /// Given to the VM; a device may be unplugged meanwhile.
    pub attached: Vec<UsbAttachment>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct UsbDevice {
    pub bus: u32,
    pub address: u32,
    pub port: String,
    /// Mb/s ("480", "5000"; "?" when unknown).
    pub speed: String,
    pub class: u8,
    pub vendor_id: u16,
    pub product_id: u16,
    pub name: Option<String>,
    /// The attachment that has it, if the VM has it.
    pub attached: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct UsbAttachment {
    /// For [`Request::UsbDetach`].
    pub id: String,
    pub vendor_id: u16,
    pub product_id: u16,
    pub bus: Option<u32>,
    pub address: Option<u32>,
    /// The device's name when it was attached.
    pub name: Option<String>,
}

/// One input event (see [`Request::Input`]).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum InputEvent {
    /// A key on the Mac's keyboard, by its virtual key code
    /// (`NSEvent.keyCode`); see [`keys`].
    Key { mac_keycode: u16, down: bool },
    /// Where the pointer is, in screen pixels, and the buttons held:
    /// 1 left, 2 middle, 4 right.
    Pointer { x: u32, y: u32, buttons: u8 },
    /// Wheel steps at a pointer position: positive `dy` scrolls up,
    /// positive `dx` right.
    Scroll {
        x: u32,
        y: u32,
        buttons: u8,
        dx: i32,
        dy: i32,
    },
}

/// The VM's screen, for the app (see [`framebuffer`]).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DisplayStatus {
    /// The shared-memory file with the pixels.
    pub framebuffer: String,
    pub width: u32,
    pub height: u32,
    /// The engine is receiving the screen (false while it reconnects).
    pub connected: bool,
    /// Windows follows the window's size ([`Request::SetDisplaySize`]):
    /// the VM has a virtio-gpu display.
    #[serde(default)]
    pub resizable: bool,
}

/// Result of [`Request::Screenshot`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Screenshot {
    /// "png", or "ppm" when QEMU was built without PNG support.
    pub format: String,
}

/// Where an unattended Windows install is up to. Windows Setup restarts
/// about three times (about 25 minutes on an M4): it copies Windows from
/// the installer, sets up devices, gets ready, then signs in and the setup
/// script installs the guest tools, which ends it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum InstallPhase {
    /// The firmware and the installer are starting.
    Starting,
    /// Windows Setup copies Windows from the installer.
    Copying,
    /// After Setup's first restarts: devices, settings, getting ready.
    SettingUp,
    /// Restarted the usual three times: first sign-in and the guest tools.
    FirstSignIn,
}

impl InstallPhase {
    /// What Windows restarts so far mean, once the installer has started.
    pub fn after(installer_started: bool, restarts: u32) -> Self {
        match (installer_started, restarts) {
            (false, _) => Self::Starting,
            (true, 0) => Self::Copying,
            (true, 1 | 2) => Self::SettingUp,
            (true, _) => Self::FirstSignIn,
        }
    }

    /// For people.
    pub fn describe(self) -> &'static str {
        match self {
            Self::Starting => "starting the Windows installer",
            Self::Copying => "copying Windows from the installer",
            Self::SettingUp => "setting up Windows (devices and settings)",
            Self::FirstSignIn => "signing in for the first time and installing the guest tools",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct InstallProgress {
    pub phase: InstallPhase,
    /// Windows' own restarts since the installer started.
    pub restarts: u32,
    /// Since the engine started this install (a stopped and restarted
    /// install counts from the restart).
    pub elapsed_secs: u64,
    /// Setup seems to have stopped making progress (missing while it is
    /// fine, and from older engines).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub stuck: Option<InstallStuck>,
}

/// Why an install looks stuck.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum InstallStuck {
    /// Nothing on the screen has moved for [`InstallStuck::STILL_MINUTES`]:
    /// Setup shows a moving progress or spinner, so it is likely waiting on
    /// an error message.
    ScreenStill,
    /// Over [`InstallStuck::LONG_MINUTES`]: far longer than usual (about
    /// 25–30 minutes).
    TooLong,
}

impl InstallStuck {
    pub const STILL_MINUTES: u64 = 20;
    pub const LONG_MINUTES: u64 = 90;

    /// For people: what it means and what to do.
    pub fn describe(self) -> String {
        match self {
            Self::ScreenStill => format!(
                "Windows Setup's screen has not changed for {} minutes: it may be showing an error. Look at the screen. If Setup failed, save diagnostics, then delete the VM and create it again.",
                Self::STILL_MINUTES
            ),
            Self::TooLong => format!(
                "Windows Setup is taking much longer than usual (over {} minutes). It may still finish: look at the screen.",
                Self::LONG_MINUTES
            ),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum VmState {
    Starting,
    Running,
    Paused,
    /// Shutting down after the power button or a guest shutdown.
    Stopping,
    Stopped,
}

impl std::fmt::Display for VmState {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            Self::Starting => "starting",
            Self::Running => "running",
            Self::Paused => "paused",
            Self::Stopping => "stopping",
            Self::Stopped => "stopped",
        })
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct HelloResult {
    pub api_version: u32,
    /// "qemu" today, "native" later.
    pub engine: String,
    pub engine_version: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Status {
    pub name: String,
    pub state: VmState,
    pub engine_pid: u32,
    pub hypervisor_pid: u32,
    pub accelerator: String,
    pub uptime_secs: u64,
    /// First boot: the engine is watching for the Windows installer's
    /// "Press any key to boot from CD or DVD" prompt, to answer it.
    pub watching_installer_prompt: bool,
    /// The guest tools, once they have connected.
    #[serde(default)]
    pub guest: Option<GuestStatus>,
    /// The screen, when the engine shares it.
    #[serde(default)]
    pub display: Option<DisplayStatus>,
    /// Something the user should know, such as why the engine paused the
    /// VM by itself.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub notice: Option<String>,
    /// Memory (bytes) Windows has given back to macOS through its balloon
    /// driver, because the Mac ran short. Absent when none.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub memory_returned: Option<u64>,
    /// The `battery` power profile has Windows on the efficiency cores now
    /// (the Mac runs on battery).
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub power_saving: bool,
    /// While Windows installs (first boot until the guest tools connect).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub install: Option<InstallProgress>,
    /// An AI agent is using the VM.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub agent: Option<AgentSession>,
    /// The person stopped agents for this run (see [`Request::AgentStop`]).
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub agents_stopped: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct GuestStatus {
    pub connected: bool,
    pub tools: Option<String>,
    pub features: Vec<String>,
    pub os_name: Option<String>,
    pub os_version: Option<String>,
    pub os_build: Option<String>,
    pub hostname: Option<String>,
    pub ip_addresses: Vec<String>,
    /// virtio drivers Windows loads at boot ("viostor": it can boot from a
    /// virtio disk).
    #[serde(default)]
    pub boot_drivers: Vec<String>,
    /// The resolution Windows reported last (resizable displays), [width,
    /// height].
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub display_mode: Option<[u32; 2]>,
    /// Windows' scaling (percent) that went with it, as Windows reported.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub display_scale: Option<u32>,
    /// Mac folders and the drives Windows mapped them to.
    #[serde(default)]
    pub shared_folders: Vec<SharedFolderStatus>,
    /// Fingerprint of the guest tools installed in Windows, to compare with
    /// that of the tools on the Mac. Older tools do not report it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tools_digest: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SharedFolderStatus {
    pub share: String,
    /// e.g. "Z:"
    pub drive: Option<String>,
    pub error: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, thiserror::Error)]
#[error("{code}: {message}")]
pub struct ApiError {
    pub code: String,
    pub message: String,
}

impl ApiError {
    pub fn new(code: &str, message: impl Into<String>) -> Self {
        Self {
            code: code.into(),
            message: message.into(),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct RequestEnvelope {
    id: u64,
    #[serde(flatten)]
    request: Request,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct ResponseEnvelope {
    id: u64,
    #[serde(skip_serializing_if = "Option::is_none")]
    result: Option<Value>,
    #[serde(skip_serializing_if = "Option::is_none")]
    error: Option<ApiError>,
}

#[derive(Debug, thiserror::Error)]
pub enum ClientError {
    #[error("the VM's engine is not running")]
    NotRunning,
    #[error("engine connection: {0}")]
    Io(#[from] io::Error),
    #[error("engine sent an invalid reply: {0}")]
    Protocol(String),
    #[error(transparent)]
    Api(#[from] ApiError),
}

/// Client side of the Engine API.
pub struct EngineClient {
    reader: BufReader<UnixStream>,
    writer: UnixStream,
    next_id: u64,
}

impl EngineClient {
    pub fn connect(socket: &Path) -> Result<Self, ClientError> {
        let stream = UnixStream::connect(socket).map_err(|e| match e.kind() {
            io::ErrorKind::NotFound | io::ErrorKind::ConnectionRefused => ClientError::NotRunning,
            _ => ClientError::Io(e),
        })?;
        stream.set_read_timeout(Some(Duration::from_secs(90)))?;
        Ok(Self {
            reader: BufReader::new(stream.try_clone()?),
            writer: stream,
            next_id: 1,
        })
    }

    pub fn call(&mut self, request: &Request) -> Result<Value, ClientError> {
        let id = self.next_id;
        self.next_id += 1;
        let mut line = serde_json::to_string(&RequestEnvelope {
            id,
            request: request.clone(),
        })
        .map_err(|e| ClientError::Protocol(e.to_string()))?;
        line.push('\n');
        self.writer.write_all(line.as_bytes())?;
        let mut reply = String::new();
        if self.reader.read_line(&mut reply)? == 0 {
            return Err(ClientError::NotRunning);
        }
        let env: ResponseEnvelope =
            serde_json::from_str(&reply).map_err(|e| ClientError::Protocol(e.to_string()))?;
        if env.id != id {
            return Err(ClientError::Protocol(format!(
                "reply for request {} instead of {id}",
                env.id
            )));
        }
        match (env.result, env.error) {
            (_, Some(err)) => Err(err.into()),
            (Some(v), None) => Ok(v),
            (None, None) => Ok(Value::Null),
        }
    }

    pub fn status(&mut self) -> Result<Status, ClientError> {
        let v = self.call(&Request::Status)?;
        serde_json::from_value(v).map_err(|e| ClientError::Protocol(e.to_string()))
    }

    pub fn hello(&mut self) -> Result<HelloResult, ClientError> {
        let v = self.call(&Request::Hello)?;
        serde_json::from_value(v).map_err(|e| ClientError::Protocol(e.to_string()))
    }
}

/// Server side: answers requests on one connection until it closes.
/// Malformed lines get an error reply; the connection stays open.
pub fn serve_connection<F>(stream: UnixStream, mut handle: F) -> io::Result<()>
where
    F: FnMut(Request) -> Result<Value, ApiError>,
{
    let mut writer = stream.try_clone()?;
    let reader = BufReader::new(stream);
    for line in reader.lines() {
        let line = line?;
        if line.trim().is_empty() {
            continue;
        }
        let response = match serde_json::from_str::<RequestEnvelope>(&line) {
            Ok(env) => match handle(env.request) {
                Ok(result) => ResponseEnvelope {
                    id: env.id,
                    result: Some(result),
                    error: None,
                },
                Err(error) => ResponseEnvelope {
                    id: env.id,
                    result: None,
                    error: Some(error),
                },
            },
            Err(e) => {
                let id = serde_json::from_str::<Value>(&line)
                    .ok()
                    .and_then(|v| v["id"].as_u64())
                    .unwrap_or(0);
                ResponseEnvelope {
                    id,
                    result: None,
                    error: Some(ApiError::new("bad_request", e.to_string())),
                }
            }
        };
        let mut out = serde_json::to_string(&response).map_err(io::Error::other)?;
        out.push('\n');
        writer.write_all(out.as_bytes())?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::net::UnixListener;

    #[test]
    fn install_phases_follow_windows_restarts() {
        use InstallPhase::*;
        // Firmware resets before the installer runs don't count.
        assert_eq!(InstallPhase::after(false, 2), Starting);
        assert_eq!(InstallPhase::after(true, 0), Copying);
        assert_eq!(InstallPhase::after(true, 1), SettingUp);
        assert_eq!(InstallPhase::after(true, 2), SettingUp);
        assert_eq!(InstallPhase::after(true, 3), FirstSignIn);
        assert_eq!(InstallPhase::after(true, 7), FirstSignIn);
        let mut p = InstallProgress {
            phase: SettingUp,
            restarts: 1,
            elapsed_secs: 600,
            stuck: None,
        };
        assert_eq!(
            serde_json::to_value(p).unwrap(),
            serde_json::json!({"phase": "setting_up", "restarts": 1, "elapsed_secs": 600})
        );
        p.stuck = Some(InstallStuck::ScreenStill);
        assert_eq!(
            serde_json::to_value(p).unwrap()["stuck"],
            serde_json::json!("screen_still")
        );
        assert!(InstallStuck::TooLong.describe().contains("90 minutes"));
    }

    #[test]
    fn input_wire_format() {
        let req: RequestEnvelope = serde_json::from_str(
            r#"{"id":1,"method":"press_keys","params":{"keys":["ctrl","s"]}}"#,
        )
        .unwrap();
        assert_eq!(
            req.request,
            Request::PressKeys {
                keys: vec!["ctrl".into(), "s".into()]
            }
        );
        let wait = RequestEnvelope {
            id: 2,
            request: Request::WaitScreenSettled {
                quiet_ms: 300,
                timeout_ms: 5000,
            },
        };
        assert_eq!(
            serde_json::to_string(&wait).unwrap(),
            r#"{"id":2,"method":"wait_screen_settled","params":{"quiet_ms":300,"timeout_ms":5000}}"#
        );
    }

    #[test]
    fn apps_wire_format() {
        let list = RequestEnvelope {
            id: 1,
            request: Request::ListApps,
        };
        assert_eq!(
            serde_json::to_string(&list).unwrap(),
            r#"{"id":1,"method":"list_apps"}"#
        );
        let open: RequestEnvelope = serde_json::from_str(
            r#"{"id":2,"method":"open","params":{"paths":["/Users/ada/a.docx"]}}"#,
        )
        .unwrap();
        assert_eq!(
            open.request,
            Request::Open {
                app: None,
                paths: vec!["/Users/ada/a.docx".into()]
            }
        );
        let open: RequestEnvelope =
            serde_json::from_str(r#"{"id":3,"method":"open","params":{"app":"MSEdge"}}"#).unwrap();
        assert_eq!(
            open.request,
            Request::Open {
                app: Some("MSEdge".into()),
                paths: vec![]
            }
        );
        assert_eq!(
            serde_json::to_value(Opened {
                windows_paths: vec![r"Z:\a.docx".into()]
            })
            .unwrap(),
            serde_json::json!({"windows_paths": [r"Z:\a.docx"]})
        );
    }

    #[test]
    fn wire_format() {
        let env = RequestEnvelope {
            id: 7,
            request: Request::SendKey {
                qcode: "ret".into(),
            },
        };
        assert_eq!(
            serde_json::to_string(&env).unwrap(),
            r#"{"id":7,"method":"send_key","params":{"qcode":"ret"}}"#
        );
        let env = RequestEnvelope {
            id: 1,
            request: Request::Status,
        };
        assert_eq!(
            serde_json::to_string(&env).unwrap(),
            r#"{"id":1,"method":"status"}"#
        );
        let parsed: RequestEnvelope = serde_json::from_str(r#"{"id":3,"method":"pause"}"#).unwrap();
        assert_eq!(parsed.request, Request::Pause);
        // USB: bus and address are optional.
        let parsed: RequestEnvelope = serde_json::from_str(
            r#"{"id":5,"method":"usb_attach","params":{"vendor_id":11914,"product_id":12}}"#,
        )
        .unwrap();
        assert_eq!(
            parsed.request,
            Request::UsbAttach {
                vendor_id: 0x2e8a,
                product_id: 0x000c,
                bus: None,
                address: None
            }
        );
        assert_eq!(
            serde_json::to_string(&RequestEnvelope {
                id: 6,
                request: Request::UsbDetach { id: "usb1".into() }
            })
            .unwrap(),
            r#"{"id":6,"method":"usb_detach","params":{"id":"usb1"}}"#
        );
        // What the app sends for keyboard and pointer input.
        let parsed: RequestEnvelope = serde_json::from_str(
            r#"{"id":4,"method":"input","params":{"events":[
                {"type":"key","mac_keycode":36,"down":true},
                {"type":"pointer","x":10,"y":20,"buttons":1},
                {"type":"scroll","x":10,"y":20,"buttons":0,"dx":0,"dy":-2}]}}"#,
        )
        .unwrap();
        assert_eq!(
            parsed.request,
            Request::Input {
                events: vec![
                    InputEvent::Key {
                        mac_keycode: 36,
                        down: true
                    },
                    InputEvent::Pointer {
                        x: 10,
                        y: 20,
                        buttons: 1
                    },
                    InputEvent::Scroll {
                        x: 10,
                        y: 20,
                        buttons: 0,
                        dx: 0,
                        dy: -2
                    },
                ]
            }
        );
    }

    #[test]
    fn client_and_server() {
        let tmp = tempfile::tempdir().unwrap();
        let sock = tmp.path().join("engine.sock");
        let listener = UnixListener::bind(&sock).unwrap();
        let server = std::thread::spawn(move || {
            let (stream, _) = listener.accept().unwrap();
            serve_connection(stream, |req| match req {
                Request::Hello => Ok(serde_json::to_value(HelloResult {
                    api_version: API_VERSION,
                    engine: "test".into(),
                    engine_version: "0".into(),
                })
                .unwrap()),
                Request::Status => Ok(serde_json::to_value(Status {
                    name: "VM".into(),
                    state: VmState::Paused,
                    engine_pid: 1,
                    hypervisor_pid: 2,
                    accelerator: "tcg".into(),
                    uptime_secs: 3,
                    watching_installer_prompt: false,
                    notice: None,
                    memory_returned: None,
                    power_saving: false,
                    install: None,
                    guest: None,
                    display: None,
                    agent: None,
                    agents_stopped: false,
                })
                .unwrap()),
                _ => Err(ApiError::new("unsupported", "nope")),
            })
            .unwrap();
        });
        let mut c = EngineClient::connect(&sock).unwrap();
        assert_eq!(c.hello().unwrap().api_version, API_VERSION);
        assert_eq!(c.status().unwrap().state, VmState::Paused);
        match c.call(&Request::Reset) {
            Err(ClientError::Api(e)) => assert_eq!(e.code, "unsupported"),
            other => panic!("{other:?}"),
        }
        // A malformed request gets an error reply, not a dropped connection.
        c.writer
            .write_all(b"{\"id\": 9, \"method\": \"fly\"}\n")
            .unwrap();
        let mut line = String::new();
        c.reader.read_line(&mut line).unwrap();
        assert!(
            line.contains("bad_request") && line.contains("\"id\":9"),
            "{line}"
        );
        assert_eq!(c.status().unwrap().name, "VM");
        drop(c);
        server.join().unwrap();
    }

    #[test]
    fn not_running() {
        let tmp = tempfile::tempdir().unwrap();
        assert!(matches!(
            EngineClient::connect(&tmp.path().join("x.sock")),
            Err(ClientError::NotRunning)
        ));
    }
}
