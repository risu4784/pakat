use std::collections::VecDeque;
use std::io::{BufRead, BufReader};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, ExitStatus, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, mpsc};
use std::thread::{self, JoinHandle};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use anyhow::{Context, Result, anyhow, bail};
use serde::Deserialize;

use crate::calc::{
    BitratePlan, DEFAULT_COPY_AUDIO_KBPS, Method, Trim, calculate_bitrate,
    compute_overall_progress, estimate_eta_secs, parse_target_mb, percentage_mb, timestamp,
};

#[cfg(windows)]
const CREATE_NO_WINDOW: u32 = 0x0800_0000;

const MAX_STDERR_TAIL_LINES: usize = 12;
const MAX_LINE_BYTES: usize = 1024;
const POLL_TIMEOUT: Duration = Duration::from_millis(60);

/// Configures a `Command` so it does not spawn a console window on Windows.
pub(crate) fn prepare_command(program: &Path) -> Command {
    let mut cmd = Command::new(program);
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        cmd.creation_flags(CREATE_NO_WINDOW);
    }
    cmd
}

/// Truncates a line to at most `max_bytes` on a valid UTF-8 boundary.
fn truncate_line(mut line: String, max_bytes: usize) -> String {
    if line.len() <= max_bytes {
        return line;
    }
    let mut end = max_bytes;
    while end > 0 && !line.is_char_boundary(end) {
        end -= 1;
    }
    line.truncate(end);
    line.push_str("...");
    line
}

/// Ensures a spawned child process is always killed and reaped on early return or panic.
pub(crate) struct ChildGuard {
    child: Option<Child>,
    reaped: bool,
}

impl ChildGuard {
    pub(crate) fn new(child: Child) -> Self {
        Self {
            child: Some(child),
            reaped: false,
        }
    }

    pub(crate) fn take_stdout(&mut self) -> Option<std::process::ChildStdout> {
        self.child.as_mut()?.stdout.take()
    }

    fn take_stderr(&mut self) -> Option<std::process::ChildStderr> {
        self.child.as_mut()?.stderr.take()
    }

    fn kill(&mut self) {
        if !self.reaped
            && let Some(child) = self.child.as_mut()
        {
            let _ = child.kill();
        }
    }

    fn try_wait(&mut self) -> std::io::Result<Option<ExitStatus>> {
        if self.reaped {
            return Ok(None);
        }
        let Some(child) = self.child.as_mut() else {
            return Ok(None);
        };
        let status = child.try_wait()?;
        if status.is_some() {
            self.reaped = true;
        }
        Ok(status)
    }

    fn wait(&mut self) -> std::io::Result<ExitStatus> {
        let Some(mut child) = self.child.take() else {
            return Err(std::io::Error::other("child process already taken"));
        };
        self.reaped = true;
        child.wait()
    }
}

