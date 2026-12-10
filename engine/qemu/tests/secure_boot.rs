// Copyright 2026 The Perpendiculars Authors
// SPDX-License-Identifier: Apache-2.0

//! Perpendiculars' own firmware enforces Secure Boot with Microsoft's keys.
//!
//! Boots the VM the engine would start (NVMe, TPM, the same command line)
//! with a disk whose only bootloader is an unsigned UEFI program. With the
//! empty variable store it runs; with Microsoft's keys enrolled the firmware
//! refuses it. Needs the firmware built by `tools/firmware/build-edk2.sh`:
//! set PERP_TEST_FIRMWARE_DIR to its output folder. Also needs QEMU, swtpm,
//! mkfs.vfat and mtools; skipped without them.
//!
//! With PERP_TEST_SIGNED_EFI set to a program signed by Microsoft's UEFI CA
//! (an arm64 `shimaa64.efi.signed`), it also checks that signed programs
//! still start with the keys enrolled.

use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::{Duration, Instant};

use perp_qemu::tools::{Firmware, OWN_FIRMWARE_CODE, OWN_FIRMWARE_VARS};
use perp_qemu::{Platform, QemuTools, QemuVm};
use perp_vm::config::{DisplayMode, VmOptions};
use perp_vm::size::GIB;
use perp_vm::{HostInfo, RuntimePaths, VmBundle, VmConfig};

/// What the serial console showed when it settled.
#[derive(Debug, PartialEq, Eq)]
enum Outcome {
    /// The unsigned program started.
    Ran,
    /// The firmware refused it.
    Refused,
}

#[test]
fn refuses_unsigned_bootloaders_with_microsofts_keys() {
    let Some(dir) = std::env::var_os("PERP_TEST_FIRMWARE_DIR").map(PathBuf::from) else {
        eprintln!(
            "skipping: set PERP_TEST_FIRMWARE_DIR to the output of tools/firmware/build-edk2.sh"
        );
        return;
    };
    if cfg!(target_os = "macos") && std::env::var_os("PERP_RUN_HVF_TESTS").is_none() {
        eprintln!("skipping on macOS: set PERP_RUN_HVF_TESTS=1 to boot with Hypervisor.framework");
        return;
    }
    let tools = match QemuTools::discover() {
        Ok(t) if t.swtpm.is_some() => t,
        other => {
            eprintln!("skipping: QEMU, swtpm or system firmware missing ({other:?})");
            return;
        }
    };
    let tmp = tempfile::tempdir().unwrap();
    let esp = tmp.path().join("esp.img");
    if let Err(e) = make_esp(&esp, &dir.join("Shell.efi")) {
        eprintln!("skipping: cannot make a FAT disk ({e})");
        return;
    }

    let firmware = |vars: &str, keys: bool| QemuTools {
        firmware: Firmware {
            code: dir.join(OWN_FIRMWARE_CODE),
            vars_template: dir.join(vars),
            secure_boot_keys: keys,
        },
        ..tools.clone()
    };

    const SHELL: &[&str] = &["UEFI Interactive Shell"];
    // Without keys (setup mode), anything boots: the disk and console work.
    let open = boot(
        tmp.path(),
        "Open",
        &firmware("perp-aarch64-vars.fd", false),
        &esp,
        SHELL,
    );
    assert_eq!(open.0, Outcome::Ran, "{}", open.1);

    let locked = boot(
        tmp.path(),
        "Locked",
        &firmware(OWN_FIRMWARE_VARS, true),
        &esp,
        SHELL,
    );
    assert_eq!(locked.0, Outcome::Refused, "{}", locked.1);
    assert!(locked.1.contains("Secure Boot"), "{}", locked.1);

    let Some(signed) = std::env::var_os("PERP_TEST_SIGNED_EFI").map(PathBuf::from) else {
        eprintln!("not checking a signed program: PERP_TEST_SIGNED_EFI is not set");
        return;
    };
    let signed_esp = tmp.path().join("signed.img");
    make_esp(&signed_esp, &signed).expect("FAT disk with the signed program");
    // shim starts, then looks for its next stage (grub), which isn't there.
    let shim = boot(
        tmp.path(),
        "Signed",
        &firmware(OWN_FIRMWARE_VARS, true),
        &signed_esp,
        &[
            "grubaa64.efi",
            "start_image",
            "Failed to open",
            "fbaa64.efi",
        ],
    );
    assert_eq!(shim.0, Outcome::Ran, "{}", shim.1);
}

/// A FAT disk with `program` as the removable-media bootloader.
fn make_esp(path: &Path, program: &Path) -> Result<(), String> {
    let run = |cmd: &mut Command| -> Result<(), String> {
        let out = cmd.output().map_err(|e| format!("{cmd:?}: {e}"))?;
        if out.status.success() {
            Ok(())
        } else {
            Err(format!("{cmd:?}: {}", String::from_utf8_lossy(&out.stderr)))
        }
    };
    if !program.is_file() {
        return Err(format!("{} not found", program.display()));
    }
    std::fs::File::create(path)
        .and_then(|f| f.set_len(64 * 1024 * 1024))
        .map_err(|e| e.to_string())?;
    let mkfs = [
        "/usr/sbin/mkfs.vfat",
        "/sbin/mkfs.vfat",
        "/opt/homebrew/sbin/mkfs.fat",
    ]
    .into_iter()
    .find(|p| Path::new(p).is_file())
    .unwrap_or("mkfs.vfat");
    let img = path.to_str().unwrap();
    run(Command::new(mkfs).args(["-F", "32", img]))?;
    run(Command::new("mmd").args(["-i", img, "::/EFI", "::/EFI/BOOT"]))?;
    run(Command::new("mcopy")
        .args(["-i", img])
        .arg(program)
        .arg("::/EFI/BOOT/BOOTAA64.EFI"))
}

/// Starts a VM whose disk is `esp` and watches its console.
fn boot(dir: &Path, name: &str, tools: &QemuTools, esp: &Path, ran: &[&str]) -> (Outcome, String) {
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
    let config = VmConfig::new_windows(name, &host, &options).unwrap();
    let bundle = VmBundle::create(&dir.join("VMs"), config).unwrap();
    std::fs::copy(esp, bundle.disk_path()).unwrap();
    let _lock = bundle.try_lock().unwrap().unwrap();
    let runtime = RuntimePaths::under(dir.join(format!("run-{name}")));

    let mut vm = QemuVm::launch(
        &bundle,
        tools,
        &Platform::detect(),
        &runtime,
        &Default::default(),
    )
    .expect("launch");
    let serial = bundle.logs_dir().join("serial.log");
    let deadline = Instant::now() + Duration::from_secs(240);
    let outcome = loop {
        let text = std::fs::read_to_string(&serial).unwrap_or_default();
        if ran.iter().any(|m| text.contains(m)) {
            break Some(Outcome::Ran);
        }
        if text.contains("Access Denied") || text.contains("Security Violation") {
            break Some(Outcome::Refused);
        }
        if Instant::now() > deadline {
            break None;
        }
        std::thread::sleep(Duration::from_millis(250));
    };
    let text = std::fs::read_to_string(&serial).unwrap_or_default();
    vm.force_stop();
    match outcome {
        Some(o) => (o, text),
        None => panic!(
            "{name}: neither ran nor refused; serial:\n{text}\nqemu.log:\n{}",
            perp_qemu::vm::tail(vm.qemu_log(), 30)
        ),
    }
}
