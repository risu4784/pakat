# Release security

Pakat is distributed as an installer only. Publish the named installer and its SHA-256 sidecar as described in [RELEASING.md](RELEASING.md). The checksum verifies file integrity; it is not an authentication signature. The v0.1.0 installer is unsigned. Workflow artifacts have GitHub provenance attestations when built by the manual release workflow. Publishing remains manual.

Automatic installation is disabled: `UPDATE_PUBLIC_KEY` in `src/updates.rs` is `None`. The current self-replacement implementation expects legacy portable EXE assets and is incompatible with the installer-only policy. Keep it disabled until an installer-aware update flow is implemented and reviewed. Users can check releases and download the installer from GitHub. Do not publish a portable EXE or its signature to satisfy the inactive updater.

Private signing keys must remain outside the repository and build logs. Pakat and its workflow do not generate a release signing key.

MSVC builds enable rustc Control Flow Guard instrumentation and linker NX, ASLR, high-entropy ASLR, x64 CET compatibility and /DEPENDENTLOADFLAG:0x800. The latter constrains load-time dependent DLL search to System32; startup also calls SetDefaultDllDirectories(LOAD_LIBRARY_SEARCH_SYSTEM32) before creating the UI. Runtime rendering and GPU-driver loading still require validation on supported Windows/NVIDIA configurations. These flags harden Pakat; prebuilt FFmpeg has its own build settings.

Pakat joins a Windows Job Object before starting workers. Children inherit membership at creation; closing the last job handle kills the process tree. The authenticated updater restart explicitly breaks away so it survives the old app. Initialization fails closed if Windows cannot establish the job or DLL policy.

Bundled tools reject symlinks and junctions in existing path components at extraction and before command creation. This is defense in depth, not protection against an attacker with equivalent account access replacing files between checks. Media inputs allow only file,pipe; local playlist references remain local, and network-backed media is intentionally unsupported.
