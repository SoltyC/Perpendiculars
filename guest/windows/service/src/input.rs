// Copyright 2026 The Perpendiculars Authors
// SPDX-License-Identifier: Apache-2.0

//! Typing, keys and windows for the Mac (the `input` feature), in the
//! signed-in user's session: the agent does this, not the service.
//!
//! Text comes out right whatever the keyboard layout, unlike the engine's
//! keys, which go by position: a character on Windows' current layout is
//! typed as its key (with Shift, or AltGr, as the layout says), and any
//! other as a character (`SendInput` with `KEYEVENTF_UNICODE`). Keys are
//! Windows virtual keys, by name.
//! Windows that run as administrator don't take input from the agent
//! (Windows' rule, UIPI), and `SendInput` does not say so: the agent checks
//! the window with the keyboard first and answers
//! [`perp_proto::INPUT_ELEVATED`].
//!
//! Apps read typed characters (`VK_PACKET`) late, and wrongly when they
//! come in a burst (Notepad turns them into copies of a later one), which
//! is why the layout's keys are used where they can be, and why each
//! stroke goes on its own once the window has taken the one before, with
//! a longer pause after a character.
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

const VK_SHIFT: u16 = 0x10;
const VK_CONTROL: u16 = 0x11;
const VK_ALT: u16 = 0x12;

/// The keys for a character on a keyboard layout, from `VkKeyScanEx`:
/// the virtual key `vk` and the modifiers it needs (`state`: 1 Shift,
/// 2 Ctrl, 4 Alt; Ctrl+Alt is AltGr). `caps_flip`: Caps Lock is on and
/// the character is a letter, so Shift goes the other way. None when the
/// layout needs more than those (Kana and the like).
pub fn layout_stroke(vk: u16, state: u8, caps_flip: bool) -> Option<Vec<KeyEvent>> {
    if state & !0b111 != 0 {
        return None;
    }
    let shift = (state & 1 != 0) != caps_flip;
    let vk_key = |code| Key::Vk {
        code,
        extended: false,
    };
    let modifiers: Vec<Key> = [
        (shift, VK_SHIFT),
        (state & 2 != 0, VK_CONTROL),
        (state & 4 != 0, VK_ALT),
    ]
    .into_iter()
    .filter(|&(on, _)| on)
    .map(|(_, code)| vk_key(code))
    .collect();
    let downs = modifiers.iter().map(|&key| KeyEvent { key, down: true });
    let ups = modifiers
        .iter()
        .rev()
        .map(|&key| KeyEvent { key, down: false });
    let press = [
        KeyEvent {
            key: vk_key(vk),
            down: true,
        },
        KeyEvent {
            key: vk_key(vk),
            down: false,
        },
    ];
    Some(downs.chain(press).chain(ups).collect())
}

/// Splits key events into strokes: one character (both halves of a
/// surrogate pair), or one chord, each ending with every key up again.
pub fn strokes(events: &[KeyEvent]) -> Vec<&[KeyEvent]> {
    let low_surrogate = |e: &KeyEvent| matches!(e.key, Key::Unit(0xDC00..=0xDFFF));
    let mut out = Vec::new();
    let (mut start, mut down) = (0, 0usize);
    for (i, e) in events.iter().enumerate() {
        if e.down {
            down += 1;
        } else {
            down = down.saturating_sub(1);
        }
        let ends = down == 0 && !events.get(i + 1).is_some_and(low_surrogate);
        if ends {
            out.push(&events[start..=i]);
            start = i + 1;
        }
    }
    if start < events.len() {
        out.push(&events[start..]);
    }
    out
}

#[cfg(windows)]
pub use windows::{focus, list_windows, send};

