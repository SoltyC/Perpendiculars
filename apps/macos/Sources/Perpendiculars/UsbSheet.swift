// Copyright 2026 The Perpendiculars Authors
// SPDX-License-Identifier: Apache-2.0

import PerpKit
import SwiftUI

/// The Mac's USB devices, each with a switch that gives it to Windows
/// until the VM stops.
struct UsbSheet: View {
    @EnvironmentObject private var library: Library
    @Environment(\.dismiss) private var dismiss
    let vm: VMSummary
    @State private var usb: UsbDevices?
    @State private var error: String?
    @State private var working: String?

    var body: some View {
        VStack(alignment: .leading, spacing: 12) {
            Text("USB Devices").font(.headline)
            Text("A device you give to Windows leaves the Mac until you switch it back or the VM stops. macOS keeps devices it has a driver for, such as disks, keyboards and mice.")
                .font(.callout)
                .foregroundStyle(.secondary)
                .fixedSize(horizontal: false, vertical: true)
            List {
                if let usb {
                    if usb.devices.isEmpty && usb.waiting.isEmpty {
                        Text("No USB devices are plugged into this Mac.").foregroundStyle(.secondary)
                    }
                    ForEach(usb.devices) { device in
                        Toggle(isOn: binding(for: device, in: usb)) {
                            VStack(alignment: .leading) {
                                Text(device.title)
                                Text("\(device.ids) · \(device.speed) Mb/s").font(.caption).foregroundStyle(.secondary)
                            }
                        }
                        .disabled(working != nil)
                    }
                    ForEach(usb.waiting) { a in
                        Toggle(isOn: Binding(get: { true }, set: { _ in change(["usb", "detach", vm.name, a.id], a.id) })) {
                            VStack(alignment: .leading) {
                                Text(a.title)
                                Text("Unplugged; Windows gets it back when you plug it in").font(.caption).foregroundStyle(.secondary)
                            }
                        }
                        .disabled(working != nil)
                    }
                } else {
                    ProgressView()
                }
            }
            .frame(minHeight: 180)
            if let error {
                Text(error).font(.callout).foregroundStyle(.red).textSelection(.enabled)
            }
            HStack {
                Button {
                    Task { await load() }
                } label: { Label("Refresh", systemImage: "arrow.clockwise") }
                Spacer()
                Button("Done") { dismiss() }.keyboardShortcut(.defaultAction)
            }
        }
        .padding()
        .frame(minWidth: 480, minHeight: 360)
        .task {
            // Notice devices being plugged in and out while the sheet is open.
            while !Task.isCancelled {
                await load()
                try? await Task.sleep(for: .seconds(2))
            }
        }
    }

    private func binding(for device: UsbDevice, in usb: UsbDevices) -> Binding<Bool> {
        Binding(
            get: { device.attached != nil },
            set: { on in
                if on {
                    change(usb.attachArguments(vm: vm.name, device: device), device.id)
                } else if let id = device.attached {
                    change(["usb", "detach", vm.name, id], device.id)
                }
            }
        )
    }

    private func change(_ arguments: [String], _ key: String) {
        guard let perpctl = library.perpctl else { return }
        working = key
        Task {
            defer { working = nil }
            do {
                _ = try await perpctl.run(arguments)
                error = nil
            } catch {
                self.error = error.localizedDescription
            }
            await load()
        }
    }

    private func load() async {
        guard let perpctl = library.perpctl, vm.isRunning || vm.isPaused else { return }
        do {
            usb = try await perpctl.usb(vm.name)
        } catch {
            self.error = error.localizedDescription
        }
    }
}
