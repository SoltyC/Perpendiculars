// Copyright 2026 The Perpendiculars Authors
// SPDX-License-Identifier: Apache-2.0

import AppKit
import PerpKit
import SwiftUI

/// The app's view of the VMs, kept fresh by asking perpctl every two seconds.
@MainActor
final class Library: ObservableObject {
    /// The one the app shows; the quit handler puts its VMs away.
    static let shared = Library()

    @Published private(set) var vms: [VMSummary] = []
    @Published var lastError: String?
    /// VMs with an action under way.
    @Published private(set) var busy: Set<String> = []
    @Published private(set) var screens: [String: NSImage] = [:]
    @Published var showingNewVM = false
    /// The one-click "Install Windows" sheet.
    @Published var showingInstallWindows = false
    /// This Mac's limits for VM settings.
    @Published private(set) var host: HostSummary?
    /// What this Mac has and lacks (QEMU, swtpm, Samba, ...).
    @Published private(set) var setup: SetupReport?
    @Published var showingSetup = false

    let perpctl: Perpctl?
    private var timer: Timer?
    /// VMs whose guest tools this app run already tried to update by
    /// itself: once each, so a failing update does not repeat.
    private var toolsUpdateTried: Set<String> = []

    init() {
        perpctl = Perpctl.locate()
        if perpctl == nil {
            lastError = "perpctl was not found. Install Perpendiculars.app again, or put perpctl on your PATH."
        }
        Task {
            await refresh()
            // The installer opens the app with this to go straight on to
            // Windows.
            if perpctl != nil && CommandLine.arguments.contains("--install-windows") {
                showingInstallWindows = true
            }
            host = try? await perpctl?.info()
            await checkSetup()
        }
        timer = Timer.scheduledTimer(withTimeInterval: 2, repeats: true) { [weak self] _ in
            Task { @MainActor in await self?.refresh() }
        }
        // Coming back from Terminal after `brew install`: look again.
        NotificationCenter.default.addObserver(
            forName: NSApplication.didBecomeActiveNotification, object: nil, queue: .main
        ) { [weak self] _ in
            Task { @MainActor in
                guard let self, self.setup?.isReady == false else { return }
                await self.checkSetup()
            }
        }
    }

    /// Runs `perpctl doctor`.
    func checkSetup() async {
        guard let perpctl else { return }
        do {
            setup = SetupReport(try await perpctl.doctor(), bundledGuestTools: bundledGuestTools != nil)
        } catch {
            // An older perpctl without doctor: say nothing rather than guess.
        }
        host = try? await perpctl.info()
    }

    func refresh() async {
        guard let perpctl else { return }
        do {
            let fresh = try await perpctl.list()
            if fresh != vms { vms = fresh }
        } catch {
            // A refresh failing now and then is not worth an alert.
        }
        updateGuestToolsIfOlder()
    }

    /// Sends this version's guest tools to running VMs that have older
    /// ones (Settings: Update the guest tools by themselves).
    private func updateGuestToolsIfOlder() {
        guard AppSettings.autoUpdatesGuestTools else { return }
        for vm in vms where vm.canUpdateGuestTools
            && !busy.contains(vm.name) && !toolsUpdateTried.contains(vm.name) {
            toolsUpdateTried.insert(vm.name)
            updateGuestTools(vm)
        }
    }

    /// Guest tools shipped inside the app, if any.
    var bundledGuestTools: URL? {
        guard let url = Bundle.main.resourceURL?.appendingPathComponent("GuestTools") else { return nil }
        let service = url.appendingPathComponent("perp-service.exe")
        return FileManager.default.fileExists(atPath: service.path) ? url : nil
    }

    private func perform(_ name: String, _ arguments: [String]) {
        guard let perpctl else { return }
        busy.insert(name)
        Task {
            defer { busy.remove(name) }
            do {
                _ = try await perpctl.run(arguments)
            } catch {
                lastError = error.localizedDescription
            }
            await refresh()
        }
    }

    /// Suspends (where it can) or shuts down each VM, all at once, and
    /// waits. Returns what went wrong, one line per VM.
    func putAway(_ vms: [VMSummary], suspend: Bool) async -> [String] {
        guard let perpctl else { return [] }
        let failures = await withTaskGroup(of: String?.self) { group in
            for vm in vms {
                group.addTask {
                    do {
                        // Windows only hears the power button while it runs.
                        if vm.isPaused { _ = try await perpctl.run(["resume", vm.name]) }
                        if suspend && vm.suspendable {
                            _ = try await perpctl.run(["suspend", vm.name])
                        } else {
                            _ = try await perpctl.run(["stop", vm.name])
                        }
                        return nil
                    } catch {
                        return "\(vm.name): \(error.localizedDescription)"
                    }
                }
            }
            var failures: [String] = []
            for await failure in group {
                if let failure { failures.append(failure) }
            }
            return failures
        }
        await refresh()
        return failures.sorted()
    }

