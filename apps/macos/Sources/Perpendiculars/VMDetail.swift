// Copyright 2026 The Perpendiculars Authors
// SPDX-License-Identifier: Apache-2.0

import AppKit
import PerpKit
import SwiftUI

struct VMDetail: View {
    @EnvironmentObject private var library: Library
    @Environment(\.openWindow) private var openWindow
    let vm: VMSummary
    @State private var confirmingDelete = false
    @State private var promptKind: NamePrompt?
    @State private var showingPrompt = false
    @State private var promptText = ""
    @State private var restoring: SnapshotSummary?
    @State private var deletingSnapshot: SnapshotSummary?
    @State private var showingSettings = false
    @State private var showingLogs = false
    @State private var showingUsb = false
    @State private var showingApps = false
    @State private var confirmingDiscard = false

    /// What a name typed into the prompt is for.
    private enum NamePrompt {
        case snapshot
        case clone
        case rename
        case renameSnapshot(SnapshotSummary)
    }

    private var isBusy: Bool { library.busy.contains(vm.name) || vm.isChanging }

    var body: some View {
        ScrollView {
            VStack(alignment: .leading, spacing: 20) {
                header
                ScreenPreview(vm: vm)
                controls
                details
                Divider()
                snapshots
            }
            .padding(24)
            .frame(maxWidth: .infinity, alignment: .leading)
        }
        .confirmationDialog(
            "Delete \u{201C}\(vm.name)\u{201D}?",
            isPresented: $confirmingDelete
        ) {
            Button("Delete VM and Its Disk", role: .destructive) { library.delete(vm) }
        } message: {
            Text("Everything in this copy of Windows is deleted. This cannot be undone.")
        }
        .sheet(isPresented: $showingSettings) {
            SettingsSheet(vm: vm)
        }
        .sheet(isPresented: $showingLogs) {
            LogsSheet(vm: vm)
        }
        .confirmationDialog(
            "Discard what \u{201C}\(vm.name)\u{201D} was doing?",
            isPresented: $confirmingDiscard
        ) {
            Button("Discard Saved State", role: .destructive) { library.discardSavedState(vm) }
        } message: {
            Text("Windows starts afresh next time, as after a power cut. Anything unsaved in Windows is lost.")
        }
        .sheet(isPresented: $showingUsb) {
            UsbSheet(vm: vm)
        }
        .sheet(isPresented: $showingApps) {
            WindowsAppsSheet(vm: vm)
        }
        .alert(promptTitle, isPresented: $showingPrompt) {
            TextField("Name", text: $promptText)
            Button(promptButton) { commitPrompt() }
            Button("Cancel", role: .cancel) {}
        } message: {
            Text(promptMessage)
        }
        .confirmationDialog(
            "Go back to \u{201C}\(restoring?.name ?? "")\u{201D}?",
            isPresented: Binding(get: { restoring != nil }, set: { if !$0 { restoring = nil } }),
            presenting: restoring
        ) { snapshot in
            Button("Restore Snapshot", role: .destructive) { library.restore(vm, to: snapshot) }
        } message: { snapshot in
            Text("Windows goes back to how it was on \(snapshot.date.formatted(date: .long, time: .shortened)). Everything since then is lost unless you take a snapshot first.")
        }
        .confirmationDialog(
            "Delete snapshot \u{201C}\(deletingSnapshot?.name ?? "")\u{201D}?",
            isPresented: Binding(get: { deletingSnapshot != nil }, set: { if !$0 { deletingSnapshot = nil } }),
            presenting: deletingSnapshot
        ) { snapshot in
            Button("Delete Snapshot", role: .destructive) { library.deleteSnapshot(vm, snapshot) }
        } message: { _ in
            Text("The VM itself is not changed.")
        }
    }

    private func ask(_ kind: NamePrompt, initial: String) {
        promptKind = kind
        promptText = initial
        showingPrompt = true
    }

    private var promptTitle: String {
        switch promptKind {
        case .snapshot: return "Take a Snapshot"
        case .clone: return "Clone \u{201C}\(vm.name)\u{201D}"
        case .rename: return "Rename \u{201C}\(vm.name)\u{201D}"
        case .renameSnapshot: return "Rename Snapshot"
        case nil: return ""
        }
    }

    private var promptButton: String {
        switch promptKind {
        case .snapshot: return "Take Snapshot"
        case .clone: return "Clone"
        default: return "Rename"
        }
    }

