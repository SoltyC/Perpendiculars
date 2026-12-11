// Copyright 2026 The Perpendiculars Authors
// SPDX-License-Identifier: Apache-2.0

//! Screenshots for agents: the engine's PNG (or PPM, from a QEMU without
//! PNG support) made to fit a size the agent can take, as PNG.

/// RGB pixels, 3 bytes each, row by row.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Rgb {
    pub width: u32,
    pub height: u32,
    pub pixels: Vec<u8>,
}

/// The largest screen we accept (8K), so a bad file can't make us allocate
/// without bound.
const MAX_SIDE: u32 = 8192;

pub fn decode(bytes: &[u8]) -> Result<Rgb, String> {
    if bytes.starts_with(b"P6") {
        decode_ppm(bytes)
    } else {
        decode_png(bytes)
    }
}

fn decode_png(bytes: &[u8]) -> Result<Rgb, String> {
    let mut decoder = png::Decoder::new(std::io::Cursor::new(bytes));
    decoder.set_transformations(png::Transformations::EXPAND | png::Transformations::STRIP_16);
    let mut reader = decoder.read_info().map_err(|e| e.to_string())?;
    let (width, height) = (reader.info().width, reader.info().height);
    check_size(width, height)?;
    let size = reader.output_buffer_size().ok_or("screenshot too large")?;
    let mut buf = vec![0; size];
    let info = reader.next_frame(&mut buf).map_err(|e| e.to_string())?;
    let buf = &buf[..info.buffer_size()];
    let pixels = match info.color_type {
        png::ColorType::Rgb => buf.to_vec(),
        png::ColorType::Rgba => buf
            .as_chunks::<4>()
            .0
            .iter()
            .flat_map(|p| [p[0], p[1], p[2]])
            .collect(),
        png::ColorType::Grayscale => buf.iter().flat_map(|&g| [g, g, g]).collect(),
        png::ColorType::GrayscaleAlpha => buf
            .as_chunks::<2>()
            .0
            .iter()
            .flat_map(|p| [p[0], p[0], p[0]])
            .collect(),
        other => return Err(format!("unexpected PNG colours: {other:?}")),
    };
    Ok(Rgb {
        width,
        height,
        pixels,
    })
}

/// Binary PPM (P6) with a maximum value of 255, as QEMU writes it.
fn decode_ppm(bytes: &[u8]) -> Result<Rgb, String> {
    let mut fields = Vec::new();
    let mut pos = 2;
    while fields.len() < 3 {
        while pos < bytes.len() && bytes[pos].is_ascii_whitespace() {
            pos += 1;
        }
        if bytes.get(pos) == Some(&b'#') {
            while pos < bytes.len() && bytes[pos] != b'\n' {
                pos += 1;
            }
            continue;
        }
        let start = pos;
        while pos < bytes.len() && bytes[pos].is_ascii_digit() {
            pos += 1;
        }
        let n: u32 = std::str::from_utf8(&bytes[start..pos])
            .ok()
            .and_then(|s| s.parse().ok())
            .ok_or("bad PPM header")?;
        fields.push(n);
    }
    let [width, height, max] = fields[..] else {
        return Err("bad PPM header".into());
    };
    if max != 255 {
        return Err("PPM with more than 8 bits".into());
    }
    check_size(width, height)?;
    let data = bytes.get(pos + 1..).ok_or("PPM cut short")?;
    let len = (width * height * 3) as usize;
    if data.len() < len {
        return Err("PPM cut short".into());
    }
    Ok(Rgb {
        width,
        height,
        pixels: data[..len].to_vec(),
    })
}

fn check_size(width: u32, height: u32) -> Result<(), String> {
    if width == 0 || height == 0 || width > MAX_SIDE || height > MAX_SIDE {
        return Err(format!("screenshot of {width}×{height}"));
    }
    Ok(())
}

/// The factor to shrink by so `w`×`h` fits in `max_w`×`max_h` (1 when it
/// already fits).
pub fn shrink_factor(w: u32, h: u32, max_w: u32, max_h: u32) -> f64 {
    let fx = f64::from(w) / f64::from(max_w.max(1));
    let fy = f64::from(h) / f64::from(max_h.max(1));
    fx.max(fy).max(1.0)
}

