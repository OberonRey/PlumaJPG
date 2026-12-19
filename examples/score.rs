//! Scores already-compressed JPEGs against their originals: size and whole-frame
//! SSIMULACRA2 (mean and worst of 1024 px tiles). Useful to compare other tools' output.
//!
//! Usage: cargo run --release --example score -- <originals folder> <results folder> [suffix]
//! A result matches an original by file stem, optionally followed by `suffix` (e.g. `_opt`).

use std::path::{Path, PathBuf};

use image::{ImageFormat, RgbImage};
use rayon::prelude::*;
use ssimulacra2::{LinearRgb, compute_frame_ssimulacra2};

const TILE: usize = 1024;

fn to_linear(img: &RgbImage, x0: usize, y0: usize, w: usize, h: usize) -> LinearRgb {
    let lut: Vec<f32> = (0..256)
        .map(|i| {
            let c = i as f32 / 255.0;
            if c <= 0.04045 { c / 12.92 } else { ((c + 0.055) / 1.055).powf(2.4) }
        })
        .collect();
    let width = img.width() as usize;
    let raw = img.as_raw();
    let mut data = Vec::with_capacity(w * h);
    for y in y0..y0 + h {
        let row = &raw[(y * width + x0) * 3..(y * width + x0 + w) * 3];
        data.extend(row.chunks_exact(3).map(|p| [lut[p[0] as usize], lut[p[1] as usize], lut[p[2] as usize]]));
    }
    LinearRgb::new(data, w, h).unwrap()
}

fn decode(path: &Path) -> (usize, RgbImage) {
    let raw = std::fs::read(path).unwrap();
    let img = match image::guess_format(&raw) {
        Ok(format) => image::load_from_memory_with_format(&raw, format),
        Err(_) => image::load_from_memory_with_format(&raw, ImageFormat::Jpeg),
    }
    .unwrap()
    .into_rgb8();
    (raw.len(), img)
}

fn main() {
    let args: Vec<String> = std::env::args().collect();
    let originals = PathBuf::from(&args[1]);
    let results = PathBuf::from(&args[2]);
    let suffix = args.get(3).cloned().unwrap_or_default();

    let mut files: Vec<PathBuf> = std::fs::read_dir(&originals)
        .unwrap()
        .filter_map(|e| e.ok().map(|e| e.path()))
        .filter(|p| {
            p.extension().is_some_and(|e| {
                ["jpg", "jpeg", "png", "webp", "tif", "tiff", "bmp"]
                    .iter()
                    .any(|x| e.eq_ignore_ascii_case(x))
            })
        })
        .collect();
    files.sort();

    let (mut orig_total, mut out_total, mut mean_sum, mut worst, mut n) = (0usize, 0usize, 0.0, f64::INFINITY, 0);
    for original in &files {
        let stem = original.file_stem().unwrap().to_string_lossy();
        let candidate = results.join(format!("{stem}{suffix}.jpg"));
        if !candidate.exists() {
            println!("{stem:<28} (sin resultado)");
            continue;
        }
        let (orig_size, reference) = decode(original);
        let (out_size, output) = decode(&candidate);
        assert_eq!(reference.dimensions(), output.dimensions(), "{stem}: dimensiones distintas");
        let (w, h) = (reference.width() as usize, reference.height() as usize);
        let mut tiles = Vec::new();
        for y in (0..h).step_by(TILE) {
            for x in (0..w).step_by(TILE) {
                let (tw, th) = (TILE.min(w - x), TILE.min(h - y));
                if tw >= 64 && th >= 64 {
                    tiles.push((x, y, tw, th));
                }
            }
        }
        let scores: Vec<f64> = tiles
            .par_iter()
            .map(|&(x, y, tw, th)| {
                compute_frame_ssimulacra2(to_linear(&reference, x, y, tw, th), to_linear(&output, x, y, tw, th)).unwrap()
            })
            .collect();
        let mean = scores.iter().sum::<f64>() / scores.len() as f64;
        let min = scores.iter().copied().fold(f64::INFINITY, f64::min);
        println!(
            "{stem:<28} {:>7.2} MB -> {:>6.2} MB  SSIM2 media {mean:5.1}  peor zona {min:5.1}",
            orig_size as f64 / 1048576.0,
            out_size as f64 / 1048576.0
        );
        orig_total += orig_size;
        out_total += out_size;
        mean_sum += mean;
        worst = worst.min(min);
        n += 1;
    }
    println!(
        "\nTOTAL ({n} fotos): {:.2} MB -> {:.2} MB ({:.1}% menos) · SSIM2 media {:.2} · peor zona {:.1}",
        orig_total as f64 / 1048576.0,
        out_total as f64 / 1048576.0,
        (1.0 - out_total as f64 / orig_total as f64) * 100.0,
        mean_sum / n as f64,
        worst
    );
}