    private var promptMessage: String {
        switch promptKind {
        case .snapshot:
            return "Saves the disk, UEFI settings and TPM as they are now. On APFS this is instant and uses no space until Windows changes."
        case .clone:
            return "The copy is the same Windows installation with new hardware ids. It needs its own licence, and Windows may ask you to activate it again."
        default:
            return ""
        }
    }

    private func commitPrompt() {
        let text = promptText
        switch promptKind {
        case .snapshot: library.takeSnapshot(vm, named: text)
        case .clone: library.clone(vm, as: text)
        case .rename: library.rename(vm, to: text)
        case .renameSnapshot(let snapshot): library.renameSnapshot(vm, snapshot, to: text)
        case nil: break
        }
        promptKind = nil
    }

    private var snapshots: some View {
        VStack(alignment: .leading, spacing: 8) {
            HStack {
                Text("Snapshots").font(.headline)
                Spacer()
                Button {
                    ask(.snapshot, initial: "")
                } label: {
                    Label("Take Snapshot", systemImage: "camera")
                }
                .disabled(!vm.isStopped || vm.isSuspended || isBusy)
                .help(vm.isSuspended ? "Resume and shut down the VM to take a snapshot"
                      : vm.isStopped ? "Save Windows as it is now" : "Shut the VM down to take a snapshot")
            }
            if vm.snapshotList.isEmpty {
                Text("No snapshots yet. A snapshot saves Windows as it is now, so you can go back to it later, for example before an update.")
                    .font(.callout)
                    .foregroundStyle(.secondary)
            } else {
                ForEach(Array(vm.snapshotList.reversed())) { snapshot in
                    HStack {
                        VStack(alignment: .leading, spacing: 2) {
                            Text(snapshot.name)
                            Text(snapshot.date.formatted(date: .abbreviated, time: .shortened)
                                + (snapshot.installPending ? " · during Windows setup" : ""))
                                .font(.caption)
                                .foregroundStyle(.secondary)
                        }
                        Spacer()
                        Button("Restore…") { restoring = snapshot }
                            .disabled(!vm.isStopped || vm.isSuspended || isBusy)
                            .help(vm.isSuspended ? "Resume and shut down the VM to restore a snapshot"
                                  : vm.isStopped ? "Go back to this snapshot" : "Shut the VM down to restore a snapshot")
                        Menu {
                            Button("Rename…") { ask(.renameSnapshot(snapshot), initial: snapshot.name) }
                            Button("Delete…", role: .destructive) { deletingSnapshot = snapshot }
                        } label: {
                            Image(systemName: "ellipsis.circle")
                        }
                        .menuStyle(.button)
                        .buttonStyle(.borderless)
                        .fixedSize()
                        .disabled(isBusy)
                    }
                    .padding(.vertical, 2)
                }
            }
        }
    }

    private var header: some View {
        HStack(alignment: .firstTextBaseline) {
            VStack(alignment: .leading, spacing: 4) {
                Text(vm.name).font(.largeTitle.bold())
                HStack(spacing: 6) {
                    Circle().fill(stateColor(vm)).frame(width: 8, height: 8)
                    Text(vm.stateLabel).foregroundStyle(.secondary)
                }
                if let notice = vm.notice {
                    Label(notice, systemImage: "exclamationmark.triangle.fill")
                        .foregroundStyle(.orange)
                }
                if vm.isRunning {
                    AgentBanner(vm: vm)
                }
                if vm.canUpdateGuestTools {
                    HStack {
                        Label("Newer guest tools came with this version of Perpendiculars.",
                              systemImage: "arrow.down.circle")
                            .foregroundStyle(.secondary)
                            .font(.callout)
                        Button("Update") { library.updateGuestTools(vm) }
                            .controlSize(.small)
                            .disabled(library.busy.contains(vm.name))
                            .help("Install them in Windows. Clipboard and shared folders pause for a few seconds while they restart.")
                    }
                }
                if vm.powerSaving == true, vm.isRunning {
                    Label("Saving battery: Windows runs on the efficiency cores while the Mac is on battery.",
                          systemImage: "battery.75percent")
                        .foregroundStyle(.secondary)
                        .font(.callout)
                }
                if let returned = vm.memoryReturned, vm.isRunning {
                    Label("Windows gave \(ByteCountFormatter.string(fromByteCount: Int64(returned), countStyle: .memory)) of memory back to the Mac, which was running short. It gets it back when the Mac has memory again.",
                          systemImage: "memorychip")
                        .foregroundStyle(.secondary)
                        .font(.callout)
                }
            }
            Spacer()
            if library.busy.contains(vm.name) || vm.isChanging {
                ProgressView().controlSize(.small)
            }
        }
    }

