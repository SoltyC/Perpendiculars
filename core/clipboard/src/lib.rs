// Copyright 2026 The Perpendiculars Authors
// SPDX-License-Identifier: Apache-2.0

//! Clipboard sharing between the Mac and Windows.
//!
//! Both sides run the same [`ClipSync`] against their own clipboard:
//!
//! 1. A side notices its clipboard changed (the clipboard's change counter
//!    moved), reads what it holds and sends `ClipboardGrab` with the formats.
//! 2. The other side asks for every format at once (`ClipboardRequest`)
//!    and, when all the `ClipboardData` replies are in, writes them to its
//!    own clipboard.
//! 3. That write moves the receiver's change counter too; the receiver
//!    notes the new value so it does not announce the data straight back.
//!
//! When the two sides connect, only the Mac announces what its clipboard
//! holds: if both did, each would overwrite the other and they would end up
//! swapped.
//!
//! Text is UTF-8 with `\n` line ends; HTML is a UTF-8 fragment; RTF and PNG
//! are passed as they are. Converting to and from each OS's own clipboard
//! formats is the job of the [`LocalClipboard`] implementation.

use std::collections::{BTreeMap, BTreeSet};

use perp_proto::{ClipFormat, Message, Role};

/// Clipboard contents by format.
pub type ClipData = BTreeMap<ClipFormat, Vec<u8>>;

/// Largest clipboard (all formats together) that is shared. Formats are
/// dropped, richest first, to stay under it.
pub const MAX_TOTAL: usize = 32 * 1024 * 1024;

/// One side's own clipboard.
pub trait LocalClipboard {
    /// A number that changes whenever the clipboard's contents change
    /// (`NSPasteboard.changeCount`, `GetClipboardSequenceNumber`). `None`
    /// if the clipboard cannot be reached right now.
    fn change_count(&mut self) -> Option<u64>;
    /// Everything the clipboard holds in formats we share.
    fn read(&mut self) -> Result<ClipData, String>;
    /// Replaces the clipboard's contents with `data`.
    fn write(&mut self, data: &ClipData) -> Result<(), String>;
}

/// A message to send to the other side.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Outgoing {
    pub message: Message,
    pub payload: Vec<u8>,
}

impl Outgoing {
    fn new(message: Message) -> Self {
        Self {
            message,
            payload: Vec::new(),
        }
    }
}

/// True for the messages [`ClipSync::handle`] deals with.
pub fn is_clipboard_message(message: &Message) -> bool {
    matches!(
        message,
        Message::ClipboardGrab { .. }
            | Message::ClipboardRequest { .. }
            | Message::ClipboardData { .. }
            | Message::ClipboardRelease { .. }
    )
}

struct Pending {
    serial: u64,
    waiting: BTreeSet<ClipFormat>,
    got: ClipData,
}

pub struct ClipSync {
    announce_on_connect: bool,
    started: bool,
    last_seen: Option<u64>,
    /// Serial of our latest grab.
    serial: u64,
    /// What we announced, kept until the other side asks for it.
    offered: Option<(u64, ClipData)>,
    /// What the other side announced and we are fetching.
    incoming: Option<Pending>,
    max_total: usize,
}

impl ClipSync {
    /// The host (Mac) announces its clipboard when the sides connect; the
    /// guest does not.
    pub fn new(role: Role) -> Self {
        Self {
            announce_on_connect: role == Role::Host,
            started: false,
            last_seen: None,
            serial: 0,
            offered: None,
            incoming: None,
            max_total: MAX_TOTAL,
        }
    }

    pub fn with_max_total(mut self, max_total: usize) -> Self {
        self.max_total = max_total;
        self
    }

    /// Forget everything about the other side (it reconnected).
    pub fn reset(&mut self) {
        self.started = false;
        self.offered = None;
        self.incoming = None;
    }

    /// Call often (a few times a second): announces local changes.
    pub fn poll(&mut self, clipboard: &mut dyn LocalClipboard) -> Vec<Outgoing> {
        let Some(count) = clipboard.change_count() else {
            return Vec::new();
        };
        if !self.started {
            self.started = true;
            self.last_seen = Some(count);
            if !self.announce_on_connect {
                return Vec::new();
            }
        } else if self.last_seen == Some(count) {
            return Vec::new();
        }
        self.last_seen = Some(count);
        let Ok(data) = clipboard.read() else {
            return Vec::new();
        };
        let data = fit(data, self.max_total);
        if data.is_empty() {
            return Vec::new();
        }
        self.serial += 1;
        let formats = data.keys().copied().collect();
        self.offered = Some((self.serial, data));
        vec![Outgoing::new(Message::ClipboardGrab {
            serial: self.serial,
            formats,
        })]
    }

