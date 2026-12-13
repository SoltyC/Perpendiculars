// Copyright 2026 The Perpendiculars Authors
// SPDX-License-Identifier: Apache-2.0

import PerpKit
import SwiftUI

struct ContentView: View {
    @EnvironmentObject private var library: Library
    @State private var selection: String?
    @Environment(\.openWindow) private var openWindow
    /// VMs already running when the app opened get their windows once.
    @State private var openedRunningVMs = false

    var body: some View {
        NavigationSplitView {
            List(library.vms, selection: $selection) { vm in
                VMRow(vm: vm)
            }
            .navigationSplitViewColumnWidth(min: 210, ideal: 240)
            .safeAreaInset(edge: .bottom) {
                if let setup = library.setup, !setup.isReady {
                    SetupBanner(report: setup)
                }
            }
            .overlay {
                if library.vms.isEmpty {
                    ContentUnavailableView {
                        Label("No Windows VMs", systemImage: "macwindow")
                    } description: {
                        Text("Install Windows 11 in one step: Perpendiculars gets it from Microsoft and sets it up.")
                    } actions: {
                        Button("Install Windows") { library.showingInstallWindows = true }
                            .buttonStyle(.borderedProminent)
                            .controlSize(.large)
                        Button("Use an ISO…") { library.showingNewVM = true }
                            .buttonStyle(.link)
                    }
                }
            }
            .toolbar {
                ToolbarItem {
                    Menu {
                        Button("Install Windows…") { library.showingInstallWindows = true }
                        Button("New VM from an ISO…") { library.showingNewVM = true }
                    } label: {
                        Label("New VM", systemImage: "plus")
                    } primaryAction: {
                        library.showingInstallWindows = true
                    }
                }
            }
        } detail: {
            if let vm = library.vms.first(where: { $0.name == selection }) {
                VMDetail(vm: vm)
            } else {
                Text(library.vms.isEmpty ? "" : "Select a VM")
                    .foregroundStyle(.secondary)
            }
        }
        .sheet(isPresented: $library.showingNewVM) {
            NewVMSheet()
                .environmentObject(library)
        }
        .sheet(isPresented: $library.showingInstallWindows) {
            InstallWindowsSheet()
                .environmentObject(library)
        }
        .sheet(isPresented: $library.showingSetup) {
            SetupSheet()
                .environmentObject(library)
        }
        .alert("Something went wrong", isPresented: errorShown) {
            Button("OK") { library.lastError = nil }
        } message: {
            Text(library.lastError ?? "")
        }
        .onChange(of: library.vms) { _, vms in
            if selection == nil || !vms.contains(where: { $0.name == selection }) {
                selection = vms.first?.name
            }
            if !openedRunningVMs && !vms.isEmpty {
                openedRunningVMs = true
                for vm in vms where (vm.isRunning || vm.isPaused) && vm.opensWindow {
                    openWindow(id: "screen", value: vm.name)
                }
            }
        }
    }

    private var errorShown: Binding<Bool> {
        Binding(
            get: { library.lastError != nil },
            set: { if !$0 { library.lastError = nil } }
        )
    }
}

struct VMRow: View {
    let vm: VMSummary

    var body: some View {
        HStack(spacing: 10) {
            Image(systemName: "macwindow")
                .font(.title2)
                .foregroundStyle(.secondary)
            VStack(alignment: .leading, spacing: 2) {
                Text(vm.name)
                Text(vm.stateLabel)
                    .font(.caption)
                    .foregroundStyle(.secondary)
            }
            Spacer()
            Circle()
                .fill(stateColor(vm))
                .frame(width: 8, height: 8)
                .accessibilityLabel(vm.stateLabel)
        }
        .padding(.vertical, 4)
    }
}

func stateColor(_ vm: VMSummary) -> Color {
    if vm.isRunning { return .green }
    if vm.isPaused { return .yellow }
    if vm.isChanging { return .orange }
    return .secondary.opacity(0.4)
}
