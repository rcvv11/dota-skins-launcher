//! Checks GitHub Releases for a newer launcher version and installs updates in-place.

mod archive;
mod checksum;
mod helper;
mod legacy;
mod release;
#[cfg(test)]
mod tests;
mod transaction;

use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::sync::mpsc::{self, Receiver, Sender};
use std::time::Duration;

use eframe::egui;

use archive::{extract_zip, find_file_recursive, validate_zip_entries, verify_pe};
pub(crate) use checksum::Sha256;
use checksum::{ct_eq, parse_sha256_manifest};
pub use helper::{run_install_helper, spawn_install_helper};
use release::{fetch_newer, valid_release_download_url};
pub use transaction::cleanup_old_files;

const MAX_ZIP_BYTES: u64 = 128 * 1024 * 1024;
const MAX_SHA_BYTES: u64 = 4096;

/// Current launcher version baked in at build time (CI sets it from the git tag `v*`).
pub const CURRENT_VERSION: &str = env!("CARGO_PKG_VERSION");

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Release {
    pub tag: String,
    pub url: String,
    pub zip_url: Option<String>,
    pub sha256_url: Option<String>,
}

pub enum InstallEvent {
    Progress(String),
    ReadyToRestart([u8; 32]),
    Error(String),
}

/// Starts a one-shot background check against GitHub Releases.
pub fn spawn_check(ctx: egui::Context) -> Receiver<Option<Release>> {
    let (tx, rx) = mpsc::channel();
    std::thread::Builder::new()
        .name("update-check".into())
        .spawn(move || {
            let result = fetch_newer(CURRENT_VERSION);
            let _ = tx.send(result);
            ctx.request_repaint();
        })
        .ok();
    rx
}

/// Downloads a GitHub Release `.zip` and `.sha256`, verifies SHA-256 and archive entries,
/// stages the verified pair for handoff, and yields `InstallEvent::ReadyToRestart`.
pub fn spawn_install(
    ctx: egui::Context,
    zip_url: String,
    sha256_url: String,
) -> Receiver<InstallEvent> {
    let (tx, rx) = mpsc::channel();
    std::thread::Builder::new()
        .name("update-install".into())
        .spawn(move || {
            match install_zip(&zip_url, &sha256_url, &tx, &ctx) {
                Ok(digest) => {
                    let _ = tx.send(InstallEvent::ReadyToRestart(digest));
                }
                Err(err) => {
                    let _ = tx.send(InstallEvent::Error(err));
                }
            }
            ctx.request_repaint();
        })
        .ok();
    rx
}

fn send_progress(tx: &Sender<InstallEvent>, ctx: &egui::Context, msg: impl Into<String>) {
    let _ = tx.send(InstallEvent::Progress(msg.into()));
    ctx.request_repaint();
}

fn install_zip(
    zip_url: &str,
    sha256_url: &str,
    tx: &Sender<InstallEvent>,
    ctx: &egui::Context,
) -> Result<[u8; 32], String> {
    check_dota_closed()?;

    if !valid_release_download_url(zip_url) || !valid_release_download_url(sha256_url) {
        return Err(crate::tr!(
            "Некорректная ссылка на релиз",
            "Invalid release download URL"
        )
        .into());
    }

    let cur_exe = std::env::current_exe().map_err(|e| {
        crate::trf!(
            "Не удалось определить путь лаунчера: {e}",
            "Failed to locate launcher exe: {e}"
        )
    })?;
    let exe_dir = cur_exe.parent().ok_or_else(|| {
        crate::tr!(
            "Не удалось определить папку лаунчера",
            "Failed to locate launcher folder"
        )
        .to_string()
    })?;

    let stage = create_private_stage_dir(exe_dir)?;
    let _cleanup = TempDirGuard(stage.clone());

    let (new_exe, new_dll) = download_and_verify(zip_url, sha256_url, &stage, tx, ctx)?;
    send_progress(tx, ctx, crate::tr!("Установка...", "Installing..."));

    check_dota_closed()?;
    transaction::prepare(&cur_exe, &new_exe, &new_dll)
}

fn check_dota_closed() -> Result<(), String> {
    if crate::dota::is_running() {
        return Err(crate::tr!(
            "Закройте Dota 2 перед автообновлением (changer.dll занят игрой)",
            "Close Dota 2 before auto-updating (changer.dll is in use)"
        )
        .into());
    }

    Ok(())
}

