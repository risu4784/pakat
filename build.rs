use std::fmt::Write as _;
use std::fs::{self, File};
use std::io::{self, BufReader, BufWriter, Read};
use std::path::{Path, PathBuf};
use std::process::Command;

use sha2::{Digest, Sha256};

const DEFAULT_ZSTD_LEVEL: i32 = 19;
const DEFAULT_SOURCE_URL: &str = "https://github.com/FFmpeg/FFmpeg/commit/74e4393595";
const DEFAULT_BUILD_URL: &str =
    "https://github.com/GyanD/codexffmpeg/releases/download/9.1/ffmpeg-9.1-essentials_build.zip";

fn main() {
    println!("cargo:rerun-if-changed=assets/pakat.ico");
    let icon =
        ico::IconDir::read(File::open("assets/pakat.ico").expect("assets/pakat.ico must exist"))
            .expect("assets/pakat.ico must be a valid ICO");
    assert!(!icon.entries().is_empty(), "assets/pakat.ico has no images");
    for entry in icon.entries() {
        entry
            .decode()
            .expect("assets/pakat.ico contains an invalid image");
    }
    for size in [16, 32, 48, 256] {
        if !icon
            .entries()
            .iter()
            .any(|e| e.width() == size && e.height() == size)
        {
            println!(
                "cargo:warning=assets/pakat.ico is missing {size}x{size}; no replacement generated"
            );
        }
    }
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("windows") {
        winresource::WindowsResource::new()
            .set_icon("assets/pakat.ico")
            .compile()
            .expect("compile Windows icon resource");
    }
    if std::env::var("CARGO_CFG_TARGET_ENV").as_deref() == Ok("msvc") {
        for flag in [
            "/NXCOMPAT",
            "/DYNAMICBASE",
            "/HIGHENTROPYVA",
            "/DEPENDENTLOADFLAG:0x800",
        ] {
            println!("cargo:rustc-link-arg={flag}");
        }
        if std::env::var("CARGO_CFG_TARGET_ARCH").as_deref() == Ok("x86_64") {
            println!("cargo:rustc-link-arg=/CETCOMPAT");
        }
    }
    println!("cargo:rerun-if-env-changed=FFMPEG_BUNDLE_DIR");
    println!("cargo:rerun-if-env-changed=FFMPEG_SOURCE_URL");
    println!("cargo:rerun-if-env-changed=FFMPEG_BUILD_URL");
    println!("cargo:rerun-if-env-changed=FFMPEG_ZSTD_LEVEL");

    if std::env::var_os("CARGO_FEATURE_BUNDLED_FFMPEG").is_none() {
        return;
    }

    let manifest_dir =
        PathBuf::from(std::env::var_os("CARGO_MANIFEST_DIR").expect("CARGO_MANIFEST_DIR set"));
    let out_dir = PathBuf::from(std::env::var_os("OUT_DIR").expect("OUT_DIR set"));

    let bundle_dir = std::env::var_os("FFMPEG_BUNDLE_DIR")
        .map(PathBuf::from)
        .unwrap_or_else(|| manifest_dir.join("ffmpeg-bin"));

    let ffmpeg_src = bundle_dir.join("ffmpeg.exe");
    let ffprobe_src = bundle_dir.join("ffprobe.exe");
    let license_src = bundle_dir.join("LICENSE");

    println!("cargo:rerun-if-changed={}", ffmpeg_src.display());
    println!("cargo:rerun-if-changed={}", ffprobe_src.display());
    println!("cargo:rerun-if-changed={}", license_src.display());

    for path in [&ffmpeg_src, &ffprobe_src, &license_src] {
        if !path.is_file() {
            panic!(
                "bundled-ffmpeg feature requires '{}' to exist. Run scripts/build-windows.ps1 or set FFMPEG_BUNDLE_DIR to a directory containing ffmpeg.exe, ffprobe.exe, and LICENSE.",
                path.display()
            );
        }
    }

    let zstd_level = std::env::var("FFMPEG_ZSTD_LEVEL")
        .ok()
        .and_then(|s| s.parse::<i32>().ok())
        .unwrap_or(DEFAULT_ZSTD_LEVEL);

    let ffmpeg_hash = compress_if_needed(&ffmpeg_src, &out_dir, "ffmpeg.exe", zstd_level);
    let ffprobe_hash = compress_if_needed(&ffprobe_src, &out_dir, "ffprobe.exe", zstd_level);

    let mut bundle_hasher = Sha256::new();
    bundle_hasher.update(ffmpeg_hash.as_bytes());
    bundle_hasher.update(b":");
    bundle_hasher.update(ffprobe_hash.as_bytes());
    let bundle_hash_full = to_hex(&bundle_hasher.finalize());
    let bundle_hash = &bundle_hash_full[..16];

    let license_dst = out_dir.join("FFMPEG_LICENSE.txt");
    fs::copy(&license_src, &license_dst).expect("copy FFmpeg LICENSE into OUT_DIR");

    let (version, configure_flags) = query_ffmpeg_metadata(&ffmpeg_src);
    let source_url =
        std::env::var("FFMPEG_SOURCE_URL").unwrap_or_else(|_| DEFAULT_SOURCE_URL.to_string());
    let build_url =
        std::env::var("FFMPEG_BUILD_URL").unwrap_or_else(|_| DEFAULT_BUILD_URL.to_string());

    let meta_rs = format!(
        "pub const BUNDLE_HASH: &str = {bundle_hash:?};\n\
         pub const FFMPEG_SHA256: &str = {ffmpeg_hash:?};\n\
         pub const FFPROBE_SHA256: &str = {ffprobe_hash:?};\n\
         pub const FFMPEG_VERSION: &str = {version:?};\n\
         pub const FFMPEG_CONFIGURE_FLAGS: &str = {configure_flags:?};\n\
         pub const FFMPEG_SOURCE_URL: &str = {source_url:?};\n\
         pub const FFMPEG_BUILD_URL: &str = {build_url:?};\n"
    );

    fs::write(out_dir.join("bundled_meta.rs"), meta_rs)
        .expect("write bundled_meta.rs into OUT_DIR");
}

