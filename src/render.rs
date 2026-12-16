//! Multi-protocol terminal image renderer:
//! - Kitty Graphics Protocol (Kitty, Ghostty, WezTerm, Konsole; native tmux placeholders)
//! - iTerm2 Inline Images Protocol (OSC 1337)
//! - Sixel (216-color RGB cube with RLE compression)
//! - Universal Truecolor Unicode Half-Blocks (`▀` — works in any 24-bit terminal)

use crate::kitty;
use anyhow::Result;
use base64::Engine;
use clap::ValueEnum;
use image::RgbImage;
use std::io::{self, Write};

#[derive(Copy, Clone, Debug, Eq, PartialEq, ValueEnum)]
pub enum Protocol {
    Auto,
    Kitty,
    Iterm2,
    Sixel,
    Blocks,
}

pub fn resolve_protocol(proto: Protocol) -> Protocol {
    if proto != Protocol::Auto {
        return proto;
    }
    if std::env::var_os("KITTY_WINDOW_ID").is_some()
        || std::env::var_os("GHOSTTY_RESOURCES_DIR").is_some()
    {
        return Protocol::Kitty;
    }
    let term = std::env::var("TERM").unwrap_or_default().to_ascii_lowercase();
    let term_prog = std::env::var("TERM_PROGRAM")
        .unwrap_or_default()
        .to_ascii_lowercase();

    if term.contains("kitty")
        || term.contains("ghostty")
        || term_prog.contains("ghostty")
        || term_prog.contains("wezterm")
        || term_prog.contains("kitty")
    {
        return Protocol::Kitty;
    }
    if term_prog.contains("iterm") || std::env::var_os("ITERM_SESSION_ID").is_some() {
        return Protocol::Iterm2;
    }
    if term.starts_with("foot") || term.contains("mlterm") {
        return Protocol::Sixel;
    }
    // Inside tmux over SSH, default to Kitty (rawcat's primary workflow)
    if kitty::in_tmux() {
        return Protocol::Kitty;
    }
    Protocol::Blocks
}

pub fn display_image(
    proto: Protocol,
    img: Option<&RgbImage>,
    png_bytes: &[u8],
    img_w: u32,
    img_h: u32,
    cols: Option<u32>,
    tmux_pt: Option<bool>,
) -> Result<()> {
    match resolve_protocol(proto) {
        Protocol::Kitty | Protocol::Auto => {
            kitty::display_png_in_kitty(png_bytes, img_w, img_h, cols, tmux_pt)
        }
        Protocol::Iterm2 => display_iterm2(png_bytes, img_w, img_h, cols, tmux_pt),
        Protocol::Sixel => {
            if let Some(rgb) = img {
                display_sixel(rgb, tmux_pt)
            } else {
                let decoded = image::load_from_memory(png_bytes)?.to_rgb8();
                display_sixel(&decoded, tmux_pt)
            }
        }
        Protocol::Blocks => {
            if let Some(rgb) = img {
                display_halfblocks(rgb, cols)
            } else {
                let decoded = image::load_from_memory(png_bytes)?.to_rgb8();
                display_halfblocks(&decoded, cols)
            }
        }
    }
}

fn display_iterm2(
    png_bytes: &[u8],
    img_w: u32,
    img_h: u32,
    cols: Option<u32>,
    tmux_pt: Option<bool>,
) -> Result<()> {
    let use_tmux = tmux_pt.unwrap_or_else(kitty::in_tmux);
    let (target_cols, _) = kitty::compute_cell_placement(img_w, img_h, cols);
    let b64 = base64::engine::general_purpose::STANDARD.encode(png_bytes);
    let mut out = Vec::with_capacity(b64.len() + 128);
    if use_tmux {
        out.extend_from_slice(b"\x1bPtmux;\x1b\x1b]1337;File=inline=1;preserveAspectRatio=1;width=");
        out.extend_from_slice(target_cols.to_string().as_bytes());
        out.extend_from_slice(b";size=");
        out.extend_from_slice(png_bytes.len().to_string().as_bytes());
        out.push(b':');
        out.extend_from_slice(b64.as_bytes());
        out.extend_from_slice(b"\x07\x1b\\\n");
    } else {
        out.extend_from_slice(b"\x1b]1337;File=inline=1;preserveAspectRatio=1;width=");
        out.extend_from_slice(target_cols.to_string().as_bytes());
        out.extend_from_slice(b";size=");
        out.extend_from_slice(png_bytes.len().to_string().as_bytes());
        out.push(b':');
        out.extend_from_slice(b64.as_bytes());
        out.extend_from_slice(b"\x07\n");
    }
    let mut stdout = io::stdout().lock();
    stdout.write_all(&out)?;
    stdout.flush()?;
    Ok(())
}

