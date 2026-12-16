//! Fast, seek-only embedded JPEG preview & EXIF extractor for RAW camera files.
//!
//! Reads only the container metadata (~4–24 KB) and the selected embedded JPEG
//! preview (~100–600 KB) instead of reading the entire 40–100 MB sensor RAW file.
//! Falls back to `rawler` in `main.rs` for any unsupported or unusual files.

use rawler::decoders::Orientation;
use std::fs::File;
use std::io::{Read, Seek, SeekFrom};
use std::path::Path;

#[derive(Clone, Debug, Default)]
pub struct ExifSummary {
    pub camera: Option<String>,
    pub lens: Option<String>,
    pub focal_mm: Option<f32>,
    pub f_number: Option<f32>,
    pub exposure_time: Option<(u32, u32)>,
    pub iso: Option<u32>,
    pub date_taken: Option<String>,
}

impl ExifSummary {
    pub fn is_empty(&self) -> bool {
        self.camera.is_none()
            && self.lens.is_none()
            && self.focal_mm.is_none()
            && self.f_number.is_none()
            && self.exposure_time.is_none()
            && self.iso.is_none()
            && self.date_taken.is_none()
    }

    pub fn format_compact(&self) -> String {
        let mut parts: Vec<String> = Vec::with_capacity(7);
        if let Some(cam) = self.camera.as_deref().filter(|s| !s.is_empty()) {
            parts.push(cam.to_string());
        }
        if let Some(lens) = self.lens.as_deref().filter(|s| !s.is_empty()) {
            parts.push(lens.to_string());
        }
        if let Some(mm) = self.focal_mm.filter(|v| *v > 0.0 && v.is_finite()) {
            if (mm - mm.round()).abs() < 0.05 {
                parts.push(format!("{:.0}mm", mm.round()));
            } else {
                parts.push(format!("{:.1}mm", mm));
            }
        }
        if let Some(f) = self.f_number.filter(|v| *v > 0.0 && v.is_finite()) {
            if (f - f.round()).abs() < 0.05 {
                parts.push(format!("f/{:.0}", f.round()));
            } else {
                parts.push(format!("f/{:.1}", f));
            }
        }
        if let Some((num, den)) = self.exposure_time.filter(|&(n, d)| n > 0 && d > 0) {
            if num >= den {
                let secs = num as f32 / den as f32;
                if (secs - secs.round()).abs() < 0.05 {
                    parts.push(format!("{:.0}s", secs.round()));
                } else {
                    parts.push(format!("{:.1}s", secs));
                }
            } else {
                let recip = (den as f64 / num as f64).round() as u32;
                if recip >= 2 {
                    parts.push(format!("1/{}s", recip));
                } else {
                    parts.push(format!("{:.2}s", num as f64 / den as f64));
                }
            }
        }
        if let Some(iso) = self.iso.filter(|&v| v > 0) {
            parts.push(format!("ISO {}", iso));
        }
        if let Some(dt) = self.date_taken.as_deref().filter(|s| !s.is_empty()) {
            parts.push(dt.to_string());
        }
        parts.join(" · ")
    }
}

pub struct FastRawPreview {
    pub jpeg: Vec<u8>,
    pub orient: Orientation,
    pub exif: ExifSummary,
}

#[derive(Clone, Copy)]
struct JpegCandidate {
    offset: u64,
    len: u64,
}

#[inline]
fn read_u16(buf: &[u8], off: usize, le: bool) -> u16 {
    let b = [buf[off], buf[off + 1]];
    if le {
        u16::from_le_bytes(b)
    } else {
        u16::from_be_bytes(b)
    }
}

#[inline]
fn read_u32(buf: &[u8], off: usize, le: bool) -> u32 {
    let b = [buf[off], buf[off + 1], buf[off + 2], buf[off + 3]];
    if le {
        u32::from_le_bytes(b)
    } else {
        u32::from_be_bytes(b)
    }
}

fn read_exact_at(file: &mut File, offset: u64, buf: &mut [u8]) -> Option<()> {
    file.seek(SeekFrom::Start(offset)).ok()?;
    file.read_exact(buf).ok()
}