fn compress_if_needed(src: &Path, out_dir: &Path, name: &str, level: i32) -> String {
    let sha256 = sha256_file(src).unwrap_or_else(|e| panic!("hash {}: {e}", src.display()));
    let zst_path = out_dir.join(format!("{name}.zst"));
    let stamp_path = out_dir.join(format!("{name}.sha256"));
    let expected_stamp = format!("{sha256}:level={level}");

    if zst_path.is_file()
        && fs::read_to_string(&stamp_path)
            .map(|s| s.trim() == expected_stamp)
            .unwrap_or(false)
    {
        return sha256;
    }

    let tmp_path = out_dir.join(format!("{name}.zst.tmp"));
    let reader = BufReader::with_capacity(256 * 1024, File::open(src).expect("open source binary"));
    let writer = BufWriter::with_capacity(
        256 * 1024,
        File::create(&tmp_path).expect("create temp zst"),
    );
    zstd::stream::copy_encode(reader, writer, level)
        .unwrap_or_else(|e| panic!("zstd compress {}: {e}", src.display()));

    if zst_path.exists() {
        let _ = fs::remove_file(&zst_path);
    }
    fs::rename(&tmp_path, &zst_path).expect("rename compressed binary into place");
    fs::write(&stamp_path, expected_stamp).expect("write compression stamp");

    sha256
}

fn query_ffmpeg_metadata(ffmpeg_path: &Path) -> (String, String) {
    let output = Command::new(ffmpeg_path).arg("-version").output();
    if let Ok(output) = output
        && output.status.success()
    {
        let stdout = String::from_utf8_lossy(&output.stdout);
        let version = stdout
            .lines()
            .next()
            .map(|l| l.trim().to_string())
            .filter(|l| !l.is_empty())
            .unwrap_or_else(|| "Unknown version".to_string());
        let configure = stdout
            .lines()
            .find_map(|l| l.trim().strip_prefix("configuration:"))
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| "Unavailable".to_string());
        return (version, configure);
    }

    (
        "FFmpeg (bundled static build)".to_string(),
        "Run `ffmpeg -version` to inspect configure flags.".to_string(),
    )
}

fn sha256_file(path: &Path) -> io::Result<String> {
    let mut file = File::open(path)?;
    let mut hasher = Sha256::new();
    let mut buf = [0u8; 64 * 1024];
    loop {
        let n = file.read(&mut buf)?;
        if n == 0 {
            break;
        }
        hasher.update(&buf[..n]);
    }
    Ok(to_hex(&hasher.finalize()))
}

fn to_hex(bytes: &[u8]) -> String {
    let mut out = String::with_capacity(bytes.len() * 2);
    for b in bytes {
        let _ = write!(&mut out, "{b:02x}");
    }
    out
}
