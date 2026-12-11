// Copyright 2026 The Perpendiculars Authors
// SPDX-License-Identifier: Apache-2.0

//! Boots a real QEMU with UEFI firmware and a software TPM, then drives it
//! over QMP. Uses whatever accelerator the host has: Hypervisor.framework on
//! a Mac (opt in with PERP_RUN_HVF_TESTS=1), software emulation on non-ARM
//! machines. Skipped when QEMU, swtpm or firmware are missing.

use std::time::{Duration, Instant};

use perp_qemu::{Platform, QemuTools, QemuVm, RunState};
use perp_vm::config::{DisplayMode, VmOptions};
use perp_vm::size::GIB;
use perp_vm::{HostInfo, RuntimePaths, VmBundle, VmConfig};

#[test]
fn boots_uefi_with_tpm_and_obeys_qmp() {
    // On a Mac this boots with Hypervisor.framework, which CI runners (VMs
    // themselves) cannot do. Opt in on a real Mac: PERP_RUN_HVF_TESTS=1.
    if cfg!(target_os = "macos") && std::env::var_os("PERP_RUN_HVF_TESTS").is_none() {
        eprintln!("skipping on macOS: set PERP_RUN_HVF_TESTS=1 to boot with Hypervisor.framework");
        return;
    }
    let tools = match QemuTools::discover() {
        Ok(t) if t.swtpm.is_some() => t,
        other => {
            eprintln!("skipping: QEMU, swtpm or firmware missing ({other:?})");
            return;
        }
    };
    let tmp = tempfile::tempdir().unwrap();
    let host = HostInfo {
        chip: "Test".into(),
        performance_cores: 2,
        efficiency_cores: 0,
        total_cores: 2,
        memory_bytes: 16 * GIB,
    };
    let options = VmOptions {
        cpus: Some(2),
        display: Some(DisplayMode::Headless),
        ..Default::default()
    };
    let config = VmConfig::new_windows("Firmware Test", &host, &options).unwrap();
    let bundle = VmBundle::create(&tmp.path().join("VMs"), config).unwrap();
    let _lock = bundle.try_lock().unwrap().unwrap();
    let runtime = RuntimePaths::under(tmp.path().join("run"));
    let platform = Platform::detect();

    let mut vm =
        QemuVm::launch(&bundle, &tools, &platform, &runtime, &Default::default()).expect("launch");
    assert!(
        bundle.nvram_path().is_file(),
        "per-VM UEFI variables created"
    );
    assert_eq!(vm.status().unwrap(), RunState::Running);

    // The firmware writes to the serial console as it boots.
    let serial = bundle.logs_dir().join("serial.log");
    let deadline = Instant::now() + Duration::from_secs(90);
    while std::fs::metadata(&serial).map(|m| m.len()).unwrap_or(0) == 0 {
        assert!(
            Instant::now() < deadline,
            "no firmware output; qemu.log:\n{}",
            perp_qemu::vm::tail(vm.qemu_log(), 30)
        );
        std::thread::sleep(Duration::from_millis(250));
    }

    let early = std::fs::read_to_string(&serial).unwrap_or_default();
    eprintln!(
        "serial console so far:\n{}",
        early.chars().take(400).collect::<String>()
    );

    vm.pause().unwrap();
    assert_eq!(vm.status().unwrap(), RunState::Paused);
    vm.resume().unwrap();
    assert_eq!(vm.status().unwrap(), RunState::Running);
    vm.send_key("ret").unwrap();

    // Events arrive for the pause and resume.
    let mut names = Vec::new();
    while let Some(e) = vm.next_event(Duration::from_millis(200)).unwrap() {
        names.push(e.name);
    }
    assert!(
        names.contains(&"STOP".to_string()) && names.contains(&"RESUME".to_string()),
        "{names:?}"
    );

    // The TPM socket came up and QEMU attached to it.
    let qemu_log = std::fs::read_to_string(vm.qemu_log()).unwrap();
    // With perp-sandbox (the macOS CI job), QEMU booted in its sandbox.
    if std::env::var_os("PERP_SANDBOX").is_some_and(|p| !p.is_empty()) {
        assert!(
            qemu_log.contains("QEMU runs in its sandbox"),
            "QEMU was not sandboxed:\n{qemu_log}"
        );
    }
    assert!(
        !qemu_log.contains("tpm-emulator: "),
        "TPM errors in qemu.log:\n{qemu_log}"
    );

    let status = vm.force_stop();
    assert!(vm.try_wait().is_some(), "QEMU exited ({status})");
}
