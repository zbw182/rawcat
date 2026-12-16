//! Interactive terminal RAW viewer & quick culler (`rawcat dir/` or `rawcat -I ...`).
//!
//! Controls:
//!   j/l/Right/Space : next photo
//!   k/h/Left        : previous photo
//!   g / G           : first / last photo
//!   z               : toggle 100% center focus zoom
//!   i               : toggle EXIF + histogram bar
//!   d               : toggle full RAW demosaic
//!   p               : pick / unpick current photo (prints picks on exit)
//!   q / Esc         : quit

use crate::{decode_preview, encode_png, hist, kitty, render, DecodedPreview};
use anyhow::{anyhow, Result};
use image::RgbImage;
use std::collections::{BTreeSet, HashMap};
use std::fs::OpenOptions;
use std::io::{self, Write};
use std::os::unix::io::AsRawFd;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::Instant;

struct RawTermGuard {
    fd: libc::c_int,
    old: libc::termios,
}

impl RawTermGuard {
    fn enter(fd: libc::c_int) -> Result<Self> {
        unsafe {
            if libc::isatty(fd) == 0 {
                return Err(anyhow!("Interactive mode requires a TTY"));
            }
            let mut old: libc::termios = std::mem::zeroed();
            if libc::tcgetattr(fd, &mut old) != 0 {
                return Err(anyhow!("tcgetattr failed"));
            }
            let mut raw = old;
            raw.c_lflag &= !(libc::ICANON | libc::ECHO);
            raw.c_cc[libc::VMIN] = 1;
            raw.c_cc[libc::VTIME] = 0;
            libc::tcsetattr(fd, libc::TCSANOW, &raw);
            Ok(Self { fd, old })
        }
    }
}

impl Drop for RawTermGuard {
    fn drop(&mut self) {
        unsafe {
            libc::tcsetattr(self.fd, libc::TCSADRAIN, &self.old);
        }
    }
}

#[derive(Copy, Clone, Debug, Eq, PartialEq)]
enum Key {
    Next,
    Prev,
    First,
    Last,
    Zoom,
    Info,
    Demosaic,
    Pick,
    Quit,
    Other,
}

fn read_key(fd: libc::c_int) -> Key {
    let mut b = [0u8; 1];
    let n = unsafe { libc::read(fd, b.as_mut_ptr() as *mut libc::c_void, 1) };
    if n <= 0 {
        return Key::Quit;
    }
    match b[0] {
        b'q' | b'Q' | 3 => Key::Quit,
        b'j' | b'l' | b' ' | b'n' => Key::Next,
        b'k' | b'h' | b'b' => Key::Prev,
        b'g' => Key::First,
        b'G' => Key::Last,
        b'z' | b'Z' => Key::Zoom,
        b'i' | b'I' => Key::Info,
        b'd' | b'D' => Key::Demosaic,
        b'p' | b'P' => Key::Pick,
        0x1B => {
            // Check for arrow escape sequence (\x1b[A/B/C/D) with short non-blocking poll
            let mut pfd = libc::pollfd {
                fd,
                events: libc::POLLIN,
                revents: 0,
            };
            let ready = unsafe { libc::poll(&mut pfd, 1, 25) };
            if ready > 0 {
                let mut seq = [0u8; 2];
                let n2 = unsafe { libc::read(fd, seq.as_mut_ptr() as *mut libc::c_void, 2) };
                if n2 == 2 && seq[0] == b'[' {
                    return match seq[1] {
                        b'C' | b'B' => Key::Next, // Right / Down
                        b'D' | b'A' => Key::Prev, // Left / Up
                        _ => Key::Other,
                    };
                }
            }
            Key::Quit
        }
        _ => Key::Other,
    }
}

struct CachedFrame {
    decoded: DecodedPreview,
    png_bytes: Vec<u8>,
}

type FrameKey = (usize, bool, bool); // (index, full_decode, zoom)

fn crop_center_zoom(img: &RgbImage, target_w: u32) -> RgbImage {
    let (w, h) = (img.width(), img.height());
    let crop_w = target_w.clamp(240, w).min(w);
    let crop_h = ((crop_w as f32 * 2.0 / 3.0).round() as u32).clamp(160, h).min(h);
    let x0 = (w - crop_w) / 2;
    let y0 = (h - crop_h) / 2;
    image::imageops::crop_imm(img, x0, y0, crop_w, crop_h).to_image()
}

fn load_frame(
    paths: &[PathBuf],
    idx: usize,
    full_decode: bool,
    zoom: bool,
    max_width: u32,
    ssh_compress: bool,
) -> Result<CachedFrame> {
    let path = &paths[idx];
    let req_width = if zoom { 0 } else { max_width };
    let mut decoded = decode_preview(path, full_decode, req_width, true)?;
    if zoom {
        decoded.image = crop_center_zoom(&decoded.image, max_width.max(640));
    }
    let png_bytes = encode_png(&decoded.image, ssh_compress)?;
    Ok(CachedFrame { decoded, png_bytes })
}

pub struct TuiOptions {
    pub max_width: u32,
    pub cols: Option<u32>,
    pub full_decode: bool,
    pub show_info: bool,
    pub protocol: render::Protocol,
    pub tmux_pt: Option<bool>,
    pub ssh_compress: bool,
}

