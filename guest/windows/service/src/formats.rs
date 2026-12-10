// Copyright 2026 The Perpendiculars Authors
// SPDX-License-Identifier: Apache-2.0

//! Converting between Windows clipboard formats and the protocol's.
//!
//! Pure functions, so they are tested on any OS:
//!
//! - `CF_HTML` ("HTML Format"): an HTML document with a header giving byte
//!   offsets of the copied fragment. The protocol carries just the fragment.
//! - `CF_DIB`: a `BITMAPINFOHEADER` followed by pixels, which is what most
//!   Windows programs copy images as. The protocol carries PNG.

use std::io::Cursor;

/// Wraps an HTML fragment in the `CF_HTML` header Windows programs expect.
pub fn cf_html_from_fragment(fragment: &str) -> Vec<u8> {
    const HEADER_LEN: usize = 105; // with the 10-digit offsets below
    let prefix = "<html><body>\r\n<!--StartFragment-->";
    let suffix = "<!--EndFragment-->\r\n</body></html>";
    let start_html = HEADER_LEN;
    let start_fragment = start_html + prefix.len();
    let end_fragment = start_fragment + fragment.len();
    let end_html = end_fragment + suffix.len();
    let header = format!(
        "Version:0.9\r\nStartHTML:{start_html:010}\r\nEndHTML:{end_html:010}\r\n\
         StartFragment:{start_fragment:010}\r\nEndFragment:{end_fragment:010}\r\n"
    );
    debug_assert_eq!(header.len(), HEADER_LEN);
    let mut out = header.into_bytes();
    out.extend_from_slice(prefix.as_bytes());
    out.extend_from_slice(fragment.as_bytes());
    out.extend_from_slice(suffix.as_bytes());
    out
}

fn header_offset(text: &str, key: &str) -> Option<usize> {
    let line = text.lines().take(16).find_map(|l| l.strip_prefix(key))?;
    line.trim().parse().ok()
}

/// The copied fragment inside `CF_HTML` data.
pub fn fragment_from_cf_html(data: &[u8]) -> Option<String> {
    let data = data.split(|&b| b == 0).next().unwrap_or(data);
    let text = String::from_utf8_lossy(data);
    let by_offsets = match (
        header_offset(&text, "StartFragment:"),
        header_offset(&text, "EndFragment:"),
    ) {
        (Some(start), Some(end)) if start <= end && end <= data.len() => {
            Some(String::from_utf8_lossy(&data[start..end]).into_owned())
        }
        _ => None,
    };
    by_offsets.or_else(|| {
        let start = text.find("<!--StartFragment-->")? + "<!--StartFragment-->".len();
        let end = text[start..].find("<!--EndFragment-->")? + start;
        Some(text[start..end].to_string())
    })
}

fn u16_at(b: &[u8], at: usize) -> Option<u16> {
    Some(u16::from_le_bytes(b.get(at..at + 2)?.try_into().ok()?))
}
fn u32_at(b: &[u8], at: usize) -> Option<u32> {
    Some(u32::from_le_bytes(b.get(at..at + 4)?.try_into().ok()?))
}
fn i32_at(b: &[u8], at: usize) -> Option<i32> {
    Some(i32::from_le_bytes(b.get(at..at + 4)?.try_into().ok()?))
}

const BI_RGB: u32 = 0;
const BI_BITFIELDS: u32 = 3;
/// Largest image converted (pixels), about 100 megapixels.
const MAX_PIXELS: u64 = 100_000_000;

