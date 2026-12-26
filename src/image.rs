//! Photos and stickers come from strangers, so memory-safe Rust decoders handle what
//! Telegram itself produces. Windows only steps in for other formats, such as PNG.
//! Everything is shrunk to what the screen needs.

use std::io::Cursor;

use windows::Win32::{
    Graphics::Imaging::*,
    System::Com::{CLSCTX_INPROC_SERVER, COINIT_MULTITHREADED, CoCreateInstance, CoInitializeEx, CoUninitialize},
    UI::Shell::SHCreateMemStream,
};
use zune_jpeg::zune_core::{colorspace::ColorSpace, options::DecoderOptions};

/// Premultiplied BGRA pixels.
pub struct Pixels {
    pub w: u32,
    pub h: u32,
    pub data: Vec<u8>,
}

const MAX_SIDE: usize = 8192;

pub fn decode(bytes: &[u8], max_side: u32) -> Option<Pixels> {
    let known = if bytes.starts_with(b"RIFF") {
        webp(bytes)
    } else if bytes.starts_with(&[0xff, 0xd8]) {
        jpeg(bytes)
    } else {
        None
    };
    let (w, h, rgba) = known.or_else(|| other(bytes))?;
    Some(shrink(w, h, &rgba, max_side.max(1) as usize, true))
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

fn other(bytes: &[u8]) -> Option<(usize, usize, Vec<u8>)> {
    unsafe {
        CoInitializeEx(None, COINIT_MULTITHREADED).ok().ok()?;
        let read = || -> windows::core::Result<(usize, usize, Vec<u8>)> {
            let bad = windows::core::Error::empty;
            let wic: IWICImagingFactory = CoCreateInstance(&CLSID_WICImagingFactory, None, CLSCTX_INPROC_SERVER)?;
            let stream = SHCreateMemStream(Some(bytes)).ok_or_else(bad)?;
            let frame = wic.CreateDecoderFromStream(&stream, std::ptr::null(), WICDecodeMetadataCacheOnDemand)?.GetFrame(0)?;
            let (mut w, mut h) = (0, 0);
            frame.GetSize(&mut w, &mut h)?;
            if w == 0 || h == 0 || w as usize > MAX_SIDE || h as usize > MAX_SIDE {
                return Err(bad());
            }
            let rgba = WICConvertBitmapSource(&GUID_WICPixelFormat32bppRGBA, &frame)?;
            let mut data = vec![0; w as usize * h as usize * 4];
            rgba.CopyPixels(std::ptr::null(), w * 4, &mut data)?;
            Ok((w as usize, h as usize, data))
        };
        let result = read().ok();
        CoUninitialize();
        result
    }
}

/// Box filter to at most `max` pixels per side, premultiplying alpha. `rgb`: red comes first.
pub fn shrink(w: usize, h: usize, rgba: &[u8], max: usize, rgb: bool) -> Pixels {
    let (r, b) = if rgb { (0, 2) } else { (2, 0) };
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
                    sum[0] += p[b] as u32 * a / 255;
                    sum[1] += p[1] as u32 * a / 255;
                    sum[2] += p[r] as u32 * a / 255;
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
        let p = shrink(400, 200, &px, 100, true);
        assert_eq!((p.w, p.h, p.data.len()), (100, 50, 100 * 50 * 4));
        assert_eq!(p.data[..4], [50, 100, 200, 255]);
        assert_eq!(shrink(1, 1, &[255, 255, 255, 0], 10, true).data, [0, 0, 0, 0]);
    }

    #[test]
    fn windows_reads_what_rust_does_not() {
        // A single red pixel as PNG.
        let png = b"\x89PNG\r\n\x1a\n\0\0\0\rIHDR\0\0\0\x01\0\0\0\x01\x08\x02\0\0\0\x90wS\xde\0\0\0\x0cIDATx\x9cc\xf8\xcf\xc0\0\0\x03\x01\x01\0\xc9\xfe\x92\xef\0\0\0\0IEND\xaeB`\x82";
        let p = decode(png, 64).unwrap();
        assert_eq!((p.w, p.h, &p.data[..]), (1, 1, &[0, 0, 255, 255][..]));
    }

    #[test]
    fn garbage_is_refused() {
        assert!(decode(b"", 100).is_none());
        assert!(decode(b"RIFF\0\0\0\0WEBPVP8 ", 100).is_none());
        assert!(decode(&[0xff, 0xd8, 0xff, 0xe0, 0, 4], 100).is_none());
    }
}
