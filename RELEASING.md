# Publishing Pakat

## Release policy

- Distribute Pakat as an installer only. Do not publish a portable application EXE or ZIP.
- Current release: **v0.1.0**. `Cargo.toml` remains `0.1.0`; the GitHub tag has the `v` prefix. Future version changes require the owner's approval.
- The owner publishes releases manually on GitHub. Building artifacts does not authorize publishing, deleting releases or changing tags.
- Name the installer `<app>-v<version>-<os>-<arch>.<ext>`. Use lowercase `pakat`, `windows`, `x64` and `exe` for the current platform.
- v0.1.0 installer: **`pakat-v0.1.0-windows-x64.exe`**.
- Publish its SHA-256 sidecar as `pakat-v0.1.0-windows-x64.exe.sha256`. This is verification metadata, not another app distribution.
- The installed application keeps the internal name `pakat.exe`. Its build output and checksum in `target/release/` are intermediate files, not release attachments.
- This policy supersedes earlier portable-release instructions in the historical changelog and local specification.

## Build

Use a Windows x64 MSVC Rust toolchain, native C/C++ build tools and Inno Setup 6. From the repository root:

```powershell
cargo check --locked
cargo test --locked
./scripts/build-installer.ps1
```

For a compiler outside the default install location:

```powershell
./scripts/build-installer.ps1 -Compiler 'C:/path/to/ISCC.exe'
```

The installer script first runs `scripts/build-windows.ps1`, which verifies the pinned FFmpeg archive and builds with `bundled-ffmpeg`. It then packages that EXE and generates the installer checksum. Users do not install FFmpeg separately. A plain `cargo build --release` is a development build that uses system FFmpeg; do not package it for release.

Outputs:

```text
target/installer/pakat-v0.1.0-windows-x64.exe
target/installer/pakat-v0.1.0-windows-x64.exe.sha256
```

Check the embedded application icon with:

```powershell
python scripts/verify-windows-icon.py target/release/pakat.exe
```

Run the installer and check launch, bundled encoder preparation, preview, a short compression, shortcuts and uninstall behavior before publishing. Check title-bar, taskbar and installer icons at the Windows display scales you support. Building does not verify installation or these visual checks.

## Publish v0.1.0

1. Use tag `v0.1.0` and title **Pakat v0.1.0 - Video compression for Windows**.
2. Copy the body from `RELEASE_NOTES.md` into the GitHub release description.
3. Attach only the named installer and its SHA-256 sidecar. GitHub-generated source archives are separate from app downloads.
4. Publish as a stable release after the owner completes the installation check.

If replacing the previous GitHub release, verify its target commit before publishing. Deleting a release does not necessarily remove its tag; the owner must ensure `v0.1.0` points to the intended source.

Updates are manual: the app can check for a newer release and link to its page, and users close Pakat and run the new installer. The existing disabled self-replacement updater expects portable EXE assets. Do not enable it or publish portable assets to satisfy it; an installer-aware update flow requires separate work.

The manual GitHub workflow builds and attests installer artifacts for download by the maintainer. It does not publish a release.
