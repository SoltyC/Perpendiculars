// Copyright 2026 The Perpendiculars Authors
// SPDX-License-Identifier: Apache-2.0

//! The engine process: one per running VM (docs/ARCHITECTURE.md §4).
//!
//! It holds the VM bundle's run lock, starts the hypervisor (QEMU for now),
//! serves the Engine API on a Unix socket, keeps the link to the guest tools,
//! and exits when the VM stops. Running each VM in its own process means a
//! crashing VM cannot take the app or other VMs with it.

use std::os::unix::net::UnixListener;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use anyhow::{Context, Result, bail};
use perp_engine_api::{
    API_VERSION, ApiError, GuestStatus, HelloResult, Request, Status, VmState, serve_connection,
};
use perp_proto::{Message, ShutdownMode, feature};
use perp_qemu::{Platform, QemuTools, QemuVm};
use perp_vm::VmBundle;
use serde_json::Value;

pub mod agent;
pub mod apps;
mod console;
pub mod control;
mod display;
mod install;
mod memory;
mod power;
pub use display::fit_size;
#[cfg(target_os = "macos")]
pub mod pasteboard;
use agent::AgentLink;
use console::ConsoleWatcher;
use display::Display;
use install::InstallTracker;

/// On the first boot, how long the engine watches the console for the
/// Windows installer's "Press any key to boot from CD or DVD" prompt.
/// Without a key press the installer never starts.
const INSTALLER_PROMPT_WINDOW: Duration = Duration::from_secs(180);
/// Key presses sent when the prompt (or the disc starting) appears: one
/// every `PROMPT_PRESS_INTERVAL`, so they cover the seconds before the
/// loader draws its prompt.
const PROMPT_PRESSES: u32 = 12;
const PROMPT_PRESS_INTERVAL: Duration = Duration::from_millis(500);
/// After SIGTERM/SIGINT, how long Windows gets to shut down cleanly.
const SHUTDOWN_GRACE: Duration = Duration::from_secs(90);
/// How long the guest tools get to say Windows is shutting down before
/// the engine presses the power button instead.
const GUEST_SHUTDOWN_WAIT: Duration = Duration::from_secs(15);
/// A wall-clock jump this large between two loop iterations means the Mac
/// slept; the guest's clock is then corrected.
const CLOCK_JUMP: Duration = Duration::from_secs(5);
/// How long to keep greeting the guest tools after a resume.
const GREET_WINDOW: Duration = Duration::from_secs(120);
/// Below this much free space on the bundle's volume the engine pauses the
/// VM: a full disk stalls macOS (swap) and fails Windows' disk writes.
const LOW_DISK: u64 = 2 << 30;
/// The pause happens once per shortage: after the user resumes, again only
/// once free space has been back above this.
const LOW_DISK_REARM: u64 = 3 << 30;
const DISK_CHECK_INTERVAL: Duration = Duration::from_secs(10);

static SIGNALLED: AtomicBool = AtomicBool::new(false);

extern "C" fn on_signal(_: libc::c_int) {
    SIGNALLED.store(true, Ordering::SeqCst);
}

struct Shared {
    vm: QemuVm,
    state: VmState,
    name: String,
    accelerator: String,
    started: Instant,
    watching_installer_prompt: bool,
    agent: Arc<AgentLink>,
    display: Option<Arc<Display>>,
    /// USB devices given to the VM, and the number for the next one's id.
    usb: Vec<perp_engine_api::UsbAttachment>,
    usb_next: u32,
    /// Why this VM cannot be suspended, if it cannot.
    cannot_suspend: Option<String>,
    suspend: Suspend,
    /// Shown in the status: why the engine paused the VM by itself.
    notice: Option<String>,
    /// The VM's memory, and what Windows has of it now (QEMU's
    /// BALLOON_CHANGE events): less while it has given some back to macOS.
    ram: u64,
    balloon_actual: Option<u64>,
    /// QEMU is in macOS's background band (the `battery` profile).
    power_saving: bool,
    /// While Windows installs: where it is up to.
    install: Option<InstallTracker>,
    /// AI agents' sessions (ADR 0006).
    control: Arc<control::Control>,
    /// When to press the power button if the guest tools have not started
    /// the shutdown they were asked for.
    power_button_at: Option<Instant>,
}

#[derive(Debug)]
enum Suspend {
    No,
    /// Asked for; the main loop starts saving the VM.
    Requested,
    /// QEMU is writing the VM's state; the main loop checks on it.
    Saving(Saving),
    /// Saved: QEMU is quitting.
    Done,
}

#[derive(Debug)]
struct Saving {
    save: perp_qemu::PendingSave,
    /// The VM's state before, to go back to if saving fails.
    previous: VmState,
    started: Instant,
    /// Where QEMU writes; renamed to the bundle's saved state when done.
    partial: PathBuf,
}

impl Suspend {
    /// The VM is being saved or has been: requests that touch it must wait.
    fn busy(&self) -> bool {
        matches!(self, Suspend::Saving(_) | Suspend::Done)
    }
}

fn lock(shared: &Mutex<Shared>) -> MutexGuard<'_, Shared> {
    shared.lock().unwrap_or_else(|e| e.into_inner())
}

pub fn log(msg: impl AsRef<str>) {
    let secs = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0);
    eprintln!("[{secs}] {}", msg.as_ref());
}

fn log_string(msg: String) {
    log(msg);
}

/// Runs the VM in `bundle_path` until it stops.
pub fn run(bundle_path: &Path) -> Result<()> {
    let mut bundle = VmBundle::open(bundle_path)
        .with_context(|| format!("opening {}", bundle_path.display()))?;
    let Some(_run_lock) = bundle.try_lock()? else {
        bail!("\"{}\" is already running", bundle.config().name);
    };
    let runtime = bundle
        .runtime_paths()
        .context("creating the runtime folder")?;
    perp_vm::paths::ensure_private_dir(&runtime.dir)?;
    let _ = std::fs::remove_file(&runtime.engine_socket);
    std::fs::write(&runtime.pid_file, format!("{}\n", std::process::id()))?;

    let result = run_locked(&bundle, &runtime);
    if let Ok(Outcome {
        virtio_ready: true, ..
    }) = result
    {
        match bundle.finish_virtio_switch() {
            Ok(()) => log(
                "the disk is virtio from the next start: the VM can be suspended (if Windows does not start, perpctl set --nvme switches back)",
            ),
            Err(e) => log(format!("could not switch the disk to virtio: {e}")),
        }
    }
    if let Ok(Outcome {
        windows_installed: true,
        suspended: false,
        ..
    }) = result
    {
        // Still holding the run lock, so nothing can start the VM meanwhile.
        match bundle.finish_setup() {
            Ok(done) => log(format!(
                "setup finished: detached {} disc(s){}",
                done.discs_detached,
                if done.setup_disc_deleted {
                    " and deleted the setup disc"
                } else {
                    ""
                }
            )),
            Err(e) => log(format!("could not finish setup: {e}")),
        }
    }

    let _ = std::fs::remove_file(&runtime.engine_socket);
    let _ = std::fs::remove_file(&runtime.pid_file);
    let _ = std::fs::remove_file(&runtime.framebuffer);
    // The file-sharing account (its password hash) is only for this run.
    let _ = std::fs::remove_dir_all(runtime.dir.join("smb"));
    result.map(|_| ())
}

