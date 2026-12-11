// Copyright 2026 The Perpendiculars Authors
// SPDX-License-Identifier: Apache-2.0

import AppKit
import PerpKit
import SwiftUI

/// The apps in Windows' Start menu, to start from the Mac, and Mac files
/// to open in Windows.
struct WindowsAppsSheet: View {
    @EnvironmentObject private var library: Library
    @Environment(\.dismiss) private var dismiss
    let vm: VMSummary
    @State private var apps: [WindowsApp]?
    @State private var search = ""
    @State private var selection: WindowsApp.ID?
    @State private var error: String?
    @State private var working = false
    @State private var status: String?

    private var shown: [WindowsApp] {
        let all = apps ?? []
        let wanted = search.trimmingCharacters(in: .whitespaces)
        guard !wanted.isEmpty else { return all }
        return all.filter { $0.name.localizedCaseInsensitiveContains(wanted) }
    }

    var body: some View {
        VStack(alignment: .leading, spacing: 12) {
            Text("Windows Apps").font(.headline)
            Text("Start an app in \u{201C}\(vm.name)\u{201D}, or open a Mac file in Windows. Files must be in a folder shared with Windows.")
                .font(.callout)
                .foregroundStyle(.secondary)
                .fixedSize(horizontal: false, vertical: true)
            TextField("Search", text: $search)
                .textFieldStyle(.roundedBorder)
            List(selection: $selection) {
                if apps == nil && error == nil {
                    ProgressView()
                }
                ForEach(shown) { app in
                    Text(app.name).tag(app.id)
                }
            }
            .contextMenu(forSelectionType: WindowsApp.ID.self) { _ in
                EmptyView()
            } primaryAction: { ids in
                if let id = ids.first { open(id) }
            }
            .frame(minHeight: 240)
            if let error {
                Text(error).font(.callout).foregroundStyle(.red).textSelection(.enabled)
            } else if let status {
                Text(status).font(.callout).foregroundStyle(.secondary)
            }
            HStack {
                Button {
                    Task { await load() }
                } label: { Label("Refresh", systemImage: "arrow.clockwise") }
                Button("Open Mac File…") { chooseFiles() }
                    .help("Open files from a shared folder with the app Windows uses for them")
                Spacer()
                Button("Done") { dismiss() }
                Button("Open") { if let selection { open(selection) } }
                    .keyboardShortcut(.defaultAction)
                    .disabled(selection == nil)
            }
            .disabled(working)
        }
        .padding()
        .frame(minWidth: 460, minHeight: 440)
        .task { await load() }
    }

    private func load() async {
        guard let perpctl = library.perpctl else { return }
        do {
            apps = try await perpctl.apps(vm.name)
            error = nil
        } catch {
            self.error = error.localizedDescription
        }
    }

    private func open(_ id: WindowsApp.ID) {
        guard let perpctl = library.perpctl else { return }
        let name = apps?.first(where: { $0.id == id })?.name ?? id
        run("Opening \(name)…", done: "Opened \(name) in Windows.") {
            try await perpctl.openApp(vm.name, id: id)
        }
    }

    private func chooseFiles() {
        guard let perpctl = library.perpctl else { return }
        let panel = NSOpenPanel()
        panel.canChooseFiles = true
        panel.canChooseDirectories = true
        panel.allowsMultipleSelection = true
        panel.prompt = "Open in Windows"
        if let first = vm.sharedFolders?.first {
            panel.directoryURL = URL(fileURLWithPath: first.path)
        }
        guard panel.runModal() == .OK, !panel.urls.isEmpty else { return }
        let files = panel.urls
        run("Opening in Windows…", done: "Opened in Windows.") {
            _ = try await perpctl.open(vm.name, files: files)
        }
    }

    private func run(_ doing: String, done: String, _ action: @escaping () async throws -> Void) {
        working = true
        status = doing
        error = nil
        Task {
            defer { working = false }
            do {
                try await action()
                status = done
            } catch {
                status = nil
                self.error = error.localizedDescription
            }
        }
    }
}