fn format_camera(make: Option<&str>, model: Option<&str>) -> Option<String> {
    match (make, model) {
        (Some(mk), Some(md)) => {
            if md.to_ascii_lowercase().starts_with(&mk.to_ascii_lowercase()) {
                Some(md.to_string())
            } else {
                Some(format!("{} {}", mk, md))
            }
        }
        (Some(mk), None) => Some(mk.to_string()),
        (None, Some(md)) => Some(md.to_string()),
        (None, None) => None,
    }
}

fn format_exif_date(raw: &str) -> Option<String> {
    // "YYYY:MM:DD HH:MM:SS" -> "YYYY-MM-DD HH:MM"
    let s = raw.trim();
    if s.len() >= 16 && s.as_bytes()[4] == b':' && s.as_bytes()[7] == b':' {
        let mut out = String::with_capacity(16);
        out.push_str(&s[0..4]);
        out.push('-');
        out.push_str(&s[5..7]);
        out.push('-');
        out.push_str(&s[8..16]);
        return Some(out);
    }
    if s.is_empty() { None } else { Some(s.to_string()) }
}

fn read_ascii_tag(
    file: &mut File,
    file_len: u64,
    base_offset: u64,
    cnt: u32,
    val_bytes: [u8; 4],
    val_u32: u32,
) -> Option<String> {
    if cnt == 0 || cnt > 128 {
        return None;
    }
    let raw = if cnt <= 4 {
        val_bytes[..cnt as usize].to_vec()
    } else {
        let off = base_offset.checked_add(val_u32 as u64)?;
        if off.checked_add(cnt as u64)? > file_len {
            return None;
        }
        let mut buf = vec![0u8; cnt as usize];
        read_exact_at(file, off, &mut buf)?;
        buf
    };
    let s = String::from_utf8_lossy(&raw);
    let trimmed = s.trim_matches(|c: char| c == '\0' || c.is_whitespace());
    if trimmed.is_empty() {
        None
    } else {
        Some(trimmed.to_string())
    }
}

fn read_rational_tag(
    file: &mut File,
    file_len: u64,
    base_offset: u64,
    val_u32: u32,
    le: bool,
) -> Option<(u32, u32)> {
    let off = base_offset.checked_add(val_u32 as u64)?;
    if off.checked_add(8)? > file_len {
        return None;
    }
    let mut buf = [0u8; 8];
    read_exact_at(file, off, &mut buf)?;
    let num = read_u32(&buf, 0, le);
    let den = read_u32(&buf, 4, le);
    if den == 0 {
        None
    } else {
        Some((num, den))
    }
}

fn parse_exif_ifd_file(
    file: &mut File,
    file_len: u64,
    base_offset: u64,
    exif_ifd_off: u64,
    le: bool,
    summary: &mut ExifSummary,
) {
    if exif_ifd_off + 2 > file_len {
        return;
    }
    let mut count_buf = [0u8; 2];
    if read_exact_at(file, exif_ifd_off, &mut count_buf).is_none() {
        return;
    }
    let n = read_u16(&count_buf, 0, le) as usize;
    if n == 0 || n > 512 || exif_ifd_off + 2 + (n * 12) as u64 > file_len {
        return;
    }
    let mut buf = vec![0u8; n * 12];
    if read_exact_at(file, exif_ifd_off + 2, &mut buf).is_none() {
        return;
    }
    for i in 0..n {
        let e = &buf[i * 12..(i + 1) * 12];
        let tag = read_u16(e, 0, le);
        let typ = read_u16(e, 2, le);
        let cnt = read_u32(e, 4, le);
        let val_bytes = [e[8], e[9], e[10], e[11]];
        let val_u32 = read_u32(e, 8, le);
        let val_u16 = read_u16(e, 8, le);
        match tag {
            0x829A if summary.exposure_time.is_none() && typ == 5 => {
                summary.exposure_time = read_rational_tag(file, file_len, base_offset, val_u32, le);
            }
            0x829D if summary.f_number.is_none() && typ == 5 => {
                if let Some((num, den)) = read_rational_tag(file, file_len, base_offset, val_u32, le) {
                    summary.f_number = Some(num as f32 / den as f32);
                }
            }
            0x8827 if summary.iso.is_none() => {
                if typ == 3 {
                    summary.iso = Some(val_u16 as u32);
                } else if typ == 4 {
                    summary.iso = Some(val_u32);
                }
            }
            0x9003 if summary.date_taken.is_none() && typ == 2 => {
                if let Some(raw) = read_ascii_tag(file, file_len, base_offset, cnt, val_bytes, val_u32) {
                    summary.date_taken = format_exif_date(&raw);
                }
            }
            0x920A if summary.focal_mm.is_none() && typ == 5 => {
                if let Some((num, den)) = read_rational_tag(file, file_len, base_offset, val_u32, le) {
                    summary.focal_mm = Some(num as f32 / den as f32);
                }
            }
            0xA434 if summary.lens.is_none() && typ == 2 => {
                summary.lens = read_ascii_tag(file, file_len, base_offset, cnt, val_bytes, val_u32);
            }
            _ => {}
        }
    }
}

