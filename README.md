# rawcat

A fast, zero-bloat, pure-Rust terminal RAW image viewer built for **SSH & `tmux`** — supporting Sony `.ARW`, Canon `.CR2`/`.CR3`, Nikon `.NEF`, Fujifilm `.RAF`, `.DNG`, and standard images across **Kitty**, **Ghostty**, **WezTerm**, **iTerm2**, **Sixel**, and universal **truecolor half-blocks**.

## Highlights (v0.3.0)

- **Seek-only RAW preview + EXIF:** Reads ~300 KB of container metadata + embedded JPEG instead of 40–100 MB sensor files, with SIMD `zune-jpeg` + `fast_image_resize`.
- **Full EXIF & Unicode Histogram (`-i --hist`):** Shows camera, lens, focal length, aperture, shutter speed, ISO, capture date, and a 1-line colorized luminance histogram with shadow/highlight clip %.
- **Interactive Viewer & Quick Culler (`rawcat dir/` or `-I`):** Flip through folders with `j`/`k` (background-prefetched neighbors), `z` for 1:1 center focus zoom, `d` for full RAW demosaic, `i` for EXIF/histogram, and `p` to pick (prints picked paths on exit).
- **Parallel Contact Sheet (`--grid`) & Compare (`--compare`):** Multi-core `rayon` contact sheets with numbered badges, or side-by-side image comparison.
- **Fast Cache & Smart Transfer:** `~/.cache/rawcat/` disk PNG cache for instant `fzf` scrolling, local Kitty `t=t` temp-file transfer, auto-width (`--auto-width`), and tighter PNG compression over SSH.
- **Multi-Protocol Auto-Fallback (`--protocol`):** Auto-detects Kitty/Ghostty/WezTerm (with native tmux Unicode placeholders), iTerm2 (`OSC 1337`), Sixel, or universal 24-bit half-blocks (`▀`).

## Usage

```bash
# Instant RAW preview (extracts embedded JPEG + applies EXIF orientation)
rawcat DSC04290.ARW

# Show full EXIF (camera, lens, focal, f-stop, shutter, ISO, date) + Unicode histogram
rawcat -i --hist DSC04290.ARW

# Interactive folder browser & quick culler (prints picked paths on quit)
rawcat ./shoot/
rawcat -I *.ARW --picks-out picks.txt

# Parallel 4-column numbered contact sheet
rawcat --grid ./shoot/
rawcat --grid --grid-cols 3 *.ARW

# Side-by-side comparison (e.g. two shots or raw vs graded)
rawcat --compare DSC04290.ARW graded/DSC04290.jpg

# Force a specific terminal protocol (auto, kitty, iterm2, sixel, blocks)
rawcat --protocol blocks DSC04290.ARW

# Auto-size pixel width to terminal dimensions & pause/clear inside tmux
rawcat --auto-width --wait DSC04290.ARW

# Clear all Kitty images
rawcat --clear

# Pipe PNG bytes to another tool (e.g. yazi/lf)
rawcat --stdout-png DSC04290.ARW > preview.png
```

## Integrations

### `fzf` RAW browser
```bash
ls *.ARW | fzf --preview 'rawcat -w 640 {}' --preview-window=right:80%
```

### `lf` previewer snippet
```sh
case "$1" in
  *.ARW|*.arw|*.CR3|*.cr3|*.NEF|*.nef|*.RAF|*.raf|*.DNG|*.dng)
    rawcat -w 800 --cols "$2" "$1"
    ;;
esac
```

### `yazi` custom previewer (`~/.config/yazi/yazi.toml`)
```toml
[[plugin.prepend_previewers]]
name = "*.{arw,ARW,cr3,CR3,nef,NEF,raf,RAF,dng,DNG}"
run  = 'piper -- rawcat --stdout-png -w 800 "$1"'
```

## Build & Install

```bash
cargo build --release
ln -sf "$(pwd)/target/release/rawcat" /usr/local/bin/rawcat
```
