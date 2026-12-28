# Rust Encoder — Specification

## Overview
A lightweight desktop video compressor written in Rust (`eframe`/`egui`), inspired by Shutter Encoder and FreeConvert's target-file-size workflow. Windows release builds ship as a single self-contained `.exe` with static GPL `ffmpeg` and `ffprobe` embedded inside (zstd-compressed) so users do not need to install anything or edit `PATH`. Normal development builds (`cargo check` / `cargo test`) use system `PATH` without requiring the FFmpeg binaries.

## Architecture
- `README.md` — End-user and developer documentation (download, first-run extraction & SmartScreen note, usage, building from source, and third-party FFmpeg GPL licensing).
- `build.rs` — When the `bundled-ffmpeg` feature is enabled, locates `ffmpeg.exe`, `ffprobe.exe`, and `LICENSE` in `FFMPEG_BUNDLE_DIR` (default `ffmpeg-bin/`), compresses both executables with zstd, computes SHA-256 hashes (plus a combined content hash), captures `ffmpeg -version` metadata, and writes generated constants into `OUT_DIR`. No-op without `bundled-ffmpeg`.
- `src/main.rs` — Window configuration (`eframe::NativeOptions`, drag-and-drop enabled, release `windows_subsystem = "windows"`).
- `src/app.rs` — `egui` UI, file queue, drag-and-drop handling, settings controls, live progress UI, bounded log drawer, async tool check / `"Preparing encoder..."` extraction state with Retry, About & FFmpeg GPL licensing panel, and safe shutdown (`Drop`).
- `src/ffmpeg.rs` — Tool lookup (extracted full paths when bundled, `PATH` otherwise), `ffprobe` JSON metadata parsing, encode command builder, `ChildGuard` process lifecycle wrapper, concurrent stdout/stderr pipe readers, progress parser (`-progress pipe:1`), `EncodeHandle` cancellation/joining, and temp passlog cleanup.
- `src/ffmpeg_bundle.rs` — Embedded bundle metadata (`include_bytes!` / `include_str!` under `bundled-ffmpeg`), SHA-256 verification, atomic temp-file decompression and rename into `%LOCALAPPDATA%\RustEncoder\ffmpeg\<content-hash>\`, cache reuse/corruption recovery, and unit tests.
- `src/calc.rs` — Target-file-size bitrate math, ETA estimation, multi-pass progress calculation, input validation, and formatting helpers.
- `scripts/build-windows.ps1` — Downloads a pinned, versioned static win64 GPL FFmpeg build (GyanD `9.1` essentials: `libx264`, `libx265`, `h264_nvenc`, `hevc_nvenc`), verifies its SHA-256, extracts binaries + `LICENSE` into `ffmpeg-bin/` (gitignored), checks required encoders, and runs `cargo build --release --features bundled-ffmpeg`.

## Core Features
1. **Input & Queue:** Multi-file drag-and-drop overlay and native file picker (`rfd`). Files added while the bundled encoder is still preparing wait cleanly and probe automatically once ready. Audio-only and unreadable files are rejected cleanly during probe.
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
7. **Startup & Bundled Extraction:**
   - Without `bundled-ffmpeg`: `ffmpeg`/`ffprobe` `PATH` lookup runs off the UI thread; missing dependencies display a warning banner with a Re-check button.
   - With `bundled-ffmpeg`: extracts zstd-compressed `ffmpeg.exe` and `ffprobe.exe` off the UI thread to `%LOCALAPPDATA%\RustEncoder\ffmpeg\<content-hash>\` while showing a `"Preparing encoder..."` state.
   - Writes to a unique temporary file in the target folder, streams zstd decompression while computing SHA-256, flushes/syncs, verifies the hash, then renames into place so interrupted runs or concurrent instances cannot leave a corrupt binary.
   - Existing cached binaries are SHA-256 verified before reuse and re-extracted automatically on mismatch.
   - Extraction errors display in the UI with a **Retry** button.
   - Bundled builds execute only the extracted full paths and never fall back to `PATH`.
8. **About & Licensing Panel:** Accessible from the header **About** button. Displays FFmpeg build mode, version, configure flags, link to the corresponding FFmpeg source code (with copy button), and FFmpeg's full GPL license text (embedded from the downloaded archive in bundled builds).

## Safety & Optimization
- **Process Safety:** `ChildGuard` guarantees `kill()` + `wait()` on early returns/panics; `EncodeHandle::drop` guarantees clean shutdown when the window closes.
- **Bounded Memory:** `stderr_log` capped at 500 lines (`VecDeque`), `commands_log` capped at 50 entries, stderr tail capped at 12 lines, and individual lines truncated at 1,024 UTF-8-safe bytes.
- **Lean Render Loop:** Zero per-frame `Vec` allocation for drag-and-drop checks; metadata summary strings and filename are cached per queue item.
- **Minimal Binary:** `eframe` enables only needed features (`accesskit`, `clipboard`, `default_fonts`, `glow`, `links`, `wayland`, `x11`); `[profile.release]` enables `opt-level = "z"`, `lto = true`, `codegen-units = 1`, `strip = true`, and `panic = "abort"`. Bundled FFmpeg binaries are compressed with zstd level 19 before embedding.
- **Windows Polish:** `CREATE_NO_WINDOW` prevents console window flashes when invoking `ffmpeg`/`ffprobe`.
- **No Committed Binaries / No Runtime Downloads:** `ffmpeg-bin/` is gitignored; binaries are fetched and hash-verified at build time by `scripts/build-windows.ps1`.

## Verification
- Development checks (no FFmpeg binaries required): `cargo check` and `cargo test` (includes extraction, reuse, corrupted-cache recovery, hash-mismatch cleanup, invalid zstd, and concurrent extraction tests).
- Self-contained Windows release build: `powershell -ExecutionPolicy Bypass -File scripts/build-windows.ps1`.
