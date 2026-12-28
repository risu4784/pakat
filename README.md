# Pakat

A lightweight desktop video compressor built in Rust (`eframe`/`egui`) for hitting a target file size, shipped on Windows as a single self-contained executable with FFmpeg embedded.

## Features

- Set a target size per output. Pakat uses each trimmed duration, subtracts audio bitrate and reserves 5% of the remaining bitrate for overhead. It warns below 100 kbps and flags targets too small for the audio. Actual output size can vary.
- Arrange videos in one queue with thumbnails, metadata, individual trims, status and progress. Preview frames stay in memory. A missing preview does not prevent encoding.
- Watch pass progress, FPS, speed and ETA. Cancelling or closing the window stops the queue and removes partial output and temporary pass logs.

## Download

Download the single `pakat.exe` from the [Releases](../../releases) page. No other files or FFmpeg installation are needed.

## First Run

On first launch, the bundled Windows release unpacks `ffmpeg.exe` and `ffprobe.exe` in the background (showing **Preparing encoder...**) to:

```text
%LOCALAPPDATA%\Pakat\ffmpeg\<content-hash>\
```

Each extracted binary is SHA-256 verified before use. Future launches reuse the cached copy after verifying its hash and automatically re-extract if a file is missing or corrupted.

- **Windows SmartScreen:** Because `pakat.exe` is unsigned, Windows SmartScreen may show a warning on first run. If you trust the download, choose **More info** -> **Run anyway**.
- **Removing the cache:** Delete the `%LOCALAPPDATA%\Pakat\ffmpeg\` folder (or `%LOCALAPPDATA%\Pakat\`) when Pakat is closed. It will be recreated if you run the bundled executable again.

## Usage

1. Drag videos into the window or choose **+ Add Videos...**. Each row shows duration, dimensions, codec, size and audio details once probing finishes. Unreadable and audio-only files show **Failed** and are skipped.
2. Select a row to edit its trim. Use **Up**, **Down**, **Remove** or **Clear** to organize the queue before encoding.
3. Enter **Start** and **End** in `HH:MM:SS.mmm`. For a ten-second clip starting at five seconds, enter `00:00:05.000` and `00:00:15.000`. Start must precede end and both must fit within the video. Check the two thumbnails or choose **Reset trim** to restore the full range.
4. Choose the shared settings below. **Browse...** sets one output folder. By default, each output goes beside its source with a `_compressed` suffix. Existing names get a numbered suffix so sources and previous outputs are preserved.
5. Click **Compress** once probing finishes and all trims are valid. Pakat processes every successfully probed row in order, including previously completed rows. An encoding failure leaves the rest running. **Cancel** stops the active job and cancels remaining jobs. Completed outputs stay on disk. Open **FFmpeg Command & Log** for details or to copy generated commands.

### Shared compression settings

- **Target size** applies separately to each clip. Enter MB or choose 8, 25, 50 or 100 MB.
- **Encoder** offers H.264 or H.265 on CPU (x264 or x265, two passes by default) or NVIDIA NVENC (one-pass VBR, requires a compatible GPU and driver).
- **Rewrap (Lossless copy)** copies streams without re-encoding. It ignores target size, audio and resolution settings. Clean cuts require keyframes, so the actual cut can differ from the preview.
- **Audio** offers AAC at 96, 128 or 160 kbps, Copy or Mute. **Resolution** keeps the original or downscales to 1080p, 720p or 480p without upscaling.

## Building from Source

### Prerequisites

- Rust toolchain (stable, MSVC target on Windows)

### Using system FFmpeg (development)

Without the `bundled-ffmpeg` feature, Pakat runs `ffmpeg` and `ffprobe` from your system `PATH` and does not require embedded binaries:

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

The resulting executable is written to `target/release/pakat.exe`.

With both Windows tools in `ffmpeg-bin/`, run `cargo test real_trim_previews_and_two_pass_batch -- --ignored` to exercise previews, failure recovery and a two-pass trim on synthetic video.

## Third-Party Licenses

The bundled Windows release includes static **FFmpeg** binaries (`ffmpeg.exe` and `ffprobe.exe`) compiled with GPL components (`--enable-gpl --enable-version3`, including `libx264` and `libx265`).

- **In-app notice:** Open **About** in the top-right corner of the app to view the FFmpeg version, configure flags, corresponding source link, and full embedded GPL license text.
- **Pinned FFmpeg release:** [GyanD/codexffmpeg 9.1 essentials build](https://github.com/GyanD/codexffmpeg/releases/download/9.1/ffmpeg-9.1-essentials_build.zip)
- **Corresponding FFmpeg source:** [FFmpeg commit 74e4393595](https://github.com/FFmpeg/FFmpeg/commit/74e4393595)
