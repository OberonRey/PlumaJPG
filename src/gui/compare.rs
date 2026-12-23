//! "Comparar antes y después": the original and the optimized photo side by side, either
//! fitted to the window or at real size (1 image pixel = 1 screen pixel) with synced panning.

use std::path::{Path, PathBuf};
use std::sync::mpsc::{self, Receiver};
use std::thread;

use eframe::egui::{
    self, Align, Color32, ColorImage, CornerRadius, Layout, Pos2, Rect, RichText, Sense,
    TextureHandle, TextureOptions, Vec2,
};
use image::imageops::FilterType;
use image::{ImageFormat, RgbImage};

use super::Palette;
use crate::batch::format_bytes;
use crate::i18n::tr;
use crate::trf;
use crate::metadata::{JpegMetadata, apply_orientation};

/// Long side of the textures used for the fitted view.
const FIT_MAX_SIDE: u32 = 1800;

struct Decoded {
    before: RgbImage,
    after: RgbImage,
    before_fit: RgbImage,
    after_fit: RgbImage,
}

pub(super) struct CompareView {
    name: String,
    before_size: u64,
    after_size: u64,
    rx: Option<Receiver<Result<Decoded, String>>>,
    images: Option<Decoded>,
    error: Option<String>,
    fit_tex: Option<(TextureHandle, TextureHandle)>,
    crop_tex: Option<(TextureHandle, TextureHandle)>,
    /// Region (x, y, width, height) the crop textures currently hold.
    crop_key: (u32, u32, u32, u32),
    real_size: bool,
    /// Center of the real-size view, in image pixels.
    center: Vec2,
}

impl CompareView {
    pub(super) fn open(
        input: PathBuf,
        output: PathBuf,
        before_size: u64,
        after_size: u64,
        ctx: &egui::Context,
    ) -> Self {
        let name = input
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or(tr("foto", "photo"))
            .to_string();
        let (tx, rx) = mpsc::channel();
        let ctx = ctx.clone();
        thread::spawn(move || {
            let _ = tx.send(decode_pair(&input, &output));
            ctx.request_repaint();
        });
        Self {
            name,
            before_size,
            after_size,
            rx: Some(rx),
            images: None,
            error: None,
            fit_tex: None,
            crop_tex: None,
            crop_key: (0, 0, 0, 0),
            real_size: false,
            center: Vec2::ZERO,
        }
    }

    #[cfg(test)]
    pub(super) fn center(&self) -> Vec2 {
        self.center
    }

