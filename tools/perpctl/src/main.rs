// Copyright 2026 The Perpendiculars Authors
// SPDX-License-Identifier: Apache-2.0

//! `perpctl`: create, start and control Perpendiculars VMs from a terminal.
//!
//! Until the Mac app exists this is the whole user interface, and afterwards
//! it stays as the scripting interface. It talks to each VM's engine process
//! through the Engine API, exactly like the app will.

use std::io::{BufRead, IsTerminal, Write};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::Duration;

mod diagnose;
mod doctor;
mod isos;

use anyhow::{Context, Result, anyhow, bail};
use clap::{Args, Parser, Subcommand};
use perp_engine_api::{EngineClient, Request, VmState};
use perp_unattend::answer::{self, Edition, LocalAccount, Locale, ProductKey, UnattendOptions};
use perp_unattend::iso::{self, WindowsIsoKind};
use perp_unattend::media::{self, SetupMediaContents};
use perp_unattend::timezone;
use perp_vm::config::{
    AgentControl, DiskInterface, DisplayAdapter, DisplayMode, Media, MediaKind, PortForward,
    PowerProfile, Protocol, ScreenSize, VmOptions,
};
use perp_vm::size::{MIB, format_size, parse_size};
use perp_vm::snapshot::format_utc;
use perp_vm::{HostInfo, Snapshot, VmBundle, VmConfig, paths};

#[derive(Parser)]
#[command(
    name = "perpctl",
    version,
    about = "Run Windows 11 on Apple silicon: the Perpendiculars command line"
)]
struct Cli {
    #[command(subcommand)]
    command: Cmd,
}

#[derive(Subcommand)]
enum Cmd {
    /// Check that this Mac has everything Perpendiculars needs, with fixes.
    Doctor {
        /// Machine-readable output (for the app).
        #[arg(long)]
        json: bool,
    },
    /// Show what this Mac supports and which tools Perpendiculars found.
    Info {
        /// Machine-readable output: this Mac's limits and VM defaults.
        #[arg(long)]
        json: bool,
    },
    /// List the Windows installers and driver discs on this Mac (in
    /// Downloads, on the Desktop and in the app's downloads folder).
    Isos {
        /// Files or folders to look in instead.
        paths: Vec<PathBuf>,
        /// Machine-readable output (for the app).
        #[arg(long)]
        json: bool,
    },
    /// Create a Windows 11 VM that installs itself on first start.
    Create(Box<CreateArgs>),
    /// Start a VM.
    Start { name: String },
    /// Shut a VM down cleanly (like the power button), or pull the plug with --force.
    Stop {
        name: String,
        #[arg(long)]
        force: bool,
        /// Seconds to wait for Windows to shut down.
        #[arg(long, default_value_t = 120)]
        timeout: u64,
    },
    /// Save a running VM to its bundle and stop it; `start` carries on
    /// where it left off. Needs a VM created with --fast-disk.
    Suspend { name: String },
    /// Freeze a running VM.
    Pause { name: String },
    /// Continue a paused VM.
    Resume { name: String },
    /// Restart Windows cleanly (needs the guest tools).
    Restart { name: String },
    /// Hard-reset a running VM.
    Reset { name: String },
    /// Show the state of one VM, or all of them.
    Status {
        name: Option<String>,
        /// Machine-readable output (for the app and scripts).
        #[arg(long)]
        json: bool,
    },
    /// List VMs (same as `status` with no name).
    List {
        /// Machine-readable output (for the app and scripts).
        #[arg(long)]
        json: bool,
    },
    /// Change a stopped VM's settings.
    Set(SetArgs),
    /// After Windows is installed: detach the installer discs and delete the setup disc.
    FinishSetup { name: String },
    /// Ask Windows for a screen size, e.g. 1920x1080 (VMs with a resizable
    /// display; the app does this when its window changes size).
    Resize {
        name: String,
        size: String,
        /// Windows' scaling in percent, e.g. 200 for a Retina window's
        /// pixels (default 100).
        #[arg(long)]
        scale: Option<u32>,
    },
    /// Install this version's guest tools in a running VM's Windows,
    /// through the guest tools already there (which then restart).
    UpdateTools {
        name: String,
        /// The folder with perp-service.exe and perp-agent.exe (default:
        /// the ones that came with perpctl).
        #[arg(long)]
        from: Option<PathBuf>,
    },
    /// List the apps in Windows' Start menu (for whoever is signed in).
    Apps {
        name: String,
        #[arg(long)]
        json: bool,
    },
    /// Open Mac files or folders in Windows, with the app Windows uses for
    /// them (they must be in a shared folder), or start a Windows app.
    Open {
        name: String,
        /// Files or folders on the Mac.
        #[arg(required_unless_present = "app", conflicts_with = "app")]
        paths: Vec<PathBuf>,
        /// A Windows app, by its name in `perpctl apps` (or its ID).
        #[arg(long)]
        app: Option<String>,
        #[arg(long)]
        json: bool,
    },
    /// Type text into the focused window in Windows, through the guest
    /// tools (someone must be signed in). TEXT "-" reads it from stdin.
    Type { name: String, text: String },
    /// Press keys together in Windows through the guest tools, by
    /// Windows' names: "ctrl+s", "win+r", "alt+f4", "enter".
    Keys { name: String, keys: String },
    /// List the windows on Windows' desktop, front to back.
    Windows {
        name: String,
        #[arg(long)]
        json: bool,
    },
    /// Bring a window to the front: its number from `perpctl windows`, or
    /// part of its title or program name.
    Focus { name: String, window: String },
    /// Save a picture of a running VM's screen (PNG).
    Screenshot {
        name: String,
        /// Where to save it (default: "<name> <time>.png" in this folder).
        #[arg(long, short)]
        output: Option<PathBuf>,
    },
    /// Save, list and restore snapshots of a stopped VM (instant on APFS).
    Snapshot {
        #[command(subcommand)]
        command: SnapshotCmd,
    },
    /// Copy a stopped VM. The copy gets a new identity; on APFS it takes no
    /// space until one of the two changes.
    Clone {
        name: String,
        /// Name of the copy.
        new_name: String,
    },
    /// Rename a stopped VM.
    Rename { name: String, new_name: String },
    /// Mac folders Windows sees as drives (needs Samba: brew install samba).
    Share {
        #[command(subcommand)]
        command: ShareCmd,
    },
    /// Give a running VM one of the Mac's USB devices, or take it back.
    Usb {
        #[command(subcommand)]
        command: UsbCmd,
    },
    /// Show the end of a VM's logs.
    Logs {
        name: String,
        #[arg(long, default_value_t = 30)]
        lines: usize,
    },
    /// Write one text file with what is needed to understand a problem with
    /// a VM: versions, setup checks, settings, file sizes and the end of each
    /// log. Never the disk or passwords; read it before sending it.
    Diagnose {
        name: String,
        /// Where to save it (default: a dated file on the Desktop).
        #[arg(long, short)]
        output: Option<PathBuf>,
        /// Print {"path": ...} instead of a message (for the app).
        #[arg(long)]
        json: bool,
    },
    /// What AI agents may do with a VM through perp-mcp (off until you
    /// allow it), and stopping one. Without options: what is allowed, and
    /// the agent using the VM now.
    Agent(AgentArgs),
    /// Delete a VM and its disk. This cannot be undone.
    Delete {
        name: String,
        /// Do not ask for confirmation.
        #[arg(long)]
        yes: bool,
    },
}

#[derive(Subcommand)]
enum ShareCmd {
    /// List a VM's shared folders and the drives Windows gave them.
    List {
        name: String,
        #[arg(long)]
        json: bool,
    },
    /// Share a Mac folder with Windows. Applies the next time the VM starts.
    Add {
        name: String,
        /// The Mac folder.
        path: PathBuf,
        /// Name Windows shows (default: the folder's name; "Home" for your home folder).
        #[arg(long = "as")]
        share: Option<String>,
        /// Windows can read but not change the files.
        #[arg(long)]
        read_only: bool,
    },
    /// Stop sharing a folder. Applies the next time the VM starts.
    Remove { name: String, share: String },
}

#[derive(Subcommand)]
enum UsbCmd {
    /// The Mac's USB devices, and which ones the VM has.
    List {
        name: String,
        #[arg(long)]
        json: bool,
    },
    /// Give the VM a device until it stops (or you detach it). macOS keeps
    /// devices it has a driver for, such as disks, keyboards and mice.
    Attach {
        name: String,
        /// The device, as VENDOR:PRODUCT in hex (from `perpctl usb list`).
        device: String,
        /// Which one, when several have these IDs (from `perpctl usb list`).
        #[arg(long, requires = "address")]
        bus: Option<u32>,
        #[arg(long, requires = "bus")]
        address: Option<u32>,
    },
    /// Give a device back to the Mac.
    Detach {
        name: String,
        /// VENDOR:PRODUCT, or the id `perpctl usb list` shows (usb1, ...).
        device: String,
    },
}

#[derive(Subcommand)]
enum SnapshotCmd {
    /// Save the VM's disk, UEFI variables and TPM as they are now.
    Take {
        name: String,
        /// What to call it (default: "Snapshot N").
        snapshot: Option<String>,
    },
    /// List a VM's snapshots.
    List {
        name: String,
        #[arg(long)]
        json: bool,
    },
    /// Go back to a snapshot. Everything since is lost.
    Restore {
        name: String,
        /// Snapshot name or id.
        snapshot: String,
        /// Do not ask for confirmation.
        #[arg(long)]
        yes: bool,
    },
    /// Rename a snapshot.
    Rename {
        name: String,
        snapshot: String,
        new_name: String,
    },
    /// Delete a snapshot.
    Delete {
        name: String,
        snapshot: String,
        /// Do not ask for confirmation.
        #[arg(long)]
        yes: bool,
    },
}

#[derive(Args)]
struct CreateArgs {
    /// Name of the VM (letters, digits, spaces, '-', '_', '.').
    name: String,
    /// Windows 11 ARM64 ISO from Microsoft.
    #[arg(long)]
    iso: PathBuf,
    /// virtio-win ISO; its ARM64 drivers are installed automatically.
    #[arg(long)]
    drivers: Option<PathBuf>,
    /// Guest tools for Windows on ARM: a folder with perp-service.exe and perp-agent.exe,
    /// or perp-service.exe itself. Installed at first logon.
    /// Default: $PERP_GUEST_TOOLS, or the tools beside perpctl.
    #[arg(long)]
    guest_tools: Option<PathBuf>,
    /// Number of virtual CPUs (default: chosen for this Mac).
    #[arg(long)]
    cpus: Option<u32>,
    /// Memory, e.g. 8G (default: a third of this Mac's memory, 4–16 GiB).
    #[arg(long)]
    memory: Option<String>,
    /// Disk size, e.g. 128G. The file only uses space as Windows writes.
    #[arg(long)]
    disk: Option<String>,
    /// Windows edition: home, pro, education, pro-workstations, ... (must match your key).
    #[arg(long, default_value = "pro")]
    edition: String,
    /// Windows account name (default: your Mac user name).
    #[arg(long)]
    user: Option<String>,
    /// Read the Windows account password from the first line of stdin.
    #[arg(long, conflicts_with = "no_password")]
    password_stdin: bool,
    /// Create the account without a password.
    #[arg(long)]
    no_password: bool,
    /// Your Windows product key. Leave it out to install with Microsoft's
    /// generic key for the edition (not activated) and enter yours later in
    /// Windows Settings.
    #[arg(long)]
    product_key: Option<String>,
    /// Windows language, e.g. en-GB (default: your Mac's).
    #[arg(long)]
    locale: Option<String>,
    /// Keyboard layout as a language tag (en-GB) or Windows id (0809:00000809). Default: the Mac's keyboard layout, else --locale.
    #[arg(long)]
    keyboard: Option<String>,
    /// Windows time zone id, e.g. "GMT Standard Time" (default: your Mac's, when known).
    #[arg(long)]
    time_zone: Option<String>,
    /// No window opens when it starts (automation, tests).
    #[arg(long, conflicts_with = "qemu_window")]
    headless: bool,
    /// Show the VM in QEMU's own window, for use without the app. By
    /// default the Perpendiculars app shows it.
    #[arg(long)]
    qemu_window: bool,
    /// Share your Mac home folder with Windows as a drive (needs Samba:
    /// brew install samba).
    #[arg(long)]
    share_home: bool,
    /// Give Windows a virtio disk instead of NVMe, so the VM can be
    /// suspended. Windows Setup needs the viostor driver from --drivers.
    #[arg(long, requires = "drivers")]
    fast_disk: bool,
    /// Don't answer Windows Setup's questions; install by hand.
    #[arg(long)]
    manual: bool,
    /// Accept an ISO that does not look like Windows 11 ARM64.
    #[arg(long)]
    skip_iso_check: bool,
}

