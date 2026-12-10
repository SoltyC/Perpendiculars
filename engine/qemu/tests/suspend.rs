// Copyright 2026 The Perpendiculars Authors
// SPDX-License-Identifier: Apache-2.0

//! Suspend and resume: the VM's memory and devices saved to a file, QEMU
//! quit, then a new QEMU loads the file and the VM carries on.
//!
//! Needs QEMU and swtpm (the TPM's state travels in the file too); skipped
//! without them. With PERP_TEST_FIRMWARE_DIR set (tools/firmware/
//! build-edk2.sh output, which has a UEFI shell) it types into the shell
//! before and after, and checks the shell carried on instead of starting
//! again.

use std::path::PathBuf;
use std::time::{Duration, Instant};

mod common;
use perp_qemu::tools::{Firmware, OWN_FIRMWARE_CODE};
use perp_qemu::{LaunchOptions, Platform, QemuTools, QemuVm, RunState};
use perp_vm::config::{DiskInterface, DisplayAdapter, DisplayMode, VmOptions};
use perp_vm::size::GIB;
use perp_vm::{HostInfo, RuntimePaths, VmBundle, VmConfig};

const SHELL_BANNER: &str = "UEFI Interactive Shell";

#[test]
fn saves_the_vm_and_carries_on_from_the_file() {
    if cfg!(target_os = "macos") && std::env::var_os("PERP_RUN_HVF_TESTS").is_none() {
        eprintln!("skipping on macOS: set PERP_RUN_HVF_TESTS=1 to boot with Hypervisor.framework");
        return;
    }
    let mut tools = match QemuTools::discover() {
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
    let mut config = VmConfig::new_windows("Suspend Test", &host, &options).unwrap();
    // QEMU's NVMe device cannot be saved.
    config.disk.interface = DiskInterface::VirtioBlk;
    // The resizable display travels in the file too.
    config.display.adapter = DisplayAdapter::VirtioGpu;
    // A folder with a comma: QEMU's file: paths cannot hold one.
    let bundle = VmBundle::create(&tmp.path().join("Mine, all mine/VMs"), config).unwrap();

    let shell = std::env::var_os("PERP_TEST_FIRMWARE_DIR").map(PathBuf::from);
    if let Some(dir) = &shell {
        common::make_esp(&tmp.path().join("esp.img"), &dir.join("Shell.efi"))
            .expect("FAT disk with the shell");
        std::fs::copy(tmp.path().join("esp.img"), bundle.disk_path()).unwrap();
        tools.firmware = Firmware {
            code: dir.join(OWN_FIRMWARE_CODE),
            vars_template: dir.join("perp-aarch64-vars.fd"),
            secure_boot_keys: false,
        };
    } else {
        eprintln!("not typing into a shell: PERP_TEST_FIRMWARE_DIR is not set");
    }

    let _lock = bundle.try_lock().unwrap().unwrap();
    let runtime = RuntimePaths::under(tmp.path().join("run"));
    let platform = Platform::detect();
    let serial = bundle.logs_dir().join("serial.log");
    let read_serial = || std::fs::read_to_string(&serial).unwrap_or_default();

    let mut vm =
        QemuVm::launch(&bundle, &tools, &platform, &runtime, &Default::default()).expect("launch");
    if shell.is_some() {
        wait_for(Duration::from_secs(180), || {
            read_serial().contains("Shell>")
        })
        .unwrap_or_else(|| panic!("no shell prompt; serial:\n{}", read_serial()));
        std::thread::sleep(Duration::from_secs(1));
        type_line(&mut vm, "echo before");
        wait_for(Duration::from_secs(30), || {
            has_line(&read_serial(), "before")
        })
        .unwrap_or_else(|| panic!("the shell did not echo; serial:\n{}", read_serial()));
    } else {
        std::thread::sleep(Duration::from_secs(5));
    }

    // Save through a link, as the engine does.
    let state = bundle.saved_state_path();
    std::os::unix::fs::symlink(&state, &runtime.saved_state_link).unwrap();
    let started = Instant::now();
    vm.save(&runtime.saved_state_link, Duration::from_secs(120))
        .unwrap_or_else(|e| panic!("save: {e}\n{}", perp_qemu::vm::tail(vm.qemu_log(), 30)));
    eprintln!(
        "saved {} MB in {:?}",
        std::fs::metadata(&state).unwrap().len() / 1_000_000,
        started.elapsed()
    );
    assert_ne!(vm.status().unwrap(), RunState::Running);
    vm.force_stop();
    drop(vm);
    assert!(bundle.is_suspended());

    let mut vm = QemuVm::launch(
        &bundle,
        &tools,
        &platform,
        &runtime,
        &LaunchOptions {
            incoming: true,
            ..Default::default()
        },
    )
    .expect("launch to resume");
    vm.restore(&runtime.saved_state_link, Duration::from_secs(120))
        .unwrap_or_else(|e| panic!("restore: {e}\n{}", perp_qemu::vm::tail(vm.qemu_log(), 30)));
    assert_eq!(vm.status().unwrap(), RunState::Running);

    if shell.is_some() {
        // The shell is still there, waiting at its prompt.
        type_line(&mut vm, "echo after");
        wait_for(Duration::from_secs(30), || {
            has_line(&read_serial(), "after")
        })
        .unwrap_or_else(|| panic!("no echo after resuming; serial:\n{}", read_serial()));
        assert!(
            !read_serial().contains(SHELL_BANNER),
            "the shell started again:\n{}",
            read_serial()
        );
    } else {
        std::thread::sleep(Duration::from_secs(2));
        assert_eq!(vm.status().unwrap(), RunState::Running);
    }

    // A save that cannot be written leaves the VM running, as it was.
    let nowhere = tmp.path().join("no such folder/state.bin");
    let failed = vm
        .begin_save(&nowhere, Duration::from_secs(30))
        .and_then(|save| {
            let deadline = Instant::now() + Duration::from_secs(30);
            while !vm.poll_save(&save)? {
                assert!(Instant::now() < deadline, "the failing save never ended");
                std::thread::sleep(Duration::from_millis(50));
            }
            Ok(())
        });
    assert!(failed.is_err(), "a save to a missing folder succeeded");
    eprintln!("failed save, as it should: {}", failed.unwrap_err());
    assert_eq!(vm.status().unwrap(), RunState::Running);
    vm.force_stop();
}

/// Types `text` and Return with QMP key presses (letters and spaces).
fn type_line(vm: &mut QemuVm, text: &str) {
    for c in text.chars() {
        let code = if c == ' ' {
            "spc".to_string()
        } else {
            c.to_string()
        };
        vm.send_key(&code).unwrap();
        std::thread::sleep(Duration::from_millis(30));
    }
    vm.send_key("ret").unwrap();
}

/// A line of the console that is exactly `word` (typing echoes are mixed
/// with cursor movement, the command's output is not).
fn has_line(serial: &str, word: &str) -> bool {
    serial
        .lines()
        .any(|l| l.trim_matches(|c: char| c.is_whitespace() || c == '\r') == word)
}

fn wait_for(timeout: Duration, mut done: impl FnMut() -> bool) -> Option<()> {
    let deadline = Instant::now() + timeout;
    while Instant::now() < deadline {
        if done() {
            return Some(());
        }
        std::thread::sleep(Duration::from_millis(200));
    }
    None
}
