// Copyright 2026 The Perpendiculars Authors
// SPDX-License-Identifier: Apache-2.0

import PerpKit
import SwiftUI
import UniformTypeIdentifiers

/// Processors, memory, disk, window and port forwards of a stopped VM.
struct SettingsSheet: View {
    @EnvironmentObject private var library: Library
    @Environment(\.dismiss) private var dismiss
    let vm: VMSummary
    private let original: VMSettings
    @State private var settings: VMSettings
    @State private var saving = false
    @State private var failure: String?
    @State private var pickingFolder = false

    init(vm: VMSummary) {
        self.vm = vm
        let current = VMSettings(vm)
        original = current
        _settings = State(initialValue: current)
    }

    private var maxCpus: Int { library.host?.maxCpus ?? max(vm.cpus, 8) }
    private var minMemoryGiB: Int { Int((library.host?.minMemoryMib ?? 4096) / 1024) }
    private var maxMemoryGiB: Int {
        max(Int((library.host?.maxMemoryMib ?? 16384) / 1024), original.memoryGiB)
    }
    private var changes: [String]? { settings.arguments(name: vm.name, from: original) }
    private var agentChanges: [String]? { settings.agentArguments(name: vm.name, from: original) }

    private func agentScope(_ scope: String) -> Binding<Bool> {
        Binding(
            get: { settings.agentScopes.contains(scope) },
            set: { on in
                if on { settings.agentScopes.insert(scope) } else { settings.agentScopes.remove(scope) }
            }
        )
    }

    private var displayFooter: String {
        if vm.installPending {
            return "Windows can follow the window\u{2019}s size once it is installed."
        }
        if settings.resizableDisplay {
            return "Windows changes its resolution to fit the window (with the virtio GPU driver from setup). Its startup and recovery screens are not shown. If the screen stays black after starting, turn this off."
        }
        return "Windows keeps one resolution; the window scales it."
    }

    private var fastDiskFooter: String {
        if vm.installPending {
            return "Available once Windows is installed."
        }
        if settings.fastDisk && !original.fastDisk {
            return "Windows moves to the virtio disk, which can be suspended: on its next start it installs the driver (a small extra disk appears in Windows for that start), then the disk switches when Windows shuts down."
        }
        if !settings.fastDisk && original.fastDisk {
            return "Boots from the NVMe disk again. Use this if Windows does not start from the virtio disk. The VM cannot be suspended on NVMe."
        }
        if let progress = vm.fastDiskProgress { return progress }
        return settings.fastDisk
            ? "The disk is virtio: the VM can be suspended."
            : "The disk is NVMe, which cannot be suspended."
    }

