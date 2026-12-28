use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::{
    Arc,
    atomic::{AtomicBool, Ordering},
    mpsc,
};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use anyhow::{Context, Result, bail};
use eframe::egui;
use rodio::{OutputStreamBuilder, Sink, buffer::SamplesBuffer};

use crate::calc::{Trim, timestamp};
use crate::ffmpeg::{ChildGuard, PREVIEW_SIZE, prepare_command, preview_filter};

const FPS: u64 = 25;
const FRAME_MS: u64 = 1000 / FPS;
const RATE: u32 = 48000;
const AUDIO_BYTES: usize = RATE as usize * 2 * 4 / FPS as usize;
const VIDEO_BYTES: usize = PREVIEW_SIZE[0] * PREVIEW_SIZE[1] * 3;
const POLL: Duration = Duration::from_millis(5);

// The supervisor can kill the decoder even when the pipe reader is blocked in read().
struct Decoder {
    child: Option<ChildGuard>,
    packets: Option<mpsc::Receiver<Vec<u8>>>,
    reader: Option<JoinHandle<()>>,
}

impl Decoder {
    fn open(tool: &Path, path: &Path, trim: Trim, audio: bool) -> Result<Self> {
        let mut cmd = prepare_command(tool);
        cmd.args([
            "-nostdin",
            "-v",
            "error",
            "-ss",
            &timestamp(trim.start_ms),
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
                &format!("fps={FPS}:start_time=0,{}", preview_filter()),
                "-pix_fmt",
                "rgb24",
                "-f",
                "rawvideo",
            ]);
            VIDEO_BYTES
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
}

struct Session {
    stop: Arc<AtomicBool>,
    frames: mpsc::Receiver<Frame>,
    worker: JoinHandle<Result<()>>,
}

#[derive(Default)]
pub struct Player {
    session: Option<Session>,
    pub texture: Option<egui::TextureHandle>,
    pub position: u64,
    pub at_end: bool,
    pub error: Option<String>,
}

impl Player {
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
        let (tx, frames) = mpsc::sync_channel(1);
        let stop = Arc::new(AtomicBool::new(false));
        let cancel = stop.clone();
        let worker = thread::spawn(move || {
            let result = stream(&tool, &path, trim, audio, &cancel, |frame| {
                let _ = tx.try_send(frame);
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
        if let Ok(frame) = s.frames.try_recv()
            && self.playing()
        {
            self.position = frame.ms;
            let image = egui::ColorImage::from_rgb(PREVIEW_SIZE, &frame.rgb);
            if let Some(texture) = &mut self.texture {
                texture.set(image, Default::default());
            } else {
                self.texture = Some(ctx.load_texture("playback", image, Default::default()));
            }
        }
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
    stop: &AtomicBool,
    mut show: impl FnMut(Frame),
) -> Result<()> {
    let video = Decoder::open(tool, path, trim, false)?;
    let sound = audio
        .then(|| Decoder::open(tool, path, trim, true))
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
            pending.push_back(Frame { ms, rgb });
            ms += FRAME_MS;
        }
        if pending.is_empty() {
            if !started {
                bail!("No video frames available.");
            }
            break;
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
        stream(
            &tool,
            &path,
            Trim::full(0.8),
            true,
            &AtomicBool::new(false),
            |frame| times.push(frame.ms),
        )
        .unwrap();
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
        let audio = Decoder::open(&tool, &path, trim, true).unwrap();
        let packet = audio.next(&stop).unwrap();
        assert_eq!(packet.len(), AUDIO_BYTES);
        assert!(packet.iter().any(|b| *b != 0));
        drop(audio);
        let mut frames = vec![];
        stream(&tool, &path, trim, false, &stop, |frame| {
            frames.push(frame);
            if frames.len() == 3 {
                stop.store(true, Ordering::Relaxed);
            }
        })
        .unwrap();
        assert_eq!(frames.len(), 3);
        assert_eq!(frames[0].ms, 500);
        assert_eq!(frames[2].ms, 580);
        assert_ne!(frames[0].rgb, frames[2].rgb);
        std::fs::remove_file(path).unwrap();
    }
}
