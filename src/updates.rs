use anyhow::{Context, Result, bail, ensure};
use eframe::egui;
use semver::Version;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::{
    env, fs,
    io::{Read, Write},
    path::Path,
    process::Command,
    sync::{
        Arc,
        atomic::{AtomicU8, AtomicU64, Ordering},
        mpsc,
    },
    thread,
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};

const CURRENT: &str = env!("CARGO_PKG_VERSION");
const RELEASES: &str = "https://github.com/risu4784/pakat/releases";
const LATEST: &str = "https://api.github.com/repos/risu4784/pakat/releases/latest";
const EXE: &str = "pakat.exe";
const LIMIT: u64 = 512 * 1024 * 1024;
const RESTART: &str = "PAKAT_RESTART_DIR";
// Fill with the release Ed25519 public key (32 raw bytes). Never embed a private key.
pub const UPDATE_PUBLIC_KEY: Option<[u8; 32]> = None;
const SIGNATURE: &str = "pakat.exe.sig";

#[derive(Clone, Deserialize, Serialize)]
struct Asset {
    name: String,
    browser_download_url: String,
    digest: Option<String>,
    size: u64,
}

#[derive(Clone, Deserialize, Serialize)]
struct Release {
    tag_name: String,
    body: Option<String>,
    assets: Vec<Asset>,
    draft: bool,
    prerelease: bool,
}

fn newer(tag: &str, current: &str) -> Result<bool> {
    let version = Version::parse(tag.strip_prefix(['v', 'V']).unwrap_or(tag))
        .context("Invalid release version")?;
    Ok(version.pre.is_empty() && version.cmp_precedence(&Version::parse(current)?).is_gt())
}

impl Release {
    fn asset(&self, name: &str) -> Result<&Asset> {
        let asset = self
            .assets
            .iter()
            .find(|a| a.name == name)
            .with_context(|| format!("Missing release asset {name}"))?;
        ensure!(
            asset.browser_download_url == format!("{RELEASES}/download/{}/{name}", self.tag_name),
            "Unexpected download URL for {name}"
        );
        Ok(asset)
    }

    fn available(&self) -> Result<bool> {
        Ok(!self.draft && !self.prerelease && newer(&self.tag_name, CURRENT)?)
    }
}

fn allowed_url(value: &str) -> Result<url::Url> {
    let url = url::Url::parse(value)?;
    ensure!(
        url.scheme() == "https"
            && url.port_or_known_default() == Some(443)
            && url.username().is_empty()
            && url.password().is_none()
            && matches!(
                url.host_str(),
                Some("api.github.com" | "github.com" | "release-assets.githubusercontent.com")
            ),
        "Update URL is outside the allowed GitHub HTTPS hosts"
    );
    Ok(url)
}

fn request(
    url: &str,
    seconds: u64,
    etag: Option<&str>,
) -> Result<ureq::http::Response<ureq::Body>> {
    let config = ureq::Agent::config_builder()
        .https_only(true)
        .max_redirects(0)
        .http_status_as_error(false)
        .timeout_connect(Some(Duration::from_secs(10)))
        .timeout_per_read(Some(Duration::from_secs(10)))
        .timeout_global(Some(Duration::from_secs(seconds)))
        .build();
    let agent = ureq::Agent::new_with_config(config);
    let mut target = allowed_url(url)?;
    for _ in 0..=5 {
        let mut request = agent
            .get(target.as_str())
            .header("User-Agent", format!("Pakat/{CURRENT}"));
        if let Some(etag) = etag {
            request = request.header("If-None-Match", etag);
        }
        let response = request.call()?;
        if matches!(response.status().as_u16(), 301 | 302 | 303 | 307 | 308) {
            let location = response
                .headers()
                .get("location")
                .context("Redirect has no location")?
                .to_str()?;
            target = allowed_url(target.join(location)?.as_str())?;
        } else {
            return Ok(response);
        }
    }
    bail!("Too many update redirects")
}

fn get(url: &str, seconds: u64) -> Result<ureq::Body> {
    let response = request(url, seconds, None)?;
    ensure!(
        response.status().as_u16() == 200,
        "Unexpected response {}",
        response.status()
    );
    Ok(response.into_body())
}

const CHECK_INTERVAL: u64 = 15 * 60;

fn now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs()
}

#[derive(Clone, Default, Deserialize, Serialize)]
struct CheckCache {
    etag: Option<String>,
    release: Option<Release>,
    next_check: u64,
}

