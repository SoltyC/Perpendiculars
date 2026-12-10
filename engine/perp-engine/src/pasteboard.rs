// Copyright 2026 The Perpendiculars Authors
// SPDX-License-Identifier: Apache-2.0

//! The Mac's general pasteboard as a [`LocalClipboard`].
//!
//! | Protocol | Pasteboard type |
//! | --- | --- |
//! | Text | `public.utf8-plain-text` (line ends made `\n`) |
//! | HTML | `public.html` (the `<body>` part when it is a whole document) |
//! | RTF  | `public.rtf` |
//! | PNG  | `public.png`, or `public.tiff` converted to PNG |

use objc2::rc::autoreleasepool;
use objc2_app_kit::{
    NSBitmapImageFileType, NSBitmapImageRep, NSPasteboard, NSPasteboardType, NSPasteboardTypeHTML,
    NSPasteboardTypePNG, NSPasteboardTypeRTF, NSPasteboardTypeString, NSPasteboardTypeTIFF,
};
use objc2_foundation::{NSData, NSDictionary, NSString};
use perp_clipboard::{ClipData, LocalClipboard, html_fragment, to_lf};
use perp_proto::ClipFormat;

pub struct MacPasteboard;

fn data_for(pb: &NSPasteboard, kind: &NSPasteboardType) -> Option<Vec<u8>> {
    pb.dataForType(kind).map(|d| d.to_vec())
}

/// TIFF (what many Mac apps copy images as) to PNG.
fn tiff_to_png(tiff: &[u8]) -> Option<Vec<u8>> {
    let data = NSData::with_bytes(tiff);
    let rep = NSBitmapImageRep::imageRepWithData(&data)?;
    let png = unsafe {
        rep.representationUsingType_properties(NSBitmapImageFileType::PNG, &NSDictionary::new())
    }?;
    Some(png.to_vec())
}

impl LocalClipboard for MacPasteboard {
    fn change_count(&mut self) -> Option<u64> {
        autoreleasepool(|_| Some(NSPasteboard::generalPasteboard().changeCount() as u64))
    }

    fn read(&mut self) -> Result<ClipData, String> {
        autoreleasepool(|_| {
            let pb = NSPasteboard::generalPasteboard();
            let mut out = ClipData::new();
            if let Some(text) = pb.stringForType(unsafe { NSPasteboardTypeString }) {
                out.insert(ClipFormat::Text, to_lf(&text.to_string()).into_bytes());
            }
            if let Some(html) = data_for(&pb, unsafe { NSPasteboardTypeHTML }) {
                let html = String::from_utf8_lossy(&html);
                out.insert(ClipFormat::Html, html_fragment(&html).as_bytes().to_vec());
            }
            if let Some(rtf) = data_for(&pb, unsafe { NSPasteboardTypeRTF }) {
                out.insert(ClipFormat::Rtf, rtf);
            }
            let png = data_for(&pb, unsafe { NSPasteboardTypePNG }).or_else(|| {
                data_for(&pb, unsafe { NSPasteboardTypeTIFF }).and_then(|t| tiff_to_png(&t))
            });
            if let Some(png) = png {
                out.insert(ClipFormat::Png, png);
            }
            Ok(out)
        })
    }

    fn write(&mut self, data: &ClipData) -> Result<(), String> {
        autoreleasepool(|_| {
            let pb = NSPasteboard::generalPasteboard();
            pb.clearContents();
            let mut ok = true;
            for (format, bytes) in data {
                ok &= match format {
                    ClipFormat::Text => pb.setString_forType(
                        &NSString::from_str(&String::from_utf8_lossy(bytes)),
                        unsafe { NSPasteboardTypeString },
                    ),
                    other => {
                        let kind = unsafe {
                            match other {
                                ClipFormat::Html => NSPasteboardTypeHTML,
                                ClipFormat::Rtf => NSPasteboardTypeRTF,
                                _ => NSPasteboardTypePNG,
                            }
                        };
                        pb.setData_forType(Some(&NSData::with_bytes(bytes)), kind)
                    }
                };
            }
            if ok {
                Ok(())
            } else {
                Err("the pasteboard refused some of the data".into())
            }
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Uses the real pasteboard; set PERP_TEST_PASTEBOARD=1 to run (it
    /// replaces what you have copied).
    #[test]
    fn round_trips_through_the_real_pasteboard() {
        if std::env::var_os("PERP_TEST_PASTEBOARD").is_none() {
            eprintln!("skipped: set PERP_TEST_PASTEBOARD=1 to use the real pasteboard");
            return;
        }
        let mut pb = MacPasteboard;
        let before = pb.change_count().unwrap();
        let data = ClipData::from([
            (ClipFormat::Text, b"Perpendiculars\nclipboard test".to_vec()),
            (ClipFormat::Html, b"<b>Perpendiculars</b>".to_vec()),
        ]);
        pb.write(&data).unwrap();
        assert_ne!(pb.change_count().unwrap(), before);
        let back = pb.read().unwrap();
        assert_eq!(back[&ClipFormat::Text], data[&ClipFormat::Text]);
        assert!(String::from_utf8_lossy(&back[&ClipFormat::Html]).contains("Perpendiculars"));
    }
}
