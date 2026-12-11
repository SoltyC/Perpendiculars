// Copyright 2026 The Perpendiculars Authors
// SPDX-License-Identifier: Apache-2.0

//! What `perpctl` and `perp-mcp` share: finding a VM in the library, and
//! starting, stopping, suspending and talking to its engine. Nothing here
//! prints; callers say what happened.

use std::fs::OpenOptions;
use std::os::unix::process::CommandExt;
use std::path::PathBuf;
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

use anyhow::{Context, Result, anyhow, bail};
use perp_engine_api::{ClientError, EngineClient, Request, Status};
use perp_vm::{VmBundle, paths};

/// The VM called `name` in the library.
pub fn find(name: &str) -> Result<VmBundle> {
    Ok(VmBundle::find(&paths::library_dir(), name)?)
}

/// A client for a running VM's engine.
pub fn connect(bundle: &VmBundle) -> Result<EngineClient> {
    let runtime = bundle.runtime_paths()?;
    EngineClient::connect(&runtime.engine_socket).map_err(|e| match e {
        ClientError::NotRunning => anyhow!("\"{}\" is not running", bundle.config().name),
        e => e.into(),
    })
}

/// `PERP_ENGINE`, else `perp-engine` beside this program.
pub fn engine_binary() -> Result<PathBuf> {
    if let Some(p) = std::env::var_os("PERP_ENGINE") {
        return Ok(p.into());
    }
    let exe = std::env::current_exe()?;
    let sibling = exe.parent().map(|d| d.join("perp-engine"));
    if let Some(p) = sibling.filter(|p| p.is_file()) {
        return Ok(p);
    }
    bail!("perp-engine not found next to this program; set PERP_ENGINE")
}

pub enum Started {
    AlreadyRunning,
    /// The engine answers; its first status.
    Started(Box<Status>),
}

/// How long a start may take: loading a saved state of a VM with lots of
/// memory takes a while.
pub fn start_wait(bundle: &VmBundle) -> Duration {
    Duration::from_secs(if bundle.is_suspended() { 660 } else { 60 })
}

/// Starts the VM's engine in its own process group (closing the terminal
/// does not stop the VM) and waits until it answers.
pub fn start(bundle: &VmBundle) -> Result<Started> {
    if bundle.is_running() {
        return Ok(Started::AlreadyRunning);
    }
    let runtime = bundle.runtime_paths()?;
    std::fs::create_dir_all(bundle.logs_dir())?;
    let log_path = bundle.logs_dir().join("engine.log");
    let log = OpenOptions::new()
        .create(true)
        .append(true)
        .open(&log_path)?;
    let mut child = Command::new(engine_binary()?)
        .arg(bundle.root())
        .stdin(Stdio::null())
        .stdout(log.try_clone()?)
        .stderr(log)
        .process_group(0)
        .spawn()
        .context("starting perp-engine")?;
    let wait = start_wait(bundle);
    let deadline = Instant::now() + wait;
    loop {
        if let Some(status) = child.try_wait()? {
            bail!(
                "the VM did not start ({status}). End of {}:\n{}",
                log_path.display(),
                perp_qemu::vm::tail(&log_path, 25)
            );
        }
        if let Ok(mut client) = EngineClient::connect(&runtime.engine_socket)
            && let Ok(st) = client.status()
        {
            return Ok(Started::Started(Box::new(st)));
        }
        if Instant::now() >= deadline {
            bail!(
                "the engine did not answer within {} s; see {}",
                wait.as_secs(),
                log_path.display()
            );
        }
        std::thread::sleep(Duration::from_millis(100));
    }
}

pub enum Stopped {
    NotRunning,
    Stopped,
}

