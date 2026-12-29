use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::{
    Arc, Mutex,
    atomic::{AtomicBool, Ordering},
    mpsc,
};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use anyhow::{Context, Result, bail};
use eframe::egui;
use rodio::{OutputStreamBuilder, Sink, buffer::SamplesBuffer};

use crate::calc::{Trim, timestamp};
use crate::ffmpeg::{ChildGuard, PREVIEW_SIZE, prepare_command, preview_filter_sized};

const FPS: u64 = 25;
const FRAME_MS: u64 = 1000 / FPS;
const RATE: u32 = 48000;
const AUDIO_BYTES: usize = RATE as usize * 2 * 4 / FPS as usize;
const POLL: Duration = Duration::from_millis(5);

// Quantize requests to avoid decoder churn while respecting physical pixel density.
pub fn preview_size(rect: egui::Vec2, scale: f32, source: [u32; 2]) -> [usize; 2] {
    let source = [source[0].max(1) as f32, source[1].max(1) as f32];
    let width = ((rect.x * scale).ceil() / 64.0).ceil() * 64.0;
    let height = ((rect.y * scale).ceil() / 36.0).ceil() * 36.0;
    let ratio = (width / 16.0)
        .min(height / 9.0)
        .min(1280.0 / 16.0)
        .min(720.0 / 9.0)
        .min(source[0] / 16.0)
        .min(source[1] / 9.0);
    [
        (ratio * 16.0).floor().max(1.0) as usize,
        (ratio * 9.0).floor().max(1.0) as usize,
    ]
}

// The supervisor can kill the decoder even when the pipe reader is blocked in read().
struct Decoder {
    child: Option<ChildGuard>,
    packets: Option<mpsc::Receiver<Vec<u8>>>,
    reader: Option<JoinHandle<()>>,
}

impl Decoder {
    fn open(tool: &Path, path: &Path, trim: Trim, audio: bool, size: [usize; 2]) -> Result<Self> {
        let mut cmd = prepare_command(tool);
        cmd.args([
            "-nostdin",
            "-v",
            "error",
            "-ss",
            &timestamp(trim.start_ms),
            "-protocol_whitelist",
            "file,pipe",
            "-i",
        ])
        .arg(path)
        .args(["-t", &timestamp(trim.end_ms - trim.start_ms), "-sn", "-dn"]);
        let bytes = if audio {
            cmd.args([
                "-map",
                "0:a:0",
                "-vn",
                "-af",
                "aresample=async=1:first_pts=0",
                "-ac",
                "2",
                "-ar",
                &RATE.to_string(),
                "-f",
                "f32le",
            ]);
            AUDIO_BYTES
        } else {
            cmd.args([
                "-map",
                "0:v:0",
                "-an",
                "-vf",
                &format!("fps={FPS}:start_time=0,{}", preview_filter_sized(size)),
                "-pix_fmt",
                "rgb24",
                "-f",
                "rawvideo",
            ]);
            size[0] * size[1] * 3
        };
        let mut child = ChildGuard::new(
            cmd.arg("pipe:1")
                .stderr(Stdio::null())
                .stdout(Stdio::piped())
                .spawn()?,
        );
        let mut pipe = child.take_stdout().context("Missing preview pipe")?;
        let (tx, rx) = mpsc::sync_channel(4);
        let reader = thread::spawn(move || {
            loop {
                let mut data = Vec::with_capacity(bytes);
                if (&mut pipe)
                    .take(bytes as u64)
                    .read_to_end(&mut data)
                    .is_err()
                    || data.is_empty()
                    || (!audio && data.len() != bytes)
                    || tx.send(data).is_err()
                {
                    break;
                }
            }
        });
        Ok(Self {
            child: Some(child),
            packets: Some(rx),
            reader: Some(reader),
        })
    }

    fn next(&self, stop: &AtomicBool) -> Option<Vec<u8>> {
        while !stop.load(Ordering::Relaxed) {
            match self.packets.as_ref()?.recv_timeout(POLL) {
                Ok(data) => return Some(data),
                Err(mpsc::RecvTimeoutError::Disconnected) => break,
                Err(mpsc::RecvTimeoutError::Timeout) => (),
            }
        }
        None
    }
}

