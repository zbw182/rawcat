//! rawcat: Fast, SSH- and tmux-native terminal RAW image viewer for Kitty.

use anyhow::{anyhow, Context, Result};
use base64::Engine;
use clap::Parser;
use image::imageops::FilterType;
use image::{DynamicImage, ImageDecoder, ImageReader, RgbImage};
use rawler::decoders::{Orientation, RawDecodeParams};
use rawler::imgop::develop::{Intermediate, RawDevelop};
use rawler::rawsource::RawSource;
use std::io::{self, Cursor, Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::Instant;

const RAW_EXTENSIONS: &[&str] = &[
    "arw", "srf", "sr2", "dng", "nef", "nrw", "cr2", "cr3", "crw", "raf", "orf", "rw2", "pef",
    "srw", "iiq", "3fr", "fff", "erf", "mef", "mrw", "x3f",
];

#[derive(Parser)]
#[command(
    name = "rawcat",
    version,
    about = "Fast terminal RAW image viewer for Kitty over SSH/tmux (Sony ARW, CR3, NEF, DNG, RAF, etc.)."
)]
struct Cli {
    /// One or more RAW or standard image files to display
    #[arg(value_name = "FILE")]
    files: Vec<PathBuf>,

    /// Clear all Kitty terminal graphics and exit
    #[arg(long)]
    clear: bool,

    /// Max pixel width streamed over SSH (default: 640; 0 = original preview size)
    #[arg(short = 'w', long, default_value_t = 640)]
    max_width: u32,

    /// Optional terminal column width for Kitty placement
    #[arg(short = 'c', long)]
    cols: Option<u32>,

    /// Wait for a keypress and auto-clear the image on exit (great inside tmux)
    #[arg(long)]
    wait: bool,

    /// Print EXIF / timing metadata line beneath each image
    #[arg(short = 'i', long)]
    info: bool,

    /// Force full RAW demosaic instead of fast embedded JPEG preview
    #[arg(long)]
    full_decode: bool,

    /// Output raw PNG bytes to stdout (for piping into yazi/lf/other tools)
    #[arg(long)]
    stdout_png: bool,

    /// Force tmux DCS passthrough
    #[arg(long)]
    tmux: bool,

    /// Disable tmux DCS passthrough
    #[arg(long)]
    no_tmux: bool,
}

fn is_raw_path(path: &Path) -> bool {
    path.extension()
        .and_then(|s| s.to_str())
        .map(|e| RAW_EXTENSIONS.contains(&e.to_ascii_lowercase().as_str()))
        .unwrap_or(false)
}

fn apply_orientation(img: RgbImage, orient: Orientation) -> RgbImage {
    match orient {
        Orientation::Normal | Orientation::Unknown => img,
        Orientation::HorizontalFlip => image::imageops::flip_horizontal(&img),
        Orientation::VerticalFlip => image::imageops::flip_vertical(&img),
        Orientation::Rotate180 => image::imageops::rotate180(&img),
        Orientation::Rotate90 => image::imageops::rotate90(&img),
        Orientation::Rotate270 => image::imageops::rotate270(&img),
        Orientation::Transpose => image::imageops::flip_horizontal(&image::imageops::rotate90(&img)),
        Orientation::Transverse => {
            image::imageops::flip_horizontal(&image::imageops::rotate270(&img))
        }
    }
}

struct DecodedPreview {
    image: RgbImage,
    tag: String,
    camera: Option<String>,
    orient: String,
}

fn decode_stdin_image() -> Result<DecodedPreview> {
    let mut buf = Vec::new();
    io::stdin().read_to_end(&mut buf)?;
    let reader = ImageReader::new(Cursor::new(buf)).with_guessed_format()?;
    let mut dec = reader.into_decoder()?;
    let img_orient = dec
        .orientation()
        .unwrap_or(image::metadata::Orientation::NoTransforms);
    let mut dyn_img = DynamicImage::from_decoder(dec)?;
    dyn_img.apply_orientation(img_orient);
    Ok(DecodedPreview {
        image: dyn_img.to_rgb8(),
        tag: "stdin".to_string(),
        camera: None,
        orient: format!("{:?}", img_orient),
    })
}

