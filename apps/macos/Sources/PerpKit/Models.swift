// Copyright 2026 The Perpendiculars Authors
// SPDX-License-Identifier: Apache-2.0

import Foundation

/// One VM, as `perpctl list --json` reports it.
public struct VMSummary: Codable, Identifiable, Hashable, Sendable {
    public var id: String { name }

    public let name: String
    /// stopped, starting, running, paused or stopping.
    public let state: String
    public let bundle: String
    public let cpus: Int
    public let memoryMib: UInt64
    public let diskBytes: UInt64
    public let diskUsedBytes: UInt64
    /// Windows is not installed yet.
    public let installPending: Bool
    /// Discs still attached: installer, drivers, setup.
    public let discs: [String]
    public let uptimeSecs: UInt64?
    public let accelerator: String?
    public let guest: GuestStatus?
    /// Missing from older perpctl versions.
    public let snapshots: [SnapshotSummary]?

    public var snapshotList: [SnapshotSummary] { snapshots ?? [] }
    public var isStopped: Bool { state == "stopped" }
    public var isRunning: Bool { state == "running" }
    public var isPaused: Bool { state == "paused" }
    /// Starting or stopping: wait.
    public var isChanging: Bool { state == "starting" || state == "stopping" }
    public var hasGuestTools: Bool { guest?.connected == true }

    public var stateLabel: String {
        switch state {
        case "running" where installPending && !hasGuestTools: return "Installing Windows"
        case "running": return "Running"
        case "paused": return "Paused"
        case "starting": return "Starting"
        case "stopping": return "Shutting down"
        default: return "Stopped"
        }
    }

    /// e.g. "Windows 11 Pro 24H2 (26100.2605)".
    public var windowsDescription: String? {
        guard let guest, let name = guest.osName else { return nil }
        var text = [name, guest.osVersion].compactMap { $0 }.filter { !$0.isEmpty }.joined(separator: " ")
        if let build = guest.osBuild, !build.isEmpty { text += " (\(build))" }
        return text
    }
}

/// What the guest tools in Windows report.
public struct GuestStatus: Codable, Hashable, Sendable {
    public let connected: Bool
    public let tools: String?
    public let features: [String]
    public let osName: String?
    public let osVersion: String?
    public let osBuild: String?
    public let hostname: String?
    public let ipAddresses: [String]

    public var sharesClipboard: Bool { connected && features.contains("clipboard") }
}

/// A saved state of a VM's disk, UEFI variables and TPM.
public struct SnapshotSummary: Codable, Identifiable, Hashable, Sendable {
    /// Eight hex digits.
    public let id: String
    public let name: String
    /// Seconds since 1970.
    public let created: UInt64
    /// Taken while Windows was still being installed.
    public let installPending: Bool

    public var date: Date { Date(timeIntervalSince1970: TimeInterval(created)) }
}

public enum PerpJSON {
    public static func decoder() -> JSONDecoder {
        let d = JSONDecoder()
        d.keyDecodingStrategy = .convertFromSnakeCase
        return d
    }
}

/// "12.4 GB" style sizes (binary units, as perpctl prints them).
public func formatBytes(_ bytes: UInt64) -> String {
    let units = ["bytes", "KiB", "MiB", "GiB", "TiB"]
    var value = Double(bytes)
    var unit = 0
    while value >= 1024 && unit < units.count - 1 {
        value /= 1024
        unit += 1
    }
    if unit == 0 { return "\(bytes) bytes" }
    let rounded = value >= 100 ? String(format: "%.0f", value) : String(format: "%.1f", value)
    return "\(rounded.hasSuffix(".0") ? String(rounded.dropLast(2)) : rounded) \(units[unit])"
}
