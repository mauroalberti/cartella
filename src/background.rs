//! Background image: decoding (PNG/JPEG/BMP/GIF via `image`, (Geo)TIFF via our reader),
//! downscaling and a soft blur so panels stay readable.

use std::path::Path;

use egui::{Color32, ColorImage};

use crate::meta;
use crate::scan::ext_of;

/// Decode a common image format, downscaled so the long side is at most `max_side`.
/// Returns the image and the original size.
pub fn decode_std(path: &Path, max_side: usize) -> Result<(ColorImage, (usize, usize)), String> {
    let img = image::ImageReader::open(path)
        .map_err(|e| e.to_string())?
        .with_guessed_format()
        .map_err(|e| e.to_string())?
        .decode()
        .map_err(|e| e.to_string())?;
    let (w, h) = (img.width() as usize, img.height() as usize);
    let img = if w.max(h) > max_side {
        img.thumbnail(max_side as u32, max_side as u32)
    } else {
        img
    };
    let rgba = img.to_rgba8();
    let size = [rgba.width() as usize, rgba.height() as usize];
    Ok((
        ColorImage::from_rgba_unmultiplied(size, rgba.as_raw()),
        (w, h),
    ))
}

pub fn load(path: &Path, blur: bool) -> Result<ColorImage, String> {
    let ext = ext_of(path);
    let mut img = if ext == "tif" || ext == "tiff" {
        let info = meta::tiff::read(path)?;
        meta::preview::tiff_image(path, &info, 1600)?.0
    } else {
        decode_std(path, 1920)?.0
    };
    if blur {
        let r = (img.size[0].max(img.size[1]) / 220).max(2);
        box_blur(&mut img, r, 3);
    }
    // Transparent pixels (NoData) become dark, not see-through.
    for p in img.pixels.iter_mut() {
        if p.a() < 255 {
            let a = p.a() as u16;
            *p = Color32::from_rgb(
                (p.r() as u16 * a / 255) as u8,
                (p.g() as u16 * a / 255) as u8,
                (p.b() as u16 * a / 255) as u8,
            );
        }
    }
    Ok(img)
}

/// Separable box blur, `passes` times (≈ gaussian for 3 passes).
fn box_blur(img: &mut ColorImage, r: usize, passes: usize) {
    let (w, h) = (img.size[0], img.size[1]);
    if w < 3 || h < 3 {
        return;
    }
    let mut buf: Vec<[u32; 4]> = img
        .pixels
        .iter()
        .map(|c| [c.r() as u32, c.g() as u32, c.b() as u32, c.a() as u32])
        .collect();
    let mut tmp = buf.clone();
    let run = |src: &[[u32; 4]], dst: &mut [[u32; 4]], len: usize, stride: usize, start: usize| {
        let win = (2 * r + 1) as u32;
        let mut acc = [0u32; 4];
        let at = |i: isize| -> usize { start + (i.clamp(0, len as isize - 1) as usize) * stride };
        for i in -(r as isize)..=(r as isize) {
            let p = src[at(i)];
            for k in 0..4 {
                acc[k] += p[k];
            }
        }
        for i in 0..len {
            let o = start + i * stride;
            for k in 0..4 {
                dst[o][k] = acc[k] / win;
            }
            let add = src[at(i as isize + r as isize + 1)];
            let sub = src[at(i as isize - r as isize)];
            for k in 0..4 {
                acc[k] = acc[k] + add[k] - sub[k];
            }
        }
    };
    for _ in 0..passes {
        for y in 0..h {
            run(&buf, &mut tmp, w, 1, y * w);
        }
        for x in 0..w {
            run(&tmp, &mut buf, h, w, x);
        }
    }
    for (c, p) in img.pixels.iter_mut().zip(buf) {
        *c = Color32::from_rgba_premultiplied(p[0] as u8, p[1] as u8, p[2] as u8, p[3] as u8);
    }
}
