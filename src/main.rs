use image::{GrayImage, ImageBuffer, Luma};
use imageproc::contrast::otsu_level;
use statrs::statistics::Statistics;
use std::env;
use std::ffi::OsStr;
use std::fs;
use std::path::{Path, PathBuf};

fn main() {
    let (input, dpi) = parse_args(env::args().skip(1));
    let paths = expand_input_to_images(&input);
    if paths.is_empty() {
        eprintln!(
            "No images found at '{}'. Supported extensions: jpg, jpeg, png, bmp, tif, tiff, webp.",
            input.display()
        );
        std::process::exit(2);
    }

    // First pass: try to find a reliable grid calibration from any image
    // in the directory (typically one of the blank 5x5 mm samples).
    let mut global_px_to_mm: Option<f64> = None;
    for p in &paths {
        if let Ok(img) = image::open(p) {
            let gray = img.to_luma8();
            if let Some(scale) = estimate_px_to_mm_from_grid(&gray) {
                global_px_to_mm = Some(scale);
                eprintln!(
                    "Using global grid calibration from '{}': {:.4} mm/px",
                    p.display(),
                    scale
                );
                break;
            }
        }
    }

    print_legend();
    println!();
    println!(
        "{} {:.2}",
        dim("Fallback DPI (if grid not detected):"),
        dpi
    );

    for p in paths {
        match analyze_one(&p, dpi, global_px_to_mm) {
            Ok(()) => {}
            Err(e) => eprintln!("{}: {}", p.display(), e),
        }
    }
}

/// Binarize grayscale image with a given threshold.
fn binarize(gray: &GrayImage, threshold: u8) -> ImageBuffer<Luma<u8>, Vec<u8>> {
    let (w, h) = gray.dimensions();
    let mut out = ImageBuffer::new(w, h);
    for y in 0..h {
        for x in 0..w {
            let Luma([v]) = gray.get_pixel(x, y);
            let val = if *v < threshold { 1u8 } else { 0u8 };
            out.put_pixel(x, y, Luma([val]));
        }
    }
    out
}

/// Estimate local stroke widths (in pixels) using a distance transform.
///
/// For each ink pixel, compute its distance to the nearest background pixel and convert to an
/// approximate diameter by `2 * distance`. This is much less sensitive to stroke angle than
/// scanline run-length measurement.
fn estimate_widths_via_distance_transform(binary: &GrayImage) -> Vec<f64> {
    let dt = distance_transform_to_background(binary);
    let (w, h) = binary.dimensions();
    let mut widths = Vec::new();
    widths.reserve((w * h / 8) as usize);

    for y in 0..h {
        for x in 0..w {
            let Luma([v]) = binary.get_pixel(x, y);
            if *v == 1 {
                let d = dt[(y as usize) * (w as usize) + (x as usize)];
                if d.is_finite() && d > 0.0 {
                    widths.push(2.0 * d);
                }
            }
        }
    }

    widths
}

