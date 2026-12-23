//! Window tests with simulated mouse clicks (egui_kittest). Each click is a real pointer
//! press and release at the center of the widget, so a widget hidden or covered by another
//! one fails the test just as it would fail for a person.

use std::time::{Duration, Instant};

use egui_kittest::Harness;
use egui_kittest::kittest::Queryable;

use super::*;
use crate::i18n::{Language, TEST_LANGUAGE_LOCK};

fn harness(language: Language) -> Harness<'static, PlumaJpgApp> {
    language.apply();
    let mut harness = Harness::builder()
        .with_size(egui::vec2(1040.0, 900.0))
        .build_eframe(|cc| {
            let theme = ThemeMode::Dark;
            theme.apply_visuals(&cc.egui_ctx);
            let mut app = PlumaJpgApp::new(theme);
            app.persist_settings = false;
            app
        });
    harness.run_steps(2);
    harness
}

/// Steps the window until `done` holds (background work finishes on other threads).
fn step_until(
    harness: &mut Harness<'static, PlumaJpgApp>,
    what: &str,
    done: impl Fn(&PlumaJpgApp) -> bool,
) {
    let start = Instant::now();
    while !done(harness.state()) {
        assert!(start.elapsed() < Duration::from_secs(120), "timed out waiting for {what}");
        std::thread::sleep(Duration::from_millis(20));
        harness.step();
    }
    harness.run_steps(2);
}

