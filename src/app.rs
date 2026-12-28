use std::collections::VecDeque;
use std::path::PathBuf;
use std::sync::{Arc, mpsc};
use std::thread;
use std::time::Duration;

use eframe::egui::{self, Align, Color32, CornerRadius, Frame, Margin, RichText, Stroke, Vec2};

use crate::calc::{
    Method, Trim, format_bytes_mb, format_duration, format_eta, parse_target_mb, timestamp,
};
use crate::ffmpeg::{
    AudioMode, EncodeHandle, EncodeJob, EncodeSettings, Encoder, EncoderEvent, Resolution,
    ToolAvailability, VideoMetadata, probe_video, spawn_check_tools, spawn_encode_batch,
};
use crate::ffmpeg_bundle;
use crate::playback::Player;

const MAX_LOG_LINES: usize = 500;
const MAX_COMMAND_LOGS: usize = 50;

const ACCENT: Color32 = Color32::from_rgb(56, 152, 255);
const SUCCESS: Color32 = Color32::from_rgb(76, 195, 138);
const WARNING: Color32 = Color32::from_rgb(245, 180, 65);
const DANGER: Color32 = Color32::from_rgb(235, 87, 87);
fn muted(ui: &egui::Ui) -> Color32 {
    if ui.visuals().dark_mode {
        Color32::from_rgb(155, 162, 175)
    } else {
        Color32::from_rgb(78, 86, 99)
    }
}

#[derive(Debug, Clone)]
enum FileStatus {
    WaitingForEncoder,
    Probing,
    Queued,
    Encoding,
    Done { size_label: String },
    Failed(String),
    Cancelled,
}

#[derive(Default)]
struct Preview {
    requested: Option<u64>,
    texture: Option<egui::TextureHandle>,
}

impl Preview {
    fn show(&self, ui: &mut egui::Ui, size: Vec2) {
        if let Some(texture) = &self.texture {
            ui.image((texture.id(), size));
        } else {
            let (rect, _) = ui.allocate_exact_size(size, egui::Sense::hover());
            ui.painter().rect_filled(rect, 4.0, Color32::BLACK);
            ui.painter().text(
                rect.center(),
                egui::Align2::CENTER_CENTER,
                "No preview",
                egui::FontId::proportional(12.0),
                muted(ui),
            );
        }
    }
}

struct QueueItem {
    id: u64,
    path: PathBuf,
    file_name: String,
    status: FileStatus,
    metadata: Option<VideoMetadata>,
    meta_summary: Option<String>,
    start: String,
    end: String,
    previews: [Preview; 2],
    fraction: f32,
}

impl QueueItem {
    fn reset_trim(&mut self) {
        if let Some(meta) = &self.metadata {
            self.start = timestamp(0);
            self.end = timestamp(Trim::full(meta.duration_secs).end_ms);
        }
    }
    fn trim(&self) -> anyhow::Result<Trim> {
        let duration = self
            .metadata
            .as_ref()
            .ok_or_else(|| anyhow::anyhow!("Waiting for metadata"))?
            .duration_secs;
        Trim::parse(&self.start, &self.end, duration)
    }
}

fn batch_jobs(queue: &[QueueItem]) -> anyhow::Result<Vec<EncodeJob>> {
    queue
        .iter()
        .enumerate()
        .filter_map(|(queue_index, item)| {
            let metadata = item.metadata.as_ref()?;
            Some(item.trim().map(|trim| EncodeJob {
                queue_index,
                input_path: item.path.clone(),
                metadata: metadata.clone(),
                trim,
            }))
        })
        .collect()
}

enum QueueEdit {
    Move(usize, usize),
    Remove(usize),
}

impl QueueEdit {
    fn apply(self, queue: &mut Vec<QueueItem>, selected: &mut Option<u64>) {
        match self {
            Self::Move(from, to) => queue.swap(from, to),
            Self::Remove(idx) => {
                let removed = queue.remove(idx);
                if Some(removed.id) == *selected {
                    *selected = queue.get(idx).or_else(|| queue.last()).map(|i| i.id);
                }
            }
        }
    }
}

struct PreviewResult {
    id: u64,
    point: usize,
    ms: u64,
    pixels: Option<Vec<u8>>,
}

struct ProbeResult {
    id: u64,
    result: Result<VideoMetadata, String>,
}

#[derive(Debug, Default)]
struct LiveProgress {
    active: bool,
    batch_pos: usize,
    batch_total: usize,
    current_file: String,
    pass_index: u8,
    total_passes: u8,
    fraction: f32,
    fps: Option<f64>,
    speed: Option<f64>,
    eta_secs: Option<f64>,
    status_summary: Option<String>,
    summary_color: Option<Color32>,
}

pub struct PakatApp {
    tools: ToolAvailability,
    tools_rx: Option<mpsc::Receiver<ToolAvailability>>,

    settings: EncodeSettings,
    queue: Vec<QueueItem>,
    next_id: u64,
    selected: Option<u64>,
    player: Player,
    preview_rx: Option<mpsc::Receiver<PreviewResult>>,
    progress: LiveProgress,

    probe_tx: mpsc::Sender<ProbeResult>,
    probe_rx: mpsc::Receiver<ProbeResult>,

    encode_handle: Option<EncodeHandle>,

    commands_log: VecDeque<String>,
    stderr_log: VecDeque<String>,
    options_open: bool,
    tab: OptionsTab,
    theme: egui::ThemePreference,
    theme_error: Option<String>,
    updates: crate::updates::Updates,
    first_frame: bool,
}

impl Drop for PakatApp {
    fn drop(&mut self) {
        self.player.pause();
        if let Some(mut handle) = self.encode_handle.take() {
            handle.shutdown();
        }
    }
}

impl PakatApp {
    pub fn new(cc: &eframe::CreationContext<'_>) -> Self {
        let theme = load_theme();
        configure_visuals(&cc.egui_ctx);
        cc.egui_ctx.set_theme(theme);

        let (probe_tx, probe_rx) = mpsc::channel();
        let settings = EncodeSettings::default();

        let ctx_clone = cc.egui_ctx.clone();
        let tools_rx = spawn_check_tools(Arc::new(move || ctx_clone.request_repaint()));

        Self {
            tools: ToolAvailability::default(),
            tools_rx: Some(tools_rx),
            settings,
            queue: Vec::new(),
            next_id: 0,
            selected: None,
            player: Player::default(),
            preview_rx: None,
            progress: LiveProgress::default(),
            probe_tx,
            probe_rx,
            encode_handle: None,
            commands_log: VecDeque::new(),
            stderr_log: VecDeque::new(),
            options_open: false,
            tab: OptionsTab::General,
            theme,
            theme_error: None,
            updates: Default::default(),
            first_frame: true,
        }
    }

    fn is_encoding(&self) -> bool {
        self.encode_handle.is_some()
    }

    fn start_probe(&self, id: u64, path: PathBuf, ffprobe_path: PathBuf, ctx: &egui::Context) {
        let tx = self.probe_tx.clone();
        let ctx_clone = ctx.clone();
        thread::spawn(move || {
            let result = probe_video(&path, &ffprobe_path).map_err(|e| e.to_string());
            let _ = tx.send(ProbeResult { id, result });
            ctx_clone.request_repaint();
        });
    }

    fn add_files(&mut self, paths: Vec<PathBuf>, ctx: &egui::Context) {
        if self.is_encoding() || self.updates.installing {
            return;
        }
        for path in paths {
            if !path.is_file() || self.queue.iter().any(|item| item.path == path) {
                continue;
            }

            let file_name = path
                .file_name()
                .map(|n| n.to_string_lossy().into_owned())
                .unwrap_or_else(|| path.display().to_string());

            let queue_index = self.queue.len();
            let id = self.next_id;
            self.next_id += 1;
            self.selected.get_or_insert(id);
            self.queue.push(QueueItem {
                id,
                start: String::new(),
                end: String::new(),
                previews: Default::default(),
                fraction: 0.0,
                path: path.clone(),
                file_name,
                status: FileStatus::Probing,
                metadata: None,
                meta_summary: None,
            });

            if !self.tools.checked {
                self.queue[queue_index].status = FileStatus::WaitingForEncoder;
            } else if let Some(ffprobe_path) = self.tools.ffprobe_path.clone() {
                self.start_probe(id, path, ffprobe_path, ctx);
            } else {
                let msg = if let Some(ref err) = self.tools.error {
                    format!("Bundled ffprobe unavailable: {err}")
                } else {
                    "ffprobe is not available in PATH.".to_string()
                };
                self.queue[queue_index].status = FileStatus::Failed(msg);
            }
        }
    }