fn analyze_one(path: &Path, dpi: f64, global_px_to_mm: Option<f64>) -> Result<(), String> {
    let img = image::open(path).map_err(|e| format!("Failed to open image: {}", e))?;
    let gray = img.to_luma8();
    let threshold = otsu_level(&gray);
    let binary = binarize(&gray, threshold);

    // Choose scale in this priority:
    // 1) Global grid calibration (from any image in directory)
    // 2) Per-image grid calibration
    // 3) DPI-based scale
    let px_to_mm_dpi = 25.4 / dpi;
    let (px_to_mm, source) = if let Some(global) = global_px_to_mm {
        (global, "global grid")
    } else if let Some(scale) = estimate_px_to_mm_from_grid(&gray) {
        (scale, "image grid")
    } else {
        (px_to_mm_dpi, "dpi")
    };

    println!(
        "{}: scale source = {}, {:.4} mm/px",
        path.display(),
        source,
        px_to_mm
    );

    let mut widths_px = estimate_widths_via_distance_transform(&binary);
    if widths_px.is_empty() {
        return Err("No ink pixels detected after thresholding".to_string());
    }

    // Clip extreme outliers so large blobs/shadows don't dominate stats.
    let clipped_px = clip_widths(&mut widths_px);

    let min_px = clipped_px.clone().min();
    let max_px = clipped_px.clone().max();
    let mean_px = clipped_px.clone().mean();
    let std_px = clipped_px.clone().std_dev();

    let min_mm = min_px * px_to_mm;
    let max_mm = max_px * px_to_mm;
    let mean_mm = mean_px * px_to_mm;
    let std_mm = std_px * px_to_mm;

    // For flex metrics, ignore unrealistically thick blobs by capping widths
    // at a plausible maximum stroke thickness.
    let flex_cap_mm = 4.0;
    let flex_cap_px = flex_cap_mm / px_to_mm;
    let flex_samples: Vec<f64> = clipped_px
        .iter()
        .cloned()
        .filter(|w| *w <= flex_cap_px)
        .collect();
    let flex_data: &[f64] = if !flex_samples.is_empty() {
        &flex_samples
    } else {
        &clipped_px
    };

    let baseline_px = percentile(flex_data, 20.0);
    let heavy_px = percentile(flex_data, 90.0);
    let flex_ratio = heavy_px / baseline_px.max(1e-9);

    let baseline_mm = baseline_px * px_to_mm;
    let heavy_mm = heavy_px * px_to_mm;
    let flex_range_mm = heavy_mm - baseline_mm;

    println!();
    println!(
        "{} {}",
        ansi("[IMAGE]", Ansi::BlueBold),
        ansi(&path.display().to_string(), Ansi::CyanBold)
    );
    println!("  {} {}", ansi("Otsu threshold:", Ansi::Bold), threshold);
    println!(
        "  {} {}",
        ansi("Samples (ink pixels):", Ansi::Bold),
        widths_px.len()
    );
    println!(
        "  {:<18} {:>7.2} px  ({:>7.3} mm)",
        ansi("Min width:", Ansi::Bold),
        min_px,
        min_mm
    );
    println!(
        "  {:<18} {:>7.2} px  ({:>7.3} mm)",
        ansi("Max width:", Ansi::Bold),
        max_px,
        max_mm
    );
    println!(
        "  {:<18} {:>7.2} px  ({:>7.3} mm)",
        ansi("Mean width:", Ansi::Bold),
        mean_px,
        mean_mm
    );
    println!(
        "  {:<18} {:>7.2} px  ({:>7.3} mm)",
        ansi("Std dev:", Ansi::Bold),
        std_px,
        std_mm
    );
    println!(
        "  {:<18} {:>7.2} px  ({:>7.3} mm)",
        ansi("Baseline (20th):", Ansi::Bold),
        baseline_px,
        baseline_mm
    );
    println!(
        "  {:<18} {:>7.2} px  ({:>7.3} mm)",
        ansi("Heavy (90th):", Ansi::Bold),
        heavy_px,
        heavy_mm
    );
    println!(
        "  {:<18} {:>7.2}",
        ansi("Flex ratio:", Ansi::Bold),
        flex_ratio
    );
    println!(
        "  {:<18} {:>7.3} mm",
        ansi("Flex range:", Ansi::Bold),
        flex_range_mm
    );
    Ok(())
}

fn print_legend() {
    println!("{}", ansi(" SNAPBACK — line width & flex ", Ansi::WhiteOnBlueBold));
    println!(
        "{} {}",
        ansi("  [IMAGE]", Ansi::BlueBold),
        dim("- analyzed file name")
    );
    println!(
        "  {} {}",
        ansi("Min / Max / Mean width", Ansi::Bold),
        dim("- thickness stats of all strokes (px & mm)")
    );
    println!(
        "  {} {}",
        ansi("Baseline (20th)", Ansi::Bold),
        dim("- typical thin stroke (light pressure)")
    );
    println!(
        "  {} {}",
        ansi("Heavy (90th)", Ansi::Bold),
        dim("- typical thick stroke (high pressure)")
    );
    println!(
        "  {} {}",
        ansi("Flex ratio", Ansi::Bold),
        dim("- Heavy / Baseline (how many times thicker)")
    );
    println!(
        "  {} {}",
        ansi("Flex range", Ansi::Bold),
        dim("- Heavy - Baseline in mm (spread)")
    );
}

#[derive(Clone, Copy)]
enum Ansi {
    Bold,
    BlueBold,
    CyanBold,
    WhiteOnBlueBold,
}

