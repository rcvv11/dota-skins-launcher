use std::collections::BTreeSet;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::Receiver;
use std::sync::Arc;
use std::time::{Duration, Instant};

use eframe::egui::{self, Color32, FontId, Pos2, Rect, Rounding, Sense, Stroke};

use crate::catalog::{self, Catalog, Skin, DEMO_CATALOG};
use crate::config::{self, Config, Profile};
use crate::icons::IconLoader;
use crate::preview::{Preview, Subject};
use crate::theme::{self, bold_font, Icon, Kind};
use crate::{attach, dota, gsi, job, vpk};

mod actions;
mod chrome;
mod dialogs;
mod gem_dialog;
mod hero;
mod imports;
mod jobs;
mod persistence;
mod preview_host;
mod settings;
mod state;
mod widgets;
use chrome::present_rarities;
use state::*;
use widgets::*;

const CARD_MIN_W: f32 = 200.0;
const CARD_H: f32 = 190.0;
/// Card height on the hero armory screen where hero & slot are already known.
const CARD_H_COMPACT: f32 = 166.0;
const CARD_GAP: f32 = 14.0;
/// Inset of a card's picture.
const CARD_PAD: f32 = 6.0;
const PREVIEW_H: f32 = 124.0;
const SIDE_W: f32 = 236.0;
/// Gap between the content panel and the window's edges.
const PANEL_GAP: f32 = 10.0;

use crate::catalog::NO_HERO;
/// Serialized representation of `NO_HERO` stored in `config.json` (avoids writing a NUL byte).
const NO_HERO_CONFIG: &str = "@general";

/// Display order for rarity chips.
const RARITY_ORDER: [&str; 9] = [
    "common",
    "uncommon",
    "rare",
    "mythical",
    "legendary",
    "immortal",
    "arcana",
    "seasonal",
    "ancient",
];

pub struct LauncherApp {
    assets: PathBuf,
    catalog: Arc<Catalog>,
    catalog_state: CatalogState,
    config: Config,
    profiles: Vec<Profile>,
    active: usize,
    persist: PersistState,
    icons: IconLoader,
    filters: FilterState,
    modals: ModalState,
    status: (StatusKind, String),
    status_at: Instant,
    view: View,
    /// Focus the top-bar search input on the next frame (Ctrl+F).
    focus_search: bool,
    runtime: RuntimeState,
    hero: HeroViewState,
    previews: PreviewHostState,
}

