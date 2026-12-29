# Pakat

A desktop video compressor for Windows. Choose a target file size or percentage, preview and trim your videos, then compress the queue. Pakat ships as an installer with FFmpeg included.

<img width="1920" height="1080" alt="image" src="https://github.com/user-attachments/assets/49804456-07f1-4517-b48a-35d6d8679fef" />

<!-- Add your screenshot at assets/pakat-screenshot.png, then replace the line above with:
![Pakat showing the video queue, preview and compression settings](assets/pakat-screenshot.png)
-->

## Features

- Choose a percentage of each source or a fixed size per output. Pakat subtracts audio bitrate and reserves 5% of the remaining bitrate for overhead. It warns below 100 kbps and rejects targets that leave less than 1 kbps for video. Actual output size can vary.
- Arrange videos in one queue with thumbnails, metadata, individual trims, status and progress. Preview frames stay in memory. A missing preview does not prevent encoding.
- Watch pass progress, FPS, speed and ETA. Cancelling or closing the window stops the queue and removes partial output and temporary pass logs.
- Use the resizable three-column workspace: queue on the left, large video preview and trim timeline in the middle, and file details, settings and live size/bitrate/savings estimates on the right. The window starts at 1280 × 800 with a 1024 × 600 minimum. Options stays at the top right; Compress and Cancel stay below the scrolling inspector.
- Save a separate copy by default, or confirm **Overwrite original** to replace each source only after its staged output passes verification.

## Download and install

