#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod app;
mod calc;
mod ffmpeg;
mod ffmpeg_bundle;
mod playback;
mod updates;

use eframe::egui;

fn main() -> eframe::Result {
    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_title("Pakat")
            .with_inner_size([880.0, 720.0])
            .with_min_inner_size([680.0, 540.0])
            .with_drag_and_drop(true),
        ..Default::default()
    };

    eframe::run_native(
        "pakat",
        options,
        Box::new(|cc| Ok(Box::new(app::PakatApp::new(cc)))),
    )
}
