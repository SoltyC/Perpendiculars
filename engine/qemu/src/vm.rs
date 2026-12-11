// Copyright 2026 The Perpendiculars Authors
// SPDX-License-Identifier: Apache-2.0

//! Runs one VM under QEMU: firmware variables, software TPM, QEMU, QMP.

use std::fs::{File, OpenOptions};
use std::io::{self, Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, ExitStatus, Stdio};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use perp_vm::{RuntimePaths, VmBundle};
use serde_json::json;

use crate::args::{self, LaunchSpec};
use crate::platform::Platform;
use crate::qmp::{Event, Qmp, QmpError};
use crate::tools::QemuTools;

#[derive(Debug, thiserror::Error)]
pub enum VmError {
    #[error("{what} not found at {path}")]
    Missing { what: &'static str, path: PathBuf },
    #[error("this VM needs a TPM but swtpm is not installed (on a Mac: brew install swtpm)")]
    SwtpmNotFound,
    #[error("swtpm did not start:\n{log}")]
    SwtpmFailed { log: String },
    #[error("QEMU exited during start-up ({status}):\n{log}")]
    QemuFailed { status: String, log: String },
    #[error(transparent)]
    Qmp(#[from] QmpError),
    #[error("{context}: {source}")]
    Io { context: String, source: io::Error },
}

fn io_ctx(context: impl Into<String>) -> impl FnOnce(io::Error) -> VmError {
    let context = context.into();
    move |source| VmError::Io { context, source }
}

/// QEMU's run state, from `query-status`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RunState {
    Running,
    Paused,
    Shutdown,
    Other(String),
}

impl RunState {
    fn from_qmp(status: &str) -> Self {
        match status {
            "running" => Self::Running,
            "paused" | "suspended" => Self::Paused,
            "shutdown" => Self::Shutdown,
            other => Self::Other(other.to_string()),
        }
    }
}

/// Extras the engine adds to a launch.
#[derive(Debug, Clone, Default)]
pub struct LaunchOptions {
    /// `guestfwd=` rules for the user-mode network (see [`crate::smb`]).
    pub guestfwd: Vec<String>,
    /// Start waiting for a saved state ([`QemuVm::restore`]) instead of
    /// booting.
    pub incoming: bool,
}

pub struct QemuVm {
    qemu: Child,
    swtpm: Option<Child>,
    qmp: Qmp,
    qemu_log: PathBuf,
    /// QEMU's own temporary folder (`TMPDIR`), where it writes screen
    /// dumps: its sandbox lets it write nowhere else.
    dumps: PathBuf,
}

impl QemuVm {
    /// Starts the VM. The caller must hold the bundle's run lock.
    pub fn launch(
        bundle: &VmBundle,
        tools: &QemuTools,
        platform: &Platform,
        runtime: &RuntimePaths,
        options: &LaunchOptions,
    ) -> Result<Self, VmError> {
        let cfg = bundle.config();
        perp_vm::paths::ensure_private_dir(&runtime.dir)
            .map_err(io_ctx(format!("creating {}", runtime.dir.display())))?;
        // QEMU names its sockets as the kernel sees them (`/var` is
        // `/private/var` on a Mac), as its sandbox profile does.
        let runtime = &match std::fs::canonicalize(&runtime.dir) {
            Ok(dir) => RuntimePaths::under(dir),
            Err(_) => runtime.clone(),
        };
        std::fs::create_dir_all(qemu_tmp(runtime))
            .map_err(io_ctx(format!("creating {}", qemu_tmp(runtime).display())))?;
        for sock in [
            &runtime.qmp_socket,
            &runtime.tpm_socket,
            &runtime.agent_socket,
        ] {
            let _ = std::fs::remove_file(sock);
        }

        let disk = bundle.disk_path();
        if !disk.is_file() {
            return Err(VmError::Missing {
                what: "disk image",
                path: disk,
            });
        }
        let media: Vec<_> = cfg
            .media
            .iter()
            .map(|m| (m.kind, bundle.resolve(&m.path)))
            .collect();
        for (_, path) in &media {
            if !path.is_file() {
                return Err(VmError::Missing {
                    what: "disc image",
                    path: path.clone(),
                });
            }
        }
        let nvram = bundle.nvram_path();
        if !nvram.exists() {
            std::fs::copy(&tools.firmware.vars_template, &nvram)
                .map_err(io_ctx(format!("creating {}", nvram.display())))?;
            set_private(&nvram)?;
        }

        let logs = bundle.logs_dir();
        std::fs::create_dir_all(&logs).map_err(io_ctx(format!("creating {}", logs.display())))?;
        let swtpm = if cfg.tpm {
            let swtpm = tools.swtpm.as_ref().ok_or(VmError::SwtpmNotFound)?;
            Some(start_swtpm(
                swtpm,
                tools.sandbox.as_deref(),
                &bundle.tpm_dir(),
                &runtime.tpm_socket,
                &logs.join("swtpm.log"),
            )?)
        } else {
            None
        };

        let version = crate::tools::qemu_version_text(&tools.qemu).unwrap_or_default();
        let platform = &platform.with_qemu(&version);
        let spec = LaunchSpec {
            config: cfg,
            disk,
            nvram,
            firmware_code: tools.firmware.code.clone(),
            media,
            runtime,
            serial_log: logs.join("serial.log"),
            platform,
            guestfwd: options.guestfwd.clone(),
            incoming: options.incoming,
            qemu_version: crate::tools::parse_qemu_version(&version),
        };
        let qemu_args = args::build(&spec);
        let qemu_log = logs.join("qemu.log");
        let mut log = open_log(&qemu_log)?;
        let _ = writeln!(
            log,
            "\n=== {} starting: {} {}",
            timestamp(),
            tools.qemu.display(),
            shell_words(&qemu_args)
        );
        if spec.config.network.mode == perp_vm::config::NetworkMode::UserNat
            && !spec.config.network.reach_mac
            && !spec.platform.block_host_loopback
        {
            let _ = writeln!(
                log,
                "Windows can reach services that listen only on this computer's localhost (through 10.0.2.2): this QEMU cannot turn that off (Perpendiculars' own QEMU build can)"
            );
        }
        if spec.config.audio.input && !spec.platform.audio_input {
            let _ = writeln!(
                log,
                "no microphone: this QEMU's {} audio driver only plays sound{}",
                spec.platform.audio_driver,
                if spec.platform.audio_driver == "coreaudio" {
                    " (Perpendiculars' own QEMU build records)"
                } else {
                    ""
                }
            );
        }
        let mut qemu = qemu_command(tools, bundle, &spec, &options.guestfwd, &mut log)
            .args(&qemu_args)
            .stdin(Stdio::null())
            .stdout(log.try_clone().map_err(io_ctx("opening qemu.log"))?)
            .stderr(log)
            .spawn()
            .map_err(io_ctx(format!("starting {}", tools.qemu.display())))?;

        let qmp = match connect_qmp(&mut qemu, &runtime.qmp_socket, &qemu_log) {
            Ok(q) => q,
            Err(e) => {
                let _ = qemu.kill();
                let _ = qemu.wait();
                if let Some(mut t) = swtpm {
                    let _ = t.kill();
                    let _ = t.wait();
                }
                return Err(e);
            }
        };
        Ok(Self {
            qemu,
            swtpm,
            qmp,
            qemu_log,
            dumps: qemu_tmp(runtime),
        })
    }