impl LauncherApp {
    pub fn new(
        cc: &eframe::CreationContext<'_>,
        config: config::Config,
        recovery: Result<(), String>,
    ) -> Self {
        theme::install(&cc.egui_ctx);
        gsi::start_server();

        let (assets, mut catalog, catalog_error) = load_catalog_with_fallback();
        let mut custom = config::load_custom_files();
        attach::normalize_mappings(&mut custom);
        catalog.merge_custom(&custom);
        let mut config = config;
        let previous_build = config.catalog_build.clone();
        let catalog_outdated = check_catalog_build(&mut config, catalog.items_hash);
        let mut saves = persistence::ConfigSaves::default();
        if previous_build != config.catalog_build {
            saves.save_at = Some(Instant::now());
        }
        let game_dir = vpk::game_dir_from_exe(&config.dota_path);
        crate::gamedata::activate(game_dir.as_deref());
        let initial_has_dota = game_dir.is_some();
        let gsi_error = game_dir
            .as_deref()
            .and_then(|dir| gsi::install_cfg(dir).err());
        // Make sure the override folder is actually mounted by the game (GameInfo mode only).
        let mod_dir = config::resolve_mod_dir(&config);
        let uses_gameinfo =
            !config.memory_swap && config.file_mount == config::FileMountMode::GameInfo;
        let mount_result = if let Err(e) = &recovery {
            Err(e.clone())
        } else if config.memory_swap {
            Ok(crate::tr!(
                "подмена в памяти, папка оверрайдов не используется",
                "memory mode, the overrides folder is not used"
            )
            .to_string())
        } else if !uses_gameinfo {
            Ok(crate::tr!(
                "языковая папка dota_<lang>, gameinfo.gi не изменяется",
                "language folder dota_<lang>, gameinfo.gi is not modified"
            )
            .to_string())
        } else {
            crate::mount::ensure(&config.dota_path, &mod_dir)
        };
        let mounted_mod_dir = if uses_gameinfo && mount_result.is_ok() {
            mod_dir
        } else {
            PathBuf::new()
        };
        let icons = IconLoader::new(&cc.egui_ctx, game_dir);

        let mut profiles = config::load_profiles();
        let profiles_changed = if profiles.is_empty() {
            profiles.push(Profile {
                name: crate::tr!("Основной", "Main").to_string(),
                ..Default::default()
            });
            true
        } else {
            crate::profile_ops::normalize_profiles(&mut profiles, &catalog)
        };
        assign_profile_ids(&mut profiles);
        let active = config.active_profile.min(profiles.len().saturating_sub(1));

        let no_icons = !catalog.skins.is_empty() && catalog.skins.iter().all(|s| s.icon.is_none());
        let mut status = match &catalog_error {
            Some(err) => (StatusKind::Warn, crate::trf!("Каталог: {err}", "Catalog: {err}")),
            None if catalog_outdated.is_some() => (
                StatusKind::Warn,
                crate::tr!("Dota обновилась после последнего обновления каталога: нажмите «Обновить каталог» вверху", "Dota has updated since the last catalog update: press «Update catalog» at the top")
                    .to_string(),
            ),
            None if no_icons => (
                StatusKind::Warn,
                crate::trf!("Каталог без иконок ({}): нажмите «Обновить каталог» вверху", "Catalog has no icons ({}): press «Update catalog» at the top",
                    assets.join("catalog.json").display()
                ),
            ),
            None => (
                StatusKind::Ok,
                crate::trf!("Загружено предметов: {}, {}", "Items loaded: {}, {}", catalog.skins.len(), icons.source),
            ),
        };
        if let Some(e) = gsi_error {
            status = (StatusKind::Warn, e);
        }
        if let Err(e) = &mount_result {
            if !config.dota_path.is_empty() {
                status = (
                    StatusKind::Error,
                    crate::trf!(
                        "Монтирование оверрайдов не удалось: {e}",
                        "Mounting the overrides failed: {e}"
                    ),
                );
            }
        }

        if profiles_changed {
            if let Err(e) = config::save_profiles(&profiles) {
                status = (StatusKind::Error, e);
            }
        }
        if let Some(e) = config::load_error() {
            status = (StatusKind::Error, e);
        }
        let catalog = Arc::new(catalog);
        let store = Arc::new(crate::profile_ops::SharedStore::new(
            profiles.clone(),
            active,
            Arc::clone(&catalog),
            assets.clone(),
            config.clone(),
        ));
        crate::card::remove_legacy_companion();
        // «SELECT» in Dota puts an item on (memory mode)
        let names = Arc::new(crate::card::ItemNames::default());
        names.reload(&config.dota_path);
        crate::card::start(cc.egui_ctx.clone(), Arc::clone(&store), Arc::clone(&names));
        // style names of items (style switcher on the cards)
        crate::styles::load_in_background(config.dota_path.clone(), cc.egui_ctx.clone());
        // item sets (the Heroes tab's "Sets" tile)
        crate::bundles::load_in_background(config.dota_path.clone(), cc.egui_ctx.clone());
        // per-ability cosmetic effects (the Heroes tab's "Ability Effects" tile)
        crate::ability_fx::load_in_background(config.dota_path.clone(), cc.egui_ctx.clone());

        // The launcher always opens on the Heroes tab (last hero is restored).
        let view = View::Heroes;
        let hero_filter = if config.ui_hero == NO_HERO || config.ui_hero == NO_HERO_CONFIG {
            NO_HERO.to_string()
        } else {
            config.ui_hero.clone()
        };

        let tray = Some(crate::tray::Tray::start(cc.egui_ctx.clone()));

        let fs_probe = FsProbeCache::new(
            cc.egui_ctx.clone(),
            config.dota_path.clone(),
            config.lang_folder.clone(),
            config.launch_args.clone(),
            config.memory_swap,
            initial_has_dota,
        );
        let initial_steam_inf = crate::patch_watch::read_steam_inf(&config.dota_path);
        let patch_watcher = crate::patch_watch::PatchWatcher::start(
            cc.egui_ctx.clone(),
            crate::patch_watch::WatchSnapshot {
                config: config.clone(),
                assets: assets.clone(),
                custom: custom.clone(),
                catalog: Arc::clone(&catalog),
                catalog_fallback: catalog_error.is_some(),
                custom_valid: config::load_error().is_none(),
            },
        );
        let initial_rarities = (0, present_rarities(&catalog));

        let applied_dota_path = config.dota_path.clone();
        let mod_dir_draft = config.mod_dir.clone();
        let initial_modal = (!config.swap_mode_chosen && config::load_error().is_none()).then_some(
            ActiveModal::ChooseSwapMode {
                memory_swap: if fs_probe.dll_found {
                    config.memory_swap
                } else {
                    false
                },
            },
        );
        Self {
            assets,
            catalog,
            catalog_state: CatalogState {
                error: catalog_error,
                job: None,
                setup_started: false,
                outdated: catalog_outdated,
                rev: 0,
                cached_rarities: initial_rarities,
                filter_cache: None,
                gem_textures: None,
            },
            config,
            profiles,
            active,
            persist: PersistState {
                store,
                store_rev: 0,
                saves,
                applied_dota_path,
                mod_dir_draft,
                mounted_mod_dir,
                custom,
            },
            icons,
            filters: FilterState::new(hero_filter),
            modals: ModalState {
                active: initial_modal,
                ..ModalState::default()
            },
            status,
            status_at: Instant::now(),
            view,
            focus_search: false,
            runtime: RuntimeState {
                dota_running: dota::spawn_watcher(cc.egui_ctx.clone()),
                recovery_error: recovery.err(),
                names,
                import: None,
                job: None,
                job_is_launch: false,
                update: UpdateState {
                    check: Some(crate::update::spawn_check(cc.egui_ctx.clone())),
                    available: None,
                    install: None,
                    install_msg: None,
                    dismissed: false,
                },
                patch: PatchWatchState {
                    watcher: patch_watcher,
                    steam_inf: initial_steam_inf,
                    last_repair: crate::patch_watch::RepairStatus::Healthy,
                    impact: crate::update_impact::UpdateImpactReport::default(),
                    banner_dismissed: false,
                    checking: true,
                },
                tray,
                fs_probe,
            },
            hero: HeroViewState {
                slot: None,
                persona: false,
                only_equipped: false,
                sets: None,
                picker_cache: None,
                slots_cache: None,
                options_cache: None,
                ability_cards_cache: None,
                typed: String::new(),
                typed_at: Instant::now(),
            },
            previews: PreviewHostState {
                item: None,
                hero: None,
                hero_input: None,
                hero_error: None,
                sync_key: None,
                // `--preview <item id>` opens the 3D preview right away
                pending: std::env::args()
                    .skip_while(|a| a != "--preview")
                    .nth(1)
                    .map(PreviewRequest::Item),
            },
        }
    }
}

