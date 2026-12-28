# Rust Encoder

A lightweight desktop video compressor built in Rust (`eframe`/`egui`) for hitting a target file size, shipped on Windows as a single self-contained executable with FFmpeg embedded.

## Features

- **Target file size workflow:** Enter a size in MB (or pick `8`, `25`, `50`, or `100` MB) and Rust Encoder calculates the video bitrate automatically, reserving 5% container overhead and warning on very low bitrates.
- **Multiple encoders:** `H.264 (CPU x264)` (2-pass default), `H.264 (NVIDIA NVENC)` (1-pass VBR), `H.265 (CPU x265)` (2-pass default), `H.265 (NVIDIA NVENC)` (1-pass VBR), and `Rewrap (Lossless copy)`.
- **Audio & resolution controls:** Audio modes `96k`, `128k`, `160k`, `Copy`, and `Mute`; resolution downscaling to `Original`, `1080p`, `720p`, or `480p` (never upscales).
- **Batch queue & metadata preview:** Drag and drop multiple videos or use **+ Add Videos...**; `ffprobe` inspects duration, resolution, video codec, file size, and audio details in the background.
- **Live progress & clean cancellation:** Real-time progress bar with pass, FPS, speed, and ETA. Cancelling or closing the window terminates the active FFmpeg process and removes temporary pass logs and partial outputs.
- **Self-contained Windows build:** No separate FFmpeg install or `PATH` changes required.

## Download

Download the single `rust-encoder.exe` from the [Releases](../../releases) page. No other files or FFmpeg installation are needed.

## First Run

On first launch, the bundled Windows release unpacks `ffmpeg.exe` and `ffprobe.exe` in the background (showing **Preparing encoder...**) to:

```text
%LOCALAPPDATA%\RustEncoder\ffmpeg\<content-hash>\
```

Each extracted binary is SHA-256 verified before use. Future launches reuse the cached copy after verifying its hash and automatically re-extract if a file is missing or corrupted.

- **Windows SmartScreen:** Because `rust-encoder.exe` is unsigned, Windows SmartScreen may show a warning on first run. If you trust the download, choose **More info** -> **Run anyway**.
- **Removing the cache:** Delete the `%LOCALAPPDATA%\RustEncoder\ffmpeg\` folder (or `%LOCALAPPDATA%\RustEncoder\`) when Rust Encoder is closed. It will be recreated if you run the bundled executable again.

## Usage

1. **Add files:** Drag and drop one or more video files into the window, or click **+ Add Videos...**. Audio-only and unreadable files are rejected during probing.
2. **Set target size:** Enter a target file size in MB or click one of the preset buttons (`8 MB`, `25 MB`, `50 MB`, `100 MB`).
3. **Pick encoder:** Choose CPU `x264`/`x265` (with optional 2-pass encoding enabled by default), NVIDIA `NVENC` (1-pass VBR), or **Rewrap (Lossless copy)**.
   - **Note:** `H.264 (NVIDIA NVENC)` and `H.265 (NVIDIA NVENC)` require a supported NVIDIA GPU and driver.
4. **Choose audio & resolution:** Select the audio mode (`96k`, `128k`, `160k`, `Copy`, `Mute`) and optional downscale resolution (`Original`, `1080p`, `720p`, `480p`).
5. **Output folder (optional):** Leave as default to save next to each input file with a `_compressed` suffix, or click **Browse...** to choose another folder.
6. **Encode:** Click **Compress** (or **Compress N Videos**). You can view or copy the generated FFmpeg command and output log in the **FFmpeg Command & Log** drawer, or click **Cancel** at any time.

## Building from Source

### Prerequisites

- Rust toolchain (stable, MSVC target on Windows)

### Using system FFmpeg (development)

Without the `bundled-ffmpeg` feature, Rust Encoder runs `ffmpeg` and `ffprobe` from your system `PATH` and does not require embedded binaries:

```sh
cargo check
cargo test
cargo build --release
```

### Self-contained Windows release (bundled FFmpeg)

To build the single `.exe` with embedded static GPL `ffmpeg.exe` and `ffprobe.exe`, run [scripts/build-windows.ps1](scripts/build-windows.ps1):

```powershell
powershell -ExecutionPolicy Bypass -File scripts/build-windows.ps1
```

This script downloads a pinned FFmpeg 9.1 win64 GPL static release archive, verifies its SHA-256 checksum, extracts `ffmpeg.exe`, `ffprobe.exe`, and `LICENSE` into `ffmpeg-bin/` (gitignored), confirms `libx264`, `libx265`, `h264_nvenc`, and `hevc_nvenc` are available, and runs:

```sh
cargo build --release --features bundled-ffmpeg
```

The resulting executable is written to `target/release/rust-encoder.exe`.

For details on the architecture and verification, see [SPEC.md](SPEC.md).

## Third-Party Licenses

The bundled Windows release includes static **FFmpeg** binaries (`ffmpeg.exe` and `ffprobe.exe`) compiled with GPL components (`--enable-gpl --enable-version3`, including `libx264` and `libx265`).

- **In-app notice:** Open **About** in the top-right corner of the app to view the FFmpeg version, configure flags, corresponding source link, and full embedded GPL license text.
- **Pinned FFmpeg release:** [GyanD/codexffmpeg 9.1 essentials build](https://github.com/GyanD/codexffmpeg/releases/download/9.1/ffmpeg-9.1-essentials_build.zip)
- **Corresponding FFmpeg source:** [FFmpeg commit 74e4393595](https://github.com/FFmpeg/FFmpeg/commit/74e4393595)
