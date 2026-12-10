// Copyright 2026 The Perpendiculars Authors
// SPDX-License-Identifier: Apache-2.0

//! QEMU writes screenshots as PNG only when it is built with libpng (ours
//! isn't); otherwise as binary PPM. This turns that PPM into PNG.

use std::io;

fn invalid(what: &str) -> io::Error {
    io::Error::new(
        io::ErrorKind::InvalidData,
        format!("not a screenshot QEMU writes: {what}"),
    )
}

/// A binary PPM (P6, 8 bits per channel), as QEMU's `screendump` writes
/// it, as PNG.
pub fn ppm_to_png(ppm: &[u8]) -> io::Result<Vec<u8>> {
    let mut pos = 0;
    let mut field = || -> io::Result<&str> {
        // Whitespace and # comments between header fields.
        loop {
            match ppm.get(pos) {
                Some(b) if b.is_ascii_whitespace() => pos += 1,
                Some(b'#') => {
                    while ppm.get(pos).is_some_and(|&b| b != b'\n') {
                        pos += 1;
                    }
                }
                _ => break,
            }
        }
        let start = pos;
        while ppm.get(pos).is_some_and(|b| !b.is_ascii_whitespace()) {
            pos += 1;
        }
        std::str::from_utf8(&ppm[start..pos]).map_err(|_| invalid("header"))
    };
    if field()? != "P6" {
        return Err(invalid("not binary PPM (P6)"));
    }
    let mut number =
        || -> io::Result<u32> { field()?.parse().map_err(|_| invalid("header number")) };
    let (width, height, max) = (number()?, number()?, number()?);
    if max != 255 {
        return Err(invalid("not 8 bits per channel"));
    }
    // Exactly one whitespace byte separates the header from the pixels.
    let pixels = ppm.get(pos + 1..).ok_or_else(|| invalid("no pixels"))?;
    let len = (width as usize)
        .checked_mul(height as usize)
        .and_then(|n| n.checked_mul(3))
        .ok_or_else(|| invalid("size"))?;
    if width == 0 || height == 0 || pixels.len() < len {
        return Err(invalid("size"));
    }

    let mut png = Vec::new();
    let mut encoder = png::Encoder::new(&mut png, width, height);
    encoder.set_color(png::ColorType::Rgb);
    encoder.set_depth(png::BitDepth::Eight);
    let mut writer = encoder.write_header().map_err(io::Error::other)?;
    writer
        .write_image_data(&pixels[..len])
        .map_err(io::Error::other)?;
    writer.finish().map_err(io::Error::other)?;
    Ok(png)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn decode(png: &[u8]) -> (u32, u32, Vec<u8>) {
        let mut reader = png::Decoder::new(io::Cursor::new(png)).read_info().unwrap();
        let mut buf = vec![0; reader.output_buffer_size().unwrap()];
        let info = reader.next_frame(&mut buf).unwrap();
        assert_eq!(info.color_type, png::ColorType::Rgb);
        buf.truncate(info.buffer_size());
        (info.width, info.height, buf)
    }

    #[test]
    fn turns_qemus_ppm_into_png() {
        let pixels = [255, 0, 0, 0, 255, 0, 0, 0, 255, 10, 20, 30];
        let mut ppm = b"P6\n2 2\n255\n".to_vec();
        ppm.extend_from_slice(&pixels);
        assert_eq!(decode(&ppm_to_png(&ppm).unwrap()), (2, 2, pixels.to_vec()));
    }

    #[test]
    fn reads_comments_and_any_whitespace() {
        let mut ppm = b"P6 # QEMU\n# another\n1\t1 255 ".to_vec();
        ppm.extend_from_slice(&[1, 2, 3]);
        assert_eq!(decode(&ppm_to_png(&ppm).unwrap()), (1, 1, vec![1, 2, 3]));
    }

    #[test]
    fn refuses_what_it_cannot_convert() {
        for bad in [
            &b"P3\n1 1\n255\n1 2 3"[..],
            b"P6\n1 1\n65535\n\0\0\0\0\0\0",
            b"P6\n2 2\n255\n\0\0\0",
            b"P6\n0 0\n255\n",
            b"P6\nx 1\n255\n\0\0\0",
            b"",
        ] {
            assert!(
                ppm_to_png(bad).is_err(),
                "{:?}",
                String::from_utf8_lossy(bad)
            );
        }
    }
}
