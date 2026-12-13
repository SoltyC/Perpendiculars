// Copyright 2026 The Perpendiculars Authors
// SPDX-License-Identifier: Apache-2.0

import PerpKit
import SwiftUI

/// "Install Windows": one button from nothing to Windows 11 starting in its
/// window. It uses the Windows and driver ISOs already on the Mac, or gets
/// them: the drivers from the Fedora virtio-win project, Windows from
/// Microsoft's own download page, where the person chooses the language
/// and presses Download.
struct InstallWindowsSheet: View {
    @EnvironmentObject private var library: Library
    @Environment(\.dismiss) private var dismiss
    @Environment(\.openWindow) private var openWindow

    enum Step: Equatable {
        case looking
        case ready
        /// Microsoft's page, waiting for its Download button.
        case microsoft
        case downloading
        case creating
    }

    @State private var step: Step = .looking
    @State private var found: FoundISOs?
    @State private var windows: URL?
    @State private var drivers: URL?
    @State private var windowsDownload: FileDownload?
    @State private var driversDownload: FileDownload?
    /// The person chose to go on without the drivers after their download
    /// failed.
    @State private var withoutDrivers = false
    /// A download stopped with an error (the downloads themselves are not
    /// watched by this view).
    @State private var windowsFailed = false
    @State private var driversFailed = false
    @State private var request = CreateRequest()
    @State private var failure: String?
    /// Too little free space, and how much is needed: shown before going on.
    @State private var lowSpace: String?

    var body: some View {
        VStack(spacing: 0) {
            switch step {
            case .looking:
                ProgressView("Looking for Windows on this Mac…")
                    .frame(maxWidth: .infinity, maxHeight: .infinity)
            case .ready:
                ready
            case .microsoft:
                microsoft
            case .downloading, .creating:
                progress
            }
            if let failure {
                Text(failure)
                    .foregroundStyle(.red)
                    .textSelection(.enabled)
                    .frame(maxWidth: .infinity, alignment: .leading)
                    .padding(.horizontal)
                    .padding(.top, 8)
            }
            buttons
        }
        .frame(width: step == .microsoft ? 980 : 560, height: step == .microsoft ? 720 : 520)
        .interactiveDismissDisabled(step == .creating)
        .task { await look() }
        .alert("Not much space left", isPresented: lowSpaceShown) {
            Button("Install Anyway") { begin() }
            Button("Cancel", role: .cancel) {}
        } message: {
            Text(lowSpace ?? "")
        }
    }

    // MARK: The steps

    private var ready: some View {
        Form {
            Section {
                sourceRow("Windows 11 for Arm",
                          found: windows,
                          otherwise: "Downloads from Microsoft's page, about 6 GB: you choose the language and press Download.")
                sourceRow("Drivers",
                          found: drivers,
                          otherwise: "Downloads from the Fedora virtio-win project, about 800 MB.")
                if let x64 = found?.onlyX64Windows {
                    Label("\(x64.url.lastPathComponent) is Windows for Intel and AMD PCs. This Mac needs Windows for Arm.",
                          systemImage: "info.circle")
                        .font(.caption)
                        .foregroundStyle(.secondary)
                }
            } header: {
                Text("What it uses")
            }
            Section {
                TextField("Account name", text: $request.user, prompt: Text("Your Mac user name"))
                SecureField("Password", text: $request.password, prompt: Text("Optional"))
                Toggle("Share my Home folder with Windows", isOn: $request.shareHome)
                    .help("Your Mac home folder appears in Windows as the drive \u{201C}Mac Home\u{201D}.")
            } header: {
                Text("Your Windows account")
            } footer: {
                Text("Windows installs by itself and starts in its own window, about 15 minutes after the downloads. It uses Microsoft's generic key for Windows 11 Pro and stays unactivated until you enter your product key in Windows Settings.")
                    .font(.caption)
                    .foregroundStyle(.secondary)
            }
        }
        .formStyle(.grouped)
    }

    private var microsoft: some View {
        VStack(spacing: 0) {
            HStack(alignment: .top, spacing: 12) {
                Image(systemName: "arrow.down.circle")
                    .font(.title)
                    .foregroundStyle(.tint)
                VStack(alignment: .leading, spacing: 4) {
                    Text("Download Windows from Microsoft").font(.headline)
                    Text("Under \u{201C}Download Windows 11 Disk Image (ISO) for Arm64\u{201D}, choose the edition, then the language, and press Download. Perpendiculars takes the download from there and installs it.")
                        .foregroundStyle(.secondary)
                        .fixedSize(horizontal: false, vertical: true)
                }
                Spacer()
            }
            .padding()
            Divider()
            MicrosoftDownloadView { url in downloadWindows(url) }
            if let driversDownload {
                Divider()
                DownloadRow(title: "Drivers", download: driversDownload, changed: driversChanged)
                    .padding()
            }
        }
    }

