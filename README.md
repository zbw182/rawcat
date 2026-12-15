# rawcat

A fast, zero-bloat, pure-Rust terminal RAW image viewer for **Kitty** over SSH & `tmux` — supporting Sony `.ARW`, Canon `.CR2`/`.CR3`, Nikon `.NEF`, Fujifilm `.RAF`, `.DNG`, and standard images.

## Usage

```bash
# Instant RAW preview (extracts embedded JPEG + applies EXIF orientation)
rawcat DSC04290.ARW

# Show EXIF camera info + timing
rawcat -i DSC04290.ARW

# Pause and auto-clear on keypress (clean inside tmux)
rawcat --wait DSC04290.ARW

# Higher resolution or custom terminal width
rawcat -w 1200 --cols 100 DSC04290.ARW

# Clear all Kitty images
rawcat --clear

# Pipe PNG bytes to another tool (e.g. yazi/lf)
rawcat --stdout-png DSC04290.ARW > preview.png

# Use with fzf to browse a folder of Sony RAWs
ls *.ARW | fzf --preview 'rawcat -w 640 {}' --preview-window=right:80%
```

## Build

```bash
cargo build --release
ln -sf "$(pwd)/target/release/rawcat" /usr/local/bin/rawcat
```