impl Drop for Decoder {
    fn drop(&mut self) {
        self.packets.take();
        self.child.take();
        if let Some(reader) = self.reader.take() {
            let _ = reader.join();
        }
    }
}

pub struct Frame {
    pub ms: u64,
    pub rgb: Vec<u8>,
    pub size: [usize; 2],
}

// A delayed UI must resume at the current playback position, rather than show
// the oldest frame queued before a native window move/resize. Memory stays bounded.
#[derive(Default)]
struct LatestFrame(Mutex<Option<Frame>>);

impl LatestFrame {
    fn publish(&self, frame: Frame) {
        *self.0.lock().unwrap() = Some(frame);
    }

    fn take(&self) -> Option<Frame> {
        self.0.lock().unwrap().take()
    }
}

struct Session {
    stop: Arc<AtomicBool>,
    frames: Arc<LatestFrame>,
    worker: JoinHandle<Result<()>>,
}

#[derive(Default)]
pub struct Player {
    session: Option<Session>,
    muted: Arc<AtomicBool>,
    pub texture: Option<egui::TextureHandle>,
    pub position: u64,
    pub at_end: bool,
    pub error: Option<String>,
    pub decode_size: [usize; 2],
    size_changed: Option<Instant>,
    pub still_requested: Option<(u64, bool, [usize; 2])>,
    last_rgb: Vec<u8>,
}

impl Player {
    pub fn set_preview_size(&mut self, rect: egui::Vec2, pixels_per_point: f32, source: [u32; 2]) {
        let size = preview_size(rect, pixels_per_point, source);
        if self.decode_size != size {
            self.decode_size = size;
            self.size_changed = Some(Instant::now());
        }
    }

    pub fn needs_still(&self) -> bool {
        !self.playing()
            && self.decode_size[0] > 0
            && self.still_requested != Some((self.position, self.at_end, self.decode_size))
            && self
                .size_changed
                .is_none_or(|t| t.elapsed() >= Duration::from_millis(200))
    }

    pub fn upload(&mut self, ctx: &egui::Context, size: [usize; 2], rgb: Vec<u8>) {
        if self
            .texture
            .as_ref()
            .is_some_and(|t| t.resolution() == size)
            && self.last_rgb == rgb
        {
            return;
        }
        let image = egui::ColorImage::from_rgb(size, &rgb);
        if let Some(texture) = &mut self.texture {
            texture.set(image, Default::default());
        } else {
            self.texture = Some(ctx.load_texture("source preview", image, Default::default()));
        }
        self.last_rgb = rgb;
    }

    pub fn muted(&self) -> bool {
        self.muted.load(Ordering::Relaxed)
    }

    pub fn set_muted(&self, muted: bool) {
        self.muted.store(muted, Ordering::Relaxed);
    }

    pub fn playing(&self) -> bool {
        self.session
            .as_ref()
            .is_some_and(|s| !s.stop.load(Ordering::Relaxed))
    }

    pub fn pause(&self) {
        if let Some(s) = &self.session {
            s.stop.store(true, Ordering::Relaxed);
        }
    }

    pub fn seek(&mut self, position: u64, at_end: bool) {
        self.pause();
        self.texture = None;
        self.last_rgb.clear();
        self.still_requested = None;
        self.error = None;
        self.position = position;
        self.at_end = at_end;
    }

    pub fn play(
        &mut self,
        ctx: egui::Context,
        tool: PathBuf,
        path: PathBuf,
        mut trim: Trim,
        audio: bool,
    ) {
        if self.session.is_some() {
            return;
        }
        if (trim.start_ms..trim.end_ms).contains(&self.position) {
            trim.start_ms = self.position;
        }
        self.seek(trim.start_ms, false);
        let frames = Arc::new(LatestFrame::default());
        let latest = frames.clone();
        let stop = Arc::new(AtomicBool::new(false));
        let cancel = stop.clone();
        let muted = self.muted.clone();
        let size = if self.decode_size[0] > 0 {
            self.decode_size
        } else {
            PREVIEW_SIZE
        };
        let worker = thread::spawn(move || {
            let result = stream(&tool, &path, trim, audio, size, &cancel, &muted, |frame| {
                latest.publish(frame);
                ctx.request_repaint();
            });
            ctx.request_repaint();
            result
        });
        self.session = Some(Session {
            stop,
            frames,
            worker,
        });
    }

