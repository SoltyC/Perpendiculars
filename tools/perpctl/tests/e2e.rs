// Copyright 2026 The Perpendiculars Authors
// SPDX-License-Identifier: Apache-2.0

//! End to end: the real `perpctl` and `perp-engine` binaries create a VM
//! with an unattended setup disc, boot it in QEMU (UEFI firmware, software
//! TPM), control it, stop it and delete it.
//!
//! A tiny fake "Windows ISO" is used, so the firmware finds nothing to boot;
//! everything up to that point is real. Skipped when QEMU, swtpm, firmware or
//! an ISO tool is missing.

use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};

struct Env {
    _tmp: tempfile::TempDir,
    home: PathBuf,
    runtime: PathBuf,
}

impl Env {
    fn perpctl(&self, args: &[&str], stdin: Option<&str>) -> Output {
        let mut cmd = Command::new(env!("CARGO_BIN_EXE_perpctl"));
        cmd.args(args)
            .env("PERP_HOME", &self.home)
            .env("PERP_RUNTIME_DIR", &self.runtime)
            .env("PERP_ENGINE", env!("CARGO_BIN_EXE_perp-engine"))
            // An English Mac with a Swiss German keyboard.
            .env("PERP_MAC_KEYBOARD", "com.apple.keylayout.Swiss German")
            // A Mac short of memory: the engine asks Windows for some back.
            .env("PERP_MEMORY_PRESSURE", "critical")
            // On battery: the battery profile slows Windows down.
            .env("PERP_POWER_SOURCE", "battery")
            .stdin(if stdin.is_some() {
                Stdio::piped()
            } else {
                Stdio::null()
            })
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        let mut child = cmd.spawn().unwrap();
        if let Some(input) = stdin {
            child
                .stdin
                .take()
                .unwrap()
                .write_all(input.as_bytes())
                .unwrap();
        }
        child.wait_with_output().unwrap()
    }

    fn ok(&self, args: &[&str], stdin: Option<&str>) -> String {
        let out = self.perpctl(args, stdin);
        let text = format!(
            "{}{}",
            String::from_utf8_lossy(&out.stdout),
            String::from_utf8_lossy(&out.stderr)
        );
        assert!(out.status.success(), "perpctl {args:?} failed:\n{text}");
        text
    }
}

fn have(tool: &str) -> bool {
    Command::new("sh")
        .args(["-c", &format!("command -v {tool}")])
        .output()
        .is_ok_and(|o| o.status.success())
}

fn make_iso(dir: &Path, files: &[(&str, &str)], out: &Path) {
    for (path, content) in files {
        let p = dir.join(path);
        std::fs::create_dir_all(p.parent().unwrap()).unwrap();
        std::fs::write(p, content).unwrap();
    }
    let st = Command::new("xorriso")
        .args(["-as", "mkisofs", "-quiet", "-J", "-R", "-o"])
        .arg(out)
        .arg(dir)
        .status()
        .unwrap();
    assert!(st.success());
}

