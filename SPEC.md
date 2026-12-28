# Rust Encoder — Specification

## Overview
A lightweight, cross-platform desktop video compressor written in Rust (`eframe`/`egui`), inspired by Shutter Encoder and FreeConvert's target-file-size workflow. It shells out to system `ffmpeg` and `ffprobe` on background threads so the UI stays responsive.

## Architecture
- `src/main.rs` — Window configuration (`eframe::NativeOptions`, drag-and-drop enabled, release `windows_subsystem = "windows"`).
- `src/app.rs` — `egui` UI, file queue, drag-and-drop handling, settings controls, live progress UI, bounded log drawer, async tool check, and safe shutdown (`Drop`).
- `src/ffmpeg.rs` — `ffmpeg`/`ffprobe` PATH detection, `ffprobe` JSON metadata parsing, encode command builder, `ChildGuard` process lifecycle wrapper, concurrent stdout/stderr pipe readers, progress parser (`-progress pipe:1`), `EncodeHandle` cancellation/joining, and temp passlog cleanup.
- `src/calc.rs` — Target-file-size bitrate math, ETA estimation, multi-pass progress calculation, input validation, and formatting helpers.

## Core Features
1. **Input & Queue:** Multi-file drag-and-drop overlay and native file picker (`rfd`). Audio-only and unreadable files are rejected cleanly during probe.
2. **Metadata Preview:** Background `ffprobe` inspection showing duration, resolution, video codec, file size (MiB), and audio codec/bitrate.
3. **Target File Size Math:**
   - `total_kbps = (target_mb * 8192.0) / duration_secs`
   - `video_kbps = (total_kbps - audio_kbps) * 0.95` (5% container overhead headroom)
   - Floored integer kbps used for encoding; warns below 100 kbps and rejects targets smaller than audio alone.
4. **Encoders:**
   - `H.264 (CPU x264)` (`libx264`, 2-pass default)
   - `H.264 (NVIDIA NVENC)` (`h264_nvenc`, 1-pass VBR: `-rc vbr -b:v <k>k -maxrate <k>k -bufsize <2k>k`)
   - `H.265 (CPU x265)` (`libx265`, 2-pass default via `-x265-params pass=N:stats=<token>.log`)
   - `H.265 (NVIDIA NVENC)` (`hevc_nvenc`, 1-pass VBR)
   - `Rewrap (Lossless copy)` (`-c copy`)
5. **Controls:** Audio (`96k`, `128k`, `160k`, `Copy`, `Mute`), Resolution downscale (`Original`, `1080p`, `720p`, `480p` — never upscales), Output folder picker (defaults to input folder with `_compressed` suffix and avoids overwriting the input file).
6. **Live Progress & Cancellation:** Real-time `-progress pipe:1` parsing (percentage, pass, FPS, speed, ETA). Cancelling or closing the app sets the atomic cancel flag, kills and reaps the active `ffmpeg` child process, joins reader/worker threads, removes temp passlog files, and deletes partial outputs.
7. **Startup Check:** `ffmpeg`/`ffprobe` PATH lookup runs off the main UI thread; missing dependencies display a warning banner with a Re-check button.

## Safety & Optimization
- **Process Safety:** `ChildGuard` guarantees `kill()` + `wait()` on early returns/panics; `EncodeHandle::drop` guarantees clean shutdown when the window closes.
- **Bounded Memory:** `stderr_log` capped at 500 lines (`VecDeque`), `commands_log` capped at 50 entries, stderr tail capped at 12 lines, and individual lines truncated at 1,024 UTF-8-safe bytes.
- **Lean Render Loop:** Zero per-frame `Vec` allocation for drag-and-drop checks; metadata summary strings and filename are cached per queue item.
- **Minimal Binary:** `eframe` omits unused `links` and `system_fonts` features; `[profile.release]` enables `opt-level = "z"`, `lto = true`, `codegen-units = 1`, `strip = true`, and `panic = "abort"`.
- **Windows Polish:** `CREATE_NO_WINDOW` prevents console window flashes when invoking `ffmpeg`/`ffprobe`.

## Verification
Run `cargo test` and `cargo check`.