    /// Handles a clipboard message from the other side.
    pub fn handle(
        &mut self,
        clipboard: &mut dyn LocalClipboard,
        message: &Message,
        payload: &[u8],
    ) -> Vec<Outgoing> {
        match message {
            Message::ClipboardGrab { serial, formats } => {
                // Their copy is newer than anything we offered.
                self.offered = None;
                let waiting: BTreeSet<ClipFormat> = formats.iter().copied().collect();
                let requests = waiting
                    .iter()
                    .map(|&format| {
                        Outgoing::new(Message::ClipboardRequest {
                            serial: *serial,
                            format,
                        })
                    })
                    .collect();
                self.incoming = (!waiting.is_empty()).then(|| Pending {
                    serial: *serial,
                    waiting,
                    got: ClipData::new(),
                });
                requests
            }
            Message::ClipboardRequest { serial, format } => {
                let payload = match &self.offered {
                    Some((s, data)) if s == serial => data.get(format).cloned().unwrap_or_default(),
                    _ => Vec::new(),
                };
                vec![Outgoing {
                    message: Message::ClipboardData {
                        serial: *serial,
                        format: *format,
                    },
                    payload,
                }]
            }
            Message::ClipboardData { serial, format } => {
                let Some(pending) = self.incoming.as_mut().filter(|p| p.serial == *serial) else {
                    return Vec::new(); // stale
                };
                if !pending.waiting.remove(format) {
                    return Vec::new();
                }
                if !payload.is_empty() {
                    pending.got.insert(*format, payload.to_vec());
                }
                if pending.waiting.is_empty() {
                    let got = std::mem::take(&mut pending.got);
                    self.incoming = None;
                    if !got.is_empty() && clipboard.write(&got).is_ok() {
                        // Our own write: don't announce it back.
                        self.started = true;
                        self.last_seen = clipboard.change_count();
                    }
                }
                Vec::new()
            }
            // An emptied clipboard elsewhere leaves ours alone.
            _ => Vec::new(),
        }
    }
}

/// Drops formats, richest first, until the total fits.
fn fit(mut data: ClipData, max_total: usize) -> ClipData {
    // Highest-ordered formats (PNG, then RTF, ...) go first.
    while data.values().map(Vec::len).sum::<usize>() > max_total {
        let Some(&richest) = data.keys().next_back() else {
            break;
        };
        data.remove(&richest);
    }
    data
}

/// Turns `\r\n` (and lone `\r`) into `\n`.
pub fn to_lf(text: &str) -> String {
    text.replace("\r\n", "\n").replace('\r', "\n")
}

/// Turns line ends into `\r\n`.
pub fn to_crlf(text: &str) -> String {
    to_lf(text).replace('\n', "\r\n")
}

