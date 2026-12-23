use std::collections::HashSet;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Condvar, Mutex, MutexGuard};

use walkdir::WalkDir;

use crate::i18n::tr;
use crate::optimizer::{OptimizeError, OptimizeOptions, evaluation_pixels, optimize_file};

const SUPPORTED_EXTENSIONS: &[&str] = &["jpg", "jpeg", "png", "webp", "tif", "tiff", "bmp"];

/// Destination strategy for optimized output files.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum OutputMode {
    /// Writes `<stem><suffix>.jpg` alongside the original file.
    Suffix(String),
    /// Writes `<stem>.jpg` inside a target output directory.
    Directory(PathBuf),
    /// Replaces original JPEG files atomically (non-JPEG inputs become `<stem>.jpg`).
    Overwrite,
}

/// Outcome status for a single processed file in a batch.
#[derive(Clone, Debug)]
pub enum FileStatus {
    Optimized {
        chosen_quality: u8,
        ssimulacra2: Option<f64>,
        resized: bool,
    },
    /// Same pixels as the original, repacked losslessly into a smaller file.
    Lossless,
    KeptOriginal,
    Failed(String),
}

/// Per-file summary emitted as batch optimization progresses.
#[derive(Clone, Debug)]
pub struct FileReport {
    pub input_path: PathBuf,
    pub output_path: Option<PathBuf>,
    pub original_size: usize,
    pub final_size: usize,
    pub width: u32,
    pub height: u32,
    pub status: FileStatus,
}

impl FileReport {
    pub fn bytes_saved(&self) -> usize {
        match self.status {
            FileStatus::Optimized { .. } | FileStatus::Lossless => {
                self.original_size.saturating_sub(self.final_size)
            }
            FileStatus::KeptOriginal | FileStatus::Failed(_) => 0,
        }
    }

    pub fn savings_percent(&self) -> f64 {
        if self.original_size == 0 || matches!(self.status, FileStatus::Failed(_)) {
            return 0.0;
        }
        (self.original_size as f64 - self.final_size as f64) / self.original_size as f64 * 100.0
    }
}

/// Aggregated statistics for a batch run.
#[derive(Clone, Debug, Default)]
pub struct BatchSummary {
    pub total_files: usize,
    pub optimized_count: usize,
    pub kept_original_count: usize,
    /// Files counted in `optimized_count` that were repacked losslessly.
    pub lossless_count: usize,
    pub failed_count: usize,
    pub total_original_bytes: u64,
    pub total_final_bytes: u64,
    pub cancelled: bool,
}

impl BatchSummary {
    pub fn total_saved_bytes(&self) -> u64 {
        self.total_original_bytes.saturating_sub(self.total_final_bytes)
    }

    pub fn total_savings_percent(&self) -> f64 {
        if self.total_original_bytes == 0 {
            return 0.0;
        }
        (self.total_original_bytes as f64 - self.total_final_bytes as f64)
            / self.total_original_bytes as f64
            * 100.0
    }
}

/// Discovers supported image files from a mix of files and folders.
pub fn collect_input_files(inputs: &[PathBuf], recursive: bool) -> Vec<(PathBuf, Option<PathBuf>)> {
    let mut seen = HashSet::new();
    let mut collected = Vec::new();

    for input in inputs {
        if input.is_file() {
            if is_supported_image(input)
                && let Ok(canon) = fs::canonicalize(input)
                && seen.insert(canon)
            {
                collected.push((input.clone(), None));
            }
        } else if input.is_dir() {
            let walker = if recursive {
                WalkDir::new(input)
            } else {
                WalkDir::new(input).max_depth(1)
            };

            for entry in walker.into_iter().filter_map(Result::ok) {
                let path = entry.path();
                if path.is_file()
                    && is_supported_image(path)
                    && let Ok(canon) = fs::canonicalize(path)
                    && seen.insert(canon)
                {
                    collected.push((path.to_path_buf(), Some(input.clone())));
                }
            }
        }
    }

    collected
}

/// Returns true if the path extension corresponds to a supported input image format.
pub fn is_supported_image(path: &Path) -> bool {
    path.extension()
        .and_then(|ext| ext.to_str())
        .map(|ext| SUPPORTED_EXTENSIONS.contains(&ext.to_ascii_lowercase().as_str()))
        .unwrap_or(false)
}

