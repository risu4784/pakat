#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod app;
mod calc;
mod ffmpeg;
mod ffmpeg_bundle;
mod icons;
mod playback;
mod security;
mod startup_blur;
mod updates;

use eframe::egui;

fn main() -> eframe::Result {
    #[cfg(windows)]
    let _process_job = security::initialize().expect("Cannot initialize Windows process security");
    updates::cleanup_orphans();
    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_icon(window_icon())
            .with_title("Pakat")
            .with_inner_size([1280.0, 800.0])
            .with_min_inner_size([1024.0, 600.0])
            .with_resizable(true)
            .with_transparent(false)
            .with_drag_and_drop(true),
        glow_options: eframe::egui_glow::GlowConfiguration {
            // Swapping inside Windows' synchronous move/resize handling must not
            // wait for another refresh. Repaints remain driven by egui/preview frames.
            vsync: !cfg!(target_os = "windows"),
            ..Default::default()
        },
        ..Default::default()
    };

    eframe::run_native(
        "pakat",
        options,
        Box::new(|cc| Ok(Box::new(app::PakatApp::new(cc)))),
    )
}

fn window_icon() -> egui::IconData {
    let directory = ico::IconDir::read(std::io::Cursor::new(include_bytes!("../assets/pakat.ico")))
        .expect("build-validated app icon");
    let image = directory
        .entries()
        .iter()
        .max_by_key(|entry| entry.width() * entry.height())
        .expect("app icon has images")
        .decode()
        .expect("valid app icon image");
    egui::IconData {
        width: image.width(),
        height: image.height(),
        rgba: image.rgba_data().to_vec(),
    }
}
