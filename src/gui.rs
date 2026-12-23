use std::path::PathBuf;
use std::process::Command;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver};
use std::thread;

use eframe::egui::{self, Align, Color32, CornerRadius, Layout, Pos2, RichText, Stroke, Vec2};

use crate::batch::{
    BatchSummary, FileReport, FileStatus, OutputMode, collect_input_files, format_bytes,
    prepare_jobs, run_batch, short_reason,
};
use crate::i18n::{Language, tr};
use crate::optimizer::{ChromaMode, EncoderBackend, OptimizeOptions, QualityPreset};
use crate::trf;

mod compare;
#[cfg(test)]
mod ui_tests;

#[derive(Clone, Copy, PartialEq, Eq)]
enum ThemeMode {
    Dark,
    Light,
}

#[derive(Clone, Copy)]
struct Palette {
    canvas: Color32,
    card: Color32,
    elevated: Color32,
    row_alt: Color32,
    border: Color32,
    text_primary: Color32,
    text_muted: Color32,
    accent: Color32,
    accent_soft: Color32,
    success: Color32,
    success_soft: Color32,
    warning: Color32,
    error: Color32,
}

impl ThemeMode {
    fn palette(self) -> Palette {
        match self {
            Self::Dark => Palette {
                canvas: Color32::from_rgb(16, 18, 24),
                card: Color32::from_rgb(24, 27, 36),
                elevated: Color32::from_rgb(33, 38, 50),
                row_alt: Color32::from_rgb(28, 32, 42),
                border: Color32::from_rgb(46, 52, 68),
                text_primary: Color32::from_rgb(240, 243, 249),
                text_muted: Color32::from_rgb(152, 161, 179),
                accent: Color32::from_rgb(229, 75, 60),
                accent_soft: Color32::from_rgba_unmultiplied(229, 75, 60, 28),
                success: Color32::from_rgb(66, 212, 128),
                success_soft: Color32::from_rgba_unmultiplied(66, 212, 128, 26),
                warning: Color32::from_rgb(245, 176, 65),
                error: Color32::from_rgb(244, 102, 102),
            },
            Self::Light => Palette {
                canvas: Color32::from_rgb(243, 245, 250),
                card: Color32::from_rgb(255, 255, 255),
                elevated: Color32::from_rgb(234, 239, 247),
                row_alt: Color32::from_rgb(248, 250, 253),
                border: Color32::from_rgb(214, 222, 234),
                text_primary: Color32::from_rgb(22, 27, 38),
                text_muted: Color32::from_rgb(94, 106, 128),
                accent: Color32::from_rgb(216, 62, 48),
                accent_soft: Color32::from_rgba_unmultiplied(216, 62, 48, 20),
                success: Color32::from_rgb(20, 148, 78),
                success_soft: Color32::from_rgba_unmultiplied(20, 148, 78, 22),
                warning: Color32::from_rgb(192, 114, 12),
                error: Color32::from_rgb(208, 48, 48),
            },
        }
    }