#[derive(Args)]
struct AgentArgs {
    name: String,
    /// Allow agents these scopes, e.g. observe,operate: observe (status and
    /// screen), operate (keyboard, pointer, apps), lifecycle (start, shut
    /// down, suspend). Takes effect at an agent's next connection.
    #[arg(long, value_name = "SCOPES", conflicts_with_all = ["off", "stop", "allow_again", "log"])]
    allow: Option<String>,
    /// Allow agents nothing (the default), and end the session of any
    /// agent using the VM now.
    #[arg(long, conflicts_with_all = ["stop", "allow_again", "log"])]
    off: bool,
    /// Stop the agent using the VM now; agents are refused until
    /// --allow-again or the VM's next start.
    #[arg(long, conflicts_with_all = ["allow_again", "log"])]
    stop: bool,
    /// Let agents in again after --stop.
    #[arg(long, conflicts_with = "log")]
    allow_again: bool,
    /// Show the last N things agents did (the audit log).
    #[arg(long, value_name = "N", num_args = 0..=1, default_missing_value = "40")]
    log: Option<usize>,
}

#[derive(Args)]
struct SetArgs {
    name: String,
    #[arg(long)]
    cpus: Option<u32>,
    #[arg(long)]
    memory: Option<String>,
    /// Make the disk bigger, e.g. 256G. Windows' C: drive grows into the new
    /// space the next time the guest tools start. Disks can't shrink.
    #[arg(long)]
    disk: Option<String>,
    /// No window opens when it starts.
    #[arg(long, conflicts_with_all = ["window", "qemu_window"])]
    headless: bool,
    /// Show the VM in a Perpendiculars window (the default).
    #[arg(long, conflicts_with = "qemu_window")]
    window: bool,
    /// Show the VM in QEMU's own window, for use without the app.
    #[arg(long)]
    qemu_window: bool,
    /// Forward a Mac port to Windows: tcp:HOST:GUEST or udp:HOST:GUEST (repeatable).
    #[arg(long = "forward")]
    forwards: Vec<String>,
    /// Remove all port forwards (applied before --forward).
    #[arg(long)]
    clear_forwards: bool,
    /// Whether Windows may connect to services on this Mac that listen
    /// only on its localhost, through 10.0.2.2: on or off (the default).
    /// Shared folders and forwarded ports work either way.
    #[arg(long, value_name = "on|off", value_parser = on_off)]
    reach_mac: Option<bool>,
    /// Share a Mac folder with Windows (repeatable).
    #[arg(long = "share")]
    shares: Vec<PathBuf>,
    /// Share a Mac folder read-only (repeatable).
    #[arg(long = "share-read-only")]
    read_only_shares: Vec<PathBuf>,
    /// Stop sharing all folders (applied before --share).
    #[arg(long)]
    clear_shares: bool,
    /// Move Windows to the virtio disk, so the VM can be suspended. On its
    /// next start Windows installs the virtio disk driver; the disk
    /// switches when Windows next shuts down.
    #[arg(long, conflicts_with = "nvme")]
    fast_disk: bool,
    /// Boot from the NVMe disk again (if Windows does not start from the
    /// virtio disk).
    #[arg(long)]
    nvme: bool,
    /// Give Windows a display that follows the window's size (virtio-gpu,
    /// with the viogpudo driver Windows got from --drivers at setup).
    /// Windows' startup and recovery screens are not shown with it.
    #[arg(long, conflicts_with = "fixed_display")]
    resizable_display: bool,
    /// The fixed-size display again (ramfb), which shows everything from
    /// the firmware on.
    #[arg(long)]
    fixed_display: bool,
    /// The size the resizable display starts at, e.g. 2560x1600 (your
    /// Mac's screen for full screen). Windows starts at it even without the
    /// guest tools.
    #[arg(long, value_name = "WxH")]
    display_size: Option<String>,
    /// balanced (the default); battery: on battery power, Windows runs on
    /// the efficiency cores; performance: the Mac does not go to sleep by
    /// itself while the VM runs.
    #[arg(long, value_name = "PROFILE")]
    power: Option<String>,
}

fn main() {
    // Die quietly when the reader goes away (`perpctl list | head`), like
    // other command-line tools, instead of panicking on a broken pipe.
    // SAFETY: setting a signal to its default action, before any threads.
    unsafe {
        libc::signal(libc::SIGPIPE, libc::SIG_DFL);
    }
    let cli = Cli::parse();
    if let Err(e) = run(cli) {
        eprintln!("perpctl: {e:#}");
        std::process::exit(1);
    }
}

fn run(cli: Cli) -> Result<()> {
    match cli.command {
        Cmd::Doctor { json } => {
            let found = find_guest_tools(None).ok().flatten().is_some();
            let checks = doctor::run(found);
            if json {
                return print_json(&checks);
            }
            if !doctor::print(&checks) {
                std::process::exit(1);
            }
            Ok(())
        }
        Cmd::Isos { paths, json } => {
            let places = if paths.is_empty() {
                isos::default_places()
            } else {
                paths
            };
            let found = isos::find(&places);
            if json {
                return print_json(&found);
            }
            isos::print(&found);
            Ok(())
        }
        Cmd::Info { json: false } => info(),
        Cmd::Info { json: true } => info_json(),
        Cmd::Create(args) => create(*args),
        Cmd::Start { name } => start(&name),
        Cmd::Suspend { name } => suspend(&name),
        Cmd::Stop {
            name,
            force,
            timeout,
        } => stop(&name, force, timeout),
        Cmd::Pause { name } => simple(&name, Request::Pause, "paused"),
        Cmd::Resume { name } => simple(&name, Request::Resume, "resumed"),
        Cmd::Restart { name } => simple(&name, Request::Shutdown { reboot: true }, "is restarting"),
        Cmd::Reset { name } => simple(&name, Request::Reset, "reset"),
        Cmd::Status {
            name: Some(name),
            json: true,
        } => print_json(&summary(&find(&name)?)),
        Cmd::Status {
            name: Some(name),
            json: false,
        } => status_one(&name),
        Cmd::Status { name: None, json } | Cmd::List { json } => {
            if json {
                list_json()
            } else {
                list()
            }
        }
        Cmd::Set(args) => set(args),
        Cmd::FinishSetup { name } => finish_setup(&name),
        Cmd::Screenshot { name, output } => screenshot(&name, output),
        Cmd::UpdateTools { name, from } => update_tools(&name, from.as_deref()),
        Cmd::Apps { name, json } => apps(&name, json),
        Cmd::Type { name, text } => type_text(&name, &text),
        Cmd::Keys { name, keys } => press_keys(&name, &keys),
        Cmd::Windows { name, json } => windows(&name, json),
        Cmd::Focus { name, window } => focus(&name, &window),
        Cmd::Open {
            name,
            paths,
            app,
            json,
        } => open(&name, paths, app.as_deref(), json),
        Cmd::Resize { name, size, scale } => resize(&name, &size, scale),
        Cmd::Snapshot { command } => snapshot(command),
        Cmd::Clone { name, new_name } => clone_vm(&name, &new_name),
        Cmd::Rename { name, new_name } => rename(&name, &new_name),
        Cmd::Share { command } => share(command),
        Cmd::Usb { command } => usb(command),
        Cmd::Logs { name, lines } => logs(&name, lines),
        Cmd::Diagnose { name, output, json } => diagnose_vm(&name, output, json),
        Cmd::Delete { name, yes } => delete(&name, yes),
        Cmd::Agent(a) => agent(a),
    }
}

fn find(name: &str) -> Result<VmBundle> {
    perp_client::find(name)
}

// ---------------------------------------------------------------- info

fn info() -> Result<()> {
    print!("{}", info_text()?);
    Ok(())
}

/// What `info` shows: this Mac, new-VM defaults, the tools found, where
/// things live.
fn info_text() -> Result<String> {
    use std::fmt::Write as _;
    let mut out = String::new();
    let host = HostInfo::detect();
    let platform = perp_qemu::Platform::detect();
    writeln!(out, "Mac")?;
    writeln!(out, "  chip           {}", host.chip)?;
    writeln!(
        out,
        "  cores          {} ({} performance, {} efficiency)",
        host.total_cores, host.performance_cores, host.efficiency_cores
    )?;
    writeln!(out, "  memory         {}", format_size(host.memory_bytes))?;
    writeln!(out, "  accelerator    {}", platform.accelerator)?;
    writeln!(out, "New VM defaults")?;
    writeln!(
        out,
        "  cpus           {}",
        perp_vm::config::default_cpus(&host)
    )?;
    writeln!(
        out,
        "  memory         {}",
        format_size(perp_vm::config::default_memory_mib(&host) * MIB)
    )?;
    writeln!(
        out,
        "  disk           {} (sparse)",
        format_size(perp_vm::config::DEFAULT_DISK_BYTES)
    )?;
    writeln!(out, "Tools")?;
    match perp_qemu::QemuTools::discover() {
        Ok(t) => {
            writeln!(out, "  qemu           {}", t.qemu.display())?;
            writeln!(
                out,
                "  swtpm          {}",
                t.swtpm
                    .as_ref()
                    .map(|p| p.display().to_string())
                    .unwrap_or_else(|| "NOT FOUND (brew install swtpm)".into())
            )?;
            writeln!(out, "  firmware       {}", t.firmware.code.display())?;
            writeln!(
                out,
                "  secure boot    {}",
                if t.firmware.secure_boot_keys {
                    "Microsoft keys enrolled"
                } else {
                    "available, no keys enrolled (off)"
                }
            )?;
        }
        Err(e) => writeln!(out, "  {e}")?,
    }
    writeln!(
        out,
        "  samba          {}",
        perp_qemu::smb::SmbTools::discover()
            .map(|t| t.smbd.display().to_string())
            .unwrap_or_else(|| "not found (brew install samba, for shared folders)".into())
    )?;
    writeln!(out, "Locations")?;
    writeln!(out, "  VMs            {}", paths::library_dir().display())?;
    writeln!(out, "  runtime        {}", paths::runtime_dir()?.display())?;
    Ok(out)
}

#[derive(serde::Serialize)]
struct HostSummary {
    chip: String,
    total_cores: u32,
    performance_cores: u32,
    memory_bytes: u64,
    accelerator: String,
    /// Limits for a VM's settings on this Mac.
    max_cpus: u32,
    min_memory_mib: u64,
    max_memory_mib: u64,
    min_disk_bytes: u64,
    /// Defaults for a new VM.
    default_cpus: u32,
    default_memory_mib: u64,
    default_disk_bytes: u64,
    /// Samba is installed, so folders can be shared.
    samba: bool,
}

fn info_json() -> Result<()> {
    use perp_vm::config as c;
    let host = HostInfo::detect();
    print_json(&HostSummary {
        chip: host.chip.clone(),
        total_cores: host.total_cores,
        performance_cores: host.performance_cores,
        memory_bytes: host.memory_bytes,
        accelerator: perp_qemu::Platform::detect().accelerator.to_string(),
        max_cpus: host.total_cores.max(1),
        min_memory_mib: c::WINDOWS_MIN_MEMORY_MIB,
        max_memory_mib: c::max_memory_mib(&host),
        min_disk_bytes: c::WINDOWS_MIN_DISK_BYTES,
        default_cpus: c::default_cpus(&host),
        default_memory_mib: c::default_memory_mib(&host),
        default_disk_bytes: c::DEFAULT_DISK_BYTES,
        samba: perp_qemu::smb::SmbTools::discover().is_some(),
    })
}