/// Resolves the output path for an input image given its optional root folder and output mode.
pub fn resolve_output_path(
    input_path: &Path,
    root_dir: Option<&Path>,
    mode: &OutputMode,
) -> PathBuf {
    let stem = input_path
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or("image");

    match mode {
        OutputMode::Suffix(suffix) => {
            let parent = input_path.parent().unwrap_or_else(|| Path::new("."));
            parent.join(format!("{stem}{suffix}.jpg"))
        }
        OutputMode::Directory(out_dir) => {
            if let Some(root) = root_dir
                && let Ok(rel) = input_path.strip_prefix(root)
            {
                let mut target = out_dir.join(rel);
                target.set_extension("jpg");
                return target;
            }
            out_dir.join(format!("{stem}.jpg"))
        }
        OutputMode::Overwrite => {
            let is_jpg = input_path
                .extension()
                .and_then(|e| e.to_str())
                .map(|e| matches!(e.to_ascii_lowercase().as_str(), "jpg" | "jpeg"))
                .unwrap_or(false);
            if is_jpg {
                input_path.to_path_buf()
            } else {
                input_path.with_extension("jpg")
            }
        }
    }
}

/// One unit of work: an input image and the output path it will be written to.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Job {
    pub input_path: PathBuf,
    pub output_path: PathBuf,
}

/// Jobs ready to run plus inputs that were left out because they are outputs of a previous run.
#[derive(Clone, Debug, Default)]
pub struct JobPlan {
    pub jobs: Vec<Job>,
    pub skipped_previous_outputs: usize,
}

/// Resolves a unique output path for every input.
///
/// - Skips files that are results of an earlier run (`foto_opt.jpg` next to `foto.*` in
///   suffix mode, or anything already inside the output folder in folder mode).
/// - Never lets two inputs write the same file (`foto.png` + `foto.jpg`): JPEG inputs keep
///   the plain name, the others get `-png`, `-webp`... or a number.
/// - Never writes over another input, and in overwrite mode never replaces an existing
///   file that is not the input itself.
pub fn prepare_jobs(items: &[(PathBuf, Option<PathBuf>)], mode: &OutputMode) -> JobPlan {
    let out_dir_canon = match mode {
        OutputMode::Directory(dir) => fs::canonicalize(dir).ok(),
        _ => None,
    };

    let mut kept: Vec<(PathBuf, Option<PathBuf>)> = Vec::with_capacity(items.len());
    let mut skipped = 0;
    for (input, root) in items {
        if is_previous_output(input, mode, out_dir_canon.as_deref()) {
            skipped += 1;
        } else {
            kept.push((input.clone(), root.clone()));
        }
    }

    let input_keys: HashSet<String> = kept.iter().map(|(p, _)| path_key(p)).collect();

    // JPEG inputs claim their natural output name first.
    let mut order: Vec<usize> = (0..kept.len()).collect();
    order.sort_by_key(|&i| !has_jpeg_extension(&kept[i].0));

    let mut taken: HashSet<String> = HashSet::new();
    let mut outputs: Vec<Option<PathBuf>> = vec![None; kept.len()];
    for idx in order {
        let (input, root) = &kept[idx];
        let own_key = path_key(input);
        let desired = resolve_output_path(input, root.as_deref(), mode);

        let acceptable = |candidate: &Path, taken: &HashSet<String>| {
            let key = path_key(candidate);
            if taken.contains(&key) {
                return false;
            }
            if key == own_key {
                return true;
            }
            if input_keys.contains(&key) {
                return false;
            }
            !(*mode == OutputMode::Overwrite && candidate.exists())
        };

        let ext_tag = input
            .extension()
            .and_then(|e| e.to_str())
            .map(|e| e.to_ascii_lowercase())
            .unwrap_or_else(|| "img".into());

        let mut chosen = None;
        if acceptable(&desired, &taken) {
            chosen = Some(desired.clone());
        } else {
            // A format tag only helps tell apart different formats (foto.png vs foto.jpg).
            let tagged = (!has_jpeg_extension(input)).then(|| with_stem_tag(&desired, &ext_tag));
            if let Some(tagged) = tagged.filter(|t| acceptable(t, &taken)) {
                chosen = Some(tagged);
            } else {
                for n in 2.. {
                    let numbered = with_stem_tag(&desired, &n.to_string());
                    if acceptable(&numbered, &taken) {
                        chosen = Some(numbered);
                        break;
                    }
                }
            }
        }

        let chosen = chosen.expect("an unused numbered name always exists");
        taken.insert(path_key(&chosen));
        outputs[idx] = Some(chosen);
    }

    let jobs = kept
        .into_iter()
        .zip(outputs)
        .map(|((input_path, _), output_path)| Job {
            input_path,
            output_path: output_path.expect("every job has an output"),
        })
        .collect();

    JobPlan {
        jobs,
        skipped_previous_outputs: skipped,
    }
}

