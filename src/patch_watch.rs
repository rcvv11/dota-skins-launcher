//! Background Dota 2 patch watcher (`game/dota/steam.inf`, `dota.signatures`,
//! `gameinfo*.gi`, `pak01_dir.vpk`) with automatic mount/signature repair and
//! custom-mod CRC impact evaluation.

use std::path::{Path, PathBuf};
use std::sync::mpsc::{self, Receiver, Sender, TryRecvError};
use std::sync::Arc;
use std::thread::JoinHandle;
use std::time::{Duration, SystemTime};

use eframe::egui;
use serde::{Deserialize, Serialize};

use crate::catalog::Catalog;
use crate::config::{self, Config, CustomFiles, FileMountMode};
use crate::update_impact::{self, UpdateImpactReport};
use crate::{apply, dota, gamedata, gamelang, lang_pak, mount, schema_mount, vpk};

const POLL_INTERVAL: Duration = Duration::from_secs(10);

/// Parsed fields from `game/dota/steam.inf`.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct SteamInf {
    pub client_version: String,
    pub server_version: String,
    pub source_revision: String,
    pub version_date: String,
    pub version_time: String,
}

impl SteamInf {
    pub fn display_label(&self) -> String {
        if self.client_version.is_empty() {
            return String::new();
        }
        if self.version_date.is_empty() {
            format!("v{}", self.client_version)
        } else {
            format!("v{} ({})", self.client_version, self.version_date)
        }
    }
}

/// Parses key=value lines from `game/dota/steam.inf`.
pub fn parse_steam_inf(text: &str) -> SteamInf {
    let mut info = SteamInf::default();
    for line in text.lines() {
        let trimmed = line.trim();
        let Some((k, v)) = trimmed.split_once('=') else {
            continue;
        };
        let val = v.trim().to_string();
        match k.trim().to_ascii_lowercase().as_str() {
            "clientversion" => info.client_version = val,
            "serverversion" => info.server_version = val,
            "sourcerevision" => info.source_revision = val,
            "versiondate" => info.version_date = val,
            "versiontime" => info.version_time = val,
            _ => {}
        }
    }
    info
}

/// Reads `game/dota/steam.inf` for the Dota installation containing `dota_exe`.
pub fn read_steam_inf(dota_exe: &str) -> Option<SteamInf> {
    let dir = vpk::game_dir_path(dota_exe)?;
    let text = std::fs::read_to_string(dir.join("steam.inf")).ok()?;
    let parsed = parse_steam_inf(&text);
    (!parsed.client_version.is_empty() || !parsed.source_revision.is_empty()).then_some(parsed)
}

/// Returns `true` while Steam reports AppID 570 (Dota 2) is updating, verifying, or requires an update.
pub fn steam_is_updating(dota_exe: &str) -> bool {
    dota::steam_update_state(dota_exe) != dota::SteamUpdateState::Ready
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct FileStamp {
    len: u64,
    modified: Option<SystemTime>,
}

fn stat_file(path: &Path) -> Option<FileStamp> {
    let meta = std::fs::metadata(path).ok()?;
    meta.is_file().then(|| FileStamp {
        len: meta.len(),
        modified: meta.modified().ok(),
    })
}

#[derive(Clone, Debug, PartialEq, Eq, Default)]
struct GameFingerprint {
    steam_inf: Option<FileStamp>,
    signatures: Option<FileStamp>,
    branch_gi: Option<FileStamp>,
    gameinfo_gi: Option<FileStamp>,
    pak01: Option<FileStamp>,
}

impl GameFingerprint {
    fn capture(dota_exe: &str) -> Self {
        let Some(root) = mount::game_root(dota_exe) else {
            return Self::default();
        };
        let game = root.join("game");
        let dota = game.join("dota");
        Self {
            steam_inf: stat_file(&dota.join("steam.inf")),
            signatures: stat_file(&game.join("bin").join("win64").join("dota.signatures")),
            branch_gi: stat_file(&dota.join("gameinfo_branchspecific.gi")),
            gameinfo_gi: stat_file(&dota.join("gameinfo.gi")),
            pak01: stat_file(&dota.join("pak01_dir.vpk")),
        }
    }
}

/// Snapshot of launcher state needed by the background watcher thread.
#[derive(Clone)]
pub struct WatchSnapshot {
    pub config: Config,
    pub assets: PathBuf,
    pub custom: CustomFiles,
    pub catalog: Arc<Catalog>,
    /// True when the fallback demo catalog is active (never rebuild `dota_local_pack` from it).
    pub catalog_fallback: bool,
    /// False when `custom_files.json` failed to load (never prune `update_impact.json` baselines).
    pub custom_valid: bool,
}

/// Outcome of one automatic mount/signature health check & repair pass.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum RepairStatus {
    Healthy,
    DeferredBusy,
    Repaired(String),
    Failed(String),
}