#[test]
fn create_start_control_stop_delete() {
    if cfg!(target_os = "macos")
        || !have("xorriso")
        || perp_qemu::QemuTools::discover()
            .map(|t| t.swtpm.is_none())
            .unwrap_or(true)
    {
        eprintln!("skipping: needs xorriso, QEMU, swtpm and aarch64 firmware");
        return;
    }
    let tmp = tempfile::tempdir().unwrap();
    let env = Env {
        home: tmp.path().join("home"),
        runtime: tmp.path().join("run"),
        _tmp: tmp,
    };
    let base = env._tmp.path();

    let win_iso = base.join("Win11_ARM64.iso");
    make_iso(
        &base.join("win"),
        &[("efi/boot/bootaa64.efi", "x"), ("sources/install.wim", "x")],
        &win_iso,
    );
    let x64_iso = base.join("Win11_x64.iso");
    make_iso(
        &base.join("x64"),
        &[("efi/boot/bootx64.efi", "x"), ("sources/install.wim", "x")],
        &x64_iso,
    );
    let virtio = base.join("virtio-win.iso");
    make_iso(
        &base.join("virtio"),
        &[
            ("NetKVM/w11/ARM64/netkvm.inf", "x"),
            ("NetKVM/w11/amd64/netkvm.inf", "x"),
            ("vioserial/w11/ARM64/vioser.inf", "x"),
        ],
        &virtio,
    );

    // An x64 ISO is refused with an explanation.
    let out = env.perpctl(
        &[
            "create",
            "Bad",
            "--iso",
            x64_iso.to_str().unwrap(),
            "--no-password",
        ],
        None,
    );
    assert!(!out.status.success());
    assert!(String::from_utf8_lossy(&out.stderr).contains("x64"));

    let text = env.ok(
        &[
            "create",
            "Test VM",
            "--iso",
            win_iso.to_str().unwrap(),
            "--drivers",
            virtio.to_str().unwrap(),
            "--cpus",
            "2",
            "--memory",
            "4G",
            "--user",
            "Ada",
            "--password-stdin",
            "--headless",
            "--locale",
            "en-GB",
            "--time-zone",
            "GMT Standard Time",
        ],
        Some("correct horse\n"),
    );
    assert!(text.contains("drivers: NetKVM, vioserial"), "{text}");
    // Windows in British English, typing on the Mac's Swiss German keys.
    assert!(
        text.contains("Windows in en-GB, formats en-GB, keyboard 0807:00000807"),
        "{text}"
    );

    // The bundle and its setup disc.
    let bundle = env.home.join("VMs/Test VM.perpvm");
    assert!(bundle.join("config.json").is_file());
    let setup_iso = bundle.join("setup.iso");
    let listing = Command::new("xorriso")
        .arg("-indev")
        .arg(&setup_iso)
        .args(["-find", "/", "-type", "f"])
        .output()
        .unwrap();
    let listing = String::from_utf8_lossy(&listing.stdout);
    for f in [
        "'/autounattend.xml'",
        "'/perp/setup.cmd'",
        "'/$WinPeDriver$/NetKVM/netkvm.inf'",
        "'/$WinPeDriver$/vioserial/vioser.inf'",
    ] {
        assert!(
            listing.contains(f),
            "{f} missing from setup.iso:\n{listing}"
        );
    }
    let extract = base.join("autounattend.xml");
    let st = Command::new("xorriso")
        .args(["-osirrox", "on", "-indev"])
        .arg(&setup_iso)
        .args(["-extract", "/autounattend.xml"])
        .arg(&extract)
        .output()
        .unwrap();
    assert!(st.status.success());
    let xml = std::fs::read_to_string(&extract).unwrap();
    assert!(xml.contains("<Name>Ada</Name>") && xml.contains("<UILanguage>en-GB</UILanguage>"));
    assert!(
        xml.contains("<InputLocale>0807:00000807</InputLocale>"),
        "{xml}"
    );
    assert!(
        xml.contains("<TimeZone>GMT Standard Time</TimeZone>") && !xml.contains("correct horse")
    );

    // Shared folders: configured before the start.
    let docs = base.join("Mac Docs");
    let music = base.join("Music");
    std::fs::create_dir_all(&docs).unwrap();
    std::fs::create_dir_all(&music).unwrap();
    let text = env.ok(&["share", "add", "Test VM", docs.to_str().unwrap()], None);
    assert!(text.contains("as \"Mac Docs\""), "{text}");
    env.ok(
        &[
            "share",
            "add",
            "Test VM",
            music.to_str().unwrap(),
            "--as",
            "Tunes",
            "--read-only",
        ],
        None,
    );
    assert!(
        !env.perpctl(&["share", "add", "Test VM", docs.to_str().unwrap()], None)
            .status
            .success(),
        "a folder can be shared once"
    );
    let list = env.ok(&["share", "list", "Test VM"], None);
    assert!(
        list.contains("Mac Docs") && list.contains("Tunes") && list.contains("(read-only)"),
        "{list}"
    );

    // Saving battery.
    let out = env.perpctl(&["set", "Test VM", "--power", "max"], None);
    assert!(!out.status.success(), "max is not a profile");
    env.ok(&["set", "Test VM", "--power", "battery"], None);

    // Start, control, stop.
    let text = env.ok(&["start", "Test VM"], None);
    assert!(text.contains("is running"), "{text}");
    assert!(text.contains("First boot"), "{text}");
    let logs = env.ok(&["logs", "Test VM", "--lines", "200"], None);

    // The Mac is short of memory (PERP_MEMORY_PRESSURE): Windows is asked
    // to keep 3 GiB of its 4 (QEMU takes the target before Windows has a
    // balloon driver; nothing is given back without one).
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(20);
    loop {
        let logs = env.ok(&["logs", "Test VM", "--lines", "300"], None);
        if logs.contains("memory: the Mac is short of memory (critical): asking Windows to keep 3")
        {
            assert!(!logs.contains("could not set the balloon"), "{logs}");
            break;
        }
        assert!(std::time::Instant::now() < deadline, "{logs}");
        std::thread::sleep(std::time::Duration::from_millis(250));
    }
    let status = env.ok(&["status", "Test VM"], None);
    assert!(!status.contains("given back"), "{status}");

    // On battery (PERP_POWER_SOURCE) with the battery profile: QEMU is
    // moved to the background at the engine's first look.
    let power_logs = env.ok(&["logs", "Test VM", "--lines", "300"], None);
    assert!(
        power_logs.contains("power: on battery: Windows runs on the efficiency cores"),
        "{power_logs}"
    );
    assert!(
        status.contains("power         battery (on battery"),
        "{status}"
    );
    let json: serde_json::Value =
        serde_json::from_str(&env.ok(&["status", "Test VM", "--json"], None)).unwrap();
    assert_eq!(json["power"], "battery");
    assert_eq!(json["power_saving"], true);

    // One file with what is needed to understand a problem.
    let report = env.home.join("report.txt");
    let out = env.ok(
        &[
            "diagnose",
            "Test VM",
            "--json",
            "--output",
            report.to_str().unwrap(),
        ],
        None,
    );
    let saved: serde_json::Value = serde_json::from_str(&out).unwrap();
    assert_eq!(saved["path"], report.to_str().unwrap());
    let text = std::fs::read_to_string(&report).unwrap();
    for part in [
        "Perpendiculars diagnostics: Test VM\n",
        "## Setup checks",
        "\"state\": \"running\"",
        "## Files in the bundle",
        "\nconfig.json  ",
        "## Engine log (last",
        "## QEMU log (last",
    ] {
        assert!(text.contains(part), "no {part:?} in\n{text}");
    }

    let samba = perp_qemu::smb::SmbTools::discover();
    if let Some(tools) = &samba {
        assert!(logs.contains("sharing Mac Docs"), "{logs}");
        assert!(logs.contains("guestfwd=tcp:10.0.2.4:445-cmd:"), "{logs}");
        // Samba's RPC server runs for the share lists.
        if tools.rpc.is_some() {
            let pipe = std::fs::read_dir(&env.runtime)
                .unwrap()
                .map(|e| e.unwrap().path().join("smb/ncalrpc/np/srvsvc"))
                .find(|p| p.exists());
            assert!(pipe.is_some(), "no share-listing pipe\n{logs}");
            assert!(!logs.contains("list the shares"), "{logs}");
        }
    } else {
        assert!(logs.contains("brew install samba"), "{logs}");
    }
    assert!(
        env.ok(&["status", "Test VM"], None)
            .contains("Test VM: running")
    );
    env.ok(&["pause", "Test VM"], None);
    assert!(
        env.ok(&["status", "Test VM"], None)
            .contains("Test VM: paused")
    );
    env.ok(&["resume", "Test VM"], None);
    assert!(env.ok(&["list"], None).contains("running"));
    // Machine-readable status, as the app reads it.
    let json: serde_json::Value =
        serde_json::from_str(&env.ok(&["status", "Test VM", "--json"], None)).unwrap();
    assert_eq!(json["state"], "running");
    assert_eq!(json["cpus"], 2);
    assert_eq!(json["install_pending"], true);
    assert!(json["uptime_secs"].is_u64());
    let all: serde_json::Value = serde_json::from_str(&env.ok(&["list", "--json"], None)).unwrap();
    assert_eq!(all[0]["name"], "Test VM");
    assert_eq!(all[0]["discs"][0], "installer");
    // A picture of the firmware's screen.
    let shot = base.join("screen.png");
    let text = env.ok(
        &["screenshot", "Test VM", "-o", shot.to_str().unwrap()],
        None,
    );
    assert!(text.contains("Saved"), "{text}");
    let png = std::fs::read(&shot).unwrap();
    assert!(png.starts_with(b"\x89PNG\r\n\x1a\n"), "not a PNG");
    // Width and height from the IHDR chunk.
    let width = u32::from_be_bytes(png[16..20].try_into().unwrap());
    let height = u32::from_be_bytes(png[20..24].try_into().unwrap());
    assert!(width >= 640 && height >= 480, "{width}x{height}");

    // The live screen the app shows, and input for it.
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(60);
    let json = loop {
        let json: serde_json::Value =
            serde_json::from_str(&env.ok(&["status", "Test VM", "--json"], None)).unwrap();
        if json["screen"]["connected"] == true && json["screen"]["width"].as_u64() >= Some(640) {
            break json;
        }
        assert!(
            std::time::Instant::now() < deadline,
            "the screen never connected: {json}"
        );
        std::thread::sleep(std::time::Duration::from_millis(250));
    };
    let fb = PathBuf::from(json["screen"]["framebuffer"].as_str().unwrap());
    let frame = perp_engine_api::framebuffer::FramebufferReader::open(&fb)
        .unwrap()
        .frame()
        .expect("a picture in the framebuffer");
    assert!(frame.width >= 640 && frame.height >= 480);
    let socket = PathBuf::from(json["engine_socket"].as_str().unwrap());
    let mut engine = perp_engine_api::EngineClient::connect(&socket).unwrap();
    engine
        .call(&perp_engine_api::Request::Input {
            events: vec![
                perp_engine_api::InputEvent::Pointer {
                    x: 100,
                    y: 100,
                    buttons: 0,
                },
                perp_engine_api::InputEvent::Scroll {
                    x: 100,
                    y: 100,
                    buttons: 0,
                    dx: 0,
                    dy: -1,
                },
            ],
        })
        .expect("pointer input");
    // Keys need QEMU's scan-code extension, acknowledged after connecting.
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
    let key = |down| perp_engine_api::Request::Input {
        events: vec![perp_engine_api::InputEvent::Key {
            mac_keycode: 53, // Escape
            down,
        }],
    };
    while let Err(e) = engine.call(&key(true)) {
        assert!(std::time::Instant::now() < deadline, "keys: {e:?}");
        std::thread::sleep(std::time::Duration::from_millis(100));
    }
    engine.call(&key(false)).expect("key up");
    drop(engine);
    // Settings can't change while running.
    assert!(
        !env.perpctl(&["set", "Test VM", "--cpus", "1"], None)
            .status
            .success()
    );
    assert!(
        !env.perpctl(&["delete", "Test VM", "--yes"], None)
            .status
            .success()
    );
    for args in [
        &["snapshot", "take", "Test VM"][..],
        &["clone", "Test VM", "Copy"],
        &["rename", "Test VM", "Other"],
    ] {
        let out = env.perpctl(args, None);
        assert!(!out.status.success(), "{args:?} worked while running");
        assert!(String::from_utf8_lossy(&out.stderr).contains("stop it first"));
    }
    // Starting twice is harmless.
    assert!(
        env.ok(&["start", "Test VM"], None)
            .contains("already running")
    );

    // QEMU cannot save an NVMe disk: suspend says so and the VM runs on.
    let out = env.perpctl(&["suspend", "Test VM"], None);
    assert!(!out.status.success());
    assert!(
        String::from_utf8_lossy(&out.stderr).contains("NVMe"),
        "{out:?}"
    );
    assert!(env.ok(&["status", "Test VM"], None).contains("running"));

    // ramfb has a fixed size.
    let out = env.perpctl(&["resize", "Test VM", "1280x720"], None);
    assert!(!out.status.success());
    assert!(
        String::from_utf8_lossy(&out.stderr).contains("fixed size"),
        "{out:?}"
    );
    // Windows Setup has no driver for the resizable display.
    let out = env.perpctl(&["set", "Test VM", "--resizable-display"], None);
    assert!(!out.status.success());

    // USB passthrough. This machine may have no USB devices, but QEMU
    // takes a device that is not plugged in yet and waits for it.
    let out = env.perpctl(&["usb", "list", "Test VM"], None);
    assert!(out.status.success(), "{out:?}");
    let text = String::from_utf8_lossy(
        &env.perpctl(&["usb", "attach", "Test VM", "1d6b:0104"], None)
            .stderr,
    )
    .into_owned();
    assert!(
        text.contains("no USB device 1d6b:0104 is plugged in"),
        "{text}"
    );
    let mut engine = perp_engine_api::EngineClient::connect(&socket).unwrap();
    let reply = engine
        .call(&perp_engine_api::Request::UsbAttach {
            vendor_id: 0x1d6b,
            product_id: 0x0104,
            bus: None,
            address: None,
        })
        .unwrap();
    assert_eq!(reply["id"], "usb1", "{reply}");
    assert!(
        engine
            .call(&perp_engine_api::Request::UsbAttach {
                vendor_id: 0x1d6b,
                product_id: 0x0104,
                bus: None,
                address: None,
            })
            .is_err(),
        "attached twice"
    );
    let json: serde_json::Value =
        serde_json::from_str(&env.ok(&["usb", "list", "Test VM", "--json"], None)).unwrap();
    assert_eq!(json["attached"][0]["id"], "usb1", "{json}");
    assert!(
        env.ok(&["usb", "list", "Test VM"], None)
            .contains("1d6b:0104")
    );
    let text = env.ok(&["usb", "detach", "Test VM", "1d6b:0104"], None);
    assert!(text.contains("back to the Mac"), "{text}");
    let json: serde_json::Value =
        serde_json::from_str(&env.ok(&["usb", "list", "Test VM", "--json"], None)).unwrap();
    assert_eq!(json["attached"], serde_json::json!([]), "{json}");
    assert!(
        !env.perpctl(&["usb", "detach", "Test VM", "usb1"], None)
            .status
            .success()
    );

    let text = env.ok(&["stop", "Test VM", "--force"], None);
    assert!(text.contains("stopped"), "{text}");
    assert!(
        env.ok(&["status", "Test VM"], None)
            .contains("Test VM: stopped")
    );
    assert!(!fb.exists(), "the screen file outlived the VM");
    if samba.is_some_and(|t| t.rpc.is_some()) {
        // samba-dcerpcd and its services stopped with the VM.
        let left = Command::new("pgrep")
            .arg("-f")
            .arg(env.runtime.to_str().unwrap())
            .output()
            .unwrap();
        assert!(
            left.stdout.is_empty(),
            "still running: {}",
            String::from_utf8_lossy(&left.stdout)
        );
    }
    let logs = env.ok(&["logs", "Test VM"], None);
    assert!(logs.contains("display: connected"), "{logs}");
    assert!(
        logs.contains("UEFI firmware"),
        "firmware never ran:\n{logs}"
    );

    // Moving to the virtio disk needs an installed Windows.
    let out = env.perpctl(&["set", "Test VM", "--fast-disk"], None);
    assert!(!out.status.success());
    assert!(
        String::from_utf8_lossy(&out.stderr).contains("not installed yet"),
        "{out:?}"
    );

    // After installation: settings, finish-setup, delete.
    env.ok(
        &[
            "set",
            "Test VM",
            "--cpus",
            "1",
            "--forward",
            "tcp:13389:3389",
        ],
        None,
    );
    let text = env.ok(&["finish-setup", "Test VM"], None);
    assert!(text.contains("Detached 3 disc(s)"), "{text}");
    assert!(!setup_iso.exists());
    let st = env.ok(&["status", "Test VM"], None);
    assert!(
        st.contains("cpus          1") && st.contains("13389"),
        "{st}"
    );

    // The disk grows (never shrinks).
    let text = env.ok(&["set", "Test VM", "--disk", "200G"], None);
    assert!(text.contains("The disk is now 200 GiB"), "{text}");
    assert_eq!(
        std::fs::metadata(bundle.join("disk.img")).unwrap().len(),
        200 << 30
    );
    let out = env.perpctl(&["set", "Test VM", "--disk", "100G"], None);
    assert!(!out.status.success());
    assert!(String::from_utf8_lossy(&out.stderr).contains("only grow"));

    // Moving an installed Windows to the virtio disk: the next start adds
    // an empty virtio disk for Windows to install its driver for; the disk
    // stays NVMe until Windows reports the driver and shuts down.
    let text = env.ok(&["set", "Test VM", "--fast-disk"], None);
    assert!(text.contains("To move to the virtio disk"), "{text}");
    let status = || -> serde_json::Value {
        serde_json::from_str(&env.ok(&["status", "Test VM", "--json"], None)).unwrap()
    };
    let st = status();
    assert_eq!(st["disk_interface"], "nvme");
    assert_eq!(st["switching_to_virtio"], true);
    assert_eq!(st["can_suspend"], false);
    // And the resizable display, in the same start.
    let text = env.ok(&["set", "Test VM", "--resizable-display"], None);
    assert!(text.contains("follows the window's size"), "{text}");
    assert_eq!(status()["display_adapter"], "virtio-gpu");
    env.ok(&["start", "Test VM"], None);
    let st = env.ok(&["status", "Test VM"], None);
    assert!(
        st.contains("waiting for Windows to install the virtio disk driver"),
        "{st}"
    );
    let qemu_log = std::fs::read_to_string(bundle.join("logs/qemu.log")).unwrap();
    let last_start = qemu_log.rsplit("=== ").next().unwrap();
    assert!(
        last_start.contains("null-co,node-name=virtio-prep")
            && last_start.contains("serial=PERP-VIRTIO-PREP"),
        "{last_start}"
    );
    assert!(
        last_start.contains("virtio-gpu-pci,id=gpu0") && !last_start.contains("ramfb"),
        "{last_start}"
    );
    // The window's size goes to QEMU, which passes it to virtio-gpu (the
    // firmware does not change its mode, Windows' driver would).
    let text = env.ok(&["resize", "Test VM", "1513x901"], None);
    assert!(text.contains("1512×900 at 100%"), "{text}");
    // A Retina window: its pixels, at 200% (asked again below at 1x).
    let text = env.ok(&["resize", "Test VM", "3024x1888", "--scale", "200"], None);
    assert!(text.contains("3024×1888 at 200%"), "{text}");
    env.ok(&["resize", "Test VM", "1513x901"], None);
    let out = env.perpctl(&["resize", "Test VM", "big"], None);
    assert!(!out.status.success());
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(15);
    loop {
        let logs = env.ok(&["logs", "Test VM", "--lines", "200"], None);
        if logs.contains("display: QEMU passed the size to Windows' display driver") {
            assert!(logs.contains("display: asked for 1512×900"), "{logs}");
            break;
        }
        assert!(std::time::Instant::now() < deadline, "{logs}");
        std::thread::sleep(std::time::Duration::from_millis(200));
    }
    let st = env.ok(&["status", "Test VM"], None);
    assert!(st.contains("resizable"), "{st}");
    env.ok(&["stop", "Test VM", "--force"], None);
    let logs = env.ok(&["logs", "Test VM"], None);
    assert!(logs.contains("moving to the virtio disk"), "{logs}");
    // No guest tools said viostor was installed: nothing switched.
    assert_eq!(status()["disk_interface"], "nvme");
    assert_eq!(status()["switching_to_virtio"], true);
    let text = env.ok(&["set", "Test VM", "--nvme", "--fixed-display"], None);
    assert!(text.contains("NVMe again"), "{text}");
    assert!(text.contains("fixed size again"), "{text}");
    assert_eq!(status()["switching_to_virtio"], false);
    assert_eq!(status()["display_adapter"], "ramfb");

    let host: serde_json::Value = serde_json::from_str(&env.ok(&["info", "--json"], None)).unwrap();
    assert!(host["max_cpus"].as_u64().unwrap() >= 1);
    assert_eq!(host["min_memory_mib"], 4096);

    // Snapshots: take, list, restore, rename, delete.
    let nvram = bundle.join("nvram.fd");
    assert!(nvram.is_file(), "the firmware made no UEFI variables");
    let text = env.ok(&["snapshot", "take", "Test VM", "Booted once"], None);
    assert!(text.contains("Saved \"Booted once\""), "{text}");
    let vars = std::fs::read(&nvram).unwrap();
    std::fs::write(&nvram, b"changed since").unwrap();
    env.ok(&["snapshot", "take", "Test VM"], None);
    let list = env.ok(&["snapshot", "list", "Test VM"], None);
    assert!(
        list.contains("Booted once") && list.contains("Snapshot 1"),
        "{list}"
    );
    // Restoring asks first; without a terminal it needs --yes.
    assert!(
        !env.perpctl(&["snapshot", "restore", "Test VM", "Booted once"], None)
            .status
            .success()
    );
    env.ok(
        &["snapshot", "restore", "Test VM", "Booted once", "--yes"],
        None,
    );
    assert_eq!(std::fs::read(&nvram).unwrap(), vars);
    env.ok(
        &["snapshot", "rename", "Test VM", "Snapshot 1", "Later"],
        None,
    );
    let json: serde_json::Value =
        serde_json::from_str(&env.ok(&["snapshot", "list", "Test VM", "--json"], None)).unwrap();
    let names: Vec<&str> = json
        .as_array()
        .unwrap()
        .iter()
        .map(|s| s["name"].as_str().unwrap())
        .collect();
    assert_eq!(names, ["Booted once", "Later"]);
    env.ok(&["snapshot", "delete", "Test VM", "Later", "--yes"], None);
    let status: serde_json::Value =
        serde_json::from_str(&env.ok(&["status", "Test VM", "--json"], None)).unwrap();
    assert_eq!(status["snapshots"].as_array().unwrap().len(), 1);

    // Changing shared folders the way the app does.
    env.ok(
        &[
            "set",
            "Test VM",
            "--clear-shares",
            "--share-read-only",
            docs.to_str().unwrap(),
        ],
        None,
    );
    let status: serde_json::Value =
        serde_json::from_str(&env.ok(&["status", "Test VM", "--json"], None)).unwrap();
    let shares = status["shared_folders"].as_array().unwrap();
    assert_eq!(shares.len(), 1, "{status}");
    assert_eq!(shares[0]["name"], "Mac Docs");
    assert_eq!(shares[0]["read_only"], true);
    env.ok(&["share", "remove", "Test VM", "mac docs"], None);
    assert!(
        env.ok(&["share", "list", "Test VM"], None)
            .contains("shares no folders")
    );

    // Clone and rename.
    let text = env.ok(&["clone", "Test VM", "Copy"], None);
    assert!(text.contains("Port forwards were not copied"), "{text}");
    let copy = env.home.join("VMs/Copy.perpvm");
    assert_eq!(std::fs::read(copy.join("nvram.fd")).unwrap(), vars);
    let a: serde_json::Value =
        serde_json::from_str(&std::fs::read_to_string(bundle.join("config.json")).unwrap())
            .unwrap();
    let b: serde_json::Value =
        serde_json::from_str(&std::fs::read_to_string(copy.join("config.json")).unwrap()).unwrap();
    assert_ne!(a["id"], b["id"]);
    env.ok(&["rename", "Copy", "Second"], None);
    assert!(env.home.join("VMs/Second.perpvm").is_dir());
    env.ok(&["delete", "Second", "--yes"], None);

    env.ok(&["delete", "Test VM", "--yes"], None);
    assert!(!bundle.exists());
    assert!(env.ok(&["list"], None).contains("No VMs yet"));
}

