// Copyright 2026 The Perpendiculars Authors
// SPDX-License-Identifier: Apache-2.0

import PerpKit
import SwiftUI

/// Processors, memory, disk, window and port forwards of a stopped VM.
struct SettingsSheet: View {
    @EnvironmentObject private var library: Library
    @Environment(\.dismiss) private var dismiss
    let vm: VMSummary
    private let original: VMSettings
    @State private var settings: VMSettings
    @State private var saving = false
    @State private var failure: String?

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
                Section("Display") {
                    Toggle("Show the VM in a window", isOn: $settings.showWindow)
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
                if let failure {
                    Text(failure)
                        .foregroundStyle(.red)
                        .textSelection(.enabled)
                }
            }
            .formStyle(.grouped)

            HStack {
                if !vm.isStopped {
                    Text("Shut the VM down to change its settings.")
                        .foregroundStyle(.secondary)
                }
                Spacer()
                Button("Cancel") { dismiss() }
                    .keyboardShortcut(.cancelAction)
                Button("Save") { save() }
                    .keyboardShortcut(.defaultAction)
                    .disabled(changes == nil || saving || !vm.isStopped
                              || settings.forwards.contains { !$0.isValid })
            }
            .padding()
        }
        .frame(width: 480, height: 560)
    }

    private func save() {
        guard let changes else { return }
        saving = true
        failure = nil
        Task {
            defer { saving = false }
            do {
                try await library.apply(changes)
                dismiss()
            } catch {
                failure = error.localizedDescription
            }
        }
    }
}