/// Extract embedded JPEG preview from TIFF-based RAW files:
/// Sony ARW/SRF/SR2, Nikon NEF/NRW, Canon CR2, DNG, Olympus ORF, Panasonic RW2,
/// Pentax PEF, Samsung SRW, Hasselblad 3FR/FFF, Phase One IIQ, Epson ERF, Mamiya MEF.
fn extract_tiff_preview(
    file: &mut File,
    file_len: u64,
    base_offset: u64,
    max_width: u32,
    want_exif: bool,
) -> Option<FastRawPreview> {
    let mut hdr = [0u8; 8];
    read_exact_at(file, base_offset, &mut hdr)?;

    let le = match &hdr[0..2] {
        b"II" => true,
        b"MM" => false,
        _ => return None,
    };
    let magic = read_u16(&hdr, 2, le);
    // 42 = standard TIFF/ARW/NEF/CR2/DNG/PEF, 0x0055 = Panasonic RW2, 0x4F52/0x5352 = Olympus ORF
    if !matches!(magic, 42 | 0x0055 | 0x4F52 | 0x5352) {
        return None;
    }
    let ifd0_rel = read_u32(&hdr, 4, le) as u64;

    let mut orient = Orientation::Normal;
    let mut make: Option<String> = None;
    let mut model: Option<String> = None;
    let mut exif_ifd_off: Option<u64> = None;
    let mut candidates: Vec<JpegCandidate> = Vec::with_capacity(8);

    // Iterative DFS over IFD chain + SubIFDs (capped at 32 IFDs to prevent loops)
    let mut stack: Vec<u64> = Vec::with_capacity(16);
    let mut visited: Vec<u64> = Vec::with_capacity(16);
    if ifd0_rel > 0 {
        stack.push(base_offset.checked_add(ifd0_rel)?);
    }

    while let Some(ifd_off) = stack.pop() {
        if visited.len() >= 32 || visited.contains(&ifd_off) || ifd_off + 2 > file_len {
            continue;
        }
        visited.push(ifd_off);

        let mut count_buf = [0u8; 2];
        if read_exact_at(file, ifd_off, &mut count_buf).is_none() {
            continue;
        }
        let n = read_u16(&count_buf, 0, le) as usize;
        if n == 0 || n > 512 {
            continue;
        }
        let table_bytes = n * 12 + 4;
        if ifd_off + 2 + table_bytes as u64 > file_len {
            continue;
        }
        let mut buf = vec![0u8; table_bytes];
        if read_exact_at(file, ifd_off + 2, &mut buf).is_none() {
            continue;
        }

        let mut compression: Option<u16> = None;
        let mut jpeg_off: Option<u64> = None;
        let mut jpeg_len: Option<u64> = None;
        let mut strip_off: Option<u64> = None;
        let mut strip_len: Option<u64> = None;
        let mut strip_cnt: u32 = 0;

        for i in 0..n {
            let e = &buf[i * 12..(i + 1) * 12];
            let tag = read_u16(e, 0, le);
            let typ = read_u16(e, 2, le);
            let cnt = read_u32(e, 4, le);
            let val_bytes = [e[8], e[9], e[10], e[11]];
            let val_u32 = read_u32(e, 8, le);
            let val_u16 = read_u16(e, 8, le);

            match tag {
                0x0103 => {
                    compression = Some(val_u16);
                }
                0x010F if want_exif && make.is_none() && typ == 2 => {
                    make = read_ascii_tag(file, file_len, base_offset, cnt, val_bytes, val_u32);
                }
                0x0110 if want_exif && model.is_none() && typ == 2 => {
                    model = read_ascii_tag(file, file_len, base_offset, cnt, val_bytes, val_u32);
                }
                0x8769 if want_exif && exif_ifd_off.is_none() => {
                    exif_ifd_off = base_offset.checked_add(val_u32 as u64);
                }
                0x0112 if matches!(orient, Orientation::Normal | Orientation::Unknown) => {
                    let o = Orientation::from_u16(val_u16);
                    if !matches!(o, Orientation::Unknown) {
                        orient = o;
                    }
                }
                0x0111 => {
                    strip_cnt = cnt;
                    if cnt == 1 {
                        strip_off = Some(base_offset + val_u32 as u64);
                    }
                }
                0x0117 => {
                    if cnt == 1 {
                        strip_len = Some(val_u32 as u64);
                    }
                }
                0x0201 => {
                    jpeg_off = Some(base_offset + val_u32 as u64);
                }
                0x0202 => {
                    jpeg_len = Some(val_u32 as u64);
                }
                0x014A => {
                    if cnt == 1 {
                        if let Some(sub) = base_offset.checked_add(val_u32 as u64) {
                            stack.push(sub);
                        }
                    } else if cnt > 1 && cnt <= 16 {
                        if let Some(arr_off) = base_offset.checked_add(val_u32 as u64) {
                            let mut sub_buf = vec![0u8; cnt as usize * 4];
                            if read_exact_at(file, arr_off, &mut sub_buf).is_some() {
                                for k in 0..cnt as usize {
                                    let rel = read_u32(&sub_buf, k * 4, le) as u64;
                                    if let Some(sub) = base_offset.checked_add(rel) {
                                        stack.push(sub);
                                    }
                                }
                            }
                        }
                    }
                }
                _ => {}
            }
        }

        if let (Some(off), Some(len)) = (jpeg_off, jpeg_len) {
            if len >= 2048
                && len <= 16 * 1024 * 1024
                && off.checked_add(len).is_some_and(|e| e <= file_len)
            {
                candidates.push(JpegCandidate { offset: off, len });
            }
        }
        if strip_cnt == 1 && matches!(compression, Some(6 | 7)) {
            if let (Some(off), Some(len)) = (strip_off, strip_len) {
                if len >= 2048
                    && len <= 16 * 1024 * 1024
                    && off.checked_add(len).is_some_and(|e| e <= file_len)
                {
                    candidates.push(JpegCandidate { offset: off, len });
                }
            }
        }

        let next_ifd_rel = read_u32(&buf, n * 12, le) as u64;
        if next_ifd_rel > 0 {
            if let Some(next_off) = base_offset.checked_add(next_ifd_rel) {
                stack.push(next_off);
            }
        }
    }

    if candidates.is_empty() {
        return None;
    }

    let mut ordered = candidates;
    if max_width > 0 && max_width <= 1600 {
        let has_preview = ordered.iter().any(|c| c.len >= 40_000);
        if has_preview {
            ordered.sort_by_key(|c| {
                if c.len >= 40_000 {
                    (0u8, c.len)
                } else {
                    (1u8, u64::MAX - c.len)
                }
            });
        } else {
            ordered.sort_by(|a, b| b.len.cmp(&a.len));
        }
    } else {
        ordered.sort_by(|a, b| b.len.cmp(&a.len));
    }

    for cand in ordered {
        let mut magic2 = [0u8; 2];
        if read_exact_at(file, cand.offset, &mut magic2).is_none() || magic2 != [0xFF, 0xD8] {
            continue;
        }
        let mut jpeg = vec![0u8; cand.len as usize];
        if read_exact_at(file, cand.offset, &mut jpeg).is_none() {
            continue;
        }
        let mut exif = ExifSummary {
            camera: format_camera(make.as_deref(), model.as_deref()),
            ..Default::default()
        };
        if want_exif {
            if let Some(exif_off) = exif_ifd_off {
                parse_exif_ifd_file(file, file_len, base_offset, exif_off, le, &mut exif);
            }
        }
        return Some(FastRawPreview { jpeg, orient, exif });
    }

    None
}

