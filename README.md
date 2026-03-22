# Snapback

**Snapback** is a Rust CLI that analyzes scanned or photographed handwriting to estimate pen line width (px and mm) and a rough nib **flex** metric. It supports optional **5×5 mm grid** calibration (including a single global calibration for a whole folder of images) and DPI fallback.

## Requirements

- Rust toolchain (Rust 1.70+ recommended).

## Build & run

From this directory (`snapback/`):

```bash
cargo build --release
cargo run --release -- path/to/sample.jpg
cargo run --release -- path/to/dir --dpi 72
```

The release binary is `target/release/snapback`.

### DPI (mm output)

If grid calibration is not used, widths use **mm/px** from DPI (default **72** unless you pass `--dpi` or a second positional argument).

### Analyze a directory

All supported images in the given folder are processed; if any image yields a valid 5 mm grid, that scale can be applied globally to the rest.

```bash
cargo run --release -- path/to/dir --dpi 72
```

Supported extensions: `jpg`, `jpeg`, `png`, `bmp`, `tif`, `tiff`, `webp`.
