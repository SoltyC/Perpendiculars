// Copyright 2026 The Perpendiculars Authors
// SPDX-License-Identifier: Apache-2.0

//! The engine process: one per running VM (docs/ARCHITECTURE.md §4).
//!
//! It holds the VM bundle's run lock, starts the hypervisor (QEMU for now),
//! serves the Engine API on a Unix socket, and exits when the VM stops.
//! Running each VM in its own process means a crashing VM cannot take the
//! app or other VMs with it.

use std::os::unix::net::UnixListener;
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use anyhow::{Context, Result, bail};
use perp_engine_api::{
    API_VERSION, ApiError, HelloResult, Request, Status, VmState, serve_connection,
};
use perp_qemu::{Platform, QemuTools, QemuVm};
use perp_vm::VmBundle;

mod console;
use console::ConsoleWatcher;
use serde_json::Value;

/// On the first boot, how long the engine watches the console for the
/// Windows installer's "Press any key to boot from CD or DVD" prompt.
/// Without a key press the installer never starts.
const INSTALLER_PROMPT_WINDOW: Duration = Duration::from_secs(180);
/// Key presses sent when the prompt appears.
const PROMPT_PRESSES: u32 = 3;
/// After SIGTERM/SIGINT, how long Windows gets to shut down cleanly.
const SHUTDOWN_GRACE: Duration = Duration::from_secs(90);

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

/// Runs the VM in `bundle_path` until it stops.
pub fn run(bundle_path: &Path) -> Result<()> {
    let bundle = VmBundle::open(bundle_path)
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

    let _ = std::fs::remove_file(&runtime.engine_socket);
    let _ = std::fs::remove_file(&runtime.pid_file);
    result
}

fn run_locked(bundle: &VmBundle, runtime: &perp_vm::RuntimePaths) -> Result<()> {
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

    let vm = QemuVm::launch(bundle, &tools, &platform, runtime)?;
    log(format!("QEMU running, pid {}", vm.pid()));

    let install_pending = bundle.config().setup.install_pending;
    let shared = Arc::new(Mutex::new(Shared {
        vm,
        state: VmState::Running,
        name,
        accelerator: format!("{}", platform.accelerator),
        started: Instant::now(),
        watching_installer_prompt: install_pending,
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

    let prompt_until = install_pending.then(|| Instant::now() + INSTALLER_PROMPT_WINDOW);
    let mut console = ConsoleWatcher::new(bundle.logs_dir().join("serial.log"));
    let mut presses_left = 0u32;
    let mut next_press = Instant::now();
    let mut shutdown_deadline: Option<Instant> = None;

    loop {
        match listener.accept() {
            Ok((stream, _)) => {
                let _ = stream.set_nonblocking(false);
                let shared = Arc::clone(&shared);
                std::thread::spawn(move || {
                    let _ = serve_connection(stream, |req| handle(&shared, req));
                });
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
                    "STOP" => sh.state = VmState::Paused,
                    "RESUME" => sh.state = VmState::Running,
                    "POWERDOWN" | "SHUTDOWN" => sh.state = VmState::Stopping,
                    _ => {}
                }
            }

            if let Some(until) = prompt_until.filter(|_| sh.watching_installer_prompt) {
                let now = Instant::now();
                if console.poll(console::INSTALLER_PROMPT) {
                    log("installer prompt on the console: pressing a key");
                    presses_left = PROMPT_PRESSES;
                }
                if presses_left > 0 && now >= next_press {
                    let _ = sh.vm.send_key("ret");
                    presses_left -= 1;
                    next_press = now + Duration::from_millis(250);
                }
                if now >= until && presses_left == 0 {
                    sh.watching_installer_prompt = false;
                    log("first boot: stopped watching for the installer prompt");
                }
            }
        }

        if SIGNALLED.load(Ordering::SeqCst) && shutdown_deadline.is_none() {
            log("asked to stop: pressing the power button");
            let mut sh = lock(&shared);
            sh.state = VmState::Stopping;
            let _ = sh.vm.power_button();
            shutdown_deadline = Some(Instant::now() + SHUTDOWN_GRACE);
        }
        if shutdown_deadline.is_some_and(|d| Instant::now() >= d) {
            log("guest did not shut down in time: forcing it off");
            lock(&shared).vm.force_stop();
        }

        std::thread::sleep(Duration::from_millis(50));
    }
    lock(&shared).state = VmState::Stopped;
    Ok(())
}

fn handle(shared: &Mutex<Shared>, req: Request) -> Result<Value, ApiError> {
    let mut sh = lock(shared);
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
        }),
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
    }
}

fn to_value<T: serde::Serialize>(v: T) -> Result<Value, ApiError> {
    serde_json::to_value(v).map_err(|e| ApiError::new("internal", e.to_string()))
}