    fn recheck_tools(&mut self, ctx: &egui::Context) {
        if self.tools_rx.is_some() {
            return;
        }
        self.tools.checked = false;
        self.tools.error = None;
        for item in &mut self.queue {
            if item.metadata.is_none()
                && matches!(&item.status, FileStatus::Failed(msg) if msg.contains("ffprobe"))
            {
                item.status = FileStatus::WaitingForEncoder;
            }
        }
        let ctx_clone = ctx.clone();
        self.tools_rx = Some(spawn_check_tools(Arc::new(move || {
            ctx_clone.request_repaint();
        })));
    }

    fn poll_tools_check(&mut self, ctx: &egui::Context) {
        let Some(ref rx) = self.tools_rx else {
            return;
        };
        match rx.try_recv() {
            Ok(avail) => {
                self.tools = avail;
                self.tools_rx = None;

                if !self.is_encoding() {
                    if let Some(ffprobe_path) = self.tools.ffprobe_path.clone() {
                        let to_probe: Vec<(usize, PathBuf)> = self
                            .queue
                            .iter()
                            .enumerate()
                            .filter_map(|(idx, item)| match &item.status {
                                FileStatus::WaitingForEncoder => Some((idx, item.path.clone())),
                                FileStatus::Failed(msg)
                                    if item.metadata.is_none() && msg.contains("ffprobe") =>
                                {
                                    Some((idx, item.path.clone()))
                                }
                                _ => None,
                            })
                            .collect();

                        for (idx, path) in to_probe {
                            self.queue[idx].status = FileStatus::Probing;
                            self.start_probe(self.queue[idx].id, path, ffprobe_path.clone(), ctx);
                        }
                    } else {
                        let err_msg = if let Some(ref err) = self.tools.error {
                            format!("Bundled ffprobe unavailable: {err}")
                        } else {
                            "ffprobe is not available in PATH.".to_string()
                        };
                        for item in &mut self.queue {
                            if matches!(item.status, FileStatus::WaitingForEncoder) {
                                item.status = FileStatus::Failed(err_msg.clone());
                            }
                        }
                    }
                }
            }
            Err(mpsc::TryRecvError::Empty) => {}
            Err(mpsc::TryRecvError::Disconnected) => {
                self.tools.checked = true;
                if cfg!(feature = "bundled-ffmpeg") && self.tools.error.is_none() {
                    self.tools.error =
                        Some("Encoder preparation worker stopped unexpectedly.".to_string());
                }
                self.tools_rx = None;
            }
        }
    }

    fn poll_probe_results(&mut self) {
        while let Ok(msg) = self.probe_rx.try_recv() {
            if let Some(item) = self.queue.iter_mut().find(|item| item.id == msg.id) {
                match msg.result {
                    Ok(meta) => {
                        item.meta_summary = Some(format!(
                            "{}  |  {}  |  {}  |  {}  |  {}",
                            format_duration(meta.duration_secs),
                            meta.resolution_label(),
                            meta.video_codec,
                            format_bytes_mb(meta.file_size_bytes),
                            meta.audio_label(),
                        ));
                        item.metadata = Some(meta);
                        item.reset_trim();
                        item.status = FileStatus::Queued;
                    }
                    Err(err) => {
                        item.meta_summary = None;
                        item.status = FileStatus::Failed(err);
                    }
                }
            }
        }
    }

    // Serialize still-frame requests and coalesce intermediate seeks during a drag.
    fn poll_previews(&mut self, ctx: &egui::Context) {
        if let Some(rx) = &self.preview_rx {
            match rx.try_recv() {
                Err(mpsc::TryRecvError::Empty) => return,
                Ok(msg) => {
                    if let Some(item) = self.queue.iter_mut().find(|i| i.id == msg.id)
                        && (item.previews[msg.point].requested == Some(msg.ms)
                            || item.previews[msg.point].requested.is_none())
                    {
                        item.previews[msg.point].texture = msg.pixels.map(|rgb| {
                            let image =
                                egui::ColorImage::from_rgb(crate::ffmpeg::PREVIEW_SIZE, &rgb);
                            ctx.load_texture("video preview", image, Default::default())
                        });
                    }
                }
                Err(mpsc::TryRecvError::Disconnected) => {}
            }
            self.preview_rx = None;
        }
        let Some(tool) = self.tools.ffmpeg_path.clone() else {
            return;
        };
        // Prioritize the two visible trim points over other rows' thumbnails.
        let selected = self.queue.iter().position(|i| Some(i.id) == self.selected);
        for idx in selected
            .into_iter()
            .chain((0..self.queue.len()).filter(|i| Some(*i) != selected))
        {
            let item = &mut self.queue[idx];
            let Ok(trim) = item.trim() else { continue };
            for (point, ms) in [trim.start_ms, trim.end_ms].into_iter().enumerate() {
                if point == 1 && Some(item.id) != self.selected {
                    continue;
                }
                let preview = &mut item.previews[point];
                if preview.requested == Some(ms) {
                    continue;
                }
                preview.requested = Some(ms);

                let path = item.path.clone();
                let id = item.id;
                let ctx = ctx.clone();
                let (tx, rx) = mpsc::channel();
                self.preview_rx = Some(rx);
                thread::spawn(move || {
                    let pixels = crate::ffmpeg::preview(&tool, &path, ms, point == 1);
                    let _ = tx.send(PreviewResult {
                        id,
                        ms,
                        point,
                        pixels,
                    });
                    ctx.request_repaint();
                });
                return;
            }
        }
    }

    fn poll_encode_events(&mut self) {
        let Some(mut handle) = self.encode_handle.take() else {
            return;
        };

        let mut finished = false;
        let mut disconnected = false;

        loop {
            match handle.rx.try_recv() {
                Ok(event) => {
                    if self.apply_encode_event(event) {
                        finished = true;
                    }
                }
                Err(mpsc::TryRecvError::Empty) => break,
                Err(mpsc::TryRecvError::Disconnected) => {
                    disconnected = true;
                    break;
                }
            }
        }

        if finished || disconnected {
            handle.shutdown();
            if disconnected && !finished {
                self.progress.active = false;
                self.progress.eta_secs = None;
                self.progress.status_summary = Some("Encoding worker stopped.".to_string());
                self.progress.summary_color = Some(WARNING);
            }
        } else {
            self.encode_handle = Some(handle);
        }
    }

