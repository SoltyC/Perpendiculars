// Copyright 2026 The Perpendiculars Authors
// SPDX-License-Identifier: Apache-2.0

import PerpKit
import SwiftUI
import UniformTypeIdentifiers

struct NewVMSheet: View {
    @EnvironmentObject private var library: Library
    @Environment(\.dismiss) private var dismiss

    @State private var request = CreateRequest()
    @State private var picking: Pick = .iso
    @State private var showingPicker = false
    @State private var creating = false
    @State private var failure: String?

    enum Pick { case iso, drivers, tools }

    private static let isoTypes: [UTType] = [UTType(filenameExtension: "iso") ?? .diskImage, .diskImage]

    var body: some View {
        VStack(spacing: 0) {
            Form {
                Section {
                    TextField("Name", text: $request.name)
                    fileRow("Windows 11 ARM64 ISO", request.iso, .iso,
                            help: "From Microsoft: \u{201C}Download Windows 11 for Arm-based PCs\u{201D}.")
                    fileRow("Drivers (virtio-win ISO)", request.drivers, .drivers,
                            help: "Recommended: network and other drivers, from the Fedora virtio-win project.")
                    if library.bundledGuestTools == nil {
                        fileRow("Guest tools folder", request.guestTools, .tools,
                                help: "perp-service.exe and perp-agent.exe: shared clipboard, clean shutdown.")
                    }
                } header: {
                    Text("Windows")
                }
                Section {
                    Picker("Edition", selection: $request.edition) {
                        ForEach(CreateRequest.editions, id: \.self) { edition in
                            Text(editionName(edition)).tag(edition)
                        }
                    }
                    TextField("Product key", text: $request.productKey, prompt: Text("Optional: activate later in Windows"))
                    TextField("Account name", text: $request.user, prompt: Text("Your Mac user name"))
                    SecureField("Password", text: $request.password, prompt: Text("Optional"))
                } header: {
                    Text("Account and licence")
                } footer: {
                    Text("Without a key, Windows installs with Microsoft's generic key for the edition and stays unactivated until you enter yours in Windows Settings. Perpendiculars never stores a product key beyond this VM's setup.")
                        .font(.caption)
                        .foregroundStyle(.secondary)
                }
                Section("This Mac's share") {
                    Picker("Processors", selection: $request.cpus) {
                        Text("Automatic").tag(Int?.none)
                        ForEach([2, 4, 6, 8, 10], id: \.self) { Text("\($0)").tag(Int?.some($0)) }
                    }
                    Picker("Memory", selection: $request.memoryGiB) {
                        Text("Automatic").tag(Int?.none)
                        ForEach([4, 6, 8, 12, 16, 24], id: \.self) { Text("\($0) GB").tag(Int?.some($0)) }
                    }
                    Picker("Disk", selection: $request.diskGiB) {
                        Text("128 GB").tag(Int?.none)
                        ForEach([64, 256, 512], id: \.self) { Text("\($0) GB").tag(Int?.some($0)) }
                    }
                    Toggle("Share my Home folder with Windows", isOn: $request.shareHome)
                        .help("Your Mac home folder appears in Windows as the drive \u{201C}Mac Home\u{201D}. Needs Samba (brew install samba).")
                    Toggle("Allow Suspend", isOn: $request.fastDisk)
                        .disabled(request.drivers == nil)
                        .help(request.drivers == nil
                              ? "Needs the drivers ISO: Windows Setup loads the virtio disk driver from it."
                              : "Gives Windows a virtio disk instead of NVMe, so the VM can be saved to disk and resumed later.")
                }
                if let failure {
                    Text(failure)
                        .foregroundStyle(.red)
                        .textSelection(.enabled)
                }
            }
            .formStyle(.grouped)

            HStack {
                if creating {
                    ProgressView().controlSize(.small)
                    Text("Preparing the setup disc…").foregroundStyle(.secondary)
                }
                Spacer()
                Button("Cancel", role: .cancel) { dismiss() }
                    .keyboardShortcut(.cancelAction)
                Button("Create") { create() }
                    .keyboardShortcut(.defaultAction)
                    .disabled(!request.isComplete || creating)
            }
            .padding()
        }
        .frame(width: 560, height: 640)
        .fileImporter(
            isPresented: $showingPicker,
            allowedContentTypes: picking == .tools ? [.folder] : Self.isoTypes
        ) { result in
            guard case let .success(url) = result else { return }
            switch picking {
            case .iso: request.iso = url
            case .drivers: request.drivers = url
            case .tools: request.guestTools = url
            }
        }
    }

    private func fileRow(_ title: String, _ url: URL?, _ target: Pick, help: String) -> some View {
        LabeledContent {
            HStack {
                Text(url?.lastPathComponent ?? "None")
                    .foregroundStyle(url == nil ? .secondary : .primary)
                    .lineLimit(1)
                    .truncationMode(.middle)
                Button("Choose…") {
                    picking = target
                    showingPicker = true
                }
            }
        } label: {
            Text(title)
            Text(help).font(.caption).foregroundStyle(.secondary)
        }
    }

    private func editionName(_ id: String) -> String {
        switch id {
        case "pro-workstations": return "Pro for Workstations"
        default: return id.prefix(1).uppercased() + id.dropFirst()
        }
    }

    private func create() {
        creating = true
        failure = nil
        let request = request
        Task {
            do {
                try await library.create(request)
                dismiss()
            } catch {
                failure = error.localizedDescription
            }
            creating = false
        }
    }
}
