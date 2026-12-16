//! Contact sheet (`--grid`) and side-by-side compare (`--compare`) image stitchers.

use crate::decode_preview;
use anyhow::{anyhow, Result};
use image::{Rgb, RgbImage};
use rayon::prelude::*;
use std::path::PathBuf;

/// Minimal 3x5 bitmap digits 0..9 for crisp zero-dependency cell index badges.
const DIGITS_3X5: [[u8; 5]; 10] = [
    [0b111, 0b101, 0b101, 0b101, 0b111], // 0
    [0b010, 0b110, 0b010, 0b010, 0b111], // 1
    [0b111, 0b001, 0b111, 0b100, 0b111], // 2
    [0b111, 0b001, 0b111, 0b001, 0b111], // 3
    [0b101, 0b101, 0b111, 0b001, 0b001], // 4
    [0b111, 0b100, 0b111, 0b001, 0b111], // 5
    [0b111, 0b100, 0b111, 0b101, 0b111], // 6
    [0b111, 0b001, 0b001, 0b010, 0b010], // 7
    [0b111, 0b101, 0b111, 0b101, 0b111], // 8
    [0b111, 0b101, 0b111, 0b001, 0b111], // 9
];

fn draw_badge(canvas: &mut RgbImage, x0: u32, y0: u32, num: usize) {
    let text = num.to_string();
    let scale = 2u32;
    let char_w = 3 * scale;
    let char_h = 5 * scale;
    let pad = 4u32;
    let box_w = text.len() as u32 * (char_w + 2) + pad * 2 - 2;
    let box_h = char_h + pad * 2;
    let (cw, ch) = (canvas.width(), canvas.height());

    // Semi-opaque dark pill background
    for dy in 0..box_h {
        let py = y0 + dy;
        if py >= ch {
            break;
        }
        for dx in 0..box_w {
            let px = x0 + dx;
            if px >= cw {
                break;
            }
            let p = canvas.get_pixel_mut(px, py);
            p[0] = (p[0] as u16 / 4) as u8;
            p[1] = (p[1] as u16 / 4) as u8;
            p[2] = (p[2] as u16 / 4) as u8;
        }
    }

    let fg = Rgb([235, 238, 242]);
    let mut cx = x0 + pad;
    for ch_byte in text.bytes() {
        if !ch_byte.is_ascii_digit() {
            continue;
        }
        let glyph = DIGITS_3X5[(ch_byte - b'0') as usize];
        for (row, &bits) in glyph.iter().enumerate() {
            for col in 0..3 {
                if (bits >> (2 - col)) & 1 == 1 {
                    for sy in 0..scale {
                        for sx in 0..scale {
                            let px = cx + col as u32 * scale + sx;
                            let py = y0 + pad + row as u32 * scale + sy;
                            if px < cw && py < ch {
                                canvas.put_pixel(px, py, fg);
                            }
                        }
                    }
                }
            }
        }
        cx += char_w + 2;
    }
}

fn blit_centered(canvas: &mut RgbImage, img: &RgbImage, cell_x: u32, cell_y: u32, cell_w: u32, cell_h: u32) {
    let (iw, ih) = (img.width(), img.height());
    let scale = (cell_w as f32 / iw.max(1) as f32).min(cell_h as f32 / ih.max(1) as f32);
    let fit_w = ((iw as f32 * scale).round() as u32).clamp(1, cell_w);
    let fit_h = ((ih as f32 * scale).round() as u32).clamp(1, cell_h);

    let resized = if fit_w != iw || fit_h != ih {
        image::imageops::resize(img, fit_w, fit_h, image::imageops::FilterType::Triangle)
    } else {
        img.clone()
    };

    let ox = cell_x + (cell_w - fit_w) / 2;
    let oy = cell_y + (cell_h - fit_h) / 2;
    let (cw, ch) = (canvas.width(), canvas.height());
    for y in 0..fit_h {
        let dy = oy + y;
        if dy >= ch {
            break;
        }
        for x in 0..fit_w {
            let dx = ox + x;
            if dx >= cw {
                break;
            }
            canvas.put_pixel(dx, dy, *resized.get_pixel(x, y));
        }
    }
}

