// Copyright 2026 The Perpendiculars Authors
// SPDX-License-Identifier: Apache-2.0

//! The `config.json` stored in every VM bundle.
//!
//! The format is engine-neutral: the QEMU engine and the future native engine
//! both read it, so a VM can move between engines without conversion.

use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::host::HostInfo;
use crate::size::{GIB, MIB};

/// Current `config.json` schema version. Bump it when a change needs
/// migration, and teach [`VmConfig::from_json`] to upgrade older files.
pub const SCHEMA_VERSION: u32 = 1;

/// Windows 11 minimums (Microsoft's published requirements).
pub const WINDOWS_MIN_MEMORY_MIB: u64 = 4096;
pub const WINDOWS_MIN_DISK_BYTES: u64 = 64 * GIB;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct VmConfig {
    pub schema_version: u32,
    /// Stable identity. Also used as the SMBIOS UUID, so Windows activation
    /// stays tied to this VM, and to derive the network MAC address.
    pub id: Uuid,
    pub name: String,
    pub guest: GuestOs,
    pub cpu: CpuConfig,
    pub memory_mib: u64,
    pub disk: DiskConfig,
    #[serde(default)]
    pub display: DisplayConfig,
    #[serde(default)]
    pub network: NetworkConfig,
    #[serde(default)]
    pub audio: AudioConfig,
    #[serde(default = "default_true")]
    pub tpm: bool,
    /// Removable media (installer, drivers, setup disc), attached as USB
    /// mass-storage devices because Windows has inbox drivers for them.
    #[serde(default)]
    pub media: Vec<Media>,
    #[serde(default)]
    pub setup: SetupState,
    /// Mac folders Windows sees as drives.
    #[serde(default, skip_serializing_if = "SharingConfig::is_empty")]
    pub sharing: SharingConfig,
    /// How the VM trades speed for battery and sleep.
    #[serde(default, skip_serializing_if = "PowerProfile::is_default")]
    pub power: PowerProfile,
    /// What AI agents may do with the VM through `perp-mcp`: nothing until
    /// the owner allows it (docs/decisions/0006-agent-control-over-mcp.md).
    #[serde(default, skip_serializing_if = "AgentControl::is_off")]
    pub agent_control: AgentControl,
}

/// What an AI agent may do with a VM, by scope. No scopes: agents are off.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AgentControl {
    #[serde(default)]
    pub scopes: Vec<AgentScope>,
}

impl AgentControl {
    pub fn is_off(&self) -> bool {
        self.scopes.is_empty()
    }

    pub fn allows(&self, scope: AgentScope) -> bool {
        self.scopes.contains(&scope)
    }

    /// "observe,operate" → those scopes, in the order of [`AgentScope::ALL`];
    /// "off" or "" → none.
    pub fn parse(text: &str) -> Result<Self, String> {
        let mut scopes = Vec::new();
        for word in text.split(',').map(str::trim).filter(|w| !w.is_empty()) {
            if word == "off" || word == "none" {
                continue;
            }
            let scope = AgentScope::parse(word).ok_or_else(|| {
                format!(
                    "unknown scope \"{word}\": use {}",
                    AgentScope::ALL.map(AgentScope::as_str).join(", ")
                )
            })?;
            if !scopes.contains(&scope) {
                scopes.push(scope);
            }
        }
        scopes.sort_by_key(|s| AgentScope::ALL.iter().position(|a| a == s));
        Ok(Self { scopes })
    }

    /// "observe, operate", or "off".
    pub fn describe(&self) -> String {
        if self.is_off() {
            return "off".into();
        }
        self.scopes
            .iter()
            .map(|s| s.as_str())
            .collect::<Vec<_>>()
            .join(", ")
    }
}

/// A part of what an agent may do (ADR 0006).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum AgentScope {
    /// See the VM: its status and screen.
    Observe,
    /// Use Windows: keyboard, pointer, apps, opening shared files.
    Operate,
    /// Start, shut down and suspend the VM.
    Lifecycle,
}

