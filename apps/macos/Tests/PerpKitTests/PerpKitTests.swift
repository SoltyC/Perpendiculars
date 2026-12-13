// Copyright 2026 The Perpendiculars Authors
// SPDX-License-Identifier: Apache-2.0

import XCTest
@testable import PerpKit

final class PerpKitTests: XCTestCase {
    /// As `perpctl list --json` prints it.
    let sample = """
    [
      {
        "name": "Windows 11",
        "state": "running",
        "notice": "paused: only 1.5 GiB left on the Mac's disk. Free some space, then resume.",
        "memory_returned": 2147483648,
        "guest_tools_update": true,
        "power_saving": true,
        "install": {"phase": "setting_up", "restarts": 1, "elapsed_secs": 754, "stuck": "screen_still"},
        "bundle": "/Users/me/Library/Application Support/Perpendiculars/VMs/Windows 11.perpvm",
        "cpus": 4,
        "memory_mib": 8192,
        "disk_bytes": 137438953472,
        "disk_used_bytes": 21474836480,
        "install_pending": false,
        "discs": [],
        "uptime_secs": 120,
        "accelerator": "hvf",
        "guest": {
          "connected": true,
          "tools": "Perpendiculars Guest Tools 0.1.0",
          "features": ["guest-info", "time-sync", "shutdown", "clipboard"],
          "os_name": "Windows 11 Pro",
          "os_version": "24H2",
          "os_build": "26100.2605",
          "hostname": "WINDOWS-11",
          "ip_addresses": ["10.0.2.15"],
          "shared_folders": [{"share": "Home", "drive": "Z:", "error": null}]
        },
        "shared_folders": [{"name": "Home", "path": "/Users/me", "read_only": false}]
      },
      {
        "name": "Fresh",
        "state": "running",
        "bundle": "/tmp/Fresh.perpvm",
        "cpus": 2,
        "memory_mib": 4096,
        "disk_bytes": 68719476736,
        "disk_used_bytes": 0,
        "install_pending": true,
        "discs": ["installer", "setup", "drivers"],
        "uptime_secs": null,
        "accelerator": null,
        "guest": null,
        "display": "headless",
        "port_forwards": [{"protocol": "tcp", "host_port": 13389, "guest_port": 3389}],
        "reach_mac": true,
        "agent_scopes": ["observe"],
        "agent": {"client": "claude-code", "secs": 42, "scopes": ["observe"]},
        "snapshots": [
          {"id": "3f9c2a1b", "name": "Clean install", "created": 1796866020, "install_pending": false}
        ]
      }
    ]
    """