impl eframe::App for LauncherApp {
    fn update(&mut self, ctx: &egui::Context, frame: &mut eframe::Frame) {
        if ctx.input(|i| i.focused) {
            crate::tray::set_window_hidden(false);
        }
        self.sync_store_from_bg();
        self.refresh_fs_probes(ctx);
        self.poll_job(ctx);
        self.first_start_setup(ctx);
        self.poll_catalog_job(ctx);

        self.poll_update();
        self.poll_patch_watcher();
        self.poll_import();
        if let Some(req) = self.previews.pending.take() {
            self.open_preview(ctx, frame.gl(), &req);
        }
        // the sidebar runs the window's full height; the content panel floats in
        // what is left, above the status line
        let prev_view = self.view;
        self.side_panel(ctx);
        if prev_view == View::Settings
            && self.view != View::Settings
            && self.config.dota_path != self.persist.applied_dota_path
        {
            self.autosave_config();
            self.reload_catalog(ctx);
        }
        self.status_bar(ctx);
        let free = ctx.available_rect();
        let panel = Rect::from_min_max(
            Pos2::new(free.min.x, free.min.y + PANEL_GAP),
            Pos2::new(free.max.x - PANEL_GAP, free.max.y),
        );
        let painter = ctx.layer_painter(egui::LayerId::background());
        painter.rect_filled(panel, Rounding::same(theme::R_LG), theme::BG);
        let bar_bottom = self.top_bar(ctx);
        self.update_banner(ctx);
        self.dota_update_banner(ctx);
        self.patch_impact_banner(ctx);
        self.sync_hero_preview(ctx, frame.gl());
        match self.view {
            View::Catalog => self.central(ctx),
            View::Heroes => self.heroes_central(ctx, frame.gl()),
            View::Settings => self.settings_central(ctx),
        }
        painter.hline(
            panel.min.x + 1.0..=panel.max.x - 1.0,
            bar_bottom,
            Stroke::new(1.0_f32, theme::BORDER),
        );
        painter.rect_stroke(
            panel,
            Rounding::same(theme::R_LG),
            Stroke::new(1.0_f32, theme::BORDER),
        );
        self.swap_mode_dialog(ctx);
        self.launch_blocked_dialog(ctx);
        self.confirm_dialog(ctx);
        self.revert_dialog(ctx);
        self.preset_dialogs(ctx);
        self.files_dialog(ctx);
        self.gem_dialog(ctx);
        if self.catalog_state.job.is_some() {
            ctx.request_repaint_after(Duration::from_millis(500));
        }

        self.sync_preview(ctx, frame.gl());
        if let Some(p) = &mut self.previews.item {
            p.show(ctx, frame.gl());
            if !p.open {
                p.destroy(frame.gl());
                self.previews.item = None;
                self.previews.sync_key = None;
            }
        }

        // Remember the hero for the next start (debounced to avoid fsync on every click).
        let stored_hero = if self.filters.hero == NO_HERO {
            NO_HERO_CONFIG
        } else {
            self.filters.hero.as_str()
        };
        if self.config.ui_hero != stored_hero {
            self.config.ui_hero = stored_hero.to_string();
            self.persist.saves.debounce(Instant::now());
        }
        self.poll_config(ctx);

        let hidden_or_min = crate::tray::is_window_hidden()
            || ctx.input(|i| i.viewport().minimized.unwrap_or(false));
        if self.runtime.busy() {
            ctx.request_repaint_after(Duration::from_millis(250));
        } else if self.running() && !hidden_or_min {
            ctx.request_repaint_after(Duration::from_secs(5));
        }
    }