    fn apply_encode_event(&mut self, event: EncoderEvent) -> bool {
        match event {
            EncoderEvent::FileStarted {
                queue_index,
                batch_pos,
                batch_total,
                file_name,
                output_path,
            } => {
                if let Some(item) = self.queue.get_mut(queue_index) {
                    item.status = FileStatus::Encoding;
                }
                self.progress.active = true;
                self.progress.batch_pos = batch_pos;
                self.progress.batch_total = batch_total;
                self.progress.current_file = file_name.clone();
                self.progress.fraction = 0.0;
                self.progress.fps = None;
                self.progress.speed = None;
                self.progress.eta_secs = None;
                self.progress.status_summary = None;
                self.progress.summary_color = None;
                self.push_stderr_line(format!(
                    "--- Encoding [{batch_pos}/{batch_total}]: {file_name} -> {} ---",
                    output_path.display()
                ));
            }
            EncoderEvent::PassStarted {
                pass_index,
                total_passes,
                command_display,
            } => {
                self.progress.pass_index = pass_index;
                self.progress.total_passes = total_passes;
                self.push_stderr_line(format!(
                    "[Pass {pass_index}/{total_passes}] $ {command_display}"
                ));
                self.push_command_log(command_display);
            }
            EncoderEvent::Progress {
                overall_fraction,
                pass_index,
                total_passes,
                fps,
                speed,
                eta_secs,
            } => {
                if let Some(item) = self
                    .queue
                    .iter_mut()
                    .find(|item| matches!(item.status, FileStatus::Encoding))
                {
                    item.fraction = overall_fraction;
                }
                self.progress.fraction = overall_fraction;
                self.progress.pass_index = pass_index;
                self.progress.total_passes = total_passes;
                self.progress.fps = fps;
                self.progress.speed = speed;
                self.progress.eta_secs = eta_secs;
            }
            EncoderEvent::StderrLine(line) => {
                self.push_stderr_line(line);
            }
            EncoderEvent::FileCompleted {
                queue_index,
                output_path,
                output_size_bytes,
            } => {
                let size_label = format_bytes_mb(output_size_bytes);
                if let Some(item) = self.queue.get_mut(queue_index) {
                    item.fraction = 1.0;
                    item.status = FileStatus::Done {
                        size_label: size_label.clone(),
                    };
                }
                self.progress.fraction = 1.0;
                self.push_stderr_line(format!(
                    "OK Finished: {} ({size_label})",
                    output_path.display()
                ));
            }
            EncoderEvent::FileFailed { queue_index, error } => {
                if let Some(item) = self.queue.get_mut(queue_index) {
                    item.status = FileStatus::Failed(error.clone());
                }
                self.push_stderr_line(format!("ERR Failed: {error}"));
            }
            EncoderEvent::BatchFinished {
                completed,
                failed,
                cancelled,
            } => {
                self.progress.active = false;
                self.progress.eta_secs = None;
                if cancelled {
                    for item in &mut self.queue {
                        if matches!(item.status, FileStatus::Encoding | FileStatus::Queued) {
                            item.status = FileStatus::Cancelled;
                        }
                    }
                    self.progress.status_summary = Some(format!(
                        "Cancelled ({completed} completed, {failed} failed)."
                    ));
                    self.progress.summary_color = Some(WARNING);
                    self.push_stderr_line("--- Encoding cancelled by user ---".to_string());
                } else {
                    self.progress.status_summary =
                        Some(format!("Done: {completed} completed, {failed} failed."));
                    self.progress.summary_color = Some(if failed == 0 { SUCCESS } else { WARNING });
                }
                return true;
            }
        }
        false
    }

    fn push_command_log(&mut self, cmd: String) {
        if self.commands_log.len() >= MAX_COMMAND_LOGS {
            self.commands_log.pop_front();
        }
        self.commands_log.push_back(cmd);
    }

    fn push_stderr_line(&mut self, line: String) {
        if self.stderr_log.len() >= MAX_LOG_LINES {
            self.stderr_log.pop_front();
        }
        self.stderr_log.push_back(line);
    }

    fn start_encoding(&mut self, ctx: &egui::Context) {
        let Some(ffmpeg_path) = self.tools.ffmpeg_path.clone() else {
            return;
        };
        if self.updates.installing
            || self.is_encoding()
            || !self.tools.ffmpeg_ok
            || self.validate_targets().is_err()
        {
            return;
        }

        let Ok(jobs) = batch_jobs(&self.queue) else {
            return;
        };
        for job in &jobs {
            let item = &mut self.queue[job.queue_index];
            item.status = FileStatus::Queued;
            item.fraction = 0.0;
        }
        if jobs.is_empty() {
            return;
        }

        self.player.pause();
        self.commands_log.clear();
        self.stderr_log.clear();
        self.progress = LiveProgress {
            active: true,
            batch_total: jobs.len(),
            ..LiveProgress::default()
        };

        let ctx_clone = ctx.clone();
        let repaint: Arc<dyn Fn() + Send + Sync> = Arc::new(move || ctx_clone.request_repaint());
        self.encode_handle = Some(spawn_encode_batch(
            jobs,
            self.settings.clone(),
            ffmpeg_path,
            repaint,
        ));
    }

    fn cancel_encoding(&self) {
        if let Some(ref handle) = self.encode_handle {
            handle.cancel();
        }
    }

    fn render_header(&mut self, ui: &mut egui::Ui, ctx: &egui::Context) {
        ui.horizontal(|ui| {
            ui.label(
                RichText::new("Pakat")
                    .size(22.0)
                    .strong()
                    .color(ui.visuals().strong_text_color()),
            );
            ui.label(
                RichText::new("Target-size video compressor")
                    .size(13.0)
                    .color(muted(ui)),
            );

            ui.with_layout(egui::Layout::right_to_left(Align::Center), |ui| {
                if ui.button("Options").clicked() {
                    self.options_open = true;
                }

                let checking = self.tools_rx.is_some();
                let check_btn_label = if cfg!(feature = "bundled-ffmpeg")
                    && self.tools.checked
                    && !self.tools.all_present()
                {
                    "Retry"
                } else {
                    "Re-check"
                };
                if !self.tools.all_present()
                    && ui
                        .add_enabled(!checking, egui::Button::new(check_btn_label))
                        .clicked()
                {
                    self.recheck_tools(ctx);
                }

                let (dot_color, status_text) = if !self.tools.checked {
                    if cfg!(feature = "bundled-ffmpeg") {
                        (WARNING, "Preparing encoder...")
                    } else {
                        (muted(ui), "Checking ffmpeg...")
                    }
                } else if self.tools.all_present() {
                    if cfg!(feature = "bundled-ffmpeg") {
                        (SUCCESS, "Bundled encoder ready")
                    } else {
                        (SUCCESS, "System encoder ready")
                    }
                } else if cfg!(feature = "bundled-ffmpeg") {
                    (DANGER, "Encoder setup failed")
                } else {
                    (DANGER, "Missing dependencies")
                };

                if !self.tools.all_present() {
                    ui.label(RichText::new(status_text).color(dot_color).size(12.5));
                }
                let (rect, response) =
                    ui.allocate_exact_size(Vec2::splat(18.0), egui::Sense::hover());
                ui.painter().circle_filled(rect.center(), 4.5, dot_color);
                response.on_hover_text(status_text);
            });
        });

        if self.tools.checked && !self.tools.all_present() {
            ui.add_space(6.0);
            Frame::new()
                .fill(Color32::from_rgb(64, 28, 28))
                .stroke(Stroke::new(1.0, DANGER))
                .corner_radius(CornerRadius::same(6))
                .inner_margin(Margin::symmetric(12, 8))
                .show(ui, |ui| {
                    ui.set_width(ui.available_width());
                    if let Some(ref err) = self.tools.error {
                        let mut retry_clicked = false;
                        ui.horizontal(|ui| {
                            ui.vertical(|ui| {
                                ui.label(
                                    RichText::new("Failed to prepare bundled FFmpeg")
                                        .color(Color32::from_rgb(255, 220, 220))
                                        .strong(),
                                );
                                ui.label(
                                    RichText::new(err)
                                        .color(Color32::from_rgb(255, 200, 200))
                                        .size(12.0),
                                );
                            });
                            ui.with_layout(egui::Layout::right_to_left(Align::Center), |ui| {
                                if ui.button("Retry").clicked() {
                                    retry_clicked = true;
                                }
                            });
                        });
                        if retry_clicked {
                            self.recheck_tools(ctx);
                        }
                    } else {
                        let missing = match (self.tools.ffmpeg_ok, self.tools.ffprobe_ok) {
                            (false, false) => "ffmpeg, ffprobe",
                            (false, true) => "ffmpeg",
                            (true, false) => "ffprobe",
                            (true, true) => unreachable!(),
                        };
                        ui.label(
                            RichText::new(format!(
                                "Missing from PATH: {missing}. Install FFmpeg and ensure it is on your system PATH, then click Re-check."
                            ))
                            .color(Color32::from_rgb(255, 210, 210))
                            .strong(),
                        );
                    }
                });
        } else if !self.tools.checked && cfg!(feature = "bundled-ffmpeg") {
            ui.add_space(6.0);
            Frame::new()
                .fill(ui.visuals().faint_bg_color)
                .stroke(Stroke::new(1.0, ui.visuals().widgets.noninteractive.bg_stroke.color))
                .corner_radius(CornerRadius::same(6))
                .inner_margin(Margin::symmetric(12, 8))
                .show(ui, |ui| {
                    ui.set_width(ui.available_width());
                    ui.horizontal(|ui| {
                        ui.spinner();
                        ui.label(
                            RichText::new(
                                "Preparing encoder... verifying/extracting bundled ffmpeg and ffprobe.",
                            )
                            .color(ui.visuals().text_color())
                            .size(12.5),
                        );
                    });
                });
        }
    }