impl Drop for ChildGuard {
    fn drop(&mut self) {
        if !self.reaped
            && let Some(mut child) = self.child.take()
        {
            let _ = child.kill();
            let _ = child.wait();
            self.reaped = true;
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Encoder {
    H264X264,
    H264Nvenc,
    H265X265,
    H265Nvenc,
    Rewrap,
}

impl Encoder {
    pub const ALL: [Encoder; 5] = [
        Encoder::H264X264,
        Encoder::H264Nvenc,
        Encoder::H265X265,
        Encoder::H265Nvenc,
        Encoder::Rewrap,
    ];

    pub fn label(self) -> &'static str {
        match self {
            Encoder::H264X264 => "H.264 (CPU x264)",
            Encoder::H264Nvenc => "H.264 (NVIDIA NVENC)",
            Encoder::H265X265 => "H.265 (CPU x265)",
            Encoder::H265Nvenc => "H.265 (NVIDIA NVENC)",
            Encoder::Rewrap => "Rewrap (Lossless copy)",
        }
    }

    pub fn codec_arg(self) -> &'static str {
        match self {
            Encoder::H264X264 => "libx264",
            Encoder::H264Nvenc => "h264_nvenc",
            Encoder::H265X265 => "libx265",
            Encoder::H265Nvenc => "hevc_nvenc",
            Encoder::Rewrap => "copy",
        }
    }

    pub fn supports_two_pass(self) -> bool {
        matches!(self, Encoder::H264X264 | Encoder::H265X265)
    }

    pub fn is_nvenc(self) -> bool {
        matches!(self, Encoder::H264Nvenc | Encoder::H265Nvenc)
    }

    pub fn is_rewrap(self) -> bool {
        matches!(self, Encoder::Rewrap)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AudioMode {
    Kbps96,
    Kbps128,
    Kbps160,
    Copy,
    Mute,
}

impl AudioMode {
    pub const ALL: [AudioMode; 5] = [
        AudioMode::Kbps96,
        AudioMode::Kbps128,
        AudioMode::Kbps160,
        AudioMode::Copy,
        AudioMode::Mute,
    ];

    pub fn label(self) -> &'static str {
        match self {
            AudioMode::Kbps96 => "96k",
            AudioMode::Kbps128 => "128k",
            AudioMode::Kbps160 => "160k",
            AudioMode::Copy => "Copy",
            AudioMode::Mute => "Mute",
        }
    }

    /// Returns the audio bitrate (kbps) to reserve in target-size calculations.
    pub fn effective_kbps(self, has_audio: bool, source_audio_kbps: Option<f64>) -> f64 {
        if !has_audio {
            return 0.0;
        }
        match self {
            AudioMode::Kbps96 => 96.0,
            AudioMode::Kbps128 => 128.0,
            AudioMode::Kbps160 => 160.0,
            AudioMode::Copy => source_audio_kbps.unwrap_or(DEFAULT_COPY_AUDIO_KBPS),
            AudioMode::Mute => 0.0,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Resolution {
    Original,
    P1080,
    P720,
    P480,
}

impl Resolution {
    pub const ALL: [Resolution; 4] = [
        Resolution::Original,
        Resolution::P1080,
        Resolution::P720,
        Resolution::P480,
    ];

    pub fn label(self) -> &'static str {
        match self {
            Resolution::Original => "Original",
            Resolution::P1080 => "1080p",
            Resolution::P720 => "720p",
            Resolution::P480 => "480p",
        }
    }

    pub fn target_height(self) -> Option<u32> {
        match self {
            Resolution::Original => None,
            Resolution::P1080 => Some(1080),
            Resolution::P720 => Some(720),
            Resolution::P480 => Some(480),
        }
    }

    /// Builds an ffmpeg scale filter that downscales without upscaling smaller videos.
    pub fn scale_filter(self, source_height: Option<u32>) -> Option<String> {
        let target_h = self.target_height()?;
        match source_height {
            Some(src_h) if src_h <= target_h => None,
            Some(_) => Some(format!("scale=-2:{target_h}")),
            None => Some(format!("scale=-2:'min({target_h},ih)'")),
        }
    }
}

#[derive(Debug, Clone)]
pub struct EncodeSettings {
    pub encoder: Encoder,
    pub method: Method,
    pub size_mb: String,
    pub percent: u8,
    pub two_pass: bool,
    pub audio_mode: AudioMode,
    pub resolution: Resolution,
    pub output_dir: Option<PathBuf>,
}

impl EncodeSettings {
    pub fn target_mb(&self, meta: &VideoMetadata, trim: Trim) -> Result<f64> {
        match self.method {
            Method::Size => parse_target_mb(&self.size_mb),
            Method::Percentage => {
                percentage_mb(meta.file_size_bytes, self.percent, meta.duration_secs, trim)
            }
        }
    }

    pub fn bitrate(&self, meta: &VideoMetadata, trim: Trim) -> Result<BitratePlan> {
        let audio = self
            .audio_mode
            .effective_kbps(meta.has_audio, meta.audio_bitrate_kbps);
        calculate_bitrate(self.target_mb(meta, trim)?, trim.seconds(), audio)
    }
}

impl Default for EncodeSettings {
    fn default() -> Self {
        Self {
            encoder: Encoder::H264X264,
            method: Method::Size,
            size_mb: "25".into(),
            percent: 50,
            two_pass: true,
            audio_mode: AudioMode::Kbps128,
            resolution: Resolution::Original,
            output_dir: None,
        }
    }
}

#[derive(Debug, Clone, Default)]
pub struct ToolAvailability {
    pub checked: bool,
    pub ffmpeg_ok: bool,
    pub ffmpeg_path: Option<PathBuf>,
    pub ffmpeg_version: Option<String>,
    pub ffmpeg_configure: Option<String>,
    pub ffprobe_ok: bool,
    pub ffprobe_path: Option<PathBuf>,
    pub ffprobe_version: Option<String>,
    pub error: Option<String>,
}

impl ToolAvailability {
    pub fn all_present(&self) -> bool {
        self.checked
            && self.ffmpeg_ok
            && self.ffprobe_ok
            && self.ffmpeg_path.is_some()
            && self.ffprobe_path.is_some()
    }
}

fn check_single_tool(program: &Path) -> (bool, Option<String>, Option<String>) {
    match prepare_command(program)
        .arg("-version")
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .output()
    {
        Ok(output) if output.status.success() => {
            let text = String::from_utf8_lossy(&output.stdout);
            let first_line = text
                .lines()
                .next()
                .map(|s| truncate_line(s.trim().to_string(), 160));
            let configure = text
                .lines()
                .find_map(|l| l.trim().strip_prefix("configuration:"))
                .map(|s| s.trim().to_string())
                .filter(|s| !s.is_empty());
            (true, first_line, configure)
        }
        _ => (false, None, None),
    }
}

/// Checks tool availability.
///
/// With `bundled-ffmpeg`, extracts (or verifies and reuses) the embedded binaries
/// under `%LOCALAPPDATA%\Pakat\ffmpeg\<hash>\` and uses only those full paths.
/// Without `bundled-ffmpeg`, checks `ffmpeg` and `ffprobe` on system `PATH`.
pub fn check_tools() -> ToolAvailability {
    #[cfg(feature = "bundled-ffmpeg")]
    {
        match crate::ffmpeg_bundle::ensure_bundled_tools() {
            Ok(paths) => {
                let (ffmpeg_ok, ffmpeg_version, ffmpeg_configure) =
                    check_single_tool(&paths.ffmpeg);
                let (ffprobe_ok, ffprobe_version, _) = check_single_tool(&paths.ffprobe);
                let error = match (ffmpeg_ok, ffprobe_ok) {
                    (true, true) => None,
                    (false, false) => Some(format!(
                        "Extracted bundled ffmpeg and ffprobe could not be executed from '{}'.",
                        paths
                            .ffmpeg
                            .parent()
                            .unwrap_or_else(|| Path::new("."))
                            .display()
                    )),
                    (false, true) => Some(format!(
                        "Extracted bundled ffmpeg could not be executed: '{}'.",
                        paths.ffmpeg.display()
                    )),
                    (true, false) => Some(format!(
                        "Extracted bundled ffprobe could not be executed: '{}'.",
                        paths.ffprobe.display()
                    )),
                };
                ToolAvailability {
                    checked: true,
                    ffmpeg_ok,
                    ffmpeg_path: ffmpeg_ok.then_some(paths.ffmpeg),
                    ffmpeg_version,
                    ffmpeg_configure,
                    ffprobe_ok,
                    ffprobe_path: ffprobe_ok.then_some(paths.ffprobe),
                    ffprobe_version,
                    error,
                }
            }
            Err(err) => ToolAvailability {
                checked: true,
                ffmpeg_ok: false,
                ffmpeg_path: None,
                ffmpeg_version: None,
                ffmpeg_configure: None,
                ffprobe_ok: false,
                ffprobe_path: None,
                ffprobe_version: None,
                error: Some(err.to_string()),
            },
        }
    }
    #[cfg(not(feature = "bundled-ffmpeg"))]
    {
        let ffmpeg_bin = PathBuf::from("ffmpeg");
        let ffprobe_bin = PathBuf::from("ffprobe");
        let (ffmpeg_ok, ffmpeg_version, ffmpeg_configure) = check_single_tool(&ffmpeg_bin);
        let (ffprobe_ok, ffprobe_version, _) = check_single_tool(&ffprobe_bin);
        ToolAvailability {
            checked: true,
            ffmpeg_ok,
            ffmpeg_path: ffmpeg_ok.then_some(ffmpeg_bin),
            ffmpeg_version,
            ffmpeg_configure,
            ffprobe_ok,
            ffprobe_path: ffprobe_ok.then_some(ffprobe_bin),
            ffprobe_version,
            error: None,
        }
    }
}

/// Spawns `check_tools()` on a background thread so app startup never blocks the UI.
pub fn spawn_check_tools(repaint: Arc<dyn Fn() + Send + Sync>) -> mpsc::Receiver<ToolAvailability> {
    let (tx, rx) = mpsc::channel();
    thread::spawn(move || {
        let result = check_tools();
        let _ = tx.send(result);
        repaint();
    });
    rx
}

#[derive(Debug, Clone)]
pub struct VideoMetadata {
    pub duration_secs: f64,
    pub width: Option<u32>,
    pub height: Option<u32>,
    pub video_codec: String,
    pub file_size_bytes: u64,
    pub audio_codec: Option<String>,
    pub audio_bitrate_kbps: Option<f64>,
    pub has_audio: bool,
}

impl VideoMetadata {
    pub fn resolution_label(&self) -> String {
        match (self.width, self.height) {
            (Some(w), Some(h)) => format!("{w}x{h}"),
            _ => "Unknown".to_string(),
        }
    }

    pub fn audio_label(&self) -> String {
        if !self.has_audio {
            return "No audio".to_string();
        }
        match (&self.audio_codec, self.audio_bitrate_kbps) {
            (Some(codec), Some(kbps)) => format!("{codec} {kbps:.0}k"),
            (Some(codec), None) => format!("{codec} (unknown bitrate)"),
            (None, Some(kbps)) => format!("{kbps:.0}k"),
            (None, None) => "Audio present".to_string(),
        }
    }
}

#[derive(Debug, Deserialize)]
struct FfprobeOutput {
    #[serde(default)]
    streams: Vec<FfprobeStream>,
    format: Option<FfprobeFormat>,
}

#[derive(Debug, Deserialize)]
struct FfprobeStream {
    codec_type: Option<String>,
    codec_name: Option<String>,
    width: Option<u32>,
    height: Option<u32>,
    duration: Option<String>,
    bit_rate: Option<String>,
    tags: Option<FfprobeTags>,
}

#[derive(Debug, Deserialize)]
struct FfprobeFormat {
    duration: Option<String>,
    size: Option<String>,
}

#[derive(Debug, Deserialize)]
struct FfprobeTags {
    #[serde(rename = "BPS")]
    bps_upper: Option<String>,
    #[serde(rename = "bps")]
    bps_lower: Option<String>,
}

fn parse_bps_to_kbps(raw: &str) -> Option<f64> {
    let bps = raw.trim().parse::<f64>().ok()?;
    if bps.is_finite() && bps > 0.0 {
        Some(bps / 1000.0)
    } else {
        None
    }
}

/// Parses raw `ffprobe -print_format json` output into `VideoMetadata`.
pub fn parse_ffprobe_json(json: &str, fallback_file_size: u64) -> Result<VideoMetadata> {
    let parsed: FfprobeOutput =
        serde_json::from_str(json).context("Failed to parse ffprobe JSON output")?;

    let video_stream = parsed
        .streams
        .iter()
        .find(|s| s.codec_type.as_deref() == Some("video"))
        .ok_or_else(|| anyhow!("File contains no video stream."))?;

    let audio_stream = parsed
        .streams
        .iter()
        .find(|s| s.codec_type.as_deref() == Some("audio"));

    let duration_secs = parsed
        .format
        .as_ref()
        .and_then(|f| f.duration.as_deref())
        .and_then(|d| d.trim().parse::<f64>().ok())
        .or_else(|| {
            video_stream
                .duration
                .as_deref()
                .and_then(|d| d.trim().parse::<f64>().ok())
        })
        .unwrap_or(0.0);

    if !duration_secs.is_finite() || duration_secs <= 0.0 {
        bail!("Could not determine a valid video duration from ffprobe output.");
    }

    let file_size_bytes = parsed
        .format
        .as_ref()
        .and_then(|f| f.size.as_deref())
        .and_then(|s| s.trim().parse::<u64>().ok())
        .unwrap_or(fallback_file_size);

    let video_codec = video_stream
        .codec_name
        .clone()
        .unwrap_or_else(|| "unknown".to_string());

    let audio_bitrate_kbps = audio_stream.and_then(|s| {
        s.bit_rate
            .as_deref()
            .and_then(parse_bps_to_kbps)
            .or_else(|| {
                s.tags
                    .as_ref()
                    .and_then(|t| t.bps_upper.as_deref().or(t.bps_lower.as_deref()))
                    .and_then(parse_bps_to_kbps)
            })
    });

    Ok(VideoMetadata {
        duration_secs,
        width: video_stream.width,
        height: video_stream.height,
        video_codec,
        file_size_bytes,
        audio_codec: audio_stream.and_then(|s| s.codec_name.clone()),
        audio_bitrate_kbps,
        has_audio: audio_stream.is_some(),
    })
}

/// Runs `ffprobe` (at the resolved `ffprobe_path`) on a video file and extracts its metadata.
pub fn probe_video(path: &Path, ffprobe_path: &Path) -> Result<VideoMetadata> {
    if !path.exists() {
        bail!("File does not exist: {}", path.display());
    }

    let fallback_size = std::fs::metadata(path).map(|m| m.len()).unwrap_or(0);

    let output = prepare_command(ffprobe_path)
        .args([
            "-v",
            "quiet",
            "-print_format",
            "json",
            "-show_format",
            "-show_streams",
        ])
        .arg(path)
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .output()
        .with_context(|| format!("Failed to execute ffprobe ('{}')", ffprobe_path.display()))?;

    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr);
        let msg = stderr.trim();
        if msg.is_empty() {
            bail!(
                "ffprobe exited with status {} for {}",
                output.status,
                path.display()
            );
        }
        bail!("ffprobe failed: {}", truncate_line(msg.to_string(), 300));
    }

    let json = String::from_utf8_lossy(&output.stdout);
    parse_ffprobe_json(&json, fallback_size)
}

pub const PREVIEW_SIZE: [usize; 2] = [320, 180];

pub fn preview_filter() -> String {
    let [w, h] = PREVIEW_SIZE;
    format!("scale={w}:{h}:force_original_aspect_ratio=decrease,pad={w}:{h}:(ow-iw)/2:(oh-ih)/2")
}

/// Reverse the final second of scaled frames for the exclusive end point.
pub fn preview(tool: &Path, input: &Path, ms: u64, end: bool) -> Option<Vec<u8>> {
    let [w, h] = PREVIEW_SIZE;
    let mut cmd = prepare_command(tool);
    let seek = if end { ms.saturating_sub(1000) } else { ms };
    cmd.args(["-nostdin", "-v", "error", "-ss", &timestamp(seek)]);
    let mut filter = preview_filter();
    if end {
        cmd.args(["-t", &timestamp(ms - seek)]);
        filter.push_str(",reverse");
    }
    let output = cmd
        .arg("-i")
        .arg(input)
        .args([
            "-an",
            "-sn",
            "-vf",
            &filter,
            "-frames:v",
            "1",
            "-pix_fmt",
            "rgb24",
            "-f",
            "rawvideo",
            "pipe:1",
        ])
        .stderr(Stdio::null())
        .output()
        .ok()?;
    (output.status.success() && output.stdout.len() == w * h * 3).then_some(output.stdout)
}

/// Computes the destination output path for an input video, avoiding in-place overwrite.
pub fn build_output_path(input: &Path, output_dir: Option<&Path>, encoder: Encoder) -> PathBuf {
    let parent = output_dir
        .map(Path::to_path_buf)
        .or_else(|| input.parent().map(Path::to_path_buf))
        .unwrap_or_else(|| PathBuf::from("."));

    let stem = input
        .file_stem()
        .and_then(|s| s.to_str())
        .filter(|s| !s.is_empty())
        .unwrap_or("video");

    let ext = if encoder.is_rewrap() {
        match input
            .extension()
            .and_then(|e| e.to_str())
            .map(|e| e.to_ascii_lowercase())
            .as_deref()
        {
            Some("mp4") => "mp4",
            Some("mkv") => "mkv",
            Some("mov") => "mov",
            _ => "mp4",
        }
    } else {
        "mp4"
    };

    let candidate = parent.join(format!("{stem}_compressed.{ext}"));
    if paths_match(&candidate, input) {
        parent.join(format!("{stem}_compressed_out.{ext}"))
    } else {
        candidate
    }
}

fn paths_match(a: &Path, b: &Path) -> bool {
    #[cfg(windows)]
    {
        a.to_string_lossy()
            .eq_ignore_ascii_case(&b.to_string_lossy())
    }
    #[cfg(not(windows))]
    {
        a == b
    }
}

#[derive(Debug, Clone)]
pub struct PassSpec {
    pub pass_index: u8,
    pub total_passes: u8,
    pub args: Vec<String>,
    pub work_dir: Option<PathBuf>,
}

#[derive(Debug, Clone)]
pub struct EncodePlan {
    pub passes: Vec<PassSpec>,
    pub output_path: PathBuf,
    pub video_kbps: Option<u32>,
    pub cleanup_files: Vec<PathBuf>,
}

fn null_device() -> &'static str {
    if cfg!(windows) { "NUL" } else { "/dev/null" }
}

fn push_base_args(args: &mut Vec<String>, input_str: &str, scale_filter: Option<&str>, trim: Trim) {
    args.extend([
        "-hide_banner".to_string(),
        "-y".to_string(),
        "-progress".to_string(),
        "pipe:1".to_string(),
        "-nostats".to_string(),
        "-ss".to_string(),
        timestamp(trim.start_ms),
        "-i".to_string(),
        input_str.to_string(),
        "-t".to_string(),
        timestamp(trim.end_ms - trim.start_ms),
    ]);
    if let Some(vf) = scale_filter {
        args.push("-vf".to_string());
        args.push(vf.to_string());
    }
}

fn append_audio_args(args: &mut Vec<String>, audio_mode: AudioMode, has_audio: bool) {
    if !has_audio || audio_mode == AudioMode::Mute {
        args.push("-an".to_string());
        return;
    }
    match audio_mode {
        AudioMode::Copy => {
            args.push("-c:a".to_string());
            args.push("copy".to_string());
        }
        AudioMode::Kbps96 | AudioMode::Kbps128 | AudioMode::Kbps160 => {
            args.push("-c:a".to_string());
            args.push("aac".to_string());
            args.push("-b:a".to_string());
            args.push(audio_mode.label().to_string());
        }
        AudioMode::Mute => args.push("-an".to_string()),
    }
}

fn append_faststart_if_mp4(args: &mut Vec<String>, output_path: &Path) {
    let ext = output_path
        .extension()
        .and_then(|e| e.to_str())
        .map(|e| e.to_ascii_lowercase());
    if matches!(ext.as_deref(), Some("mp4") | Some("mov")) {
        args.push("-movflags".to_string());
        args.push("+faststart".to_string());
    }
}

fn append_pass_args(args: &mut Vec<String>, encoder: Encoder, pass: u8, token: &str) {
    match encoder {
        Encoder::H264X264 => {
            args.push("-pass".to_string());
            args.push(pass.to_string());
            args.push("-passlogfile".to_string());
            args.push(token.to_string());
        }
        Encoder::H265X265 => {
            args.push("-x265-params".to_string());
            args.push(format!("pass={pass}:stats={token}.log"));
        }
        _ => {}
    }
}

fn make_unique_pass_token() -> String {
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    format!("pakat_pass_{}_{nanos}", std::process::id())
}

fn to_absolute(path: &Path) -> PathBuf {
    if path.is_absolute() {
        path.to_path_buf()
    } else {
        std::env::current_dir()
            .map(|cwd| cwd.join(path))
            .unwrap_or_else(|_| path.to_path_buf())
    }
}

/// Builds the complete ffmpeg command plan (1-pass or 2-pass) for a video.
pub fn build_encode_plan(
    input: &Path,
    meta: &VideoMetadata,
    settings: &EncodeSettings,
    trim: Trim,
) -> Result<EncodePlan> {
    trim.validate(meta.duration_secs)?;
    let abs_input = to_absolute(input);
    let output_path =
        build_output_path(&abs_input, settings.output_dir.as_deref(), settings.encoder);
    let abs_output = to_absolute(&output_path);

    if paths_match(&abs_input, &abs_output) {
        bail!(
            "Output path cannot match input path: {}",
            abs_output.display()
        );
    }

    let input_str = abs_input.to_string_lossy().into_owned();
    let output_str = abs_output.to_string_lossy().into_owned();

    if settings.encoder.is_rewrap() {
        let mut args = Vec::with_capacity(14);
        push_base_args(&mut args, &input_str, None, trim);
        args.push("-c".to_string());
        args.push("copy".to_string());
        append_faststart_if_mp4(&mut args, &abs_output);
        args.push(output_str);

        return Ok(EncodePlan {
            passes: vec![PassSpec {
                pass_index: 1,
                total_passes: 1,
                args,
                work_dir: None,
            }],
            output_path: abs_output,
            video_kbps: None,
            cleanup_files: Vec::new(),
        });
    }

    let bitrate_plan = settings.bitrate(meta, trim)?;
    let video_kbps = bitrate_plan.video_kbps_rounded;
    let video_rate = format!("{video_kbps}k");
    let scale_filter = settings.resolution.scale_filter(meta.height);
    let use_two_pass = settings.two_pass && settings.encoder.supports_two_pass();

    if use_two_pass {
        // Run inside temp_dir with a relative passlog name to avoid colon/space
        // escaping issues in x265 `-x265-params stats=...` on Windows.
        let temp_dir = std::env::temp_dir();
        let token = make_unique_pass_token();
        let cleanup_files = match settings.encoder {
            Encoder::H264X264 => vec![
                temp_dir.join(format!("{token}-0.log")),
                temp_dir.join(format!("{token}-0.log.mbtree")),
            ],
            Encoder::H265X265 => vec![
                temp_dir.join(format!("{token}.log")),
                temp_dir.join(format!("{token}.log.cutree")),
            ],
            _ => Vec::new(),
        };

        // Encoders can leave unfinished stats files behind if killed mid-pass.
        let cleanup_files = cleanup_files
            .into_iter()
            .flat_map(|path| {
                let mut temporary = path.as_os_str().to_owned();
                temporary.push(".temp");
                [path, PathBuf::from(temporary)]
            })
            .collect();

        let mut pass1 = Vec::with_capacity(22);
        push_base_args(&mut pass1, &input_str, scale_filter.as_deref(), trim);
        pass1.extend([
            "-c:v".to_string(),
            settings.encoder.codec_arg().to_string(),
            "-b:v".to_string(),
            video_rate.clone(),
        ]);
        append_pass_args(&mut pass1, settings.encoder, 1, &token);
        pass1.extend([
            "-an".to_string(),
            "-f".to_string(),
            "null".to_string(),
            null_device().to_string(),
        ]);

        let mut pass2 = Vec::with_capacity(24);
        push_base_args(&mut pass2, &input_str, scale_filter.as_deref(), trim);
        pass2.extend([
            "-c:v".to_string(),
            settings.encoder.codec_arg().to_string(),
            "-b:v".to_string(),
            video_rate,
        ]);
        append_pass_args(&mut pass2, settings.encoder, 2, &token);
        append_audio_args(&mut pass2, settings.audio_mode, meta.has_audio);
        append_faststart_if_mp4(&mut pass2, &abs_output);
        pass2.push(output_str);

        Ok(EncodePlan {
            passes: vec![
                PassSpec {
                    pass_index: 1,
                    total_passes: 2,
                    args: pass1,
                    work_dir: Some(temp_dir.clone()),
                },
                PassSpec {
                    pass_index: 2,
                    total_passes: 2,
                    args: pass2,
                    work_dir: Some(temp_dir),
                },
            ],
            output_path: abs_output,
            video_kbps: Some(video_kbps),
            cleanup_files,
        })
    } else {
        let mut args = Vec::with_capacity(26);
        push_base_args(&mut args, &input_str, scale_filter.as_deref(), trim);
        args.push("-c:v".to_string());
        args.push(settings.encoder.codec_arg().to_string());

        if settings.encoder.is_nvenc() {
            let bufsize = format!("{}k", video_kbps.saturating_mul(2));
            args.extend([
                "-rc".to_string(),
                "vbr".to_string(),
                "-b:v".to_string(),
                video_rate.clone(),
                "-maxrate".to_string(),
                video_rate,
                "-bufsize".to_string(),
                bufsize,
            ]);
        } else {
            args.push("-b:v".to_string());
            args.push(video_rate);
        }

        append_audio_args(&mut args, settings.audio_mode, meta.has_audio);
        append_faststart_if_mp4(&mut args, &abs_output);
        args.push(output_str);

        Ok(EncodePlan {
            passes: vec![PassSpec {
                pass_index: 1,
                total_passes: 1,
                args,
                work_dir: None,
            }],
            output_path: abs_output,
            video_kbps: Some(video_kbps),
            cleanup_files: Vec::new(),
        })
    }
}

/// Formats an ffmpeg command line for human-readable display/copying.
pub fn format_command_for_display(program: &str, args: &[String]) -> String {
    let mut out = String::with_capacity(program.len() + args.len() * 12);
    out.push_str(program);
    for arg in args {
        out.push(' ');
        if arg.is_empty()
            || arg
                .chars()
                .any(|c| c.is_whitespace() || matches!(c, '"' | '\'' | '(' | ')' | ';'))
        {
            out.push('"');
            for ch in arg.chars() {
                if ch == '"' {
                    out.push('\\');
                }
                out.push(ch);
            }
            out.push('"');
        } else {
            out.push_str(arg);
        }
    }
    out
}

/// Parsed snapshot emitted on each `progress=continue|end` line from `-progress pipe:1`.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct ProgressSnapshot {
    pub out_time_secs: f64,
    pub fps: Option<f64>,
    pub speed: Option<f64>,
    pub ended: bool,
}