// ---------------------------------------------------------------- create

fn create(a: CreateArgs) -> Result<()> {
    let host = HostInfo::detect();
    perp_vm::config::validate_name(&a.name)?;
    let library = paths::library_dir();
    if VmBundle::find(&library, &a.name).is_ok() {
        bail!("a VM named \"{}\" already exists", a.name);
    }

    let iso_path =
        std::fs::canonicalize(&a.iso).with_context(|| format!("reading {}", a.iso.display()))?;
    let mut iso_languages = Vec::new();
    if !a.skip_iso_check {
        let files = iso::list_files(&iso_path)
            .with_context(|| format!("reading {}", iso_path.display()))?;
        iso_languages = installer_languages(&iso_path, &files);
        match iso::classify_windows_iso(&files) {
            WindowsIsoKind::Arm64 => {}
            WindowsIsoKind::X64 => bail!(
                "{} is the x64 (Intel/AMD) edition of Windows, which cannot run on Apple silicon. \
                 Download the Arm64 ISO from Microsoft's \"Download Windows 11 for Arm-based PCs\" page.",
                iso_path.display()
            ),
            WindowsIsoKind::Unknown => bail!(
                "{} does not look like a Windows 11 ARM64 installer (no efi/boot/bootaa64.efi and sources/install.wim). \
                 Use --skip-iso-check to try anyway.",
                iso_path.display()
            ),
        }
    }
    let drivers_path = a
        .drivers
        .as_ref()
        .map(|d| std::fs::canonicalize(d).with_context(|| format!("reading {}", d.display())))
        .transpose()?;

    let guest_tools = find_guest_tools(a.guest_tools.as_deref())?;

    let options = VmOptions {
        cpus: a.cpus,
        memory_mib: a.memory.as_deref().map(parse_mib).transpose()?,
        disk_bytes: a
            .disk
            .as_deref()
            .map(|d| parse_size(d).ok_or_else(|| anyhow!("can't read size \"{d}\"")))
            .transpose()?,
        display: Some(if a.headless {
            DisplayMode::Headless
        } else if a.qemu_window {
            DisplayMode::QemuWindow
        } else {
            DisplayMode::Window
        }),
    };
    let mut config = VmConfig::new_windows(&a.name, &host, &options)?;
    if a.fast_disk {
        config.disk.interface = DiskInterface::VirtioBlk;
    }

    let unattend = if a.manual {
        None
    } else {
        let edition = Edition::from_slug(&a.edition).ok_or_else(|| {
            let all: Vec<_> = Edition::ALL.iter().map(|e| e.slug()).collect();
            anyhow!(
                "unknown edition \"{}\"; choose one of: {}",
                a.edition,
                all.join(", ")
            )
        })?;
        let user = match a.user.clone() {
            Some(u) => u,
            None => default_user_name(),
        };
        answer::validate_account_name(&user)?;
        let product_key = a
            .product_key
            .as_deref()
            .map(ProductKey::parse)
            .transpose()?;
        let locale_tag = a.locale.clone().unwrap_or_else(default_locale);
        let mut locale = Locale::uniform(&locale_tag);
        if let Some(lang) = answer::display_language(&locale_tag, &iso_languages) {
            locale.ui_language = lang;
        }
        if let Some(k) = &a.keyboard {
            locale.input_locale = k.clone();
        } else if !perp_unattend::keyboard::uses_input_method(&locale_tag)
            && let Some(k) = mac_keyboard_layout()
                .as_deref()
                .and_then(perp_unattend::keyboard::windows_input_locale)
        {
            locale.input_locale = k.to_string();
        }
        let time_zone = a.time_zone.clone().or_else(|| {
            timezone::host_iana_time_zone()
                .and_then(|z| timezone::windows_time_zone(&z))
                .map(str::to_string)
        });
        let password = read_password(&a)?;
        Some(UnattendOptions {
            edition,
            product_key,
            account: LocalAccount {
                name: user,
                password,
            },
            computer_name: answer::computer_name_from(&a.name),
            locale,
            time_zone,
        })
    };
    let answer_xml = unattend.as_ref().map(|u| u.to_xml()).transpose()?;

    config.media.push(Media {
        kind: MediaKind::Installer,
        path: iso_path.to_string_lossy().into(),
    });
    config.media.push(Media {
        kind: MediaKind::Setup,
        path: "setup.iso".into(),
    });
    if let Some(d) = &drivers_path {
        config.media.push(Media {
            kind: MediaKind::Drivers,
            path: d.to_string_lossy().into(),
        });
    }

    if a.share_home {
        let home = std::env::var_os("HOME").ok_or_else(|| anyhow!("$HOME is not set"))?;
        add_share(&mut config, Path::new(&home), None, false)?;
    }
    config.validate(&host)?;

    let bundle = VmBundle::create(&library, config)?;
    let made = (|| -> Result<perp_unattend::drivers::DriverReport> {
        let staging = bundle.root().join(".setup-staging");
        let _ = std::fs::remove_dir_all(&staging);
        let report = media::stage(
            &staging,
            &SetupMediaContents {
                answer_xml: answer_xml.as_deref(),
                virtio_win_iso: drivers_path.as_deref(),
                guest_tools_exe: guest_tools.as_ref().map(|t| t.service.as_path()),
                guest_agent_exe: guest_tools.as_ref().and_then(|t| t.agent.as_deref()),
            },
        )?;
        media::build_iso(&staging, &bundle.setup_iso_path())?;
        std::fs::remove_dir_all(&staging)?;
        Ok(report)
    })();
    let report = match made {
        Ok(r) => r,
        Err(e) => {
            let _ = std::fs::remove_dir_all(bundle.root());
            return Err(e.context("building the setup disc"));
        }
    };
    if a.fast_disk && !report.found.iter().any(|d| d == "viostor") {
        let _ = std::fs::remove_dir_all(bundle.root());
        bail!(
            "--fast-disk needs the viostor driver, and the --drivers ISO has no ARM64 Windows 11 build of it; Windows Setup would not find the disk"
        );
    }

    let cfg = bundle.config();
    println!("Created \"{}\"", cfg.name);
    println!(
        "  {} vCPUs, {} memory, {} disk",
        cfg.cpu.count,
        format_size(cfg.memory_mib * MIB),
        format_size(cfg.disk.size_bytes)
    );
    println!("  bundle: {}", bundle.root().display());
    if a.fast_disk {
        println!("  disk: virtio (it can be suspended: perpctl suspend)");
    }
    match &unattend {
        Some(u) => {
            println!(
                "  setup: unattended, {} for account \"{}\"",
                u.edition.image_name(),
                u.account.name
            );
            println!(
                "  language: Windows in {}, formats {}, keyboard {}",
                u.locale.ui_language, u.locale.user_locale, u.locale.input_locale
            );
            if u.product_key.is_none() {
                println!(
                    "  no product key: Windows installs with Microsoft's generic key for {} and is not activated; enter yours later in Windows Settings > System > Activation",
                    u.edition.image_name()
                );
            }
            if u.time_zone.is_none() {
                println!("  time zone: not recognised, Windows will ask or use its default");
            }
        }
        None => println!("  setup: manual (answer Windows Setup yourself)"),
    }
    match &guest_tools {
        Some(t) => println!(
            "  guest tools: {}{}",
            t.service.display(),
            if t.agent.is_some() {
                " (with perp-agent: clipboard sharing)"
            } else {
                " (no perp-agent.exe beside it: no clipboard sharing)"
            }
        ),
        None => println!(
            "  guest tools: not included (clean shutdown and clock sync need them; see guest/windows/service/README.md)"
        ),
    }
    if drivers_path.is_some() {
        println!(
            "  drivers: {}",
            if report.found.is_empty() {
                "none found".into()
            } else {
                report.found.join(", ")
            }
        );
        if !report.missing.is_empty() {
            println!(
                "  no ARM64 Windows 11 build of: {}",
                report.missing.join(", ")
            );
        }
    } else {
        println!(
            "  drivers: none (no --drivers ISO): Windows will have no network until you add NetKVM"
        );
    }
    println!("Next: perpctl start \"{}\"", cfg.name);
    Ok(())
}

fn parse_mib(text: &str) -> Result<u64> {
    let bytes = parse_size(text).ok_or_else(|| anyhow!("can't read size \"{text}\""))?;
    // A bare number means GiB for memory ("8" = 8 GiB), matching how people say it.
    let bytes = if text.trim().chars().all(|c| c.is_ascii_digit()) {
        bytes * 1024 * MIB
    } else {
        bytes
    };
    Ok(bytes / MIB)
}

fn read_password(a: &CreateArgs) -> Result<String> {
    if a.no_password {
        return Ok(String::new());
    }
    if a.password_stdin {
        let mut line = String::new();
        std::io::stdin().lock().read_line(&mut line)?;
        return Ok(line.trim_end_matches(['\r', '\n']).to_string());
    }
    if !std::io::stdin().is_terminal() {
        bail!("no terminal to ask for the Windows password: use --password-stdin or --no-password");
    }
    loop {
        let p1 = rpassword::prompt_password("Password for the Windows account: ")?;
        let p2 = rpassword::prompt_password("Same password again: ")?;
        if p1 == p2 {
            return Ok(p1);
        }
        eprintln!("The passwords don't match; try again.");
    }
}

fn default_user_name() -> String {
    let user = std::env::var("USER").unwrap_or_default();
    if answer::validate_account_name(&user).is_ok() {
        user
    } else {
        "WindowsUser".into()
    }
}

/// The display languages on a Windows installer (empty if it doesn't say).
fn installer_languages(iso_path: &Path, files: &[String]) -> Vec<String> {
    let Some(lang_ini) = files
        .iter()
        .find(|f| f.eq_ignore_ascii_case("/sources/lang.ini"))
    else {
        return Vec::new();
    };
    match iso::read_file(iso_path, lang_ini) {
        Ok(bytes) => iso::ui_languages(&String::from_utf8_lossy(&bytes)),
        Err(e) => {
            eprintln!("note: could not read the installer's languages ({e})");
            Vec::new()
        }
    }
}

/// The Mac's keyboard layout, as its input source id
/// ("com.apple.keylayout.British"). `$PERP_MAC_KEYBOARD` stands in for it
/// (tests, and other systems).
fn mac_keyboard_layout() -> Option<String> {
    if let Some(id) = std::env::var_os("PERP_MAC_KEYBOARD") {
        return Some(id.to_string_lossy().into_owned());
    }
    if !cfg!(target_os = "macos") {
        return None;
    }
    Command::new("defaults")
        .args([
            "read",
            "com.apple.HIToolbox",
            "AppleCurrentKeyboardLayoutInputSourceID",
        ])
        .output()
        .ok()
        .filter(|o| o.status.success())
        .map(|o| String::from_utf8_lossy(&o.stdout).trim().to_string())
        .filter(|s| !s.is_empty())
}

/// The Mac's language as a tag like "en-GB".
fn default_locale() -> String {
    let raw = if cfg!(target_os = "macos") {
        Command::new("defaults")
            .args(["read", "-g", "AppleLocale"])
            .output()
            .ok()
            .filter(|o| o.status.success())
            .map(|o| String::from_utf8_lossy(&o.stdout).trim().to_string())
    } else {
        std::env::var("LANG").ok()
    };
    raw.map(|s| s.split(['@', '.']).next().unwrap_or("").replace('_', "-"))
        .filter(|t| {
            let parts: Vec<&str> = t.split('-').collect();
            parts.len() == 2 && parts[0].len() == 2 && parts[1].len() == 2
        })
        .unwrap_or_else(|| "en-US".into())
}

// ---------------------------------------------------------------- start / stop