/// The Mac's clipboard, to share with Windows (none on other hosts, or
/// with `PERP_NO_CLIPBOARD` set).
fn host_clipboard() -> Option<Box<dyn perp_clipboard::LocalClipboard + Send>> {
    if std::env::var_os("PERP_NO_CLIPBOARD").is_some() {
        return None;
    }
    #[cfg(target_os = "macos")]
    return Some(Box::new(pasteboard::MacPasteboard));
    #[cfg(not(target_os = "macos"))]
    None
}

/// The file server for a run.
struct FileSharing {
    /// QEMU's `guestfwd` rule for the server.
    guestfwd: String,
    /// Starts `smbd` for each connection when QEMU connects to a socket
    /// rather than starting it; stopped when dropped.
    _listener: Option<perp_qemu::smb::SmbListener>,
    offer: agent::SharedFolders,
    /// Samba's RPC server, which lets Windows list the shares; stopped when
    /// dropped, at the end of the run.
    _rpc: Option<perp_qemu::smb::RpcDaemon>,
}

/// Sets up the file server for the VM's shared folders, if it has any and
/// Samba is installed. Problems are logged; the VM starts without them.
fn prepare_shared_folders(
    bundle: &VmBundle,
    runtime: &perp_vm::RuntimePaths,
    platform: &Platform,
    sandbox: Option<&std::path::Path>,
) -> Option<FileSharing> {
    use perp_qemu::smb;
    let folders = &bundle.config().sharing.folders;
    if folders.is_empty() {
        return None;
    }
    let Some(mut tools) = smb::SmbTools::discover() else {
        log("shared folders need Samba, which was not found: brew install samba");
        return None;
    };
    // Each smbd in its own sandbox: its folder and the shared folders.
    tools.sandbox = sandbox.map(Into::into);
    let shares: Vec<smb::Share> = folders
        .iter()
        .map(|f| smb::Share {
            name: f.name.clone(),
            path: f.path.clone().into(),
            read_only: f.read_only,
        })
        .filter(|s| {
            let ok = s.path.is_dir();
            if !ok {
                log(format!(
                    "not sharing {}: {} is not a folder",
                    s.name,
                    s.path.display()
                ));
            }
            ok
        })
        .collect();
    if shares.is_empty() {
        return None;
    }
    match smb::prepare(&tools, &runtime.dir.join("smb"), &shares) {
        Ok(server) => {
            log(format!(
                "sharing {} with Windows (Samba {})",
                shares
                    .iter()
                    .map(|s| format!("{} ({})", s.name, s.path.display()))
                    .collect::<Vec<_>>()
                    .join(", "),
                tools.smbd.display()
            ));
            let offer = agent::SharedFolders {
                server: smb::SERVER_ADDR.into(),
                user: server.user.clone(),
                password: server.password.clone(),
                folders: shares
                    .iter()
                    .map(|s| perp_proto::SharedFolder {
                        share: s.name.clone(),
                        label: format!("Mac {}", s.name),
                        read_only: s.read_only,
                    })
                    .collect(),
                locations: shares
                    .iter()
                    .map(|s| apps::ShareLocation {
                        share: s.name.clone(),
                        // As Mac paths will be resolved, to compare.
                        folder: std::fs::canonicalize(&s.path).unwrap_or_else(|_| s.path.clone()),
                    })
                    .collect(),
            };
            // Without it the shares still open by name; only browsing
            // \\10.0.2.4 in Explorer needs it.
            let rpc = match server.start_rpc() {
                Ok(rpc) => rpc,
                Err(e) => {
                    log(format!("Windows will not be able to list the shares: {e}"));
                    None
                }
            };
            // Our QEMU connects to the engine for each connection, and
            // the engine starts smbd: QEMU itself starts nothing.
            let (guestfwd, listener) = if platform.guestfwd_unix {
                match server.listen() {
                    Ok(l) => (server.guestfwd_unix(), Some(l)),
                    Err(e) => {
                        log(format!("shared folders are off: {e}"));
                        return None;
                    }
                }
            } else {
                (server.guestfwd(), None)
            };
            Some(FileSharing {
                guestfwd,
                _listener: listener,
                offer,
                _rpc: rpc,
            })
        }
        Err(e) => {
            log(format!("shared folders are off: {e}"));
            None
        }
    }
}

/// How a run ended.
struct Outcome {
    /// The guest tools spoke during the first boot: Windows is installed and
    /// the setup discs can go.
    windows_installed: bool,
    /// Saved to the bundle: the next start resumes it.
    suspended: bool,
    /// Moving to the virtio disk, Windows had viostor as a boot driver and
    /// shut itself down: it can boot from virtio now.
    virtio_ready: bool,
}

/// The boot driver Windows needs to start from a virtio disk.
const VIRTIO_BOOT_DRIVER: &str = "viostor";

/// How long saving or loading a VM's state may take (memory goes to disk
/// at a few GB/s on a Mac's SSD).
const SAVE_TIMEOUT: Duration = Duration::from_secs(600);

/// How long the guest tools may run without reporting viostor, while moving
/// to the virtio disk, before the log says why it may not come.
const VIOSTOR_HINT_AFTER: Duration = Duration::from_secs(300);

/// Why a VM cannot be suspended, if it cannot.
fn cannot_suspend(bundle: &VmBundle) -> Option<String> {
    match bundle.config().disk.interface {
        perp_vm::config::DiskInterface::Nvme => Some(
            "its disk is NVMe, which QEMU cannot save; move it to the virtio disk with perpctl set --fast-disk"
                .into(),
        ),
        perp_vm::config::DiskInterface::VirtioBlk => None,
    }
}

/// `link` (in the runtime folder, for QEMU's `file:` paths) → `target`.
fn link_state(link: &Path, target: &Path) -> std::io::Result<()> {
    let _ = std::fs::remove_file(link);
    std::os::unix::fs::symlink(target, link)
}

/// Starts saving the VM to the bundle. QEMU writes it in the background,
/// and [`poll_suspend`] finishes the job, so the engine answers requests
/// (status above all) in the meantime.
fn begin_suspend(sh: &mut Shared, bundle: &VmBundle, runtime: &perp_vm::RuntimePaths) {
    let partial = bundle.saved_state_path().with_extension("partial");
    let _ = std::fs::remove_file(&partial);
    let previous = sh.state;
    log("suspending: saving the VM's memory and devices");
    let begun = link_state(&runtime.saved_state_link, &partial)
        .map_err(|e| e.to_string())
        .and_then(|_| {
            sh.vm
                .begin_save(&runtime.saved_state_link, SAVE_TIMEOUT)
                .map_err(|e| e.to_string())
        });
    match begun {
        Ok(save) => {
            sh.state = VmState::Stopping;
            sh.suspend = Suspend::Saving(Saving {
                save,
                previous,
                started: Instant::now(),
                partial,
            });
        }
        Err(e) => {
            log(format!("could not suspend: {e}"));
            let _ = std::fs::remove_file(&runtime.saved_state_link);
            let _ = std::fs::remove_file(&partial);
            sh.suspend = Suspend::No;
        }
    }
}