fn cache_path() -> Option<std::path::PathBuf> {
    Some(
        std::path::PathBuf::from(env::var_os("LOCALAPPDATA")?)
            .join("Pakat")
            .join("updates.json"),
    )
}

impl CheckCache {
    fn load() -> Self {
        cache_path()
            .and_then(|p| fs::File::open(p).ok())
            .and_then(|f| serde_json::from_reader(f.take(3 * 1024 * 1024)).ok())
            .unwrap_or_default()
    }
    fn save(&self) -> Result<()> {
        let Some(path) = cache_path() else {
            return Ok(());
        };
        crate::security::reject_links(&path)?;
        fs::create_dir_all(path.parent().unwrap())?;
        let mut tmp = tempfile::NamedTempFile::new_in(path.parent().unwrap())?;
        serde_json::to_writer(&mut tmp, self)?;
        tmp.as_file().sync_all()?;
        tmp.persist(path)?;
        Ok(())
    }
}

fn retry_time(headers: &ureq::http::HeaderMap, current: u64) -> u64 {
    let retry = headers
        .get("retry-after")
        .and_then(|h| h.to_str().ok())
        .and_then(|s| {
            s.parse::<u64>()
                .ok()
                .map(|v| current.saturating_add(v))
                .or_else(|| {
                    httpdate::parse_http_date(s)
                        .ok()?
                        .duration_since(UNIX_EPOCH)
                        .ok()
                        .map(|d| d.as_secs())
                })
        });
    let reset = headers
        .get("x-ratelimit-reset")
        .and_then(|h| h.to_str().ok())
        .and_then(|s| s.parse::<u64>().ok());
    retry
        .or(reset)
        .unwrap_or(current + CHECK_INTERVAL)
        .max(current + CHECK_INTERVAL)
}

fn check(mut cache: CheckCache) -> (CheckCache, Option<String>) {
    let result = (|| -> Result<()> {
        ensure!(now() >= cache.next_check, "Update check is cooling down");
        cache.next_check = now() + CHECK_INTERVAL; // Includes network failures and unauthenticated 304s.
        cache.save()?;
        let response = request(LATEST, 20, cache.etag.as_deref())?;
        match response.status().as_u16() {
            304 => {
                ensure!(
                    cache.release.is_some(),
                    "304 received without a cached release"
                );
            }
            403 | 429 => {
                cache.next_check = retry_time(response.headers(), now());
                bail!("GitHub rate limit reached; wait for the displayed cooldown");
            }
            200 => {
                let etag = response
                    .headers()
                    .get("etag")
                    .and_then(|h| h.to_str().ok())
                    .map(str::to_owned);
                let json = response
                    .into_body()
                    .with_config()
                    .limit(2 * 1024 * 1024)
                    .read_to_vec()?;
                let release: Release = serde_json::from_slice(&json)?;
                release.available()?;
                cache.etag = etag;
                cache.release = Some(release);
            }
            status => bail!("Update check returned HTTP {status}"),
        }
        Ok(())
    })();
    let mut error = result.err().map(|e| format!("{e:#}"));
    if let Err(e) = cache.save() {
        error = Some(format!("Cannot save update cooldown: {e:#}"));
    }
    (cache, error)
}

#[derive(Clone, Default)]
struct Transfer {
    state: Arc<AtomicU8>, // 0 downloading, 1 committing, 2 cancelled
    received: Arc<AtomicU64>,
    total: Arc<AtomicU64>,
}

impl Transfer {
    fn check(&self) -> Result<()> {
        ensure!(self.state.load(Ordering::Acquire) != 2, "Update cancelled");
        Ok(())
    }
    fn cancel(&self) {
        let _ = self
            .state
            .compare_exchange(0, 2, Ordering::AcqRel, Ordering::Acquire);
    }
}

fn parse_checksum(text: &str) -> Result<String> {
    let mut parts = text.split_whitespace();
    let hash = parts.next().unwrap_or_default();
    ensure!(
        hash.len() == 64
            && hash.bytes().all(|b| b.is_ascii_hexdigit())
            && matches!(parts.next(), None | Some("pakat.exe" | "*pakat.exe"))
            && parts.next().is_none(),
        "Invalid published SHA-256 for pakat.exe"
    );
    Ok(hash.to_ascii_lowercase())
}