fn ansi(s: &str, style: Ansi) -> String {
    let code = match style {
        Ansi::Bold => "\x1b[1m",
        Ansi::BlueBold => "\x1b[1;34m",
        Ansi::CyanBold => "\x1b[1;36m",
        Ansi::WhiteOnBlueBold => "\x1b[1;37;44m",
    };
    format!("{code}{s}\x1b[0m")
}

fn dim(s: &str) -> String {
    format!("\x1b[2m{s}\x1b[0m")
}

fn parse_args<I>(mut args: I) -> (PathBuf, f64)
where
    I: Iterator<Item = String>,
{
    let input = args
        .next()
        .unwrap_or_else(|| usage_and_exit("Missing <image_path|dir>"));

    let mut dpi: f64 = 72.0;
    while let Some(a) = args.next() {
        if a == "--dpi" {
            let v = args
                .next()
                .unwrap_or_else(|| usage_and_exit("Missing value after --dpi"));
            dpi = v
                .parse()
                .unwrap_or_else(|_| usage_and_exit(&format!("Invalid DPI value '{}'", v)));
        } else {
            // Back-compat: `program image.jpg 600`
            dpi = a
                .parse()
                .unwrap_or_else(|_| usage_and_exit(&format!("Unknown argument '{}'", a)));
        }
    }

    if dpi <= 0.0 {
        usage_and_exit("DPI must be > 0");
    }

    (PathBuf::from(input), dpi)
}

fn usage_and_exit(msg: &str) -> ! {
    eprintln!(
        "{}\n\nUsage:\n  cargo run --release -- <image_or_dir> [dpi]\n  cargo run --release -- <image_or_dir> --dpi <dpi>\n\nNotes:\n  - Default DPI is 72.\n  - If a directory is provided, all supported images inside it are analyzed.\n",
        msg
    );
    std::process::exit(2);
}

fn expand_input_to_images(input: &Path) -> Vec<PathBuf> {
    if input.is_file() {
        return vec![input.to_path_buf()];
    }
    if !input.is_dir() {
        return Vec::new();
    }

    let mut out = Vec::new();
    let entries = match fs::read_dir(input) {
        Ok(e) => e,
        Err(_) => return Vec::new(),
    };

    for ent in entries.flatten() {
        let p = ent.path();
        if p.is_file() && is_supported_image(&p) {
            out.push(p);
        }
    }
    out.sort();
    out
}

fn is_supported_image(p: &Path) -> bool {
    let ext = p
        .extension()
        .and_then(OsStr::to_str)
        .unwrap_or("")
        .to_ascii_lowercase();
    matches!(
        ext.as_str(),
        "jpg" | "jpeg" | "png" | "bmp" | "tif" | "tiff" | "webp"
    )
}

/// Approximate Euclidean distance transform (to nearest background pixel) for an ink mask.
///
/// Input convention: `binary(x,y) == 1` means ink, `0` means background.
/// Output: distance in pixels for each pixel (background pixels are 0).
fn distance_transform_to_background(binary: &GrayImage) -> Vec<f64> {
    let (w, h) = binary.dimensions();
    let w_us = w as usize;
    let h_us = h as usize;
    let inf = 1e12f64;

    let mut dist = vec![0.0f64; w_us * h_us];
    for y in 0..h_us {
        for x in 0..w_us {
            let Luma([v]) = binary.get_pixel(x as u32, y as u32);
            dist[y * w_us + x] = if *v == 1 { inf } else { 0.0 };
        }
    }

    let w1 = 1.0f64;
    let w2 = 2f64.sqrt();

    // Forward pass.
    for y in 0..h_us {
        for x in 0..w_us {
            let idx = y * w_us + x;
            let mut best = dist[idx];
            if best == 0.0 {
                continue;
            }
            if x > 0 {
                best = best.min(dist[idx - 1] + w1);
            }
            if y > 0 {
                best = best.min(dist[idx - w_us] + w1);
                if x > 0 {
                    best = best.min(dist[idx - w_us - 1] + w2);
                }
                if x + 1 < w_us {
                    best = best.min(dist[idx - w_us + 1] + w2);
                }
            }
            dist[idx] = best;
        }
    }

    // Backward pass.
    for y in (0..h_us).rev() {
        for x in (0..w_us).rev() {
            let idx = y * w_us + x;
            let mut best = dist[idx];
            if best == 0.0 {
                continue;
            }
            if x + 1 < w_us {
                best = best.min(dist[idx + 1] + w1);
            }
            if y + 1 < h_us {
                best = best.min(dist[idx + w_us] + w1);
                if x + 1 < w_us {
                    best = best.min(dist[idx + w_us + 1] + w2);
                }
                if x > 0 {
                    best = best.min(dist[idx + w_us - 1] + w2);
                }
            }
            dist[idx] = best;
        }
    }

    // Convert "inf" for isolated regions to 0, though this shouldn't happen unless the image is all ink.
    for d in &mut dist {
        if !d.is_finite() || *d > inf / 2.0 {
            *d = 0.0;
        }
    }
    dist
}