/// Checks on a save [`begin_suspend`] started: once it is complete QEMU
/// quits; if it failed the VM runs on as it was.
fn poll_suspend(sh: &mut Shared, bundle: &VmBundle, runtime: &perp_vm::RuntimePaths) {
    let Suspend::Saving(saving) = &sh.suspend else {
        return;
    };
    let state = bundle.saved_state_path();
    let result = match sh.vm.poll_save(&saving.save) {
        Ok(false) => return,
        Ok(true) => std::fs::rename(&saving.partial, &state).map_err(|e| e.to_string()),
        Err(e) => Err(e.to_string()),
    };
    let _ = std::fs::remove_file(&runtime.saved_state_link);
    match result {
        Ok(()) => {
            let mb = std::fs::metadata(&state)
                .map(|m| m.len() / 1_000_000)
                .unwrap_or(0);
            log(format!(
                "suspended: saved {mb} MB in {:.1} s; the next start resumes it",
                saving.started.elapsed().as_secs_f64()
            ));
            sh.suspend = Suspend::Done;
            sh.vm.force_stop();
        }
        Err(e) => {
            log(format!("could not suspend: {e}"));
            let _ = std::fs::remove_file(&saving.partial);
            sh.state = saving.previous;
            sh.suspend = Suspend::No;
        }
    }
}

fn installer_started(sh: &mut Shared) {
    if let Some(t) = sh.install.as_mut() {
        t.installer_started = true;
    }
}

/// A save QEMU didn't finish (it quit or was stopped meanwhile) leaves no
/// state behind: the next start is a fresh one.
fn abandon_suspend(sh: &mut Shared, runtime: &perp_vm::RuntimePaths) {
    if let Suspend::Saving(saving) = &sh.suspend {
        log("suspend abandoned: QEMU stopped before the state was saved");
        let _ = std::fs::remove_file(&saving.partial);
        let _ = std::fs::remove_file(&runtime.saved_state_link);
        sh.suspend = Suspend::No;
    }
}

