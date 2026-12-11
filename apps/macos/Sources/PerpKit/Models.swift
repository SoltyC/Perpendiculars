// Copyright 2026 The Perpendiculars Authors
// SPDX-License-Identifier: Apache-2.0

import Foundation

/// One VM, as `perpctl list --json` reports it.
public struct VMSummary: Codable, Identifiable, Hashable, Sendable {
    public var id: String { name }

    public let name: String
    /// stopped, suspended, starting, running, paused or stopping.
    public let state: String
    /// Its disk is one QEMU can save, so it can be suspended (missing from
    /// older perpctl versions).
    public let canSuspend: Bool?
    /// "nvme" or "virtio" (missing from older perpctl versions).
    public let diskInterface: String?
    /// "ramfb" (fixed size) or "virtio-gpu" (follows the window; missing
    /// from older perpctl versions).
    public let displayAdapter: String?
    /// Moving from NVMe to the virtio disk: Windows installs the driver,
    /// then the disk switches when Windows shuts down.
    public let switchingToVirtio: Bool?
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
    /// "window", "qemu-window" or "headless" (missing from older perpctl
    /// versions); see `DisplayChoice`.
    public let display: String?
    public let portForwards: [PortForward]?
    /// Windows may reach services on the Mac's localhost (missing from
    /// older perpctl versions, which had no say: they could).
    public let reachMac: Bool?
    /// What AI agents may do: "observe", "operate", "lifecycle" (missing
    /// from older perpctl versions, which had no agents).
    public let agentScopes: [String]?
    /// While running: the AI agent using the VM.
    public let agent: AgentSessionStatus?
    /// While running: the person stopped AI agents.
    public let agentsStopped: Bool?
    /// Mac folders Windows sees as drives.
    public let sharedFolders: [SharedFolderSetting]?
    /// While running: the engine's socket, for keyboard and mouse input.
    public let engineSocket: String?
    /// While running: the live screen (missing from older perpctl versions).
    public let screen: ScreenStatus?
    /// While running: something to tell the user, such as why the engine
    /// paused the VM (the Mac's disk is nearly full).
    public let notice: String?
    /// While running: memory (bytes) Windows has given back to the Mac
    /// because the Mac ran short (missing when none).
    public let memoryReturned: UInt64?
    /// While Windows installs: where it is up to (missing otherwise).
    public let install: InstallProgress?
    /// The guest tools in Windows differ from those that came with the app
    /// and can install them (`perpctl update-tools`).
    public let guestToolsUpdate: Bool?
    /// balanced, battery or performance (missing from older perpctl).
    public let power: String?
    /// The battery profile has Windows on the efficiency cores now.
    public let powerSaving: Bool?

    /// Newer guest tools can be sent to Windows now.
    public var canUpdateGuestTools: Bool { guestToolsUpdate == true && isRunning }

    public var snapshotList: [SnapshotSummary] { snapshots ?? [] }
    /// Not running: shut down, or suspended.
    public var isStopped: Bool { state == "stopped" || state == "suspended" }
    /// Saved to disk; Start carries on where it left off. Its settings
    /// cannot change until then.
    public var isSuspended: Bool { state == "suspended" }
    public var suspendable: Bool { canSuspend == true }
    /// Windows follows the window's size.
    public var resizableDisplay: Bool { displayAdapter == "virtio-gpu" }
    /// Boots from the virtio disk, or is moving to it.
    public var wantsFastDisk: Bool { diskInterface == "virtio" || switchingToVirtio == true }
    /// While moving to the virtio disk, where it is up to.
    public var fastDiskProgress: String? {
        guard switchingToVirtio == true else { return nil }
        if guest?.bootDrivers?.contains("viostor") == true {
            return "Driver installed. Shut Windows down and the disk switches to virtio; then the VM can be suspended."
        }
        if isRunning { return "Windows is installing the virtio disk driver." }
        return "Windows installs the virtio disk driver the next time it starts."
    }
    public var isRunning: Bool { state == "running" }
    public var isPaused: Bool { state == "paused" }
    /// Starting or stopping: wait.
    public var isChanging: Bool { state == "starting" || state == "stopping" }
    public var hasGuestTools: Bool { guest?.connected == true }
    /// Someone is signed in to Windows and its guest tools can list and
    /// open apps and files.
    public var hasWindowsApps: Bool {
        isRunning && hasGuestTools && guest?.features.contains("apps") == true
    }
    public var displayChoice: DisplayChoice { DisplayChoice(rawValue: display ?? "") ?? .window }
    /// The app opens a window with the screen when the VM starts.
    public var opensWindow: Bool { displayChoice == .window }