pub fn run_interactive(paths: &[PathBuf], opts: &TuiOptions) -> Result<Vec<PathBuf>> {
    if paths.is_empty() {
        return Ok(Vec::new());
    }

    let tty = OpenOptions::new().read(true).write(true).open("/dev/tty")?;
    let fd = tty.as_raw_fd();
    let _guard = RawTermGuard::enter(fd)?;

    let cache: Arc<Mutex<HashMap<FrameKey, Arc<CachedFrame>>>> =
        Arc::new(Mutex::new(HashMap::new()));
    let mut picks: BTreeSet<usize> = BTreeSet::new();
    let mut idx: usize = 0;
    let mut show_info = opts.show_info;
    let mut full_decode = opts.full_decode;
    let mut zoom = false;

    loop {
        let t0 = Instant::now();
        let key = (idx, full_decode, zoom);
        let frame_opt = {
            let guard = cache.lock().unwrap();
            guard.get(&key).cloned()
        };
        let frame = match frame_opt {
            Some(f) => f,
            None => {
                let loaded = Arc::new(load_frame(
                    paths,
                    idx,
                    full_decode,
                    zoom,
                    opts.max_width,
                    opts.ssh_compress,
                )?);
                let mut guard = cache.lock().unwrap();
                if guard.len() > 10 {
                    guard.clear();
                }
                guard.insert(key, Arc::clone(&loaded));
                loaded
            }
        };
        let elapsed_ms = t0.elapsed().as_secs_f64() * 1000.0;

        // Clear screen & previous Kitty graphics, move cursor home
        if matches!(
            render::resolve_protocol(opts.protocol),
            render::Protocol::Kitty | render::Protocol::Auto
        ) {
            kitty::clear_kitty(opts.tmux_pt);
        }
        {
            let mut out = io::stdout().lock();
            let _ = write!(out, "\x1b[2J\x1b[H");
            let _ = out.flush();
        }

        let (w, h) = (frame.decoded.image.width(), frame.decoded.image.height());
        render::display_image(
            opts.protocol,
            Some(&frame.decoded.image),
            &frame.png_bytes,
            w,
            h,
            opts.cols,
            opts.tmux_pt,
        )?;

        let fname = paths[idx]
            .file_name()
            .and_then(|s| s.to_str())
            .unwrap_or("image");
        let pick_badge = if picks.contains(&idx) {
            "\x1b[1;33m★ PICKED\x1b[0m "
        } else {
            ""
        };
        let mode_badge = format!(
            "{}{}",
            if zoom { "[1:1 ZOOM] " } else { "" },
            if full_decode { "[RAW] " } else { "" }
        );

        let mut stderr = io::stderr().lock();
        let _ = writeln!(
            stderr,
            "{}\x1b[1m[{}/{}]\x1b[0m {} \x1b[36m{}\x1b[0m\x1b[2m({}x{} · {:.0}ms · {} picked)\x1b[0m",
            pick_badge,
            idx + 1,
            paths.len(),
            fname,
            mode_badge,
            w,
            h,
            elapsed_ms,
            picks.len()
        );
        if show_info {
            let exif_str = frame.decoded.exif.format_compact();
            let hist_str = hist::format_histogram(&frame.decoded.image, 28);
            if !exif_str.is_empty() {
                let _ = writeln!(stderr, "\x1b[2m{}\x1b[0m  {}", exif_str, hist_str);
            } else {
                let _ = writeln!(stderr, "{}", hist_str);
            }
        }
        let _ = write!(
            stderr,
            "\x1b[2m[j/k] nav  [z] zoom  [i] exif/hist  [d] raw  [p] pick  [q] quit\x1b[0m"
        );
        let _ = stderr.flush();
        drop(stderr);

        // Background prefetch next/prev frame for instant flipping
        if !zoom {
            let mut neighbors = Vec::new();
            if idx + 1 < paths.len() {
                neighbors.push(idx + 1);
            }
            if idx > 0 {
                neighbors.push(idx - 1);
            }
            for n_idx in neighbors {
                let n_key = (n_idx, full_decode, false);
                let already = cache.lock().unwrap().contains_key(&n_key);
                if !already {
                    let c_ref = Arc::clone(&cache);
                    let p_clone = paths.to_vec();
                    let mw = opts.max_width;
                    let sc = opts.ssh_compress;
                    std::thread::spawn(move || {
                        if let Ok(f) = load_frame(&p_clone, n_idx, full_decode, false, mw, sc) {
                            let mut g = c_ref.lock().unwrap();
                            if g.len() <= 12 {
                                g.insert(n_key, Arc::new(f));
                            }
                        }
                    });
                }
            }
        }

        match read_key(fd) {
            Key::Next => {
                if idx + 1 < paths.len() {
                    idx += 1;
                    zoom = false;
                }
            }
            Key::Prev => {
                if idx > 0 {
                    idx -= 1;
                    zoom = false;
                }
            }
            Key::First => {
                idx = 0;
                zoom = false;
            }
            Key::Last => {
                idx = paths.len().saturating_sub(1);
                zoom = false;
            }
            Key::Zoom => zoom = !zoom,
            Key::Info => show_info = !show_info,
            Key::Demosaic => full_decode = !full_decode,
            Key::Pick => {
                if !picks.remove(&idx) {
                    picks.insert(idx);
                }
            }
            Key::Quit => break,
            Key::Other => {}
        }
    }

    if matches!(
        render::resolve_protocol(opts.protocol),
        render::Protocol::Kitty | render::Protocol::Auto
    ) {
        kitty::clear_kitty(opts.tmux_pt);
    }
    let mut out = io::stdout().lock();
    let _ = write!(out, "\x1b[2J\x1b[H");
    let _ = out.flush();

    Ok(picks.into_iter().map(|i| paths[i].clone()).collect())
}