impl AgentScope {
    pub const ALL: [AgentScope; 3] = [Self::Observe, Self::Operate, Self::Lifecycle];

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Observe => "observe",
            Self::Operate => "operate",
            Self::Lifecycle => "lifecycle",
        }
    }

    pub fn parse(text: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|s| s.as_str() == text)
    }
}

/// How a VM trades speed against the Mac's battery and sleep.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum PowerProfile {
    /// macOS schedules Windows like any app.
    #[default]
    Balanced,
    /// On battery power, Windows runs in macOS's background band: the
    /// efficiency cores and slower disk access, for a longer battery life.
    Battery,
    /// The Mac does not go to sleep by itself while the VM runs, so long
    /// jobs in Windows carry on (the display may still turn off).
    Performance,
}

impl PowerProfile {
    pub const ALL: [Self; 3] = [Self::Balanced, Self::Battery, Self::Performance];

    pub fn is_default(&self) -> bool {
        *self == Self::Balanced
    }

    /// As written in config.json and `perpctl --json`.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Balanced => "balanced",
            Self::Battery => "battery",
            Self::Performance => "performance",
        }
    }

    pub fn parse(s: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|p| p.as_str() == s)
    }
}

impl std::fmt::Display for PowerProfile {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.as_str())
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SharingConfig {
    #[serde(default)]
    pub folders: Vec<SharedFolder>,
}

impl SharingConfig {
    pub fn is_empty(&self) -> bool {
        self.folders.is_empty()
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SharedFolder {
    /// The share name Windows sees (`\\server\Home`), also the drive's
    /// label ("Mac Home").
    pub name: String,
    /// Absolute path of the Mac folder.
    pub path: String,
    #[serde(default)]
    pub read_only: bool,
}

/// Names Samba gives a meaning of its own, or Windows reserves.
const RESERVED_SHARE_NAMES: &[&str] = &["global", "homes", "printers", "print$", "ipc$"];

/// A share name: 1–32 letters, digits, spaces, '-' or '_', not starting or
/// ending with a space, and not one Samba or Windows reserves.
pub fn validate_share_name(name: &str) -> Result<(), ConfigError> {
    let ok = !name.is_empty()
        && name.len() <= 32
        && name.trim() == name
        && name
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, ' ' | '-' | '_'))
        && !RESERVED_SHARE_NAMES.contains(&name.to_ascii_lowercase().as_str());
    if ok {
        Ok(())
    } else {
        Err(ConfigError::InvalidShareName(name.to_string()))
    }
}

/// A share name for a folder: its own name, made valid ("My Files" stays,
/// "~stuff!" becomes "stuff"), or "Folder".
pub fn share_name_for(path: &std::path::Path) -> String {
    let base = path
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_default();
    let cleaned: String = base
        .chars()
        .filter(|c| c.is_ascii_alphanumeric() || matches!(c, ' ' | '-' | '_'))
        .take(32)
        .collect();
    let cleaned = cleaned.trim().to_string();
    if validate_share_name(&cleaned).is_ok() {
        cleaned
    } else {
        "Folder".to_string()
    }
}