/// The first-boot path for real: the empty disk fails to boot, the firmware
/// moves on to the installer disc, the disc prints Windows' "Press any key to
/// boot from CD or DVD" prompt and waits, the engine sees the prompt on the
/// serial console and presses a key, and the disc carries on.
///
/// The "installer" is a UEFI Shell script (`startup.nsh`) on the disc's EFI
/// boot image. The built-in shell is unsigned, so this uses firmware without
/// Secure Boot keys. Skipped when that firmware or mtools is missing.
#[test]
fn answers_the_installer_prompt() {
    let code = Path::new("/usr/share/AAVMF/AAVMF_CODE.fd");
    let vars = Path::new("/usr/share/AAVMF/AAVMF_VARS.fd");
    if cfg!(target_os = "macos")
        || !code.is_file()
        || !vars.is_file()
        || !have("mkfs.fat")
        || !have("mcopy")
        || !have("xorriso")
        || !have("swtpm")
    {
        eprintln!("skipping: needs Debian AAVMF firmware, dosfstools, mtools, xorriso and swtpm");
        return;
    }
    let tmp = tempfile::tempdir().unwrap();
    let env = Env {
        home: tmp.path().join("home"),
        runtime: tmp.path().join("run"),
        _tmp: tmp,
    };
    let base = env._tmp.path();

    let tree = base.join("iso");
    std::fs::create_dir_all(tree.join("efi/boot")).unwrap();
    std::fs::create_dir_all(tree.join("sources")).unwrap();
    std::fs::write(tree.join("efi/boot/bootaa64.efi"), "x").unwrap();
    std::fs::write(tree.join("sources/install.wim"), "x").unwrap();
    let script = base.join("startup.nsh");
    std::fs::write(&script, "echo \"Press any key to boot from CD or DVD..\"\r\npause\r\necho \"PERP-KEY-RECEIVED\"\r\nreset -s\r\n").unwrap();
    let img = tree.join("efi/boot/efiboot.img");
    assert!(
        Command::new("mkfs.fat")
            .args(["-C"])
            .arg(&img)
            .arg("1440")
            .output()
            .unwrap()
            .status
            .success()
    );
    assert!(
        Command::new("mcopy")
            .arg("-i")
            .arg(&img)
            .arg(&script)
            .arg("::/startup.nsh")
            .status()
            .unwrap()
            .success()
    );
    let iso = base.join("installer.iso");
    let st = Command::new("xorriso")
        .args([
            "-as",
            "mkisofs",
            "-quiet",
            "-J",
            "-R",
            "-e",
            "efi/boot/efiboot.img",
            "-no-emul-boot",
            "-o",
        ])
        .arg(&iso)
        .arg(&tree)
        .output()
        .unwrap();
    assert!(st.status.success());

    let run = |args: &[&str]| {
        let out = Command::new(env!("CARGO_BIN_EXE_perpctl"))
            .args(args)
            .env("PERP_HOME", &env.home)
            .env("PERP_RUNTIME_DIR", &env.runtime)
            .env("PERP_ENGINE", env!("CARGO_BIN_EXE_perp-engine"))
            .env("PERP_FIRMWARE_CODE", code)
            .env("PERP_FIRMWARE_VARS", vars)
            .stdin(Stdio::null())
            .output()
            .unwrap();
        let text = format!(
            "{}{}",
            String::from_utf8_lossy(&out.stdout),
            String::from_utf8_lossy(&out.stderr)
        );
        assert!(out.status.success(), "perpctl {args:?}:\n{text}");
        text
    };
    run(&[
        "create",
        "Prompt",
        "--iso",
        iso.to_str().unwrap(),
        "--no-password",
        "--headless",
        "--cpus",
        "2",
        "--memory",
        "4G",
    ]);
    run(&["start", "Prompt"]);

    // The script shuts the VM down once it got its key.
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(240);
    while !run(&["status", "Prompt"]).contains("Prompt: stopped") {
        assert!(
            std::time::Instant::now() < deadline,
            "VM never finished:\n{}",
            run(&["logs", "Prompt"])
        );
        std::thread::sleep(std::time::Duration::from_secs(1));
    }
    let logs = run(&["logs", "Prompt", "--lines", "400"]);
    // Either trigger may come first: the prompt on the console, or the
    // firmware starting the disc (Windows' own loader shows its prompt only
    // on screen). With the key pressed, the VM can stop before the other
    // shows up in the log.
    assert!(
        logs.contains("installer prompt on the console: pressing a key")
            || logs.contains("installer disc starting: pressing a key for its prompt"),
        "{logs}"
    );
    assert!(
        logs.contains("PERP-KEY-RECEIVED"),
        "the disc never got its key press:\n{logs}"
    );
    let nvme = logs.find("NVMe").expect("disk boot attempted");
    let usb = logs
        .find("USB HARDDRIVE")
        .expect("installer boot attempted");
    assert!(
        nvme < usb,
        "the empty disk must be tried before the installer"
    );
}