fn run_locked(bundle: &VmBundle, runtime: &perp_vm::RuntimePaths) -> Result<Outcome> {
    let tools = QemuTools::discover()?;
    let platform = Platform::detect();
    let name = bundle.config().name.clone();
    log(format!(
        "starting \"{name}\" with {} using {}",
        platform.accelerator,
        tools.qemu.display()
    ));
    if !tools.firmware.secure_boot_keys {
        log("note: firmware has no Secure Boot keys enrolled; Secure Boot will be off in Windows");
    }

    // What this QEMU can do (our build's patches).
    let version = perp_qemu::tools::qemu_version_text(&tools.qemu).unwrap_or_default();
    let shared_folders = prepare_shared_folders(
        bundle,
        runtime,
        &platform.with_qemu(&version),
        tools.sandbox.as_deref(),
    );
    let resuming = bundle.is_suspended();
    let options = perp_qemu::LaunchOptions {
        guestfwd: shared_folders
            .iter()
            .map(|sharing| sharing.guestfwd.clone())
            .collect(),
        incoming: resuming,
    };
    let mut vm = QemuVm::launch(bundle, &tools, &platform, runtime, &options)?;
    log(format!("QEMU running, pid {}", vm.pid()));
    if resuming {
        let state = bundle.saved_state_path();
        log("resuming from the saved state");
        let restored = link_state(&runtime.saved_state_link, &state)
            .map_err(|e| e.to_string())
            .and_then(|_| {
                vm.restore(&runtime.saved_state_link, SAVE_TIMEOUT)
                    .map_err(|e| e.to_string())
            });
        let _ = std::fs::remove_file(&runtime.saved_state_link);
        if let Err(e) = restored {
            vm.force_stop();
            bail!(
                "could not resume \"{name}\" from its saved state: {e}. To start it afresh instead, losing what was open in Windows: perpctl stop --force \"{name}\""
            );
        }
        // Windows writes to its disk from here on: the state is spent.
        std::fs::remove_file(&state).context("deleting the saved state")?;
        log("resumed where it left off");
    }

    let resizable = bundle.config().display.adapter == perp_vm::config::DisplayAdapter::VirtioGpu;
    let display = match Display::start(
        &runtime.display_socket,
        &runtime.framebuffer,
        resizable,
        log_string,
    ) {
        Ok(d) => Some(d),
        Err(e) => {
            log(format!("the app will not show the screen: {e}"));
            None
        }
    };

    let install_pending = bundle.config().setup.install_pending;
    let agent = Arc::new(AgentLink::start_with(
        runtime.agent_socket.clone(),
        log_string,
        agent::AgentOptions {
            clipboard: host_clipboard(),
            shared_folders: shared_folders.as_ref().map(|sharing| sharing.offer.clone()),
            display: display.as_ref().is_some_and(|d| d.resizable()),
        },
    ));
    let shared = Arc::new(Mutex::new(Shared {
        vm,
        state: VmState::Running,
        name,
        accelerator: format!("{}", platform.accelerator),
        started: Instant::now(),
        watching_installer_prompt: install_pending,
        agent: Arc::clone(&agent),
        display: display.clone(),
        usb: Vec::new(),
        usb_next: 1,
        cannot_suspend: cannot_suspend(bundle),
        suspend: Suspend::No,
        notice: None,
        ram: bundle.config().memory_mib << 20,
        balloon_actual: None,
        power_saving: false,
        // Not known after a resume: the install's progress was in the
        // earlier run.
        install: (install_pending && !resuming).then(|| InstallTracker::new(Instant::now())),
        control: Arc::default(),
        power_button_at: None,
    }));

    let listener = UnixListener::bind(&runtime.engine_socket)
        .with_context(|| format!("listening on {}", runtime.engine_socket.display()))?;
    listener.set_nonblocking(true)?;

    // SAFETY: the handler only stores to an atomic, which is signal-safe.
    unsafe {
        libc::signal(libc::SIGTERM, on_signal as *const () as libc::sighandler_t);
        libc::signal(libc::SIGINT, on_signal as *const () as libc::sighandler_t);
        libc::signal(libc::SIGHUP, libc::SIG_IGN);
    }

    // A resumed VM is past its boot: no installer prompt to answer.
    let prompt_until =
        (install_pending && !resuming).then(|| Instant::now() + INSTALLER_PROMPT_WINDOW);
    if resuming {
        lock(&shared).watching_installer_prompt = false;
    }
    // After a resume, greet the guest tools until they answer, then set
    // Windows' clock (it stood still while the VM was saved).
    let mut greet_until = resuming.then(|| Instant::now() + GREET_WINDOW);
    let mut next_greet = Instant::now();
    let mut console = ConsoleWatcher::new(bundle.logs_dir().join("serial.log"));
    let mut presses_left = 0u32;
    let mut next_press = Instant::now();
    let mut shutdown_deadline: Option<Instant> = None;
    let mut clock_check = (Instant::now(), SystemTime::now());
    let mut windows_installed = false;
    let switching_to_virtio = {
        let disk = &bundle.config().disk;
        disk.switch_to_virtio && disk.interface == perp_vm::config::DiskInterface::Nvme
    };
    if switching_to_virtio {
        log(
            "moving to the virtio disk: an extra empty virtio disk is attached so Windows installs its driver",
        );
    }
    // Some(false) until the guest tools report viostor, then Some(true).
    let mut viostor_seen = switching_to_virtio.then_some(false);
    let mut viostor_hint_at = Instant::now() + VIOSTOR_HINT_AFTER;
    let mut guest_powered_off = false;
    // The window size and scaling the guest tools were last told (none
    // since they last connected).
    let mut guest_display_size: Option<(u32, u32, u32)> = None;
    let mut next_disk_check = Instant::now();
    let mut next_install_check = Instant::now() + install::SCREEN_CHECK;
    let mut low_disk_armed = true;
    let mut balloon = memory::enabled().then(|| memory::Balloon::new(lock(&shared).ram));
    let mut next_memory_check = Instant::now();
    let power_profile = bundle.config().power;
    let mut next_power_check = Instant::now();
    // Lives as long as the engine: caffeinate watches this process.
    let _awake = match (power_profile, power::keep_awake()) {
        (perp_vm::config::PowerProfile::Performance, Some(Ok(child))) => {
            log("power: keeping the Mac awake while the VM runs (performance profile)");
            Some(child)
        }
        (perp_vm::config::PowerProfile::Performance, Some(Err(e))) => {
            log(format!("power: could not keep the Mac awake: {e}"));
            None
        }
        _ => None,
    };

    loop {
        match listener.accept() {
            Ok((stream, _)) => {
                let _ = stream.set_nonblocking(false);
                let shared = Arc::clone(&shared);
                let control = Arc::clone(&lock(&shared).control);
                let root = bundle.root().to_path_buf();
                std::thread::spawn(move || serve_client(stream, &shared, &control, &root));
            }
            Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {}
            Err(e) => log(format!("accept failed: {e}")),
        }

        {
            let mut sh = lock(&shared);
            if let Some(status) = sh.vm.try_wait() {
                log(format!("QEMU exited ({status})"));
                break;
            }
            while let Ok(Some(ev)) = sh.vm.next_event(Duration::from_millis(1)) {
                log(format!("event {} {}", ev.name, ev.data));
                match ev.name.as_str() {
                    // Saving stops the VM itself; the state stays Stopping.
                    _ if matches!(sh.suspend, Suspend::Saving(_)) => {}
                    "STOP" => sh.state = VmState::Paused,
                    "RESUME" => {
                        sh.state = VmState::Running;
                        sh.notice = None;
                        sync_guest_clock(&sh.agent, "resumed");
                    }
                    "POWERDOWN" | "SHUTDOWN" => {
                        sh.state = VmState::Stopping;
                        // Windows turned itself off (not QEMU quitting).
                        if ev.name == "SHUTDOWN" && ev.data["guest"] == true {
                            guest_powered_off = true;
                        }
                    }
                    // Windows closed the guest tools port (tools stopped, or
                    // Windows is restarting).
                    "BALLOON_CHANGE" => sh.balloon_actual = ev.data["actual"].as_u64(),
                    // Windows restarting itself (not the user's Reset).
                    "RESET" if ev.data["guest"] == true => {
                        if let Some(t) = sh.install.as_mut().filter(|t| t.installer_started) {
                            t.restarted();
                            let p = t.progress();
                            log(format!(
                                "setup: Windows restarted ({} so far, {} min in): {}",
                                p.restarts,
                                p.elapsed_secs / 60,
                                p.phase.describe()
                            ));
                        }
                    }
                    "VSERPORT_CHANGE"
                        if ev.data["id"] == perp_qemu::args::AGENT_PORT_ID
                            && ev.data["open"] == false =>
                    {
                        sh.agent.guest_port_closed();
                    }
                    _ => {}
                }
            }

            match sh.suspend {
                Suspend::Requested => begin_suspend(&mut sh, bundle, runtime),
                Suspend::Saving(_) => poll_suspend(&mut sh, bundle, runtime),
                Suspend::No | Suspend::Done => {}
            }

            if let Some(until) = prompt_until.filter(|_| sh.watching_installer_prompt) {
                let now = Instant::now();
                match console.poll_any(&[console::INSTALLER_PROMPT, console::DISC_BOOT_STARTED]) {
                    Some(console::INSTALLER_PROMPT) => {
                        log("installer prompt on the console: pressing a key");
                        presses_left = PROMPT_PRESSES;
                        installer_started(&mut sh);
                    }
                    Some(_) => {
                        log("installer disc starting: pressing a key for its prompt");
                        presses_left = PROMPT_PRESSES;
                        installer_started(&mut sh);
                    }
                    None => {}
                }
                if presses_left > 0 && now >= next_press {
                    let _ = sh.vm.send_key("ret");
                    presses_left -= 1;
                    next_press = now + PROMPT_PRESS_INTERVAL;
                }
                if now >= until && presses_left == 0 {
                    sh.watching_installer_prompt = false;
                    log("first boot: stopped watching for the installer prompt");
                    // Seen or not, the installer is running by now.
                    installer_started(&mut sh);
                }
            }
        }

        if install_pending && !windows_installed && agent.state().connected {
            windows_installed = true;
            log(
                "guest tools connected: Windows is installed; the setup discs go when the VM stops",
            );
            let mut sh = lock(&shared);
            sh.watching_installer_prompt = false;
            if let Some(t) = sh.install.take() {
                log(format!(
                    "setup: done in {} min, {} restarts",
                    t.started.elapsed().as_secs() / 60,
                    t.restarts
                ));
            }
        }

        if let Some(d) = display.as_ref().filter(|d| d.resizable()) {
            d.tick(log_string);
            // viogpudo offers the window's size as a mode; the guest tools
            // switch Windows to it (they run once someone is logged in).
            if !agent.has(feature::DISPLAY) {
                guest_display_size = None;
            } else if let Some((width, height, scale_percent)) = d.wanted_display()
                && guest_display_size != Some((width, height, scale_percent))
            {
                guest_display_size = Some((width, height, scale_percent));
                let _ = agent.send(&Message::SetDisplay {
                    width,
                    height,
                    scale_percent,
                });
            }
        }

        if viostor_seen == Some(false) {
            let a = agent.state();
            if a.boot_drivers.iter().any(|d| d == VIRTIO_BOOT_DRIVER) {
                viostor_seen = Some(true);
                log(
                    "Windows has the virtio disk driver: shut Windows down and the disk switches to virtio",
                );
            } else if a.connected && Instant::now() >= viostor_hint_at {
                viostor_hint_at = Instant::now() + VIOSTOR_HINT_AFTER;
                log(
                    "still waiting for Windows to install viostor for the extra disk; it needs the virtio-win drivers (perpctl create --drivers) and guest tools that report boot drivers",
                );
            }
        }

        if let Some(until) = greet_until {
            let now = Instant::now();
            if agent.state().connected {
                greet_until = None;
                sync_guest_clock(&agent, "resumed from the saved state");
            } else if now >= until {
                greet_until = None;
                log("the guest tools did not answer after resuming");
            } else if now >= next_greet {
                agent.greet();
                next_greet = now + Duration::from_secs(2);
            }
        }

        if Instant::now() >= next_install_check {
            next_install_check = Instant::now() + install::SCREEN_CHECK;
            let mut sh = lock(&shared);
            if sh.install.is_some() {
                let screen = (sh.state == VmState::Running && !sh.suspend.busy())
                    .then(|| sh.vm.screen_pixels())
                    .and_then(Result::ok)
                    .map(|pixels| install::fingerprint(&pixels));
                if let Some(t) = sh.install.as_mut()
                    && let Some(verdict) = t.look(screen, Instant::now())
                {
                    match verdict {
                        Some(stuck) => log(format!("setup: {}", stuck.describe())),
                        None => log("setup: moving again"),
                    }
                }
            }
        }

        if Instant::now() >= next_disk_check {
            next_disk_check = Instant::now() + DISK_CHECK_INTERVAL;
            if let Some(free) = perp_vm::paths::free_space(bundle.root()) {
                let mut sh = lock(&shared);
                match low_disk(free, low_disk_armed, sh.state) {
                    LowDisk::Pause => {
                        low_disk_armed = false;
                        let notice = format!(
                            "paused: only {} left on the Mac's disk. Free some space, then resume.",
                            perp_vm::size::format_size(free)
                        );
                        log(&notice);
                        match sh.vm.pause() {
                            Ok(()) => {
                                sh.state = VmState::Paused;
                                sh.notice = Some(notice);
                            }
                            Err(e) => log(format!("could not pause: {e}")),
                        }
                    }
                    LowDisk::Rearm => {
                        low_disk_armed = true;
                        sh.notice = None;
                    }
                    LowDisk::Nothing => {}
                }
            }
        }

        if power_profile == perp_vm::config::PowerProfile::Battery
            && Instant::now() >= next_power_check
        {
            next_power_check = Instant::now() + power::CHECK_INTERVAL;
            let want = power::wants_background(power_profile, power::source());
            let mut sh = lock(&shared);
            if want != sh.power_saving {
                match power::set_background(sh.vm.pid(), want) {
                    Ok(()) => {
                        sh.power_saving = want;
                        log(if want {
                            "power: on battery: Windows runs on the efficiency cores to save it"
                        } else {
                            "power: on the power adapter: Windows runs at full speed"
                        });
                    }
                    Err(e) => log(format!("power: could not change QEMU's priority: {e}")),
                }
            }
        }

        if let Some(b) = balloon.as_mut()
            && Instant::now() >= next_memory_check
        {
            next_memory_check = Instant::now() + memory::CHECK_INTERVAL;
            let mut sh = lock(&shared);
            if sh.state == VmState::Running
                && !sh.suspend.busy()
                && let Some(pressure) = memory::host_pressure()
                && let Some(target) = b.update(pressure, Instant::now())
            {
                let size = perp_vm::size::format_size;
                log(if target < sh.ram {
                    format!(
                        "memory: the Mac is short of memory ({}): asking Windows to keep {} of its {}",
                        format!("{pressure:?}").to_lowercase(),
                        size(target),
                        size(sh.ram)
                    )
                } else {
                    format!(
                        "memory: the Mac has memory again: Windows may use all {}",
                        size(target)
                    )
                });
                match sh.vm.set_balloon_target(target) {
                    Ok(true) => {}
                    Ok(false) => log("memory: Windows has no balloon driver running"),
                    Err(e) => log(format!("memory: could not set the balloon: {e}")),
                }
            }
        }

        let (then_mono, then_wall) = clock_check;
        if let Ok(wall) = SystemTime::now().duration_since(then_wall)
            && wall.saturating_sub(then_mono.elapsed()) > CLOCK_JUMP
        {
            sync_guest_clock(&agent, "the Mac woke from sleep");
        }
        clock_check = (Instant::now(), SystemTime::now());

        if SIGNALLED.load(Ordering::SeqCst) && shutdown_deadline.is_none() {
            let mut sh = lock(&shared);
            if sh.suspend.busy() {
                // Let the save finish: QEMU quits when it is done.
                log("asked to stop while suspending: finishing the save first");
                shutdown_deadline = Some(Instant::now() + SAVE_TIMEOUT + SHUTDOWN_GRACE);
                continue;
            }
            log("asked to stop: shutting Windows down");
            sh.state = VmState::Stopping;
            if let Err(e) = clean_shutdown(&mut sh, false) {
                log(format!("clean shutdown failed: {e}"));
            }
            shutdown_deadline = Some(Instant::now() + SHUTDOWN_GRACE);
        }
        press_power_button_if_due(&mut lock(&shared));
        if shutdown_deadline.is_some_and(|d| Instant::now() >= d) {
            log("guest did not shut down in time: forcing it off");
            lock(&shared).vm.force_stop();
        }

        std::thread::sleep(Duration::from_millis(50));
    }
    agent.stop();
    if let Some(d) = &display {
        d.stop();
    }
    let mut sh = lock(&shared);
    abandon_suspend(&mut sh, runtime);
    sh.state = VmState::Stopped;
    let suspended = matches!(sh.suspend, Suspend::Done);
    if viostor_seen == Some(true) && !guest_powered_off {
        log(
            "the disk stays NVMe until Windows shuts itself down with the virtio disk driver installed",
        );
    }
    Ok(Outcome {
        windows_installed,
        suspended,
        virtio_ready: viostor_seen == Some(true) && guest_powered_off && !suspended,
    })
}

