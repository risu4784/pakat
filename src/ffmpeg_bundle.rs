#[cfg(any(feature = "bundled-ffmpeg", test))]
use std::path::{Path, PathBuf};
#[cfg(any(feature = "bundled-ffmpeg", test))]
use std::fmt::Write as _;
#[cfg(any(feature = "bundled-ffmpeg", test))]
use std::fs::{self, File, OpenOptions};
#[cfg(any(feature = "bundled-ffmpeg", test))]
use std::io::{self, Read, Write};
#[cfg(any(feature = "bundled-ffmpeg", test))]
use std::sync::atomic::{AtomicU64, Ordering};
#[cfg(any(feature = "bundled-ffmpeg", test))]
use std::time::{SystemTime, UNIX_EPOCH};

#[cfg(any(feature = "bundled-ffmpeg", test))]
use anyhow::{Context, Result, bail};
#[cfg(any(feature = "bundled-ffmpeg", test))]
use sha2::{Digest, Sha256};

#[cfg(any(feature = "bundled-ffmpeg", test))]
static TEMP_COUNTER: AtomicU64 = AtomicU64::new(0);

pub const DEFAULT_SOURCE_URL: &str = "https://github.com/FFmpeg/FFmpeg";

#[cfg(feature = "bundled-ffmpeg")]
mod embedded {
    include!(concat!(env!("OUT_DIR"), "/bundled_meta.rs"));

    pub const FFMPEG_ZST: &[u8] = include_bytes!(concat!(env!("OUT_DIR"), "/ffmpeg.exe.zst"));
    pub const FFPROBE_ZST: &[u8] = include_bytes!(concat!(env!("OUT_DIR"), "/ffprobe.exe.zst"));
    pub const LICENSE_TEXT: &str = include_str!(concat!(env!("OUT_DIR"), "/FFMPEG_LICENSE.txt"));
}

/// Full paths to the extracted bundled binaries.
#[cfg(feature = "bundled-ffmpeg")]
#[derive(Debug, Clone)]
pub struct BundledToolPaths {
    pub ffmpeg: PathBuf,
    pub ffprobe: PathBuf,
}

/// Build-time metadata embedded for the About / licensing panel.
#[derive(Debug, Clone, Copy)]
pub struct BundledInfo {
    pub version: &'static str,
    pub configure_flags: &'static str,
    pub license_text: &'static str,
    pub source_url: &'static str,
    pub build_url: &'static str,
    pub bundle_hash: &'static str,
}

/// Specification for extracting a single zstd-compressed, SHA-256-verified binary.
#[cfg(any(feature = "bundled-ffmpeg", test))]
#[derive(Debug, Clone, Copy)]
pub struct BundledBinarySpec<'a> {
    pub file_name: &'a str,
    pub compressed_zst: &'a [u8],
    pub expected_sha256: &'a str,
}

/// Returns embedded FFmpeg licensing/build metadata when built with `bundled-ffmpeg`.
pub fn bundled_info() -> Option<BundledInfo> {
    #[cfg(feature = "bundled-ffmpeg")]
    {
        Some(BundledInfo {
            version: embedded::FFMPEG_VERSION,
            configure_flags: embedded::FFMPEG_CONFIGURE_FLAGS,
            license_text: embedded::LICENSE_TEXT,
            source_url: embedded::FFMPEG_SOURCE_URL,
            build_url: embedded::FFMPEG_BUILD_URL,
            bundle_hash: embedded::BUNDLE_HASH,
        })
    }
    #[cfg(not(feature = "bundled-ffmpeg"))]
    {
        None
    }
}