    pub fn pid(&self) -> u32 {
        self.qemu.id()
    }

    pub fn qemu_log(&self) -> &Path {
        &self.qemu_log
    }

    pub fn status(&mut self) -> Result<RunState, VmError> {
        let r = self.qmp.execute("query-status", None)?;
        Ok(RunState::from_qmp(
            r["status"].as_str().unwrap_or("unknown"),
        ))
    }

    pub fn pause(&mut self) -> Result<(), VmError> {
        self.qmp.execute("stop", None)?;
        Ok(())
    }

    pub fn resume(&mut self) -> Result<(), VmError> {
        self.qmp.execute("cont", None)?;
        Ok(())
    }

    /// The memory Windows has now: all of it, less what its balloon driver
    /// has given back. `None` while Windows has no balloon driver running.
    pub fn balloon_actual(&mut self) -> Result<Option<u64>, VmError> {
        match self.qmp.execute("query-balloon", None) {
            Ok(r) => Ok(r["actual"].as_u64()),
            Err(QmpError::Command { class, .. }) if class == "DeviceNotActive" => Ok(None),
            Err(e) => Err(e.into()),
        }
    }

    /// Asks Windows' balloon driver to give memory back until Windows has
    /// `bytes` (or to take it back, up to all of it). The driver gets there
    /// gradually. `false` while Windows has no balloon driver running.
    pub fn set_balloon_target(&mut self, bytes: u64) -> Result<bool, VmError> {
        match self.qmp.execute("balloon", Some(json!({ "value": bytes }))) {
            Ok(_) => Ok(true),
            Err(QmpError::Command { class, .. }) if class == "DeviceNotActive" => Ok(false),
            Err(e) => Err(e.into()),
        }
    }

