//! Lightweight disk PNG cache (`~/.cache/rawcat/`) for instant `fzf --preview` and repeat views.

use std::fs;
use std::path::{Path, PathBuf};
use std::time::UNIX_EPOCH;

const MAX_CACHE_FILES: usize = 500;

fn cache_dir() -> Option<PathBuf> {
    if let Ok(xdg) = std::env::var("XDG_CACHE_HOME") {
        if !xdg.is_empty() {
            return Some(PathBuf::from(xdg).join("rawcat"));
        }
    }
    if let Ok(home) = std::env::var("HOME") {
        if !home.is_empty() {
            return Some(PathBuf::from(home).join(".cache").join("rawcat"));
        }
    }
    None
}

fn fnv1a_64(bytes: &[u8]) -> u64 {
    let mut h: u64 = 0xcbf29ce484222325;
    for &b in bytes {
        h ^= b as u64;
        h = h.wrapping_mul(0x100000001b3);
    }
    h
}

pub fn cache_key(path: &Path, max_width: u32, full_decode: bool, ssh_compress: bool) -> Option<u64> {
    let meta = fs::metadata(path).ok()?;
    let mtime = meta.modified().ok()?.duration_since(UNIX_EPOCH).ok()?;
    let canon = fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf());
    let key_str = format!(
        "v3|{}|{}|{}.{}|w={}|full={}|ssh={}",
        canon.to_string_lossy(),
        meta.len(),
        mtime.as_secs(),
        mtime.subsec_nanos(),
        max_width,
        full_decode as u8,
        ssh_compress as u8,
    );
    Some(fnv1a_64(key_str.as_bytes()))
}

/// Extract (width, height) from a PNG IHDR chunk header.
fn png_dimensions(png: &[u8]) -> Option<(u32, u32)> {
    if png.len() < 24 || &png[0..8] != b"\x89PNG\r\n\x1a\n" || &png[12..16] != b"IHDR" {
        return None;
    }
    let w = u32::from_be_bytes([png[16], png[17], png[18], png[19]]);
    let h = u32::from_be_bytes([png[20], png[21], png[22], png[23]]);
    if w > 0 && h > 0 { Some((w, h)) } else { None }
}

pub fn get_cached_png(key: u64) -> Option<(Vec<u8>, u32, u32)> {
    let dir = cache_dir()?;
    let p = dir.join(format!("{:016x}.png", key));
    let bytes = fs::read(&p).ok()?;
    let (w, h) = png_dimensions(&bytes)?;
    Some((bytes, w, h))
}

pub fn put_cached_png(key: u64, png_bytes: &[u8]) {
    let Some(dir) = cache_dir() else {
        return;
    };
    if fs::create_dir_all(&dir).is_err() {
        return;
    }
    let dest = dir.join(format!("{:016x}.png", key));
    let tmp = dir.join(format!("{:016x}.{}.tmp", key, std::process::id()));
    if fs::write(&tmp, png_bytes).is_ok() {
        let _ = fs::rename(&tmp, &dest);
    }

    // Periodically prune oldest entries if cache grows past MAX_CACHE_FILES
    if key & 0x1F == 0 {
        prune_cache(&dir);
    }
}

fn prune_cache(dir: &Path) {
    let Ok(rd) = fs::read_dir(dir) else {
        return;
    };
    let mut entries: Vec<(u64, PathBuf)> = rd
        .filter_map(|e| e.ok())
        .filter_map(|e| {
            let p = e.path();
            if p.extension().and_then(|s| s.to_str()) != Some("png") {
                return None;
            }
            let mt = e
                .metadata()
                .ok()?
                .modified()
                .ok()?
                .duration_since(UNIX_EPOCH)
                .ok()?
                .as_secs();
            Some((mt, p))
        })
        .collect();
    if entries.len() <= MAX_CACHE_FILES {
        return;
    }
    entries.sort_by_key(|(mt, _)| *mt);
    let to_remove = entries.len().saturating_sub(MAX_CACHE_FILES * 4 / 5);
    for (_, p) in entries.into_iter().take(to_remove) {
        let _ = fs::remove_file(p);
    }
}
