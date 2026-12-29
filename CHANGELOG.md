# Change Log

## v0.1.0 release preparation (2026-12-29)

- Standardized installer-only distribution as `pakat-v0.1.0-windows-x64.exe`, with a SHA-256 sidecar. This supersedes historical portable EXE publishing instructions below.
- Updated the installer build to always build with bundled FFmpeg before packaging; the release workflow now exports installer artifacts only.
- Added `RELEASING.md` for future releases and `RELEASE_NOTES.md` with the release title and description. Updated README download, update and build instructions and added a screenshot placeholder.
- Included the supplied app icon in the executable, window and installer; consolidated geometric UI icons in `src/icons.rs`.
- Kept version 0.1.0 and manual publication. Installer installation and visual checks remain owner checks before publishing.

Validation: `cargo check`, `cargo test` (69 passed, six ignored), bundled release build and Inno Setup compilation passed. Built `target/installer/pakat-v0.1.0-windows-x64.exe` and verified its SHA-256 sidecar. All four embedded application icon images match the supplied ICO byte for byte.

### 2026-12-29

#### Window movement and resize rendering

| File | Status | What changed and why |
| --- | --- | --- |
| `src/main.rs` | Modified | Explicitly requested an opaque window and disabled the blocking OpenGL vsync wait on Windows to reduce time spent in synchronous native move/resize redraws. Other platforms retain vsync. |
| `src/app.rs` | Modified | Matched the renderer clear color to the active theme's opaque panel background to avoid a translucent clear during resizing. |
| `src/playback.rs` | Modified | Replaced the oldest-frame channel with a bounded latest-frame slot so a delayed UI resumes at the newest published playback position; added a cross-thread slow-consumer regression test. |
| `CHANGELOG.md` | Modified | Recorded the scoped fixes and validation. |
| `SPEC.md` | Modified | Recorded the rendering and playback behavior, validation and remaining native visual retest; remains gitignored. |

Validation: `cargo check`, `cargo test` (63 passed, six ignored), both real-media playback tests via `cargo test playback::tests -- --ignored --nocapture`, `cargo fmt --check`, `git diff --check` and `cargo build --release --features bundled-ffmpeg` passed. Refreshed `target/release/pakat.exe.sha256` for the rebuilt executable. Native window-drag smoothness and rapid-resize artifacts still require manual retesting on the affected machine. Version remains 0.1.0; nothing was published.

#### Phases 2 and 3: interface polish and compression controls

| File | Status | What changed and why |
| --- | --- | --- |
| `src/app.rs` | Modified | Added readable containers, hardware-status tooltips, compact queue controls, clearer secondary text, kept duration, responsive preview/log sizing and output-folder access. Added per-video settings and Apply to all, presets/fps controls, quality warnings, safe sample encoding/playback and actual-timestamp frame stepping with lifecycle and layout tests. |
| `src/ffmpeg.rs` | Modified | Added bounded hardware encode probes and gated AV1 NVENC, Original/60/30 fps filters, presets and resolution/fps quality heuristics. Encoded each job with its own settings, preserved sample bitrate while forcing temporary copy mode, and added cancellable bounded frame indexing plus command and real-media coverage. |
| `scripts/build-windows.ps1` | Modified | Required compiled-in av1_nvenc in the pinned release bundle so capable hardware can expose the new encoder. |
| `README.md` | Modified | Documented UI actions, presets, settings scope, fps choices, AV1 detection, temporary samples, frame stepping and indexing limits. |
| `SPEC.md` | Modified | Updated feature, safety and verification requirements for Phases 2/3 and recorded this audit; remains gitignored. |
| `CHANGELOG.md` | Modified | Recorded the completed phase summaries and verification while preserving prior work. |