fn decode_preview(path: &Path, full_decode: bool) -> Result<DecodedPreview> {
    if path == Path::new("-") {
        return decode_stdin_image();
    }
    if is_raw_path(path) {
        let rawsource = RawSource::new(path)
            .with_context(|| format!("Failed to open {}", path.display()))?;
        let decoder = rawler::get_decoder(&rawsource)
            .map_err(|e| anyhow!("Unsupported RAW {}: {}", path.display(), e))?;
        let params = RawDecodeParams::default();

        let md = decoder.raw_metadata(&rawsource, &params).ok();
        let orient = md
            .as_ref()
            .and_then(|m| m.exif.orientation)
            .map(Orientation::from_u16)
            .unwrap_or(Orientation::Normal);
        let camera = md.as_ref().map(|m| format!("{} {}", m.make, m.model).trim().to_string());

        if !full_decode {
            if let Some(img) = decoder
                .preview_image(&rawsource, &params)
                .ok()
                .flatten()
                .or_else(|| decoder.full_image(&rawsource, &params).ok().flatten())
                .or_else(|| decoder.thumbnail_image(&rawsource, &params).ok().flatten())
            {
                return Ok(DecodedPreview {
                    image: apply_orientation(img.to_rgb8(), orient),
                    tag: "embedded".to_string(),
                    camera,
                    orient: format!("{:?}", orient),
                });
            }
        }

        let raw_img = decoder
            .raw_image(&rawsource, &params, false)
            .map_err(|e| anyhow!("RAW decode failed: {}", e))?;
        let final_orient = if matches!(orient, Orientation::Normal | Orientation::Unknown) {
            raw_img.orientation
        } else {
            orient
        };
        let dev = RawDevelop::default();
        let inter = dev
            .develop_intermediate(&raw_img)
            .map_err(|e| anyhow!("RAW develop failed: {}", e))?;
        let rgb = match inter {
            Intermediate::ThreeColor(pixels) => {
                let dim = pixels.dim();
                let bytes: Vec<u8> = pixels
                    .flatten()
                    .into_iter()
                    .map(|v| (v.clamp(0.0, 1.0) * 255.0).round() as u8)
                    .collect();
                RgbImage::from_raw(dim.w as u32, dim.h as u32, bytes)
                    .ok_or_else(|| anyhow!("Invalid RGB dimensions"))?
            }
            other => other
                .to_dynamic_image()
                .ok_or_else(|| anyhow!("Failed to convert RAW to image"))?
                .to_rgb8(),
        };
        return Ok(DecodedPreview {
            image: apply_orientation(rgb, final_orient),
            tag: "demosaiced".to_string(),
            camera,
            orient: format!("{:?}", final_orient),
        });
    }

    let reader = ImageReader::open(path)
        .with_context(|| format!("Failed to open image {}", path.display()))?
        .with_guessed_format()?;
    let mut dec = reader.into_decoder()?;
    let img_orient = dec.orientation().unwrap_or(image::metadata::Orientation::NoTransforms);
    let mut dyn_img = DynamicImage::from_decoder(dec)?;
    dyn_img.apply_orientation(img_orient);
    Ok(DecodedPreview {
        image: dyn_img.to_rgb8(),
        tag: "raster".to_string(),
        camera: None,
        orient: format!("{:?}", img_orient),
    })
}

fn encode_fast_png(image: &RgbImage, max_width: u32) -> Result<(Vec<u8>, u32, u32)> {
    let resized = if max_width > 0 && image.width() > max_width {
        let ratio = max_width as f32 / image.width() as f32;
        let new_h = ((image.height() as f32 * ratio).round() as u32).max(1);
        image::imageops::resize(image, max_width, new_h, FilterType::Triangle)
    } else {
        image.clone()
    };
    let (w, h) = (resized.width(), resized.height());
    let mut png_bytes = Vec::new();
    let encoder = image::codecs::png::PngEncoder::new_with_quality(
        Cursor::new(&mut png_bytes),
        image::codecs::png::CompressionType::Fast,
        image::codecs::png::FilterType::Sub,
    );
    DynamicImage::ImageRgb8(resized).write_with_encoder(encoder)?;
    Ok((png_bytes, w, h))
}

fn in_tmux() -> bool {
    std::env::var_os("TMUX").is_some()
}

