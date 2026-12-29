# Pakat v0.1.0 - Video compression for Windows

Pakat is a desktop video compressor for Windows. Choose a target file size or percentage, preview and trim your videos, then compress the queue with progress and size estimates.

## Highlights

- Queue multiple videos with thumbnails, individual trims and compression settings.
- Preview video and audio, step through source frames and set trim points with the timeline or keyboard.
- Compress with H.264 or H.265 on CPU, or use NVIDIA NVENC on supported hardware. AV1 NVENC appears when its hardware check succeeds.
- Adjust resolution, frame rate and audio, or try a five-second sample before compressing the full video.
- Save separate copies by default. Replacing originals requires confirmation and verifies staged output before replacement.
- Follow queue progress, inspect FFmpeg commands and logs, and cancel active work.
- Use the three-column workspace with System, Light and Dark appearance options and geometric interface icons.

## Download and install

Download **`pakat-v0.1.0-windows-x64.exe`** from the release assets and run it. The installer installs Pakat for your Windows account, adds a Start Menu shortcut and offers an optional desktop shortcut.

FFmpeg and ffprobe are included; no separate encoder installation is needed. On first launch, Pakat prepares and verifies the bundled tools in the background.

The `.exe.sha256` file is provided for checking the installer's SHA-256 hash.

## Before you start

- This release is for Windows x64. NVIDIA acceleration requires compatible hardware and drivers; CPU encoding is also available.
- Target sizes are estimates. Actual output size and quality depend on the source and encoding settings.
- The installer is unsigned, so Windows SmartScreen may show a warning.
- Update checks are manual. To update, close Pakat and run the newer installer from the release page.