    func start(_ vm: VMSummary) { perform(vm.name, ["start", vm.name]) }
    func shutDown(_ vm: VMSummary) { perform(vm.name, ["stop", vm.name]) }
    func forceStop(_ vm: VMSummary) { perform(vm.name, ["stop", vm.name, "--force"]) }
    func suspend(_ vm: VMSummary) { perform(vm.name, ["suspend", vm.name]) }
    /// Throws a suspended VM's saved state away: it starts afresh.
    func discardSavedState(_ vm: VMSummary) { perform(vm.name, ["stop", vm.name, "--force"]) }
    func restart(_ vm: VMSummary) { perform(vm.name, ["restart", vm.name]) }
    func pause(_ vm: VMSummary) { perform(vm.name, ["pause", vm.name]) }
    func resume(_ vm: VMSummary) { perform(vm.name, ["resume", vm.name]) }
    func delete(_ vm: VMSummary) { perform(vm.name, ["delete", vm.name, "--yes"]) }
    func finishSetup(_ vm: VMSummary) { perform(vm.name, ["finish-setup", vm.name]) }
    /// Installs the app's guest tools in Windows; they restart by themselves.
    func updateGuestTools(_ vm: VMSummary) { perform(vm.name, ["update-tools", vm.name]) }
    /// Ends the AI agent's session; agents are refused until allowed again.
    func stopAgent(_ vm: VMSummary) { perform(vm.name, ["agent", vm.name, "--stop"]) }
    func allowAgentsAgain(_ vm: VMSummary) { perform(vm.name, ["agent", vm.name, "--allow-again"]) }

    func takeSnapshot(_ vm: VMSummary, named name: String) {
        let trimmed = name.trimmingCharacters(in: .whitespacesAndNewlines)
        perform(vm.name, ["snapshot", "take", vm.name] + (trimmed.isEmpty ? [] : [trimmed]))
    }
    func restore(_ vm: VMSummary, to snapshot: SnapshotSummary) {
        perform(vm.name, ["snapshot", "restore", vm.name, snapshot.id, "--yes"])
    }
    func deleteSnapshot(_ vm: VMSummary, _ snapshot: SnapshotSummary) {
        perform(vm.name, ["snapshot", "delete", vm.name, snapshot.id, "--yes"])
    }
    func renameSnapshot(_ vm: VMSummary, _ snapshot: SnapshotSummary, to name: String) {
        perform(vm.name, ["snapshot", "rename", vm.name, snapshot.id, name.trimmingCharacters(in: .whitespacesAndNewlines)])
    }
    func clone(_ vm: VMSummary, as name: String) {
        perform(vm.name, ["clone", vm.name, name.trimmingCharacters(in: .whitespacesAndNewlines)])
    }
    func rename(_ vm: VMSummary, to name: String) {
        perform(vm.name, ["rename", vm.name, name.trimmingCharacters(in: .whitespacesAndNewlines)])
    }

    /// Runs perpctl and reports its error to the caller instead of an alert.
    func apply(_ arguments: [String]) async throws {
        guard let perpctl else { throw PerpctlError(message: "perpctl was not found") }
        _ = try await perpctl.run(arguments)
        await refresh()
    }

    func create(_ request: CreateRequest) async throws {
        guard let perpctl else { throw PerpctlError(message: "perpctl was not found") }
        var request = request
        if request.guestTools == nil { request.guestTools = bundledGuestTools }
        _ = try await perpctl.create(request)
        await refresh()
    }

    /// Takes a fresh picture of a running VM's screen.
    func refreshScreen(_ vm: VMSummary) async {
        guard let perpctl, vm.isRunning || vm.isPaused else { return }
        let url = FileManager.default.temporaryDirectory
            .appendingPathComponent("perpendiculars-screen-\(UUID().uuidString).png")
        do {
            try await perpctl.screenshot(vm.name, to: url)
            if let image = NSImage(contentsOf: url) { screens[vm.name] = image }
            try? FileManager.default.removeItem(at: url)
        } catch {
            // The VM may have stopped meanwhile.
        }
    }
}
