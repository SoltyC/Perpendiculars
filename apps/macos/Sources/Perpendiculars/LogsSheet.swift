// Copyright 2026 The Perpendiculars Authors
// SPDX-License-Identifier: Apache-2.0

import AppKit
import PerpKit
import SwiftUI

/// The end of a VM's logs (engine, QEMU, TPM, firmware console), for when
/// something goes wrong.
struct LogsSheet: View {
    @EnvironmentObject private var library: Library
    @Environment(\.dismiss) private var dismiss
    let vm: VMSummary
    @State private var text = ""
    @State private var loading = false
    @State private var savingDiagnostics = false
    @State private var diagnosticsError: String?

    var body: some View {
        VStack(spacing: 0) {
            ScrollViewReader { proxy in
                ScrollView {
                    Text(text.isEmpty ? (loading ? "Loading…" : "No logs yet.") : text)
                        .font(.system(.caption, design: .monospaced))
                        .textSelection(.enabled)
                        .frame(maxWidth: .infinity, alignment: .leading)
                        .padding(12)
                    Color.clear.frame(height: 1).id("end")
                }
                .background(Color(nsColor: .textBackgroundColor))
                .onChange(of: text) { _, _ in proxy.scrollTo("end", anchor: .bottom) }
            }
            Divider()
            HStack {
                Button {
                    Task { await load() }
                } label: {
                    Label("Refresh", systemImage: "arrow.clockwise")
                }
                .disabled(loading)
                Button("Copy All") {
                    NSPasteboard.general.clearContents()
                    NSPasteboard.general.setString(text, forType: .string)
                }
                .disabled(text.isEmpty)
                Button("Show in Finder") {
                    let logs = URL(fileURLWithPath: vm.bundle).appendingPathComponent("logs")
                    NSWorkspace.shared.activateFileViewerSelecting([logs])
                }
                Button {
                    Task { await saveDiagnostics() }
                } label: {
                    Label("Save Diagnostics", systemImage: "stethoscope")
                }
                .disabled(savingDiagnostics)
                .help("Saves one text file on your Desktop to send with a problem report: versions, setup checks, this VM's settings, its files' names and sizes, and the end of each log. Never the disk or passwords. Read it before sending it.")
                Spacer()
                Button("Done") { dismiss() }
                    .keyboardShortcut(.defaultAction)
            }
            .padding()
        }
        .frame(minWidth: 720, minHeight: 480)
        .task { await load() }
        .alert(
            "Could not save diagnostics",
            isPresented: Binding(get: { diagnosticsError != nil }, set: { if !$0 { diagnosticsError = nil } })
        ) {
            Button("OK") { diagnosticsError = nil }
        } message: {
            Text(diagnosticsError ?? "")
        }
    }

    private func saveDiagnostics() async {
        guard let perpctl = library.perpctl else { return }
        savingDiagnostics = true
        defer { savingDiagnostics = false }
        do {
            let url = try await perpctl.diagnose(vm.name)
            NSWorkspace.shared.activateFileViewerSelecting([url])
        } catch {
            diagnosticsError = error.localizedDescription
        }
    }

    private func load() async {
        guard let perpctl = library.perpctl else { return }
        loading = true
        defer { loading = false }
        do {
            text = try await perpctl.logs(vm.name, lines: 200)
        } catch {
            text = error.localizedDescription
        }
    }
}
