// Copyright 2026 The Perpendiculars Authors
// SPDX-License-Identifier: Apache-2.0

//! The screen and keyboard the app uses: QEMU's VNC server on the VM's
//! private socket, read into the shared framebuffer file.
//!
//! Boots the firmware and checks that frames of a sane size arrive. With
//! PERP_TEST_FIRMWARE_DIR set (the output of tools/firmware/build-edk2.sh,
//! which has a UEFI shell), it also types a command into the shell through
//! VNC and checks that the shell saw it and the screen changed. Needs QEMU
//! and swtpm; skipped without them.

use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

mod common;
use perp_engine_api::framebuffer::{Frame, FramebufferReader, FramebufferWriter};
use perp_engine_api::keys::mac_to_xt;
use perp_qemu::tools::{Firmware, OWN_FIRMWARE_CODE};
use perp_qemu::vnc::{BUTTON_LEFT, VncClient};
use perp_qemu::{Platform, QemuTools, QemuVm};
use perp_vm::config::{DisplayMode, VmOptions};
use perp_vm::size::GIB;
use perp_vm::{HostInfo, RuntimePaths, VmBundle, VmConfig};

/// "echo perpscreen" and Return, as Mac key codes.
const TYPED: &[u16] = &[14, 8, 4, 31, 49, 35, 14, 15, 35, 1, 8, 15, 14, 14, 45, 36];
const WORD: &str = "perpscreen";