/// Incremental parser for `ffmpeg -progress pipe:1` output lines.
#[derive(Debug, Default)]
pub struct ProgressParser {
    out_time_secs: f64,
    fps: Option<f64>,
    speed: Option<f64>,
}

impl ProgressParser {
    pub fn push_line(&mut self, line: &str) -> Option<ProgressSnapshot> {
        let (key, val) = line.trim().split_once('=')?;
        let val = val.trim();

        match key {
            "out_time_us" | "out_time_ms" => {
                // ffmpeg writes microseconds in both `out_time_us` and `out_time_ms`.
                if let Ok(us) = val.parse::<i64>()
                    && us >= 0
                {
                    self.out_time_secs = us as f64 / 1_000_000.0;
                }
            }
            "out_time" => {
                if let Some(secs) = parse_hms_time(val) {
                    self.out_time_secs = secs;
                }
            }
            "fps" => {
                if let Ok(fps) = val.parse::<f64>()
                    && fps.is_finite()
                    && fps >= 0.0
                {
                    self.fps = Some(fps);
                }
            }
            "speed" => {
                let cleaned = val.trim_end_matches('x').trim();
                if let Ok(speed) = cleaned.parse::<f64>()
                    && speed.is_finite()
                    && speed > 0.0
                {
                    self.speed = Some(speed);
                }
            }
            "progress" => {
                return Some(ProgressSnapshot {
                    out_time_secs: self.out_time_secs,
                    fps: self.fps,
                    speed: self.speed,
                    ended: val == "end",
                });
            }
            _ => {}
        }
        None
    }
}