    /// Draws the comparison screen. Returns true when the user wants to go back.
    pub(super) fn show(&mut self, ui: &mut egui::Ui, p: Palette) -> bool {
        self.poll();
        let mut close = ui.input(|i| i.key_pressed(egui::Key::Escape));

        ui.horizontal(|ui| {
            if ui
                .add_sized([90.0, 30.0], egui::Button::new(tr("Volver", "Back")))
                .clicked()
            {
                close = true;
            }
            ui.add_space(6.0);
            ui.label(
                RichText::new(&self.name)
                    .size(16.0)
                    .strong()
                    .color(p.text_primary),
            );
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                let pct = if self.before_size > 0 {
                    self.before_size.saturating_sub(self.after_size) as f64
                        / self.before_size as f64
                        * 100.0
                } else {
                    0.0
                };
                ui.label(
                    RichText::new(trf!(
                        "De {} a {} ({pct:.0} % menos)",
                        "From {} to {} ({pct:.0}% smaller)",
                        format_bytes(self.before_size),
                        format_bytes(self.after_size)
                    ))
                    .size(13.0)
                    .color(p.success),
                );
            });
        });
        ui.add_space(4.0);

        ui.horizontal(|ui| {
            if ui
                .selectable_label(!self.real_size, tr("Ajustar a la ventana", "Fit to window"))
                .clicked()
            {
                self.real_size = false;
            }
            if ui
                .selectable_label(self.real_size, tr("Tamaño real (100 %)", "Real size (100%)"))
                .clicked()
                && let Some(img) = &self.images
            {
                if !self.real_size {
                    self.center = Vec2::new(img.after.width() as f32, img.after.height() as f32) / 2.0;
                }
                self.real_size = true;
            }
            let hint = if self.real_size {
                tr(
                    "Arrastra la foto para moverte. Las dos se mueven juntas.",
                    "Drag the photo to move around. Both move together.",
                )
            } else {
                tr(
                    "Haz clic en una zona para verla a tamaño real.",
                    "Click an area to see it at real size.",
                )
            };
            ui.label(RichText::new(hint).size(12.0).color(p.text_muted));
        });
        ui.add_space(6.0);

        if let Some(err) = &self.error {
            ui.label(
                RichText::new(trf!(
                    "No se pudo abrir la foto: {err}",
                    "Couldn’t open the photo: {err}"
                ))
                    .color(p.error),
            );
            return close;
        }
        if self.images.is_none() {
            ui.horizontal(|ui| {
                ui.add(egui::Spinner::new());
                ui.label(RichText::new(tr("Cargando las dos versiones…", "Loading both versions…")).color(p.text_muted));
            });
            return close;
        }

        let area = ui.available_rect_before_wrap();
        let gap = 10.0;
        let label_h = 22.0;
        let pane_w = ((area.width() - gap) / 2.0).max(10.0);
        let panes = [
            Rect::from_min_size(
                Pos2::new(area.left(), area.top() + label_h),
                Vec2::new(pane_w, (area.height() - label_h).max(10.0)),
            ),
            Rect::from_min_size(
                Pos2::new(area.left() + pane_w + gap, area.top() + label_h),
                Vec2::new(pane_w, (area.height() - label_h).max(10.0)),
            ),
        ];
        ui.allocate_rect(area, Sense::hover());

        let titles = [
            tr("Antes (original)", "Before (original)"),
            tr("Después (PlumaJPG)", "After (PlumaJPG)"),
        ];
        for (pane, title) in panes.iter().zip(titles) {
            // A real label (not painted text) so screen readers and the UI tests see it.
            let title_rect = Rect::from_min_size(
                Pos2::new(pane.left(), area.top()),
                Vec2::new(pane.width(), label_h),
            );
            ui.put(
                title_rect,
                egui::Label::new(RichText::new(title).size(13.0).color(p.text_primary))
                    .selectable(false),
            );
            ui.painter()
                .rect_filled(*pane, CornerRadius::same(8), p.card);
        }

        if self.real_size {
            self.draw_real_size(ui, panes);
        } else {
            self.draw_fitted(ui, panes);
        }
        close
    }

    fn poll(&mut self) {
        let Some(rx) = &self.rx else {
            return;
        };
        if let Ok(result) = rx.try_recv() {
            match result {
                Ok(images) => self.images = Some(images),
                Err(err) => self.error = Some(err),
            }
            self.rx = None;
        }
    }

    fn draw_fitted(&mut self, ui: &mut egui::Ui, panes: [Rect; 2]) {
        let Some(images) = &self.images else {
            return;
        };
        let (before_tex, after_tex) = self.fit_tex.get_or_insert_with(|| {
            (
                load_texture(ui.ctx(), "antes_ajustada", &images.before_fit, TextureOptions::LINEAR),
                load_texture(ui.ctx(), "despues_ajustada", &images.after_fit, TextureOptions::LINEAR),
            )
        });
        let (img_w, img_h) = (images.after.width() as f32, images.after.height() as f32);

        let mut clicked_at = None;
        for (pane, tex) in panes.iter().zip([&*before_tex, &*after_tex]) {
            let scale = (pane.width() / img_w).min(pane.height() / img_h);
            let rect = Rect::from_center_size(pane.center(), Vec2::new(img_w, img_h) * scale);
            ui.painter().image(
                tex.id(),
                rect,
                Rect::from_min_max(Pos2::ZERO, Pos2::new(1.0, 1.0)),
                Color32::WHITE,
            );
            let response = ui
                .interact(rect, ui.scope_id().with(("comparar_ajustada", pane.left() as i64)), Sense::click())
                .on_hover_cursor(egui::CursorIcon::ZoomIn);
            if response.clicked()
                && let Some(pos) = response.interact_pointer_pos()
            {
                clicked_at = Some((pos - rect.min) / scale);
            }
        }
        if let Some(point) = clicked_at {
            self.center = point;
            self.real_size = true;
        }
    }

    fn draw_real_size(&mut self, ui: &mut egui::Ui, panes: [Rect; 2]) {
        let Some(images) = &self.images else {
            return;
        };
        let ppp = ui.ctx().pixels_per_point();
        let (img_w, img_h) = (images.after.width(), images.after.height());

        // Drag either pane to pan both.
        let mut drag = Vec2::ZERO;
        for (i, pane) in panes.iter().enumerate() {
            let response = ui
                .interact(*pane, ui.scope_id().with(("comparar_real", i)), Sense::drag())
                .on_hover_cursor(egui::CursorIcon::Grab);
            drag += response.drag_delta();
        }
        self.center -= drag * ppp;

        let crop_w = ((panes[0].width() * ppp) as u32).clamp(1, img_w);
        let crop_h = ((panes[0].height() * ppp) as u32).clamp(1, img_h);
        let x0 = (self.center.x - crop_w as f32 / 2.0)
            .clamp(0.0, (img_w - crop_w) as f32) as u32;
        let y0 = (self.center.y - crop_h as f32 / 2.0)
            .clamp(0.0, (img_h - crop_h) as f32) as u32;
        // Keep the center inside the reachable range so dragging back feels immediate.
        self.center = Vec2::new(
            x0 as f32 + crop_w as f32 / 2.0,
            y0 as f32 + crop_h as f32 / 2.0,
        );

        let key = (x0, y0, crop_w, crop_h);
        if self.crop_tex.is_none() || self.crop_key != key {
            let before = crop(&images.before, x0, y0, crop_w, crop_h);
            let after = crop(&images.after, x0, y0, crop_w, crop_h);
            match &mut self.crop_tex {
                Some((b, a)) => {
                    b.set(before, TextureOptions::NEAREST);
                    a.set(after, TextureOptions::NEAREST);
                }
                None => {
                    self.crop_tex = Some((
                        ui.ctx().load_texture("antes_real", before, TextureOptions::NEAREST),
                        ui.ctx().load_texture("despues_real", after, TextureOptions::NEAREST),
                    ));
                }
            }
            self.crop_key = key;
        }

        if let Some((before_tex, after_tex)) = &self.crop_tex {
            let size = Vec2::new(crop_w as f32, crop_h as f32) / ppp;
            for (pane, tex) in panes.iter().zip([before_tex, after_tex]) {
                let rect = Rect::from_center_size(pane.center(), size);
                ui.painter().image(
                    tex.id(),
                    rect,
                    Rect::from_min_max(Pos2::ZERO, Pos2::new(1.0, 1.0)),
                    Color32::WHITE,
                );
            }
        }
    }
}

