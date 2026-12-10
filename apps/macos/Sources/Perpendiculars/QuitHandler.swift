// Copyright 2026 The Perpendiculars Authors
// SPDX-License-Identifier: Apache-2.0

import AppKit
import PerpKit
import SwiftUI

/// What happens to running VMs when Perpendiculars quits (Settings, General).
enum QuitChoice: String, CaseIterable, Identifiable {
    /// Ask each time.
    case ask
    /// Save each VM to disk (VMs that cannot be suspended shut down).
    case suspend
    /// Shut Windows down.
    case shutDown
    /// Leave the VMs running without the app; it shows them again when it
    /// opens.
    case keepRunning

    var id: String { rawValue }

    var label: String {
        switch self {
        case .ask: return "Ask"
        case .suspend: return "Suspend them"
        case .shutDown: return "Shut Windows down"
        case .keepRunning: return "Keep them running"
        }
    }

    static var saved: QuitChoice {
        QuitChoice(rawValue: UserDefaults.standard.string(forKey: AppSettings.onQuit) ?? "") ?? .ask
    }
}

/// Puts running VMs away before the app quits, as Settings says or the
/// user answers.
@MainActor
final class AppDelegate: NSObject, NSApplicationDelegate {
    private var progress: NSPanel?

    func applicationShouldTerminate(_ sender: NSApplication) -> NSApplication.TerminateReply {
        let library = Library.shared
        let running = library.vms.filter { $0.isRunning || $0.isPaused }
        guard !running.isEmpty else { return .terminateNow }

        var choice = QuitChoice.saved
        if choice == .ask {
            guard let answer = ask(about: running) else { return .terminateCancel }
            choice = answer
        }
        if choice == .keepRunning { return .terminateNow }

        let suspend = choice == .suspend
        showProgress(suspend ? "Suspending Windows\u{2026}" : "Shutting Windows down\u{2026}")
        Task { @MainActor in
            let failures = await library.putAway(running, suspend: suspend)
            self.progress?.close()
            self.progress = nil
            sender.reply(toApplicationShouldTerminate: failures.isEmpty || self.quitAnyway(failures))
        }
        return .terminateLater
    }

    /// The user's answer, or nil to stay open.
    private func ask(about running: [VMSummary]) -> QuitChoice? {
        let alert = NSAlert()
        alert.messageText = running.count == 1
            ? "\u{201C}\(running[0].name)\u{201D} is running."
            : "\(running.count) virtual machines are running."
        let canSuspend = running.contains { $0.suspendable }
        alert.informativeText = (canSuspend
            ? "Suspend saves Windows to disk and it carries on where it left off next time"
                + (running.allSatisfy { $0.suspendable } ? "." : " (those that cannot be suspended shut down).")
                + " "
            : "")
            + "Keep Running leaves Windows running without the app; open Perpendiculars to see it again."
        var choices: [QuitChoice] = []
        if canSuspend {
            alert.addButton(withTitle: "Suspend")
            choices.append(.suspend)
        }
        alert.addButton(withTitle: "Shut Down")
        choices.append(.shutDown)
        alert.addButton(withTitle: "Keep Running")
        choices.append(.keepRunning)
        alert.addButton(withTitle: "Cancel")
        alert.showsSuppressionButton = true
        alert.suppressionButton?.title = "Do this every time (change it in Settings)"

        NSApp.activate(ignoringOtherApps: true)
        let index = alert.runModal().rawValue - NSApplication.ModalResponse.alertFirstButtonReturn.rawValue
        guard index >= 0, index < choices.count else { return nil }
        let choice = choices[index]
        if alert.suppressionButton?.state == .on {
            UserDefaults.standard.set(choice.rawValue, forKey: AppSettings.onQuit)
        }
        return choice
    }

    /// When some VM could not be put away: quit anyway (it keeps running)?
    private func quitAnyway(_ failures: [String]) -> Bool {
        let alert = NSAlert()
        alert.alertStyle = .warning
        alert.messageText = "Not everything could be put away."
        alert.informativeText = failures.joined(separator: "\n")
            + "\n\nIf you quit, what is still running keeps running without the app."
        alert.addButton(withTitle: "Quit Anyway")
        alert.addButton(withTitle: "Don\u{2019}t Quit")
        NSApp.activate(ignoringOtherApps: true)
        return alert.runModal() == .alertFirstButtonReturn
    }

    private func showProgress(_ text: String) {
        let panel = NSPanel(
            contentRect: NSRect(x: 0, y: 0, width: 320, height: 90),
            styleMask: [.titled, .hudWindow, .utilityWindow],
            backing: .buffered,
            defer: false
        )
        panel.title = "Perpendiculars"
        panel.contentView = NSHostingView(rootView:
            HStack(spacing: 12) {
                ProgressView().controlSize(.small)
                Text(text)
            }
            .padding(20)
        )
        panel.center()
        panel.orderFrontRegardless()
        progress = panel
    }
}