Get **`pakat-v0.1.0-windows-x64.exe`** from the [Releases](https://github.com/risu4784/pakat/releases) page and run it. Pakat is distributed as a Windows x64 installer only. FFmpeg and ffprobe are included; no separate encoder installation is needed.

The installer installs Pakat for your account in `%LOCALAPPDATA%\Programs\Pakat`, adds a Start Menu shortcut and offers an optional desktop shortcut. It does not require administrator access. Launch Pakat from the Start Menu after installation.

The accompanying `pakat-v0.1.0-windows-x64.exe.sha256` file contains the installer's SHA-256 hash. To check your download in PowerShell:

```powershell
Get-FileHash ./pakat-v0.1.0-windows-x64.exe -Algorithm SHA256
Get-Content ./pakat-v0.1.0-windows-x64.exe.sha256
```

The hashes should match, ignoring letter case. The installer is unsigned, so Windows SmartScreen may show a warning.

To update, close Pakat and run the newer installer from the release page. Uninstall through Windows Installed apps. Uninstall removes Pakat's installed files and cache/settings while preserving videos, compressed outputs and saved logs.

## First Run

On first launch, the bundled Windows release unpacks `ffmpeg.exe` and `ffprobe.exe` in the background (showing **Preparing encoder...**) to:

```text
%LOCALAPPDATA%\Pakat\ffmpeg\<content-hash>\
```

Each extracted binary is SHA-256 verified before use. Future launches reuse the cached copy after verifying its hash and automatically re-extract if a file is missing or corrupted.

A green dot means the encoder is ready. Hover over it for FFmpeg/ffprobe status and the results of actual H.264, H.265 and AV1 NVENC hardware checks. Preparation and errors have visible labels. AV1 is offered only after a successful hardware encode probe; a compiled-in encoder alone is insufficient.

- **Windows SmartScreen:** Because the installer is unsigned, Windows SmartScreen may show a warning on first run. If you trust the download, choose **More info** -> **Run anyway**.
- **Removing the cache:** Delete the `%LOCALAPPDATA%\Pakat\ffmpeg\` folder when Pakat is closed. It will be recreated if you run the bundled executable again.

## Usage

On startup, choose **Open file...** on the left or drop one or more video files into the box on the right. The workspace behind it uses a light Kawase blur. **Cancel** or **Esc** opens the empty workspace. **Preferences** and **About** are at the bottom left; a cached newer release adds a **View update** notice above Cancel. Update checks remain manual in Options > Updates.

1. Drag videos into the left queue or choose **+ Add Videos...**. Each row shows a thumbnail, file name, local date modified, length and status. Select a row for its full details on the right. Unreadable and audio-only files show **Failed** and are skipped.
2. Select a row to edit its trim and compression settings. Use **↑**, **↓**, **×** (hover for tooltips) or **Clear** to organize the queue before encoding. Impossible moves are disabled. The inspector shows friendly container names such as MP4 instead of FFmpeg's format aliases.
3. Click the preview to play or pause. **Mute** below the preview affects playback only. The line and dot mark the playhead. The clock shows elapsed time in the trim and the trimmed duration. Hover over the clock for the source time.
4. Drag either handle to inspect a cut, or enter **Start** and **End** in `HH:MM:SS.mmm`; kept duration appears with these controls. With no text field focused, press **Space** to play or pause, **I** or `[` to set Start, and **O** or `]` to set End at the playhead. After frame indexing finishes, **← / →** steps through actual source-frame timestamps, including variable-frame-rate video. Pakat keeps at least 1 ms between the handles. **Reset trim** restores the full range. Changing selection or closing Pakat stops playback.
5. Compression settings on the right apply to the **selected video**. **Apply to all** copies them to every queued video, preserving individual trims; new videos inherit the current settings. Output folder and overwrite controls apply to the **whole queue**. **Browse...** sets one output folder. By default, each output goes beside its source as `<name>_compressed` (MP4 for compression). Existing names get a numbered suffix; Pakat never replaces an existing file in copy mode, including one created while encoding.
6. Check the selected file’s live estimated size, bitrate and savings, and the video count and estimated total above **Compress**. Estimates use the rounded video bitrate sent to FFmpeg, the audio bitrate and kept duration, including the same conservative container allowance used to budget video bitrate. The queue total adds those estimates. For lossless rewrap, it uses the fraction of the source duration kept. Sizes display two decimals; actual encoded sizes and container overhead can vary.
7. Click **Compress** once probing finishes and all trims are valid. Pakat processes every successfully probed row in order, including previously completed rows. Only encoding and completed rows show progress bars. An encoding failure leaves the rest running. **Cancel** stops the active job and cancels remaining jobs. Completed outputs stay on disk. Open **FFmpeg Command & Log** for details or to copy generated commands.
8. The slim bottom bar shows overall queue progress, percentage, remaining time and elapsed time. Progress weights each clip by its trimmed duration and includes both encoding passes. **When done** defaults to **Nothing**. Choose **Quit Pakat** to close only after every queue entry succeeds and file operations finish. A failed, unreadable or cancelled entry keeps the app open.
9. **Open output folder** reveals the most recently completed output's folder. The preview gets more room when the log drawer is collapsed. Expand **FFmpeg Command & Log** and choose **Copy command** to copy generated commands.

Frame indexing runs in the background and is cancelled on selection changes or encoding. It has a 60-second / two-million-frame limit; if indexing cannot finish, Pakat explains why stepping is unavailable and keeps ordinary preview/trim controls usable. Time fields retain millisecond precision.

### Test a sample

Move the playhead and choose **Test 5 seconds** to encode up to five seconds from there, stopping at the trim end. The sample uses the selected video's codec, resolution, frame rate, audio and full-job video bitrate, including in fixed-size mode. It always saves a separate temporary copy and never replaces an original, changes the queue's status or triggers **Quit Pakat**. **Cancel** also stops a sample. Choose **Play sample** to inspect it with your system player. Samples are cleaned up when replaced by another test or when Pakat closes.

### Overwriting originals

**Overwrite original** starts unchecked. Checking it disables the output folder picker and keeps each source’s exact name, extension and folder. Pakat blocks incompatible codec/container or audio choices with an explanation.

Before encoding, confirm the warning: replacing originals cannot be undone, and trimmed parts will be lost. Pakat encodes to a unique temporary file in the source folder, flushes it, verifies its streams and duration with ffprobe, and checks that the original has not changed since probing before replacing it. An output larger than the original is rejected with an explanation; the original stays untouched. Encoding, verification, cancellation or replacement failure also preserves the current original and removes the temporary output. Files are committed individually: cancelling later does not restore originals already replaced successfully.

### Compression settings

- **Compression method** applies separately to each clip. The UI uses MB for binary MiB (1,048,576 bytes), converted to decimal kbps for FFmpeg.
  - **Percentage** shows, for example, **50% of original** and takes 1–99% of the trimmed portion's share of the original size. For example, 50% of a 100.00 MB video trimmed to half its duration targets 25.00 MB. The selected target appears below the slider; the estimated encoded size appears under **Estimated output**.
  - **Size (MB)** starts at 25. Enter a positive whole number using digits only. Each output keeps that target even when trimmed. A warning appears beside the input and on each affected row below 100 kbps of video. Increase the target or shorten the trim to improve quality. Correct invalid or unencodable targets before compressing.
- **Encoder** offers H.264 or H.265 on CPU (x264 or x265, two passes by default) or NVIDIA NVENC (one-pass VBR, requires a compatible GPU and driver).
- **AV1 (NVIDIA NVENC)** appears only when the hardware test succeeds. Container compatibility is checked before overwriting originals.
- **Frame rate** offers Original, 60 or 30 fps. Explicit rates can duplicate or drop frames; Original leaves timing unchanged. Lossless rewrap ignores this setting.
- **Presets** keep the selected encoder and set these compression values. Manual compression edits switch the preset to Custom.

  | Preset | Target | Audio | Resolution | Frame rate | CPU passes |
  | --- | --- | --- | --- | --- | --- |
  | High Quality | 75% of original's kept share | 160 kbps | Original | Original | 2 |
  | Balanced | 50% of original's kept share | 128 kbps | Original | Original | 2 |
  | Small File | 25% of original's kept share | 96 kbps | At most 720p | 30 fps | 2 |
  | Custom | Your values | Your value | Your value | Your value | Your value |

- A resolution/frame-rate warning supplements the existing 100 kbps warning. It is a heuristic based on bits per pixel per frame; motion and codec also affect quality. Unknown source frame rate uses 30 fps for this warning.
- **Rewrap (Lossless copy)** copies streams without re-encoding. It ignores target size, audio and resolution settings. Clean cuts require keyframes, so the actual cut can differ from the preview.
- **Audio** offers AAC at 96, 128 or 160 kbps, Copy or Mute. Copy reserves the probed source audio bitrate; when unavailable, an explicit note explains the 128 kbps estimate. Mute and silent sources reserve no audio. **Resolution** keeps the original or downscales to 1080p, 720p or 480p without upscaling.

## Options

Open **Options** in the top-right corner.

- **General** saves **System**, **Light** or **Dark** between launches. System follows the operating system. Windows stores this choice in `%LOCALAPPDATA%\Pakat\theme`.
- **About** contains the app version, FFmpeg build details and license information.
- **Updates** checks GitHub when you choose **Check for updates**. Review the latest version and release notes, then use the release-page link to download a newer installer. Close Pakat before running the installer. Automatic installation is disabled in v0.1.0.

Preview decoding adapts to the display size, capped at 1280 x 720 without upscaling. Frame indexing has a 60-second / two-million-frame limit; playback and ordinary trim controls remain usable if indexing cannot finish. Update checks respect a minimum 15-minute cooldown and GitHub rate limits.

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

### Build the Windows installer

Install Inno Setup 6 and use a Windows x64 MSVC Rust toolchain. From the repository root, run:

```powershell
./scripts/build-installer.ps1
```

For a compiler installed elsewhere, pass `-Compiler 'C:/path/to/ISCC.exe'`. The script verifies the pinned FFmpeg archive, builds the application with `bundled-ffmpeg`, packages it and generates the installer checksum.

For version 0.1.0, the outputs are:

```text
target/installer/pakat-v0.1.0-windows-x64.exe
target/installer/pakat-v0.1.0-windows-x64.exe.sha256
```

`target/release/pakat.exe` is the internal application binary, not a release download. A plain `cargo build --release` uses system FFmpeg and is intended for development.

The default tests cover output naming and collisions, overwrite success, verification/cancellation failures, changed sources, Windows replacement locks, weighted overall progress and whole-queue success. With the Windows tools in `ffmpeg-bin/`, a default audio device and rustc on PATH, run `cargo test -- --ignored` to exercise video and audio decoding, playback cancellation, previews, real overwrite success and verification failure, and a two-pass trim on synthetic media. The Windows restart test uses disposable executables in a temporary directory. Check embedded-tool compilation with `cargo check --features bundled-ffmpeg`.

### Publishing a release

See [RELEASING.md](RELEASING.md) for the installer-only policy, naming convention, verification and manual publishing steps. The current tag is **v0.1.0**. Ready-to-copy release text is in [RELEASE_NOTES.md](RELEASE_NOTES.md).

Installer names follow `<app>-v<version>-<os>-<arch>.<ext>`, for example `pakat-v0.1.0-windows-x64.exe`. Attach the installer and its SHA-256 sidecar to GitHub Releases.

## Third-Party Licenses

The bundled Windows release includes static **FFmpeg** binaries (`ffmpeg.exe` and `ffprobe.exe`) compiled with GPL components (`--enable-gpl --enable-version3`, including `libx264` and `libx265`).

- **In-app notice** — Open **Options → About** to view the FFmpeg version, configure flags, corresponding source link and full embedded GPL license text.
- **Pinned FFmpeg release:** [GyanD/codexffmpeg 9.1 essentials build](https://github.com/GyanD/codexffmpeg/releases/download/9.1/ffmpeg-9.1-essentials_build.zip)
- **Corresponding FFmpeg source:** [FFmpeg commit 74e4393595](https://github.com/FFmpeg/FFmpeg/commit/74e4393595)