#[test]
fn suspends_and_resumes() {
    if cfg!(target_os = "macos")
        || !have("xorriso")
        || perp_qemu::QemuTools::discover()
            .map(|t| t.swtpm.is_none())
            .unwrap_or(true)
    {
        eprintln!("skipping: needs xorriso, QEMU, swtpm and aarch64 firmware");
        return;
    }
    let tmp = tempfile::tempdir().unwrap();
    let env = Env {
        home: tmp.path().join("home"),
        runtime: tmp.path().join("run"),
        _tmp: tmp,
    };
    let base = env._tmp.path();
    let win_iso = base.join("Win11_ARM64.iso");
    make_iso(
        &base.join("win"),
        &[("efi/boot/bootaa64.efi", "x"), ("sources/install.wim", "x")],
        &win_iso,
    );
    let no_viostor = base.join("old-virtio-win.iso");
    make_iso(
        &base.join("old"),
        &[("NetKVM/w11/ARM64/netkvm.inf", "x")],
        &no_viostor,
    );
    let virtio = base.join("virtio-win.iso");
    make_iso(
        &base.join("virtio"),
        &[
            ("NetKVM/w11/ARM64/netkvm.inf", "x"),
            ("viostor/w11/ARM64/viostor.inf", "x"),
        ],
        &virtio,
    );
    let create = |name: &str, drivers: &Path| {
        env.perpctl(
            &[
                "create",
                name,
                "--iso",
                win_iso.to_str().unwrap(),
                "--drivers",
                drivers.to_str().unwrap(),
                "--fast-disk",
                "--no-password",
                "--headless",
                "--memory",
                "4G",
            ],
            None,
        )
    };

    // Windows Setup could not find a virtio disk without viostor.
    let out = create("No Driver", &no_viostor);
    assert!(!out.status.success());
    assert!(String::from_utf8_lossy(&out.stderr).contains("viostor"));
    assert!(!env.home.join("VMs/No Driver.perpvm").exists());

    let out = create("Sleepy", &virtio);
    let text = String::from_utf8_lossy(&out.stdout);
    assert!(
        out.status.success(),
        "{text}{}",
        String::from_utf8_lossy(&out.stderr)
    );
    assert!(text.contains("disk: virtio"), "{text}");
    let status = || -> serde_json::Value {
        serde_json::from_str(&env.ok(&["status", "Sleepy", "--json"], None)).unwrap()
    };
    assert_eq!(status()["can_suspend"], true);

    env.ok(&["start", "Sleepy"], None);
    std::thread::sleep(std::time::Duration::from_secs(3));
    let text = env.ok(&["suspend", "Sleepy"], None);
    assert!(text.contains("is suspended"), "{text}");
    assert_eq!(status()["state"], "suspended");
    assert!(env.home.join("VMs/Sleepy.perpvm/saved-state.bin").is_file());
    // Its hardware must stay as the saved state expects.
    let out = env.perpctl(&["set", "Sleepy", "--cpus", "1"], None);
    assert!(!out.status.success());
    assert!(String::from_utf8_lossy(&out.stderr).contains("suspended"));
    assert!(
        !env.perpctl(&["snapshot", "take", "Sleepy"], None)
            .status
            .success()
    );
    // A plain stop does not throw the state away.
    assert!(!env.perpctl(&["stop", "Sleepy"], None).status.success());

    let text = env.ok(&["start", "Sleepy"], None);
    assert!(text.contains("Resuming"), "{text}");
    assert_eq!(status()["state"], "running");
    let logs = env.ok(&["logs", "Sleepy", "--lines", "200"], None);
    assert!(logs.contains("resumed where it left off"), "{logs}");
    assert!(!env.home.join("VMs/Sleepy.perpvm/saved-state.bin").exists());

    // Suspend again, then discard the state instead of resuming.
    env.ok(&["suspend", "Sleepy"], None);
    let text = env.ok(&["stop", "Sleepy", "--force"], None);
    assert!(text.contains("Discarded"), "{text}");
    assert_eq!(status()["state"], "stopped");
    let text = env.ok(&["start", "Sleepy"], None);
    assert!(!text.contains("Resuming"), "{text}");
    env.ok(&["stop", "Sleepy", "--force"], None);
}