/// The part of an HTML document inside `<body>`, or the whole text when it
/// has no body element. Browsers on the Mac put whole documents on the
/// pasteboard; the protocol carries fragments.
pub fn html_fragment(html: &str) -> &str {
    let lower = html.to_ascii_lowercase();
    let Some(open) = lower.find("<body") else {
        return html;
    };
    let Some(start) = lower[open..].find('>').map(|i| open + i + 1) else {
        return html;
    };
    let end = lower
        .rfind("</body>")
        .filter(|&e| e >= start)
        .unwrap_or(html.len());
    &html[start..end]
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A clipboard in memory, with a change counter like the real ones.
    #[derive(Default)]
    struct Fake {
        count: u64,
        data: ClipData,
        writes: usize,
    }

    impl Fake {
        fn copy(&mut self, format: ClipFormat, bytes: &[u8]) {
            self.data = ClipData::from([(format, bytes.to_vec())]);
            self.count += 1;
        }
    }

    impl LocalClipboard for Fake {
        fn change_count(&mut self) -> Option<u64> {
            Some(self.count)
        }
        fn read(&mut self) -> Result<ClipData, String> {
            Ok(self.data.clone())
        }
        fn write(&mut self, data: &ClipData) -> Result<(), String> {
            self.data = data.clone();
            self.count += 1;
            self.writes += 1;
            Ok(())
        }
    }

    struct Side {
        sync: ClipSync,
        clip: Fake,
    }

    impl Side {
        fn new(role: Role) -> Self {
            Self {
                sync: ClipSync::new(role),
                clip: Fake::default(),
            }
        }
    }

    /// Polls both sides and delivers messages until nothing is left.
    fn settle(mac: &mut Side, win: &mut Side) -> usize {
        let mut delivered = 0;
        let mut to_win = mac.sync.poll(&mut mac.clip);
        let mut to_mac = win.sync.poll(&mut win.clip);
        while !to_win.is_empty() || !to_mac.is_empty() {
            let mut next_win = Vec::new();
            let mut next_mac = Vec::new();
            for m in to_win.drain(..) {
                delivered += 1;
                next_mac.extend(win.sync.handle(&mut win.clip, &m.message, &m.payload));
            }
            for m in to_mac.drain(..) {
                delivered += 1;
                next_win.extend(mac.sync.handle(&mut mac.clip, &m.message, &m.payload));
            }
            next_win.extend(mac.sync.poll(&mut mac.clip));
            next_mac.extend(win.sync.poll(&mut win.clip));
            to_win = next_win;
            to_mac = next_mac;
        }
        delivered
    }

    #[test]
    fn mac_clipboard_reaches_windows_on_connect_but_not_the_reverse() {
        let mut mac = Side::new(Role::Host);
        let mut win = Side::new(Role::Guest);
        mac.clip.copy(ClipFormat::Text, b"from the Mac");
        win.clip.copy(ClipFormat::Text, b"old Windows text");
        settle(&mut mac, &mut win);
        assert_eq!(win.clip.data[&ClipFormat::Text], b"from the Mac");
        assert_eq!(mac.clip.data[&ClipFormat::Text], b"from the Mac");
        assert_eq!(mac.clip.writes, 0);
    }

    #[test]
    fn copies_flow_both_ways_without_echo() {
        let mut mac = Side::new(Role::Host);
        let mut win = Side::new(Role::Guest);
        settle(&mut mac, &mut win);

        win.clip.data = ClipData::from([
            (ClipFormat::Text, b"hello".to_vec()),
            (ClipFormat::Html, b"<b>hello</b>".to_vec()),
        ]);
        win.clip.count += 1;
        settle(&mut mac, &mut win);
        assert_eq!(mac.clip.data, win.clip.data);
        assert_eq!(mac.clip.writes, 1);
        assert_eq!(win.clip.writes, 0, "the Mac must not echo it back");

        mac.clip.copy(ClipFormat::Png, b"\x89PNG...");
        settle(&mut mac, &mut win);
        assert_eq!(win.clip.data[&ClipFormat::Png], b"\x89PNG...");
        assert_eq!(win.clip.writes, 1);
        assert_eq!(mac.clip.writes, 1);

        // Quiet clipboards: nothing to say.
        assert_eq!(settle(&mut mac, &mut win), 0);
    }

    #[test]
    fn big_clipboards_lose_their_richest_formats() {
        let mut mac = Side::new(Role::Host);
        mac.sync = ClipSync::new(Role::Host).with_max_total(100);
        let mut win = Side::new(Role::Guest);
        mac.clip.data = ClipData::from([
            (ClipFormat::Text, vec![b'a'; 40]),
            (ClipFormat::Png, vec![0; 80]),
        ]);
        mac.clip.count = 1;
        settle(&mut mac, &mut win);
        assert_eq!(
            win.clip.data.keys().collect::<Vec<_>>(),
            [&ClipFormat::Text]
        );
    }

    #[test]
    fn a_newer_grab_wins_over_a_half_fetched_one() {
        let mut win = Side::new(Role::Guest);
        let grab = |serial| Message::ClipboardGrab {
            serial,
            formats: vec![ClipFormat::Text],
        };
        let data = |serial| Message::ClipboardData {
            serial,
            format: ClipFormat::Text,
        };
        win.sync.handle(&mut win.clip, &grab(1), &[]);
        win.sync.handle(&mut win.clip, &grab(2), &[]);
        win.sync.handle(&mut win.clip, &data(1), b"stale");
        assert!(win.clip.data.is_empty());
        win.sync.handle(&mut win.clip, &data(2), b"fresh");
        assert_eq!(win.clip.data[&ClipFormat::Text], b"fresh");
    }

    #[test]
    fn requests_for_unknown_serials_get_empty_data() {
        let mut mac = Side::new(Role::Host);
        let out = mac.sync.handle(
            &mut mac.clip,
            &Message::ClipboardRequest {
                serial: 9,
                format: ClipFormat::Text,
            },
            &[],
        );
        assert_eq!(out.len(), 1);
        assert!(out[0].payload.is_empty());
    }

    #[test]
    fn reconnecting_announces_again() {
        let mut mac = Side::new(Role::Host);
        let mut win = Side::new(Role::Guest);
        mac.clip.copy(ClipFormat::Text, b"one");
        settle(&mut mac, &mut win);
        win = Side::new(Role::Guest); // Windows restarted
        mac.sync.reset();
        settle(&mut mac, &mut win);
        assert_eq!(win.clip.data[&ClipFormat::Text], b"one");
    }

    #[test]
    fn line_ends_and_html_fragments() {
        assert_eq!(to_lf("a\r\nb\rc\n"), "a\nb\nc\n");
        assert_eq!(to_crlf("a\nb\r\nc"), "a\r\nb\r\nc");
        assert_eq!(
            html_fragment("<html><BODY class=x><p>hi</p></body></html>"),
            "<p>hi</p>"
        );
        assert_eq!(html_fragment("<b>bold</b>"), "<b>bold</b>");
    }
}