#[test]
fn shows_the_screen_and_takes_keys() {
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
    let config = VmConfig::new_windows("Display Test", &host, &options).unwrap();
    let bundle = VmBundle::create(&tmp.path().join("VMs"), config).unwrap();

    // With our firmware, boot its UEFI shell so there is something to type into.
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
    let mut vm = QemuVm::launch(
        &bundle,
        &tools,
        &Platform::detect(),
        &runtime,
        &Default::default(),
    )
    .expect("launch");
    let qemu_log = || perp_qemu::vm::tail(vm.qemu_log(), 30);

    let deadline = Instant::now() + Duration::from_secs(30);
    let mut client = loop {
        match VncClient::connect(&runtime.display_socket) {
            Ok(c) => break c,
            Err(e) if Instant::now() < deadline => {
                let _ = e;
                std::thread::sleep(Duration::from_millis(200));
            }
            Err(e) => panic!(
                "no VNC on {}: {e}\n{}",
                runtime.display_socket.display(),
                qemu_log()
            ),
        }
    };
    let input = client.input();
    let mut writer = FramebufferWriter::create(&runtime.framebuffer).unwrap();
    let reader = FramebufferReader::open(&runtime.framebuffer).unwrap();
    let stop = Arc::new(AtomicBool::new(false));
    let reading = {
        let stop = Arc::clone(&stop);
        std::thread::spawn(move || client.run(&mut writer, &stop))
    };

    // Frames arrive, with something drawn on them.
    let first = wait_for(Duration::from_secs(120), || {
        reader.frame().filter(|f| lit(f) > 0)
    })
    .unwrap_or_else(|| panic!("no picture; last frame {:?}\n{}", reader.size(), qemu_log()));
    eprintln!("first picture: {}×{}", first.width, first.height);
    save(&first, "1-first-picture");
    assert!(
        first.width >= 640 && first.height >= 480,
        "{}×{}",
        first.width,
        first.height
    );

    // The pointer goes through (the VM has a USB tablet).
    input.pointer(10, 10, 0).unwrap();
    input.pointer(10, 10, BUTTON_LEFT).unwrap();
    input.pointer(10, 10, 0).unwrap();

    if shell.is_some() {
        let serial = bundle.logs_dir().join("serial.log");
        let read_serial = || std::fs::read_to_string(&serial).unwrap_or_default();
        wait_for(Duration::from_secs(180), || {
            read_serial().contains("Shell>").then_some(())
        })
        .unwrap_or_else(|| panic!("no shell prompt; serial:\n{}", read_serial()));
        // Let the screen settle, then type.
        std::thread::sleep(Duration::from_secs(2));
        let before = reader.frame().unwrap();
        save(&before, "2-shell-prompt");
        let deadline = Instant::now() + Duration::from_secs(10);
        for &key in TYPED {
            let xt = mac_to_xt(key).unwrap();
            loop {
                // The scan-code extension is acknowledged in the first update.
                match input.key(xt, true) {
                    Ok(()) => break,
                    Err(_) if Instant::now() < deadline => {
                        std::thread::sleep(Duration::from_millis(100))
                    }
                    Err(e) => panic!("keys: {e}"),
                }
            }
            input.key(xt, false).unwrap();
            std::thread::sleep(Duration::from_millis(60));
        }
        // The shell ran the command: the word on a line of its own (the
        // echo of the typing is interleaved with cursor movements).
        wait_for(Duration::from_secs(60), || {
            read_serial()
                .lines()
                .any(|l| l.trim() == WORD)
                .then_some(())
        })
        .unwrap_or_else(|| panic!("the shell did not get the keys; serial:\n{}", read_serial()));
        let after = wait_for(Duration::from_secs(10), || {
            reader.frame().filter(|f| f.pixels != before.pixels)
        });
        assert!(after.is_some(), "typing did not change the screen");
        // The typing and the shell's answer, once it has drawn them.
        std::thread::sleep(Duration::from_secs(1));
        save(&reader.frame().unwrap(), "3-typed-through-vnc");
    }

    // The pixels the engine compares during an install (QMP screendump).
    // QEMU writes it in its own folder (all its sandbox lets it write),
    // and it is removed after.
    let pixels = vm.screen_pixels().expect("screen pixels");
    assert!(pixels.starts_with(b"P6"), "not a PPM");
    let dumps = std::fs::canonicalize(tmp.path().join("run/qemu-tmp")).ok();
    assert!(
        dumps.is_none_or(|d| !d.join("screendump").exists()),
        "the dump is removed"
    );
    // A screenshot anywhere the engine is asked for (perp-mcp's own
    // folder, say), though QEMU cannot write there itself.
    let shot = tmp.path().join("elsewhere/screen.png");
    std::fs::create_dir_all(shot.parent().unwrap()).unwrap();
    assert_eq!(vm.screenshot(&shot).expect("screenshot"), "png");
    assert!(std::fs::read(&shot).unwrap().starts_with(b"\x89PNG"));

    stop.store(true, Ordering::Release);
    vm.force_stop();
    // The connection ends with QEMU.
    reading.join().unwrap().unwrap();
}

/// With PERP_TEST_SCREENSHOTS set to a folder, saves `frame` there as a
/// PPM picture (exactly what the app would draw).
fn save(frame: &Frame, name: &str) {
    let Some(dir) = std::env::var_os("PERP_TEST_SCREENSHOTS").map(PathBuf::from) else {
        return;
    };
    std::fs::create_dir_all(&dir).unwrap();
    let mut ppm = format!("P6\n{} {}\n255\n", frame.width, frame.height).into_bytes();
    for px in frame.pixels.as_chunks::<4>().0 {
        ppm.extend_from_slice(&[px[2], px[1], px[0]]);
    }
    std::fs::write(dir.join(format!("{name}.ppm")), ppm).unwrap();
}

/// How many pixels are not black.
fn lit(f: &Frame) -> usize {
    f.pixels
        .as_chunks::<4>()
        .0
        .iter()
        .filter(|p| p[0] > 16 || p[1] > 16 || p[2] > 16)
        .count()
}

fn wait_for<T>(limit: Duration, mut check: impl FnMut() -> Option<T>) -> Option<T> {
    let deadline = Instant::now() + limit;
    loop {
        if let Some(v) = check() {
            return Some(v);
        }
        if Instant::now() > deadline {
            return None;
        }
        std::thread::sleep(Duration::from_millis(250));
    }
}
