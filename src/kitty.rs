//! Native pure-Rust Kitty Graphics Protocol emitter with tmux Unicode Placeholders
//! and local `t=t` temp-file fast transfer.

use anyhow::Result;
use base64::Engine;
use std::io::{self, Write};
use std::sync::atomic::{AtomicU32, Ordering};

/// Official Kitty Unicode Placeholder combining diacritics (indices 0..296).
const DIACRITICS: &[char] = &[
    '\u{0305}', '\u{030D}', '\u{030E}', '\u{0310}', '\u{0312}', '\u{033D}', '\u{033E}', '\u{033F}',
    '\u{0346}', '\u{034A}', '\u{034B}', '\u{034C}', '\u{0350}', '\u{0351}', '\u{0352}', '\u{0357}',
    '\u{035B}', '\u{0363}', '\u{0364}', '\u{0365}', '\u{0366}', '\u{0367}', '\u{0368}', '\u{0369}',
    '\u{036A}', '\u{036B}', '\u{036C}', '\u{036D}', '\u{036E}', '\u{036F}', '\u{0483}', '\u{0484}',
    '\u{0485}', '\u{0486}', '\u{0487}', '\u{0592}', '\u{0593}', '\u{0594}', '\u{0595}', '\u{0597}',
    '\u{0598}', '\u{0599}', '\u{059C}', '\u{059D}', '\u{059E}', '\u{059F}', '\u{05A0}', '\u{05A1}',
    '\u{05A8}', '\u{05A9}', '\u{05AB}', '\u{05AC}', '\u{05AF}', '\u{05C4}', '\u{0610}', '\u{0611}',
    '\u{0612}', '\u{0613}', '\u{0614}', '\u{0615}', '\u{0616}', '\u{0617}', '\u{0657}', '\u{0658}',
    '\u{0659}', '\u{065A}', '\u{065B}', '\u{065D}', '\u{065E}', '\u{06D6}', '\u{06D7}', '\u{06D8}',
    '\u{06D9}', '\u{06DA}', '\u{06DB}', '\u{06DC}', '\u{06DF}', '\u{06E0}', '\u{06E1}', '\u{06E2}',
    '\u{06E4}', '\u{06E7}', '\u{06E8}', '\u{06EB}', '\u{06EC}', '\u{0730}', '\u{0732}', '\u{0733}',
    '\u{0735}', '\u{0736}', '\u{073A}', '\u{073D}', '\u{073F}', '\u{0740}', '\u{0741}', '\u{0743}',
    '\u{0745}', '\u{0747}', '\u{0749}', '\u{074A}', '\u{07EB}', '\u{07EC}', '\u{07ED}', '\u{07EE}',
    '\u{07EF}', '\u{07F0}', '\u{07F1}', '\u{07F3}', '\u{0816}', '\u{0817}', '\u{0818}', '\u{0819}',
    '\u{081B}', '\u{081C}', '\u{081D}', '\u{081E}', '\u{081F}', '\u{0820}', '\u{0821}', '\u{0822}',
    '\u{0823}', '\u{0825}', '\u{0826}', '\u{0827}', '\u{0829}', '\u{082A}', '\u{082B}', '\u{082C}',
    '\u{082D}', '\u{0951}', '\u{0953}', '\u{0954}', '\u{0F82}', '\u{0F83}', '\u{0F86}', '\u{0F87}',
    '\u{135D}', '\u{135E}', '\u{135F}', '\u{17DD}', '\u{193A}', '\u{1A17}', '\u{1A75}', '\u{1A76}',
    '\u{1A77}', '\u{1A78}', '\u{1A79}', '\u{1A7A}', '\u{1A7B}', '\u{1A7C}', '\u{1B6B}', '\u{1B6D}',
    '\u{1B6E}', '\u{1B6F}', '\u{1B70}', '\u{1B71}', '\u{1B72}', '\u{1B73}', '\u{1CD0}', '\u{1CD1}',
    '\u{1CD2}', '\u{1CDA}', '\u{1CDB}', '\u{1CE0}', '\u{1DC0}', '\u{1DC1}', '\u{1DC3}', '\u{1DC4}',
    '\u{1DC5}', '\u{1DC6}', '\u{1DC7}', '\u{1DC8}', '\u{1DC9}', '\u{1DCB}', '\u{1DCC}', '\u{1DD1}',
    '\u{1DD2}', '\u{1DD3}', '\u{1DD4}', '\u{1DD5}', '\u{1DD6}', '\u{1DD7}', '\u{1DD8}', '\u{1DD9}',
    '\u{1DDA}', '\u{1DDB}', '\u{1DDC}', '\u{1DDD}', '\u{1DDE}', '\u{1DDF}', '\u{1DE0}', '\u{1DE1}',
    '\u{1DE2}', '\u{1DE3}', '\u{1DE4}', '\u{1DE5}', '\u{1DE6}', '\u{1DFE}', '\u{20D0}', '\u{20D1}',
    '\u{20D4}', '\u{20D5}', '\u{20D6}', '\u{20D7}', '\u{20DB}', '\u{20DC}', '\u{20E1}', '\u{20E7}',
    '\u{20E9}', '\u{20F0}', '\u{2CEF}', '\u{2CF0}', '\u{2CF1}', '\u{2DE0}', '\u{2DE1}', '\u{2DE2}',
    '\u{2DE3}', '\u{2DE4}', '\u{2DE5}', '\u{2DE6}', '\u{2DE7}', '\u{2DE8}', '\u{2DE9}', '\u{2DEA}',
    '\u{2DEB}', '\u{2DEC}', '\u{2DED}', '\u{2DEE}', '\u{2DEF}', '\u{2DF0}', '\u{2DF1}', '\u{2DF2}',
    '\u{2DF3}', '\u{2DF4}', '\u{2DF5}', '\u{2DF6}', '\u{2DF7}', '\u{2DF8}', '\u{2DF9}', '\u{2DFA}',
    '\u{2DFB}', '\u{2DFC}', '\u{2DFD}', '\u{2DFE}', '\u{2DFF}', '\u{A66F}', '\u{A67C}', '\u{A67D}',
    '\u{A6F0}', '\u{A6F1}', '\u{A8E0}', '\u{A8E1}', '\u{A8E2}', '\u{A8E3}', '\u{A8E4}', '\u{A8E5}',
    '\u{A8E6}', '\u{A8E7}', '\u{A8E8}', '\u{A8E9}', '\u{A8EA}', '\u{A8EB}', '\u{A8EC}', '\u{A8ED}',
    '\u{A8EE}', '\u{A8EF}', '\u{A8F0}', '\u{A8F1}', '\u{AAB0}', '\u{AAB2}', '\u{AAB3}', '\u{AAB7}',
    '\u{AAB8}', '\u{AABE}', '\u{AABF}', '\u{AAC1}', '\u{FE20}', '\u{FE21}', '\u{FE22}', '\u{FE23}',
    '\u{FE24}', '\u{FE25}', '\u{FE26}', '\u{10A0F}', '\u{10A38}', '\u{1D185}', '\u{1D186}', '\u{1D187}',
    '\u{1D188}', '\u{1D189}', '\u{1D1AA}', '\u{1D1AB}', '\u{1D1AC}', '\u{1D1AD}', '\u{1D242}', '\u{1D243}',
];