    fn apply_visuals(self, ctx: &egui::Context) {
        let p = self.palette();
        let mut visuals = match self {
            Self::Dark => {
                ctx.set_theme(egui::ThemePreference::Dark);
                egui::Visuals::dark()
            }
            Self::Light => {
                ctx.set_theme(egui::ThemePreference::Light);
                egui::Visuals::light()
            }
        };

        visuals.panel_fill = p.canvas;
        visuals.window_fill = p.card;
        visuals.faint_bg_color = p.row_alt;
        visuals.extreme_bg_color = p.canvas;
        visuals.window_corner_radius = CornerRadius::same(12);

        visuals.widgets.noninteractive.bg_fill = p.card;
        visuals.widgets.noninteractive.bg_stroke = Stroke::new(1.0, p.border);
        visuals.widgets.noninteractive.fg_stroke = Stroke::new(1.0, p.text_primary);
        visuals.widgets.noninteractive.corner_radius = CornerRadius::same(8);

        visuals.widgets.inactive.bg_fill = p.elevated;
        visuals.widgets.inactive.weak_bg_fill = p.elevated;
        visuals.widgets.inactive.bg_stroke = Stroke::new(1.0, p.border);
        visuals.widgets.inactive.fg_stroke = Stroke::new(1.0, p.text_primary);
        visuals.widgets.inactive.corner_radius = CornerRadius::same(8);

        visuals.widgets.hovered.bg_fill = if self == Self::Dark {
            Color32::from_rgb(46, 53, 70)
        } else {
            Color32::from_rgb(222, 229, 241)
        };
        visuals.widgets.hovered.weak_bg_fill = visuals.widgets.hovered.bg_fill;
        visuals.widgets.hovered.bg_stroke = Stroke::new(1.0, p.accent);
        visuals.widgets.hovered.corner_radius = CornerRadius::same(8);

        visuals.widgets.active.bg_fill = p.accent;
        visuals.widgets.active.weak_bg_fill = p.accent;
        visuals.widgets.active.fg_stroke = Stroke::new(1.0, Color32::WHITE);
        visuals.widgets.active.corner_radius = CornerRadius::same(8);

        visuals.selection.bg_fill = p.accent;
        visuals.selection.stroke = Stroke::new(1.0, Color32::WHITE);

        ctx.set_visuals(visuals);

        let mut style = (*ctx.global_style()).clone();
        style.spacing.item_spacing = Vec2::new(10.0, 8.0);
        style.spacing.button_padding = Vec2::new(12.0, 6.0);
        ctx.set_global_style(style);
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum PresetKind {
    MaxQuality,
    Balanced,
    WebCompact,
    Custom,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum ResizePreset {
    Original,
    Uhd4k,
    Web2048,
    FullHd,
    Social1200,
    Custom,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum OutputChoice {
    /// A new `PlumaJPG` folder next to the photos (the default).
    NextToPhotos,
    Directory,
    Suffix,
    Overwrite,
}

enum WorkerEvent {
    /// Files were collected and output names resolved; the batch is about to start.
    Planned { total: usize, skipped: usize },
    FileDone(FileReport),
    Finished(BatchSummary),
}

/// Launches the native `egui` desktop application, optionally with paths already queued.
pub fn run_gui(initial_paths: Vec<PathBuf>) -> eframe::Result {
    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_inner_size([1040.0, 740.0])
            .with_min_inner_size([820.0, 580.0])
            .with_drag_and_drop(true)
            .with_icon(app_icon()),
        ..Default::default()
    };

    eframe::run_native(
        "PlumaJPG",
        options,
        Box::new(|cc| {
            // Follow the Windows light/dark setting unless the user picked one before.
            let theme = match cc.egui_ctx.system_theme() {
                Some(egui::Theme::Light) => ThemeMode::Light,
                _ => ThemeMode::Dark,
            };
            let mut app = PlumaJpgApp::new(theme);
            app.load_settings();
            app.language.apply();
            app.theme.apply_visuals(&cc.egui_ctx);
            if !initial_paths.is_empty() {
                app.add_paths(initial_paths, &cc.egui_ctx);
            }
            Ok(Box::new(app))
        }),
    )
}

/// The feather icon shown in the title bar and the taskbar.
fn app_icon() -> egui::IconData {
    let png = include_bytes!("../assets/icon.png");
    match image::load_from_memory(png) {
        Ok(img) => {
            let rgba = img.into_rgba8();
            let (width, height) = rgba.dimensions();
            egui::IconData {
                rgba: rgba.into_raw(),
                width,
                height,
            }
        }
        Err(_) => egui::IconData::default(),
    }
}

struct PlumaJpgApp {
    theme: ThemeMode,
    show_advanced: bool,
    /// Settings as last written to disk, to save only when something changed.
    saved_settings: String,
    /// True once the user picks light or dark; until then the Windows setting wins.
    theme_chosen: bool,
    language: Language,
    /// Off in tests, so they never touch the real settings file.
    persist_settings: bool,
    compare: Option<compare::CompareView>,

    queued_inputs: Vec<PathBuf>,
    discovered_count: usize,
    /// Pending background folder scan; the id lets newer scans (or "Limpiar") win.
    scan_rx: Option<Receiver<(u64, usize)>>,
    scan_id: u64,
    confirm_overwrite: bool,

    preset_kind: PresetKind,
    custom_ssim2: f64,
    resize_preset: ResizePreset,
    custom_max_dim: u32,
    preserve_metadata: bool,
    progressive: bool,
    encoder: EncoderBackend,
    keep_original_if_larger: bool,
    chroma: ChromaMode,

    output_choice: OutputChoice,
    suffix: String,
    output_dir: Option<PathBuf>,

    is_running: bool,
    processed_count: usize,
    total_to_process: usize,
    skipped_previous: usize,
    live_original_bytes: u64,
    live_final_bytes: u64,
    reports: Vec<FileReport>,
    last_summary: Option<BatchSummary>,

    rx: Option<Receiver<WorkerEvent>>,
    cancel_flag: Option<Arc<AtomicBool>>,
}

impl PlumaJpgApp {
    fn new(theme: ThemeMode) -> Self {
        Self {
            theme,
            show_advanced: false,
            saved_settings: String::new(),
            theme_chosen: false,
            language: Language::Auto,
            persist_settings: true,
            compare: None,
            queued_inputs: Vec::new(),
            discovered_count: 0,
            scan_rx: None,
            scan_id: 0,
            confirm_overwrite: false,
            preset_kind: PresetKind::Balanced,
            custom_ssim2: 75.0,
            resize_preset: ResizePreset::Original,
            custom_max_dim: 2048,
            preserve_metadata: true,
            progressive: true,
            encoder: EncoderBackend::Mozjpeg,
            keep_original_if_larger: true,
            chroma: ChromaMode::Auto,
            output_choice: OutputChoice::NextToPhotos,
            suffix: "_opt".to_string(),
            output_dir: None,
            is_running: false,
            processed_count: 0,
            total_to_process: 0,
            skipped_previous: 0,
            live_original_bytes: 0,
            live_final_bytes: 0,
            reports: Vec::new(),
            last_summary: None,
            rx: None,
            cancel_flag: None,
        }
    }

    /// Queues paths and counts their images on a background thread, so dropping a huge or
    /// network folder never freezes the window.
    fn add_paths(&mut self, paths: Vec<PathBuf>, ctx: &egui::Context) {
        for p in paths {
            if !self.queued_inputs.contains(&p) {
                self.queued_inputs.push(p);
            }
        }

        self.scan_id += 1;
        let id = self.scan_id;
        let inputs = self.queued_inputs.clone();
        let ctx = ctx.clone();
        let (tx, rx) = mpsc::channel();
        self.scan_rx = Some(rx);
        thread::spawn(move || {
            let count = collect_input_files(&inputs, true).len();
            let _ = tx.send((id, count));
            ctx.request_repaint();
        });
    }

    fn is_scanning(&self) -> bool {
        self.scan_rx.is_some()
    }

    fn poll_scan(&mut self) {
        let Some(rx) = &self.scan_rx else {
            return;
        };
        match rx.try_recv() {
            Ok((id, count)) => {
                if id == self.scan_id {
                    self.discovered_count = count;
                    self.scan_rx = None;
                }
            }
            Err(mpsc::TryRecvError::Disconnected) => self.scan_rx = None,
            Err(mpsc::TryRecvError::Empty) => {}
        }
    }

    fn clear_queue(&mut self) {
        self.scan_id += 1;
        self.scan_rx = None;
        self.queued_inputs.clear();
        self.discovered_count = 0;
        self.reports.clear();
        self.last_summary = None;
        self.total_to_process = 0;
        self.processed_count = 0;
        self.skipped_previous = 0;
    }

    fn build_options(&self) -> OptimizeOptions {
        let preset = match self.preset_kind {
            PresetKind::MaxQuality => QualityPreset::MaxQuality,
            PresetKind::Balanced => QualityPreset::Balanced,
            PresetKind::WebCompact => QualityPreset::WebCompact,
            PresetKind::Custom => QualityPreset::Custom(self.custom_ssim2),
        };

        let max_dimension = match self.resize_preset {
            ResizePreset::Original => None,
            ResizePreset::Uhd4k => Some(3840),
            ResizePreset::Web2048 => Some(2048),
            ResizePreset::FullHd => Some(1920),
            ResizePreset::Social1200 => Some(1200),
            ResizePreset::Custom => Some(self.custom_max_dim.max(64)),
        };

        OptimizeOptions {
            preset,
            max_dimension,
            preserve_metadata: self.preserve_metadata,
            progressive: self.progressive,
            encoder: self.encoder,
            chroma: self.chroma,
            keep_original_if_larger: self.keep_original_if_larger,
            ..Default::default()
        }
    }

    fn resolved_output_mode(&self) -> OutputMode {
        match self.output_choice {
            OutputChoice::Suffix => {
                let clean = if self.suffix.trim().is_empty() {
                    "_opt".to_string()
                } else {
                    self.suffix.trim().to_string()
                };
                OutputMode::Suffix(clean)
            }
            OutputChoice::NextToPhotos => OutputMode::Directory(self.beside_dir()),
            OutputChoice::Directory => OutputMode::Directory(
                self.output_dir.clone().unwrap_or_else(|| self.beside_dir()),
            ),
            OutputChoice::Overwrite => OutputMode::Overwrite,
        }
    }

    /// Serializes the user's choices as `key=value` lines. "Reemplazar los originales" is
    /// never remembered, so a later session can't overwrite photos by surprise.
    fn settings_text(&self) -> String {
        let theme = match (self.theme_chosen, self.theme) {
            (false, _) => "sistema",
            (true, ThemeMode::Dark) => "oscuro",
            (true, ThemeMode::Light) => "claro",
        };
        let uso = match self.preset_kind {
            PresetKind::MaxQuality => "maxima",
            PresetKind::Balanced => "general",
            PresetKind::WebCompact => "web",
            PresetKind::Custom => "manual",
        };
        let reducir = match self.resize_preset {
            ResizePreset::Original => "no",
            ResizePreset::Uhd4k => "3840",
            ResizePreset::Web2048 => "2048",
            ResizePreset::FullHd => "1920",
            ResizePreset::Social1200 => "1200",
            ResizePreset::Custom => "otra",
        };
        let color = match self.chroma {
            ChromaMode::Auto => "auto",
            ChromaMode::Yuv420 => "420",
            ChromaMode::Yuv444 => "444",
        };
        let velocidad = match self.encoder {
            EncoderBackend::Mozjpeg => "liviano",
            EncoderBackend::Classic => "rapido",
        };
        let destino = match self.output_choice {
            OutputChoice::NextToPhotos | OutputChoice::Overwrite => "plumajpg",
            OutputChoice::Directory => "carpeta",
            OutputChoice::Suffix => "sufijo",
        };
        let carpeta = self
            .output_dir
            .as_ref()
            .map(|d| d.display().to_string())
            .unwrap_or_default();
        let idioma = match self.language {
            Language::Auto => "auto",
            Language::Spanish => "es",
            Language::English => "en",
        };
        let flag = |b: bool| if b { "si" } else { "no" };
        format!(
            "tema={theme}\nuso={uso}\ncalidad={:.1}\nreducir={reducir}\nreducir_px={}\n\
             metadatos={}\nprogresivo={}\nconservar={}\ncolor={color}\nvelocidad={velocidad}\n\
             destino={destino}\nsufijo={}\ncarpeta={carpeta}\nidioma={idioma}\n",
            self.custom_ssim2,
            self.custom_max_dim,
            flag(self.preserve_metadata),
            flag(self.progressive),
            flag(self.keep_original_if_larger),
            self.suffix.trim(),
        )
    }

    /// Restores choices saved by `save_settings`; unknown or broken lines are ignored.
    fn load_settings(&mut self) {
        if let Some(text) = settings_path().and_then(|p| std::fs::read_to_string(p).ok()) {
            self.apply_settings_text(&text);
        }
    }

    fn apply_settings_text(&mut self, text: &str) {
        for line in text.lines() {
            let Some((key, value)) = line.split_once('=') else {
                continue;
            };
            let value = value.trim();
            match key.trim() {
                "tema" => match value {
                    "oscuro" => {
                        self.theme = ThemeMode::Dark;
                        self.theme_chosen = true;
                    }
                    "claro" => {
                        self.theme = ThemeMode::Light;
                        self.theme_chosen = true;
                    }
                    _ => {}
                },
                "uso" => match value {
                    "maxima" => self.preset_kind = PresetKind::MaxQuality,
                    "general" => self.preset_kind = PresetKind::Balanced,
                    "web" => self.preset_kind = PresetKind::WebCompact,
                    "manual" => self.preset_kind = PresetKind::Custom,
                    _ => {}
                },
                "calidad" => {
                    if let Ok(v) = value.parse::<f64>() {
                        self.custom_ssim2 = v.clamp(55.0, 92.0);
                    }
                }
                "reducir" => match value {
                    "no" => self.resize_preset = ResizePreset::Original,
                    "3840" => self.resize_preset = ResizePreset::Uhd4k,
                    "2048" => self.resize_preset = ResizePreset::Web2048,
                    "1920" => self.resize_preset = ResizePreset::FullHd,
                    "1200" => self.resize_preset = ResizePreset::Social1200,
                    "otra" => self.resize_preset = ResizePreset::Custom,
                    _ => {}
                },
                "reducir_px" => {
                    if let Ok(v) = value.parse::<u32>() {
                        self.custom_max_dim = v.clamp(64, 16000);
                    }
                }
                "metadatos" => self.preserve_metadata = value != "no",
                "progresivo" => self.progressive = value != "no",
                "conservar" => self.keep_original_if_larger = value != "no",
                "color" => match value {
                    "auto" => self.chroma = ChromaMode::Auto,
                    "420" => self.chroma = ChromaMode::Yuv420,
                    "444" => self.chroma = ChromaMode::Yuv444,
                    _ => {}
                },
                "idioma" => match value {
                    "auto" => self.language = Language::Auto,
                    "es" => self.language = Language::Spanish,
                    "en" => self.language = Language::English,
                    _ => {}
                },
                "velocidad" => match value {
                    "liviano" => self.encoder = EncoderBackend::Mozjpeg,
                    "rapido" => self.encoder = EncoderBackend::Classic,
                    _ => {}
                },
                "destino" => match value {
                    "plumajpg" => self.output_choice = OutputChoice::NextToPhotos,
                    "carpeta" => self.output_choice = OutputChoice::Directory,
                    "sufijo" => self.output_choice = OutputChoice::Suffix,
                    _ => {}
                },
                "sufijo" if !value.is_empty() => self.suffix = value.to_string(),
                "carpeta" if !value.is_empty() => {
                    let dir = PathBuf::from(value);
                    if dir.is_dir() {
                        self.output_dir = Some(dir);
                    }
                }
                _ => {}
            }
        }
        // A remembered folder that no longer exists falls back to the default.
        if self.output_choice == OutputChoice::Directory && self.output_dir.is_none() {
            self.output_choice = OutputChoice::NextToPhotos;
        }
        self.saved_settings = self.settings_text();
    }

    /// Writes the settings when they change (not while a slider is being dragged).
    fn save_settings_if_changed(&mut self, ctx: &egui::Context) {
        if !self.persist_settings || ctx.input(|i| i.pointer.any_down()) {
            return;
        }
        let now = self.settings_text();
        if now == self.saved_settings {
            return;
        }
        if let Some(path) = settings_path() {
            if let Some(dir) = path.parent() {
                let _ = std::fs::create_dir_all(dir);
            }
            let _ = std::fs::write(path, &now);
        }
        self.saved_settings = now;
    }

    /// The `PlumaJPG` folder next to the first queued item: inside a dropped folder, or
    /// beside a dropped file. Earlier results inside it are skipped on later runs.
    fn beside_dir(&self) -> PathBuf {
        let base = self.queued_inputs.first().and_then(|p| {
            if p.is_dir() {
                Some(p.clone())
            } else {
                p.parent().map(PathBuf::from)
            }
        });
        base.unwrap_or_else(|| PathBuf::from(".")).join("PlumaJPG")
    }

    fn start_batch(&mut self, ctx: egui::Context) {
        let inputs = self.queued_inputs.clone();
        let output_mode = self.resolved_output_mode();
        let options = self.build_options();
        let (tx, rx) = mpsc::channel();
        let cancel = Arc::new(AtomicBool::new(false));
        let cancel_worker = Arc::clone(&cancel);

        self.is_running = true;
        self.processed_count = 0;
        self.total_to_process = 0;
        self.skipped_previous = 0;
        self.live_original_bytes = 0;
        self.live_final_bytes = 0;
        self.reports.clear();
        self.last_summary = None;
        self.rx = Some(rx);
        self.cancel_flag = Some(cancel);

        thread::spawn(move || {
            // Scanning and name planning also run here, off the UI thread.
            let items = collect_input_files(&inputs, true);
            let plan = prepare_jobs(&items, &output_mode);
            let jobs = plan.jobs;
            let _ = tx.send(WorkerEvent::Planned {
                total: jobs.len(),
                skipped: plan.skipped_previous_outputs,
            });
            ctx.request_repaint();

            let summary = run_batch(
                &jobs,
                &options,
                &output_mode,
                None,
                Some(cancel_worker),
                |report| {
                    let _ = tx.send(WorkerEvent::FileDone(report));
                    ctx.request_repaint();
                },
            );
            let _ = tx.send(WorkerEvent::Finished(summary));
            ctx.request_repaint();
        });
    }

    fn poll_worker(&mut self) {
        let Some(rx) = &self.rx else {
            return;
        };

        let mut finished = false;
        while let Ok(event) = rx.try_recv() {
            match event {
                WorkerEvent::Planned { total, skipped } => {
                    self.total_to_process = total;
                    self.skipped_previous = skipped;
                }
                WorkerEvent::FileDone(report) => {
                    self.processed_count += 1;
                    if !matches!(report.status, FileStatus::Failed(_)) {
                        self.live_original_bytes += report.original_size as u64;
                        self.live_final_bytes += report.final_size as u64;
                    }
                    self.reports.push(report);
                }
                WorkerEvent::Finished(summary) => {
                    self.last_summary = Some(summary);
                    self.is_running = false;
                    finished = true;
                }
            }
        }

        if finished {
            self.rx = None;
            self.cancel_flag = None;
        }
    }

    fn handle_dropped_files(&mut self, ctx: &egui::Context) {
        let dropped = ctx.input(|i| i.raw.dropped_files.clone());
        if !dropped.is_empty() && !self.is_running {
            let paths = dropped
                .into_iter()
                .map(|file| file.path().to_path_buf())
                .collect::<Vec<_>>();
            self.add_paths(paths, ctx);
        }
    }

    fn open_output_folder(&self) {
        let target = match self.output_choice {
            OutputChoice::NextToPhotos | OutputChoice::Directory => {
                match self.resolved_output_mode() {
                    OutputMode::Directory(dir) => dir,
                    _ => PathBuf::from("."),
                }
            }
            OutputChoice::Suffix | OutputChoice::Overwrite => self
                .reports
                .iter()
                .rev()
                .find_map(|r| r.output_path.as_ref().and_then(|p| p.parent()))
                .map(PathBuf::from)
                .or_else(|| {
                    self.queued_inputs.first().and_then(|p| {
                        if p.is_dir() {
                            Some(p.clone())
                        } else {
                            p.parent().map(PathBuf::from)
                        }
                    })
                })
                .unwrap_or_else(|| PathBuf::from(".")),
        };

        let opener = if cfg!(target_os = "windows") {
            "explorer"
        } else if cfg!(target_os = "macos") {
            "open"
        } else {
            "xdg-open"
        };
        let _ = Command::new(opener).arg(target).spawn();
    }

    fn draw_header(&mut self, ui: &mut egui::Ui, ctx: &egui::Context, p: Palette) {
        ui.horizontal(|ui| {
            // Custom vector brand mark
            let (badge_rect, _) = ui.allocate_exact_size(Vec2::splat(34.0), egui::Sense::hover());
            let painter = ui.painter();
            painter.rect_filled(badge_rect, CornerRadius::same(9), p.accent);
            let center = badge_rect.center();
            painter.circle_stroke(center, 9.5, Stroke::new(2.0, Color32::WHITE));
            painter.circle_filled(center, 3.2, Color32::WHITE);

            ui.add_space(4.0);
            ui.label(
                RichText::new("PlumaJPG")
                    .size(20.0)
                    .strong()
                    .color(p.text_primary),
            );
            ui.label(
                RichText::new(tr("Fotos más livianas, misma calidad", "Lighter photos, same quality"))
                    .size(13.0)
                    .color(p.text_muted),
            );

            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                let (theme_label, theme_hint) = match self.theme {
                    ThemeMode::Dark => (
                        tr("Tema claro", "Light theme"),
                        tr("Cambiar a colores claros", "Switch to light colors"),
                    ),
                    ThemeMode::Light => (
                        tr("Tema oscuro", "Dark theme"),
                        tr("Cambiar a colores oscuros", "Switch to dark colors"),
                    ),
                };
                if ui
                    .add(egui::Button::new(RichText::new(theme_label).size(12.0)).frame(false))
                    .on_hover_text(theme_hint)
                    .clicked()
                {
                    self.theme = match self.theme {
                        ThemeMode::Dark => ThemeMode::Light,
                        ThemeMode::Light => ThemeMode::Dark,
                    };
                    self.theme_chosen = true;
                    self.theme.apply_visuals(ctx);
                }

                let adv_label = if self.show_advanced {
                    tr("Ocultar opciones", "Hide options")
                } else {
                    tr("Más opciones", "More options")
                };
                if ui
                    .selectable_label(self.show_advanced, adv_label)
                    .on_hover_text(tr(
                        "Tamaño, nombre de los archivos y ajustes técnicos",
                        "Size, file names and technical settings",
                    ))
                    .clicked()
                {
                    self.show_advanced = !self.show_advanced;
                }
            });
        });
    }

    fn pick_photos(&mut self, ctx: &egui::Context) {
        if let Some(files) = rfd::FileDialog::new()
            .add_filter(
                tr("Imágenes", "Images"),
                &["jpg", "jpeg", "png", "webp", "tif", "tiff", "bmp"],
            )
            .pick_files()
        {
            self.add_paths(files, ctx);
        }
    }

    fn draw_dropzone(&mut self, ui: &mut egui::Ui, ctx: &egui::Context, p: Palette) {
        let is_hovering = ctx.input(|i| !i.raw.hovered_files.is_empty());
        let (fill, stroke_color) = if is_hovering {
            (p.accent_soft, p.accent)
        } else {
            (p.card, p.border)
        };

        egui::Frame::NONE
            .fill(fill)
            .stroke(Stroke::new(if is_hovering { 2.0 } else { 1.2 }, stroke_color))
            .corner_radius(CornerRadius::same(14))
            .inner_margin(egui::Margin::symmetric(18, 18))
            .show(ui, |ui| {
                ui.set_min_width(ui.available_width());
                ui.vertical_centered(|ui| {
                    // Upload arrow
                    let (icon_rect, _) =
                        ui.allocate_exact_size(Vec2::splat(40.0), egui::Sense::hover());
                    let painter = ui.painter();
                    painter.rect_filled(icon_rect, CornerRadius::same(10), p.accent_soft);
                    let c = icon_rect.center();
                    let s = Stroke::new(2.2, p.accent);
                    painter.line_segment([Pos2::new(c.x, c.y + 7.0), Pos2::new(c.x, c.y - 8.0)], s);
                    painter.line_segment([Pos2::new(c.x - 6.0, c.y - 2.0), Pos2::new(c.x, c.y - 8.0)], s);
                    painter.line_segment([Pos2::new(c.x + 6.0, c.y - 2.0), Pos2::new(c.x, c.y - 8.0)], s);
                    painter.line_segment([Pos2::new(c.x - 9.0, c.y + 11.0), Pos2::new(c.x + 9.0, c.y + 11.0)], s);
                    ui.add_space(4.0);

                    let headline = if is_hovering {
                        tr("Suelta aquí tus fotos", "Drop your photos here").to_string()
                    } else if self.is_scanning() {
                        tr("Buscando fotos…", "Looking for photos…").to_string()
                    } else if self.discovered_count == 1 {
                        tr("1 foto lista", "1 photo ready").to_string()
                    } else if self.discovered_count > 1 {
                        trf!("{} fotos listas", "{} photos ready", self.discovered_count)
                    } else {
                        tr("Arrastra tus fotos o carpetas aquí", "Drag your photos or folders here").to_string()
                    };
                    ui.label(
                        RichText::new(headline)
                            .size(17.0)
                            .strong()
                            .color(p.text_primary),
                    );
                    let sub = if self.discovered_count > 0 {
                        tr("Puedes arrastrar más fotos o carpetas aquí", "You can drag more photos or folders here")
                    } else {
                        tr("JPG, PNG, WebP, TIFF o BMP", "JPG, PNG, WebP, TIFF or BMP")
                    };
                    ui.label(RichText::new(sub).size(12.5).color(p.text_muted));
                    ui.add_space(6.0);

                    ui.add_enabled_ui(!self.is_running, |ui| {
                        // Center the button row by measuring it first.
                        let show_clear = self.discovered_count > 0
                            || !self.reports.is_empty()
                            || self.is_scanning();
                        let row_width = if show_clear { 384.0 } else { 280.0 };
                        let pad = ((ui.available_width() - row_width) / 2.0).max(0.0);
                        ui.horizontal(|ui| {
                            ui.add_space(pad);
                            if ui
                                .add_sized([130.0, 32.0], egui::Button::new(tr("Agregar fotos", "Add photos")))
                                .clicked()
                            {
                                self.pick_photos(ctx);
                            }
                            if ui
                                .add_sized([140.0, 32.0], egui::Button::new(tr("Agregar carpeta", "Add folder")))
                                .clicked()
                                && let Some(dir) = rfd::FileDialog::new().pick_folder()
                            {
                                self.add_paths(vec![dir], ctx);
                            }
                            if show_clear
                                && ui
                                    .add_sized(
                                        [94.0, 32.0],
                                        egui::Button::new(
                                            RichText::new(tr("Quitar todas", "Remove all")).color(p.text_muted),
                                        )
                                        .frame(false),
                                    )
                                    .clicked()
                            {
                                self.clear_queue();
                            }
                        });
                    });
                });
            });
    }

    fn draw_purpose(&mut self, ui: &mut egui::Ui, p: Palette) {
        ui.label(
            RichText::new(tr("¿Para qué son las fotos?", "What are the photos for?"))
                .size(14.0)
                .strong()
                .color(p.text_primary),
        );
        ui.add_space(2.0);
        ui.add_enabled_ui(!self.is_running, |ui| {
            ui.columns(3, |cols| {
                let options = [
                    (
                        PresetKind::MaxQuality,
                        tr("Guardar o imprimir", "Keep or print"),
                        tr("La máxima calidad", "Highest quality"),
                    ),
                    (
                        PresetKind::Balanced,
                        tr("Uso general", "General use"),
                        tr("Recomendado", "Recommended"),
                    ),
                    (
                        PresetKind::WebCompact,
                        tr("Web y envío", "Web and sharing"),
                        tr("Lo más liviano", "Smallest files"),
                    ),
                ];
                for (col, (kind, title, sub)) in options.into_iter().enumerate() {
                    if purpose_card(&mut cols[col], self.preset_kind == kind, title, sub, p) {
                        self.preset_kind = kind;
                    }
                }
            });
        });
        if self.preset_kind == PresetKind::Custom {
            ui.label(
                RichText::new(trf!(
                    "Usando una calidad personalizada ({:.0}). Cámbiala en «Más opciones».",
                    "Using a custom quality ({:.0}). Change it in “More options”.",
                    self.custom_ssim2
                ))
                .size(12.0)
                .color(p.text_muted),
            );
        }
    }

    fn destination_text(&self) -> (String, bool) {
        match self.output_choice {
            OutputChoice::NextToPhotos => (
                tr(
                    "Se guardan en una carpeta nueva «PlumaJPG» junto a tus fotos. Tus originales no se tocan.",
                    "Saved in a new “PlumaJPG” folder next to your photos. Your originals stay untouched.",
                )
                .to_string(),
                false,
            ),
            OutputChoice::Directory => {
                let name = self
                    .output_dir
                    .as_ref()
                    .and_then(|d| d.file_name().and_then(|n| n.to_str()))
                    .unwrap_or("PlumaJPG");
                (
                    trf!(
                        "Se guardan en la carpeta «{name}». Tus originales no se tocan.",
                        "Saved in the “{name}” folder. Your originals stay untouched."
                    ),
                    false,
                )
            }
            OutputChoice::Suffix => {
                let suffix = if self.suffix.trim().is_empty() {
                    "_opt"
                } else {
                    self.suffix.trim()
                };
                (
                    trf!(
                        "Se guardan junto a cada foto, con «{suffix}» al final del nombre. Tus originales no se tocan.",
                        "Saved next to each photo, with “{suffix}” at the end of the name. Your originals stay untouched."
                    ),
                    false,
                )
            }
            OutputChoice::Overwrite => (
                tr(
                    "Las fotos optimizadas reemplazan a los originales.",
                    "The optimized photos replace the originals.",
                )
                .to_string(),
                true,
            ),
        }
    }

    fn draw_destination(&mut self, ui: &mut egui::Ui, p: Palette) {
        let (text, is_warning) = self.destination_text();
        ui.horizontal_wrapped(|ui| {
            let color = if is_warning { p.warning } else { p.text_muted };
            let label = ui.label(RichText::new(text).size(12.5).color(color));
            if matches!(
                self.output_choice,
                OutputChoice::NextToPhotos | OutputChoice::Directory
            ) && !self.queued_inputs.is_empty()
                && let OutputMode::Directory(dir) = self.resolved_output_mode()
            {
                label.on_hover_text(dir.display().to_string());
            }
            if !self.is_running
                && ui
                    .add(
                        egui::Button::new(RichText::new(tr("Cambiar", "Change")).size(12.5).color(p.accent))
                            .frame(false),
                    )
                    .clicked()
            {
                self.show_advanced = true;
            }
        });
    }

    fn draw_main_button(&mut self, ui: &mut egui::Ui, ctx: &egui::Context, p: Palette) {
        let size = Vec2::new(ui.available_width(), 44.0);
        if self.is_running {
            let btn = egui::Button::new(RichText::new(tr("Cancelar", "Cancel")).size(15.0).strong())
                .corner_radius(CornerRadius::same(10));
            if ui.add_sized(size, btn).clicked()
                && let Some(flag) = &self.cancel_flag
            {
                flag.store(true, Ordering::Relaxed);
            }
            return;
        }

        let label = if self.is_scanning() {
            tr("Buscando fotos…", "Looking for photos…").to_string()
        } else if self.discovered_count == 0 {
            tr("Agrega fotos para empezar", "Add photos to start").to_string()
        } else if self.discovered_count == 1 {
            tr("Optimizar 1 foto", "Optimize 1 photo").to_string()
        } else {
            trf!("Optimizar {} fotos", "Optimize {} photos", self.discovered_count)
        };
        let btn = egui::Button::new(
            RichText::new(label)
                .size(15.0)
                .strong()
                .color(Color32::WHITE),
        )
        .fill(p.accent)
        .corner_radius(CornerRadius::same(10));

        if ui.add_sized(size, btn).clicked() && !self.is_scanning() {
            if self.discovered_count == 0 {
                self.pick_photos(ctx);
            } else if self.output_choice == OutputChoice::Overwrite {
                self.confirm_overwrite = true;
            } else {
                self.start_batch(ctx.clone());
            }
        }
    }

    fn draw_advanced(&mut self, ui: &mut egui::Ui, p: Palette) {
        let heading = |ui: &mut egui::Ui, text: &str| {
            ui.label(
                RichText::new(text)
                    .size(13.0)
                    .strong()
                    .color(p.text_primary),
            );
        };

        ui.add_enabled_ui(!self.is_running, |ui| {
            draw_card(ui, p, |ui| {
                ui.columns(2, |cols| {
                    // Left: where and how big.
                    let ui = &mut cols[0];
                    heading(ui, tr("Dónde guardar", "Where to save"));
                    ui.radio_value(
                        &mut self.output_choice,
                        OutputChoice::NextToPhotos,
                        tr(
                            "En una carpeta nueva «PlumaJPG» junto a tus fotos",
                            "In a new “PlumaJPG” folder next to your photos",
                        ),
                    );
                    ui.horizontal(|ui| {
                        ui.radio_value(
                            &mut self.output_choice,
                            OutputChoice::Directory,
                            tr("En otra carpeta", "In another folder"),
                        );
                        if self.output_choice == OutputChoice::Directory {
                            let name = self
                                .output_dir
                                .as_ref()
                                .and_then(|d| d.file_name().and_then(|n| n.to_str()))
                                .unwrap_or(tr("sin elegir", "not chosen"))
                                .to_string();
                            if ui.small_button(tr("Elegir…", "Choose…")).clicked()
                                && let Some(dir) = rfd::FileDialog::new().pick_folder()
                            {
                                self.output_dir = Some(dir);
                            }
                            ui.label(RichText::new(name).size(12.0).color(p.text_muted));
                        }
                    });
                    ui.horizontal(|ui| {
                        ui.radio_value(
                            &mut self.output_choice,
                            OutputChoice::Suffix,
                            tr("Junto a cada foto, con", "Next to each photo, with"),
                        );
                        ui.add(egui::TextEdit::singleline(&mut self.suffix).desired_width(56.0));
                        ui.label(RichText::new(tr("en el nombre", "in the name")).size(12.0).color(p.text_muted));
                    });
                    ui.radio_value(
                        &mut self.output_choice,
                        OutputChoice::Overwrite,
                        RichText::new(tr("Reemplazar los originales", "Replace the originals")).color(p.warning),
                    );

                    ui.add_space(6.0);
                    heading(ui, tr("Reducir tamaño", "Reduce size"));
                    ui.horizontal(|ui| {
                        egui::ComboBox::from_id_salt("resize_preset")
                            .width(190.0)
                            .selected_text(resize_label(self.resize_preset))
                            .show_ui(ui, |ui| {
                                for preset in [
                                    ResizePreset::Original,
                                    ResizePreset::Uhd4k,
                                    ResizePreset::Web2048,
                                    ResizePreset::FullHd,
                                    ResizePreset::Social1200,
                                    ResizePreset::Custom,
                                ] {
                                    ui.selectable_value(
                                        &mut self.resize_preset,
                                        preset,
                                        resize_label(preset),
                                    );
                                }
                            });
                        if self.resize_preset == ResizePreset::Custom {
                            ui.add(
                                egui::DragValue::new(&mut self.custom_max_dim)
                                    .range(64..=16000)
                                    .suffix(" px"),
                            );
                        }
                    });
                    ui.label(
                        RichText::new(tr(
                            "Achica solo las fotos más grandes que esa medida.",
                            "Only shrinks photos larger than that size.",
                        ))
                            .size(11.5)
                            .color(p.text_muted),
                    );

                    // Right: quality and technical settings.
                    let ui = &mut cols[1];
                    heading(ui, tr("Calidad", "Quality"));
                    let mut custom = self.preset_kind == PresetKind::Custom;
                    if ui
                        .checkbox(&mut custom, tr("Elegir la calidad a mano", "Choose the quality by hand"))
                        .changed()
                    {
                        self.preset_kind = if custom {
                            PresetKind::Custom
                        } else {
                            PresetKind::Balanced
                        };
                    }
                    if self.preset_kind == PresetKind::Custom {
                        ui.add(
                            egui::Slider::new(&mut self.custom_ssim2, 55.0..=92.0)
                                .step_by(0.5)
                                .text(tr("calidad", "quality")),
                        )
                        .on_hover_text(
                            tr(
                                "Nivel de calidad SSIMULACRA2: 70 ~ web, 75 ~ uso general, 82 ~ máxima",
                                "SSIMULACRA2 quality level: 70 ~ web, 75 ~ general use, 82 ~ highest",
                            ),
                        );
                    }

                    ui.add_space(6.0);
                    heading(ui, tr("Ajustes técnicos", "Technical settings"));
                    ui.checkbox(
                        &mut self.preserve_metadata,
                        tr(
                            "Conservar los datos de la foto (fecha, cámara, GPS, color)",
                            "Keep the photo’s data (date, camera, GPS, color)",
                        ),
                    );
                    ui.checkbox(
                        &mut self.keep_original_if_larger,
                        tr(
                            "Si no se puede achicar, dejar la foto como está",
                            "If it can’t get smaller, leave the photo as it is",
                        ),
                    );
                    ui.checkbox(
                        &mut self.progressive,
                        tr("Carga progresiva (para web)", "Progressive loading (for the web)"),
                    );
                    ui.horizontal_wrapped(|ui| {
                        ui.label(RichText::new(tr("Color:", "Color:")).size(12.0).color(p.text_muted));
                        ui.selectable_value(&mut self.chroma, ChromaMode::Auto, tr("Automático", "Automatic"));
                        ui.selectable_value(&mut self.chroma, ChromaMode::Yuv420, "4:2:0");
                        ui.selectable_value(&mut self.chroma, ChromaMode::Yuv444, "4:4:4");
                    });
                    ui.horizontal_wrapped(|ui| {
                        ui.label(RichText::new(tr("Velocidad:", "Speed:")).size(12.0).color(p.text_muted));
                        ui.selectable_value(
                            &mut self.encoder,
                            EncoderBackend::Mozjpeg,
                            tr("Archivos más livianos", "Smaller files"),
                        )
                        .on_hover_text(tr(
                            "mozjpeg: archivos más pequeños, más lento",
                            "mozjpeg: smaller files, slower",
                        ));
                        ui.selectable_value(&mut self.encoder, EncoderBackend::Classic, tr("Más rápido", "Faster"))
                            .on_hover_text(tr(
                                "Unas 2 veces más veloz, archivos ~12 % más grandes",
                                "About 2x faster, files ~12% larger",
                            ));
                    });
                    ui.horizontal_wrapped(|ui| {
                        ui.label(
                            RichText::new(tr("Idioma:", "Language:"))
                                .size(12.0)
                                .color(p.text_muted),
                        );
                        let before = self.language;
                        ui.selectable_value(
                            &mut self.language,
                            Language::Auto,
                            tr("Automático", "Automatic"),
                        )
                        .on_hover_text(tr("El idioma de tu sistema", "Your system's language"));
                        ui.selectable_value(&mut self.language, Language::Spanish, "Español");
                        ui.selectable_value(&mut self.language, Language::English, "English");
                        if self.language != before {
                            self.language.apply();
                        }
                    });
                });
            });
        });
    }

    fn draw_progress_and_summary(&self, ui: &mut egui::Ui, p: Palette) {
        if self.is_running {
            let progress = if self.total_to_process > 0 {
                self.processed_count as f32 / self.total_to_process as f32
            } else {
                0.0
            };
            let text = if self.total_to_process == 0 {
                tr("Preparando…", "Getting ready…").to_string()
            } else {
                trf!(
                    "Optimizando {} de {}…",
                    "Optimizing {} of {}…",
                    (self.processed_count + 1).min(self.total_to_process),
                    self.total_to_process
                )
            };
            ui.label(RichText::new(text).size(13.0).color(p.text_primary));
            // Drawn by hand so the track stays visible on the dark canvas.
            let (rect, _) = ui.allocate_exact_size(
                Vec2::new(ui.available_width(), 10.0),
                egui::Sense::hover(),
            );
            let painter = ui.painter();
            painter.rect_filled(rect, CornerRadius::same(5), p.elevated);
            let mut done = rect;
            done.set_width((rect.width() * progress).max(10.0));
            painter.rect_filled(done, CornerRadius::same(5), p.accent);
            return;
        }

        let Some(summary) = &self.last_summary else {
            return;
        };
        let saved = self.live_original_bytes.saturating_sub(self.live_final_bytes);
        let pct = if self.live_original_bytes > 0 {
            saved as f64 / self.live_original_bytes as f64 * 100.0
        } else {
            0.0
        };

        egui::Frame::NONE
            .fill(p.success_soft)
            .corner_radius(CornerRadius::same(10))
            .inner_margin(egui::Margin::symmetric(14, 10))
            .show(ui, |ui| {
                ui.set_min_width(ui.available_width());
                ui.horizontal(|ui| {
                    ui.vertical(|ui| {
                        let saved_text = format_bytes(saved);
                        let headline = match summary.cancelled {
                            true => trf!(
                                "Cancelado: ahorraste {saved_text} ({pct:.0} %)",
                                "Cancelled: you saved {saved_text} ({pct:.0}%)"
                            ),
                            false => trf!(
                                "Listo: ahorraste {saved_text} ({pct:.0} %)",
                                "Done: you saved {saved_text} ({pct:.0}%)"
                            ),
                        };
                        ui.label(
                            RichText::new(headline)
                            .size(16.0)
                            .strong()
                            .color(p.success),
                        );
                        let mut parts = Vec::new();
                        match summary.optimized_count {
                            0 => {}
                            1 => parts.push(tr("1 foto optimizada", "1 photo optimized").to_string()),
                            n => parts.push(trf!("{n} fotos optimizadas", "{n} photos optimized")),
                        }
                        match summary.kept_original_count {
                            0 => {}
                            1 => parts.push(tr("1 ya estaba óptima", "1 was already optimal").to_string()),
                            n => parts.push(trf!("{n} ya estaban óptimas", "{n} were already optimal")),
                        }
                        if summary.failed_count > 0 {
                            parts.push(trf!("{} con error", "{} failed", summary.failed_count));
                        }
                        let mut detail = trf!(
                            "De {} a {}",
                            "From {} to {}",
                            format_bytes(self.live_original_bytes),
                            format_bytes(self.live_final_bytes)
                        );
                        if !parts.is_empty() {
                            detail = format!("{detail} · {}", parts.join(" · "));
                        }
                        ui.label(RichText::new(detail).size(12.5).color(p.text_muted));
                        if self.skipped_previous > 0 {
                            ui.label(
                                RichText::new(trf!(
                                    "Se omitieron {} archivos que ya eran resultados de PlumaJPG.",
                                    "Skipped {} files that were already PlumaJPG results.",
                                    self.skipped_previous
                                ))
                                .size(11.5)
                                .color(p.text_muted),
                            );
                        }
                    });
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        if ui
                            .add_sized([130.0, 34.0], egui::Button::new(tr("Abrir carpeta", "Open folder")))
                            .clicked()
                        {
                            self.open_output_folder();
                        }
                    });
                });
            });