fn start(name: &str) -> Result<()> {
    let bundle = find(name)?;
    if bundle.is_suspended() && !bundle.is_running() {
        println!("Resuming \"{name}\" where it left off…");
    }
    let st = match perp_client::start(&bundle)? {
        perp_client::Started::AlreadyRunning => {
            println!("\"{name}\" is already running");
            return Ok(());
        }
        perp_client::Started::Started(st) => st,
    };
    println!("\"{name}\" is {} ({})", st.state, st.accelerator);
    if bundle.config().display.mode == DisplayMode::Window {
        println!(
            "Its screen is in the Perpendiculars app. Without the app: perpctl set \"{name}\" --qemu-window"
        );
    }
    if st.watching_installer_prompt {
        println!("First boot: Windows Setup starts by itself and needs no input.");
        println!(
            "With the guest tools, the setup discs are removed by themselves the first time you stop it after Windows is installed."
        );
        println!(
            "Without them, when Windows is installed: perpctl stop \"{name}\" && perpctl finish-setup \"{name}\""
        );
    }
    Ok(())
}

fn connect(bundle: &VmBundle) -> Result<EngineClient> {
    perp_client::connect(bundle)
}

fn simple(name: &str, request: Request, done: &str) -> Result<()> {
    let bundle = find(name)?;
    connect(&bundle)?.call(&request)?;
    println!("\"{name}\" {done}");
    Ok(())
}

/// `1920x1080` → (1920, 1080).
fn parse_screen_size(size: &str) -> Result<(u32, u32)> {
    size.split_once(['x', 'X', '×'])
        .and_then(|(w, h)| Some((w.trim().parse().ok()?, h.trim().parse().ok()?)))
        .ok_or_else(|| anyhow!("give the size as WIDTHxHEIGHT, e.g. 1920x1080 (got \"{size}\")"))
}

fn resize(name: &str, size: &str, scale: Option<u32>) -> Result<()> {
    let (width, height) = parse_screen_size(size)?;
    let bundle = find(name)?;
    let mut client = connect(&bundle)?;
    let reply = client.call(&Request::SetDisplaySize {
        width,
        height,
        scale_percent: scale,
    })?;
    let size: perp_engine_api::DisplaySize = serde_json::from_value(reply)?;
    println!(
        "Asked Windows for {}×{} at {}%; it changes once its display driver and the guest tools have it.",
        size.width, size.height, size.scale_percent
    );
    Ok(())
}

/// The folder holding both guest tools files, found as `create` finds them.
fn guest_tools_folder(named: Option<&Path>) -> Result<Option<PathBuf>> {
    let Some(tools) = find_guest_tools(named)? else {
        return Ok(None);
    };
    if tools.agent.is_none() {
        if named.is_some() {
            bail!(
                "{} is not beside {}",
                media::GUEST_AGENT_FILE,
                tools.service.display()
            );
        }
        return Ok(None);
    }
    Ok(tools.service.parent().map(Path::to_path_buf))
}

/// [`perp_proto::tools_digest`] of the guest tools in `dir`.
fn local_tools_digest(dir: &Path) -> String {
    perp_proto::tools_digest(|name| std::fs::read(dir.join(name)).ok())
}

/// The guest tools that came with perpctl differ from those in Windows,
/// and those can install them. Worked out once per run.
fn guest_tools_update_available(guest: &perp_engine_api::GuestStatus) -> bool {
    static LOCAL: std::sync::OnceLock<Option<String>> = std::sync::OnceLock::new();
    let Some(theirs) = &guest.tools_digest else {
        return false;
    };
    if !guest.connected
        || !guest
            .features
            .iter()
            .any(|f| f == perp_proto::feature::TOOLS_UPDATE)
    {
        return false;
    }
    let ours = LOCAL.get_or_init(|| {
        guest_tools_folder(None)
            .ok()
            .flatten()
            .map(|dir| local_tools_digest(&dir))
    });
    ours.as_ref().is_some_and(|ours| ours != theirs)
}

fn update_tools(name: &str, from: Option<&Path>) -> Result<()> {
    let Some(dir) = guest_tools_folder(from)? else {
        bail!(
            "no guest tools found beside perpctl; name the folder with --from \
             (build them with cargo build --release -p perp-service --target aarch64-pc-windows-msvc)"
        );
    };
    let bundle = find(name)?;
    let mut client = connect(&bundle)?;
    let status: perp_engine_api::Status = serde_json::from_value(client.call(&Request::Status)?)?;
    let Some(guest) = status.guest.filter(|g| g.connected) else {
        bail!("the guest tools are not running in \"{name}\"; wait for Windows to start");
    };
    let ours = local_tools_digest(&dir);
    if guest.tools_digest.as_deref() == Some(ours.as_str()) {
        println!("\"{name}\" already has these guest tools.");
        return Ok(());
    }
    println!("Sending the guest tools from {} to Windows…", dir.display());
    let reply = client.call(&Request::UpdateGuestTools {
        dir: dir.to_string_lossy().into(),
    })?;
    let _: perp_engine_api::GuestToolsUpdated = serde_json::from_value(reply)?;
    println!("Installed. The guest tools restart and reconnect in a few seconds.");
    Ok(())
}

fn list_apps(client: &mut EngineClient) -> Result<Vec<perp_engine_api::WindowsApp>> {
    let reply = client.call(&Request::ListApps)?;
    let list: perp_engine_api::WindowsApps = serde_json::from_value(reply)?;
    Ok(list.apps)
}

fn type_text(name: &str, text: &str) -> Result<()> {
    let text = if text == "-" {
        let mut s = String::new();
        std::io::Read::read_to_string(&mut std::io::stdin(), &mut s)?;
        s
    } else {
        text.to_string()
    };
    if text.is_empty() {
        bail!("nothing to type");
    }
    let bundle = find(name)?;
    connect(&bundle)?.call(&Request::TypeText { text })?;
    Ok(())
}

fn press_keys(name: &str, keys: &str) -> Result<()> {
    let keys: Vec<String> = keys
        .split('+')
        .map(|k| k.trim().to_ascii_lowercase())
        .collect();
    if let Some(bad) = keys.iter().find(|k| !perp_proto::is_key_name(k)) {
        bail!(
            "\"{bad}\" is not a key name: use letters, digits, f1-f24 or {}",
            perp_proto::KEY_NAMES.join(", ")
        );
    }
    let bundle = find(name)?;
    connect(&bundle)?.call(&Request::PressKeys { keys })?;
    Ok(())
}

fn list_windows(client: &mut EngineClient) -> Result<Vec<perp_engine_api::WindowsWindow>> {
    let reply = client.call(&Request::ListWindows)?;
    let list: perp_engine_api::WindowsWindows = serde_json::from_value(reply)?;
    Ok(list.windows)
}

fn windows(name: &str, json: bool) -> Result<()> {
    let bundle = find(name)?;
    let windows = list_windows(&mut connect(&bundle)?)?;
    if json {
        return print_json(&perp_engine_api::WindowsWindows { windows });
    }
    if windows.is_empty() {
        println!("No windows are open in Windows.");
    }
    for w in &windows {
        let state = if w.focused {
            "  (in front)"
        } else if w.minimized {
            "  (minimized)"
        } else {
            ""
        };
        println!(
            "{:>10}  {}  [{}]  {}×{} at {},{}{state}",
            w.handle, w.title, w.process, w.width, w.height, w.x, w.y
        );
    }
    Ok(())
}

fn focus(name: &str, wanted: &str) -> Result<()> {
    let bundle = find(name)?;
    let mut client = connect(&bundle)?;
    let windows = list_windows(&mut client)?;
    let window = perp_client::pick_window(&windows, wanted)
        .map_err(|e| anyhow!("{e} (perpctl windows lists them)"))?;
    client.call(&Request::FocusWindow {
        handle: window.handle,
    })?;
    println!("\"{}\" is in front.", window.title);
    Ok(())
}

fn apps(name: &str, json: bool) -> Result<()> {
    let bundle = find(name)?;
    let apps = list_apps(&mut connect(&bundle)?)?;
    if json {
        return print_json(&perp_engine_api::WindowsApps { apps });
    }
    if apps.is_empty() {
        println!("Windows' Start menu lists no apps.");
    }
    for app in &apps {
        println!("{}", app.name);
    }
    Ok(())
}

/// The app `wanted` names: its ID, its name, or the one name starting
/// with it (case ignored).
fn pick_app<'a>(
    apps: &'a [perp_engine_api::WindowsApp],
    wanted: &str,
) -> Result<&'a perp_engine_api::WindowsApp> {
    perp_client::pick_app(apps, wanted).map_err(|e| anyhow!("{e} (perpctl apps lists them)"))
}

fn open(name: &str, paths: Vec<PathBuf>, app: Option<&str>, json: bool) -> Result<()> {
    let bundle = find(name)?;
    let mut client = connect(&bundle)?;
    let request = match app {
        Some(wanted) => {
            let apps = list_apps(&mut client)?;
            let app = pick_app(&apps, wanted)?;
            if !json {
                println!("Opening {} in \"{name}\"…", app.name);
            }
            Request::Open {
                app: Some(app.id.clone()),
                paths: Vec::new(),
            }
        }
        None => {
            // The engine wants full paths.
            let here = std::env::current_dir()?;
            Request::Open {
                app: None,
                paths: paths
                    .iter()
                    .map(|p| here.join(p).to_string_lossy().into_owned())
                    .collect(),
            }
        }
    };
    let opened: perp_engine_api::Opened = serde_json::from_value(client.call(&request)?)?;
    if json {
        return print_json(&opened);
    }
    for path in &opened.windows_paths {
        println!("Opened {path}");
    }
    Ok(())
}

fn screenshot(name: &str, output: Option<PathBuf>) -> Result<()> {
    let bundle = find(name)?;
    let mut client = connect(&bundle)?;
    let path = match output {
        Some(p) => p,
        None => {
            let secs = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)?
                .as_secs();
            PathBuf::from(format!("{name} {secs}.png"))
        }
    };
    // The engine writes the file, so it needs the full path.
    let path = std::env::current_dir()?.join(path);
    let reply = client.call(&Request::Screenshot {
        path: path.to_string_lossy().into(),
    })?;
    let shot: perp_engine_api::Screenshot = serde_json::from_value(reply)?;
    let path = if shot.format != "png" && path.extension().is_some_and(|e| e == "png") {
        let renamed = path.with_extension(&shot.format);
        std::fs::rename(&path, &renamed)?;
        renamed
    } else {
        path
    };
    println!("Saved {}", path.display());
    Ok(())
}

fn suspend(name: &str) -> Result<()> {
    let bundle = find(name)?;
    if bundle.is_running() {
        println!("Saving \"{name}\"…");
    }
    match perp_client::suspend(&bundle)? {
        perp_client::Suspended::AlreadySuspended => println!("\"{name}\" is already suspended"),
        perp_client::Suspended::Suspended => println!(
            "\"{name}\" is suspended; perpctl start \"{name}\" carries on where it left off"
        ),
    }
    Ok(())
}

fn stop(name: &str, force: bool, timeout: u64) -> Result<()> {
    let bundle = find(name)?;
    if !bundle.is_running() && bundle.is_suspended() {
        if !force {
            bail!(
                "\"{name}\" is suspended. Start it and shut Windows down, or discard what was open in Windows with --force"
            );
        }
        std::fs::remove_file(bundle.saved_state_path()).context("deleting the saved state")?;
        println!("Discarded the saved state of \"{name}\"; it starts afresh next time");
        return Ok(());
    }
    if bundle.is_running() && !force {
        println!("Asking Windows to shut down…");
    }
    match perp_client::stop(&bundle, force, Duration::from_secs(timeout))? {
        perp_client::Stopped::NotRunning => println!("\"{name}\" is not running"),
        perp_client::Stopped::Stopped => println!("\"{name}\" stopped"),
    }
    Ok(())
}

// ---------------------------------------------------------------- agents