fn is_previous_output(input: &Path, mode: &OutputMode, out_dir_canon: Option<&Path>) -> bool {
    match mode {
        OutputMode::Suffix(suffix) => {
            if suffix.is_empty() || !has_jpeg_extension(input) {
                return false;
            }
            let Some(stem) = input.file_stem().and_then(|s| s.to_str()) else {
                return false;
            };
            // Also recognize names disambiguated by `prepare_jobs`: `foto_opt-png`, `foto_opt-2`.
            let stem = match stem.rsplit_once('-') {
                Some((head, tag))
                    if !tag.is_empty()
                        && (tag.bytes().all(|b| b.is_ascii_digit())
                            || SUPPORTED_EXTENSIONS.contains(&tag.to_ascii_lowercase().as_str())) =>
                {
                    head
                }
                _ => stem,
            };
            if stem.len() <= suffix.len()
                || !stem.to_lowercase().ends_with(&suffix.to_lowercase())
            {
                return false;
            }
            let Some(base) = stem.get(..stem.len() - suffix.len()) else {
                return false;
            };
            let parent = input.parent().unwrap_or_else(|| Path::new("."));
            SUPPORTED_EXTENSIONS.iter().any(|ext| {
                parent.join(format!("{base}.{ext}")).is_file()
                    || parent
                        .join(format!("{base}.{}", ext.to_ascii_uppercase()))
                        .is_file()
            })
        }
        OutputMode::Directory(_) => match (out_dir_canon, fs::canonicalize(input)) {
            (Some(out_dir), Ok(canon)) => canon.starts_with(out_dir),
            _ => false,
        },
        OutputMode::Overwrite => false,
    }
}

fn has_jpeg_extension(path: &Path) -> bool {
    path.extension()
        .and_then(|e| e.to_str())
        .map(|e| matches!(e.to_ascii_lowercase().as_str(), "jpg" | "jpeg"))
        .unwrap_or(false)
}

/// Case-insensitive absolute form of a path, used to detect collisions (Windows/macOS
/// file systems are case-insensitive by default).
fn path_key(path: &Path) -> String {
    std::path::absolute(path)
        .unwrap_or_else(|_| path.to_path_buf())
        .to_string_lossy()
        .to_lowercase()
}

fn with_stem_tag(path: &Path, tag: &str) -> PathBuf {
    let stem = path
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or("image");
    path.with_file_name(format!("{stem}-{tag}.jpg"))
}

/// Executes batch optimization across CPU cores, invoking `on_file` after each file finishes.
///
/// Files are spread over worker threads, but a memory gate keeps the estimated decoded size
/// of the images in flight under a budget (a share of free RAM), so a folder of 50 MP TIFFs
/// on a 16-core CPU does not exhaust memory. An image larger than the whole budget still
/// runs, alone.
pub fn run_batch<F>(
    jobs: &[Job],
    options: &OptimizeOptions,
    output_mode: &OutputMode,
    threads: Option<usize>,
    cancel: Option<Arc<AtomicBool>>,
    on_file: F,
) -> BatchSummary
where
    F: Fn(FileReport) + Send + Sync,
{
    let threads = threads.filter(|&n| n > 0);
    let workers = threads
        .unwrap_or_else(|| std::thread::available_parallelism().map_or(4, |n| n.get()))
        .min(jobs.len())
        .max(1);
    // With an explicit thread count, the perceptual search's inner parallelism also stays
    // inside a pool of that size.
    let pool = threads.and_then(|n| rayon::ThreadPoolBuilder::new().num_threads(n).build().ok());

    let gate = MemoryGate::new(default_memory_budget());
    let next = AtomicUsize::new(0);
    let reports = Mutex::new(Vec::with_capacity(jobs.len()));
    let is_cancelled = || cancel.as_ref().is_some_and(|flag| flag.load(Ordering::Relaxed));

    // Plain OS threads (not rayon tasks) wait on the memory gate: blocking inside a rayon
    // task could deadlock when its thread steals another file while holding a permit.
    std::thread::scope(|scope| {
        for _ in 0..workers {
            scope.spawn(|| {
                loop {
                    if is_cancelled() {
                        break;
                    }
                    let idx = next.fetch_add(1, Ordering::Relaxed);
                    let Some(job) = jobs.get(idx) else {
                        break;
                    };

                    let _permit = gate.acquire(estimate_memory_cost(&job.input_path));
                    if is_cancelled() {
                        break;
                    }
                    let run = || process_one(job, options, output_mode);
                    let report = match &pool {
                        Some(pool) => pool.install(run),
                        None => run(),
                    };
                    on_file(report.clone());
                    if let Ok(mut all) = reports.lock() {
                        all.push(report);
                    }
                }
            });
        }
    });

    let reports = reports.into_inner().unwrap_or_default();

    let mut summary = BatchSummary {
        total_files: jobs.len(),
        cancelled: cancel
            .as_ref()
            .is_some_and(|flag| flag.load(Ordering::Relaxed)),
        ..Default::default()
    };

    for report in reports {
        match report.status {
            FileStatus::Optimized { .. } => {
                summary.optimized_count += 1;
                summary.total_original_bytes += report.original_size as u64;
                summary.total_final_bytes += report.final_size as u64;
            }
            FileStatus::Lossless => {
                summary.optimized_count += 1;
                summary.lossless_count += 1;
                summary.total_original_bytes += report.original_size as u64;
                summary.total_final_bytes += report.final_size as u64;
            }
            FileStatus::KeptOriginal => {
                summary.kept_original_count += 1;
                summary.total_original_bytes += report.original_size as u64;
                summary.total_final_bytes += report.final_size as u64;
            }
            FileStatus::Failed(_) => {
                summary.failed_count += 1;
            }
        }
    }

    summary
}

