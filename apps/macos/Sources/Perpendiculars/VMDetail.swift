// Copyright 2026 The Perpendiculars Authors
// SPDX-License-Identifier: Apache-2.0

import AppKit
import PerpKit
import SwiftUI

struct VMDetail: View {
    @EnvironmentObject private var library: Library
    let vm: VMSummary
    @State private var confirmingDelete = false

    var body: some View {
        ScrollView {
            VStack(alignment: .leading, spacing: 20) {
                header
                ScreenPreview(vm: vm)
                controls
                details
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
    }

    private var header: some View {
        HStack(alignment: .firstTextBaseline) {
            VStack(alignment: .leading, spacing: 4) {
                Text(vm.name).font(.largeTitle.bold())
                HStack(spacing: 6) {
                    Circle().fill(stateColor(vm)).frame(width: 8, height: 8)
                    Text(vm.stateLabel).foregroundStyle(.secondary)
                }
            }
            Spacer()
            if library.busy.contains(vm.name) || vm.isChanging {
                ProgressView().controlSize(.small)
            }
        }
    }

    @ViewBuilder private var controls: some View {
        let busy = library.busy.contains(vm.name) || vm.isChanging
        HStack {
            if vm.isStopped {
                Button { library.start(vm) } label: { Label("Start", systemImage: "play.fill") }
                    .keyboardShortcut(.defaultAction)
                Spacer()
                if !vm.discs.isEmpty && !vm.installPending {
                    Button("Remove Setup Discs") { library.finishSetup(vm) }
                        .help("Windows is installed: detach the installer and delete the setup disc.")
                }
                Button(role: .destructive) { confirmingDelete = true } label: {
                    Label("Delete…", systemImage: "trash")
                }
            } else if vm.isPaused {
                Button { library.resume(vm) } label: { Label("Resume", systemImage: "play.fill") }
                Spacer()
                Button("Force Stop") { library.forceStop(vm) }
            } else {
                Button { library.shutDown(vm) } label: { Label("Shut Down", systemImage: "power") }
                Button { library.restart(vm) } label: { Label("Restart", systemImage: "arrow.clockwise") }
                    .disabled(!vm.hasGuestTools)
                    .help(vm.hasGuestTools ? "Restart Windows" : "Needs the guest tools in Windows")
                Button { library.pause(vm) } label: { Label("Pause", systemImage: "pause.fill") }
                Spacer()
                Button("Force Stop") { library.forceStop(vm) }
                    .help("Turn the VM off at once, like pulling the plug. Unsaved work in Windows is lost.")
            }
        }
        .disabled(busy)
        .controlSize(.large)
    }

    private var details: some View {
        Grid(alignment: .leading, horizontalSpacing: 18, verticalSpacing: 8) {
            if vm.installPending {
                row("Setup", "Windows is being installed. It needs no input.")
            }
            if let windows = vm.windowsDescription {
                row("Windows", windows)
            }
            row("Guest tools", guestToolsText)
            if let ips = vm.guest?.ipAddresses, !ips.isEmpty {
                row("IP address", ips.joined(separator: ", "))
            }
            row("Processors", "\(vm.cpus)")
            row("Memory", formatBytes(vm.memoryMib * 1024 * 1024))
            row("Disk", "\(formatBytes(vm.diskUsedBytes)) used of \(formatBytes(vm.diskBytes))")
            if let uptime = vm.uptimeSecs {
                row("Running for", Duration.seconds(Int64(uptime)).formatted(.units(allowed: [.hours, .minutes], width: .wide)))
            }
            GridRow {
                Text("Files").foregroundStyle(.secondary)
                Button("Show in Finder") {
                    NSWorkspace.shared.activateFileViewerSelecting([URL(fileURLWithPath: vm.bundle)])
                }
                .buttonStyle(.link)
            }
        }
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

/// A live picture of the VM's screen, refreshed every few seconds.
struct ScreenPreview: View {
    @EnvironmentObject private var library: Library
    let vm: VMSummary

    var body: some View {
        ZStack {
            RoundedRectangle(cornerRadius: 10)
                .fill(.black.opacity(0.85))
            if let image = library.screens[vm.name], !vm.isStopped {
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
            while !Task.isCancelled && vm.isRunning {
                await library.refreshScreen(vm)
                try? await Task.sleep(for: .seconds(3))
            }
        }
    }
}