Phase 2 verification: readable container and three-size layout checks passed with the configured larger text style; existing Copy command behavior was retained. Phase 3 verification: `cargo test` passed (56 tests; six integration tests ignored by default), and `cargo test -- --ignored` passed all six tests. Coverage includes 30/60 fps five-second samples, same-source naming collisions, unchanged originals, frame indexing/cancellation, sample UI cleanup and quit isolation, overwrite safety, playback and Windows updater restart. `cargo check`, `cargo check --features bundled-ffmpeg`, `cargo fmt --check` and `git diff --check` passed. Clippy passed with only the pre-existing many-arguments lint allowed. The build script parses successfully and local FFmpeg lists av1_nvenc. Actual H.264/H.265/AV1 hardware probes returned unavailable, so successful NVIDIA encoding could not be exercised. Native GUI appearance, external player/folder launching, high-DPI interaction and a fresh release package build were not manually verified. Version remains 0.1.0; nothing was published.

#### Phase 1: correctness and safety

| File | Status | What changed and why |
| --- | --- | --- |
| `src/calc.rs` | Modified | Corrected binary MiB to decimal kbps conversion, estimated size from rounded video rate, audio, kept duration and the existing container allowance, and shared two-decimal formatting; added calculation and formatting coverage. |
| `src/app.rs` | Modified | Used bitrate-based estimates for selected output, savings and queue totals; clarified percentage of the trimmed source share and unknown Copy-audio assumptions; formatted displayed sizes with two decimals while preserving layout and theme. |
| `src/ffmpeg.rs` | Modified | Preserved originals when encoded output is larger and retried numbered names after late output collisions; expanded safety, copied-audio and command-plan tests and retained real overwrite coverage. |
| `README.md` | Modified | Explained corrected units and estimates, percentage targets, two-decimal sizes, audio assumptions and larger-output protection. |
| `SPEC.md` | Modified | Recorded Phase 1 behavior, formulas, collision retries and safety/test requirements; retained the ignored local spec and its Change Log. |
| `CHANGELOG.md` | Modified | Recorded the Phase 1 per-file audit and verification while preserving all earlier entries. |

Verification: `cargo test` passed (51 passed, four ignored by default); `cargo test -- --ignored` passed all four real-media/playback/Windows-restart tests. `cargo check`, `cargo check --features bundled-ffmpeg`, `cargo fmt --check` and `git diff --check` passed. Native GUI appearance and NVIDIA hardware encoding were not manually exercised. Container overhead remains a documented conservative allowance, and unknown Copy-audio bitrate uses an explicit 128 kbps assumption. Phase 2 and Phase 3 are pending owner approval; version remains 0.1.0 and nothing was published.

#### Safe overwrite, workspace and queue completion

| File | Status | What changed and why |
| --- | --- | --- |
| `src/app.rs` | Modified | Added overwrite confirmation and validation, the 25% / 50% / 25% workspace, file details and live estimates, weighted queue progress and success-only quit after cleanup; retained preview controls and tested layout and progress. |
| `src/ffmpeg.rs` | Modified | Added container checks, collision-safe staged copies and verified atomic source replacement; tested success, verification/cancellation failures, changed sources, abandoned stages, Windows locks and real encoding. |
| `src/main.rs` | Modified | Set a resizable 1280 × 800 window with a 1024 × 600 minimum for the three-column workspace. |
| `Cargo.toml` | Modified | Added chrono for local modification dates; kept the package version unchanged. |
| `Cargo.lock` | Modified | Pinned chrono and its resolved dependencies for reproducible builds. |
| `src/calc.rs` | Modified | Retained shared full/partial trim fractions for consistent estimates and encoder targets. |
| `src/playback.rs` | Modified | Retained preview-only mute with continuous audio timing and its playback coverage. |
| `scripts/build-windows.ps1` | Modified | Retained generation of the release checksum and the reminder to attach both release assets. |
| `README.md` | Modified | Documented workspace, safe overwrite, collision handling, whole-queue progress, quit behavior and verification commands. |
| `SPEC.md` | Modified | Superseded the old source-overwrite rule, specified the layout and completion behavior, and recorded verification and this file audit; remains gitignored. |
| `CHANGELOG.md` | Added | Preserved earlier work and recorded the resumed task's per-file changes and verification. |