/// `perpctl isos` tells a Windows ARM64 installer, an x64 one and the
/// drivers disc apart, in Downloads and in the app's downloads folder.
#[test]
fn finds_windows_and_driver_isos() {
    if !have("xorriso") {
        eprintln!("skipping: needs xorriso to make ISO images");
        return;
    }
    let tmp = tempfile::tempdir().unwrap();
    let base = tmp.path();
    let home = base.join("mac-home");
    let downloads = home.join("Downloads");
    std::fs::create_dir_all(&downloads).unwrap();
    let perp_home = base.join("perp");
    let app_downloads = perp_home.join("Downloads");
    std::fs::create_dir_all(&app_downloads).unwrap();

    make_iso(
        &base.join("win"),
        &[
            ("efi/boot/bootaa64.efi", "x"),
            ("sources/install.wim", "x"),
            (
                "sources/lang.ini",
                "[Available UI Languages]\r\nen-gb = 3\r\n",
            ),
        ],
        &downloads.join("Win11_24H2_EnglishInternational_Arm64.iso"),
    );
    make_iso(
        &base.join("x64"),
        &[("efi/boot/bootx64.efi", "x"), ("sources/install.wim", "x")],
        &downloads.join("Win11_24H2_English_x64.iso"),
    );
    make_iso(
        &base.join("virtio"),
        &[
            ("NetKVM/w11/ARM64/netkvm.inf", "x"),
            ("vioserial/w11/ARM64/vioser.inf", "x"),
        ],
        &app_downloads.join("virtio-win.iso"),
    );
    std::fs::write(downloads.join("notes.txt"), "not an ISO").unwrap();

    let out = Command::new(env!("CARGO_BIN_EXE_perpctl"))
        .args(["isos", "--json"])
        .env("HOME", &home)
        .env("PERP_HOME", &perp_home)
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    let found: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(
        found["download_dir"].as_str().unwrap(),
        app_downloads.to_str().unwrap()
    );
    let isos = found["isos"].as_array().unwrap();
    assert_eq!(isos.len(), 3, "{found:#}");
    let by_kind = |kind: &str| {
        isos.iter()
            .find(|i| i["kind"] == kind)
            .unwrap_or_else(|| panic!("no {kind} in {found:#}"))
    };
    let win = by_kind("windows-arm64");
    assert!(
        win["path"]
            .as_str()
            .unwrap()
            .ends_with("EnglishInternational_Arm64.iso")
    );
    assert_eq!(win["languages"], serde_json::json!(["en-GB"]));
    assert!(win["size_bytes"].as_u64().unwrap() > 0);
    by_kind("windows-x64");
    let drivers = by_kind("virtio-win");
    assert_eq!(
        drivers["drivers"],
        serde_json::json!(["NetKVM", "vioserial"])
    );
    assert!(
        drivers["missing_drivers"]
            .as_array()
            .unwrap()
            .iter()
            .any(|d| d == "viostor")
    );

    // A file named on the command line, and the words for people.
    let out = Command::new(env!("CARGO_BIN_EXE_perpctl"))
        .arg("isos")
        .arg(app_downloads.join("virtio-win.iso"))
        .env("HOME", &home)
        .env("PERP_HOME", &perp_home)
        .output()
        .unwrap();
    let text = String::from_utf8_lossy(&out.stdout);
    assert!(text.contains("Drivers (virtio-win: 2 ARM64)"), "{text}");
    assert!(!text.contains("Windows 11"), "{text}");
}