fn download_and_verify(
    zip_url: &str,
    sha256_url: &str,
    stage: &Path,
    tx: &Sender<InstallEvent>,
    ctx: &egui::Context,
) -> Result<(PathBuf, PathBuf), String> {
    let agent = ureq::AgentBuilder::new()
        .timeout_connect(Duration::from_secs(10))
        .timeout(Duration::from_secs(90))
        .build();

    send_progress(
        tx,
        ctx,
        crate::tr!("Проверка контрольной суммы...", "Fetching checksum..."),
    );
    let sha_resp = agent
        .get(sha256_url)
        .set(
            "User-Agent",
            &format!("dota-skins-launcher/{CURRENT_VERSION}"),
        )
        .call()
        .map_err(|e| {
            crate::trf!(
                "Не удалось загрузить контрольную сумму SHA-256: {e}",
                "Failed to download SHA-256 checksum: {e}"
            )
        })?;
    let mut sha_bytes = Vec::new();
    sha_resp
        .into_reader()
        .take(MAX_SHA_BYTES + 1)
        .read_to_end(&mut sha_bytes)
        .map_err(|e| {
            crate::trf!(
                "Ошибка чтения SHA-256: {e}",
                "Failed to read SHA-256 checksum: {e}"
            )
        })?;
    if sha_bytes.is_empty() || sha_bytes.len() as u64 > MAX_SHA_BYTES {
        return Err(crate::tr!(
            "Некорректный файл контрольной суммы SHA-256",
            "Invalid SHA-256 checksum file"
        )
        .into());
    }
    let sha_text = String::from_utf8_lossy(&sha_bytes);
    let zip_name = zip_url.rsplit('/').next().unwrap_or("");
    let expected_sha = parse_sha256_manifest(&sha_text, zip_name).ok_or_else(|| {
        crate::tr!(
            "Не удалось разобрать контрольную сумму SHA-256",
            "Failed to parse SHA-256 checksum"
        )
        .to_string()
    })?;

    send_progress(tx, ctx, crate::tr!("Скачивание...", "Downloading..."));
    let resp = agent
        .get(zip_url)
        .set(
            "User-Agent",
            &format!("dota-skins-launcher/{CURRENT_VERSION}"),
        )
        .call()
        .map_err(|e| {
            crate::trf!(
                "Ошибка загрузки обновления: {e}",
                "Failed to download update: {e}"
            )
        })?;

    let zip_path = stage.join("release.zip");
    let actual_sha = {
        let mut reader = resp.into_reader().take(MAX_ZIP_BYTES + 1);
        let mut file = std::fs::File::create(&zip_path).map_err(|e| {
            crate::trf!("Ошибка записи архива: {e}", "Failed to write archive: {e}")
        })?;
        let mut hasher = Sha256::new();
        let mut buf = [0u8; 64 * 1024];
        let mut written = 0u64;
        loop {
            let n = reader.read(&mut buf).map_err(|e| {
                crate::trf!(
                    "Ошибка чтения архива: {e}",
                    "Failed to download archive: {e}"
                )
            })?;
            if n == 0 {
                break;
            }
            written += n as u64;
            if written > MAX_ZIP_BYTES {
                return Err(crate::tr!(
                    "Архив обновления слишком большой",
                    "Update archive is too large"
                )
                .into());
            }
            hasher.update(&buf[..n]);
            file.write_all(&buf[..n]).map_err(|e| {
                crate::trf!("Ошибка записи архива: {e}", "Failed to write archive: {e}")
            })?;
        }
        if written == 0 {
            return Err(crate::tr!("Архив обновления пуст", "Update archive is empty").into());
        }
        hasher.finalize()
    };

    if !ct_eq(&actual_sha, &expected_sha) {
        return Err(crate::tr!(
            "Контрольная сумма SHA-256 архива обновления не совпала",
            "Update archive SHA-256 checksum mismatch"
        )
        .into());
    }

    send_progress(
        tx,
        ctx,
        crate::tr!("Проверка архива...", "Verifying archive..."),
    );
    validate_zip_entries(&zip_path)?;

    send_progress(tx, ctx, crate::tr!("Распаковка...", "Extracting..."));
    let unpacked = stage.join("unpacked");
    std::fs::create_dir(&unpacked).map_err(|e| {
        crate::trf!(
            "Ошибка создания папки распаковки: {e}",
            "Failed to create extract folder: {e}"
        )
    })?;
    extract_zip(&zip_path, &unpacked)?;

    let new_exe = find_file_recursive(&unpacked, "dota-skins-launcher.exe").ok_or_else(|| {
        crate::tr!(
            "В архиве обновления не найден dota-skins-launcher.exe",
            "dota-skins-launcher.exe not found in update archive"
        )
        .to_string()
    })?;
    verify_pe(&new_exe, 64 * 1024)?;

    let new_dll = find_file_recursive(&unpacked, crate::inject::DLL_NAME).ok_or_else(|| {
        crate::tr!(
            "В обновлении нет changer.dll",
            "Missing changer.dll in update"
        )
        .to_string()
    })?;
    verify_pe(&new_dll, 16 * 1024)?;

    Ok((new_exe, new_dll))
}

/// Creates a uniquely named, non-predictable staging directory atomically inside `parent`
/// (avoiding world-writable `%TEMP%` TOCTOU / symlink pre-creation).
fn create_private_stage_dir(parent: &Path) -> Result<PathBuf, String> {
    for _ in 0..8 {
        let name = format!(".dota-skins-update-{}", random_hex_16());
        let dir = parent.join(name);
        match std::fs::create_dir(&dir) {
            Ok(()) => return Ok(dir),
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => continue,
            Err(e) => {
                return Err(crate::trf!(
                    "Не удалось создать временную папку: {e}",
                    "Failed to create staging folder: {e}"
                ));
            }
        }
    }
    Err(crate::tr!(
        "Не удалось создать уникальную временную папку",
        "Failed to create unique staging folder"
    )
    .into())
}

fn random_hex_16() -> String {
    let mut bytes = [0u8; 16];
    if !crate::win::random_bytes(&mut bytes) {
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0);
        let pid = std::process::id() as u128;
        bytes = (nanos ^ (pid << 64) ^ (&bytes as *const _ as usize as u128)).to_le_bytes();
    }
    let mut out = String::with_capacity(32);
    for b in bytes {
        use std::fmt::Write;
        let _ = write!(&mut out, "{b:02x}");
    }
    out
}

struct TempDirGuard(PathBuf);
impl TempDirGuard {
    fn persist(mut self) {
        self.0.clear();
    }
}
impl Drop for TempDirGuard {
    fn drop(&mut self) {
        if !self.0.as_os_str().is_empty() {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }
}