    @ViewBuilder private var controls: some View {
        HStack {
            if vm.isStopped {
                Button {
                    library.start(vm)
                    if vm.opensWindow { openWindow(id: "screen", value: vm.name) }
                } label: {
                    Label(vm.isSuspended ? "Resume" : "Start", systemImage: "play.fill")
                }
                    .keyboardShortcut(.defaultAction)
                    .help(vm.isSuspended ? "Carry on where Windows left off" : "Start Windows")
                Spacer()
                if vm.isSuspended {
                    Button("Discard Saved State…") { confirmingDiscard = true }
                        .help("Start Windows afresh next time, as after a power cut. What was open in Windows is lost.")
                } else {
                    if !vm.discs.isEmpty && !vm.installPending {
                        Button("Remove Setup Discs") { library.finishSetup(vm) }
                            .help("Windows is installed: detach the installer and delete the setup disc.")
                    }
                    Button { showingSettings = true } label: { Label("Settings…", systemImage: "gearshape") }
                    Button("Clone…") { ask(.clone, initial: "\(vm.name) copy") }
                        .help("Make a copy of this VM")
                }
                Button("Rename…") { ask(.rename, initial: vm.name) }
                Button(role: .destructive) { confirmingDelete = true } label: {
                    Label("Delete…", systemImage: "trash")
                }
            } else if vm.isPaused {
                Button { library.resume(vm) } label: { Label("Resume", systemImage: "play.fill") }
                showScreen
                usbButton
                Spacer()
                Button("Force Stop") { library.forceStop(vm) }
            } else {
                showScreen
                Button { library.shutDown(vm) } label: { Label("Shut Down", systemImage: "power") }
                Button { library.restart(vm) } label: { Label("Restart", systemImage: "arrow.clockwise") }
                    .disabled(!vm.hasGuestTools)
                    .help(vm.hasGuestTools ? "Restart Windows" : "Needs the guest tools in Windows")
                Button { library.pause(vm) } label: { Label("Pause", systemImage: "pause.fill") }
                if vm.suspendable {
                    Button { library.suspend(vm) } label: { Label("Suspend", systemImage: "moon.fill") }
                        .help("Save Windows to disk and stop; Resume carries on where it left off")
                }
                Button { showingApps = true } label: { Label("Apps…", systemImage: "square.grid.2x2") }
                    .disabled(!vm.hasWindowsApps)
                    .help(vm.hasWindowsApps
                        ? "Start a Windows app, or open a Mac file in Windows"
                        : "Needs the guest tools and someone signed in to Windows")
                usbButton
                Spacer()
                Button("Force Stop") { library.forceStop(vm) }
                    .help("Turn the VM off at once, like pulling the plug. Unsaved work in Windows is lost.")
            }
        }
        .disabled(isBusy)
        .controlSize(.large)
    }

    private var usbButton: some View {
        Button { showingUsb = true } label: { Label("USB…", systemImage: "cable.connector") }
            .help("Give Windows one of the Mac's USB devices")
    }

    private var showScreen: some View {
        Button { openWindow(id: "screen", value: vm.name) } label: {
            Label("Show Screen", systemImage: "macwindow")
        }
        .help("Use Windows in its own window")
    }

    private var details: some View {
        Grid(alignment: .leading, horizontalSpacing: 18, verticalSpacing: 8) {
            if vm.installPending {
                if let install = vm.install, vm.isRunning {
                    GridRow {
                        Text("Setup").foregroundStyle(.secondary)
                        VStack(alignment: .leading, spacing: 4) {
                            ProgressView(value: Double(install.step), total: 4)
                                .frame(maxWidth: 260)
                            Text("Step \(install.step) of 4: \(install.description)")
                            Text("\(install.elapsedText). It needs no input.")
                                .font(.caption)
                                .foregroundStyle(.secondary)
                            if let advice = install.stuckAdvice {
                                Label(advice, systemImage: "exclamationmark.triangle.fill")
                                    .foregroundStyle(.orange)
                                    .font(.callout)
                                    .fixedSize(horizontal: false, vertical: true)
                                    .frame(maxWidth: 420, alignment: .leading)
                            }
                        }
                    }
                } else {
                    row("Setup", "Windows is being installed. It needs no input.")
                }
            }
            if let windows = vm.windowsDescription {
                row("Windows", windows)
            }
            row("Guest tools", guestToolsText)
            if let ips = vm.guest?.ipAddresses, !ips.isEmpty {
                row("IP address", ips.joined(separator: ", "))
            }
            if let folders = vm.sharedFolders, !folders.isEmpty {
                row("Shared folders", sharedFoldersText(folders))
            }
            row("Processors", "\(vm.cpus)")
            row("Memory", formatBytes(vm.memoryMib * 1024 * 1024))
            row("Disk", "\(formatBytes(vm.diskUsedBytes)) used of \(formatBytes(vm.diskBytes))")
            if let progress = vm.fastDiskProgress {
                row("Suspend", progress)
            }
            if let uptime = vm.uptimeSecs {
                row("Running for", Duration.seconds(Int64(uptime)).formatted(.units(allowed: [.hours, .minutes], width: .wide)))
            }
            GridRow {
                Text("Files").foregroundStyle(.secondary)
                HStack(spacing: 14) {
                    Button("Show in Finder") {
                        NSWorkspace.shared.activateFileViewerSelecting([URL(fileURLWithPath: vm.bundle)])
                    }
                    Button("Logs…") { showingLogs = true }
                }
                .buttonStyle(.link)
            }
        }
    }