#[cfg(windows)]
mod windows {
    use super::{Key, KeyEvent, layout_stroke, strokes};
    use perp_proto::{INPUT_ELEVATED, WindowsWindow};
    use std::ptr::null_mut;
    use std::time::Duration;
    use windows_sys::Win32::Foundation::{CloseHandle, FALSE, HANDLE, HWND, LPARAM, RECT, TRUE};
    use windows_sys::Win32::Graphics::Dwm::{
        DWMWA_CLOAKED, DWMWA_EXTENDED_FRAME_BOUNDS, DwmGetWindowAttribute,
    };
    use windows_sys::Win32::Security::{
        GetSidSubAuthority, GetSidSubAuthorityCount, GetTokenInformation, TOKEN_MANDATORY_LABEL,
        TOKEN_QUERY, TokenIntegrityLevel,
    };
    use windows_sys::Win32::System::Threading::{
        GetCurrentProcess, OpenProcess, OpenProcessToken, PROCESS_NAME_WIN32,
        PROCESS_QUERY_LIMITED_INFORMATION, QueryFullProcessImageNameW,
    };
    use windows_sys::Win32::UI::Input::KeyboardAndMouse::{
        GetKeyState, GetKeyboardLayout, HKL, INPUT, INPUT_0, INPUT_KEYBOARD, KEYBDINPUT,
        KEYEVENTF_EXTENDEDKEY, KEYEVENTF_KEYUP, KEYEVENTF_UNICODE, SendInput, VK_CAPITAL,
        VkKeyScanExW,
    };
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        EnumWindows, GWL_EXSTYLE, GetForegroundWindow, GetWindowLongPtrW, GetWindowRect,
        GetWindowTextLengthW, GetWindowTextW, GetWindowThreadProcessId, IsIconic, IsWindow,
        IsWindowVisible, SMTO_ABORTIFHUNG, SW_RESTORE, SendMessageTimeoutW, SetForegroundWindow,
        ShowWindow, WM_NULL, WS_EX_NOACTIVATE, WS_EX_TOOLWINDOW,
    };

    /// A pause after each stroke, once the window has taken it.
    const STROKE_GAP: Duration = Duration::from_millis(8);
    /// The pause after a character typed as one (not on the layout): apps
    /// read those late.
    const CHAR_GAP: Duration = Duration::from_millis(80);
    /// The longest wait for a window to take a stroke: a hung one is not
    /// waited for.
    const TAKE_WAIT_MS: u32 = 200;
    /// An unassigned virtual key, pressed inside Alt so that Alt alone
    /// does not open the window's menu or show its key tips.
    const VK_MASK: u16 = 0xE8;
    const VK_MENU: u16 = 0x12;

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

    /// Sends the events to whatever has the keyboard, a stroke at a time.
    pub fn send(events: &[KeyEvent]) -> Result<(), String> {
        if foreground_is_elevated() {
            return Err(INPUT_ELEVATED.into());
        }
        let (layout, caps) = foreground_layout();
        for stroke in strokes(events) {
            if let Some(keys) = on_layout(stroke, layout, caps) {
                send_now(&keys)?;
                wait_taken(STROKE_GAP);
            } else {
                send_now(stroke)?;
                let typed = stroke.iter().any(|e| matches!(e.key, Key::Unit(_)));
                wait_taken(if typed { CHAR_GAP } else { STROKE_GAP });
            }
        }
        Ok(())
    }

    /// The keyboard layout of the window with the keyboard, and whether
    /// Caps Lock is on.
    fn foreground_layout() -> (HKL, bool) {
        // SAFETY: plain window and keyboard queries.
        unsafe {
            let thread = GetWindowThreadProcessId(GetForegroundWindow(), null_mut());
            let caps = GetKeyState(i32::from(VK_CAPITAL)) & 1 != 0;
            (GetKeyboardLayout(thread), caps)
        }
    }

    /// A typed character as the keys that make it on `layout`, if it has
    /// them.
    fn on_layout(stroke: &[KeyEvent], layout: HKL, caps: bool) -> Option<Vec<KeyEvent>> {
        let [
            KeyEvent {
                key: Key::Unit(unit),
                down: true,
            },
            KeyEvent { down: false, .. },
        ] = stroke
        else {
            return None;
        };
        let c = char::from_u32(u32::from(*unit))?;
        // SAFETY: a plain keyboard query.
        let scan = unsafe { VkKeyScanExW(*unit, layout) };
        if scan == -1 {
            return None;
        }
        let (vk, state) = ((scan as u16) & 0xFF, ((scan as u16) >> 8) as u8);
        layout_stroke(vk, state, caps && (c.is_lowercase() || c.is_uppercase()))
    }

    fn send_now(events: &[KeyEvent]) -> Result<(), String> {
        let inputs: Vec<INPUT> = events.iter().map(input).collect();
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
                "Windows did not take the input: the sign-in or lock screen has the keyboard"
                    .into(),
            );
        }
        Ok(())
    }

    /// Waits until the window with the keyboard has read what was sent:
    /// it answers a message only between reading others. Twice, as the
    /// first answer can come just before it reads the input.
    fn wait_taken(gap: Duration) {
        // SAFETY: plain window calls; the answer goes to a local.
        unsafe {
            let hwnd = GetForegroundWindow();
            if !hwnd.is_null() {
                let mut answer = 0usize;
                for _ in 0..2 {
                    SendMessageTimeoutW(
                        hwnd,
                        WM_NULL,
                        0,
                        0,
                        SMTO_ABORTIFHUNG,
                        TAKE_WAIT_MS,
                        &mut answer,
                    );
                }
            }
        }
        std::thread::sleep(gap);
    }

    /// A process's integrity level (the last part of its label's SID:
    /// 0x2000 medium, 0x3000 high...). None when Windows won't say, as for
    /// an administrator's process.
    fn integrity(process: HANDLE) -> Option<u32> {
        // SAFETY: the token is checked and closed; the buffer is aligned
        // for TOKEN_MANDATORY_LABEL and its size passed in; the SID it
        // points to lives in the buffer.
        unsafe {
            let mut token: HANDLE = null_mut();
            if OpenProcessToken(process, TOKEN_QUERY, &mut token) == 0 {
                return None;
            }
            let mut buf = [0u64; 16];
            let mut len = 0u32;
            let ok = GetTokenInformation(
                token,
                TokenIntegrityLevel,
                buf.as_mut_ptr().cast(),
                std::mem::size_of_val(&buf) as u32,
                &mut len,
            );
            CloseHandle(token);
            if ok == 0 {
                return None;
            }
            let sid = (*buf.as_ptr().cast::<TOKEN_MANDATORY_LABEL>()).Label.Sid;
            let count = u32::from(*GetSidSubAuthorityCount(sid));
            (count > 0).then(|| *GetSidSubAuthority(sid, count - 1))
        }
    }

    /// Whether the window with the keyboard runs above the agent (as
    /// administrator): Windows drops input sent to it without a word.
    fn foreground_is_elevated() -> bool {
        // SAFETY: plain window and process queries; the handle is closed.
        unsafe {
            let hwnd = GetForegroundWindow();
            if hwnd.is_null() {
                return false;
            }
            let Some(own) = integrity(GetCurrentProcess()) else {
                return false;
            };
            let mut pid = 0;
            GetWindowThreadProcessId(hwnd, &mut pid);
            let process = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, FALSE, pid);
            if process.is_null() {
                return true;
            }
            let theirs = integrity(process);
            CloseHandle(process);
            theirs.is_none_or(|level| level > own)
        }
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
                // Windows that cannot take the keyboard (WinUI's popups,
                // Notepad's key tips) are not ones to list.
                visible && ex as u32 & (WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE) == 0 && !cloaked(h)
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
            // it sent itself: tap Alt first, around an unassigned key so
            // the window does not take it for its menu (or key tips).
            let key = |code, down| KeyEvent {
                key: Key::Vk {
                    code,
                    extended: false,
                },
                down,
            };
            let _ = send_now(&[
                key(VK_MENU, true),
                key(VK_MASK, true),
                key(VK_MASK, false),
                key(VK_MENU, false),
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

    #[test]
    fn strokes_are_whole_characters_and_whole_chords() {
        // Each character on its own, an emoji's two units together.
        let ev = text("a😀\n");
        let got: Vec<usize> = strokes(&ev).iter().map(|s| s.len()).collect();
        assert_eq!(got, [2, 4, 2]);
        assert_eq!(strokes(&ev).concat(), ev);
        // A chord goes as one: Ctrl stays down around S.
        let ev = chord(&keys(&["ctrl", "s"])).unwrap();
        assert_eq!(strokes(&ev), [&ev[..]]);
        assert!(strokes(&[]).is_empty());
    }

    #[test]
    fn layout_keys_press_their_modifiers_around_the_key() {
        let vk = |code| Key::Vk {
            code,
            extended: false,
        };
        let (shift, ctrl, alt, a) = (vk(0x10), vk(0x11), vk(0x12), vk(0x41));
        let ev = |key, down| KeyEvent { key, down };
        // VkKeyScanEx: 'a' is A; 'A' is Shift+A; AltGr is Ctrl+Alt.
        assert_eq!(
            layout_stroke(0x41, 0, false),
            Some(vec![ev(a, true), ev(a, false)])
        );
        assert_eq!(
            layout_stroke(0x41, 1, false),
            Some(vec![
                ev(shift, true),
                ev(a, true),
                ev(a, false),
                ev(shift, false)
            ])
        );
        assert_eq!(
            layout_stroke(0x45, 6, false).unwrap(),
            [
                ev(ctrl, true),
                ev(alt, true),
                ev(vk(0x45), true),
                ev(vk(0x45), false),
                ev(alt, false),
                ev(ctrl, false),
            ]
        );
        // With Caps Lock on, a letter's Shift is the other way round.
        assert_eq!(
            layout_stroke(0x41, 1, true),
            Some(vec![ev(a, true), ev(a, false)])
        );
        assert_eq!(layout_stroke(0x41, 0, true).unwrap().len(), 4);
        // Kana, OEM-specific and other states: typed as characters instead.
        assert_eq!(layout_stroke(0x41, 8, false), None);
    }
}
