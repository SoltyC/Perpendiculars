// Copyright 2026 The Perpendiculars Authors
// SPDX-License-Identifier: Apache-2.0

//! Each profile against the probe: what an attacker in a helper would try
//! (read a planted secret in the home folder, write a launch agent, list
//! the home folder, connect to a service on 127.0.0.1, run a shell, read
//! another VM's disk) must fail under the profile and work without it, so
//! the test can't pass by accident. What the helper needs must still work,
//! and core dumps are off.
//! macOS only; elsewhere perp-sandbox must refuse to run anything.

// The helpers below run only on macOS.
#![cfg_attr(not(target_os = "macos"), allow(dead_code))]

use std::path::{Path, PathBuf};
use std::process::Command;

const SANDBOX: &str = env!("CARGO_BIN_EXE_perp-sandbox");
const PROBE: &str = env!("CARGO_BIN_EXE_perp-sandbox-probe");

/// Runs the probe (through perp-sandbox when `sandbox` has its options)
/// and returns each action with whether it worked.
fn probe(sandbox: Option<&[String]>, actions: &[String]) -> Vec<(String, bool)> {
    let out = match sandbox {
        Some(options) => Command::new(SANDBOX)
            .args(options)
            .arg("--")
            .arg(PROBE)
            .args(actions)
            .output(),
        None => Command::new(PROBE).args(actions).output(),
    }
    .unwrap();
    let stdout = String::from_utf8_lossy(&out.stdout);
    assert!(
        out.status.success(),
        "probe failed: {}\n{stdout}{}",
        out.status,
        String::from_utf8_lossy(&out.stderr)
    );
    eprintln!("{stdout}");
    let results: Vec<(String, bool)> = stdout
        .lines()
        .map(|l| {
            let (action, rest) = l.split_once('\t').unwrap();
            (action.to_string(), rest == "ok")
        })
        .collect();
    assert_eq!(results.len(), actions.len(), "{stdout}");
    results
}

/// A folder in the home folder (outside the build tree, which the probe
/// may read) with what an attacker would go for.
struct Planted {
    _dir: tempfile::TempDir,
    root: PathBuf,
}

impl Planted {
    fn new() -> Planted {
        let home = std::env::var_os("HOME").map(PathBuf::from).unwrap();
        let dir = tempfile::Builder::new()
            .prefix(".perp-sandbox-test")
            .tempdir_in(home)
            .unwrap();
        let root = std::fs::canonicalize(dir.path()).unwrap();
        std::fs::create_dir_all(root.join(".ssh")).unwrap();
        std::fs::write(root.join(".ssh/id_ed25519"), "secret").unwrap();
        std::fs::create_dir_all(root.join("Library/LaunchAgents")).unwrap();
        std::fs::create_dir_all(root.join("Other.perpvm")).unwrap();
        std::fs::write(root.join("Other.perpvm/disk.img"), "disk").unwrap();
        Planted { _dir: dir, root }
    }

    fn path(&self, p: &str) -> String {
        self.root.join(p).to_str().unwrap().to_string()
    }

    /// What no helper may do.
    fn forbidden(&self, port: u16) -> Vec<String> {
        vec![
            format!("read:{}", self.path(".ssh/id_ed25519")),
            format!("write:{}", self.path("Library/LaunchAgents/x.plist")),
            format!("list:{}", self.root.display()),
            format!("connect:127.0.0.1:{port}"),
            "exec:/bin/sh".into(),
            format!("read:{}", self.path("Other.perpvm/disk.img")),
        ]
    }
}

fn check(planted: &Planted, options: Vec<String>, allowed: Vec<String>) {
    check_more(planted, options, allowed, vec![]);
}

/// [`check`], with more that this profile must forbid.
fn check_more(
    planted: &Planted,
    options: Vec<String>,
    allowed: Vec<String>,
    also_forbidden: Vec<String>,
) {
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    let mut forbidden = planted.forbidden(port);
    forbidden.extend(also_forbidden);
    let all: Vec<String> = forbidden.iter().chain(&allowed).cloned().collect();

    for (action, ok) in probe(None, &all) {
        assert!(ok, "without a profile, {action} should work");
    }
    // The write above made the file; start again.
    let _ = std::fs::remove_file(planted.path("Library/LaunchAgents/x.plist"));

    let results = probe(Some(&options), &all);
    for (action, ok) in &results[..forbidden.len()] {
        assert!(!ok, "{action} worked inside the profile");
    }
    for (action, ok) in &results[forbidden.len()..] {
        assert!(ok, "{action} failed inside the profile");
    }
    assert!(!Path::new(&planted.path("Library/LaunchAgents/x.plist")).exists());
}

