// Copyright 2026 The Perpendiculars Authors
// SPDX-License-Identifier: Apache-2.0

import SwiftUI

@main
struct PerpendicularsApp: App {
    @NSApplicationDelegateAdaptor(AppDelegate.self) private var appDelegate
    @StateObject private var library = Library.shared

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
                Button("Install Windows…") { library.showingInstallWindows = true }
                    .keyboardShortcut("n", modifiers: [.command, .shift])
                Button("New Windows VM…") { library.showingNewVM = true }
                    .keyboardShortcut("n")
            }
        }

        // One window per running VM, showing its screen.
        WindowGroup("Screen", id: "screen", for: String.self) { $name in
            if let name {
                ScreenWindow(name: name)
                    .environmentObject(library)
            }
        }
        .defaultSize(width: 1280, height: 800)

        Settings {
            AppSettingsView()
        }

        MenuBarExtra("Perpendiculars", systemImage: "rectangle.split.2x1") {
            MenuBarContent()
                .environmentObject(library)
        }
    }
}