/// `CF_DIB` (24- or 32-bit, uncompressed) to PNG.
pub fn dib_to_png(dib: &[u8]) -> Option<Vec<u8>> {
    let header_size = u32_at(dib, 0)? as usize;
    let width = i32_at(dib, 4)?;
    let height = i32_at(dib, 8)?;
    let bits = u16_at(dib, 14)?;
    let compression = u32_at(dib, 16)?;
    let palette_entries = u32_at(dib, 32)? as usize;
    if header_size < 40 || width <= 0 || height == 0 || !(bits == 24 || bits == 32) {
        return None;
    }
    if !(compression == BI_RGB || (compression == BI_BITFIELDS && bits == 32)) {
        return None;
    }
    let (w, h) = (width as usize, height.unsigned_abs() as usize);
    if (w as u64) * (h as u64) > MAX_PIXELS {
        return None;
    }
    // Colour masks follow a plain BITMAPINFOHEADER when BI_BITFIELDS is used.
    let masks = if compression == BI_BITFIELDS && header_size == 40 {
        12
    } else {
        0
    };
    let offset = header_size + masks + palette_entries * 4;
    let stride = (w * bits as usize / 8).div_ceil(4) * 4;
    let pixels = dib.get(offset..offset + stride * h)?;
    let bottom_up = height > 0;

    let mut rgba = Vec::with_capacity(w * h * 4);
    let mut any_alpha = false;
    for y in 0..h {
        let row = if bottom_up { h - 1 - y } else { y };
        let line = &pixels[row * stride..];
        for x in 0..w {
            if bits == 32 {
                let p = &line[x * 4..x * 4 + 4];
                any_alpha |= p[3] != 0;
                rgba.extend_from_slice(&[p[2], p[1], p[0], p[3]]);
            } else {
                let p = &line[x * 3..x * 3 + 3];
                rgba.extend_from_slice(&[p[2], p[1], p[0], 255]);
            }
        }
    }
    // Most 32-bit DIBs leave the fourth byte at zero: that means opaque.
    if bits == 32 && !any_alpha {
        for px in rgba.as_chunks_mut::<4>().0 {
            px[3] = 255;
        }
    }

    let mut out = Vec::new();
    let mut encoder = png::Encoder::new(&mut out, w as u32, h as u32);
    encoder.set_color(png::ColorType::Rgba);
    encoder.set_depth(png::BitDepth::Eight);
    let mut writer = encoder.write_header().ok()?;
    writer.write_image_data(&rgba).ok()?;
    writer.finish().ok()?;
    Some(out)
}