/// Returns the cache root directory: `%LOCALAPPDATA%\RustEncoder\ffmpeg` on Windows.
#[cfg(feature = "bundled-ffmpeg")]
pub fn cache_base_dir() -> Result<PathBuf> {
    #[cfg(windows)]
    {
        let local_app_data = std::env::var_os("LOCALAPPDATA")
            .filter(|v| !v.is_empty())
            .context("LOCALAPPDATA environment variable is not set; cannot extract bundled FFmpeg.")?;
        Ok(PathBuf::from(local_app_data)
            .join("RustEncoder")
            .join("ffmpeg"))
    }
    #[cfg(not(windows))]
    {
        let base = std::env::var_os("XDG_CACHE_HOME")
            .filter(|v| !v.is_empty())
            .map(PathBuf::from)
            .or_else(|| {
                std::env::var_os("HOME")
                    .filter(|v| !v.is_empty())
                    .map(|h| PathBuf::from(h).join(".cache"))
            })
            .context("Neither XDG_CACHE_HOME nor HOME is set; cannot extract bundled FFmpeg.")?;
        Ok(base.join("RustEncoder").join("ffmpeg"))
    }
}

/// Computes the lowercase hex SHA-256 digest of a file using streaming reads.
#[cfg(any(feature = "bundled-ffmpeg", test))]
pub fn sha256_file(path: &Path) -> Result<String> {
    let mut file =
        File::open(path).with_context(|| format!("Failed to open '{}'", path.display()))?;
    let mut hasher = Sha256::new();
    let mut buf = [0u8; 64 * 1024];
    loop {
        let n = file
            .read(&mut buf)
            .with_context(|| format!("Failed to read '{}'", path.display()))?;
        if n == 0 {
            break;
        }
        hasher.update(&buf[..n]);
    }
    Ok(to_hex(&hasher.finalize()))
}

#[cfg(any(feature = "bundled-ffmpeg", test))]
fn to_hex(bytes: &[u8]) -> String {
    let mut out = String::with_capacity(bytes.len() * 2);
    for b in bytes {
        let _ = write!(&mut out, "{b:02x}");
    }
    out
}

#[cfg(any(feature = "bundled-ffmpeg", test))]
fn hash_matches(actual: &str, expected: &str) -> bool {
    actual.eq_ignore_ascii_case(expected.trim())
}

/// Deletes a temporary file automatically unless `disarm()` is called after renaming.
#[cfg(any(feature = "bundled-ffmpeg", test))]
struct TempFileGuard {
    path: PathBuf,
    active: bool,
}

#[cfg(any(feature = "bundled-ffmpeg", test))]
impl TempFileGuard {
    fn new(path: PathBuf) -> Self {
        Self { path, active: true }
    }

    fn disarm(&mut self) {
        self.active = false;
    }
}

#[cfg(any(feature = "bundled-ffmpeg", test))]
impl Drop for TempFileGuard {
    fn drop(&mut self) {
        if self.active {
            let _ = fs::remove_file(&self.path);
        }
    }
}

#[cfg(any(feature = "bundled-ffmpeg", test))]
fn create_unique_temp_file(dir: &Path, file_name: &str) -> Result<(PathBuf, File)> {
    let pid = std::process::id();
    for _ in 0..32 {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0);
        let seq = TEMP_COUNTER.fetch_add(1, Ordering::Relaxed);
        let temp_path = dir.join(format!(".{file_name}.tmp.{pid}.{nanos}.{seq}"));
        match OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&temp_path)
        {
            Ok(file) => return Ok((temp_path, file)),
            Err(err) if err.kind() == io::ErrorKind::AlreadyExists => continue,
            Err(err) => {
                return Err(err).with_context(|| {
                    format!(
                        "Failed to create temporary file '{}'",
                        temp_path.display()
                    )
                });
            }
        }
    }
    bail!(
        "Failed to allocate a unique temporary filename for '{file_name}' in '{}'",
        dir.display()
    );
}

