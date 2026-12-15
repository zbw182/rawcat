//! rawcat: Fast, SSH- and tmux-native terminal RAW image viewer for Kitty.

mod fast_raw;
mod kitty;

use anyhow::{anyhow, Context, Result};
use clap::Parser;
use fast_image_resize::images::Image as FirImage;
use fast_image_resize::{FilterType as FirFilter, PixelType, ResizeAlg, ResizeOptions, Resizer};
use image::{DynamicImage, ImageDecoder, ImageReader, RgbImage};
use rawler::decoders::{Orientation, RawDecodeParams};
use rawler::imgop::develop::{Intermediate, RawDevelop};
use rawler::rawsource::RawSource;
use std::io::{self, Cursor, Read, Write};
use std::path::{Path, PathBuf};
use std::time::Instant;
use zune_jpeg::zune_core::colorspace::ColorSpace;
use zune_jpeg::zune_core::options::DecoderOptions;
use zune_jpeg::JpegDecoder;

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

fn is_jpeg_path(path: &Path) -> bool {
    path.extension()
        .and_then(|s| s.to_str())
        .map(|e| matches!(e.to_ascii_lowercase().as_str(), "jpg" | "jpeg"))
        .unwrap_or(false)
}

fn swaps_dimensions(orient: Orientation) -> bool {
    matches!(
        orient,
        Orientation::Rotate90
            | Orientation::Rotate270
            | Orientation::Transpose
            | Orientation::Transverse
    )
}

fn apply_orientation(img: RgbImage, orient: Orientation) -> RgbImage {
    match orient {
        Orientation::Normal | Orientation::Unknown => img,
        Orientation::HorizontalFlip => image::imageops::flip_horizontal(&img),
        Orientation::VerticalFlip => image::imageops::flip_vertical(&img),
        Orientation::Rotate180 => image::imageops::rotate180(&img),
        Orientation::Rotate90 => image::imageops::rotate90(&img),
        Orientation::Rotate270 => image::imageops::rotate270(&img),
        Orientation::Transpose => {
            image::imageops::flip_horizontal(&image::imageops::rotate90(&img))
        }
        Orientation::Transverse => {
            image::imageops::flip_horizontal(&image::imageops::rotate270(&img))
        }
    }
}

fn decode_jpeg_rgb8(jpeg_bytes: &[u8]) -> Result<RgbImage> {
    let opts = DecoderOptions::default().jpeg_set_out_colorspace(ColorSpace::RGB);
    let mut decoder = JpegDecoder::new_with_options(Cursor::new(jpeg_bytes), opts);
    let pixels = decoder
        .decode()
        .map_err(|e| anyhow!("JPEG decode failed: {:?}", e))?;
    let info = decoder
        .info()
        .ok_or_else(|| anyhow!("Missing JPEG dimensions"))?;
    RgbImage::from_raw(info.width as u32, info.height as u32, pixels)
        .ok_or_else(|| anyhow!("Invalid decoded JPEG RGB buffer"))
}

/// Resize with SIMD (`fast_image_resize`) BEFORE applying orientation,
/// so rotation/flip runs on the small output image instead of the full preview.
fn resize_and_orient(img: RgbImage, orient: Orientation, max_width: u32) -> Result<RgbImage> {
    let (src_w, src_h) = (img.width(), img.height());
    let swapped = swaps_dimensions(orient);
    let final_w_before_resize = if swapped { src_h } else { src_w };

    let resized = if max_width > 0 && final_w_before_resize > max_width {
        let ratio = max_width as f32 / final_w_before_resize as f32;
        let (dst_w, dst_h) = if swapped {
            let new_w = ((src_w as f32 * ratio).round() as u32).max(1);
            (new_w, max_width)
        } else {
            let new_h = ((src_h as f32 * ratio).round() as u32).max(1);
            (max_width, new_h)
        };

        let src_fir = FirImage::from_vec_u8(src_w, src_h, img.into_raw(), PixelType::U8x3)
            .map_err(|e| anyhow!("FIR src error: {}", e))?;
        let mut dst_fir = FirImage::new(dst_w, dst_h, PixelType::U8x3);
        let mut resizer = Resizer::new();
        resizer
            .resize(
                &src_fir,
                &mut dst_fir,
                &ResizeOptions::new().resize_alg(ResizeAlg::Convolution(FirFilter::Bilinear)),
            )
            .map_err(|e| anyhow!("FIR resize error: {}", e))?;

        RgbImage::from_raw(dst_w, dst_h, dst_fir.into_vec())
            .ok_or_else(|| anyhow!("Invalid resized RGB buffer"))?
    } else {
        img
    };

    Ok(apply_orientation(resized, orient))
}

struct DecodedPreview {
    image: RgbImage,
    tag: &'static str,
    camera: Option<String>,
    orient: String,
}

fn decode_stdin_image(max_width: u32) -> Result<DecodedPreview> {
    let mut buf = Vec::new();
    io::stdin().read_to_end(&mut buf)?;
    // Fast path for JPEG on stdin
    if buf.get(0..2) == Some(&[0xFF, 0xD8]) {
        if let Ok(rgb) = decode_jpeg_rgb8(&buf) {
            let (orient, camera) = fast_raw::parse_jpeg_exif_meta(&buf, false);
            let final_img = resize_and_orient(rgb, orient, max_width)?;
            return Ok(DecodedPreview {
                image: final_img,
                tag: "stdin",
                camera,
                orient: format!("{:?}", orient),
            });
        }
    }
    let reader = ImageReader::new(Cursor::new(buf)).with_guessed_format()?;
    let mut dec = reader.into_decoder()?;
    let img_orient = dec
        .orientation()
        .unwrap_or(image::metadata::Orientation::NoTransforms);
    let mut dyn_img = DynamicImage::from_decoder(dec)?;
    dyn_img.apply_orientation(img_orient);
    let final_img = resize_and_orient(dyn_img.to_rgb8(), Orientation::Normal, max_width)?;
    Ok(DecodedPreview {
        image: final_img,
        tag: "stdin",
        camera: None,
        orient: format!("{:?}", img_orient),
    })
}