/// Extract Orientation and full EXIF summary from a JPEG's EXIF APP1 segment in memory.
pub fn parse_jpeg_exif_meta(jpeg: &[u8], want_exif: bool) -> (Orientation, ExifSummary) {
    if jpeg.len() < 16 || jpeg[0] != 0xFF || jpeg[1] != 0xD8 {
        return (Orientation::Normal, ExifSummary::default());
    }
    let mut pos = 2;
    while pos + 4 <= jpeg.len() {
        if jpeg[pos] != 0xFF {
            break;
        }
        let marker = jpeg[pos + 1];
        if marker == 0xDA || marker == 0xD9 {
            break;
        }
        let seg_len = u16::from_be_bytes([jpeg[pos + 2], jpeg[pos + 3]]) as usize;
        if seg_len < 2 || pos + 2 + seg_len > jpeg.len() {
            break;
        }
        if marker == 0xE1 && seg_len > 14 && &jpeg[pos + 4..pos + 10] == b"Exif\0\0" {
            let tiff = &jpeg[pos + 10..pos + 2 + seg_len];
            return parse_tiff_meta_slice(tiff, want_exif);
        }
        pos += 2 + seg_len;
    }
    (Orientation::Normal, ExifSummary::default())
}

fn parse_tiff_meta_slice(tiff: &[u8], want_exif: bool) -> (Orientation, ExifSummary) {
    if tiff.len() < 14 {
        return (Orientation::Normal, ExifSummary::default());
    }
    let le = match &tiff[0..2] {
        b"II" => true,
        b"MM" => false,
        _ => return (Orientation::Normal, ExifSummary::default()),
    };
    let ifd0 = read_u32(tiff, 4, le) as usize;
    if ifd0 + 2 > tiff.len() {
        return (Orientation::Normal, ExifSummary::default());
    }
    let n = read_u16(tiff, ifd0, le) as usize;
    if ifd0 + 2 + n * 12 > tiff.len() {
        return (Orientation::Normal, ExifSummary::default());
    }
    let mut orient = Orientation::Normal;
    let mut make: Option<String> = None;
    let mut model: Option<String> = None;
    let mut exif_ifd_off: Option<usize> = None;

    let read_str = |cnt: u32, val_bytes: [u8; 4], val_u32: u32| -> Option<String> {
        if cnt == 0 || cnt > 128 {
            return None;
        }
        let slice = if cnt <= 4 {
            &val_bytes[..cnt as usize]
        } else {
            let off = val_u32 as usize;
            tiff.get(off..off + cnt as usize)?
        };
        let s = String::from_utf8_lossy(slice);
        let t = s.trim_matches(|c: char| c == '\0' || c.is_whitespace());
        if t.is_empty() { None } else { Some(t.to_string()) }
    };

    let read_rat = |val_u32: u32| -> Option<(u32, u32)> {
        let off = val_u32 as usize;
        if off + 8 > tiff.len() {
            return None;
        }
        let num = read_u32(tiff, off, le);
        let den = read_u32(tiff, off + 4, le);
        if den == 0 { None } else { Some((num, den)) }
    };

    for i in 0..n {
        let e = &tiff[ifd0 + 2 + i * 12..ifd0 + 2 + (i + 1) * 12];
        let tag = read_u16(e, 0, le);
        let typ = read_u16(e, 2, le);
        let cnt = read_u32(e, 4, le);
        let val_bytes = [e[8], e[9], e[10], e[11]];
        let val_u32 = read_u32(e, 8, le);
        let val_u16 = read_u16(e, 8, le);
        match tag {
            0x0112 => {
                let o = Orientation::from_u16(val_u16);
                if !matches!(o, Orientation::Unknown) {
                    orient = o;
                }
            }
            0x010F if want_exif && typ == 2 => make = read_str(cnt, val_bytes, val_u32),
            0x0110 if want_exif && typ == 2 => model = read_str(cnt, val_bytes, val_u32),
            0x8769 if want_exif => exif_ifd_off = Some(val_u32 as usize),
            _ => {}
        }
    }

    let mut summary = ExifSummary {
        camera: format_camera(make.as_deref(), model.as_deref()),
        ..Default::default()
    };

    if want_exif {
        if let Some(ex) = exif_ifd_off {
            if ex + 2 <= tiff.len() {
                let en = read_u16(tiff, ex, le) as usize;
                if ex + 2 + en * 12 <= tiff.len() {
                    for i in 0..en {
                        let e = &tiff[ex + 2 + i * 12..ex + 2 + (i + 1) * 12];
                        let tag = read_u16(e, 0, le);
                        let typ = read_u16(e, 2, le);
                        let cnt = read_u32(e, 4, le);
                        let val_bytes = [e[8], e[9], e[10], e[11]];
                        let val_u32 = read_u32(e, 8, le);
                        let val_u16 = read_u16(e, 8, le);
                        match tag {
                            0x829A if summary.exposure_time.is_none() && typ == 5 => {
                                summary.exposure_time = read_rat(val_u32);
                            }
                            0x829D if summary.f_number.is_none() && typ == 5 => {
                                if let Some((num, den)) = read_rat(val_u32) {
                                    summary.f_number = Some(num as f32 / den as f32);
                                }
                            }
                            0x8827 if summary.iso.is_none() => {
                                if typ == 3 {
                                    summary.iso = Some(val_u16 as u32);
                                } else if typ == 4 {
                                    summary.iso = Some(val_u32);
                                }
                            }
                            0x9003 if summary.date_taken.is_none() && typ == 2 => {
                                if let Some(raw) = read_str(cnt, val_bytes, val_u32) {
                                    summary.date_taken = format_exif_date(&raw);
                                }
                            }
                            0x920A if summary.focal_mm.is_none() && typ == 5 => {
                                if let Some((num, den)) = read_rat(val_u32) {
                                    summary.focal_mm = Some(num as f32 / den as f32);
                                }
                            }
                            0xA434 if summary.lens.is_none() && typ == 2 => {
                                summary.lens = read_str(cnt, val_bytes, val_u32);
                            }
                            _ => {}
                        }
                    }
                }
            }
        }
    }

    (orient, summary)
}