        // Failures get their own line with the most common reason, so a full disk or a
        // read-only folder is obvious without reading the table.
        if summary.failed_count > 0 {
            let mut reasons: Vec<(&str, usize)> = Vec::new();
            for report in &self.reports {
                if let FileStatus::Failed(msg) = &report.status {
                    let short = short_reason(msg);
                    match reasons.iter_mut().find(|(r, _)| *r == short) {
                        Some((_, n)) => *n += 1,
                        None => reasons.push((short, 1)),
                    }
                }
            }
            reasons.sort_by(|a, b| b.1.cmp(&a.1));
            let lead = if summary.failed_count == 1 {
                tr("1 foto no se pudo procesar", "1 photo couldn’t be processed").to_string()
            } else {
                trf!(
                    "{} fotos no se pudieron procesar",
                    "{} photos couldn’t be processed",
                    summary.failed_count
                )
            };
            let detail = reasons.first().map(|(r, _)| *r).unwrap_or("");
            ui.add_space(4.0);
            egui::Frame::NONE
                .fill(p.error.gamma_multiply(0.12))
                .corner_radius(CornerRadius::same(10))
                .inner_margin(egui::Margin::symmetric(14, 8))
                .show(ui, |ui| {
                    ui.set_min_width(ui.available_width());
                    ui.label(
                        RichText::new(format!("{lead}. {detail}"))
                            .size(13.0)
                            .color(p.error),
                    );
                    if reasons.len() > 1 {
                        ui.label(
                            RichText::new(tr(
                                "Pasa el mouse sobre cada error de la tabla para ver el motivo.",
                                "Hover over each error in the table to see why.",
                            ))
                                .size(11.5)
                                .color(p.text_muted),
                        );
                    }
                });
        }
    }

    fn draw_overwrite_modal(&mut self, ctx: &egui::Context, p: Palette) {
        let modal = egui::Modal::new(egui::Id::unique("confirm_overwrite")).show(ctx, |ui| {
            ui.set_width(420.0);
            ui.label(
                RichText::new(tr("¿Reemplazar los originales?", "Replace the originals?"))
                    .size(17.0)
                    .strong()
                    .color(p.text_primary),
            );
            ui.add_space(6.0);
            ui.label(
                RichText::new(trf!(
                    "Se procesarán {} imagen(es). Los JPEG originales se sobrescriben y no \
                     se pueden recuperar desde PlumaJPG. Los PNG, WebP, TIFF y BMP no se \
                     tocan: se guarda un .jpg nuevo a su lado.",
                    "{} image(s) will be processed. The original JPEGs are overwritten and \
                     can’t be recovered from PlumaJPG. PNG, WebP, TIFF and BMP files are not \
                     touched: a new .jpg is saved next to them.",
                    self.discovered_count
                ))
                .color(p.text_muted),
            );
            ui.add_space(12.0);

            let mut decision = None;
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                let confirm = egui::Button::new(
                    RichText::new(tr("Reemplazar", "Replace")).strong().color(Color32::WHITE),
                )
                .fill(p.accent)
                .corner_radius(CornerRadius::same(8));
                if ui.add(confirm).clicked() {
                    decision = Some(true);
                }
                if ui.button(tr("Cancelar", "Cancel")).clicked() {
                    decision = Some(false);
                }
            });
            decision
        });

        if modal.should_close() {
            self.confirm_overwrite = false;
        }
        match modal.inner {
            Some(true) => {
                self.confirm_overwrite = false;
                self.start_batch(ctx.clone());
            }
            Some(false) => self.confirm_overwrite = false,
            None => {}
        }
    }

    /// Results table. Only the rows inside the viewport are laid out, so it stays fast with
    /// thousands of files; columns have fixed proportions so they don't jump while scrolling.
    /// Returns the index (into `reports`) of a row the user clicked to compare.
    fn draw_results_table(&self, ui: &mut egui::Ui, p: Palette) -> Option<usize> {
        if self.reports.is_empty() {
            return None;
        }
        let mut clicked = None;
        if self.reports.iter().any(is_comparable) {
            ui.label(
                RichText::new(tr(
                    "Haz clic en una foto para comparar el antes y el después.",
                    "Click a photo to compare before and after.",
                ))
                    .size(12.0)
                    .color(p.text_muted),
            );
        }

        const ROW_HEIGHT: f32 = 26.0;
        const COLUMN_SHARES: [f32; 5] = [0.34, 0.13, 0.13, 0.14, 0.26];
        let headers: [&str; 5] = [
            tr("Foto", "Photo"),
            tr("Antes", "Before"),
            tr("Después", "After"),
            tr("Ahorro", "Saved"),
            tr("Estado", "Status"),
        ];

        draw_card(ui, p, |ui| {
            let total_width = ui.available_width();
            let widths = COLUMN_SHARES.map(|share| share * total_width);

            table_row(ui, &widths, ROW_HEIGHT, None, |ui, col| {
                ui.add(
                    egui::Label::new(RichText::new(headers[col]).strong().color(p.text_muted))
                        .truncate(),
                );
            });
            ui.separator();

            ui.spacing_mut().item_spacing.y = 0.0;
            egui::ScrollArea::vertical()
                .auto_shrink([false, false])
                .show_rows(ui, ROW_HEIGHT, self.reports.len(), |ui, range| {
                    for row in range {
                        // Newest first.
                        let report = &self.reports[self.reports.len() - 1 - row];
                        let stripe = (row % 2 == 1).then_some(p.row_alt);
                        let response = table_row(ui, &widths, ROW_HEIGHT, stripe, |ui, col| {
                            draw_result_cell(ui, report, col, p);
                        });
                        if is_comparable(report) {
                            let response =
                                response.on_hover_cursor(egui::CursorIcon::PointingHand);
                            if response.hovered() {
                                ui.painter().rect_stroke(
                                    response.rect,
                                    CornerRadius::same(4),
                                    Stroke::new(1.0, p.accent),
                                    egui::StrokeKind::Inside,
                                );
                            }
                            if response.clicked() {
                                clicked = Some(self.reports.len() - 1 - row);
                            }
                        }
                    }
                });
        });
        clicked
    }
}

