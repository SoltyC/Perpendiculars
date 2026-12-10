// Copyright 2026 The Perpendiculars Authors
// SPDX-License-Identifier: Apache-2.0

import AppKit
import PerpKit
import SwiftUI

/// A VM's window: its live screen, which takes the keyboard and mouse.
struct ScreenWindow: View {
    @EnvironmentObject private var library: Library
    let name: String

    var body: some View {
        let vm = library.vms.first { $0.name == name }
        ZStack {
            Color.black
            if let vm, let screen = vm.screen, !vm.isStopped {
                ScreenView(
                    framebuffer: screen.framebuffer,
                    engineSocket: vm.engineSocket,
                    interactive: vm.isRunning
                )
                if vm.isPaused {
                    Label("Paused", systemImage: "pause.fill")
                        .padding(10)
                        .background(.regularMaterial, in: RoundedRectangle(cornerRadius: 8))
                }
            } else {
                VStack(spacing: 12) {
                    Image(systemName: vm?.isStopped ?? true ? "power" : "hourglass")
                        .font(.system(size: 48))
                    Text(vm == nil ? "\u{201C}\(name)\u{201D} no longer exists"
                         : vm!.isStopped ? "\u{201C}\(name)\u{201D} is shut down" : "Starting\u{2026}")
                    if let vm, vm.isStopped {
                        Button("Start") { library.start(vm) }
                            .controlSize(.large)
                    }
                }
                .foregroundStyle(.white.opacity(0.7))
            }
        }
        .frame(minWidth: 640, minHeight: 400)
        .navigationTitle(name)
    }
}

/// The VM's screen, drawn from the engine's shared framebuffer. With
/// `interactive`, a click gives it the keyboard and mouse.
struct ScreenView: NSViewRepresentable {
    let framebuffer: String
    let engineSocket: String?
    var interactive = true

    func makeNSView(context: Context) -> VMScreenView {
        let view = VMScreenView()
        view.configure(framebuffer: framebuffer, engineSocket: engineSocket, interactive: interactive)
        return view
    }

    func updateNSView(_ view: VMScreenView, context: Context) {
        view.configure(framebuffer: framebuffer, engineSocket: engineSocket, interactive: interactive)
    }

    static func dismantleNSView(_ view: VMScreenView, coordinator: ()) {
        view.stop()
    }
}

final class VMScreenView: NSView {
    private var framebufferPath: String?
    private var framebuffer: Framebuffer?
    private var engineSocketPath: String?
    private var engine: EngineConnection?
    private var interactive = false
    private var timer: Timer?
    private var lastSequence = UInt64.max
    private var lastFileCheck = Date.distantPast
    /// The guest's screen in pixels.
    private var screenSize = CGSize.zero
    private var buttons: UInt8 = 0
    private var heldKeys = Set<UInt16>()
    /// Trackpad scrolling, in points, not yet sent as wheel steps.
    private var scrollRemainder = CGPoint.zero
    private var resignObserver: NSObjectProtocol?
    /// Windows draws its own pointer into the screen.
    private let hiddenCursor = NSCursor(image: NSImage(size: NSSize(width: 1, height: 1)), hotSpot: .zero)

    override init(frame: NSRect) {
        super.init(frame: frame)
        wantsLayer = true
        layer?.backgroundColor = NSColor.black.cgColor
        layer?.contentsGravity = .resizeAspect
        layer?.magnificationFilter = .linear
        layer?.minificationFilter = .trilinear
    }

    @available(*, unavailable)
    required init?(coder: NSCoder) {
        fatalError("not used")
    }

    func configure(framebuffer path: String, engineSocket: String?, interactive: Bool) {
        if path != framebufferPath {
            framebufferPath = path
            framebuffer = nil
            lastSequence = .max
        }
        if engineSocket != engineSocketPath {
            engineSocketPath = engineSocket
            engine = nil
        }
        if self.interactive && !interactive { releaseEverything() }
        self.interactive = interactive
        window?.invalidateCursorRects(for: self)
        if timer == nil {
            let timer = Timer(timeInterval: 1.0 / 60.0, repeats: true) { [weak self] _ in
                MainActor.assumeIsolated { self?.draw() }
            }
            RunLoop.main.add(timer, forMode: .common)
            self.timer = timer
        }
    }

    func stop() {
        releaseEverything()
        timer?.invalidate()
        timer = nil
        framebuffer = nil
        engine = nil
    }

    // MARK: Drawing

