// Copyright 2026 The Perpendiculars Authors
// SPDX-License-Identifier: Apache-2.0

import Foundation
import PerpAtomics

/// The VM's screen, which the engine writes into a shared-memory file in
/// the VM's runtime folder (layout: engine/api/src/framebuffer.rs). The app
/// maps it read-only and draws it; no pixels go through a socket.
public final class Framebuffer: @unchecked Sendable {
    public static let headerSize = 64
    public static let formatBGRX: UInt32 = 1
    static let magic = Array("PERPFB01".utf8)

    public enum Failure: Error, Equatable {
        case cannotOpen(Int32)
        case notAFramebuffer
    }

    /// A consistent copy of the screen: 32-bit pixels, blue first (BGRX),
    /// `width * 4` bytes per row.
    public struct Frame: Sendable {
        public let sequence: UInt64
        public let width: Int
        public let height: Int
        public let pixels: Data
    }

    public let path: String
    private let base: UnsafeMutableRawPointer
    private let length: Int
    private let inode: UInt64

    public init(path: String) throws {
        self.path = path
        let fd = open(path, O_RDONLY)
        guard fd >= 0 else { throw Failure.cannotOpen(errno) }
        defer { close(fd) }
        var info = stat()
        guard fstat(fd, &info) == 0, Int(info.st_size) >= Self.headerSize else {
            throw Failure.notAFramebuffer
        }
        let length = Int(info.st_size)
        guard let map = mmap(nil, length, PROT_READ, MAP_SHARED, fd, 0),
              map != UnsafeMutableRawPointer(bitPattern: -1)
        else { throw Failure.cannotOpen(errno) }
        let header = UnsafeRawBufferPointer(start: map, count: 8)
        guard Array(header) == Self.magic,
              UInt32(littleEndian: map.load(fromByteOffset: 12, as: UInt32.self)) == Self.formatBGRX
        else {
            munmap(map, length)
            throw Failure.notAFramebuffer
        }
        base = map
        self.length = length
        inode = UInt64(info.st_ino)
    }

    deinit {
        munmap(base, length)
    }

    /// Changes every time the engine draws; odd while it is drawing.
    public var sequence: UInt64 {
        perp_load_acquire_u64(base + 24)
    }

    public var width: Int { Int(u32(32)) }
    public var height: Int { Int(u32(36)) }

    /// False once the engine has made a new file (the VM restarted): open
    /// the path again.
    public var isCurrent: Bool {
        var info = stat()
        return stat(path, &info) == 0 && UInt64(info.st_ino) == inode
    }

    private func u32(_ offset: Int) -> UInt32 {
        UInt32(littleEndian: base.load(fromByteOffset: offset, as: UInt32.self))
    }

    /// The screen now, or nil before the first picture.
    public func frame() -> Frame? {
        for _ in 0..<10_000 {
            let before = sequence
            if before & 1 == 1 {
                sched_yield()
                continue
            }
            let width = Int(u32(32))
            let height = Int(u32(36))
            let stride = Int(u32(40))
            let count = stride * height
            guard width > 0, height > 0, stride == width * 4,
                  count <= length - Self.headerSize
            else { return nil }
            let pixels = Data(bytes: base + Self.headerSize, count: count)
            perp_fence_acquire()
            if sequence == before {
                return Frame(sequence: before, width: width, height: height, pixels: pixels)
            }
        }
        return nil
    }
}