/// Bytes per image pixel while it is processed: decoded buffer, the 8-bit RGB copy, a
/// possible resize and the final encoder's buffers.
const BYTES_PER_PIXEL_ESTIMATE: u64 = 12;
/// Bytes per evaluated pixel: the precomputed SSIMULACRA2 reference of each tile (nine
/// float planes over six scales) plus the candidate being compared.
const BYTES_PER_EVAL_PIXEL: u64 = 52;
/// Headroom for everything else a job allocates.
const JOB_OVERHEAD_BYTES: u64 = 16 * 1024 * 1024;

/// Estimated peak memory for optimizing one file, read from the image header only.
/// Measured peaks (one file at a time): 2 MP capture 351–361 MB, 55 MP photo 1006 MB; the
/// estimates are 357 MB and 1039 MB. Before counting the tiles, twelve 2 MP captures ran at
/// once and took 4.1 GB.
fn estimate_memory_cost(path: &Path) -> u64 {
    let file_size = fs::metadata(path).map(|m| m.len()).unwrap_or(0);
    let (width, height) = image::ImageReader::open(path)
        .and_then(|r| r.with_guessed_format())
        .ok()
        .and_then(|r| r.into_dimensions().ok())
        .unwrap_or((0, 0));
    let pixels = width as u64 * height as u64;
    let evaluated = evaluation_pixels(width as usize, height as usize);
    pixels * BYTES_PER_PIXEL_ESTIMATE
        + evaluated * BYTES_PER_EVAL_PIXEL
        + file_size * 2
        + JOB_OVERHEAD_BYTES
}

/// Share of the currently free RAM the batch may use (minimum 1 GiB; 4 GiB if unknown).
fn default_memory_budget() -> u64 {
    const GIB: u64 = 1024 * 1024 * 1024;
    match available_memory_bytes() {
        Some(free) => (free / 10 * 6).max(GIB),
        None => 4 * GIB,
    }
}

#[cfg(windows)]
fn available_memory_bytes() -> Option<u64> {
    #[repr(C)]
    struct MemoryStatusEx {
        length: u32,
        memory_load: u32,
        total_phys: u64,
        avail_phys: u64,
        total_page_file: u64,
        avail_page_file: u64,
        total_virtual: u64,
        avail_virtual: u64,
        avail_extended_virtual: u64,
    }

    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn GlobalMemoryStatusEx(buffer: *mut MemoryStatusEx) -> i32;
    }

    let mut status = MemoryStatusEx {
        length: std::mem::size_of::<MemoryStatusEx>() as u32,
        memory_load: 0,
        total_phys: 0,
        avail_phys: 0,
        total_page_file: 0,
        avail_page_file: 0,
        total_virtual: 0,
        avail_virtual: 0,
        avail_extended_virtual: 0,
    };
    // SAFETY: `status` is a correctly sized MEMORYSTATUSEX with `dwLength` set, as the
    // Win32 API requires; the call only writes into it.
    let ok = unsafe { GlobalMemoryStatusEx(&mut status) } != 0;
    ok.then_some(status.avail_phys)
}

#[cfg(target_os = "linux")]
fn available_memory_bytes() -> Option<u64> {
    let info = fs::read_to_string("/proc/meminfo").ok()?;
    let line = info.lines().find(|l| l.starts_with("MemAvailable:"))?;
    let kib: u64 = line.split_whitespace().nth(1)?.parse().ok()?;
    Some(kib * 1024)
}

#[cfg(not(any(windows, target_os = "linux")))]
fn available_memory_bytes() -> Option<u64> {
    None
}