    fn on_exit(&mut self, gl: Option<&eframe::glow::Context>) {
        if let Some(preview) = &mut self.previews.hero {
            preview.destroy_context(gl);
        }
        if let Some(preview) = &mut self.previews.item {
            preview.destroy_context(gl);
        }
        if let Some(mut tray) = self.runtime.tray.take() {
            tray.shutdown();
        }
        self.runtime.patch.watcher.shutdown();
        self.runtime.fs_probe.shutdown();
        if !self.persist.saves.discarded && self.persist.saves.save_at.is_some() {
            if let Err(e) = self.persist_config() {
                eprintln!("{e}");
            }
        }
    }

    fn clear_color(&self, _visuals: &egui::Visuals) -> [f32; 4] {
        theme::BG_DEEP.to_normalized_gamma_f32()
    }
}

impl LauncherApp {
    /// True when a foreground blocking `theme::modal` dialog is active.
    pub(super) fn has_blocking_modal(&self) -> bool {
        self.persist.saves.confirm_discard
            || matches!(
                self.modals.active,
                Some(
                    ActiveModal::ChooseSwapMode { .. }
                        | ActiveModal::LaunchBlocked { .. }
                        | ActiveModal::ConfirmRestart
                        | ActiveModal::ConfirmRevert
                        | ActiveModal::RenamePreset { .. }
                        | ActiveModal::ConfirmClearPreset(_)
                        | ActiveModal::ConfirmDeletePreset(_)
                )
            )
    }
}