fn agent(a: AgentArgs) -> Result<()> {
    let name = &a.name;
    let mut bundle = find(name)?;
    if let Some(n) = a.log {
        let path = bundle.logs_dir().join("agent.log");
        if !path.exists() {
            println!("No agent has used \"{name}\"");
            return Ok(());
        }
        print!("{}", perp_qemu::vm::tail(&path, n));
        return Ok(());
    }
    if let Some(scopes) = &a.allow {
        let allowed = AgentControl::parse(scopes).map_err(|e| anyhow!(e))?;
        bundle.config_mut().agent_control = allowed;
        bundle.save()?;
        println!(
            "AI agents may now: {} (at their next connection)",
            bundle.config().agent_control.describe()
        );
        return Ok(());
    }
    if a.off {
        bundle.config_mut().agent_control = AgentControl::default();
        bundle.save()?;
        if bundle.is_running() {
            // End any session now; the config refuses the next one.
            let mut client = connect(&bundle)?;
            client.call(&Request::AgentStop)?;
            client.call(&Request::AgentAllow)?;
        }
        println!("AI agents may not use \"{name}\"");
        return Ok(());
    }
    if a.stop || a.allow_again {
        let mut client = connect(&bundle)?;
        if a.stop {
            client.call(&Request::AgentStop)?;
            println!(
                "Stopped: agents may not use \"{name}\" until perpctl agent \"{name}\" --allow-again"
            );
        } else {
            client.call(&Request::AgentAllow)?;
            println!("Agents may use \"{name}\" again");
        }
        return Ok(());
    }
    let allowed = &bundle.config().agent_control;
    println!("AI agents may: {}", allowed.describe());
    if bundle.is_running()
        && let Ok(st) = connect(&bundle).and_then(|mut c| Ok(c.status()?))
    {
        match st.agent {
            Some(s) => println!(
                "In use by {} for {} (may: {})",
                s.client,
                format_duration(s.secs),
                s.scopes.join(", ")
            ),
            None if st.agents_stopped => {
                println!("Stopped by you until perpctl agent \"{name}\" --allow-again")
            }
            None => println!("No agent is using it now"),
        }
    }
    if allowed.is_off() {
        println!("To allow: perpctl agent \"{name}\" --allow observe,operate");
    }
    Ok(())
}

fn format_duration(secs: u64) -> String {
    match secs {
        0..60 => format!("{secs} s"),
        60..3600 => format!("{} min", secs / 60),
        _ => format!("{} h {} min", secs / 3600, secs % 3600 / 60),
    }
}

// ---------------------------------------------------------------- status

fn state_of(bundle: &VmBundle) -> (String, Option<perp_engine_api::Status>) {
    if !bundle.is_running() {
        let state = if bundle.is_suspended() {
            "suspended"
        } else {
            "stopped"
        };
        return (state.into(), None);
    }
    match connect(bundle).and_then(|mut c| Ok(c.status()?)) {
        Ok(st) => (st.state.to_string(), Some(st)),
        Err(_) => ("starting".into(), None),
    }
}

fn status_one(name: &str) -> Result<()> {
    let bundle = find(name)?;
    let cfg = bundle.config();
    let (state, st) = state_of(&bundle);
    println!("{}: {state}", cfg.name);
    if let Some(st) = &st {
        if let Some(notice) = &st.notice {
            println!("  {notice}");
        }
        if let Some(i) = &st.install {
            println!(
                "  setup         {} ({} min so far, {} of about 3 restarts; about 25–30 min in all)",
                i.phase.describe(),
                i.elapsed_secs / 60,
                i.restarts
            );
            if let Some(stuck) = i.stuck {
                println!("  stuck?        {}", stuck.describe());
                println!(
                    "                see the screen: perpctl screenshot {:?}; logs: perpctl diagnose {:?}",
                    cfg.name, cfg.name
                );
            }
        }
        println!("  uptime        {} s", st.uptime_secs);
        println!("  accelerator   {}", st.accelerator);
        if let Some(r) = st.memory_returned {
            println!(
                "  memory        {} given back to the Mac (it was short of memory)",
                perp_vm::size::format_size(r)
            );
        }
        if let Some(d) = &st.display {
            println!(
                "  screen        {}×{}{} ({})",
                d.width,
                d.height,
                if d.connected { "" } else { ", reconnecting" },
                d.framebuffer
            );
        }
        println!(
            "  pids          engine {}, qemu {}",
            st.engine_pid, st.hypervisor_pid
        );
        if let Some(g) = &st.guest {
            let tools = g.tools.as_deref().unwrap_or("guest tools");
            let state = if g.connected {
                "connected"
            } else {
                "not running"
            };
            println!("  guest tools   {state} ({tools})");
            let os: Vec<&str> = [&g.os_name, &g.os_version, &g.os_build]
                .into_iter()
                .filter_map(|x| x.as_deref())
                .collect();
            if !os.is_empty() {
                println!("  windows       {}", os.join(" "));
            }
            if let Some(h) = &g.hostname {
                println!("  hostname      {h}");
            }
            if !g.ip_addresses.is_empty() {
                println!("  ip            {}", g.ip_addresses.join(", "));
            }
            if guest_tools_update_available(g) {
                println!(
                    "  update        newer guest tools: perpctl update-tools {:?}",
                    cfg.name
                );
            }
        }
        if st.state == VmState::Running && st.watching_installer_prompt {
            println!("  first boot    will answer the installer's \"press any key\" prompt");
        }
    }
    println!("  cpus          {}", cfg.cpu.count);
    println!("  memory        {}", format_size(cfg.memory_mib * MIB));
    let saving = st.as_ref().is_some_and(|s| s.power_saving);
    if !cfg.power.is_default() || saving {
        println!(
            "  power         {}{}",
            cfg.power,
            if saving {
                " (on battery: Windows is on the efficiency cores)"
            } else {
                ""
            }
        );
    }
    let used = disk_usage(&bundle.disk_path());
    println!(
        "  disk          {} ({} used), {}",
        format_size(cfg.disk.size_bytes),
        format_size(used),
        interface_name(cfg.disk.interface)
    );
    if switching_to_virtio(cfg) {
        let ready = st
            .as_ref()
            .and_then(|s| s.guest.as_ref())
            .is_some_and(|g| g.boot_drivers.iter().any(|d| d == "viostor"));
        println!(
            "  fast disk     {}",
            if ready {
                "driver ready: the disk switches to virtio when Windows shuts down"
            } else if st.is_some() {
                "waiting for Windows to install the virtio disk driver"
            } else {
                "Windows installs the virtio disk driver at the next start"
            }
        );
    }
    let mode = st
        .as_ref()
        .and_then(|s| s.guest.as_ref())
        .and_then(|g| Some((g.display_mode?, g.display_scale)))
        .map(|([w, h], scale)| match scale {
            Some(s) if s != 100 => format!(", Windows at {w}×{h}, {s}%"),
            _ => format!(", Windows at {w}×{h}"),
        })
        .unwrap_or_default();
    println!(
        "  display       {}, {}{mode}",
        cfg.display.mode,
        match cfg.display.adapter {
            DisplayAdapter::Ramfb => "fixed size",
            DisplayAdapter::VirtioGpu => "resizable",
        }
    );
    for f in &cfg.network.port_forwards {
        println!(
            "  forward       {:?} localhost:{} -> {}",
            f.protocol, f.host_port, f.guest_port
        );
    }
    if cfg.network.reach_mac {
        println!("  network       Windows can reach services on this Mac's localhost");
    }
    let mapped = st
        .as_ref()
        .and_then(|s| s.guest.as_ref())
        .map(|g| g.shared_folders.clone())
        .unwrap_or_default();
    for f in &cfg.sharing.folders {
        let drive = mapped
            .iter()
            .find(|m| m.share == f.name)
            .and_then(|m| m.drive.as_deref())
            .map(|d| format!(" as {d}"))
            .unwrap_or_default();
        let ro = if f.read_only { ", read-only" } else { "" };
        println!("  shared        {} ({}{ro}){drive}", f.name, f.path);
    }
    for m in &cfg.media {
        println!(
            "  disc          {:?}: {}",
            m.kind,
            bundle.resolve(&m.path).display()
        );
    }
    if cfg.setup.install_pending {
        println!("  setup         Windows not installed yet");
        if st
            .as_ref()
            .and_then(|s| s.guest.as_ref())
            .is_some_and(|g| g.connected)
        {
            println!("  setup         Windows is installed; the setup discs go when it stops");
        }
    } else if cfg.media.iter().any(|m| m.kind != MediaKind::Drivers) {
        println!("  setup         run `perpctl finish-setup` once Windows is installed");
    }
    if let Ok(snaps) = bundle.snapshots()
        && !snaps.is_empty()
    {
        let last = snaps.last().expect("not empty");
        println!(
            "  snapshots     {} (latest: \"{}\", {})",
            snaps.len(),
            last.name,
            format_utc(last.created)
        );
    }
    println!("  bundle        {}", bundle.root().display());
    Ok(())
}

fn list() -> Result<()> {
    let library = paths::library_dir();
    let bundles = VmBundle::list(&library);
    if bundles.is_empty() {
        println!("No VMs yet. Create one with: perpctl create <name> --iso <Windows 11 ARM64 ISO>");
        return Ok(());
    }
    println!(
        "{:<24} {:<10} {:>5} {:>10} {:>10}",
        "NAME", "STATE", "CPUS", "MEMORY", "DISK USED"
    );
    for b in bundles {
        match b {
            Ok(b) => {
                let (state, _) = state_of(&b);
                let cfg = b.config();
                println!(
                    "{:<24} {:<10} {:>5} {:>10} {:>10}",
                    cfg.name,
                    state,
                    cfg.cpu.count,
                    format_size(cfg.memory_mib * MIB),
                    format_size(disk_usage(&b.disk_path()))
                );
            }
            Err(e) => println!("(unreadable VM: {e})"),
        }
    }
    Ok(())
}

/// One VM, for `--json`.
#[derive(serde::Serialize)]
struct VmSummary {
    name: String,
    /// stopped, suspended, starting, running, paused, stopping
    state: String,
    /// Its disk is one QEMU can save (virtio), so `suspend` works.
    can_suspend: bool,
    /// nvme or virtio
    disk_interface: String,
    /// Moving from NVMe to the virtio disk (`set --fast-disk`) until
    /// Windows shuts down with the driver installed.
    switching_to_virtio: bool,
    bundle: PathBuf,
    cpus: u32,
    memory_mib: u64,
    disk_bytes: u64,
    disk_used_bytes: u64,
    /// Windows is not installed yet.
    install_pending: bool,
    /// Discs still attached: installer, drivers, setup.
    discs: Vec<String>,
    uptime_secs: Option<u64>,
    accelerator: Option<String>,
    /// While running: something to tell the user, such as why the engine
    /// paused the VM (the Mac's disk is nearly full).
    notice: Option<String>,
    /// While running: memory Windows has given back to the Mac because the
    /// Mac ran short (bytes).
    #[serde(skip_serializing_if = "Option::is_none")]
    memory_returned: Option<u64>,
    /// While Windows installs: where it is up to.
    #[serde(skip_serializing_if = "Option::is_none")]
    install: Option<perp_engine_api::InstallProgress>,
    guest: Option<perp_engine_api::GuestStatus>,
    /// The guest tools in Windows differ from perpctl's and can install
    /// them (`update-tools`).
    guest_tools_update: bool,
    /// While running: the Engine API's socket, for the app's input.
    engine_socket: Option<PathBuf>,
    /// While running: the screen, as a shared-memory file.
    screen: Option<perp_engine_api::DisplayStatus>,
    snapshots: Vec<SnapshotSummary>,
    shared_folders: Vec<perp_vm::config::SharedFolder>,
    /// window (the app's), qemu-window or headless
    display: String,
    /// ramfb (fixed size) or virtio-gpu (follows the window)
    display_adapter: String,
    /// balanced, battery or performance
    power: String,
    /// While running: the battery profile has Windows on the efficiency
    /// cores (the Mac is on battery).
    power_saving: bool,
    port_forwards: Vec<PortForward>,
    /// Windows may reach services on the Mac's localhost.
    reach_mac: bool,
    /// What AI agents may do: "observe", "operate", "lifecycle".
    agent_scopes: Vec<String>,
    /// While running: the AI agent using the VM.
    #[serde(skip_serializing_if = "Option::is_none")]
    agent: Option<perp_engine_api::AgentSession>,
    /// While running: the person stopped agents.
    agents_stopped: bool,
}

