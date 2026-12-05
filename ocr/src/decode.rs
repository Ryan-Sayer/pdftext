//! An image's samples to RGBA pixels. Plain samples (every bit depth and colour space pdftext
//! describes) and JPEG are decoded; JPEG 2000, CCITT fax and JBIG2 are not yet, and are skipped.

use pdftext::{ColourSpace, Image, ImageEncoding};
use tiny_skia::{ColorU8, Pixmap};

/// The image as a pixmap the size of its samples, or `None` when it cannot be decoded.
pub fn to_pixmap(image: &Image) -> Option<Pixmap> {
    let (w, h) = (image.width as usize, image.height as usize);
    if w == 0 || h == 0 || w.saturating_mul(h) > 100_000_000 {
        return None;
    }
    let rgba = match image.encoding {
        ImageEncoding::Raw => raw(image)?,
        ImageEncoding::Jpeg => jpeg(image)?,
        ImageEncoding::Jpeg2000 | ImageEncoding::Ccitt | ImageEncoding::Jbig2 => return None,
    };
    let mut pixmap = Pixmap::new(image.width, image.height)?;
    for (pixel, c) in pixmap.pixels_mut().iter_mut().zip(rgba.as_chunks::<4>().0) {
        *pixel = ColorU8::from_rgba(c[0], c[1], c[2], c[3]).premultiply();
    }
    Some(pixmap)
}

fn jpeg(image: &Image) -> Option<Vec<u8>> {
    let options =
        zune_jpeg::zune_core::options::DecoderOptions::default().jpeg_set_out_colorspace(zune_jpeg::zune_core::colorspace::ColorSpace::RGB);
    let mut decoder = zune_jpeg::JpegDecoder::new_with_options(image.data.as_slice(), options);
    let rgb = decoder.decode().ok()?;
    let info = decoder.info()?;
    let (w, h) = (usize::from(info.width), usize::from(info.height));
    if w != image.width as usize || h != image.height as usize || rgb.len() < w * h * 3 {
        return None;
    }
    let invert = image.decode.as_deref().is_some_and(|d| d.first().zip(d.get(1)).is_some_and(|(a, b)| a > b));
    Some(
        rgb.as_chunks::<3>()
            .0
            .iter()
            .flat_map(|c| if invert { [255 - c[0], 255 - c[1], 255 - c[2], 255] } else { [c[0], c[1], c[2], 255] })
            .collect(),
    )
}

/// Reads `bits`-wide samples, scaled to 0..=255, row by row (rows start on a byte boundary).
fn samples(data: &[u8], width: usize, height: usize, components: usize, bits: u32) -> Option<Vec<u8>> {
    let per_row = width * components;
    let row_bytes = (per_row * bits as usize).div_ceil(8);
    if data.len() < row_bytes * height {
        return None;
    }
    let max = ((1u32 << bits.min(16)) - 1) as f32;
    let mut out = Vec::with_capacity(per_row * height);
    for row in data.chunks_exact(row_bytes).take(height) {
        for i in 0..per_row {
            let value = match bits {
                8 => u32::from(row[i]),
                16 => u32::from(row[2 * i]) << 8 | u32::from(row[2 * i + 1]),
                1 | 2 | 4 => {
                    let bit = i * bits as usize;
                    let byte = row[bit / 8];
                    let shift = 8 - bits as usize - bit % 8;
                    (u32::from(byte) >> shift) & ((1 << bits) - 1)
                }
                _ => return None,
            };
            out.push(if bits == 8 { value as u8 } else { (value as f32 / max * 255.0).round() as u8 });
        }
    }
    Some(out)
}

fn raw(image: &Image) -> Option<Vec<u8>> {
    let (w, h) = (image.width as usize, image.height as usize);
    let bits = image.bits_per_component;
    let inverted = image.decode.as_deref().is_some_and(|d| d.first().zip(d.get(1)).is_some_and(|(a, b)| a > b));

    if image.is_mask {
        let values = samples(&image.data, w, h, 1, 1)?;
        let c = image.mask_colour;
        let (r, g, b) = ((c.r * 255.0) as u8, (c.g * 255.0) as u8, (c.b * 255.0) as u8);
        // A 0 sample paints, unless the decode array swaps them.
        return Some(values.iter().flat_map(|v| if (*v == 0) != inverted { [r, g, b, 255] } else { [0, 0, 0, 0] }).collect());
    }

    if let ColourSpace::Indexed(palette) = &image.colour_space {
        // Indices, not scaled.
        let per_row = w;
        let row_bytes = (per_row * bits as usize).div_ceil(8);
        if image.data.len() < row_bytes * h || !matches!(bits, 1 | 2 | 4 | 8) {
            return None;
        }
        let mut out = Vec::with_capacity(w * h * 4);
        for row in image.data.chunks_exact(row_bytes).take(h) {
            for i in 0..w {
                let bit = i * bits as usize;
                let index = (usize::from(row[bit / 8]) >> (8 - bits as usize - bit % 8)) & ((1 << bits) - 1);
                let c = palette.get(index).copied().unwrap_or(pdftext::Colour::BLACK);
                out.extend_from_slice(&[(c.r * 255.0) as u8, (c.g * 255.0) as u8, (c.b * 255.0) as u8, 255]);
            }
        }
        return Some(out);
    }

    let components = image.colour_space.components().max(1);
    let values = samples(&image.data, w, h, components, bits)?;
    let flip = |v: u8| if inverted { 255 - v } else { v };
    let out = values
        .chunks_exact(components)
        .flat_map(|c| match (&image.colour_space, c) {
            (ColourSpace::Rgb, [r, g, b]) => [flip(*r), flip(*g), flip(*b), 255],
            (ColourSpace::Cmyk, [c, m, y, k]) => {
                let (c, m, y, k) = (flip(*c) as f32, flip(*m) as f32, flip(*y) as f32, flip(*k) as f32);
                let ink = |v: f32| ((255.0 - v) * (255.0 - k) / 255.0) as u8;
                [ink(c), ink(m), ink(y), 255]
            }
            // A one-component colour space that is not grey is an ink (Separation): 1 is full ink.
            (ColourSpace::Other(1), [v]) => {
                let g = 255 - flip(*v);
                [g, g, g, 255]
            }
            (_, c) => {
                let g = flip(c[0]);
                [g, g, g, 255]
            }
        })
        .collect();
    Some(out)
}