    /// Presses the virtual power button: Windows shuts down cleanly.
    pub fn power_button(&mut self) -> Result<(), VmError> {
        self.qmp.execute("system_powerdown", None)?;
        Ok(())
    }

    pub fn reset(&mut self) -> Result<(), VmError> {
        self.qmp.execute("system_reset", None)?;
        Ok(())
    }

    /// Presses and releases a key, by QEMU key code ("ret", "spc", "a", ...).
    pub fn send_key(&mut self, qcode: &str) -> Result<(), VmError> {
        self.qmp.execute(
            "send-key",
            Some(json!({ "keys": [{ "type": "qcode", "data": qcode }] })),
        )?;
        Ok(())
    }

    /// Saves the screen to `path` as PNG; returns the format written ("png",
    /// or "ppm" if a QEMU without PNG support wrote something we can't
    /// convert).
    pub fn screenshot(&mut self, path: &Path) -> Result<&'static str, VmError> {
        let (bytes, format) = match self.dump(Some("png")) {
            Ok(png) => (png, "png"),
            Err(VmError::Qmp(QmpError::Command { desc, .. }))
                if desc.contains("png") || desc.contains("format") =>
            {
                // Ours is built without libpng: it writes PPM, which we
                // turn into PNG.
                let ppm = self.dump(None)?;
                match crate::image::ppm_to_png(&ppm) {
                    Ok(png) => (png, "png"),
                    Err(_) => (ppm, "ppm"),
                }
            }
            Err(e) => return Err(e),
        };
        std::fs::write(path, bytes).map_err(io_ctx("writing the screenshot"))?;
        Ok(format)
    }

    /// The screen's pixels as PPM, for comparing one moment with another.
    pub fn screen_pixels(&mut self) -> Result<Vec<u8>, VmError> {
        self.dump(None)
    }

    /// QEMU's `screendump` (PPM, or `format`), written in its own folder,
    /// read and removed.
    fn dump(&mut self, format: Option<&str>) -> Result<Vec<u8>, VmError> {
        let path = self.dumps.join("screendump");
        let _ = std::fs::remove_file(&path);
        let mut args = json!({ "filename": path.to_string_lossy() });
        if let Some(f) = format {
            args["format"] = json!(f);
        }
        let result = self.qmp.execute("screendump", Some(args));
        let data = result
            .map_err(VmError::from)
            .and_then(|_| std::fs::read(&path).map_err(io_ctx("reading the screenshot")));
        let _ = std::fs::remove_file(&path);
        data
    }

    /// The Mac's USB devices QEMU can see (none when it was built without
    /// libusb).
    pub fn usb_host_devices(&mut self) -> Result<Vec<crate::usb::HostDevice>, VmError> {
        let out = self.qmp.execute(
            "human-monitor-command",
            Some(json!({ "command-line": "info usbhost" })),
        )?;
        Ok(crate::usb::parse_info_usbhost(out.as_str().unwrap_or("")))
    }

    /// Gives the VM the Mac's USB device(s) matching `target`, as QEMU
    /// device `id`.
    pub fn usb_attach(&mut self, id: &str, target: &crate::usb::Target) -> Result<(), VmError> {
        self.qmp
            .execute("device_add", Some(crate::usb::device_add_args(id, target)))?;
        Ok(())
    }

    /// Takes back a device given with [`Self::usb_attach`].
    pub fn usb_detach(&mut self, id: &str) -> Result<(), VmError> {
        self.qmp.execute("device_del", Some(json!({ "id": id })))?;
        Ok(())
    }

    /// Saves the VM's memory and devices to `path` and leaves it paused;
    /// QEMU should then quit. A `file:` path must not hold commas: pass a
    /// link from the runtime folder. On failure the VM runs on.
    pub fn save(&mut self, path: &Path, timeout: Duration) -> Result<(), VmError> {
        let save = self.begin_save(path, timeout)?;
        while !self.poll_save(&save)? {
            std::thread::sleep(Duration::from_millis(100));
        }
        Ok(())
    }