    fn render_drop_zone_and_queue(&mut self, ui: &mut egui::Ui, ctx: &egui::Context) {
        let encoding = self.is_encoding();
        let previous = self.selected;

        card_frame(ui).show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.horizontal(|ui| {
                ui.label(RichText::new("Input Videos").strong().size(14.5));
                ui.label(
                    RichText::new(format!("({})", self.queue.len()))
                        .color(muted(ui))
                        .size(13.0),
                );
                ui.with_layout(egui::Layout::right_to_left(Align::Center), |ui| {
                    if ui
                        .add_enabled(
                            !encoding && !self.queue.is_empty(),
                            egui::Button::new("Clear"),
                        )
                        .clicked()
                    {
                        self.queue.clear();
                        self.selected = None;
                        self.player.seek(0, false);
                        self.progress = LiveProgress::default();
                    }
                    if ui
                        .add_enabled(!encoding, egui::Button::new("+ Add Videos..."))
                        .clicked()
                        && let Some(files) = rfd::FileDialog::new()
                            .add_filter(
                                "Video files",
                                &[
                                    "mp4", "mkv", "mov", "avi", "webm", "m4v", "wmv", "flv", "ts",
                                ],
                            )
                            .pick_files()
                    {
                        self.add_files(files, ctx);
                    }
                });
            });

            ui.add_space(6.0);

            if self.queue.is_empty() {
                Frame::new()
                    .fill(ui.visuals().panel_fill)
                    .stroke(Stroke::new(1.0, Color32::from_rgb(66, 74, 90)))
                    .corner_radius(CornerRadius::same(8))
                    .inner_margin(Margin::symmetric(16, 28))
                    .show(ui, |ui| {
                        ui.set_width(ui.available_width());
                        ui.vertical_centered(|ui| {
                            ui.label(
                                RichText::new("Drop one or more video files here")
                                    .size(15.0)
                                    .color(ui.visuals().text_color()),
                            );
                            ui.add_space(4.0);
                            ui.label(
                                RichText::new("or click \"+ Add Videos...\" above")
                                    .size(12.5)
                                    .color(muted(ui)),
                            );
                        });
                    });
            } else {
                let mut action = None;
                egui::ScrollArea::vertical()
                    .max_height(240.0)
                    .auto_shrink([false, true])
                    .show(ui, |ui| {
                        for idx in 0..self.queue.len() {
                            if let Some(edit) = self.render_row(ui, idx, encoding) {
                                action = Some(edit);
                            }
                            ui.add_space(4.0);
                        }
                    });
                if let Some(edit) = action {
                    edit.apply(&mut self.queue, &mut self.selected);
                    self.progress = LiveProgress::default();
                }
                if self.selected != previous {
                    self.player.seek(0, false);
                }
                if let Some(item) = self
                    .queue
                    .iter_mut()
                    .find(|i| Some(i.id) == self.selected && i.metadata.is_some())
                {
                    render_trim(
                        ui,
                        item,
                        encoding,
                        &mut self.progress,
                        &mut self.player,
                        self.tools.ffmpeg_path.as_ref(),
                    );
                }
            }
        });
    }

    fn render_row(&mut self, ui: &mut egui::Ui, idx: usize, encoding: bool) -> Option<QueueEdit> {
        let item = &self.queue[idx];
        let mut action = None;
        let count = self.queue.len();
        let selected = self.selected == Some(item.id);
        let frame = Frame::new()
            .fill(ui.visuals().panel_fill)
            .stroke(Stroke::new(
                1.0,
                if selected {
                    ACCENT
                } else {
                    ui.visuals().widgets.noninteractive.bg_stroke.color
                },
            ))
            .corner_radius(6)
            .inner_margin(8);
        let row = frame.show(ui, |ui| {
            ui.horizontal(|ui| {
                item.previews[0].show(ui, Vec2::new(112.0, 63.0));
                ui.vertical(|ui| {
                    ui.set_width(ui.available_width());
                    ui.horizontal(|ui| {
                        let width = (ui.available_width() - 230.0).max(80.0);
                        ui.allocate_ui(Vec2::new(width, 18.0), |ui| {
                            if ui
                                .add(egui::Button::selectable(selected, &item.file_name).truncate())
                                .on_hover_text(item.path.display().to_string())
                                .clicked()
                            {
                                self.selected = Some(item.id);
                            }
                        });
                        ui.with_layout(egui::Layout::right_to_left(Align::Center), |ui| {
                            if ui
                                .add_enabled(!encoding, egui::Button::new("Remove").small())
                                .clicked()
                            {
                                action = Some(QueueEdit::Remove(idx));
                            }
                            if ui
                                .add_enabled(
                                    !encoding && idx + 1 < count,
                                    egui::Button::new("Down").small(),
                                )
                                .clicked()
                            {
                                action = Some(QueueEdit::Move(idx, idx + 1));
                            }
                            if ui
                                .add_enabled(!encoding && idx > 0, egui::Button::new("Up").small())
                                .clicked()
                            {
                                action = Some(QueueEdit::Move(idx, idx - 1));
                            }
                            let (label, color) = match &item.status {
                                FileStatus::WaitingForEncoder => ("Preparing", muted(ui)),
                                FileStatus::Probing => ("Probing", muted(ui)),
                                FileStatus::Queued => ("Queued", ACCENT),
                                FileStatus::Encoding => ("Encoding", WARNING),
                                FileStatus::Done { .. } => ("Done", SUCCESS),
                                FileStatus::Failed(_) => ("Failed", DANGER),
                                FileStatus::Cancelled => ("Cancelled", WARNING),
                            };
                            ui.colored_label(color, label);
                        });
                    });
                    render_details(ui, item, &self.settings);
                    ui.add(
                        egui::ProgressBar::new(item.fraction)
                            .show_percentage()
                            .desired_height(12.0),
                    );
                });
            });
        });
        // Observe clicks without putting an interactive layer over the row buttons.
        if action.is_none()
            && row.response.contains_pointer()
            && ui.input(|i| i.pointer.primary_clicked())
        {
            self.selected = Some(item.id);
            ui.ctx().request_repaint();
        }
        action
    }

    fn render_settings(&mut self, ui: &mut egui::Ui) {
        let encoding = self.is_encoding();
        let is_rewrap = self.settings.encoder.is_rewrap();

        card_frame(ui).show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.label(
                RichText::new("Shared compression settings")
                    .strong()
                    .size(14.5),
            );
            ui.add_space(8.0);

            egui::Grid::new("settings_grid")
                .num_columns(2)
                .spacing([18.0, 10.0])
                .show(ui, |ui| {
                    ui.label("Compression method");
                    ui.add_enabled_ui(!encoding && !is_rewrap, |ui| {
                        ui.horizontal(|ui| {
                            ui.selectable_value(
                                &mut self.settings.method,
                                Method::Percentage,
                                "Percentage",
                            );
                            ui.selectable_value(
                                &mut self.settings.method,
                                Method::Size,
                                "Size (MB)",
                            );
                        });
                    });
                    ui.end_row();
                    if !is_rewrap {
                        ui.label("");
                        ui.add_enabled_ui(!encoding, |ui| {
                            ui.horizontal_wrapped(|ui| match self.settings.method {
                                Method::Size => {
                                    ui.add(
                                        egui::TextEdit::singleline(&mut self.settings.size_mb)
                                            .desired_width(80.0)
                                            .hint_text("25"),
                                    );
                                    ui.label("MB");
                                    for preset in ["8", "25", "50", "100"] {
                                        if ui
                                            .selectable_label(
                                                self.settings.size_mb == preset,
                                                format!("{preset} MB"),
                                            )
                                            .clicked()
                                        {
                                            self.settings.size_mb = preset.into();
                                        }
                                    }
                                }
                                Method::Percentage => {
                                    ui.add(
                                        egui::Slider::new(&mut self.settings.percent, 1..=99)
                                            .suffix("%"),
                                    );
                                    if let Some(item) =
                                        self.queue.iter().find(|i| Some(i.id) == self.selected)
                                        && let (Some(meta), Ok(trim)) =
                                            (&item.metadata, item.trim())
                                        && let Ok(size) = self.settings.target_mb(meta, trim)
                                    {
                                        ui.label(format!("Estimated output  {size:.3} MB"));
                                    } else {
                                        ui.weak("Select a valid clip to estimate size");
                                    }
                                }
                            });
                        });
                        ui.end_row();
                    }

                    ui.label("Encoder:");
                    ui.add_enabled_ui(!encoding, |ui| {
                        let prev = self.settings.encoder;
                        egui::ComboBox::from_id_salt("encoder_combo")
                            .width(230.0)
                            .selected_text(self.settings.encoder.label())
                            .show_ui(ui, |ui| {
                                for enc in Encoder::ALL {
                                    ui.selectable_value(
                                        &mut self.settings.encoder,
                                        enc,
                                        enc.label(),
                                    );
                                }
                            });
                        if self.settings.encoder != prev
                            && self.settings.encoder.supports_two_pass()
                            && !prev.supports_two_pass()
                        {
                            self.settings.two_pass = true;
                        }
                    });
                    ui.end_row();

                    if self.settings.encoder.supports_two_pass() {
                        ui.label("2-Pass Encoding:");
                        ui.add_enabled_ui(!encoding, |ui| {
                            ui.checkbox(
                                &mut self.settings.two_pass,
                                "Better file-size accuracy & quality (recommended for CPU)",
                            );
                        });
                        ui.end_row();
                    } else if self.settings.encoder.is_nvenc() {
                        ui.label("Rate Control:");
                        ui.label(
                            RichText::new("1-pass VBR (NVENC uses -rc vbr -b:v -maxrate -bufsize)")
                                .size(12.0)
                                .color(muted(ui)),
                        );
                        ui.end_row();
                    } else {
                        ui.label("Mode:");
                        ui.label(
                            RichText::new(
                                "Lossless stream copy can only cut cleanly on keyframes.",
                            )
                            .size(12.0)
                            .color(muted(ui)),
                        );
                        ui.end_row();
                    }

                    ui.label("Audio:");
                    ui.add_enabled_ui(!encoding && !is_rewrap, |ui| {
                        egui::ComboBox::from_id_salt("audio_combo")
                            .width(120.0)
                            .selected_text(self.settings.audio_mode.label())
                            .show_ui(ui, |ui| {
                                for mode in AudioMode::ALL {
                                    ui.selectable_value(
                                        &mut self.settings.audio_mode,
                                        mode,
                                        mode.label(),
                                    );
                                }
                            });
                    });
                    ui.end_row();

                    ui.label("Resolution:");
                    ui.add_enabled_ui(!encoding && !is_rewrap, |ui| {
                        egui::ComboBox::from_id_salt("resolution_combo")
                            .width(120.0)
                            .selected_text(self.settings.resolution.label())
                            .show_ui(ui, |ui| {
                                for res in Resolution::ALL {
                                    ui.selectable_value(
                                        &mut self.settings.resolution,
                                        res,
                                        res.label(),
                                    );
                                }
                            });
                        ui.label(
                            RichText::new("(downscales only)")
                                .size(11.5)
                                .color(muted(ui)),
                        );
                    });
                    ui.end_row();

                    ui.label("Output Folder:");
                    ui.add_enabled_ui(!encoding, |ui| {
                        ui.horizontal(|ui| {
                            let label = match &self.settings.output_dir {
                                Some(dir) => dir.display().to_string(),
                                None => "Same as input (_compressed suffix)".to_string(),
                            };
                            ui.label(RichText::new(label).size(12.0).color(muted(ui)));
                            if ui.button("Browse...").clicked()
                                && let Some(folder) = rfd::FileDialog::new().pick_folder()
                            {
                                self.settings.output_dir = Some(folder);
                            }
                            if self.settings.output_dir.is_some() && ui.button("Reset").clicked() {
                                self.settings.output_dir = None;
                            }
                        });
                    });
                    ui.end_row();
                });
            if let Err(err) = self.validate_targets() {
                ui.colored_label(DANGER, err.to_string());
            }
        });
    }

    fn validate_targets(&self) -> anyhow::Result<()> {
        if self.settings.encoder.is_rewrap() {
            return Ok(());
        }
        if self.settings.method == Method::Size {
            parse_target_mb(&self.settings.size_mb)?;
        }
        for item in &self.queue {
            if let (Some(meta), Ok(trim)) = (&item.metadata, item.trim()) {
                self.settings
                    .bitrate(meta, trim)
                    .map_err(|e| anyhow::anyhow!("{} - {e}", item.file_name))?;
            }
        }
        Ok(())
    }

    fn render_controls_and_progress(&mut self, ui: &mut egui::Ui, ctx: &egui::Context) {
        let encoding = self.is_encoding();
        let ready_count = self
            .queue
            .iter()
            .filter(|item| item.metadata.is_some())
            .count();
        let ready = self.queue.iter().all(|item| match item.status {
            FileStatus::WaitingForEncoder | FileStatus::Probing => false,
            _ => item.metadata.is_none() || item.trim().is_ok(),
        });
        let can_start = !encoding
            && !self.updates.installing
            && self.tools.all_present()
            && ready
            && ready_count > 0
            && self.validate_targets().is_ok();

        ui.horizontal(|ui| {
            let start_label = if ready_count > 1 {
                format!("Compress {ready_count} Videos")
            } else {
                "Compress".to_string()
            };
            let start_btn = egui::Button::new(
                RichText::new(start_label)
                    .size(14.5)
                    .strong()
                    .color(Color32::WHITE),
            )
            .fill(if can_start {
                ACCENT
            } else {
                Color32::from_rgb(56, 62, 74)
            })
            .min_size(Vec2::new(150.0, 34.0));

            if ui.add_enabled(can_start, start_btn).clicked() {
                self.start_encoding(ctx);
            }

            if encoding {
                let cancel_btn = egui::Button::new(
                    RichText::new("Cancel")
                        .size(14.0)
                        .strong()
                        .color(Color32::WHITE),
                )
                .fill(DANGER)
                .min_size(Vec2::new(96.0, 34.0));
                if ui.add(cancel_btn).clicked() {
                    self.cancel_encoding();
                }
            }

            if !encoding && let Some(ref summary) = self.progress.status_summary {
                ui.add_space(6.0);
                let color = self.progress.summary_color.unwrap_or(WARNING);
                ui.label(RichText::new(summary).color(color).strong());
            }
        });

        if encoding || self.progress.fraction > 0.0 {
            ui.add_space(8.0);
            let pct = (self.progress.fraction * 100.0).clamp(0.0, 100.0);
            let bar = egui::ProgressBar::new(self.progress.fraction.clamp(0.0, 1.0))
                .text(format!("{pct:.1}%"))
                .animate(encoding);
            ui.add(bar);

            ui.add_space(4.0);
            ui.horizontal_wrapped(|ui| {
                if self.progress.batch_total > 0 {
                    ui.label(
                        RichText::new(format!(
                            "File {}/{}: {}",
                            self.progress.batch_pos,
                            self.progress.batch_total,
                            self.progress.current_file
                        ))
                        .size(12.0)
                        .color(ui.visuals().text_color()),
                    );
                }
                if self.progress.total_passes > 0 {
                    ui.label(
                        RichText::new(format!(
                            "|  Pass {}/{}",
                            self.progress.pass_index, self.progress.total_passes
                        ))
                        .size(12.0)
                        .color(muted(ui)),
                    );
                }
                let fps_str = self
                    .progress
                    .fps
                    .map(|f| format!("{f:.1} fps"))
                    .unwrap_or_else(|| "-- fps".to_string());
                let speed_str = self
                    .progress
                    .speed
                    .map(|s| format!("{s:.2}x"))
                    .unwrap_or_else(|| "--x".to_string());
                let eta_str = format_eta(self.progress.eta_secs);
                ui.label(
                    RichText::new(format!("|  {fps_str}  |  {speed_str}  |  ETA {eta_str}"))
                        .size(12.0)
                        .color(muted(ui)),
                );
            });
        }
    }

    fn render_log_drawer(&mut self, ui: &mut egui::Ui, ctx: &egui::Context) {
        egui::CollapsingHeader::new(RichText::new("FFmpeg Command & Log").strong().size(13.5))
            .default_open(false)
            .show(ui, |ui| {
                ui.horizontal(|ui| {
                    if ui
                        .add_enabled(
                            !self.commands_log.is_empty(),
                            egui::Button::new("Copy Command"),
                        )
                        .clicked()
                    {
                        let text: String = self
                            .commands_log
                            .iter()
                            .map(String::as_str)
                            .collect::<Vec<_>>()
                            .join("\n");
                        ctx.copy_text(text);
                    }
                    if ui
                        .add_enabled(
                            !self.stderr_log.is_empty() || !self.commands_log.is_empty(),
                            egui::Button::new("Clear Log"),
                        )
                        .clicked()
                    {
                        self.commands_log.clear();
                        self.stderr_log.clear();
                    }
                });

                if !self.commands_log.is_empty() {
                    ui.add_space(4.0);
                    ui.label(
                        RichText::new("Generated command(s):")
                            .size(11.5)
                            .color(muted(ui)),
                    );
                    Frame::new()
                        .fill(ui.visuals().extreme_bg_color)
                        .stroke(Stroke::new(
                            1.0,
                            ui.visuals().widgets.noninteractive.bg_stroke.color,
                        ))
                        .corner_radius(CornerRadius::same(4))
                        .inner_margin(Margin::same(8))
                        .show(ui, |ui| {
                            ui.set_width(ui.available_width());
                            for cmd in &self.commands_log {
                                ui.label(
                                    RichText::new(cmd)
                                        .monospace()
                                        .size(11.0)
                                        .color(ui.visuals().hyperlink_color),
                                );
                            }
                        });
                }

                ui.add_space(6.0);
                ui.label(RichText::new("Output log:").size(11.5).color(muted(ui)));
                Frame::new()
                    .fill(ui.visuals().extreme_bg_color)
                    .stroke(Stroke::new(
                        1.0,
                        ui.visuals().widgets.noninteractive.bg_stroke.color,
                    ))
                    .corner_radius(CornerRadius::same(4))
                    .inner_margin(Margin::same(8))
                    .show(ui, |ui| {
                        ui.set_width(ui.available_width());
                        egui::ScrollArea::vertical()
                            .max_height(180.0)
                            .stick_to_bottom(self.is_encoding())
                            .show(ui, |ui| {
                                if self.stderr_log.is_empty() {
                                    ui.label(
                                        RichText::new("No output yet.")
                                            .monospace()
                                            .size(11.0)
                                            .color(muted(ui)),
                                    );
                                } else {
                                    for line in &self.stderr_log {
                                        ui.label(
                                            RichText::new(line)
                                                .monospace()
                                                .size(11.0)
                                                .color(ui.visuals().text_color()),
                                        );
                                    }
                                }
                            });
                    });
            });
    }

    fn render_options(&mut self, ctx: &egui::Context) {
        if !self.options_open && !self.updates.installing {
            return;
        }
        let mut open = true;
        egui::Window::new("Options")
            .open(&mut open)
            .resizable(true)
            .collapsible(false)
            .default_width(560.0)
            .default_height(460.0)
            .vscroll(true)
            .show(ctx, |ui| {
                ui.add_enabled_ui(!self.updates.installing, |ui| {
                    ui.horizontal(|ui| {
                        for (tab, label) in [
                            (OptionsTab::General, "General"),
                            (OptionsTab::About, "About"),
                            (OptionsTab::Updates, "Updates"),
                        ] {
                            if ui.selectable_value(&mut self.tab, tab, label).changed() {
                                self.updates.confirming = false;
                            }
                        }
                    });
                });
                ui.separator();
                match self.tab {
                    OptionsTab::General => {
                        ui.horizontal(|ui| {
                            ui.label("Theme");
                            use egui::ThemePreference::*;
                            for (theme, label) in
                                [(System, "System"), (Light, "Light"), (Dark, "Dark")]
                            {
                                if ui.selectable_value(&mut self.theme, theme, label).changed() {
                                    ctx.set_theme(theme);
                                    self.theme_error = save_theme(theme)
                                        .err()
                                        .map(|e| format!("Cannot save theme. {e}"));
                                }
                            }
                        });
                        if let Some(err) = &self.theme_error {
                            ui.colored_label(DANGER, err);
                        }
                    }
                    OptionsTab::About => self.render_about(ui, ctx),
                    OptionsTab::Updates => {
                        self.updates.ui(ui, self.is_encoding());
                        if self.updates.installing {
                            self.player.pause();
                        }
                    }
                }
            });
        self.options_open = open || self.updates.installing;
        if !open {
            self.updates.confirming = false;
        }
    }

    fn render_about(&self, ui: &mut egui::Ui, ctx: &egui::Context) {
        ui.label(
            RichText::new(format!("Pakat v{}", env!("CARGO_PKG_VERSION")))
                .size(16.0)
                .strong(),
        );
        ui.label(
            RichText::new("Lightweight desktop target-file-size video compressor.")
                .size(12.5)
                .color(muted(ui)),
        );
        ui.add_space(10.0);
        ui.separator();
        ui.add_space(8.0);

        let bundled = ffmpeg_bundle::bundled_info();
        let mode_label = if bundled.is_some() {
            "Bundled static GPL build (embedded inside executable)"
        } else {
            "System PATH FFmpeg"
        };
        let version_text = bundled
            .map(|b| b.version)
            .or(self.tools.ffmpeg_version.as_deref())
            .unwrap_or("Not detected");
        let configure_text = bundled
            .map(|b| b.configure_flags)
            .or(self.tools.ffmpeg_configure.as_deref())
            .unwrap_or("Unavailable");
        let source_url = bundled
            .map(|b| b.source_url)
            .unwrap_or(ffmpeg_bundle::DEFAULT_SOURCE_URL);

        egui::Grid::new("about_ffmpeg_grid")
            .num_columns(2)
            .spacing([12.0, 6.0])
            .show(ui, |ui| {
                ui.label(RichText::new("FFmpeg mode:").strong());
                ui.label(mode_label);
                ui.end_row();

                ui.label(RichText::new("FFmpeg version:").strong());
                ui.label(version_text);
                ui.end_row();
                ui.label(RichText::new("ffprobe version").strong());
                ui.label(
                    self.tools
                        .ffprobe_version
                        .as_deref()
                        .unwrap_or("Not detected"),
                );
                ui.end_row();

                if let Some(info) = bundled {
                    ui.label(RichText::new("Bundle hash:").strong());
                    ui.label(RichText::new(info.bundle_hash).monospace());
                    ui.end_row();

                    ui.label(RichText::new("Binary release:").strong());
                    ui.hyperlink(info.build_url);
                    ui.end_row();
                }

                ui.label(RichText::new("Corresponding source:").strong());
                ui.horizontal_wrapped(|ui| {
                    ui.hyperlink(source_url);
                    if ui.small_button("Copy URL").clicked() {
                        ctx.copy_text(source_url.to_string());
                    }
                });
                ui.end_row();
            });

        ui.add_space(10.0);
        ui.label(RichText::new("Configure flags:").strong());
        Frame::new()
            .fill(ui.visuals().extreme_bg_color)
            .stroke(Stroke::new(
                1.0,
                ui.visuals().widgets.noninteractive.bg_stroke.color,
            ))
            .corner_radius(CornerRadius::same(4))
            .inner_margin(Margin::same(8))
            .show(ui, |ui| {
                ui.set_width(ui.available_width());
                egui::ScrollArea::vertical()
                    .id_salt("about_configure_scroll")
                    .max_height(88.0)
                    .show(ui, |ui| {
                        ui.add(
                            egui::Label::new(
                                RichText::new(configure_text)
                                    .monospace()
                                    .size(11.0)
                                    .color(ui.visuals().text_color()),
                            )
                            .wrap()
                            .selectable(true),
                        );
                    });
            });

        ui.add_space(10.0);
        ui.label(RichText::new("FFmpeg License (GPL):").strong());
        Frame::new()
                    .fill(ui.visuals().extreme_bg_color)
                    .stroke(Stroke::new(1.0, ui.visuals().widgets.noninteractive.bg_stroke.color))
                    .corner_radius(CornerRadius::same(4))
                    .inner_margin(Margin::same(8))
                    .show(ui, |ui| {
                        ui.set_width(ui.available_width());
                        egui::ScrollArea::vertical()
                            .id_salt("about_license_scroll")
                            .max_height(210.0)
                            .show(ui, |ui| {
                                let license_text = bundled.map(|b| b.license_text).unwrap_or(
                                    "This build uses FFmpeg from your system PATH rather than bundling it.\n\
                                     When built with the `bundled-ffmpeg` feature (Windows release builds),\n\
                                     the complete GNU General Public License (GPL) text shipped with the\n\
                                     embedded FFmpeg binary is displayed here.\n\n\
                                     FFmpeg is licensed under the LGPL 2.1+ or GPL 2+/3+ depending on\n\
                                     build configuration. See https://ffmpeg.org/legal.html and the\n\
                                     corresponding source link above.",
                                );
                                ui.label(
                                    RichText::new(license_text)
                                        .monospace()
                                        .size(10.5)
                                        .color(ui.visuals().text_color()),
                                );
                            });
                    });
    }

    fn handle_drag_and_drop(&mut self, ctx: &egui::Context) {
        let (dropped, hovering) = ctx.input(|i| {
            let dropped = if i.raw.dropped_files.is_empty() {
                None
            } else {
                Some(
                    i.raw
                        .dropped_files
                        .iter()
                        .map(|f| f.path().to_path_buf())
                        .collect::<Vec<_>>(),
                )
            };
            (dropped, !i.raw.hovered_files.is_empty())
        });

        if let Some(files) = dropped {
            self.add_files(files, ctx);
        }

        if hovering && !self.is_encoding() {
            let screen_rect = ctx.content_rect();
            let painter = ctx.layer_painter(egui::LayerId::new(
                egui::Order::Foreground,
                egui::Id::unique("drop_overlay"),
            ));
            painter.rect_filled(
                screen_rect,
                0.0,
                Color32::from_rgba_unmultiplied(18, 28, 44, 195),
            );
            painter.rect_stroke(
                screen_rect.shrink(16.0),
                CornerRadius::same(12),
                Stroke::new(2.5, ACCENT),
                egui::StrokeKind::Inside,
            );
            painter.text(
                screen_rect.center(),
                egui::Align2::CENTER_CENTER,
                "Drop video files to add to queue",
                egui::FontId::proportional(22.0),
                Color32::WHITE,
            );
        }
    }
}