/// Notification delivered from the background watcher to the UI thread.
#[derive(Clone, Debug)]
pub struct WatchReport {
    pub steam_inf: Option<SteamInf>,
    /// Present when `ClientVersion` changed compared to the previous observed version.
    pub version_changed: Option<(String, String)>,
    /// `None` when the command did not run a repair check (e.g. `Acknowledge`), preserving UI state.
    pub repair: Option<RepairStatus>,
    /// `None` when skipped (e.g. Steam updating or transient VPK read error), preserving UI state.
    pub impact: Option<UpdateImpactReport>,
    /// `Some(Some(build))` -> outdated; `Some(None)` -> verified up-to-date; `None` -> unchanged.
    pub catalog_outdated: Option<Option<String>>,
    /// True only when the user explicitly clicked "Check now" and expects a status-bar summary.
    pub show_status: bool,
}

enum Cmd {
    Sync {
        snapshot: WatchSnapshot,
        force_scan: bool,
        manual: bool,
    },
    /// Updates the watcher's stored snapshot & file fingerprint after the launcher itself
    /// modified game files (e.g. Revert or Apply), without triggering an immediate repair.
    RefreshBaseline {
        snapshot: WatchSnapshot,
    },
    Acknowledge {
        snapshot: WatchSnapshot,
        item_ids: Option<Vec<String>>,
        only_paths: Option<Vec<String>>,
        show_status: bool,
    },
    Shutdown,
}

pub struct PatchWatcher {
    tx: Sender<Cmd>,
    rx: Receiver<WatchReport>,
    handle: Option<JoinHandle<()>>,
}

impl PatchWatcher {
    pub fn start(ctx: egui::Context, initial: WatchSnapshot) -> Self {
        let (cmd_tx, cmd_rx) = mpsc::channel();
        let (rep_tx, rep_rx) = mpsc::channel();
        let handle = std::thread::Builder::new()
            .name("patch-watcher".into())
            .spawn(move || watcher_loop(ctx, initial, cmd_rx, rep_tx))
            .ok();
        Self {
            tx: cmd_tx,
            rx: rep_rx,
            handle,
        }
    }

    pub fn sync(&self, snapshot: WatchSnapshot, force_scan: bool, manual: bool) {
        let _ = self.tx.send(Cmd::Sync {
            snapshot,
            force_scan,
            manual,
        });
    }

    pub fn refresh_baseline(&self, snapshot: WatchSnapshot) {
        let _ = self.tx.send(Cmd::RefreshBaseline { snapshot });
    }

    pub fn acknowledge(
        &self,
        snapshot: WatchSnapshot,
        item_ids: Option<Vec<String>>,
        only_paths: Option<Vec<String>>,
        show_status: bool,
    ) {
        let _ = self.tx.send(Cmd::Acknowledge {
            snapshot,
            item_ids,
            only_paths,
            show_status,
        });
    }

    /// Drains all pending reports in order; returns `(reports, disconnected)`.
    pub fn drain_reports(&self) -> (Vec<WatchReport>, bool) {
        let mut out = Vec::new();
        let mut disconnected = false;
        loop {
            match self.rx.try_recv() {
                Ok(r) => out.push(r),
                Err(TryRecvError::Empty) => break,
                Err(TryRecvError::Disconnected) => {
                    disconnected = true;
                    break;
                }
            }
        }
        (out, disconnected)
    }

    pub fn shutdown(&mut self) {
        let _ = self.tx.send(Cmd::Shutdown);
        if let Some(handle) = self.handle.take() {
            let _ = handle.join();
        }
    }
}

impl Drop for PatchWatcher {
    fn drop(&mut self) {
        self.shutdown();
    }
}