    /// Pauses the VM and starts writing its state to `path`, as
    /// [`Self::save`] does, without waiting: QEMU writes it in the
    /// background. Follow with [`Self::poll_save`] until it says done.
    pub fn begin_save(&mut self, path: &Path, timeout: Duration) -> Result<PendingSave, VmError> {
        let target = path.to_string_lossy();
        if target.contains(',') {
            return Err(VmError::Io {
                context: format!("saving to {target}"),
                source: io::Error::other("the path holds a comma"),
            });
        }
        let was_running = self.status()? == RunState::Running;
        // QEMU limits migrations to 128 MiB/s by default, to spare the
        // network of a live migration; a save to the Mac's SSD needn't
        // wait (libvirt lifts the limit for its saves too).
        self.qmp.execute(
            "migrate-set-parameters",
            Some(json!({ "max-bandwidth": UNLIMITED_BANDWIDTH })),
        )?;
        self.qmp.execute("stop", None)?;
        let started = self
            .qmp
            .execute("migrate", Some(json!({ "uri": format!("file:{target}") })));
        if let Err(e) = started {
            if was_running {
                let _ = self.qmp.execute("cont", None);
            }
            return Err(e.into());
        }
        Ok(PendingSave {
            was_running,
            deadline: Instant::now() + timeout,
            timeout,
        })
    }

    /// `Ok(true)` once the save [`Self::begin_save`] started is complete,
    /// `Ok(false)` while it goes on. An error means it failed or took too
    /// long: it is cancelled, and a VM that was running runs on.
    pub fn poll_save(&mut self, save: &PendingSave) -> Result<bool, VmError> {
        let failure = match self.migration() {
            Ok(Migration::Completed) => return Ok(true),
            Ok(Migration::Active) if Instant::now() <= save.deadline => return Ok(false),
            Ok(Migration::Active) => {
                let _ = self.qmp.execute("migrate_cancel", None);
                migration_error(format!("not done after {} s", save.timeout.as_secs()))
            }
            Ok(Migration::Failed(why)) => migration_error(why),
            Err(e) => e,
        };
        if save.was_running {
            let _ = self.qmp.execute("cont", None);
        }
        Err(failure)
    }

    /// Loads a state [`Self::save`] wrote, into a QEMU launched with
    /// `incoming`, and lets the VM run on from where it was.
    pub fn restore(&mut self, path: &Path, timeout: Duration) -> Result<(), VmError> {
        let source = path.to_string_lossy();
        self.qmp.execute(
            "migrate-incoming",
            Some(json!({ "uri": format!("file:{source}") })),
        )?;
        let deadline = Instant::now() + timeout;
        loop {
            match self.migration()? {
                Migration::Completed => break,
                Migration::Failed(why) => return Err(migration_error(why)),
                Migration::Active if Instant::now() > deadline => {
                    let _ = self.qmp.execute("migrate_cancel", None);
                    return Err(migration_error(format!(
                        "not done after {} s",
                        timeout.as_secs()
                    )));
                }
                Migration::Active => std::thread::sleep(Duration::from_millis(100)),
            }
        }
        if self.status()? != RunState::Running {
            self.qmp.execute("cont", None)?;
        }
        Ok(())
    }

    /// How the current save or load is going (one quick QMP query).
    fn migration(&mut self) -> Result<Migration, VmError> {
        let r = self.qmp.execute("query-migrate", None)?;
        Ok(migration_state(&r))
    }

    pub fn next_event(&mut self, timeout: Duration) -> Result<Option<Event>, VmError> {
        Ok(self.qmp.next_event(timeout)?)
    }

    /// `Some(status)` once QEMU has exited.
    pub fn try_wait(&mut self) -> Option<ExitStatus> {
        self.qemu.try_wait().ok().flatten()
    }

    /// Waits up to `timeout` for QEMU to exit.
    pub fn wait_exit(&mut self, timeout: Duration) -> Option<ExitStatus> {
        let deadline = Instant::now() + timeout;
        loop {
            if let Some(s) = self.try_wait() {
                return Some(s);
            }
            if Instant::now() >= deadline {
                return None;
            }
            std::thread::sleep(Duration::from_millis(50));
        }
    }