    pub fn poll(&mut self, ctx: &egui::Context, end: u64) {
        let Some(s) = &self.session else { return };
        if let Some(frame) = s.frames.take()
            && self.playing()
        {
            self.position = frame.ms;
            self.upload(ctx, frame.size, frame.rgb);
        }
        let s = self.session.as_ref().unwrap();
        if s.worker.is_finished() {
            let s = self.session.take().unwrap();
            let result = s.worker.join();
            if !s.stop.load(Ordering::Relaxed) {
                match result {
                    Ok(Ok(())) => self.seek(end, true),
                    Ok(Err(err)) => self.error = Some(format!("Preview failed. {err:#}")),
                    Err(_) => self.error = Some("Preview worker stopped.".into()),
                }
            }
        } else {
            ctx.request_repaint_after(Duration::from_millis(30));
        }
    }
}

impl Drop for Player {
    fn drop(&mut self) {
        self.pause();
        if let Some(s) = self.session.take() {
            let _ = s.worker.join();
        }
    }
}

fn stream(
    tool: &Path,
    path: &Path,
    trim: Trim,
    audio: bool,
    size: [usize; 2],
    stop: &AtomicBool,
    muted: &AtomicBool,
    mut show: impl FnMut(Frame),
) -> Result<()> {
    let video = Decoder::open(tool, path, trim, false, size)?;
    let sound = audio
        .then(|| Decoder::open(tool, path, trim, true, size))
        .transpose()?;
    let output = audio
        .then(OutputStreamBuilder::open_default_stream)
        .transpose()
        .context("Cannot open audio output")?;
    let sink = output.as_ref().map(|out| Sink::connect_new(out.mixer()));
    let mut pending = std::collections::VecDeque::new();
    let mut ms = trim.start_ms;
    let mut clock = Instant::now();
    let mut started = false;
    let mut eof = false;
    // Queue the same 40 ms spans on both sides. Use audio consumption as the
    // master clock, and a monotonic deadline for clips without audio.
    while !stop.load(Ordering::Relaxed) {
        while !eof && pending.len() < 4 && ms < trim.end_ms {
            let Some(rgb) = video.next(stop) else {
                eof = true;
                break;
            };
            if let (Some(decoder), Some(sink)) = (&sound, &sink) {
                if !started {
                    sink.pause();
                }
                let data = decoder.next(stop).unwrap_or_default();
                let mut samples: Vec<_> = data
                    .as_chunks::<4>()
                    .0
                    .iter()
                    .copied()
                    .map(f32::from_le_bytes)
                    .collect();
                samples.resize(AUDIO_BYTES / 4, 0.0);
                sink.append(SamplesBuffer::new(2, RATE, samples));
            }
            pending.push_back(Frame { ms, rgb, size });
            ms += FRAME_MS;
        }
        if pending.is_empty() {
            if !started {
                bail!("No video frames available.");
            }
            break;
        }
        // Keep consuming audio while muted so toggling never changes the playback clock.
        if let Some(sink) = &sink {
            sink.set_volume(if muted.load(Ordering::Relaxed) {
                0.0
            } else {
                1.0
            });
        }
        if !started {
            clock = Instant::now();
            if let Some(sink) = &sink {
                sink.play();
            }
            started = true;
        }
        show(pending.pop_front().unwrap());
        clock += Duration::from_millis(FRAME_MS);
        let deadline = Instant::now() + Duration::from_secs(2);
        while !stop.load(Ordering::Relaxed)
            && sink
                .as_ref()
                .map_or_else(|| Instant::now() < clock, |s| s.len() > pending.len())
        {
            if Instant::now() > deadline {
                bail!("Audio output stopped responding.");
            }
            thread::sleep(POLL);
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn delayed_preview_consumer_gets_latest_frame_without_a_backlog() {
        let frames = Arc::new(LatestFrame::default());
        let producer = frames.clone();
        thread::spawn(move || {
            // Simulate the UI being occupied while playback keeps advancing.
            for ms in (0..400).step_by(40) {
                producer.publish(Frame {
                    ms,
                    rgb: vec![ms as u8; 3],
                    size: [1, 1],
                });
            }
        })
        .join()
        .unwrap();

        let current = frames.take().unwrap();
        assert_eq!(current.ms, 360);
        assert_eq!(current.rgb, vec![360_u64 as u8; 3]);
        assert!(frames.take().is_none());

        frames.publish(Frame {
            ms: 400,
            rgb: vec![7; 3],
            size: [1, 1],
        });
        assert_eq!(frames.take().unwrap().ms, 400);
    }

    #[test]
    fn preview_resolution_caps_physical_pixels_and_never_upscales() {
        assert_eq!(
            preview_size(egui::vec2(640.0, 360.0), 2.0, [3840, 2160]),
            [1280, 720]
        );
        assert_eq!(
            preview_size(egui::vec2(640.0, 360.0), 2.0, [320, 180]),
            [320, 180]
        );
        let size = preview_size(egui::vec2(640.0, 360.0), 2.0, [1080, 1920]);
        assert!(size[0] <= 1080 && size[1] <= 720);
    }

    #[test]
    #[ignore = "requires ffmpeg-bin/ffmpeg.exe and a default audio device"]
    fn real_silent_audio_output_and_video_clock() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("silent.mp4");
        let tool = Path::new("ffmpeg-bin/ffmpeg.exe").canonicalize().unwrap();
        assert!(
            prepare_command(&tool)
                .args([
                    "-v",
                    "error",
                    "-f",
                    "lavfi",
                    "-i",
                    "testsrc2=size=320x180:rate=25:duration=1",
                    "-f",
                    "lavfi",
                    "-i",
                    "anullsrc=r=48000:cl=stereo:d=1",
                    "-c:v",
                    "libx264",
                    "-c:a",
                    "aac"
                ])
                .arg(&path)
                .status()
                .unwrap()
                .success()
        );
        let start = Instant::now();
        let mut times = Vec::new();
        let player = Player::default();
        player.set_muted(true);
        stream(
            &tool,
            &path,
            Trim::full(0.8),
            true,
            PREVIEW_SIZE,
            &AtomicBool::new(false),
            &player.muted,
            |frame| {
                times.push(frame.ms);
                if frame.ms == 400 {
                    player.set_muted(false);
                }
            },
        )
        .unwrap();
        assert!(!player.muted());
        assert_eq!(times, (0..800).step_by(40).collect::<Vec<_>>());
        assert!(start.elapsed() >= Duration::from_millis(600));
    }

    #[test]
    #[ignore = "requires ffmpeg-bin/ffmpeg.exe"]
    fn real_playback_pipes_seek_and_stop() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("preview with audio.mp4");
        let tool = Path::new("ffmpeg-bin/ffmpeg.exe").canonicalize().unwrap();
        assert!(
            prepare_command(&tool)
                .args([
                    "-v",
                    "error",
                    "-f",
                    "lavfi",
                    "-i",
                    "testsrc2=size=320x180:rate=25:duration=3",
                    "-f",
                    "lavfi",
                    "-i",
                    "sine=frequency=440:duration=3",
                    "-c:v",
                    "libx264",
                    "-c:a",
                    "aac"
                ])
                .arg(&path)
                .status()
                .unwrap()
                .success()
        );
        let trim = Trim {
            start_ms: 500,
            end_ms: 2500,
        };
        let stop = AtomicBool::new(false);
        let audio = Decoder::open(&tool, &path, trim, true, PREVIEW_SIZE).unwrap();
        let packet = audio.next(&stop).unwrap();
        assert_eq!(packet.len(), AUDIO_BYTES);
        assert!(packet.iter().any(|b| *b != 0));
        drop(audio);
        let mut frames = vec![];
        stream(
            &tool,
            &path,
            trim,
            false,
            PREVIEW_SIZE,
            &stop,
            &AtomicBool::new(false),
            |frame| {
                frames.push(frame);
                if frames.len() == 3 {
                    stop.store(true, Ordering::Relaxed);
                }
            },
        )
        .unwrap();
        assert_eq!(frames.len(), 3);
        assert_eq!(frames[0].ms, 500);
        assert_eq!(frames[2].ms, 580);
        assert_ne!(frames[0].rgb, frames[2].rgb);
        std::fs::remove_file(path).unwrap();
    }
}
