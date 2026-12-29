# Pakat

<!-- impeccable:product-schema 1 -->

## Platform

Windows desktop only for now.

Pakat is a native Rust desktop application built with `eframe`/`egui`. The skill's web/iOS/Android/adaptive platform values do not describe this target; preserve the confirmed desktop scope.

## Users

The owner is the primary user. Pakat is a personal video-compression utility; a broader audience has not been established.

## Product Purpose

Compress videos toward a chosen file size or percentage of the source, with an understandable workflow and little setup. The owner has confirmed that simplicity takes priority over advanced controls.

The existing workflow is to add videos, inspect or trim a selected clip, choose compression settings, and compress the queue while following progress.

## Operating Context

- Support Windows desktop only for now; other operating systems are outside the confirmed scope.
- Windows releases are distributed only as installers, named `<app>-v<version>-<os>-<arch>.<ext>` (currently `pakat-v0.1.0-windows-x64.exe`). The installed application embeds FFmpeg and ffprobe and extracts them locally on first use. See RELEASING.md.
- Video probing, previewing, trimming and compression use local files and local encoder processes. Update checks are manual.

## Capabilities and Constraints

Existing behavior is documented in `README.md` and implemented in `src/`:

- Add videos through drag and drop or a native file picker; select, reorder and remove queued videos.
- Inspect metadata, preview playback and edit individual trims.
- Choose a target percentage or fixed output size, with estimated output size and quality warnings. Encoded sizes can vary; do not promise an exact result.
- Apply settings per video or copy settings to the queue while preserving individual trims.
- Existing advanced capabilities include presets, CPU and supported NVIDIA encoders, resolution and frame-rate choices, audio options, lossless rewrap and temporary sample encodes. Their existence is not a mandate to emphasize them.
- Follow progress, cancel work and inspect generated commands and logs.
- Save separate copies by default with collision-safe names. Overwriting originals requires explicit confirmation and staged verification; preserve these safeguards when simplifying interactions.
- The current desktop window is resizable, starts at 1280 x 800 and has a 1024 x 600 minimum.
- The repository requires explicit owner confirmation before a version bump; the owner publishes releases manually.

## Brand Commitments

The existing product name is Pakat. Showcase communication must stay minimal, utilitarian and focused on clarity, grounded in the real app and its capabilities. Avoid generic SaaS marketing language. Accessibility requirements have not been established with the owner.

## Evidence on Hand

- `README.md`: documented workflows, features, limitations, first-run behavior and release instructions.
- `Cargo.toml`: Rust package and UI/runtime dependencies.
- `src/main.rs`: desktop entry point and window constraints.
- `src/app.rs`: existing interface and queue workflow.
- `src/ffmpeg.rs`, `src/calc.rs` and `src/playback.rs`: encoding, estimates, preview and trim behavior.
- `scripts/build-windows.ps1`: self-contained Windows release workflow.

These sources establish implementation behavior, not user research or proof of usability.

## Product Principles

1. Optimize for the owner's personal Windows workflow.
2. Prefer straightforward decisions and low effort over prominent advanced controls.
3. Keep compression targets, estimates and job status understandable.
4. Preserve existing file-safety guarantees when simplifying the experience.

## Open Decisions

- The owner's most common compression situations and concrete success criteria are not yet specified. Do not assume upload limits are the primary motivation.
- Which advanced controls should be deemphasized or removed requires a scoped design task; initialization does not change functionality.
