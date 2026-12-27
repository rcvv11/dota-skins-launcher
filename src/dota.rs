//! Dota 2 process control from the outside: is it running, close it politely,
//! start it again through Steam. No injection, no memory access.

use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

use crate::win;

const EXE: &str = "dota2.exe";
const APP_ID: &str = "570";

pub fn is_running() -> bool {
    !win::find_processes(EXE).is_empty()
}

/// Background thread that keeps a "Dota is running" flag fresh.
/// While Dota 2 is running, blocks on its process handle instead of polling
/// the Windows process table every 1.5 s.
pub fn spawn_watcher(ctx: eframe::egui::Context) -> Arc<AtomicBool> {
    let flag = Arc::new(AtomicBool::new(is_running()));
    let out = Arc::clone(&flag);
    std::thread::Builder::new()
        .name("dota-watcher".into())
        .spawn(move || loop {
            let pids = win::find_processes(EXE);
            let now = !pids.is_empty();
            let was = flag.swap(now, Ordering::SeqCst);
            if was != now {
                if was && !now {
                    crate::tray::restore_if_hidden();
                }
                ctx.request_repaint();
            }
            if let Some(&pid) = pids.first() {
                if !win::wait_for_process_exit(pid) {
                    std::thread::sleep(Duration::from_secs(3));
                }
            } else {
                std::thread::sleep(Duration::from_millis(1500));
            }
        })
        .ok();
    out
}

/// Sends WM_CLOSE to Dota's windows (like pressing ✕) and waits for it to exit.
/// Never force-kills: if Dota refuses, the caller gets an error instead.
pub fn close_gracefully(timeout: Duration) -> Result<(), String> {
    let pids = win::find_processes(EXE);
    if pids.is_empty() {
        return Ok(());
    }
    let asked: usize = pids.iter().map(|&pid| win::request_close(pid)).sum();
    if asked == 0 {
        return Err(crate::tr!(
            "не найдено окно Dota 2, закройте игру вручную",
            "Dota 2 window not found, close the game by hand"
        )
        .into());
    }
    let start = Instant::now();
    while start.elapsed() < timeout {
        if !is_running() {
            // let Steam notice the exit before we start the game again
            std::thread::sleep(Duration::from_secs(2));
            return Ok(());
        }
        std::thread::sleep(Duration::from_millis(500));
    }
    Err(crate::tr!(
        "Dota 2 не закрылась сама, закройте игру вручную и повторите",
        "Dota 2 did not close by itself, close the game by hand and try again"
    )
    .into())
}

/// steam.exe from the registry, falling back to the usual install path.
pub fn steam_exe() -> Option<PathBuf> {
    let from_registry = win::read_hkcu_string("Software\\Valve\\Steam", "SteamExe")
        .map(|s| PathBuf::from(s.replace('/', "\\")));
    from_registry
        .into_iter()
        .chain([PathBuf::from(r"C:\Program Files (x86)\Steam\steam.exe")])
        .find(|p| p.is_file())
}

const STEAM_ID64_BASE: u64 = 76_561_197_960_265_728;

