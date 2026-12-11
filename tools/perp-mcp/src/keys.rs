// Copyright 2026 The Perpendiculars Authors
// SPDX-License-Identifier: Apache-2.0

//! Key names an agent writes ("ctrl+shift+esc", "win+r", "enter") as the
//! Mac key codes the engine takes. Keys by position on a US layout, so
//! letters and digits are right on most layouts and symbols may not be:
//! typing text goes through the guest tools (ADR 0006 step 2).

/// The Mac key code (`kVK_*`) for a key name, ignoring case.
pub fn keycode(name: &str) -> Option<u16> {
    let name = name.trim().to_ascii_lowercase();
    if let [c] = name.as_bytes() {
        let c = *c;
        if c.is_ascii_lowercase() {
            return Some(LETTERS[usize::from(c - b'a')]);
        }
        if c.is_ascii_digit() {
            return Some(DIGITS[usize::from(c - b'0')]);
        }
    }
    if let Some(n) = name.strip_prefix('f').and_then(|n| n.parse::<usize>().ok())
        && (1..=12).contains(&n)
    {
        return Some(FUNCTION[n - 1]);
    }
    Some(match name.as_str() {
        "enter" | "return" => 0x24,
        "tab" => 0x30,
        "space" => 0x31,
        "backspace" => 0x33,
        "esc" | "escape" => 0x35,
        "delete" | "del" => 0x75,
        "home" => 0x73,
        "end" => 0x77,
        "pageup" | "page_up" => 0x74,
        "pagedown" | "page_down" => 0x79,
        "left" => 0x7b,
        "right" => 0x7c,
        "down" => 0x7d,
        "up" => 0x7e,
        "ctrl" | "control" => 0x3b,
        "shift" => 0x38,
        "alt" | "option" => 0x3a,
        // The Mac's Command key is the Windows key (keys.rs in the API).
        "win" | "windows" | "meta" | "super" | "cmd" | "command" => 0x37,
        "capslock" | "caps_lock" => 0x39,
        "minus" | "-" => 0x1b,
        "equal" | "equals" | "=" => 0x18,
        "bracketleft" | "[" => 0x21,
        "bracketright" | "]" => 0x1e,
        "backslash" | "\\" => 0x2a,
        "semicolon" | ";" => 0x29,
        "quote" | "'" => 0x27,
        "grave" | "backquote" | "`" => 0x32,
        "comma" | "," => 0x2b,
        "period" | "." => 0x2f,
        "slash" | "/" => 0x2c,
        _ => return None,
    })
}

const LETTERS: [u16; 26] = [
    0x00, 0x0b, 0x08, 0x02, 0x0e, 0x03, 0x05, 0x04, 0x22, 0x26, 0x28, 0x25, 0x2e, 0x2d, 0x1f, 0x23,
    0x0c, 0x0f, 0x01, 0x11, 0x20, 0x09, 0x0d, 0x07, 0x10, 0x06,
];
const DIGITS: [u16; 10] = [0x1d, 0x12, 0x13, 0x14, 0x15, 0x17, 0x16, 0x1a, 0x1c, 0x19];
const FUNCTION: [u16; 12] = [
    0x7a, 0x78, 0x63, 0x76, 0x60, 0x61, 0x62, 0x64, 0x65, 0x6d, 0x67, 0x6f,
];

/// "ctrl+shift+esc" → its keys, modifiers first as written. A lone "+"
/// is not a key name (use "equal" with shift).
pub fn chord(text: &str) -> Result<Vec<u16>, String> {
    let names: Vec<&str> = text.split('+').map(str::trim).collect();
    if names.iter().any(|n| n.is_empty()) {
        return Err(format!("\"{text}\": write keys like ctrl+shift+esc"));
    }
    let keys = names
        .iter()
        .map(|n| keycode(n).ok_or_else(|| format!("unknown key \"{n}\"")))
        .collect::<Result<Vec<_>, _>>()?;
    if keys.len() > 6 {
        return Err("at most 6 keys at once".into());
    }
    Ok(keys)
}

/// The guest tools' name for a key ([`perp_proto::is_key_name`]), when
/// they know it: they press keys by Windows' layout, not by position.
pub fn guest_name(name: &str) -> Option<String> {
    let name = name.trim().to_ascii_lowercase();
    let name = match name.as_str() {
        "return" => "enter",
        "escape" => "esc",
        "del" => "delete",
        "page_up" => "pageup",
        "page_down" => "pagedown",
        "control" => "ctrl",
        "option" => "alt",
        "windows" | "meta" | "super" | "cmd" | "command" => "win",
        "caps_lock" => "capslock",
        other => other,
    };
    perp_proto::is_key_name(name).then(|| name.to_string())
}

