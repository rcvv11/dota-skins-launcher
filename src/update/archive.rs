//! Inspect both ZIP headers before invoking system extraction tools.
use crate::s2res::{rd_u16, rd_u32};
use std::io::{Read, Seek, SeekFrom};
use std::os::windows::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::Command;
const CREATE_NO_WINDOW: u32 = 0x0800_0000;
const MAX_UNPACKED_BYTES: u64 = 256 * 1024 * 1024;

fn system32_dir() -> Result<PathBuf, String> {
    crate::win::system_directory().ok_or_else(|| {
        crate::tr!(
            "Не удалось определить папку System32",
            "Failed to locate System32"
        )
        .into()
    })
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
    file.read_exact(&mut tail)
        .map_err(|e| format!("zip read: {e}"))?;

    // Find End of Central Directory (PK\x05\x06) whose comment_len reaches exact EOF.
    let eocd_pos = (0..=tail_len - 22)
        .rev()
        .find(|&i| {
            tail[i..i + 4] == [0x50, 0x4b, 0x05, 0x06]
                && rd_u16(&tail, i + 20).is_some_and(|n| i + 22 + n as usize == tail_len)
        })
        .ok_or_else(|| {
            crate::tr!(
                "Архив обновления повреждён (нет EOCD)",
                "Corrupt update archive (missing EOCD)"
            )
            .to_string()
        })?;
    let eocd = &tail[eocd_pos..];
    let bad_eocd = || {
        crate::tr!(
            "Архив обновления повреждён",
            "Update archive has invalid EOCD"
        )
        .to_string()
    };
    let disk_num = rd_u16(eocd, 4).ok_or_else(bad_eocd)?;
    let cd_disk = rd_u16(eocd, 6).ok_or_else(bad_eocd)?;
    let disk_entries = rd_u16(eocd, 8).ok_or_else(bad_eocd)? as usize;
    let entry_count = rd_u16(eocd, 10).ok_or_else(bad_eocd)? as usize;
    let cd_size = rd_u32(eocd, 12).ok_or_else(bad_eocd)? as u64;
    let cd_offset = rd_u32(eocd, 16).ok_or_else(bad_eocd)? as u64;
    if disk_num != 0
        || cd_disk != 0
        || disk_entries != entry_count
        || entry_count == 0
        || entry_count > 4096
    {
        return Err(bad_eocd());
    }
    if cd_offset.saturating_add(cd_size) > file_len || cd_size > 16 * 1024 * 1024 {
        return Err(crate::tr!(
            "Архив обновления повреждён",
            "Update archive has invalid central directory"
        )
        .into());
    }

    file.seek(SeekFrom::Start(cd_offset))
        .map_err(|e| format!("zip seek cd: {e}"))?;
    let mut cd = vec![0u8; cd_size as usize];
    file.read_exact(&mut cd)
        .map_err(|e| format!("zip read cd: {e}"))?;

    let mut pos = 0usize;
    let mut total_uncompressed = 0u64;
    let mut lh_buf = [0u8; 30];
    for _ in 0..entry_count {
        let bad_cd = || {
            crate::tr!(
                "Архив обновления повреждён",
                "Corrupt central directory entry"
            )
            .to_string()
        };
        if pos + 46 > cd.len() || cd[pos..pos + 4] != [0x50, 0x4b, 0x01, 0x02] {
            return Err(bad_cd());
        }
        let ver_made_by = rd_u16(&cd, pos + 4).ok_or_else(bad_cd)?;
        let flags = rd_u16(&cd, pos + 8).ok_or_else(bad_cd)?;
        let method = rd_u16(&cd, pos + 10).ok_or_else(bad_cd)?;
        let comp_size = rd_u32(&cd, pos + 20).ok_or_else(bad_cd)? as u64;
        let uncomp_size = rd_u32(&cd, pos + 24).ok_or_else(bad_cd)? as u64;
        let name_len = rd_u16(&cd, pos + 28).ok_or_else(bad_cd)? as usize;
        let extra_len = rd_u16(&cd, pos + 30).ok_or_else(bad_cd)? as usize;
        let comment_len = rd_u16(&cd, pos + 32).ok_or_else(bad_cd)? as usize;
        let ext_attr = rd_u32(&cd, pos + 38).ok_or_else(bad_cd)?;
        let lh_offset = rd_u32(&cd, pos + 42).ok_or_else(bad_cd)? as u64;
        let name_start = pos + 46;
        let name_end = name_start + name_len;
        if name_end + extra_len + comment_len > cd.len() {
            return Err(
                crate::tr!("Архив обновления повреждён", "Truncated zip entry name").into(),
            );
        }
        // Reject Unix (3) and macOS/Darwin (19) symlinks or special device/FIFO entries.
        let creator_os = ver_made_by >> 8;
        if creator_os == 3 || creator_os == 19 {
            let mode = (ext_attr >> 16) & 0o170000;
            if mode == 0o120000 || (mode != 0 && mode != 0o100000 && mode != 0o040000) {
                return Err(crate::tr!(
                    "Архив содержит недопустимый тип файла",
                    "Archive contains a symlink or special file"
                )
                .into());
            }
        }
        let cd_name_bytes = &cd[name_start..name_end];
        let raw_name = std::str::from_utf8(cd_name_bytes).map_err(|_| {
            crate::tr!(
                "Некорректное имя файла в архиве",
                "Invalid UTF-8 filename in archive"
            )
            .to_string()
        })?;
        let trimmed = raw_name.trim_end_matches(['/', '\\']);
        if !trimmed.is_empty() {
            crate::apply::sanitize_rel_path(trimmed)?;
        }

        // Cross-check Local File Header against Central Directory (prevents tar.exe parser differentials).
        if lh_offset.saturating_add(30) > cd_offset {
            return Err(crate::tr!(
                "Архив обновления повреждён",
                "Invalid local file header offset"
            )
            .into());
        }
        file.seek(SeekFrom::Start(lh_offset))
            .map_err(|e| format!("zip seek lfh: {e}"))?;
        file.read_exact(&mut lh_buf)
            .map_err(|e| format!("zip read lfh: {e}"))?;
        let bad_lh = || {
            crate::tr!(
                "Архив обновления повреждён",
                "Invalid local file header signature"
            )
            .to_string()
        };
        if lh_buf[0..4] != [0x50, 0x4b, 0x03, 0x04] {
            return Err(bad_lh());
        }
        let lh_flags = rd_u16(&lh_buf, 6).ok_or_else(bad_lh)?;
        let lh_method = rd_u16(&lh_buf, 8).ok_or_else(bad_lh)?;
        let lh_uncomp = rd_u32(&lh_buf, 22).ok_or_else(bad_lh)? as u64;
        let lh_name_len = rd_u16(&lh_buf, 26).ok_or_else(bad_lh)? as usize;
        let lh_extra_len = rd_u16(&lh_buf, 28).ok_or_else(bad_lh)? as u64;
        if lh_method != method
            || lh_name_len != name_len
            || ((flags & 0x08) == 0 && (lh_flags & 0x08) == 0 && lh_uncomp != uncomp_size)
        {
            return Err(crate::tr!(
                "Несоответствие заголовков архива",
                "ZIP central/local header mismatch"
            )
            .into());
        }
        let data_end = lh_offset
            .saturating_add(30)
            .saturating_add(lh_name_len as u64)
            .saturating_add(lh_extra_len)
            .saturating_add(comp_size);
        if data_end > cd_offset {
            return Err(crate::tr!(
                "Архив обновления повреждён",
                "ZIP entry overflows central directory"
            )
            .into());
        }
        let mut lh_name = vec![0u8; lh_name_len];
        file.read_exact(&mut lh_name)
            .map_err(|e| format!("zip read lfh name: {e}"))?;
        if lh_name.as_slice() != cd_name_bytes {
            return Err(crate::tr!(
                "Несоответствие имени файла в архиве",
                "ZIP local/central filename mismatch"
            )
            .into());
        }

        total_uncompressed = total_uncompressed.saturating_add(uncomp_size);
        if total_uncompressed > MAX_UNPACKED_BYTES {
            return Err(crate::tr!(
                "Распакованный архив слишком большой",
                "Uncompressed archive exceeds size limit"
            )
            .into());
        }
        pos = name_end + extra_len + comment_len;
    }
    if pos != cd.len() {
        return Err(crate::tr!(
            "Архив обновления повреждён",
            "Trailing data in ZIP central directory"
        )
        .into());
    }
    Ok(())
}

