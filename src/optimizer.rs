use std::fs;
use std::io::Cursor;
use std::path::Path;
use std::sync::LazyLock;

use image::{
    DynamicImage, ImageDecoder, ImageFormat, ImageReader, RgbImage, imageops::FilterType,
};
use img_parts::Bytes;
use mozjpeg_rs::{Preset, QuantTableIdx, Subsampling};
use jpeg_encoder::{
    ChromaSubsamplingMethod, ColorType, Encoder, QuantizationTableType, SamplingFactor,
};
use rayon::prelude::*;
use ssimulacra2::LinearRgb;

use crate::metric::ReferenceTile;
use thiserror::Error;

use crate::metadata::{JpegMetadata, apply_orientation, attach_metadata};

/// Perceptual quality presets.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum QualityPreset {
    /// Highest perceptual fidelity (SSIMULACRA2 >= 82.0).
    MaxQuality,
    /// Recommended balance of size and quality (SSIMULACRA2 >= 75.0).
    Balanced,
    /// Aggressive web/social savings with good visual quality (SSIMULACRA2 >= 68.0).
    WebCompact,
    /// User-defined target SSIMULACRA2 score (typically 55.0..=90.0).
    Custom(f64),
}

impl QualityPreset {
    /// Returns the minimum acceptable SSIMULACRA2 score for this preset.
    pub fn target_ssimulacra2(self) -> f64 {
        match self {
            Self::MaxQuality => 82.0,
            Self::Balanced => 75.0,
            Self::WebCompact => 68.0,
            Self::Custom(score) => score.clamp(30.0, 95.0),
        }
    }

    /// Human-readable label for UI and CLI output.
    pub fn label(self) -> &'static str {
        match self {
            Self::MaxQuality => "Max Quality (82)",
            Self::Balanced => "Balanced (75)",
            Self::WebCompact => "Web Compact (68)",
            Self::Custom(_) => "Custom",
        }
    }
}

/// Chroma subsampling mode used during JPEG encoding.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ChromaMode {
    /// Searches both 4:2:0 and 4:4:4 and keeps whichever meets the target with fewer bytes.
    Auto,
    /// Always uses 4:2:0 chroma subsampling for maximum size reduction.
    Yuv420,
    /// Always uses 4:4:4 (no chroma subsampling) for sharpest color edges.
    Yuv444,
}

/// JPEG encoder implementation.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum EncoderBackend {
    /// mozjpeg algorithms (trellis quantization, deringing) in pure Rust: smaller files,
    /// slower final encode.
    Mozjpeg,
    /// The simpler `jpeg-encoder` crate: faster, larger files.
    Classic,
}

impl EncoderBackend {
    pub fn label(self) -> &'static str {
        match self {
            Self::Mozjpeg => "mozjpeg",
            Self::Classic => "classic",
        }
    }
}

/// Quantization table family used by the encoder. All of them are scaled by the
/// JPEG quality the search picks; they differ in how bits are spread across frequencies.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum QuantTable {
    /// Annex K tables from the JPEG standard (what most encoders use).
    Standard,
    /// N. Robidoux's ImageMagick tables (also mozjpeg's default).
    ImageMagick,
    /// Tables tuned for MS-SSIM.
    MsSsim,
    /// Tables tuned for PSNR-HVS.
    PsnrHvs,
    /// Klein, Silverstein & Carney (1992), based on human vision.
    Klein,
    /// Watson, Taylor & Borthwick (1997) DCTune tables.
    DentalXRays,
    /// Ahumada, Watson & Peterson (1993) visual detection model.
    VisualDetection,
    /// Peterson, Ahumada & Watson (1993) improved detection model.
    ImprovedDetection,
}

impl QuantTable {
    pub const ALL: [QuantTable; 8] = [
        Self::Standard,
        Self::ImageMagick,
        Self::MsSsim,
        Self::PsnrHvs,
        Self::Klein,
        Self::DentalXRays,
        Self::VisualDetection,
        Self::ImprovedDetection,
    ];

    pub fn label(self) -> &'static str {
        match self {
            Self::Standard => "standard",
            Self::ImageMagick => "imagemagick",
            Self::MsSsim => "ms-ssim",
            Self::PsnrHvs => "psnr-hvs",
            Self::Klein => "klein",
            Self::DentalXRays => "dental-xrays",
            Self::VisualDetection => "visual-detection",
            Self::ImprovedDetection => "improved-detection",
        }
    }

    fn table_type(self) -> QuantizationTableType {
        match self {
            Self::Standard => QuantizationTableType::Default,
            Self::ImageMagick => QuantizationTableType::ImageMagick,
            Self::MsSsim => QuantizationTableType::CustomMsSsim,
            Self::PsnrHvs => QuantizationTableType::CustomPsnrHvs,
            Self::Klein => QuantizationTableType::KleinSilversteinCarney,
            Self::DentalXRays => QuantizationTableType::DentalXRays,
            Self::VisualDetection => QuantizationTableType::VisualDetectionModel,
            Self::ImprovedDetection => QuantizationTableType::ImprovedDetectionModel,
        }
    }

    fn mozjpeg_index(self) -> QuantTableIdx {
        match self {
            Self::Standard => QuantTableIdx::JpegAnnexK,
            Self::ImageMagick => QuantTableIdx::Robidoux,
            Self::MsSsim => QuantTableIdx::MssimTuned,
            Self::PsnrHvs => QuantTableIdx::PsnrHvsM,
            Self::Klein => QuantTableIdx::Klein,
            Self::DentalXRays => QuantTableIdx::Watson,
            Self::VisualDetection => QuantTableIdx::Ahumada,
            Self::ImprovedDetection => QuantTableIdx::Peterson,
        }
    }
}

/// Optimization options controlling perceptual search, resizing, and metadata.
#[derive(Clone, Debug)]
pub struct OptimizeOptions {
    pub preset: QualityPreset,
    pub min_quality: u8,
    pub max_quality: u8,
    pub max_dimension: Option<u32>,
    pub preserve_metadata: bool,
    pub progressive: bool,
    pub chroma: ChromaMode,
    pub encoder: EncoderBackend,
    pub quant_table: QuantTable,
    /// If true and input is already a JPEG that wasn't resized, keeps the original file
    /// whenever recompression does not yield a smaller file.
    pub keep_original_if_larger: bool,
}