/// A character as keys on a US keyboard: the key and whether Shift is
/// held. For typing when the guest tools cannot (no one is signed in).
pub fn us_char(c: char) -> Option<(u16, bool)> {
    const SHIFTED: &[(char, char)] = &[
        ('!', '1'),
        ('@', '2'),
        ('#', '3'),
        ('$', '4'),
        ('%', '5'),
        ('^', '6'),
        ('&', '7'),
        ('*', '8'),
        ('(', '9'),
        (')', '0'),
        ('_', '-'),
        ('+', '='),
        ('{', '['),
        ('}', ']'),
        ('|', '\\'),
        (':', ';'),
        ('"', '\''),
        ('~', '`'),
        ('<', ','),
        ('>', '.'),
        ('?', '/'),
    ];
    let plain = |c: char| match c {
        '\n' => keycode("enter"),
        '\t' => keycode("tab"),
        ' ' => keycode("space"),
        c if c.is_ascii_lowercase() || c.is_ascii_digit() || c.is_ascii_punctuation() => {
            keycode(c.encode_utf8(&mut [0; 4]))
        }
        _ => None,
    };
    if c.is_ascii_uppercase() {
        return plain(c.to_ascii_lowercase()).map(|k| (k, true));
    }
    if let Some(&(_, base)) = SHIFTED.iter().find(|(s, _)| *s == c) {
        return plain(base).map(|k| (k, true));
    }
    plain(c).map(|k| (k, false))
}

#[cfg(test)]
mod tests {
    use super::*;
    use perp_engine_api::keys::mac_to_xt;

    #[test]
    fn every_name_is_a_pc_key() {
        let mut names: Vec<String> = ('a'..='z').chain('0'..='9').map(String::from).collect();
        names.extend((1..=12).map(|n| format!("f{n}")));
        names.extend(
            [
                "enter",
                "tab",
                "space",
                "backspace",
                "esc",
                "delete",
                "home",
                "end",
                "pageup",
                "pagedown",
                "left",
                "right",
                "down",
                "up",
                "ctrl",
                "shift",
                "alt",
                "win",
                "capslock",
                "minus",
                "equal",
                "[",
                "]",
                "\\",
                ";",
                "'",
                "`",
                ",",
                ".",
                "/",
            ]
            .map(String::from),
        );
        for name in &names {
            let code = keycode(name).unwrap_or_else(|| panic!("{name}"));
            assert!(mac_to_xt(code).is_some(), "{name} ({code:#x}) is no PC key");
        }
        // Spot checks against the XT scan codes.
        assert_eq!(mac_to_xt(keycode("a").unwrap()), Some(0x1e));
        assert_eq!(mac_to_xt(keycode("q").unwrap()), Some(0x10));
        assert_eq!(mac_to_xt(keycode("z").unwrap()), Some(0x2c));
        assert_eq!(mac_to_xt(keycode("1").unwrap()), Some(0x02));
        assert_eq!(mac_to_xt(keycode("0").unwrap()), Some(0x0b));
        assert_eq!(mac_to_xt(keycode("enter").unwrap()), Some(0x1c));
        assert_eq!(mac_to_xt(keycode("F1").unwrap()), Some(0x3b));
        assert_eq!(mac_to_xt(keycode("f12").unwrap()), Some(0x58));
    }

    #[test]
    fn names_for_the_guest_tools() {
        assert_eq!(guest_name("Return").as_deref(), Some("enter"));
        assert_eq!(guest_name("cmd").as_deref(), Some("win"));
        assert_eq!(guest_name("F13").as_deref(), Some("f13"));
        assert_eq!(guest_name("S").as_deref(), Some("s"));
        // Keys by position only: no name in Windows' layout.
        assert_eq!(guest_name("["), None);
        assert_eq!(guest_name("hyper"), None);
    }

    #[test]
    fn characters_on_a_us_keyboard() {
        let k = |n| keycode(n).unwrap();
        assert_eq!(us_char('a'), Some((k("a"), false)));
        assert_eq!(us_char('A'), Some((k("a"), true)));
        assert_eq!(us_char('7'), Some((k("7"), false)));
        assert_eq!(us_char('&'), Some((k("7"), true)));
        assert_eq!(us_char('"'), Some((k("'"), true)));
        assert_eq!(us_char('|'), Some((k("\\"), true)));
        assert_eq!(us_char('\n'), Some((k("enter"), false)));
        assert_eq!(us_char(' '), Some((k("space"), false)));
        assert_eq!(us_char('é'), None);
        // Every printable ASCII character has a key.
        assert!((' '..='~').all(|c| us_char(c).is_some()));
    }

    #[test]
    fn reads_chords() {
        assert_eq!(chord("ctrl+shift+esc").unwrap(), [0x3b, 0x38, 0x35]);
        assert_eq!(chord("Win + R").unwrap(), [0x37, 0x0f]);
        assert!(chord("ctrl+").is_err());
        assert!(chord("hyper+x").unwrap_err().contains("hyper"));
    }
}
