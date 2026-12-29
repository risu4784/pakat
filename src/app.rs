use std::collections::VecDeque;
use std::path::PathBuf;
use std::sync::{Arc, mpsc};
use std::thread;
use std::time::{Duration, Instant};

use eframe::egui::{self, Align, Color32, CornerRadius, Frame, Margin, RichText, Stroke, Vec2};

use crate::calc::{
    KILOBITS_PER_MIB, Method, Trim, format_bytes_mb, format_duration, format_eta, format_mb,
    timestamp,
};
use crate::ffmpeg::{
    AudioMode, EncodeHandle, EncodeJob, EncodeSettings, Encoder, EncoderEvent, FrameRate, Preset,
    Resolution, ToolAvailability, VideoMetadata, probe_video, spawn_check_tools,
    spawn_encode_batch,
};
use crate::ffmpeg_bundle;
use crate::icons::{
    self, QueueIcon, TransportIcon, paint_source_file, queue_icon_button, transport_button,
};
use crate::playback::Player;

const MAX_LOG_LINES: usize = 500;
const MAX_COMMAND_LOGS: usize = 50;

const CANVAS: Color32 = Color32::from_rgb(11, 12, 14);
const CARD: Color32 = Color32::from_rgb(20, 22, 26);
const INPUT: Color32 = Color32::from_rgb(31, 34, 40);
const HOVER: Color32 = Color32::from_rgb(42, 46, 54);
const BORDER: Color32 = Color32::from_rgb(38, 42, 50);
pub(crate) const ACCENT: Color32 = Color32::from_rgb(191, 227, 247);
pub(crate) const ON_ACCENT: Color32 = Color32::from_rgb(11, 18, 23);
const TEXT: Color32 = Color32::from_rgb(242, 244, 247);
const MUTED: Color32 = Color32::from_rgb(139, 146, 158);
const SUCCESS: Color32 = Color32::from_rgb(134, 223, 172);
const WARNING: Color32 = Color32::from_rgb(242, 184, 114);
const WARNING_BG: Color32 = Color32::from_rgb(58, 42, 26);
const DANGER: Color32 = Color32::from_rgb(235, 87, 87);
const LIGHT_SUCCESS: Color32 = Color32::from_rgb(25, 111, 65);
const LIGHT_WARNING: Color32 = Color32::from_rgb(139, 77, 12);
const LIGHT_DANGER: Color32 = Color32::from_rgb(180, 41, 41);
const LIGHT_ACCENT: Color32 = Color32::from_rgb(31, 96, 132);

fn status_ink(ui: &egui::Ui, color: Color32) -> Color32 {
    if ui.visuals().dark_mode {
        return color;
    }
    match color {
        SUCCESS => LIGHT_SUCCESS,
        WARNING => LIGHT_WARNING,
        DANGER => LIGHT_DANGER,
        ACCENT => ui.visuals().hyperlink_color,
        _ => color,
    }
}

struct FileLog {
    path: PathBuf,
    tx: Option<mpsc::SyncSender<String>>,
    worker: Option<thread::JoinHandle<std::io::Result<()>>>,
}

impl FileLog {
    fn open(path: PathBuf) -> std::io::Result<Self> {
        use std::io::Write;
        let mut file = std::fs::File::create_new(&path)?;
        let (tx, rx) = mpsc::sync_channel::<String>(1024);
        let worker = thread::spawn(move || {
            for line in rx {
                writeln!(file, "{line}")?;
            }
            file.sync_all()
        });
        Ok(Self {
            path,
            tx: Some(tx),
            worker: Some(worker),
        })
    }
}

impl Drop for FileLog {
    fn drop(&mut self) {
        self.tx.take();
        if let Some(worker) = self.worker.take() {
            let _ = worker.join();
        }
    }
}

fn container_label(raw: &str, path: &std::path::Path) -> String {
    let ext = path
        .extension()
        .and_then(|e| e.to_str())
        .unwrap_or_default()
        .to_ascii_lowercase();
    if raw.split(',').any(|f| f == "mov") {
        return match ext.as_str() {
            "mov" => "MOV",
            "m4v" => "M4V",
            _ => "MP4",
        }
        .into();
    }
    if raw.split(',').any(|f| f == "matroska" || f == "webm") {
        return if ext == "webm" { "WebM" } else { "MKV" }.into();
    }
    raw.split(',')
        .next()
        .unwrap_or("Unknown")
        .to_ascii_uppercase()
}

fn open_path(path: &std::path::Path) -> std::io::Result<()> {
    #[cfg(windows)]
    let mut command = std::process::Command::new("explorer.exe");
    #[cfg(target_os = "macos")]
    let mut command = std::process::Command::new("open");
    #[cfg(all(not(windows), not(target_os = "macos")))]
    let mut command = std::process::Command::new("xdg-open");
    let mut child = command.arg(path).spawn()?;
    thread::spawn(move || {
        let _ = child.wait();
    });
    Ok(())
}

fn muted(ui: &egui::Ui) -> Color32 {
    if ui.visuals().dark_mode {
        MUTED
    } else {
        Color32::from_rgb(78, 86, 99)
    }
}

fn fitted_preview(available: Vec2, source: [u32; 2]) -> Vec2 {
    let ratio = source[0].max(1) as f32 / source[1].max(1) as f32;
    let width = available.x.min(available.y * ratio).max(1.0);
    Vec2::new(width, width / ratio)
}

// FFmpeg previews are letterboxed. Crop only those bars, keeping all source pixels visible.
fn preview_uv(texture: Vec2, source: [u32; 2]) -> egui::Rect {
    let ratio = source[0].max(1) as f32 / source[1].max(1) as f32;
    let container = texture.x / texture.y;
    let extent = if ratio > container {
        Vec2::new(1.0, container / ratio)
    } else {
        Vec2::new(ratio / container, 1.0)
    };
    egui::Rect::from_center_size(egui::pos2(0.5, 0.5), extent)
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
    fn show(&self, ui: &mut egui::Ui, size: Vec2) -> egui::Rect {
        if let Some(texture) = &self.texture {
            ui.add(egui::Image::new((texture.id(), size)).corner_radius(8))
                .rect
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
            rect
        }
    }
}

struct QueueItem {
    settings: Option<EncodeSettings>,
    id: u64,
    path: PathBuf,
    file_name: String,
    status: FileStatus,
    metadata: Option<VideoMetadata>,
    modified: String,
    length: String,
    start: String,
    end: String,
    previews: [Preview; 2],
    fraction: f32,
}

impl QueueItem {
    fn set_metadata(&mut self, meta: VideoMetadata) {
        self.modified = meta
            .modified
            .map(|time| {
                chrono::DateTime::<chrono::Local>::from(time)
                    .format("%Y-%m-%d %H:%M")
                    .to_string()
            })
            .unwrap_or_else(|| "—".into());
        self.length = format_duration(meta.duration_secs);
        self.metadata = Some(meta);
        self.reset_trim();
        self.previews = Default::default();
    }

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
                settings: item.settings.clone(),
                queue_index,
                input_path: item.path.clone(),
                metadata: metadata.clone(),
                trim,
            }))
        })
        .collect()
}

// Keep validation and estimates on the same per-clip plan used by the encoder.
fn queue_estimate(queue: &[QueueItem], settings: &EncodeSettings) -> anyhow::Result<Option<f64>> {
    let mut total = 0.0;
    let mut known = true;
    for item in queue {
        let effective = item_settings(item, settings);
        let settings = &effective;
        let rewrap = settings.encoder.is_rewrap();
        let Some(meta) = &item.metadata else { continue };
        settings.validate_container(&item.path, meta)?;
        let trim = item.trim()?;
        if rewrap {
            known &= meta.file_size_bytes > 0;
            total += meta.file_size_bytes as f64 / 1_048_576.0
                * trim.source_fraction(meta.duration_secs);
        } else {
            let plan = settings
                .bitrate(meta, trim)
                .map_err(|e| anyhow::anyhow!("{} - {e}", item.file_name))?;
            total += plan.estimated_mb();
        }
    }
    Ok(known.then_some(total))
}