/// Try to estimate mm per pixel from a 5 mm dot/square grid.
/// Returns `Some(px_to_mm)` if a reasonable grid spacing can be inferred.
fn estimate_px_to_mm_from_grid(gray: &GrayImage) -> Option<f64> {
    let (w, h) = gray.dimensions();
    if w < 50 || h < 50 {
        return None;
    }

    // Threshold for grid/dots.
    // Bias the threshold lower than Otsu to capture faint dots.
    let otsu_t = otsu_level(gray);
    let grid_t = otsu_t.saturating_sub(30);

    let (gw, gh) = gray.dimensions();
    let mut binary = ImageBuffer::new(gw, gh);
    for y in 0..gh {
        for x in 0..gw {
            let Luma([v]) = gray.get_pixel(x, y);
            let val = if *v < grid_t { 1u8 } else { 0u8 };
            binary.put_pixel(x, y, Luma([val]));
        }
    }

    // Connected components to find small, roughly round blobs (candidate dots).
    let w_us = w as usize;
    let h_us = h as usize;
    let mut visited = vec![false; w_us * h_us];

    #[derive(Clone, Copy)]
    struct Dot {
        x: f64,
        y: f64,
    }

    let mut dots: Vec<Dot> = Vec::new();

    // Prefer lower/central band (often has fewer strokes, more clean grid).
    let y_min = (h as f64 * 0.30) as u32;
    let y_max = (h as f64 * 0.95) as u32;

    for y in y_min..y_max {
        for x in 0..w {
            let idx0 = y as usize * w_us + x as usize;
            if visited[idx0] {
                continue;
            }
            let Luma([v0]) = binary.get_pixel(x, y);
            if *v0 == 0 {
                visited[idx0] = true;
                continue;
            }

            // DFS/BFS to grow a connected component.
            let mut stack = vec![(x as i32, y as i32)];
            visited[idx0] = true;

            let mut count = 0usize;
            let mut sum_x = 0f64;
            let mut sum_y = 0f64;
            let mut min_x = x;
            let mut max_x = x;
            let mut min_y = y;
            let mut max_y = y;

            while let Some((cx, cy)) = stack.pop() {
                if cx < 0 || cy < 0 || cx >= w as i32 || cy >= h as i32 {
                    continue;
                }
                let ux = cx as u32;
                let uy = cy as u32;
                let Luma([pv]) = binary.get_pixel(ux, uy);
                if *pv == 0 {
                    continue;
                }

                // Process this ink pixel.
                count += 1;
                sum_x += ux as f64;
                sum_y += uy as f64;
                if ux < min_x {
                    min_x = ux;
                }
                if ux > max_x {
                    max_x = ux;
                }
                if uy < min_y {
                    min_y = uy;
                }
                if uy > max_y {
                    max_y = uy;
                }

                // 4-neighbourhood.
                let nbrs = [(cx + 1, cy), (cx - 1, cy), (cx, cy + 1), (cx, cy - 1)];
                for (nx, ny) in nbrs {
                    if nx < 0 || ny < 0 || nx >= w as i32 || ny >= h as i32 {
                        continue;
                    }
                    let nux = nx as u32;
                    let nuy = ny as u32;
                    let nidx = nuy as usize * w_us + nux as usize;
                    if visited[nidx] {
                        continue;
                    }
                    visited[nidx] = true;
                    let Luma([nv]) = binary.get_pixel(nux, nuy);
                    if *nv == 1 {
                        stack.push((nx, ny));
                    }
                }
            }

            if count == 0 {
                continue;
            }

            let width = (max_x - min_x + 1) as f64;
            let height = (max_y - min_y + 1) as f64;
            let area = count as f64;

            // Heuristic filters tuned for small grid dots:
            // - area not too small or too large
            // - compact roughly square-ish blob
            if area < 6.0 || area > 200.0 {
                continue;
            }
            if width < 2.0 || width > 20.0 || height < 2.0 || height > 20.0 {
                continue;
            }
            let aspect = if height > 0.0 { width / height } else { 1.0 };
            if aspect < 0.5 || aspect > 2.0 {
                continue;
            }

            let cx = sum_x / area;
            let cy = sum_y / area;
            dots.push(Dot { x: cx, y: cy });
        }
    }

    if dots.len() < 10 {
        // Not enough confident dot candidates.
        return None;
    }

    // Group dots into approximate rows by y, then compute horizontal neighbor spacings.
    dots.sort_by(|a, b| a.y.partial_cmp(&b.y).unwrap());

    let mut row_groups: Vec<Vec<f64>> = Vec::new();
    let row_tol = 15.0;
    let mut current_row: Vec<Dot> = Vec::new();
    let mut last_y: f64 = dots[0].y;

    for d in dots {
        if (d.y - last_y).abs() > row_tol && !current_row.is_empty() {
            // finish previous row
            current_row.sort_by(|a, b| a.x.partial_cmp(&b.x).unwrap());
            row_groups.push(current_row.iter().map(|p| p.x).collect());
            current_row = Vec::new();
        }
        last_y = d.y;
        current_row.push(d);
    }
    if !current_row.is_empty() {
        current_row.sort_by(|a, b| a.x.partial_cmp(&b.x).unwrap());
        row_groups.push(current_row.iter().map(|p| p.x).collect());
    }

    let mut spacings: Vec<f64> = Vec::new();
    for row in row_groups {
        if row.len() < 2 {
            continue;
        }
        for i in 1..row.len() {
            let dx = row[i] - row[i - 1];
            if dx > 3.0 && dx < 300.0 {
                spacings.push(dx);
            }
        }
    }

    if spacings.len() < 5 {
        return None;
    }

    // Median spacing as robust estimate for one grid cell in pixels.
    spacings.sort_by(|a, b| a.partial_cmp(b).unwrap());
    let mid = spacings.len() / 2;
    let cell_px = if spacings.len() % 2 == 1 {
        spacings[mid]
    } else {
        0.5 * (spacings[mid - 1] + spacings[mid])
    };

    if cell_px <= 0.0 {
        return None;
    }

    // Sanity checks: a 5 mm grid cell shouldn't be only a handful of pixels.
    // Reject wildly inconsistent spacing measurements too.
    let q1 = spacings[spacings.len() / 4];
    let q3 = spacings[(spacings.len() * 3) / 4];
    let iqr = (q3 - q1).abs();
    if cell_px < 20.0 || cell_px > 400.0 {
        return None;
    }
    if iqr / cell_px.max(1e-9) > 0.35 {
        return None;
    }

    let px_to_mm = 5.0 / cell_px;
    Some(px_to_mm)
}