    private func draw() {
        // After a restart the engine makes a new file: map that one.
        if Date().timeIntervalSince(lastFileCheck) > 1 {
            lastFileCheck = Date()
            if let fb = framebuffer, !fb.isCurrent { framebuffer = nil }
        }
        if framebuffer == nil, let path = framebufferPath {
            framebuffer = try? Framebuffer(path: path)
            lastSequence = .max
        }
        guard let fb = framebuffer, fb.sequence != lastSequence, let frame = fb.frame() else { return }
        lastSequence = frame.sequence
        guard let image = Self.image(frame) else { return }
        screenSize = CGSize(width: frame.width, height: frame.height)
        CATransaction.begin()
        CATransaction.setDisableActions(true)
        layer?.contents = image
        CATransaction.commit()
    }

    private static func image(_ frame: Framebuffer.Frame) -> CGImage? {
        guard let provider = CGDataProvider(data: frame.pixels as CFData) else { return nil }
        // BGRX in memory is 32-bit little-endian xRGB.
        let info = CGBitmapInfo(rawValue: CGImageAlphaInfo.noneSkipFirst.rawValue
            | CGBitmapInfo.byteOrder32Little.rawValue)
        return CGImage(
            width: frame.width, height: frame.height,
            bitsPerComponent: 8, bitsPerPixel: 32, bytesPerRow: frame.width * 4,
            space: CGColorSpace(name: CGColorSpace.sRGB) ?? CGColorSpaceCreateDeviceRGB(),
            bitmapInfo: info, provider: provider, decode: nil,
            shouldInterpolate: true, intent: .defaultIntent
        )
    }

    // MARK: Input

    private func send(_ events: [InputEvent]) {
        guard interactive else { return }
        if engine?.isOpen != true, let path = engineSocketPath {
            engine = try? EngineConnection(socketPath: path)
        }
        engine?.send(events)
    }

    /// Where the guest's screen is drawn inside the view (letterboxed).
    private var screenRect: CGRect {
        guard screenSize.width > 0, screenSize.height > 0 else { return .zero }
        let scale = min(bounds.width / screenSize.width, bounds.height / screenSize.height)
        let size = CGSize(width: screenSize.width * scale, height: screenSize.height * scale)
        return CGRect(x: (bounds.width - size.width) / 2, y: (bounds.height - size.height) / 2,
                      width: size.width, height: size.height)
    }

    /// The guest pixel under the Mac pointer.
    private func pixel(_ event: NSEvent) -> (Int, Int)? {
        let rect = screenRect
        guard rect.width > 0 else { return nil }
        let p = convert(event.locationInWindow, from: nil)
        let x = (p.x - rect.minX) / rect.width * screenSize.width
        // The view's origin is at the bottom; the guest's at the top.
        let y = (rect.maxY - p.y) / rect.height * screenSize.height
        let clamp = { (v: CGFloat, limit: CGFloat) in Int(max(0, min(v, limit - 1))) }
        return (clamp(x, screenSize.width), clamp(y, screenSize.height))
    }

    private func pointer(_ event: NSEvent) {
        guard let (x, y) = pixel(event) else { return }
        lastPointer = (x, y)
        send([.pointer(x: x, y: y, buttons: buttons)])
    }

    private func press(_ button: UInt8, _ down: Bool, _ event: NSEvent) {
        if down { buttons |= button } else { buttons &= ~button }
        pointer(event)
    }

    /// A preview passes clicks through to SwiftUI.
    override func hitTest(_ point: NSPoint) -> NSView? {
        interactive ? super.hitTest(point) : nil
    }

    override var acceptsFirstResponder: Bool { interactive }
    override func acceptsFirstMouse(for event: NSEvent?) -> Bool { true }

    override func mouseDown(with event: NSEvent) {
        window?.makeFirstResponder(self)
        press(InputEvent.leftButton, true, event)
    }

    override func mouseUp(with event: NSEvent) { press(InputEvent.leftButton, false, event) }
    override func rightMouseDown(with event: NSEvent) {
        window?.makeFirstResponder(self)
        press(InputEvent.rightButton, true, event)
    }

    override func rightMouseUp(with event: NSEvent) { press(InputEvent.rightButton, false, event) }
    override func otherMouseDown(with event: NSEvent) {
        if event.buttonNumber == 2 { press(InputEvent.middleButton, true, event) }
    }

    override func otherMouseUp(with event: NSEvent) {
        if event.buttonNumber == 2 { press(InputEvent.middleButton, false, event) }
    }

    override func mouseMoved(with event: NSEvent) { pointer(event) }
    override func mouseDragged(with event: NSEvent) { pointer(event) }
    override func rightMouseDragged(with event: NSEvent) { pointer(event) }
    override func otherMouseDragged(with event: NSEvent) { pointer(event) }