/// Lays out one fixed-height table row, calling `cell` once per column.
fn table_row(
    ui: &mut egui::Ui,
    widths: &[f32; 5],
    height: f32,
    stripe: Option<Color32>,
    mut cell: impl FnMut(&mut egui::Ui, usize),
) -> egui::Response {
    let total: f32 = widths.iter().sum();
    let (rect, response) = ui.allocate_exact_size(Vec2::new(total, height), egui::Sense::click());
    if let Some(fill) = stripe {
        ui.painter().rect_filled(rect, CornerRadius::same(4), fill);
    }

    let mut x = rect.left();
    for (col, &width) in widths.iter().enumerate() {
        let cell_rect = egui::Rect::from_min_size(
            Pos2::new(x, rect.top()),
            Vec2::new(width, height),
        )
        .shrink2(Vec2::new(6.0, 0.0));
        let mut cell_ui = ui.new_child(
            egui::UiBuilder::new()
                .max_rect(cell_rect)
                .layout(Layout::left_to_right(Align::Center)),
        );
        cell_ui.set_clip_rect(cell_rect.intersect(ui.clip_rect()));
        cell(&mut cell_ui, col);
        x += width;
    }
    response
}

/// A result can be compared when a separate optimized file exists next to the original.
fn is_comparable(report: &FileReport) -> bool {
    matches!(
        report.status,
        FileStatus::Optimized { .. } | FileStatus::Lossless
    ) && report
        .output_path
        .as_ref()
        .is_some_and(|out| out != &report.input_path && out.is_file() && report.input_path.is_file())
}

