// Copyright 2026 The Perpendiculars Authors
// SPDX-License-Identifier: Apache-2.0

import Foundation

/// An ISO `perpctl isos` found on the Mac.
public struct FoundISO: Codable, Hashable, Sendable {
    public let path: String
    /// "windows-arm64", "windows-x64", "virtio-win" or "other".
    public let kind: String
    public let sizeBytes: UInt64
    /// Seconds since 1970.
    public let modified: UInt64
    public let languages: [String]?
    public let drivers: [String]?
    public let missingDrivers: [String]?
    public let error: String?

    public var url: URL { URL(fileURLWithPath: path) }
    public var isWindowsArm64: Bool { kind == "windows-arm64" }
    public var isDrivers: Bool { kind == "virtio-win" }
}

/// What `perpctl isos --json` prints.
public struct FoundISOs: Codable, Sendable {
    /// Where the app saves the drivers ISO it downloads.
    public let downloadDir: String
    /// Newest first.
    public let isos: [FoundISO]

    /// The newest Windows 11 ARM64 installer.
    public var windows: FoundISO? { isos.first(where: \.isWindowsArm64) }
    /// The newest virtio-win ISO with the ARM64 drivers.
    public var drivers: FoundISO? { isos.first(where: \.isDrivers) }
    /// An Intel/AMD Windows ISO and no ARM64 one: worth saying why it is
    /// not used.
    public var onlyX64Windows: FoundISO? {
        windows == nil ? isos.first(where: { $0.kind == "windows-x64" }) : nil
    }
}

extension Perpctl {
    /// The Windows installers and driver ISOs on this Mac, or in `paths`.
    public func isos(_ paths: [URL] = []) async throws -> FoundISOs {
        let json = try await run(["isos", "--json"] + paths.map(\.path))
        return try PerpJSON.decoder().decode(FoundISOs.self, from: Data(json.utf8))
    }
}

/// Where "Install Windows" gets what it needs. Windows comes only from
/// Microsoft, through its own download page, which the person uses:
/// Perpendiculars never hosts or ships it.
public enum WindowsSources {
    /// Microsoft's "Download Windows 11 for Arm-based PCs" page.
    public static let microsoftPage = URL(string: "https://www.microsoft.com/software-download/windows11arm64")!
    /// The Fedora virtio-win project's current stable drivers ISO.
    public static let drivers = URL(string: "https://fedorapeople.org/groups/virt/virtio-win/direct-downloads/stable-virtio/virtio-win.iso")!
    /// About how big each download is, for the space check and progress
    /// before the server says.
    public static let windowsBytes: Int64 = 6_000_000_000
    public static let driversBytes: Int64 = 800_000_000
    /// About what Windows itself takes once installed: its disk grows as
    /// it fills, so this, not the disk's size, is what must be free.
    public static let installedBytes: Int64 = 25_000_000_000

    /// The free space installing Windows needs: what it takes once
    /// installed, and what is still to download.
    public static func spaceNeeded(downloadingWindows: Bool, downloadingDrivers: Bool) -> Int64 {
        installedBytes + (downloadingWindows ? windowsBytes : 0) + (downloadingDrivers ? driversBytes : 0)
    }

    /// Whether `url` is Microsoft's own download of a Windows ISO (the
    /// "Download" button on its page): HTTPS, a Microsoft host, an .iso.
    public static func isWindowsDownload(_ url: URL) -> Bool {
        guard url.scheme?.lowercased() == "https",
              let host = url.host?.lowercased(),
              isMicrosoftHost(host) else { return false }
        return url.pathExtension.lowercased() == "iso"
    }

    /// Pages the download view stays on; links elsewhere open in the
    /// person's browser.
    public static func isMicrosoftHost(_ host: String) -> Bool {
        let host = host.lowercased()
        return host == "microsoft.com" || host.hasSuffix(".microsoft.com")
    }

    /// The file name a download is saved under: the one in its URL, made
    /// safe, or a plain one.
    public static func fileName(for url: URL, fallback: String = "Win11_Arm64.iso") -> String {
        let name = url.lastPathComponent
            .components(separatedBy: CharacterSet(charactersIn: "/\\:\0"))
            .joined()
            .trimmingCharacters(in: .whitespaces)
        guard !name.isEmpty, !name.hasPrefix("."), name.lowercased().hasSuffix(".iso") else {
            return fallback
        }
        return name
    }

    /// `name` in `folder`, or "name 2.iso", "name 3.iso", ... if taken.
    public static func freeFile(_ name: String, in folder: URL,
                                exists: (URL) -> Bool = { FileManager.default.fileExists(atPath: $0.path) }) -> URL {
        let first = folder.appendingPathComponent(name)
        guard exists(first) else { return first }
        let base = (name as NSString).deletingPathExtension
        let ext = (name as NSString).pathExtension
        func numbered(_ n: Int) -> URL {
            folder.appendingPathComponent("\(base) \(n)").appendingPathExtension(ext)
        }
        var n = 2
        while exists(numbered(n)) { n += 1 }
        return numbered(n)
    }
}

/// A name for a new VM: "Windows 11", or "Windows 11 2", ... if taken.
public func freeVMName(_ base: String = "Windows 11", taken: [String]) -> String {
    let lower = Set(taken.map { $0.lowercased() })
    if !lower.contains(base.lowercased()) { return base }
    var n = 2
    while lower.contains("\(base) \(n)".lowercased()) { n += 1 }
    return "\(base) \(n)"
}
