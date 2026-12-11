// Copyright 2026 The Perpendiculars Authors
// SPDX-License-Identifier: Apache-2.0

import Foundation

/// A failed perpctl command, with what it printed.
public struct PerpctlError: LocalizedError, Equatable {
    public let message: String
    public var errorDescription: String? { message }

    public init(message: String) {
        self.message = message
    }
}

/// Runs `perpctl`, which does the real work: the app is a face for it.
public final class Perpctl: @unchecked Sendable {
    public let executable: URL

    public init(executable: URL) {
        self.executable = executable
    }

    /// Finds perpctl: $PERPCTL, beside the app's own executable (inside
    /// Perpendiculars.app), Homebrew, then PATH.
    public static func locate() -> Perpctl? {
        let fm = FileManager.default
        let env = ProcessInfo.processInfo.environment
        var candidates: [String] = []
        if let path = env["PERPCTL"] { candidates.append(path) }
        if let exe = Bundle.main.executableURL {
            candidates.append(exe.deletingLastPathComponent().appendingPathComponent("perpctl").path)
        }
        candidates += ["/opt/homebrew/bin/perpctl", "/usr/local/bin/perpctl"]
        for dir in (env["PATH"] ?? "").split(separator: ":") {
            candidates.append("\(dir)/perpctl")
        }
        return candidates.first(where: fm.isExecutableFile(atPath:)).map {
            Perpctl(executable: URL(fileURLWithPath: $0))
        }
    }

    /// Runs perpctl with `arguments`; `input` goes to its stdin. Returns
    /// stdout; throws with stderr when it fails.
    public func run(_ arguments: [String], input: String? = nil) async throws -> String {
        let executable = self.executable
        return try await withCheckedThrowingContinuation { continuation in
            DispatchQueue.global(qos: .userInitiated).async {
                let process = Process()
                process.executableURL = executable
                process.arguments = arguments
                let out = Pipe()
                let err = Pipe()
                let stdin = Pipe()
                process.standardOutput = out
                process.standardError = err
                process.standardInput = input == nil ? FileHandle.nullDevice : stdin
                do {
                    try process.run()
                } catch {
                    continuation.resume(throwing: error)
                    return
                }
                if let input {
                    stdin.fileHandleForWriting.write(Data(input.utf8))
                    try? stdin.fileHandleForWriting.close()
                }
                // Read both pipes at once so neither can fill up and stall perpctl.
                var errData = Data()
                let group = DispatchGroup()
                group.enter()
                DispatchQueue.global().async {
                    errData = err.fileHandleForReading.readDataToEndOfFile()
                    group.leave()
                }
                let outData = out.fileHandleForReading.readDataToEndOfFile()
                group.wait()
                process.waitUntilExit()

                let stdout = String(decoding: outData, as: UTF8.self)
                if process.terminationStatus == 0 {
                    continuation.resume(returning: stdout)
                } else {
                    let stderr = String(decoding: errData, as: UTF8.self)
                    continuation.resume(throwing: PerpctlError(message: Perpctl.cleanError(stderr, stdout: stdout)))
                }
            }
        }
    }

    /// perpctl's error text without the "Error: " prefix.
    static func cleanError(_ stderr: String, stdout: String) -> String {
        var text = stderr.trimmingCharacters(in: .whitespacesAndNewlines)
        if text.isEmpty { text = stdout.trimmingCharacters(in: .whitespacesAndNewlines) }
        if text.hasPrefix("Error: ") { text.removeFirst("Error: ".count) }
        return text.isEmpty ? "perpctl failed" : text
    }

    public func list() async throws -> [VMSummary] {
        let json = try await run(["list", "--json"])
        return try PerpJSON.decoder().decode([VMSummary].self, from: Data(json.utf8))
    }

    /// The end of each of the VM's log files.
    public func logs(_ name: String, lines: Int = 200) async throws -> String {
        try await run(["logs", name, "--lines", String(lines)])
    }

    public func info() async throws -> HostSummary {
        let json = try await run(["info", "--json"])
        return try PerpJSON.decoder().decode(HostSummary.self, from: Data(json.utf8))
    }

    /// What this Mac has and lacks (`perpctl doctor --json`).
    public func doctor() async throws -> [DoctorCheck] {
        let json = try await run(["doctor", "--json"])
        return try PerpJSON.decoder().decode([DoctorCheck].self, from: Data(json.utf8))
    }