/// Parses `Steam/config/loginusers.vdf` (`"users" { "<steamid64>" { ... } }`) and returns the
/// 32-bit Steam account ID of the active user (`MostRecent = 1` > `AutoLogin = 1` > latest `Timestamp`).
pub fn parse_loginusers_active_account(text: &str) -> Option<u32> {
    let mut depth = 0usize;
    let mut in_users = false;
    let mut pending: Option<&str> = None;

    let mut cur_acc: Option<u32> = None;
    let mut cur_most_recent = false;
    let mut cur_auto_login = false;
    let mut cur_timestamp = 0u64;

    let mut best: Option<((bool, bool, u64), u32)> = None;

    let mut lex = crate::vdf::Lexer::new(text);
    while let Some(tok) = lex.next() {
        match tok {
            crate::vdf::Tok::Open => {
                let key = pending.take().unwrap_or("");
                if depth == 0 {
                    in_users = key.eq_ignore_ascii_case("users");
                } else if depth == 1 && in_users {
                    cur_acc = key
                        .trim()
                        .parse::<u64>()
                        .ok()
                        .and_then(|id64| id64.checked_sub(STEAM_ID64_BASE))
                        .and_then(|acc| u32::try_from(acc).ok())
                        .filter(|&acc| acc > 0);
                    cur_most_recent = false;
                    cur_auto_login = false;
                    cur_timestamp = 0;
                }
                depth += 1;
            }
            crate::vdf::Tok::Close => {
                pending = None;
                depth = depth.saturating_sub(1);
                if depth == 1 && in_users {
                    if let Some(acc) = cur_acc.take() {
                        let rank = (cur_most_recent, cur_auto_login, cur_timestamp);
                        if best.is_none_or(|(b_rank, _)| rank > b_rank) {
                            best = Some((rank, acc));
                        }
                    }
                } else if depth == 0 {
                    in_users = false;
                }
            }
            crate::vdf::Tok::Str(word) => {
                if depth == 2 && in_users && cur_acc.is_some() {
                    match pending.take() {
                        Some(key) => {
                            let val = word.trim();
                            if key.eq_ignore_ascii_case("mostrecent") {
                                cur_most_recent = val == "1";
                            } else if key.eq_ignore_ascii_case("autologin") {
                                cur_auto_login = val == "1";
                            } else if key.eq_ignore_ascii_case("timestamp") {
                                cur_timestamp = val.parse().unwrap_or(0);
                            }
                        }
                        None => pending = Some(word),
                    }
                } else if depth == 0 || (depth == 1 && in_users) {
                    pending = Some(word);
                } else {
                    pending = None;
                }
            }
        }
    }

    best.map(|(_, acc)| acc)
}

/// Returns the 32-bit Steam account ID of the currently signed-in user:
/// 1. Live `steam.exe` session via `HKCU\Software\Valve\Steam\ActiveProcess` (`ActiveUser` + live `pid`).
/// 2. `<Steam>/config/loginusers.vdf` (`MostRecent = 1` > `AutoLogin = 1` > latest `Timestamp`).
pub fn active_steam_account_id(hint_path: Option<&Path>) -> Option<u32> {
    if let (Some(pid), Some(user)) = (
        win::read_hkcu_dword("Software\\Valve\\Steam\\ActiveProcess", "pid"),
        win::read_hkcu_dword("Software\\Valve\\Steam\\ActiveProcess", "ActiveUser"),
    ) {
        if pid > 0 && user > 0 && win::find_processes("steam.exe").contains(&pid) {
            return Some(user);
        }
    }
    let mut roots: Vec<PathBuf> = Vec::new();
    if let Some(steam_dir) = steam_exe().and_then(|p| p.parent().map(Path::to_path_buf)) {
        roots.push(steam_dir);
    }
    if let Some(p) = hint_path {
        if let Some(steamapps) = p.ancestors().find(|a| {
            a.file_name()
                .is_some_and(|n| n.eq_ignore_ascii_case("steamapps"))
        }) {
            if let Some(root) = steamapps.parent() {
                if !roots.iter().any(|r| r == root) {
                    roots.push(root.to_path_buf());
                }
            }
        }
    }
    for root in roots {
        if let Ok(text) = std::fs::read_to_string(root.join("config").join("loginusers.vdf")) {
            if let Some(acc) = parse_loginusers_active_account(&text) {
                return Some(acc);
            }
        }
    }
    None
}

/// Opens Steam's Downloads page so the user can update or verify Dota 2.
pub fn open_steam_downloads() {
    if let Some(steam) = steam_exe() {
        if Command::new(steam)
            .arg("steam://open/downloads")
            .spawn()
            .is_ok()
        {
            return;
        }
    }
    win::open_steam_uri("steam://open/downloads");
}

/// Starts Dota through Steam (`steam.exe -applaunch 570 <args>`), so the
/// launch options set in Steam still apply; falls back to dota2.exe directly.
pub fn launch(dota_exe: &str, args: &str) -> Result<String, String> {
    check_installation(dota_exe)?;
    if !Path::new(dota_exe).is_file() {
        return Err(crate::trf!(
            "Файл dota2.exe не найден ({dota_exe}) — запуск отменён.",
            "dota2.exe not found ({dota_exe}) — launch cancelled."
        ));
    }
    let parts = split_args(args);
    if let Some(steam) = steam_exe() {
        Command::new(&steam)
            .arg("-applaunch")
            .arg(APP_ID)
            .args(&parts)
            .spawn()
            .map_err(|e| {
                crate::trf!(
                    "не удалось запустить Steam: {e}",
                    "could not start Steam: {e}"
                )
            })?;
        return Ok(crate::trf!(
            "Dota 2 запускается через Steam: {}",
            "Dota 2 is starting through Steam: {}",
            parts.join(" ")
        ));
    }
    let child = Command::new(dota_exe).args(&parts).spawn().map_err(|e| {
        crate::trf!(
            "не удалось запустить Dota 2: {e}",
            "could not start Dota 2: {e}"
        )
    })?;
    Ok(crate::trf!(
        "Dota 2 запущена напрямую (pid {}): {}",
        "Dota 2 started directly (pid {}): {}",
        child.id(),
        parts.join(" ")
    ))
}