static NEXT_IMG_SEQ: AtomicU32 = AtomicU32::new(1);

fn next_image_id() -> u32 {
    let pid = std::process::id();
    let seq = NEXT_IMG_SEQ.fetch_add(1, Ordering::Relaxed);
    let raw = (pid.wrapping_mul(2654435761) ^ seq.wrapping_mul(40503)) & 0x00FF_FFFF;
    if raw == 0 { 1 } else { raw }
}

pub fn in_tmux() -> bool {
    std::env::var_os("TMUX").is_some()
}

pub fn is_ssh() -> bool {
    std::env::var_os("SSH_CONNECTION").is_some()
        || std::env::var_os("SSH_CLIENT").is_some()
        || std::env::var_os("SSH_TTY").is_some()
}

fn push_apc(out: &mut Vec<u8>, header: &str, payload: &[u8], use_tmux: bool) {
    if use_tmux {
        out.extend_from_slice(b"\x1bPtmux;\x1b\x1b_G");
        out.extend_from_slice(header.as_bytes());
        if !payload.is_empty() {
            out.push(b';');
            out.extend_from_slice(payload);
        }
        out.extend_from_slice(b"\x1b\x1b\\\x1b\\");
    } else {
        out.extend_from_slice(b"\x1b_G");
        out.extend_from_slice(header.as_bytes());
        if !payload.is_empty() {
            out.push(b';');
            out.extend_from_slice(payload);
        }
        out.extend_from_slice(b"\x1b\\");
    }
}