/// Clip extreme width outliers using percentiles so that blobs don't dominate stats.
fn clip_widths(widths_px: &mut Vec<f64>) -> Vec<f64> {
    if widths_px.is_empty() {
        return Vec::new();
    }
    // Use 1st–99th percentile range, then recompute statistics on the clipped set.
    let low = percentile(widths_px, 1.0);
    let high = percentile(widths_px, 99.0);
    if high <= low {
        return widths_px.clone();
    }
    let clipped: Vec<f64> = widths_px
        .iter()
        .cloned()
        .filter(|w| *w >= low && *w <= high)
        .collect();
    if clipped.len() < widths_px.len() / 10 {
        // If clipping removed almost everything, fall back to original data.
        widths_px.clone()
    } else {
        clipped
    }
}

/// Compute percentile (0–100) from a slice.
fn percentile(data: &[f64], pct: f64) -> f64 {
    assert!(!data.is_empty());
    let mut v = data.to_vec();
    v.sort_by(|a, b| a.partial_cmp(b).unwrap());
    let rank = pct.clamp(0.0, 100.0) / 100.0 * ((v.len() - 1) as f64);
    let i = rank.floor() as usize;
    let j = rank.ceil() as usize;
    if i == j {
        v[i]
    } else {
        let t = rank - i as f64;
        v[i] * (1.0 - t) + v[j] * t
    }
}