/// Technical details shown on hover over the status, so the table itself stays plain.
fn technical_details(report: &FileReport) -> String {
    let size = if report.width > 0 {
        format!("{}x{} px", report.width, report.height)
    } else {
        String::new()
    };
    let detail = match &report.status {
        FileStatus::Optimized {
            chosen_quality,
            ssimulacra2,
            resized,
        } => {
            let score = ssimulacra2
                .map(|s| format!("{s:.1}"))
                .unwrap_or_else(|| "-".into());
            let resized = if *resized { tr(" · tamaño reducido", " · size reduced") } else { "" };
            trf!(
                "Calidad JPEG {chosen_quality} · SSIMULACRA2 {score}{resized}",
                "JPEG quality {chosen_quality} · SSIMULACRA2 {score}{resized}"
            )
        }
        FileStatus::Lossless => tr(
            "Recomprimida sin pérdida: los píxeles son idénticos",
            "Recompressed losslessly: the pixels are identical",
        )
        .into(),
        FileStatus::KeptOriginal => tr(
            "No se logró achicar sin perder calidad",
            "Couldn’t get smaller without losing quality",
        )
        .into(),
        FileStatus::Failed(err) => err.clone(),
    };
    let out = report
        .output_path
        .as_ref()
        .map(|o| trf!("\nGuardada en: {}", "\nSaved as: {}", o.display()))
        .unwrap_or_default();
    format!("{size}\n{detail}{out}").trim_start().to_string()
}

