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
          "ip_addresses": ["10.0.2.15"]
        }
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
        "snapshots": [
          {"id": "3f9c2a1b", "name": "Clean install", "created": 1796866020, "install_pending": false}
        ]
      }
    ]
    """

    func testDecodesPerpctlJSON() throws {
        let vms = try PerpJSON.decoder().decode([VMSummary].self, from: Data(sample.utf8))
        XCTAssertEqual(vms.count, 2)
        let win = vms[0]
        XCTAssertEqual(win.memoryMib, 8192)
        XCTAssertTrue(win.isRunning)
        XCTAssertTrue(win.hasGuestTools)
        XCTAssertTrue(win.guest!.sharesClipboard)
        XCTAssertEqual(win.guest?.ipAddresses, ["10.0.2.15"])
        XCTAssertEqual(win.windowsDescription, "Windows 11 Pro 24H2 (26100.2605)")
        XCTAssertTrue(win.snapshotList.isEmpty)
        let snap = try XCTUnwrap(vms[1].snapshotList.first)
        XCTAssertEqual(snap.name, "Clean install")
        XCTAssertEqual(snap.id, "3f9c2a1b")
        XCTAssertEqual(snap.date, Date(timeIntervalSince1970: 1_796_866_020))
        XCTAssertFalse(snap.installPending)
        XCTAssertEqual(win.stateLabel, "Running")
        XCTAssertEqual(vms[1].stateLabel, "Installing Windows")
        XCTAssertNil(vms[1].windowsDescription)
        XCTAssertEqual(vms[1].discs, ["installer", "setup", "drivers"])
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
        ])
        XCTAssertEqual(r.standardInput, "correct horse\n")
        XCTAssertFalse(r.arguments().contains("correct horse"), "the password never goes in arguments")

        r.password = ""
        XCTAssertTrue(r.arguments().contains("--no-password"))
        XCTAssertNil(r.standardInput)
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
}