/// PNG to a 32-bit bottom-up `CF_DIB`.
pub fn png_to_dib(png_bytes: &[u8]) -> Option<Vec<u8>> {
    let mut decoder = png::Decoder::new(Cursor::new(png_bytes));
    decoder.set_transformations(png::Transformations::normalize_to_color8());
    let mut reader = decoder.read_info().ok()?;
    let (w, h) = {
        let info = reader.info();
        (info.width as usize, info.height as usize)
    };
    if (w as u64) * (h as u64) > MAX_PIXELS || w == 0 || h == 0 {
        return None;
    }
    let mut buf = vec![0; reader.output_buffer_size()?];
    let frame = reader.next_frame(&mut buf).ok()?;
    let data = &buf[..frame.buffer_size()];
    let channels = match frame.color_type {
        png::ColorType::Rgba => 4,
        png::ColorType::Rgb => 3,
        png::ColorType::GrayscaleAlpha => 2,
        png::ColorType::Grayscale => 1,
        png::ColorType::Indexed => return None, // expanded by normalize_to_color8
    };
    let line = frame.line_size;

    let mut dib = Vec::with_capacity(40 + w * h * 4);
    dib.extend_from_slice(&40u32.to_le_bytes());
    dib.extend_from_slice(&(w as i32).to_le_bytes());
    dib.extend_from_slice(&(h as i32).to_le_bytes()); // positive: bottom-up
    dib.extend_from_slice(&1u16.to_le_bytes()); // planes
    dib.extend_from_slice(&32u16.to_le_bytes()); // bits per pixel
    dib.extend_from_slice(&BI_RGB.to_le_bytes());
    dib.extend_from_slice(&((w * h * 4) as u32).to_le_bytes());
    dib.extend_from_slice(&[0; 16]); // resolution, palette: unused
    for y in (0..h).rev() {
        let row = &data[y * line..];
        for x in 0..w {
            let p = &row[x * channels..x * channels + channels];
            let (r, g, b, a) = match channels {
                4 => (p[0], p[1], p[2], p[3]),
                3 => (p[0], p[1], p[2], 255),
                2 => (p[0], p[0], p[0], p[1]),
                _ => (p[0], p[0], p[0], 255),
            };
            dib.extend_from_slice(&[b, g, r, a]);
        }
    }
    Some(dib)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cf_html_round_trip() {
        let fragment = "<b>Grüße</b> & <i>hello</i>";
        let data = cf_html_from_fragment(fragment);
        let text = String::from_utf8(data.clone()).unwrap();
        assert!(text.starts_with("Version:0.9\r\nStartHTML:0000000105"));
        let start: usize = header_offset(&text, "StartFragment:").unwrap();
        let end: usize = header_offset(&text, "EndFragment:").unwrap();
        assert_eq!(&data[start..end], fragment.as_bytes());
        assert_eq!(fragment_from_cf_html(&data).unwrap(), fragment);
    }

    #[test]
    fn reads_cf_html_from_a_browser() {
        // As Chrome writes it, NUL-terminated.
        let fragment = "<span>copied</span>";
        let body = format!(
            "<html>\r\n<body>\r\n<!--StartFragment-->{fragment}<!--EndFragment-->\r\n</body>\r\n</html>"
        );
        let header_len = 105;
        let start = header_len + body.find(fragment).unwrap();
        let header = format!(
            "Version:0.9\r\nStartHTML:{header_len:010}\r\nEndHTML:{:010}\r\nStartFragment:{start:010}\r\nEndFragment:{:010}\r\n",
            header_len + body.len(),
            start + fragment.len()
        );
        let mut data = (header + &body).into_bytes();
        data.push(0);
        assert_eq!(fragment_from_cf_html(&data).unwrap(), fragment);
        // Broken offsets: fall back to the markers.
        let broken = String::from_utf8_lossy(&data).replace("StartFragment:0", "StartFragment:9");
        assert_eq!(fragment_from_cf_html(broken.as_bytes()).unwrap(), fragment);
    }

    /// A 2x2 bottom-up 24-bit DIB: red, green / blue, white (top row first).
    fn dib24() -> Vec<u8> {
        let mut d = Vec::new();
        d.extend_from_slice(&40u32.to_le_bytes());
        d.extend_from_slice(&2i32.to_le_bytes());
        d.extend_from_slice(&2i32.to_le_bytes());
        d.extend_from_slice(&1u16.to_le_bytes());
        d.extend_from_slice(&24u16.to_le_bytes());
        d.extend_from_slice(&[0; 24]);
        // Bottom row first: blue, white; rows padded to 8 bytes.
        d.extend_from_slice(&[255, 0, 0, 255, 255, 255, 0, 0]);
        d.extend_from_slice(&[0, 0, 255, 0, 255, 0, 0, 0]);
        d
    }

    fn decode(png_bytes: &[u8]) -> (u32, u32, Vec<u8>) {
        let mut reader = png::Decoder::new(Cursor::new(png_bytes))
            .read_info()
            .unwrap();
        let mut buf = vec![0; reader.output_buffer_size().unwrap()];
        let info = reader.next_frame(&mut buf).unwrap();
        buf.truncate(info.buffer_size());
        (info.width, info.height, buf)
    }

    #[test]
    fn dib_to_png_and_back() {
        let png_bytes = dib_to_png(&dib24()).unwrap();
        let (w, h, rgba) = decode(&png_bytes);
        assert_eq!((w, h), (2, 2));
        assert_eq!(
            rgba,
            [
                255, 0, 0, 255, 0, 255, 0, 255, // red, green
                0, 0, 255, 255, 255, 255, 255, 255, // blue, white
            ]
        );

        let dib = png_to_dib(&png_bytes).unwrap();
        assert_eq!(u32_at(&dib, 0), Some(40));
        assert_eq!(i32_at(&dib, 8), Some(2));
        assert_eq!(u16_at(&dib, 14), Some(32));
        // And once more to PNG: the same picture.
        assert_eq!(decode(&dib_to_png(&dib).unwrap()).2, rgba);
    }

    #[test]
    fn zero_alpha_dibs_are_opaque() {
        let mut d = Vec::new();
        d.extend_from_slice(&40u32.to_le_bytes());
        d.extend_from_slice(&1i32.to_le_bytes());
        d.extend_from_slice(&(-1i32).to_le_bytes()); // top-down
        d.extend_from_slice(&1u16.to_le_bytes());
        d.extend_from_slice(&32u16.to_le_bytes());
        d.extend_from_slice(&[0; 24]);
        d.extend_from_slice(&[10, 20, 30, 0]);
        assert_eq!(decode(&dib_to_png(&d).unwrap()).2, [30, 20, 10, 255]);
    }

    #[test]
    fn rejects_what_it_cannot_read() {
        assert!(dib_to_png(b"short").is_none());
        let mut paletted = dib24();
        paletted[14] = 8;
        assert!(dib_to_png(&paletted).is_none());
        assert!(png_to_dib(b"not a png").is_none());
    }
}
