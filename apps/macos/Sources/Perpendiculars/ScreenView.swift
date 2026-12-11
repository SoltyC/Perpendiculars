// Copyright 2026 The Perpendiculars Authors
// SPDX-License-Identifier: Apache-2.0

import AppKit
import Carbon.HIToolbox
import PerpKit
import SwiftUI

/// The keyboard typed on last (a MacBook's own, or one plugged in).
enum MacKeyboard {
    /// ISO layout (most of Europe): § left of 1 and a key left of Z.
    static var isISO: Bool {
        Int(KBGetLayoutType(Int16(LMGetKbdType()))) == Int(kKeyboardISO)
    }
}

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
                    interactive: vm.isRunning,
                    resizable: screen.resizable == true
                )
                if vm.isPaused {
                    Label("Paused", systemImage: "pause.fill")
                        .padding(10)
                        .background(.regularMaterial, in: RoundedRectangle(cornerRadius: 8))
                }
                if vm.agent != nil {
                    VStack {
                        AgentBanner(vm: vm)
                            .padding(8)
                            .background(.regularMaterial, in: RoundedRectangle(cornerRadius: 8))
                            .padding(8)
                        Spacer()
                    }
                }
            } else {
                VStack(spacing: 12) {
                    Image(systemName: vm?.isStopped ?? true ? "power" : "hourglass")
                        .font(.system(size: 48))
                    Text(vm == nil ? "\u{201C}\(name)\u{201D} no longer exists"
                         : vm!.isSuspended ? "\u{201C}\(name)\u{201D} is suspended"
                         : vm!.isStopped ? "\u{201C}\(name)\u{201D} is shut down" : "Starting\u{2026}")
                    if let vm, vm.isStopped {
                        Button(vm.isSuspended ? "Resume" : "Start") { library.start(vm) }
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
    /// Windows follows the view's size.
    var resizable = false
    /// Command-C is Control-C in Windows, and so on (Settings, Keyboard).
    @AppStorage(AppSettings.macShortcuts) private var macShortcuts = true
    /// Windows gets every pixel of a Retina screen (Settings, Display).
    @AppStorage(AppSettings.retina) private var retina = true

    func makeNSView(context: Context) -> VMScreenView {
        let view = VMScreenView()
        view.configure(framebuffer: framebuffer, engineSocket: engineSocket, interactive: interactive,
                       resizable: resizable, macShortcuts: macShortcuts, retina: retina)
        return view
    }

    func updateNSView(_ view: VMScreenView, context: Context) {
        view.configure(framebuffer: framebuffer, engineSocket: engineSocket, interactive: interactive,
                       resizable: resizable, macShortcuts: macShortcuts, retina: retina)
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
    private var resizable = false
    private var retina = true
    /// The size and scaling last asked of Windows.
    private var sentSize: DisplayRequest?
    private var pendingSize: DispatchWorkItem?
    private var timer: Timer?
    private var lastSequence = UInt64.max
    private var lastFileCheck = Date.distantPast
    /// The guest's screen in pixels.
    private var screenSize = CGSize.zero
    private var buttons: UInt8 = 0
    private var keys = KeyTranslator()
    /// Trackpad scrolling, in points, not yet sent as wheel steps.
    private var scrollRemainder = CGPoint.zero
    private var resignObserver: NSObjectProtocol?
    /// With ramfb (and before its display driver starts) Windows draws its
    /// own pointer into the screen: the Mac pointer hides over it.
    private let hiddenCursor = NSCursor(image: NSImage(size: NSSize(width: 1, height: 1)), hotSpot: .zero)
    /// With virtio-gpu, Windows' pointer comes separately (QEMU never draws
    /// it into the screen) and becomes the Mac pointer: it moves without lag.
    private var guestCursor: NSCursor?
    private var cursorShape: Framebuffer.Cursor?
    private var lastCursorSerial: UInt32 = 0
    /// Points per guest pixel the pointer was made for.
    private var cursorScale: CGFloat = 0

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

    func configure(framebuffer path: String, engineSocket: String?, interactive: Bool,
                   resizable: Bool = false, macShortcuts: Bool = true, retina: Bool = true) {
        keys.macShortcuts = macShortcuts
        if retina != self.retina {
            self.retina = retina
            sizeChanged()
        }
        let wasResizable = self.resizable && self.interactive
        self.resizable = resizable
        if path != framebufferPath {
            framebufferPath = path
            framebuffer = nil
            lastSequence = .max
            forgetCursor()
        }
        if engineSocket != engineSocketPath {
            engineSocketPath = engineSocket
            engine = nil
            sentSize = nil // a new engine: it has no size yet
        }
        if self.interactive && !interactive { releaseEverything() }
        self.interactive = interactive
        // Started, or just made resizable: tell Windows the size now.
        if resizable && interactive && (!wasResizable || sentSize == nil) { sizeChanged() }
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
            forgetCursor()
        }
        guard let fb = framebuffer else { return }
        if fb.cursorSerial != lastCursorSerial {
            lastCursorSerial = fb.cursorSerial
            cursorShape = fb.cursor()
            cursorScale = 0
        }
        defer { updateGuestCursor() }
        guard fb.sequence != lastSequence, let frame = fb.frame() else { return }
        lastSequence = frame.sequence
        guard let image = Self.image(frame) else { return }
        screenSize = CGSize(width: frame.width, height: frame.height)
        CATransaction.begin()
        CATransaction.setDisableActions(true)
        layer?.contents = image
        updateGravity()
        CATransaction.commit()
    }

    /// A new file (the VM restarted): Windows draws its own pointer until
    /// its display driver says otherwise.
    private func forgetCursor() {
        cursorShape = nil
        lastCursorSerial = 0
        cursorScale = 0
        if guestCursor != nil {
            guestCursor = nil
            refreshCursor()
        }
    }

    /// Makes the Mac pointer from Windows' pointer, at the screen's scale
    /// (again when the window's size changes).
    private func updateGuestCursor() {
        guard let shape = cursorShape else {
            if guestCursor != nil {
                guestCursor = nil
                refreshCursor()
            }
            return
        }
        let rect = screenRect
        let scale = rect.width > 0 ? rect.width / screenSize.width : 1
        guard abs(scale - cursorScale) > 0.001 else { return }
        cursorScale = scale
        guard let image = Self.cursorImage(shape) else { return }
        let size = NSSize(width: CGFloat(shape.width) * scale, height: CGFloat(shape.height) * scale)
        // NSCursor's hot spot counts from the image's top left, as Windows' does.
        guestCursor = NSCursor(image: NSImage(cgImage: image, size: size),
                               hotSpot: NSPoint(x: CGFloat(shape.hotX) * scale, y: CGFloat(shape.hotY) * scale))
        refreshCursor()
    }

    /// Shows the right pointer now if the Mac pointer is over the screen.
    private func refreshCursor() {
        guard interactive, let window, window.isKeyWindow else { return }
        let p = convert(window.mouseLocationOutsideOfEventStream, from: nil)
        if screenRect.contains(p) { (guestCursor ?? hiddenCursor).set() }
    }

    private static func cursorImage(_ cursor: Framebuffer.Cursor) -> CGImage? {
        guard let provider = CGDataProvider(data: cursor.pixels as CFData) else { return nil }
        // BGRA in memory is 32-bit little-endian ARGB; alpha premultiplied.
        let info = CGBitmapInfo(rawValue: CGImageAlphaInfo.premultipliedFirst.rawValue
            | CGBitmapInfo.byteOrder32Little.rawValue)
        return CGImage(
            width: cursor.width, height: cursor.height,
            bitsPerComponent: 8, bitsPerPixel: 32, bytesPerRow: cursor.width * 4,
            space: CGColorSpace(name: CGColorSpace.sRGB) ?? CGColorSpaceCreateDeviceRGB(),
            bitmapInfo: info, provider: provider, decode: nil,
            shouldInterpolate: true, intent: .defaultIntent
        )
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

    /// Pixel for pixel when the screen (nearly) fills the view, so a
    /// Retina screen is as sharp as it gets; scaled to fit otherwise.
    private func updateGravity() {
        guard let layer else { return }
        let scale = window?.backingScaleFactor ?? 1
        layer.contentsScale = scale
        let gravity: CALayerContentsGravity = layout.exact ? .center : .resizeAspect
        if layer.contentsGravity != gravity { layer.contentsGravity = gravity }
    }

    private var layout: (rect: CGRect, exact: Bool) {
        ScreenLayout.rect(pixels: screenSize, bounds: bounds.size,
                          backingScale: window?.backingScaleFactor ?? 1)
    }

    // MARK: Size

    override func setFrameSize(_ newSize: NSSize) {
        super.setFrameSize(newSize)
        updateGravity()
        sizeChanged()
    }

    /// Moved to a screen with another scale (a Retina Mac and an external
    /// display): Windows changes with it.
    override func viewDidChangeBackingProperties() {
        super.viewDidChangeBackingProperties()
        updateGravity()
        cursorScale = 0
        sizeChanged()
    }

    /// Asks Windows for the view's size once the window has stopped
    /// changing for a moment. On a Retina screen (with the setting on),
    /// every pixel at 200%: text the size it is on the Mac, and sharp.
    /// Otherwise one Windows pixel per point at 100%.
    private func sizeChanged() {
        guard resizable, interactive else { return }
        pendingSize?.cancel()
        let work = DispatchWorkItem { [weak self] in
            MainActor.assumeIsolated { self?.sendSize() }
        }
        pendingSize = work
        DispatchQueue.main.asyncAfter(deadline: .now() + 0.4, execute: work)
    }

    private func sendSize() {
        guard resizable, interactive, bounds.width >= 1, bounds.height >= 1 else { return }
        let request = DisplayRequest.forView(points: bounds.size,
                                             backingScale: window?.backingScaleFactor ?? 1,
                                             retina: retina)
        // Again after the engine restarted (a new connection).
        if request == sentSize && engine?.isOpen == true { return }
        guard let engine = connectedEngine() else { return }
        sentSize = request
        engine.setDisplay(request)
    }

    // MARK: Input

    private func connectedEngine() -> EngineConnection? {
        if engine?.isOpen != true, let path = engineSocketPath {
            engine = try? EngineConnection(socketPath: path)
        }
        return engine
    }

    private func send(_ events: [InputEvent]) {
        guard interactive else { return }
        connectedEngine()?.send(events)
    }

    /// Where the guest's screen is drawn inside the view: pixel for pixel
    /// or letterboxed, as the layer draws it.
    private var screenRect: CGRect { layout.rect }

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
            (guestCursor ?? hiddenCursor).set()
        } else {
            super.cursorUpdate(with: event)
        }
    }

    // Keys go by position; Windows applies its own keyboard layout. The
    // translator decides what Command means (KeyTranslator).
    override func keyDown(with event: NSEvent) {
        keys.isoKeyboard = MacKeyboard.isISO
        send(keys.keyDown(event.keyCode))
    }

    override func keyUp(with event: NSEvent) {
        send(keys.keyUp(event.keyCode))
    }

    /// Modifier keys, told apart left and right by the device-dependent
    /// flag bits.
    private static let modifierBits: [UInt16: UInt] = [
        56: 0x02, 60: 0x04, // shift
        59: 0x01, 62: 0x2000, // control
        58: 0x20, 61: 0x40, // option (Alt)
        55: 0x08, 54: 0x10, // command
    ]

    override func flagsChanged(with event: NSEvent) {
        let code = event.keyCode
        if code == KeyTranslator.capsLock {
            send(keys.capsLock())
            return
        }
        guard let bit = Self.modifierBits[code] else { return }
        send(keys.modifier(code, down: event.modifierFlags.rawValue & bit != 0))
    }

    /// Keys with Command go to Windows too, except Command-Q, so the app
    /// can still quit.
    override func performKeyEquivalent(with event: NSEvent) -> Bool {
        guard interactive, window?.firstResponder === self, event.type == .keyDown,
              event.modifierFlags.contains(.command)
        else {
            return super.performKeyEquivalent(with: event)
        }
        if event.charactersIgnoringModifiers == "q" {
            return super.performKeyEquivalent(with: event)
        }
        keys.isoKeyboard = MacKeyboard.isISO
        send(keys.press(event.keyCode))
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
        var events = keys.releaseAll()
        if buttons != 0 {
            buttons = 0
            if let last = lastPointer { events.append(.pointer(x: last.0, y: last.1, buttons: 0)) }
        }
        scrollRemainder = .zero
        send(events)
    }

    private var lastPointer: (Int, Int)?
}