Verification: `cargo test` (49 passed, four integration tests ignored by default), `cargo test -- --ignored` (all four passed), `cargo check`, `cargo check --features bundled-ffmpeg` and `cargo fmt --check` passed on Windows. Real-media tests covered overwrite success and ffprobe failure; native GUI appearance, high-DPI interaction, NVIDIA hardware encoding and a fresh release package build were not manually verified. No version bump or publication.

#### Queue, preview and release assets

| File | Status | What changed and why |
| --- | --- | --- |
| `src/app.rs` | Modified | Simplified the header and settings, added bitrate warnings and queue totals, and updated selection, progress and metadata. Centered the preview with playback controls, a playhead, elapsed time, wider trim fields and keyboard shortcuts. Added tests for estimates, trim bounds, focus and layout. |
| `src/calc.rs` | Modified | Shared the retained duration calculation so percentage and rewrap estimates treat full and partial trims consistently. |
| `src/playback.rs` | Modified | Added preview-only mute and exercised it during playback to check that the audio clock keeps running. |
| `scripts/build-windows.ps1` | Modified | Generate the SHA-256 file from each finished Windows build and remind maintainers to attach both assets. |
| `README.md` | Modified | Documented preview controls, queue totals, bitrate warnings and the two files required for each release. |
| `SPEC.md` | Modified | Recorded the UI, verification and release rules, including explicit version approval and owner-only publishing. Kept this file gitignored. |
| `CHANGELOG.md` | Added | Preserved earlier entries and tracked the per-file summary and release instructions alongside the code. |

**Maintainers** must attach both `pakat.exe` and `pakat.exe.sha256` to every release. The executable name must be exactly `pakat.exe`. Renaming it causes `Missing release asset: pakat.exe` (shown as `Missing release asset pakat.exe` in the current updater). The checksum file is optional for the updater when GitHub provides a SHA-256 digest. Including it every time ensures verification can proceed if the digest is unavailable.

#### Earlier work on this date

| File | Status | What changed and why |
| --- | --- | --- |
| `CHANGELOG.md` | Added | Saved this summary separately so it can be shared while the spec stays local. |
| `SPEC.md` | Added | Restored the ignored spec, documented the new features and set per-file logging rules so future changes can be checked against Git. |
| `README.md` | Modified | Documented playback, trimming, compression, Options and release checksums so users and maintainers can use and publish updates. |
| `build.rs` | Modified | Reformatted the compression writer to satisfy rustfmt. Build behavior is unchanged. |
| `src/app.rs` | Modified | Linked preview controls, trim handles and time fields, added size validation and Options, and simplified status and resolution text to make settings easier to check. |
| `src/calc.rs` | Modified | Added and tested whole-number validation and trim-adjusted percentages to reject invalid targets and estimate each clip in MiB. |
| `src/ffmpeg_bundle.rs` | Modified | Shared the SHA-256 formatting helper so the updater can use it in both build modes. |
| `src/main.rs` | Modified | Registered playback and updates and shortened the window title to show only Pakat. |
| `src/playback.rs` | Added | Moved video and audio playback to background workers so the UI stays responsive and playback stops on selection changes or close. |
| `src/updates.rs` | Added | Added manual release checks, HTTPS downloads, SHA-256 verification and restart recovery so users control updates and can recover from failures. |

### 2026-12-28

| File | Status | What changed and why |
| --- | --- | --- |
| `Cargo.toml` | Modified | Declared dependencies for audio, HTTPS, version comparison, temporary files and hashing so both build modes support the new features. |
| `Cargo.lock` | Modified | Pinned the resolved dependency versions to keep builds reproducible. |
| `src/ffmpeg.rs` | Modified | Shared preview and process helpers and calculated bitrate per clip so FFmpeg uses the same targets as the UI. |