fn download(release: &Release, path: &Path, transfer: &Transfer) -> Result<()> {
    transfer.check()?;
    ensure!(
        UPDATE_PUBLIC_KEY.is_some(),
        "Signed updates are not configured. Download from the release page instead."
    );
    ensure!(release.available()?, "No newer stable release available");
    let exe = release.asset(EXE)?;
    ensure!((1..=LIMIT).contains(&exe.size), "Invalid executable size");
    transfer.total.store(exe.size, Ordering::Relaxed);
    let expected = if let Some(digest) = &exe.digest {
        let hash = digest
            .strip_prefix("sha256:")
            .context("Expected a SHA-256 digest")?;
        ensure!(hash.len() == 64, "Invalid SHA-256 digest");
        parse_checksum(hash)?
    } else {
        let checksum = release
            .asset("pakat.exe.sha256")
            .context("This release has no published SHA-256")?;
        parse_checksum(
            &get(&checksum.browser_download_url, 20)?
                .with_config()
                .limit(1024)
                .read_to_string()?,
        )?
    };
    let mut body = get(&exe.browser_download_url, 300)?;
    verify_download_progress(body.as_reader(), path, exe.size, &expected, transfer)?;
    let signature = get(&release.asset(SIGNATURE)?.browser_download_url, 20)?
        .with_config()
        .limit(64)
        .read_to_vec()?;
    transfer.check()?;
    verify_signature(
        UPDATE_PUBLIC_KEY,
        &signature,
        &release.tag_name,
        &expected,
        exe.size,
    )
}

fn verify_signature(
    key: Option<[u8; 32]>,
    signature: &[u8],
    tag: &str,
    hash: &str,
    size: u64,
) -> Result<()> {
    let key =
        ed25519_dalek::VerifyingKey::from_bytes(&key.context("No update public key configured")?)?;
    let signature = ed25519_dalek::Signature::from_slice(signature)?;
    key.verify_strict(
        format!("Pakat\n{tag}\n{hash}\n{size}\n").as_bytes(),
        &signature,
    )
    .context("Release signature verification failed")
}

#[cfg(test)]
fn verify_download(reader: impl Read, path: &Path, size: u64, expected: &str) -> Result<()> {
    verify_download_progress(reader, path, size, expected, &Transfer::default())
}

fn verify_download_progress(
    mut reader: impl Read,
    path: &Path,
    size: u64,
    expected: &str,
    transfer: &Transfer,
) -> Result<()> {
    ensure!((1..=LIMIT).contains(&size), "Invalid download size");
    let mut file = fs::File::create_new(path)?;
    let result = (|| -> Result<()> {
        let mut sha = Sha256::new();
        let mut buf = [0; 65536];
        let mut bytes = 0;
        loop {
            transfer.check()?;
            let n = reader.read(&mut buf)?;
            if n == 0 {
                break;
            }
            bytes += n as u64;
            ensure!(bytes <= size, "Download exceeds published size");
            sha.update(&buf[..n]);
            file.write_all(&buf[..n])?;
            transfer.received.store(bytes, Ordering::Relaxed);
        }
        ensure!(bytes == size, "Incomplete download");
        ensure!(
            crate::ffmpeg_bundle::to_hex(&sha.finalize()) == expected,
            "SHA-256 verification failed"
        );
        file.sync_all()?;
        Ok(())
    })();
    drop(file);
    if result.is_err() {
        let _ = fs::remove_file(path);
    }
    result
}

// Stage on the same volume. The current app stays alive until the new UI acknowledges startup.
fn install(release: Release, transfer: Transfer) -> Result<()> {
    ensure!(cfg!(windows), "Self-update requires Windows");
    let exe = env::current_exe()?;
    let required = release
        .asset(EXE)?
        .size
        .saturating_add(fs::metadata(&exe)?.len())
        .saturating_add(16 * 1024 * 1024);
    ensure!(
        fs2::available_space(exe.parent().context("Invalid executable path")?)? >= required,
        "Not enough free space for the staged update and backup"
    );
    let dir = tempfile::Builder::new()
        .prefix(".pakat-update-")
        .tempdir_in(exe.parent().context("Invalid executable path")?)
        .context("Cannot create update folder beside Pakat")?;
    let lock = fs::File::create_new(dir.path().join("active.lock"))?;
    fs2::FileExt::try_lock_exclusive(&lock)?;
    fs::write(dir.path().join("owner"), exe.to_string_lossy().as_bytes())?;
    download(&release, &dir.path().join(EXE), &transfer)?;
    transfer.check()?;
    ensure!(
        transfer
            .state
            .compare_exchange(0, 1, Ordering::AcqRel, Ordering::Acquire)
            .is_ok(),
        "Update cancelled"
    );
    let result = replace(&exe, dir, launch);
    drop(lock);
    result
}