fn default_true() -> bool {
    true
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum GuestOs {
    Windows11Arm64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CpuConfig {
    pub count: u32,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct DiskConfig {
    /// File name inside the bundle.
    pub file: String,
    pub size_bytes: u64,
    #[serde(default)]
    pub interface: DiskInterface,
    /// Moving an installed Windows from NVMe to a virtio disk: each start
    /// adds a small extra virtio disk, so Windows installs `viostor` as a
    /// boot driver; once the guest tools report it, the engine switches
    /// `interface` when the VM stops.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub switch_to_virtio: bool,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum DiskInterface {
    /// Works with Windows' inbox driver, so it is the default.
    #[default]
    Nvme,
    /// Needs the virtio-win `viostor` driver.
    VirtioBlk,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct DisplayConfig {
    #[serde(default)]
    pub mode: DisplayMode,
    /// The graphics device Windows draws on.
    #[serde(default, skip_serializing_if = "DisplayAdapter::is_default")]
    pub adapter: DisplayAdapter,
    /// The size the resizable display starts at, until the window's size
    /// arrives (none: 1280×800). Windows starts at it even without the
    /// guest tools.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub start_size: Option<ScreenSize>,
}

/// A screen size in pixels.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct ScreenSize {
    pub width: u32,
    pub height: u32,
}

/// The VM's graphics device.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum DisplayAdapter {
    /// A plain framebuffer that Windows drives with its inbox Basic Display
    /// driver: works from the firmware on, through Windows Setup, but its
    /// size is fixed.
    #[default]
    Ramfb,
    /// virtio-gpu with virtio-win's `viogpudo`: Windows follows the
    /// window's size. The firmware shows on it, but Windows shows nothing
    /// until its driver loads (no boot or recovery screens), and Windows
    /// Setup has no driver for it.
    VirtioGpu,
}

impl DisplayAdapter {
    fn is_default(&self) -> bool {
        *self == Self::Ramfb
    }

    /// As written in config.json and `perpctl --json`.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Ramfb => "ramfb",
            Self::VirtioGpu => "virtio-gpu",
        }
    }
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum DisplayMode {
    /// The VM's screen in a Perpendiculars window: the app opens one when
    /// the VM starts. QEMU itself shows nothing.
    #[default]
    Window,
    /// QEMU's own window (Cocoa on a Mac), for using `perpctl` without the
    /// app. The app's window works as well.
    QemuWindow,
    /// No window opens by itself (automation, tests); the app can still
    /// show the screen.
    Headless,
}

impl DisplayMode {
    /// As written in vm.toml and `perpctl --json`.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Window => "window",
            Self::QemuWindow => "qemu-window",
            Self::Headless => "headless",
        }
    }
}

impl std::fmt::Display for DisplayMode {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.as_str())
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct NetworkConfig {
    #[serde(default)]
    pub mode: NetworkMode,
    #[serde(default)]
    pub port_forwards: Vec<PortForward>,
    /// Windows may connect to services on the Mac that listen only on its
    /// own localhost (through 10.0.2.2). Off: such services are meant for
    /// the Mac alone (docs/decisions/0005-protecting-the-mac.md). Shared
    /// folders and forwarded ports work either way.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub reach_mac: bool,
}