fn test_photo_dir(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("plumajpg_ui_{name}_{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let (w, h) = (1200u32, 900u32);
    let img = image::RgbImage::from_fn(w, h, |x, y| {
        let v = ((x * 7 + y * 3) % 256) as u8;
        image::Rgb([v, ((x / 4 + y / 6) % 256) as u8, (255 - v) / 2 + (y % 64) as u8])
    });
    let mut bytes = Vec::new();
    image::codecs::jpeg::JpegEncoder::new_with_quality(&mut bytes, 97)
        .encode_image(&img)
        .unwrap();
    std::fs::write(dir.join("foto.jpg"), bytes).unwrap();
    dir
}

#[test]
fn options_panel_opens_and_closes() {
    let _lock = TEST_LANGUAGE_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let mut harness = harness(Language::Spanish);
    assert!(harness.query_by_label("Dónde guardar").is_none());

    harness.get_by_label("Más opciones").click();
    harness.run_steps(2);
    assert!(harness.state().show_advanced);
    harness.get_by_label("Dónde guardar");
    harness.get_by_label("Reducir tamaño");

    harness.get_by_label("Ocultar opciones").click();
    harness.run_steps(2);
    assert!(!harness.state().show_advanced);
    assert!(harness.query_by_label("Dónde guardar").is_none());
}

#[test]
fn purpose_cards_respond_to_clicks_on_their_text() {
    let _lock = TEST_LANGUAGE_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let mut harness = harness(Language::Spanish);
    assert!(harness.state().preset_kind == PresetKind::Balanced);

    for (title, kind) in [
        ("Web y envío", PresetKind::WebCompact),
        ("Guardar o imprimir", PresetKind::MaxQuality),
        ("Lo más liviano", PresetKind::WebCompact),
        ("Uso general", PresetKind::Balanced),
    ] {
        harness.get_by_label(title).click();
        harness.run_steps(2);
        assert!(harness.state().preset_kind == kind, "click on {title:?}");
    }
}

#[test]
fn change_link_and_destination_choices_work() {
    let _lock = TEST_LANGUAGE_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let mut harness = harness(Language::Spanish);

    harness.get_by_label("Cambiar").click();
    harness.run_steps(2);
    assert!(harness.state().show_advanced, "\"Cambiar\" opens the options");

    harness.get_by_label("Junto a cada foto, con").click();
    harness.run_steps(2);
    assert!(harness.state().output_choice == OutputChoice::Suffix);
    harness.get_by_label_contains("con «_opt» al final del nombre");

    harness.get_by_label("Elegir la calidad a mano").click();
    harness.run_steps(2);
    assert!(harness.state().preset_kind == PresetKind::Custom);
}

#[test]
fn replace_originals_asks_before_starting() {
    let _lock = TEST_LANGUAGE_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let dir = test_photo_dir("overwrite");
    let mut harness = harness(Language::Spanish);
    let ctx = harness.ctx.clone();
    harness.state_mut().add_paths(vec![dir.clone()], &ctx);
    step_until(&mut harness, "the folder scan", |app| app.discovered_count == 1);

    harness.get_by_label("Más opciones").click();
    harness.run_steps(2);
    harness.get_by_label("Reemplazar los originales").click();
    harness.run_steps(2);
    harness.get_by_label("Optimizar 1 foto").click();
    harness.run_steps(2);
    assert!(harness.state().confirm_overwrite);
    harness.get_by_label("¿Reemplazar los originales?");

    harness.get_by_label("Cancelar").click();
    harness.run_steps(2);
    assert!(!harness.state().confirm_overwrite);
    assert!(!harness.state().is_running, "cancel must not start the batch");
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn optimize_then_compare_before_and_after() {
    let _lock = TEST_LANGUAGE_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let dir = test_photo_dir("compare");
    let mut harness = harness(Language::Spanish);
    let ctx = harness.ctx.clone();
    harness.state_mut().add_paths(vec![dir.clone()], &ctx);
    step_until(&mut harness, "the folder scan", |app| app.discovered_count == 1);
    harness.get_by_label("1 foto lista");

    harness.get_by_label("Optimizar 1 foto").click();
    harness.run_steps(1);
    step_until(&mut harness, "the batch", |app| {
        !app.is_running && app.last_summary.is_some()
    });
    harness.get_by_label_contains("Listo: ahorraste");
    harness.get_by_label("Abrir carpeta");
    assert!(dir.join("PlumaJPG").join("foto.jpg").is_file());

    // Clicking the photo's row opens the comparison.
    harness.get_by_label("foto.jpg").click();
    harness.run_steps(2);
    assert!(harness.state().compare.is_some(), "the row opens the comparison");
    let start = Instant::now();
    while harness.query_by_label("Antes (original)").is_none() {
        assert!(start.elapsed() < Duration::from_secs(60), "comparison never loaded");
        std::thread::sleep(Duration::from_millis(20));
        harness.step();
    }
    harness.get_by_label("Después (PlumaJPG)");

    harness.get_by_label("Tamaño real (100 %)").click();
    harness.run_steps(2);
    harness.get_by_label_contains("Arrastra la foto para moverte");

    // Dragging the "after" pane to the right shows more of the left side in both panes.
    let pane = harness.get_by_label("Después (PlumaJPG)").rect();
    let start_pos = egui::pos2(pane.center().x, pane.bottom() + 200.0);
    let before = harness.state().compare.as_ref().unwrap().center();
    harness.event(egui::Event::PointerMoved(start_pos));
    harness.event(egui::Event::PointerButton {
        pos: start_pos,
        button: egui::PointerButton::Primary,
        pressed: true,
        modifiers: egui::Modifiers::default(),
    });
    harness.run_steps(1);
    for dx in [40.0, 80.0, 120.0] {
        harness.event(egui::Event::PointerMoved(start_pos + egui::vec2(dx, 0.0)));
        harness.run_steps(1);
    }
    harness.event(egui::Event::PointerButton {
        pos: start_pos + egui::vec2(120.0, 0.0),
        button: egui::PointerButton::Primary,
        pressed: false,
        modifiers: egui::Modifiers::default(),
    });
    harness.run_steps(2);
    let after = harness.state().compare.as_ref().unwrap().center();
    assert!(after.x < before.x, "dragging right moves the view left: {before:?} -> {after:?}");
    harness.get_by_label("Ajustar a la ventana").click();
    harness.run_steps(2);
    harness.get_by_label_contains("Haz clic en una zona");

    harness.get_by_label("Volver").click();
    harness.run_steps(2);
    assert!(harness.state().compare.is_none());
    harness.get_by_label("Optimizar 1 foto");
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn english_interface() {
    let _lock = TEST_LANGUAGE_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let mut harness = harness(Language::English);
    harness.get_by_label("What are the photos for?");
    harness.get_by_label("Add photos to start");
    harness.get_by_label("More options").click();
    harness.run_steps(2);
    harness.get_by_label("Where to save");

    // Switching the language from the options panel takes effect right away.
    harness.get_by_label("Español").click();
    harness.run_steps(2);
    assert!(harness.state().language == Language::Spanish);
    harness.get_by_label("¿Para qué son las fotos?");
    Language::Spanish.apply();
}