/// Ensures `target_dir/<file_name>` exists and matches `expected_sha256`.
///
/// Reuses an existing cached file only after verifying its SHA-256 hash.
/// Otherwise decompresses into a unique temp file in the same directory,
/// verifies the SHA-256 while writing, flushes/syncs, and renames into place.
#[cfg(any(feature = "bundled-ffmpeg", test))]
pub fn extract_single_binary(target_dir: &Path, spec: &BundledBinarySpec<'_>) -> Result<PathBuf> {
    fs::create_dir_all(target_dir).with_context(|| {
        format!(
            "Failed to create encoder cache directory '{}'",
            target_dir.display()
        )
    })?;

    let dest = target_dir.join(spec.file_name);

    // Verify existing cached copy before reusing.
    if dest.is_file()
        && let Ok(existing_hash) = sha256_file(&dest)
        && hash_matches(&existing_hash, spec.expected_sha256)
    {
        return Ok(dest);
    }

    let (temp_path, mut temp_file) = create_unique_temp_file(target_dir, spec.file_name)?;
    let mut guard = TempFileGuard::new(temp_path.clone());

    let mut decoder = zstd::stream::Decoder::new(spec.compressed_zst)
        .with_context(|| format!("Failed to initialize zstd decoder for '{}'", spec.file_name))?;
    let mut hasher = Sha256::new();
    let mut buf = [0u8; 64 * 1024];

    loop {
        let n = decoder
            .read(&mut buf)
            .with_context(|| format!("Failed to decompress bundled '{}'", spec.file_name))?;
        if n == 0 {
            break;
        }
        hasher.update(&buf[..n]);
        temp_file
            .write_all(&buf[..n])
            .with_context(|| format!("Failed to write temporary file '{}'", temp_path.display()))?;
    }

    temp_file
        .flush()
        .with_context(|| format!("Failed to flush temporary file '{}'", temp_path.display()))?;
    temp_file
        .sync_all()
        .with_context(|| format!("Failed to sync temporary file '{}'", temp_path.display()))?;

    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let perms = fs::Permissions::from_mode(0o755);
        temp_file.set_permissions(perms).with_context(|| {
            format!(
                "Failed to set executable permissions on '{}'",
                temp_path.display()
            )
        })?;
    }

    drop(temp_file);

    let actual_hash = to_hex(&hasher.finalize());
    if !hash_matches(&actual_hash, spec.expected_sha256) {
        bail!(
            "Integrity check failed for bundled '{}' (expected SHA-256 {}, got {}).",
            spec.file_name,
            spec.expected_sha256,
            actual_hash
        );
    }

    match fs::rename(&temp_path, &dest) {
        Ok(()) => {
            guard.disarm();
            Ok(dest)
        }
        Err(rename_err) => {
            // Another instance may have concurrently finished placing a verified copy.
            if dest.is_file()
                && let Ok(existing_hash) = sha256_file(&dest)
                && hash_matches(&existing_hash, spec.expected_sha256)
            {
                return Ok(dest);
            }
            Err(rename_err).with_context(|| {
                format!(
                    "Failed to move verified '{}' into '{}'",
                    temp_path.display(),
                    dest.display()
                )
            })
        }
    }
}