#[derive(serde::Serialize)]
struct SnapshotSummary {
    id: String,
    name: String,
    /// Seconds since 1970 (UTC).
    created: u64,
    install_pending: bool,
}

impl From<&Snapshot> for SnapshotSummary {
    fn from(s: &Snapshot) -> Self {
        Self {
            id: s.id.clone(),
            name: s.name.clone(),
            created: s.created,
            install_pending: s.install_pending,
        }
    }
}

fn interface_name(i: DiskInterface) -> &'static str {
    match i {
        DiskInterface::Nvme => "nvme",
        DiskInterface::VirtioBlk => "virtio",
    }
}

fn switching_to_virtio(cfg: &VmConfig) -> bool {
    cfg.disk.switch_to_virtio && cfg.disk.interface == DiskInterface::Nvme
}

fn summary(bundle: &VmBundle) -> VmSummary {
    let (state, st) = state_of(bundle);
    let cfg = bundle.config();
    VmSummary {
        name: cfg.name.clone(),
        state,
        can_suspend: cfg.disk.interface == DiskInterface::VirtioBlk,
        disk_interface: interface_name(cfg.disk.interface).into(),
        switching_to_virtio: switching_to_virtio(cfg),
        bundle: bundle.root().to_path_buf(),
        cpus: cfg.cpu.count,
        memory_mib: cfg.memory_mib,
        disk_bytes: cfg.disk.size_bytes,
        disk_used_bytes: disk_usage(&bundle.disk_path()),
        install_pending: cfg.setup.install_pending,
        discs: cfg
            .media
            .iter()
            .map(|m| {
                serde_json::to_value(m.kind)
                    .ok()
                    .and_then(|v| v.as_str().map(String::from))
                    .unwrap_or_default()
            })
            .collect(),
        uptime_secs: st.as_ref().map(|s| s.uptime_secs),
        accelerator: st.as_ref().map(|s| s.accelerator.clone()),
        notice: st.as_ref().and_then(|s| s.notice.clone()),
        memory_returned: st.as_ref().and_then(|s| s.memory_returned),
        install: st.as_ref().and_then(|s| s.install),
        engine_socket: st
            .as_ref()
            .and_then(|_| bundle.runtime_paths().ok())
            .map(|r| r.engine_socket),
        screen: st.as_ref().and_then(|s| s.display.clone()),
        guest_tools_update: st
            .as_ref()
            .and_then(|s| s.guest.as_ref())
            .is_some_and(guest_tools_update_available),
        power_saving: st.as_ref().is_some_and(|s| s.power_saving),
        guest: st.as_ref().and_then(|s| s.guest.clone()),
        display: cfg.display.mode.to_string(),
        display_adapter: cfg.display.adapter.as_str().into(),
        power: cfg.power.to_string(),
        port_forwards: cfg.network.port_forwards.clone(),
        reach_mac: cfg.network.reach_mac,
        agent_scopes: cfg
            .agent_control
            .scopes
            .iter()
            .map(|s| s.as_str().into())
            .collect(),
        agent: st.as_ref().and_then(|s| s.agent.clone()),
        agents_stopped: st.as_ref().is_some_and(|s| s.agents_stopped),
        shared_folders: cfg.sharing.folders.clone(),
        snapshots: bundle
            .snapshots()
            .unwrap_or_default()
            .iter()
            .map(SnapshotSummary::from)
            .collect(),
    }
}

// ---------------------------------------------------------------- usb

/// "2e8a:000c" → (0x2e8a, 0x000c).
fn parse_usb_ids(s: &str) -> Option<(u16, u16)> {
    let (v, p) = s.trim().split_once(':')?;
    Some((
        u16::from_str_radix(v.trim_start_matches("0x"), 16).ok()?,
        u16::from_str_radix(p.trim_start_matches("0x"), 16).ok()?,
    ))
}

fn usb_devices(client: &mut EngineClient) -> Result<perp_engine_api::UsbDevices> {
    Ok(serde_json::from_value(client.call(&Request::UsbDevices)?)?)
}

fn usb(cmd: UsbCmd) -> Result<()> {
    match cmd {
        UsbCmd::List { name, json } => {
            let mut client = connect(&find(&name)?)?;
            let usb = usb_devices(&mut client)?;
            if json {
                return print_json(&usb);
            }
            if usb.devices.is_empty() {
                println!("QEMU sees no USB devices on this Mac");
            }
            for d in &usb.devices {
                println!(
                    "{:04x}:{:04x}  {:<32} bus {} address {}, {} Mb/s{}",
                    d.vendor_id,
                    d.product_id,
                    d.name.as_deref().unwrap_or("(no name)"),
                    d.bus,
                    d.address,
                    d.speed,
                    d.attached
                        .as_deref()
                        .map(|id| format!("  [in the VM: {id}]"))
                        .unwrap_or_default()
                );
            }
            for a in &usb.attached {
                if !usb
                    .devices
                    .iter()
                    .any(|d| d.attached.as_ref() == Some(&a.id))
                {
                    println!(
                        "{:04x}:{:04x}  {:<32} unplugged  [in the VM: {}, comes back when plugged in]",
                        a.vendor_id,
                        a.product_id,
                        a.name.as_deref().unwrap_or("(no name)"),
                        a.id
                    );
                }
            }
            if !usb.devices.is_empty() {
                println!("Give one to Windows: perpctl usb attach \"{name}\" VENDOR:PRODUCT");
            }
            Ok(())
        }
        UsbCmd::Attach {
            name,
            device,
            bus,
            address,
        } => {
            let (vendor_id, product_id) = parse_usb_ids(&device)
                .ok_or_else(|| anyhow!("\"{device}\" is not VENDOR:PRODUCT, like 2e8a:000c"))?;
            let mut client = connect(&find(&name)?)?;
            let usb = usb_devices(&mut client)?;
            let matching: Vec<_> = usb
                .devices
                .iter()
                .filter(|d| {
                    d.vendor_id == vendor_id
                        && d.product_id == product_id
                        && bus.is_none_or(|b| b == d.bus)
                        && address.is_none_or(|a| a == d.address)
                })
                .collect();
            let (bus, address) = match matching.as_slice() {
                [] => {
                    bail!("no USB device {device} is plugged in; see perpctl usb list \"{name}\"")
                }
                // One: by its IDs, so it comes back after being replugged.
                [_] => (bus, address),
                [..] if bus.is_some() => (bus, address),
                several => bail!(
                    "{} devices are {device}; choose one with --bus and --address:\n{}",
                    several.len(),
                    several
                        .iter()
                        .map(|d| format!("  --bus {} --address {}", d.bus, d.address))
                        .collect::<Vec<_>>()
                        .join("\n")
                ),
            };
            let reply = client.call(&Request::UsbAttach {
                vendor_id,
                product_id,
                bus,
                address,
            })?;
            let a: perp_engine_api::UsbAttachment = serde_json::from_value(reply)?;
            println!(
                "\"{name}\" has {}{} ({}) until it stops",
                device,
                a.name
                    .as_deref()
                    .map(|n| format!(" {n}"))
                    .unwrap_or_default(),
                a.id
            );
            println!(
                "If Windows does not see it, macOS may be using it: see the VM's QEMU log (perpctl logs \"{name}\")"
            );
            Ok(())
        }
        UsbCmd::Detach { name, device } => {
            let mut client = connect(&find(&name)?)?;
            let usb = usb_devices(&mut client)?;
            let ids = parse_usb_ids(&device);
            let found: Vec<_> = usb
                .attached
                .iter()
                .filter(|a| a.id == device || ids == Some((a.vendor_id, a.product_id)))
                .collect();
            let a = match found.as_slice() {
                [] => bail!("\"{name}\" has no USB device {device}"),
                [a] => *a,
                several => bail!(
                    "several devices are {device}; name one: {}",
                    several
                        .iter()
                        .map(|a| a.id.as_str())
                        .collect::<Vec<_>>()
                        .join(", ")
                ),
            };
            client.call(&Request::UsbDetach { id: a.id.clone() })?;
            println!(
                "Gave {:04x}:{:04x} back to the Mac",
                a.vendor_id, a.product_id
            );
            Ok(())
        }
    }
}

fn print_json<T: serde::Serialize>(value: &T) -> Result<()> {
    println!("{}", serde_json::to_string_pretty(value)?);
    Ok(())
}

fn list_json() -> Result<()> {
    let all: Vec<VmSummary> = VmBundle::list(&paths::library_dir())
        .into_iter()
        .filter_map(|b| b.ok())
        .map(|b| summary(&b))
        .collect();
    print_json(&all)
}

fn disk_usage(path: &Path) -> u64 {
    use std::os::unix::fs::MetadataExt;
    std::fs::metadata(path)
        .map(|m| m.blocks() * 512)
        .unwrap_or(0)
}

// ---------------------------------------------------------------- set / finish / logs / delete

fn require_stopped(bundle: &VmBundle) -> Result<()> {
    if bundle.is_running() {
        bail!("\"{}\" is running; stop it first", bundle.config().name);
    }
    Ok(())
}

fn set(a: SetArgs) -> Result<()> {
    let mut bundle = find(&a.name)?;
    require_stopped(&bundle)?;
    bundle.require_not_suspended()?;
    let host = HostInfo::detect();
    {
        let cfg = bundle.config_mut();
        if let Some(c) = a.cpus {
            cfg.cpu.count = c;
        }
        if let Some(m) = &a.memory {
            cfg.memory_mib = parse_mib(m)?;
        }
        if a.headless {
            cfg.display.mode = DisplayMode::Headless;
        }
        if a.window {
            cfg.display.mode = DisplayMode::Window;
        }
        if a.qemu_window {
            cfg.display.mode = DisplayMode::QemuWindow;
        }
        if a.clear_forwards {
            cfg.network.port_forwards.clear();
        }
        if let Some(on) = a.reach_mac {
            cfg.network.reach_mac = on;
        }
        if a.fixed_display {
            cfg.display.adapter = DisplayAdapter::Ramfb;
        }
        if a.resizable_display {
            if cfg.setup.install_pending {
                bail!(
                    "Windows is not installed yet: Windows Setup has no driver for the resizable display, so it would show nothing"
                );
            }
            cfg.display.adapter = DisplayAdapter::VirtioGpu;
        }
        if let Some(size) = &a.display_size {
            let (width, height) = parse_screen_size(size)?;
            let (width, height) = perp_engine::fit_size(width, height);
            cfg.display.start_size = Some(ScreenSize { width, height });
        }
        if let Some(p) = &a.power {
            cfg.power = PowerProfile::parse(p).ok_or_else(|| {
                anyhow!("unknown power profile \"{p}\": use balanced, battery or performance")
            })?;
        }
        if a.nvme {
            cfg.disk.interface = DiskInterface::Nvme;
            cfg.disk.switch_to_virtio = false;
        }
        if a.fast_disk && cfg.disk.interface == DiskInterface::Nvme {
            if cfg.setup.install_pending {
                bail!(
                    "Windows is not installed yet: finish installing it first, or create the VM again with --fast-disk"
                );
            }
            cfg.disk.switch_to_virtio = true;
        }
        for f in &a.forwards {
            cfg.network.port_forwards.push(parse_forward(f)?);
        }
        // Folders shared again keep the names they had.
        let old_names: Vec<(PathBuf, String)> = cfg
            .sharing
            .folders
            .iter()
            .map(|f| (PathBuf::from(&f.path), f.name.clone()))
            .collect();
        if a.clear_shares {
            cfg.sharing.folders.clear();
        }
        let name_for = |p: &Path| {
            let p = std::fs::canonicalize(p).ok()?;
            old_names
                .iter()
                .find(|(path, _)| *path == p)
                .map(|(_, n)| n.clone())
        };
        for (p, read_only) in a
            .shares
            .iter()
            .map(|p| (p, false))
            .chain(a.read_only_shares.iter().map(|p| (p, true)))
        {
            let name = name_for(p);
            add_share(cfg, p, name.as_deref(), read_only)?;
        }
        cfg.validate(&host)?;
    }
    bundle.save()?;
    if let Some(d) = &a.disk {
        let size = parse_size(d).ok_or_else(|| anyhow!("can't read size \"{d}\""))?;
        let before = bundle.config().disk.size_bytes;
        bundle.grow_disk(size)?;
        if size > before {
            println!(
                "The disk is now {}. Windows extends C: into the new space when the guest tools \
                 next start (or use Disk Management).",
                format_size(size)
            );
        }
    }
    println!(
        "Saved. The changes apply the next time \"{}\" starts.",
        a.name
    );
    let disk = &bundle.config().disk;
    if a.fast_disk && disk.interface == DiskInterface::VirtioBlk {
        println!("The disk is already virtio: the VM can be suspended.");
    } else if a.fast_disk {
        println!(
            "To move to the virtio disk: start \"{}\", wait until `perpctl status` shows \
             the driver is ready (Windows installs it within a minute or two of starting), \
             then shut Windows down. It boots from the virtio disk after that.",
            a.name
        );
    } else if a.nvme {
        println!("The disk is NVMe again (the VM cannot be suspended).");
    }
    if a.resizable_display {
        println!(
            "Windows follows the window's size from the next start (the app does this; or \
             `perpctl resize`). Windows shows nothing between the firmware and its sign-in \
             screen. If the screen stays black after that, Windows has no viogpudo driver: \
             `perpctl set \"{}\" --fixed-display` goes back.",
            a.name
        );
    } else if a.fixed_display {
        println!("The display has a fixed size again.");
    }
    Ok(())
}