impl Default for OptimizeOptions {
    fn default() -> Self {
        Self {
            preset: QualityPreset::Balanced,
            min_quality: 40,
            max_quality: 95,
            max_dimension: None,
            preserve_metadata: true,
            progressive: true,
            chroma: ChromaMode::Auto,
            // Measured on 12 camera photos at equal SSIMULACRA2: mozjpeg + Klein tables give
            // files ~21% smaller than jpeg-encoder with the standard tables.
            encoder: EncoderBackend::Mozjpeg,
            quant_table: QuantTable::Klein,
            keep_original_if_larger: true,
        }
    }
}

/// Errors produced during image loading, perceptual scoring, or encoding.
#[derive(Debug, Error)]
pub enum OptimizeError {
    #[error("No se pudo leer el archivo: {0}")]
    Io(#[from] std::io::Error),
    #[error("No se pudo decodificar la imagen: {0}")]
    Decode(#[from] image::ImageError),
    #[error("La imagen excede el límite JPEG de 65535 píxeles ({0}x{1})")]
    DimensionsTooLarge(u32, u32),
    #[error("Error al codificar JPEG: {0}")]
    Encode(#[from] jpeg_encoder::EncodingError),
    #[error("Error al codificar JPEG (mozjpeg): {0}")]
    EncodeMozjpeg(#[from] mozjpeg_rs::Error),
    #[error("Error en métrica perceptual SSIMULACRA2: {0}")]
    Perceptual(#[from] ssimulacra2::Ssimulacra2Error),
    #[error("Error al convertir espacio de color RGB lineal")]
    ColorConversion,
    #[error("Error al adjuntar metadatos JPEG: {0}")]
    Metadata(#[from] img_parts::Error),
}

/// Result of optimizing a single image buffer.
#[derive(Clone, Debug)]
pub struct OptimizedImage {
    pub bytes: Vec<u8>,
    pub original_size: usize,
    pub final_size: usize,
    pub width: u32,
    pub height: u32,
    pub chosen_quality: u8,
    pub ssimulacra2_score: Option<f64>,
    pub kept_original: bool,
    /// The original JPEG was repacked losslessly (same pixels, better entropy coding).
    /// Only set together with `kept_original`.
    pub lossless: bool,
    pub resized: bool,
}

impl OptimizedImage {
    /// Returns bytes saved (0 if kept original or larger).
    pub fn bytes_saved(&self) -> usize {
        self.original_size.saturating_sub(self.final_size)
    }

    /// Returns percentage size reduction in `0.0..=100.0`.
    pub fn savings_percent(&self) -> f64 {
        if self.original_size == 0 {
            return 0.0;
        }
        (self.original_size as f64 - self.final_size as f64) / self.original_size as f64 * 100.0
    }
}

/// Reads an image file from disk and optimizes it perceptually into JPEG bytes.
pub fn optimize_file(path: &Path, options: &OptimizeOptions) -> Result<OptimizedImage, OptimizeError> {
    let raw = fs::read(path)?;
    let guessed_format = image::guess_format(&raw).ok();
    optimize_bytes(&raw, guessed_format == Some(ImageFormat::Jpeg), options)
}

/// Optimizes an in-memory image (JPEG, PNG, WebP, TIFF, BMP) into a perceptual JPEG.
pub fn optimize_bytes(
    raw: &[u8],
    input_is_jpeg: bool,
    options: &OptimizeOptions,
) -> Result<OptimizedImage, OptimizeError> {
    let original_size = raw.len();
    let mut metadata = if input_is_jpeg {
        JpegMetadata::from_jpeg_bytes(raw)
    } else {
        JpegMetadata {
            orientation: 1,
            ..Default::default()
        }
    };

    let mut decoder = ImageReader::new(Cursor::new(raw))
        .with_guessed_format()?
        .into_decoder()?;
    if !input_is_jpeg {
        // PNG / WebP / TIFF can carry a color profile too: keep it so wide-gamut
        // (Display P3, Adobe RGB) images don't shift colors in the JPEG.
        if let Ok(Some(icc)) = decoder.icc_profile() {
            metadata.icc_profile = Some(Bytes::from(icc));
        }
    }
    let mut img = DynamicImage::from_decoder(decoder)?;
    if !options.preserve_metadata && metadata.orientation != 1 {
        img = apply_orientation(img, metadata.orientation);
    }

    let mut resized = false;
    if let Some(max_dim) = options.max_dimension.filter(|&d| d > 0) {
        let (w, h) = (img.width(), img.height());
        if w > max_dim || h > max_dim {
            img = img.resize(max_dim, max_dim, FilterType::Lanczos3);
            resized = true;
        }
    }

    let width = img.width();
    let height = img.height();
    if width > u16::MAX as u32 || height > u16::MAX as u32 {
        return Err(OptimizeError::DimensionsTooLarge(width, height));
    }

    let rgb8 = flatten_to_rgb8(img);
    let rgb_pixels = rgb8.as_raw();
    let w_u16 = width as u16;
    let h_u16 = height as u16;

    let min_q = options.min_quality.clamp(1, 100);
    let max_q = options.max_quality.clamp(min_q, 100);

    let (chosen_q, sampling, score) = if width < 8 || height < 8 {
        // SSIMULACRA2 requires images >= 8x8 pixels.
        let sampling = match options.chroma {
            ChromaMode::Yuv420 => SamplingFactor::F_2_2,
            ChromaMode::Auto | ChromaMode::Yuv444 => SamplingFactor::F_1_1,
        };
        (max_q, sampling, None)
    } else {
        let choice = find_optimal_quality(
            rgb_pixels,
            width as usize,
            height as usize,
            min_q,
            max_q,
            options.preset.target_ssimulacra2(),
            options.chroma,
            options.encoder,
            options.quant_table,
        )?;
        (choice.quality, choice.sampling, Some(choice.mean_score))
    };

    // Final high-efficiency pass with optimized Huffman tables and optional progressive scans.
    let mut final_bytes = encode_jpeg(
        rgb_pixels,
        w_u16,
        h_u16,
        chosen_q,
        Codec {
            backend: options.encoder,
            quant: options.quant_table,
            sampling,
        },
        Pass::Final {
            progressive: options.progressive,
        },
    )?;

    if options.preserve_metadata && !metadata.is_empty() {
        final_bytes = attach_metadata(final_bytes, &metadata)?;
    }

    if options.keep_original_if_larger && input_is_jpeg && !resized {
        // When recompressing barely helps (or hurts), a lossless repack of the original may
        // be as small while keeping every pixel. Only worth the work in that range.
        let repacked = if final_bytes.len() as f64 >= original_size as f64 * LOSSLESS_TRY_RATIO {
            lossless_repack(raw, options.progressive)
        } else {
            None
        };
        let lossless_wins = repacked.as_ref().is_some_and(|r| r.len() <= final_bytes.len());
        if lossless_wins || final_bytes.len() >= original_size {
            let (bytes, lossless) = match repacked {
                Some(r) => (r, true),
                None => (raw.to_vec(), false),
            };
            return Ok(OptimizedImage {
                final_size: bytes.len(),
                bytes,
                original_size,
                width,
                height,
                chosen_quality: chosen_q,
                ssimulacra2_score: score,
                kept_original: true,
                lossless,
                resized,
            });
        }
    }

    let final_size = final_bytes.len();
    Ok(OptimizedImage {
        bytes: final_bytes,
        original_size,
        final_size,
        width,
        height,
        chosen_quality: chosen_q,
        ssimulacra2_score: score,
        kept_original: false,
        lossless: false,
        resized,
    })
}

/// Lossy results above this fraction of the original also try a lossless repack.
const LOSSLESS_TRY_RATIO: f64 = 0.85;

/// The smallest lossless rewrite of a JPEG: the same DCT coefficients and segments with
/// better entropy coding. Two candidates: `tzim` (baseline inputs, optimal Huffman tables,
/// verified by comparing coefficients and decoding both files) and mozjpeg's coefficient
/// transcode (any input, including progressive; progressive output with optimized scans
/// when `progressive` is on). The mozjpeg result is used only if an independent decoder
/// gives exactly the same pixels as the original. `None` when nothing is gained.
fn lossless_repack(raw: &[u8], progressive: bool) -> Option<Vec<u8>> {
    let tzim = tzim_repack(raw);
    let transcoded = crate::lossless::transcode(raw, progressive)
        .filter(|t| t.len() < tzim.as_ref().map_or(raw.len(), Vec::len))
        .filter(|t| same_pixels(raw, t));
    let best = transcoded.or(tzim)?;
    (best.len() < raw.len()).then_some(best)
}

/// True when both JPEGs decode to identical pixels (checked with `zune-jpeg`, not libjpeg).
fn same_pixels(a: &[u8], b: &[u8]) -> bool {
    let decode = |bytes: &[u8]| image::load_from_memory_with_format(bytes, ImageFormat::Jpeg).ok();
    match (decode(a), decode(b)) {
        (Some(a), Some(b)) => a.color() == b.color() && a.as_bytes() == b.as_bytes(),
        _ => false,
    }
}

fn tzim_repack(raw: &[u8]) -> Option<Vec<u8>> {
    use tzim::formats::{Allow, Cand, Options, jpeg};

    let options = Options {
        zopfli: false,
        // Metadata (EXIF orientation included) must survive as-is.
        strip_metadata: false,
        max_pixels: u64::MAX,
        max_uncompressed: u64::MAX,
        max_ratio: u64::MAX,
        nested: false,
        max_depth: 0,
        depth: 0,
        fits_tile: false,
        allow: Allow {
            png: false,
            gzip: false,
            zip: false,
            ico: false,
            jpeg: true,
            tiff: false,
            zlib: false,
            fits: false,
            flac: false,
            pdf: false,
        },
    };
    let mut out = Vec::new();
    match jpeg::optimize(raw, &mut out, &options) {
        Ok(Cand::Written(_)) => {}
        _ => return None,
    }
    jpeg::verify(raw, &out, &options).ok()?;
    Some(out)
}

/// Converts any decoded image to 8-bit RGB. Images with an alpha channel are composited
/// over a white background (JPEG has no transparency; dropping alpha would expose
/// whatever color sits under transparent pixels, usually black).
fn flatten_to_rgb8(img: DynamicImage) -> RgbImage {
    if !img.color().has_alpha() {
        return img.into_rgb8();
    }

    let rgba = img.into_rgba8();
    let (w, h) = rgba.dimensions();
    let mut out = Vec::with_capacity(w as usize * h as usize * 3);
    for px in rgba.as_raw().chunks_exact(4) {
        let a = px[3] as u32;
        let inv = 255 - a;
        for &c in &px[..3] {
            // Round-to-nearest of (c * a + 255 * (255 - a)) / 255.
            out.push(((c as u32 * a + 255 * inv + 127) / 255) as u8);
        }
    }
    RgbImage::from_raw(w, h, out).expect("buffer size matches dimensions")
}

/// A region of the source image used for perceptual evaluation, pre-extracted so each
/// candidate quality only encodes the region instead of the whole photo.
struct EvalCrop {
    rgb: Vec<u8>,
    width: u16,
    height: u16,
    reference: ReferenceTile,
}

/// Outcome of the perceptual quality search.
#[derive(Clone, Copy, Debug)]
struct QualityChoice {
    quality: u8,
    sampling: SamplingFactor,
    /// Pooled score the search compares with the target (20th percentile of the tiles).
    score: f64,
    /// Mean over the tiles: the estimate of the whole image's quality that gets reported.
    mean_score: f64,
    /// Total encoded bytes of the evaluation crops; used to compare chroma modes.
    crop_bytes: usize,
    met_target: bool,
}

/// Finds the lowest JPEG quality whose output satisfies `SSIMULACRA2 >= target_score`.
/// In `Auto` chroma mode both 4:2:0 and 4:4:4 are searched and the one producing fewer
/// bytes (while meeting the target) wins, avoiding the score discontinuity of switching
/// subsampling at a fixed quality.
fn find_optimal_quality(
    source_rgb: &[u8],
    width: usize,
    height: usize,
    min_q: u8,
    max_q: u8,
    target_score: f64,
    chroma: ChromaMode,
    backend: EncoderBackend,
    quant: QuantTable,
) -> Result<QualityChoice, OptimizeError> {
    let regions = select_eval_regions(width, height);
    let crops = regions
        .iter()
        .map(|&(x0, y0, cw, ch)| extract_crop(source_rgb, width, x0, y0, cw, ch))
        .collect::<Result<Vec<_>, _>>()?;
    // Tiles are pooled at their 20th percentile, which runs above the whole image's mean;
    // the offset brings the mean back in line with the requested target.
    let target_score = if crops.len() > 1 {
        target_score - TILE_TARGET_OFFSET
    } else {
        target_score
    };

    let codec_for = |sampling| Codec {
        backend,
        quant,
        sampling,
    };

    // Two stages: a full search on a spread-out subset of the tiles lands close to the
    // answer cheaply, then all tiles confirm it in a narrow window around that quality.
    let coarse: Vec<&EvalCrop> = if crops.len() > COARSE_TILES {
        let step = crops.len() / COARSE_TILES;
        crops.iter().step_by(step).take(COARSE_TILES).collect()
    } else {
        crops.iter().collect()
    };
    let all: Vec<&EvalCrop> = crops.iter().collect();
    let two_stage = coarse.len() < all.len();

    // Coarse estimate, then confirmation with every tile around it.
    let refine = |estimate: QualityChoice, sampling| -> Result<QualityChoice, OptimizeError> {
        if two_stage {
            refine_quality(&all, estimate, min_q, max_q, target_score, codec_for(sampling))
        } else {
            Ok(estimate)
        }
    };
    let coarse_search =
        |sampling| search_quality(&coarse, min_q, max_q, target_score, codec_for(sampling));

    match chroma {
        ChromaMode::Yuv420 => refine(coarse_search(SamplingFactor::F_2_2)?, SamplingFactor::F_2_2),
        ChromaMode::Yuv444 => refine(coarse_search(SamplingFactor::F_1_1)?, SamplingFactor::F_1_1),
        ChromaMode::Auto => {
            let (sub, full) = rayon::join(
                || coarse_search(SamplingFactor::F_2_2),
                || coarse_search(SamplingFactor::F_1_1),
            );
            let (sub, full) = (sub?, full?);
            let sample = size_sample(source_rgb, width, height);
            let sizes = |sub: &QualityChoice, full: &QualityChoice| -> Result<(usize, usize), OptimizeError> {
                Ok(match &sample {
                    Some(sample) => (
                        sample.encoded_len(sub.quality, codec_for(sub.sampling))?,
                        sample.encoded_len(full.quality, codec_for(full.sampling))?,
                    ),
                    None => (sub.crop_bytes, full.crop_bytes),
                })
            };

            // When the coarse estimates already show one subsampling clearly smaller, only that
            // one is confirmed with every tile. Across the test photos the coarse size ratio
            // moved at most ~6 % after refining, well inside this margin.
            if two_stage && sub.met_target && full.met_target {
                let (sub_bytes, full_bytes) = sizes(&sub, &full)?;
                let ratio = full_bytes as f64 / sub_bytes.max(1) as f64;
                if ratio >= CHROMA_PRUNE_RATIO {
                    return refine(sub, SamplingFactor::F_2_2);
                }
                if ratio <= 1.0 / CHROMA_PRUNE_RATIO {
                    return refine(full, SamplingFactor::F_1_1);
                }
            }

            let (sub, full) = rayon::join(
                || refine(sub, SamplingFactor::F_2_2),
                || refine(full, SamplingFactor::F_1_1),
            );
            let (sub, full) = (sub?, full?);
            Ok(match (sub.met_target, full.met_target) {
                (true, true) => {
                    // The evaluation tiles weigh detailed areas heavily, where 4:4:4 costs
                    // relatively little; compare sizes on a sample of the whole frame instead.
                    let (sub_bytes, full_bytes) = sizes(&sub, &full)?;
                    if full_bytes < sub_bytes { full } else { sub }
                }
                (true, false) => sub,
                (false, true) => full,
                (false, false) => {
                    if full.score > sub.score {
                        full
                    } else {
                        sub
                    }
                }
            })
        }
    }
}

/// Auto chroma skips confirming a subsampling whose coarse estimate is this much larger.
const CHROMA_PRUNE_RATIO: f64 = 1.15;

/// Number of tiles used for the first, approximate search.
const COARSE_TILES: usize = 6;
/// Half-width of the quality window the full set of tiles checks around the first estimate.
const REFINE_WINDOW: u8 = 4;

/// Confirms the coarse estimate with every tile: searches a small window around it and only
/// widens to the rest of the range when the answer lies at the window's edge.
fn refine_quality(
    crops: &[&EvalCrop],
    estimate: QualityChoice,
    min_q: u8,
    max_q: u8,
    target_score: f64,
    codec: Codec,
) -> Result<QualityChoice, OptimizeError> {
    let lo = estimate.quality.saturating_sub(REFINE_WINDOW).max(min_q);
    let hi = estimate.quality.saturating_add(REFINE_WINDOW).min(max_q);
    let window = search_quality(crops, lo, hi, target_score, codec)?;
    if window.met_target {
        if window.quality == lo && lo > min_q {
            // Even the bottom of the window passes: a lower quality might too.
            let below = search_quality(crops, min_q, lo - 1, target_score, codec)?;
            if below.met_target {
                return Ok(below);
            }
        }
        return Ok(window);
    }
    if hi < max_q {
        // Nothing in the window passes: the answer is above it (or nothing passes at all).
        return search_quality(crops, hi + 1, max_q, target_score, codec);
    }
    Ok(window)
}

/// Binary search over `[min_q..=max_q]` for one sampling factor.
fn search_quality(
    crops: &[&EvalCrop],
    min_q: u8,
    max_q: u8,
    target_score: f64,
    codec: Codec,
) -> Result<QualityChoice, OptimizeError> {
    let sampling = codec.sampling;
    let mut low = min_q;
    let mut high = max_q;
    let mut best: Option<QualityChoice> = None;
    let mut at_max: Option<QualityChoice> = None;

    while low <= high {
        let mid = low + (high - low) / 2;
        let (score, mean_score, crop_bytes) = evaluate_candidate(crops, mid, codec)?;
        let choice = QualityChoice {
            quality: mid,
            sampling,
            score,
            mean_score,
            crop_bytes,
            met_target: score >= target_score,
        };
        if mid == max_q {
            at_max = Some(choice);
        }
        if choice.met_target {
            best = Some(choice);
            if mid == low {
                break;
            }
            high = mid - 1;
        } else {
            if mid == high {
                break;
            }
            low = mid + 1;
        }
    }

    if let Some(choice) = best {
        return Ok(choice);
    }

    // Even max_q fell below target_score; use max_q (already measured by the search).
    match at_max {
        Some(choice) => Ok(choice),
        None => {
            let (score, mean_score, crop_bytes) = evaluate_candidate(crops, max_q, codec)?;
            Ok(QualityChoice {
                quality: max_q,
                sampling,
                score,
                mean_score,
                crop_bytes,
                met_target: false,
            })
        }
    }
}

/// Encodes and decodes every evaluation tile at `quality`, returning the pooled
/// SSIMULACRA2 score (20th percentile), the mean score and the total encoded size.
fn evaluate_candidate(
    crops: &[&EvalCrop],
    quality: u8,
    codec: Codec,
) -> Result<(f64, f64, usize), OptimizeError> {
    let results = crops
        .par_iter()
        .map(|crop| -> Result<(f64, usize), OptimizeError> {
            let bytes = encode_jpeg(
                &crop.rgb,
                crop.width,
                crop.height,
                quality,
                codec,
                Pass::Eval,
            )?;
            let decoded = image::load_from_memory_with_format(&bytes, ImageFormat::Jpeg)?;
            let decoded_rgb = decoded.into_rgb8();
            let candidate = rgb_to_linear(
                decoded_rgb.as_raw(),
                crop.width as usize,
                crop.height as usize,
            )?;
            let score = crop.reference.score(candidate);
            Ok((score, bytes.len()))
        })
        .collect::<Result<Vec<_>, _>>()?;

    let mut scores: Vec<f64> = results.iter().map(|r| r.0).collect();
    scores.sort_by(f64::total_cmp);
    // The 20th percentile ignores one or two outlier tiles (the plain minimum made every
    // photo pay for its single hardest tile) while still guarding the weaker areas.
    // The weakest tile may sit at most WORST_TILE_MARGIN below the target, so a photo with
    // one large delicate area (smooth, grainy bokeh) isn't left with a visibly worse zone.
    let pooled = scores[scores.len() / 5].min(scores[0] + WORST_TILE_MARGIN);
    let mean = scores.iter().sum::<f64>() / scores.len() as f64;
    let total_bytes = results.iter().map(|r| r.1).sum();
    Ok((pooled, mean, total_bytes))
}

/// A mosaic of small tiles taken on a uniform grid over the whole image, used to estimate
/// how settings compare in size for the full frame.
struct SizeSample {
    rgb: Vec<u8>,
    side: usize,
}

impl SizeSample {
    fn encoded_len(&self, quality: u8, codec: Codec) -> Result<usize, OptimizeError> {
        let side = self.side as u16;
        Ok(encode_jpeg(&self.rgb, side, side, quality, codec, Pass::Eval)?.len())
    }
}

/// Builds an 8x8 mosaic of 64 px tiles (aligned to the 16 px MCU grid). `None` for images
/// small enough to be evaluated at full frame, where the crop sizes are already exact.
fn size_sample(rgb: &[u8], width: usize, height: usize) -> Option<SizeSample> {
    const TILES: usize = 8;
    const TILE: usize = 64;
    if is_full_frame_eval(width, height) {
        return None;
    }
    let side = TILES * TILE;
    let mut out = vec![0u8; side * side * 3];
    for ty in 0..TILES {
        let y0 = (ty * (height - TILE) / (TILES - 1)) / 16 * 16;
        for tx in 0..TILES {
            let x0 = (tx * (width - TILE) / (TILES - 1)) / 16 * 16;
            for row in 0..TILE {
                let src = ((y0 + row) * width + x0) * 3;
                let dst = ((ty * TILE + row) * side + tx * TILE) * 3;
                out[dst..dst + TILE * 3].copy_from_slice(&rgb[src..src + TILE * 3]);
            }
        }
    }
    Some(SizeSample { rgb: out, side })
}

/// Images up to this many pixels are evaluated whole instead of on tiles.
const FULL_FRAME_PIXEL_LIMIT: usize = 1024 * 1024;

/// Side of the square evaluation tiles. 512 px because SSIMULACRA2 is multi-scale and
/// 256 px tiles under-weighted large-scale errors.
const CROP_SIZE: usize = 512;

/// Tile grid over the long and short side of the image (24 tiles).
const GRID_LONG: usize = 6;
const GRID_SHORT: usize = 4;

/// Subtracted from the target when pooling tiles at their 20th percentile. Measured on 12
/// camera photos (61 MP): with this offset the whole-frame SSIMULACRA2 averages ~75.6 for a
/// target of 75, every photo lands at 74 or above, and sizes match the previous 5-crop
/// evaluation (which left half of the photos below 75 and its worst area at 65.8).
const TILE_TARGET_OFFSET: f64 = 1.5;

/// How far below the target the single weakest tile may fall. Measured on 12 camera photos
/// and 37 mixed images (game captures, anime frames, phone and web photos) at "Uso general":
/// the camera photos don't change at all; the mixed set grows 9 % (20.8 → 22.7 MB) and its
/// worst area improves from 61.6 to 67.2 (a 64 MP sunset with large blurred, grainy areas).
const WORST_TILE_MARGIN: f64 = 6.0;

fn is_full_frame_eval(width: usize, height: usize) -> bool {
    width * height <= FULL_FRAME_PIXEL_LIMIT || width <= CROP_SIZE || height <= CROP_SIZE
}

/// Chooses evaluation regions. Small images are evaluated at full frame. Larger photos are
/// evaluated on a 6x4 grid (4x6 for portraits) of 512x512 tiles spread evenly over the whole
/// frame, aligned to the 16 px JPEG MCU grid so each tile encodes with the same block layout
/// as the full image.
/// Pixels the quality search evaluates for an image of this size (the sum of its tiles).
/// Each one keeps a precomputed SSIMULACRA2 reference of ~48 bytes per pixel while the
/// search runs, which is most of a small photo's memory use.
pub fn evaluation_pixels(width: usize, height: usize) -> u64 {
    if width < 8 || height < 8 {
        return 0;
    }
    select_eval_regions(width, height)
        .iter()
        .map(|&(_, _, w, h)| (w * h) as u64)
        .sum()
}

fn select_eval_regions(width: usize, height: usize) -> Vec<(usize, usize, usize, usize)> {
    const ALIGN: usize = 16;

    if is_full_frame_eval(width, height) {
        return vec![(0, 0, width, height)];
    }

    let (cols, rows) = if width >= height {
        (GRID_LONG, GRID_SHORT)
    } else {
        (GRID_SHORT, GRID_LONG)
    };
    let max_x = width - CROP_SIZE;
    let max_y = height - CROP_SIZE;
    let align = |v: usize| v / ALIGN * ALIGN;

    let mut tiles = Vec::with_capacity(cols * rows);
    for gy in 0..rows {
        for gx in 0..cols {
            let tile = (
                align(gx * max_x / (cols - 1)),
                align(gy * max_y / (rows - 1)),
                CROP_SIZE,
                CROP_SIZE,
            );
            // Images just above the limit make neighboring tiles coincide.
            if !tiles.contains(&tile) {
                tiles.push(tile);
            }
        }
    }
    tiles
}

fn extract_crop(
    rgb: &[u8],
    full_width: usize,
    x0: usize,
    y0: usize,
    crop_width: usize,
    crop_height: usize,
) -> Result<EvalCrop, OptimizeError> {
    let mut crop = Vec::with_capacity(crop_width * crop_height * 3);
    for y in y0..y0 + crop_height {
        let row_start = (y * full_width + x0) * 3;
        crop.extend_from_slice(&rgb[row_start..row_start + crop_width * 3]);
    }
    let reference = ReferenceTile::new(rgb_to_linear(&crop, crop_width, crop_height)?);
    Ok(EvalCrop {
        rgb: crop,
        width: crop_width as u16,
        height: crop_height as u16,
        reference,
    })
}

/// Encoder, quantization tables and chroma subsampling: everything that changes the
/// decoded pixels, so evaluation crops and the final image use the same settings.
#[derive(Clone, Copy, Debug)]
struct Codec {
    backend: EncoderBackend,
    quant: QuantTable,
    sampling: SamplingFactor,
}

/// Evaluation encodes only need the pixels right; the final encode also squeezes the
/// entropy coding (optimized Huffman tables, progressive scans), which is lossless.
#[derive(Clone, Copy, Debug)]
enum Pass {
    Eval,
    Final { progressive: bool },
}

fn encode_jpeg(
    rgb: &[u8],
    width: u16,
    height: u16,
    quality: u8,
    codec: Codec,
    pass: Pass,
) -> Result<Vec<u8>, OptimizeError> {
    match codec.backend {
        EncoderBackend::Classic => {
            let (progressive, optimize_huffman) = match pass {
                Pass::Eval => (false, false),
                Pass::Final { progressive } => (progressive, true),
            };
            let mut out = Vec::with_capacity((width as usize * height as usize) / 2);
            let mut encoder = Encoder::new(&mut out, quality);
            encoder.set_chroma_subsampling_method(ChromaSubsamplingMethod::Average);
            encoder.set_progressive(progressive);
            encoder.set_optimized_huffman_tables(optimize_huffman);
            encoder.set_sampling_factor(codec.sampling);
            let table = codec.quant.table_type();
            encoder.set_quantization_tables(table.clone(), table);
            encoder.encode(rgb, width, height, ColorType::Rgb)?;
            Ok(out)
        }
        EncoderBackend::Mozjpeg => {
            // Trellis quantization and deringing are on in every preset used here, so
            // evaluation and final encodes decode to (nearly) the same pixels.
            let preset = match pass {
                Pass::Eval | Pass::Final { progressive: false } => Preset::BaselineBalanced,
                Pass::Final { progressive: true } => Preset::ProgressiveBalanced,
            };
            let subsampling = if codec.sampling == SamplingFactor::F_2_2 {
                Subsampling::S420
            } else {
                Subsampling::S444
            };
            let index = codec.quant.mozjpeg_index();
            Ok(mozjpeg_rs::Encoder::new(preset)
                .quality(quality)
                .subsampling(subsampling)
                .quant_tables(index)
                .custom_chroma_qtable(chroma_table(index, quality))
                .encode_rgb(rgb, width as u32, height as u32)?)
        }
    }
}

/// Quality points the chroma table gets above the luma table (mozjpeg backend). SSIMULACRA2
/// weighs color errors heavily: on 12 camera photos at equal whole-frame score, +5 gave 1.6 %
/// smaller files than equal qualities (+3 and +7 slightly less; lowering chroma quality cost
/// more in the weakest areas than it saved).
const CHROMA_QUALITY_BOOST: u8 = 5;

/// Chroma base table pre-scaled so that, after the encoder's own scaling at `quality`, it
/// equals the table's chroma at `quality + CHROMA_QUALITY_BOOST`.
fn chroma_table(idx: mozjpeg_rs::QuantTableIdx, quality: u8) -> [u16; mozjpeg_rs::DCTSIZE2] {
    use mozjpeg_rs::quant::{get_chrominance_quant_table, quality_to_scale_factor};
    let base = get_chrominance_quant_table(idx);
    let luma_scale = quality_to_scale_factor(quality).max(1) as f64;
    let boosted = quality.saturating_add(CHROMA_QUALITY_BOOST).min(100);
    let chroma_scale = quality_to_scale_factor(boosted) as f64;
    let ratio = chroma_scale / luma_scale;
    std::array::from_fn(|i| ((base[i] as f64 * ratio).round() as u16).max(1))
}

static SRGB_TO_LINEAR_LUT: LazyLock<[f32; 256]> = LazyLock::new(|| {
    std::array::from_fn(|i| {
        let c = i as f32 / 255.0;
        if c <= 0.04045 {
            c / 12.92
        } else {
            ((c + 0.055) / 1.055).powf(2.4)
        }
    })
});

fn rgb_to_linear(rgb: &[u8], width: usize, height: usize) -> Result<LinearRgb, OptimizeError> {
    let lut = &*SRGB_TO_LINEAR_LUT;
    let floats = rgb
        .chunks_exact(3)
        .map(|px| [lut[px[0] as usize], lut[px[1] as usize], lut[px[2] as usize]])
        .collect();
    LinearRgb::new(floats, width, height).map_err(|_| OptimizeError::ColorConversion)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn synthetic_rgb(width: u32, height: u32) -> Vec<u8> {
        let mut rgb = Vec::with_capacity((width * height * 3) as usize);
        for y in 0..height {
            for x in 0..width {
                let r = ((x * 255) / width.max(1)) as u8;
                let g = ((y * 255) / height.max(1)) as u8;
                let b = (((x ^ y) * 3) & 0xFF) as u8;
                rgb.push(r);
                rgb.push(g);
                rgb.push(b);
            }
        }
        rgb
    }

    fn synthetic_photo_bytes(width: u32, height: u32, quality: u8) -> Vec<u8> {
        encode_jpeg(
            &synthetic_rgb(width, height),
            width as u16,
            height as u16,
            quality,
            Codec {
                backend: EncoderBackend::Classic,
                quant: QuantTable::Standard,
                sampling: SamplingFactor::F_1_1,
            },
            Pass::Eval,
        )
        .unwrap()
    }

    #[test]
    fn compresses_high_quality_jpeg_below_original_size() {
        let raw = synthetic_photo_bytes(256, 256, 98);
        let opts = OptimizeOptions {
            preset: QualityPreset::Balanced,
            ..Default::default()
        };

        let result = optimize_bytes(&raw, true, &opts).unwrap();
        assert!(!result.kept_original);
        assert!(result.final_size < result.original_size);
        assert!(result.chosen_quality < 98);
        assert!(result.ssimulacra2_score.unwrap() >= 75.0);
    }

    #[test]
    fn keeps_original_when_already_heavily_compressed() {
        let raw = synthetic_photo_bytes(256, 256, 30);
        let opts = OptimizeOptions {
            preset: QualityPreset::MaxQuality,
            min_quality: 75,
            max_quality: 95,
            keep_original_if_larger: true,
            // A q30 4:4:4 source cannot be shrunk with 4:2:0 at q>=75 while staying >= 82.
            chroma: ChromaMode::Yuv420,
            ..Default::default()
        };

        let result = optimize_bytes(&raw, true, &opts).unwrap();
        assert!(result.kept_original);
        // The source was written without optimized Huffman tables, so it gets repacked
        // losslessly: smaller, with exactly the same decoded pixels.
        assert!(result.lossless);
        assert!(result.final_size < result.original_size);
        let before = image::load_from_memory(&raw).unwrap().into_rgb8();
        let after = image::load_from_memory(&result.bytes).unwrap().into_rgb8();
        assert_eq!(before.as_raw(), after.as_raw());
    }

    #[test]
    fn keeps_original_bytes_when_lossless_repack_is_disabled_by_options() {
        let raw = synthetic_photo_bytes(256, 256, 30);
        let opts = OptimizeOptions {
            preset: QualityPreset::MaxQuality,
            min_quality: 75,
            max_quality: 95,
            keep_original_if_larger: false,
            chroma: ChromaMode::Yuv420,
            ..Default::default()
        };
        let result = optimize_bytes(&raw, true, &opts).unwrap();
        assert!(!result.kept_original && !result.lossless);
    }

    #[test]
    fn both_encoders_meet_target_and_mozjpeg_is_smaller() {
        let raw = synthetic_photo_bytes(640, 480, 98);
        let run = |encoder| {
            let opts = OptimizeOptions {
                encoder,
                ..Default::default()
            };
            optimize_bytes(&raw, true, &opts).unwrap()
        };
        let classic = run(EncoderBackend::Classic);
        let mozjpeg = run(EncoderBackend::Mozjpeg);
        for r in [&classic, &mozjpeg] {
            assert!(!r.kept_original);
            assert!(r.ssimulacra2_score.unwrap() >= 75.0);
            image::load_from_memory(&r.bytes).unwrap();
        }
        assert!(mozjpeg.final_size < classic.final_size);
    }

    #[test]
    fn respects_max_dimension_resize() {
        let raw = synthetic_photo_bytes(320, 160, 95);
        let opts = OptimizeOptions {
            max_dimension: Some(160),
            ..Default::default()
        };

        let result = optimize_bytes(&raw, true, &opts).unwrap();
        assert!(result.resized);
        assert_eq!(result.width, 160);
        assert_eq!(result.height, 80);
    }

    #[test]
    fn large_image_uses_aligned_tiles_and_meets_target() {
        let (w, h) = (1200u32, 900u32);
        let regions = select_eval_regions(w as usize, h as usize);
        assert!(regions.len() >= 2 && regions.len() <= 24);
        for &(x0, y0, cw, ch) in &regions {
            assert_eq!(x0 % 16, 0);
            assert_eq!(y0 % 16, 0);
            assert!(x0 + cw <= w as usize && y0 + ch <= h as usize);
        }

        let raw = synthetic_photo_bytes(w, h, 97);
        let result = optimize_bytes(&raw, true, &OptimizeOptions::default()).unwrap();
        assert!(result.final_size < result.original_size);
        assert!(result.ssimulacra2_score.unwrap() >= 75.0);
    }

    #[test]
    fn tile_grid_covers_the_frame_and_follows_orientation() {
        let landscape = select_eval_regions(6000, 4000);
        let portrait = select_eval_regions(4000, 6000);
        assert_eq!(landscape.len(), 24);
        assert_eq!(portrait.len(), 24);
        let distinct = |regions: &[(usize, usize, usize, usize)], pick: fn(&(usize, usize, usize, usize)) -> usize| {
            let mut v: Vec<usize> = regions.iter().map(pick).collect();
            v.sort();
            v.dedup();
            v.len()
        };
        assert_eq!(distinct(&landscape, |r| r.0), 6);
        assert_eq!(distinct(&landscape, |r| r.1), 4);
        assert_eq!(distinct(&portrait, |r| r.0), 4);
        assert_eq!(distinct(&portrait, |r| r.1), 6);
        // Corners are covered: first tile at the origin, last one touching the far edges.
        let last = landscape.last().unwrap();
        assert_eq!((landscape[0].0, landscape[0].1), (0, 0));
        assert!(last.0 + last.2 > 6000 - 16 && last.1 + last.3 > 4000 - 16);
        // Full-frame evaluation for small images.
        assert_eq!(select_eval_regions(1000, 800), vec![(0, 0, 1000, 800)]);
    }

    #[test]
    fn auto_chroma_meets_target_and_beats_or_matches_fixed_modes() {
        let raw = synthetic_photo_bytes(640, 480, 97);
        let size_for = |chroma| {
            let opts = OptimizeOptions {
                chroma,
                keep_original_if_larger: false,
                ..Default::default()
            };
            optimize_bytes(&raw, true, &opts).unwrap()
        };
        let auto = size_for(ChromaMode::Auto);
        let sub = size_for(ChromaMode::Yuv420);
        let full = size_for(ChromaMode::Yuv444);
        assert!(auto.ssimulacra2_score.unwrap() >= 75.0);
        // Auto picks by crop-size proxy; allow a small tolerance against the best fixed mode.
        let best = sub.final_size.min(full.final_size) as f64;
        assert!(auto.final_size as f64 <= best * 1.05);
    }

    #[test]
    fn chroma_table_matches_the_boosted_quality() {
        use mozjpeg_rs::quant::{get_chrominance_quant_table, quality_to_scale_factor};
        let idx = QuantTable::Klein.mozjpeg_index();
        let base = get_chrominance_quant_table(idx);
        for quality in [40u8, 60, 80, 90] {
            let table = chroma_table(idx, quality);
            let luma_scale = quality_to_scale_factor(quality) as f64;
            let boosted = quality_to_scale_factor(quality + CHROMA_QUALITY_BOOST) as f64;
            for i in 0..64 {
                // After the encoder scales by `quality`, the table equals the base table
                // scaled by the boosted quality (up to rounding).
                let effective = table[i] as f64 * luma_scale / 100.0;
                let wanted = base[i] as f64 * boosted / 100.0;
                assert!((effective - wanted).abs() <= luma_scale / 100.0 + 0.5, "q={quality} i={i}");
            }
        }
        // Near the top the boost is capped at quality 100, the finest table.
        // The encoder scales a table entry `t` at quality 99 to max(1, (t * 2 + 50) / 100).
        let scale_99 = quality_to_scale_factor(99);
        let top = chroma_table(idx, 99);
        assert!(top.iter().all(|&t| ((t as u32 * scale_99 + 50) / 100).max(1) == 1));
    }

    #[test]
    fn transparent_png_is_flattened_on_white() {
        // Fully transparent pixels whose RGB is black must come out white, not black.
        let rgba = image::RgbaImage::from_pixel(64, 64, image::Rgba([0, 0, 0, 0]));
        let mut png = Vec::new();
        DynamicImage::ImageRgba8(rgba)
            .write_to(&mut std::io::Cursor::new(&mut png), ImageFormat::Png)
            .unwrap();

        let result = optimize_bytes(&png, false, &OptimizeOptions::default()).unwrap();
        let decoded = image::load_from_memory(&result.bytes).unwrap().into_rgb8();
        let px = decoded.get_pixel(32, 32);
        assert!(px.0.iter().all(|&c| c >= 250), "expected white, got {px:?}");
    }

    #[test]
    fn png_icc_profile_is_carried_into_jpeg() {
        use image::ImageEncoder;
        use image::codecs::png::PngEncoder;

        let fake_icc: Vec<u8> = (0..=255u8).cycle().take(600).collect();
        let rgb = synthetic_rgb(64, 64);
        let mut png = Vec::new();
        let mut encoder = PngEncoder::new(&mut png);
        encoder.set_icc_profile(fake_icc.clone()).unwrap();
        encoder
            .write_image(&rgb, 64, 64, image::ExtendedColorType::Rgb8)
            .unwrap();

        let result = optimize_bytes(&png, false, &OptimizeOptions::default()).unwrap();
        let jpeg = img_parts::jpeg::Jpeg::from_bytes(Bytes::from(result.bytes)).unwrap();
        use img_parts::ImageICC;
        assert_eq!(jpeg.icc_profile().as_deref(), Some(fake_icc.as_slice()));

        // Stripping metadata drops it.
        let opts = OptimizeOptions {
            preserve_metadata: false,
            ..Default::default()
        };
        let result = optimize_bytes(&png, false, &opts).unwrap();
        let jpeg = img_parts::jpeg::Jpeg::from_bytes(Bytes::from(result.bytes)).unwrap();
        assert!(jpeg.icc_profile().is_none());
    }

    #[test]
    fn half_transparent_pixel_blends_with_white() {
        let img = DynamicImage::ImageRgba8(image::RgbaImage::from_pixel(
            1,
            1,
            image::Rgba([0, 0, 0, 128]),
        ));
        let rgb = flatten_to_rgb8(img);
        assert_eq!(rgb.get_pixel(0, 0).0, [127, 127, 127]);
    }
}

