// Copyright 2026 The Perpendiculars Authors
// SPDX-License-Identifier: Apache-2.0

//! Watches the VM's serial console log for text.
//!
//! The UEFI firmware mirrors its text console to the serial port, so the
//! Windows installer's "Press any key to boot from CD or DVD" prompt shows up
//! in `logs/serial.log`. The engine presses a key only when it sees that
//! prompt, instead of pressing keys blindly (which would click around in
//! the firmware's setup menu if the disc did not boot).

use std::fs::File;
use std::io::{Read, Seek, SeekFrom};
use std::path::PathBuf;

pub const INSTALLER_PROMPT: &str = "press any key to boot from cd";

/// The firmware starting a boot option. On the first boot the empty disk
/// fails to load, so the first option started is the installer disc.
/// Windows 11 ARM64's loader draws its prompt on the screen only, not on
/// the serial console (seen on an M4), so this line is the cue instead.
pub const DISC_BOOT_STARTED: &str = "bdsdxe: starting boot";

pub struct ConsoleWatcher {
    path: PathBuf,
    offset: u64,
    /// Recent console text, lower-cased with escape sequences removed.
    window: String,
}

impl ConsoleWatcher {
    /// Starts watching from the current end of the file, so text from
    /// earlier runs of the VM is ignored.
    pub fn new(path: PathBuf) -> Self {
        let offset = std::fs::metadata(&path).map(|m| m.len()).unwrap_or(0);
        Self {
            path,
            offset,
            window: String::new(),
        }
    }

    /// Reads new console output and returns the first of `needles` (lower
    /// case) that appeared in it. A match is consumed, so the same text is
    /// reported once.
    pub fn poll_any<'a>(&mut self, needles: &[&'a str]) -> Option<&'a str> {
        let mut f = File::open(&self.path).ok()?;
        let len = f.metadata().map(|m| m.len()).unwrap_or(0);
        if len < self.offset {
            self.offset = 0; // log was truncated
        }
        if len == self.offset || f.seek(SeekFrom::Start(self.offset)).is_err() {
            return None;
        }
        let mut bytes = Vec::new();
        if f.take(256 * 1024).read_to_end(&mut bytes).is_err() {
            return None;
        }
        self.offset += bytes.len() as u64;
        self.window.push_str(&clean(&bytes));
        let found = needles
            .iter()
            .filter_map(|n| self.window.find(n).map(|i| (i, *n)))
            .min_by_key(|(i, _)| *i);
        match found {
            Some((i, needle)) => {
                self.window.drain(..i + needle.len());
                Some(needle)
            }
            None => {
                // Keep just enough to match a needle split across reads.
                let longest = needles.iter().map(|n| n.len()).max().unwrap_or(0);
                let keep = longest.saturating_sub(1);
                if self.window.len() > keep {
                    let mut cut = self.window.len() - keep;
                    while !self.window.is_char_boundary(cut) {
                        cut -= 1;
                    }
                    self.window.drain(..cut);
                }
                None
            }
        }
    }
}

/// Lower-cases text and drops ANSI escape sequences and control characters.
fn clean(bytes: &[u8]) -> String {
    let text = String::from_utf8_lossy(bytes);
    let mut out = String::with_capacity(text.len());
    let mut chars = text.chars().peekable();
    while let Some(c) = chars.next() {
        if c == '\u{1b}' {
            // CSI: ESC [ params final-byte
            if chars.peek() == Some(&'[') {
                chars.next();
                for d in chars.by_ref() {
                    if ('@'..='~').contains(&d) {
                        break;
                    }
                }
            }
        } else if !c.is_control() {
            out.extend(c.to_lowercase());
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;

    #[test]
    fn finds_prompt_across_writes_and_escapes() {
        let tmp = tempfile::tempdir().unwrap();
        let path = tmp.path().join("serial.log");
        std::fs::write(&path, "old run: Press any key to boot from CD or DVD\r\n").unwrap();
        let mut w = ConsoleWatcher::new(path.clone());
        assert!(
            w.poll_any(&[INSTALLER_PROMPT]).is_none(),
            "text from before the watcher started is ignored"
        );

        let mut f = std::fs::OpenOptions::new()
            .append(true)
            .open(&path)
            .unwrap();
        write!(
            f,
            "\x1b[0m\x1b[37;40mUEFI firmware...\r\nPress any key to bo"
        )
        .unwrap();
        f.flush().unwrap();
        assert!(w.poll_any(&[INSTALLER_PROMPT]).is_none());
        write!(f, "ot from CD \x1b[1mor DVD..").unwrap();
        f.flush().unwrap();
        assert!(w.poll_any(&[INSTALLER_PROMPT]).is_some());
        assert!(
            w.poll_any(&[INSTALLER_PROMPT]).is_none(),
            "a prompt is reported once"
        );
    }

    #[test]
    fn reports_which_text_appeared() {
        let tmp = tempfile::tempdir().unwrap();
        let path = tmp.path().join("serial.log");
        std::fs::write(&path, "").unwrap();
        let mut w = ConsoleWatcher::new(path.clone());
        let needles = [INSTALLER_PROMPT, DISC_BOOT_STARTED];

        // As the firmware logs it on an M4, just before Windows' loader
        // shows its prompt on the screen only.
        std::fs::write(
            &path,
            "BdsDxe: failed to load Boot0002 \"UEFI QEMU NVMe Ctrl PERP1\" from PciRoot(0x0): Not Found\r\n\
             BdsDxe: starting Boot0001 \"UEFI QEMU QEMU USB HARDDRIVE 1-0000:00:02.0-3\" from PciRoot(0x0)/Pci(0x2,0x0)/USB(0x2,0x0)\r\n",
        )
        .unwrap();
        assert_eq!(w.poll_any(&needles), Some(DISC_BOOT_STARTED));
        assert_eq!(w.poll_any(&needles), None, "reported once");
    }

    #[test]
    fn missing_file_is_quiet() {
        let mut w = ConsoleWatcher::new("/nonexistent/serial.log".into());
        assert!(w.poll_any(&[INSTALLER_PROMPT]).is_none());
    }
}
