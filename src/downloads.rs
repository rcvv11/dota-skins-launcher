//! Files the launcher fetches by itself on first start: Source2Viewer-CLI
//! (ValveResourceFormat, MIT) for the 3D preview, item colourings and glows.
//! The item catalog is built by gencatalog (app.rs), which downloads the
//! public item schema itself.

use std::io::Read;
use std::path::PathBuf;

/// Latest Windows build of the CLI from the project's GitHub releases.
const VRF_CLI_URL: &str =
    "https://github.com/ValveResourceFormat/ValveResourceFormat/releases/latest/download/cli-windows-x64.zip";

/// Where a downloaded CLI lives: `%APPDATA%\dota-skins\tools\vrf-cli`.
pub fn vrf_cli_dir() -> PathBuf {
    crate::config::app_dir().join("tools").join("vrf-cli")
}

/// Downloads and unpacks the CLI. Returns the path of the exe.
pub fn download_vrf_cli() -> Result<PathBuf, String> {
    let dir = vrf_cli_dir();
    std::fs::create_dir_all(&dir).map_err(|e| format!("{}: {e}", dir.display()))?;
    let _ = std::fs::remove_file(dir.with_extension("zip.part"));
    let zip = dir.with_extension("zip");

    let resp = ureq::get(VRF_CLI_URL)
        .set("User-Agent", "dota-skins-launcher")
        .call()
        .map_err(|e| crate::trf!("не удалось скачать Source2Viewer-CLI: {e}", "could not download Source2Viewer-CLI: {e}"))?;
    let mut bytes = Vec::new();
    resp.into_reader()
        .take(512 * 1024 * 1024)
        .read_to_end(&mut bytes)
        .map_err(|e| crate::trf!("загрузка Source2Viewer-CLI прервалась: {e}", "Source2Viewer-CLI download was interrupted: {e}"))?;
    std::fs::write(&zip, &bytes).map_err(|e| format!("{}: {e}", zip.display()))?;

    let unpack = unpack_zip(&zip, &dir);
    let _ = std::fs::remove_file(&zip);
    unpack?;

    let exe = dir.join(crate::preview::CLI_NAME);
    if exe.is_file() {
        return Ok(exe);
    }
    // Some release zips wrap the binary in a single top-level folder.
    if let Ok(entries) = std::fs::read_dir(&dir) {
        for entry in entries.flatten() {
            let nested = entry.path().join(crate::preview::CLI_NAME);
            if nested.is_file() {
                if std::fs::rename(&nested, &exe).is_ok() {
                    return Ok(exe);
                }
                return Ok(nested);
            }
        }
    }
    Err(crate::trf!("в архиве нет {}", "no {} in the archive", crate::preview::CLI_NAME))
}

fn unpack_zip(zip: &std::path::Path, dir: &std::path::Path) -> Result<(), String> {
    use std::os::windows::process::CommandExt;
    const CREATE_NO_WINDOW: u32 = 0x0800_0000;

    // 1. Windows 10/11 built-in bsdtar: fast, native, no console-buffer quirks.
    if let Ok(out) = std::process::Command::new("tar")
        .arg("-xf")
        .arg(zip)
        .arg("-C")
        .arg(dir)
        .creation_flags(CREATE_NO_WINDOW)
        .output()
    {
        if out.status.success() {
            return Ok(());
        }
    }

    // 2. Fallback: PowerShell Expand-Archive with .zip extension and disabled
    //    Write-Progress (avoids console buffer errors under CREATE_NO_WINDOW).
    let ps_quote = |p: &std::path::Path| p.to_string_lossy().replace('\'', "''");
    let out = std::process::Command::new("powershell")
        .args(["-NoProfile", "-NonInteractive", "-Command"])
        .arg(format!(
            "$ProgressPreference = 'SilentlyContinue'; Expand-Archive -LiteralPath '{}' -DestinationPath '{}' -Force",
            ps_quote(zip),
            ps_quote(dir)
        ))
        .creation_flags(CREATE_NO_WINDOW)
        .output()
        .map_err(|e| crate::trf!("не удалось распаковать Source2Viewer-CLI: {e}", "could not unpack Source2Viewer-CLI: {e}"))?;
    if out.status.success() {
        return Ok(());
    }
    let detail = String::from_utf8_lossy(&out.stderr).trim().to_string();
    if detail.is_empty() {
        Err(crate::tr!("не удалось распаковать Source2Viewer-CLI", "could not unpack Source2Viewer-CLI").into())
    } else {
        Err(crate::trf!("не удалось распаковать Source2Viewer-CLI: {detail}", "could not unpack Source2Viewer-CLI: {detail}"))
    }
}
