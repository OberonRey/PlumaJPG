use std::path::PathBuf;
use std::sync::Mutex;
use std::time::Instant;

use clap::{Parser, ValueEnum};

use crate::batch::{
    FileStatus, OutputMode, collect_input_files, format_bytes, prepare_jobs, run_batch,
};
use crate::optimizer::{ChromaMode, EncoderBackend, OptimizeOptions, QualityPreset};

#[derive(Clone, Copy, Debug, ValueEnum)]
pub enum PresetArg {
    Max,
    Balanced,
    Compact,
}

#[derive(Clone, Copy, Debug, ValueEnum)]
pub enum ChromaArg {
    Auto,
    Yuv420,
    Yuv444,
}

/// CLI parser for PlumaJPG perceptual JPEG optimizer.
#[derive(Parser, Debug)]
#[command(
    name = "plumajpg",
    version,
    about = "Optimizador perceptual de JPEG: fotos mucho más livianas con la misma calidad visual. Ejecuta sin argumentos para abrir la interfaz gráfica."
)]
pub struct Cli {
    /// Abre la interfaz gráfica (con RUTA, la abre con esas fotos ya cargadas)
    #[arg(long)]
    pub gui: bool,

    /// Archivos o carpetas a optimizar (JPEG, PNG, WebP, TIFF, BMP)
    #[arg(value_name = "RUTA")]
    pub inputs: Vec<PathBuf>,

    /// Preset perceptual: max (82), balanced (75), compact (68)
    #[arg(short, long, value_enum, default_value_t = PresetArg::Balanced)]
    pub preset: PresetArg,

    /// Umbral personalizado de SSIMULACRA2 (ej. 78.0); sobrescribe --preset
    #[arg(long)]
    pub target_ssim2: Option<f64>,

    /// Dimensión máxima del lado largo en píxeles (opcional, solo reduce si es mayor)
    #[arg(short = 'd', long)]
    pub max_dim: Option<u32>,

    /// Carpeta de salida (por defecto guarda con sufijo junto al original)
    #[arg(short, long)]
    pub output: Option<PathBuf>,

    /// Sufijo cuando no se usa --output ni --overwrite
    #[arg(long, default_value = "_opt")]
    pub suffix: String,

    /// Sobrescribe los archivos originales de forma atómica
    #[arg(long, conflicts_with = "output")]
    pub overwrite: bool,

    /// Elimina EXIF, perfil ICC y XMP (aplica orientación EXIF antes de limpiar)
    #[arg(long)]
    pub strip_metadata: bool,

    /// Desactiva codificación JPEG progresiva
    #[arg(long)]
    pub no_progressive: bool,

    /// Compresor rápido: unas 2 veces más veloz, archivos ~12% más grandes que mozjpeg
    #[arg(long)]
    pub fast: bool,

    /// Submuestreo de croma: auto, yuv420, yuv444
    #[arg(long, value_enum, default_value_t = ChromaArg::Auto)]
    pub chroma: ChromaArg,

    /// No explorar subcarpetas dentro de los directorios de entrada
    #[arg(long)]
    pub no_recursive: bool,

    /// Número de hilos paralelos (por defecto usa todos los núcleos)
    #[arg(short = 'j', long)]
    pub threads: Option<usize>,
}

/// Runs the CLI batch optimization workflow and returns an exit code.
pub fn run_cli(cli: Cli) -> i32 {
    let items = collect_input_files(&cli.inputs, !cli.no_recursive);
    if items.is_empty() {
        eprintln!("No se encontraron imágenes compatibles en las rutas indicadas.");
        return 1;
    }

    let preset = match cli.target_ssim2 {
        Some(score) => QualityPreset::Custom(score),
        None => match cli.preset {
            PresetArg::Max => QualityPreset::MaxQuality,
            PresetArg::Balanced => QualityPreset::Balanced,
            PresetArg::Compact => QualityPreset::WebCompact,
        },
    };

    let options = OptimizeOptions {
        preset,
        max_dimension: cli.max_dim,
        preserve_metadata: !cli.strip_metadata,
        progressive: !cli.no_progressive,
        encoder: if cli.fast {
            EncoderBackend::Classic
        } else {
            EncoderBackend::Mozjpeg
        },
        chroma: match cli.chroma {
            ChromaArg::Auto => ChromaMode::Auto,
            ChromaArg::Yuv420 => ChromaMode::Yuv420,
            ChromaArg::Yuv444 => ChromaMode::Yuv444,
        },
        ..Default::default()
    };

    let output_mode = if cli.overwrite {
        OutputMode::Overwrite
    } else if let Some(dir) = cli.output {
        OutputMode::Directory(dir)
    } else {
        OutputMode::Suffix(cli.suffix)
    };

    let plan = prepare_jobs(&items, &output_mode);
    if plan.skipped_previous_outputs > 0 {
        println!(
            "Se omiten {} archivo(s) que son resultados de una ejecución anterior.",
            plan.skipped_previous_outputs
        );
    }
    if plan.jobs.is_empty() {
        eprintln!("No quedan imágenes por optimizar.");
        return 1;
    }

    println!(
        "Optimizando {} imagen(es) · Objetivo SSIMULACRA2 >= {:.1}",
        plan.jobs.len(),
        options.preset.target_ssimulacra2()
    );

    let start = Instant::now();
    let print_lock = Mutex::new(());
    let summary = run_batch(&plan.jobs, &options, &output_mode, cli.threads, None, |report| {
        let _guard = print_lock.lock().ok();
        let name = report
            .input_path
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or("archivo");
        match &report.status {
            FileStatus::Optimized {
                chosen_quality,
                ssimulacra2,
                ..
            } => {
                let score_str = ssimulacra2
                    .map(|s| format!("{s:.1}"))
                    .unwrap_or_else(|| "-".into());
                println!(
                    "  [OK] {name}: {} -> {} (-{:.1}%) [q={chosen_quality}, SSIM2={score_str}]",
                    format_bytes(report.original_size as u64),
                    format_bytes(report.final_size as u64),
                    report.savings_percent(),
                );
            }
            FileStatus::Lossless => {
                println!(
                    "  [OK] {name}: {} -> {} (-{:.1}%) [sin pérdida: mismos píxeles]",
                    format_bytes(report.original_size as u64),
                    format_bytes(report.final_size as u64),
                    report.savings_percent(),
                );
            }
            FileStatus::KeptOriginal => {
                println!(
                    "  [ORIGINAL] {name}: {} (ya estaba al óptimo)",
                    format_bytes(report.original_size as u64)
                );
            }
            FileStatus::Failed(err) => {
                eprintln!("  [ERROR] {name}: {err}");
            }
        }
    });

    let elapsed = start.elapsed().as_secs_f64();
    println!(
        "\nCompletado en {elapsed:.2}s · Optimizadas: {}{} · Original conservado: {} · Errores: {}",
        summary.optimized_count,
        if summary.lossless_count > 0 {
            format!(" ({} sin pérdida)", summary.lossless_count)
        } else {
            String::new()
        },
        summary.kept_original_count,
        summary.failed_count
    );
    println!(
        "Total: {} -> {} (ahorro de {}, {:.1}%)",
        format_bytes(summary.total_original_bytes),
        format_bytes(summary.total_final_bytes),
        format_bytes(summary.total_saved_bytes()),
        summary.total_savings_percent()
    );

    if summary.failed_count > 0 { 2 } else { 0 }
}