    override func scrollWheel(with event: NSEvent) {
        guard let (x, y) = pixel(event) else { return }
        var dx = 0
        var dy = 0
        if event.hasPreciseScrollingDeltas {
            // Trackpads: about one wheel step per 12 points of movement.
            scrollRemainder.x += event.scrollingDeltaX
            scrollRemainder.y += event.scrollingDeltaY
            let step: CGFloat = 12
            dx = Int(scrollRemainder.x / step)
            dy = Int(scrollRemainder.y / step)
            scrollRemainder.x -= CGFloat(dx) * step
            scrollRemainder.y -= CGFloat(dy) * step
        } else {
            dx = Int(event.scrollingDeltaX.rounded())
            dy = Int(event.scrollingDeltaY.rounded())
        }
        // A positive delta shows what is above (or left): wheel up (or left).
        guard dx != 0 || dy != 0 else { return }
        send([.scroll(x: x, y: y, buttons: buttons, dx: -dx, dy: dy)])
    }

    override func updateTrackingAreas() {
        super.updateTrackingAreas()
        trackingAreas.forEach(removeTrackingArea)
        addTrackingArea(NSTrackingArea(
            rect: .zero,
            options: [.mouseMoved, .activeInKeyWindow, .inVisibleRect, .cursorUpdate],
            owner: self
        ))
    }

    override func cursorUpdate(with event: NSEvent) {
        if interactive && screenRect.contains(convert(event.locationInWindow, from: nil)) {
            hiddenCursor.set()
        } else {
            super.cursorUpdate(with: event)
        }
    }

    // Keys go by position; Windows applies its own keyboard layout.
    override func keyDown(with event: NSEvent) {
        heldKeys.insert(event.keyCode)
        send([.key(macKeycode: event.keyCode, down: true)])
    }

    override func keyUp(with event: NSEvent) {
        heldKeys.remove(event.keyCode)
        send([.key(macKeycode: event.keyCode, down: false)])
    }

    /// Modifier keys, told apart left and right by the device-dependent
    /// flag bits.
    private static let modifierBits: [UInt16: UInt] = [
        56: 0x02, 60: 0x04, // shift
        59: 0x01, 62: 0x2000, // control
        58: 0x20, 61: 0x40, // option (Alt)
        55: 0x08, 54: 0x10, // command (Windows key)
    ]

    override func flagsChanged(with event: NSEvent) {
        let code = event.keyCode
        if code == 57 {
            // Caps Lock reports its state, not the key: press it once.
            send([.key(macKeycode: code, down: true), .key(macKeycode: code, down: false)])
            return
        }
        guard let bit = Self.modifierBits[code] else { return }
        let down = event.modifierFlags.rawValue & bit != 0
        if down { heldKeys.insert(code) } else { heldKeys.remove(code) }
        send([.key(macKeycode: code, down: down)])
    }

    /// Shortcuts with Command go to Windows too (Command is its Windows
    /// key), except Command-Q, so the app can still quit. macOS sends no
    /// key-up for them, so the key is pressed and released at once.
    override func performKeyEquivalent(with event: NSEvent) -> Bool {
        guard interactive, window?.firstResponder === self, event.type == .keyDown else {
            return super.performKeyEquivalent(with: event)
        }
        if event.modifierFlags.contains(.command), event.charactersIgnoringModifiers == "q" {
            return super.performKeyEquivalent(with: event)
        }
        send([.key(macKeycode: event.keyCode, down: true), .key(macKeycode: event.keyCode, down: false)])
        return true
    }

    override func resignFirstResponder() -> Bool {
        releaseEverything()
        return super.resignFirstResponder()
    }

    override func viewDidMoveToWindow() {
        super.viewDidMoveToWindow()
        if let resignObserver { NotificationCenter.default.removeObserver(resignObserver) }
        resignObserver = nil
        guard let window else { return }
        // Switching apps (Command-Tab) must not leave keys held in Windows.
        resignObserver = NotificationCenter.default.addObserver(
            forName: NSWindow.didResignKeyNotification, object: window, queue: .main
        ) { [weak self] _ in
            MainActor.assumeIsolated { self?.releaseEverything() }
        }
    }

    /// Lets go of every key and button Windows thinks is held.
    private func releaseEverything() {
        var events = heldKeys.map { InputEvent.key(macKeycode: $0, down: false) }
        heldKeys.removeAll()
        if buttons != 0 {
            buttons = 0
            if let last = lastPointer { events.append(.pointer(x: last.0, y: last.1, buttons: 0)) }
        }
        scrollRemainder = .zero
        send(events)
    }

    private var lastPointer: (Int, Int)?
}