/// Weighted semaphore over an estimated memory budget.
struct MemoryGate {
    budget: u64,
    in_use: Mutex<u64>,
    released: Condvar,
}

struct MemoryPermit<'a> {
    gate: &'a MemoryGate,
    cost: u64,
}

impl MemoryGate {
    fn new(budget: u64) -> Self {
        Self {
            budget: budget.max(1),
            in_use: Mutex::new(0),
            released: Condvar::new(),
        }
    }

    fn lock(&self) -> MutexGuard<'_, u64> {
        self.in_use.lock().unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    /// Blocks until `cost` fits in the budget. A cost above the whole budget is admitted
    /// once nothing else is running, so oversized images still get processed (alone).
    fn acquire(&self, cost: u64) -> MemoryPermit<'_> {
        let cost = cost.min(self.budget);
        let mut in_use = self.lock();
        while *in_use > 0 && *in_use + cost > self.budget {
            in_use = self
                .released
                .wait(in_use)
                .unwrap_or_else(|poisoned| poisoned.into_inner());
        }
        *in_use += cost;
        MemoryPermit { gate: self, cost }
    }
}

impl Drop for MemoryPermit<'_> {
    fn drop(&mut self) {
        let mut in_use = self.gate.lock();
        *in_use -= self.cost;
        drop(in_use);
        self.gate.released.notify_all();
    }
}

fn process_one(job: &Job, options: &OptimizeOptions, output_mode: &OutputMode) -> FileReport {
    let input_path = job.input_path.as_path();
    let out_path = job.output_path.clone();

    match optimize_file(input_path, options) {
        Ok(res) => {
            if res.kept_original && res.lossless {
                // Smaller file with identical pixels: written like any optimized result
                // (including over the original in Overwrite mode).
                if let Err(err) = write_bytes_safely(&out_path, &res.bytes) {
                    return failed_report(input_path, res.original_size, write_error_message(&err));
                }
                FileReport {
                    input_path: input_path.to_path_buf(),
                    output_path: Some(out_path),
                    original_size: res.original_size,
                    final_size: res.final_size,
                    width: res.width,
                    height: res.height,
                    status: FileStatus::Lossless,
                }
            } else if res.kept_original {
                // If writing to a separate destination, still copy the untouched original there.
                if *output_mode != OutputMode::Overwrite && out_path != input_path {
                    if let Err(err) = write_bytes_safely(&out_path, &res.bytes) {
                        return failed_report(
                            input_path,
                            res.original_size,
                            write_error_message(&err),
                        );
                    }
                }
                FileReport {
                    input_path: input_path.to_path_buf(),
                    output_path: Some(out_path),
                    original_size: res.original_size,
                    final_size: res.final_size,
                    width: res.width,
                    height: res.height,
                    status: FileStatus::KeptOriginal,
                }
            } else if let Err(err) = write_bytes_safely(&out_path, &res.bytes) {
                failed_report(input_path, res.original_size, write_error_message(&err))
            } else {
                FileReport {
                    input_path: input_path.to_path_buf(),
                    output_path: Some(out_path),
                    original_size: res.original_size,
                    final_size: res.final_size,
                    width: res.width,
                    height: res.height,
                    status: FileStatus::Optimized {
                        chosen_quality: res.chosen_quality,
                        ssimulacra2: res.ssimulacra2_score,
                        resized: res.resized,
                    },
                }
            }
        }
        Err(err) => {
            let size = fs::metadata(input_path).map(|m| m.len() as usize).unwrap_or(0);
            failed_report(input_path, size, error_message(&err))
        }
    }
}

fn write_bytes_safely(target: &Path, bytes: &[u8]) -> std::io::Result<()> {
    if let Some(parent) = target.parent()
        && !parent.as_os_str().is_empty()
    {
        fs::create_dir_all(parent)?;
    }

    let file_name = target
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("output.jpg");
    let tmp_path = target.with_file_name(format!(".{file_name}.{}.plumatmp", std::process::id()));

    fs::write(&tmp_path, bytes)?;
    if let Err(err) = fs::rename(&tmp_path, target) {
        let _ = fs::remove_file(&tmp_path);
        return Err(err);
    }
    Ok(())
}

fn failed_report(input_path: &Path, original_size: usize, message: String) -> FileReport {
    FileReport {
        input_path: input_path.to_path_buf(),
        output_path: None,
        original_size,
        final_size: original_size,
        width: 0,
        height: 0,
        status: FileStatus::Failed(message),
    }
}