/// "on" or "off", for switches that can be turned either way.
fn on_off(text: &str) -> std::result::Result<bool, String> {
    match text.to_ascii_lowercase().as_str() {
        "on" | "yes" | "true" => Ok(true),
        "off" | "no" | "false" => Ok(false),
        _ => Err(format!("\"{text}\": say on or off")),
    }
}

fn parse_forward(text: &str) -> Result<PortForward> {
    let parts: Vec<&str> = text.split(':').collect();
    let bad = || anyhow!("port forward must look like tcp:8080:80 (got \"{text}\")");
    if parts.len() != 3 {
        return Err(bad());
    }
    let protocol = match parts[0].to_ascii_lowercase().as_str() {
        "tcp" => Protocol::Tcp,
        "udp" => Protocol::Udp,
        _ => return Err(bad()),
    };
    Ok(PortForward {
        protocol,
        host_port: parts[1].parse().map_err(|_| bad())?,
        guest_port: parts[2].parse().map_err(|_| bad())?,
    })
}

fn finish_setup(name: &str) -> Result<()> {
    let mut bundle = find(name)?;
    require_stopped(&bundle)?;
    let done = bundle.finish_setup()?;
    if done.setup_disc_deleted {
        println!("Deleted the setup disc (it held your password in reversible form).");
    }
    println!(
        "Detached {} disc(s). \"{name}\" now starts straight into Windows.",
        done.discs_detached
    );
    Ok(())
}

fn logs(name: &str, lines: usize) -> Result<()> {
    let bundle = find(name)?;
    for file in ["engine.log", "qemu.log", "swtpm.log", "serial.log"] {
        let path = bundle.logs_dir().join(file);
        if path.exists() {
            println!("==> {} <==", path.display());
            println!("{}\n", perp_qemu::vm::tail(&path, lines));
        }
    }
    Ok(())
}

// ---------------------------------------------------------------- diagnose

fn diagnose_vm(name: &str, output: Option<PathBuf>, json: bool) -> Result<()> {
    use diagnose::{Part, log_part};
    let bundle = find(name)?;
    let secs = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)?
        .as_secs();
    let utc = format_utc(secs);
    let os = if cfg!(target_os = "macos") {
        command_text("sw_vers", &[])
    } else {
        command_text("uname", &["-srm"])
    };
    let mut parts = vec![
        Part::new(
            "About",
            format!("perpctl {}\nwritten {utc}\n{os}", env!("CARGO_PKG_VERSION")),
        ),
        Part::new(
            "This Mac and the tools found",
            info_text().unwrap_or_else(|e| format!("{e:#}")),
        ),
        Part::new("Tool versions", tool_versions()),
    ];
    if let Some(sources) = perp_qemu::QemuTools::discover()
        .ok()
        .and_then(|t| Some(t.qemu.parent()?.parent()?.join("SOURCES.txt")))
        .and_then(|p| std::fs::read_to_string(p).ok())
    {
        parts.push(Part::new("Bundled tools (SOURCES.txt)", sources));
    }
    let found = find_guest_tools(None).ok().flatten().is_some();
    parts.push(Part::new(
        "Setup checks",
        doctor::render(&doctor::run(found)).0,
    ));
    parts.push(Part::new(
        "VM",
        serde_json::to_string_pretty(&summary(&bundle))?,
    ));
    parts.push(Part::new(
        "config.json",
        std::fs::read_to_string(bundle.root().join("config.json"))
            .unwrap_or_else(|e| format!("(could not read: {e})")),
    ));
    parts.push(Part::new(
        "Files in the bundle",
        diagnose::file_list(bundle.root()),
    ));
    for (title, file) in [
        ("Engine log", "engine.log"),
        ("QEMU log", "qemu.log"),
        ("TPM log", "swtpm.log"),
        ("Serial console", "serial.log"),
    ] {
        parts.push(log_part(title, &bundle.logs_dir().join(file)));
    }
    // Shared folders' server, while the VM runs.
    if let Ok(rt) = bundle.runtime_paths() {
        let smb = rt.dir.join("smb");
        if smb.is_dir() {
            parts.push(log_part("Samba log", &smb.join("smbd.log")));
            parts.push(log_part("Samba RPC log", &smb.join("dcerpcd.stderr")));
        }
    }

    let home = std::env::var("HOME").ok();
    let text = diagnose::render(
        &format!("Perpendiculars diagnostics: {}", bundle.config().name),
        &parts,
        home.as_deref(),
    );
    let path = match output {
        Some(p) => p,
        None => {
            let desktop = home.map(|h| PathBuf::from(h).join("Desktop"));
            let dir = match desktop {
                Some(d) if d.is_dir() => d,
                _ => std::env::current_dir()?,
            };
            dir.join(diagnose::file_name(&bundle.config().name, &utc))
        }
    };
    std::fs::write(&path, text).with_context(|| format!("writing {}", path.display()))?;
    if json {
        return print_json(&serde_json::json!({ "path": path }));
    }
    println!("Saved {}", path.display());
    println!(
        "It holds versions, settings, file names and sizes, and the end of each log. Read it before sending it."
    );
    Ok(())
}

/// Each tool's path and what its `--version` says.
fn tool_versions() -> String {
    let mut tools: Vec<(&str, Option<PathBuf>)> = Vec::new();
    match perp_qemu::QemuTools::discover() {
        Ok(t) => {
            tools.push(("qemu", Some(t.qemu)));
            tools.push(("swtpm", t.swtpm));
        }
        Err(_) => tools.push(("qemu", None)),
    }
    tools.push(("smbd", perp_qemu::smb::SmbTools::discover().map(|t| t.smbd)));
    tools
        .into_iter()
        .map(|(name, path)| match path {
            None => format!("{name}: not found"),
            Some(p) => {
                let version = command_text(&p.to_string_lossy(), &["--version"]);
                let first = version.lines().next().unwrap_or("").to_string();
                format!("{name}: {}\n  {first}", p.display())
            }
        })
        .collect::<Vec<_>>()
        .join("\n")
}

/// What a command prints (out and err), or why it could not run.
fn command_text(program: &str, args: &[&str]) -> String {
    match Command::new(program)
        .args(args)
        .stdin(Stdio::null())
        .output()
    {
        Ok(out) => {
            let mut text = String::from_utf8_lossy(&out.stdout).into_owned();
            text.push_str(&String::from_utf8_lossy(&out.stderr));
            text.trim().to_string()
        }
        Err(e) => format!("(could not run {program}: {e})"),
    }
}

/// Asks a yes/no question on the terminal. `yes` answers it in advance;
/// without a terminal and without `yes`, refuses.
fn confirm(question: &str, yes: bool, flag_hint: &str) -> Result<bool> {
    if yes {
        return Ok(true);
    }
    if !std::io::stdin().is_terminal() {
        bail!("refusing without confirmation; pass {flag_hint}");
    }
    print!("{question} [y/N] ");
    std::io::stdout().flush()?;
    let mut answer = String::new();
    std::io::stdin().lock().read_line(&mut answer)?;
    Ok(matches!(answer.trim(), "y" | "Y" | "yes" | "Yes"))
}

// ---------------------------------------------------------------- snapshots / clone / rename

fn snapshot(cmd: SnapshotCmd) -> Result<()> {
    match cmd {
        SnapshotCmd::Take { name, snapshot } => {
            let bundle = find(&name)?;
            require_stopped(&bundle)?;
            let snap = bundle.take_snapshot(snapshot.as_deref())?;
            println!("Saved \"{}\" ({}) of \"{name}\"", snap.name, snap.id);
        }
        SnapshotCmd::List { name, json } => {
            let bundle = find(&name)?;
            let snaps = bundle.snapshots()?;
            if json {
                let all: Vec<SnapshotSummary> = snaps.iter().map(SnapshotSummary::from).collect();
                return print_json(&all);
            }
            if snaps.is_empty() {
                println!(
                    "\"{name}\" has no snapshots. Take one with: perpctl snapshot take \"{name}\""
                );
                return Ok(());
            }
            println!("{:<10} {:<22} NAME", "ID", "TAKEN");
            for s in &snaps {
                let note = if s.install_pending {
                    "  (during Windows setup)"
                } else {
                    ""
                };
                println!(
                    "{:<10} {:<22} {}{note}",
                    s.id,
                    format_utc(s.created),
                    s.name
                );
            }
        }
        SnapshotCmd::Restore {
            name,
            snapshot,
            yes,
        } => {
            let mut bundle = find(&name)?;
            require_stopped(&bundle)?;
            let snap = bundle.find_snapshot(&snapshot)?;
            let question = format!(
                "Put \"{name}\" back to \"{}\" ({})? Everything since then is lost unless you take a snapshot first.",
                snap.name,
                format_utc(snap.created)
            );
            if !confirm(&question, yes, "--yes")? {
                println!("Not restored.");
                return Ok(());
            }
            bundle.restore_snapshot(&snap)?;
            println!("\"{name}\" is back to \"{}\".", snap.name);
        }
        SnapshotCmd::Rename {
            name,
            snapshot,
            new_name,
        } => {
            let bundle = find(&name)?;
            let snap = bundle.find_snapshot(&snapshot)?;
            bundle.rename_snapshot(&snap, &new_name)?;
            println!("Renamed \"{}\" to \"{new_name}\"", snap.name);
        }
        SnapshotCmd::Delete {
            name,
            snapshot,
            yes,
        } => {
            let bundle = find(&name)?;
            let snap = bundle.find_snapshot(&snapshot)?;
            let question = format!("Delete snapshot \"{}\" of \"{name}\"?", snap.name);
            if !confirm(&question, yes, "--yes")? {
                println!("Not deleted.");
                return Ok(());
            }
            bundle.delete_snapshot(&snap)?;
            println!("Deleted snapshot \"{}\"", snap.name);
        }
    }
    Ok(())
}

fn clone_vm(name: &str, new_name: &str) -> Result<()> {
    let bundle = find(name)?;
    require_stopped(&bundle)?;
    let copy = bundle.duplicate(&paths::library_dir(), new_name)?;
    println!("Copied \"{name}\" to \"{new_name}\".");
    if !bundle.config().network.port_forwards.is_empty() {
        println!("Port forwards were not copied (both VMs can't use the same Mac ports).");
    }
    println!(
        "The copy is the same Windows installation with new hardware ids: it needs its own \
         licence, and Windows may ask you to activate it again."
    );
    println!("Start it with: perpctl start \"{}\"", copy.config().name);
    Ok(())
}

// ---------------------------------------------------------------- shared folders