    private var progress: some View {
        VStack(alignment: .leading, spacing: 20) {
            Text(step == .creating ? "Preparing Windows Setup…" : "Downloading")
                .font(.title2)
            if let windowsDownload {
                DownloadRow(title: "Windows 11 for Arm", download: windowsDownload, changed: windowsChanged)
                if windowsFailed {
                    Button("Get a New Link from Microsoft") {
                        windowsDownload.cancel()
                        self.windowsDownload = nil
                        windowsFailed = false
                        step = .microsoft
                    }
                    .help("Microsoft's download links last a day. If Retry does not work, press Download on its page again.")
                }
            } else if let windows {
                doneRow("Windows 11 for Arm", windows)
            }
            if let driversDownload, !withoutDrivers {
                DownloadRow(title: "Drivers", download: driversDownload, changed: driversChanged)
                if driversFailed {
                    Button("Install Without the Drivers") {
                        withoutDrivers = true
                        advance()
                    }
                    .help("Windows installs, but without its network driver it has no internet until you add the drivers.")
                }
            } else if let drivers {
                doneRow("Drivers", drivers)
            }
            if step == .creating {
                ProgressView().controlSize(.small)
            } else {
                Text("You can keep using your Mac. The Mac stays awake until the downloads finish.")
                    .font(.caption)
                    .foregroundStyle(.secondary)
            }
            Spacer()
        }
        .padding(24)
        .frame(maxWidth: .infinity, maxHeight: .infinity, alignment: .topLeading)
    }

    private var buttons: some View {
        HStack {
            if step == .ready {
                Button("Other Options…") { otherOptions() }
                    .help("Choose the ISOs, the edition, a product key and this Mac's share yourself.")
            }
            Spacer()
            Button("Cancel", role: .cancel) { cancel() }
                .keyboardShortcut(.cancelAction)
                .disabled(step == .creating)
            if step == .ready {
                Button("Install Windows") { checkSpaceAndBegin() }
                    .keyboardShortcut(.defaultAction)
            }
        }
        .padding()
    }

    private func sourceRow(_ title: String, found: URL?, otherwise: String) -> some View {
        LabeledContent {
            if let found {
                Label(found.lastPathComponent, systemImage: "checkmark.circle.fill")
                    .labelStyle(.titleAndIcon)
                    .foregroundStyle(.green)
                    .lineLimit(1)
                    .truncationMode(.middle)
                    .help(found.path)
            } else {
                Text("To download").foregroundStyle(.secondary)
            }
        } label: {
            Text(title)
            Text(found.map { "Found in \($0.deletingLastPathComponent().lastPathComponent)." } ?? otherwise)
                .font(.caption)
                .foregroundStyle(.secondary)
        }
    }

    private func doneRow(_ title: String, _ url: URL) -> some View {
        LabeledContent(title) {
            Label(url.lastPathComponent, systemImage: "checkmark.circle.fill")
                .foregroundStyle(.green)
                .lineLimit(1)
                .truncationMode(.middle)
        }
    }

    private var lowSpaceShown: Binding<Bool> {
        Binding(get: { lowSpace != nil }, set: { if !$0 { lowSpace = nil } })
    }

    // MARK: What it does

    private var home: URL { FileManager.default.homeDirectoryForCurrentUser }
    private var downloads: URL {
        FileManager.default.urls(for: .downloadsDirectory, in: .userDomainMask).first
            ?? home.appendingPathComponent("Downloads")
    }

    /// Finds the ISOs already on the Mac.
    private func look() async {
        guard step == .looking else { return }
        if let perpctl = library.perpctl, let isos = try? await perpctl.isos() {
            found = isos
            windows = isos.windows?.url
            drivers = isos.drivers?.url
        }
        step = .ready
    }

    private func checkSpaceAndBegin() {
        let needed = WindowsSources.spaceNeeded(downloadingWindows: windows == nil, downloadingDrivers: drivers == nil)
        let values = try? home.resourceValues(forKeys: [.volumeAvailableCapacityForImportantUsageKey])
        if let free = values?.volumeAvailableCapacityForImportantUsage, free < needed {
            let f = ByteCountFormatter()
            f.countStyle = .file
            lowSpace = "Installing Windows needs about \(f.string(fromByteCount: needed)) free, and this Mac has \(f.string(fromByteCount: free)). Windows may not finish installing."
            return
        }
        begin()
    }