#[derive(Debug, PartialEq, Eq)]
enum LowDisk {
    Pause,
    Rearm,
    Nothing,
}

/// What to do with `free` bytes left: pause a running VM once per
/// shortage, and arm again once space is back.
fn low_disk(free: u64, armed: bool, state: VmState) -> LowDisk {
    if armed && free < LOW_DISK && state == VmState::Running {
        LowDisk::Pause
    } else if !armed && free > LOW_DISK_REARM {
        LowDisk::Rearm
    } else {
        LowDisk::Nothing
    }
}

/// Sets the guest's clock from the Mac's, when the guest tools can.
fn sync_guest_clock(agent: &AgentLink, why: &str) {
    if !agent.has(feature::TIME_SYNC) {
        return;
    }
    let unix_ms = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as i64)
        .unwrap_or(0);
    if agent.send(&Message::TimeSync { unix_ms }).is_ok() {
        log(format!("synced the guest clock ({why})"));
    }
}

/// Clean shutdown or restart: through the guest tools when they run,
/// otherwise the power button (which cannot restart).
fn clean_shutdown(sh: &mut Shared, reboot: bool) -> Result<(), ApiError> {
    if sh.agent.has(feature::SHUTDOWN) {
        let mode = if reboot {
            ShutdownMode::Reboot
        } else {
            ShutdownMode::PowerOff
        };
        sh.agent
            .request_shutdown(mode)
            .map_err(|e| ApiError::new("guest", e))?;
        if !reboot {
            sh.power_button_at = Some(Instant::now() + GUEST_SHUTDOWN_WAIT);
        }
        return Ok(());
    }
    if reboot {
        return Err(ApiError::new(
            "needs_guest_tools",
            "restarting cleanly needs the guest tools; use reset for a hard restart",
        ));
    }
    if sh.state == VmState::Paused {
        sh.vm
            .resume()
            .map_err(|e| ApiError::new("engine", e.to_string()))?;
    }
    sh.vm
        .power_button()
        .map_err(|e| ApiError::new("engine", e.to_string()))
}

