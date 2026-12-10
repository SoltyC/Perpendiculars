// Copyright 2026 The Perpendiculars Authors
// SPDX-License-Identifier: Apache-2.0

import AppKit
import PerpKit
import SwiftUI

/// Shown under the VM list while something VMs need is missing.
struct SetupBanner: View {
    @EnvironmentObject private var library: Library
    let report: SetupReport

    var body: some View {
        VStack(alignment: .leading, spacing: 6) {
            Label("Setup isn\u{2019}t finished", systemImage: "exclamationmark.triangle.fill")
                .font(.callout.weight(.semibold))
                .foregroundStyle(.orange)
            Text(report.missing.map(\.title).joined(separator: ", ") + " missing.")
                .font(.caption)
                .foregroundStyle(.secondary)
                .fixedSize(horizontal: false, vertical: true)
            Button("Check Setup…") { library.showingSetup = true }
                .controlSize(.small)
        }
        .frame(maxWidth: .infinity, alignment: .leading)
        .padding(10)
        .background(Color.orange.opacity(0.12), in: RoundedRectangle(cornerRadius: 8))
        .padding(8)
    }
}

/// Everything `perpctl doctor` checks, with the fixes.
struct SetupSheet: View {
    @EnvironmentObject private var library: Library
    @Environment(\.dismiss) private var dismiss
    @State private var checking = false

    var body: some View {
        VStack(alignment: .leading, spacing: 0) {
            VStack(alignment: .leading, spacing: 6) {
                Text("Check Setup")
                    .font(.title2.weight(.semibold))
                Text(headline)
                    .foregroundStyle(.secondary)
                if let brew = library.setup?.brewCommand {
                    CommandRow(command: brew)
                        .padding(.top, 4)
                    Text("Paste it into Terminal. Homebrew is at brew.sh if you don\u{2019}t have it yet.")
                        .font(.caption)
                        .foregroundStyle(.secondary)
                }
            }
            .padding()

            Divider()
            List(library.setup?.checks ?? []) { check in
                CheckRow(check: check)
            }
            .overlay {
                if library.setup == nil {
                    ProgressView()
                }
            }

            Divider()
            HStack {
                Button {
                    Task {
                        checking = true
                        await library.checkSetup()
                        checking = false
                    }
                } label: {
                    Label("Check Again", systemImage: "arrow.clockwise")
                }
                .disabled(checking)
                if checking { ProgressView().controlSize(.small) }
                Spacer()
                Button("Done") { dismiss() }
                    .keyboardShortcut(.defaultAction)
            }
            .padding()
        }
        .frame(minWidth: 620, minHeight: 460)
        .task {
            if library.setup == nil { await library.checkSetup() }
        }
    }

    private var headline: String {
        guard let setup = library.setup else { return "Checking this Mac\u{2026}" }
        if let summary = setup.summary { return summary }
        return setup.warnings.isEmpty
            ? "Everything Perpendiculars needs is here."
            : "Ready to run Windows. The notes below are optional."
    }
}

private struct CheckRow: View {
    let check: DoctorCheck

    var body: some View {
        HStack(alignment: .firstTextBaseline, spacing: 10) {
            Image(systemName: symbol)
                .foregroundStyle(color)
                .accessibilityLabel(check.status)
            VStack(alignment: .leading, spacing: 3) {
                Text(check.title)
                Text(check.detail)
                    .font(.caption)
                    .foregroundStyle(.secondary)
                    .textSelection(.enabled)
                    .fixedSize(horizontal: false, vertical: true)
                if let fix = check.fix, !check.isOK {
                    if let command = check.command {
                        CommandRow(command: command)
                    } else {
                        Text(fix)
                            .font(.caption)
                            .textSelection(.enabled)
                    }
                }
            }
        }
        .padding(.vertical, 3)
    }

    private var symbol: String {
        switch check.status {
        case "ok": return "checkmark.circle.fill"
        case "missing": return "xmark.octagon.fill"
        default: return "exclamationmark.triangle.fill"
        }
    }

    private var color: Color {
        switch check.status {
        case "ok": return .green
        case "missing": return .red
        default: return .orange
        }
    }
}

/// A Terminal command with a Copy button.
private struct CommandRow: View {
    let command: String

    var body: some View {
        HStack(spacing: 6) {
            Text(command)
                .font(.system(.caption, design: .monospaced))
                .textSelection(.enabled)
                .padding(.horizontal, 6)
                .padding(.vertical, 3)
                .background(Color(nsColor: .textBackgroundColor), in: RoundedRectangle(cornerRadius: 4))
            Button("Copy") {
                NSPasteboard.general.clearContents()
                NSPasteboard.general.setString(command, forType: .string)
            }
            .controlSize(.small)
        }
    }
}