fn rename_retry(from: &Path, to: &Path) -> std::io::Result<()> {
    for attempt in 0..6 {
        match fs::rename(from, to) {
            Ok(()) => return Ok(()),
            Err(error) if attempt == 5 => return Err(error),
            Err(_) => thread::sleep(Duration::from_millis(40 << attempt)),
        }
    }
    unreachable!()
}

fn replace(
    exe: &Path,
    dir: tempfile::TempDir,
    launch: impl FnOnce(&Path, &Path) -> Result<()>,
) -> Result<()> {
    let backup = dir.path().join("previous.exe");
    rename_retry(exe, &backup)
        .context("Cannot move the running executable to the backup folder")?;
    let result = rename_retry(&dir.path().join(EXE), exe)
        .context("Cannot install the verified executable")
        .and_then(|_| launch(exe, dir.path()));
    if let Err(err) = result {
        if let Err(restore) = rename_retry(&backup, exe) {
            let _ = dir.keep();
            bail!(
                "{err:#}. Restore failed ({restore}). The original is at {}",
                backup.display()
            );
        }
        return Err(err.context("Update failed. The previous version was restored"));
    }
    // Windows can lock previous.exe until this process exits. The new UI retries cleanup.
    let _ = fs::rename(dir.path().join("ready"), dir.path().join("committed"));
    let _ = dir.keep();
    Ok(())
}

fn launch(exe: &Path, dir: &Path) -> Result<()> {
    let mut command = Command::new(exe);
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        command.creation_flags(0x0100_0000); // CREATE_BREAKAWAY_FROM_JOB
    }
    let mut child = command
        .env(RESTART, dir.file_name().unwrap())
        .spawn()
        .context("Cannot restart Pakat")?;
    let start = Instant::now();
    loop {
        match child.try_wait() {
            Ok(Some(status)) => bail!("New version exited during startup ({status})"),
            Ok(None) if dir.join("ready").is_file() => return Ok(()),
            Ok(None) if start.elapsed() < Duration::from_secs(30) => {
                thread::sleep(Duration::from_millis(50))
            }
            _ => {
                let _ = child.kill();
                let _ = child.wait();
                bail!("New version failed to confirm startup");
            }
        }
    }
}

pub fn acknowledge_restart() {
    if let Err(error) = update_installed_version() {
        eprintln!("Cannot refresh Installed apps version: {error:#}");
    }
    let (Ok(name), Ok(exe)) = (env::var(RESTART), env::current_exe()) else {
        return;
    };
    let Some(token) = name.strip_prefix(".pakat-update-") else {
        return;
    };
    if token.is_empty() || !token.bytes().all(|b| b.is_ascii_alphanumeric()) {
        return;
    }
    let dir = exe.with_file_name(name);
    if crate::security::reject_links(&dir).is_err() {
        return;
    }
    let backup = dir.join("previous.exe");
    let ready = dir.join("ready");
    if !backup.is_file() || fs::File::create_new(&ready).is_err() {
        return;
    }
    let committed = dir.join("committed");
    thread::spawn(move || {
        // Leave time for the parent to observe the marker and close.
        for _ in 0..60 {
            thread::sleep(Duration::from_secs(1));
            if committed.is_file() && cleanup_stage(&dir, &exe).unwrap_or(false) {
                break;
            }
        }
    });
}