fn draw_result_cell(ui: &mut egui::Ui, report: &FileReport, col: usize, p: Palette) {
    // Not selectable, so a click on the text reaches the row underneath (it opens the comparison).
    let text = |ui: &mut egui::Ui, rich: RichText| {
        ui.add(egui::Label::new(rich).truncate().selectable(false))
    };
    let failed = matches!(report.status, FileStatus::Failed(_));
    match col {
        0 => {
            let name = report
                .input_path
                .file_name()
                .and_then(|n| n.to_str())
                .unwrap_or(tr("archivo", "file"));
            text(ui, RichText::new(name).color(p.text_primary))
                .on_hover_text(report.input_path.display().to_string());
        }
        1 => {
            text(
                ui,
                RichText::new(format_bytes(report.original_size as u64)).color(p.text_muted),
            );
        }
        2 => {
            let value = if failed {
                "-".to_string()
            } else {
                format_bytes(report.final_size as u64)
            };
            text(ui, RichText::new(value).color(p.text_primary));
        }
        3 => {
            if failed || report.bytes_saved() == 0 {
                text(ui, RichText::new("-").color(p.text_muted));
            } else {
                text(
                    ui,
                    RichText::new(trf!(
                        "{:.0} % menos",
                        "{:.0}% smaller",
                        report.savings_percent()
                    ))
                        .strong()
                        .color(p.success),
                );
            }
        }
        _ => {
            let (label, color) = match &report.status {
                FileStatus::Optimized { resized: true, .. } => {
                    (tr("Optimizada y achicada", "Optimized and resized"), p.text_muted)
                }
                FileStatus::Optimized { .. } | FileStatus::Lossless => {
                    (tr("Optimizada", "Optimized"), p.text_muted)
                }
                FileStatus::KeptOriginal => (tr("Ya estaba óptima", "Already optimal"), p.text_muted),
                FileStatus::Failed(msg) => (short_reason(msg), p.error),
            };
            text(ui, RichText::new(label).size(12.5).color(color))
                .on_hover_text(technical_details(report));
        }
    }
}