    public var stateLabel: String {
        switch state {
        case "running" where installPending && !hasGuestTools: return "Installing Windows"
        case "running": return "Running"
        case "paused": return "Paused"
        case "starting": return "Starting"
        case "stopping": return "Shutting down"
        case "suspended": return "Suspended"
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

/// The VM's live screen: a shared-memory file the engine keeps drawing.
public struct ScreenStatus: Codable, Hashable, Sendable {
    public let framebuffer: String
    public let width: Int
    public let height: Int
    /// False while the engine reconnects to the screen.
    public let connected: Bool
    /// Windows follows the window's size (missing from older engines).
    public let resizable: Bool?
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
    /// The drives Windows gave the shared folders.
    public let sharedFolders: [MappedFolder]?
    /// virtio drivers Windows loads at boot ("viostor": it can boot from
    /// a virtio disk).
    public let bootDrivers: [String]?
    /// The resolution Windows reported last (resizable displays):
    /// [width, height].
    public let displayMode: [Int]?
    /// Windows' scaling (percent) with it; missing from older engines.
    public let displayScale: Int?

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

/// A Mac folder shared with Windows, as configured.
public struct SharedFolderSetting: Codable, Hashable, Identifiable, Sendable {
    public var id: String { path }
    public var name: String
    public var path: String
    public var readOnly: Bool

    public init(name: String, path: String, readOnly: Bool = false) {
        self.name = name
        self.path = path
        self.readOnly = readOnly
    }
}

/// What Windows made of a shared folder.
public struct MappedFolder: Codable, Hashable, Sendable {
    public let share: String
    /// e.g. "Z:"
    public let drive: String?
    public let error: String?
}

/// Where an unattended Windows install is up to.
public struct InstallProgress: Codable, Hashable, Sendable {
    /// starting, copying, setting_up or first_sign_in.
    public let phase: String
    /// Windows' own restarts since the installer started (about 3 in all).
    public let restarts: Int
    public let elapsedSecs: UInt64
    /// screen_still or too_long when Setup seems stuck (missing otherwise).
    public let stuck: String?

    /// What to tell the user when Setup seems stuck.
    public var stuckAdvice: String? {
        switch stuck {
        case "screen_still":
            return "Windows Setup's screen has not changed for 20 minutes: it may be showing an error. Look at the screen. If Setup failed, save diagnostics (Logs), then delete the VM and create it again."
        case "too_long":
            return "Windows Setup is taking much longer than usual (over 90 minutes). It may still finish: look at the screen."
        case nil:
            return nil
        default:
            return "Windows Setup seems stuck. Look at the screen."
        }
    }

    /// Which of the four steps (1–4).
    public var step: Int {
        switch phase {
        case "starting": return 1
        case "copying": return 2
        case "setting_up": return 3
        default: return 4
        }
    }

    /// For people.
    public var description: String {
        switch phase {
        case "starting": return "Starting the Windows installer"
        case "copying": return "Copying Windows from the installer"
        case "setting_up": return "Setting up Windows (devices and settings)"
        default: return "Signing in for the first time and installing the guest tools"
        }
    }

    /// "12 min so far (usually 25–30)".
    public var elapsedText: String {
        let minutes = elapsedSecs / 60
        return (minutes < 1 ? "under a minute so far" : "\(minutes) min so far") + " (usually 25\u{2013}30)"
    }
}

/// A Mac port that leads to a port in Windows.
public struct PortForward: Codable, Hashable, Identifiable, Sendable {
    /// Only for SwiftUI lists; not part of the value.
    public var id = UUID()
    /// "tcp" or "udp".
    public var proto: String
    public var hostPort: Int
    public var guestPort: Int

    enum CodingKeys: String, CodingKey {
        case proto = "protocol"
        case hostPort
        case guestPort
    }

    public init(proto: String = "tcp", hostPort: Int, guestPort: Int) {
        self.proto = proto
        self.hostPort = hostPort
        self.guestPort = guestPort
    }

    public static func == (a: PortForward, b: PortForward) -> Bool {
        a.proto == b.proto && a.hostPort == b.hostPort && a.guestPort == b.guestPort
    }

    public func hash(into hasher: inout Hasher) {
        hasher.combine(proto)
        hasher.combine(hostPort)
        hasher.combine(guestPort)
    }

    /// As `perpctl set --forward` takes it: tcp:8080:80.
    public var argument: String { "\(proto):\(hostPort):\(guestPort)" }
    public var isValid: Bool {
        (proto == "tcp" || proto == "udp") && (1...65535).contains(hostPort) && (1...65535).contains(guestPort)
    }
}

/// This Mac's limits and defaults, from `perpctl info --json`.
public struct HostSummary: Codable, Hashable, Sendable {
    public let chip: String
    public let totalCores: Int
    public let performanceCores: Int
    public let memoryBytes: UInt64
    public let accelerator: String
    public let maxCpus: Int
    public let minMemoryMib: UInt64
    public let maxMemoryMib: UInt64
    public let minDiskBytes: UInt64
    public let defaultCpus: Int
    public let defaultMemoryMib: UInt64
    public let defaultDiskBytes: UInt64
    /// Samba is installed (needed for shared folders). Missing from older perpctl.
    public let samba: Bool?
}

/// One item of `perpctl doctor --json`: something Perpendiculars needs.
public struct DoctorCheck: Codable, Identifiable, Hashable, Sendable {
    /// e.g. "qemu", "swtpm", "samba", "guest-tools".
    public let id: String
    public let title: String
    /// "ok", "warning" (works, with something missing) or "missing" (VMs
    /// can't start until it is fixed).
    public let status: String
    public let detail: String
    /// What to do about it, often a command for Terminal.
    public let fix: String?

    public init(id: String, title: String, status: String, detail: String, fix: String? = nil) {
        self.id = id
        self.title = title
        self.status = status
        self.detail = detail
        self.fix = fix
    }

    public var isOK: Bool { status == "ok" }
    public var isMissing: Bool { status == "missing" }
    public var isWarning: Bool { status == "warning" }

    /// The fix when it is a command to paste into Terminal.
    public var command: String? {
        guard let fix else { return nil }
        let commands = ["brew ", "xattr ", "sudo "]
        return commands.contains(where: fix.hasPrefix) ? fix : nil
    }
}

/// What `perpctl doctor` found, as the app shows it.
public struct SetupReport: Hashable, Sendable {
    public let checks: [DoctorCheck]

    /// `bundledGuestTools`: the app carries the guest tools itself, so a
    /// perpctl that can't see them is no reason to worry.
    public init(_ checks: [DoctorCheck], bundledGuestTools: Bool = false) {
        self.checks = checks.map { c in
            guard bundledGuestTools, c.id == "guest-tools", !c.isOK else { return c }
            return DoctorCheck(id: c.id, title: c.title, status: "ok", detail: "inside the app; new VMs get them")
        }
    }

    /// Things that stop VMs from starting.
    public var missing: [DoctorCheck] { checks.filter(\.isMissing) }
    public var warnings: [DoctorCheck] { checks.filter(\.isWarning) }
    public var isReady: Bool { missing.isEmpty }

    /// One line for a banner, or nil when there is nothing to fix.
    public var summary: String? {
        switch missing.count {
        case 0: return nil
        case 1: return "\(missing[0].title) is missing. VMs can\u{2019}t start until it is installed."
        default:
            let names = missing.map(\.title)
            return "\(names.dropLast().joined(separator: ", ")) and \(names.last!) are missing. VMs can\u{2019}t start until they are installed."
        }
    }

    /// All the Homebrew installs in one command, e.g. "brew install qemu swtpm samba".
    public var brewCommand: String? {
        let packages = checks.filter { !$0.isOK }.compactMap(\.fix).flatMap { fix -> [String] in
            guard fix.hasPrefix("brew install ") else { return [] }
            return fix.dropFirst("brew install ".count).split(separator: " ").map(String.init)
        }
        var seen = Set<String>()
        let unique = packages.filter { seen.insert($0).inserted }
        return unique.isEmpty ? nil : "brew install " + unique.joined(separator: " ")
    }
}

/// The settings a stopped VM can change, turned into `perpctl set`.
/// Where a VM's screen is shown.
public enum DisplayChoice: String, CaseIterable, Identifiable, Sendable {
    /// In a Perpendiculars window, which opens when the VM starts.
    case window
    /// In QEMU's own window (for using perpctl without the app).
    case qemuWindow = "qemu-window"
    /// No window opens by itself.
    case headless

    public var id: String { rawValue }

    public var label: String {
        switch self {
        case .window: return "In a Perpendiculars window"
        case .qemuWindow: return "In QEMU's own window"
        case .headless: return "No window"
        }
    }

    /// The `perpctl set` flag.
    public var flag: String { "--\(rawValue)" }
}

/// How a VM trades speed against the battery and sleep (`perpctl set --power`).
public enum PowerChoice: String, CaseIterable, Identifiable, Sendable {
    case balanced
    case battery
    case performance

    public var id: String { rawValue }

    public var label: String {
        switch self {
        case .balanced: return "Balanced"
        case .battery: return "Save battery"
        case .performance: return "Keep the Mac awake"
        }
    }

    public var explanation: String {
        switch self {
        case .balanced: return "macOS runs Windows like any other app."
        case .battery: return "On battery power, Windows runs on the efficiency cores and reads the disk more slowly: slower, but the battery lasts longer. On the power adapter it runs at full speed."
        case .performance: return "The Mac does not go to sleep by itself while Windows runs, so long jobs carry on. The display can still turn off."
        }
    }
}

/// An AI agent using a VM through perp-mcp.
public struct AgentSessionStatus: Codable, Hashable, Sendable {
    /// The agent's name for itself, e.g. "claude-code".
    public let client: String
    /// Seconds since it began.
    public let secs: UInt64
    public let scopes: [String]
}

public struct VMSettings: Equatable, Sendable {
    public static let gib: UInt64 = 1024 * 1024 * 1024

    public var cpus: Int
    public var memoryGiB: Int
    public var diskGiB: Int
    public var display: DisplayChoice
    public var forwards: [PortForward]
    /// Windows may connect to services that listen only on this Mac's
    /// localhost.
    public var reachMac: Bool
    public var sharedFolders: [SharedFolderSetting]
    /// The virtio disk, which lets the VM be suspended.
    public var fastDisk: Bool
    /// virtio-gpu: Windows follows the window's size.
    public var resizableDisplay: Bool
    public var power: PowerChoice
    /// What AI agents may do (see `AgentScope`).
    public var agentScopes: Set<String>

    public init(_ vm: VMSummary) {
        cpus = vm.cpus
        memoryGiB = Int(vm.memoryMib / 1024)
        diskGiB = Int(vm.diskBytes / VMSettings.gib)
        display = vm.displayChoice
        forwards = vm.portForwards ?? []
        reachMac = vm.reachMac ?? false
        sharedFolders = vm.sharedFolders ?? []
        fastDisk = vm.wantsFastDisk
        resizableDisplay = vm.resizableDisplay
        power = PowerChoice(rawValue: vm.power ?? "") ?? .balanced
        agentScopes = Set(vm.agentScopes ?? [])
    }

    /// The scopes in the order perpctl lists them.
    public static let agentScopeOrder = ["observe", "operate", "lifecycle"]

    /// Arguments for `perpctl agent` that change what agents may do, or nil
    /// when that did not change. Unlike `arguments`, works while the VM runs.
    public func agentArguments(name: String, from original: VMSettings) -> [String]? {
        guard agentScopes != original.agentScopes else { return nil }
        if agentScopes.isEmpty { return ["agent", name, "--off"] }
        let scopes = VMSettings.agentScopeOrder.filter(agentScopes.contains)
        return ["agent", name, "--allow", scopes.joined(separator: ",")]
    }

    /// Arguments for `perpctl` that change `original` into these settings,
    /// or nil when nothing changed.
    public func arguments(name: String, from original: VMSettings) -> [String]? {
        var args: [String] = []
        if cpus != original.cpus { args += ["--cpus", "\(cpus)"] }
        if memoryGiB != original.memoryGiB { args += ["--memory", "\(memoryGiB)G"] }
        if diskGiB > original.diskGiB { args += ["--disk", "\(diskGiB)G"] }
        if display != original.display { args.append(display.flag) }
        if forwards != original.forwards {
            args.append("--clear-forwards")
            for f in forwards where f.isValid { args += ["--forward", f.argument] }
        }
        if reachMac != original.reachMac { args += ["--reach-mac", reachMac ? "on" : "off"] }
        if sharedFolders != original.sharedFolders {
            args.append("--clear-shares")
            for f in sharedFolders {
                args += [f.readOnly ? "--share-read-only" : "--share", f.path]
            }
        }
        if fastDisk != original.fastDisk { args.append(fastDisk ? "--fast-disk" : "--nvme") }
        if resizableDisplay != original.resizableDisplay {
            args.append(resizableDisplay ? "--resizable-display" : "--fixed-display")
        }
        if power != original.power { args += ["--power", power.rawValue] }
        return args.isEmpty ? nil : ["set", name] + args
    }
}

/// A file perpctl wrote (`perpctl diagnose --json`).
public struct SavedFile: Codable, Hashable, Sendable {
    public let path: String

    public init(path: String) {
        self.path = path
    }
}

/// `perpctl usb list --json`: the Mac's USB devices and those the VM has.
/// An app in Windows' Start menu (`perpctl apps --json`).
public struct WindowsApp: Codable, Identifiable, Hashable, Sendable {
    public let name: String
    /// Windows' application ID: `perpctl open --app` takes it.
    public let id: String

    public init(name: String, id: String) {
        self.name = name
        self.id = id
    }
}

struct WindowsApps: Codable {
    let apps: [WindowsApp]
}

/// Where Mac files opened in Windows are there (`perpctl open --json`).
public struct OpenedInWindows: Codable, Hashable, Sendable {
    public let windowsPaths: [String]?
}

public struct UsbDevices: Codable, Hashable, Sendable {
    public let devices: [UsbDevice]
    public let attached: [UsbAttachment]

    public init(devices: [UsbDevice], attached: [UsbAttachment]) {
        self.devices = devices
        self.attached = attached
    }

    /// Attached devices that are unplugged now (the VM gets them back when
    /// they are plugged in).
    public var waiting: [UsbAttachment] {
        attached.filter { a in !devices.contains { $0.attached == a.id } }
    }

    /// perpctl arguments to give the VM `device`: by its IDs, unless
    /// another plugged-in device has the same ones.
    public func attachArguments(vm: String, device: UsbDevice) -> [String] {
        var args = ["usb", "attach", vm, device.ids]
        let twins = devices.filter { $0.ids == device.ids }
        if twins.count > 1 {
            args += ["--bus", "\(device.bus)", "--address", "\(device.address)"]
        }
        return args
    }
}

public struct UsbDevice: Codable, Hashable, Sendable, Identifiable {
    public let bus: Int
    public let address: Int
    public let port: String
    public let speed: String
    public let vendorId: Int
    public let productId: Int
    public let name: String?
    /// The attachment id while the VM has it.
    public let attached: String?

    public var id: String { "\(bus)-\(address)" }
    /// "2e8a:000c".
    public var ids: String { usbIds(vendorId, productId) }
    public var title: String { name ?? "USB device \(ids)" }
}

public struct UsbAttachment: Codable, Hashable, Sendable, Identifiable {
    public let id: String
    public let vendorId: Int
    public let productId: Int
    public let bus: Int?
    public let address: Int?
    public let name: String?

    public var ids: String { usbIds(vendorId, productId) }
    public var title: String { name ?? "USB device \(ids)" }
}

func usbIds(_ vendor: Int, _ product: Int) -> String {
    String(format: "%04x:%04x", vendor, product)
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
