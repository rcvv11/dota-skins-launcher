//! Writes the launcher data folder's `model_swap.cfg` and injects `changer.dll` into `dota2.exe`.

#![allow(non_snake_case)]

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use crate::extract::Req;
use crate::win;

pub const DLL_NAME: &str = "changer.dll";

pub fn config_path() -> PathBuf {
    crate::config::app_dir().join("model_swap.cfg")
}

/// Finds `changer.dll`. Release builds only load from the launcher's own directory;
/// debug builds also search repo output directories.
pub fn find_dll() -> Option<PathBuf> {
    let exe = std::env::current_exe().ok()?;
    #[cfg(not(debug_assertions))]
    {
        let p = exe.parent()?.join(DLL_NAME);
        p.is_file().then_some(p)
    }
    #[cfg(debug_assertions)]
    {
        exe.ancestors()
            .skip(1)
            .take(4)
            .flat_map(|d| {
                [
                    d.join(DLL_NAME),
                    d.join("dist").join(DLL_NAME),
                    d.join("target").join(DLL_NAME),
                    d.join("native").join(DLL_NAME),
                ]
            })
            .find(|p| p.is_file())
    }
}

/// `x.vmdl_c` -> `x.vmdl`: the DLL keys rules by the source path.
fn source_path(compiled: &str) -> &str {
    compiled.strip_suffix("_c").unwrap_or(compiled)
}

/// Writes swap rules (`dst|src[|heroes[|match|menu]]`) and extra config lines to `model_swap.cfg`.
pub fn config_text(
    reqs: &[Req],
    heroes: &HashMap<String, Vec<String>>,
    match_only: &HashSet<String>,
    menu_only: &HashSet<String>,
) -> (String, usize) {
    let mut seen = HashSet::new();
    let mut text = String::from("# generated\n");
    // language of the buttons in Dota's interface (DLL)
    text.push_str(&format!("lang|{}\n", crate::i18n::code()));
    let invalid_field = |s: &str| s.contains(['|', '\r', '\n', '\0']);
    for r in reqs {
        let (dst, src) = (source_path(&r.dst), source_path(&r.src));
        if invalid_field(dst) || invalid_field(src) {
            continue;
        }
        let for_match = match_only.contains(&r.id);
        let for_menu = !for_match && menu_only.contains(&r.id);
        let rule_kind: u8 = if for_match {
            1
        } else if for_menu {
            2
        } else {
            0
        };
        if dst.eq_ignore_ascii_case(src) || !seen.insert((dst.to_ascii_lowercase(), rule_kind)) {
            continue;
        }
        text.push_str(dst);
        text.push('|');
        text.push_str(src);
        let npcs: Vec<&str> = heroes
            .get(&r.id)
            .map(|list| {
                list.iter()
                    .map(String::as_str)
                    .filter(|s| !s.is_empty() && !invalid_field(s))
                    .collect()
            })
            .unwrap_or_default();
        if !npcs.is_empty() {
            text.push('|');
            text.push_str(&npcs.join(","));
        }
        let flag = if for_match {
            "match"
        } else if for_menu {
            "menu"
        } else {
            ""
        };
        if !flag.is_empty() {
            text.push_str(if !npcs.is_empty() { "|" } else { "||" });
            text.push_str(flag);
        }
        text.push('\n');
    }
    (text, seen.len())
}

/// Written via a temp file + rename: a running DLL re-reads the table as soon
/// as it changes and must never see it half-written.
pub fn write_config(
    reqs: &[Req],
    glows: &[String],
    heroes: &HashMap<String, Vec<String>>,
    match_only: &HashSet<String>,
    menu_only: &HashSet<String>,
) -> Result<usize, String> {
    let (mut text, n) = config_text(reqs, heroes, match_only, menu_only);
    for g in glows {
        text.push_str(g);
        text.push('\n');
    }
    let path = config_path();
    std::fs::create_dir_all(crate::config::app_dir()).map_err(|e| {
        crate::trf!(
            "не удалось записать {}: {e}",
            "could not write {}: {e}",
            path.display()
        )
    })?;
    crate::config::atomic_write(&path, text.as_bytes()).map_err(|e| {
        crate::trf!(
            "не удалось записать {}: {e}",
            "could not write {}: {e}",
            path.display()
        )
    })?;
    Ok(n)
}