/// Pure-Rust 216-color (6x6x6 RGB cube) Sixel encoder with RLE compression.
fn display_sixel(img: &RgbImage, tmux_pt: Option<bool>) -> Result<()> {
    let use_tmux = tmux_pt.unwrap_or_else(kitty::in_tmux);
    let (w, h) = (img.width() as usize, img.height() as usize);
    let raw = img.as_raw();

    // Map each pixel to 6x6x6 palette index (0..216)
    let mut indices = vec![0u8; w * h];
    let mut used = [false; 216];
    for i in 0..(w * h) {
        let r = ((raw[i * 3] as u16 * 5 + 127) / 255) as u8;
        let g = ((raw[i * 3 + 1] as u16 * 5 + 127) / 255) as u8;
        let b = ((raw[i * 3 + 2] as u16 * 5 + 127) / 255) as u8;
        let idx = r * 36 + g * 6 + b;
        indices[i] = idx;
        used[idx as usize] = true;
    }

    let mut out = String::with_capacity(w * h / 2 + 4096);
    use std::fmt::Write as _;
    if use_tmux {
        out.push_str("\x1bPtmux;\x1b\x1bPq");
    } else {
        out.push_str("\x1bPq");
    }
    let _ = write!(out, "\"1;1;{};{}", w, h);

    // Emit only used palette entries
    for (idx, &is_used) in used.iter().enumerate() {
        if !is_used {
            continue;
        }
        let r = (idx / 36) * 20;
        let g = ((idx / 6) % 6) * 20;
        let b = (idx % 6) * 20;
        let _ = write!(out, "#{};2;{};{};{}", idx, r, g, b);
    }

    // Emit 6-row Sixel bands
    let mut band_colors = [false; 216];
    for y0 in (0..h).step_by(6) {
        band_colors.fill(false);
        let y_end = (y0 + 6).min(h);
        for y in y0..y_end {
            let row_off = y * w;
            for x in 0..w {
                band_colors[indices[row_off + x] as usize] = true;
            }
        }
        let mut first_in_band = true;
        for color in 0u8..216 {
            if !band_colors[color as usize] {
                continue;
            }
            if !first_in_band {
                out.push('$');
            }
            first_in_band = false;
            let _ = write!(out, "#{}", color);

            let mut run_ch: u8 = 0;
            let mut run_len: usize = 0;
            for x in 0..w {
                let mut mask = 0u8;
                for bit in 0..(y_end - y0) {
                    if indices[(y0 + bit) * w + x] == color {
                        mask |= 1 << bit;
                    }
                }
                let ch = mask + 63;
                if ch == run_ch {
                    run_len += 1;
                } else {
                    flush_sixel_run(&mut out, run_ch, run_len);
                    run_ch = ch;
                    run_len = 1;
                }
            }
            flush_sixel_run(&mut out, run_ch, run_len);
        }
        out.push('-');
    }

    if use_tmux {
        out.push_str("\x1b\x1b\\\x1b\\\n");
    } else {
        out.push_str("\x1b\\\n");
    }

    let mut stdout = io::stdout().lock();
    stdout.write_all(out.as_bytes())?;
    stdout.flush()?;
    Ok(())
}

#[inline]
fn flush_sixel_run(out: &mut String, ch: u8, len: usize) {
    if len == 0 {
        return;
    }
    if len >= 4 {
        use std::fmt::Write as _;
        let _ = write!(out, "!{}{}", len, ch as char);
    } else {
        for _ in 0..len {
            out.push(ch as char);
        }
    }
}

/// Universal 24-bit truecolor UTF-8 half-block (`▀`) renderer.
fn display_halfblocks(img: &RgbImage, cols_override: Option<u32>) -> Result<()> {
    let (target_cols, target_rows) = kitty::compute_cell_placement(img.width(), img.height(), cols_override);
    let dst_w = target_cols.max(2);
    let dst_h = (target_rows * 2).max(2);

    let small = image::imageops::resize(img, dst_w, dst_h, image::imageops::FilterType::Triangle);
    let raw = small.as_raw();
    let w = dst_w as usize;
    let h = dst_h as usize;

    let mut out = String::with_capacity(w * (h / 2) * 28 + 64);
    use std::fmt::Write as _;
    for y in (0..h).step_by(2) {
        let top_off = y * w * 3;
        let bot_off = if y + 1 < h { (y + 1) * w * 3 } else { top_off };
        for x in 0..w {
            let ti = top_off + x * 3;
            let bi = bot_off + x * 3;
            let _ = write!(
                out,
                "\x1b[38;2;{};{};{};48;2;{};{};{}m▀",
                raw[ti], raw[ti + 1], raw[ti + 2], raw[bi], raw[bi + 1], raw[bi + 2]
            );
        }
        out.push_str("\x1b[0m\n");
    }

    let mut stdout = io::stdout().lock();
    stdout.write_all(out.as_bytes())?;
    stdout.flush()?;
    Ok(())
}
