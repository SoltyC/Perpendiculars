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
            let (action, rest) = l.split_once(' ').unwrap();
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
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    let forbidden = planted.forbidden(port);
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
