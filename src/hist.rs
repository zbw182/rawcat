//! Compact 1-line Unicode luminance/RGB sparkline histogram with clipping percentages.

use image::RgbImage;

const BARS: &[char] = &['▁', '▂', '▃', '▄', '▅', '▆', '▇', '█'];

/// Compute a compact ANSI-colored Unicode luminance histogram + shadow/highlight clipping %.
pub fn format_histogram(img: &RgbImage, bins: usize) -> String {
    let bins = bins.clamp(8, 64);
    let mut luma_hist = vec![0u64; bins];
    let mut shadow_clip = 0u64;
    let mut highlight_clip = 0u64;

    let raw = img.as_raw();
    let total = (raw.len() / 3).max(1);
    for px in raw.chunks_exact(3) {
        let r = px[0] as u32;
        let g = px[1] as u32;
        let b = px[2] as u32;
        // Rec. 709 integer luma approximation (0..=255)
        let y = ((54 * r + 183 * g + 19 * b) >> 8).min(255) as usize;
        if y <= 2 {
            shadow_clip += 1;
        } else if y >= 253 {
            highlight_clip += 1;
        }
        let idx = (y * bins) / 256;
        luma_hist[idx.min(bins - 1)] += 1;
    }

    let max_bin = luma_hist.iter().copied().max().unwrap_or(1).max(1) as f64;
    let mut bar = String::with_capacity(bins * 16 + 48);
    for (i, &count) in luma_hist.iter().enumerate() {
        let frac = (count as f64 / max_bin).sqrt(); // mild gamma lift so low bins stay readable
        let level = ((frac * (BARS.len() - 1) as f64).round() as usize).min(BARS.len() - 1);
        let ch = if count == 0 { ' ' } else { BARS[level] };
        // Subtle color gradient: cool blue shadows -> neutral midtones -> warm amber highlights
        let t = i as f32 / (bins.saturating_sub(1).max(1)) as f32;
        let (cr, cg, cb) = if t < 0.2 {
            (120, 155, 215)
        } else if t > 0.85 {
            (235, 175, 110)
        } else {
            (195, 200, 205)
        };
        use std::fmt::Write as _;
        let _ = write!(bar, "\x1b[38;2;{};{};{}m{}", cr, cg, cb, ch);
    }

    let sh_pct = (shadow_clip as f64 / total as f64) * 100.0;
    let hi_pct = (highlight_clip as f64 / total as f64) * 100.0;
    let sh_col = if sh_pct >= 5.0 { "\x1b[38;2;120;175;255m" } else { "\x1b[2m" };
    let hi_col = if hi_pct >= 2.0 { "\x1b[38;2;255;135;110m" } else { "\x1b[2m" };
    format!(
        "\x1b[2m[\x1b[0m{}\x1b[0m\x1b[2m]\x1b[0m {}sh:{:.1}%\x1b[0m {}hi:{:.1}%\x1b[0m",
        bar, sh_col, sh_pct, hi_col, hi_pct
    )
}
