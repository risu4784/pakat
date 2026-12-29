//! Local visual review harness. Captures the real egui renderer using synthetic metadata.
//! Run: cargo run --example ui-review -- <width> <height> <empty|selected|portrait|error|light> <output.ppm>
#![allow(dead_code)]

#[path = "../src/calc.rs"]
mod calc;
#[path = "../src/ffmpeg.rs"]
mod ffmpeg;
#[path = "../src/ffmpeg_bundle.rs"]
mod ffmpeg_bundle;
#[path = "../src/icons.rs"]
mod icons;
#[path = "../src/playback.rs"]
mod playback;
#[path = "../src/security.rs"]
mod security;
#[path = "../src/startup_blur.rs"]
mod startup_blur;
mod updates {
    include!("../src/updates.rs");

    pub fn review_available_update() -> Updates {
        Updates {
            release: Some(Release {
                tag_name: "v99.0.0".into(),
                body: Some("Synthetic update notice for visual review.".into()),
                assets: vec![],
                draft: false,
                prerelease: false,
            }),
            ..Default::default()
        }
    }
}

mod app {
    include!("../src/app.rs");

    pub struct Review {
        app: PakatApp,
        frame: usize,
        output: PathBuf,
    }

    impl Review {
        pub fn new(cc: &eframe::CreationContext<'_>, mode: &str, output: PathBuf) -> Self {
            configure_visuals(&cc.egui_ctx);
            cc.egui_ctx.set_theme(if mode == "light" {
                egui::ThemePreference::Light
            } else {
                egui::ThemePreference::Dark
            });
            let mut app = PakatApp::empty(egui::ThemePreference::Dark);
            app.source_selection_open = mode.starts_with("startup");
            if mode == "startup-update" {
                app.updates = crate::updates::review_available_update();
            }
            app.tools.checked = true;
            app.tools.ffmpeg_ok = true;
            app.tools.ffprobe_ok = true;
            app.tools.ffmpeg_path = Some(PathBuf::from("ffmpeg-bin/ffmpeg.exe"));
            app.tools.ffprobe_path = Some(PathBuf::from("ffmpeg-bin/ffprobe.exe"));
            if mode != "empty" && !mode.starts_with("startup") {
                let (w, h) = if mode == "portrait" {
                    (1080, 1920)
                } else {
                    (1920, 1080)
                };
                for id in 0..3 {
                    let json = format!(
                        r#"{{"streams":[{{"codec_type":"video","codec_name":"h264","width":{w},"height":{h},"duration":"125.4","avg_frame_rate":"30000/1001"}},{{"codec_type":"audio","codec_name":"aac","bit_rate":"128000"}}],"format":{{"format_name":"mov,mp4,m4a,3gp,3g2,mj2","duration":"125.4"}}}}"#
                    );
                    let name = [
                        "Synthetic review fixture - a deliberately long source filename for truncation.mp4",
                        "Synthetic second source.mp4",
                        "Synthetic third source.mp4",
                    ][id];
                    app.queue.push(QueueItem {
                        id: id as u64,
                        path: PathBuf::from(name),
                        file_name: name.into(),
                        modified: "2026-12-29 15:40".into(),
                        length: "02:05".into(),
                        status: FileStatus::Queued,
                        metadata: Some(
                            crate::ffmpeg::parse_ffprobe_json(&json, 125 * 1_048_576).unwrap(),
                        ),
                        settings: None,
                        start: timestamp(0),
                        end: timestamp(125400),
                        previews: Default::default(),
                        fraction: 0.0,
                    });
                }
                app.selected = Some(0);
                app.player.position = 13400;
                // A flat test texture lets captures verify aspect ratio and rounded image clipping.
                let image = egui::ColorImage::filled([320, 180], Color32::from_rgb(48, 73, 88));
                let texture =
                    cc.egui_ctx
                        .load_texture("Synthetic review fixture", image, Default::default());
                for item in &mut app.queue {
                    item.previews[0].texture = Some(texture.clone());
                }
                app.player.texture = Some(texture);
                app.tools.ffmpeg_path = Some(PathBuf::from("ffmpeg-bin/ffmpeg.exe"));
                let (_tx, rx) = mpsc::channel();
                app.frame_index = Some(FrameIndex {
                    id: 0,
                    cancel: Default::default(),
                    worker: None,
                    rx,
                    times: Some((0..3760).map(|n| n * 1001 / 30).collect()),
                    error: None,
                });
            }
            if mode == "error" {
                app.tools.ffmpeg_ok = false;
                app.tools.error = Some("Synthetic setup failure: unable to verify the encoder in a deliberately long folder path. Retry preparation.".into());
                app.log_open = true;
                app.commands_log
                    .push_back("Synthetic review command: ffmpeg -i input.mp4 output.mp4".into());
                app.stderr_log.push_back(
                    "Synthetic diagnostic: no media was processed for this screenshot.".into(),
                );
                app.settings.size_mb = "invalid".into();
            }
            Self {
                app,
                frame: 0,
                output,
            }
        }
    }

    impl eframe::App for Review {
        fn clear_color(&self, visuals: &egui::Visuals) -> [f32; 4] {
            visuals.panel_fill.to_normalized_gamma_f32()
        }

        fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
            let ctx = ui.ctx().clone();
            egui::CentralPanel::default()
                .frame(Frame::NONE.inner_margin(Margin::symmetric(12, 8)))
                .show(ui, |ui| {
                    self.app.render_header(ui, &ctx);
                    ui.add_space(6.0);
                    self.app.render_workspace(ui, &ctx, None);
                });
            self.app.render_source_selection(&ctx);
            self.app.render_options(&ctx);
            self.frame += 1;
            if self.frame == 12 {
                let path = self.output.clone();
                let callback_ctx = ctx.clone();
                ctx.request_screenshot(move |image| {
                    use std::io::Write;
                    let mut file = std::fs::File::create(path).unwrap();
                    write!(file, "P6\n{} {}\n255\n", image.width(), image.height()).unwrap();
                    for color in image.pixels() {
                        file.write_all(&color.to_array()[..3]).unwrap();
                    }
                    callback_ctx.send_viewport_cmd(egui::ViewportCommand::Close);
                    callback_ctx.request_repaint();
                });
            }
            ctx.request_repaint_after(Duration::from_millis(30));
        }
    }
}

fn main() -> eframe::Result {
    let args: Vec<_> = std::env::args().collect();
    let width: f32 = args[1].parse().unwrap();
    let height: f32 = args[2].parse().unwrap();
    let mode = args[3].clone();
    let output = std::path::PathBuf::from(&args[4]);
    eframe::run_native(
        "Pakat visual review",
        eframe::NativeOptions {
            viewport: eframe::egui::ViewportBuilder::default()
                .with_inner_size([width, height])
                .with_resizable(false),
            ..Default::default()
        },
        Box::new(move |cc| Ok(Box::new(app::Review::new(cc, &mode, output)))),
    )
}