#[cfg(windows)]
fn update_installed_version() -> Result<()> {
    use std::os::windows::ffi::OsStrExt;
    use windows_sys::Win32::System::Registry::*;
    let wide = |value: &str| {
        std::ffi::OsStr::new(value)
            .encode_wide()
            .chain(Some(0))
            .collect::<Vec<u16>>()
    };
    let mut key = std::ptr::null_mut();
    let path = wide("Software\\Microsoft\\Windows\\CurrentVersion\\Uninstall\\Pakat_is1");
    // SAFETY: buffers follow the Win32 ABI. Only an existing HKCU registration
    // with a matching executable directory is modified.
    unsafe {
        let status = RegOpenKeyExW(
            HKEY_CURRENT_USER,
            path.as_ptr(),
            0,
            KEY_QUERY_VALUE | KEY_SET_VALUE | KEY_WOW64_64KEY,
            &mut key,
        );
        if status == 2 {
            return Ok(());
        }
        ensure!(
            status == 0,
            "Cannot open per-user uninstall registration ({status})"
        );
        let result = (|| -> Result<()> {
            let mut location = vec![0u16; 32768];
            let mut bytes = (location.len() * 2) as u32;
            let mut kind = 0;
            let status = RegQueryValueExW(
                key,
                wide("InstallLocation").as_ptr(),
                std::ptr::null(),
                &mut kind,
                location.as_mut_ptr().cast(),
                &mut bytes,
            );
            ensure!(
                status == 0 && kind == REG_SZ && bytes >= 2 && bytes as usize <= location.len() * 2,
                "Invalid installed app location"
            );
            location.truncate(bytes as usize / 2);
            while location.last() == Some(&0) {
                location.pop();
            }
            let location = std::path::PathBuf::from(String::from_utf16(&location)?);
            let exe = env::current_exe()?;
            if location.canonicalize().ok() != exe.parent().and_then(|p| p.canonicalize().ok()) {
                return Ok(());
            }
            let version = wide(CURRENT);
            let status = RegSetValueExW(
                key,
                wide("DisplayVersion").as_ptr(),
                0,
                REG_SZ,
                version.as_ptr().cast(),
                (version.len() * 2) as u32,
            );
            ensure!(
                status == 0,
                "Cannot update Installed apps version ({status})"
            );
            Ok(())
        })();
        RegCloseKey(key);
        result
    }
}

#[cfg(not(windows))]
fn update_installed_version() -> Result<()> {
    Ok(())
}

fn cleanup_stage(dir: &Path, exe: &Path) -> Result<bool> {
    crate::security::reject_links(dir)?;
    let token = dir
        .file_name()
        .and_then(|s| s.to_str())
        .and_then(|s| s.strip_prefix(".pakat-update-"))
        .context("Not a Pakat staging directory")?;
    ensure!(
        !token.is_empty() && token.len() <= 64 && token.bytes().all(|b| b.is_ascii_alphanumeric()),
        "Invalid staging name"
    );
    ensure!(
        dir.parent() == exe.parent(),
        "Stage is outside the application directory"
    );
    let marker = dir.join("owner");
    crate::security::reject_links(&marker)?;
    ensure!(
        fs::metadata(&marker)?.len() <= 32768,
        "Invalid owner marker"
    );
    ensure!(
        fs::read_to_string(&marker)? == exe.to_string_lossy(),
        "Stage belongs to another executable"
    );
    let lock_path = dir.join("active.lock");
    crate::security::reject_links(&lock_path)?;
    let lock = fs::OpenOptions::new()
        .read(true)
        .write(true)
        .open(&lock_path)?;
    if fs2::FileExt::try_lock_exclusive(&lock).is_err() {
        return Ok(false);
    }
    let mut paths = Vec::new();
    for entry in fs::read_dir(dir)? {
        let entry = entry?;
        let name = entry.file_name();
        ensure!(
            matches!(
                name.to_str(),
                Some(
                    "owner" | "active.lock" | "pakat.exe" | "previous.exe" | "ready" | "committed"
                )
            ),
            "Unknown item in update stage"
        );
        crate::security::reject_links(&entry.path())?;
        ensure!(
            entry.file_type()?.is_file(),
            "Unexpected directory in update stage"
        );
        paths.push(entry.path());
    }
    // A failed rollback may leave the backup as the only usable executable.
    ensure!(
        exe.is_file(),
        "Preserving backup: application executable is missing"
    );
    for path in paths.iter().filter(|p| **p != lock_path && **p != marker) {
        fs::remove_file(path)?;
    }
    drop(lock);
    fs::remove_file(lock_path)?;
    fs::remove_file(marker)?;
    fs::remove_dir(dir)?;
    Ok(true)
}

pub fn cleanup_orphans() {
    thread::spawn(|| {
        let Ok(exe) = env::current_exe() else { return };
        let Some(parent) = exe.parent() else { return };
        let Ok(entries) = fs::read_dir(parent) else {
            return;
        };
        let active = env::var(RESTART).ok();
        for entry in entries.flatten() {
            let name = entry.file_name();
            if name.to_str() == active.as_deref() {
                continue;
            }
            if name
                .to_str()
                .is_some_and(|s| s.starts_with(".pakat-update-"))
            {
                let _ = cleanup_stage(&entry.path(), &exe);
            }
        }
    });
}

enum Outcome {
    Checked(CheckCache, Option<String>),
    Restarted,
}

