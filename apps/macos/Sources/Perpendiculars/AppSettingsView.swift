// Copyright 2026 The Perpendiculars Authors
// SPDX-License-Identifier: Apache-2.0

import SwiftUI

/// Keys of the app's own preferences (UserDefaults).
enum AppSettings {
    static let macShortcuts = "macShortcuts"
    static let retina = "retinaResolution"
    /// A `QuitChoice`.
    static let onQuit = "onQuit"
    /// Send newer guest tools to Windows by themselves (default on).
    static let autoUpdateGuestTools = "autoUpdateGuestTools"

    static var autoUpdatesGuestTools: Bool {
        UserDefaults.standard.object(forKey: autoUpdateGuestTools) as? Bool ?? true
    }
}

/// Perpendiculars › Settings… (Command-comma): preferences for every VM.
struct AppSettingsView: View {
    @AppStorage(AppSettings.macShortcuts) private var macShortcuts = true
    @AppStorage(AppSettings.retina) private var retina = true
    @AppStorage(AppSettings.onQuit) private var onQuit = QuitChoice.ask.rawValue
    @AppStorage(AppSettings.autoUpdateGuestTools) private var autoUpdateGuestTools = true

    var body: some View {
        Form {
            Section("General") {
                Picker("When you quit with Windows running", selection: $onQuit) {
                    ForEach(QuitChoice.allCases) { Text($0.label).tag($0.rawValue) }
                }
                Text("Suspended VMs carry on where they left off when you start them; those that cannot be suspended shut down. Kept running, Windows goes on without the app, which shows it again when it opens.")
                    .font(.callout)
                    .foregroundStyle(.secondary)
                    .fixedSize(horizontal: false, vertical: true)
                Toggle("Update the guest tools in Windows by themselves", isOn: $autoUpdateGuestTools)
                Text(autoUpdateGuestTools
                    ? "When this version of Perpendiculars has newer guest tools than a running VM, Windows gets them: clipboard and shared folders pause for a few seconds while they restart."
                    : "A VM with older guest tools shows an Update button.")
                    .font(.callout)
                    .foregroundStyle(.secondary)
                    .fixedSize(horizontal: false, vertical: true)
            }
            Section("Display") {
                Toggle("Full Retina resolution", isOn: $retina)
                Text(retina
                    ? "On a Retina screen Windows gets every pixel and scales to 200%: text is the size it is on the Mac, and sharp. For VMs whose screen follows the window (Resize Windows with the window, in a VM's settings)."
                    : "Windows gets one pixel per point at 100%: more room, softer text on a Retina screen.")
                    .font(.callout)
                    .foregroundStyle(.secondary)
                    .fixedSize(horizontal: false, vertical: true)
            }
            Section("Keyboard") {
                Toggle("Mac shortcuts in Windows", isOn: $macShortcuts)
                Text(macShortcuts
                    ? "Command-C, V, X, Z, A, S, F, T, W and the like do what they do on a Mac: Windows gets Control-C and so on. Command on its own opens the Start menu; with any other key it is the Windows key."
                    : "Command is the Windows key. Use Control for Windows shortcuts, as on a PC.")
                    .font(.callout)
                    .foregroundStyle(.secondary)
                    .fixedSize(horizontal: false, vertical: true)
                Text("Option is Alt. Keys go by their place on the keyboard, so Windows' own keyboard layout decides what they type: new VMs get the layout your Mac uses now (change it in Windows Settings, Time & language, Typing).")
                    .font(.callout)
                    .foregroundStyle(.secondary)
                    .fixedSize(horizontal: false, vertical: true)
            }
        }
        .formStyle(.grouped)
        .frame(width: 480)
    }
}