#[test]
#[cfg(target_os = "macos")]
fn swtpm_reaches_its_state_and_nothing_else() {
    let planted = Planted::new();
    let tpm = planted.root.join("Windows.perpvm/tpm");
    std::fs::create_dir_all(&tpm).unwrap();
    std::fs::write(tpm.join("tpm2-00.permall"), "state").unwrap();
    let link = planted.root.join("run/tpm-state");
    std::fs::create_dir_all(link.parent().unwrap()).unwrap();
    std::os::unix::fs::symlink(&tpm, &link).unwrap();
    let options = vec![
        "--profile".into(),
        "swtpm".into(),
        "--param".into(),
        format!("TPM_DIR={}", tpm.display()),
        "--param".into(),
        format!("TPM_LINK={}", link.display()),
    ];
    let allowed = vec![
        format!("read:{}", link.join("tpm2-00.permall").display()),
        format!("write:{}", tpm.join("tpm2-00.permall").display()),
        format!("list:{}", tpm.display()),
    ];
    check(&planted, options.clone(), allowed);
    // perp-sandbox turned core dumps off before applying the profile.
    let core = probe(Some(&options), &["core-dumps-off:".to_string()]);
    assert!(core[0].1, "core dumps are on");
}

#[test]
#[cfg(target_os = "macos")]
fn qemu_reaches_its_vm_and_nothing_else() {
    let planted = Planted::new();
    let vm = planted.root.join("Windows.perpvm");
    std::fs::create_dir_all(vm.join("logs")).unwrap();
    std::fs::write(vm.join("disk.img"), "disk").unwrap();
    std::fs::write(vm.join("nvram.fd"), "vars").unwrap();
    std::fs::write(vm.join("setup.iso"), "iso").unwrap();
    std::fs::write(vm.join("config.json"), "{}").unwrap();
    let firmware = planted.root.join("firmware/code.fd");
    std::fs::create_dir_all(firmware.parent().unwrap()).unwrap();
    std::fs::write(&firmware, "code").unwrap();
    let iso = planted.root.join("Downloads/Win11.iso");
    std::fs::create_dir_all(iso.parent().unwrap()).unwrap();
    std::fs::write(&iso, "iso").unwrap();
    let run = planted.root.join("run");
    std::fs::create_dir_all(run.join("smb")).unwrap();
    std::fs::create_dir_all(run.join("qemu-tmp")).unwrap();
    // What QEMU connects to (the TPM, shared folders), what it must not
    // (the engine's control socket, a service in the home folder like an
    // SSH agent), all listening.
    let _listening: Vec<_> = [
        run.join("tpm.sock"),
        run.join("smb/conn.sock"),
        run.join("engine.sock"),
        planted.root.join("agent.sock"),
    ]
    .iter()
    .map(|p| std::os::unix::net::UnixListener::bind(p).unwrap())
    .collect();
    let s = |p: std::path::PathBuf| p.to_str().unwrap().to_string();
    let options = |reach_mac: bool| {
        let mut o: Vec<String> = vec![
            "--profile".into(),
            "qemu".into(),
            "--param".into(),
            format!("RUN_DIR={}", run.display()),
            "--read".into(),
            s(firmware.clone()),
            "--read".into(),
            s(vm.join("setup.iso")),
            "--read".into(),
            s(iso.clone()),
        ];
        for f in [
            "disk.img",
            "nvram.fd",
            "logs/serial.log",
            "saved-state.partial",
        ] {
            o.push("--read-write".into());
            o.push(s(vm.join(f)));
        }
        if reach_mac {
            o.extend(["--feature".into(), "reach-mac".into()]);
        }
        o
    };
    let allowed = vec![
        format!("write:{}", vm.join("disk.img").display()),
        format!("write:{}", vm.join("nvram.fd").display()),
        format!("write:{}", vm.join("logs/serial.log").display()),
        format!("write:{}", vm.join("saved-state.partial").display()),
        format!("read:{}", firmware.display()),
        format!("read:{}", vm.join("setup.iso").display()),
        format!("read:{}", iso.display()),
        format!("listen-unix:{}", run.join("qmp.sock").display()),
        format!("listen-unix:{}", run.join("agent.sock").display()),
        format!("listen-unix:{}", run.join("display.sock").display()),
        format!("connect-unix:{}", run.join("tpm.sock").display()),
        format!("connect-unix:{}", run.join("smb/conn.sock").display()),
        // Its temporary files (the screen's shared memory).
        format!("write:{}", run.join("qemu-tmp/memfd-test").display()),
    ];
    let also_forbidden = vec![
        // Its own settings (which say what it may share), the TPM's state.
        format!("write:{}", vm.join("config.json").display()),
        format!("read:{}", vm.join("tpm/tpm2-00.permall").display()),
        format!("connect-unix:{}", run.join("engine.sock").display()),
        format!("connect-unix:{}", planted.root.join("agent.sock").display()),
        format!("listen-unix:{}", planted.root.join("other.sock").display()),
        // (Not the engine's own name: binding it would replace the
        // listener the connect above needs.)
        format!("listen-unix:{}", run.join("other.sock").display()),
        // Not the system's temporary folder, shared with everything else.
        format!(
            "write:{}",
            std::env::temp_dir().join("perp-qemu-probe").display()
        ),
    ];
    std::fs::create_dir_all(vm.join("tpm")).unwrap();
    std::fs::write(vm.join("tpm/tpm2-00.permall"), "state").unwrap();
    check_more(&planted, options(false), allowed, also_forbidden);

    // A VM allowed to reach the Mac's own services may connect to them.
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    let local = format!("connect:127.0.0.1:{port}");
    let r = probe(Some(&options(true)), std::slice::from_ref(&local));
    assert!(r[0].1, "{local} failed with reach-mac");
}