/// The guest tools were asked to shut Windows down and have not said it
/// started (Windows refused, or the tools hung): the power button does it.
fn press_power_button_if_due(sh: &mut Shared) {
    if sh.power_button_at.is_none_or(|t| Instant::now() < t) {
        return;
    }
    sh.power_button_at = None;
    if sh.agent.state().shutdown_started || sh.state != VmState::Stopping {
        return;
    }
    log("the guest tools did not start the shutdown: pressing the power button");
    if let Err(e) = sh.vm.power_button() {
        log(format!("could not press the power button: {e}"));
    }
}

fn guest_status(agent: &AgentLink) -> Option<GuestStatus> {
    let a = agent.state();
    (a.connected || a.software.is_some()).then_some(GuestStatus {
        connected: a.connected,
        tools: a.software,
        features: a.features,
        os_name: a.os_name,
        os_version: a.os_version,
        os_build: a.os_build,
        hostname: a.hostname,
        ip_addresses: a.ip_addresses,
        boot_drivers: a.boot_drivers,
        display_mode: a.display_mode.map(|(w, h, _)| [w, h]),
        display_scale: a.display_mode.map(|(_, _, scale)| scale),
        tools_digest: a.tools_digest,
        shared_folders: a
            .shared_folders
            .into_iter()
            .map(|m| perp_engine_api::SharedFolderStatus {
                share: m.share,
                drive: m.drive,
                error: m.error,
            })
            .collect(),
    })
}

fn set_display_size(
    sh: &Shared,
    width: u32,
    height: u32,
    scale_percent: Option<u32>,
) -> Result<Value, ApiError> {
    let Some(display) = &sh.display else {
        return Err(ApiError::new(
            "no_display",
            "the engine is not showing this VM's screen",
        ));
    };
    let (width, height, scale_percent) =
        display.want_size(width, height, scale_percent.unwrap_or(100))?;
    to_value(perp_engine_api::DisplaySize {
        width,
        height,
        scale_percent,
    })
}

/// Requests that make sense while the VM's state is being written: the
/// rest would change the VM under the save (or wait for it).
fn answers_while_suspending(req: &Request) -> bool {
    matches!(req, Request::Hello | Request::Status | Request::ForceStop)
}

/// One client's connection. An AI agent's (after `AgentBegin`) is checked
/// against what the owner allowed; anyone else's input makes the agent's
/// wait (see [`control`]).
fn serve_client(
    stream: std::os::unix::net::UnixStream,
    shared: &Mutex<Shared>,
    control: &control::Control,
    root: &Path,
) {
    let mut session: Option<u64> = None;
    let _ = serve_connection(stream, |req| match (&req, session) {
        (Request::AgentBegin { client }, None) => {
            // What the owner allows now, not when the VM started.
            let allowed = VmBundle::open(root)
                .map(|b| b.config().agent_control.clone())
                .unwrap_or_default();
            session = Some(control.begin(client, allowed)?);
            to_value(control.session())
        }
        (_, Some(id)) => {
            control.check(id, &req)?;
            handle(shared, req)
        }
        (Request::AgentStop, None) => {
            control.stop();
            Ok(Value::Null)
        }
        (Request::AgentAllow, None) => {
            control.allow();
            Ok(Value::Null)
        }
        (_, None) => {
            control.person_used(&req);
            handle(shared, req)
        }
    });
    if let Some(id) = session {
        control.end(id);
    }
}