/// Fujifilm .RAF fast preview extractor (header bytes 84..88 = JPEG offset, 88..92 = length).
fn extract_raf_preview(file: &mut File, file_len: u64, want_exif: bool) -> Option<FastRawPreview> {
    let mut hdr = [0u8; 96];
    read_exact_at(file, 0, &mut hdr)?;
    if &hdr[0..16] != b"FUJIFILMCCD-RAW " {
        return None;
    }
    let off = u32::from_be_bytes([hdr[84], hdr[85], hdr[86], hdr[87]]) as u64;
    let len = u32::from_be_bytes([hdr[88], hdr[89], hdr[90], hdr[91]]) as u64;
    if len < 2048 || len > 16 * 1024 * 1024 || off.checked_add(len)? > file_len {
        return None;
    }
    let mut jpeg = vec![0u8; len as usize];
    read_exact_at(file, off, &mut jpeg)?;
    if jpeg.get(0..2) != Some(&[0xFF, 0xD8]) {
        return None;
    }
    let (orient, exif) = parse_jpeg_exif_meta(&jpeg, want_exif);
    Some(FastRawPreview { jpeg, orient, exif })
}

/// Canon .CR3 (ISOBMFF) fast preview extractor: seeks over `mdat`, finds `PRVW` box + `CMT1`/`CMT2` EXIF.
fn extract_cr3_preview(file: &mut File, file_len: u64, want_exif: bool) -> Option<FastRawPreview> {
    let mut hdr = [0u8; 12];
    read_exact_at(file, 0, &mut hdr)?;
    if &hdr[4..8] != b"ftyp" || &hdr[8..12] != b"crx " {
        return None;
    }

    let mut orient = Orientation::Normal;
    let mut exif = ExifSummary::default();
    let mut jpeg: Option<Vec<u8>> = None;

    const CANON_UUID: [u8; 16] = [
        0x85, 0xC0, 0xB6, 0x87, 0x82, 0x0F, 0x11, 0xE0, 0x81, 0x11, 0xF4, 0xCE, 0x46, 0x2B, 0x6A,
        0x48,
    ];
    const PRVW_UUID: [u8; 16] = [
        0xEA, 0xF4, 0x2B, 0x5E, 0x1C, 0x98, 0x4B, 0x88, 0xB9, 0xFB, 0xB7, 0xDC, 0x40, 0x6E, 0x4D,
        0x16,
    ];

    let mut pos = 0u64;
    while pos + 8 <= file_len {
        let mut bh = [0u8; 8];
        read_exact_at(file, pos, &mut bh)?;
        let mut size = u32::from_be_bytes([bh[0], bh[1], bh[2], bh[3]]) as u64;
        let box_type = &bh[4..8];
        let mut hdr_len = 8u64;
        if size == 1 {
            let mut ext = [0u8; 8];
            read_exact_at(file, pos + 8, &mut ext)?;
            size = u64::from_be_bytes(ext);
            hdr_len = 16;
        } else if size == 0 {
            size = file_len - pos;
        }
        if size < hdr_len || pos + size > file_len {
            break;
        }

        if box_type == b"moov" {
            let mut cpos = pos + hdr_len;
            let cend = pos + size;
            while cpos + 8 <= cend {
                let mut cbh = [0u8; 8];
                read_exact_at(file, cpos, &mut cbh)?;
                let csize = u32::from_be_bytes([cbh[0], cbh[1], cbh[2], cbh[3]]) as u64;
                if csize < 8 || cpos + csize > cend {
                    break;
                }
                if &cbh[4..8] == b"uuid" && csize > 24 {
                    let mut uuid = [0u8; 16];
                    read_exact_at(file, cpos + 8, &mut uuid)?;
                    if uuid == CANON_UUID {
                        let mut spos = cpos + 24;
                        let send = cpos + csize;
                        while spos + 8 <= send {
                            let mut sbh = [0u8; 8];
                            read_exact_at(file, spos, &mut sbh)?;
                            let ssize = u32::from_be_bytes([sbh[0], sbh[1], sbh[2], sbh[3]]) as u64;
                            if ssize < 8 || spos + ssize > send {
                                break;
                            }
                            if &sbh[4..8] == b"CMT1" && ssize <= 65536 {
                                let mut cmt1 = vec![0u8; (ssize - 8) as usize];
                                if read_exact_at(file, spos + 8, &mut cmt1).is_some() {
                                    let (o, ex) = parse_tiff_meta_slice(&cmt1, want_exif);
                                    orient = o;
                                    if exif.camera.is_none() {
                                        exif.camera = ex.camera;
                                    }
                                }
                            } else if want_exif && &sbh[4..8] == b"CMT2" && ssize <= 65536 {
                                let mut cmt2 = vec![0u8; (ssize - 8) as usize];
                                if read_exact_at(file, spos + 8, &mut cmt2).is_some() {
                                    // CMT2 is a standalone TIFF whose IFD0 holds the ExifIFD tags
                                    parse_cr3_cmt2(&cmt2, &mut exif);
                                }
                            }
                            spos += ssize;
                        }
                    }
                }
                cpos += csize;
            }
        } else if box_type == b"uuid" && size > 24 {
            let mut uuid = [0u8; 16];
            read_exact_at(file, pos + hdr_len, &mut uuid)?;
            if uuid == PRVW_UUID {
                let spos = pos + hdr_len + 16 + 8;
                let send = pos + size;
                if spos + 24 <= send {
                    let mut ph = [0u8; 24];
                    read_exact_at(file, spos, &mut ph)?;
                    if &ph[4..8] == b"PRVW" {
                        let jlen = u32::from_be_bytes([ph[20], ph[21], ph[22], ph[23]]) as u64;
                        let joff = spos + 24;
                        if jlen >= 2048 && jlen <= 16 * 1024 * 1024 && joff + jlen <= send {
                            let mut buf = vec![0u8; jlen as usize];
                            if read_exact_at(file, joff, &mut buf).is_some()
                                && buf.get(0..2) == Some(&[0xFF, 0xD8])
                            {
                                jpeg = Some(buf);
                            }
                        }
                    }
                }
            }
        }

        if jpeg.is_some() && (!want_exif || !exif.is_empty()) {
            break;
        }
        pos += size;
    }

    jpeg.map(|jpeg| FastRawPreview { jpeg, orient, exif })
}

