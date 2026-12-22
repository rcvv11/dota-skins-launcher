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

/// Starts Dota through Steam (`steam.exe -applaunch 570 <args>`), so the
/// launch options set in Steam still apply; falls back to dota2.exe directly.
pub fn launch(dota_exe: &str, args: &str) -> Result<String, String> {
    check_installation(dota_exe)?;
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
    if !Path::new(dota_exe).is_file() {
        return Err(crate::trf!(
            "Steam не найден, dota2.exe тоже: {dota_exe}",
            "Steam not found, dota2.exe neither: {dota_exe}"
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

/// A missing branch file leaves Source 2 with its hidden MaterialSystem2App
/// defaults instead of the Dota window. Steam must restore the shipped file;
/// do not synthesize a replacement or continue applying overrides on top.
pub fn check_installation(dota_exe: &str) -> Result<(), String> {
    if win::read_hkcu_dword("Software\\Valve\\Steam\\Apps\\570", "Updating") == Some(1) {
        return Err(crate::tr!("Steam обновляет или проверяет файлы Dota 2. Дождитесь завершения, затем запустите игру снова.", "Steam is updating or verifying Dota 2 files. Wait for it to finish, then launch the game again.").into());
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
