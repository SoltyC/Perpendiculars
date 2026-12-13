// Copyright 2026 The Perpendiculars Authors
// SPDX-License-Identifier: Apache-2.0

import AppKit
import PerpKit
import SwiftUI
import WebKit

/// Microsoft's own "Download Windows 11 for Arm-based PCs" page, which the
/// person uses as in a browser: they choose the language and press
/// Download, and the ISO link that button leads to is handed to
/// `onDownload` instead of opening. Windows comes from Microsoft, under
/// Microsoft's terms as its page shows them; Perpendiculars only carries
/// the file to the VM.
struct MicrosoftDownloadView: NSViewRepresentable {
    let onDownload: (URL) -> Void

    func makeCoordinator() -> Coordinator {
        Coordinator(onDownload: onDownload)
    }

    func makeNSView(context: Context) -> WKWebView {
        let configuration = WKWebViewConfiguration()
        // Cookies for this visit only: nothing is kept once the sheet closes.
        configuration.websiteDataStore = .nonPersistent()
        let view = WKWebView(frame: .zero, configuration: configuration)
        view.navigationDelegate = context.coordinator
        view.uiDelegate = context.coordinator
        view.load(URLRequest(url: WindowsSources.microsoftPage))
        return view
    }

    func updateNSView(_ view: WKWebView, context: Context) {
        context.coordinator.onDownload = onDownload
    }

    @MainActor
    final class Coordinator: NSObject, WKNavigationDelegate, WKUIDelegate {
        var onDownload: (URL) -> Void

        init(onDownload: @escaping (URL) -> Void) {
            self.onDownload = onDownload
        }

        func webView(_ webView: WKWebView,
                     decidePolicyFor navigationAction: WKNavigationAction) async -> WKNavigationActionPolicy {
            guard let url = navigationAction.request.url else { return .cancel }
            if WindowsSources.isWindowsDownload(url) {
                onDownload(url)
                return .cancel
            }
            // What Microsoft's page loads inside itself loads as it is.
            if let frame = navigationAction.targetFrame, !frame.isMainFrame { return .allow }
            if url.scheme == "about" { return .allow }
            if url.scheme?.lowercased() == "https", let host = url.host,
               WindowsSources.isMicrosoftHost(host) {
                return .allow
            }
            // Anywhere else is not where Windows comes from: a link the
            // person clicked opens in their browser.
            if navigationAction.navigationType == .linkActivated {
                NSWorkspace.shared.open(url)
            }
            return .cancel
        }

        func webView(_ webView: WKWebView,
                     decidePolicyFor navigationResponse: WKNavigationResponse) async -> WKNavigationResponsePolicy {
            if navigationResponse.canShowMIMEType { return .allow }
            // A file rather than a page: only Microsoft's Windows ISO is taken.
            if let url = navigationResponse.response.url, WindowsSources.isWindowsDownload(url) {
                onDownload(url)
            }
            return .cancel
        }

        /// Links that would open a new window (Microsoft's Download button
        /// may): the ISO is taken, Microsoft's pages open here.
        func webView(_ webView: WKWebView, createWebViewWith configuration: WKWebViewConfiguration,
                     for navigationAction: WKNavigationAction, windowFeatures: WKWindowFeatures) -> WKWebView? {
            guard let url = navigationAction.request.url else { return nil }
            if WindowsSources.isWindowsDownload(url) {
                onDownload(url)
            } else if url.scheme?.lowercased() == "https", let host = url.host,
                      WindowsSources.isMicrosoftHost(host) {
                webView.load(navigationAction.request)
            } else {
                NSWorkspace.shared.open(url)
            }
            return nil
        }
    }
}