/// Plain-language reasons. Each message starts with a short sentence (shown in the results
/// table) followed by what to do and the technical detail (shown on hover and in the CLI).
fn error_message(err: &OptimizeError) -> String {
    let reason = match err {
        OptimizeError::Io(io) => return read_error_message(io),
        OptimizeError::Decode(image::ImageError::Unsupported(_)) => {
            tr(
                "Formato no compatible. PlumaJPG abre JPG, PNG, WebP, TIFF y BMP.",
                "Unsupported format. PlumaJPG opens JPG, PNG, WebP, TIFF and BMP.",
            )
        }
        OptimizeError::Decode(image::ImageError::Limits(_)) => {
            tr(
                "La foto es demasiado grande para la memoria disponible. Cierra otros programas o usa \"Reducir tamaño\".",
                "The photo is too large for the available memory. Close other programs or use \"Reduce size\".",
            )
        }
        OptimizeError::Decode(_) => {
            tr(
                "El archivo está dañado o no es una imagen válida. Prueba abrirlo en otro programa.",
                "The file is damaged or isn’t a valid image. Try opening it in another program.",
            )
        }
        OptimizeError::DimensionsTooLarge(..) => {
            tr(
                "La foto mide más de 65.535 píxeles por lado, el máximo de JPEG. Usa \"Reducir tamaño\".",
                "The photo is over 65,535 pixels on a side, the JPEG maximum. Use \"Reduce size\".",
            )
        }
        _ => tr(
                "Error interno al comprimir la foto. El original no se modificó.",
                "Internal error while compressing the photo. The original wasn’t changed.",
            ),
    };
    with_detail(reason, &err.to_string())
}

fn read_error_message(err: &std::io::Error) -> String {
    use std::io::ErrorKind;
    let reason = match err.kind() {
        ErrorKind::NotFound => tr(
                "La foto ya no está en su carpeta. Puede que se haya movido o borrado.",
                "The photo is no longer in its folder. It may have been moved or deleted.",
            ),
        ErrorKind::PermissionDenied => tr(
                "Sin permiso para leer la foto. Revisa los permisos del archivo.",
                "No permission to read the photo. Check the file’s permissions.",
            ),
        _ if is_sharing_violation(err) => {
            tr(
                "Otro programa está usando la foto. Ciérralo y vuelve a intentarlo.",
                "Another program is using the photo. Close it and try again.",
            )
        }
        _ => tr(
                "No se pudo leer la foto. Revisa que el disco o la unidad sigan conectados.",
                "Couldn’t read the photo. Check that the disk or drive is still connected.",
            ),
    };
    with_detail(reason, &err.to_string())
}

fn write_error_message(err: &std::io::Error) -> String {
    use std::io::ErrorKind;
    let reason = match err.kind() {
        _ if is_disk_full(err) => {
            tr(
                "No hay espacio suficiente en el disco. Libera espacio o guarda en otra unidad.",
                "Not enough space on the disk. Free up space or save to another drive.",
            )
        }
        ErrorKind::PermissionDenied | ErrorKind::ReadOnlyFilesystem => {
            tr(
                "Sin permiso para guardar en esa carpeta. Elige otra carpeta en \"Más opciones\".",
                "No permission to save in that folder. Choose another folder in \"More options\".",
            )
        }
        _ if is_sharing_violation(err) => {
            tr(
                "Otro programa está usando el archivo de destino. Ciérralo y vuelve a intentarlo.",
                "Another program is using the destination file. Close it and try again.",
            )
        }
        ErrorKind::NotFound => {
            tr(
                "La carpeta de destino no existe o se desconectó. Revisa la unidad o elige otra carpeta.",
                "The destination folder doesn’t exist or was disconnected. Check the drive or choose another folder.",
            )
        }
        _ => tr(
                "No se pudo guardar la foto optimizada. El original no se modificó.",
                "Couldn’t save the optimized photo. The original wasn’t changed.",
            ),
    };
    with_detail(reason, &err.to_string())
}

fn is_disk_full(err: &std::io::Error) -> bool {
    // ERROR_HANDLE_DISK_FULL (39) and ERROR_DISK_FULL (112) on Windows, ENOSPC (28) on Unix.
    err.kind() == std::io::ErrorKind::StorageFull
        || matches!(err.raw_os_error(), Some(39 | 112) if cfg!(windows))
        || matches!(err.raw_os_error(), Some(28) if cfg!(unix))
}

fn is_sharing_violation(err: &std::io::Error) -> bool {
    // ERROR_SHARING_VIOLATION (32) / ERROR_LOCK_VIOLATION (33) on Windows.
    cfg!(windows) && matches!(err.raw_os_error(), Some(32 | 33))
}

