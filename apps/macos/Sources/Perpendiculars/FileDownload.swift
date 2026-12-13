// Copyright 2026 The Perpendiculars Authors
// SPDX-License-Identifier: Apache-2.0

import Foundation

/// One file downloading to a place on the Mac, with progress, that can
/// carry on where it stopped after a failure.
@MainActor
final class FileDownload: NSObject, ObservableObject {
    enum State: Equatable {
        case running
        case done(URL)
        case failed(String)
    }

    nonisolated let source: URL
    nonisolated let destination: URL
    @Published private(set) var state: State = .running
    @Published private(set) var received: Int64 = 0
    @Published private(set) var expected: Int64

    private var session: URLSession?
    private var resumeData: Data?
    /// Keeps the Mac from sleeping while it downloads.
    private var activity: NSObjectProtocol?

    /// Starts downloading `source` to `destination` (which must not exist).
    /// `estimate` stands in for the size until the server says.
    init(_ source: URL, to destination: URL, estimate: Int64) {
        self.source = source
        self.destination = destination
        self.expected = estimate
        super.init()
        begin()
    }

    var fraction: Double {
        expected > 0 ? min(1, Double(received) / Double(expected)) : 0
    }

    var isDone: Bool {
        if case .done = state { return true }
        return false
    }

    /// "1.2 GB of 5.8 GB".
    var progressText: String {
        let f = ByteCountFormatter()
        f.countStyle = .file
        return "\(f.string(fromByteCount: received)) of \(f.string(fromByteCount: expected))"
    }

    /// After a failure: carries on from where it stopped, if the server
    /// allows, else starts again.
    func retry() {
        guard case .failed = state else { return }
        state = .running
        begin()
    }

    func cancel() {
        session?.invalidateAndCancel()
        session = nil
        endActivity()
    }

    private func begin() {
        let session = URLSession(configuration: .default, delegate: self, delegateQueue: nil)
        self.session = session
        let task = resumeData.map { session.downloadTask(withResumeData: $0) }
            ?? session.downloadTask(with: source)
        resumeData = nil
        if activity == nil {
            activity = ProcessInfo.processInfo.beginActivity(
                options: [.userInitiated, .idleSystemSleepDisabled],
                reason: "Downloading \(destination.lastPathComponent)")
        }
        task.resume()
    }

    private func endActivity() {
        if let activity { ProcessInfo.processInfo.endActivity(activity) }
        activity = nil
    }

    fileprivate func finished(_ result: Result<URL, Error>, resumeData: Data?) {
        session?.finishTasksAndInvalidate()
        session = nil
        endActivity()
        switch result {
        case .success(let url):
            received = max(received, expected)
            state = .done(url)
        case .failure(let error):
            self.resumeData = resumeData
            state = .failed(error.localizedDescription)
        }
    }

    fileprivate func progressed(_ written: Int64, of total: Int64) {
        received = written
        if total > 0 { expected = total }
    }
}

extension FileDownload: URLSessionDownloadDelegate {
    nonisolated func urlSession(_ session: URLSession, downloadTask: URLSessionDownloadTask,
                                didWriteData bytesWritten: Int64, totalBytesWritten: Int64,
                                totalBytesExpectedToWrite: Int64) {
        Task { @MainActor in self.progressed(totalBytesWritten, of: totalBytesExpectedToWrite) }
    }

    nonisolated func urlSession(_ session: URLSession, downloadTask: URLSessionDownloadTask,
                                didFinishDownloadingTo location: URL) {
        // The file at `location` is gone once this returns: move it now.
        let result: Result<URL, Error>
        let status = (downloadTask.response as? HTTPURLResponse)?.statusCode ?? 200
        if !(200..<300).contains(status) {
            result = .failure(DownloadError(message: status == 403 || status == 410
                ? "The download link has expired (HTTP \(status)). Start the download again."
                : "The server answered HTTP \(status)."))
        } else {
            do {
                try FileManager.default.createDirectory(
                    at: destination.deletingLastPathComponent(), withIntermediateDirectories: true)
                try FileManager.default.moveItem(at: location, to: destination)
                result = .success(destination)
            } catch {
                result = .failure(error)
            }
        }
        Task { @MainActor in self.finished(result, resumeData: nil) }
    }

    nonisolated func urlSession(_ session: URLSession, task: URLSessionTask, didCompleteWithError error: Error?) {
        guard let error else { return }
        let resume = (error as NSError).userInfo[NSURLSessionDownloadTaskResumeData] as? Data
        Task { @MainActor in self.finished(.failure(error), resumeData: resume) }
    }
}

struct DownloadError: LocalizedError {
    let message: String
    var errorDescription: String? { message }
}