    /// Stops QEMU immediately (like pulling the plug): asks over QMP, then kills.
    pub fn force_stop(&mut self) -> ExitStatus {
        let _ = self.qmp.execute("quit", None);
        if let Some(s) = self.wait_exit(Duration::from_secs(5)) {
            return s;
        }
        let _ = self.qemu.kill();
        self.qemu.wait().unwrap_or_else(|_| exit_status_unknown())
    }
}

/// QEMU's largest migration bandwidth (bytes per second): no limit. It
/// refuses values above `SIZE_MAX`, and QMP numbers are safe as JSON up
/// to 2^53.
const UNLIMITED_BANDWIDTH: u64 = 1 << 53;

/// A save under way, from [`QemuVm::begin_save`].
#[derive(Debug)]
#[must_use = "a save goes on until polled to the end"]
pub struct PendingSave {
    was_running: bool,
    deadline: Instant,
    timeout: Duration,
}

#[derive(Debug, PartialEq, Eq)]
enum Migration {
    Active,
    Completed,
    Failed(String),
}

/// Reads `query-migrate`'s answer. Before anything has started QEMU
/// answers `{}`, which counts as under way.
fn migration_state(r: &serde_json::Value) -> Migration {
    match r["status"].as_str().unwrap_or("") {
        "completed" => Migration::Completed,
        "failed" | "cancelled" => Migration::Failed(
            r["error-desc"]
                .as_str()
                .unwrap_or("no reason given")
                .to_string(),
        ),
        _ => Migration::Active,
    }
}

fn migration_error(why: String) -> VmError {
    VmError::Io {
        context: "saving or loading the VM's state".into(),
        source: io::Error::other(why),
    }
}

impl Drop for QemuVm {
    fn drop(&mut self) {
        if self.try_wait().is_none() {
            let _ = self.qemu.kill();
            let _ = self.qemu.wait();
        }
        if let Some(t) = self.swtpm.as_mut() {
            // swtpm runs with --terminate and normally exits with QEMU.
            let deadline = Instant::now() + Duration::from_secs(2);
            while t.try_wait().ok().flatten().is_none() && Instant::now() < deadline {
                std::thread::sleep(Duration::from_millis(20));
            }
            let _ = t.kill();
            let _ = t.wait();
        }
    }
}

fn exit_status_unknown() -> ExitStatus {
    #[cfg(unix)]
    {
        use std::os::unix::process::ExitStatusExt;
        ExitStatus::from_raw(1 << 8)
    }
}

fn connect_qmp(qemu: &mut Child, socket: &Path, log: &Path) -> Result<Qmp, VmError> {
    let deadline = Instant::now() + Duration::from_secs(30);
    loop {
        if let Ok(Some(status)) = qemu.try_wait() {
            return Err(VmError::QemuFailed {
                status: status.to_string(),
                log: tail(log, 40),
            });
        }
        if socket.exists() {
            return match Qmp::connect(socket, Duration::from_secs(5)) {
                Ok(q) => Ok(q),
                Err(e) => {
                    // QEMU creates the socket early and may still fail to
                    // start; if it exited, its own error message is the useful one.
                    std::thread::sleep(Duration::from_millis(300));
                    match qemu.try_wait() {
                        Ok(Some(status)) => Err(VmError::QemuFailed {
                            status: status.to_string(),
                            log: tail(log, 40),
                        }),
                        _ => Err(e.into()),
                    }
                }
            };
        }
        if Instant::now() >= deadline {
            return Err(VmError::Qmp(QmpError::Timeout));
        }
        std::thread::sleep(Duration::from_millis(50));
    }
}