pub fn terminal_pane_window_size() -> Option<(u16, u16, u16, u16)> {
    if let (Ok(c_str), Ok(l_str)) = (
        std::env::var("FZF_PREVIEW_COLUMNS"),
        std::env::var("FZF_PREVIEW_LINES"),
    ) {
        if let (Ok(cols), Ok(rows)) = (c_str.parse::<u16>(), l_str.parse::<u16>()) {
            if cols > 0 && rows > 0 {
                return Some((cols, rows, cols.saturating_mul(10), rows.saturating_mul(20)));
            }
        }
    }

    unsafe {
        let mut ws: libc::winsize = std::mem::zeroed();
        for fd in [libc::STDOUT_FILENO, libc::STDERR_FILENO, libc::STDIN_FILENO] {
            if libc::ioctl(fd, libc::TIOCGWINSZ, &mut ws) == 0 && ws.ws_col > 0 && ws.ws_row > 0 {
                let cols = ws.ws_col;
                let rows = ws.ws_row.saturating_sub(3).max(4);
                let (wpx, hpx) = if ws.ws_xpixel > 0 && ws.ws_ypixel > 0 {
                    let cell_h = ws.ws_ypixel as f32 / ws.ws_row as f32;
                    (ws.ws_xpixel, (cell_h * rows as f32).round().max(16.0) as u16)
                } else {
                    (cols.saturating_mul(10), rows.saturating_mul(20))
                };
                return Some((cols, rows, wpx, hpx));
            }
        }
        None
    }
}

/// Auto-detect an optimal pixel width from the terminal's actual pixel dimensions (if reported).
pub fn auto_pixel_width() -> Option<u32> {
    unsafe {
        let mut ws: libc::winsize = std::mem::zeroed();
        for fd in [libc::STDOUT_FILENO, libc::STDERR_FILENO, libc::STDIN_FILENO] {
            if libc::ioctl(fd, libc::TIOCGWINSZ, &mut ws) == 0 && ws.ws_xpixel > 0 {
                return Some((ws.ws_xpixel as u32).clamp(320, 2400));
            }
        }
    }
    if let Ok(c_str) = std::env::var("FZF_PREVIEW_COLUMNS") {
        if let Ok(cols) = c_str.parse::<u32>() {
            if cols > 0 {
                return Some((cols * 12).clamp(320, 1600));
            }
        }
    }
    None
}

pub fn compute_cell_placement(img_w: u32, img_h: u32, cols_override: Option<u32>) -> (u32, u32) {
    let img_w = img_w.max(1) as f32;
    let img_h = img_h.max(1) as f32;
    let max_dim = DIACRITICS.len() as u32;

    if let Some((pcols, prows, wpx, hpx)) = terminal_pane_window_size() {
        let cell_w = (wpx as f32 / pcols.max(1) as f32).max(1.0);
        let cell_h = (hpx as f32 / prows.max(1) as f32).max(1.0);

        if let Some(c) = cols_override.filter(|&c| c > 0) {
            let c = c.min(max_dim);
            let r = ((c as f32 * cell_w * img_h) / (img_w * cell_h))
                .round()
                .max(1.0) as u32;
            return (c, r.min(max_dim));
        }

        let scale = (wpx as f32 / img_w).min(hpx as f32 / img_h);
        let c = ((img_w * scale) / cell_w).round().max(1.0) as u32;
        let r = ((img_h * scale) / cell_h).round().max(1.0) as u32;
        return (
            c.min(pcols as u32).min(max_dim),
            r.min(prows as u32).min(max_dim),
        );
    }

    let c = cols_override.filter(|&c| c > 0).unwrap_or(80).min(max_dim);
    let r = ((c as f32) * (img_h / img_w) * 0.5).round().max(1.0) as u32;
    (c, r.min(max_dim))
}

