use std::path::PathBuf;
use std::process::Command;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver};
use std::thread;

use eframe::egui::{self, Align, Color32, CornerRadius, Layout, Pos2, RichText, Stroke, Vec2};

use crate::batch::{
    BatchSummary, FileReport, FileStatus, OutputMode, collect_input_files, format_bytes,
    prepare_jobs, run_batch,
};
use crate::optimizer::{ChromaMode, EncoderBackend, OptimizeOptions, QualityPreset};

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
    Suffix,
    Directory,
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
            .with_drag_and_drop(true),
        ..Default::default()
    };

    eframe::run_native(
        "PlumaJPG · Optimizador Perceptual JPEG",
        options,
        Box::new(|cc| {
            let theme = ThemeMode::Dark;
            theme.apply_visuals(&cc.egui_ctx);
            let mut app = PlumaJpgApp::new(theme);
            if !initial_paths.is_empty() {
                app.add_paths(initial_paths, &cc.egui_ctx);
            }
            Ok(Box::new(app))
        }),
    )
}

struct PlumaJpgApp {
    theme: ThemeMode,
    show_advanced: bool,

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
            output_choice: OutputChoice::Suffix,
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
            OutputChoice::Directory => OutputMode::Directory(
                self.output_dir
                    .clone()
                    .unwrap_or_else(|| PathBuf::from("plumajpg_out")),
            ),
            OutputChoice::Overwrite => OutputMode::Overwrite,
        }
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
            OutputChoice::Directory => self
                .output_dir
                .clone()
                .unwrap_or_else(|| PathBuf::from("plumajpg_out")),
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

        let _ = Command::new("explorer").arg(target).spawn();
    }

    fn draw_header(&mut self, ui: &mut egui::Ui, ctx: &egui::Context, p: Palette) {
        ui.horizontal(|ui| {
            // Custom vector brand mark
            let (badge_rect, _) = ui.allocate_exact_size(Vec2::splat(38.0), egui::Sense::hover());
            let painter = ui.painter();
            painter.rect_filled(badge_rect, CornerRadius::same(10), p.accent);
            let center = badge_rect.center();
            painter.circle_stroke(center, 10.5, Stroke::new(2.2, Color32::WHITE));
            painter.circle_filled(center, 3.6, Color32::WHITE);

            ui.add_space(4.0);
            ui.vertical(|ui| {
                ui.horizontal(|ui| {
                    ui.label(
                        RichText::new("PlumaJPG")
                            .size(21.0)
                            .strong()
                            .color(p.text_primary),
                    );
                    egui::Frame::NONE
                        .fill(p.accent_soft)
                        .corner_radius(CornerRadius::same(6))
                        .inner_margin(egui::Margin::symmetric(7, 2))
                        .show(ui, |ui| {
                            ui.label(
                                RichText::new("Perceptual JPEG")
                                    .size(11.0)
                                    .strong()
                                    .color(p.accent),
                            );
                        });
                });
                ui.label(
                    RichText::new("Reduce el peso de tus fotos manteniendo la calidad visual")
                        .size(12.5)
                        .color(p.text_muted),
                );
            });

            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                // Theme toggle pill
                egui::Frame::NONE
                    .fill(p.elevated)
                    .stroke(Stroke::new(1.0, p.border))
                    .corner_radius(CornerRadius::same(8))
                    .inner_margin(egui::Margin::symmetric(4, 3))
                    .show(ui, |ui| {
                        let dark_selected = self.theme == ThemeMode::Dark;
                        if ui
                            .selectable_label(!dark_selected, "Claro")
                            .on_hover_text("Cambiar a tema claro")
                            .clicked()
                        {
                            self.theme = ThemeMode::Light;
                            self.theme.apply_visuals(ctx);
                        }
                        if ui
                            .selectable_label(dark_selected, "Oscuro")
                            .on_hover_text("Cambiar a tema oscuro")
                            .clicked()
                        {
                            self.theme = ThemeMode::Dark;
                            self.theme.apply_visuals(ctx);
                        }
                    });

                let adv_label = if self.show_advanced {
                    "Ocultar avanzados"
                } else {
                    "Ajustes avanzados"
                };
                if ui
                    .selectable_label(self.show_advanced, adv_label)
                    .clicked()
                {
                    self.show_advanced = !self.show_advanced;
                }
            });
        });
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
            .inner_margin(egui::Margin::symmetric(18, 16))
            .show(ui, |ui| {
                ui.horizontal(|ui| {
                    // Upload / photo vector badge
                    let (icon_rect, _) =
                        ui.allocate_exact_size(Vec2::splat(48.0), egui::Sense::hover());
                    let painter = ui.painter();
                    painter.rect_filled(icon_rect, CornerRadius::same(12), p.accent_soft);
                    let c = icon_rect.center();
                    painter.line_segment(
                        [Pos2::new(c.x, c.y + 9.0), Pos2::new(c.x, c.y - 9.0)],
                        Stroke::new(2.4, p.accent),
                    );
                    painter.line_segment(
                        [Pos2::new(c.x - 7.0, c.y - 2.0), Pos2::new(c.x, c.y - 9.0)],
                        Stroke::new(2.4, p.accent),
                    );
                    painter.line_segment(
                        [Pos2::new(c.x + 7.0, c.y - 2.0), Pos2::new(c.x, c.y - 9.0)],
                        Stroke::new(2.4, p.accent),
                    );
                    painter.line_segment(
                        [Pos2::new(c.x - 10.0, c.y + 12.0), Pos2::new(c.x + 10.0, c.y + 12.0)],
                        Stroke::new(2.2, p.accent),
                    );

                    ui.add_space(6.0);
                    ui.vertical(|ui| {
                        let headline = if is_hovering {
                            "Suelta aquí para agregar a la cola"
                        } else if self.is_scanning() {
                            "Buscando imágenes…"
                        } else if self.discovered_count > 0 {
                            "Fotos listas para optimizar"
                        } else {
                            "Arrastra tus fotos o carpetas aquí"
                        };
                        ui.label(
                            RichText::new(headline)
                                .size(17.0)
                                .strong()
                                .color(p.text_primary),
                        );

                        let sub = if self.is_scanning() {
                            format!(
                                "Revisando {} ruta(s) seleccionada(s)",
                                self.queued_inputs.len()
                            )
                        } else if self.discovered_count == 0 {
                            "Soporta JPG, PNG, WebP, TIFF y BMP · Conserva EXIF, ICC y XMP".to_string()
                        } else {
                            format!(
                                "{} imagen(es) detectada(s) en {} ruta(s) seleccionada(s)",
                                self.discovered_count,
                                self.queued_inputs.len()
                            )
                        };
                        ui.label(RichText::new(sub).size(12.5).color(p.text_muted));
                    });

                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        if self.is_running {
                            if ui
                                .add_sized(
                                    [128.0, 38.0],
                                    egui::Button::new(RichText::new("Cancelar").strong())
                                        .corner_radius(CornerRadius::same(9)),
                                )
                                .clicked()
                                && let Some(flag) = &self.cancel_flag
                            {
                                flag.store(true, Ordering::Relaxed);
                            }
                        } else {
                            let can_start = self.discovered_count > 0 && !self.is_scanning();
                            let cta_fill = if can_start {
                                p.accent
                            } else {
                                p.elevated
                            };
                            let cta_text_color = if can_start {
                                Color32::WHITE
                            } else {
                                p.text_muted
                            };
                            let cta = egui::Button::new(
                                RichText::new("Optimizar")
                                    .size(14.5)
                                    .strong()
                                    .color(cta_text_color),
                            )
                            .fill(cta_fill)
                            .corner_radius(CornerRadius::same(9))
                            .min_size(Vec2::new(118.0, 38.0));

                            if ui.add_enabled(can_start, cta).clicked() {
                                if self.output_choice == OutputChoice::Overwrite {
                                    self.confirm_overwrite = true;
                                } else {
                                    self.start_batch(ctx.clone());
                                }
                            }
                            if self.is_scanning() {
                                ui.add(egui::Spinner::new());
                            }

                            if (self.discovered_count > 0
                                || !self.reports.is_empty()
                                || self.is_scanning())
                                && ui
                                    .add_sized(
                                        [78.0, 34.0],
                                        egui::Button::new("Limpiar")
                                            .corner_radius(CornerRadius::same(8)),
                                    )
                                    .clicked()
                            {
                                self.clear_queue();
                            }

                            if ui
                                .add_sized(
                                    [96.0, 34.0],
                                    egui::Button::new("+ Carpeta")
                                        .corner_radius(CornerRadius::same(8)),
                                )
                                .clicked()
                                && let Some(dir) = rfd::FileDialog::new().pick_folder()
                            {
                                self.add_paths(vec![dir], ctx);
                            }

                            if ui
                                .add_sized(
                                    [86.0, 34.0],
                                    egui::Button::new("+ Fotos")
                                        .corner_radius(CornerRadius::same(8)),
                                )
                                .clicked()
                                && let Some(files) = rfd::FileDialog::new()
                                    .add_filter(
                                        "Imágenes",
                                        &["jpg", "jpeg", "png", "webp", "tif", "tiff", "bmp"],
                                    )
                                    .pick_files()
                            {
                                self.add_paths(files, ctx);
                            }
                        }
                    });
                });
            });
    }

    fn draw_settings_cards(&mut self, ui: &mut egui::Ui, p: Palette) {
        ui.add_enabled_ui(!self.is_running, |ui| {
            ui.columns(3, |cols| {
                // Card 1: Quality preset
                draw_card(&mut cols[0], p, |ui| {
                    ui.label(
                        RichText::new("1. Calidad visual")
                            .size(13.5)
                            .strong()
                            .color(p.text_primary),
                    );
                    ui.add_space(2.0);

                    ui.horizontal_wrapped(|ui| {
                        select_chip(
                            ui,
                            &mut self.preset_kind,
                            PresetKind::MaxQuality,
                            "Máxima",
                            p,
                        );
                        select_chip(
                            ui,
                            &mut self.preset_kind,
                            PresetKind::Balanced,
                            "Equilibrado",
                            p,
                        );
                        select_chip(
                            ui,
                            &mut self.preset_kind,
                            PresetKind::WebCompact,
                            "Web",
                            p,
                        );
                        select_chip(
                            ui,
                            &mut self.preset_kind,
                            PresetKind::Custom,
                            "Custom",
                            p,
                        );
                    });

                    let hint = match self.preset_kind {
                        PresetKind::MaxQuality => {
                            "Fidelidad máxima para archivo o impresión (SSIM2 ≥ 82)"
                        }
                        PresetKind::Balanced => {
                            "Recomendado: ahorro alto sin pérdida visible"
                        }
                        PresetKind::WebCompact => {
                            "Compresión agresiva ideal para web, catálogo o envío"
                        }
                        PresetKind::Custom => "Ajusta el umbral exacto de SSIMULACRA2",
                    };
                    ui.label(RichText::new(hint).size(11.5).color(p.text_muted));

                    if self.preset_kind == PresetKind::Custom {
                        ui.add(
                            egui::Slider::new(&mut self.custom_ssim2, 55.0..=92.0)
                                .text("SSIM2"),
                        );
                    }
                });

                // Card 2: Max resolution
                draw_card(&mut cols[1], p, |ui| {
                    ui.label(
                        RichText::new("2. Tamaño máximo")
                            .size(13.5)
                            .strong()
                            .color(p.text_primary),
                    );
                    ui.add_space(2.0);

                    ui.horizontal(|ui| {
                        egui::ComboBox::from_id_salt("resize_preset")
                            .width(170.0)
                            .selected_text(match self.resize_preset {
                                ResizePreset::Original => "Mantener original",
                                ResizePreset::Uhd4k => "4K · 3840 px",
                                ResizePreset::Web2048 => "Web · 2048 px",
                                ResizePreset::FullHd => "Full HD · 1920 px",
                                ResizePreset::Social1200 => "Redes · 1200 px",
                                ResizePreset::Custom => "Personalizado",
                            })
                            .show_ui(ui, |ui| {
                                ui.selectable_value(
                                    &mut self.resize_preset,
                                    ResizePreset::Original,
                                    "Mantener original",
                                );
                                ui.selectable_value(
                                    &mut self.resize_preset,
                                    ResizePreset::Uhd4k,
                                    "4K · 3840 px",
                                );
                                ui.selectable_value(
                                    &mut self.resize_preset,
                                    ResizePreset::Web2048,
                                    "Web · 2048 px",
                                );
                                ui.selectable_value(
                                    &mut self.resize_preset,
                                    ResizePreset::FullHd,
                                    "Full HD · 1920 px",
                                );
                                ui.selectable_value(
                                    &mut self.resize_preset,
                                    ResizePreset::Social1200,
                                    "Redes · 1200 px",
                                );
                                ui.selectable_value(
                                    &mut self.resize_preset,
                                    ResizePreset::Custom,
                                    "Personalizado",
                                );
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
                        RichText::new(
                            "Si la foto supera ese lado largo, se reduce suavemente con Lanczos3.",
                        )
                        .size(11.5)
                        .color(p.text_muted),
                    );
                });

                // Card 3: Output destination
                draw_card(&mut cols[2], p, |ui| {
                    ui.label(
                        RichText::new("3. Dónde guardar")
                            .size(13.5)
                            .strong()
                            .color(p.text_primary),
                    );
                    ui.add_space(2.0);

                    ui.horizontal_wrapped(|ui| {
                        select_chip(
                            ui,
                            &mut self.output_choice,
                            OutputChoice::Suffix,
                            "Sufijo",
                            p,
                        );
                        select_chip(
                            ui,
                            &mut self.output_choice,
                            OutputChoice::Directory,
                            "Carpeta",
                            p,
                        );
                        select_chip(
                            ui,
                            &mut self.output_choice,
                            OutputChoice::Overwrite,
                            "Reemplazar",
                            p,
                        );
                    });

                    match self.output_choice {
                        OutputChoice::Suffix => {
                            ui.horizontal(|ui| {
                                ui.label(RichText::new("Nombre:").size(12.0).color(p.text_muted));
                                ui.add(
                                    egui::TextEdit::singleline(&mut self.suffix)
                                        .desired_width(90.0),
                                );
                                ui.label(
                                    RichText::new("foto_opt.jpg")
                                        .size(11.5)
                                        .color(p.text_muted),
                                );
                            });
                        }
                        OutputChoice::Directory => {
                            ui.horizontal(|ui| {
                                if ui.button("Elegir...").clicked()
                                    && let Some(dir) = rfd::FileDialog::new().pick_folder()
                                {
                                    self.output_dir = Some(dir);
                                }
                                let path_text = self
                                    .output_dir
                                    .as_ref()
                                    .and_then(|d| d.file_name().and_then(|n| n.to_str()))
                                    .unwrap_or("plumajpg_out");
                                ui.label(RichText::new(path_text).size(12.0).color(p.text_muted));
                            });
                        }
                        OutputChoice::Overwrite => {
                            ui.label(
                                RichText::new("Sobrescribe los JPEG originales de forma segura.")
                                    .size(11.5)
                                    .color(p.warning),
                            );
                        }
                    }
                });
            });

            if self.show_advanced {
                ui.add_space(4.0);
                draw_card(ui, p, |ui| {
                    ui.horizontal_wrapped(|ui| {
                        ui.label(
                            RichText::new("Avanzado:")
                                .size(12.5)
                                .strong()
                                .color(p.text_primary),
                        );
                        ui.checkbox(&mut self.preserve_metadata, "Preservar EXIF / ICC / XMP");
                        ui.checkbox(&mut self.progressive, "JPEG progresivo");
                        ui.checkbox(
                            &mut self.keep_original_if_larger,
                            "Conservar original si no reduce",
                        );
                    });
                    // Encoding choices on their own line so they never get cut at the edge.
                    ui.horizontal_wrapped(|ui| {
                        ui.label(RichText::new("Croma:").size(12.0).color(p.text_muted));
                        ui.selectable_value(&mut self.chroma, ChromaMode::Auto, "Auto");
                        ui.selectable_value(&mut self.chroma, ChromaMode::Yuv420, "4:2:0");
                        ui.selectable_value(&mut self.chroma, ChromaMode::Yuv444, "4:4:4");
                        ui.separator();
                        ui.label(RichText::new("Compresor:").size(12.0).color(p.text_muted));
                        ui.selectable_value(&mut self.encoder, EncoderBackend::Mozjpeg, "Máximo")
                            .on_hover_text("mozjpeg: archivos más pequeños, más lento");
                        ui.selectable_value(&mut self.encoder, EncoderBackend::Classic, "Rápido")
                            .on_hover_text("Unas 2 veces más veloz, archivos ~12% más grandes");
                    });
                });
            }
        });
    }

    fn draw_stats_and_progress(&self, ui: &mut egui::Ui, p: Palette) {
        if !self.is_running && self.total_to_process == 0 && self.reports.is_empty() {
            draw_card(ui, p, |ui| {
                ui.horizontal(|ui| {
                    ui.label(
                        RichText::new("Cómo empezar:")
                            .strong()
                            .color(p.text_primary),
                    );
                    ui.label(
                        RichText::new(
                            "1) Arrastra fotos o carpetas arriba   ·   2) Elige calidad y destino   ·   3) Pulsa Optimizar",
                        )
                        .color(p.text_muted),
                    );
                });
            });
            return;
        }

        let saved = self.live_original_bytes.saturating_sub(self.live_final_bytes);
        let pct = if self.live_original_bytes > 0 {
            saved as f64 / self.live_original_bytes as f64 * 100.0
        } else {
            0.0
        };

        ui.columns(3, |cols| {
            // KPI 1: Total savings
            draw_card(&mut cols[0], p, |ui| {
                ui.label(RichText::new("Ahorro total").size(12.0).color(p.text_muted));
                ui.horizontal(|ui| {
                    ui.label(
                        RichText::new(format!("-{pct:.1}%"))
                            .size(22.0)
                            .strong()
                            .color(p.success),
                    );
                    ui.label(
                        RichText::new(format!("({} liberados)", format_bytes(saved)))
                            .size(12.5)
                            .color(p.text_muted),
                    );
                });
            });

            // KPI 2: Weight comparison
            draw_card(&mut cols[1], p, |ui| {
                ui.label(RichText::new("Peso total").size(12.0).color(p.text_muted));
                ui.label(
                    RichText::new(format!(
                        "{}  ->  {}",
                        format_bytes(self.live_original_bytes),
                        format_bytes(self.live_final_bytes)
                    ))
                    .size(18.0)
                    .strong()
                    .color(p.text_primary),
                );
            });

            // KPI 3: Progress / Summary + Open folder button
            draw_card(&mut cols[2], p, |ui| {
                // Title row carries the button, so the summary below gets the full width.
                ui.horizontal(|ui| {
                    ui.label(RichText::new("Progreso").size(12.0).color(p.text_muted));
                    if !self.is_running && !self.reports.is_empty() {
                        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                            if ui.small_button("Abrir carpeta").clicked() {
                                self.open_output_folder();
                            }
                        });
                    }
                });
                let summary_line = if let Some(s) = &self.last_summary {
                    let tag = if s.cancelled { "Cancelado" } else { "Completado" };
                    format!(
                        "{tag} · {} ok / {} orig / {} err",
                        s.optimized_count, s.kept_original_count, s.failed_count
                    )
                } else if self.total_to_process == 0 {
                    "Preparando lote…".to_string()
                } else {
                    format!(
                        "Procesando {} de {}",
                        self.processed_count, self.total_to_process
                    )
                };
                ui.label(
                    RichText::new(summary_line)
                        .size(14.5)
                        .strong()
                        .color(p.text_primary),
                );
                if self.skipped_previous > 0 {
                    ui.label(
                        RichText::new(format!(
                            "{} resultado(s) de una ejecución anterior omitido(s)",
                            self.skipped_previous
                        ))
                        .size(11.5)
                        .color(p.text_muted),
                    );
                }
            });
        });

        if self.is_running || self.processed_count < self.total_to_process {
            ui.add_space(4.0);
            let progress = if self.total_to_process > 0 {
                self.processed_count as f32 / self.total_to_process as f32
            } else {
                0.0
            };
            ui.add(
                egui::ProgressBar::new(progress)
                    .fill(p.accent)
                    .desired_height(10.0)
                    .animate(self.is_running),
            );
        }
    }

    fn draw_overwrite_modal(&mut self, ctx: &egui::Context, p: Palette) {
        let modal = egui::Modal::new(egui::Id::unique("confirm_overwrite")).show(ctx, |ui| {
            ui.set_width(420.0);
            ui.label(
                RichText::new("¿Reemplazar los originales?")
                    .size(17.0)
                    .strong()
                    .color(p.text_primary),
            );
            ui.add_space(6.0);
            ui.label(
                RichText::new(format!(
                    "Se procesarán {} imagen(es). Los JPEG originales se sobrescriben y no \
                     se pueden recuperar desde PlumaJPG. Los PNG, WebP, TIFF y BMP no se \
                     tocan: se guarda un .jpg nuevo a su lado.",
                    self.discovered_count
                ))
                .color(p.text_muted),
            );
            ui.add_space(12.0);

            let mut decision = None;
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                let confirm = egui::Button::new(
                    RichText::new("Reemplazar").strong().color(Color32::WHITE),
                )
                .fill(p.accent)
                .corner_radius(CornerRadius::same(8));
                if ui.add(confirm).clicked() {
                    decision = Some(true);
                }
                if ui.button("Cancelar").clicked() {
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
    fn draw_results_table(&self, ui: &mut egui::Ui, p: Palette) {
        if self.reports.is_empty() {
            return;
        }

        const ROW_HEIGHT: f32 = 26.0;
        const COLUMN_SHARES: [f32; 6] = [0.25, 0.12, 0.11, 0.11, 0.17, 0.24];
        const HEADERS: [&str; 6] = [
            "Archivo",
            "Resolución",
            "Original",
            "Final",
            "Ahorro",
            "Estado / Calidad",
        ];

        draw_card(ui, p, |ui| {
            let total_width = ui.available_width();
            let widths = COLUMN_SHARES.map(|share| share * total_width);

            table_row(ui, &widths, ROW_HEIGHT, None, |ui, col| {
                ui.add(
                    egui::Label::new(RichText::new(HEADERS[col]).strong().color(p.text_muted))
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
                        table_row(ui, &widths, ROW_HEIGHT, stripe, |ui, col| {
                            draw_result_cell(ui, report, col, p);
                        });
                    }
                });
        });
    }
}

/// Lays out one fixed-height table row, calling `cell` once per column.
fn table_row(
    ui: &mut egui::Ui,
    widths: &[f32; 6],
    height: f32,
    stripe: Option<Color32>,
    mut cell: impl FnMut(&mut egui::Ui, usize),
) {
    let total: f32 = widths.iter().sum();
    let (rect, _) = ui.allocate_exact_size(Vec2::new(total, height), egui::Sense::hover());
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
}

fn draw_result_cell(ui: &mut egui::Ui, report: &FileReport, col: usize, p: Palette) {
    let text = |ui: &mut egui::Ui, rich: RichText| ui.add(egui::Label::new(rich).truncate());
    match col {
        0 => {
            let name = report
                .input_path
                .file_name()
                .and_then(|n| n.to_str())
                .unwrap_or("archivo");
            let hover = match &report.output_path {
                Some(out) => format!("{}\n→ {}", report.input_path.display(), out.display()),
                None => report.input_path.display().to_string(),
            };
            text(ui, RichText::new(name).color(p.text_primary)).on_hover_text(hover);
        }
        1 => {
            if report.width > 0 {
                text(
                    ui,
                    RichText::new(format!("{}×{}", report.width, report.height))
                        .color(p.text_muted),
                );
            } else {
                text(ui, RichText::new("-").color(p.text_muted));
            }
        }
        2 => {
            text(
                ui,
                RichText::new(format_bytes(report.original_size as u64)).color(p.text_muted),
            );
        }
        3 => {
            text(
                ui,
                RichText::new(format_bytes(report.final_size as u64)).color(p.text_primary),
            );
        }
        4 => match &report.status {
            FileStatus::Optimized { .. } => {
                egui::Frame::NONE
                    .fill(p.success_soft)
                    .corner_radius(CornerRadius::same(5))
                    .inner_margin(egui::Margin::symmetric(6, 2))
                    .show(ui, |ui| {
                        text(
                            ui,
                            RichText::new(format!(
                                "-{:.1}% · {}",
                                report.savings_percent(),
                                format_bytes(report.bytes_saved() as u64)
                            ))
                            .size(12.0)
                            .strong()
                            .color(p.success),
                        );
                    });
            }
            FileStatus::Lossless => {
                text(
                    ui,
                    RichText::new(format!(
                        "-{:.1}% · {}",
                        report.savings_percent(),
                        format_bytes(report.bytes_saved() as u64)
                    ))
                    .size(12.0)
                    .color(p.success),
                );
            }
            FileStatus::KeptOriginal => {
                text(ui, RichText::new("0%").color(p.text_muted));
            }
            FileStatus::Failed(_) => {
                text(ui, RichText::new("-").color(p.error));
            }
        },
        _ => match &report.status {
            FileStatus::Optimized {
                chosen_quality,
                ssimulacra2,
                resized,
            } => {
                let score_txt = ssimulacra2
                    .map(|s| format!("{s:.1}"))
                    .unwrap_or_else(|| "-".into());
                let resize_tag = if *resized { " · resize" } else { "" };
                text(
                    ui,
                    RichText::new(format!("q={chosen_quality} · SSIM2 {score_txt}{resize_tag}"))
                        .size(12.0)
                        .color(p.text_muted),
                );
            }
            FileStatus::Lossless => {
                text(
                    ui,
                    RichText::new("Sin pérdida · mismos píxeles")
                        .size(12.0)
                        .color(p.text_muted),
                );
            }
            FileStatus::KeptOriginal => {
                text(
                    ui,
                    RichText::new("Original conservado (ya óptimo)")
                        .size(12.0)
                        .color(p.text_muted),
                );
            }
            FileStatus::Failed(err) => {
                text(
                    ui,
                    RichText::new(format!("Error: {err}"))
                        .size(12.0)
                        .color(p.error),
                )
                .on_hover_text(err.as_str());
            }
        },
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

fn select_chip<T: PartialEq>(
    ui: &mut egui::Ui,
    current: &mut T,
    value: T,
    label: &str,
    p: Palette,
) {
    let selected = *current == value;
    let fill = if selected { p.accent } else { p.elevated };
    let text_color = if selected { Color32::WHITE } else { p.text_primary };
    let btn = egui::Button::new(RichText::new(label).size(12.5).color(text_color))
        .fill(fill)
        .corner_radius(CornerRadius::same(7));
    if ui.add(btn).clicked() {
        *current = value;
    }
}

impl eframe::App for PlumaJpgApp {
    fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
        let ctx = ui.ctx().clone();
        self.poll_worker();
        self.poll_scan();
        self.handle_dropped_files(&ctx);

        let p = self.theme.palette();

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
                ui.add_space(10.0);

                self.draw_settings_cards(ui, p);
                ui.add_space(10.0);

                self.draw_stats_and_progress(ui, p);
                ui.add_space(8.0);

                self.draw_results_table(ui, p);
            });

        if self.confirm_overwrite {
            self.draw_overwrite_modal(&ctx, p);
        }
    }
}