fn wrap_tmux(seq: &[u8], use_tmux: bool) -> Vec<u8> {
    if !use_tmux {
        return seq.to_vec();
    }
    let mut out = Vec::with_capacity(seq.len() + 16);
    out.extend_from_slice(b"\x1bPtmux;");
    for &b in seq {
        if b == 0x1b {
            out.push(0x1b);
            out.push(0x1b);
        } else {
            out.push(b);
        }
    }
    out.extend_from_slice(b"\x1b\\");
    out
}

fn terminal_pane_window_size() -> Option<(u16, u16, u16, u16)> {
    // 1. Inside `fzf --preview`, fzf pipes stdout (no TTY ioctl) and provides exact preview box cells.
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

    // 2. Normal terminal / tmux split pane: ioctl(TIOCGWINSZ) returns the exact active pane size.
    unsafe {
        let mut ws: libc::winsize = std::mem::zeroed();
        for fd in [libc::STDOUT_FILENO, libc::STDERR_FILENO, libc::STDIN_FILENO] {
            if libc::ioctl(fd, libc::TIOCGWINSZ, &mut ws) == 0 && ws.ws_col > 0 && ws.ws_row > 0 {
                let cols = ws.ws_col;
                // Reserve 2 rows for prompt / info line so the image never scrolls off top
                let rows = ws.ws_row.saturating_sub(2).max(4);
                let (wpx, hpx) = if ws.ws_xpixel > 0 && ws.ws_ypixel > 0 {
                    let cell_h = ws.ws_ypixel as f32 / ws.ws_row as f32;
                    (ws.ws_xpixel, (cell_h * rows as f32).round().max(16.0) as u16)
                } else {
                    // tmux panes often report 0x0 pixels; standard monospace cell is ~1:2
                    (cols.saturating_mul(10), rows.saturating_mul(20))
                };
                return Some((cols, rows, wpx, hpx));
            }
        }
        None
    }
}

fn display_png_in_kitty(
    png_bytes: &[u8],
    img_w: u32,
    img_h: u32,
    cols: Option<u32>,
    tmux_pt: Option<bool>,
) -> Result<()> {
    if let Ok(kitten_bin) = which::which("kitten") {
        let pt = match tmux_pt {
            Some(true) => "tmux",
            Some(false) => "none",
            None => "detect",
        };
        let mut cmd = Command::new(kitten_bin);
        cmd.args([
            "icat",
            "--transfer-mode=stream",
            "--stdin=yes",
            "--detection-timeout=0.3",
            &format!("--passthrough={}", pt),
            "--fit=both",
            "--scale-up",
            "--align=left",
        ]);
        if let Some((pcols, prows, wpx, hpx)) = terminal_pane_window_size() {
            cmd.arg(format!("--use-window-size={},{},{},{}", pcols, prows, wpx, hpx));
        }
        if let Some(c) = cols.filter(|&c| c > 0) {
            let rows = ((c as f32) * (img_h as f32 / img_w.max(1) as f32) * 0.5)
                .round()
                .max(4.0) as u32;
            cmd.arg(format!("--place={}x{}@0x0", c, rows));
        }
        cmd.stdin(Stdio::piped());
        let mut child = cmd.spawn()?;
        if let Some(mut stdin) = child.stdin.take() {
            stdin.write_all(png_bytes)?;
        }
        let _ = child.wait();
        return Ok(());
    }

    // Pure-Rust Kitty Graphics Protocol fallback
    let b64 = base64::engine::general_purpose::STANDARD.encode(png_bytes);
    let b64_bytes = b64.as_bytes();
    let use_tmux = tmux_pt.unwrap_or_else(in_tmux);
    let mut stdout = io::stdout().lock();

    let mut offset = 0;
    let mut first = true;
    while offset < b64_bytes.len() {
        let end = (offset + 4096).min(b64_bytes.len());
        let chunk = &b64_bytes[offset..end];
        offset = end;
        let more = if offset < b64_bytes.len() { 1 } else { 0 };

        let header = if first {
            first = false;
            if let Some(c) = cols.filter(|&c| c > 0) {
                format!("a=T,f=100,t=d,q=2,m={},c={}", more, c)
            } else {
                format!("a=T,f=100,t=d,q=2,m={}", more)
            }
        } else {
            format!("m={}", more)
        };

        let mut seq = Vec::with_capacity(header.len() + chunk.len() + 8);
        seq.extend_from_slice(b"\x1b_G");
        seq.extend_from_slice(header.as_bytes());
        seq.push(b';');
        seq.extend_from_slice(chunk);
        seq.extend_from_slice(b"\x1b\\");
        stdout.write_all(&wrap_tmux(&seq, use_tmux))?;
    }
    stdout.write_all(b"\n")?;
    stdout.flush()?;
    Ok(())
}