fn parse_hms_time(s: &str) -> Option<f64> {
    let mut parts = s.split(':');
    let h = parts.next()?.trim().parse::<f64>().ok()?;
    let m = parts.next()?.trim().parse::<f64>().ok()?;
    let sec = parts.next()?.trim().parse::<f64>().ok()?;
    if parts.next().is_some() {
        return None;
    }
    let total = h * 3600.0 + m * 60.0 + sec;
    if total.is_finite() && total >= 0.0 {
        Some(total)
    } else {
        None
    }
}

#[derive(Debug, Clone)]
pub struct EncodeJob {
    pub queue_index: usize,
    pub input_path: PathBuf,
    pub metadata: VideoMetadata,
    pub trim: Trim,
}

#[derive(Debug, Clone)]
pub enum EncoderEvent {
    FileStarted {
        queue_index: usize,
        batch_pos: usize,
        batch_total: usize,
        file_name: String,
        output_path: PathBuf,
    },
    PassStarted {
        pass_index: u8,
        total_passes: u8,
        command_display: String,
    },
    Progress {
        overall_fraction: f32,
        pass_index: u8,
        total_passes: u8,
        fps: Option<f64>,
        speed: Option<f64>,
        eta_secs: Option<f64>,
    },
    StderrLine(String),
    FileCompleted {
        queue_index: usize,
        output_path: PathBuf,
        output_size_bytes: u64,
    },
    FileFailed {
        queue_index: usize,
        error: String,
    },
    BatchFinished {
        completed: usize,
        failed: usize,
        cancelled: bool,
    },
}