pub struct Updates {
    task: Option<mpsc::Receiver<Result<Outcome>>>,
    release: Option<Release>,
    error: Option<String>,
    pub confirming: bool,
    pub installing: bool,
    cache: CheckCache,
    transfer: Transfer,
}

impl Default for Updates {
    fn default() -> Self {
        let cache = CheckCache::load();
        Self {
            release: cache.release.clone(),
            cache,
            transfer: Transfer::default(),
            task: None,
            error: None,
            confirming: false,
            installing: false,
        }
    }
}

impl Updates {
    #[cfg(test)]
    pub(crate) fn with_test_release(tag: Option<&str>) -> Self {
        Self {
            release: tag.map(|tag| Release {
                tag_name: tag.into(),
                body: None,
                assets: vec![],
                draft: false,
                prerelease: false,
            }),
            ..Default::default()
        }
    }

    pub fn available_version(&self) -> Option<&str> {
        self.release
            .as_ref()
            .filter(|release| release.available().unwrap_or(false))
            .map(|release| release.tag_name.as_str())
    }

    fn start(
        &mut self,
        ctx: egui::Context,
        work: impl FnOnce() -> Result<Outcome> + Send + 'static,
    ) {
        let (tx, rx) = mpsc::channel();
        self.task = Some(rx);
        self.error = None;
        thread::spawn(move || {
            let _ = tx.send(work());
            ctx.request_repaint();
        });
    }

    pub fn poll(&mut self, ctx: &egui::Context) {
        let Some(rx) = &self.task else { return };
        if self.installing && ctx.input(|i| i.viewport().close_requested()) {
            ctx.send_viewport_cmd(egui::ViewportCommand::CancelClose);
        }
        let result = match rx.try_recv() {
            Ok(v) => v,
            Err(mpsc::TryRecvError::Empty) => {
                ctx.request_repaint_after(Duration::from_millis(250));
                return;
            }
            Err(_) => Err(anyhow::anyhow!("Update worker stopped")),
        };
        self.task = None;
        self.installing = false;
        match result {
            Ok(Outcome::Checked(cache, error)) => {
                self.release = cache.release.clone();
                self.cache = cache;
                self.error = error;
            }
            Ok(Outcome::Restarted) => {
                self.installing = true;
                ctx.send_viewport_cmd(egui::ViewportCommand::Close);
            }
            Err(err) => self.error = Some(format!("{err:#}")),
        }
    }

