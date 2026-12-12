//! Compares encoder settings on a folder of photos.
//!
//! For every configuration it runs the normal optimizer, then checks the result
//! independently of the optimizer's own evaluation crops: the whole output is scored with
//! SSIMULACRA2 in 1024x1024 tiles covering the full frame.
//!
//! Usage: cargo run --release --example bench -- <folder> [config ...]
//! A config is `[encoder:]<quant table>[@target]`, e.g. `klein`, `mozjpeg:imagemagick@75`
//! (encoder `classic` or `mozjpeg`, default classic; target default 75). Without configs every quant table is tried at 75.

use std::path::{Path, PathBuf};
use std::time::Instant;

use plumajpg::optimizer::{
    EncoderBackend, OptimizeOptions, QualityPreset, QuantTable, optimize_bytes,
};
use image::{ImageFormat, RgbImage};
use rayon::prelude::*;
use ssimulacra2::{LinearRgb, compute_frame_ssimulacra2};

const TILE: usize = 1024;

struct Config {
    name: String,
    options: OptimizeOptions,
}

fn parse_config(spec: &str) -> Config {
    let (codec, target) = match spec.split_once('@') {
        Some((q, t)) => (q, t.parse::<f64>().expect("target must be a number")),
        None => (spec, 75.0),
    };
    let (encoder, quant_name) = match codec.split_once(':') {
        Some(("mozjpeg", q)) => (EncoderBackend::Mozjpeg, q),
        Some(("classic", q)) => (EncoderBackend::Classic, q),
        Some((e, _)) => panic!("unknown encoder {e}"),
        None => (EncoderBackend::Classic, codec),
    };
    let quant = QuantTable::ALL
        .into_iter()
        .find(|q| q.label() == quant_name)
        .unwrap_or_else(|| panic!("unknown quant table {quant_name}"));
    Config {
        name: spec.to_string(),
        options: OptimizeOptions {
            preset: QualityPreset::Custom(target),
            encoder,
            quant_table: quant,
            ..Default::default()
        },
    }
}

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
        data.extend(
            row.chunks_exact(3)
                .map(|p| [lut[p[0] as usize], lut[p[1] as usize], lut[p[2] as usize]]),
        );
    }
    LinearRgb::new(data, w, h).unwrap()
}

/// Mean and minimum SSIMULACRA2 over tiles covering the whole frame.
fn full_frame_score(reference: &RgbImage, candidate: &RgbImage) -> (f64, f64) {
    let (w, h) = (reference.width() as usize, reference.height() as usize);
    let mut tiles = Vec::new();
    let mut y = 0;
    while y < h {
        let th = TILE.min(h - y);
        let mut x = 0;
        while x < w {
            let tw = TILE.min(w - x);
            if tw >= 64 && th >= 64 {
                tiles.push((x, y, tw, th));
            }
            x += TILE;
        }
        y += TILE;
    }
    let scores: Vec<f64> = tiles
        .par_iter()
        .map(|&(x, y, tw, th)| {
            compute_frame_ssimulacra2(
                to_linear(reference, x, y, tw, th),
                to_linear(candidate, x, y, tw, th),
            )
            .unwrap()
        })
        .collect();
    let mean = scores.iter().sum::<f64>() / scores.len() as f64;
    let min = scores.iter().copied().fold(f64::INFINITY, f64::min);
    (mean, min)
}

fn main() {
    let mut args = std::env::args().skip(1);
    let folder = PathBuf::from(args.next().expect("usage: bench <folder> [config ...]"));
    let mut configs: Vec<Config> = args.map(|a| parse_config(&a)).collect();
    if configs.is_empty() {
        configs = QuantTable::ALL.iter().map(|q| parse_config(q.label())).collect();
    }

    let mut files: Vec<PathBuf> = std::fs::read_dir(&folder)
        .unwrap()
        .filter_map(|e| e.ok().map(|e| e.path()))
        .filter(|p| is_jpeg(p))
        .collect();
    files.sort();

    // Decode each reference once.
    let sources: Vec<(String, Vec<u8>, RgbImage)> = files
        .iter()
        .map(|p| {
            let raw = std::fs::read(p).unwrap();
            let img = image::load_from_memory_with_format(&raw, ImageFormat::Jpeg)
                .unwrap()
                .into_rgb8();
            (p.file_name().unwrap().to_string_lossy().into_owned(), raw, img)
        })
        .collect();
    let original_total: usize = sources.iter().map(|s| s.1.len()).sum();
    println!("{} fotos, {:.2} MB originales\n", sources.len(), mb(original_total));
    println!(
        "{:<26} {:>9} {:>8} {:>8} {:>10} {:>10} {:>8}",
        "config", "MB", "vs 1ra", "seg", "SSIM2 med", "SSIM2 min", "q med"
    );

    let mut first_total = None;
    for config in &configs {
        let mut total = 0usize;
        let mut seconds = 0.0;
        let mut mean_sum = 0.0;
        let mut min_all = f64::INFINITY;
        let mut q_sum = 0u32;
        for (name, raw, reference) in &sources {
            let start = Instant::now();
            let result = optimize_bytes(raw, true, &config.options).unwrap();
            seconds += start.elapsed().as_secs_f64();
            total += result.final_size;
            q_sum += result.chosen_quality as u32;
            let decoded = image::load_from_memory_with_format(&result.bytes, ImageFormat::Jpeg)
                .unwrap()
                .into_rgb8();
            let (mean, min) = full_frame_score(reference, &decoded);
            mean_sum += mean;
            min_all = min_all.min(min);
            if std::env::var_os("BENCH_VERBOSE").is_some() {
                println!(
                    "    {name:<28} {:>7.2} MB q={:<3} crops={:.1} full={mean:.1} min={min:.1}",
                    mb(result.final_size),
                    result.chosen_quality,
                    result.ssimulacra2_score.unwrap_or(0.0)
                );
            }
        }
        let first = *first_total.get_or_insert(total);
        println!(
            "{:<26} {:>9.2} {:>7.1}% {:>8.1} {:>10.2} {:>10.2} {:>8.1}",
            config.name,
            mb(total),
            (total as f64 / first as f64 - 1.0) * 100.0,
            seconds,
            mean_sum / sources.len() as f64,
            min_all,
            q_sum as f64 / sources.len() as f64
        );
    }
}

fn is_jpeg(p: &Path) -> bool {
    matches!(
        p.extension().and_then(|e| e.to_str()).map(str::to_ascii_lowercase).as_deref(),
        Some("jpg" | "jpeg")
    )
}

fn mb(bytes: usize) -> f64 {
    bytes as f64 / 1024.0 / 1024.0
}