/// Handle to a running background encode batch; cancels and joins on `Drop`.
pub struct EncodeHandle {
    pub rx: mpsc::Receiver<EncoderEvent>,
    cancel: Arc<AtomicBool>,
    worker: Option<JoinHandle<()>>,
}

impl EncodeHandle {
    pub fn cancel(&self) {
        self.cancel.store(true, Ordering::Relaxed);
    }

    /// Signals cancellation and waits for the worker thread to kill/reap ffmpeg and clean up.
    pub fn shutdown(&mut self) {
        self.cancel.store(true, Ordering::Relaxed);
        if let Some(worker) = self.worker.take() {
            let _ = worker.join();
        }
    }
}

impl Drop for EncodeHandle {
    fn drop(&mut self) {
        self.shutdown();
    }
}

enum PipeMsg {
    Stdout(String),
    Stderr(String),
    StdoutClosed,
    StderrClosed,
}

fn cleanup_paths(paths: &[PathBuf]) {
    for path in paths {
        let _ = std::fs::remove_file(path);
    }
}

fn handle_pipe_msg(
    msg: PipeMsg,
    pass: &PassSpec,
    duration_secs: f64,
    parser: &mut ProgressParser,
    stdout_open: &mut bool,
    stderr_open: &mut bool,
    last_stderr_lines: &mut VecDeque<String>,
    tx: &mpsc::Sender<EncoderEvent>,
    repaint: &(dyn Fn() + Send + Sync),
) {
    match msg {
        PipeMsg::Stdout(line) => {
            if let Some(snap) = parser.push_line(&line) {
                let pass_frac = if snap.ended {
                    1.0
                } else if duration_secs > 0.0 {
                    (snap.out_time_secs / duration_secs).clamp(0.0, 0.999) as f32
                } else {
                    0.0
                };
                let overall_fraction =
                    compute_overall_progress(pass.pass_index, pass.total_passes, pass_frac);
                let eta_secs = if snap.ended {
                    Some(0.0)
                } else {
                    estimate_eta_secs(duration_secs, snap.out_time_secs, snap.speed)
                };
                let _ = tx.send(EncoderEvent::Progress {
                    overall_fraction,
                    pass_index: pass.pass_index,
                    total_passes: pass.total_passes,
                    fps: snap.fps,
                    speed: snap.speed,
                    eta_secs,
                });
                repaint();
            }
        }
        PipeMsg::Stderr(line) => {
            let line = truncate_line(line, MAX_LINE_BYTES);
            if !line.trim().is_empty() {
                if last_stderr_lines.len() >= MAX_STDERR_TAIL_LINES {
                    last_stderr_lines.pop_front();
                }
                last_stderr_lines.push_back(line.clone());
            }
            let _ = tx.send(EncoderEvent::StderrLine(line));
            repaint();
        }
        PipeMsg::StdoutClosed => *stdout_open = false,
        PipeMsg::StderrClosed => *stderr_open = false,
    }
}