impl eframe::App for PakatApp {
    fn logic(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        // Process restart requests and close guards even while the window is minimized.
        self.updates.poll(ctx);
    }

    fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
        let ctx = ui.ctx().clone();
        self.poll_tools_check(&ctx);
        self.poll_probe_results();
        self.poll_previews(&ctx);
        let end = self
            .queue
            .iter()
            .find(|i| Some(i.id) == self.selected)
            .and_then(|i| i.trim().ok())
            .map_or(0, |t| t.end_ms);
        self.player.poll(&ctx, end);
        self.poll_encode_events();

        if self.is_encoding() {
            ctx.request_repaint_after(Duration::from_millis(250));
        }

        egui::CentralPanel::default()
            .frame(
                Frame::new()
                    .fill(ui.visuals().panel_fill)
                    .inner_margin(Margin::same(16)),
            )
            .show(ui, |ui| {
                egui::ScrollArea::vertical()
                    .auto_shrink([false, false])
                    .show(ui, |ui| {
                        if self.updates.installing {
                            ui.disable();
                        }
                        self.render_header(ui, &ctx);
                        ui.add_space(12.0);
                        self.render_drop_zone_and_queue(ui, &ctx);
                        ui.add_space(12.0);
                        self.render_settings(ui);
                        ui.add_space(12.0);
                        self.render_controls_and_progress(ui, &ctx);
                        ui.add_space(12.0);
                        self.render_log_drawer(ui, &ctx);
                    });
            });