fn load_texture(
    ctx: &egui::Context,
    name: &str,
    img: &RgbImage,
    options: TextureOptions,
) -> TextureHandle {
    let color = ColorImage::from_rgb(
        [img.width() as usize, img.height() as usize],
        img.as_raw(),
    );
    ctx.load_texture(name, color, options)
}

fn crop(img: &RgbImage, x0: u32, y0: u32, w: u32, h: u32) -> ColorImage {
    let stride = img.width() as usize * 3;
    let raw = img.as_raw();
    let mut buf = Vec::with_capacity(w as usize * h as usize * 3);
    for y in y0..y0 + h {
        let start = y as usize * stride + x0 as usize * 3;
        buf.extend_from_slice(&raw[start..start + w as usize * 3]);
    }
    ColorImage::from_rgb([w as usize, h as usize], &buf)
}

/// Decodes a photo the way a viewer shows it (EXIF orientation applied).
fn decode_upright(path: &Path) -> Result<RgbImage, String> {
    let raw = std::fs::read(path).map_err(|e| e.to_string())?;
    let orientation = if image::guess_format(&raw).ok() == Some(ImageFormat::Jpeg) {
        JpegMetadata::from_jpeg_bytes(&raw).orientation
    } else {
        1
    };
    let img = image::load_from_memory(&raw).map_err(|e| e.to_string())?;
    let img = if orientation > 1 {
        apply_orientation(img, orientation)
    } else {
        img
    };
    Ok(img.into_rgb8())
}

fn decode_pair(input: &Path, output: &Path) -> Result<Decoded, String> {
    let (before, after) = rayon::join(|| decode_upright(input), || decode_upright(output));
    let (mut before, after) = (before?, after?);
    // A photo reduced with "Reducir tamaño" is compared at its new size.
    if before.dimensions() != after.dimensions() {
        before = image::imageops::resize(&before, after.width(), after.height(), FilterType::Triangle);
    }
    let fit = |img: &RgbImage| {
        let (w, h) = img.dimensions();
        let scale = (FIT_MAX_SIDE as f32 / w.max(h) as f32).min(1.0);
        let (fw, fh) = (
            ((w as f32 * scale).round() as u32).max(1),
            ((h as f32 * scale).round() as u32).max(1),
        );
        if (fw, fh) == (w, h) {
            img.clone()
        } else {
            image::imageops::resize(img, fw, fh, FilterType::Triangle)
        }
    };
    let (before_fit, after_fit) = rayon::join(|| fit(&before), || fit(&after));
    Ok(Decoded {
        before,
        after,
        before_fit,
        after_fit,
    })
}
