// Copyright 2026 The Perpendiculars Authors
// SPDX-License-Identifier: Apache-2.0

import AppKit
import PerpKit
import SwiftUI

/// The menu-bar menu: each VM's state and the usual actions.
struct MenuBarContent: View {
    @EnvironmentObject private var library: Library
    @Environment(\.openWindow) private var openWindow

    var body: some View {
        if library.vms.isEmpty {
            Text("No Windows VMs")
        }
        ForEach(library.vms) { vm in
            Menu("\(vm.name): \(vm.stateLabel)\(vm.agent != nil ? " \u{2014} AI agent" : "")") {
                if vm.agent != nil {
                    Button("Stop the AI Agent") { library.stopAgent(vm) }
                    Divider()
                }
                if vm.isStopped {
                    Button(vm.isSuspended ? "Resume" : "Start") {
                        library.start(vm)
                        if vm.opensWindow { show(vm) }
                    }
                } else {
                    Button("Show Screen") { show(vm) }
                    Divider()
                }
                if vm.isPaused {
                    Button("Resume") { library.resume(vm) }
                } else if vm.isRunning {
                    Button("Shut Down") { library.shutDown(vm) }
                    Button("Restart") { library.restart(vm) }
                        .disabled(!vm.hasGuestTools)
                    Button("Pause") { library.pause(vm) }
                    if vm.suspendable {
                        Button("Suspend") { library.suspend(vm) }
                    }
                }
            }
        }
        Divider()
        Button("Open Perpendiculars") {
            openWindow(id: "main")
            NSApp.activate(ignoringOtherApps: true)
        }
        Button("Quit Perpendiculars") { NSApp.terminate(nil) }
            .keyboardShortcut("q")
    }

    private func show(_ vm: VMSummary) {
        openWindow(id: "screen", value: vm.name)
        NSApp.activate(ignoringOtherApps: true)
    }
}