fn spawn_pipe_reader<R: std::io::Read + Send + 'static>(
    stream: R,
    tx: mpsc::Sender<PipeMsg>,
    is_stderr: bool,
) -> JoinHandle<()> {
    thread::spawn(move || {
        let reader = BufReader::new(stream);
        for line in reader.lines().map_while(Result::ok) {
            let msg = if is_stderr {
                PipeMsg::Stderr(line)
            } else {
                PipeMsg::Stdout(line)
            };
            if tx.send(msg).is_err() {
                break;
            }
        }
        let closed = if is_stderr {
            PipeMsg::StderrClosed
        } else {
            PipeMsg::StdoutClosed
        };
        let _ = tx.send(closed);
    })
}

fn run_single_pass(
    ffmpeg_path: &Path,
    pass: &PassSpec,
    duration_secs: f64,
    cancel: &AtomicBool,
    tx: &mpsc::Sender<EncoderEvent>,
    repaint: &(dyn Fn() + Send + Sync),
) -> Result<bool> {
    let ffmpeg_display = ffmpeg_path.to_string_lossy();
    let command_display = format_command_for_display(&ffmpeg_display, &pass.args);
    let _ = tx.send(EncoderEvent::PassStarted {
        pass_index: pass.pass_index,
        total_passes: pass.total_passes,
        command_display,
    });
    repaint();

    if cancel.load(Ordering::Relaxed) {
        return Ok(true);
    }

    let mut command = prepare_command(ffmpeg_path);
    command
        .args(&pass.args)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    if let Some(ref dir) = pass.work_dir {
        command.current_dir(dir);
    }

    let child = command
        .spawn()
        .with_context(|| format!("Failed to start ffmpeg ('{}')", ffmpeg_path.display()))?;
    let mut guard = ChildGuard::new(child);

    let stdout = guard
        .take_stdout()
        .ok_or_else(|| anyhow!("Missing stdout pipe"))?;
    let stderr = guard
        .take_stderr()
        .ok_or_else(|| anyhow!("Missing stderr pipe"))?;

    let (pipe_tx, pipe_rx) = mpsc::channel::<PipeMsg>();
    let stdout_handle = spawn_pipe_reader(stdout, pipe_tx.clone(), false);
    let stderr_handle = spawn_pipe_reader(stderr, pipe_tx, true);

    let mut parser = ProgressParser::default();
    let mut stdout_open = true;
    let mut stderr_open = true;
    let mut last_stderr_lines: VecDeque<String> = VecDeque::with_capacity(MAX_STDERR_TAIL_LINES);
    let mut cancelled = false;
    let mut exit_status: Option<ExitStatus> = None;

    loop {
        if cancel.load(Ordering::Relaxed) && !cancelled {
            cancelled = true;
            guard.kill();
        }

        while let Ok(msg) = pipe_rx.try_recv() {
            handle_pipe_msg(
                msg,
                pass,
                duration_secs,
                &mut parser,
                &mut stdout_open,
                &mut stderr_open,
                &mut last_stderr_lines,
                tx,
                repaint,
            );
        }

        if exit_status.is_none() {
            match guard.try_wait() {
                Ok(Some(status)) => exit_status = Some(status),
                Ok(None) => {}
                Err(e) => {
                    guard.kill();
                    drop(guard);
                    let _ = stdout_handle.join();
                    let _ = stderr_handle.join();
                    return Err(anyhow!("Error waiting for ffmpeg: {e}"));
                }
            }
        }

        if exit_status.is_some() && ((!stdout_open && !stderr_open) || cancelled) {
            break;
        }

        match pipe_rx.recv_timeout(POLL_TIMEOUT) {
            Ok(msg) => handle_pipe_msg(
                msg,
                pass,
                duration_secs,
                &mut parser,
                &mut stdout_open,
                &mut stderr_open,
                &mut last_stderr_lines,
                tx,
                repaint,
            ),
            Err(mpsc::RecvTimeoutError::Timeout) => {}
            Err(mpsc::RecvTimeoutError::Disconnected) => break,
        }
    }

    let status = match exit_status {
        Some(s) => s,
        None => {
            if cancelled {
                guard.kill();
            }
            guard.wait().context("Failed waiting for ffmpeg exit")?
        }
    };
    drop(guard);

    let _ = stdout_handle.join();
    let _ = stderr_handle.join();

    if cancelled || cancel.load(Ordering::Relaxed) {
        return Ok(true);
    }

    if !status.success() {
        let mut msg = format!("ffmpeg exited with status {status}");
        for line in &last_stderr_lines {
            msg.push('\n');
            msg.push_str(line);
        }
        bail!("{msg}");
    }

    Ok(false)
}

/// Only allow FFmpeg and cancellation cleanup to touch a newly reserved file.
fn reserve_output(plan: &mut EncodePlan) -> Result<()> {
    let base = &plan.output_path;
    let stem = base
        .file_stem()
        .and_then(|s| s.to_str())
        .context("Invalid output name")?;
    let ext = base
        .extension()
        .and_then(|s| s.to_str())
        .context("Invalid extension")?;
    for n in 0..10000 {
        let path = if n == 0 {
            base.clone()
        } else {
            base.with_file_name(format!("{stem}_{n}.{ext}"))
        };
        let name = path.to_str().context("Invalid output path")?;
        match std::fs::File::create_new(&path) {
            Ok(_) => {
                *plan.passes.last_mut().unwrap().args.last_mut().unwrap() = name.to_owned();
                plan.output_path = path;
                return Ok(());
            }
            Err(err) if err.kind() == std::io::ErrorKind::AlreadyExists => continue,
            Err(err) => return Err(err.into()),
        }
    }
    bail!("No free output name for {}", base.display())
}

