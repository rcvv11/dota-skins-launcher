//! Checks GitHub Releases for a newer launcher version and installs updates in-place.

use std::io::{Read, Seek, SeekFrom, Write};
use std::os::windows::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::mpsc::{self, Receiver, Sender};
use std::time::Duration;

use eframe::egui;
use serde::Deserialize;

const REPO: &str = "rcvv11/dota-skins-launcher";
const API_URL: &str = "https://api.github.com/repos/rcvv11/dota-skins-launcher/releases/latest";
const RELEASES_URL: &str = "https://github.com/rcvv11/dota-skins-launcher/releases/latest";
const CREATE_NO_WINDOW: u32 = 0x0800_0000;
const MAX_ZIP_BYTES: u64 = 128 * 1024 * 1024;
const MAX_UNPACKED_BYTES: u64 = 256 * 1024 * 1024;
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
    ReadyToRestart(PathBuf),
    Error(String),
}

#[derive(Deserialize)]
struct ApiAsset {
    #[serde(default)]
    name: String,
    #[serde(default)]
    browser_download_url: String,
}

#[derive(Deserialize)]
struct ApiRelease {
    tag_name: String,
    #[serde(default)]
    html_url: String,
    #[serde(default)]
    draft: bool,
    #[serde(default)]
    prerelease: bool,
    #[serde(default)]
    assets: Vec<ApiAsset>,
}