fn clear_kitty(tmux_pt: Option<bool>) {
    if let Ok(kitten_bin) = which::which("kitten") {
        let pt = match tmux_pt {
            Some(true) => "tmux",
            Some(false) => "none",
            None => "detect",
        };
        let _ = Command::new(kitten_bin)
            .args([
                "icat",
                "--clear-all",
                "--detection-timeout=0.3",
                &format!("--passthrough={}", pt),
            ])
            .status();
        return;
    }
    let use_tmux = tmux_pt.unwrap_or_else(in_tmux);
    let mut stdout = io::stdout().lock();
    let _ = stdout.write_all(&wrap_tmux(b"\x1b_Ga=d,d=A\x1b\\", use_tmux));
    let _ = stdout.flush();
}

fn wait_for_keypress() {
    use std::os::unix::io::AsRawFd;
    let tty_file = match std::fs::OpenOptions::new().read(true).write(true).open("/dev/tty") {
        Ok(f) => f,
        Err(_) => return,
    };
    let fd = tty_file.as_raw_fd();
    unsafe {
        if libc::isatty(fd) == 0 {
            return;
        }
        let mut stderr = io::stderr().lock();
        let _ = write!(stderr, "\x1b[2mPress any key to close...\x1b[0m");
        let _ = stderr.flush();

        let mut old: libc::termios = std::mem::zeroed();
        if libc::tcgetattr(fd, &mut old) != 0 {
            return;
        }
        let mut raw = old;
        raw.c_lflag &= !(libc::ICANON | libc::ECHO);
        raw.c_cc[libc::VMIN] = 1;
        raw.c_cc[libc::VTIME] = 0;
        libc::tcsetattr(fd, libc::TCSANOW, &raw);
        libc::tcflush(fd, libc::TCIFLUSH);

        let mut byte = [0u8; 1];
        let _ = libc::read(fd, byte.as_mut_ptr() as *mut libc::c_void, 1);

        libc::tcsetattr(fd, libc::TCSADRAIN, &old);
        let _ = write!(stderr, "\r\x1b[2K");
        let _ = stderr.flush();
    }
}

fn main() -> Result<()> {
    let cli = Cli::parse();
    let tmux_pt = if cli.tmux {
        Some(true)
    } else if cli.no_tmux {
        Some(false)
    } else {
        None
    };

    if cli.clear {
        clear_kitty(tmux_pt);
        return Ok(());
    }

    if cli.files.is_empty() {
        anyhow::bail!("Provide at least one FILE (or --clear). See `rawcat --help`.");
    }

    for path in &cli.files {
        let t0 = Instant::now();
        let decoded = decode_preview(path, cli.full_decode)?;
        let (png_bytes, w, h) = encode_fast_png(&decoded.image, cli.max_width)?;
        let t_dec = t0.elapsed().as_secs_f64() * 1000.0;

        if cli.stdout_png {
            let mut stdout = io::stdout().lock();
            stdout.write_all(&png_bytes)?;
            stdout.flush()?;
            continue;
        }

        let t_tx0 = Instant::now();
        display_png_in_kitty(&png_bytes, w, h, cli.cols, tmux_pt)?;
        let t_tx = t_tx0.elapsed().as_secs_f64() * 1000.0;

        if cli.info {
            let fname = path
                .file_name()
                .and_then(|s| s.to_str())
                .unwrap_or("image");
            let cam = decoded
                .camera
                .as_deref()
                .filter(|s| !s.is_empty())
                .map(|c| format!(" | {}", c))
                .unwrap_or_default();
            eprintln!(
                "\x1b[2m{}{} | {} {}x{} ({}) | decode={:.0}ms | tx={:.0}ms | {:.0} KB\x1b[0m",
                fname,
                cam,
                decoded.tag,
                w,
                h,
                decoded.orient,
                t_dec,
                t_tx,
                png_bytes.len() as f64 / 1024.0
            );
        }

        if cli.wait {
            wait_for_keypress();
            clear_kitty(tmux_pt);
        }
    }

    Ok(())
}