/// Ensures every profile has a unique non-zero ephemeral ID for stable UI widget keys.
fn assign_profile_ids(profiles: &mut [Profile]) {
    let mut seen = std::collections::HashSet::with_capacity(profiles.len());
    for p in profiles {
        if p.id == 0 || !seen.insert(p.id) {
            p.id = config::next_profile_id();
            seen.insert(p.id);
        }
    }
}

/// Returns the new Dota build id when `items_game.txt` changed since the last catalog refresh.
fn check_catalog_build(cfg: &mut Config, items_hash: Option<u64>) -> Option<String> {
    let build = config::dota_build_id(&cfg.dota_path)?;
    if cfg.catalog_build == build {
        return None;
    }
    if same_item_table(&cfg.dota_path, items_hash) {
        cfg.catalog_build = build;
        return None;
    }
    Some(build)
}

/// Only a published catalog proves which schema was used. The download cache
/// may already contain the inputs of a subsequent failed refresh.
fn same_item_table(dota_exe: &str, items_hash: Option<u64>) -> bool {
    let Some(expected) = items_hash else {
        return false;
    };
    let Some(dir) = crate::vpk::game_dir_from_exe(dota_exe) else {
        return false;
    };
    let Ok(game) = crate::gamedata::raw_table(&dir) else {
        return false;
    };
    catalog::items_hash(&game) == expected
}

fn load_catalog_with_fallback() -> (PathBuf, Catalog, Option<String>) {
    load_catalog_candidates(
        config::assets_candidates(),
        config::app_dir().join("assets"),
    )
}

fn load_catalog_candidates(
    candidates: Vec<PathBuf>,
    fallback: PathBuf,
) -> (PathBuf, Catalog, Option<String>) {
    match Catalog::load_best(candidates) {
        Ok((dir, catalog)) => (dir, catalog, None),
        Err(err) => (
            fallback,
            Catalog::from_json(DEMO_CATALOG).unwrap_or_default(),
            Some(crate::trf!(
                "Открыт демо-каталог. {err}",
                "Using the demo catalog. {err}"
            )),
        ),
    }
}

fn clamp_profile_index(active: usize, len: usize) -> usize {
    active.min(len.saturating_sub(1))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn clamp_profile_index_handles_empty_and_oob() {
        assert_eq!(clamp_profile_index(0, 0), 0);
        assert_eq!(clamp_profile_index(5, 0), 0);
        assert_eq!(clamp_profile_index(5, 2), 1);
        assert_eq!(clamp_profile_index(1, 3), 1);
    }

    #[test]
    fn broken_candidates_never_replace_the_working_catalog_or_original_bytes() {
        let dir = std::env::temp_dir().join(format!(
            "dsl_seed_cat_test_{}_{}",
            std::process::id(),
            crate::win::tick_count_ms()
        ));
        std::fs::create_dir(&dir).unwrap();
        let other = dir.join("other");
        std::fs::create_dir(&other).unwrap();
        let cat = dir.join("catalog.json");
        std::fs::write(&cat, b"{ broken json").unwrap();
        let working = other.join("catalog.json");
        let original = br#"{"skins":[{"id":"my_id","name":"my_name","hero":"hero","slot":"head","rarity":"rare"}]}"#;
        std::fs::write(&working, original).unwrap();
        let load = || load_catalog_candidates(vec![dir.clone(), other.clone()], other.clone());
        let (assets, catalog, warning) = load();
        assert_eq!(assets, other);
        assert!(warning.is_none());
        assert!(catalog.get("my_id").is_some());
        assert_eq!(std::fs::read(&working).unwrap(), original);
        std::fs::write(&working, b"{}").unwrap();
        let (_, catalog, warning) = load();
        assert!(warning.is_some());
        assert!(!catalog.skins.is_empty());
        assert_eq!(std::fs::read(&cat).unwrap(), b"{ broken json");
        assert_eq!(std::fs::read(&working).unwrap(), b"{}");
        assert!(!other.join("catalog.json.corrupt.bak").exists());
        std::fs::write(&cat, DEMO_CATALOG).unwrap();
        std::fs::write(&working, original).unwrap();
        let (_, catalog, warning) = load();
        assert!(warning.is_none());
        assert!(catalog.get("my_id").is_some());

        let _ = std::fs::remove_dir_all(&dir);
    }
}