/// Parallel-decode images and stitch them into a numbered contact sheet.
pub fn build_contact_sheet(
    paths: &[PathBuf],
    grid_cols: usize,
    total_width: u32,
    full_decode: bool,
) -> Result<(RgbImage, Vec<String>)> {
    if paths.is_empty() {
        return Err(anyhow!("No images for contact sheet"));
    }
    let cols = grid_cols.clamp(1, 8).min(paths.len());
    let rows = (paths.len() + cols - 1) / cols;
    let gap = 8u32;
    let sheet_w = total_width.max(480);
    let cell_w = ((sheet_w.saturating_sub(gap * (cols as u32 + 1))) / cols as u32).max(64);
    let cell_h = ((cell_w as f32 * 2.0 / 3.0).round() as u32).max(48);

    let decoded: Vec<(usize, PathBuf, Option<RgbImage>)> = paths
        .par_iter()
        .enumerate()
        .map(|(i, p)| {
            let img = decode_preview(p, full_decode, cell_w.max(320), false)
                .ok()
                .map(|d| d.image);
            (i, p.clone(), img)
        })
        .collect();

    let out_w = cols as u32 * cell_w + (cols as u32 + 1) * gap;
    let out_h = rows as u32 * cell_h + (rows as u32 + 1) * gap;
    let mut canvas = RgbImage::from_pixel(out_w, out_h, Rgb([18, 18, 22]));
    let mut legend = Vec::with_capacity(paths.len());

    for (i, path, maybe_img) in decoded {
        let r = (i / cols) as u32;
        let c = (i % cols) as u32;
        let cx = gap + c * (cell_w + gap);
        let cy = gap + r * (cell_h + gap);

        // Subtle cell frame
        for y in cy..(cy + cell_h) {
            for x in cx..(cx + cell_w) {
                canvas.put_pixel(x, y, Rgb([26, 26, 32]));
            }
        }

        if let Some(img) = maybe_img {
            blit_centered(&mut canvas, &img, cx, cy, cell_w, cell_h);
        }
        draw_badge(&mut canvas, cx + 4, cy + 4, i + 1);

        let name = path
            .file_name()
            .and_then(|s| s.to_str())
            .unwrap_or("image");
        legend.push(format!("[{}] {}", i + 1, name));
    }

    Ok((canvas, legend))
}

/// Stitch 2 or more images side-by-side at a common height with a clean divider.
pub fn build_side_by_side(images: &[RgbImage], max_total_width: u32) -> Result<RgbImage> {
    if images.len() < 2 {
        return Err(anyhow!("--compare requires at least 2 images"));
    }
    let gap = 6u32;
    let target_h = images.iter().map(|i| i.height()).min().unwrap_or(480).max(64);
    let scaled: Vec<RgbImage> = images
        .iter()
        .map(|img| {
            let new_w = ((img.width() as f32 * target_h as f32) / img.height().max(1) as f32)
                .round()
                .max(1.0) as u32;
            if new_w != img.width() || target_h != img.height() {
                image::imageops::resize(img, new_w, target_h, image::imageops::FilterType::Triangle)
            } else {
                img.clone()
            }
        })
        .collect();

    let raw_total_w: u32 = scaled.iter().map(|i| i.width()).sum::<u32>()
        + gap * (scaled.len() as u32 - 1);
    let mut canvas = RgbImage::from_pixel(raw_total_w, target_h, Rgb([36, 36, 42]));
    let mut x_off = 0u32;
    for img in &scaled {
        for y in 0..img.height() {
            for x in 0..img.width() {
                canvas.put_pixel(x_off + x, y, *img.get_pixel(x, y));
            }
        }
        x_off += img.width() + gap;
    }

    if max_total_width > 0 && canvas.width() > max_total_width {
        let new_h = ((canvas.height() as f32 * max_total_width as f32) / canvas.width() as f32)
            .round()
            .max(1.0) as u32;
        return Ok(image::imageops::resize(
            &canvas,
            max_total_width,
            new_h,
            image::imageops::FilterType::Triangle,
        ));
    }
    Ok(canvas)
}