impl Default for NetworkConfig {
    fn default() -> Self {
        Self {
            mode: NetworkMode::UserNat,
            port_forwards: Vec::new(),
            reach_mac: false,
        }
    }
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum NetworkMode {
    /// NAT inside the engine. Needs no privileges or entitlements.
    #[default]
    UserNat,
    /// No network device.
    None,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PortForward {
    pub protocol: Protocol,
    pub host_port: u16,
    pub guest_port: u16,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Protocol {
    Tcp,
    Udp,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AudioConfig {
    pub output: bool,
    pub input: bool,
}

impl Default for AudioConfig {
    fn default() -> Self {
        Self {
            output: true,
            input: true,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Media {
    pub kind: MediaKind,
    /// Absolute path, or a file name relative to the bundle.
    pub path: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum MediaKind {
    /// The Windows installer ISO.
    Installer,
    /// The virtio-win driver ISO.
    Drivers,
    /// The Perpendiculars setup disc (autounattend.xml, drivers, scripts).
    Setup,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SetupState {
    /// Windows has not been installed yet. The engine presses a key on the
    /// first boot so the installer's "Press any key to boot from CD" prompt
    /// does not time out.
    #[serde(default)]
    pub install_pending: bool,
}

/// Overrides for [`VmConfig::new_windows`]. `None` means "pick a default for
/// this Mac".
#[derive(Debug, Clone, Default)]
pub struct VmOptions {
    pub cpus: Option<u32>,
    pub memory_mib: Option<u64>,
    pub disk_bytes: Option<u64>,
    pub display: Option<DisplayMode>,
}

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum ConfigError {
    #[error(
        "VM name must be 1–64 characters of letters, digits, spaces, '-', '_' or '.', and not start with '.'"
    )]
    InvalidName,
    #[error("CPU count must be between 1 and {max} on this Mac (got {got})")]
    InvalidCpuCount { got: u32, max: u32 },
    #[error("Windows 11 needs at least {min} MiB of memory (got {got} MiB)")]
    MemoryTooSmall { got: u64, min: u64 },
    #[error("{got} MiB of memory leaves too little for macOS on this Mac (at most {max} MiB)")]
    MemoryTooLarge { got: u64, max: u64 },
    #[error("Windows 11 needs a disk of at least 64 GiB (got {got_gib} GiB)")]
    DiskTooSmall { got_gib: u64 },
    #[error("disk file name must be a plain file name inside the bundle")]
    InvalidDiskFile,
    #[error(
        "\"{0}\" can't be a share name: use 1-32 letters, digits, spaces, '-' or '_' (and not global, homes or printers)"
    )]
    InvalidShareName(String),
    #[error("two shared folders are called \"{0}\"")]
    DuplicateShare(String),
    #[error("shared folder paths must be absolute (got \"{0}\")")]
    RelativeSharePath(String),
    #[error(
        "config.json schema version {0} is newer than this version of Perpendiculars understands"
    )]
    UnsupportedSchema(u32),
    #[error("config.json is not valid: {0}")]
    Parse(String),
}

impl VmConfig {
    /// A new Windows 11 ARM64 VM with defaults chosen for `host`.
    pub fn new_windows(
        name: &str,
        host: &HostInfo,
        options: &VmOptions,
    ) -> Result<Self, ConfigError> {
        let config = Self {
            schema_version: SCHEMA_VERSION,
            id: Uuid::new_v4(),
            name: name.to_string(),
            guest: GuestOs::Windows11Arm64,
            cpu: CpuConfig {
                count: options.cpus.unwrap_or_else(|| default_cpus(host)),
            },
            memory_mib: options
                .memory_mib
                .unwrap_or_else(|| default_memory_mib(host)),
            disk: DiskConfig {
                file: "disk.img".to_string(),
                size_bytes: options.disk_bytes.unwrap_or(DEFAULT_DISK_BYTES),
                interface: DiskInterface::Nvme,
                switch_to_virtio: false,
            },
            display: DisplayConfig {
                mode: options.display.unwrap_or_default(),
                adapter: DisplayAdapter::Ramfb,
                start_size: None,
            },
            network: NetworkConfig::default(),
            audio: AudioConfig::default(),
            tpm: true,
            media: Vec::new(),
            setup: SetupState {
                install_pending: true,
            },
            sharing: SharingConfig::default(),
            power: PowerProfile::default(),
            agent_control: AgentControl::default(),
        };
        config.validate(host)?;
        Ok(config)
    }

    pub fn validate(&self, host: &HostInfo) -> Result<(), ConfigError> {
        validate_name(&self.name)?;
        let max_cpus = host.total_cores.max(1);
        if self.cpu.count == 0 || self.cpu.count > max_cpus {
            return Err(ConfigError::InvalidCpuCount {
                got: self.cpu.count,
                max: max_cpus,
            });
        }
        if self.memory_mib < WINDOWS_MIN_MEMORY_MIB {
            return Err(ConfigError::MemoryTooSmall {
                got: self.memory_mib,
                min: WINDOWS_MIN_MEMORY_MIB,
            });
        }
        let max_memory = max_memory_mib(host);
        if self.memory_mib > max_memory {
            return Err(ConfigError::MemoryTooLarge {
                got: self.memory_mib,
                max: max_memory,
            });
        }
        if self.disk.size_bytes < WINDOWS_MIN_DISK_BYTES {
            return Err(ConfigError::DiskTooSmall {
                got_gib: self.disk.size_bytes / GIB,
            });
        }
        if !is_plain_file_name(&self.disk.file) {
            return Err(ConfigError::InvalidDiskFile);
        }
        let mut seen = std::collections::HashSet::new();
        for f in &self.sharing.folders {
            validate_share_name(&f.name)?;
            if !seen.insert(f.name.to_ascii_lowercase()) {
                return Err(ConfigError::DuplicateShare(f.name.clone()));
            }
            if !std::path::Path::new(&f.path).is_absolute() {
                return Err(ConfigError::RelativeSharePath(f.path.clone()));
            }
        }
        Ok(())
    }

    pub fn to_json(&self) -> String {
        let mut json = serde_json::to_string_pretty(self).expect("VmConfig always serializes");
        json.push('\n');
        json
    }

    pub fn from_json(json: &str) -> Result<Self, ConfigError> {
        #[derive(Deserialize)]
        struct VersionOnly {
            schema_version: u32,
        }
        let version: VersionOnly =
            serde_json::from_str(json).map_err(|e| ConfigError::Parse(e.to_string()))?;
        if version.schema_version > SCHEMA_VERSION {
            return Err(ConfigError::UnsupportedSchema(version.schema_version));
        }
        serde_json::from_str(json).map_err(|e| ConfigError::Parse(e.to_string()))
    }

    /// A locally administered, stable MAC address derived from the VM id, so
    /// Windows keeps the same network profile across restarts.
    pub fn mac_address(&self) -> String {
        let b = self.id.as_bytes();
        // 0x52:0x54:0x00 is the conventional QEMU/KVM prefix (locally administered).
        format!("52:54:00:{:02x}:{:02x}:{:02x}", b[0], b[1], b[2])
    }

    /// Short, stable identifier for runtime paths (sockets have tight length limits).
    pub fn short_id(&self) -> String {
        self.id.simple().to_string()[..12].to_string()
    }
}

pub const DEFAULT_DISK_BYTES: u64 = 128 * GIB;

/// Default vCPUs: as many as the Mac has performance cores, but never more
/// than half of all cores (macOS keeps the rest) and at most 8. At least 2.
pub fn default_cpus(host: &HostInfo) -> u32 {
    let perf = if host.performance_cores > 0 {
        host.performance_cores
    } else {
        host.total_cores
    };
    perf.min(host.total_cores / 2).clamp(2, 8)
}

/// Default memory: a third of the Mac's RAM, at least the Windows minimum and
/// at most 16 GiB, rounded down to whole GiB.
pub fn default_memory_mib(host: &HostInfo) -> u64 {
    let third_gib = host.memory_bytes / 3 / GIB;
    (third_gib * 1024).clamp(WINDOWS_MIN_MEMORY_MIB, 16 * 1024)
}

/// The most memory a VM may have: everything except 3 GiB for macOS.
pub fn max_memory_mib(host: &HostInfo) -> u64 {
    (host.memory_bytes.saturating_sub(3 * GIB) / MIB).max(WINDOWS_MIN_MEMORY_MIB)
}

pub fn validate_name(name: &str) -> Result<(), ConfigError> {
    let ok_chars = name
        .chars()
        .all(|c| c.is_ascii_alphanumeric() || matches!(c, ' ' | '-' | '_' | '.'));
    if name.is_empty()
        || name.len() > 64
        || !ok_chars
        || name.starts_with('.')
        || name.trim() != name
    {
        return Err(ConfigError::InvalidName);
    }
    Ok(())
}

fn is_plain_file_name(name: &str) -> bool {
    !name.is_empty() && name != "." && name != ".." && !name.contains('/') && !name.contains('\\')
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn agents_are_off_until_allowed() {
        let cfg = VmConfig::new_windows("W", &host(4, 4, 16), &VmOptions::default()).unwrap();
        assert!(cfg.agent_control.is_off());
        assert!(!cfg.to_json().contains("agent_control"));

        let scopes = AgentControl::parse("lifecycle, observe,observe").unwrap();
        assert_eq!(scopes.scopes, [AgentScope::Observe, AgentScope::Lifecycle]);
        assert!(scopes.allows(AgentScope::Observe));
        assert!(!scopes.allows(AgentScope::Operate));
        assert_eq!(scopes.describe(), "observe, lifecycle");
        assert!(AgentControl::parse("off").unwrap().is_off());
        assert!(
            AgentControl::parse("admin")
                .unwrap_err()
                .contains("observe, operate")
        );

        let mut on = cfg.clone();
        on.agent_control = scopes;
        let json = on.to_json();
        assert!(
            json.contains(r#""scopes": ["#) || json.contains(r#""scopes":["#),
            "{json}"
        );
        let back: VmConfig = serde_json::from_str(&json).unwrap();
        assert_eq!(back.agent_control, on.agent_control);
    }

    fn host(perf: u32, eff: u32, mem_gib: u64) -> HostInfo {
        HostInfo {
            chip: "Test".into(),
            performance_cores: perf,
            efficiency_cores: eff,
            total_cores: perf + eff,
            memory_bytes: mem_gib * GIB,
        }
    }

    #[test]
    fn defaults_for_common_macs() {
        // M1 MacBook Air, 8 GB
        let m1 = host(4, 4, 8);
        assert_eq!(default_cpus(&m1), 4);
        assert_eq!(default_memory_mib(&m1), 4096);
        // M4 MacBook Air, 16 GB
        let m4 = host(4, 6, 16);
        assert_eq!(default_cpus(&m4), 4);
        assert_eq!(default_memory_mib(&m4), 5 * 1024);
        // M4 Max, 128 GB
        let max = host(12, 4, 128);
        assert_eq!(default_cpus(&max), 8);
        assert_eq!(default_memory_mib(&max), 16 * 1024);
    }

    #[test]
    fn new_windows_validates() {
        let h = host(4, 6, 16);
        let cfg = VmConfig::new_windows("Windows 11", &h, &VmOptions::default()).unwrap();
        assert_eq!(cfg.disk.size_bytes, 128 * GIB);
        assert!(cfg.setup.install_pending);
        assert!(cfg.tpm);

        let small = VmOptions {
            memory_mib: Some(2048),
            ..Default::default()
        };
        assert!(matches!(
            VmConfig::new_windows("w", &h, &small),
            Err(ConfigError::MemoryTooSmall { .. })
        ));
        let huge = VmOptions {
            memory_mib: Some(15 * 1024),
            ..Default::default()
        };
        assert!(matches!(
            VmConfig::new_windows("w", &h, &huge),
            Err(ConfigError::MemoryTooLarge { .. })
        ));
        let cpus = VmOptions {
            cpus: Some(11),
            ..Default::default()
        };
        assert!(matches!(
            VmConfig::new_windows("w", &h, &cpus),
            Err(ConfigError::InvalidCpuCount { .. })
        ));
        let disk = VmOptions {
            disk_bytes: Some(32 * GIB),
            ..Default::default()
        };
        assert!(matches!(
            VmConfig::new_windows("w", &h, &disk),
            Err(ConfigError::DiskTooSmall { .. })
        ));
    }

    #[test]
    fn display_modes_in_json() {
        for mode in [
            DisplayMode::Window,
            DisplayMode::QemuWindow,
            DisplayMode::Headless,
        ] {
            let text = serde_json::to_string(&DisplayConfig {
                mode,
                ..Default::default()
            })
            .unwrap();
            assert_eq!(text, format!("{{\"mode\":\"{mode}\"}}"));
            let back: DisplayConfig = serde_json::from_str(&text).unwrap();
            assert_eq!(back.mode, mode);
        }
        // Older bundles say nothing: the app's window, on ramfb.
        let none: DisplayConfig = serde_json::from_str("{}").unwrap();
        assert_eq!(none.mode, DisplayMode::Window);
        assert_eq!(none.adapter, DisplayAdapter::Ramfb);
        let gpu: DisplayConfig =
            serde_json::from_str(r#"{"mode":"window","adapter":"virtio-gpu"}"#).unwrap();
        assert_eq!(gpu.adapter, DisplayAdapter::VirtioGpu);
        assert_eq!(gpu.adapter.as_str(), "virtio-gpu");
    }

    #[test]
    fn names() {
        for good in ["Windows 11", "work-vm", "a", "Win_11.2"] {
            assert!(validate_name(good).is_ok(), "{good}");
        }
        for bad in [
            "",
            ".hidden",
            "a/b",
            " lead",
            "trail ",
            "ünïcode",
            &"x".repeat(65),
        ] {
            assert!(validate_name(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn json_roundtrip_and_future_schema() {
        let h = host(4, 6, 16);
        let cfg = VmConfig::new_windows("Windows 11", &h, &VmOptions::default()).unwrap();
        let back = VmConfig::from_json(&cfg.to_json()).unwrap();
        assert_eq!(cfg, back);

        let future = cfg
            .to_json()
            .replace("\"schema_version\": 1", "\"schema_version\": 99");
        assert_eq!(
            VmConfig::from_json(&future),
            Err(ConfigError::UnsupportedSchema(99))
        );
    }

    #[test]
    fn power_profile() {
        let h = host(4, 4, 16);
        let mut cfg = VmConfig::new_windows("Win", &h, &VmOptions::default()).unwrap();
        // The default is not written, so older perpctl versions still read it.
        assert!(!cfg.to_json().contains("power"));
        cfg.power = PowerProfile::Battery;
        assert!(cfg.to_json().contains("\"power\": \"battery\""));
        assert_eq!(VmConfig::from_json(&cfg.to_json()).unwrap(), cfg);
        for p in PowerProfile::ALL {
            assert_eq!(PowerProfile::parse(p.as_str()), Some(p));
        }
        assert_eq!(PowerProfile::parse("max"), None);
    }

    #[test]
    fn mac_address_is_stable_and_local() {
        let h = host(4, 6, 16);
        let cfg = VmConfig::new_windows("w", &h, &VmOptions::default()).unwrap();
        assert_eq!(cfg.mac_address(), cfg.mac_address());
        assert!(cfg.mac_address().starts_with("52:54:00:"));
        assert_eq!(cfg.short_id().len(), 12);
    }

    #[test]
    fn shared_folders() {
        let h = host(4, 4, 16);
        let mut cfg = VmConfig::new_windows("Win", &h, &VmOptions::default()).unwrap();
        // Old configs without "sharing" still load, and empty sharing is not written.
        assert!(!cfg.to_json().contains("sharing"));
        cfg.sharing.folders.push(SharedFolder {
            name: "Home".into(),
            path: "/Users/ada".into(),
            read_only: false,
        });
        cfg.validate(&h).unwrap();
        let back = VmConfig::from_json(&cfg.to_json()).unwrap();
        assert_eq!(back, cfg);

        cfg.sharing.folders.push(SharedFolder {
            name: "home".into(),
            path: "/tmp".into(),
            read_only: true,
        });
        assert!(matches!(
            cfg.validate(&h),
            Err(ConfigError::DuplicateShare(_))
        ));
        cfg.sharing.folders[1].name = "Temp".into();
        cfg.sharing.folders[1].path = "tmp".into();
        assert!(matches!(
            cfg.validate(&h),
            Err(ConfigError::RelativeSharePath(_))
        ));

        for bad in [
            "",
            " Home",
            "Home ",
            "a/b",
            "homes",
            "IPC$",
            "Ünï",
            &"x".repeat(33),
        ] {
            assert!(validate_share_name(bad).is_err(), "{bad:?}");
        }
        for good in ["Home", "My Files", "work_2026", "Downloads-old"] {
            validate_share_name(good).unwrap();
        }
        use std::path::Path;
        assert_eq!(share_name_for(Path::new("/Users/ada")), "ada");
        assert_eq!(share_name_for(Path::new("/Users/ada/My Files")), "My Files");
        assert_eq!(share_name_for(Path::new("/x/~stuff!")), "stuff");
        assert_eq!(share_name_for(Path::new("/")), "Folder");
        assert_eq!(share_name_for(Path::new("/x/homes")), "Folder");
    }
}