        self.handle_drag_and_drop(&ctx);
        self.render_options(&ctx);
        if self.first_frame {
            self.first_frame = false;
            crate::updates::acknowledge_restart();
        }
    }
}

fn render_details(ui: &mut egui::Ui, item: &QueueItem, settings: &EncodeSettings) {
    if let Some(summary) = &item.meta_summary {
        ui.label(RichText::new(summary).size(11.8).color(muted(ui)));
    }
    if let FileStatus::Failed(err) = &item.status {
        ui.add(egui::Label::new(RichText::new(err).small().color(DANGER)).truncate())
            .on_hover_text(err);
    }
    if let Some(meta) = &item.metadata {
        match item.trim() {
            Err(err) => {
                ui.colored_label(DANGER, err.to_string());
            }
            Ok(trim) => {
                ui.horizontal_wrapped(|ui| {
                    ui.small(format!("{:.3} s", trim.seconds()));
                    if let FileStatus::Done { size_label } = &item.status {
                        ui.colored_label(SUCCESS, size_label);
                    }
                    if !settings.encoder.is_rewrap() {
                        match settings.bitrate(meta, trim) {
                            Ok(plan) => {
                                let audio = plan.audio_kbps;
                                if settings.method == Method::Percentage {
                                    ui.small(format!("~{:.3} MB", plan.target_mb));
                                }
                                let (color, note) = if plan.is_very_low {
                                    (WARNING, " (very low)")
                                } else {
                                    (ACCENT, "")
                                };
                                ui.colored_label(
                                    color,
                                    format!(
                                        "{} kbps video{note} + {audio:.0} kbps audio",
                                        plan.video_kbps_rounded
                                    ),
                                );
                            }
                            Err(err) => {
                                ui.colored_label(DANGER, err.to_string());
                            }
                        }
                    }
                });
            }
        }
    }
}