/// Update / integrity status reported by Steam for AppID 570 (`appmanifest_570.acf` + registry).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SteamUpdateState {
    Ready,
    UpdateRequired,
    Updating,
    FilesDamaged,
}

/// Parses Steam's `appmanifest_570.acf` (`StateFlags`, `buildid`, `TargetBuildID`,
/// `StagingSize`) to detect pending, paused, or actively running updates.
pub fn parse_manifest_update_state(acf: &str) -> SteamUpdateState {
    const STATE_UNINSTALLED: u32 = 1 << 0;
    const STATE_UPDATE_REQUIRED: u32 = 1 << 1;
    const STATE_FILES_MISSING: u32 = 1 << 5;
    const STATE_FILES_CORRUPT: u32 = 1 << 7;
    const STATE_UPDATE_PAUSED: u32 = 1 << 9;
    // Active Steam download / staging / validation / committing / stopping states.
    // Note: `StateUpdatePaused` (1 << 9) is NOT active; it means the user paused
    // a required update and must resume it in Steam.
    const STATE_UPDATE_ACTIVE: u32 = (1 << 8)
        | (1 << 10)
        | (1 << 11)
        | (1 << 16)
        | (1 << 17)
        | (1 << 18)
        | (1 << 19)
        | (1 << 20)
        | (1 << 21)
        | (1 << 22)
        | (1 << 23);

    let mut state_flags: u32 = 0;
    let mut build_id = String::new();
    let mut target_build_id = String::new();
    let mut staging_size: u64 = 0;
    let mut depth = 0usize;
    let mut pending: Option<&str> = None;

    let mut lex = crate::vdf::Lexer::new(acf);
    while let Some(tok) = lex.next() {
        match tok {
            crate::vdf::Tok::Open => {
                pending = None;
                depth += 1;
            }
            crate::vdf::Tok::Close => {
                pending = None;
                depth = depth.saturating_sub(1);
            }
            crate::vdf::Tok::Str(word) => {
                if depth == 1 {
                    match pending.take() {
                        Some(key) => match key.to_ascii_lowercase().as_str() {
                            "stateflags" => state_flags = word.trim().parse().unwrap_or(0),
                            "buildid" => build_id = word.trim().to_string(),
                            "targetbuildid" => target_build_id = word.trim().to_string(),
                            "stagingsize" => staging_size = word.trim().parse().unwrap_or(0),
                            _ => {}
                        },
                        None => pending = Some(word),
                    }
                } else {
                    pending = None;
                }
            }
        }
    }

    if (state_flags & (STATE_FILES_MISSING | STATE_FILES_CORRUPT)) != 0 {
        return SteamUpdateState::FilesDamaged;
    }
    if (state_flags & STATE_UPDATE_ACTIVE) != 0 || staging_size > 0 {
        return SteamUpdateState::Updating;
    }
    let build_mismatch = !target_build_id.is_empty()
        && target_build_id != "0"
        && !build_id.is_empty()
        && target_build_id != build_id;
    if (state_flags & (STATE_UPDATE_REQUIRED | STATE_UNINSTALLED | STATE_UPDATE_PAUSED)) != 0
        || build_mismatch
    {
        return SteamUpdateState::UpdateRequired;
    }
    SteamUpdateState::Ready
}