fn decode_preview(
    path: &Path,
    full_decode: bool,
    max_width: u32,
    want_info: bool,
) -> Result<DecodedPreview> {
    if path == Path::new("-") {
        return decode_stdin_image(max_width);
    }

    if is_raw_path(path) {
        // Fast path: seek-only container parse + SIMD zune-jpeg decode (reads ~300 KB instead of 40+ MB)
        if !full_decode {
            if let Some(fast) = fast_raw::extract_fast_raw_preview(path, max_width, want_info) {
                if let Ok(rgb) = decode_jpeg_rgb8(&fast.jpeg) {
                    let final_img = resize_and_orient(rgb, fast.orient, max_width)?;
                    return Ok(DecodedPreview {
                        image: final_img,
                        tag: "embedded",
                        camera: fast.camera,
                        orient: format!("{:?}", fast.orient),
                    });
                }
            }
        }

        // Fallback: full rawler decode (handles exotic formats or --full-decode)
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
        let camera = md
            .as_ref()
            .map(|m| format!("{} {}", m.make, m.model).trim().to_string());

        if !full_decode {
            if let Some(img) = decoder
                .preview_image(&rawsource, &params)
                .ok()
                .flatten()
                .or_else(|| decoder.full_image(&rawsource, &params).ok().flatten())
                .or_else(|| decoder.thumbnail_image(&rawsource, &params).ok().flatten())
            {
                let final_img = resize_and_orient(img.to_rgb8(), orient, max_width)?;
                return Ok(DecodedPreview {
                    image: final_img,
                    tag: "embedded",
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
        let final_img = resize_and_orient(rgb, final_orient, max_width)?;
        return Ok(DecodedPreview {
            image: final_img,
            tag: "demosaiced",
            camera,
            orient: format!("{:?}", final_orient),
        });
    }

    // Fast path for standard JPEG files
    if is_jpeg_path(path) {
        let data = std::fs::read(path)
            .with_context(|| format!("Failed to open image {}", path.display()))?;
        if let Ok(rgb) = decode_jpeg_rgb8(&data) {
            let (orient, camera) = fast_raw::parse_jpeg_exif_meta(&data, want_info);
            let final_img = resize_and_orient(rgb, orient, max_width)?;
            return Ok(DecodedPreview {
                image: final_img,
                tag: "jpeg",
                camera,
                orient: format!("{:?}", orient),
            });
        }
    }

    let reader = ImageReader::open(path)
        .with_context(|| format!("Failed to open image {}", path.display()))?
        .with_guessed_format()?;
    let mut dec = reader.into_decoder()?;
    let img_orient = dec
        .orientation()
        .unwrap_or(image::metadata::Orientation::NoTransforms);
    let mut dyn_img = DynamicImage::from_decoder(dec)?;
    dyn_img.apply_orientation(img_orient);
    let final_img = resize_and_orient(dyn_img.to_rgb8(), Orientation::Normal, max_width)?;
    Ok(DecodedPreview {
        image: final_img,
        tag: "raster",
        camera: None,
        orient: format!("{:?}", img_orient),
    })
}

fn encode_fast_png(image: &RgbImage) -> Result<Vec<u8>> {
    let (w, h) = (image.width(), image.height());
    let mut png_bytes = Vec::with_capacity((w as usize * h as usize * 3) / 2);
    {
        let mut encoder = png::Encoder::new(&mut png_bytes, w, h);
        encoder.set_color(png::ColorType::Rgb);
        encoder.set_depth(png::BitDepth::Eight);
        encoder.set_compression(png::Compression::Fast);
        encoder.set_filter(png::Filter::Sub);
        let mut writer = encoder.write_header()?;
        writer.write_image_data(image.as_raw())?;
    }
    Ok(png_bytes)
}

fn wait_for_keypress() {
    use std::os::unix::io::AsRawFd;
    let tty_file = match std::fs::OpenOptions::new()
        .read(true)
        .write(true)
        .open("/dev/tty")
    {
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
        kitty::clear_kitty(tmux_pt);
        return Ok(());
    }

    if cli.files.is_empty() {
        anyhow::bail!("Provide at least one FILE (or --clear). See `rawcat --help`.");
    }

    for path in &cli.files {
        let t0 = Instant::now();
        let decoded = decode_preview(path, cli.full_decode, cli.max_width, cli.info)?;
        let (w, h) = (decoded.image.width(), decoded.image.height());
        let png_bytes = encode_fast_png(&decoded.image)?;
        let t_dec = t0.elapsed().as_secs_f64() * 1000.0;

        if cli.stdout_png {
            let mut stdout = io::stdout().lock();
            stdout.write_all(&png_bytes)?;
            stdout.flush()?;
            continue;
        }

        let t_tx0 = Instant::now();
        kitty::display_png_in_kitty(&png_bytes, w, h, cli.cols, tmux_pt)?;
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
            kitty::clear_kitty(tmux_pt);
        }
    }

    Ok(())
}