/// QEMU, in its sandbox (perp-sandbox's `qemu` profile) where it can be:
/// the VM's own files and sockets, its network and devices, nothing else
/// of the Mac's. Not when QEMU shows its own window (`-display cocoa`
/// needs the window server), when it must start Samba itself (a QEMU
/// without our `slirp-guestfwd-unix` patch, with shared folders), or with
/// `PERP_SANDBOX_QEMU=0`; the log says so.
fn qemu_command(
    tools: &QemuTools,
    bundle: &VmBundle,
    spec: &LaunchSpec<'_>,
    guestfwd: &[String],
    log: &mut File,
) -> Command {
    let Some(sandbox) = &tools.sandbox else {
        return Command::new(&tools.qemu);
    };
    let unsandboxed = if std::env::var_os("PERP_SANDBOX_QEMU").is_some_and(|v| v == "0") {
        Some("PERP_SANDBOX_QEMU=0")
    } else if spec.config.display.mode == perp_vm::config::DisplayMode::QemuWindow {
        Some("QEMU shows its own window")
    } else if guestfwd.iter().any(|g| g.contains("-cmd:")) {
        Some(
            "this QEMU starts Samba itself for shared folders (Perpendiculars' own QEMU build does not)",
        )
    } else {
        None
    };
    if let Some(why) = unsandboxed {
        let _ = writeln!(log, "QEMU runs outside its sandbox: {why}");
        return Command::new(&tools.qemu);
    }
    // QEMU's temporary files (on macOS, the screen's shared memory) go in
    // its own folder (made at launch), as the sandbox lets it write
    // nowhere else.
    let tmp = qemu_tmp(spec.runtime);
    let cfg = spec.config;
    let mut c = Command::new(sandbox);
    c.env("TMPDIR", &tmp);
    c.args(["--profile", "qemu", "--param"])
        .arg(param("RUN_DIR", &spec.runtime.dir));
    if cfg.network.reach_mac {
        c.args(["--feature", "reach-mac"]);
    }
    if cfg.audio.output || cfg.audio.input {
        c.args(["--feature", "audio"]);
    }
    let reads = std::iter::once(&spec.firmware_code).chain(spec.media.iter().map(|(_, p)| p));
    for path in reads {
        c.arg("--read").arg(path);
    }
    let state = bundle.saved_state_path();
    let writes = [
        spec.disk.clone(),
        spec.nvram.clone(),
        spec.serial_log.clone(),
        state.with_extension("partial"),
        state,
    ];
    for path in writes {
        c.arg("--read-write").arg(path);
    }
    c.arg("--").arg(&tools.qemu);
    let _ = writeln!(log, "QEMU runs in its sandbox ({})", sandbox.display());
    c
}

/// QEMU's own temporary folder in the runtime folder: its `TMPDIR`, and
/// where it writes screen dumps.
fn qemu_tmp(runtime: &RuntimePaths) -> PathBuf {
    runtime.dir.join("qemu-tmp")
}