/// Inspects Steam's registry flag and `steamapps/appmanifest_570.acf` for pending/active updates.
pub fn steam_update_state(dota_exe: &str) -> SteamUpdateState {
    if win::read_hkcu_dword("Software\\Valve\\Steam\\Apps\\570", "Updating") == Some(1) {
        return SteamUpdateState::Updating;
    }
    let Some(steamapps) = Path::new(dota_exe).ancestors().find(|p| {
        p.file_name()
            .is_some_and(|n| n.eq_ignore_ascii_case("steamapps"))
    }) else {
        return SteamUpdateState::Ready;
    };
    let Ok(text) = std::fs::read_to_string(steamapps.join("appmanifest_570.acf")) else {
        return SteamUpdateState::Ready;
    };
    parse_manifest_update_state(&text)
}

/// Returns an error cancelling launch whenever Steam reports that Dota 2 needs an update,
/// is currently updating/verifying, or has missing/corrupt files.
pub fn check_update_required(dota_exe: &str) -> Result<(), String> {
    match steam_update_state(dota_exe) {
        SteamUpdateState::Ready => Ok(()),
        SteamUpdateState::UpdateRequired => Err(crate::tr!(
            "Dota 2 требует обновления в Steam — запуск отменён. Обновите игру в Steam и запустите снова.",
            "Dota 2 requires an update in Steam — launch cancelled. Update the game in Steam and try again."
        )
        .into()),
        SteamUpdateState::Updating => Err(crate::tr!(
            "Steam сейчас обновляет или проверяет файлы Dota 2 — запуск отменён. Дождитесь завершения и запустите снова.",
            "Steam is currently updating or verifying Dota 2 files — launch cancelled. Wait for it to finish and try again."
        )
        .into()),
        SteamUpdateState::FilesDamaged => Err(crate::tr!(
            "Файлы Dota 2 повреждены или отсутствуют (по данным Steam) — запуск отменён. Проверьте целостность файлов в Steam.",
            "Dota 2 files are missing or damaged (according to Steam) — launch cancelled. Verify integrity of game files in Steam."
        )
        .into()),
    }
}

/// Checks that the Dota 2 installation files are present and not actively being
/// overwritten by Steam (`Updating` / `FilesDamaged`). Allows queued `UpdateRequired`
/// so live memory-mode applies and offline file builds keep working while a patch is pending.
pub fn check_installation_files(dota_exe: &str) -> Result<(), String> {
    match steam_update_state(dota_exe) {
        SteamUpdateState::Updating => {
            return Err(crate::tr!(
                "Steam сейчас обновляет или проверяет файлы Dota 2 — операция отменена. Дождитесь завершения и повторите.",
                "Steam is currently updating or verifying Dota 2 files — operation cancelled. Wait for it to finish and try again."
            )
            .into());
        }
        SteamUpdateState::FilesDamaged => {
            return Err(crate::tr!(
                "Файлы Dota 2 повреждены или отсутствуют (по данным Steam) — операция отменена. Проверьте целостность файлов в Steam.",
                "Dota 2 files are missing or damaged (according to Steam) — operation cancelled. Verify integrity of game files in Steam."
            )
            .into());
        }
        SteamUpdateState::Ready | SteamUpdateState::UpdateRequired => {}
    }
    let game = crate::vpk::game_dir_from_exe(dota_exe).ok_or_else(|| {
        crate::tr!(
            "Не найдена папка Dota 2. Проверьте путь к dota2.exe в настройках.",
            "Dota 2 folder not found. Check the dota2.exe path in Settings."
        )
        .to_string()
    })?;
    for name in ["gameinfo.gi", "gameinfo_branchspecific.gi"] {
        let path = game.join(name);
        if !std::fs::metadata(&path).is_ok_and(|m| m.is_file() && m.len() > 0) {
            return Err(crate::trf!("Отсутствует или повреждён файл Dota 2: {}. В Steam откройте свойства Dota 2 → Установленные файлы → Проверить целостность файлов. После проверки запустите лаунчер снова.", "Missing or damaged Dota 2 file: {}. In Steam, open Dota 2 Properties → Installed Files → Verify integrity of game files, then start the launcher again.", path.display()));
        }
    }
    Ok(())
}

/// Full launch preflight: rejects pending/active Steam updates and missing/corrupt files.
pub fn check_installation(dota_exe: &str) -> Result<(), String> {
    check_update_required(dota_exe)?;
    check_installation_files(dota_exe)
}

