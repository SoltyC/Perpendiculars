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

    /// Reads new console output; true if `needle` (lower case) appeared in it.
    /// A match is consumed, so the same prompt is reported once.
    pub fn poll(&mut self, needle: &str) -> bool {
        let Ok(mut f) = File::open(&self.path) else {
            return false;
        };
        let len = f.metadata().map(|m| m.len()).unwrap_or(0);
        if len < self.offset {
            self.offset = 0; // log was truncated
        }
        if len == self.offset || f.seek(SeekFrom::Start(self.offset)).is_err() {
            return false;
        }
        let mut bytes = Vec::new();
        if f.take(256 * 1024).read_to_end(&mut bytes).is_err() {
            return false;
        }
        self.offset += bytes.len() as u64;
        self.window.push_str(&clean(&bytes));
        let found = self.window.find(needle).map(|i| i + needle.len());
        match found {
            Some(end) => {
                self.window.drain(..end);
                true
            }
            None => {
                // Keep just enough to match a needle split across reads.
                let keep = needle.len().saturating_sub(1);
                if self.window.len() > keep {
                    let mut cut = self.window.len() - keep;
                    while !self.window.is_char_boundary(cut) {
                        cut -= 1;
                    }
                    self.window.drain(..cut);
                }
                false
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
            !w.poll(INSTALLER_PROMPT),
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
        assert!(!w.poll(INSTALLER_PROMPT));
        write!(f, "ot from CD \x1b[1mor DVD..").unwrap();
        f.flush().unwrap();
        assert!(w.poll(INSTALLER_PROMPT));
        assert!(!w.poll(INSTALLER_PROMPT), "a prompt is reported once");
    }

    #[test]
    fn missing_file_is_quiet() {
        let mut w = ConsoleWatcher::new("/nonexistent/serial.log".into());
        assert!(!w.poll(INSTALLER_PROMPT));
    }
}