fn start_swtpm(
    swtpm: &Path,
    sandbox: Option<&Path>,
    state_dir: &Path,
    socket: &Path,
    log: &Path,
) -> Result<Child, VmError> {
    std::fs::create_dir_all(state_dir)
        .map_err(io_ctx(format!("creating {}", state_dir.display())))?;
    let _ = std::fs::remove_file(socket);
    // swtpm's options cannot hold commas, which the path to a VM can: reach
    // the state through a link beside the socket, in the private runtime
    // folder, and hand it the log as fd 3 (it refuses links and stderr).
    let link = socket.with_file_name("tpm-state");
    let _ = std::fs::remove_file(&link);
    std::os::unix::fs::symlink(state_dir, &link)
        .map_err(io_ctx(format!("linking {}", link.display())))?;
    // The socket QEMU connects to is ours, handed to swtpm as fd 4: swtpm
    // needs no right to make sockets, and QEMU can connect at once.
    let listener = std::os::unix::net::UnixListener::bind(socket)
        .map_err(io_ctx(format!("listening on {}", socket.display())))?;
    let log_file = open_log(log)?;
    let fds = [
        std::os::fd::AsRawFd::as_raw_fd(&log_file),
        std::os::fd::AsRawFd::as_raw_fd(&listener),
    ];
    let mut cmd = match sandbox {
        // perp-sandbox applies the swtpm profile, then runs swtpm.
        Some(sandbox) => {
            let mut cmd = Command::new(sandbox);
            cmd.args(["--profile", "swtpm", "--param"])
                .arg(param("TPM_DIR", state_dir))
                .arg("--param")
                .arg(param("TPM_LINK", &link))
                .arg("--")
                .arg(swtpm);
            cmd
        }
        None => Command::new(swtpm),
    };
    // SAFETY: pass_fds only calls async-signal-safe functions; the fds stay
    // open until spawn returns.
    unsafe {
        std::os::unix::process::CommandExt::pre_exec(&mut cmd, move || pass_fds(&fds));
    }
    let mut child = cmd
        .arg("socket")
        .arg("--tpm2")
        .arg("--tpmstate")
        .arg(format!("dir={}", link.display()))
        .arg("--ctrl")
        .arg("type=unixio,fd=4")
        .arg("--log")
        .arg("fd=3,level=1")
        // Exit when QEMU disconnects, so no TPM process outlives its VM.
        .arg("--terminate")
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(open_log(log)?)
        .spawn()
        .map_err(io_ctx(format!("starting {}", swtpm.display())))?;
    drop(listener);
    // A swtpm that can't start (or a sandbox that won't let it) exits at
    // once; say so here rather than as QEMU's TPM error.
    let deadline = Instant::now() + Duration::from_millis(300);
    while Instant::now() < deadline {
        if child.try_wait().ok().flatten().is_some() {
            return Err(VmError::SwtpmFailed { log: tail(log, 20) });
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    Ok(child)
}

/// `KEY=path` for perp-sandbox's `--param`.
fn param(key: &str, path: &Path) -> std::ffi::OsString {
    let mut p = std::ffi::OsString::from(format!("{key}="));
    p.push(path);
    p
}

/// In a child about to exec: `fds[i]` becomes fd `3 + i`, kept open across
/// exec. Only async-signal-safe calls.
fn pass_fds(fds: &[std::os::fd::RawFd]) -> io::Result<()> {
    let first = 3;
    let last = first + fds.len() as i32;
    // Move any source in the way of a target out of the range first.
    let mut moved = [0; 8];
    assert!(fds.len() <= moved.len());
    for (i, &fd) in fds.iter().enumerate() {
        moved[i] = if (first..last).contains(&fd) && fd != first + i as i32 {
            // SAFETY: plain fcntl on an fd we own.
            let copy = unsafe { libc::fcntl(fd, libc::F_DUPFD, last) };
            if copy < 0 {
                return Err(io::Error::last_os_error());
            }
            copy
        } else {
            fd
        };
    }
    for (i, &fd) in moved[..fds.len()].iter().enumerate() {
        let target = first + i as i32;
        // SAFETY: as above.
        let ok = if fd == target {
            unsafe { libc::fcntl(target, libc::F_SETFD, 0) >= 0 }
        } else {
            unsafe { libc::dup2(fd, target) >= 0 }
        };
        if !ok {
            return Err(io::Error::last_os_error());
        }
    }
    Ok(())
}

fn open_log(path: &Path) -> Result<File, VmError> {
    OpenOptions::new()
        .create(true)
        .append(true)
        .open(path)
        .map_err(io_ctx(format!("opening {}", path.display())))
}

fn set_private(path: &Path) -> Result<(), VmError> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o600))
            .map_err(io_ctx(format!("securing {}", path.display())))?;
    }
    Ok(())
}

/// Last `lines` lines of a log file (reads at most the last 64 KiB).
pub fn tail(path: &Path, lines: usize) -> String {
    let Ok(mut f) = File::open(path) else {
        return String::new();
    };
    let len = f.metadata().map(|m| m.len()).unwrap_or(0);
    let _ = f.seek(SeekFrom::Start(len.saturating_sub(64 * 1024)));
    let mut buf = String::new();
    let mut bytes = Vec::new();
    if f.read_to_end(&mut bytes).is_ok() {
        buf = String::from_utf8_lossy(&bytes).into_owned();
    }
    let all: Vec<&str> = buf.lines().collect();
    all[all.len().saturating_sub(lines)..].join("\n")
}

fn timestamp() -> String {
    let secs = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0);
    format!("unix time {secs}")
}

/// Renders argv for logs so a command can be copied into a shell.
pub fn shell_words(args: &[String]) -> String {
    args.iter()
        .map(|a| {
            if !a.is_empty()
                && a.chars()
                    .all(|c| c.is_ascii_alphanumeric() || "-_=.,:/+@%".contains(c))
            {
                a.clone()
            } else {
                format!("'{}'", a.replace('\'', r"'\''"))
            }
        })
        .collect::<Vec<_>>()
        .join(" ")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_migration_states() {
        assert_eq!(migration_state(&json!({})), Migration::Active);
        assert_eq!(
            migration_state(&json!({"status": "active", "ram": {}})),
            Migration::Active
        );
        assert_eq!(
            migration_state(&json!({"status": "completed"})),
            Migration::Completed
        );
        assert_eq!(
            migration_state(&json!({"status": "failed", "error-desc": "disk full"})),
            Migration::Failed("disk full".into())
        );
        assert_eq!(
            migration_state(&json!({"status": "cancelled"})),
            Migration::Failed("no reason given".into())
        );
    }
}