fn acquire_repair_guard(skip_running_check: bool) -> Option<std::sync::MutexGuard<'static, ()>> {
    if skip_running_check {
        Some(crate::job::lock_game_files())
    } else {
        crate::job::try_game_files().ok()
    }
}

/// Inspects signatures & mount lines and repairs them if a Steam update overwrote them.
///
/// Always performs cheap read-only checks BEFORE reporting `DeferredBusy` or acquiring
/// `GAME_FILES`, and loads `gamedata` / stages `schema_mount` outside `GAME_FILES` so UI
/// operations are never blocked during multi-second VPK parses.
pub fn check_and_repair(
    cfg: &Config,
    catalog: &Catalog,
    catalog_fallback: bool,
    skip_running_check: bool,
) -> RepairStatus {
    if !cfg.swap_mode_chosen
        || cfg.dota_path.is_empty()
        || vpk::game_dir_from_exe(&cfg.dota_path).is_none()
    {
        return RepairStatus::Healthy;
    }

    if cfg.memory_swap {
        if catalog_fallback || !schema_mount::has_installed_pack(&cfg.dota_path) {
            return RepairStatus::Healthy;
        }
        let Some(game_dir) = vpk::game_dir_from_exe(&cfg.dota_path) else {
            return RepairStatus::Healthy;
        };
        let needs_sig_repair = schema_mount::needs_repair(&cfg.dota_path);
        // Load game data OUTSIDE `GAME_FILES` so concurrent UI clicks don't hit lock errors.
        let data = match gamedata::load(&game_dir) {
            Ok(d) => d,
            Err(e) => return RepairStatus::Failed(e),
        };
        let (slots, no_merge) = crate::job::schema_layout(&data, catalog);
        if !needs_sig_repair
            && schema_mount::is_up_to_date(&cfg.dota_path, &data.table, &slots, &no_merge)
        {
            return RepairStatus::Healthy;
        }
        if !skip_running_check && (dota::is_running() || steam_is_updating(&cfg.dota_path)) {
            return RepairStatus::DeferredBusy;
        }
        // Stage schema VPK outside `GAME_FILES`, then lock and re-check live state before publishing.
        let publish = match schema_mount::prepare(&cfg.dota_path, &data.table, &slots, &no_merge) {
            Ok(p) => p,
            Err(e) => return RepairStatus::Failed(e),
        };
        let Some(_guard) = acquire_repair_guard(skip_running_check) else {
            return RepairStatus::DeferredBusy;
        };
        if !skip_running_check && (dota::is_running() || steam_is_updating(&cfg.dota_path)) {
            return RepairStatus::DeferredBusy;
        }
        if !schema_mount::has_installed_pack(&cfg.dota_path) {
            return RepairStatus::Healthy;
        }
        match publish() {
            Ok(()) => RepairStatus::Repaired(
                crate::tr!(
                    "После патча Dota восстановлены dota_local_pack и подпись dota.signatures",
                    "Restored dota_local_pack and dota.signatures after Dota patch"
                )
                .to_string(),
            ),
            Err(e) => RepairStatus::Failed(e),
        }
    } else {
        match cfg.file_mount {
            FileMountMode::LanguageFolder => {
                let Some(lp) = lang_pak::active_state(&cfg.dota_path) else {
                    return RepairStatus::Healthy;
                };
                if !lp.enabled {
                    return RepairStatus::Healthy;
                }
                let (cur_audio, _) = gamelang::read_boot_languages(&cfg.dota_path);
                if cur_audio.as_deref() == Some(lp.lang.as_str()) {
                    return RepairStatus::Healthy;
                }
                if !skip_running_check && (dota::is_running() || steam_is_updating(&cfg.dota_path))
                {
                    return RepairStatus::DeferredBusy;
                }
                let Some(_guard) = acquire_repair_guard(skip_running_check) else {
                    return RepairStatus::DeferredBusy;
                };
                if !skip_running_check && (dota::is_running() || steam_is_updating(&cfg.dota_path))
                {
                    return RepairStatus::DeferredBusy;
                }
                match gamelang::ensure_boot_audio_lang(&cfg.dota_path, &lp.lang) {
                    Ok(true) => RepairStatus::Repaired(crate::trf!(
                        "Восстановлен AudioLanguage = {} в boot.vcfg после обновления",
                        "Restored AudioLanguage = {} in boot.vcfg after update",
                        lp.lang
                    )),
                    Ok(false) => RepairStatus::Healthy,
                    Err(e) => RepairStatus::Failed(e),
                }
            }
            FileMountMode::GameInfo => {
                let mod_dir = config::resolve_mod_dir(cfg);
                if !apply::has_installed_files(&mod_dir)
                    || !mount::is_valid_mod_dir(&cfg.dota_path, &mod_dir)
                    || mount::is_mounted(&cfg.dota_path, &mod_dir)
                {
                    return RepairStatus::Healthy;
                }
                if !skip_running_check && (dota::is_running() || steam_is_updating(&cfg.dota_path))
                {
                    return RepairStatus::DeferredBusy;
                }
                let Some(_guard) = acquire_repair_guard(skip_running_check) else {
                    return RepairStatus::DeferredBusy;
                };
                if !skip_running_check && (dota::is_running() || steam_is_updating(&cfg.dota_path))
                {
                    return RepairStatus::DeferredBusy;
                }
                if !apply::has_installed_files(&mod_dir)
                    || mount::is_mounted(&cfg.dota_path, &mod_dir)
                {
                    return RepairStatus::Healthy;
                }
                match mount::ensure(&cfg.dota_path, &mod_dir) {
                    Ok(_) => RepairStatus::Repaired(
                        crate::tr!(
                            "После патча Dota восстановлена строка оверрайдов в gameinfo.gi",
                            "Restored overrides entry in gameinfo.gi after Dota patch"
                        )
                        .to_string(),
                    ),
                    Err(e) => RepairStatus::Failed(e),
                }
            }
        }
    }
}

