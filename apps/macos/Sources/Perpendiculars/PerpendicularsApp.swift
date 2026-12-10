// Copyright 2026 The Perpendiculars Authors
// SPDX-License-Identifier: Apache-2.0

import SwiftUI

@main
struct PerpendicularsApp: App {
    @StateObject private var library = Library()

    var body: some Scene {
        WindowGroup("Perpendiculars", id: "main") {
            ContentView()
                .environmentObject(library)
                .frame(minWidth: 760, minHeight: 480)
        }
        .commands {
            CommandGroup(after: .appInfo) {
                Button("Check Setup…") { library.showingSetup = true }
            }
            CommandGroup(replacing: .newItem) {
                Button("New Windows VM…") { library.showingNewVM = true }
                    .keyboardShortcut("n")
            }
        }

        MenuBarExtra("Perpendiculars", systemImage: "rectangle.split.2x1") {
            MenuBarContent()
                .environmentObject(library)
        }
    }
}