/// Shuts Windows down cleanly (or, with `force`, pulls the plug) and waits
/// up to `timeout` for the VM to stop. A suspended VM is left alone:
/// callers decide whether to discard its saved state.
pub fn stop(bundle: &VmBundle, force: bool, timeout: Duration) -> Result<Stopped> {
    if !bundle.is_running() {
        return Ok(Stopped::NotRunning);
    }
    let mut client = connect(bundle)?;
    if force {
        client.call(&Request::ForceStop)?;
    } else {
        client.call(&Request::Shutdown { reboot: false })?;
    }
    drop(client);
    let wait = if force {
        Duration::from_secs(15)
    } else {
        timeout
    };
    wait_until_stopped(bundle, wait).map_err(|_| {
        anyhow!(
            "\"{}\" is still running after {} s{}",
            bundle.config().name,
            wait.as_secs(),
            if force {
                ""
            } else {
                "; use --force to turn it off"
            }
        )
    })?;
    Ok(Stopped::Stopped)
}

pub enum Suspended {
    AlreadySuspended,
    Suspended,
}

/// Saves the VM's memory and devices into its bundle and waits until the
/// engine has stopped.
pub fn suspend(bundle: &VmBundle) -> Result<Suspended> {
    let name = &bundle.config().name;
    if !bundle.is_running() {
        if bundle.is_suspended() {
            return Ok(Suspended::AlreadySuspended);
        }
        bail!("\"{name}\" is not running");
    }
    connect(bundle)?.call(&Request::Suspend)?;
    wait_until_stopped(bundle, Duration::from_secs(660)).map_err(|_| {
        anyhow!("\"{name}\" is still saving after 11 minutes; see perpctl logs \"{name}\"")
    })?;
    if !bundle.is_suspended() {
        bail!(
            "\"{name}\" stopped without saving; see perpctl logs \"{name}\":\n{}",
            perp_qemu::vm::tail(&bundle.logs_dir().join("engine.log"), 10)
        );
    }
    Ok(Suspended::Suspended)
}

fn wait_until_stopped(bundle: &VmBundle, wait: Duration) -> std::result::Result<(), ()> {
    let deadline = Instant::now() + wait;
    while bundle.is_running() {
        if Instant::now() >= deadline {
            return Err(());
        }
        std::thread::sleep(Duration::from_millis(200));
    }
    Ok(())
}

/// A window by its number (from `ListWindows`), or the frontmost whose
/// title, then program name, holds `wanted` (case ignored).
pub fn pick_window<'a>(
    windows: &'a [perp_engine_api::WindowsWindow],
    wanted: &str,
) -> Result<&'a perp_engine_api::WindowsWindow> {
    let wanted = wanted.trim();
    if let Ok(handle) = wanted.parse::<u64>()
        && let Some(w) = windows.iter().find(|w| w.handle == handle)
    {
        return Ok(w);
    }
    let lower = wanted.to_lowercase();
    windows
        .iter()
        .find(|w| w.title.to_lowercase().contains(&lower))
        .or_else(|| {
            windows
                .iter()
                .find(|w| w.process.to_lowercase().contains(&lower))
        })
        .ok_or_else(|| anyhow::anyhow!("no window is called \"{wanted}\""))
}

/// The app `wanted` names: its ID, its name (case ignored), or the one
/// name it starts.
pub fn pick_app<'a>(
    apps: &'a [perp_engine_api::WindowsApp],
    wanted: &str,
) -> Result<&'a perp_engine_api::WindowsApp> {
    if let Some(app) = apps.iter().find(|a| a.id == wanted) {
        return Ok(app);
    }
    let lower = wanted.to_lowercase();
    if let Some(app) = apps.iter().find(|a| a.name.to_lowercase() == lower) {
        return Ok(app);
    }
    let starting: Vec<_> = apps
        .iter()
        .filter(|a| a.name.to_lowercase().starts_with(&lower))
        .collect();
    match starting.as_slice() {
        [one] => Ok(one),
        [] => bail!("Windows has no app called \"{wanted}\""),
        many => bail!(
            "\"{wanted}\" could be {}",
            many.iter()
                .map(|a| format!("\"{}\"", a.name))
                .collect::<Vec<_>>()
                .join(", ")
        ),
    }
}