fn timeline(ui: &mut egui::Ui, trim: &mut Trim, duration: u64, position: u64) -> Option<bool> {
    let (rect, _) =
        ui.allocate_exact_size(Vec2::new(ui.available_width(), 30.0), egui::Sense::hover());
    let track = rect.shrink2(Vec2::new(12.0, 12.0));
    let x = |ms: u64| track.left() + track.width() * (ms as f64 / duration as f64) as f32;
    let mut changed = None;
    // Hit areas extend outwards, so both handles remain accessible on very short trims.
    for end in [false, true] {
        let boundary = x(if end { trim.end_ms } else { trim.start_ms });
        let offset = if end { 6.0 } else { -6.0 };
        let center = egui::pos2(boundary + offset, rect.center().y);
        let handle = egui::Rect::from_center_size(center, Vec2::new(12.0, 26.0));
        let resp = ui
            .interact(
                handle,
                ui.scope_id().with(("trim", end)),
                egui::Sense::drag(),
            )
            .on_hover_cursor(egui::CursorIcon::ResizeHorizontal);
        if resp.dragged()
            && let Some(pos) = resp.interact_pointer_pos()
        {
            let ratio = ((pos.x - offset - track.left()) / track.width()).clamp(0.0, 1.0);
            let ms = (ratio as f64 * duration as f64).round() as u64;
            if end {
                trim.end_ms = ms.clamp(trim.start_ms + 1, duration);
            } else {
                trim.start_ms = ms.min(trim.end_ms - 1);
            }
            changed = Some(end);
        }
        let color = if resp.hovered() || resp.dragged() {
            ui.visuals().strong_text_color()
        } else {
            ACCENT
        };
        ui.painter().rect_filled(handle, 3.0, color);
    }
    ui.painter()
        .rect_filled(track, 3.0, ui.visuals().widgets.inactive.bg_fill);
    let mut selected = track;
    selected.min.x = x(trim.start_ms);
    selected.max.x = x(trim.end_ms);
    ui.painter().rect_filled(selected, 0.0, ACCENT);
    ui.painter().vline(
        x(position.clamp(trim.start_ms, trim.end_ms)),
        rect.y_range().shrink(4.0),
        Stroke::new(2.0, ui.visuals().text_color()),
    );
    changed
}

