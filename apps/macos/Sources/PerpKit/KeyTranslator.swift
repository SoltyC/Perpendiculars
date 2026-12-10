// Copyright 2026 The Perpendiculars Authors
// SPDX-License-Identifier: Apache-2.0

/// Turns the Mac's key events into the keys Windows gets.
///
/// Keys go by position (Windows applies its own layout). Option is Alt and
/// Control is Control. Command is the Windows key, except that with
/// `macShortcuts` on, the usual Mac shortcuts do what they do on a Mac:
/// Command-C sends Control-C, Command-V Control-V, and so on, and
/// Command-arrows go to the start or end of the line or document. A Command
/// press on its own still opens the Start menu, and Command with any other
/// key is the Windows key with it (Command-L locks Windows only when Mac
/// shortcuts are off, since Command-L is the address bar on a Mac).
///
/// On ISO keyboards (most of Europe) macOS reports the key left of 1 (§)
/// and the key left of Z with each other's key codes; with `isoKeyboard`
/// they go to Windows by where they are.
///
/// The translator also remembers what Windows thinks is held, so that
/// `releaseAll()` can let go of everything when the window loses focus.
public struct KeyTranslator: Sendable {
    public var macShortcuts: Bool
    /// The Mac's keyboard is ISO (set it from `KBGetLayoutType`).
    public var isoKeyboard = false

    /// `kVK_ISO_Section` and `kVK_ANSI_Grave`.
    public static let isoSection: UInt16 = 10
    public static let grave: UInt16 = 50

    /// The key code for the key's place: on ISO keyboards macOS swaps the
    /// codes of § (left of 1) and the key left of Z.
    public static func positional(_ code: UInt16, iso: Bool) -> UInt16 {
        guard iso else { return code }
        switch code {
        case isoSection: return grave
        case grave: return isoSection
        default: return code
        }
    }

    /// Mac key codes (`kVK_*`).
    public static let leftCommand: UInt16 = 55
    public static let rightCommand: UInt16 = 54
    public static let leftControl: UInt16 = 59
    public static let capsLock: UInt16 = 57

    /// Letters whose Command shortcut becomes a Control shortcut: A (select
    /// all), B, C, F, I, K, L, N, O, P, R, S, T, U, V, W, X, Z.
    public static let shortcutKeys: Set<UInt16> = [
        0, 11, 8, 3, 34, 40, 37, 45, 31, 35, 15, 1, 17, 32, 9, 13, 7, 6,
    ]

    /// Command with an arrow moves as on a Mac: to the start or end of the
    /// line (Home, End) or of the document (Control-Home, Control-End).
    /// With Shift it selects, as Shift passes through.
    public static let commandArrows: [UInt16: (key: UInt16, control: Bool)] = [
        123: (115, false), // ← : Home
        124: (119, false), // → : End
        126: (115, true), // ↑ : Control-Home
        125: (119, true), // ↓ : Control-End
    ]

    /// Command keys held on the Mac.
    private var commandHeld: Set<UInt16> = []
    /// Another key was pressed while Command was held.
    private var commandUsed = false
    /// Keys Windows has been told are down.
    private var down: Set<UInt16> = []

    public init(macShortcuts: Bool = true) {
        self.macShortcuts = macShortcuts
    }

    private static func isCommand(_ code: UInt16) -> Bool {
        code == leftCommand || code == rightCommand
    }

    private mutating func set(_ code: UInt16, _ isDown: Bool) -> InputEvent {
        if isDown { down.insert(code) } else { down.remove(code) }
        return .key(macKeycode: code, down: isDown)
    }

    private mutating func tap(_ code: UInt16) -> [InputEvent] {
        [set(code, true), set(code, false)]
    }

    /// A key went down (not a modifier).
    public mutating func keyDown(_ code: UInt16) -> [InputEvent] {
        if !commandHeld.isEmpty { return press(code) }
        let code = Self.positional(code, iso: isoKeyboard)
        return [set(code, true)]
    }

    /// A key came up (not a modifier).
    public mutating func keyUp(_ code: UInt16) -> [InputEvent] {
        let code = Self.positional(code, iso: isoKeyboard)
        guard down.contains(code) else { return [] }
        return [set(code, false)]
    }

    /// A key pressed with Command held: macOS sends no key-up for these, so
    /// the key goes down and up at once.
    public mutating func press(_ code: UInt16) -> [InputEvent] {
        let code = Self.positional(code, iso: isoKeyboard)
        guard !commandHeld.isEmpty, macShortcuts else { return tap(code) }
        commandUsed = true
        var events: [InputEvent] = []
        if let arrow = Self.commandArrows[code] {
            for command in commandHeld where down.contains(command) {
                events.append(set(command, false))
            }
            if arrow.control { events.append(set(Self.leftControl, true)) }
            events += tap(arrow.key)
            if arrow.control { events.append(set(Self.leftControl, false)) }
        } else if Self.shortcutKeys.contains(code) {
            // Not the Windows key: Control instead, for this key only.
            for command in commandHeld where down.contains(command) {
                events.append(set(command, false))
            }
            events.append(set(Self.leftControl, true))
            events += tap(code)
            events.append(set(Self.leftControl, false))
        } else {
            // The Windows key after all (Command-Tab never gets here).
            for command in commandHeld where !down.contains(command) {
                events.append(set(command, true))
            }
            events += tap(code)
        }
        return events
    }

    /// A modifier key changed (Shift, Control, Option, Command).
    public mutating func modifier(_ code: UInt16, down isDown: Bool) -> [InputEvent] {
        guard Self.isCommand(code), macShortcuts else {
            if isDown == down.contains(code) { return [] }
            return [set(code, isDown)]
        }
        if isDown {
            if commandHeld.isEmpty { commandUsed = false }
            commandHeld.insert(code)
            // Held back: it may be a shortcut, or a tap for the Start menu.
            return []
        }
        commandHeld.remove(code)
        if down.contains(code) { return [set(code, false)] }
        if !commandUsed && commandHeld.isEmpty { return tap(code) }
        return []
    }

    /// Caps Lock: macOS reports the light, not the key; each change is one
    /// press.
    public mutating func capsLock() -> [InputEvent] {
        tap(Self.capsLock)
    }

    /// Lets go of everything Windows thinks is held (focus moved away).
    public mutating func releaseAll() -> [InputEvent] {
        let events = down.sorted().map { InputEvent.key(macKeycode: $0, down: false) }
        down.removeAll()
        commandHeld.removeAll()
        commandUsed = false
        return events
    }
}
