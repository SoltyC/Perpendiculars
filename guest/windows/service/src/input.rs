// Copyright 2026 The Perpendiculars Authors
// SPDX-License-Identifier: Apache-2.0

//! Typing, keys and windows for the Mac (the `input` feature), in the
//! signed-in user's session: the agent does this, not the service.
//!
//! Text is typed as characters (`SendInput` with `KEYEVENTF_UNICODE`), so
//! it comes out right whatever the keyboard layout, unlike the engine's
//! keys, which go by position. Keys are Windows virtual keys, by name.
//! Windows that run as administrator don't take input from the agent
//! (Windows' rule), and say so through `SendInput`.
//!
//! What turns text and names into key events is plain Rust, tested on any
//! OS; only sending them, and the windows, need Windows.

use perp_proto::is_key_name;

/// The most keys pressed together.
pub const MAX_CHORD: usize = 6;

/// One key, as `SendInput` takes it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Key {
    /// A UTF-16 code unit, typed as a character.
    Unit(u16),
    /// A virtual key; `extended` for the keys an enhanced keyboard added
    /// (arrows, Home, Delete, the Windows key...).
    Vk { code: u16, extended: bool },
}

/// A key going down or coming up.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct KeyEvent {
    pub key: Key,
    pub down: bool,
}

const VK_RETURN: u16 = 0x0D;
const VK_TAB: u16 = 0x09;

/// The virtual key for a [`perp_proto::KEY_NAMES`] name, a letter, a digit
/// or F1–F24.
pub fn virtual_key(name: &str) -> Option<Key> {
    let vk = |code| {
        Some(Key::Vk {
            code,
            extended: false,
        })
    };
    let ext = |code| {
        Some(Key::Vk {
            code,
            extended: true,
        })
    };
    match name {
        "ctrl" => vk(0x11),
        "shift" => vk(0x10),
        "alt" => vk(0x12),
        "win" => ext(0x5B),
        "enter" => vk(VK_RETURN),
        "esc" => vk(0x1B),
        "tab" => vk(VK_TAB),
        "space" => vk(0x20),
        "backspace" => vk(0x08),
        "delete" => ext(0x2E),
        "insert" => ext(0x2D),
        "home" => ext(0x24),
        "end" => ext(0x23),
        "pageup" => ext(0x21),
        "pagedown" => ext(0x22),
        "up" => ext(0x26),
        "down" => ext(0x28),
        "left" => ext(0x25),
        "right" => ext(0x27),
        "capslock" => vk(0x14),
        "printscreen" => ext(0x2C),
        "menu" => ext(0x5D),
        "volumeup" => ext(0xAF),
        "volumedown" => ext(0xAE),
        "volumemute" => ext(0xAD),
        _ if !is_key_name(name) => None,
        // A letter or a digit: its virtual key is its capital's code.
        _ if name.len() == 1 => vk(u16::from(name.as_bytes()[0].to_ascii_uppercase())),
        // F1 is 0x70.
        _ => name[1..].parse::<u16>().ok().and_then(|n| vk(0x6F + n)),
    }
}

/// The events for pressing `keys` together: each down in order, then each
/// up in reverse.
pub fn chord(keys: &[String]) -> Result<Vec<KeyEvent>, String> {
    if keys.is_empty() {
        return Err("no keys".into());
    }
    if keys.len() > MAX_CHORD {
        return Err(format!("at most {MAX_CHORD} keys at once"));
    }
    let keys = keys
        .iter()
        .map(|k| {
            virtual_key(&k.to_ascii_lowercase()).ok_or_else(|| format!("no key called \"{k}\""))
        })
        .collect::<Result<Vec<_>, _>>()?;
    let downs = keys.iter().map(|&key| KeyEvent { key, down: true });
    let ups = keys.iter().rev().map(|&key| KeyEvent { key, down: false });
    Ok(downs.chain(ups).collect())
}

