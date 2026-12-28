# Pakat

A lightweight desktop video compressor built in Rust (`eframe`/`egui`) for hitting a target file size, shipped on Windows as a single self-contained executable with FFmpeg embedded.

## Features

- Choose a percentage of each source or a fixed size per output. Pakat subtracts audio bitrate and reserves 5% of the remaining bitrate for overhead. It warns below 100 kbps and rejects targets that leave less than 1 kbps for video. Actual output size can vary.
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

A green dot means the encoder is ready. Hover over it to see **Bundled encoder ready** or **System encoder ready**. Preparation and errors have visible labels.

- **Windows SmartScreen:** Because `pakat.exe` is unsigned, Windows SmartScreen may show a warning on first run. If you trust the download, choose **More info** -> **Run anyway**.
- **Removing the cache:** Delete the `%LOCALAPPDATA%\Pakat\ffmpeg\` folder when Pakat is closed. It will be recreated if you run the bundled executable again.

## Usage

1. Drag videos into the window or choose **+ Add Videos...**. Each row shows duration, dimensions, codec, size and audio details once probing finishes. Unreadable and audio-only files show **Failed** and are skipped.
2. Select a row to edit its trim. Use **Up**, **Down**, **Remove** or **Clear** to organize the queue before encoding.
3. Use **Play** and **Pause** to preview the selected range with source audio. Drag either handle on the timeline to pause and inspect that cut, or enter **Start** and **End** in `HH:MM:SS.mmm`. The handles and times stay in sync. For a ten-second clip starting at five seconds, enter `00:00:05.000` and `00:00:15.000`. **Reset trim** restores the full range. Changing selection or closing Pakat stops playback.
4. Choose the shared settings below. **Browse...** sets one output folder. By default, each output goes beside its source with a `_compressed` suffix. Existing names get a numbered suffix so sources and previous outputs are preserved.
5. Click **Compress** once probing finishes and all trims are valid. Pakat processes every successfully probed row in order, including previously completed rows. An encoding failure leaves the rest running. **Cancel** stops the active job and cancels remaining jobs. Completed outputs stay on disk. Open **FFmpeg Command & Log** for details or to copy generated commands.

### Shared compression settings

- **Compression method** applies separately to each clip. The UI uses MB for binary MiB (1,048,576 bytes).
  - **Percentage** takes 1–99% of the original size, scaled by the fraction of time kept. For example, 50% of a 100 MB video trimmed to half its duration targets 25 MB. The slider shows the selected clip’s estimate.
  - **Size (MB)** starts at 25. Enter a positive whole number using digits only or choose 8, 25, 50 or 100 MB. An inline message explains invalid entries and targets that are too small or too large. Correct these before compressing.
- **Encoder** offers H.264 or H.265 on CPU (x264 or x265, two passes by default) or NVIDIA NVENC (one-pass VBR, requires a compatible GPU and driver).
- **Rewrap (Lossless copy)** copies streams without re-encoding. It ignores target size, audio and resolution settings. Clean cuts require keyframes, so the actual cut can differ from the preview.
- **Audio** offers AAC at 96, 128 or 160 kbps, Copy or Mute. **Resolution** keeps the original or downscales to 1080p, 720p or 480p without upscaling.

## Options

Open **Options** in the top-right corner.

- **General** saves **System**, **Light** or **Dark** between launches. System follows the operating system. Windows stores this choice in `%LOCALAPPDATA%\Pakat\theme`.
- **About** contains the app version, FFmpeg build details and license information.
- **Updates** checks GitHub only when you click **Check for updates**. Review the version and release notes or visit [Pakat releases](https://github.com/risu4784/pakat/releases). On Windows, choose **Update now** and confirm **Install and restart**. Restarting clears the queue. Installation is disabled during encoding.

The executable’s folder must be writable. Pakat downloads over HTTPS, checks the published size and SHA-256, and keeps the old executable until the new window starts. If verification or startup fails, Pakat shows the error and keeps the previous version. If Windows blocks restoration, the message gives the backup location.

## Building from Source

### Prerequisites

- Rust toolchain (stable, MSVC target on Windows)
- A C/C++ build toolchain for native dependencies. Linux builds also need ALSA development headers for playback.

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

With the Windows tools in `ffmpeg-bin/`, a default audio device and rustc on PATH, run `cargo test -- --ignored` to exercise video and audio decoding, playback cancellation, previews, failure recovery and a two-pass trim on synthetic media. The Windows restart test uses disposable executables in a temporary directory.

### Publishing an update

Match the stable release tag (for example, `v1.2.3`) to the package version in `Cargo.toml`. Upload `pakat.exe` to that GitHub release. Pakat uses the release asset’s SHA-256 digest. If absent, publish a `pakat.exe.sha256` asset containing the 64 hex digits, optionally followed by the filename. Missing or invalid hashes block installation. To create the checksum file in PowerShell, run the following after the release build.

```powershell
(Get-FileHash target/release/pakat.exe -Algorithm SHA256).Hash | Set-Content -Encoding ascii target/release/pakat.exe.sha256
```

## Third-Party Licenses

The bundled Windows release includes static **FFmpeg** binaries (`ffmpeg.exe` and `ffprobe.exe`) compiled with GPL components (`--enable-gpl --enable-version3`, including `libx264` and `libx265`).

- **In-app notice** — Open **Options → About** to view the FFmpeg version, configure flags, corresponding source link and full embedded GPL license text.
- **Pinned FFmpeg release:** [GyanD/codexffmpeg 9.1 essentials build](https://github.com/GyanD/codexffmpeg/releases/download/9.1/ffmpeg-9.1-essentials_build.zip)
- **Corresponding FFmpeg source:** [FFmpeg commit 74e4393595](https://github.com/FFmpeg/FFmpeg/commit/74e4393595)