/// Removes `.old` backup binaries left behind by a previous self-update.
pub fn cleanup_old_files() {
    let Ok(exe) = std::env::current_exe() else { return };
    let old_exe = old_backup_path(&exe);
    let old_dll = exe.parent().map(|d| old_backup_path(&d.join(crate::inject::DLL_NAME)));
    let targets: Vec<PathBuf> = [Some(old_exe), old_dll]
        .into_iter()
        .flatten()
        .filter(|p| p.exists())
        .collect();
    if targets.is_empty() {
        return;
    }
    std::thread::Builder::new()
        .name("update-cleanup".into())
        .spawn(move || {
            for _ in 0..8 {
                let mut left = false;
                for p in &targets {
                    if p.exists() && std::fs::remove_file(p).is_err() {
                        left = true;
                    }
                }
                if !left {
                    break;
                }
                std::thread::sleep(Duration::from_millis(250));
            }
        })
        .ok();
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
/// swaps binaries in place, and yields `InstallEvent::ReadyToRestart`.
pub fn spawn_install(ctx: egui::Context, zip_url: String, sha256_url: String) -> Receiver<InstallEvent> {
    let (tx, rx) = mpsc::channel();
    std::thread::Builder::new()
        .name("update-install".into())
        .spawn(move || {
            match install_zip(&zip_url, &sha256_url, &tx, &ctx) {
                Ok(exe) => {
                    let _ = tx.send(InstallEvent::ReadyToRestart(exe));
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

fn fetch_newer(current: &str) -> Option<Release> {
    let agent = ureq::AgentBuilder::new()
        .timeout_connect(Duration::from_secs(4))
        .timeout(Duration::from_secs(6))
        .build();
    let resp = agent
        .get(API_URL)
        .set("User-Agent", &format!("dota-skins-launcher/{current}"))
        .set("Accept", "application/vnd.github+json")
        .call()
        .ok()?;
    let body = resp.into_string().ok()?;
    parse_release(&body, current)
}

fn valid_release_download_url(url: &str) -> bool {
    let dl_prefix = format!("https://github.com/{REPO}/releases/download/");
    url.starts_with(&dl_prefix)
        && !url.contains("..")
        && !url.bytes().any(|b| b <= 0x20 || b == 0x7f)
}

fn parse_release(json: &str, current: &str) -> Option<Release> {
    let rel: ApiRelease = serde_json::from_str(json).ok()?;
    if rel.draft || rel.prerelease {
        return None;
    }
    let tag = rel.tag_name.trim();
    if !is_newer(current, tag) {
        return None;
    }
    let prefix = format!("https://github.com/{REPO}/");
    let url = if rel.html_url.starts_with(&prefix) {
        rel.html_url
    } else {
        RELEASES_URL.to_string()
    };
    let zip_asset = rel
        .assets
        .iter()
        .find(|a| {
            a.name.to_ascii_lowercase().ends_with(".zip")
                && valid_release_download_url(&a.browser_download_url)
        });
    let (zip_url, sha256_url) = if let Some(zip) = zip_asset {
        let wanted_sha = format!("{}.sha256", zip.name);
        let sha = rel
            .assets
            .iter()
            .find(|a| {
                (a.name.eq_ignore_ascii_case(&wanted_sha)
                    || a.name.eq_ignore_ascii_case("SHA256SUMS.txt")
                    || a.name.to_ascii_lowercase().ends_with(".sha256"))
                    && valid_release_download_url(&a.browser_download_url)
            })
            .map(|a| a.browser_download_url.clone());
        (Some(zip.browser_download_url.clone()), sha)
    } else {
        (None, None)
    };
    Some(Release { tag: tag.to_string(), url, zip_url, sha256_url })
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
) -> Result<PathBuf, String> {
    if crate::dota::is_running() {
        return Err(crate::tr!(
            "Закройте Dota 2 перед автообновлением (changer.dll занят игрой)",
            "Close Dota 2 before auto-updating (changer.dll is in use)"
        )
        .into());
    }

    if !valid_release_download_url(zip_url) || !valid_release_download_url(sha256_url) {
        return Err(crate::tr!("Некорректная ссылка на релиз", "Invalid release download URL").into());
    }

    let cur_exe = std::env::current_exe()
        .map_err(|e| crate::trf!("Не удалось определить путь лаунчера: {e}", "Failed to locate launcher exe: {e}"))?;
    let exe_dir = cur_exe
        .parent()
        .ok_or_else(|| crate::tr!("Не удалось определить папку лаунчера", "Failed to locate launcher folder").to_string())?;

    let stage = create_private_stage_dir(exe_dir)?;
    let _cleanup = TempDirGuard(stage.clone());

    let agent = ureq::AgentBuilder::new()
        .timeout_connect(Duration::from_secs(10))
        .timeout(Duration::from_secs(90))
        .build();

    send_progress(tx, ctx, crate::tr!("Проверка контрольной суммы...", "Fetching checksum..."));
    let sha_resp = agent
        .get(sha256_url)
        .set("User-Agent", &format!("dota-skins-launcher/{CURRENT_VERSION}"))
        .call()
        .map_err(|e| crate::trf!("Не удалось загрузить контрольную сумму SHA-256: {e}", "Failed to download SHA-256 checksum: {e}"))?;
    let mut sha_bytes = Vec::new();
    sha_resp
        .into_reader()
        .take(MAX_SHA_BYTES + 1)
        .read_to_end(&mut sha_bytes)
        .map_err(|e| crate::trf!("Ошибка чтения SHA-256: {e}", "Failed to read SHA-256 checksum: {e}"))?;
    if sha_bytes.is_empty() || sha_bytes.len() as u64 > MAX_SHA_BYTES {
        return Err(crate::tr!("Некорректный файл контрольной суммы SHA-256", "Invalid SHA-256 checksum file").into());
    }
    let sha_text = String::from_utf8_lossy(&sha_bytes);
    let zip_name = zip_url.rsplit('/').next().unwrap_or("");
    let expected_sha = parse_sha256_manifest(&sha_text, zip_name).ok_or_else(|| {
        crate::tr!("Не удалось разобрать контрольную сумму SHA-256", "Failed to parse SHA-256 checksum").to_string()
    })?;

    send_progress(tx, ctx, crate::tr!("Скачивание...", "Downloading..."));
    let resp = agent
        .get(zip_url)
        .set("User-Agent", &format!("dota-skins-launcher/{CURRENT_VERSION}"))
        .call()
        .map_err(|e| crate::trf!("Ошибка загрузки обновления: {e}", "Failed to download update: {e}"))?;

    let zip_path = stage.join("release.zip");
    let actual_sha = {
        let mut reader = resp.into_reader().take(MAX_ZIP_BYTES + 1);
        let mut file = std::fs::File::create(&zip_path)
            .map_err(|e| crate::trf!("Ошибка записи архива: {e}", "Failed to write archive: {e}"))?;
        let mut hasher = Sha256::new();
        let mut buf = [0u8; 64 * 1024];
        let mut written = 0u64;
        loop {
            let n = reader
                .read(&mut buf)
                .map_err(|e| crate::trf!("Ошибка чтения архива: {e}", "Failed to download archive: {e}"))?;
            if n == 0 {
                break;
            }
            written += n as u64;
            if written > MAX_ZIP_BYTES {
                return Err(crate::tr!("Архив обновления слишком большой", "Update archive is too large").into());
            }
            hasher.update(&buf[..n]);
            file.write_all(&buf[..n])
                .map_err(|e| crate::trf!("Ошибка записи архива: {e}", "Failed to write archive: {e}"))?;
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

    send_progress(tx, ctx, crate::tr!("Проверка архива...", "Verifying archive..."));
    validate_zip_entries(&zip_path)?;

    send_progress(tx, ctx, crate::tr!("Распаковка...", "Extracting..."));
    let unpacked = stage.join("unpacked");
    std::fs::create_dir(&unpacked)
        .map_err(|e| crate::trf!("Ошибка создания папки распаковки: {e}", "Failed to create extract folder: {e}"))?;
    extract_zip(&zip_path, &unpacked)?;

    let new_exe = find_file_recursive(&unpacked, "dota-skins-launcher.exe").ok_or_else(|| {
        crate::tr!(
            "В архиве обновления не найден dota-skins-launcher.exe",
            "dota-skins-launcher.exe not found in update archive"
        )
        .to_string()
    })?;
    verify_pe(&new_exe, 64 * 1024)?;

    let new_dll = find_file_recursive(&unpacked, crate::inject::DLL_NAME);
    if let Some(dll) = &new_dll {
        verify_pe(dll, 16 * 1024)?;
    }

    send_progress(tx, ctx, crate::tr!("Установка...", "Installing..."));
    let dll_target = exe_dir.join(crate::inject::DLL_NAME);
    let dll_backup = old_backup_path(&dll_target);
    let mut swapped_dll: Option<bool> = None;
    if let Some(src_dll) = &new_dll {
        if crate::dota::is_running() {
            return Err(crate::tr!(
                "Закройте Dota 2 перед автообновлением (changer.dll занят игрой)",
                "Close Dota 2 before auto-updating (changer.dll is in use)"
            )
            .into());
        }
        let had_prev = replace_file(src_dll, &dll_target, &dll_backup)?;
        swapped_dll = Some(had_prev);
    }

    let exe_backup = old_backup_path(&cur_exe);
    if let Err(err) = replace_file(&new_exe, &cur_exe, &exe_backup) {
        if let Some(had_prev) = swapped_dll {
            if had_prev && dll_backup.exists() {
                let _ = crate::win::move_file_replace(&dll_backup, &dll_target);
            } else if !had_prev {
                let _ = std::fs::remove_file(&dll_target);
            }
        }
        return Err(err);
    }

    Ok(cur_exe)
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
    Err(crate::tr!("Не удалось создать уникальную временную папку", "Failed to create unique staging folder").into())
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

fn system32_dir() -> Result<PathBuf, String> {
    crate::win::system_directory()
        .ok_or_else(|| crate::tr!("Не удалось определить папку System32", "Failed to locate System32").into())
}

/// Validates both Central Directory and Local File Headers before extraction:
/// rejects Zip Slip, CD/LFH filename differentials, Unix/macOS symlinks, and oversized totals.
pub(crate) fn validate_zip_entries(zip_path: &Path) -> Result<(), String> {
    let mut file = std::fs::File::open(zip_path)
        .map_err(|e| crate::trf!("Ошибка открытия архива: {e}", "Failed to open archive: {e}"))?;
    let file_len = file
        .metadata()
        .map_err(|e| crate::trf!("Ошибка проверки архива: {e}", "Failed to stat archive: {e}"))?
        .len();
    if file_len < 22 {
        return Err(crate::tr!("Архив обновления повреждён", "Update archive is truncated").into());
    }
    let tail_len = file_len.min(65_557) as usize;
    file.seek(SeekFrom::Start(file_len - tail_len as u64))
        .map_err(|e| format!("zip seek: {e}"))?;
    let mut tail = vec![0u8; tail_len];
    file.read_exact(&mut tail).map_err(|e| format!("zip read: {e}"))?;

    // Find End of Central Directory (PK\x05\x06) whose comment_len reaches exact EOF.
    let eocd_pos = (0..=tail_len - 22)
        .rev()
        .find(|&i| {
            tail[i..i + 4] == [0x50, 0x4b, 0x05, 0x06]
                && i + 22 + u16::from_le_bytes([tail[i + 20], tail[i + 21]]) as usize == tail_len
        })
        .ok_or_else(|| crate::tr!("Архив обновления повреждён (нет EOCD)", "Corrupt update archive (missing EOCD)").to_string())?;
    let eocd = &tail[eocd_pos..];
    let disk_num = u16::from_le_bytes([eocd[4], eocd[5]]);
    let cd_disk = u16::from_le_bytes([eocd[6], eocd[7]]);
    let disk_entries = u16::from_le_bytes([eocd[8], eocd[9]]) as usize;
    let entry_count = u16::from_le_bytes([eocd[10], eocd[11]]) as usize;
    let cd_size = u32::from_le_bytes([eocd[12], eocd[13], eocd[14], eocd[15]]) as u64;
    let cd_offset = u32::from_le_bytes([eocd[16], eocd[17], eocd[18], eocd[19]]) as u64;
    if disk_num != 0 || cd_disk != 0 || disk_entries != entry_count || entry_count == 0 || entry_count > 4096 {
        return Err(crate::tr!("Архив обновления повреждён", "Update archive has invalid EOCD").into());
    }
    if cd_offset.saturating_add(cd_size) > file_len || cd_size > 16 * 1024 * 1024 {
        return Err(crate::tr!("Архив обновления повреждён", "Update archive has invalid central directory").into());
    }

    file.seek(SeekFrom::Start(cd_offset))
        .map_err(|e| format!("zip seek cd: {e}"))?;
    let mut cd = vec![0u8; cd_size as usize];
    file.read_exact(&mut cd).map_err(|e| format!("zip read cd: {e}"))?;

    let mut pos = 0usize;
    let mut total_uncompressed = 0u64;
    let mut lh_buf = [0u8; 30];
    for _ in 0..entry_count {
        if pos + 46 > cd.len() || cd[pos..pos + 4] != [0x50, 0x4b, 0x01, 0x02] {
            return Err(crate::tr!("Архив обновления повреждён", "Corrupt central directory entry").into());
        }
        let ver_made_by = u16::from_le_bytes([cd[pos + 4], cd[pos + 5]]);
        let flags = u16::from_le_bytes([cd[pos + 8], cd[pos + 9]]);
        let method = u16::from_le_bytes([cd[pos + 10], cd[pos + 11]]);
        let comp_size = u32::from_le_bytes([cd[pos + 20], cd[pos + 21], cd[pos + 22], cd[pos + 23]]) as u64;
        let uncomp_size = u32::from_le_bytes([cd[pos + 24], cd[pos + 25], cd[pos + 26], cd[pos + 27]]) as u64;
        let name_len = u16::from_le_bytes([cd[pos + 28], cd[pos + 29]]) as usize;
        let extra_len = u16::from_le_bytes([cd[pos + 30], cd[pos + 31]]) as usize;
        let comment_len = u16::from_le_bytes([cd[pos + 32], cd[pos + 33]]) as usize;
        let ext_attr = u32::from_le_bytes([cd[pos + 38], cd[pos + 39], cd[pos + 40], cd[pos + 41]]);
        let lh_offset = u32::from_le_bytes([cd[pos + 42], cd[pos + 43], cd[pos + 44], cd[pos + 45]]) as u64;
        let name_start = pos + 46;
        let name_end = name_start + name_len;
        if name_end + extra_len + comment_len > cd.len() {
            return Err(crate::tr!("Архив обновления повреждён", "Truncated zip entry name").into());
        }
        // Reject Unix (3) and macOS/Darwin (19) symlinks or special device/FIFO entries.
        let creator_os = ver_made_by >> 8;
        if creator_os == 3 || creator_os == 19 {
            let mode = (ext_attr >> 16) & 0o170000;
            if mode == 0o120000 || (mode != 0 && mode != 0o100000 && mode != 0o040000) {
                return Err(crate::tr!("Архив содержит недопустимый тип файла", "Archive contains a symlink or special file").into());
            }
        }
        let cd_name_bytes = &cd[name_start..name_end];
        let raw_name = std::str::from_utf8(cd_name_bytes)
            .map_err(|_| crate::tr!("Некорректное имя файла в архиве", "Invalid UTF-8 filename in archive").to_string())?;
        let trimmed = raw_name.trim_end_matches(['/', '\\']);
        if !trimmed.is_empty() {
            crate::apply::sanitize_rel_path(trimmed)?;
        }

        // Cross-check Local File Header against Central Directory (prevents tar.exe parser differentials).
        if lh_offset.saturating_add(30) > cd_offset {
            return Err(crate::tr!("Архив обновления повреждён", "Invalid local file header offset").into());
        }
        file.seek(SeekFrom::Start(lh_offset))
            .map_err(|e| format!("zip seek lfh: {e}"))?;
        file.read_exact(&mut lh_buf).map_err(|e| format!("zip read lfh: {e}"))?;
        if lh_buf[0..4] != [0x50, 0x4b, 0x03, 0x04] {
            return Err(crate::tr!("Архив обновления повреждён", "Invalid local file header signature").into());
        }
        let lh_flags = u16::from_le_bytes([lh_buf[6], lh_buf[7]]);
        let lh_method = u16::from_le_bytes([lh_buf[8], lh_buf[9]]);
        let lh_uncomp = u32::from_le_bytes([lh_buf[22], lh_buf[23], lh_buf[24], lh_buf[25]]) as u64;
        let lh_name_len = u16::from_le_bytes([lh_buf[26], lh_buf[27]]) as usize;
        let lh_extra_len = u16::from_le_bytes([lh_buf[28], lh_buf[29]]) as u64;
        if lh_method != method || lh_name_len != name_len || ((flags & 0x08) == 0 && (lh_flags & 0x08) == 0 && lh_uncomp != uncomp_size) {
            return Err(crate::tr!("Несоответствие заголовков архива", "ZIP central/local header mismatch").into());
        }
        let data_end = lh_offset
            .saturating_add(30)
            .saturating_add(lh_name_len as u64)
            .saturating_add(lh_extra_len)
            .saturating_add(comp_size);
        if data_end > cd_offset {
            return Err(crate::tr!("Архив обновления повреждён", "ZIP entry overflows central directory").into());
        }
        let mut lh_name = vec![0u8; lh_name_len];
        file.read_exact(&mut lh_name).map_err(|e| format!("zip read lfh name: {e}"))?;
        if lh_name.as_slice() != cd_name_bytes {
            return Err(crate::tr!("Несоответствие имени файла в архиве", "ZIP local/central filename mismatch").into());
        }

        total_uncompressed = total_uncompressed.saturating_add(uncomp_size);
        if total_uncompressed > MAX_UNPACKED_BYTES {
            return Err(crate::tr!("Распакованный архив слишком большой", "Uncompressed archive exceeds size limit").into());
        }
        pos = name_end + extra_len + comment_len;
    }
    if pos != cd.len() {
        return Err(crate::tr!("Архив обновления повреждён", "Trailing data in ZIP central directory").into());
    }
    Ok(())
}

fn old_backup_path(path: &Path) -> PathBuf {
    let mut name = path.as_os_str().to_os_string();
    name.push(".old");
    PathBuf::from(name)
}

/// Atomically swaps `src` into `dst`, moving an existing `dst` to `backup`.
/// Returns `Ok(true)` if `dst` existed prior to replacement, `Ok(false)` if newly created.
fn replace_file(src: &Path, dst: &Path, backup: &Path) -> Result<bool, String> {
    let had_dst = dst.exists();
    if had_dst {
        crate::win::move_file_replace(dst, backup).map_err(|e| {
            crate::trf!(
                "Не удалось заменить {}: {e}",
                "Failed to replace {}: {e}",
                dst.file_name().and_then(|n| n.to_str()).unwrap_or("file")
            )
        })?;
    }
    if let Err(e) = crate::win::move_file_replace(src, dst) {
        if had_dst && backup.exists() {
            let _ = crate::win::move_file_replace(backup, dst);
        }
        return Err(crate::trf!(
            "Не удалось записать {}: {e}",
            "Failed to write {}: {e}",
            dst.file_name().and_then(|n| n.to_str()).unwrap_or("file")
        ));
    }
    Ok(had_dst)
}

fn verify_pe(path: &Path, min_bytes: u64) -> Result<(), String> {
    let meta = std::fs::symlink_metadata(path)
        .map_err(|e| crate::trf!("Ошибка проверки файла: {e}", "Failed to inspect file: {e}"))?;
    if !meta.file_type().is_file() || meta.len() < min_bytes {
        return Err(crate::tr!("Скачанный файл обновления повреждён", "Downloaded update binary is invalid or truncated").into());
    }
    let mut f = std::fs::File::open(path)
        .map_err(|e| crate::trf!("Ошибка открытия файла: {e}", "Failed to open file: {e}"))?;
    let mut dos = [0u8; 64];
    f.read_exact(&mut dos)
        .map_err(|e| crate::trf!("Ошибка чтения файла: {e}", "Failed to read file: {e}"))?;
    if &dos[0..2] != b"MZ" {
        return Err(crate::tr!("Скачанный файл не является исполняемым PE-файлом", "Downloaded file is not a valid Windows executable").into());
    }
    let pe_off = u32::from_le_bytes([dos[60], dos[61], dos[62], dos[63]]) as u64;
    if pe_off < 64 || pe_off + 4 > meta.len() {
        return Err(crate::tr!("Повреждён PE-заголовок обновления", "Invalid PE header in update binary").into());
    }
    f.seek(SeekFrom::Start(pe_off))
        .map_err(|e| crate::trf!("Ошибка чтения PE-заголовка: {e}", "Failed to seek PE header: {e}"))?;
    let mut pe_sig = [0u8; 4];
    f.read_exact(&mut pe_sig)
        .map_err(|e| crate::trf!("Ошибка чтения PE-заголовка: {e}", "Failed to read PE header: {e}"))?;
    if &pe_sig != b"PE\0\0" {
        return Err(crate::tr!("Скачанный файл не является исполняемым PE-файлом", "Downloaded file is not a valid PE binary").into());
    }
    Ok(())
}

fn extract_zip(zip_path: &Path, dest: &Path) -> Result<(), String> {
    let sys32 = system32_dir()?;
    let tar_exe = sys32.join("tar.exe");
    if tar_exe.is_file() {
        let tar_ok = Command::new(&tar_exe)
            .args(["-xf"])
            .arg(zip_path)
            .arg("-C")
            .arg(dest)
            .creation_flags(CREATE_NO_WINDOW)
            .status()
            .map(|s| s.success())
            .unwrap_or(false);
        if tar_ok {
            return Ok(());
        }
    }

    let ps_exe = sys32.join("WindowsPowerShell").join("v1.0").join("powershell.exe");
    if ps_exe.is_file() {
        // Clear any partial output left by a failed tar.exe extraction before retrying.
        let _ = std::fs::remove_dir_all(dest);
        std::fs::create_dir_all(dest)
            .map_err(|e| crate::trf!("Ошибка создания папки распаковки: {e}", "Failed to create extract folder: {e}"))?;
        let ps_ok = Command::new(&ps_exe)
            .args([
                "-NoProfile",
                "-NonInteractive",
                "-Command",
                "Expand-Archive -LiteralPath $env:DSL_UPDATE_ZIP -DestinationPath $env:DSL_UPDATE_DEST -Force",
            ])
            .env("DSL_UPDATE_ZIP", zip_path)
            .env("DSL_UPDATE_DEST", dest)
            .creation_flags(CREATE_NO_WINDOW)
            .status()
            .map(|s| s.success())
            .unwrap_or(false);
        if ps_ok {
            return Ok(());
        }
    }

    Err(crate::tr!("Не удалось распаковать архив обновления", "Failed to extract update archive").into())
}

fn find_file_recursive(dir: &Path, wanted_name: &str) -> Option<PathBuf> {
    let entries = std::fs::read_dir(dir).ok()?;
    for entry in entries.flatten() {
        let p = entry.path();
        let Ok(ft) = entry.file_type() else { continue };
        if ft.is_symlink() {
            continue;
        }
        if ft.is_file() {
            if let Some(name) = p.file_name().and_then(|n| n.to_str()) {
                if name.eq_ignore_ascii_case(wanted_name) {
                    return Some(p);
                }
            }
        } else if ft.is_dir() {
            if let Some(found) = find_file_recursive(&p, wanted_name) {
                return Some(found);
            }
        }
    }
    None
}

struct TempDirGuard(PathBuf);
impl Drop for TempDirGuard {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

/// Parses a `sha256sum` / `Get-FileHash` text manifest and returns the 32-byte digest for `zip_name`.
pub(crate) fn parse_sha256_manifest(text: &str, zip_name: &str) -> Option<[u8; 32]> {
    let mut single: Option<[u8; 32]> = None;
    let mut line_count = 0usize;
    for raw in text.lines() {
        let line = raw.trim().trim_start_matches('\u{feff}');
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let mut parts = line.split_whitespace();
        let Some(hex) = parts.next() else { continue };
        let Some(digest) = parse_hex_32(hex) else { continue };
        line_count += 1;
        if let Some(file) = parts.next() {
            let clean = file.trim_start_matches('*');
            let base = clean.rsplit(['/', '\\']).next().unwrap_or(clean);
            if !zip_name.is_empty() && base.eq_ignore_ascii_case(zip_name) {
                return Some(digest);
            }
        }
        single = Some(digest);
    }
    if line_count == 1 { single } else { None }
}

fn parse_hex_32(hex: &str) -> Option<[u8; 32]> {
    if hex.len() != 64 || !hex.is_ascii() {
        return None;
    }
    let mut out = [0u8; 32];
    for (i, slot) in out.iter_mut().enumerate() {
        *slot = u8::from_str_radix(&hex[i * 2..i * 2 + 2], 16).ok()?;
    }
    Some(out)
}

fn ct_eq(a: &[u8; 32], b: &[u8; 32]) -> bool {
    let mut diff = 0u8;
    for i in 0..32 {
        diff |= a[i] ^ b[i];
    }
    diff == 0
}

/// Minimal FIPS 180-4 SHA-256 implementation (zero external dependencies).
pub(crate) struct Sha256 {
    state: [u32; 8],
    buf: [u8; 64],
    buf_len: usize,
    total_len: u64,
}

impl Sha256 {
    const K: [u32; 64] = [
        0x428a2f98, 0x71374491, 0xb5c0fbcf, 0xe9b5dba5, 0x3956c25b, 0x59f111f1, 0x923f82a4, 0xab1c5ed5,
        0xd807aa98, 0x12835b01, 0x243185be, 0x550c7dc3, 0x72be5d74, 0x80deb1fe, 0x9bdc06a7, 0xc19bf174,
        0xe49b69c1, 0xefbe4786, 0x0fc19dc6, 0x240ca1cc, 0x2de92c6f, 0x4a7484aa, 0x5cb0a9dc, 0x76f988da,
        0x983e5152, 0xa831c66d, 0xb00327c8, 0xbf597fc7, 0xc6e00bf3, 0xd5a79147, 0x06ca6351, 0x14292967,
        0x27b70a85, 0x2e1b2138, 0x4d2c6dfc, 0x53380d13, 0x650a7354, 0x766a0abb, 0x81c2c92e, 0x92722c85,
        0xa2bfe8a1, 0xa81a664b, 0xc24b8b70, 0xc76c51a3, 0xd192e819, 0xd6990624, 0xf40e3585, 0x106aa070,
        0x19a4c116, 0x1e376c08, 0x2748774c, 0x34b0bcb5, 0x391c0cb3, 0x4ed8aa4a, 0x5b9cca4f, 0x682e6ff3,
        0x748f82ee, 0x78a5636f, 0x84c87814, 0x8cc70208, 0x90befffa, 0xa4506ceb, 0xbef9a3f7, 0xc67178f2,
    ];

    pub(crate) fn new() -> Self {
        Self {
            state: [
                0x6a09e667, 0xbb67ae85, 0x3c6ef372, 0xa54ff53a,
                0x510e527f, 0x9b05688c, 0x1f83d9ab, 0x5be0cd19,
            ],
            buf: [0u8; 64],
            buf_len: 0,
            total_len: 0,
        }
    }

    pub(crate) fn update(&mut self, mut data: &[u8]) {
        self.total_len = self.total_len.wrapping_add(data.len() as u64);
        if self.buf_len > 0 {
            let take = (64 - self.buf_len).min(data.len());
            self.buf[self.buf_len..self.buf_len + take].copy_from_slice(&data[..take]);
            self.buf_len += take;
            data = &data[take..];
            if self.buf_len == 64 {
                let block = self.buf;
                self.compress(&block);
                self.buf_len = 0;
            }
        }
        while data.len() >= 64 {
            let block: [u8; 64] = data[..64].try_into().unwrap();
            self.compress(&block);
            data = &data[64..];
        }
        if !data.is_empty() {
            self.buf[..data.len()].copy_from_slice(data);
            self.buf_len = data.len();
        }
    }

    pub(crate) fn finalize(mut self) -> [u8; 32] {
        let bit_len = self.total_len.wrapping_mul(8);
        self.update(&[0x80]);
        if self.buf_len > 56 {
            let zeros = [0u8; 64];
            self.update(&zeros[..64 - self.buf_len]);
        }
        let zeros = [0u8; 56];
        if self.buf_len < 56 {
            self.update(&zeros[..56 - self.buf_len]);
        }
        self.update(&bit_len.to_be_bytes());
        let mut out = [0u8; 32];
        for (i, &w) in self.state.iter().enumerate() {
            out[i * 4..i * 4 + 4].copy_from_slice(&w.to_be_bytes());
        }
        out
    }

    fn compress(&mut self, block: &[u8; 64]) {
        let mut w = [0u32; 64];
        for i in 0..16 {
            w[i] = u32::from_be_bytes([block[i * 4], block[i * 4 + 1], block[i * 4 + 2], block[i * 4 + 3]]);
        }
        for i in 16..64 {
            let s0 = w[i - 15].rotate_right(7) ^ w[i - 15].rotate_right(18) ^ (w[i - 15] >> 3);
            let s1 = w[i - 2].rotate_right(17) ^ w[i - 2].rotate_right(19) ^ (w[i - 2] >> 10);
            w[i] = w[i - 16].wrapping_add(s0).wrapping_add(w[i - 7]).wrapping_add(s1);
        }
        let [mut a, mut b, mut c, mut d, mut e, mut f, mut g, mut h] = self.state;
        for i in 0..64 {
            let s1 = e.rotate_right(6) ^ e.rotate_right(11) ^ e.rotate_right(25);
            let ch = (e & f) ^ ((!e) & g);
            let temp1 = h.wrapping_add(s1).wrapping_add(ch).wrapping_add(Self::K[i]).wrapping_add(w[i]);
            let s0 = a.rotate_right(2) ^ a.rotate_right(13) ^ a.rotate_right(22);
            let maj = (a & b) ^ (a & c) ^ (b & c);
            let temp2 = s0.wrapping_add(maj);

            h = g;
            g = f;
            f = e;
            e = d.wrapping_add(temp1);
            d = c;
            c = b;
            b = a;
            a = temp1.wrapping_add(temp2);
        }
        let deltas = [a, b, c, d, e, f, g, h];
        for i in 0..8 {
            self.state[i] = self.state[i].wrapping_add(deltas[i]);
        }
    }
}

#[derive(Debug, PartialEq, Eq)]
enum PreIdent {
    Num(u64),
    Text(String),
}

impl Ord for PreIdent {
    fn cmp(&self, other: &Self) -> std::cmp::Ordering {
        use std::cmp::Ordering;
        match (self, other) {
            (PreIdent::Num(a), PreIdent::Num(b)) => a.cmp(b),
            // SemVer 2.0.0: numeric identifiers always have lower precedence than non-numeric.
            (PreIdent::Num(_), PreIdent::Text(_)) => Ordering::Less,
            (PreIdent::Text(_), PreIdent::Num(_)) => Ordering::Greater,
            (PreIdent::Text(a), PreIdent::Text(b)) => a.cmp(b),
        }
    }
}

impl PartialOrd for PreIdent {
    fn partial_cmp(&self, other: &Self) -> Option<std::cmp::Ordering> {
        Some(self.cmp(other))
    }
}

#[derive(Debug, PartialEq, Eq)]
struct ParsedVersion {
    core: Vec<u32>,
    prerelease: Option<Vec<PreIdent>>,
}

impl Ord for ParsedVersion {
    fn cmp(&self, other: &Self) -> std::cmp::Ordering {
        use std::cmp::Ordering;
        match self.core.cmp(&other.core) {
            Ordering::Equal => match (&self.prerelease, &other.prerelease) {
                (None, None) => Ordering::Equal,
                // Stable release has higher precedence than pre-release of the same core version.
                (None, Some(_)) => Ordering::Greater,
                (Some(_), None) => Ordering::Less,
                (Some(a), Some(b)) => a.cmp(b),
            },
            ord => ord,
        }
    }
}

impl PartialOrd for ParsedVersion {
    fn partial_cmp(&self, other: &Self) -> Option<std::cmp::Ordering> {
        Some(self.cmp(other))
    }
}

/// Parses a semver-like version string (`"v1.2.3"`, `"1.2.0-rc1"`, `"0.10"`) into
/// numeric parts (trailing zeroes stripped) plus optional pre-release identifiers.
fn parse_version(raw: &str) -> Option<ParsedVersion> {
    let s = raw.trim().trim_start_matches(['v', 'V']);
    let without_build = s.split('+').next()?;
    let (core_str, pre_str) = match without_build.split_once('-') {
        Some((c, p)) => (c, Some(p)),
        None => (without_build, None),
    };
    if core_str.is_empty() {
        return None;
    }
    let mut core: Vec<u32> = core_str
        .split('.')
        .map(|p| p.parse::<u32>().ok())
        .collect::<Option<Vec<_>>>()?;
    while core.len() > 1 && core.last() == Some(&0) {
        core.pop();
    }
    let prerelease = match pre_str {
        Some(p) => {
            if p.is_empty() {
                return None;
            }
            let mut idents = Vec::new();
            for part in p.split('.') {
                if part.is_empty() {
                    return None;
                }
                if part.bytes().all(|b| b.is_ascii_digit()) {
                    idents.push(PreIdent::Num(part.parse::<u64>().ok()?));
                } else {
                    idents.push(PreIdent::Text(part.to_ascii_lowercase()));
                }
            }
            Some(idents)
        }
        None => None,
    };
    Some(ParsedVersion { core, prerelease })
}

/// True when `latest` represents a strictly newer version than `current`.
pub fn is_newer(current: &str, latest: &str) -> bool {
    match (parse_version(current), parse_version(latest)) {
        (Some(cur), Some(lat)) => lat > cur,
        _ => false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn hex(bytes: &[u8]) -> String {
        let mut s = String::with_capacity(bytes.len() * 2);
        for b in bytes {
            use std::fmt::Write;
            let _ = write!(&mut s, "{b:02x}");
        }
        s
    }

    #[test]
    fn sha256_matches_nist_vectors() {
        let h = Sha256::new();
        assert_eq!(hex(&h.finalize()), "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855");

        let mut h = Sha256::new();
        h.update(b"abc");
        assert_eq!(hex(&h.finalize()), "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad");

        let mut h = Sha256::new();
        h.update(b"abcdbcdecdefdefgefghfghighijhijkijkljklmklmnlmnomnopnopq");
        assert_eq!(hex(&h.finalize()), "248d6a61d20638b8e5c026930c3e6039a33ce45964ff2167f6ecedd419db06c1");

        // Chunked multi-block input.
        let mut h = Sha256::new();
        for _ in 0..10 {
            h.update(&[b'a'; 100]);
        }
        let mut h2 = Sha256::new();
        h2.update(&[b'a'; 1000]);
        assert_eq!(h.finalize(), h2.finalize());
    }

    #[test]
    fn sha256_manifest_parsing() {
        let digest = "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad";
        let manifest = format!("Algorithm: SHA256\nnot-a-hash header\n{digest}  dota-skins-launcher-v1.5.0.zip\n");
        let parsed = parse_sha256_manifest(&manifest, "dota-skins-launcher-v1.5.0.zip").unwrap();
        assert_eq!(hex(&parsed), digest);
        assert!(parse_sha256_manifest("not-a-hash file.zip", "file.zip").is_none());
    }

    #[test]
    fn release_url_validation_and_semver() {
        assert!(valid_release_download_url("https://github.com/rcvv11/dota-skins-launcher/releases/download/v1.5.0/app.zip"));
        assert!(!valid_release_download_url("https://evil.example/app.zip"));
        assert!(!valid_release_download_url("https://github.com/rcvv11/dota-skins-launcher/releases/download/../evil.zip"));
        assert!(is_newer("0.1.0", "v1.5.1"));
        assert!(!is_newer("1.2.0", "v1.2"));
        assert!(!is_newer("1.5.1", "v1.5.0"));
        assert!(is_newer("1.2.0-rc1", "1.2.0"));
        assert!(!is_newer("1.2.0", "1.2.0-rc1"));
        assert!(is_newer("1.2.0-alpha", "1.2.0-beta"));
        assert!(is_newer("1.2.0-rc.2", "1.2.0-rc.10"));
        assert!(!is_newer("1.2.0+build1", "1.2.0+build2"));
    }

    fn build_minimal_zip_with_names(lh_name_str: &str, cd_name_str: &str, ver_made_by: u16, ext_attr: u32) -> Vec<u8> {
        let lh_name = lh_name_str.as_bytes();
        let cd_name = cd_name_str.as_bytes();
        let mut z = Vec::new();
        // Local file header (empty stored file)
        z.extend_from_slice(&[0x50, 0x4b, 0x03, 0x04]);
        z.extend_from_slice(&20u16.to_le_bytes());
        z.extend_from_slice(&0u16.to_le_bytes());
        z.extend_from_slice(&0u16.to_le_bytes());
        z.extend_from_slice(&0u32.to_le_bytes());
        z.extend_from_slice(&0u32.to_le_bytes());
        z.extend_from_slice(&0u32.to_le_bytes());
        z.extend_from_slice(&0u32.to_le_bytes());
        z.extend_from_slice(&(lh_name.len() as u16).to_le_bytes());
        z.extend_from_slice(&0u16.to_le_bytes());
        z.extend_from_slice(lh_name);
        let cd_off = z.len() as u32;
        // Central directory header
        z.extend_from_slice(&[0x50, 0x4b, 0x01, 0x02]);
        z.extend_from_slice(&ver_made_by.to_le_bytes());
        z.extend_from_slice(&20u16.to_le_bytes());
        z.extend_from_slice(&0u16.to_le_bytes());
        z.extend_from_slice(&0u16.to_le_bytes());
        z.extend_from_slice(&0u32.to_le_bytes());
        z.extend_from_slice(&0u32.to_le_bytes());
        z.extend_from_slice(&0u32.to_le_bytes());
        z.extend_from_slice(&0u32.to_le_bytes());
        z.extend_from_slice(&(cd_name.len() as u16).to_le_bytes());
        z.extend_from_slice(&0u16.to_le_bytes());
        z.extend_from_slice(&0u16.to_le_bytes());
        z.extend_from_slice(&0u16.to_le_bytes());
        z.extend_from_slice(&0u16.to_le_bytes());
        z.extend_from_slice(&ext_attr.to_le_bytes());
        z.extend_from_slice(&0u32.to_le_bytes());
        z.extend_from_slice(cd_name);
        let cd_size = (z.len() as u32) - cd_off;
        // EOCD
        z.extend_from_slice(&[0x50, 0x4b, 0x05, 0x06]);
        z.extend_from_slice(&0u16.to_le_bytes());
        z.extend_from_slice(&0u16.to_le_bytes());
        z.extend_from_slice(&1u16.to_le_bytes());
        z.extend_from_slice(&1u16.to_le_bytes());
        z.extend_from_slice(&cd_size.to_le_bytes());
        z.extend_from_slice(&cd_off.to_le_bytes());
        z.extend_from_slice(&0u16.to_le_bytes());
        z
    }

    fn build_minimal_zip(entry_name: &str, ver_made_by: u16, ext_attr: u32) -> Vec<u8> {
        build_minimal_zip_with_names(entry_name, entry_name, ver_made_by, ext_attr)
    }

    #[test]
    fn zip_validator_blocks_zip_slip_and_symlinks() {
        let dir = std::env::temp_dir().join(format!("dsl-zip-test-{}", std::process::id()));
        let _ = std::fs::create_dir_all(&dir);
        let _guard = TempDirGuard(dir.clone());

        let ok_zip = dir.join("ok.zip");
        std::fs::write(&ok_zip, build_minimal_zip("pkg/dota-skins-launcher.exe", 0, 0)).unwrap();
        assert!(validate_zip_entries(&ok_zip).is_ok());

        let slip_zip = dir.join("slip.zip");
        std::fs::write(&slip_zip, build_minimal_zip("../evil.exe", 0, 0)).unwrap();
        assert!(validate_zip_entries(&slip_zip).is_err());

        let sym_zip = dir.join("sym.zip");
        std::fs::write(&sym_zip, build_minimal_zip("pkg/link", 3 << 8, 0o120777 << 16)).unwrap();
        assert!(validate_zip_entries(&sym_zip).is_err());

        // macOS/Darwin symlink (ver_made_by >> 8 == 19)
        let mac_sym = dir.join("mac_sym.zip");
        std::fs::write(&mac_sym, build_minimal_zip("pkg/link", 19 << 8, 0o120777 << 16)).unwrap();
        assert!(validate_zip_entries(&mac_sym).is_err());

        // Local/Central filename differential
        let diff_zip = dir.join("diff.zip");
        std::fs::write(
            &diff_zip,
            build_minimal_zip_with_names("../evil.exe", "pkg/safe.exe", 0, 0),
        )
        .unwrap();
        assert!(validate_zip_entries(&diff_zip).is_err());
    }
}