/// Spawns a background thread that encodes a batch of videos sequentially
/// using the explicit `ffmpeg_path`.
pub fn spawn_encode_batch(
    jobs: Vec<EncodeJob>,
    settings: EncodeSettings,
    ffmpeg_path: PathBuf,
    repaint: Arc<dyn Fn() + Send + Sync>,
) -> EncodeHandle {
    let (tx, rx) = mpsc::channel();
    let cancel = Arc::new(AtomicBool::new(false));
    let cancel_worker = Arc::clone(&cancel);

    let worker = thread::spawn(move || {
        let batch_total = jobs.len();
        let mut completed = 0usize;
        let mut failed = 0usize;
        let mut was_cancelled = false;

        for (i, job) in jobs.into_iter().enumerate() {
            if cancel_worker.load(Ordering::Relaxed) {
                was_cancelled = true;
                break;
            }

            let file_name = job
                .input_path
                .file_name()
                .map(|n| n.to_string_lossy().into_owned())
                .unwrap_or_else(|| job.input_path.display().to_string());

            let mut plan =
                match build_encode_plan(&job.input_path, &job.metadata, &settings, job.trim) {
                    Ok(p) => p,
                    Err(err) => {
                        failed += 1;
                        let _ = tx.send(EncoderEvent::FileFailed {
                            queue_index: job.queue_index,
                            error: err.to_string(),
                        });
                        repaint();
                        continue;
                    }
                };

            if let Some(parent) = plan.output_path.parent()
                && let Err(err) = std::fs::create_dir_all(parent)
            {
                failed += 1;
                let _ = tx.send(EncoderEvent::FileFailed {
                    queue_index: job.queue_index,
                    error: format!(
                        "Could not create output folder '{}': {err}",
                        parent.display()
                    ),
                });
                repaint();
                continue;
            }

            if let Err(err) = reserve_output(&mut plan) {
                failed += 1;
                let _ = tx.send(EncoderEvent::FileFailed {
                    queue_index: job.queue_index,
                    error: format!("Cannot reserve output: {err}"),
                });
                repaint();
                continue;
            }

            let _ = tx.send(EncoderEvent::FileStarted {
                queue_index: job.queue_index,
                batch_pos: i + 1,
                batch_total,
                file_name,
                output_path: plan.output_path.clone(),
            });
            let _ = tx.send(EncoderEvent::StderrLine(format!(
                "Target video bitrate: {}",
                plan.video_kbps
                    .map(|k| format!("{k} kbps"))
                    .unwrap_or_else(|| "stream copy".to_string())
            )));
            repaint();

            let mut file_error: Option<String> = None;
            let mut file_cancelled = false;

            for pass in &plan.passes {
                match run_single_pass(
                    &ffmpeg_path,
                    pass,
                    job.trim.seconds(),
                    &cancel_worker,
                    &tx,
                    repaint.as_ref(),
                ) {
                    Ok(true) => {
                        file_cancelled = true;
                        break;
                    }
                    Ok(false) => {}
                    Err(err) => {
                        file_error = Some(err.to_string());
                        break;
                    }
                }
            }

            cleanup_paths(&plan.cleanup_files);

            if file_cancelled {
                was_cancelled = true;
                let _ = std::fs::remove_file(&plan.output_path);
                break;
            } else if let Some(error) = file_error {
                failed += 1;
                let _ = std::fs::remove_file(&plan.output_path);
                let _ = tx.send(EncoderEvent::FileFailed {
                    queue_index: job.queue_index,
                    error,
                });
                repaint();
            } else {
                completed += 1;
                let output_size_bytes = std::fs::metadata(&plan.output_path)
                    .map(|m| m.len())
                    .unwrap_or(0);
                let _ = tx.send(EncoderEvent::FileCompleted {
                    queue_index: job.queue_index,
                    output_path: plan.output_path,
                    output_size_bytes,
                });
                repaint();
            }
        }

        let _ = tx.send(EncoderEvent::BatchFinished {
            completed,
            failed,
            cancelled: was_cancelled,
        });
        repaint();
    });

    EncodeHandle {
        rx,
        cancel,
        worker: Some(worker),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample_meta() -> VideoMetadata {
        VideoMetadata {
            duration_secs: 60.0,
            width: Some(1920),
            height: Some(1080),
            video_codec: "h264".to_string(),
            file_size_bytes: 50 * 1024 * 1024,
            audio_codec: Some("aac".to_string()),
            audio_bitrate_kbps: Some(192.0),
            has_audio: true,
        }
    }

    #[test]
    fn percentage_is_resolved_per_job_before_encoding() {
        let settings = EncodeSettings {
            method: Method::Percentage,
            percent: 40,
            size_mb: "bad".into(),
            ..Default::default()
        };
        let mut meta = sample_meta();
        let trim = Trim::full(30.0);
        for mb in [50, 100] {
            meta.file_size_bytes = mb * 1024 * 1024;
            let expected = calculate_bitrate(mb as f64 / 5.0, 30.0, 128.0).unwrap();
            let plan = build_encode_plan(Path::new("clip.mp4"), &meta, &settings, trim).unwrap();
            assert_eq!(plan.video_kbps, Some(expected.video_kbps_rounded));
        }
    }

    #[test]
    fn trimmed_rate_and_range_match_across_passes() {
        let trim = Trim {
            start_ms: 1234,
            end_ms: 11234,
        };
        for encoder in Encoder::ALL {
            let settings = EncodeSettings {
                encoder,
                size_mb: "1".into(),
                ..Default::default()
            };
            let plan =
                build_encode_plan(Path::new("clip.mp4"), &sample_meta(), &settings, trim).unwrap();
            assert_eq!(plan.video_kbps, (!encoder.is_rewrap()).then_some(656));
            for pass in plan.passes {
                assert!(
                    pass.args
                        .windows(3)
                        .any(|w| w == ["-ss", "00:00:01.234", "-i"])
                );
                assert!(pass.args.windows(2).any(|w| w == ["-t", "00:00:10.000"]));
            }
        }
    }

    fn jobs(dir: &Path) -> Vec<EncodeJob> {
        (0..2)
            .map(|queue_index| EncodeJob {
                queue_index,
                input_path: dir.join(format!("clip{queue_index}.mp4")),
                metadata: sample_meta(),
                trim: Trim::full(60.0),
            })
            .collect()
    }

    #[test]
    fn batch_continues_after_failure_and_preserves_existing_source() {
        let dir = std::env::temp_dir().join(make_unique_pass_token());
        std::fs::create_dir(&dir).unwrap();
        let source = dir.join("clip0_compressed.mp4");
        std::fs::write(&source, b"source").unwrap();
        let handle = spawn_encode_batch(
            jobs(&dir),
            Default::default(),
            dir.join("missing-encoder"),
            Arc::new(|| {}),
        );
        let mut order = Vec::new();
        for event in handle.rx.iter() {
            match event {
                EncoderEvent::FileStarted {
                    queue_index,
                    output_path,
                    ..
                } => {
                    if queue_index == 0 {
                        assert_eq!(output_path, dir.join("clip0_compressed_1.mp4"));
                    }
                    order.push((queue_index, true));
                }
                EncoderEvent::FileFailed { queue_index, .. } => order.push((queue_index, false)),
                _ => {}
            }
        }
        assert_eq!(order, [(0, true), (0, false), (1, true), (1, false)]);
        assert_eq!(std::fs::read(&source).unwrap(), b"source");
        std::fs::remove_file(source).unwrap();
        std::fs::remove_dir(dir).unwrap();
    }

    #[test]
    fn cancelling_active_file_stops_the_batch() {
        let dir = std::env::temp_dir().join(make_unique_pass_token());
        let gate = Arc::new(std::sync::Barrier::new(2));
        let worker_gate = gate.clone();
        let first = AtomicBool::new(true);
        let handle = spawn_encode_batch(
            jobs(&dir),
            Default::default(),
            dir.join("missing-encoder"),
            Arc::new(move || {
                if first.swap(false, Ordering::Relaxed) {
                    worker_gate.wait();
                }
            }),
        );
        let started = handle.rx.recv().unwrap();
        handle.cancel();
        gate.wait();
        assert!(matches!(
            started,
            EncoderEvent::FileStarted { queue_index: 0, .. }
        ));
        let events: Vec<_> = handle.rx.iter().collect();
        assert!(
            !events
                .iter()
                .any(|e| matches!(e, EncoderEvent::FileStarted { .. }))
        );
        assert!(matches!(
            events.last(),
            Some(EncoderEvent::BatchFinished {
                cancelled: true,
                failed: 0,
                ..
            })
        ));
        std::fs::remove_dir(dir).unwrap();
    }

    #[test]
    #[ignore = "requires ffmpeg and ffprobe in ffmpeg-bin"]
    fn real_trim_previews_and_two_pass_batch() {
        let tool = to_absolute(Path::new("ffmpeg-bin/ffmpeg.exe"));
        let probe = to_absolute(Path::new("ffmpeg-bin/ffprobe.exe"));
        let dir = std::env::temp_dir().join(make_unique_pass_token());
        std::fs::create_dir(&dir).unwrap();
        let mut batch = jobs(&dir);
        let input = batch[1].input_path.clone();
        assert!(
            prepare_command(&tool)
                .args([
                    "-v",
                    "error",
                    "-f",
                    "lavfi",
                    "-i",
                    "testsrc2=size=320x180:rate=25:duration=3",
                    "-c:v",
                    "libx264"
                ])
                .arg(&input)
                .status()
                .unwrap()
                .success()
        );
        batch[1].metadata = probe_video(&input, &probe).unwrap();
        batch[1].trim = Trim {
            start_ms: 1000,
            end_ms: 3000,
        };
        assert_ne!(
            preview(&tool, &input, 1000, false).unwrap(),
            preview(&tool, &input, 3000, true).unwrap()
        );
        let settings = EncodeSettings {
            size_mb: "1".into(),
            ..Default::default()
        };
        let handle = spawn_encode_batch(batch, settings, tool, Arc::new(|| {}));
        let events: Vec<_> = handle.rx.iter().collect();
        assert!(
            matches!(
                events.last(),
                Some(EncoderEvent::BatchFinished {
                    completed: 1,
                    failed: 1,
                    cancelled: false
                })
            ),
            "{events:?}"
        );
        let output = dir.join("clip1_compressed.mp4");
        let meta = probe_video(&output, &probe).unwrap();
        assert!((meta.duration_secs - 2.0).abs() < 0.05);
        std::fs::remove_file(input).unwrap();
        std::fs::remove_file(output).unwrap();
        std::fs::remove_dir(dir).unwrap();
    }

    #[test]
    fn parses_ffprobe_json_accurately() {
        let json = r#"{
            "streams": [
                { "codec_type": "video", "codec_name": "hevc", "width": 1920, "height": 1080 },
                { "codec_type": "audio", "codec_name": "aac", "bit_rate": "128000" }
            ],
            "format": { "duration": "125.5", "size": "20971520" }
        }"#;
        let meta = parse_ffprobe_json(json, 0).expect("valid ffprobe json");
        assert!((meta.duration_secs - 125.5).abs() < 1e-6);
        assert_eq!(meta.width, Some(1920));
        assert_eq!(meta.height, Some(1080));
        assert_eq!(meta.video_codec, "hevc");
        assert_eq!(meta.file_size_bytes, 20_971_520);
        assert_eq!(meta.audio_bitrate_kbps, Some(128.0));
        assert!(meta.has_audio);
    }

    #[test]
    fn rejects_audio_only_file() {
        let json = r#"{
            "streams": [
                { "codec_type": "audio", "codec_name": "mp3", "bit_rate": "128000" }
            ],
            "format": { "duration": "180.0", "size": "2880000" }
        }"#;
        let err = parse_ffprobe_json(json, 0).unwrap_err();
        assert!(err.to_string().contains("no video stream"));
    }

    #[test]
    fn builds_nvenc_vbr_command_without_two_pass() {
        let settings = EncodeSettings {
            encoder: Encoder::H264Nvenc,
            method: Method::Size,
            size_mb: "10".into(),
            percent: 50,
            two_pass: true,
            audio_mode: AudioMode::Kbps128,
            resolution: Resolution::P720,
            output_dir: None,
        };
        let plan = build_encode_plan(
            Path::new("input.mp4"),
            &sample_meta(),
            &settings,
            Trim::full(60.0),
        )
        .expect("plan");
        assert_eq!(plan.passes.len(), 1);
        let args = &plan.passes[0].args;
        assert!(args.windows(2).any(|w| w == ["-c:v", "h264_nvenc"]));
        assert!(args.windows(2).any(|w| w == ["-rc", "vbr"]));
        assert!(args.contains(&"-maxrate".to_string()));
        assert!(args.contains(&"-bufsize".to_string()));
        assert!(args.windows(2).any(|w| w == ["-vf", "scale=-2:720"]));
    }

    #[test]
    fn builds_x264_two_pass_command() {
        let settings = EncodeSettings {
            encoder: Encoder::H264X264,
            method: Method::Size,
            size_mb: "10".into(),
            percent: 50,
            two_pass: true,
            audio_mode: AudioMode::Kbps128,
            resolution: Resolution::Original,
            output_dir: None,
        };
        let plan = build_encode_plan(
            Path::new("input.mp4"),
            &sample_meta(),
            &settings,
            Trim::full(60.0),
        )
        .expect("plan");
        assert_eq!(plan.passes.len(), 2);
        assert!(plan.passes[0].args.windows(2).any(|w| w == ["-pass", "1"]));
        assert!(plan.passes[0].args.contains(&"-an".to_string()));
        assert!(plan.passes[1].args.windows(2).any(|w| w == ["-pass", "2"]));
        assert!(plan.passes[1].args.windows(2).any(|w| w == ["-c:a", "aac"]));
    }

    #[test]
    fn builds_x265_two_pass_command() {
        let settings = EncodeSettings {
            encoder: Encoder::H265X265,
            method: Method::Size,
            size_mb: "10".into(),
            percent: 50,
            two_pass: true,
            audio_mode: AudioMode::Mute,
            resolution: Resolution::Original,
            output_dir: None,
        };
        let plan = build_encode_plan(
            Path::new("input.mp4"),
            &sample_meta(),
            &settings,
            Trim::full(60.0),
        )
        .expect("plan");
        assert_eq!(plan.passes.len(), 2);
        assert!(
            plan.passes[0]
                .args
                .iter()
                .any(|a| a.starts_with("pass=1:stats="))
        );
        assert!(
            plan.passes[1]
                .args
                .iter()
                .any(|a| a.starts_with("pass=2:stats="))
        );
        assert!(plan.passes[1].args.contains(&"-an".to_string()));
    }

    #[test]
    fn builds_rewrap_command() {
        let settings = EncodeSettings {
            encoder: Encoder::Rewrap,
            ..EncodeSettings::default()
        };
        let plan = build_encode_plan(
            Path::new("clip.mkv"),
            &sample_meta(),
            &settings,
            Trim::full(60.0),
        )
        .expect("plan");
        assert_eq!(plan.passes.len(), 1);
        assert!(plan.passes[0].args.windows(2).any(|w| w == ["-c", "copy"]));
        assert!(
            plan.output_path
                .to_string_lossy()
                .ends_with("clip_compressed.mkv")
        );
    }

    #[test]
    fn parses_progress_pipe_output() {
        let mut parser = ProgressParser::default();
        assert!(parser.push_line("frame=120").is_none());
        assert!(parser.push_line("fps=60.5").is_none());
        assert!(parser.push_line("out_time_us=15000000").is_none());
        assert!(parser.push_line("speed=2.50x").is_none());
        let snap = parser.push_line("progress=continue").expect("snapshot");
        assert!((snap.out_time_secs - 15.0).abs() < 1e-6);
        assert_eq!(snap.fps, Some(60.5));
        assert_eq!(snap.speed, Some(2.5));
        assert!(!snap.ended);
    }

    #[test]
    fn skips_upscaling_when_source_is_smaller() {
        assert_eq!(Resolution::P1080.scale_filter(Some(720)), None);
        assert_eq!(
            Resolution::P480.scale_filter(Some(1080)).as_deref(),
            Some("scale=-2:480")
        );
        assert_eq!(
            Resolution::P720.scale_filter(None).as_deref(),
            Some("scale=-2:'min(720,ih)'")
        );
    }

    #[test]
    fn truncates_long_utf8_lines_safely() {
        let s = "é".repeat(20);
        let out = truncate_line(s, 10);
        assert!(out.ends_with("..."));
        assert!(out.len() <= 13);
    }
}
