#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod app;
mod calc;
mod ffmpeg;
mod ffmpeg_bundle;

use eframe::egui;

fn main() -> eframe::Result {
    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_title("Rust Encoder — Video Compressor")
            .with_inner_size([880.0, 720.0])
            .with_min_inner_size([680.0, 540.0])
            .with_drag_and_drop(true),
        ..Default::default()
    };

    eframe::run_native(
        "rust-encoder",
        options,
        Box::new(|cc| Ok(Box::new(app::RustEncoderApp::new(cc)))),
    )
}