fn with_detail(reason: &str, detail: &str) -> String {
    format!("{reason} ({} {detail})", tr("Detalle:", "Details:"))
}

/// The short sentence at the start of a failure message (see `error_message`).
pub fn short_reason(message: &str) -> &str {
    let end = message
        .find(". ")
        .map(|i| i + 1)
        .or_else(|| message.find(" (Detalle:"))
        .or_else(|| message.find(" (Details:"))
        .unwrap_or(message.len());
    &message[..end]
}

/// Formats a byte count into a human-readable unit (`B`, `KB`, `MB`, `GB`).
pub fn format_bytes(bytes: u64) -> String {
    const KB: f64 = 1024.0;
    const MB: f64 = KB * 1024.0;
    const GB: f64 = MB * 1024.0;
    let b = bytes as f64;
    if b >= GB {
        format!("{:.2} GB", b / GB)
    } else if b >= MB {
        format!("{:.2} MB", b / MB)
    } else if b >= KB {
        format!("{:.1} KB", b / KB)
    } else {
        format!("{bytes} B")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn resolves_suffix_directory_and_overwrite_paths() {
        let input = Path::new("/photos/trip/img01.png");
        let root = Path::new("/photos");

        assert_eq!(
            resolve_output_path(input, Some(root), &OutputMode::Suffix("_opt".into())),
            PathBuf::from("/photos/trip/img01_opt.jpg")
        );
        assert_eq!(
            resolve_output_path(
                input,
                Some(root),
                &OutputMode::Directory(PathBuf::from("/out"))
            ),
            PathBuf::from("/out/trip/img01.jpg")
        );
        assert_eq!(
            resolve_output_path(Path::new("/photos/a.JPEG"), None, &OutputMode::Overwrite),
            PathBuf::from("/photos/a.JPEG")
        );
    }

    fn temp_folder(name: &str, files: &[&str]) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("plumajpg_{name}_{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        for f in files {
            let p = dir.join(f);
            fs::create_dir_all(p.parent().unwrap()).unwrap();
            fs::write(p, b"x").unwrap();
        }
        dir
    }

    fn out_name(plan: &JobPlan, input: &str) -> String {
        plan.jobs
            .iter()
            .find(|j| j.input_path.file_name().unwrap() == input)
            .map(|j| j.output_path.file_name().unwrap().to_string_lossy().into_owned())
            .unwrap_or_else(|| panic!("no job for {input}"))
    }

    #[test]
    fn suffix_mode_avoids_collisions_and_skips_previous_outputs() {
        let dir = temp_folder(
            "suffix",
            &["foto.jpg", "foto.png", "foto_opt.jpg", "foto_opt-png.jpg", "mapa_opt.jpg"],
        );
        let items = collect_input_files(std::slice::from_ref(&dir), true);
        let plan = prepare_jobs(&items, &OutputMode::Suffix("_opt".into()));

        // foto_opt.jpg and foto_opt-png.jpg are results of a previous run (foto.* exists).
        assert_eq!(plan.skipped_previous_outputs, 2);
        assert_eq!(plan.jobs.len(), 3); // mapa_opt.jpg has no "mapa.*": it is a real input
        assert_eq!(out_name(&plan, "foto.jpg"), "foto_opt.jpg");
        assert_eq!(out_name(&plan, "foto.png"), "foto_opt-png.jpg");
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn overwrite_mode_never_replaces_another_file() {
        let dir = temp_folder("overwrite", &["foto.jpg", "foto.png", "solo.png", "sub/otro.png"]);
        fs::write(dir.join("sub/otro.jpg"), b"x").unwrap();
        let items = collect_input_files(std::slice::from_ref(&dir), false);
        let plan = prepare_jobs(&items, &OutputMode::Overwrite);

        assert_eq!(out_name(&plan, "foto.jpg"), "foto.jpg");
        assert_eq!(out_name(&plan, "foto.png"), "foto-png.jpg");
        assert_eq!(out_name(&plan, "solo.png"), "solo.jpg");

        // sub/otro.jpg exists on disk but is not an input: must not be overwritten.
        let single = vec![(dir.join("sub/otro.png"), None)];
        let plan = prepare_jobs(&single, &OutputMode::Overwrite);
        assert_eq!(out_name(&plan, "otro.png"), "otro-png.jpg");
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn directory_mode_skips_output_folder_and_dedupes_names() {
        let dir = temp_folder("dirmode", &["a/foto.jpg", "b/foto.jpg", "out/foto.jpg"]);
        let out = dir.join("out");
        let inputs = vec![dir.join("a/foto.jpg"), dir.join("b/foto.jpg"), dir.clone()];
        let items = collect_input_files(&inputs, true);
        let plan = prepare_jobs(&items, &OutputMode::Directory(out.clone()));

        assert_eq!(plan.skipped_previous_outputs, 1);
        assert_eq!(plan.jobs.len(), 2);
        let mut names: Vec<_> = plan
            .jobs
            .iter()
            .map(|j| j.output_path.strip_prefix(&out).unwrap().to_path_buf())
            .collect();
        names.sort();
        assert_eq!(names, vec![PathBuf::from("foto-2.jpg"), PathBuf::from("foto.jpg")]);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn memory_gate_limits_concurrency_and_admits_oversized_jobs() {
        use std::sync::atomic::AtomicU64;
        use std::time::Duration;

        let gate = MemoryGate::new(100);
        let peak = AtomicU64::new(0);
        let current = AtomicU64::new(0);
        std::thread::scope(|scope| {
            for cost in [60u64, 60, 60, 500] {
                let (gate, peak, current) = (&gate, &peak, &current);
                scope.spawn(move || {
                    let permit = gate.acquire(cost);
                    let now = current.fetch_add(permit.cost, Ordering::SeqCst) + permit.cost;
                    peak.fetch_max(now, Ordering::SeqCst);
                    std::thread::sleep(Duration::from_millis(30));
                    current.fetch_sub(permit.cost, Ordering::SeqCst);
                });
            }
        });
        // Two 60-unit jobs never overlap, and the 500-unit job ran (clamped to the budget).
        assert!(peak.load(Ordering::SeqCst) <= 100);
        assert_eq!(*gate.lock(), 0);
    }

    #[test]
    fn error_messages_are_plain_and_keep_the_detail() {
        let _lock = crate::i18n::TEST_LANGUAGE_LOCK
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        crate::i18n::Language::Spanish.apply();
        let full = std::io::Error::from(std::io::ErrorKind::StorageFull);
        let msg = write_error_message(&full);
        assert!(msg.starts_with("No hay espacio suficiente en el disco."));
        assert!(msg.contains("(Detalle:"));
        assert_eq!(short_reason(&msg), "No hay espacio suficiente en el disco.");

        let denied = std::io::Error::from(std::io::ErrorKind::PermissionDenied);
        assert!(write_error_message(&denied).starts_with("Sin permiso para guardar"));

        let dir = std::env::temp_dir().join("plumajpg_err_test");
        fs::create_dir_all(&dir).unwrap();
        let broken = dir.join("rota.jpg");
        fs::write(&broken, b"\xFF\xD8\xFF\xE0 esto no es una foto").unwrap();
        let report = process_one(
            &Job {
                input_path: broken.clone(),
                output_path: dir.join("rota_opt.jpg"),
            },
            &OptimizeOptions::default(),
            &OutputMode::Suffix("_opt".into()),
        );
        match &report.status {
            FileStatus::Failed(msg) => {
                assert!(msg.starts_with("El archivo está dañado"), "{msg}");
            }
            _ => panic!("a broken file must fail"),
        }
        let missing = process_one(
            &Job {
                input_path: dir.join("no_existe.jpg"),
                output_path: dir.join("no_existe_opt.jpg"),
            },
            &OptimizeOptions::default(),
            &OutputMode::Suffix("_opt".into()),
        );
        assert!(matches!(&missing.status, FileStatus::Failed(m) if m.starts_with("La foto ya no está")));
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn run_batch_writes_outputs_and_reports_every_file() {
        let dir = temp_folder("runbatch", &[]);
        fs::create_dir_all(&dir).unwrap();
        for (i, name) in ["a.png", "b.png", "c.png"].iter().enumerate() {
            let img = image::RgbImage::from_fn(96, 64, |x, y| {
                image::Rgb([(x * 2) as u8, (y * 3) as u8, (i * 80) as u8])
            });
            img.save(dir.join(name)).unwrap();
        }
        let items = collect_input_files(std::slice::from_ref(&dir), true);
        let plan = prepare_jobs(&items, &OutputMode::Suffix("_opt".into()));
        let seen = Mutex::new(0usize);
        let summary = run_batch(
            &plan.jobs,
            &OptimizeOptions::default(),
            &OutputMode::Suffix("_opt".into()),
            Some(2),
            None,
            |_| *seen.lock().unwrap() += 1,
        );

        assert_eq!(*seen.lock().unwrap(), 3);
        assert_eq!(summary.total_files, 3);
        assert_eq!(summary.failed_count, 0);
        for name in ["a_opt.jpg", "b_opt.jpg", "c_opt.jpg"] {
            assert!(dir.join(name).is_file(), "missing {name}");
        }
        let _ = fs::remove_dir_all(&dir);
    }
}