fn draw_card(ui: &mut egui::Ui, p: Palette, add_contents: impl FnOnce(&mut egui::Ui)) {
    egui::Frame::NONE
        .fill(p.card)
        .stroke(Stroke::new(1.0, p.border))
        .corner_radius(CornerRadius::same(12))
        .inner_margin(egui::Margin::same(12))
        .show(ui, |ui| {
            ui.set_min_width(ui.available_width());
            add_contents(ui);
        });
}

/// `%APPDATA%\PlumaJPG\ajustes.txt` on Windows (`~/.config/PlumaJPG` elsewhere).
fn settings_path() -> Option<PathBuf> {
    let base = std::env::var_os("APPDATA")
        .map(PathBuf::from)
        .or_else(|| std::env::var_os("XDG_CONFIG_HOME").map(PathBuf::from))
        .or_else(|| std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".config")))?;
    Some(base.join("PlumaJPG").join("ajustes.txt"))
}

/// One of the "¿Para qué son las fotos?" choices; returns true when clicked.
fn purpose_card(ui: &mut egui::Ui, selected: bool, title: &str, sub: &str, p: Palette) -> bool {
    let (fill, stroke) = if selected {
        (p.accent_soft, Stroke::new(2.0, p.accent))
    } else {
        (p.card, Stroke::new(1.0, p.border))
    };
    let response = egui::Frame::NONE
        .fill(fill)
        .stroke(stroke)
        .corner_radius(CornerRadius::same(10))
        .inner_margin(egui::Margin::symmetric(12, 9))
        .show(ui, |ui| {
            ui.set_min_width(ui.available_width());
            ui.label(RichText::new(title).size(14.0).strong().color(p.text_primary));
            ui.label(RichText::new(sub).size(12.0).color(if selected {
                p.accent
            } else {
                p.text_muted
            }));
        })
        .response
        .interact(egui::Sense::click());
    let response = response.on_hover_cursor(egui::CursorIcon::PointingHand);
    response.clicked()
}