/// A successful Steam command or LoadLibrary call does not mean that Dota
/// reached its UI. Keep the launcher visible if startup fails before that.
pub fn wait_for_window(pid: u32, timeout: Duration) -> Result<(), String> {
    let start = Instant::now();
    loop {
        if !win::find_processes(EXE).contains(&pid) {
            return Err(crate::tr!(
                "Dota 2 завершилась до открытия окна. Проверьте журнал console.log.",
                "Dota 2 exited before opening its window. Check console.log."
            )
            .into());
        }
        if win::has_visible_window(pid) {
            return Ok(());
        }
        if start.elapsed() >= timeout {
            return Err(crate::tr!("Процесс Dota 2 запущен, но окно не появилось. Проверьте настройки экрана и журнал console.log.", "Dota 2 is running, but its window did not appear. Check display settings and console.log.").into());
        }
        std::thread::sleep(Duration::from_millis(250));
    }
}

/// Splits a command line into arguments, honouring double quotes.
pub fn split_args(input: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut current = String::new();
    let mut quoted = false;
    for ch in input.chars() {
        match ch {
            '"' => quoted = !quoted,
            c if c.is_whitespace() && !quoted => {
                if !current.is_empty() {
                    out.push(std::mem::take(&mut current));
                }
            }
            c => current.push(c),
        }
    }
    if !current.is_empty() {
        out.push(current);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn detects_steam_update_required_updating_and_damaged_from_appmanifest() {
        let ready = r#""AppState" { "StateFlags" "4" "buildid" "27633763" "TargetBuildID" "27633763" "StagingSize" "0" "BytesToDownload" "3189472" "BytesDownloaded" "3189472" }"#;
        assert_eq!(parse_manifest_update_state(ready), SteamUpdateState::Ready);

        // StateFlags = 6 (StateFullyInstalled | StateUpdateRequired) WITH pending BytesToDownload > 0
        // (Steam populates BytesToDownload on idle queued updates; must report UpdateRequired, not Updating).
        let req = r#""AppState" { "StateFlags" "6" "buildid" "27633763" "TargetBuildID" "27633763" "BytesToDownload" "50000000" "BytesDownloaded" "0" }"#;
        assert_eq!(
            parse_manifest_update_state(req),
            SteamUpdateState::UpdateRequired
        );

        // Paused update (StateFlags = 518 = 4 | 2 | 512) -> UpdateRequired, not active Updating.
        let paused = r#""AppState" { "StateFlags" "518" "BytesToDownload" "50000000" "BytesDownloaded" "12000" }"#;
        assert_eq!(
            parse_manifest_update_state(paused),
            SteamUpdateState::UpdateRequired
        );

        // TargetBuildID ahead of buildid
        let mismatch =
            r#""AppState" { "StateFlags" "4" "buildid" "27633763" "TargetBuildID" "27633800" }"#;
        assert_eq!(
            parse_manifest_update_state(mismatch),
            SteamUpdateState::UpdateRequired
        );

        // Active downloading (StateFlags = 1026 = UpdateRequired | UpdateRunning)
        let downloading = r#""AppState" { "StateFlags" "1026" "BytesToDownload" "5000" "BytesDownloaded" "1200" }"#;
        assert_eq!(
            parse_manifest_update_state(downloading),
            SteamUpdateState::Updating
        );

        // Corrupt files (StateFlags = 132 = 4 | 128)
        let corrupt = r#""AppState" { "StateFlags" "132" }"#;
        assert_eq!(
            parse_manifest_update_state(corrupt),
            SteamUpdateState::FilesDamaged
        );
    }

    #[test]
    fn check_installation_cancels_launch_when_appmanifest_requires_update() {
        let root = std::env::temp_dir().join(format!(
            "dsl_update_req_test_{}_{}",
            std::process::id(),
            crate::win::tick_count_ms()
        ));
        let _ = std::fs::remove_dir_all(&root);
        let steamapps = root.join("steamapps");
        let dota_dir = steamapps.join("common/dota 2 beta/game/dota");
        let bin_dir = steamapps.join("common/dota 2 beta/game/bin/win64");
        std::fs::create_dir_all(&dota_dir).unwrap();
        std::fs::create_dir_all(&bin_dir).unwrap();
        let exe = bin_dir.join("dota2.exe");
        std::fs::write(&exe, b"MZ").unwrap();
        std::fs::write(dota_dir.join("gameinfo.gi"), b"gi").unwrap();
        std::fs::write(dota_dir.join("gameinfo_branchspecific.gi"), b"bg").unwrap();
        crate::vpk::write_vpk(
            &dota_dir.join("pak01_dir.vpk"),
            &[("a.txt".into(), vec![1])],
        )
        .unwrap();

        let acf = steamapps.join("appmanifest_570.acf");
        std::fs::write(&acf, r#""AppState" { "StateFlags" "6" "buildid" "100" }"#).unwrap();
        let err = check_installation(&exe.to_string_lossy()).unwrap_err();
        assert!(
            err.contains("обновления") || err.contains("update"),
            "unexpected error: {err}"
        );

        std::fs::write(
            &acf,
            r#""AppState" { "StateFlags" "4" "buildid" "100" "TargetBuildID" "100" }"#,
        )
        .unwrap();
        assert!(check_installation(&exe.to_string_lossy()).is_ok());

        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn parses_active_account_from_loginusers_vdf() {
        // Modern Steam format (AutoLogin + lowercase timestamp, no MostRecent).
        let modern = r#"
"users"
{
    "76561198000000001"
    {
        "AccountName"   "acc_a"
        "AutoLogin"     "1"
        "timestamp"     "1700000100"
    }
    "76561198000000002"
    {
        "AccountName"   "acc_b"
        "AutoLogin"     "0"
        "timestamp"     "1700000200"
    }
}
"#;
        assert_eq!(parse_loginusers_active_account(modern), Some(39_734_273));

        // Classic Steam format (MostRecent wins over AutoLogin / timestamp).
        let classic = r#"
"users"
{
    "76561198000000001"
    {
        "MostRecent"    "0"
        "AutoLogin"     "1"
        "Timestamp"     "9999999999"
    }
    "76561198000000002"
    {
        "MostRecent"    "1"
        "Timestamp"     "100"
    }
}
"#;
        assert_eq!(parse_loginusers_active_account(classic), Some(39_734_274));

        // Neither flag set -> latest timestamp wins; nested sub-blocks don't break parsing.
        let by_ts = r#"
"users"
{
    "76561198000000001"
    {
        "Extra" { "Nested" "1" }
        "Timestamp" "200"
    }
    "76561198000000002"
    {
        "Timestamp" "300"
    }
}
"#;
        assert_eq!(parse_loginusers_active_account(by_ts), Some(39_734_274));
    }

    #[test]
    #[ignore = "requires a local Dota installation (DSL_TEST_DOTA_EXE)"]
    fn installed_game_preflight() {
        let exe = std::env::var("DSL_TEST_DOTA_EXE").expect("set DSL_TEST_DOTA_EXE");
        check_installation(&exe).unwrap();
        let dir = crate::vpk::game_dir_from_exe(&exe).unwrap();
        let fixture = crate::file_tests::Fixture::new();
        let req = crate::extract::Req {
            id: "test".into(),
            src: crate::schema::SCHEMA_PATH.into(),
            dst: "test/items.txt".into(),
        };
        let (files, missing) = crate::extract::extract(&[req], &dir, &fixture.root).unwrap();
        assert!(missing.is_empty());
        assert_eq!(files.len(), 1);
        let len = files[0].1.metadata().unwrap().len();
        assert!(len > 0);
        println!("Read {len} bytes from the installed game into a temporary directory");
    }

    #[test]
    #[ignore = "starts Steam and Dota, requires explicit opt-in"]
    fn steam_launch_reaches_window() {
        assert_eq!(std::env::var("DSL_TEST_LAUNCH").as_deref(), Ok("1"));
        let exe = std::env::var("DSL_TEST_DOTA_EXE").expect("set DSL_TEST_DOTA_EXE");
        assert!(steam_exe().is_some(), "Steam is required");
        assert!(
            !is_running(),
            "Close the previous instance before this test"
        );
        println!("{}", launch(&exe, "-novid").unwrap());
        let start = Instant::now();
        let pid = loop {
            if let Some(pid) = win::find_processes(EXE).first() {
                break *pid;
            }
            assert!(
                start.elapsed() < Duration::from_secs(120),
                "Steam did not start Dota"
            );
            std::thread::sleep(Duration::from_millis(500));
        };
        wait_for_window(pid, Duration::from_secs(90)).unwrap();
        println!(
            "Visible Dota window for process {pid} after {:?}",
            start.elapsed()
        );
    }
}