fn item_settings(item: &QueueItem, defaults: &EncodeSettings) -> EncodeSettings {
    let mut effective = item.settings.clone().unwrap_or_else(|| defaults.clone());
    effective.overwrite_original = defaults.overwrite_original;
    effective.output_dir = defaults.output_dir.clone();
    effective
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

struct SteppedFrame {
    id: u64,
    position: u64,
    pixels: Option<Vec<u8>>,
    size: [usize; 2],
    at_end: bool,
}

struct FrameIndex {
    id: u64,
    cancel: Arc<std::sync::atomic::AtomicBool>,
    worker: Option<thread::JoinHandle<()>>,
    rx: mpsc::Receiver<anyhow::Result<Vec<u64>>>,
    times: Option<Vec<u64>>,
    error: Option<String>,
}

impl Drop for FrameIndex {
    fn drop(&mut self) {
        self.cancel
            .store(true, std::sync::atomic::Ordering::Relaxed);
        if let Some(worker) = self.worker.take() {
            let _ = worker.join();
        }
    }
}

fn sample_trim(trim: Trim, position: u64) -> Option<Trim> {
    let start_ms = position.max(trim.start_ms);
    (start_ms < trim.end_ms).then(|| Trim {
        start_ms,
        end_ms: start_ms.saturating_add(5000).min(trim.end_ms),
    })
}

fn adjacent_frame(times: &[u64], position: u64, forward: bool, trim: Trim) -> Option<u64> {
    if forward {
        times
            .iter()
            .copied()
            .find(|t| *t > position && *t >= trim.start_ms && *t < trim.end_ms)
    } else {
        times
            .iter()
            .rev()
            .copied()
            .find(|t| *t < position && *t >= trim.start_ms && *t < trim.end_ms)
    }
}

struct ProbeResult {
    id: u64,
    result: Result<VideoMetadata, String>,
}

#[derive(Debug, Default)]
struct LiveProgress {
    started: Option<Instant>,
    elapsed: Duration,
    // Preserve the original trim lengths even when an overwrite refreshes metadata.
    durations: Vec<f64>,
    settled: usize,
    settled_secs: f64,
    total_secs: f64,
    succeeded: bool,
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

impl LiveProgress {
    fn start(jobs: &[EncodeJob]) -> Self {
        let durations: Vec<_> = jobs.iter().map(|j| j.trim.seconds()).collect();
        Self {
            started: Some(Instant::now()),
            batch_total: jobs.len(),
            total_secs: durations.iter().sum(),
            durations,
            ..Default::default()
        }
    }

    fn settle_file(&mut self) {
        if let Some(duration) = self.durations.get(self.settled) {
            self.settled_secs += duration;
            self.settled += 1;
        }
        self.fraction = 0.0;
    }

    fn overall(&self) -> f64 {
        if self.total_secs <= 0.0 {
            return 0.0;
        }
        let current = self
            .durations
            .get(self.settled)
            .copied()
            .unwrap_or_default();
        let fraction = (self.settled_secs + current * f64::from(self.fraction)) / self.total_secs;
        if self.settled < self.durations.len() {
            fraction.clamp(0.0, 0.999)
        } else {
            1.0
        }
    }

    fn elapsed_secs(&self) -> f64 {
        self.started
            .map_or(self.elapsed, |start| start.elapsed())
            .as_secs_f64()
    }

    fn remaining(&self, elapsed: f64) -> Option<f64> {
        let fraction = self.overall();
        if self.succeeded {
            Some(0.0)
        } else if self.started.is_some() && fraction > 0.0 {
            Some(elapsed * (1.0 - fraction) / fraction)
        } else {
            None
        }
    }

    fn stop(&mut self) {
        if let Some(start) = self.started.take() {
            self.elapsed = start.elapsed();
        }
        self.eta_secs = None;
    }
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
    confirm_overwrite: bool,
    quit_when_done: bool,
    closing: bool,
    options_open: bool,
    tab: OptionsTab,
    theme: egui::ThemePreference,
    theme_error: Option<String>,
    updates: crate::updates::Updates,
    first_frame: bool,
    source_selection_open: bool,
    startup_backdrop: crate::startup_blur::Backdrop,
    last_output: Option<PathBuf>,
    folder_error: Option<String>,
    log_open: bool,
    sample_handle: Option<EncodeHandle>,
    sample_dir: Option<tempfile::TempDir>,
    sample_output: Option<PathBuf>,
    sample_status: Option<String>,
    sample_fraction: f32,
    frame_index: Option<FrameIndex>,
    still_rx: Option<mpsc::Receiver<SteppedFrame>>,
    file_log: Option<FileLog>,
    log_error: Option<String>,
}

impl Drop for PakatApp {
    fn drop(&mut self) {
        self.player.pause();
        if let Some(mut handle) = self.encode_handle.take() {
            handle.shutdown();
        }
        if let Some(mut handle) = self.sample_handle.take() {
            handle.shutdown();
        }
    }
}

impl PakatApp {
    fn write_file_log(&mut self, line: String) {
        if let Some(log) = &self.file_log
            && log.tx.as_ref().is_some_and(|tx| tx.try_send(line).is_err())
        {
            self.log_error = Some("File logging stopped: disk writer failed or could not keep up. Inline log remains available.".into());
            self.file_log = None;
        }
    }

    pub fn new(cc: &eframe::CreationContext<'_>) -> Self {
        let theme = load_theme();
        configure_visuals(&cc.egui_ctx);
        cc.egui_ctx.set_theme(theme);

        let ctx_clone = cc.egui_ctx.clone();
        let tools_rx = spawn_check_tools(Arc::new(move || ctx_clone.request_repaint()));

        let mut app = Self::empty(theme);
        app.tools_rx = Some(tools_rx);
        app
    }

    fn empty(theme: egui::ThemePreference) -> Self {
        let (probe_tx, probe_rx) = mpsc::channel();
        Self {
            tools: ToolAvailability::default(),
            tools_rx: None,
            settings: EncodeSettings::default(),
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
            confirm_overwrite: false,
            quit_when_done: false,
            closing: false,
            options_open: false,
            tab: OptionsTab::General,
            theme,
            theme_error: None,
            updates: Default::default(),
            first_frame: true,
            source_selection_open: true,
            startup_backdrop: Default::default(),
            last_output: None,
            folder_error: None,
            log_open: false,
            sample_handle: None,
            sample_dir: None,
            sample_output: None,
            sample_status: None,
            sample_fraction: 0.0,
            frame_index: None,
            still_rx: None,
            file_log: None,
            log_error: None,
        }
    }

    fn is_encoding(&self) -> bool {
        self.encode_handle.is_some() || self.sample_handle.is_some()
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
        if self.is_encoding() || self.updates.installing || self.confirm_overwrite || self.closing {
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

            self.progress = LiveProgress::default();
            let queue_index = self.queue.len();
            let id = self.next_id;
            self.next_id += 1;
            self.selected.get_or_insert(id);
            self.source_selection_open = false;
            self.queue.push(QueueItem {
                settings: Some(self.settings.clone()),
                id,
                start: String::new(),
                end: String::new(),
                previews: Default::default(),
                fraction: 0.0,
                path: path.clone(),
                file_name,
                status: FileStatus::Probing,
                metadata: None,
                modified: "—".into(),
                length: "—".into(),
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
                        item.set_metadata(meta);
                        item.status = FileStatus::Queued;
                    }
                    Err(err) => {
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
                        && item.previews[msg.point].requested == Some(msg.ms)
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
        if self.closing
            || self.confirm_overwrite
            || self.is_encoding() && self.settings.overwrite_original
        {
            return;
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
            let cancelled = handle.cancelled();
            handle.shutdown();
            self.progress.stop();
            self.closing = finished && self.quit_when_done && self.progress.succeeded && !cancelled;
            if disconnected && !finished {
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
                self.progress.pass_index = 0;
                self.progress.total_passes = 0;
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
                self.progress.fraction = self.progress.fraction.max(overall_fraction);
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
                replacement,
            } => {
                let size_label = format_bytes_mb(output_size_bytes);
                self.last_output = Some(output_path.clone());
                if let Some(item) = self.queue.get_mut(queue_index) {
                    if let Some(meta) = replacement {
                        self.frame_index = None;
                        item.set_metadata(meta);
                        if self.selected == Some(item.id) {
                            self.player.seek(0, false);
                        }
                    }
                    item.fraction = 1.0;
                    item.status = FileStatus::Done {
                        size_label: size_label.clone(),
                    };
                }
                self.progress.settle_file();
                self.push_stderr_line(format!(
                    "OK Finished: {} ({size_label})",
                    output_path.display()
                ));
            }
            EncoderEvent::FileFailed { queue_index, error } => {
                self.progress.settle_file();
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
                let skipped = self.queue.len().saturating_sub(self.progress.batch_total);
                let failed = failed + skipped;
                self.progress.succeeded =
                    !cancelled && failed == 0 && completed > 0 && completed == self.queue.len();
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
        self.write_file_log(format!("$ {cmd}"));
        if self.commands_log.len() >= MAX_COMMAND_LOGS {
            self.commands_log.pop_front();
        }
        self.commands_log.push_back(cmd);
    }

    fn push_stderr_line(&mut self, line: String) {
        self.write_file_log(line.clone());
        if self.stderr_log.len() >= MAX_LOG_LINES {
            self.stderr_log.pop_front();
        }
        self.stderr_log.push_back(line);
    }

    fn start_encoding(&mut self, ctx: &egui::Context) {
        let (Some(ffmpeg_path), Some(ffprobe_path)) = (
            self.tools.ffmpeg_path.clone(),
            self.tools.ffprobe_path.clone(),
        ) else {
            return;
        };
        if self.updates.installing
            || self.is_encoding()
            || !self.tools.ffmpeg_ok
            || queue_estimate(&self.queue, &self.settings).is_err()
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
        self.frame_index = None;
        self.commands_log.clear();
        self.stderr_log.clear();
        self.progress = LiveProgress::start(&jobs);

        let ctx_clone = ctx.clone();
        let repaint: Arc<dyn Fn() + Send + Sync> = Arc::new(move || ctx_clone.request_repaint());
        self.encode_handle = Some(spawn_encode_batch(
            jobs,
            self.settings.clone(),
            ffmpeg_path,
            ffprobe_path,
            repaint,
        ));
    }

    fn cancel_encoding(&self) {
        if let Some(ref handle) = self.encode_handle {
            handle.cancel();
        }
        if let Some(handle) = &self.sample_handle {
            handle.cancel();
        }
    }

    fn poll_frame_index(&mut self, ctx: &egui::Context) {
        let id = self.selected;
        if self
            .frame_index
            .as_ref()
            .is_some_and(|index| Some(index.id) != id)
        {
            self.frame_index = None;
        }
        if self.frame_index.is_none()
            && !self.is_encoding()
            && !self.closing
            && let Some(item) = self.selected_item()
            && item.metadata.is_some()
            && let Some(tool) = self.tools.ffprobe_path.clone()
        {
            let (id, path) = (item.id, item.path.clone());
            let cancel = Arc::new(std::sync::atomic::AtomicBool::new(false));
            let stop = cancel.clone();
            let (tx, rx) = mpsc::channel();
            let repaint = ctx.clone();
            let worker = thread::spawn(move || {
                let result = crate::ffmpeg::frame_timestamps(&tool, &path, &stop);
                let _ = tx.send(result);
                repaint.request_repaint();
            });
            self.frame_index = Some(FrameIndex {
                id,
                cancel,
                worker: Some(worker),
                rx,
                times: None,
                error: None,
            });
        }
        if let Some(index) = &mut self.frame_index
            && let Ok(result) = index.rx.try_recv()
        {
            match result {
                Ok(times) => index.times = Some(times),
                Err(error) => index.error = Some(format!("Frame stepping unavailable: {error}")),
            }
            if let Some(worker) = index.worker.take() {
                let _ = worker.join();
            }
        }
        if let Some(rx) = &self.still_rx {
            match rx.try_recv() {
                Ok(SteppedFrame {
                    id,
                    position,
                    pixels,
                    size,
                    at_end,
                }) => {
                    if self.selected == Some(id)
                        && self.player.position == position
                        && self.player.at_end == at_end
                        && !self.player.playing()
                        && let Some(pixels) = pixels
                    {
                        self.player.upload(ctx, size, pixels);
                    }
                    self.still_rx = None;
                }
                Err(mpsc::TryRecvError::Disconnected) => self.still_rx = None,
                _ => {}
            }
        }
        if self.still_rx.is_none()
            && !self.is_encoding()
            && !self.closing
            && self.player.needs_still()
        {
            self.request_source_still(ctx);
        } else if self.player.decode_size[0] > 0 && !self.player.playing() {
            ctx.request_repaint_after(Duration::from_millis(200));
        }
    }

    fn request_source_still(&mut self, ctx: &egui::Context) {
        let Some(item) = self.selected_item() else {
            return;
        };
        let (id, path) = (item.id, item.path.clone());
        let Some(tool) = self.tools.ffmpeg_path.clone() else {
            return;
        };
        let (position, at_end, size) = (
            self.player.position,
            self.player.at_end,
            self.player.decode_size,
        );
        if size[0] == 0 {
            return;
        }
        self.player.still_requested = Some((position, at_end, size));
        let (tx, rx) = mpsc::channel();
        self.still_rx = Some(rx);
        let ctx = ctx.clone();
        thread::spawn(move || {
            let pixels = crate::ffmpeg::preview_sized(&tool, &path, position, at_end, size);
            let _ = tx.send(SteppedFrame {
                id,
                position,
                pixels,
                size,
                at_end,
            });
            ctx.request_repaint();
        });
    }

    fn step_frame(&mut self, forward: bool, ctx: &egui::Context) {
        if self.still_rx.is_some() {
            return;
        }
        let Some(item) = self.selected_item() else {
            return;
        };
        let Ok(trim) = item.trim() else { return };
        let Some(times) = self
            .frame_index
            .as_ref()
            .and_then(|index| index.times.as_deref())
        else {
            return;
        };
        let position = self.player.position.clamp(trim.start_ms, trim.end_ms);
        let Some(position) = adjacent_frame(times, position, forward, trim) else {
            return;
        };
        self.player.seek(position, false);
        self.request_source_still(ctx);
    }

    fn start_sample(&mut self, ctx: &egui::Context) {
        if self.is_encoding() || self.updates.installing || !self.tools.all_present() {
            return;
        }
        let Some(item) = self.selected_item() else {
            return;
        };
        let Some(metadata) = item.metadata.clone() else {
            return;
        };
        let Ok(trim) = item.trim() else { return };
        let Some(trim) = sample_trim(trim, self.player.position) else {
            self.sample_status = Some("Move the playhead before End to test a sample.".into());
            return;
        };
        let full_trim = item.trim().unwrap();
        let path = item.path.clone();
        let dir = match tempfile::Builder::new().prefix("pakat-sample-").tempdir() {
            Ok(dir) => dir,
            Err(error) => {
                self.sample_status = Some(error.to_string());
                return;
            }
        };
        let settings =
            match self
                .settings
                .for_sample(&metadata, full_trim, trim, dir.path().to_owned())
            {
                Ok(settings) => settings,
                Err(error) => {
                    self.sample_status = Some(format!("Sample settings invalid: {error}"));
                    return;
                }
            };
        let job = EncodeJob {
            queue_index: 0,
            input_path: path,
            metadata,
            trim,
            settings: None,
        };
        self.player.pause();
        self.frame_index = None;
        self.sample_output = None;
        self.sample_dir = Some(dir);
        self.sample_status = Some("Encoding sample…".into());
        self.sample_fraction = 0.0;
        let repaint = ctx.clone();
        self.sample_handle = Some(spawn_encode_batch(
            vec![job],
            settings,
            self.tools.ffmpeg_path.clone().unwrap(),
            self.tools.ffprobe_path.clone().unwrap(),
            Arc::new(move || repaint.request_repaint()),
        ));
    }

    fn poll_sample(&mut self) {
        let Some(mut handle) = self.sample_handle.take() else {
            return;
        };
        let mut finished = false;
        loop {
            match handle.rx.try_recv() {
                Ok(EncoderEvent::FileCompleted { output_path, .. }) => {
                    self.sample_output = Some(output_path);
                }
                Ok(EncoderEvent::FileFailed { error, .. }) => {
                    self.sample_status = Some(format!("Sample failed: {error}"));
                }
                Ok(EncoderEvent::PassStarted {
                    command_display, ..
                }) => self.push_command_log(command_display),
                Ok(EncoderEvent::StderrLine(line)) => self.push_stderr_line(line),
                Ok(EncoderEvent::Progress {
                    overall_fraction, ..
                }) => self.sample_fraction = overall_fraction,
                Ok(EncoderEvent::BatchFinished {
                    cancelled,
                    completed,
                    ..
                }) => {
                    if cancelled {
                        self.sample_status = Some("Sample cancelled.".into());
                        self.sample_output = None;
                    } else if completed == 1 {
                        self.sample_status = Some("Sample ready (temporary file).".into());
                    }
                    finished = true;
                    break;
                }
                Ok(_) => {}
                Err(mpsc::TryRecvError::Empty) => break,
                Err(mpsc::TryRecvError::Disconnected) => {
                    self.sample_status = Some("Sample worker stopped.".into());
                    finished = true;
                    break;
                }
            }
        }
        if finished {
            handle.shutdown();
        } else {
            self.sample_handle = Some(handle);
        }
    }

    fn render_header(&mut self, ui: &mut egui::Ui, ctx: &egui::Context) {
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = 10.0;
            let (icon, _) = ui.allocate_exact_size(Vec2::splat(30.0), egui::Sense::hover());
            ui.painter()
                .rect_filled(icon, 9.0, ui.visuals().widgets.inactive.bg_fill);
            icons::app_mark(ui.painter(), icon.center(), ui.visuals().hyperlink_color);
            let name = self
                .selected_item()
                .map_or("Pakat".to_owned(), |i| i.file_name.clone());
            Frame::new()
                .fill(ui.visuals().widgets.inactive.bg_fill)
                .corner_radius(99)
                .inner_margin(Margin::symmetric(12, 6))
                .show(ui, |ui| {
                    ui.set_max_width((ui.available_width() - 360.0).clamp(100.0, 440.0));
                    ui.add(egui::Label::new(&name).truncate())
                        .on_hover_text(&name);
                });
            ui.with_layout(egui::Layout::right_to_left(Align::Center), |ui| {
                if queue_icon_button(ui, !self.updates.installing, QueueIcon::Gear, "Settings")
                    .clicked()
                {
                    self.options_open = true;
                }
                if queue_icon_button(
                    ui,
                    true,
                    QueueIcon::Log,
                    "Toggle FFmpeg command and log drawer",
                )
                .clicked()
                {
                    self.log_open = !self.log_open;
                }
                let checking = self.tools_rx.is_some();
                if !self.tools.all_present()
                    && ui
                        .add_enabled(!checking, egui::Button::new("Re-check").frame(false))
                        .clicked()
                {
                    self.recheck_tools(ctx);
                }
                let (color, status) = if !self.tools.checked {
                    (
                        WARNING,
                        if cfg!(feature = "bundled-ffmpeg") {
                            "Preparing encoder..."
                        } else {
                            "Checking FFmpeg..."
                        },
                    )
                } else if self.tools.all_present() {
                    (SUCCESS, "Encoder ready")
                } else {
                    (DANGER, "Encoder unavailable")
                };
                let (dot, response) =
                    ui.allocate_exact_size(Vec2::splat(16.0), egui::Sense::hover());
                ui.painter().circle_filled(dot.center(), 3.5, color);
                let nvenc = self
                    .tools
                    .nvenc
                    .iter()
                    .map(|e| e.label())
                    .collect::<Vec<_>>()
                    .join("\n");
                response.on_hover_text(format!(
                    "{status}\nFFmpeg: {} / ffprobe: {}\nNVENC: {nvenc}",
                    if self.tools.ffmpeg_ok {
                        "ready"
                    } else {
                        "unavailable"
                    },
                    if self.tools.ffprobe_ok {
                        "ready"
                    } else {
                        "unavailable"
                    }
                ));
                if !self.tools.all_present() {
                    ui.small(status);
                }
            });
        });

        if self.tools.checked && !self.tools.all_present() {
            ui.add_space(6.0);
            Frame::new()
                .fill(WARNING_BG)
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
                                        .color(WARNING)
                                        .strong(),
                                );
                                ui.add(egui::Label::new(RichText::new(err).color(WARNING).size(12.0)).truncate()).on_hover_text(err);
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

    fn render_workspace(
        &mut self,
        ui: &mut egui::Ui,
        ctx: &egui::Context,
        shortcut: Option<PreviewAction>,
    ) {
        let area = ui.available_rect_before_wrap();
        let height = (area.height() - 36.0).max(1.0);
        let gap = 12.0;
        let center = (area.width() - 260.0 - 300.0 - gap * 2.0).max(1.0);
        let mut x = area.left();
        for (index, width) in [260.0, center, 300.0].into_iter().enumerate() {
            let rect =
                egui::Rect::from_min_size(egui::pos2(x, area.top()), Vec2::new(width, height));
            let mut pane = ui.new_child(
                egui::UiBuilder::new()
                    .id_salt(("pane", index))
                    .max_rect(rect),
            );
            pane.shrink_clip_rect(rect);
            let frame = if index == 1 {
                Frame::NONE
            } else {
                card_frame(&pane)
            };
            frame.show(&mut pane, |ui| {
                ui.set_min_size(ui.available_size());
                match index {
                    0 => self.render_queue(ui, ctx),
                    1 => self.render_middle(ui, ctx, shortcut),
                    _ => self.render_inspector(ui, ctx),
                }
            });
            x += width + gap;
        }
        ui.allocate_space(Vec2::new(area.width(), height));
        ui.add_space(4.0);
        self.render_progress(ui);
    }

    fn render_queue(&mut self, ui: &mut egui::Ui, ctx: &egui::Context) {
        let encoding = self.is_encoding();
        let previous = self.selected;
        ui.horizontal(|ui| {
            ui.strong(format!("Queue ({})", self.queue.len()));
            ui.with_layout(egui::Layout::right_to_left(Align::Center), |ui| {
                if ui
                    .add_enabled(
                        !encoding && !self.queue.is_empty(),
                        egui::Button::new("Clear").frame(false),
                    )
                    .clicked()
                {
                    self.queue.clear();
                    self.selected = None;
                    self.progress = LiveProgress::default();
                }
            });
        });
        ui.add_space(4.0);
        let add = ui
            .scope(|ui| {
                ui.spacing_mut().button_padding.x = 28.0;
                ui.add_enabled(
                    !encoding,
                    egui::Button::new("Add Videos...")
                        .corner_radius(99)
                        .min_size(Vec2::new(ui.available_width(), 34.0)),
                )
            })
            .inner;
        let plus = egui::pos2(add.rect.left() + 15.0, add.rect.center().y);
        icons::plus(ui.painter(), plus, icons::interaction_ink(ui, &add));
        if add.clicked() {
            self.pick_source_files(ctx);
        }
        ui.add_space(6.0);
        if self.queue.is_empty() {
            ui.vertical_centered(|ui| {
                ui.weak("Drop videos here to add them");
            });
        }
        let mut action = None;
        egui::ScrollArea::vertical()
            .id_salt("queue")
            .auto_shrink([false, false])
            .show(ui, |ui| {
                for idx in 0..self.queue.len() {
                    if let Some(edit) = self.render_row(ui, idx, encoding) {
                        action = Some(edit);
                    }
                    ui.add_space(8.0);
                }
            });
        if let Some(edit) = action {
            edit.apply(&mut self.queue, &mut self.selected);
            self.progress = LiveProgress::default();
        }
        if self.selected != previous {
            self.player.seek(0, false);
            if let Some(item) = self.selected_item() {
                self.settings = item_settings(item, &self.settings);
            }
        }
    }

    fn render_row(&mut self, ui: &mut egui::Ui, idx: usize, encoding: bool) -> Option<QueueEdit> {
        let item = &self.queue[idx];
        let effective = item_settings(item, &self.settings);
        let mut action = None;
        let selected = self.selected == Some(item.id);
        let panel = ui.visuals().widgets.inactive.bg_fill;
        let frame = Frame::new()
            .fill(if selected {
                panel
            } else {
                ui.visuals().faint_bg_color
            })
            .stroke(Stroke::new(
                1.0,
                ui.visuals().widgets.noninteractive.bg_stroke.color,
            ))
            .corner_radius(12)
            .inner_margin(8);
        let row = frame.show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.horizontal(|ui| {
                let w = (ui.available_width() * 0.36).min(112.0);
                let thumbnail = item.previews[0].show(ui, Vec2::new(w, w * 9.0 / 16.0));
                if selected {
                    let center = thumbnail.right_top() + Vec2::new(-8.0, 8.0);
                    ui.painter().circle_filled(center, 8.0, ACCENT);
                    icons::check(ui.painter(), center, ON_ACCENT);
                }
                ui.vertical(|ui| {
                    ui.set_width(ui.available_width());
                    if ui
                        .add(
                            egui::Button::new(RichText::new(&item.file_name).strong())
                                .frame(false)
                                .truncate(),
                        )
                        .on_hover_text(item.path.display().to_string())
                        .clicked()
                    {
                        self.selected = Some(item.id);
                    }
                    ui.add(
                        egui::Label::new(
                            RichText::new(&item.modified)
                                .small()
                                .color(ui.visuals().weak_text_color()),
                        )
                        .truncate(),
                    )
                    .on_hover_text("Date modified • local time");
                    let (label, color) = match &item.status {
                        FileStatus::WaitingForEncoder => ("Preparing", muted(ui)),
                        FileStatus::Probing => ("Probing", muted(ui)),
                        FileStatus::Queued => ("Queued", ACCENT),
                        FileStatus::Encoding => ("Encoding", WARNING),
                        FileStatus::Done { .. } => ("Done", SUCCESS),
                        FileStatus::Failed(_) => ("Failed", DANGER),
                        FileStatus::Cancelled => ("Cancelled", WARNING),
                    };
                    ui.horizontal_wrapped(|ui| {
                        ui.label(
                            RichText::new(&item.length)
                                .small()
                                .color(ui.visuals().strong_text_color()),
                        );
                        ui.label(
                            RichText::new(label)
                                .small()
                                .strong()
                                .color(status_ink(ui, color)),
                        );
                    });
                });
            });
            if let FileStatus::Failed(err) = &item.status {
                ui.add(
                    egui::Label::new(
                        RichText::new(err.lines().next().unwrap_or(err))
                            .small()
                            .color(DANGER),
                    )
                    .truncate(),
                )
                .on_hover_text(err);
            }
            if let (Some(meta), Ok(trim)) = (&item.metadata, item.trim())
                && !effective.encoder.is_rewrap()
                && effective.bitrate(meta, trim).is_ok_and(|p| p.is_very_low)
            {
                ui.colored_label(ui.visuals().warn_fg_color, "Low video bitrate");
            }
            if matches!(item.status, FileStatus::Encoding | FileStatus::Done { .. }) {
                ui.add(
                    egui::ProgressBar::new(item.fraction)
                        .show_percentage()
                        .desired_height(12.0),
                );
            }
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = 6.0;
                if queue_icon_button(ui, !encoding && idx > 0, QueueIcon::Up, "Move up").clicked() {
                    action = Some(QueueEdit::Move(idx, idx - 1));
                }
                if queue_icon_button(
                    ui,
                    !encoding && idx + 1 < self.queue.len(),
                    QueueIcon::Down,
                    "Move down",
                )
                .clicked()
                {
                    action = Some(QueueEdit::Move(idx, idx + 1));
                }
                ui.add_space(4.0);
                if queue_icon_button(ui, !encoding, QueueIcon::Remove, "Remove from queue")
                    .clicked()
                {
                    action = Some(QueueEdit::Remove(idx));
                }
                if let FileStatus::Done { size_label } = &item.status {
                    ui.add(egui::Label::new(RichText::new(size_label).small()).truncate());
                }
            });
        });
        if action.is_none()
            && ui.is_enabled()
            && row.response.contains_pointer()
            && ui.input(|i| i.pointer.primary_clicked())
        {
            self.selected = Some(item.id);
            ui.ctx().request_repaint();
        }
        action
    }

    fn selected_item(&self) -> Option<&QueueItem> {
        self.queue
            .iter()
            .find(|item| Some(item.id) == self.selected)
    }

    fn render_details(&self, ui: &mut egui::Ui) {
        let Some(item) = self.selected_item() else {
            ui.weak("Select a video to see its details");
            return;
        };
        ui.add(egui::Label::new(&item.file_name).truncate())
            .on_hover_text(&item.file_name);
        ui.add(
            egui::Label::new(
                RichText::new(item.path.display().to_string())
                    .small()
                    .color(muted(ui)),
            )
            .truncate(),
        )
        .on_hover_text(item.path.display().to_string());
        if let FileStatus::Failed(message) = &item.status {
            ui.colored_label(DANGER, message);
        }
        if let Some(meta) = &item.metadata {
            ui.small(format!("Modified  {}", item.modified));
            ui.label(format!(
                "{} • {}",
                timestamp(Trim::full(meta.duration_secs).end_ms),
                format_bytes_mb(meta.file_size_bytes)
            ));
            ui.label(format!(
                "{} • {}",
                meta.resolution_label(),
                meta.video_codec
            ));
            let fps = meta
                .frame_rate
                .map(|fps| format!("{fps:.2} fps • "))
                .unwrap_or_default();
            let rate = meta.file_size_bytes as f64 * 8.0 / (1000.0 * meta.duration_secs);
            ui.small(format!("{fps}{rate:.0} kbps total"));
            ui.label(meta.audio_label());
            if let Some(container) = &meta.container {
                ui.label(format!(
                    "Container  {}",
                    container_label(container, &item.path)
                ));
            }
            if let Ok(t) = item.trim() {
                ui.small(format!("Keeping {:.3} s", t.seconds()));
            }
            if let FileStatus::Done { size_label } = &item.status {
                ui.colored_label(status_ink(ui, SUCCESS), format!("Saved  {size_label}"));
            }
        }
    }

    fn render_settings(&mut self, ui: &mut egui::Ui) {
        ui.strong("Compression settings")
            .on_hover_text("Compression controls apply to the selected video. Output folder and overwrite apply to the whole queue.");
        ui.label(if self.selected.is_some() {
            "Applies to selected video"
        } else {
            "Defaults for new videos"
        });
        let width = ui.available_width();
        ui.add_enabled_ui(!self.is_encoding(), |ui| {
            let previous_preset = self.settings.preset;
            egui::ComboBox::from_id_salt("preset").width(width).selected_text(self.settings.preset.label()).show_ui(ui, |ui| {
                for preset in Preset::ALL { ui.selectable_value(&mut self.settings.preset, preset, preset.label()); }
            });
            if previous_preset != self.settings.preset { self.settings.apply_preset(self.settings.preset); }
            let before = self.settings.clone();
            let prev = self.settings.encoder;
            egui::ComboBox::from_id_salt("encoder").width(width).selected_text(self.settings.encoder.label()).show_ui(ui, |ui| {
                for enc in Encoder::ALL {
                    if enc != Encoder::Av1Nvenc || self.tools.nvenc.contains(&enc) {
                        ui.selectable_value(&mut self.settings.encoder, enc, enc.label());
                    }
                }
            }).response.on_hover_text("Video encoder");
            if self.settings.encoder.supports_two_pass() && !prev.supports_two_pass() { self.settings.two_pass = true; }
            let rewrap = self.settings.encoder.is_rewrap();
            if self.settings.encoder.supports_two_pass() {
                ui.checkbox(&mut self.settings.two_pass, "2-pass encoding").on_hover_text("Recommended for better file-size accuracy and quality.");
            } else if self.settings.encoder.is_nvenc() {
                ui.small("1-pass VBR").on_hover_text("NVENC uses -rc vbr -b:v -maxrate -bufsize.");
            } else {
                ui.small("Lossless copy cuts cleanly only on keyframes.");
            }
            ui.add_enabled_ui(!rewrap, |ui| {
                Frame::new().fill(ui.visuals().extreme_bg_color).corner_radius(10).inner_margin(3).show(ui, |ui| {
                    ui.horizontal(|ui| {
                        ui.spacing_mut().item_spacing.x = 3.0;
                        let w = (ui.available_width() - 3.0) / 2.0;
                        for (method, label) in [(Method::Size, "Size (MB)"), (Method::Percentage, "Percentage")] {
                            let selected = self.settings.method == method;
                            let button = egui::Button::new(RichText::new(label).color(if selected { ON_ACCENT } else { ui.visuals().text_color() }))
                                .fill(if selected { ACCENT } else { Color32::TRANSPARENT }).corner_radius(8);
                            if ui.add_sized([w, 28.0], button).clicked() { self.settings.method = method; }
                        }
                    });
                });
                if !rewrap {
                    let low = self.selected_item().is_some_and(|item| matches!((&item.metadata, item.trim()), (Some(m), Ok(t)) if self.settings.bitrate(m, t).is_ok_and(|p| p.is_very_low)));
                    match self.settings.method {
                        Method::Size => { ui.horizontal(|ui| {
                            ui.add(egui::TextEdit::singleline(&mut self.settings.size_mb).desired_width(75.0).hint_text("25"));
                            ui.label("MB per video");
                        }); }
                        Method::Percentage => {
                            ui.spacing_mut().slider_width = (width - 65.0).max(60.0);
                            ui.add(egui::Slider::new(&mut self.settings.percent, 1..=99).suffix("%"));
                            ui.label(format!("{}% of original", self.settings.percent)).on_hover_text("Applied to the kept duration's share of the original file size.");
                            if let Some(item) = self.selected_item() && let (Some(m), Ok(t)) = (&item.metadata, item.trim()) && let Ok(size) = self.settings.target_mb(m,t) {
                                ui.small(format!("Selected target  {}", format_mb(size)));
                            }
                        }
                    }
                    if low { ui.colored_label(ui.visuals().warn_fg_color, "Low video bitrate • below 100 kbps").on_hover_text("Increase the target size or shorten the trim."); }
                }
                ui.horizontal(|ui| {
                    ui.label("Audio");
                    ui.with_layout(egui::Layout::right_to_left(Align::Center), |ui| {
                        egui::ComboBox::from_id_salt("audio").width(width - 88.0).selected_text(self.settings.audio_mode.label()).show_ui(ui, |ui| {
                            for mode in AudioMode::ALL { ui.selectable_value(&mut self.settings.audio_mode, mode, mode.label()); }
                        });
                    });
                });
                ui.horizontal(|ui| {
                    ui.label("Resolution");
                    ui.with_layout(egui::Layout::right_to_left(Align::Center), |ui| {
                        egui::ComboBox::from_id_salt("resolution").width(width - 88.0).selected_text(self.settings.resolution.label()).show_ui(ui, |ui| {
                            for res in Resolution::ALL { ui.selectable_value(&mut self.settings.resolution, res, res.label()); }
                        }).response.on_hover_text("Downscales only. Smaller videos keep their original resolution.");
                    });
                });
                ui.horizontal(|ui| {
                    ui.label("Frame rate");
                    egui::ComboBox::from_id_salt("frame_rate").width((width - 100.0).max(70.0)).selected_text(self.settings.frame_rate.label()).show_ui(ui, |ui| {
                        for rate in FrameRate::ALL { ui.selectable_value(&mut self.settings.frame_rate, rate, rate.label()); }
                    });
                });
            });
            if let Some(item) = self.selected_item() && let (Some(meta), Ok(trim)) = (&item.metadata, item.trim())
                && let Some(warning) = self.settings.low_quality_warning(meta, trim) {
                ui.colored_label(status_ink(ui, WARNING), warning).on_hover_text("Heuristic based on bits per pixel per frame. Motion and codec affect quality; unknown source frame rate assumes 30 fps.");
            }
            if self.settings != before { self.settings.preset = Preset::Custom; }
            if let Some(item) = self.queue.iter_mut().find(|i| Some(i.id) == self.selected) { item.settings = Some(self.settings.clone()); }
            if ui.button("Apply to all").on_hover_text("Copy the selected video's compression settings to every queued video. Trims remain individual.").clicked() {
                for item in &mut self.queue { item.settings = Some(self.settings.clone()); }
            }
            ui.separator();
            ui.small("Output • whole queue");
            ui.checkbox(&mut self.settings.overwrite_original, "Overwrite original").on_hover_text("Replace each original after verification. You will be asked to confirm.");
            ui.add_enabled_ui(!self.settings.overwrite_original, |ui| {
                ui.horizontal(|ui| {
                    ui.label("Output folder");
                    if ui.button("Browse...").clicked() && let Some(folder) = rfd::FileDialog::new().pick_folder() { self.settings.output_dir = Some(folder); }
                    if self.settings.output_dir.is_some() && ui.small_button("Reset").clicked() { self.settings.output_dir = None; }
                });
                let label = if self.settings.overwrite_original { "Original names and folders".into() } else {
                    self.settings.output_dir.as_ref().map(|d| d.display().to_string()).unwrap_or_else(|| "Same as input • _compressed".into())
                };
                ui.add(egui::Label::new(RichText::new(&label).small()).truncate()).on_hover_text(label);
            });
        });
    }

    fn render_estimate(&self, ui: &mut egui::Ui) {
        ui.strong("Estimated output");
        let Some(item) = self.selected_item() else {
            ui.weak("Select a video to estimate savings");
            return;
        };
        let (Some(m), Ok(t)) = (&item.metadata, item.trim()) else {
            ui.weak("Check video details and trim timestamps");
            return;
        };
        let source = m.file_size_bytes as f64 / 1_048_576.0;
        let (target, rate) = if self.settings.encoder.is_rewrap() {
            if source == 0.0 {
                ui.weak("Source size unknown");
                return;
            }
            let target = source * t.source_fraction(m.duration_secs);
            (
                target,
                format!(
                    "{:.0} kbps total • stream copy",
                    target * KILOBITS_PER_MIB / t.seconds()
                ),
            )
        } else {
            let plan = match self.settings.bitrate(m, t) {
                Ok(plan) => plan,
                Err(error) => {
                    ui.colored_label(
                        status_ink(ui, WARNING),
                        "Check target size and audio settings",
                    )
                    .on_hover_text(error.to_string());
                    return;
                }
            };
            (
                plan.estimated_mb(),
                format!(
                    "{} kbps video • {:.0} kbps audio",
                    plan.video_kbps_rounded, plan.audio_kbps
                ),
            )
        };
        ui.label(format!("Estimated size  {}", format_mb(target))).on_hover_text(
            if self.settings.encoder.is_rewrap() {
                "Based on the kept duration's share of the source size. Stream-copy cuts and container overhead can vary."
            } else {
                "Based on the video bitrate sent to FFmpeg, audio bitrate and kept duration, including a conservative 5% video-budget allowance for container overhead. Actual sizes may vary."
            },
        );
        ui.small(rate);
        if !self.settings.encoder.is_rewrap()
            && self.settings.audio_mode == AudioMode::Copy
            && m.has_audio
            && m.audio_bitrate_kbps.is_none()
        {
            ui.small("Audio Copy bitrate unknown; estimating 128 kbps.");
        }
        if source > 0.0 {
            let diff = source - target;
            let label = if diff >= 0.0 { "Savings" } else { "Increase" };
            ui.colored_label(
                if diff >= 0.0 {
                    status_ink(ui, SUCCESS)
                } else {
                    status_ink(ui, WARNING)
                },
                format!(
                    "{label}  {} ({:.1}%)",
                    format_mb(diff.abs()),
                    diff.abs() * 100.0 / source
                ),
            )
            .on_hover_text(
                "Compared with the complete original file, including any trimmed parts.",
            );
        }
    }

    fn render_inspector(&mut self, ui: &mut egui::Ui, ctx: &egui::Context) {
        let encoding = self.is_encoding();
        let area = ui.available_rect_before_wrap();
        let pinned_height = 210.0;
        let scroll_height = (area.height() - pinned_height - 12.0).max(1.0);
        egui::ScrollArea::vertical()
            .id_salt("inspector")
            .max_height(scroll_height).min_scrolled_height(1.0)
            .auto_shrink([false, false])
            .show(ui, |ui| {
                ui.spacing_mut().item_spacing.y = 8.0;
                egui::CollapsingHeader::new(RichText::new("File details").strong())
                    .default_open(false).show(ui, |ui| self.render_details(ui));
                ui.add_space(4.0);
                self.render_settings(ui);
                ui.add_space(4.0);
                if ui.add_enabled(!encoding && self.tools.all_present() && self.selected_item().is_some_and(|i| i.trim().is_ok()), egui::Button::new("Test 5 seconds")).on_hover_text("Encode up to five seconds from the playhead with this video's settings. The original and queue are unchanged.").clicked() { self.start_sample(ctx); }
                if let Some(status) = &self.sample_status { ui.label(status); }
                if let Some(path) = &self.sample_output && ui.button("Play sample").clicked() {
                    self.folder_error = open_path(path).err().map(|e| e.to_string());
                }
            });
        let pinned = egui::Rect::from_min_max(
            egui::pos2(area.left(), area.bottom() - pinned_height),
            area.max,
        );
        let mut bottom = ui.new_child(
            egui::UiBuilder::new()
                .id_salt("inspector_bottom")
                .max_rect(pinned),
        );
        bottom.shrink_clip_rect(pinned);
        let ui = &mut bottom;
        let estimate = queue_estimate(&self.queue, &self.settings);
        let tint = ui
            .visuals()
            .faint_bg_color
            .lerp_to_gamma(ACCENT, if ui.visuals().dark_mode { 0.055 } else { 0.2 });
        card_frame(ui).fill(tint).show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.spacing_mut().item_spacing.y = 4.0;
            egui::ScrollArea::vertical()
                .id_salt("estimate_summary")
                .max_height(110.0)
                .min_scrolled_height(110.0)
                .auto_shrink([false, false])
                .show(ui, |ui| self.render_estimate(ui));
        });
        let ready_count = self
            .queue
            .iter()
            .filter(|item| item.metadata.is_some())
            .count();
        let pending = self.queue.iter().any(|item| {
            matches!(
                item.status,
                FileStatus::WaitingForEncoder | FileStatus::Probing
            )
        });
        let can_start = !encoding
            && !self.updates.installing
            && self.tools.all_present()
            && !pending
            && ready_count > 0
            && estimate.is_ok();
        if let Err(err) = &estimate {
            let message = err.to_string();
            ui.add(egui::Label::new(RichText::new(&message).small().color(DANGER)).truncate())
                .on_hover_text(message);
        } else {
            let noun = if ready_count == 1 { "video" } else { "videos" };
            let mut summary = format!("{ready_count} {noun}");
            if pending {
                summary.push_str(" • Probing…");
            } else if ready_count > 0
                && let Ok(Some(total)) = estimate
            {
                summary.push_str(&format!(" • est. {}", format_mb(total)));
            }
            ui.add(egui::Label::new(summary).truncate());
        }
        ui.horizontal(|ui| {
            let width = ui.available_width() - ui.spacing().item_spacing.x;
            let start = egui::Button::new(RichText::new("Compress").strong().color(ON_ACCENT))
                .fill(ACCENT)
                .corner_radius(10)
                .min_size(Vec2::new(width * 0.6, 36.0));
            if ui.add_enabled(can_start, start).clicked() {
                if self.settings.overwrite_original {
                    self.player.pause();
                    self.confirm_overwrite = true;
                } else {
                    self.start_encoding(ctx);
                }
            }
            if ui
                .add_enabled(
                    encoding,
                    egui::Button::new("Cancel")
                        .corner_radius(10)
                        .min_size(Vec2::new(width * 0.4, 36.0)),
                )
                .clicked()
            {
                self.cancel_encoding();
            }
        });
    }

    fn render_confirmation(&mut self, ctx: &egui::Context) {
        let response = egui::Modal::new(egui::Id::unique("confirm_overwrite")).show(ctx, |ui| {
            ui.set_width(390.0);
            let count = self.queue.iter().filter(|i| i.metadata.is_some()).count();
            ui.heading("Overwrite original files?");
            let files = if count == 1 { "one original video".into() } else { format!("{count} original videos") };
            ui.label(format!("Pakat will replace {files} in place. This can’t be undone. Trimmed parts will be lost."));
            ui.label("Files are replaced one at a time. Cancelling later won’t restore completed files.");
            ui.add_space(8.0);
            ui.horizontal(|ui| {
                if ui.button("Cancel").clicked() { ui.close(); }
                ui.add(egui::Button::new(RichText::new("Overwrite and compress").strong().color(Color32::WHITE)).fill(Color32::from_rgb(181, 48, 48))).clicked()
            }).inner
        });
        if response.should_close() {
            self.confirm_overwrite = false;
        } else if response.inner {
            self.confirm_overwrite = false;
            self.start_encoding(ctx);
        }
    }

    fn render_progress(&mut self, ui: &mut egui::Ui) {
        let p = &self.progress;
        let overall = p.overall();
        let elapsed = p.elapsed_secs();
        ui.horizontal(|ui| {
            ui.strong("Queue");
            ui.scope(|ui| {
                ui.visuals_mut().extreme_bg_color = ui.visuals().widgets.inactive.bg_fill;
                ui.add(
                    egui::ProgressBar::new(overall as f32)
                        .desired_width((ui.available_width() - 535.0).max(90.0))
                        .desired_height(6.0),
                );
            });
            ui.monospace(format!("{:5.1}%", overall * 100.0));
            ui.label(format!("Remaining  {}", format_eta(p.remaining(elapsed))));
            ui.label(format!("Elapsed  {}", format_duration(elapsed.floor())));
            ui.with_layout(egui::Layout::right_to_left(Align::Center), |ui| {
                egui::ComboBox::from_id_salt("when_done")
                    .width(110.0)
                    .selected_text(if self.quit_when_done {
                        "Quit Pakat"
                    } else {
                        "Nothing"
                    })
                    .show_ui(ui, |ui| {
                        ui.selectable_value(&mut self.quit_when_done, false, "Nothing");
                        ui.selectable_value(&mut self.quit_when_done, true, "Quit Pakat");
                    })
                    .response
                    .on_hover_text("Quit only when every file succeeds");
                ui.label("When done");
            });
        });
    }

    fn render_middle(
        &mut self,
        ui: &mut egui::Ui,
        ctx: &egui::Context,
        shortcut: Option<PreviewAction>,
    ) {
        let encoding = self.is_encoding();
        let preview_height =
            (ui.available_height() - if self.log_open { 370.0 } else { 210.0 }).max(80.0);
        let mut step = None;
        let steps = [false, true].map(|forward| {
            !encoding
                && self.still_rx.is_none()
                && self.selected_item().is_some_and(|item| {
                    self.frame_index
                        .as_ref()
                        .filter(|index| index.id == item.id)
                        .and_then(|index| index.times.as_ref())
                        .is_some_and(|times| {
                            item.trim().is_ok_and(|trim| {
                                adjacent_frame(
                                    times,
                                    self.player.position.clamp(trim.start_ms, trim.end_ms),
                                    forward,
                                    trim,
                                )
                                .is_some()
                            })
                        })
                })
        });
        egui::ScrollArea::vertical()
            .id_salt("middle")
            .auto_shrink([false, false])
            .show(ui, |ui| {
                if let Some(item) = self
                    .queue
                    .iter_mut()
                    .find(|i| Some(i.id) == self.selected && i.metadata.is_some())
                {
                    step = render_trim(
                        ui,
                        item,
                        &mut self.progress,
                        &mut self.player,
                        self.tools.ffmpeg_path.as_ref(),
                        PreviewOptions {
                            encoding,
                            shortcut,
                            height: Some(preview_height),
                            steps,
                        },
                    );
                } else {
                    let size =
                        fitted_preview(Vec2::new(ui.available_width(), preview_height), [16, 9]);
                    let (area, _) = ui.allocate_exact_size(
                        Vec2::new(ui.available_width(), size.y),
                        egui::Sense::hover(),
                    );
                    ui.painter().text(
                        area.center(),
                        egui::Align2::CENTER_CENTER,
                        "Select a video to preview and trim",
                        egui::FontId::proportional(13.0),
                        muted(ui),
                    );
                    ui.add_space(12.0);
                    card_frame(ui).show(ui, |ui| {
                        ui.set_width(ui.available_width());
                        ui.add_enabled_ui(false, |ui| {
                            ui.horizontal(|ui| {
                                ui.spacing_mut().item_spacing.x = 6.0;
                                for (icon, label) in [
                                    (TransportIcon::Reset, "Reset trim"),
                                    (TransportIcon::Previous, "Previous frame (Left)"),
                                    (TransportIcon::Play, "Play (Space)"),
                                    (TransportIcon::Next, "Next frame (Right)"),
                                    (TransportIcon::Volume, "Mute preview"),
                                ] {
                                    transport_button(ui, icon, false, label);
                                }
                                ui.add(egui::Button::new("Start").corner_radius(99));
                                ui.add(egui::Button::new("End").corner_radius(99));
                            });
                            let mut range = Trim::full(5.0);
                            timeline(ui, &mut range, 5000, 0);
                            ui.small("Add a video to set its trim");
                        });
                    });
                }
                ui.add_space(8.0);
                let p = &self.progress;
                if self.sample_handle.is_some() {
                    ui.label("Encoding test sample");
                    ui.add(egui::ProgressBar::new(self.sample_fraction).show_percentage());
                } else if encoding {
                    ui.add(
                        egui::Label::new(format!(
                            "File {}/{} • {}",
                            p.batch_pos, p.batch_total, p.current_file
                        ))
                        .truncate(),
                    );
                    if p.total_passes > 0 {
                        let fps = p.fps.map_or_else(|| "--".into(), |f| format!("{f:.1}"));
                        let speed = p.speed.map_or_else(|| "--".into(), |f| format!("{f:.2}"));
                        ui.small(format!(
                            "Pass {}/{} • {fps} fps • {speed}x • Pass ETA {}",
                            p.pass_index,
                            p.total_passes,
                            format_eta(p.eta_secs)
                        ));
                    }
                } else if let Some(summary) = &p.status_summary {
                    ui.colored_label(status_ink(ui, p.summary_color.unwrap_or(WARNING)), summary);
                }
                if let Some(path) = &self.last_output
                    && ui.button("Open output folder").clicked()
                {
                    self.folder_error = open_path(path.parent().unwrap_or(path))
                        .err()
                        .map(|e| e.to_string());
                }
                if let Some(error) = &self.folder_error {
                    ui.colored_label(DANGER, error);
                }
                if let Some(index) = &self.frame_index {
                    if let Some(error) = &index.error {
                        ui.colored_label(status_ink(ui, WARNING), error);
                    } else if index.times.is_none() {
                        ui.small("Indexing frames for precise Left/Right stepping…");
                    } else {
                        ui.small("Left / Right: step one source frame");
                    }
                }
                if self.log_open {
                    ui.add_space(8.0);
                    card_frame(ui).show(ui, |ui| self.render_log_drawer(ui, ctx));
                }
            });
        if let Some(forward) = step {
            self.step_frame(forward, ctx);
        }
    }

    fn render_log_drawer(&mut self, ui: &mut egui::Ui, ctx: &egui::Context) {
        ui.strong("FFmpeg Command & Log");
        {
            ui.horizontal(|ui| {
                if ui
                    .add_enabled(
                        !self.commands_log.is_empty(),
                        egui::Button::new("Copy command"),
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
                        .size(13.0)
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
                                    .size(12.5)
                                    .color(ui.visuals().hyperlink_color),
                            );
                        }
                    });
            }

            ui.add_space(6.0);
            ui.label(RichText::new("Output log:").size(13.0).color(muted(ui)));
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
                                        .size(12.5)
                                        .color(muted(ui)),
                                );
                            } else {
                                for line in &self.stderr_log {
                                    ui.label(
                                        RichText::new(line)
                                            .monospace()
                                            .size(12.5)
                                            .color(ui.visuals().text_color()),
                                    );
                                }
                            }
                        });
                });
        }
    }

    fn render_options(&mut self, ctx: &egui::Context) {
        if !self.options_open && !self.updates.installing {
            return;
        }
        let mut open = true;
        egui::Window::new("Options")
            .order(egui::Order::Foreground)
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
                        let mut save = self.file_log.is_some();
                        if ui.checkbox(&mut save, "Save FFmpeg log to file").changed() {
                            if save {
                                if let Some(path) = rfd::FileDialog::new()
                                    .add_filter("Log", &["log"])
                                    .set_file_name("pakat.log")
                                    .save_file()
                                {
                                    match FileLog::open(path.with_extension("log")) {
                                        Ok(log) => {
                                            self.file_log = Some(log);
                                            self.log_error = None;
                                        }
                                        Err(error) => {
                                            self.log_error =
                                                Some(format!("Cannot create log: {error}"))
                                        }
                                    }
                                }
                            } else {
                                self.file_log = None;
                            }
                        }
                        if let Some(log) = &self.file_log {
                            ui.small(log.path.display().to_string());
                        }
                        if let Some(error) = &self.log_error {
                            ui.colored_label(DANGER, error);
                        }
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
                                    .size(12.5)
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

    fn pick_source_files(&mut self, ctx: &egui::Context) {
        if let Some(files) = rfd::FileDialog::new()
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
    }

    fn render_source_selection(&mut self, ctx: &egui::Context) {
        if !self.source_selection_open {
            return;
        }
        if !self.options_open
            && ctx.input_mut(|i| i.consume_key(egui::Modifiers::NONE, egui::Key::Escape))
        {
            self.source_selection_open = false;
            return;
        }
        let screen = ctx.content_rect();
        let hovering = ctx.input(|i| !i.raw.hovered_files.is_empty());
        egui::Area::new(egui::Id::unique("source_selection"))
            .order(egui::Order::Middle)
            .fixed_pos(screen.min)
            .movable(false)
            .show(ctx, |ui| {
                ui.set_min_size(screen.size());
                ui.set_max_size(screen.size());
                // This callback precedes all startup chrome in paint order.
                self.startup_backdrop.paint(ui.painter(), screen);
                ui.painter()
                    .rect_filled(screen, 0.0, Color32::from_black_alpha(45));
                let sidebar = egui::Rect::from_min_max(
                    screen.min,
                    egui::pos2(screen.left() + 300.0, screen.bottom()),
                );
                ui.painter().rect_filled(sidebar, 0.0, CARD);
                ui.painter().line_segment(
                    [sidebar.right_top(), sidebar.right_bottom()],
                    Stroke::new(1.0, BORDER),
                );
                let content = sidebar.shrink2(Vec2::new(24.0, 28.0));
                ui.scope_builder(egui::UiBuilder::new().max_rect(content), |ui| {
                    ui.spacing_mut().item_spacing.y = 10.0;
                    ui.label(RichText::new("Source selection").size(24.0).color(TEXT));
                    ui.add_space(22.0);
                    ui.label(RichText::new("Choose a video to compress").color(MUTED));
                    ui.add_space(4.0);
                    let response = ui
                        .add_sized(
                            [ui.available_width(), 80.0],
                            egui::Button::new("").fill(INPUT).corner_radius(12),
                        )
                        .on_hover_text("Open one or more video files")
                        .on_disabled_hover_text("Open one or more video files");
                    response.widget_info(|| {
                        egui::WidgetInfo::labeled(egui::Role::Button, true, "Open video files")
                    });
                    let p = ui.painter();
                    let origin = response.rect.left_center() + Vec2::new(20.0, -15.0);
                    paint_source_file(
                        p,
                        origin,
                        if response.enabled() {
                            ACCENT
                        } else {
                            icons::interaction_ink(ui, &response)
                        },
                    );
                    p.text(
                        response.rect.left_center() + Vec2::new(58.0, -10.0),
                        egui::Align2::LEFT_CENTER,
                        "Open file...",
                        egui::FontId::proportional(15.0),
                        TEXT,
                    );
                    p.text(
                        response.rect.left_center() + Vec2::new(58.0, 12.0),
                        egui::Align2::LEFT_CENTER,
                        "Select one or more videos",
                        egui::FontId::proportional(11.5),
                        MUTED,
                    );
                    if response.clicked() {
                        self.pick_source_files(ctx);
                    }
                });
                // Pin the notice, Cancel and utility links to the sidebar bottom.
                let version = self.updates.available_version().map(str::to_owned);
                let footer_height = if version.is_some() { 224.0 } else { 100.0 };
                let footer = egui::Rect::from_min_max(
                    egui::pos2(content.left(), screen.bottom() - footer_height),
                    egui::pos2(content.right(), screen.bottom() - 20.0),
                );
                ui.scope_builder(egui::UiBuilder::new().max_rect(footer), |ui| {
                    ui.spacing_mut().item_spacing.y = 12.0;
                    if let Some(version) = version {
                        Frame::new()
                            .fill(INPUT)
                            .corner_radius(12)
                            .inner_margin(Margin::same(14))
                            .show(ui, |ui| {
                                ui.set_width(ui.available_width());
                                ui.label(
                                    RichText::new("A new version is available")
                                        .color(TEXT)
                                        .strong(),
                                );
                                ui.label(RichText::new(format!("Pakat {version}")).color(MUTED));
                                if ui.button("View update").clicked() {
                                    self.options_open = true;
                                    self.tab = OptionsTab::Updates;
                                }
                            });
                    }
                    ui.allocate_ui_with_layout(
                        Vec2::new(ui.available_width(), 32.0),
                        egui::Layout::right_to_left(Align::Center),
                        |ui| {
                            if ui
                                .add_sized([84.0, 32.0], egui::Button::new("Cancel"))
                                .clicked()
                            {
                                self.source_selection_open = false;
                            }
                        },
                    );
                    ui.separator();
                    ui.horizontal(|ui| {
                        if ui.link("Preferences").clicked() {
                            self.options_open = true;
                            self.tab = OptionsTab::General;
                        }
                        ui.label(RichText::new("|").color(MUTED));
                        if ui.link("About").clicked() {
                            self.options_open = true;
                            self.tab = OptionsTab::About;
                        }
                    });
                });
                let right = egui::Rect::from_min_max(sidebar.right_top(), screen.max);
                let drop = egui::Rect::from_center_size(
                    right.center(),
                    Vec2::new(
                        (right.width() - 96.0).max(200.0),
                        (right.height() * 0.5).clamp(260.0, 420.0),
                    ),
                );
                let ink = if hovering { ACCENT } else { MUTED };
                ui.painter().rect_filled(
                    drop,
                    16.0,
                    Color32::from_rgba_unmultiplied(20, 22, 26, if hovering { 180 } else { 120 }),
                );
                ui.painter().rect_stroke(
                    drop,
                    16.0,
                    Stroke::new(
                        if hovering { 2.0 } else { 1.0 },
                        if hovering {
                            ACCENT
                        } else {
                            Color32::from_rgb(76, 83, 94)
                        },
                    ),
                    egui::StrokeKind::Inside,
                );
                paint_source_file(ui.painter(), drop.center() + Vec2::new(-11.0, -70.0), ink);
                ui.painter().text(
                    drop.center() + Vec2::new(0.0, -6.0),
                    egui::Align2::CENTER_CENTER,
                    if hovering {
                        "Release to add your videos"
                    } else {
                        "Drop video files here"
                    },
                    egui::FontId::proportional(22.0),
                    TEXT,
                );
                ui.painter().text(
                    drop.center() + Vec2::new(0.0, 28.0),
                    egui::Align2::CENTER_CENTER,
                    "One file or several at once",
                    egui::FontId::proportional(13.0),
                    MUTED,
                );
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

        if hovering && !self.is_encoding() && !self.source_selection_open {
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
    fn on_exit(&mut self, gl: Option<&eframe::glow::Context>) {
        if let Some(gl) = gl {
            self.startup_backdrop.destroy(gl);
        }
    }

    fn clear_color(&self, visuals: &egui::Visuals) -> [f32; 4] {
        // Match the workspace even while a resize exposes fresh framebuffer pixels.
        visuals.panel_fill.to_opaque().to_normalized_gamma_f32()
    }

    fn logic(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        // Process restart requests and close guards even while the window is minimized.
        self.updates.poll(ctx);
        self.poll_sample();
        self.poll_encode_events();
        if self.closing {
            self.frame_index = None;
            self.poll_frame_index(ctx);
            // Drain any outstanding thumbnail read before requesting a native close.
            self.poll_previews(ctx);
            if self.preview_rx.is_none() && self.still_rx.is_none() {
                ctx.send_viewport_cmd(egui::ViewportCommand::Close);
            } else {
                ctx.request_repaint_after(Duration::from_millis(50));
            }
        }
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
        self.poll_frame_index(&ctx);
        if self.closing {
            return;
        }

        // Consume Space before egui can also activate a focused button.
        let mut shortcut = if end > 0
            && !self.is_encoding()
            && !self.updates.installing
            && !self.options_open
            && !self.confirm_overwrite
            && !self.source_selection_open
        {
            preview_shortcut(&ctx)
        } else {
            None
        };
        if let Some(action @ (PreviewAction::PreviousFrame | PreviewAction::NextFrame)) = shortcut {
            self.step_frame(action == PreviewAction::NextFrame, &ctx);
            shortcut = None;
        }

        if self.is_encoding() {
            ctx.request_repaint_after(Duration::from_millis(250));
        }

        egui::CentralPanel::default()
            .frame(Frame::NONE.inner_margin(Margin::symmetric(12, 8)))
            .show(ui, |ui| {
                if self.updates.installing || self.confirm_overwrite || self.source_selection_open {
                    ui.disable();
                }
                self.render_header(ui, &ctx);
                ui.add_space(6.0);
                self.render_workspace(ui, &ctx, shortcut);
            });
        if self.confirm_overwrite {
            self.render_confirmation(&ctx);
        } else {
            self.handle_drag_and_drop(&ctx);
            self.render_source_selection(&ctx);
            self.render_options(&ctx);
        }
        if self.first_frame {
            self.first_frame = false;
            crate::updates::acknowledge_restart();
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum PreviewAction {
    Toggle,
    Start,
    End,
    PreviousFrame,
    NextFrame,
}

fn preview_shortcut(ctx: &egui::Context) -> Option<PreviewAction> {
    use egui::Key;
    if ctx.text_edit_focused() || ctx.any_popup_open() {
        return None;
    }
    ctx.input_mut(|input| {
        let mut action = None;
        input.events.retain(|event| {
            let egui::Event::Key {
                key,
                pressed: true,
                repeat,
                modifiers,
                ..
            } = event
            else {
                return true;
            };
            if !modifiers.is_none() {
                return true;
            }
            let command = match key {
                Key::Space => PreviewAction::Toggle,
                Key::I | Key::OpenBracket => PreviewAction::Start,
                Key::O | Key::CloseBracket => PreviewAction::End,
                Key::ArrowLeft => PreviewAction::PreviousFrame,
                Key::ArrowRight => PreviewAction::NextFrame,
                _ => return true,
            };
            if !repeat {
                action = Some(command);
            }
            false
        });
        action
    })
}

fn set_boundary(trim: &mut Trim, end: bool, ms: u64, duration: u64) {
    if end {
        trim.end_ms = ms.clamp(trim.start_ms + 1, duration);
    } else {
        trim.start_ms = ms.min(trim.end_ms - 1);
    }
}

fn timeline(ui: &mut egui::Ui, trim: &mut Trim, duration: u64, position: u64) -> Option<bool> {
    let (ruler, _) =
        ui.allocate_exact_size(Vec2::new(ui.available_width(), 20.0), egui::Sense::hover());
    let segments = ((ruler.width() - 24.0) / 72.0).floor().max(1.0) as usize;
    for i in 0..=segments {
        let x = ruler.left() + 12.0 + (ruler.width() - 24.0) * i as f32 / segments as f32;
        let ms = (duration as f64 * i as f64 / segments as f64).round() as u64;
        let label = if duration < 10_000 {
            format!("{:.1}s", ms as f64 / 1000.0)
        } else {
            format!("{}:{:02}", ms / 60_000, (ms / 1000) % 60)
        };
        let align = if i == 0 {
            egui::Align2::LEFT_TOP
        } else if i == segments {
            egui::Align2::RIGHT_TOP
        } else {
            egui::Align2::CENTER_TOP
        };
        ui.painter().text(
            egui::pos2(x, ruler.top()),
            align,
            label,
            egui::FontId::proportional(10.0),
            muted(ui),
        );
        ui.painter().vline(
            x,
            ruler.bottom() - 3.0..=ruler.bottom(),
            Stroke::new(1.0, ui.visuals().widgets.noninteractive.bg_stroke.color),
        );
    }
    let (rect, _) =
        ui.allocate_exact_size(Vec2::new(ui.available_width(), 30.0), egui::Sense::hover());
    let track = rect.shrink2(Vec2::new(12.0, 6.0));
    let x = |ms: u64| track.left() + track.width() * (ms as f64 / duration as f64) as f32;
    let mut changed = None;
    let mut handle_active = [false; 2];
    let enabled = ui.is_enabled();
    let accent = if enabled {
        ACCENT
    } else {
        ui.visuals().widgets.noninteractive.fg_stroke.color
    };
    // Hit areas extend outwards, so both handles remain accessible on very short trims.
    for (index, end) in [false, true].into_iter().enumerate() {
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
            .on_hover_cursor(egui::CursorIcon::ResizeHorizontal)
            .on_hover_text(if end {
                "Drag trim end"
            } else {
                "Drag trim start"
            });
        if resp.dragged()
            && let Some(pos) = resp.interact_pointer_pos()
        {
            let ratio = ((pos.x - offset - track.left()) / track.width()).clamp(0.0, 1.0);
            let ms = (ratio as f64 * duration as f64).round() as u64;
            set_boundary(trim, end, ms, duration);
            changed = Some(end);
        }
        handle_active[index] = enabled && (resp.hovered() || resp.dragged());
    }
    ui.painter()
        .rect_filled(track, 3.0, ui.visuals().widgets.inactive.bg_fill);
    let mut selected = track;
    selected.min.x = x(trim.start_ms);
    selected.max.x = x(trim.end_ms);
    ui.painter()
        .rect_filled(selected, 6.0, accent.gamma_multiply(0.14));
    ui.painter().rect_stroke(
        selected,
        6.0,
        Stroke::new(1.0, accent.gamma_multiply(0.6)),
        egui::StrokeKind::Inside,
    );
    let ticks = (track.width() / 10.0).floor() as usize;
    for tick in 1..ticks {
        let x = track.left() + track.width() * tick as f32 / ticks as f32;
        let length = if tick % 5 == 0 { 8.0 } else { 4.0 };
        ui.painter().vline(
            x,
            track.bottom() - length..=track.bottom(),
            Stroke::new(1.0, if enabled { muted(ui) } else { accent }),
        );
    }
    // Paint handles last so the track and ticks cannot cover their grips.
    for (end, active) in [false, true].into_iter().zip(handle_active) {
        let boundary = x(if end { trim.end_ms } else { trim.start_ms });
        let offset = if end { 6.0 } else { -6.0 };
        let center = egui::pos2(boundary + offset, rect.center().y);
        let handle = egui::Rect::from_center_size(center, Vec2::new(12.0, 26.0));
        let color = if active {
            ui.visuals().strong_text_color()
        } else {
            accent
        };
        ui.painter().rect_filled(handle, 99.0, color);
        ui.painter().vline(
            center.x,
            handle.y_range().shrink(7.0),
            Stroke::new(2.0, ui.visuals().panel_fill),
        );
    }
    let head = x(position.clamp(trim.start_ms, trim.end_ms));
    let ink = if enabled {
        ui.visuals().strong_text_color()
    } else {
        accent
    };
    ui.painter()
        .vline(head, rect.y_range().shrink(3.0), Stroke::new(2.0, ink));
    ui.painter()
        .circle_filled(egui::pos2(head, rect.top() + 4.0), 4.0, ink);
    changed
}

fn preview_frame(ui: &mut egui::Ui, item: &QueueItem, player: &Player, enabled: bool) -> bool {
    let source = item
        .metadata
        .as_ref()
        .map_or([16, 9], |m| [m.width.unwrap_or(16), m.height.unwrap_or(9)]);
    let width = ui.available_width();
    let size = Vec2::new(
        width,
        width * source[1].max(1) as f32 / source[0].max(1) as f32,
    );
    let texture = player
        .texture
        .as_ref()
        .or(item.previews[player.at_end as usize].texture.as_ref());
    let rect = if let Some(texture) = texture {
        ui.add(
            egui::Image::new((texture.id(), size))
                .uv(preview_uv(texture.resolution_vec2(), source))
                .corner_radius(16),
        )
        .rect
    } else {
        let (rect, _) = ui.allocate_exact_size(size, egui::Sense::hover());
        ui.painter()
            .rect_filled(rect, 16.0, ui.visuals().extreme_bg_color);
        ui.painter().text(
            rect.center(),
            egui::Align2::CENTER_CENTER,
            "No preview",
            egui::FontId::proportional(12.0),
            muted(ui),
        );
        rect
    };
    if !enabled || !ui.is_enabled() {
        return false;
    }
    let playing = player.playing();
    let label = if playing { "Pause" } else { "Play" };
    let response = ui
        .interact(rect, ui.scope_id().with("play"), egui::Sense::click())
        .on_hover_cursor(egui::CursorIcon::PointingHand)
        .on_hover_text(format!("{label} preview (Space)"))
        .on_disabled_hover_text("Preview unavailable");
    response.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, label));
    if !playing || response.hovered() || response.has_focus() {
        let painter = ui.painter();
        let center = rect.center();
        let opacity = if response.hovered() { 215 } else { 155 };
        painter.circle_filled(center, 21.0, Color32::from_black_alpha(opacity));
        painter.circle_stroke(
            center,
            21.0,
            Stroke::new(1.0, Color32::from_white_alpha(150)),
        );
        icons::preview_transport(
            painter,
            center,
            playing,
            icons::interaction_ink(ui, &response),
        );
    }
    response.clicked()
}

#[derive(Default)]
struct PreviewOptions {
    encoding: bool,
    shortcut: Option<PreviewAction>,
    height: Option<f32>,
    steps: [bool; 2],
}

fn render_trim(
    ui: &mut egui::Ui,
    item: &mut QueueItem,
    progress: &mut LiveProgress,
    player: &mut Player,
    tool: Option<&PathBuf>,
    options: PreviewOptions,
) -> Option<bool> {
    let PreviewOptions {
        encoding,
        shortcut,
        height: preview_height,
        steps,
    } = options;
    let mut step = None;
    ui.push_id(item.id, |ui| {
        let mut changed = None;
        let meta = item.metadata.as_ref().unwrap();
        let duration = Trim::full(meta.duration_secs).end_ms;
        let has_audio = meta.has_audio;
        let source_size = [meta.width.unwrap_or(16), meta.height.unwrap_or(9)];
        let trim = item.trim().ok();
        let position = trim.map_or(0, |t| player.position.clamp(t.start_ms, t.end_ms));
        let available = Vec2::new(
            ui.available_width(),
            preview_height.unwrap_or((ui.available_height() - 200.0).max(80.0)),
        );
        let size = fitted_preview(available, source_size);
        let playing = player.playing();
        let can_play = !encoding && trim.is_some() && tool.is_some();
        let mut toggle = shortcut == Some(PreviewAction::Toggle);
        ui.vertical_centered(|ui| {
            ui.allocate_ui_with_layout(size, egui::Layout::top_down(Align::Min), |ui| {
                ui.set_width(size.x);
                player.set_preview_size(size, ui.ctx().pixels_per_point(), source_size);
                toggle |= preview_frame(ui, item, player, can_play);
            });
        });
        ui.add_space(12.0);
        card_frame(ui).show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.spacing_mut().item_spacing = Vec2::new(6.0, 6.0);
            ui.add_enabled_ui(!encoding, |ui| {
                ui.horizontal(|ui| {
                    if transport_button(ui, TransportIcon::Reset, true, "Reset trim").clicked() {
                        item.reset_trim();
                        changed = Some(false);
                    }
                    if transport_button(
                        ui,
                        TransportIcon::Previous,
                        steps[0],
                        "Previous source frame (Left)",
                    )
                    .clicked()
                    {
                        step = Some(false);
                    }
                    toggle |= transport_button(
                        ui,
                        if playing {
                            TransportIcon::Pause
                        } else {
                            TransportIcon::Play
                        },
                        can_play,
                        if playing {
                            "Pause (Space)"
                        } else {
                            "Play (Space)"
                        },
                    )
                    .clicked();
                    if transport_button(
                        ui,
                        TransportIcon::Next,
                        steps[1],
                        "Next source frame (Right)",
                    )
                    .clicked()
                    {
                        step = Some(true);
                    }
                    if transport_button(
                        ui,
                        if player.muted() {
                            TransportIcon::Muted
                        } else {
                            TransportIcon::Volume
                        },
                        has_audio,
                        if player.muted() {
                            "Unmute preview; export audio unchanged"
                        } else {
                            "Mute preview; export audio unchanged"
                        },
                    )
                    .clicked()
                    {
                        player.set_muted(!player.muted());
                    }
                    for (end, label) in [(false, "Start"), (true, "End")] {
                        if ui
                            .add_enabled(trim.is_some(), egui::Button::new(label).corner_radius(99))
                            .on_hover_text(if end {
                                "Set end at playhead (O or ])"
                            } else {
                                "Set start at playhead (I or [)"
                            })
                            .clicked()
                            && let Ok(mut range) = item.trim()
                        {
                            set_boundary(&mut range, end, position, duration);
                            item.start = timestamp(range.start_ms);
                            item.end = timestamp(range.end_ms);
                            changed = Some(end);
                        }
                    }
                });
                if let Ok(mut range) = item.trim() {
                    if let Some(action @ (PreviewAction::Start | PreviewAction::End)) = shortcut {
                        let end = action == PreviewAction::End;
                        set_boundary(&mut range, end, position, duration);
                        changed = Some(end);
                    }
                    if let Some(end) = timeline(ui, &mut range, duration, position) {
                        changed = Some(end);
                    }
                    if changed.is_some() {
                        item.start = timestamp(range.start_ms);
                        item.end = timestamp(range.end_ms);
                    }
                } else {
                    ui.allocate_space(Vec2::new(ui.available_width(), 56.0));
                }
                let width = ui.available_width();
                ui.horizontal(|ui| {
                    for (end, label, value) in [
                        (false, "Start", &mut item.start),
                        (true, "End", &mut item.end),
                    ] {
                        ui.small(label);
                        if ui
                            .add(
                                egui::TextEdit::singleline(value)
                                    .desired_width(((width - 92.0) / 2.0).clamp(106.0, 158.0))
                                    .font(egui::TextStyle::Monospace)
                                    .margin(Margin::symmetric(5, 4)),
                            )
                            .on_hover_text("HH:MM:SS.mmm")
                            .changed()
                        {
                            changed = Some(end);
                        }
                    }
                });
                if let Ok(range) = item.trim() {
                    ui.add(
                        egui::Label::new(
                            RichText::new(format!(
                                "{} / {}",
                                timestamp(position.saturating_sub(range.start_ms)),
                                timestamp(range.end_ms - range.start_ms)
                            ))
                            .monospace()
                            .small(),
                        )
                        .truncate(),
                    )
                    .on_hover_text(format!(
                        "Source time {} / Kept duration {}",
                        timestamp(position),
                        timestamp(range.end_ms - range.start_ms)
                    ));
                }
            });
            if let Err(err) = item.trim() {
                ui.colored_label(DANGER, err.to_string());
            }
            if let Some(err) = &player.error {
                ui.colored_label(DANGER, err);
            }
        });
        if toggle && can_play {
            if player.playing() {
                player.pause();
            } else if let (Some(tool), Ok(range)) = (tool, item.trim()) {
                player.play(
                    ui.ctx().clone(),
                    tool.clone(),
                    item.path.clone(),
                    range,
                    has_audio,
                );
            }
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
    step
}

fn card_frame(ui: &egui::Ui) -> Frame {
    Frame::new()
        .fill(ui.visuals().faint_bg_color)
        .stroke(Stroke::new(
            1.0,
            ui.visuals().widgets.noninteractive.bg_stroke.color,
        ))
        .corner_radius(CornerRadius::same(16))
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
    let mut fonts = egui::FontDefinitions::default();
    fonts.font_data.insert(
        "Inter".into(),
        Arc::new(egui::FontData::from_static(include_bytes!(
            "../assets/fonts/Inter.ttf"
        ))),
    );
    fonts
        .families
        .get_mut(&egui::FontFamily::Proportional)
        .unwrap()
        .insert(0, "Inter".into());
    ctx.set_fonts(fonts);
    ctx.all_styles_mut(|style| {
        style
            .text_styles
            .insert(egui::TextStyle::Body, egui::FontId::proportional(13.0));
        style
            .text_styles
            .insert(egui::TextStyle::Button, egui::FontId::proportional(13.0));
        style
            .text_styles
            .insert(egui::TextStyle::Small, egui::FontId::proportional(11.5));
        style.spacing.item_spacing = Vec2::new(8.0, 8.0);
        style.spacing.button_padding = Vec2::new(10.0, 5.0);
        style.spacing.interact_size = Vec2::new(28.0, 28.0);
        style.spacing.combo_width = 140.0;
    });
    let mut visuals = egui::Visuals::dark();
    visuals.window_fill = CARD;
    visuals.panel_fill = CANVAS;
    visuals.selection.bg_fill = ACCENT;
    visuals.selection.stroke = Stroke::new(1.0, ON_ACCENT);
    visuals.hyperlink_color = ACCENT;
    visuals.faint_bg_color = CARD;
    visuals.extreme_bg_color = CANVAS;
    visuals.text_edit_bg_color = Some(INPUT);
    visuals.weak_text_color = Some(MUTED);
    visuals.warn_fg_color = WARNING;
    visuals.error_fg_color = DANGER;
    visuals.window_corner_radius = CornerRadius::same(16);
    visuals.menu_corner_radius = CornerRadius::same(12);
    visuals.window_stroke = Stroke::new(1.0, BORDER);
    visuals.indent_has_left_vline = false;
    visuals.widgets.noninteractive.bg_fill = CARD;
    visuals.widgets.noninteractive.bg_stroke = Stroke::new(1.0, BORDER);
    visuals.widgets.noninteractive.fg_stroke = Stroke::new(1.0, TEXT);
    for widget in [&mut visuals.widgets.inactive, &mut visuals.widgets.open] {
        widget.bg_fill = INPUT;
        widget.weak_bg_fill = INPUT;
        widget.bg_stroke = Stroke::new(1.0, BORDER);
        widget.fg_stroke = Stroke::new(1.0, TEXT);
        widget.corner_radius = CornerRadius::same(8);
        widget.expansion = 0.0;
    }
    for widget in [&mut visuals.widgets.hovered, &mut visuals.widgets.active] {
        widget.bg_fill = HOVER;
        widget.weak_bg_fill = HOVER;
        widget.bg_stroke = Stroke::new(1.0, ACCENT);
        widget.fg_stroke = Stroke::new(1.0, TEXT);
        widget.corner_radius = CornerRadius::same(8);
        widget.expansion = 0.0;
    }
    ctx.set_visuals_of(egui::Theme::Dark, visuals);
    let mut light = egui::Visuals::light();
    light.weak_text_color = Some(Color32::from_rgb(78, 86, 99));
    light.warn_fg_color = LIGHT_WARNING;
    light.error_fg_color = LIGHT_DANGER;
    light.hyperlink_color = LIGHT_ACCENT;
    ctx.set_visuals_of(egui::Theme::Light, light);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn portrait_and_square_previews_fit_without_stretching() {
        for source in [[1920, 1080], [1080, 1920], [1080, 1080], [2560, 1080]] {
            let size = fitted_preview(Vec2::new(416.0, 260.0), source);
            assert!(size.x <= 416.0 && size.y <= 260.01);
            let ratio = source[0] as f32 / source[1] as f32;
            assert!((size.x / size.y - ratio).abs() < 0.001);
            let uv = preview_uv(Vec2::new(320.0, 180.0), source);
            assert!(
                egui::Rect::from_min_max(egui::Pos2::ZERO, egui::pos2(1.0, 1.0)).contains_rect(uv)
            );
            assert!((uv.width() * 320.0 / (uv.height() * 180.0) - ratio).abs() < 0.001);
        }
    }

    #[test]
    fn transport_icons_show_hover_focus_and_disabled_states() {
        let ctx = egui::Context::default();
        configure_visuals(&ctx);
        ctx.set_theme(egui::ThemePreference::Dark);
        let render = |events, enabled| {
            let mut response = None;
            let mut output = ctx.run_ui(
                egui::RawInput {
                    events,
                    ..Default::default()
                },
                |ui| {
                    response = Some(transport_button(
                        ui,
                        TransportIcon::Previous,
                        enabled,
                        "Previous frame",
                    ));
                },
            );
            output.textures_delta.clear();
            (response.unwrap(), output.shapes)
        };
        let (rest, _) = render(vec![], true);
        let pos = rest.rect.center();
        let (_, hovered) = render(vec![egui::Event::PointerMoved(pos)], true);
        assert!(
            hovered
                .iter()
                .any(|s| matches!(&s.shape, egui::Shape::Rect(r) if r.fill == HOVER))
        );
        ctx.memory_mut(|memory| memory.request_focus(rest.id));
        let (focused, shapes) = render(vec![egui::Event::PointerGone], true);
        assert!(focused.has_focus());
        assert!(
            shapes
                .iter()
                .any(|s| matches!(&s.shape, egui::Shape::Rect(r) if r.stroke.color == ACCENT))
        );
        let (disabled, _) = render(
            vec![
                egui::Event::PointerMoved(pos),
                egui::Event::PointerButton {
                    pos,
                    button: egui::PointerButton::Primary,
                    pressed: true,
                    modifiers: Default::default(),
                },
            ],
            false,
        );
        assert!(!disabled.enabled() && !disabled.clicked());
    }

    #[test]
    fn inspector_scroll_and_details_disclosure_keep_actions_pinned() {
        let ctx = egui::Context::default();
        configure_visuals(&ctx);
        let mut app = PakatApp::empty(egui::ThemePreference::Dark);
        app.selected = Some(0);
        app.queue = vec![test_item(0)];
        let mut time = 0.0;
        let mut render = |events| {
            time += 0.1;
            let mut output = ctx.run_ui(
                egui::RawInput {
                    time: Some(time),
                    events,
                    ..Default::default()
                },
                |ui| {
                    ui.set_max_size(Vec2::new(276.0, 450.0));
                    app.render_inspector(ui, &ctx);
                },
            );
            output.textures_delta.clear();
            output
                .shapes
                .into_iter()
                .filter_map(|shape| {
                    if let egui::Shape::Text(text) = shape.shape {
                        let rect = text.visual_bounding_rect();
                        if shape.clip_rect.contains_rect(rect) {
                            return Some((text.galley.text().to_owned(), rect.center()));
                        }
                    }
                    None
                })
                .collect::<Vec<_>>()
        };
        let baseline = render(vec![]);
        let position = |labels: &Vec<(String, egui::Pos2)>, name: &str| {
            labels.iter().find(|(label, _)| label == name).unwrap().1
        };
        let expected =
            ["Estimated output", "Compress", "Cancel"].map(|name| position(&baseline, name));
        let header = position(&baseline, "File details");
        let button = |pressed| egui::Event::PointerButton {
            pos: header,
            button: egui::PointerButton::Primary,
            pressed,
            modifiers: Default::default(),
        };
        render(vec![egui::Event::PointerMoved(header), button(true)]);
        render(vec![button(false)]);
        let expanded = render(vec![]);
        assert!(expanded.iter().any(|(label, _)| label == "0.mp4"));
        let mut scrolled = render(vec![
            egui::Event::PointerMoved(egui::pos2(130.0, 160.0)),
            egui::Event::MouseWheel {
                unit: egui::MouseWheelUnit::Point,
                delta: Vec2::new(0.0, -1000.0),
                phase: egui::TouchPhase::Move,
                source: egui::MouseWheelSource::Unknown,
                modifiers: Default::default(),
            },
        ]);
        for _ in 0..20 {
            scrolled = render(vec![]);
        }
        for (name, expected) in ["Estimated output", "Compress", "Cancel"]
            .into_iter()
            .zip(expected)
        {
            assert_eq!(
                position(&scrolled, name),
                expected,
                "{name} moved while settings scrolled"
            );
        }
        assert!(scrolled.iter().any(|(label, _)| label == "Test 5 seconds"));
    }

    #[test]
    fn transport_buttons_emit_frame_steps_and_preserve_trim_actions() {
        let ctx = egui::Context::default();
        configure_visuals(&ctx);
        let mut item = test_item(1);
        let mut player = Player::default();
        player.position = 2500;
        let mut progress = LiveProgress::default();
        let mut render = |events| {
            let mut step = None;
            let mut output = ctx.run_ui(
                egui::RawInput {
                    events,
                    ..Default::default()
                },
                |ui| {
                    ui.set_width(416.0);
                    step = render_trim(
                        ui,
                        &mut item,
                        &mut progress,
                        &mut player,
                        None,
                        PreviewOptions {
                            height: Some(100.0),
                            steps: [true, true],
                            ..Default::default()
                        },
                    );
                },
            );
            output.textures_delta.clear();
            (step, output, item.start.clone(), item.end.clone())
        };
        let (_, output, _, _) = render(vec![]);
        let mut play = None;
        let mut start = None;
        let mut end = None;
        for shape in output.shapes {
            match shape.shape {
                egui::Shape::Path(path)
                    if path.points.len() == 3
                        && (path.points[2].y - path.points[0].y - 12.0).abs() < 0.1 =>
                {
                    play = Some(path.points[0] + Vec2::new(3.0, 6.0));
                }
                egui::Shape::Text(text) if text.galley.text() == "Start" && start.is_none() => {
                    start = Some(text.visual_bounding_rect().center());
                }
                egui::Shape::Text(text) if text.galley.text() == "End" && end.is_none() => {
                    end = Some(text.visual_bounding_rect().center());
                }
                _ => {}
            }
        }
        let mut click = |pos| {
            render(vec![
                egui::Event::PointerMoved(pos),
                egui::Event::PointerButton {
                    pos,
                    button: egui::PointerButton::Primary,
                    pressed: true,
                    modifiers: Default::default(),
                },
            ]);
            render(vec![egui::Event::PointerButton {
                pos,
                button: egui::PointerButton::Primary,
                pressed: false,
                modifiers: Default::default(),
            }])
        };
        let play = play.unwrap();
        assert_eq!(click(play + Vec2::new(-42.0, 0.0)).0, Some(false));
        assert_eq!(click(play + Vec2::new(42.0, 0.0)).0, Some(true));
        assert_eq!(click(start.unwrap()).2, timestamp(2500));
        assert_eq!(click(play + Vec2::new(-84.0, 0.0)).2, timestamp(0));
        // Reset seeks to the source start; cutting the end there still keeps one millisecond.
        assert_eq!(click(end.unwrap()).3, timestamp(1));
    }

    #[test]
    fn file_logging_is_exclusive_and_drains_on_close() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("pakat.log");
        let log = FileLog::open(path.clone()).unwrap();
        log.tx
            .as_ref()
            .unwrap()
            .send("$ ffmpeg command".into())
            .unwrap();
        log.tx.as_ref().unwrap().send("output line".into()).unwrap();
        assert!(FileLog::open(path.clone()).is_err());
        drop(log);
        assert_eq!(
            std::fs::read_to_string(path).unwrap(),
            "$ ffmpeg command\noutput line\n"
        );
    }

    #[test]
    fn frame_steps_follow_variable_timestamps_and_respect_exclusive_end() {
        let times = [0, 16, 50, 83, 133, 150, 200];
        let trim = Trim {
            start_ms: 50,
            end_ms: 150,
        };
        assert_eq!(adjacent_frame(&times, 50, true, trim), Some(83));
        assert_eq!(adjacent_frame(&times, 100, false, trim), Some(83));
        assert_eq!(adjacent_frame(&times, 83, false, trim), Some(50));
        assert_eq!(adjacent_frame(&times, 50, false, trim), None);
        assert_eq!(adjacent_frame(&times, 133, true, trim), None);
        assert_eq!(adjacent_frame(&times, 150, false, trim), Some(133));
        let full = Trim {
            start_ms: 1000,
            end_ms: 9000,
        };
        assert_eq!(
            sample_trim(full, 2000),
            Some(Trim {
                start_ms: 2000,
                end_ms: 7000
            })
        );
        assert_eq!(
            sample_trim(full, 8000),
            Some(Trim {
                start_ms: 8000,
                end_ms: 9000
            })
        );
        assert_eq!(sample_trim(full, 0).unwrap().start_ms, 1000);
        assert_eq!(sample_trim(full, 9000), None);
    }

    #[test]
    fn per_video_estimates_preserve_overrides_and_share_only_output_controls() {
        let mut queue = [test_item(0), test_item(1)];
        let defaults = EncodeSettings::default();
        let mut first = defaults.clone();
        first.apply_preset(Preset::SmallFile);
        first.output_dir = Some(PathBuf::from("ignored"));
        first.overwrite_original = true;
        queue[0].settings = Some(first.clone());
        queue[1].settings = Some(EncodeSettings {
            size_mb: "3".into(),
            ..Default::default()
        });
        let effective = item_settings(&queue[0], &defaults);
        assert_eq!(effective.frame_rate, FrameRate::Fps30);
        assert!(!effective.overwrite_original);
        assert_eq!(effective.output_dir, None);
        let expected: f64 = queue
            .iter()
            .map(|item| {
                item_settings(item, &defaults)
                    .bitrate(item.metadata.as_ref().unwrap(), item.trim().unwrap())
                    .unwrap()
                    .estimated_mb()
            })
            .sum();
        assert_eq!(queue_estimate(&queue, &defaults).unwrap(), Some(expected));
        let jobs = batch_jobs(&queue).unwrap();
        assert_eq!(jobs[0].settings, Some(first));
        assert_eq!(jobs[1].settings.as_ref().unwrap().size_mb, "3");
    }

    #[test]
    fn container_names_are_readable() {
        let raw = "mov,mp4,m4a,3gp,3g2,mj2";
        assert_eq!(
            container_label(raw, std::path::Path::new("video.MP4")),
            "MP4"
        );
        assert_eq!(
            container_label(raw, std::path::Path::new("video.mov")),
            "MOV"
        );
        assert_eq!(
            container_label("matroska,webm", std::path::Path::new("video.webm")),
            "WebM"
        );
    }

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
            pos: pos2(x, 43.0),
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
                Event::PointerMoved(pos2(from, 43.0)),
                button(from, true),
            ]);
            let (which, range) = frame(vec![Event::PointerMoved(pos2(to, 43.0))]);
            assert_eq!(which, Some(end));
            assert_eq!((range.start_ms, range.end_ms), expected);
            frame(vec![button(to, false)]);
        }
    }

    fn test_item(id: u64) -> QueueItem {
        QueueItem {
            settings: None,
            id,
            path: PathBuf::from(format!("{id}.mp4")),
            file_name: format!("{id}.mp4"),
            status: FileStatus::Queued,
            metadata: Some(
                crate::ffmpeg::parse_ffprobe_json(
                    r#"{"streams":[{"codec_type":"video","duration":"5"}]}"#,
                    100 * 1_048_576,
                )
                .unwrap(),
            ),
            modified: "—".into(),
            length: "—".into(),
            start: timestamp(id * 1000),
            end: timestamp(5000),
            previews: Default::default(),
            fraction: 0.0,
        }
    }

    #[test]
    fn overall_progress_weights_trims_and_both_passes_and_freezes_on_stop() {
        let jobs = batch_jobs(&[test_item(1), test_item(3)]).unwrap();
        let mut p = LiveProgress::start(&jobs);
        assert_eq!(p.overall(), 0.0);
        assert_eq!(p.remaining(0.0), None);
        p.fraction = crate::calc::compute_overall_progress(1, 2, 0.5);
        assert_eq!(p.overall(), 1.0 / 6.0);
        assert!((p.remaining(10.0).unwrap() - 50.0).abs() < 1e-6);
        p.fraction = crate::calc::compute_overall_progress(2, 2, 0.5);
        assert_eq!(p.overall(), 0.5);
        p.settle_file();
        assert_eq!(p.overall(), 4.0 / 6.0);
        p.fraction = 1.0;
        assert!(p.overall() < 1.0);
        p.stop();
        assert_eq!(p.remaining(60.0), None);
        assert!(p.started.is_none());
        assert_eq!(p.elapsed_secs(), p.elapsed.as_secs_f64());
        p.settle_file();
        assert_eq!(p.overall(), 1.0);
        assert_eq!(LiveProgress::default().overall(), 0.0);
    }

    #[test]
    fn whole_queue_success_excludes_skips_failures_and_cancellation() {
        for (completed, failed, cancelled, success) in [
            (2, 0, false, true),
            (1, 1, false, false),
            (1, 0, false, false),
            (2, 0, true, false),
        ] {
            let mut app = PakatApp::empty(Default::default());
            assert!(!app.quit_when_done);
            app.queue = vec![test_item(0), test_item(1)];
            if completed + failed < 2 {
                app.queue[1].metadata = None;
            }
            app.progress = LiveProgress::start(&batch_jobs(&app.queue).unwrap());
            app.apply_encode_event(EncoderEvent::BatchFinished {
                completed,
                failed,
                cancelled,
            });
            assert_eq!(app.progress.succeeded, success);
        }
    }

    #[test]
    fn source_selection_fits_and_utility_controls_work() {
        fn render(
            ctx: &egui::Context,
            app: &mut PakatApp,
            size: Vec2,
            events: Vec<egui::Event>,
        ) -> egui::FullOutput {
            let mut output = ctx.run_ui(
                egui::RawInput {
                    screen_rect: Some(egui::Rect::from_min_size(egui::Pos2::ZERO, size)),
                    events,
                    ..Default::default()
                },
                |_| app.render_source_selection(ctx),
            );
            output.textures_delta.clear();
            output
        }
        let ctx = egui::Context::default();
        configure_visuals(&ctx);
        let mut app = PakatApp::empty(Default::default());
        // Keep this test independent of the user's persisted update cache.
        for release in [None, Some("v99.0.0")] {
            app.updates = crate::updates::Updates::with_test_release(release);
            for size in [Vec2::new(1024.0, 600.0), Vec2::new(1280.0, 800.0)] {
                render(&ctx, &mut app, size, vec![]);
                let output = render(&ctx, &mut app, size, vec![]);
                for label in [
                    "Open file...",
                    "Cancel",
                    "Preferences",
                    "About",
                    "Drop video files here",
                ] {
                    let shape = output
                    .shapes
                    .iter()
                    .find(|s| matches!(&s.shape, egui::Shape::Text(t) if t.galley.text() == label))
                    .unwrap();
                    let egui::Shape::Text(text) = &shape.shape else {
                        unreachable!()
                    };
                    assert!(
                        shape
                            .clip_rect
                            .intersect(egui::Rect::from_min_size(egui::Pos2::ZERO, size))
                            .contains_rect(text.visual_bounding_rect()),
                        "{size:?} clips {label}"
                    );
                }
                if release.is_some() {
                    assert!(output.shapes.iter().any(|s| matches!(&s.shape, egui::Shape::Text(t) if t.galley.text() == "View update")));
                }
            }
        }
        let size = Vec2::new(1024.0, 600.0);
        for (label, tab) in [
            ("Preferences", OptionsTab::General),
            ("About", OptionsTab::About),
            ("Cancel", OptionsTab::About),
        ] {
            let output = render(&ctx, &mut app, size, vec![]);
            let pos = output
                .shapes
                .iter()
                .find_map(|s| match &s.shape {
                    egui::Shape::Text(t) if t.galley.text() == label => {
                        Some(t.visual_bounding_rect().center())
                    }
                    _ => None,
                })
                .unwrap();
            for pressed in [true, false] {
                render(
                    &ctx,
                    &mut app,
                    size,
                    vec![
                        egui::Event::PointerMoved(pos),
                        egui::Event::PointerButton {
                            pos,
                            button: egui::PointerButton::Primary,
                            pressed,
                            modifiers: Default::default(),
                        },
                    ],
                );
            }
            if label == "Cancel" {
                assert!(!app.source_selection_open);
            } else {
                assert!(app.options_open);
                assert!(app.tab == tab);
                app.options_open = false;
            }
        }
        assert!(app.queue.is_empty());
    }

    #[test]
    fn source_selection_closes_only_when_files_are_added() {
        let ctx = egui::Context::default();
        let mut app = PakatApp::empty(Default::default());
        let folder = tempfile::tempdir().unwrap();
        app.add_files(
            vec![
                folder.path().to_path_buf(),
                folder.path().join("missing.mp4"),
            ],
            &ctx,
        );
        assert!(app.source_selection_open);
        assert!(app.queue.is_empty());
        let file = folder.path().join("video.mp4");
        std::fs::write(&file, []).unwrap();
        app.add_files(vec![file.clone(), file], &ctx);
        assert!(!app.source_selection_open);
        assert_eq!(app.queue.len(), 1);
        assert!(matches!(app.queue[0].status, FileStatus::WaitingForEncoder));
    }

    #[test]
    fn workspace_fits_minimum_and_large_windows() {
        let ctx = egui::Context::default();
        configure_visuals(&ctx);
        let mut app = PakatApp::empty(Default::default());
        app.selected = Some(0);
        app.queue = vec![test_item(0)];
        app.queue[0].modified = "2026-12-29 15:40".into();
        app.queue[0].length = "00:05".into();
        app.settings.output_dir = Some(PathBuf::from("custom folder"));
        for (width, height) in [(1024.0, 600.0), (1280.0, 800.0), (1920.0, 1080.0)] {
            let screen = egui::Rect::from_min_size(egui::Pos2::ZERO, Vec2::new(width, height));
            let input = egui::RawInput {
                screen_rect: Some(screen),
                ..Default::default()
            };
            let mut output = ctx.run_ui(input, |ui| {
                let ui = &mut ui.new_child(
                    egui::UiBuilder::new().max_rect(screen.shrink2(Vec2::new(12.0, 8.0))),
                );
                app.render_header(ui, &ctx);
                ui.add_space(6.0);
                app.render_workspace(ui, &ctx, None);
            });
            output.textures_delta.clear();
            let mut labels = Vec::new();
            for shape in &output.shapes {
                if let egui::Shape::Text(text) = &shape.shape {
                    let label = text.galley.text();
                    let bounds = text.visual_bounding_rect();
                    labels.push(label);
                    if [
                        "Compress",
                        "Cancel",
                        "Start",
                        "End",
                        "When done",
                        "Nothing",
                        "File details",
                    ]
                    .contains(&label)
                    {
                        assert!(
                            shape.clip_rect.intersect(screen).contains_rect(bounds),
                            "{width} {label} {bounds:?}"
                        );
                    }
                }
            }
            for label in [
                "Compress",
                "Cancel",
                "Start",
                "End",
                "When done",
                "Nothing",
                "File details",
            ] {
                assert!(labels.contains(&label), "{width} missing {label}");
            }
        }
    }

    #[test]
    fn queue_total_matches_each_trim_and_skips_probe_failures() {
        let mut queue = [test_item(0), test_item(1), test_item(2)];
        queue[0].status = FileStatus::Done {
            size_label: "24 MB".into(),
        };
        queue[2].metadata = None;
        queue[2].status = FileStatus::Failed("No video".into());
        let mut settings = EncodeSettings::default();
        let estimate = queue_estimate(&queue, &settings).unwrap().unwrap();
        assert!((49.99..=50.0).contains(&estimate));
        settings.size_mb = "2.5".into();
        assert!(queue_estimate(&queue, &settings).is_err());
        settings.method = Method::Percentage;
        // The second clip keeps four of five seconds. Half of 100 + 80 MB is 90 MB.
        let estimate = queue_estimate(&queue, &settings).unwrap().unwrap();
        assert!((89.99..=90.0).contains(&estimate));
        queue[1].end = timestamp(2500);
        let estimate = queue_estimate(&queue, &settings).unwrap().unwrap();
        assert!((64.99..=65.0).contains(&estimate));
        settings.encoder = Encoder::Rewrap;
        assert_eq!(queue_estimate(&queue, &settings).unwrap(), Some(130.0));
        queue[0].metadata.as_mut().unwrap().file_size_bytes = 0;
        assert_eq!(queue_estimate(&queue, &settings).unwrap(), None);
        queue[1].end = timestamp(1000);
        assert!(queue_estimate(&queue, &settings).is_err());
    }

    #[test]
    fn playhead_cuts_keep_at_least_one_millisecond() {
        let mut range = Trim::full(5.0);
        set_boundary(&mut range, false, 1500, 5000);
        set_boundary(&mut range, true, 3000, 5000);
        assert_eq!((range.start_ms, range.end_ms), (1500, 3000));
        let mut at_start = range;
        set_boundary(&mut at_start, true, 1500, 5000);
        assert_eq!((at_start.start_ms, at_start.end_ms), (1500, 1501));
        set_boundary(&mut range, false, 3000, 5000);
        assert_eq!((range.start_ms, range.end_ms), (2999, 3000));
    }

    #[test]
    fn preview_centers_the_frame_and_shows_full_trim_times() {
        let ctx = egui::Context::default();
        let mut item = test_item(1);
        let mut player = Player::default();
        player.seek(2500, false);
        let mut progress = LiveProgress::default();
        let tool = PathBuf::from("ffmpeg");
        for width in [600.0, 800.0] {
            let mut output = ctx.run_ui(Default::default(), |ui| {
                ui.set_width(width);
                render_trim(
                    ui,
                    &mut item,
                    &mut progress,
                    &mut player,
                    Some(&tool),
                    PreviewOptions::default(),
                );
            });
            output.textures_delta.clear();
            let mut times = Vec::new();
            let mut frame = None;
            for shape in &output.shapes {
                match &shape.shape {
                    egui::Shape::Rect(rect)
                        if rect.rect.width() > 400.0 && rect.rect.height() > 200.0 =>
                    {
                        frame = Some(rect.rect);
                    }
                    egui::Shape::Text(text) if text.galley.text().starts_with("00:") => {
                        let bounds = text.visual_bounding_rect();
                        assert!(
                            shape.clip_rect.contains_rect(bounds),
                            "{bounds:?} clipped by {:?}",
                            shape.clip_rect
                        );
                        times.push(text.galley.text());
                    }
                    _ => {}
                }
            }
            assert_eq!(frame.unwrap().center().x, width / 2.0);
            assert_eq!(
                times,
                [
                    "00:00:01.000",
                    "00:00:05.000",
                    "00:00:01.500 / 00:00:04.000"
                ]
            );
        }
    }

    #[test]
    #[ignore = "requires ffmpeg and ffprobe in ffmpeg-bin"]
    fn sample_ui_lifecycle_keeps_queue_source_and_quit_policy_unchanged() {
        let dir = tempfile::tempdir().unwrap();
        let root = std::env::current_dir().unwrap();
        let tool = root.join("ffmpeg-bin/ffmpeg.exe");
        let probe = root.join("ffmpeg-bin/ffprobe.exe");
        let path = dir.path().join("source.mp4");
        assert!(
            crate::ffmpeg::prepare_command(&tool)
                .args([
                    "-v",
                    "error",
                    "-f",
                    "lavfi",
                    "-i",
                    "testsrc2=size=320x180:rate=60:duration=6",
                    "-c:v",
                    "libx264",
                ])
                .arg(&path)
                .status()
                .unwrap()
                .success()
        );
        let source = std::fs::read(&path).unwrap();
        let mut app = PakatApp::empty(Default::default());
        let mut item = test_item(0);
        item.path = path.clone();
        item.set_metadata(probe_video(&path, &probe).unwrap());
        app.queue.push(item);
        app.selected = Some(0);
        app.settings.size_mb = "1".into();
        app.settings.overwrite_original = true;
        app.settings.frame_rate = FrameRate::Fps30;
        app.quit_when_done = true;
        app.tools = ToolAvailability {
            checked: true,
            ffmpeg_ok: true,
            ffprobe_ok: true,
            ffmpeg_path: Some(tool),
            ffprobe_path: Some(probe.clone()),
            ..Default::default()
        };
        app.player.position = 1000;
        app.start_sample(&egui::Context::default());
        assert!(app.is_encoding());
        let deadline = Instant::now() + Duration::from_secs(20);
        while app.sample_handle.is_some() {
            assert!(Instant::now() < deadline, "Sample did not finish");
            app.poll_sample();
            thread::sleep(Duration::from_millis(10));
        }
        let output = app.sample_output.as_ref().expect("sample ready");
        let sample = probe_video(output, &probe).unwrap();
        assert_eq!(sample.frame_rate, Some(30.0));
        assert!((sample.duration_secs - 5.0).abs() < 0.05);
        assert_eq!(std::fs::read(&path).unwrap(), source);
        assert!(matches!(app.queue[0].status, FileStatus::Queued));
        assert!(app.progress.started.is_none());
        assert!(!app.closing);
        let temporary = app.sample_dir.as_ref().unwrap().path().to_owned();
        drop(app);
        assert!(!temporary.exists());
    }

    #[test]
    fn preview_keys_respect_text_focus() {
        use egui::Key;
        for (key, action) in [
            (Key::Space, PreviewAction::Toggle),
            (Key::I, PreviewAction::Start),
            (Key::OpenBracket, PreviewAction::Start),
            (Key::O, PreviewAction::End),
            (Key::CloseBracket, PreviewAction::End),
            (Key::ArrowLeft, PreviewAction::PreviousFrame),
            (Key::ArrowRight, PreviewAction::NextFrame),
        ] {
            let ctx = egui::Context::default();
            let input = egui::RawInput {
                events: vec![egui::Event::Key {
                    key,
                    physical_key: None,
                    pressed: true,
                    repeat: false,
                    modifiers: Default::default(),
                }],
                ..Default::default()
            };
            let mut text = String::new();
            let mut output = ctx.run_ui(input.clone(), |ui| {
                assert_eq!(preview_shortcut(&ctx), Some(action));
                assert!(!ctx.input(|i| i.key_pressed(key)));
                ui.text_edit_singleline(&mut text).request_focus();
            });
            output.textures_delta.clear();
            let mut output = ctx.run_ui(input, |ui| {
                assert!(ctx.text_edit_focused());
                assert_eq!(preview_shortcut(&ctx), None);
                assert!(ctx.input(|i| i.key_pressed(key)));
                ui.text_edit_singleline(&mut text);
            });
            output.textures_delta.clear();
        }
    }

    #[test]
    fn reorder_keeps_selection_and_trim_with_the_file() {
        let mut queue = vec![test_item(0), test_item(1)];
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
