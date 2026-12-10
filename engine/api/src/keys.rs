// Copyright 2026 The Perpendiculars Authors
// SPDX-License-Identifier: Apache-2.0

//! The Mac's keys as a PC keyboard: macOS virtual key codes (`kVK_*`,
//! `NSEvent.keyCode`) to XT scan codes (set 1).
//!
//! Positions, not characters: Windows applies its own keyboard layout, so
//! the key in the "Q" position is scan code 0x10 whatever it is labelled.
//! Codes with an 0xE0 prefix are returned as `0x80 | code`, as the VNC
//! "QEMU extended key event" wants them.
//!
//! Command is the Windows key and Option is Alt, as on a PC keyboard laid
//! out like a Mac's (a Command ↔ Control option comes with Stage 2).

/// The XT scan code for a macOS virtual key code, if the key exists on a
/// PC keyboard.
pub fn mac_to_xt(keycode: u16) -> Option<u16> {
    let xt = match keycode {
        0x00 => 0x1e, // A
        0x01 => 0x1f, // S
        0x02 => 0x20, // D
        0x03 => 0x21, // F
        0x04 => 0x23, // H
        0x05 => 0x22, // G
        0x06 => 0x2c, // Z
        0x07 => 0x2d, // X
        0x08 => 0x2e, // C
        0x09 => 0x2f, // V
        0x0a => 0x56, // ISO § (the extra key left of Z on ISO keyboards)
        0x0b => 0x30, // B
        0x0c => 0x10, // Q
        0x0d => 0x11, // W
        0x0e => 0x12, // E
        0x0f => 0x13, // R
        0x10 => 0x15, // Y
        0x11 => 0x14, // T
        0x12 => 0x02, // 1
        0x13 => 0x03, // 2
        0x14 => 0x04, // 3
        0x15 => 0x05, // 4
        0x16 => 0x07, // 6
        0x17 => 0x06, // 5
        0x18 => 0x0d, // =
        0x19 => 0x0a, // 9
        0x1a => 0x08, // 7
        0x1b => 0x0c, // -
        0x1c => 0x09, // 8
        0x1d => 0x0b, // 0
        0x1e => 0x1b, // ]
        0x1f => 0x18, // O
        0x20 => 0x16, // U
        0x21 => 0x1a, // [
        0x22 => 0x17, // I
        0x23 => 0x19, // P
        0x24 => 0x1c, // Return
        0x25 => 0x26, // L
        0x26 => 0x24, // J
        0x27 => 0x28, // '
        0x28 => 0x25, // K
        0x29 => 0x27, // ;
        0x2a => 0x2b, // \
        0x2b => 0x33, // ,
        0x2c => 0x35, // /
        0x2d => 0x31, // N
        0x2e => 0x32, // M
        0x2f => 0x34, // .
        0x30 => 0x0f, // Tab
        0x31 => 0x39, // Space
        0x32 => 0x29, // `
        0x33 => 0x0e, // Delete (Backspace)
        0x35 => 0x01, // Escape
        0x36 => 0xdc, // Right Command → right Windows
        0x37 => 0xdb, // Command → left Windows
        0x38 => 0x2a, // Shift
        0x39 => 0x3a, // Caps Lock
        0x3a => 0x38, // Option → Alt
        0x3b => 0x1d, // Control
        0x3c => 0x36, // Right Shift
        0x3d => 0xb8, // Right Option → right Alt (AltGr)
        0x3e => 0x9d, // Right Control
        0x40 => 0x68, // F17
        0x41 => 0x53, // Keypad .
        0x43 => 0x37, // Keypad *
        0x45 => 0x4e, // Keypad +
        0x47 => 0x45, // Keypad Clear → Num Lock (same place)
        0x48 => 0xb0, // Volume Up
        0x49 => 0xae, // Volume Down
        0x4a => 0xa0, // Mute
        0x4b => 0xb5, // Keypad /
        0x4c => 0x9c, // Keypad Enter
        0x4e => 0x4a, // Keypad -
        0x4f => 0x69, // F18
        0x50 => 0x6a, // F19
        0x51 => 0x59, // Keypad =
        0x52 => 0x52, // Keypad 0
        0x53 => 0x4f, // Keypad 1
        0x54 => 0x50, // Keypad 2
        0x55 => 0x51, // Keypad 3
        0x56 => 0x4b, // Keypad 4
        0x57 => 0x4c, // Keypad 5
        0x58 => 0x4d, // Keypad 6
        0x59 => 0x47, // Keypad 7
        0x5a => 0x6b, // F20
        0x5b => 0x48, // Keypad 8
        0x5c => 0x49, // Keypad 9
        0x5d => 0x7d, // JIS ¥
        0x5e => 0x73, // JIS _ (Ro)
        0x5f => 0x7e, // JIS keypad ,
        0x60 => 0x3f, // F5
        0x61 => 0x40, // F6
        0x62 => 0x41, // F7
        0x63 => 0x3d, // F3
        0x64 => 0x42, // F8
        0x65 => 0x43, // F9
        0x66 => 0x71, // JIS Eisu → Lang2
        0x67 => 0x57, // F11
        0x68 => 0x72, // JIS Kana → Lang1
        0x69 => 0x64, // F13
        0x6a => 0x67, // F16
        0x6b => 0x65, // F14
        0x6d => 0x44, // F10
        0x6e => 0xdd, // Context menu
        0x6f => 0x58, // F12
        0x71 => 0x66, // F15
        0x72 => 0xd2, // Help → Insert (same place)
        0x73 => 0xc7, // Home
        0x74 => 0xc9, // Page Up
        0x75 => 0xd3, // Forward Delete
        0x76 => 0x3e, // F4
        0x77 => 0xcf, // End
        0x78 => 0x3c, // F2
        0x79 => 0xd1, // Page Down
        0x7a => 0x3b, // F1
        0x7b => 0xcb, // Left
        0x7c => 0xcd, // Right
        0x7d => 0xd0, // Down
        0x7e => 0xc8, // Up
        _ => return None,
    };
    Some(xt)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn maps_keys_by_position() {
        assert_eq!(mac_to_xt(0x0c), Some(0x10)); // Q
        assert_eq!(mac_to_xt(0x00), Some(0x1e)); // A
        assert_eq!(mac_to_xt(0x24), Some(0x1c)); // Return
        assert_eq!(mac_to_xt(0x4c), Some(0x9c)); // keypad Enter: E0 1C
        assert_eq!(mac_to_xt(0x37), Some(0xdb)); // Command: E0 5B (Windows)
        assert_eq!(mac_to_xt(0x7e), Some(0xc8)); // Up: E0 48
        assert_eq!(mac_to_xt(0x3f), None); // fn
        // No two Mac keys make the same PC key.
        let mut seen = std::collections::HashSet::new();
        for k in 0..=0x7f {
            if let Some(x) = mac_to_xt(k) {
                assert!(seen.insert(x), "0x{x:02x} twice");
            }
        }
        assert!(seen.len() > 100);
    }
}