    var body: some View {
        VStack(spacing: 0) {
            Form {
                Section {
                    Stepper(value: $settings.cpus, in: 1...maxCpus) {
                        LabeledContent("Processors", value: "\(settings.cpus)")
                    }
                    Stepper(value: $settings.memoryGiB, in: minMemoryGiB...maxMemoryGiB) {
                        LabeledContent("Memory", value: "\(settings.memoryGiB) GB")
                    }
                    Stepper(value: $settings.diskGiB, in: original.diskGiB...max(4096, original.diskGiB), step: 16) {
                        LabeledContent("Disk", value: "\(settings.diskGiB) GB")
                    }
                } header: {
                    Text("This Mac's share")
                } footer: {
                    Text("Disks can grow but not shrink. Windows adds new space to C: by itself the next time it starts. The disk file only uses space for what Windows stores.")
                        .font(.caption)
                        .foregroundStyle(.secondary)
                }
                Section {
                    Toggle("Allow Suspend", isOn: $settings.fastDisk)
                        .disabled(vm.installPending)
                } header: {
                    Text("Disk")
                } footer: {
                    Text(fastDiskFooter)
                        .font(.caption)
                        .foregroundStyle(.secondary)
                }
                Section {
                    Picker("Power", selection: $settings.power) {
                        ForEach(PowerChoice.allCases) { Text($0.label).tag($0) }
                    }
                } header: {
                    Text("Battery and sleep")
                } footer: {
                    Text(settings.power.explanation)
                        .font(.caption)
                        .foregroundStyle(.secondary)
                }
                Section {
                    Picker("Show Windows", selection: $settings.display) {
                        ForEach(DisplayChoice.allCases) { Text($0.label).tag($0) }
                    }
                    Toggle("Resize Windows with the window", isOn: $settings.resizableDisplay)
                        .disabled(vm.installPending)
                } header: {
                    Text("Display")
                } footer: {
                    Text(displayFooter)
                        .font(.caption)
                        .foregroundStyle(.secondary)
                }
                Section {
                    ForEach($settings.forwards) { $forward in
                        HStack {
                            Picker("", selection: $forward.proto) {
                                Text("TCP").tag("tcp")
                                Text("UDP").tag("udp")
                            }
                            .labelsHidden()
                            .fixedSize()
                            TextField("Mac port", value: $forward.hostPort, format: .number.grouping(.never))
                                .frame(width: 80)
                            Image(systemName: "arrow.right").foregroundStyle(.secondary)
                            TextField("Windows port", value: $forward.guestPort, format: .number.grouping(.never))
                                .frame(width: 80)
                            if !forward.isValid {
                                Image(systemName: "exclamationmark.triangle")
                                    .foregroundStyle(.orange)
                                    .help("Ports are numbers from 1 to 65535")
                            }
                            Spacer()
                            Button {
                                settings.forwards.removeAll { $0.id == forward.id }
                            } label: {
                                Image(systemName: "minus.circle")
                            }
                            .buttonStyle(.borderless)
                        }
                    }
                    Button {
                        settings.forwards.append(PortForward(hostPort: 3389, guestPort: 3389))
                    } label: {
                        Label("Add Port", systemImage: "plus")
                    }
                } header: {
                    Text("Port forwarding")
                } footer: {
                    Text("Connections to a port on this Mac go to the same or another port in Windows, e.g. Remote Desktop (3389) or a web server.")
                        .font(.caption)
                        .foregroundStyle(.secondary)
                }
                Section {
                    Toggle("See the screen and the VM\u{2019}s status", isOn: agentScope("observe"))
                    Toggle("Use Windows: keyboard, pointer and apps", isOn: agentScope("operate"))
                    Toggle("Start, shut down and suspend the VM", isOn: agentScope("lifecycle"))
                } header: {
                    Text("AI agents")
                } footer: {
                    Text("What an AI agent connected with perp-mcp may do with this VM (none until you allow it). While one does, the VM\u{2019}s page and window say so, with a Stop button; moving the mouse or typing in Windows pauses it. perpctl agent \u{201C}\(vm.name)\u{201D} --log lists what agents did.")
                        .font(.caption)
                        .foregroundStyle(.secondary)
                }
                Section {
                    Toggle("Windows can reach services on this Mac", isOn: $settings.reachMac)
                } footer: {
                    Text("Programs on this Mac that only accept connections from the Mac itself, such as a development web server or a database, become reachable from Windows at 10.0.2.2. Leave this off unless Windows needs one of them. Shared folders and port forwarding work either way.")
                        .font(.caption)
                        .foregroundStyle(.secondary)
                }
                Section {
                    ForEach($settings.sharedFolders) { $folder in
                        HStack {
                            Image(systemName: "folder")
                                .foregroundStyle(.secondary)
                            VStack(alignment: .leading, spacing: 2) {
                                Text(folder.name)
                                Text(folder.path)
                                    .font(.caption)
                                    .foregroundStyle(.secondary)
                                    .lineLimit(1)
                                    .truncationMode(.middle)
                            }
                            Spacer()
                            Toggle("Read-only", isOn: $folder.readOnly)
                                .toggleStyle(.checkbox)
                            Button {
                                settings.sharedFolders.removeAll { $0.id == folder.id }
                            } label: {
                                Image(systemName: "minus.circle")
                            }
                            .buttonStyle(.borderless)
                        }
                    }
                    HStack {
                        Button {
                            pickingFolder = true
                        } label: {
                            Label("Add Folder…", systemImage: "plus")
                        }
                        if !settings.sharedFolders.contains(where: { $0.path == homePath }) {
                            Button("Share Home Folder") {
                                addFolder(URL(fileURLWithPath: homePath))
                            }
                        }
                    }
                } header: {
                    Text("Shared folders")
                } footer: {
                    VStack(alignment: .leading, spacing: 4) {
                        Text("Each folder is a drive in Windows, called \u{201C}Mac\u{201D} and the folder\u{2019}s name. Windows can change what is in them unless they are read-only.")
                        if library.host?.samba == false {
                            Text("Shared folders need Samba: install it with \u{201C}brew install samba\u{201D} in Terminal.")
                                .foregroundStyle(.orange)
                        }
                    }
                    .font(.caption)
                    .foregroundStyle(.secondary)
                }
                if let failure {
                    Text(failure)
                        .foregroundStyle(.red)
                        .textSelection(.enabled)
                }
            }
            .formStyle(.grouped)

            HStack {
                if vm.isSuspended {
                    Text("Resume the VM and shut it down to change its settings.")
                        .foregroundStyle(.secondary)
                } else if !vm.isStopped {
                    Text("Shut the VM down to change its settings.")
                        .foregroundStyle(.secondary)
                }
                Spacer()
                Button("Cancel") { dismiss() }
                    .keyboardShortcut(.cancelAction)
                Button("Save") { save() }
                    .keyboardShortcut(.defaultAction)
                    // What agents may do can change while the VM runs.
                    .disabled((changes == nil && agentChanges == nil) || saving
                              || (changes != nil && (!vm.isStopped || vm.isSuspended))
                              || settings.forwards.contains { !$0.isValid })
            }
            .padding()
        }
        .frame(width: 520, height: 640)
        .fileImporter(isPresented: $pickingFolder, allowedContentTypes: [.folder]) { result in
            if case .success(let url) = result { addFolder(url) }
        }
    }

    private var homePath: String { FileManager.default.homeDirectoryForCurrentUser.path }

    private func addFolder(_ url: URL) {
        let path = url.standardizedFileURL.path
        guard !settings.sharedFolders.contains(where: { $0.path == path }) else { return }
        let name = path == homePath ? "Home" : url.lastPathComponent
        settings.sharedFolders.append(SharedFolderSetting(name: name, path: path))
    }

    private func save() {
        guard changes != nil || agentChanges != nil else { return }
        saving = true
        failure = nil
        Task {
            defer { saving = false }
            do {
                if let changes { try await library.apply(changes) }
                if let agentChanges { try await library.apply(agentChanges) }
                dismiss()
            } catch {
                failure = error.localizedDescription
            }
        }
    }
}