    pub fn ui(&mut self, ui: &mut egui::Ui, encoding: bool) {
        ui.label(format!("Current version  {CURRENT}"));
        let remaining = self.cache.next_check.saturating_sub(now());
        if remaining > 0 {
            ui.label(format!(
                "Next check in {}m {}s",
                remaining / 60,
                remaining % 60
            ));
            ui.ctx().request_repaint_after(Duration::from_secs(1));
        }
        ui.hyperlink_to("Open release page", RELEASES);
        if ui
            .add_enabled(
                self.task.is_none() && !self.confirming && remaining == 0,
                egui::Button::new("Check for updates"),
            )
            .clicked()
        {
            let cache = self.cache.clone();
            self.cache.next_check = now() + CHECK_INTERVAL;
            self.start(ui.ctx().clone(), move || {
                let (cache, error) = check(cache);
                Ok(Outcome::Checked(cache, error))
            });
        }
        if self.installing {
            let received = self.transfer.received.load(Ordering::Relaxed);
            let total = self.transfer.total.load(Ordering::Relaxed);
            if total > 0 {
                ui.add(
                    egui::ProgressBar::new((received as f64 / total as f64) as f32)
                        .show_percentage(),
                );
                ui.small(format!(
                    "{} / {} MB",
                    received / 1_048_576,
                    total / 1_048_576
                ));
            }
            if ui
                .add_enabled(
                    self.transfer.state.load(Ordering::Acquire) == 0,
                    egui::Button::new("Cancel download"),
                )
                .clicked()
            {
                self.transfer.cancel();
            }
        }
        if self.task.is_some() {
            ui.horizontal(|ui| {
                ui.spinner();
                ui.label(if self.installing {
                    "Downloading, verifying and restarting..."
                } else {
                    "Checking for updates..."
                });
            });
        }
        if let Some(release) = &self.release {
            let available = release.available().unwrap_or(false);
            ui.label(format!(
                "{}  {}",
                if available {
                    "New version"
                } else {
                    "Latest release"
                },
                release.tag_name
            ));
            if !available {
                ui.label("Pakat is up to date.");
            }
            ui.strong("Release notes");
            egui::ScrollArea::vertical()
                .max_height(180.0)
                .show(ui, |ui| {
                    ui.add(
                        egui::Label::new(
                            release
                                .body
                                .as_deref()
                                .filter(|s| !s.is_empty())
                                .unwrap_or("No release notes provided."),
                        )
                        .wrap(),
                    );
                });
            ui.label("Find out about latest changes at:");
            ui.hyperlink(RELEASES);
            if available && !cfg!(windows) {
                ui.label("Automatic installation is available on Windows only.");
            }
            if available && cfg!(windows) {
                if UPDATE_PUBLIC_KEY.is_none() {
                    ui.label(
                        "Signed updates are not configured. Use the release page to download.",
                    );
                }
                let enabled = !encoding && self.task.is_none() && UPDATE_PUBLIC_KEY.is_some();
                if self.confirming {
                    ui.strong("Pakat will restart and the queue will be cleared. Continue?");
                    if ui.button("Cancel").clicked() {
                        self.confirming = false;
                    }
                    if ui
                        .add_enabled(enabled, egui::Button::new("Install and restart"))
                        .clicked()
                    {
                        let release = release.clone();
                        self.confirming = false;
                        self.installing = true;
                        self.transfer = Transfer::default();
                        let transfer = self.transfer.clone();
                        self.start(ui.ctx().clone(), move || {
                            install(release, transfer).map(|_| Outcome::Restarted)
                        });
                    }
                } else if ui
                    .add_enabled(enabled, egui::Button::new("Update now"))
                    .clicked()
                {
                    self.confirming = true;
                }
            }
        }
        if let Some(err) = &self.error {
            ui.colored_label(ui.visuals().error_fg_color, err);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rejects_untrusted_update_hosts_and_unsigned_installation() {
        for url in [
            "http://github.com/x",
            "https://github.com.evil.example/x",
            "https://github.com:444/x",
            "https://user@github.com/x",
            "https://example.com/x",
        ] {
            assert!(allowed_url(url).is_err(), "{url}");
        }
        assert!(allowed_url("https://release-assets.githubusercontent.com/x").is_ok());
        assert!(verify_signature(None, &[0; 64], "v1.0.0", "hash", 1).is_err());
        assert!(verify_signature(Some([0; 32]), &[0; 63], "v1.0.0", "hash", 1).is_err());
    }

    #[test]
    fn cooldown_uses_headers_and_cancellation_removes_partial_downloads() {
        let mut headers = ureq::http::HeaderMap::new();
        headers.insert("retry-after", "1800".parse().unwrap());
        assert_eq!(retry_time(&headers, 1000), 2800);
        headers.clear();
        headers.insert("x-ratelimit-reset", "4000".parse().unwrap());
        assert_eq!(retry_time(&headers, 1000), 4000);
        let transfer = Transfer::default();
        transfer.cancel();
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join(EXE);
        assert!(verify_download_progress(&b"abc"[..], &path, 3, "unused", &transfer).is_err());
        assert!(!path.exists());
        assert!(
            transfer
                .state
                .compare_exchange(0, 1, Ordering::AcqRel, Ordering::Acquire)
                .is_err()
        );
    }

    #[test]
    fn orphan_cleanup_preserves_locked_and_unknown_items() {
        let root = tempfile::tempdir().unwrap();
        let exe = root.path().join(EXE);
        fs::write(&exe, b"app").unwrap();
        let dir = root.path().join(".pakat-update-test123");
        fs::create_dir(&dir).unwrap();
        fs::write(dir.join("owner"), exe.to_string_lossy().as_bytes()).unwrap();
        let lock = fs::File::create_new(dir.join("active.lock")).unwrap();
        fs2::FileExt::try_lock_exclusive(&lock).unwrap();
        assert!(!cleanup_stage(&dir, &exe).unwrap());
        drop(lock);
        fs::write(dir.join("unknown"), b"keep").unwrap();
        assert!(cleanup_stage(&dir, &exe).is_err());
        assert!(dir.join("unknown").exists());
        fs::remove_file(dir.join("unknown")).unwrap();
        fs::write(dir.join("previous.exe"), b"backup").unwrap();
        assert!(cleanup_stage(&dir, &exe).unwrap());
        assert!(!dir.exists());
        assert_eq!(fs::read(exe).unwrap(), b"app");
    }

    #[test]
    fn compares_release_versions_by_semver_precedence() {
        assert!(newer("v0.10.0", "0.9.99").unwrap());
        assert!(newer("1.0.0", "1.0.0-rc.1").unwrap());
        assert!(!newer("v1.0.0+build.2", "1.0.0+build.1").unwrap());
        assert!(!newer("v1.0.0", "1.0.0").unwrap());
        assert!(!newer("0.10.1", "1.0.0").unwrap());
        assert!(!newer("v2.0.0-beta", "1.0.0").unwrap());
        assert!(newer("latest", "1.0.0").is_err());
    }

    #[test]
    fn restricts_assets_to_the_checked_release() {
        let mut release = Release {
            tag_name: "v1.0.0".into(),
            draft: false,
            prerelease: false,
            body: None,
            assets: vec![Asset {
                name: EXE.into(),
                size: 3,
                digest: None,
                browser_download_url: format!("{RELEASES}/download/v1.0.0/{EXE}"),
            }],
        };
        assert!(release.asset(EXE).is_ok());
        assert!(release.asset("pakat.exe.sha256").is_err());
        release.assets[0].browser_download_url = "http://example.com/pakat.exe".into();
        assert!(release.asset(EXE).is_err());
    }

    #[test]
    fn verifies_published_hash_and_size_before_swap() {
        let hash = "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad";
        assert_eq!(
            parse_checksum(&format!("{}  pakat.exe", hash.to_uppercase())).unwrap(),
            hash
        );
        assert!(parse_checksum(&format!("{hash}  other.exe")).is_err());
        assert!(parse_checksum(&"z".repeat(64)).is_err());
        assert!(parse_checksum("missing").is_err());
        let dir = tempfile::tempdir().unwrap();
        for (idx, payload) in ["abc", "abd", "ab", "abcd"].iter().enumerate() {
            let path = dir.path().join(idx.to_string());
            assert_eq!(
                verify_download(payload.as_bytes(), &path, 3, hash).is_ok(),
                idx == 0
            );
        }
    }

    #[cfg(windows)]
    #[test]
    #[ignore = "builds and starts disposable Windows executables with rustc"]
    fn swaps_a_running_exe_and_waits_for_startup() {
        let root = tempfile::tempdir().unwrap();
        let exe = root.path().join("Test Pakat.exe");
        let source = root.path().join("fixture.rs");
        fs::write(
            &source,
            r#"
            use std::{env, fs, thread, time::Duration};
            fn main() {
                let exe = env::current_exe().unwrap();
                if let Ok(name) = env::var("PAKAT_RESTART_DIR") {
                    let dir = exe.with_file_name(name);
                    fs::write(dir.join("ready"), []).unwrap();
                    for _ in 0..100 {
                        if dir.join("committed").exists() { break; }
                        thread::sleep(Duration::from_millis(20));
                    }
                } else {
                    thread::sleep(Duration::from_secs(5));
                }
            }
        "#,
        )
        .unwrap();
        assert!(
            Command::new("rustc")
                .arg(source)
                .arg("-o")
                .arg(&exe)
                .status()
                .unwrap()
                .success()
        );
        let mut running = Command::new(&exe).env_remove(RESTART).spawn().unwrap();
        let dir = tempfile::tempdir_in(root.path()).unwrap();
        let marker = dir.path().join("committed");
        fs::copy(&exe, dir.path().join(EXE)).unwrap();
        let result = replace(&exe, dir, launch);
        let _ = running.kill();
        running.wait().unwrap();
        result.unwrap();
        assert!(marker.is_file());
        assert!(exe.is_file());
        thread::sleep(Duration::from_millis(150));
    }

    #[test]
    fn rollback_on_rename_or_restart_failure() {
        let root = tempfile::tempdir().unwrap();
        let exe = root.path().join("My Pakat.exe");
        fs::write(&exe, b"original").unwrap();
        for staged in [false, true] {
            let dir = tempfile::tempdir_in(root.path()).unwrap();
            if staged {
                fs::write(dir.path().join(EXE), b"replacement").unwrap();
            }
            assert!(
                replace(&exe, dir, |path, _| {
                    assert_eq!(fs::read(path)?, b"replacement");
                    bail!("simulated launch failure")
                })
                .is_err()
            );
            assert_eq!(fs::read(&exe).unwrap(), b"original");
            assert_eq!(fs::read_dir(root.path()).unwrap().count(), 1);
        }
    }
}