    private func begin() {
        failure = nil
        if drivers == nil && driversDownload == nil {
            let folder = found.map { URL(fileURLWithPath: $0.downloadDir) } ?? downloads
            driversDownload = FileDownload(
                WindowsSources.drivers,
                to: WindowsSources.freeFile("virtio-win.iso", in: folder),
                estimate: WindowsSources.driversBytes)
        }
        step = windows == nil ? .microsoft : .downloading
        advance()
    }

    /// Microsoft's Download button was pressed: its ISO goes to Downloads.
    private func downloadWindows(_ url: URL) {
        guard step == .microsoft, windowsDownload == nil else { return }
        windowsDownload = FileDownload(
            url,
            to: WindowsSources.freeFile(WindowsSources.fileName(for: url), in: downloads),
            estimate: WindowsSources.windowsBytes)
        step = .downloading
    }

    private func windowsChanged(_ state: FileDownload.State) {
        if case .failed = state { windowsFailed = true } else { windowsFailed = false }
        advance()
    }

    private func driversChanged(_ state: FileDownload.State) {
        if case .failed = state { driversFailed = true } else { driversFailed = false }
        advance()
    }

    /// Goes on once Windows and the drivers are both here.
    private func advance() {
        guard step == .downloading else { return }
        if windows == nil, case .done(let url)? = windowsDownload?.state { windows = url }
        if drivers == nil, case .done(let url)? = driversDownload?.state { drivers = url }
        guard windows != nil, drivers != nil || withoutDrivers else { return }
        step = .creating
        Task { await install() }
    }

    private func install() async {
        guard let windows else { return }
        do {
            // A file from the web is not used until it shows it is what it
            // should be.
            if let perpctl = library.perpctl {
                let checked = try await perpctl.isos([windows] + (withoutDrivers ? [] : [drivers].compactMap { $0 }))
                guard checked.windows != nil else {
                    self.windows = nil
                    throw PerpctlError(message: "\(windows.lastPathComponent) is not a Windows 11 for Arm installer. Download it again from Microsoft's page, choosing \u{201C}Windows 11 (multi-edition ISO for Arm64)\u{201D}.")
                }
                if !withoutDrivers && checked.drivers == nil {
                    self.drivers = nil
                    withoutDrivers = false
                    throw PerpctlError(message: "\(drivers?.lastPathComponent ?? "The drivers ISO") does not hold the ARM64 drivers. Use Other Options… to choose another virtio-win ISO.")
                }
            }
            var request = request
            request.name = freeVMName(taken: library.vms.map(\.name))
            request.iso = windows
            request.drivers = withoutDrivers ? nil : drivers
            try await library.create(request)
            try await library.apply(["start", request.name])
            if library.vms.first(where: { $0.name == request.name })?.opensWindow ?? true {
                openWindow(id: "screen", value: request.name)
            }
            dismiss()
        } catch {
            failure = error.localizedDescription
            windowsDownload = nil
            driversDownload = nil
            windowsFailed = false
            driversFailed = false
            step = .ready
        }
    }

    private func cancel() {
        windowsDownload?.cancel()
        driversDownload?.cancel()
        dismiss()
    }

    private func otherOptions() {
        dismiss()
        Task {
            // One sheet at a time: the next opens once this one has gone.
            try? await Task.sleep(for: .milliseconds(400))
            library.showingNewVM = true
        }
    }
}

/// One download: its progress, or what went wrong with a Retry button.
private struct DownloadRow: View {
    let title: String
    @ObservedObject var download: FileDownload
    /// Called when its state changes.
    let changed: (FileDownload.State) -> Void

    var body: some View {
        VStack(alignment: .leading, spacing: 6) {
            LabeledContent(title) {
                switch download.state {
                case .running:
                    Text(download.progressText).monospacedDigit().foregroundStyle(.secondary)
                case .done:
                    Image(systemName: "checkmark.circle.fill").foregroundStyle(.green)
                case .failed:
                    Button("Retry") { download.retry() }
                }
            }
            switch download.state {
            case .running:
                ProgressView(value: download.fraction)
            case .done:
                EmptyView()
            case .failed(let message):
                Text(message).font(.caption).foregroundStyle(.red).textSelection(.enabled)
            }
        }
        .onChange(of: download.state) { _, state in changed(state) }
    }
}