pub fn display_png_in_kitty(
    png_bytes: &[u8],
    img_w: u32,
    img_h: u32,
    cols: Option<u32>,
    tmux_pt: Option<bool>,
) -> Result<()> {
    let use_tmux = tmux_pt.unwrap_or_else(in_tmux);
    let (target_cols, target_rows) = compute_cell_placement(img_w, img_h, cols);

    // Local fast path: use Kitty `t=t` temporary-file transfer (avoids base64 streaming over PTY).
    // Kitty requires "tty-graphics-protocol" in the temp file path for `t=t` auto-unlink.
    if !use_tmux && !is_ssh() {
        let seq = NEXT_IMG_SEQ.fetch_add(1, Ordering::Relaxed);
        let tmp_path = std::env::temp_dir()
            .join(format!("rawcat-tty-graphics-protocol-{}-{}.png", std::process::id(), seq));
        if std::fs::write(&tmp_path, png_bytes).is_ok() {
            let path_b64 = base64::engine::general_purpose::STANDARD
                .encode(tmp_path.to_string_lossy().as_bytes());
            let mut out = Vec::with_capacity(path_b64.len() + 64);
            let header = format!("a=T,f=100,t=t,q=2,c={},r={}", target_cols, target_rows);
            push_apc(&mut out, &header, path_b64.as_bytes(), false);
            out.push(b'\n');
            let mut stdout = io::stdout().lock();
            stdout.write_all(&out)?;
            stdout.flush()?;
            return Ok(());
        }
    }

    let b64 = base64::engine::general_purpose::STANDARD.encode(png_bytes);
    let b64_bytes = b64.as_bytes();

    let num_chunks = (b64_bytes.len() + 4095) / 4096;
    let placeholder_est = if use_tmux {
        (target_rows as usize) * (target_cols as usize) * 10 + 64
    } else {
        4
    };
    let mut out = Vec::with_capacity(b64_bytes.len() + num_chunks * 48 + placeholder_est);

    let img_id = if use_tmux { next_image_id() } else { 0 };

    let mut offset = 0;
    let mut first = true;
    while offset < b64_bytes.len() {
        let end = (offset + 4096).min(b64_bytes.len());
        let chunk = &b64_bytes[offset..end];
        offset = end;
        let more = if offset < b64_bytes.len() { 1 } else { 0 };

        let header = if first {
            first = false;
            if use_tmux {
                format!(
                    "a=T,f=100,t=d,q=2,U=1,c={},r={},i={},m={}",
                    target_cols, target_rows, img_id, more
                )
            } else {
                format!(
                    "a=T,f=100,t=d,q=2,c={},r={},m={}",
                    target_cols, target_rows, more
                )
            }
        } else {
            format!("m={}", more)
        };

        push_apc(&mut out, &header, chunk, use_tmux);
    }

    if use_tmux {
        let r_col = (img_id >> 16) & 0xFF;
        let g_col = (img_id >> 8) & 0xFF;
        let b_col = img_id & 0xFF;
        let mut grid = String::with_capacity(placeholder_est);
        use std::fmt::Write as _;
        let _ = write!(grid, "\x1b[38:2:{}:{}:{}m", r_col, g_col, b_col);
        for row in 0..target_rows as usize {
            if row > 0 {
                grid.push('\n');
            }
            let row_diac = DIACRITICS[row];
            for col in 0..target_cols as usize {
                grid.push('\u{10EEEE}');
                grid.push(row_diac);
                grid.push(DIACRITICS[col]);
            }
        }
        grid.push_str("\x1b[39m\n");
        out.extend_from_slice(grid.as_bytes());
    } else {
        out.push(b'\n');
    }

    let mut stdout = io::stdout().lock();
    stdout.write_all(&out)?;
    stdout.flush()?;
    Ok(())
}

pub fn clear_kitty(tmux_pt: Option<bool>) {
    let use_tmux = tmux_pt.unwrap_or_else(in_tmux);
    let mut out = Vec::with_capacity(32);
    push_apc(&mut out, "a=d,d=A,q=2", b"", use_tmux);
    let mut stdout = io::stdout().lock();
    let _ = stdout.write_all(&out);
    let _ = stdout.flush();
}