fn handle(shared: &Mutex<Shared>, req: Request) -> Result<Value, ApiError> {
    let mut sh = lock(shared);
    if sh.suspend.busy() && !answers_while_suspending(&req) {
        return Err(ApiError::new(
            "busy",
            "the VM is being suspended; it stops once its state is saved",
        ));
    }
    let err = |e: perp_qemu::VmError| ApiError::new("engine", e.to_string());
    match req {
        Request::Hello => to_value(HelloResult {
            api_version: API_VERSION,
            engine: "qemu".into(),
            engine_version: env!("CARGO_PKG_VERSION").into(),
        }),
        Request::Status => to_value(Status {
            name: sh.name.clone(),
            state: sh.state,
            engine_pid: std::process::id(),
            hypervisor_pid: sh.vm.pid(),
            accelerator: sh.accelerator.clone(),
            uptime_secs: sh.started.elapsed().as_secs(),
            watching_installer_prompt: sh.watching_installer_prompt,
            notice: sh.notice.clone(),
            power_saving: sh.power_saving,
            memory_returned: sh
                .balloon_actual
                .map(|actual| sh.ram.saturating_sub(actual))
                .filter(|&r| r > 0),
            install: sh.install.as_ref().map(InstallTracker::progress),
            guest: guest_status(&sh.agent),
            display: sh.display.as_ref().map(|d| d.status()),
            agent: sh.control.session(),
            agents_stopped: sh.control.stopped(),
        }),
        // Answered per connection, in serve_client.
        Request::AgentBegin { .. } | Request::AgentStop | Request::AgentAllow => Err(
            ApiError::new("invalid", "agent sessions are per connection"),
        ),
        Request::Pause => {
            sh.vm.pause().map_err(err)?;
            sh.state = VmState::Paused;
            Ok(Value::Null)
        }
        Request::Resume => {
            sh.vm.resume().map_err(err)?;
            sh.state = VmState::Running;
            Ok(Value::Null)
        }
        Request::PowerButton => {
            if sh.state == VmState::Paused {
                sh.vm.resume().map_err(err)?;
            }
            sh.vm.power_button().map_err(err)?;
            sh.state = VmState::Stopping;
            Ok(Value::Null)
        }
        Request::Shutdown { reboot } => {
            clean_shutdown(&mut sh, reboot)?;
            if !reboot {
                sh.state = VmState::Stopping;
            }
            Ok(Value::Null)
        }
        Request::Reset => {
            sh.vm.reset().map_err(err)?;
            Ok(Value::Null)
        }
        Request::ForceStop => {
            sh.state = VmState::Stopping;
            sh.vm.force_stop();
            Ok(Value::Null)
        }
        Request::SendKey { qcode } => {
            sh.vm.send_key(&qcode).map_err(err)?;
            Ok(Value::Null)
        }
        Request::Input { events } => {
            let Some(display) = sh.display.clone() else {
                return Err(ApiError::new(
                    "no_display",
                    "this VM has no screen for the app",
                ));
            };
            // Input does not need the VM; let status and other requests in.
            drop(sh);
            display.input(&events)?;
            Ok(Value::Null)
        }
        Request::Screenshot { path } => {
            if !Path::new(&path).is_absolute() {
                return Err(ApiError::new(
                    "invalid",
                    "the screenshot path must be absolute",
                ));
            }
            let format = sh.vm.screenshot(Path::new(&path)).map_err(err)?;
            to_value(perp_engine_api::Screenshot {
                format: format.into(),
            })
        }
        Request::Suspend => {
            if let Some(why) = &sh.cannot_suspend {
                return Err(ApiError::new(
                    "unsupported",
                    format!("this VM cannot be suspended: {why}"),
                ));
            }
            if sh.state == VmState::Stopping || !matches!(sh.suspend, Suspend::No) {
                return Err(ApiError::new("invalid", "the VM is already stopping"));
            }
            sh.suspend = Suspend::Requested;
            Ok(Value::Null)
        }
        Request::UsbDevices => {
            let devices = sh.vm.usb_host_devices().map_err(err)?;
            let devices = devices
                .into_iter()
                .map(|d| perp_engine_api::UsbDevice {
                    attached: sh
                        .usb
                        .iter()
                        .find(|a| usb_target(a).matches(&d))
                        .map(|a| a.id.clone()),
                    bus: d.bus,
                    address: d.address,
                    port: d.port,
                    speed: d.speed,
                    class: d.class,
                    vendor_id: d.vendor_id,
                    product_id: d.product_id,
                    name: d.name,
                })
                .collect();
            to_value(perp_engine_api::UsbDevices {
                devices,
                attached: sh.usb.clone(),
            })
        }
        Request::UsbAttach {
            vendor_id,
            product_id,
            bus,
            address,
        } => {
            let target = perp_qemu::usb::Target {
                vendor_id,
                product_id,
                bus,
                address,
            };
            if let Some(a) = sh.usb.iter().find(|a| {
                let t = usb_target(a);
                t.vendor_id == vendor_id
                    && t.product_id == product_id
                    && (t.bus.is_none() || bus.is_none() || (t.bus, t.address) == (bus, address))
            }) {
                return Err(ApiError::new(
                    "invalid",
                    format!("the VM already has this device ({})", a.id),
                ));
            }
            let name = sh
                .vm
                .usb_host_devices()
                .ok()
                .and_then(|d| d.into_iter().find(|d| target.matches(d)))
                .and_then(|d| d.name);
            let id = format!("usb{}", sh.usb_next);
            sh.usb_next += 1;
            sh.vm.usb_attach(&id, &target).map_err(err)?;
            log(format!(
                "gave the VM USB device {vendor_id:04x}:{product_id:04x}{} as {id}",
                name.as_deref()
                    .map(|n| format!(" ({n})"))
                    .unwrap_or_default()
            ));
            let attachment = perp_engine_api::UsbAttachment {
                id,
                vendor_id,
                product_id,
                bus,
                address,
                name,
            };
            sh.usb.push(attachment.clone());
            to_value(attachment)
        }
        Request::UsbDetach { id } => {
            let Some(i) = sh.usb.iter().position(|a| a.id == id) else {
                return Err(ApiError::new(
                    "invalid",
                    format!("no USB device {id} in this VM"),
                ));
            };
            sh.vm.usb_detach(&id).map_err(err)?;
            let a = sh.usb.remove(i);
            log(format!(
                "gave USB device {:04x}:{:04x} back to the Mac",
                a.vendor_id, a.product_id
            ));
            Ok(Value::Null)
        }
        Request::SetDisplaySize {
            width,
            height,
            scale_percent,
        } => set_display_size(&sh, width, height, scale_percent),
        Request::UpdateGuestTools { dir } => {
            let files = read_guest_tools(Path::new(&dir))?;
            let agent = Arc::clone(&sh.agent);
            // Sending and installing takes seconds: let status in meanwhile.
            drop(sh);
            update_guest_tools(&agent, &files)
        }
        Request::ListApps => {
            let agent = Arc::clone(&sh.agent);
            // PowerShell in Windows takes a moment: not under the lock.
            drop(sh);
            let apps = agent.list_apps(APPS_WAIT).map_err(apps_error)?;
            to_value(perp_engine_api::WindowsApps {
                apps: apps
                    .into_iter()
                    .map(|a| perp_engine_api::WindowsApp {
                        name: a.name,
                        id: a.id,
                    })
                    .collect(),
            })
        }
        Request::Open { app, paths } => {
            let agent = Arc::clone(&sh.agent);
            drop(sh);
            open_in_windows(&agent, app, paths)
        }
        Request::TypeText { text } => {
            let chars = text.chars().count();
            if chars > MAX_TYPED {
                return Err(ApiError::new(
                    "invalid",
                    format!("at most {MAX_TYPED} characters at a time"),
                ));
            }
            let agent = Arc::clone(&sh.agent);
            // Typing takes a while: let status in meanwhile.
            drop(sh);
            let wait = INPUT_WAIT + TYPE_WAIT_PER_CHAR * chars as u32;
            agent.type_text(text, wait).map_err(apps_error)?;
            Ok(Value::Null)
        }
        Request::PressKeys { keys } => {
            if let Some(bad) = keys
                .iter()
                .find(|k| !perp_proto::is_key_name(&k.to_ascii_lowercase()))
            {
                return Err(ApiError::new("invalid", format!("no key called \"{bad}\"")));
            }
            if keys.is_empty() || keys.len() > 6 {
                return Err(ApiError::new("invalid", "one to six keys"));
            }
            let agent = Arc::clone(&sh.agent);
            drop(sh);
            agent.press_keys(keys, INPUT_WAIT).map_err(apps_error)?;
            Ok(Value::Null)
        }
        Request::ListWindows => {
            let agent = Arc::clone(&sh.agent);
            drop(sh);
            let windows = agent.list_windows(INPUT_WAIT).map_err(apps_error)?;
            to_value(perp_engine_api::WindowsWindows {
                windows: windows
                    .into_iter()
                    .map(|w| perp_engine_api::WindowsWindow {
                        handle: w.handle,
                        title: w.title,
                        process: w.process,
                        pid: w.pid,
                        x: w.x,
                        y: w.y,
                        width: w.width,
                        height: w.height,
                        focused: w.focused,
                        minimized: w.minimized,
                    })
                    .collect(),
            })
        }
        Request::FocusWindow { handle } => {
            let agent = Arc::clone(&sh.agent);
            drop(sh);
            agent.focus_window(handle, INPUT_WAIT).map_err(apps_error)?;
            Ok(Value::Null)
        }
        Request::WaitScreenSettled {
            quiet_ms,
            timeout_ms,
        } => {
            let Some(display) = sh.display.clone() else {
                return Err(ApiError::new(
                    "no_display",
                    "this VM has no screen to watch",
                ));
            };
            drop(sh);
            let quiet = Duration::from_millis(u64::from(quiet_ms.clamp(50, 10_000)));
            let timeout = Duration::from_millis(u64::from(timeout_ms.min(60_000)));
            let (settled, waited) = display.wait_settled(quiet, timeout);
            to_value(perp_engine_api::ScreenSettled {
                settled,
                waited_ms: waited.as_millis() as u64,
            })
        }
    }
}