pub(super) fn verify_pe(path: &Path, min_bytes: u64) -> Result<(), String> {
    let meta = std::fs::symlink_metadata(path)
        .map_err(|e| crate::trf!("Ошибка проверки файла: {e}", "Failed to inspect file: {e}"))?;
    if !meta.file_type().is_file() || meta.len() < min_bytes {
        return Err(crate::tr!(
            "Скачанный файл обновления повреждён",
            "Downloaded update binary is invalid or truncated"
        )
        .into());
    }
    let mut f = std::fs::File::open(path)
        .map_err(|e| crate::trf!("Ошибка открытия файла: {e}", "Failed to open file: {e}"))?;
    let mut dos = [0u8; 64];
    f.read_exact(&mut dos)
        .map_err(|e| crate::trf!("Ошибка чтения файла: {e}", "Failed to read file: {e}"))?;
    if &dos[0..2] != b"MZ" {
        return Err(crate::tr!(
            "Скачанный файл не является исполняемым PE-файлом",
            "Downloaded file is not a valid Windows executable"
        )
        .into());
    }
    let pe_off = u32::from_le_bytes([dos[60], dos[61], dos[62], dos[63]]) as u64;
    if pe_off < 64 || pe_off + 4 > meta.len() {
        return Err(crate::tr!(
            "Повреждён PE-заголовок обновления",
            "Invalid PE header in update binary"
        )
        .into());
    }
    f.seek(SeekFrom::Start(pe_off)).map_err(|e| {
        crate::trf!(
            "Ошибка чтения PE-заголовка: {e}",
            "Failed to seek PE header: {e}"
        )
    })?;
    let mut pe_sig = [0u8; 4];
    f.read_exact(&mut pe_sig).map_err(|e| {
        crate::trf!(
            "Ошибка чтения PE-заголовка: {e}",
            "Failed to read PE header: {e}"
        )
    })?;
    if &pe_sig != b"PE\0\0" {
        return Err(crate::tr!(
            "Скачанный файл не является исполняемым PE-файлом",
            "Downloaded file is not a valid PE binary"
        )
        .into());
    }
    Ok(())
}

pub(super) fn extract_zip(zip_path: &Path, dest: &Path) -> Result<(), String> {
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

    let ps_exe = sys32
        .join("WindowsPowerShell")
        .join("v1.0")
        .join("powershell.exe");
    if ps_exe.is_file() {
        // Clear any partial output left by a failed tar.exe extraction before retrying.
        let _ = std::fs::remove_dir_all(dest);
        std::fs::create_dir_all(dest).map_err(|e| {
            crate::trf!(
                "Ошибка создания папки распаковки: {e}",
                "Failed to create extract folder: {e}"
            )
        })?;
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

    Err(crate::tr!(
        "Не удалось распаковать архив обновления",
        "Failed to extract update archive"
    )
    .into())
}

pub(super) fn find_file_recursive(dir: &Path, wanted_name: &str) -> Option<PathBuf> {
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