    public func create(_ request: CreateRequest) async throws -> String {
        try await run(request.arguments(), input: request.standardInput)
    }

    /// The Mac's USB devices and those the running VM has.
    public func usb(_ name: String) async throws -> UsbDevices {
        let json = try await run(["usb", "list", name, "--json"])
        return try PerpJSON.decoder().decode(UsbDevices.self, from: Data(json.utf8))
    }

    /// Writes a diagnostics report for the VM (`perpctl diagnose`) and
    /// returns where: `url`, or a dated file on the Desktop.
    public func diagnose(_ name: String, to url: URL? = nil) async throws -> URL {
        var arguments = ["diagnose", name, "--json"]
        if let url { arguments += ["--output", url.path] }
        let json = try await run(arguments)
        let saved = try PerpJSON.decoder().decode(SavedFile.self, from: Data(json.utf8))
        return URL(fileURLWithPath: saved.path)
    }

    /// The apps in Windows' Start menu, for whoever is signed in.
    public func apps(_ name: String) async throws -> [WindowsApp] {
        let json = try await run(["apps", name, "--json"])
        return try PerpJSON.decoder().decode(WindowsApps.self, from: Data(json.utf8)).apps
    }

    /// Starts a Windows app, by its ID.
    public func openApp(_ name: String, id: String) async throws {
        _ = try await run(Perpctl.openAppArguments(name, id: id))
    }

    /// Opens Mac files (in a shared folder) in Windows; returns their
    /// Windows paths.
    @discardableResult
    public func open(_ name: String, files: [URL]) async throws -> [String] {
        let json = try await run(Perpctl.openFilesArguments(name, files: files))
        return try PerpJSON.decoder().decode(OpenedInWindows.self, from: Data(json.utf8)).windowsPaths ?? []
    }

    static func openAppArguments(_ name: String, id: String) -> [String] {
        ["open", name, "--app", id, "--json"]
    }

    /// `--` first: a file named like an option is still a file.
    static func openFilesArguments(_ name: String, files: [URL]) -> [String] {
        ["open", name, "--json", "--"] + files.map(\.path)
    }

    /// Saves the VM's screen as a PNG at `url`.
    public func screenshot(_ name: String, to url: URL) async throws {
        _ = try await run(["screenshot", name, "-o", url.path])
    }
}

/// What the New VM sheet collects, turned into `perpctl create` arguments.
public struct CreateRequest: Equatable, Sendable {
    public static let editions = ["home", "pro", "education", "pro-workstations", "enterprise"]

    public var name = "Windows 11"
    public var iso: URL?
    public var drivers: URL?
    public var guestTools: URL?
    /// Empty: perpctl uses the Mac user's name.
    public var user = ""
    /// Empty: an account without a password.
    public var password = ""
    public var edition = "pro"
    public var productKey = ""
    public var cpus: Int?
    public var memoryGiB: Int?
    public var diskGiB: Int?
    /// Share the Mac home folder with Windows as a drive.
    public var shareHome = true
    /// A virtio disk instead of NVMe, so the VM can be suspended. Needs the
    /// drivers ISO (Windows Setup loads viostor from it).
    public var fastDisk = false

    public init() {}

    public var isComplete: Bool {
        iso != nil && !name.trimmingCharacters(in: .whitespaces).isEmpty
    }

    public func arguments() -> [String] {
        var args = ["create", name.trimmingCharacters(in: .whitespaces)]
        if let iso { args += ["--iso", iso.path] }
        if let drivers { args += ["--drivers", drivers.path] }
        if let guestTools { args += ["--guest-tools", guestTools.path] }
        args += ["--edition", edition]
        let user = user.trimmingCharacters(in: .whitespaces)
        if !user.isEmpty { args += ["--user", user] }
        args.append(password.isEmpty ? "--no-password" : "--password-stdin")
        let key = productKey.trimmingCharacters(in: .whitespaces)
        if !key.isEmpty { args += ["--product-key", key] }
        if let cpus { args += ["--cpus", String(cpus)] }
        if let memoryGiB { args += ["--memory", "\(memoryGiB)G"] }
        if let diskGiB { args += ["--disk", "\(diskGiB)G"] }
        if shareHome { args.append("--share-home") }
        if fastDisk && drivers != nil { args.append("--fast-disk") }
        return args
    }

    /// The password, for `--password-stdin` (it never appears in arguments).
    public var standardInput: String? {
        password.isEmpty ? nil : password + "\n"
    }
}