fn wait_for_dota_process(dota_exe: &str, timeout: Duration) -> Result<u32, String> {
    let start = Instant::now();
    while start.elapsed() < timeout {
        if let Some(&pid) = win::find_processes("dota2.exe").first() {
            return Ok(pid);
        }
        // If Steam starts an update right after `-applaunch 570`, cancel immediately
        // instead of waiting out the full 2-minute timeout.
        crate::dota::check_update_required(dota_exe)?;
        std::thread::sleep(Duration::from_millis(250));
    }
    Err(crate::tr!(
        "dota2.exe не запустилась за 2 минуты — запуск отменён",
        "dota2.exe did not start within 2 minutes — launch cancelled"
    )
    .into())
}

/// Maps `dll` into process `pid` as a private image and runs its exported
/// `changer_init` (no `LoadLibrary`, no loader module entry).
pub fn inject(pid: u32, dll: &Path) -> Result<(), String> {
    let bytes = std::fs::read(dll).map_err(|e| {
        crate::trf!(
            "не удалось прочитать {}: {e}",
            "could not read {}: {e}",
            dll.display()
        )
    })?;
    crate::manual_map::inject_image(pid, &bytes)
}

/// Validates that `changer.dll` exists, is readable, and is a valid x86-64 PE exporting
/// `changer_init` before editing game files or launching Dota 2.
pub fn preflight_dll() -> Result<Vec<u8>, String> {
    let dll = find_dll().ok_or_else(|| {
        crate::trf!(
            "не найден {DLL_NAME} рядом с лаунчером — запуск отменён",
            "{DLL_NAME} not found next to the launcher — launch cancelled"
        )
    })?;
    let bytes = std::fs::read(&dll).map_err(|e| {
        crate::trf!(
            "не удалось прочитать {} ({e}) — запуск отменён",
            "could not read {} ({e}) — launch cancelled",
            dll.display()
        )
    })?;
    crate::manual_map::validate_image(&bytes).map_err(|e| {
        crate::trf!(
            "повреждён или некорректен {DLL_NAME} ({e}) — запуск отменён",
            "corrupt or invalid {DLL_NAME} ({e}) — launch cancelled"
        )
    })?;
    Ok(bytes)
}

/// Starts Dota and injects the already-validated DLL bytes as soon as the process
/// appears, so the hook is in place before hero resources load.
pub fn launch_and_inject(
    dota_exe: &str,
    args: &str,
    dll_bytes: &[u8],
    step: &dyn Fn(&str),
) -> Result<String, String> {
    step(crate::tr!("Запускаю Dota 2…", "Starting Dota 2…"));
    crate::dota::launch(dota_exe, args)?;
    step(crate::tr!("Жду dota2.exe…", "Waiting for dota2.exe…"));
    let pid = wait_for_dota_process(dota_exe, Duration::from_secs(120))?;
    step(crate::tr!(
        "Жду загрузку движка…",
        "Waiting for engine modules…"
    ));
    crate::manual_map::wait_for_modules(
        pid,
        &["resourcesystem.dll", "tier0.dll"],
        Duration::from_secs(120),
    )?;
    step(crate::tr!("Внедряю changer.dll…", "Injecting changer.dll…"));
    crate::manual_map::inject_image(pid, dll_bytes)?;
    step(crate::tr!(
        "Жду окно Dota 2…",
        "Waiting for the Dota 2 window…"
    ));
    crate::dota::wait_for_window(pid, Duration::from_secs(90))?;
    Ok(crate::tr!(
        "Dota 2 запущена с подменой в памяти",
        "Dota 2 started with memory swapping"
    )
    .into())
}

/// Dota is already running: the DLL picks up the rewritten table by itself;
/// only inject if `changer.dll` is not already loaded (e.g. Dota was started without the launcher).
pub fn apply_to_running() -> Result<String, String> {
    let pid = *win::find_processes("dota2.exe").first().ok_or(crate::tr!(
        "dota2.exe уже не запущена",
        "dota2.exe is no longer running"
    ))?;
    if !crate::manual_map::session_active(pid) {
        let dll = find_dll().ok_or_else(|| {
            crate::trf!(
                "не найден {DLL_NAME} рядом с лаунчером",
                "{DLL_NAME} not found next to the launcher"
            )
        })?;
        crate::manual_map::wait_for_modules(
            pid,
            &["resourcesystem.dll", "tier0.dll"],
            Duration::from_secs(30),
        )?;
        inject(pid, &dll)?;
    }
    Ok(crate::tr!("Применено без перезапуска: модели, которые уже загружены, сменятся со следующей загрузки \
        героя (например, в следующем матче)", "Applied without a restart: models already loaded change on the hero's next load (the next match, say)")
        .into())
}