/// The events for typing `text`: each character down and up; a line
/// break (`\n`, `\r\n` or `\r`) presses Enter and a tab Tab, as typing
/// them would.
pub fn text(text: &str) -> Vec<KeyEvent> {
    let mut out = Vec::new();
    let mut press = |key| {
        out.push(KeyEvent { key, down: true });
        out.push(KeyEvent { key, down: false });
    };
    let mut chars = text.chars().peekable();
    while let Some(c) = chars.next() {
        match c {
            '\r' | '\n' => {
                if c == '\r' && chars.peek() == Some(&'\n') {
                    chars.next();
                }
                press(Key::Vk {
                    code: VK_RETURN,
                    extended: false,
                });
            }
            '\t' => press(Key::Vk {
                code: VK_TAB,
                extended: false,
            }),
            _ => {
                let mut units = [0u16; 2];
                for &unit in c.encode_utf16(&mut units).iter() {
                    press(Key::Unit(unit));
                }
            }
        }
    }
    out
}

#[cfg(windows)]
pub use windows::{focus, list_windows, send};

#[cfg(windows)]
mod windows {
    use super::{Key, KeyEvent};
    use perp_proto::WindowsWindow;
    use std::time::Duration;
    use windows_sys::Win32::Foundation::{CloseHandle, FALSE, HWND, LPARAM, RECT, TRUE};
    use windows_sys::Win32::Graphics::Dwm::{
        DWMWA_CLOAKED, DWMWA_EXTENDED_FRAME_BOUNDS, DwmGetWindowAttribute,
    };
    use windows_sys::Win32::System::Threading::{
        OpenProcess, PROCESS_NAME_WIN32, PROCESS_QUERY_LIMITED_INFORMATION,
        QueryFullProcessImageNameW,
    };
    use windows_sys::Win32::UI::Input::KeyboardAndMouse::{
        INPUT, INPUT_0, INPUT_KEYBOARD, KEYBDINPUT, KEYEVENTF_EXTENDEDKEY, KEYEVENTF_KEYUP,
        KEYEVENTF_UNICODE, SendInput,
    };
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        EnumWindows, GWL_EXSTYLE, GetForegroundWindow, GetWindowLongPtrW, GetWindowRect,
        GetWindowTextLengthW, GetWindowTextW, GetWindowThreadProcessId, IsIconic, IsWindow,
        IsWindowVisible, SW_RESTORE, SetForegroundWindow, ShowWindow, WS_EX_TOOLWINDOW,
    };

    /// How many events go to `SendInput` at once: Windows can drop input
    /// when an app is slow to take a long burst.
    const BATCH: usize = 64;

    fn input(e: &KeyEvent) -> INPUT {
        let up = if e.down { 0 } else { KEYEVENTF_KEYUP };
        let (vk, scan, flags) = match e.key {
            Key::Unit(unit) => (0, unit, KEYEVENTF_UNICODE | up),
            Key::Vk { code, extended } => {
                let ext = if extended { KEYEVENTF_EXTENDEDKEY } else { 0 };
                (code, 0, ext | up)
            }
        };
        INPUT {
            r#type: INPUT_KEYBOARD,
            Anonymous: INPUT_0 {
                ki: KEYBDINPUT {
                    wVk: vk,
                    wScan: scan,
                    dwFlags: flags,
                    time: 0,
                    dwExtraInfo: 0,
                },
            },
        }
    }

    /// Sends the events to whatever has the keyboard.
    pub fn send(events: &[KeyEvent]) -> Result<(), String> {
        for batch in events.chunks(BATCH) {
            let inputs: Vec<INPUT> = batch.iter().map(input).collect();
            // SAFETY: a valid array of INPUT structures and its length.
            let sent = unsafe {
                SendInput(
                    inputs.len() as u32,
                    inputs.as_ptr(),
                    std::mem::size_of::<INPUT>() as i32,
                )
            };
            if sent as usize != inputs.len() {
                return Err(
                    "Windows did not take the input: a window running as administrator, \
                     or the sign-in or lock screen, has the keyboard"
                        .into(),
                );
            }
            if events.len() > BATCH {
                std::thread::sleep(Duration::from_millis(10));
            }
        }
        Ok(())
    }

    fn title(hwnd: HWND) -> String {
        // SAFETY: plain window queries with a buffer of the given size.
        unsafe {
            let len = GetWindowTextLengthW(hwnd);
            if len <= 0 {
                return String::new();
            }
            let mut buf = vec![0u16; len as usize + 1];
            let n = GetWindowTextW(hwnd, buf.as_mut_ptr(), buf.len() as i32);
            String::from_utf16_lossy(&buf[..n.max(0) as usize])
        }
    }

    fn process(pid: u32) -> String {
        // SAFETY: the handle is checked and closed; the buffer's size is
        // passed in and out.
        unsafe {
            let h = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, FALSE, pid);
            if h.is_null() {
                return String::new();
            }
            let mut buf = [0u16; 1024];
            let mut len = buf.len() as u32;
            let ok = QueryFullProcessImageNameW(h, PROCESS_NAME_WIN32, buf.as_mut_ptr(), &mut len);
            CloseHandle(h);
            if ok == 0 {
                return String::new();
            }
            let path = String::from_utf16_lossy(&buf[..len as usize]);
            path.rsplit('\\').next().unwrap_or_default().to_string()
        }
    }

    /// Whether Windows hides it though it says it is visible (suspended
    /// Store apps, windows on other virtual desktops).
    fn cloaked(hwnd: HWND) -> bool {
        let mut cloaked: u32 = 0;
        // SAFETY: a u32 out-parameter of the size given.
        let hr = unsafe {
            DwmGetWindowAttribute(
                hwnd,
                DWMWA_CLOAKED as u32,
                (&mut cloaked as *mut u32).cast(),
                std::mem::size_of::<u32>() as u32,
            )
        };
        hr == 0 && cloaked != 0
    }

    /// Where the window is as you see it (without its invisible resize
    /// borders), in the screen's pixels.
    fn bounds(hwnd: HWND) -> RECT {
        let mut r = RECT {
            left: 0,
            top: 0,
            right: 0,
            bottom: 0,
        };
        // SAFETY: a RECT out-parameter of the size given.
        let hr = unsafe {
            DwmGetWindowAttribute(
                hwnd,
                DWMWA_EXTENDED_FRAME_BOUNDS as u32,
                (&mut r as *mut RECT).cast(),
                std::mem::size_of::<RECT>() as u32,
            )
        };
        if hr != 0 {
            // SAFETY: as above.
            unsafe { GetWindowRect(hwnd, &mut r) };
        }
        r
    }

    unsafe extern "system" fn collect(hwnd: HWND, data: LPARAM) -> i32 {
        // SAFETY: `data` is the Vec that list_windows passed.
        let list = unsafe { &mut *(data as *mut Vec<HWND>) };
        list.push(hwnd);
        TRUE
    }

    /// The windows a person would see on the desktop, front to back.
    pub fn list_windows() -> Vec<WindowsWindow> {
        let mut all: Vec<HWND> = Vec::new();
        // SAFETY: the callback only pushes to the Vec, which outlives the
        // call.
        unsafe { EnumWindows(Some(collect), &mut all as *mut Vec<HWND> as LPARAM) };
        // SAFETY: plain window query.
        let foreground = unsafe { GetForegroundWindow() };
        all.into_iter()
            .filter(|&h| {
                // SAFETY: plain window queries.
                let (visible, ex) =
                    unsafe { (IsWindowVisible(h) != 0, GetWindowLongPtrW(h, GWL_EXSTYLE)) };
                visible && ex as u32 & WS_EX_TOOLWINDOW == 0 && !cloaked(h)
            })
            .filter_map(|h| {
                let title = title(h);
                if title.is_empty() {
                    return None;
                }
                let mut pid = 0;
                // SAFETY: plain window queries.
                let minimized = unsafe {
                    GetWindowThreadProcessId(h, &mut pid);
                    IsIconic(h) != 0
                };
                let r = bounds(h);
                Some(WindowsWindow {
                    handle: h as usize as u64,
                    title,
                    process: process(pid),
                    pid,
                    x: r.left,
                    y: r.top,
                    width: (r.right - r.left).max(0) as u32,
                    height: (r.bottom - r.top).max(0) as u32,
                    focused: h == foreground,
                    minimized,
                })
            })
            .collect()
    }

    /// Brings the window to the front with the keyboard.
    pub fn focus(handle: u64) -> Result<(), String> {
        let hwnd = handle as usize as HWND;
        // SAFETY: Windows checks the handle; the rest are plain window
        // calls.
        unsafe {
            if IsWindow(hwnd) == 0 {
                return Err("no such window (it may have closed)".into());
            }
            if IsIconic(hwnd) != 0 {
                ShowWindow(hwnd, SW_RESTORE);
            }
            // Windows lets a program take the foreground only after input
            // it sent itself: tap Alt first.
            let alt = super::Key::Vk {
                code: 0x12,
                extended: false,
            };
            let _ = send(&[
                KeyEvent {
                    key: alt,
                    down: true,
                },
                KeyEvent {
                    key: alt,
                    down: false,
                },
            ]);
            SetForegroundWindow(hwnd);
        }
        for _ in 0..20 {
            // SAFETY: plain window query.
            if unsafe { GetForegroundWindow() } == hwnd {
                return Ok(());
            }
            std::thread::sleep(Duration::from_millis(25));
        }
        Err("Windows did not bring the window forward".into())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn keys(list: &[&str]) -> Vec<String> {
        list.iter().map(|s| s.to_string()).collect()
    }

    #[test]
    fn names_are_virtual_keys() {
        let code = |n| match virtual_key(n) {
            Some(Key::Vk { code, .. }) => code,
            other => panic!("{n}: {other:?}"),
        };
        assert_eq!(code("a"), 0x41);
        assert_eq!(code("z"), 0x5A);
        assert_eq!(code("0"), 0x30);
        assert_eq!(code("f1"), 0x70);
        assert_eq!(code("f24"), 0x87);
        assert_eq!(code("esc"), 0x1B);
        assert_eq!(
            virtual_key("left"),
            Some(Key::Vk {
                code: 0x25,
                extended: true
            })
        );
        assert_eq!(virtual_key("f25"), None);
        assert_eq!(virtual_key("hyper"), None);
        // Every name the protocol lists has a key.
        for name in perp_proto::KEY_NAMES {
            assert!(virtual_key(name).is_some(), "{name}");
        }
    }

    #[test]
    fn chords_press_in_order_and_let_go_in_reverse() {
        let ev = chord(&keys(&["Ctrl", "shift", "esc"])).unwrap();
        let codes: Vec<(u16, bool)> = ev
            .iter()
            .map(|e| match e.key {
                Key::Vk { code, .. } => (code, e.down),
                Key::Unit(_) => panic!(),
            })
            .collect();
        assert_eq!(
            codes,
            [
                (0x11, true),
                (0x10, true),
                (0x1B, true),
                (0x1B, false),
                (0x10, false),
                (0x11, false)
            ]
        );
        assert!(chord(&[]).is_err());
        assert!(
            chord(&keys(&["ctrl", "nope"]))
                .unwrap_err()
                .contains("nope")
        );
        assert!(chord(&keys(&["a", "b", "c", "d", "e", "f", "g"])).is_err());
    }

    #[test]
    fn text_is_characters_with_enter_and_tab() {
        let ev = text("aé\r\n€😀\tb\r");
        let units: Vec<Key> = ev.iter().filter(|e| e.down).map(|e| e.key).collect();
        let enter = Key::Vk {
            code: 0x0D,
            extended: false,
        };
        let tab = Key::Vk {
            code: 0x09,
            extended: false,
        };
        assert_eq!(
            units,
            [
                Key::Unit('a' as u16),
                Key::Unit(0xE9),
                enter,
                Key::Unit(0x20AC),
                // An emoji is two UTF-16 units, each typed.
                Key::Unit(0xD83D),
                Key::Unit(0xDE00),
                tab,
                Key::Unit('b' as u16),
                enter,
            ]
        );
        // Each key down is followed by its up.
        for pair in ev.chunks(2) {
            assert!(pair[0].down && !pair[1].down && pair[0].key == pair[1].key);
        }
        assert!(text("").is_empty());
    }
}