fn parse_cr3_cmt2(tiff: &[u8], summary: &mut ExifSummary) {
    if tiff.len() < 14 {
        return;
    }
    let le = match &tiff[0..2] {
        b"II" => true,
        b"MM" => false,
        _ => return,
    };
    let ifd0 = read_u32(tiff, 4, le) as usize;
    if ifd0 + 2 > tiff.len() {
        return;
    }
    let n = read_u16(tiff, ifd0, le) as usize;
    if ifd0 + 2 + n * 12 > tiff.len() {
        return;
    }
    let read_str = |cnt: u32, val_bytes: [u8; 4], val_u32: u32| -> Option<String> {
        if cnt == 0 || cnt > 128 {
            return None;
        }
        let slice = if cnt <= 4 {
            &val_bytes[..cnt as usize]
        } else {
            let off = val_u32 as usize;
            tiff.get(off..off + cnt as usize)?
        };
        let s = String::from_utf8_lossy(slice);
        let t = s.trim_matches(|c: char| c == '\0' || c.is_whitespace());
        if t.is_empty() { None } else { Some(t.to_string()) }
    };
    let read_rat = |val_u32: u32| -> Option<(u32, u32)> {
        let off = val_u32 as usize;
        if off + 8 > tiff.len() {
            return None;
        }
        let num = read_u32(tiff, off, le);
        let den = read_u32(tiff, off + 4, le);
        if den == 0 { None } else { Some((num, den)) }
    };
    for i in 0..n {
        let e = &tiff[ifd0 + 2 + i * 12..ifd0 + 2 + (i + 1) * 12];
        let tag = read_u16(e, 0, le);
        let typ = read_u16(e, 2, le);
        let cnt = read_u32(e, 4, le);
        let val_bytes = [e[8], e[9], e[10], e[11]];
        let val_u32 = read_u32(e, 8, le);
        let val_u16 = read_u16(e, 8, le);
        match tag {
            0x829A if summary.exposure_time.is_none() && typ == 5 => {
                summary.exposure_time = read_rat(val_u32);
            }
            0x829D if summary.f_number.is_none() && typ == 5 => {
                if let Some((num, den)) = read_rat(val_u32) {
                    summary.f_number = Some(num as f32 / den as f32);
                }
            }
            0x8827 if summary.iso.is_none() => {
                if typ == 3 {
                    summary.iso = Some(val_u16 as u32);
                } else if typ == 4 {
                    summary.iso = Some(val_u32);
                }
            }
            0x9003 if summary.date_taken.is_none() && typ == 2 => {
                if let Some(raw) = read_str(cnt, val_bytes, val_u32) {
                    summary.date_taken = format_exif_date(&raw);
                }
            }
            0x920A if summary.focal_mm.is_none() && typ == 5 => {
                if let Some((num, den)) = read_rat(val_u32) {
                    summary.focal_mm = Some(num as f32 / den as f32);
                }
            }
            0xA434 if summary.lens.is_none() && typ == 2 => {
                summary.lens = read_str(cnt, val_bytes, val_u32);
            }
            _ => {}
        }
    }
}

/// Fast seek-only RAW preview extraction. Returns `None` if format isn't matched,
/// allowing the caller to fall back cleanly to `rawler`.
pub fn extract_fast_raw_preview(
    path: &Path,
    max_width: u32,
    want_exif: bool,
) -> Option<FastRawPreview> {
    let mut file = File::open(path).ok()?;
    let file_len = file.metadata().ok()?.len();
    if file_len < 64 {
        return None;
    }

    let mut magic = [0u8; 16];
    read_exact_at(&mut file, 0, &mut magic)?;

    // 1. TIFF-based RAWs (ARW, NEF, CR2, DNG, ORF, RW2, PEF, SRW, etc.)
    if &magic[0..2] == b"II" || &magic[0..2] == b"MM" {
        return extract_tiff_preview(&mut file, file_len, 0, max_width, want_exif);
    }
    // 2. Fujifilm RAF
    if &magic[0..16] == b"FUJIFILMCCD-RAW " {
        return extract_raf_preview(&mut file, file_len, want_exif);
    }
    // 3. Canon CR3 (ISOBMFF)
    if &magic[4..8] == b"ftyp" && &magic[8..12] == b"crx " {
        return extract_cr3_preview(&mut file, file_len, want_exif);
    }

    None
}