fn resize_label(preset: ResizePreset) -> &'static str {
    match preset {
        ResizePreset::Original => tr("No reducir", "Don’t reduce"),
        ResizePreset::Uhd4k => "4K (3840 px)",
        ResizePreset::Web2048 => "Web (2048 px)",
        ResizePreset::FullHd => "Full HD (1920 px)",
        ResizePreset::Social1200 => tr("Redes sociales (1200 px)", "Social media (1200 px)"),
        ResizePreset::Custom => tr("Otra medida", "Other size"),
    }
}

impl eframe::App for PlumaJpgApp {
    fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
        let ctx = ui.ctx().clone();
        self.poll_worker();
        self.poll_scan();
        self.handle_dropped_files(&ctx);

        let p = self.theme.palette();

        if let Some(view) = &mut self.compare {
            let mut back = false;
            egui::CentralPanel::default()
                .frame(
                    egui::Frame::NONE
                        .fill(p.canvas)
                        .inner_margin(egui::Margin::same(16)),
                )
                .show(ui, |ui| back = view.show(ui, p));
            if back {
                self.compare = None;
            }
            self.save_settings_if_changed(&ctx);
            return;
        }

        egui::CentralPanel::default()
            .frame(
                egui::Frame::NONE
                    .fill(p.canvas)
                    .inner_margin(egui::Margin::same(16)),
            )
            .show(ui, |ui| {
                self.draw_header(ui, &ctx, p);
                ui.add_space(12.0);

                self.draw_dropzone(ui, &ctx, p);
                ui.add_space(12.0);

                if self.show_advanced {
                    self.draw_advanced(ui, p);
                    ui.add_space(10.0);
                }

                self.draw_purpose(ui, p);
                ui.add_space(6.0);
                self.draw_destination(ui, p);
                ui.add_space(8.0);

                self.draw_main_button(ui, &ctx, p);
                ui.add_space(10.0);

                self.draw_progress_and_summary(ui, p);
                ui.add_space(8.0);

                if let Some(index) = self.draw_results_table(ui, p) {
                    let report = &self.reports[index];
                    if let Some(output) = report.output_path.clone() {
                        self.compare = Some(compare::CompareView::open(
                            report.input_path.clone(),
                            output,
                            report.original_size as u64,
                            report.final_size as u64,
                            &ctx,
                        ));
                    }
                }
            });

        if self.confirm_overwrite {
            self.draw_overwrite_modal(&ctx, p);
        }
        self.save_settings_if_changed(&ctx);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn settings_round_trip_and_never_remember_overwrite() {
        let mut app = PlumaJpgApp::new(ThemeMode::Dark);
        app.theme = ThemeMode::Light;
        app.theme_chosen = true;
        app.preset_kind = PresetKind::WebCompact;
        app.custom_ssim2 = 71.5;
        app.resize_preset = ResizePreset::FullHd;
        app.preserve_metadata = false;
        app.encoder = EncoderBackend::Classic;
        app.chroma = ChromaMode::Yuv444;
        app.output_choice = OutputChoice::Suffix;
        app.suffix = "_web".into();
        let text = app.settings_text();

        let mut restored = PlumaJpgApp::new(ThemeMode::Dark);
        restored.apply_settings_text(&text);
        assert_eq!(restored.settings_text(), text);
        assert!(restored.theme == ThemeMode::Light);
        assert!(restored.output_choice == OutputChoice::Suffix);

        app.output_choice = OutputChoice::Overwrite;
        let mut restored = PlumaJpgApp::new(ThemeMode::Dark);
        restored.apply_settings_text(&app.settings_text());
        assert!(restored.output_choice == OutputChoice::NextToPhotos);

        // Without an explicit choice the theme keeps following Windows.
        let fresh = PlumaJpgApp::new(ThemeMode::Light);
        assert!(fresh.settings_text().contains("tema=sistema"));
        let mut restored = PlumaJpgApp::new(ThemeMode::Light);
        restored.apply_settings_text(&fresh.settings_text());
        assert!(restored.theme == ThemeMode::Light && !restored.theme_chosen);

        // Broken or unknown lines are ignored.
        let mut restored = PlumaJpgApp::new(ThemeMode::Dark);
        restored.apply_settings_text("basura\nuso=???\ncalidad=abc\ncarpeta=Z:/no/existe\ndestino=carpeta\n");
        assert!(restored.preset_kind == PresetKind::Balanced);
        assert!(restored.output_choice == OutputChoice::NextToPhotos);
    }
}