    private func sharedFoldersText(_ folders: [SharedFolderSetting]) -> String {
        let mapped = vm.guest?.sharedFolders ?? []
        return folders.map { folder in
            var text = folder.name
            if let drive = mapped.first(where: { $0.share == folder.name })?.drive {
                text += " (\(drive))"
            }
            if folder.readOnly { text += ", read-only" }
            return text
        }
        .joined(separator: "; ")
    }

    private var guestToolsText: String {
        guard let guest = vm.guest else {
            return vm.isStopped ? "—" : "Not running"
        }
        if !guest.connected { return "Not running" }
        return guest.sharesClipboard ? "Running, sharing the clipboard" : "Running"
    }

    private func row(_ label: String, _ value: String) -> some View {
        GridRow {
            Text(label).foregroundStyle(.secondary)
            Text(value).textSelection(.enabled)
        }
    }
}

/// A live picture of the VM's screen; click it to open the VM's window.
/// Engines without a shared screen get a screenshot every few seconds.
struct ScreenPreview: View {
    @EnvironmentObject private var library: Library
    @Environment(\.openWindow) private var openWindow
    let vm: VMSummary

    var body: some View {
        ZStack {
            RoundedRectangle(cornerRadius: 10)
                .fill(.black.opacity(0.85))
            if let screen = vm.screen, !vm.isStopped {
                ScreenView(framebuffer: screen.framebuffer, engineSocket: nil, interactive: false)
                    .opacity(vm.isPaused ? 0.5 : 1)
                    .overlay {
                        // Clicks land here, not on the (non-interactive) screen.
                        Color.clear
                            .contentShape(Rectangle())
                            .onTapGesture { openWindow(id: "screen", value: vm.name) }
                            .help("Click to show Windows in its own window")
                    }
            } else if let image = library.screens[vm.name], !vm.isStopped {
                Image(nsImage: image)
                    .resizable()
                    .interpolation(.high)
                    .aspectRatio(contentMode: .fit)
                    .opacity(vm.isPaused ? 0.5 : 1)
            } else {
                Image(systemName: vm.isStopped ? "power" : "hourglass")
                    .font(.system(size: 40))
                    .foregroundStyle(.white.opacity(0.4))
            }
        }
        .frame(maxWidth: 640)
        .aspectRatio(16.0 / 10.0, contentMode: .fit)
        .clipShape(RoundedRectangle(cornerRadius: 10))
        .task(id: "\(vm.name)/\(vm.state)") {
            while !Task.isCancelled && vm.isRunning && vm.screen == nil {
                await library.refreshScreen(vm)
                try? await Task.sleep(for: .seconds(3))
            }
        }
    }
}

/// Shows that an AI agent is using the VM, with Stop: the person always
/// sees and can end it (ADR 0006).
struct AgentBanner: View {
    @EnvironmentObject private var library: Library
    let vm: VMSummary

    var body: some View {
        if let agent = vm.agent {
            HStack {
                Label("An AI agent (\(agent.client)) is using Windows", systemImage: "sparkles")
                    .foregroundStyle(.purple)
                Button("Stop", role: .destructive) { library.stopAgent(vm) }
                    .controlSize(.small)
                    .help("End the agent\u{2019}s session. Agents can\u{2019}t use this VM again until you allow them.")
            }
        } else if vm.agentsStopped == true {
            HStack {
                Label("You stopped AI agents for this VM.", systemImage: "hand.raised")
                    .foregroundStyle(.secondary)
                    .font(.callout)
                Button("Allow Again") { library.allowAgentsAgain(vm) }
                    .controlSize(.small)
            }
        }
    }
}