    func testWindowsApps() throws {
        let json = #"{"apps": [{"name": "Microsoft Edge", "id": "MSEdge"}, {"name": "Notepad", "id": "Microsoft.WindowsNotepad_8wekyb3d8bbwe!App"}]}"#
        let apps = try PerpJSON.decoder().decode(WindowsApps.self, from: Data(json.utf8)).apps
        XCTAssertEqual(apps.map(\.name), ["Microsoft Edge", "Notepad"])
        XCTAssertEqual(apps[0], WindowsApp(name: "Microsoft Edge", id: "MSEdge"))

        let opened = try PerpJSON.decoder().decode(
            OpenedInWindows.self, from: Data(#"{"windows_paths": ["Z:\\Documents\\a.docx"]}"#.utf8))
        XCTAssertEqual(opened.windowsPaths, [#"Z:\Documents\a.docx"#])
        XCTAssertNil(try PerpJSON.decoder().decode(OpenedInWindows.self, from: Data("{}".utf8)).windowsPaths)

        XCTAssertEqual(
            Perpctl.openAppArguments("Windows 11", id: "MSEdge"),
            ["open", "Windows 11", "--app", "MSEdge", "--json"])
        XCTAssertEqual(
            Perpctl.openFilesArguments("Windows 11", files: [URL(fileURLWithPath: "/Users/ada/-n.txt")]),
            ["open", "Windows 11", "--json", "--", "/Users/ada/-n.txt"])
    }

    func testDecodesTheSavedDiagnosticsPath() throws {
        let json = #"{"path": "/Users/me/Desktop/Perpendiculars diagnostics - Win - 202612100705.txt"}"#
        let saved = try PerpJSON.decoder().decode(SavedFile.self, from: Data(json.utf8))
        XCTAssertEqual(saved.path, "/Users/me/Desktop/Perpendiculars diagnostics - Win - 202612100705.txt")
    }

    func testDecodesPerpctlJSON() throws {
        let vms = try PerpJSON.decoder().decode([VMSummary].self, from: Data(sample.utf8))
        XCTAssertEqual(vms.count, 2)
        let win = vms[0]
        XCTAssertEqual(win.memoryMib, 8192)
        XCTAssertEqual(win.notice?.hasPrefix("paused: only 1.5 GiB"), true)
        XCTAssertNil(vms[1].notice)
        XCTAssertEqual(win.memoryReturned, 2 << 30)
        XCTAssertNil(vms[1].memoryReturned)
        XCTAssertTrue(win.canUpdateGuestTools)
        XCTAssertEqual(win.powerSaving, true)
        XCTAssertFalse(vms[1].canUpdateGuestTools)
        XCTAssertEqual(win.install?.step, 3)
        XCTAssertEqual(win.install?.restarts, 1)
        XCTAssertEqual(win.install?.elapsedText, "12 min so far (usually 25\u{2013}30)")
        XCTAssertNil(vms[1].install)
        XCTAssertTrue(win.install?.stuckAdvice?.contains("20 minutes") ?? false)
        XCTAssertTrue(win.isRunning)
        XCTAssertTrue(win.hasGuestTools)
        XCTAssertTrue(win.guest!.sharesClipboard)
        XCTAssertEqual(win.guest?.ipAddresses, ["10.0.2.15"])
        XCTAssertEqual(win.windowsDescription, "Windows 11 Pro 24H2 (26100.2605)")
        XCTAssertTrue(win.snapshotList.isEmpty)
        XCTAssertEqual(win.sharedFolders, [SharedFolderSetting(name: "Home", path: "/Users/me")])
        XCTAssertEqual(win.guest?.sharedFolders?.first?.drive, "Z:")
        XCTAssertNil(vms[1].sharedFolders)
        let snap = try XCTUnwrap(vms[1].snapshotList.first)
        XCTAssertEqual(snap.name, "Clean install")
        XCTAssertEqual(snap.id, "3f9c2a1b")
        XCTAssertEqual(snap.date, Date(timeIntervalSince1970: 1_796_866_020))
        XCTAssertFalse(snap.installPending)
        XCTAssertEqual(vms[1].portForwards, [PortForward(proto: "tcp", hostPort: 13389, guestPort: 3389)])
        XCTAssertNil(win.portForwards)
        XCTAssertEqual(win.stateLabel, "Running")
        XCTAssertEqual(vms[1].stateLabel, "Installing Windows")
        XCTAssertNil(vms[1].windowsDescription)
        XCTAssertEqual(vms[1].discs, ["installer", "setup", "drivers"])
    }

    /// As `perpctl isos --json` prints it.
    func testFindsWindowsAndDrivers() throws {
        let json = """
        {
          "download_dir": "/Users/me/Library/Application Support/Perpendiculars/Downloads",
          "isos": [
            {"path": "/Users/me/Downloads/Win11_24H2_English_x64.iso", "kind": "windows-x64",
             "size_bytes": 6000000000, "modified": 1800000300, "languages": ["en-US"]},
            {"path": "/Users/me/Downloads/Win11_24H2_EnglishInternational_Arm64.iso", "kind": "windows-arm64",
             "size_bytes": 5800000000, "modified": 1800000200, "languages": ["en-GB"]},
            {"path": "/Users/me/Library/Application Support/Perpendiculars/Downloads/virtio-win.iso",
             "kind": "virtio-win", "size_bytes": 700000000, "modified": 1800000100,
             "drivers": ["NetKVM", "vioserial"], "missing_drivers": ["viofs"]},
            {"path": "/Users/me/Downloads/broken.iso", "kind": "other", "size_bytes": 12,
             "modified": 1800000000, "error": "hdiutil failed"}
          ]
        }
        """
        let found = try PerpJSON.decoder().decode(FoundISOs.self, from: Data(json.utf8))
        XCTAssertEqual(found.windows?.url.lastPathComponent, "Win11_24H2_EnglishInternational_Arm64.iso")
        XCTAssertEqual(found.windows?.languages ?? [], ["en-GB"])
        XCTAssertEqual(found.drivers?.drivers ?? [], ["NetKVM", "vioserial"])
        XCTAssertNil(found.onlyX64Windows, "an ARM64 one is there")
        XCTAssertEqual(found.isos.last?.error, "hdiutil failed")

        let onlyX64 = try PerpJSON.decoder().decode(FoundISOs.self, from: Data("""
        {"download_dir": "/d", "isos": [{"path": "/x.iso", "kind": "windows-x64", "size_bytes": 1, "modified": 1}]}
        """.utf8))
        XCTAssertNil(onlyX64.windows)
        XCTAssertEqual(onlyX64.onlyX64Windows?.path, "/x.iso")
    }

    func testTakesOnlyMicrosoftsWindowsDownload() {
        let link = URL(string: "https://software.download.prss.microsoft.com/dbazure/Win11_24H2_English_Arm64.iso?t=abc&e=1800000000&h=xyz")!
        XCTAssertTrue(WindowsSources.isWindowsDownload(link))
        XCTAssertEqual(WindowsSources.fileName(for: link), "Win11_24H2_English_Arm64.iso")
        // Not Microsoft's, not HTTPS, not an ISO.
        XCTAssertFalse(WindowsSources.isWindowsDownload(URL(string: "https://example.com/Win11_Arm64.iso")!))
        XCTAssertFalse(WindowsSources.isWindowsDownload(URL(string: "https://microsoft.com.example.com/Win11.iso")!))
        XCTAssertFalse(WindowsSources.isWindowsDownload(URL(string: "http://software.download.prss.microsoft.com/Win11.iso")!))
        XCTAssertFalse(WindowsSources.isWindowsDownload(URL(string: "https://www.microsoft.com/software-download/windows11arm64")!))
        XCTAssertTrue(WindowsSources.isMicrosoftHost("www.microsoft.com"))
        XCTAssertFalse(WindowsSources.isMicrosoftHost("notmicrosoft.com"))
        XCTAssertEqual(WindowsSources.fileName(for: URL(string: "https://x.microsoft.com/download")!), "Win11_Arm64.iso")
        XCTAssertEqual(WindowsSources.fileName(for: URL(string: "https://x.microsoft.com/.iso")!), "Win11_Arm64.iso")
    }

    func testNamesWhatIsNew() {
        let folder = URL(fileURLWithPath: "/Users/me/Downloads")
        let taken: Set<String> = ["/Users/me/Downloads/Win11.iso", "/Users/me/Downloads/Win11 2.iso"]
        XCTAssertEqual(WindowsSources.freeFile("Win11.iso", in: folder) { taken.contains($0.path) }.lastPathComponent,
                       "Win11 3.iso")
        XCTAssertEqual(WindowsSources.freeFile("Other.iso", in: folder) { taken.contains($0.path) }.lastPathComponent,
                       "Other.iso")
        XCTAssertEqual(freeVMName(taken: []), "Windows 11")
        XCTAssertEqual(freeVMName(taken: ["windows 11", "Windows 11 2"]), "Windows 11 3")
    }

    func testSpaceForWindows() {
        let installed = WindowsSources.installedBytes
        XCTAssertEqual(WindowsSources.spaceNeeded(downloadingWindows: false, downloadingDrivers: false), installed)
        XCTAssertEqual(WindowsSources.spaceNeeded(downloadingWindows: true, downloadingDrivers: true),
                       installed + WindowsSources.windowsBytes + WindowsSources.driversBytes)
    }

    func testCreateArguments() {
        var r = CreateRequest()
        XCTAssertFalse(r.isComplete)
        r.iso = URL(fileURLWithPath: "/Users/me/Downloads/Win11_ARM64.iso")
        r.drivers = URL(fileURLWithPath: "/Users/me/Downloads/virtio-win.iso")
        r.user = " Ada "
        r.password = "correct horse"
        r.memoryGiB = 8
        XCTAssertTrue(r.isComplete)
        XCTAssertEqual(r.arguments(), [
            "create", "Windows 11",
            "--iso", "/Users/me/Downloads/Win11_ARM64.iso",
            "--drivers", "/Users/me/Downloads/virtio-win.iso",
            "--edition", "pro",
            "--user", "Ada",
            "--password-stdin",
            "--memory", "8G",
            "--share-home",
        ])
        XCTAssertEqual(r.standardInput, "correct horse\n")
        XCTAssertFalse(r.arguments().contains("correct horse"), "the password never goes in arguments")

        r.password = ""
        XCTAssertTrue(r.arguments().contains("--no-password"))
        XCTAssertNil(r.standardInput)
        r.shareHome = false
        XCTAssertFalse(r.arguments().contains("--share-home"))
        r.fastDisk = true
        XCTAssertEqual(r.arguments().last, "--fast-disk")
        r.drivers = nil
        XCTAssertFalse(r.arguments().contains("--fast-disk"), "Setup would find no disk without viostor")
    }

    func testCleansErrors() {
        XCTAssertEqual(Perpctl.cleanError("Error: \"x\" is not running\n", stdout: ""), "\"x\" is not running")
        XCTAssertEqual(Perpctl.cleanError("", stdout: "out\n"), "out")
        XCTAssertEqual(Perpctl.cleanError("", stdout: ""), "perpctl failed")
    }

    func testFormatsBytes() {
        XCTAssertEqual(formatBytes(512), "512 bytes")
        XCTAssertEqual(formatBytes(8192 * 1024 * 1024), "8 GiB")
        XCTAssertEqual(formatBytes(21_474_836_480), "20 GiB")
        XCTAssertEqual(formatBytes(1536), "1.5 KiB")
    }

    /// Runs a real program through the runner: stdin in, stdout out, errors.
    func testRunsAProgram() async throws {
        let cat = Perpctl(executable: URL(fileURLWithPath: "/bin/cat"))
        let echoed = try await cat.run([], input: "hello\n")
        XCTAssertEqual(echoed, "hello\n")
        let failing = Perpctl(executable: URL(fileURLWithPath: "/bin/sh"))
        do {
            _ = try await failing.run(["-c", "echo 'Error: nope' >&2; exit 3"])
            XCTFail("should have thrown")
        } catch let e as PerpctlError {
            XCTAssertEqual(e.message, "nope")
        }
    }

    func testSettingsArguments() throws {
        let vms = try PerpJSON.decoder().decode([VMSummary].self, from: Data(sample.utf8))
        let win = VMSettings(vms[0])
        XCTAssertEqual(win.memoryGiB, 8)
        XCTAssertEqual(win.diskGiB, 128)
        XCTAssertEqual(win.display, .window)
        XCTAssertNil(win.arguments(name: "Windows 11", from: win))

        var changed = win
        changed.cpus = 6
        changed.memoryGiB = 12
        changed.diskGiB = 256
        changed.display = .headless
        changed.forwards = [PortForward(hostPort: 8080, guestPort: 80), PortForward(proto: "udp", hostPort: 0, guestPort: 53)]
        XCTAssertEqual(changed.arguments(name: "Windows 11", from: win), [
            "set", "Windows 11", "--cpus", "6", "--memory", "12G", "--disk", "256G", "--headless",
            "--clear-forwards", "--forward", "tcp:8080:80",
        ])

        // The power profile: missing (older perpctl) means balanced.
        XCTAssertEqual(win.power, .balanced)
        var battery = win
        battery.power = .battery
        XCTAssertEqual(battery.arguments(name: "Windows 11", from: win), ["set", "Windows 11", "--power", "battery"])

        // AI agents: none until allowed; changed with perpctl agent.
        XCTAssertTrue(win.agentScopes.isEmpty)
        XCTAssertNil(win.agentArguments(name: "Windows 11", from: win))
        var agents = win
        agents.agentScopes = ["operate", "observe"]
        XCTAssertNil(agents.arguments(name: "Windows 11", from: win))
        XCTAssertEqual(agents.agentArguments(name: "Windows 11", from: win),
                       ["agent", "Windows 11", "--allow", "observe,operate"])
        XCTAssertEqual(win.agentArguments(name: "Windows 11", from: agents),
                       ["agent", "Windows 11", "--off"])

        // Reaching the Mac's localhost: off unless perpctl says on.
        XCTAssertFalse(win.reachMac)
        var reach = win
        reach.reachMac = true
        XCTAssertEqual(reach.arguments(name: "Windows 11", from: win), ["set", "Windows 11", "--reach-mac", "on"])
        XCTAssertEqual(win.arguments(name: "Windows 11", from: reach), ["set", "Windows 11", "--reach-mac", "off"])

        // Shared folders are replaced as a whole.
        var shared = win
        shared.sharedFolders[0].readOnly = true
        shared.sharedFolders.append(SharedFolderSetting(name: "Music", path: "/Users/me/Music"))
        XCTAssertEqual(shared.arguments(name: "Windows 11", from: win), [
            "set", "Windows 11", "--clear-shares",
            "--share-read-only", "/Users/me", "--share", "/Users/me/Music",
        ])

        // Disks never shrink.
        var smaller = win
        smaller.diskGiB = 64
        XCTAssertNil(smaller.arguments(name: "Windows 11", from: win))

        // Removing the last forward clears them.
        let fresh = VMSettings(vms[1])
        XCTAssertEqual(fresh.display, .headless)
        XCTAssertTrue(fresh.reachMac)
        XCTAssertEqual(fresh.agentScopes, ["observe"])
        XCTAssertEqual(vms[1].agent?.client, "claude-code")
        XCTAssertNil(vms[0].agent)
        var qemu = fresh
        qemu.display = .qemuWindow
        XCTAssertEqual(qemu.arguments(name: "Fresh", from: fresh), ["set", "Fresh", "--qemu-window"])
        var none = fresh
        none.forwards.removeAll()
        XCTAssertEqual(none.arguments(name: "Fresh", from: fresh), ["set", "Fresh", "--clear-forwards"])
    }

    /// As `perpctl doctor --json` prints it on a Mac without QEMU or Samba.
    func testReadsDoctorReports() throws {
        let json = """
        [
          {"id": "mac", "title": "Mac", "status": "ok", "detail": "Apple M4, 10 cores, 16 GiB"},
          {"id": "qemu", "title": "QEMU", "status": "missing", "detail": "not found", "fix": "brew install qemu swtpm"},
          {"id": "swtpm", "title": "TPM (swtpm)", "status": "missing", "detail": "not found", "fix": "brew install swtpm"},
          {"id": "samba", "title": "Shared folders (Samba)", "status": "warning", "detail": "not found", "fix": "brew install samba"},
          {"id": "guest-tools", "title": "Guest tools", "status": "warning", "detail": "not found", "fix": "pass --guest-tools to perpctl create, or set PERP_GUEST_TOOLS"}
        ]
        """
        let checks = try PerpJSON.decoder().decode([DoctorCheck].self, from: Data(json.utf8))
        let report = SetupReport(checks)
        XCTAssertFalse(report.isReady)
        XCTAssertEqual(report.missing.map(\.id), ["qemu", "swtpm"])
        XCTAssertEqual(report.summary, "QEMU and TPM (swtpm) are missing. VMs can\u{2019}t start until they are installed.")
        XCTAssertEqual(report.brewCommand, "brew install qemu swtpm samba")
        XCTAssertEqual(checks[1].command, "brew install qemu swtpm")
        XCTAssertNil(checks[4].command)
        XCTAssertNil(checks[0].fix)

        // The app carries the guest tools, so that note goes away.
        let bundled = SetupReport(checks, bundledGuestTools: true)
        XCTAssertTrue(bundled.checks.first { $0.id == "guest-tools" }!.isOK)
        XCTAssertEqual(bundled.warnings.map(\.id), ["samba"])

        let ready = SetupReport(checks.filter { !$0.isMissing })
        XCTAssertTrue(ready.isReady)
        XCTAssertNil(ready.summary)
        XCTAssertEqual(ready.brewCommand, "brew install samba")
    }

    func testReadsTheEnginesFramebuffer() throws {
        // A 2×1 screen as the engine writes it (engine/api/src/framebuffer.rs).
        var file = Data(count: 64 + 8)
        func put32(_ v: UInt32, at off: Int) {
            withUnsafeBytes(of: v.littleEndian) { file.replaceSubrange(off..<off + 4, with: $0) }
        }
        func put64(_ v: UInt64, at off: Int) {
            withUnsafeBytes(of: v.littleEndian) { file.replaceSubrange(off..<off + 8, with: $0) }
        }
        file.replaceSubrange(0..<8, with: Array("PERPFB01".utf8))
        put32(64, at: 8)
        put32(1, at: 12)
        put64(8, at: 16)
        put64(4, at: 24)
        put32(2, at: 32)
        put32(1, at: 36)
        put32(8, at: 40)
        file.replaceSubrange(64..<72, with: [UInt8]([0, 0, 255, 0, 255, 0, 0, 0])) // red, blue
        let url = FileManager.default.temporaryDirectory.appendingPathComponent("perp-test-\(UUID()).fb")
        try file.write(to: url)
        defer { try? FileManager.default.removeItem(at: url) }

        let fb = try Framebuffer(path: url.path)
        XCTAssertEqual(fb.sequence, 4)
        XCTAssertEqual(fb.width, 2)
        XCTAssertTrue(fb.isCurrent)
        let frame = try XCTUnwrap(fb.frame())
        XCTAssertEqual(frame.width, 2)
        XCTAssertEqual(frame.height, 1)
        XCTAssertEqual(Array(frame.pixels), [0, 0, 255, 0, 255, 0, 0, 0])
        // A file without room for a pointer (as engines before it made).
        XCTAssertEqual(fb.cursorSerial, 0)
        XCTAssertNil(fb.cursor())

        // Not a framebuffer.
        let other = FileManager.default.temporaryDirectory.appendingPathComponent("perp-test-\(UUID()).fb")
        try Data(count: 64).write(to: other)
        defer { try? FileManager.default.removeItem(at: other) }
        XCTAssertThrowsError(try Framebuffer(path: other.path))
    }

    func testReadsTheGuestsPointer() throws {
        // A 2×1 pointer after an 8-byte screen, as the engine writes it.
        let start = 64 + 8
        var file = Data(count: start + 16 + Framebuffer.maxCursor * Framebuffer.maxCursor * 4)
        func put32(_ v: UInt32, at off: Int) {
            withUnsafeBytes(of: v.littleEndian) { file.replaceSubrange(off..<off + 4, with: $0) }
        }
        file.replaceSubrange(0..<8, with: Array("PERPFB01".utf8))
        put32(64, at: 8)
        put32(1, at: 12)
        withUnsafeBytes(of: UInt64(8).littleEndian) { file.replaceSubrange(16..<24, with: $0) }
        let url = FileManager.default.temporaryDirectory.appendingPathComponent("perp-test-\(UUID()).fb")
        try file.write(to: url)
        defer { try? FileManager.default.removeItem(at: url) }
        // Serial 0: Windows draws its own pointer.
        XCTAssertNil(try Framebuffer(path: url.path).cursor())

        put32(3, at: 60)
        for (i, v) in [UInt32(2), 1, 1, 0].enumerated() { put32(v, at: start + 4 * i) }
        // Opaque white, then half-transparent white (straight alpha).
        file.replaceSubrange(start + 16..<start + 24, with: [UInt8]([255, 255, 255, 255, 255, 255, 255, 128]))
        try file.write(to: url)
        let fb = try Framebuffer(path: url.path)
        XCTAssertEqual(fb.cursorSerial, 3)
        let cursor = try XCTUnwrap(fb.cursor())
        XCTAssertEqual(cursor.width, 2)
        XCTAssertEqual(cursor.height, 1)
        XCTAssertEqual(cursor.hotX, 1)
        XCTAssertEqual(cursor.hotY, 0)
        XCTAssertEqual(Array(cursor.pixels), [255, 255, 255, 255, 128, 128, 128, 128])
    }

    func testEncodesInput() throws {
        let line = try EngineConnection.request(id: 4, events: [
            .key(macKeycode: 36, down: true),
            .pointer(x: 10, y: 20, buttons: InputEvent.leftButton),
            .scroll(x: 10, y: 20, buttons: 0, dx: 0, dy: -2),
        ])
        XCTAssertEqual(String(decoding: line, as: UTF8.self), """
        {"id":4,"method":"input","params":{"events":[\
        {"down":true,"mac_keycode":36,"type":"key"},\
        {"buttons":1,"type":"pointer","x":10,"y":20},\
        {"buttons":0,"dx":0,"dy":-2,"type":"scroll","x":10,"y":20}]}}

        """)
    }

    /// On an ISO Mac keyboard the key left of 1 comes as kVK_ISO_Section
    /// and the key left of Z as kVK_ANSI_Grave: Windows gets them by place.
    func testISOKeyboardKeysGoByPlace() {
        func key(_ code: UInt16, _ down: Bool) -> InputEvent { .key(macKeycode: code, down: down) }
        var iso = KeyTranslator()
        iso.isoKeyboard = true
        XCTAssertEqual(iso.keyDown(10), [key(50, true)])
        XCTAssertEqual(iso.keyUp(10), [key(50, false)])
        XCTAssertEqual(iso.keyDown(50), [key(10, true)])
        XCTAssertEqual(iso.keyUp(50), [key(10, false)])
        XCTAssertEqual(iso.keyDown(0), [key(0, true)])
        // With Command (Mac shortcuts on, not a shortcut key): the Windows
        // key with the key in its place.
        XCTAssertEqual(iso.modifier(KeyTranslator.leftCommand, down: true), [])
        XCTAssertEqual(iso.press(10), [key(KeyTranslator.leftCommand, true), key(50, true), key(50, false)])
        // ANSI keyboards are left alone.
        var ansi = KeyTranslator()
        XCTAssertEqual(ansi.keyDown(50), [key(50, true)])
        XCTAssertEqual(KeyTranslator.positional(10, iso: false), 10)
    }

    func testEncodesDisplaySizes() throws {
        let display = DisplayRequest(width: 3024, height: 1888, scalePercent: 200)
        let line = try EngineConnection.request(id: 9, display: display)
        XCTAssertEqual(String(decoding: line, as: UTF8.self), """
        {"id":9,"method":"set_display_size","params":{"height":1888,"scale_percent":200,"width":3024}}

        """)
    }

    func testDisplayRequestsForRetina() {
        let view = CGSize(width: 1512, height: 944)
        XCTAssertEqual(DisplayRequest.forView(points: view, backingScale: 2, retina: true),
                       DisplayRequest(width: 3024, height: 1888, scalePercent: 200))
        XCTAssertEqual(DisplayRequest.forView(points: view, backingScale: 2, retina: false),
                       DisplayRequest(width: 1512, height: 944, scalePercent: 100))
        XCTAssertEqual(DisplayRequest.forView(points: view, backingScale: 1, retina: true),
                       DisplayRequest(width: 1512, height: 944, scalePercent: 100))
    }

    func testScreenLayout() {
        let view = CGSize(width: 1513, height: 945)
        // Windows at 3024 × 1888 in a view of 3026 × 1890 pixels: pixel for
        // pixel, centred (a pixel's border each side).
        let (exact, isExact) = ScreenLayout.rect(pixels: CGSize(width: 3024, height: 1888),
                                                  bounds: view, backingScale: 2)
        XCTAssertTrue(isExact)
        XCTAssertEqual(exact, CGRect(x: 0.5, y: 0.5, width: 1512, height: 944))
        // Before Windows follows (still 1280 × 800): scaled to fit.
        let (fit, isFit) = ScreenLayout.rect(pixels: CGSize(width: 1280, height: 800),
                                              bounds: view, backingScale: 2)
        XCTAssertFalse(isFit)
        XCTAssertEqual(fit.height, 945, accuracy: 0.01)
        XCTAssertEqual(fit.width, 1512, accuracy: 0.01)
        // Bigger than the view (the window just shrank): scaled down.
        XCTAssertFalse(ScreenLayout.rect(pixels: CGSize(width: 3100, height: 1888),
                                         bounds: view, backingScale: 2).exact)
        XCTAssertEqual(ScreenLayout.rect(pixels: .zero, bounds: view, backingScale: 2).rect, .zero)
    }

    func testResizableDisplays() throws {
        let json = """
        [{"name": "R", "state": "running", "display_adapter": "virtio-gpu", "bundle": "/tmp/R.perpvm",
          "cpus": 2, "memory_mib": 4096, "disk_bytes": 1, "disk_used_bytes": 1, "install_pending": false,
          "discs": [],
          "screen": {"framebuffer": "/tmp/r.fb", "width": 1512, "height": 944, "connected": true,
                     "resizable": true},
          "guest": {"connected": true, "tools": "t", "features": ["display"], "os_name": null,
                    "os_version": null, "os_build": null, "hostname": null, "ip_addresses": [],
                    "display_mode": [3024, 1888], "display_scale": 200}},
         {"name": "F", "state": "stopped", "bundle": "/tmp/F.perpvm", "cpus": 2, "memory_mib": 4096,
          "disk_bytes": 1, "disk_used_bytes": 1, "install_pending": false, "discs": []}]
        """
        let vms = try PerpJSON.decoder().decode([VMSummary].self, from: Data(json.utf8))
        XCTAssertTrue(vms[0].resizableDisplay)
        XCTAssertEqual(vms[0].screen?.resizable, true)
        XCTAssertEqual(vms[0].guest?.displayMode, [3024, 1888])
        XCTAssertEqual(vms[0].guest?.displayScale, 200)
        XCTAssertNil(vms[1].guest?.displayScale)
        // Older perpctl: ramfb.
        XCTAssertFalse(vms[1].resizableDisplay)

        let fixed = VMSettings(vms[1])
        var resizable = fixed
        resizable.resizableDisplay = true
        XCTAssertEqual(resizable.arguments(name: "F", from: fixed), ["set", "F", "--resizable-display"])
        let current = VMSettings(vms[0])
        var back = current
        back.resizableDisplay = false
        XCTAssertEqual(back.arguments(name: "R", from: current), ["set", "R", "--fixed-display"])
    }

    func testDecodesTheScreen() throws {
        let json = """
        [{"name": "W", "state": "running", "bundle": "/tmp/W.perpvm", "cpus": 2, "memory_mib": 4096,
          "disk_bytes": 1, "disk_used_bytes": 1, "install_pending": false, "discs": [],
          "engine_socket": "/tmp/perpendiculars-501/abcd/engine.sock",
          "screen": {"framebuffer": "/tmp/perpendiculars-501/abcd/screen.fb",
                     "width": 1280, "height": 800, "connected": true}}]
        """
        let vm = try XCTUnwrap(PerpJSON.decoder().decode([VMSummary].self, from: Data(json.utf8)).first)
        XCTAssertEqual(vm.screen?.width, 1280)
        XCTAssertEqual(vm.screen?.framebuffer, "/tmp/perpendiculars-501/abcd/screen.fb")
        XCTAssertEqual(vm.engineSocket, "/tmp/perpendiculars-501/abcd/engine.sock")
    }

    func testSuspendedVMs() throws {
        let json = """
        [{"name": "W", "state": "suspended", "can_suspend": true, "bundle": "/tmp/W.perpvm", "cpus": 2,
          "memory_mib": 4096, "disk_bytes": 1, "disk_used_bytes": 1, "install_pending": false, "discs": []},
         {"name": "Old", "state": "running", "bundle": "/tmp/Old.perpvm", "cpus": 2,
          "memory_mib": 4096, "disk_bytes": 1, "disk_used_bytes": 1, "install_pending": false, "discs": []}]
        """
        let vms = try PerpJSON.decoder().decode([VMSummary].self, from: Data(json.utf8))
        XCTAssertTrue(vms[0].isSuspended)
        XCTAssertTrue(vms[0].isStopped, "not running: Start resumes it")
        XCTAssertTrue(vms[0].suspendable)
        XCTAssertEqual(vms[0].stateLabel, "Suspended")
        // Older perpctl: no can_suspend.
        XCTAssertFalse(vms[1].suspendable)
        XCTAssertFalse(vms[1].isSuspended)
    }

    func testMovingToTheVirtioDisk() throws {
        let json = """
        [{"name": "N", "state": "stopped", "can_suspend": false, "disk_interface": "nvme",
          "switching_to_virtio": false, "bundle": "/tmp/N.perpvm", "cpus": 2,
          "memory_mib": 4096, "disk_bytes": 1, "disk_used_bytes": 1, "install_pending": false, "discs": []},
         {"name": "M", "state": "running", "can_suspend": false, "disk_interface": "nvme",
          "switching_to_virtio": true, "bundle": "/tmp/M.perpvm", "cpus": 2,
          "memory_mib": 4096, "disk_bytes": 1, "disk_used_bytes": 1, "install_pending": false, "discs": [],
          "guest": {"connected": true, "tools": "t", "features": [], "os_name": null, "os_version": null,
                    "os_build": null, "hostname": null, "ip_addresses": [], "boot_drivers": ["viostor"]}},
         {"name": "V", "state": "stopped", "can_suspend": true, "disk_interface": "virtio",
          "bundle": "/tmp/V.perpvm", "cpus": 2,
          "memory_mib": 4096, "disk_bytes": 1, "disk_used_bytes": 1, "install_pending": false, "discs": []}]
        """
        let vms = try PerpJSON.decoder().decode([VMSummary].self, from: Data(json.utf8))
        XCTAssertFalse(vms[0].wantsFastDisk)
        XCTAssertNil(vms[0].fastDiskProgress)
        XCTAssertTrue(vms[1].wantsFastDisk)
        XCTAssertTrue(try XCTUnwrap(vms[1].fastDiskProgress).hasPrefix("Driver installed"))
        XCTAssertTrue(vms[2].wantsFastDisk)

        let nvme = VMSettings(vms[0])
        var fast = nvme
        fast.fastDisk = true
        XCTAssertEqual(fast.arguments(name: "N", from: nvme), ["set", "N", "--fast-disk"])
        let virtio = VMSettings(vms[2])
        XCTAssertNil(virtio.arguments(name: "V", from: virtio))
        var back = virtio
        back.fastDisk = false
        XCTAssertEqual(back.arguments(name: "V", from: virtio), ["set", "V", "--nvme"])
    }

    func testReadsUsbDevices() throws {
        // As `perpctl usb list --json` prints it.
        let json = """
        {"devices": [
          {"bus": 0, "address": 2, "port": "1.3", "speed": "12", "class": 0,
           "vendor_id": 11914, "product_id": 12, "name": "Picoprobe", "attached": "usb1"},
          {"bus": 0, "address": 3, "port": "1.4", "speed": "480", "class": 0,
           "vendor_id": 1208, "product_id": 322, "name": null, "attached": null},
          {"bus": 1, "address": 7, "port": "2.1", "speed": "480", "class": 0,
           "vendor_id": 1208, "product_id": 322, "name": null, "attached": null}],
         "attached": [
          {"id": "usb1", "vendor_id": 11914, "product_id": 12, "bus": null, "address": null, "name": "Picoprobe"},
          {"id": "usb2", "vendor_id": 4176, "product_id": 1031, "bus": null, "address": null, "name": null}]}
        """
        let usb = try PerpJSON.decoder().decode(UsbDevices.self, from: Data(json.utf8))
        XCTAssertEqual(usb.devices.count, 3)
        XCTAssertEqual(usb.devices[0].ids, "2e8a:000c")
        XCTAssertEqual(usb.devices[0].attached, "usb1")
        XCTAssertEqual(usb.devices[1].title, "USB device 04b8:0142")
        // usb2 is unplugged: shown as waiting.
        XCTAssertEqual(usb.waiting.map(\.id), ["usb2"])
        XCTAssertEqual(usb.attachArguments(vm: "W", device: usb.devices[0]),
                       ["usb", "attach", "W", "2e8a:000c"])
        // Two alike: name the one meant.
        XCTAssertEqual(usb.attachArguments(vm: "W", device: usb.devices[2]),
                       ["usb", "attach", "W", "04b8:0142", "--bus", "1", "--address", "7"])
    }

    func testTranslatesMacShortcuts() {
        let cmd = KeyTranslator.leftCommand
        let ctrl = KeyTranslator.leftControl
        let c: UInt16 = 8, e: UInt16 = 14, shift: UInt16 = 56, z: UInt16 = 6
        func key(_ code: UInt16, _ down: Bool) -> InputEvent { .key(macKeycode: code, down: down) }

        var keys = KeyTranslator()
        // Command-C is Control-C; Windows never sees the Windows key.
        XCTAssertEqual(keys.modifier(cmd, down: true), [])
        XCTAssertEqual(keys.press(c), [key(ctrl, true), key(c, true), key(c, false), key(ctrl, false)])
        XCTAssertEqual(keys.modifier(cmd, down: false), [])
        // Shift-Command-Z: Shift passes through, Command becomes Control.
        XCTAssertEqual(keys.modifier(shift, down: true), [key(shift, true)])
        _ = keys.modifier(cmd, down: true)
        XCTAssertEqual(keys.press(z), [key(ctrl, true), key(z, true), key(z, false), key(ctrl, false)])
        _ = keys.modifier(cmd, down: false)
        XCTAssertEqual(keys.modifier(shift, down: false), [key(shift, false)])
        // Command on its own: a Windows key press (the Start menu).
        _ = keys.modifier(cmd, down: true)
        XCTAssertEqual(keys.modifier(cmd, down: false), [key(cmd, true), key(cmd, false)])
        // Command-E (no Mac meaning): Windows-E, released with Command.
        _ = keys.modifier(cmd, down: true)
        XCTAssertEqual(keys.press(e), [key(cmd, true), key(e, true), key(e, false)])
        XCTAssertEqual(keys.modifier(cmd, down: false), [key(cmd, false)])
        // Command-arrows: Home, End, Control-Home, Control-End.
        _ = keys.modifier(cmd, down: true)
        XCTAssertEqual(keys.press(123), [key(115, true), key(115, false)])
        XCTAssertEqual(keys.press(125), [key(ctrl, true), key(119, true), key(119, false), key(ctrl, false)])
        XCTAssertEqual(keys.modifier(cmd, down: false), [])
        // Plain typing is untouched, and a key-up nobody saw go down is dropped.
        XCTAssertEqual(keys.keyDown(e), [key(e, true)])
        XCTAssertEqual(keys.keyUp(e), [key(e, false)])
        XCTAssertEqual(keys.keyUp(c), [])
        // Losing focus lets go of whatever is held.
        _ = keys.modifier(shift, down: true)
        _ = keys.keyDown(e)
        XCTAssertEqual(keys.releaseAll(), [key(e, false), key(shift, false)])
        XCTAssertEqual(keys.releaseAll(), [])

        // Off: Command is the Windows key, as on a PC.
        var pc = KeyTranslator(macShortcuts: false)
        XCTAssertEqual(pc.modifier(cmd, down: true), [key(cmd, true)])
        XCTAssertEqual(pc.press(c), [key(c, true), key(c, false)])
        XCTAssertEqual(pc.modifier(cmd, down: false), [key(cmd, false)])
        XCTAssertEqual(pc.capsLock(), [key(KeyTranslator.capsLock, true), key(KeyTranslator.capsLock, false)])
    }
}