/// Adds `path` to the VM's shared folders under `name` (or a name made from
/// the folder's: "Home" for the home folder, numbered if taken).
fn add_share(
    config: &mut VmConfig,
    path: &Path,
    name: Option<&str>,
    read_only: bool,
) -> Result<String> {
    use perp_vm::config::{SharedFolder, share_name_for, validate_share_name};
    let path =
        std::fs::canonicalize(path).with_context(|| format!("reading {}", path.display()))?;
    if !path.is_dir() {
        bail!("{} is not a folder", path.display());
    }
    let folders = &mut config.sharing.folders;
    if let Some(existing) = folders.iter().find(|f| Path::new(&f.path) == path) {
        bail!(
            "{} is already shared as \"{}\"",
            path.display(),
            existing.name
        );
    }
    let taken = |n: &str| folders.iter().any(|f| f.name.eq_ignore_ascii_case(n));
    let name = match name {
        Some(n) => {
            validate_share_name(n)?;
            if taken(n) {
                bail!("a shared folder is already called \"{n}\"");
            }
            n.to_string()
        }
        None => {
            let home = std::env::var_os("HOME")
                .and_then(|h| std::fs::canonicalize(h).ok())
                .is_some_and(|h| h == path);
            let base = if home {
                "Home".to_string()
            } else {
                share_name_for(&path)
            };
            let mut candidate = base.clone();
            let mut n = 2;
            while taken(&candidate) {
                let suffix = format!(" {n}");
                let keep = 32 - suffix.len();
                candidate = format!("{}{suffix}", base[..base.len().min(keep)].trim_end());
                n += 1;
            }
            candidate
        }
    };
    folders.push(SharedFolder {
        name: name.clone(),
        path: path.to_string_lossy().into_owned(),
        read_only,
    });
    Ok(name)
}

fn share(cmd: ShareCmd) -> Result<()> {
    match cmd {
        ShareCmd::List { name, json } => {
            let bundle = find(&name)?;
            let folders = &bundle.config().sharing.folders;
            if json {
                return print_json(folders);
            }
            if folders.is_empty() {
                println!(
                    "\"{name}\" shares no folders. Share your home folder with: perpctl share add \"{name}\" ~"
                );
                return Ok(());
            }
            let (_, st) = state_of(&bundle);
            let mapped = st
                .and_then(|s| s.guest)
                .map(|g| g.shared_folders)
                .unwrap_or_default();
            for f in folders {
                let drive = mapped
                    .iter()
                    .find(|m| m.share == f.name)
                    .map(|m| match (&m.drive, &m.error) {
                        (Some(d), _) => format!("  drive {d}"),
                        (None, Some(e)) => format!("  not mapped: {e}"),
                        _ => String::new(),
                    })
                    .unwrap_or_default();
                let ro = if f.read_only { " (read-only)" } else { "" };
                println!("{:<20} {}{ro}{drive}", f.name, f.path);
            }
            samba_hint();
        }
        ShareCmd::Add {
            name,
            path,
            share,
            read_only,
        } => {
            let mut bundle = find(&name)?;
            let host = HostInfo::detect();
            let added = add_share(bundle.config_mut(), &path, share.as_deref(), read_only)?;
            bundle.config().validate(&host)?;
            bundle.save()?;
            println!(
                "Sharing {} as \"{added}\"{}. Windows sees it as a drive the next time \"{name}\" starts.",
                path.display(),
                if read_only { " (read-only)" } else { "" }
            );
            samba_hint();
        }
        ShareCmd::Remove { name, share } => {
            let mut bundle = find(&name)?;
            let folders = &mut bundle.config_mut().sharing.folders;
            let before = folders.len();
            folders.retain(|f| !f.name.eq_ignore_ascii_case(&share));
            if folders.len() == before {
                bail!("\"{name}\" shares no folder called \"{share}\"");
            }
            bundle.save()?;
            println!("Stopped sharing \"{share}\" (from the next start).");
        }
    }
    Ok(())
}

/// Says how to get Samba when it is missing.
fn samba_hint() {
    if perp_qemu::smb::SmbTools::discover().is_none() {
        println!(
            "Note: shared folders need Samba, which was not found. Install it with: brew install samba"
        );
    }
}

fn rename(name: &str, new_name: &str) -> Result<()> {
    let mut bundle = find(name)?;
    require_stopped(&bundle)?;
    bundle.rename(new_name)?;
    println!("Renamed \"{name}\" to \"{new_name}\"");
    Ok(())
}

fn delete(name: &str, yes: bool) -> Result<()> {
    let bundle = find(name)?;
    require_stopped(&bundle)?;
    if !yes {
        if !std::io::stdin().is_terminal() {
            bail!("refusing to delete without confirmation; pass --yes");
        }
        print!("Delete \"{name}\" and everything on its disk? Type the VM name to confirm: ");
        std::io::stdout().flush()?;
        let mut answer = String::new();
        std::io::stdin().lock().read_line(&mut answer)?;
        if answer.trim() != name {
            println!("Not deleted.");
            return Ok(());
        }
    }
    bundle.delete()?;
    println!("Deleted \"{name}\"");
    Ok(())
}

/// The guest tools to put on the setup disc.
struct GuestTools {
    service: PathBuf,
    /// `perp-agent.exe` from the same folder, when it is there.
    agent: Option<PathBuf>,
}

/// Finds the guest tools: the folder or `perp-service.exe` named, else
/// `$PERP_GUEST_TOOLS`, else the folder this program is in.
fn find_guest_tools(named: Option<&Path>) -> Result<Option<GuestTools>> {
    if let Some(p) = named {
        return guest_tools_at(p.to_path_buf(), true);
    }
    if let Some(p) = std::env::var_os("PERP_GUEST_TOOLS") {
        return guest_tools_at(PathBuf::from(p), true);
    }
    for dir in default_guest_tools_dirs(&std::env::current_exe()?) {
        if let Some(found) = guest_tools_at(dir, false)? {
            return Ok(Some(found));
        }
    }
    Ok(None)
}

/// Where the guest tools are without being named: beside perpctl (the
/// preview download), or in the app's `Contents/Resources/GuestTools` when
/// perpctl is the one inside Perpendiculars.app.
fn default_guest_tools_dirs(exe: &Path) -> Vec<PathBuf> {
    let Some(dir) = exe.parent() else {
        return Vec::new();
    };
    let mut dirs = vec![dir.to_path_buf()];
    if let Some(contents) = dir.parent()
        && dir.file_name() == Some(std::ffi::OsStr::new("MacOS"))
    {
        dirs.push(contents.join("Resources/GuestTools"));
    }
    dirs
}

/// The guest tools at `path` (a folder, or `perp-service.exe`). `explicit`:
/// the user named it, so anything wrong is an error rather than "none".
fn guest_tools_at(path: PathBuf, explicit: bool) -> Result<Option<GuestTools>> {
    let service = if path.is_dir() {
        path.join(media::GUEST_TOOLS_FILE)
    } else {
        path
    };
    if !service.is_file() {
        if explicit {
            bail!("{} not found", service.display());
        }
        return Ok(None);
    }
    let arm64 = |p: &Path| -> Result<Option<media::PeMachine>> {
        media::pe_machine(p).with_context(|| format!("reading {}", p.display()))
    };
    match arm64(&service)? {
        Some(media::PeMachine::Arm64) => {}
        found if explicit => bail!(
            "{} is not a Windows on ARM program ({}); build it with \
             cargo build --release -p perp-service --target aarch64-pc-windows-msvc",
            service.display(),
            match found {
                Some(m) => format!("built for {m:?}"),
                None => "not a Windows executable".into(),
            }
        ),
        _ => return Ok(None),
    }
    let agent = service.with_file_name(media::GUEST_AGENT_FILE);
    let agent = match agent
        .is_file()
        .then(|| arm64(&agent))
        .transpose()?
        .flatten()
    {
        Some(media::PeMachine::Arm64) => Some(std::fs::canonicalize(&agent)?),
        Some(_) => {
            eprintln!(
                "warning: {} is not built for Windows on ARM; leaving it out",
                agent.display()
            );
            None
        }
        None => None,
    };
    Ok(Some(GuestTools {
        service: std::fs::canonicalize(&service)?,
        agent,
    }))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn picks_apps_by_name() {
        let app = |name: &str, id: &str| perp_engine_api::WindowsApp {
            name: name.into(),
            id: id.into(),
        };
        let apps = [
            app("Microsoft Edge", "MSEdge"),
            app(
                "Microsoft Store",
                "Microsoft.WindowsStore_8wekyb3d8bbwe!App",
            ),
            app("Notepad", "Microsoft.WindowsNotepad_8wekyb3d8bbwe!App"),
            app("Notepad++", "{6D809377}\\Notepad++\\notepad++.exe"),
        ];
        let pick = |w: &str| pick_app(&apps, w).map(|a| a.name.as_str());
        assert_eq!(pick("notepad").unwrap(), "Notepad", "the exact name wins");
        assert_eq!(pick("Notepad+").unwrap(), "Notepad++");
        assert_eq!(pick("microsoft e").unwrap(), "Microsoft Edge");
        assert_eq!(pick("MSEdge").unwrap(), "Microsoft Edge", "by ID");
        let e = pick("Microsoft").unwrap_err().to_string();
        assert!(e.contains("\"Microsoft Edge\", \"Microsoft Store\""), "{e}");
        assert!(
            pick("Word")
                .unwrap_err()
                .to_string()
                .contains("no app called")
        );
    }

    #[test]
    fn open_takes_files_or_an_app() {
        use clap::Parser;
        let parse = |args: &[&str]| Cli::try_parse_from([&["perpctl", "open"], args].concat());
        assert!(parse(&["Windows 11", "a.docx", "b.xlsx"]).is_ok());
        assert!(parse(&["Windows 11", "--app", "Notepad"]).is_ok());
        assert!(parse(&["Windows 11"]).is_err(), "nothing to open");
        assert!(parse(&["Windows 11", "a.docx", "--app", "Notepad"]).is_err());
    }

    #[test]
    fn reach_mac_is_on_or_off() {
        use clap::Parser;
        let reach = |value: &str| match Cli::try_parse_from([
            "perpctl",
            "set",
            "Windows 11",
            "--reach-mac",
            value,
        ]) {
            Ok(Cli {
                command: Cmd::Set(a),
            }) => Ok(a.reach_mac),
            Ok(_) => panic!("not set"),
            Err(e) => Err(e.to_string()),
        };
        assert_eq!(reach("on"), Ok(Some(true)));
        assert_eq!(reach("Off"), Ok(Some(false)));
        assert!(reach("maybe").is_err());
    }

    #[test]
    fn finds_guest_tools_inside_the_app() {
        assert_eq!(
            default_guest_tools_dirs(Path::new(
                "/Applications/Perpendiculars.app/Contents/MacOS/perpctl"
            )),
            [
                PathBuf::from("/Applications/Perpendiculars.app/Contents/MacOS"),
                PathBuf::from("/Applications/Perpendiculars.app/Contents/Resources/GuestTools"),
            ]
        );
        assert_eq!(
            default_guest_tools_dirs(Path::new("/Users/ada/preview/perpctl")),
            [PathBuf::from("/Users/ada/preview")]
        );
    }

    #[test]
    fn parses_memory_and_forwards() {
        assert_eq!(parse_mib("8").unwrap(), 8192);
        assert_eq!(parse_mib("8G").unwrap(), 8192);
    }

    #[test]
    fn parses_screen_sizes() {
        assert_eq!(parse_screen_size("2560x1600").unwrap(), (2560, 1600));
        assert_eq!(parse_screen_size("1920 × 1080").unwrap(), (1920, 1080));
        assert!(parse_screen_size("2560").is_err());
        assert!(parse_screen_size("wide x tall").is_err());
        assert_eq!(parse_mib("6144M").unwrap(), 6144);
        let f = parse_forward("tcp:3389:3389").unwrap();
        assert_eq!(
            (f.protocol, f.host_port, f.guest_port),
            (Protocol::Tcp, 3389, 3389)
        );
        assert!(parse_forward("tcp:99999:1").is_err());
        assert!(parse_forward("icmp:1:1").is_err());
    }
}