fn render_trim(
    ui: &mut egui::Ui,
    item: &mut QueueItem,
    encoding: bool,
    progress: &mut LiveProgress,
    player: &mut Player,
    tool: Option<&PathBuf>,
) {
    ui.push_id(item.id, |ui| {
        ui.separator();
        ui.add(
            egui::Label::new(
                RichText::new(format!("Source preview  |  {}", item.file_name)).strong(),
            )
            .truncate(),
        );
        let mut changed = None;
        let meta = item.metadata.as_ref().unwrap();
        let duration = Trim::full(meta.duration_secs).end_ms;
        let trim = item.trim().ok();
        let position = trim.map_or(0, |t| player.position.clamp(t.start_ms, t.end_ms));
        ui.horizontal(|ui| {
            let size = Vec2::new(288.0, 162.0);
            if let Some(texture) = &player.texture {
                ui.image((texture.id(), size));
            } else {
                item.previews[player.at_end as usize].show(ui, size);
            }
            ui.vertical(|ui| {
                ui.horizontal(|ui| {
                    if player.playing() {
                        if ui.button("Pause").clicked() {
                            player.pause();
                        }
                    } else if ui
                        .add_enabled(
                            !encoding && trim.is_some() && tool.is_some(),
                            egui::Button::new("Play"),
                        )
                        .clicked()
                        && let (Some(tool), Some(trim)) = (tool, trim)
                    {
                        player.play(
                            ui.ctx().clone(),
                            tool.clone(),
                            item.path.clone(),
                            trim,
                            meta.has_audio,
                        );
                    }
                    ui.monospace(timestamp(position));
                });
                ui.add_enabled_ui(!encoding, |ui| {
                    egui::Grid::new("times").show(ui, |ui| {
                        for (end, label, value) in [
                            (false, "Start", &mut item.start),
                            (true, "End", &mut item.end),
                        ] {
                            ui.label(label);
                            if ui
                                .add(
                                    egui::TextEdit::singleline(value)
                                        .desired_width(128.0)
                                        .font(egui::TextStyle::Monospace),
                                )
                                .changed()
                            {
                                changed = Some(end);
                            }
                            ui.end_row();
                        }
                    });
                    ui.horizontal(|ui| {
                        if ui.button("Reset trim").clicked() {
                            item.start = timestamp(0);
                            item.end = timestamp(duration);
                            changed = Some(false);
                        }
                        ui.weak("HH:MM:SS.mmm");
                    });
                });
                if let Some(err) = &player.error {
                    ui.colored_label(DANGER, err);
                }
            });
        });
        if let Ok(mut range) = item.trim() {
            ui.add_enabled_ui(!encoding, |ui| {
                if let Some(end) = timeline(ui, &mut range, duration, position) {
                    item.start = timestamp(range.start_ms);
                    item.end = timestamp(range.end_ms);
                    changed = Some(end);
                }
            });
        } else if let Err(err) = item.trim() {
            ui.colored_label(DANGER, err.to_string());
        }
        if let Some(end) = changed {
            let after = item.trim().ok();
            player.seek(
                after.map_or(0, |t| if end { t.end_ms } else { t.start_ms }),
                end,
            );
            for (i, preview) in item.previews.iter_mut().enumerate() {
                if preview.requested != after.map(|t| [t.start_ms, t.end_ms][i]) {
                    preview.requested = None;
                }
            }
            item.status = FileStatus::Queued;
            item.fraction = 0.0;
            *progress = LiveProgress::default();
            ui.ctx().request_repaint();
        }
    });
}

fn card_frame(ui: &egui::Ui) -> Frame {
    Frame::new()
        .fill(ui.visuals().faint_bg_color)
        .stroke(Stroke::new(
            1.0,
            ui.visuals().widgets.noninteractive.bg_stroke.color,
        ))
        .corner_radius(CornerRadius::same(8))
        .inner_margin(Margin::same(12))
}

#[derive(Clone, Copy, PartialEq)]
enum OptionsTab {
    General,
    About,
    Updates,
}

fn theme_file() -> anyhow::Result<PathBuf> {
    let base = if cfg!(windows) {
        std::env::var_os("LOCALAPPDATA").map(PathBuf::from)
    } else {
        std::env::var_os("XDG_CONFIG_HOME")
            .map(PathBuf::from)
            .or_else(|| std::env::var_os("HOME").map(|p| PathBuf::from(p).join(".config")))
    };
    Ok(base
        .filter(|p| p.is_absolute())
        .ok_or_else(|| anyhow::anyhow!("Missing configuration directory"))?
        .join("Pakat")
        .join("theme"))
}

fn load_theme() -> egui::ThemePreference {
    theme_file()
        .map(|path| read_theme(&path))
        .unwrap_or_default()
}

fn read_theme(path: &std::path::Path) -> egui::ThemePreference {
    match std::fs::read_to_string(path).ok().as_deref() {
        Some("light") => egui::ThemePreference::Light,
        Some("dark") => egui::ThemePreference::Dark,
        _ => egui::ThemePreference::System,
    }
}

fn save_theme(theme: egui::ThemePreference) -> anyhow::Result<()> {
    write_theme(&theme_file()?, theme)
}

fn write_theme(path: &std::path::Path, theme: egui::ThemePreference) -> anyhow::Result<()> {
    use std::io::Write;
    let dir = path
        .parent()
        .ok_or_else(|| anyhow::anyhow!("Invalid theme path"))?;
    std::fs::create_dir_all(dir)?;
    let mut file = tempfile::NamedTempFile::new_in(dir)?;
    file.write_all(theme.name().as_bytes())?;
    file.persist(path)?;
    Ok(())
}

fn configure_visuals(ctx: &egui::Context) {
    let mut visuals = egui::Visuals::dark();
    visuals.window_fill = Color32::from_rgb(19, 21, 26);
    visuals.panel_fill = Color32::from_rgb(19, 21, 26);
    visuals.selection.bg_fill = ACCENT;
    visuals.selection.stroke = Stroke::new(1.0, Color32::WHITE);
    visuals.faint_bg_color = Color32::from_rgb(28, 31, 38);
    ctx.set_visuals_of(egui::Theme::Dark, visuals);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn theme_round_trips_and_defaults_to_system() {
        use egui::ThemePreference::*;
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("preferences/theme");
        assert_eq!(read_theme(&file), System);
        for theme in [Light, Dark, System] {
            write_theme(&file, theme).unwrap();
            assert_eq!(read_theme(&file), theme);
        }
    }

    #[test]
    fn timeline_drags_both_handles_and_prevents_crossing() {
        use egui::{Event, PointerButton, pos2};
        let ctx = egui::Context::default();
        let mut trim = Trim::full(10.0);
        let mut frame = |events| {
            let mut changed = None;
            let input = egui::RawInput {
                events,
                ..Default::default()
            };
            let mut output = ctx.run_ui(input, |ui| {
                ui.set_width(424.0);
                changed = timeline(ui, &mut trim, 10_000, 0);
            });
            output.textures_delta.clear();
            (changed, trim)
        };
        let button = |x, pressed| Event::PointerButton {
            pos: pos2(x, 15.0),
            button: PointerButton::Primary,
            pressed,
            modifiers: Default::default(),
        };
        frame(vec![]);
        for (from, to, end, expected) in [
            (6.0, 106.0, false, (2500, 10000)),
            (418.0, 318.0, true, (2500, 7500)),
            (106.0, 420.0, false, (7499, 7500)),
        ] {
            frame(vec![
                Event::PointerMoved(pos2(from, 15.0)),
                button(from, true),
            ]);
            let (which, range) = frame(vec![Event::PointerMoved(pos2(to, 15.0))]);
            assert_eq!(which, Some(end));
            assert_eq!((range.start_ms, range.end_ms), expected);
            frame(vec![button(to, false)]);
        }
    }

    #[test]
    fn reorder_keeps_selection_and_trim_with_the_file() {
        let mut queue: Vec<_> = (0..2)
            .map(|id| QueueItem {
                id,
                path: PathBuf::from(format!("{id}.mp4")),
                file_name: format!("{id}.mp4"),
                status: FileStatus::Queued,
                metadata: Some(
                    crate::ffmpeg::parse_ffprobe_json(
                        r#"{"streams":[{"codec_type":"video","duration":"5"}]}"#,
                        0,
                    )
                    .unwrap(),
                ),
                meta_summary: None,
                start: timestamp(id * 1000),
                end: timestamp(5000),
                previews: Default::default(),
                fraction: 0.0,
            })
            .collect();
        let mut selected = Some(1);
        QueueEdit::Move(1, 0).apply(&mut queue, &mut selected);
        assert_eq!(selected, Some(queue[0].id));
        let jobs = batch_jobs(&queue).unwrap();
        assert_eq!(jobs[0].input_path, PathBuf::from("1.mp4"));
        assert_eq!(jobs[0].trim.seconds(), 4.0);
        assert_eq!(jobs[1].trim.seconds(), 5.0);
        queue[0].end = timestamp(0);
        assert!(batch_jobs(&queue).is_err());
        queue[0].reset_trim();
        assert_eq!(batch_jobs(&queue).unwrap()[0].trim.seconds(), 5.0);
        QueueEdit::Remove(0).apply(&mut queue, &mut selected);
        assert_eq!(selected, Some(0));
        QueueEdit::Remove(0).apply(&mut queue, &mut selected);
        assert_eq!(selected, None);
    }
}
