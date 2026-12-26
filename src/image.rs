//! Photos and stickers come from strangers, so they are decoded by
//! memory-safe Rust decoders only, then shrunk to what the screen needs.

use std::io::Cursor;

use zune_jpeg::zune_core::{colorspace::ColorSpace, options::DecoderOptions};

/// Premultiplied BGRA pixels.
pub struct Pixels {
    pub w: u32,
    pub h: u32,
    pub data: Vec<u8>,
}

const MAX_SIDE: usize = 8192;

pub fn decode(bytes: &[u8], max_side: u32) -> Option<Pixels> {
    let (w, h, rgba) = if bytes.starts_with(b"RIFF") { webp(bytes)? } else { jpeg(bytes)? };
    Some(shrink(w, h, &rgba, max_side.max(1) as usize))
}

fn jpeg(bytes: &[u8]) -> Option<(usize, usize, Vec<u8>)> {
    let opts = DecoderOptions::new_safe().set_max_width(MAX_SIDE).set_max_height(MAX_SIDE).jpeg_set_out_colorspace(ColorSpace::RGBA);
    let mut d = zune_jpeg::JpegDecoder::new_with_options(Cursor::new(bytes), opts);
    let data = d.decode().ok()?;
    let (w, h) = d.dimensions()?;
    (data.len() == w * h * 4).then_some((w, h, data))
}

fn webp(bytes: &[u8]) -> Option<(usize, usize, Vec<u8>)> {
    let mut d = image_webp::WebPDecoder::new(Cursor::new(bytes)).ok()?;
    let (w, h) = d.dimensions();
    let (w, h) = (w as usize, h as usize);
    if w > MAX_SIDE || h > MAX_SIDE {
        return None;
    }
    let mut buf = vec![0; d.output_buffer_size()?];
    d.read_image(&mut buf).ok()?;
    if !d.has_alpha() {
        buf = buf.as_chunks::<3>().0.iter().flat_map(|p| [p[0], p[1], p[2], 255]).collect();
    }
    (buf.len() == w * h * 4).then_some((w, h, buf))
}

/// Box filter to at most `max` pixels per side, premultiplying alpha.
fn shrink(w: usize, h: usize, rgba: &[u8], max: usize) -> Pixels {
    let side = w.max(h);
    let (nw, nh) = if side <= max { (w, h) } else { ((w * max / side).max(1), (h * max / side).max(1)) };
    let mut data = Vec::with_capacity(nw * nh * 4);
    for y in 0..nh {
        let (y0, y1) = (y * h / nh, ((y + 1) * h / nh).max(y * h / nh + 1));
        for x in 0..nw {
            let (x0, x1) = (x * w / nw, ((x + 1) * w / nw).max(x * w / nw + 1));
            let mut sum = [0u32; 4];
            for sy in y0..y1 {
                for p in rgba[(sy * w + x0) * 4..(sy * w + x1) * 4].as_chunks::<4>().0 {
                    let a = p[3] as u32;
                    sum[0] += p[2] as u32 * a / 255;
                    sum[1] += p[1] as u32 * a / 255;
                    sum[2] += p[0] as u32 * a / 255;
                    sum[3] += a;
                }
            }
            let n = ((y1 - y0) * (x1 - x0)) as u32;
            data.extend(sum.map(|s| (s / n) as u8));
        }
    }
    Pixels { w: nw as u32, h: nh as u32, data }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn shrink_keeps_aspect_and_premultiplies() {
        let px = [200, 100, 50, 255].repeat(400 * 200);
        let p = shrink(400, 200, &px, 100);
        assert_eq!((p.w, p.h, p.data.len()), (100, 50, 100 * 50 * 4));
        assert_eq!(p.data[..4], [50, 100, 200, 255]);
        assert_eq!(shrink(1, 1, &[255, 255, 255, 0], 10).data, [0, 0, 0, 0]);
    }

    #[test]
    fn garbage_is_refused() {
        assert!(decode(b"", 100).is_none());
        assert!(decode(b"RIFF\0\0\0\0WEBPVP8 ", 100).is_none());
        assert!(decode(&[0xff, 0xd8, 0xff, 0xe0, 0, 4], 100).is_none());
    }
}
