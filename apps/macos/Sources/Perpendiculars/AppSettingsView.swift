// Copyright 2026 The Perpendiculars Authors
// SPDX-License-Identifier: Apache-2.0

import SwiftUI

/// Keys of the app's own preferences (UserDefaults).
enum AppSettings {
    static let macShortcuts = "macShortcuts"
}

/// Perpendiculars › Settings… (Command-comma): preferences for every VM.
struct AppSettingsView: View {
    @AppStorage(AppSettings.macShortcuts) private var macShortcuts = true

    var body: some View {
        Form {
            Section("Keyboard") {
                Toggle("Mac shortcuts in Windows", isOn: $macShortcuts)
                Text(macShortcuts
                    ? "Command-C, V, X, Z, A, S, F, T, W and the like do what they do on a Mac: Windows gets Control-C and so on. Command on its own opens the Start menu; with any other key it is the Windows key."
                    : "Command is the Windows key. Use Control for Windows shortcuts, as on a PC.")
                    .font(.callout)
                    .foregroundStyle(.secondary)
                    .fixedSize(horizontal: false, vertical: true)
                Text("Option is Alt. Keys go by their place on the keyboard, so Windows' own keyboard layout decides what they type.")
                    .font(.callout)
                    .foregroundStyle(.secondary)
                    .fixedSize(horizontal: false, vertical: true)
            }
        }
        .formStyle(.grouped)
        .frame(width: 480)
    }
}