/// Shrinks by `factor` (≥ 1), averaging the screen pixels under each new
/// one, so small text stays as legible as it can.
pub fn shrink(img: &Rgb, factor: f64) -> Rgb {
    if factor <= 1.0 {
        return img.clone();
    }
    let width = ((f64::from(img.width) / factor).round() as u32).max(1);
    let height = ((f64::from(img.height) / factor).round() as u32).max(1);
    let mut pixels = Vec::with_capacity((width * height * 3) as usize);
    let span = |i: u32, n: u32, total: u32| {
        let a = (u64::from(i) * u64::from(total) / u64::from(n)) as u32;
        let b = ((u64::from(i) + 1) * u64::from(total) / u64::from(n)) as u32;
        (a, b.max(a + 1).min(total))
    };
    for y in 0..height {
        let (y0, y1) = span(y, height, img.height);
        for x in 0..width {
            let (x0, x1) = span(x, width, img.width);
            let mut sum = [0u32; 3];
            for sy in y0..y1 {
                let row = (sy * img.width) as usize * 3;
                for sx in x0..x1 {
                    let p = row + sx as usize * 3;
                    for c in 0..3 {
                        sum[c] += u32::from(img.pixels[p + c]);
                    }
                }
            }
            let n = (y1 - y0) * (x1 - x0);
            pixels.extend(sum.map(|s| ((s + n / 2) / n) as u8));
        }
    }
    Rgb {
        width,
        height,
        pixels,
    }
}

pub fn encode_png(img: &Rgb) -> Result<Vec<u8>, String> {
    let mut out = Vec::new();
    {
        let mut encoder = png::Encoder::new(&mut out, img.width, img.height);
        encoder.set_color(png::ColorType::Rgb);
        encoder.set_depth(png::BitDepth::Eight);
        encoder.set_compression(png::Compression::Fast);
        let mut writer = encoder.write_header().map_err(|e| e.to_string())?;
        writer
            .write_image_data(&img.pixels)
            .map_err(|e| e.to_string())?;
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn checker(w: u32, h: u32) -> Rgb {
        let pixels = (0..w * h)
            .flat_map(|i| {
                let v = if (i % w + i / w).is_multiple_of(2) {
                    255
                } else {
                    0
                };
                [v, v, v]
            })
            .collect();
        Rgb {
            width: w,
            height: h,
            pixels,
        }
    }

    #[test]
    fn png_round_trip() {
        let img = checker(7, 5);
        let back = decode(&encode_png(&img).unwrap()).unwrap();
        assert_eq!(back, img);
    }

    #[test]
    fn reads_qemus_ppm() {
        let mut ppm = b"P6\n# QEMU\n2 1\n255\n".to_vec();
        ppm.extend([1, 2, 3, 4, 5, 6]);
        let img = decode(&ppm).unwrap();
        assert_eq!((img.width, img.height), (2, 1));
        assert_eq!(img.pixels, [1, 2, 3, 4, 5, 6]);
        assert!(decode(b"P6\n2 1\n255\n\x01").is_err());
        assert!(decode(b"P6\n99999 1\n255\n").is_err());
    }

    #[test]
    fn shrinks_to_fit_by_averaging() {
        assert_eq!(shrink_factor(1920, 1080, 1280, 800), 1.5);
        assert_eq!(shrink_factor(800, 600, 1280, 800), 1.0);
        let small = shrink(&checker(4, 4), 2.0);
        assert_eq!((small.width, small.height), (2, 2));
        // Each 2×2 block of a checkerboard is half white.
        assert!(small.pixels.iter().all(|&v| v == 128), "{:?}", small.pixels);
        let odd = shrink(&checker(1920, 1080), 1.5);
        assert_eq!((odd.width, odd.height), (1280, 720));
        assert_eq!(odd.pixels.len(), 1280 * 720 * 3);
    }
}
