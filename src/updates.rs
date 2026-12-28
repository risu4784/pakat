use anyhow::{Context, Result, bail, ensure};
use eframe::egui;
use semver::Version;
use serde::Deserialize;
use sha2::{Digest, Sha256};
use std::{
    env, fs,
    io::{Read, Write},
    path::Path,
    process::Command,
    sync::mpsc,
    thread,
    time::{Duration, Instant},
};

const CURRENT: &str = env!("CARGO_PKG_VERSION");
const RELEASES: &str = "https://github.com/risu4784/pakat/releases";
const LATEST: &str = "https://api.github.com/repos/risu4784/pakat/releases/latest";
const EXE: &str = "pakat.exe";
const LIMIT: u64 = 512 * 1024 * 1024;
const RESTART: &str = "PAKAT_RESTART_DIR";

#[derive(Clone, Deserialize)]
struct Asset {
    name: String,
    browser_download_url: String,
    digest: Option<String>,
    size: u64,
}

#[derive(Clone, Deserialize)]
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

fn get(url: &str, seconds: u64) -> Result<ureq::Body> {
    let config = ureq::Agent::config_builder()
        .https_only(true)
        .timeout_global(Some(Duration::from_secs(seconds)))
        .build();
    let response = ureq::Agent::new_with_config(config)
        .get(url)
        .header("User-Agent", format!("Pakat/{CURRENT}"))
        .call()?;
    ensure!(
        response.status().as_u16() == 200,
        "Unexpected response {}",
        response.status()
    );
    Ok(response.into_body())
}

fn check() -> Result<Release> {
    let json = get(LATEST, 20)?
        .with_config()
        .limit(2 * 1024 * 1024)
        .read_to_vec()?;
    let release: Release = serde_json::from_slice(&json)?;
    release.available()?;
    Ok(release)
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

fn download(release: &Release, path: &Path) -> Result<()> {
    ensure!(release.available()?, "No newer stable release available");
    let exe = release.asset(EXE)?;
    ensure!((1..=LIMIT).contains(&exe.size), "Invalid executable size");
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
    verify_download(body.as_reader(), path, exe.size, &expected)
}

fn verify_download(mut reader: impl Read, path: &Path, size: u64, expected: &str) -> Result<()> {
    let mut file = fs::File::create_new(path)?;
    let mut sha = Sha256::new();
    let mut buf = [0; 65536];
    let mut bytes = 0;
    loop {
        let n = reader.read(&mut buf)?;
        if n == 0 {
            break;
        }
        bytes += n as u64;
        ensure!(bytes <= size, "Download exceeds published size");
        sha.update(&buf[..n]);
        file.write_all(&buf[..n])?;
    }
    ensure!(bytes == size, "Incomplete download");
    ensure!(
        crate::ffmpeg_bundle::to_hex(&sha.finalize()) == expected,
        "SHA-256 verification failed"
    );
    file.sync_all()?;
    Ok(())
}

// Stage on the same volume. The current app stays alive until the new UI acknowledges startup.
fn install(release: Release) -> Result<()> {
    ensure!(cfg!(windows), "Self-update requires Windows");
    let exe = env::current_exe()?;
    let dir = tempfile::Builder::new()
        .prefix(".pakat-update-")
        .tempdir_in(exe.parent().context("Invalid executable path")?)
        .context("Cannot create update folder beside Pakat")?;
    download(&release, &dir.path().join(EXE))?;
    replace(&exe, dir, launch)
}

fn replace(
    exe: &Path,
    dir: tempfile::TempDir,
    launch: impl FnOnce(&Path, &Path) -> Result<()>,
) -> Result<()> {
    let backup = dir.path().join("previous.exe");
    fs::rename(exe, &backup).context("Cannot move the running executable to the backup folder")?;
    let result = fs::rename(dir.path().join(EXE), exe)
        .context("Cannot install the verified executable")
        .and_then(|_| launch(exe, dir.path()));
    if let Err(err) = result {
        if let Err(restore) = fs::rename(&backup, exe) {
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
    let mut child = Command::new(exe)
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
            if committed.is_file() && fs::remove_file(&backup).is_ok() {
                let _ = fs::remove_file(&committed);
                let _ = fs::remove_dir(&dir);
                break;
            }
        }
    });
}

enum Outcome {
    Checked(Release),
    Restarted,
}

#[derive(Default)]
pub struct Updates {
    task: Option<mpsc::Receiver<Result<Outcome>>>,
    release: Option<Release>,
    error: Option<String>,
    pub confirming: bool,
    pub installing: bool,
}

impl Updates {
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
            Ok(Outcome::Checked(release)) => self.release = Some(release),
            Ok(Outcome::Restarted) => {
                self.installing = true;
                ctx.send_viewport_cmd(egui::ViewportCommand::Close);
            }
            Err(err) => self.error = Some(format!("{err:#}")),
        }
    }

    pub fn ui(&mut self, ui: &mut egui::Ui, encoding: bool) {
        ui.label(format!("Current version  {CURRENT}"));
        if ui
            .add_enabled(
                self.task.is_none() && !self.confirming,
                egui::Button::new("Check for updates"),
            )
            .clicked()
        {
            self.release = None;
            self.start(ui.ctx().clone(), || check().map(Outcome::Checked));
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
                let enabled = !encoding && self.task.is_none();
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
                        self.start(ui.ctx().clone(), move || {
                            install(release).map(|_| Outcome::Restarted)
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
