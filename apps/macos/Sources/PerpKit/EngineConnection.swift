// Copyright 2026 The Perpendiculars Authors
// SPDX-License-Identifier: Apache-2.0

import Foundation

/// Keyboard and pointer input for Windows, as the Engine API takes it
/// (engine/api/src/lib.rs, `InputEvent`).
public enum InputEvent: Encodable, Equatable, Sendable {
    /// A key by its Mac virtual key code (`NSEvent.keyCode`); the engine
    /// turns it into the PC key in the same place.
    case key(macKeycode: UInt16, down: Bool)
    /// The pointer in screen pixels, with buttons held: 1 left, 2 middle,
    /// 4 right.
    case pointer(x: Int, y: Int, buttons: UInt8)
    /// Wheel steps: positive `dy` scrolls up, positive `dx` right.
    case scroll(x: Int, y: Int, buttons: UInt8, dx: Int, dy: Int)

    public static let leftButton: UInt8 = 1
    public static let middleButton: UInt8 = 2
    public static let rightButton: UInt8 = 4

    private enum CodingKeys: String, CodingKey {
        case type
        case macKeycode = "mac_keycode"
        case down, x, y, buttons, dx, dy
    }

    public func encode(to encoder: Encoder) throws {
        var c = encoder.container(keyedBy: CodingKeys.self)
        switch self {
        case let .key(code, down):
            try c.encode("key", forKey: .type)
            try c.encode(code, forKey: .macKeycode)
            try c.encode(down, forKey: .down)
        case let .pointer(x, y, buttons):
            try c.encode("pointer", forKey: .type)
            try c.encode(x, forKey: .x)
            try c.encode(y, forKey: .y)
            try c.encode(buttons, forKey: .buttons)
        case let .scroll(x, y, buttons, dx, dy):
            try c.encode("scroll", forKey: .type)
            try c.encode(x, forKey: .x)
            try c.encode(y, forKey: .y)
            try c.encode(buttons, forKey: .buttons)
            try c.encode(dx, forKey: .dx)
            try c.encode(dy, forKey: .dy)
        }
    }
}

/// One Engine API request.
private struct RequestEnvelope<P: Encodable>: Encodable {
    let id: UInt64
    let method: String
    let params: P
}

/// A connection to a running VM's engine (its Engine API socket), for
/// input: requests are sent in order without waiting, and the replies are
/// read and dropped so the engine never blocks on them.
public final class EngineConnection: @unchecked Sendable {
    public enum Failure: Error, Equatable {
        case pathTooLong
        case cannotConnect(Int32)
    }

    private let fd: Int32
    private let queue = DispatchQueue(label: "perpendiculars.engine-input")
    private var nextID: UInt64 = 1
    private let lock = NSLock()
    private var _isOpen = true

    /// False once the engine has gone (the VM stopped): connect again.
    public var isOpen: Bool {
        lock.lock()
        defer { lock.unlock() }
        return _isOpen
    }

    private func markClosed() {
        lock.lock()
        _isOpen = false
        lock.unlock()
    }

    public init(socketPath: String) throws {
        var addr = sockaddr_un()
        addr.sun_family = sa_family_t(AF_UNIX)
        let path = Array(socketPath.utf8)
        guard path.count < MemoryLayout.size(ofValue: addr.sun_path) else { throw Failure.pathTooLong }
        withUnsafeMutableBytes(of: &addr.sun_path) { raw in
            raw.copyBytes(from: path)
            raw[path.count] = 0
        }
        let fd = socket(AF_UNIX, SOCK_STREAM, 0)
        guard fd >= 0 else { throw Failure.cannotConnect(errno) }
        let connected = withUnsafePointer(to: &addr) {
            $0.withMemoryRebound(to: sockaddr.self, capacity: 1) {
                connect(fd, $0, socklen_t(MemoryLayout<sockaddr_un>.size))
            }
        }
        guard connected == 0 else {
            let error = errno
            close(fd)
            throw Failure.cannotConnect(error)
        }
        var on: Int32 = 1
        setsockopt(fd, SOL_SOCKET, SO_NOSIGPIPE, &on, socklen_t(MemoryLayout<Int32>.size))
        self.fd = fd
        // The reader owns the descriptor and closes it when the connection
        // ends, so it is never closed under it.
        let thread = Thread { [weak self] in
            let size = 4096
            var buffer = [UInt8](repeating: 0, count: size)
            while read(fd, &buffer, size) > 0 {}
            self?.markClosed()
            close(fd)
        }
        thread.name = "perpendiculars.engine-replies"
        thread.start()
    }

    deinit {
        shutdown(fd, SHUT_RDWR)
    }

    private static func line<P: Encodable>(id: UInt64, method: String, params: P) throws -> Data {
        let encoder = JSONEncoder()
        encoder.outputFormatting = .sortedKeys
        var data = try encoder.encode(RequestEnvelope(id: id, method: method, params: params))
        data.append(0x0A)
        return data
    }

    /// One Engine API request line with input.
    public static func request(id: UInt64, events: [InputEvent]) throws -> Data {
        struct Params: Encodable { let events: [InputEvent] }
        return try line(id: id, method: "input", params: Params(events: events))
    }

    /// One Engine API request line asking Windows for a screen size and
    /// scaling.
    public static func request(id: UInt64, display: DisplayRequest) throws -> Data {
        struct Params: Encodable {
            let width: Int
            let height: Int
            let scalePercent: Int
            enum CodingKeys: String, CodingKey {
                case width, height
                case scalePercent = "scale_percent"
            }
        }
        return try line(id: id, method: "set_display_size",
                        params: Params(width: display.width, height: display.height,
                                       scalePercent: display.scalePercent))
    }

    /// Sends input; returns at once.
    public func send(_ events: [InputEvent]) {
        guard !events.isEmpty else { return }
        enqueue { id in try Self.request(id: id, events: events) }
    }

    /// Asks Windows for a screen size and scaling (resizable displays);
    /// returns at once. The engine rounds the size to one Windows takes.
    public func setDisplay(_ display: DisplayRequest) {
        enqueue { id in try Self.request(id: id, display: display) }
    }

    /// Sends the request `make` builds with the next id, in order.
    private func enqueue(_ make: @escaping @Sendable (UInt64) throws -> Data) {
        queue.async { [self] in
            guard isOpen, let data = try? make(nextID) else { return }
            nextID += 1
            let ok = data.withUnsafeBytes { raw -> Bool in
                var offset = 0
                while offset < raw.count {
                    let n = write(fd, raw.baseAddress! + offset, raw.count - offset)
                    if n <= 0 { return false }
                    offset += n
                }
                return true
            }
            if !ok { markClosed() }
        }
    }
}