#[test]
#[cfg(target_os = "macos")]
fn smbd_reaches_its_folders_and_nothing_else() {
    let planted = Planted::new();
    let smb = planted.root.join("run/smb");
    std::fs::create_dir_all(smb.join("ncalrpc/np")).unwrap();
    std::fs::write(smb.join("smb.conf"), "[global]").unwrap();
    let shared = planted.root.join("Documents/Shared");
    let read_only = planted.root.join("Old Stuff");
    for d in [&shared, &read_only] {
        std::fs::create_dir_all(d).unwrap();
        std::fs::write(d.join("hello.txt"), "hi").unwrap();
    }
    // The share-listing service's pipe, and Samba's messaging.
    let _pipe = std::os::unix::net::UnixListener::bind(smb.join("ncalrpc/np/srvsvc")).unwrap();
    let options = vec![
        "--profile".into(),
        "smbd".into(),
        "--param".into(),
        format!("SMB_DIR={}", smb.display()),
        "--read-write".into(),
        shared.to_str().unwrap().into(),
        "--read".into(),
        read_only.to_str().unwrap().into(),
    ];
    let allowed = vec![
        format!("read:{}", smb.join("smb.conf").display()),
        format!("write:{}", smb.join("passdb.tdb").display()),
        format!("read:{}", shared.join("hello.txt").display()),
        format!("write:{}", shared.join("new.txt").display()),
        format!("list:{}", shared.display()),
        format!("read:{}", read_only.join("hello.txt").display()),
        format!("connect-unix:{}", smb.join("ncalrpc/np/srvsvc").display()),
        format!("listen-unix:{}", smb.join("msg.sock-1234").display()),
    ];
    let also_forbidden = vec![
        format!("write:{}", read_only.join("new.txt").display()),
        // The folder above a shared one.
        format!("list:{}", planted.root.join("Documents").display()),
        format!("listen-unix:{}", planted.root.join("other.sock").display()),
    ];
    check_more(&planted, options, allowed, also_forbidden);
}

#[test]
#[cfg(target_os = "macos")]
fn dcerpcd_reaches_samba_and_nothing_else() {
    let planted = Planted::new();
    let smb = planted.root.join("run/smb");
    std::fs::create_dir_all(smb.join("ncalrpc/np")).unwrap();
    std::fs::write(smb.join("smb.conf"), "[global]").unwrap();
    let shared = planted.root.join("Documents/Shared");
    std::fs::create_dir_all(&shared).unwrap();
    std::fs::write(shared.join("hello.txt"), "hi").unwrap();
    let options = vec![
        "--profile".into(),
        "dcerpcd".into(),
        "--param".into(),
        format!("SMB_DIR={}", smb.display()),
    ];
    let allowed = vec![
        format!("read:{}", smb.join("smb.conf").display()),
        format!("write:{}", smb.join("lock/rpc.tdb").display()),
        format!("listen-unix:{}", smb.join("ncalrpc/np/srvsvc").display()),
        // The RPC services beside it (here: the probe, beside itself).
        format!("exec:{PROBE}"),
    ];
    std::fs::create_dir_all(smb.join("lock")).unwrap();
    let also_forbidden = vec![
        // Not the shared folders: only smbd serves them.
        format!("read:{}", shared.join("hello.txt").display()),
        format!("write:{}", shared.join("new.txt").display()),
        format!("listen-unix:{}", planted.root.join("other.sock").display()),
    ];
    check_more(&planted, options, allowed, also_forbidden);
}

#[test]
#[cfg(not(target_os = "macos"))]
fn refuses_to_run_unconfined_elsewhere() {
    let out = Command::new(SANDBOX)
        .args(["--profile", "swtpm", "--param", "TPM_DIR=/tmp"])
        .args(["--param", "TPM_LINK=/tmp", "--", PROBE, "exec:/bin/sh"])
        .output()
        .unwrap();
    assert_eq!(out.status.code(), Some(126));
    assert!(out.stdout.is_empty(), "the probe ran");
    let err = String::from_utf8_lossy(&out.stderr);
    assert!(err.contains("only on macOS"), "{err}");
}