/// Extracts all specified bundled binaries into `<base_dir>/<bundle_hash>/`.
#[cfg(any(feature = "bundled-ffmpeg", test))]
pub fn extract_bundle(
    base_dir: &Path,
    bundle_hash: &str,
    specs: &[BundledBinarySpec<'_>],
) -> Result<Vec<PathBuf>> {
    let target_dir = base_dir.join(bundle_hash);
    let mut paths = Vec::with_capacity(specs.len());
    for spec in specs {
        paths.push(extract_single_binary(&target_dir, spec)?);
    }
    Ok(paths)
}

/// Extracts (or verifies and reuses) the embedded `ffmpeg.exe` and `ffprobe.exe`.
#[cfg(feature = "bundled-ffmpeg")]
pub fn ensure_bundled_tools() -> Result<BundledToolPaths> {
    let base_dir = cache_base_dir()?;
    let specs = [
        BundledBinarySpec {
            file_name: "ffmpeg.exe",
            compressed_zst: embedded::FFMPEG_ZST,
            expected_sha256: embedded::FFMPEG_SHA256,
        },
        BundledBinarySpec {
            file_name: "ffprobe.exe",
            compressed_zst: embedded::FFPROBE_ZST,
            expected_sha256: embedded::FFPROBE_SHA256,
        },
    ];
    let mut paths = extract_bundle(&base_dir, embedded::BUNDLE_HASH, &specs)?;
    let ffprobe = paths
        .pop()
        .context("Missing extracted ffprobe path from bundle")?;
    let ffmpeg = paths
        .pop()
        .context("Missing extracted ffmpeg path from bundle")?;
    Ok(BundledToolPaths { ffmpeg, ffprobe })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::thread;

    struct TestDir(PathBuf);

    impl TestDir {
        fn new(label: &str) -> Self {
            let pid = std::process::id();
            let nanos = SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .map(|d| d.as_nanos())
                .unwrap_or(0);
            let seq = TEMP_COUNTER.fetch_add(1, Ordering::Relaxed);
            let path = std::env::temp_dir().join(format!("rust_encoder_test_{label}_{pid}_{nanos}_{seq}"));
            fs::create_dir_all(&path).expect("create test temp dir");
            Self(path)
        }

        fn path(&self) -> &Path {
            &self.0
        }
    }

    impl Drop for TestDir {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    fn sha256_bytes(data: &[u8]) -> String {
        let mut hasher = Sha256::new();
        hasher.update(data);
        to_hex(&hasher.finalize())
    }

    fn compress_zstd(data: &[u8]) -> Vec<u8> {
        let mut out = Vec::new();
        zstd::stream::copy_encode(data, &mut out, 3).expect("compress test payload");
        out
    }

    fn list_temp_files(dir: &Path) -> Vec<PathBuf> {
        fs::read_dir(dir)
            .expect("read dir")
            .filter_map(|e| e.ok())
            .map(|e| e.path())
            .filter(|p| {
                p.file_name()
                    .and_then(|n| n.to_str())
                    .is_some_and(|n| n.contains(".tmp."))
            })
            .collect()
    }

    #[test]
    fn extracts_verifies_and_cleans_no_temp_files() {
        let dir = TestDir::new("extract");
        let payload = b"fake-ffmpeg-binary-contents-1234567890".repeat(64);
        let expected_hash = sha256_bytes(&payload);
        let compressed = compress_zstd(&payload);

        let spec = BundledBinarySpec {
            file_name: "ffmpeg.exe",
            compressed_zst: &compressed,
            expected_sha256: &expected_hash,
        };

        let paths = extract_bundle(dir.path(), "abcdef0123456789", &[spec]).expect("extract ok");
        assert_eq!(paths.len(), 1);
        let dest = &paths[0];
        assert_eq!(dest, &dir.path().join("abcdef0123456789").join("ffmpeg.exe"));
        assert_eq!(fs::read(dest).expect("read extracted"), payload);
        assert_eq!(sha256_file(dest).expect("hash extracted"), expected_hash);
        assert!(list_temp_files(dest.parent().unwrap()).is_empty());
    }

    #[test]
    fn reuses_valid_cached_binary_without_reextracting() {
        let dir = TestDir::new("reuse");
        let payload = b"valid-cached-binary-payload".repeat(32);
        let expected_hash = sha256_bytes(&payload);
        let compressed = compress_zstd(&payload);

        let first_spec = BundledBinarySpec {
            file_name: "ffprobe.exe",
            compressed_zst: &compressed,
            expected_sha256: &expected_hash,
        };
        let dest = extract_single_binary(dir.path(), &first_spec).expect("first extract");

        // Supply an invalid zstd payload: if reuse works, it verifies the cached hash
        // and returns immediately without touching the compressed bytes.
        let reuse_spec = BundledBinarySpec {
            file_name: "ffprobe.exe",
            compressed_zst: b"not-valid-zstd-data",
            expected_sha256: &expected_hash,
        };
        let reused = extract_single_binary(dir.path(), &reuse_spec).expect("reuse cached ok");
        assert_eq!(reused, dest);
        assert_eq!(fs::read(&reused).expect("read reused"), payload);
        assert!(list_temp_files(dir.path()).is_empty());
    }

    #[test]
    fn recovers_from_corrupted_cached_binary() {
        let dir = TestDir::new("corrupt");
        let payload = b"authentic-ffmpeg-bytes".repeat(128);
        let expected_hash = sha256_bytes(&payload);
        let compressed = compress_zstd(&payload);

        let spec = BundledBinarySpec {
            file_name: "ffmpeg.exe",
            compressed_zst: &compressed,
            expected_sha256: &expected_hash,
        };
        let dest = extract_single_binary(dir.path(), &spec).expect("initial extract");

        // Corrupt the cached binary.
        fs::write(&dest, b"corrupted-garbage-bytes").expect("corrupt cached file");
        assert_ne!(sha256_file(&dest).expect("hash corrupt"), expected_hash);

        // Re-running extraction must detect the hash mismatch and restore the valid binary.
        let recovered = extract_single_binary(dir.path(), &spec).expect("recover ok");
        assert_eq!(recovered, dest);
        assert_eq!(fs::read(&recovered).expect("read recovered"), payload);
        assert_eq!(sha256_file(&recovered).expect("hash recovered"), expected_hash);
        assert!(list_temp_files(dir.path()).is_empty());
    }

    #[test]
    fn fails_and_cleans_temp_on_hash_mismatch() {
        let dir = TestDir::new("mismatch");
        let payload = b"some-payload";
        let compressed = compress_zstd(payload);
        let wrong_hash = "0".repeat(64);

        let spec = BundledBinarySpec {
            file_name: "ffmpeg.exe",
            compressed_zst: &compressed,
            expected_sha256: &wrong_hash,
        };
        let err = extract_single_binary(dir.path(), &spec).unwrap_err();
        assert!(err.to_string().contains("Integrity check failed"));
        assert!(!dir.path().join("ffmpeg.exe").exists());
        assert!(list_temp_files(dir.path()).is_empty());
    }

    #[test]
    fn fails_and_cleans_temp_on_invalid_zstd() {
        let dir = TestDir::new("badzstd");
        let spec = BundledBinarySpec {
            file_name: "ffmpeg.exe",
            compressed_zst: b"this is not valid zstd",
            expected_sha256: &"a".repeat(64),
        };
        assert!(extract_single_binary(dir.path(), &spec).is_err());
        assert!(!dir.path().join("ffmpeg.exe").exists());
        assert!(list_temp_files(dir.path()).is_empty());
    }

    #[test]
    fn handles_concurrent_extraction_safely() {
        let dir = TestDir::new("concurrent");
        let payload = b"concurrent-safe-ffmpeg-payload".repeat(256);
        let expected_hash = sha256_bytes(&payload);
        let compressed = std::sync::Arc::new(compress_zstd(&payload));
        let target = std::sync::Arc::new(dir.path().join("hash1234"));

        let mut handles = Vec::new();
        for _ in 0..6 {
            let compressed = std::sync::Arc::clone(&compressed);
            let target = std::sync::Arc::clone(&target);
            let expected_hash = expected_hash.clone();
            handles.push(thread::spawn(move || {
                let spec = BundledBinarySpec {
                    file_name: "ffmpeg.exe",
                    compressed_zst: &compressed,
                    expected_sha256: &expected_hash,
                };
                extract_single_binary(&target, &spec)
            }));
        }

        for h in handles {
            let dest = h.join().expect("thread panicked").expect("extract ok");
            assert_eq!(sha256_file(&dest).expect("hash ok"), expected_hash);
        }
        assert!(list_temp_files(&target).is_empty());
    }
}