fn check_catalog_outdated(dota_exe: &str, items_hash: Option<u64>) -> Option<Option<String>> {
    let expected = items_hash?;
    let dir = vpk::game_dir_from_exe(dota_exe)?;
    let raw = gamedata::raw_table(&dir).ok()?;
    if crate::catalog::items_hash(&raw) == expected {
        return Some(None);
    }
    let build = config::dota_build_id(dota_exe)
        .or_else(|| read_steam_inf(dota_exe).map(|s| s.client_version))
        .unwrap_or_else(|| "new".to_string());
    Some(Some(build))
}

fn run_scan(snapshot: &WatchSnapshot, prev_version: &mut String, manual: bool) -> WatchReport {
    let steam_inf = read_steam_inf(&snapshot.config.dota_path);
    let cur_ver = steam_inf
        .as_ref()
        .map(|s| s.client_version.clone())
        .unwrap_or_default();
    let version_changed =
        if !cur_ver.is_empty() && !prev_version.is_empty() && *prev_version != cur_ver {
            Some((prev_version.clone(), cur_ver.clone()))
        } else {
            None
        };
    if !cur_ver.is_empty() {
        *prev_version = cur_ver;
    }

    let updating = steam_is_updating(&snapshot.config.dota_path);
    let repair = check_and_repair(
        &snapshot.config,
        &snapshot.catalog,
        snapshot.catalog_fallback,
        false,
    );

    // Avoid reading `pak01_dir.vpk` while Steam is actively updating it, and never prune
    // `update_impact.json` baselines if `custom_files.json` failed to load on startup.
    let impact = if updating || !snapshot.custom_valid {
        None
    } else {
        vpk::game_dir_from_exe(&snapshot.config.dota_path).and_then(|game_dir| {
            update_impact::evaluate(
                &game_dir,
                steam_inf.as_ref(),
                &snapshot.assets,
                &snapshot.custom,
            )
            .ok()
        })
    };

    let catalog_outdated = if updating {
        None
    } else {
        check_catalog_outdated(&snapshot.config.dota_path, snapshot.catalog.items_hash)
    };

    WatchReport {
        steam_inf,
        version_changed,
        repair: Some(repair),
        impact,
        catalog_outdated,
        show_status: manual,
    }
}