/// The most characters [`Request::TypeText`] types at once.
const MAX_TYPED: usize = 20_000;

/// How long keys and windows may take in Windows, and typing on top of
/// [`TYPE_WAIT_PER_CHAR`] (the guest tools type a character at a time,
/// once the window has taken the one before: dozens a second, about ten
/// for characters not on Windows' keyboard layout).
const INPUT_WAIT: Duration = Duration::from_secs(120);
const TYPE_WAIT_PER_CHAR: Duration = Duration::from_millis(150);

/// How long Windows may take to list or open apps (PowerShell's first
/// start after a sign-in can take seconds).
const APPS_WAIT: Duration = Duration::from_secs(30);

fn apps_error(e: agent::AppsError) -> ApiError {
    use agent::AppsError;
    let code = match &e {
        AppsError::NotConnected => "no_tools",
        AppsError::Unsupported(_) => "unsupported",
        AppsError::NoUser => "no_user",
        AppsError::Path(_) => "not_shared",
        AppsError::Failed(_) => "failed",
        AppsError::NoAnswer => "no_answer",
    };
    ApiError::new(code, e.to_string())
}

fn open_in_windows(
    agent: &AgentLink,
    app: Option<String>,
    paths: Vec<String>,
) -> Result<Value, ApiError> {
    use perp_proto::OpenTarget;
    match (app, paths.is_empty()) {
        (Some(id), true) => {
            log(format!("opening {id} in Windows"));
            agent
                .open(OpenTarget::App { id }, APPS_WAIT)
                .map_err(apps_error)?;
            to_value(perp_engine_api::Opened {
                windows_paths: Vec::new(),
            })
        }
        (None, false) => {
            // Every path first: nothing opens if one cannot.
            let mut windows_paths = Vec::new();
            for p in &paths {
                let p = Path::new(p);
                if !p.is_absolute() {
                    return Err(ApiError::new(
                        "invalid",
                        format!("{} is not an absolute path", p.display()),
                    ));
                }
                windows_paths.push(agent.windows_path(p).map_err(apps_error)?);
            }
            for path in &windows_paths {
                log(format!("opening {path} in Windows"));
                agent
                    .open(OpenTarget::Path { path: path.clone() }, APPS_WAIT)
                    .map_err(apps_error)?;
            }
            to_value(perp_engine_api::Opened { windows_paths })
        }
        _ => Err(ApiError::new(
            "invalid",
            "open takes either an app or paths",
        )),
    }
}

/// How long Windows may take to install new guest tools.
const TOOLS_UPDATE_WAIT: Duration = Duration::from_secs(45);

/// The guest tools files in `dir`, by name.
fn read_guest_tools(dir: &Path) -> Result<Vec<(String, Vec<u8>)>, ApiError> {
    if !dir.is_absolute() {
        return Err(ApiError::new(
            "invalid",
            "the guest tools folder must be an absolute path",
        ));
    }
    perp_proto::TOOLS_FILES
        .iter()
        .map(|name| {
            let data = std::fs::read(dir.join(name)).map_err(|e| {
                ApiError::new(
                    "invalid",
                    format!("reading {}: {e}", dir.join(name).display()),
                )
            })?;
            if data.len() > perp_proto::MAX_PAYLOAD {
                return Err(ApiError::new("invalid", format!("{name} is too large")));
            }
            Ok((name.to_string(), data))
        })
        .collect()
}

fn update_guest_tools(agent: &AgentLink, files: &[(String, Vec<u8>)]) -> Result<Value, ApiError> {
    use agent::UpdateError;
    let version = env!("CARGO_PKG_VERSION");
    log(format!("guest tools: sending version {version} to Windows"));
    agent
        .update_tools(files, version, TOOLS_UPDATE_WAIT)
        .map_err(|e| {
            let code = match e {
                UpdateError::NotConnected => "no_tools",
                UpdateError::Unsupported => "unsupported",
                UpdateError::Failed(_) => "failed",
                UpdateError::NoAnswer => "no_answer",
            };
            ApiError::new(code, e.to_string())
        })?;
    let digest = perp_proto::tools_digest(|name| {
        files
            .iter()
            .find(|(n, _)| n == name)
            .map(|(_, data)| data.clone())
    });
    to_value(perp_engine_api::GuestToolsUpdated { digest })
}

fn usb_target(a: &perp_engine_api::UsbAttachment) -> perp_qemu::usb::Target {
    perp_qemu::usb::Target {
        vendor_id: a.vendor_id,
        product_id: a.product_id,
        bus: a.bus,
        address: a.address,
    }
}

fn to_value<T: serde::Serialize>(v: T) -> Result<Value, ApiError> {
    serde_json::to_value(v).map_err(|e| ApiError::new("internal", e.to_string()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pauses_once_per_disk_shortage() {
        const GIB: u64 = 1 << 30;
        // Plenty of space: nothing.
        assert_eq!(low_disk(50 * GIB, true, VmState::Running), LowDisk::Nothing);
        // Running low: pause, but only a running VM.
        assert_eq!(low_disk(GIB, true, VmState::Running), LowDisk::Pause);
        assert_eq!(low_disk(GIB, true, VmState::Paused), LowDisk::Nothing);
        assert_eq!(low_disk(GIB, true, VmState::Stopping), LowDisk::Nothing);
        // Resumed by the user while still low: left alone.
        assert_eq!(low_disk(GIB, false, VmState::Running), LowDisk::Nothing);
        assert_eq!(
            low_disk(5 * GIB / 2, false, VmState::Running),
            LowDisk::Nothing
        );
        // Space back: armed again.
        assert_eq!(low_disk(4 * GIB, false, VmState::Running), LowDisk::Rearm);
    }
}