fn watcher_loop(
    ctx: egui::Context,
    mut snapshot: WatchSnapshot,
    cmd_rx: Receiver<Cmd>,
    rep_tx: Sender<WatchReport>,
) {
    let mut prev_version = update_impact::load_store().last_client_version;
    let mut last_fp = GameFingerprint::capture(&snapshot.config.dota_path);

    // Initial scan on startup.
    let initial_report = run_scan(&snapshot, &mut prev_version, false);
    if matches!(initial_report.repair, Some(RepairStatus::Repaired(_))) {
        last_fp = GameFingerprint::capture(&snapshot.config.dota_path);
    }
    let mut pending_repair = matches!(initial_report.repair, Some(RepairStatus::DeferredBusy));
    let _ = rep_tx.send(initial_report);
    ctx.request_repaint();

    loop {
        match cmd_rx.recv_timeout(POLL_INTERVAL) {
            Ok(Cmd::Shutdown) | Err(mpsc::RecvTimeoutError::Disconnected) => break,
            Ok(Cmd::RefreshBaseline { snapshot: next }) => {
                if next.config.dota_path != snapshot.config.dota_path {
                    prev_version.clear();
                }
                snapshot = next;
                last_fp = GameFingerprint::capture(&snapshot.config.dota_path);
                pending_repair = false;
            }
            Ok(Cmd::Sync {
                snapshot: next,
                force_scan,
                manual,
            }) => {
                let dota_changed = next.config.dota_path != snapshot.config.dota_path;
                if dota_changed {
                    prev_version.clear();
                }
                snapshot = next;
                let fp = GameFingerprint::capture(&snapshot.config.dota_path);
                if force_scan || dota_changed || fp != last_fp {
                    let rep = run_scan(&snapshot, &mut prev_version, manual);
                    last_fp = GameFingerprint::capture(&snapshot.config.dota_path);
                    pending_repair = matches!(rep.repair, Some(RepairStatus::DeferredBusy));
                    let _ = rep_tx.send(rep);
                    ctx.request_repaint();
                }
            }
            Ok(Cmd::Acknowledge {
                snapshot: next,
                item_ids,
                only_paths,
                show_status,
            }) => {
                snapshot = next;
                let steam_inf = read_steam_inf(&snapshot.config.dota_path);
                let impact = if !snapshot.custom_valid {
                    None
                } else {
                    vpk::game_dir_from_exe(&snapshot.config.dota_path).and_then(|game_dir| {
                        update_impact::acknowledge(
                            &game_dir,
                            steam_inf.as_ref(),
                            &snapshot.assets,
                            &snapshot.custom,
                            item_ids.as_deref(),
                            only_paths.as_deref(),
                        )
                        .ok()
                    })
                };
                let _ = rep_tx.send(WatchReport {
                    steam_inf,
                    version_changed: None,
                    repair: None,
                    impact,
                    catalog_outdated: None,
                    show_status,
                });
                ctx.request_repaint();
            }
            Err(mpsc::RecvTimeoutError::Timeout) => {
                if snapshot.config.dota_path.is_empty() {
                    continue;
                }
                let fp = GameFingerprint::capture(&snapshot.config.dota_path);
                let changed = fp != last_fp;
                if !changed && !pending_repair {
                    continue;
                }
                if steam_is_updating(&snapshot.config.dota_path) {
                    pending_repair = true;
                    continue;
                }
                if !changed && pending_repair {
                    // Only retrying a deferred repair: skip while Dota is still running so we
                    // never waste CPU/disk re-scanning `pak01_dir.vpk` every 10s during a match.
                    if dota::is_running() {
                        continue;
                    }
                    let repair = check_and_repair(
                        &snapshot.config,
                        &snapshot.catalog,
                        snapshot.catalog_fallback,
                        false,
                    );
                    if matches!(repair, RepairStatus::Repaired(_)) {
                        last_fp = GameFingerprint::capture(&snapshot.config.dota_path);
                    }
                    pending_repair = matches!(repair, RepairStatus::DeferredBusy);
                    let _ = rep_tx.send(WatchReport {
                        steam_inf: read_steam_inf(&snapshot.config.dota_path),
                        version_changed: None,
                        repair: Some(repair),
                        impact: None,
                        catalog_outdated: None,
                        show_status: false,
                    });
                    ctx.request_repaint();
                    continue;
                }
                let rep = run_scan(&snapshot, &mut prev_version, false);
                last_fp = GameFingerprint::capture(&snapshot.config.dota_path);
                pending_repair = matches!(rep.repair, Some(RepairStatus::DeferredBusy));
                let _ = rep_tx.send(rep);
                ctx.request_repaint();
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::file_tests::Fixture;

    #[test]
    fn parses_valve_steam_inf_format() {
        let raw = "\
ClientVersion=7052\r\n\
ServerVersion=7052\r\n\
ProductName=dota2_workshop\r\n\
appID=570\r\n\
SourceRevision=11365878\r\n\
VersionDate=Dec 23 2026\r\n\
VersionTime=12:06:33\r\n";
        let info = parse_steam_inf(raw);
        assert_eq!(info.client_version, "7052");
        assert_eq!(info.server_version, "7052");
        assert_eq!(info.source_revision, "11365878");
        assert_eq!(info.version_date, "Dec 23 2026");
        assert_eq!(info.display_label(), "v7052 (Dec 23 2026)");
    }

    #[test]
    fn repairs_overwritten_gameinfo_only_when_preset_installed_not_empty_dir() {
        let f = Fixture::new();
        let dota_dir = f.game.join("dota");
        let info = dota_dir.join("gameinfo.gi");
        let original = "SearchPaths\n{\n\tGame\t\t\t\tdota\n}\n";
        std::fs::write(&info, original).unwrap();
        vpk::write_vpk(
            &dota_dir.join("pak01_dir.vpk"),
            &[("dummy.txt".into(), vec![1])],
        )
        .unwrap();
        let plan = f.plan();
        let cfg = Config {
            dota_path: f.exe.clone(),
            memory_swap: false,
            swap_mode_chosen: true,
            file_mount: FileMountMode::GameInfo,
            ..Default::default()
        };

        // Empty `mod_dir` (never installed or post-revert) MUST NOT touch `gameinfo.gi`.
        std::fs::create_dir_all(&plan.mod_dir).unwrap();
        assert_eq!(
            check_and_repair(&cfg, &Catalog::default(), false, true),
            RepairStatus::Healthy
        );
        assert_eq!(std::fs::read_to_string(&info).unwrap(), original);

        // Once actually installed, overwriting `gameinfo.gi` triggers auto-repair.
        crate::apply::install(&plan).unwrap();
        assert!(!mount::is_mounted(&f.exe, &plan.mod_dir));
        let status = check_and_repair(&cfg, &Catalog::default(), false, true);
        assert!(matches!(status, RepairStatus::Repaired(_)));
        assert!(mount::is_mounted(&f.exe, &plan.mod_dir));
        // Second call is a no-op.
        assert_eq!(
            check_and_repair(&cfg, &Catalog::default(), false, true),
            RepairStatus::Healthy
        );
    }

    #[test]
    fn repairs_reset_boot_vcfg_in_language_folder_mode() {
        let f = Fixture::new();
        let dota_dir = f.game.join("dota");
        vpk::write_vpk(
            &dota_dir.join("pak01_dir.vpk"),
            &[("dummy.txt".into(), vec![1])],
        )
        .unwrap();
        lang_pak::publish(
            &f.exe,
            "russian",
            vec![("models/a.bin".into(), lang_pak::PakData::Bytes(vec![7]))],
            &["item".into()],
        )
        .unwrap();
        std::fs::create_dir_all(dota_dir.join("cfg")).unwrap();
        std::fs::write(
            dota_dir.join("cfg/boot.vcfg"),
            "\"boot\"\n{\n\t\"AudioLanguage\"\t\t\"english\"\n}\n",
        )
        .unwrap();

        let cfg = Config {
            dota_path: f.exe.clone(),
            memory_swap: false,
            swap_mode_chosen: true,
            file_mount: FileMountMode::LanguageFolder,
            ..Default::default()
        };
        let status = check_and_repair(&cfg, &Catalog::default(), false, true);
        assert!(matches!(status, RepairStatus::Repaired(_)));
        let boot = std::fs::read_to_string(dota_dir.join("cfg/boot.vcfg")).unwrap();
        assert_eq!(
            gamelang::parse_boot_vcfg(&boot).0.as_deref(),
            Some("russian")
        );
    }

    #[test]
    fn repairs_overwritten_signatures_and_respects_intentional_detach() {
        let f = Fixture::new();
        let dota_dir = f.game.join("dota");
        let bin_dir = f.game.join("bin/win64");
        std::fs::create_dir_all(&bin_dir).unwrap();
        std::fs::write(
            dota_dir.join("gameinfo.gi"),
            "\"GameInfo\"\n{\n\tFileSystem\n\t{\n\t\tSearchPaths\n\t\t{\n\t\t\tGame\t\t\t\tdota\n\t\t\tMod\t\t\t\tdota\n\t\t}\n\t}\n}\n",
        )
        .unwrap();
        let clean_branch = "\"GameInfo\"\n{\n\tFileSystem\n\t{\n\t\tSteamAppId\t570\n\t}\n}\n";
        std::fs::write(dota_dir.join("gameinfo_branchspecific.gi"), clean_branch).unwrap();
        std::fs::write(
            bin_dir.join("dota.signatures"),
            "...\\dota2.exe~SHA1:00;CRC:00\r\n",
        )
        .unwrap();
        vpk::write_vpk(
            &dota_dir.join("pak01_dir.vpk"),
            &[
                (
                    "scripts/items/items_game.txt".into(),
                    b"\"items_game\" { \"items\" {} }".to_vec(),
                ),
                (
                    "models/development/invisiblebox.vmdl_c".into(),
                    b"box".to_vec(),
                ),
            ],
        )
        .unwrap();

        // Install schema_mount once, then simulate Steam overwriting branch + signatures.
        schema_mount::apply(
            &f.exe,
            b"\"items_game\" { \"items\" {} }",
            &Default::default(),
            &[],
        )
        .unwrap();
        assert!(!schema_mount::needs_repair(&f.exe));

        std::fs::write(dota_dir.join("gameinfo_branchspecific.gi"), clean_branch).unwrap();
        std::fs::write(
            bin_dir.join("dota.signatures"),
            "...\\dota2.exe~SHA1:00;CRC:00\r\n",
        )
        .unwrap();
        assert!(schema_mount::needs_repair(&f.exe));

        let cfg = Config {
            dota_path: f.exe.clone(),
            memory_swap: true,
            swap_mode_chosen: true,
            ..Default::default()
        };
        // Demo catalog fallback must NEVER overwrite a real schema pack.
        assert_eq!(
            check_and_repair(&cfg, &Catalog::default(), true, true),
            RepairStatus::Healthy
        );
        // Real catalog repairs overwritten signatures & branch_gi.
        let status = check_and_repair(&cfg, &Catalog::default(), false, true);
        assert!(matches!(status, RepairStatus::Repaired(_)));
        assert!(!schema_mount::needs_repair(&f.exe));

        // Simulate Revert while Dota locks `pak01_dir.vpk`: detach succeeds, folder stays on disk.
        let removal = schema_mount::prepare_removal(&f.exe).unwrap();
        removal.detach().unwrap();
        assert!(!schema_mount::is_mounted(&f.exe));
        assert!(!schema_mount::has_installed_pack(&f.exe));
        // Auto-repair MUST NOT undo the user's Revert!
        assert_eq!(
            check_and_repair(&cfg, &Catalog::default(), false, true),
            RepairStatus::Healthy
        );
        assert!(!schema_mount::is_mounted(&f.exe));
        // Clean up temp detached state from schema_detached.json.
        schema_mount::remove(&f.exe).unwrap();
    }

    #[test]
    fn reads_real_steam_inf_and_pak01_crcs_if_dota_installed() {
        let Some(exe) = crate::config::detect_dota() else {
            return;
        };
        let exe_str = exe.to_string_lossy();
        let inf = read_steam_inf(&exe_str).expect("installed Dota must have steam.inf");
        assert!(!inf.client_version.is_empty());
        let game_dir = vpk::game_dir_from_exe(&exe_str).unwrap();
        let mut wanted = std::collections::HashSet::new();
        wanted.insert("models/heroes/axe/axe.vmdl_c".to_string());
        wanted.insert("models/nonexistent_test_path_xyz.vmdl_c".to_string());
        let crcs = vpk::lookup_pak_crcs(&game_dir.join("pak01_dir.vpk"), &wanted).unwrap();
        assert!(crcs["models/heroes/axe/axe.vmdl_c"].is_some());
        assert!(crcs["models/nonexistent_test_path_xyz.vmdl_c"].is_none());
    }
}
