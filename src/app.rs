use std::collections::BTreeSet;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::Receiver;
use std::sync::Arc;
use std::time::{Duration, Instant};

use eframe::egui::{self, Color32, FontId, Pos2, Rect, Rounding, Sense, Stroke};

use crate::apply::{self, Install};
use crate::catalog::{self, Catalog, Skin};
use crate::config::{self, Config, Profile};
use crate::icons::IconLoader;
use crate::preview::{Preview, Subject};
use crate::theme::{self, bold_font, Icon, Kind};
use crate::{attach, dota, gsi, job, vpk};

mod dialogs;
mod hero;
mod preview_host;
mod settings;
mod widgets;
use widgets::*;

#[derive(Clone, Copy, PartialEq)]
enum View {
    Catalog,
    Heroes,
    Settings,
}

/// Used to seed a working catalog when none is found on disk.
const DEMO_CATALOG: &str = include_str!("../assets/catalog.json");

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

/// Hero-filter value for items that are not tied to a hero (terrain, HUD...).
const NO_HERO: &str = "\u{0}general";

/// Display order for rarity chips.
const RARITY_ORDER: [&str; 9] = [
    "common", "uncommon", "rare", "mythical", "legendary", "immortal", "arcana", "seasonal",
    "ancient",
];

#[derive(Clone, Copy, PartialEq, Eq, Default)]
pub(crate) enum GemTab {
    Prismatic,
    #[default]
    Kinetic,
    Ethereal,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum SlotGemKind {
    Prismatic([u8; 3]),
    Ethereal([u8; 3]),
    Kinetic,
}

#[derive(Clone)]
pub(crate) struct GemTextures {
    pub(crate) color_base: egui::TextureHandle,
    pub(crate) color_mask: egui::TextureHandle,
    pub(crate) kinetic: Option<egui::TextureHandle>,
    pub(crate) ethereal: Option<egui::TextureHandle>,
    pub(crate) socket_empty: Option<egui::TextureHandle>,
    pub(crate) socket_full: Option<egui::TextureHandle>,
    pub(crate) gem_stat_empty: Option<egui::TextureHandle>,
}

/// Summary of socketed gems shown on an item card's pill & context menu.
#[derive(Clone, Debug, Default)]
pub(crate) struct CardGemBadge {
    /// Whether this card can open the Gems modal (any hero item, non-set).
    pub(crate) can_open: bool,
    /// Optional pill badge displayed on the card thumbnail: `(label, dot_rgb)`.
    pub(crate) pill: Option<(String, Option<[u8; 3]>)>,
    /// Primary socketed gem kind (used to render the authentic Dota 2 gem icon on the card).
    pub(crate) kind: Option<SlotGemKind>,
    /// Short summary shown in the right-click menu, e.g. `"Frostbloom"` or `"Rubiline · 2 кин."`.
    pub(crate) summary: Option<String>,
}

#[derive(Clone, Copy)]
pub(crate) enum StatusKind {
    Ok,
    Warn,
    Error,
}

impl StatusKind {
    pub(crate) fn color(self) -> Color32 {
        match self {
            StatusKind::Ok => theme::EQUIPPED,
            StatusKind::Warn => theme::WARN,
            StatusKind::Error => theme::DANGER,
        }
    }
}

pub struct LauncherApp {
    assets: PathBuf,
    catalog: Catalog,
    catalog_error: Option<String>,
    config: Config,
    profiles: Vec<Profile>,
    active: usize,
    icons: IconLoader,
    search: String,
    hero_filter: String,
    slot_filter: String,
    rarity_filter: Option<String>,
    only_selected: bool,
    status: (StatusKind, String),
    dota_running: Arc<AtomicBool>,
    game_state: (Instant, gsi::GameState),
    job: Option<Receiver<job::Msg>>,
    confirm_restart: bool,
    /// The "revert everything" confirmation is open.
    confirm_revert: bool,
    profiles_dirty: bool,
    /// profiles.json write time after our own last load/save; a newer one
    /// means a preset changed on disk (e.g. «SELECT» in Dota).
    profiles_seen: Option<std::time::SystemTime>,
    view: View,
    /// Slot opened on the hero screen.
    hero_slot: Option<String>,
    /// Hero screen shows persona slots instead of the normal look.
    hero_persona: bool,
    preview: Option<Preview>,
    hero_preview: Option<Preview>,
    hero_preview_input: Option<HeroPreviewInput>,
    hero_preview_error: Option<String>,
    /// Preview to open on the next frame (needs the GL context).
    pending_preview: Option<PreviewRequest>,
    only_favorites: bool,
    sort: SortMode,
    /// Files attached by the user, per item id.
    custom: config::CustomFiles,
    /// Item whose "own files" window is open.
    files_window: Option<String>,
    /// Item id (or `"hero:<Hero>"` / `"hero:<Hero>|<slot>"`) whose Gems picker window is open.
    gem_window: Option<String>,
    gem_tab: GemTab,
    gem_search: String,
    /// Cached Dota 2 gem socket textures (`gem_color`, `gem_color_mask`, `gem_animation`, `gem_effect`)
    /// keyed by `dota_path`.
    gem_textures: Option<(String, Option<GemTextures>)>,
    /// Running catalog refresh (gencatalog), if any.
    catalog_job: Option<Receiver<Result<String, String>>>,
    /// First-start catalog setup was started.
    setup_started: bool,
    /// Dota build id when the game was updated after the last catalog refresh.
    catalog_outdated: Option<String>,
    /// Override folder currently mounted in gameinfo.gi.
    mounted_mod_dir: PathBuf,
    /// The Heroes tab's sets of one hero, as cards: (hero, persona, sets loaded,
    /// catalog size) -> (card, members). Worked out once, not every frame.
    hero_sets: Option<((String, bool, usize, usize), Vec<(Skin, Vec<String>)>)>,
    /// Letters typed on the hero picker (type-to-find) and when the last one came.
    hero_typed: String,
    hero_typed_at: Instant,
    /// Background GitHub Releases version check.
    update_check: Option<Receiver<Option<crate::update::Release>>>,
    /// Newer launcher release on GitHub, if found.
    update_available: Option<crate::update::Release>,
    /// Background auto-update download & binary swap job.
    update_install: Option<Receiver<crate::update::InstallEvent>>,
    update_install_msg: Option<String>,
    /// User dismissed the update notice for this session.
    update_dismissed: bool,
    /// Windows system tray icon.
    tray: Option<crate::tray::Tray>,
    /// Hide the launcher into the tray once the current launch job succeeds.
    hide_after_job: bool,
    /// Hero picker: show only heroes with at least one equipped item in the active preset.
    heroes_only_equipped: bool,
    /// Focus the top-bar search input on the next frame (Ctrl+F).
    focus_search: bool,
    /// Preset rename dialog: (preset index, draft name, needs initial focus).
    rename_preset: Option<(usize, String, bool)>,
    /// Preset index awaiting "clear all items" confirmation.
    confirm_clear_preset: Option<usize>,
    /// Preset index awaiting "delete preset" confirmation.
    confirm_delete_preset: Option<usize>,
    /// Cached filesystem checks (refreshed every 2s or on path change) to avoid per-frame `stat()`.
    fs_probe_at: Instant,
    cached_dota_path: String,
    cached_dota_valid: bool,
    cached_has_dota: bool,
    cached_dll_found: bool,
    /// Throttles `profiles.json` mtime checks in `update()`.
    profiles_poll: Instant,
    /// Monotonic counter incremented when `self.catalog` is reloaded.
    catalog_rev: u64,
    /// Cached present rarities for the current catalog revision.
    cached_rarities: (u64, Vec<String>),
    /// Cached filtered and sorted indices into `self.catalog.skins` for the Catalog view.
    catalog_cache: Option<(CatalogFilterKey, Vec<usize>)>,
}

#[derive(Clone, PartialEq, Eq)]
struct CatalogFilterKey {
    catalog_rev: u64,
    query: String,
    hero: String,
    slot: String,
    rarity: Option<String>,
    only_selected: bool,
    only_favorites: bool,
    sort: SortMode,
    selected: BTreeSet<String>,
    favorites: BTreeSet<String>,
}

enum PreviewRequest {
    /// "3D" on a card: the item on its hero, or alone for general items.
    Item(String),
    /// The hero page's automatically displayed outfit.
    Hero { hero: String, persona: bool },
}

struct HeroPreviewInput {
    hero: String,
    persona: bool,
    dota_path: String,
    profile: Profile,
    catalog_size: usize,
}

impl LauncherApp {
    pub fn new(cc: &eframe::CreationContext<'_>) -> Self {
        theme::install(&cc.egui_ctx);
        gsi::start_server();

        let config = config::load_config();
        let (assets, mut catalog, catalog_error) = load_catalog_with_fallback();
        let custom = config::load_custom_files();
        catalog.merge_custom(&custom);
        let mut config = config;
        let catalog_outdated = check_catalog_build(&mut config);
        let game_dir = vpk::game_dir_from_exe(&config.dota_path);
        let initial_has_dota = game_dir.is_some();
        if let Some(dir) = &game_dir {
            let _ = gsi::install_cfg(dir);
        }
        // Make sure the override folder is actually mounted by the game.
        let mod_dir = config::resolve_mod_dir(&config);
        let mut mount_result = if config.memory_swap {
            Ok(crate::tr!("подмена в памяти, папка оверрайдов не используется", "memory mode, the overrides folder is not used").to_string())
        } else {
            crate::mount::ensure(&config.dota_path, &mod_dir)
        };
        if mount_result.is_ok() && !config.memory_swap {
            if let Some(moved) = crate::mount::migrate_legacy_dir(&config.dota_path, &mod_dir) {
                mount_result = Ok(moved);
            }
        }
        let icons = IconLoader::new(&cc.egui_ctx, game_dir);

        let mut profiles = config::load_profiles();
        if profiles.is_empty() {
            profiles.push(Profile {
                name: crate::tr!("Основной", "Main").to_string(),
                ..Default::default()
            });
            // in-game picks read presets from disk
            let _ = config::save_profiles(&profiles);
        } else {
            let mut cleaned = false;
            for p in &mut profiles {
                let before = p.skins.clone();
                crate::picks::dedupe_slots(p, &catalog);
                cleaned |= p.skins != before;
            }
            if cleaned {
                let _ = config::save_profiles(&profiles);
            }
        }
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
        if let Err(e) = &mount_result {
            if !config.dota_path.is_empty() {
                status = (
                    StatusKind::Error,
                    crate::trf!("Монтирование оверрайдов не удалось: {e}", "Mounting the overrides failed: {e}"),
                );
            }
        }

        crate::card::remove_legacy_companion();
        // «SELECT» in Dota puts an item on (memory mode)
        crate::card::start(cc.egui_ctx.clone());
        // style names of items (style switcher on the cards)
        crate::styles::load_in_background(config::load_config().dota_path, cc.egui_ctx.clone());
        // item sets (the Heroes tab's "Sets" tile)
        crate::bundles::load_in_background(config::load_config().dota_path, cc.egui_ctx.clone());
        // per-ability cosmetic effects (the Heroes tab's "Ability Effects" tile)
        crate::ability_fx::load_in_background(config::load_config().dota_path, cc.egui_ctx.clone());

        // The launcher always opens on the Heroes tab (last hero is restored).
        let view = View::Heroes;
        let hero_filter = config.ui_hero.clone();


        let tray = Some(crate::tray::Tray::start(cc.egui_ctx.clone()));

        let initial_dota_valid = Path::new(&config.dota_path).is_file();
        let initial_dll_found = crate::inject::find_dll().is_some();
        let initial_dota_path = config.dota_path.clone();
        let initial_rarities = (0, present_rarities(&catalog));

        Self {
            assets,
            catalog,
            catalog_error,
            config,
            profiles,
            active,
            icons,
            search: String::new(),
            hero_filter,
            slot_filter: String::new(),
            rarity_filter: None,
            only_selected: false,
            status,
            dota_running: dota::spawn_watcher(cc.egui_ctx.clone()),
            game_state: (Instant::now() - Duration::from_secs(60), gsi::GameState::Unknown),
            job: None,
            confirm_restart: false,
            confirm_revert: false,
            profiles_dirty: false,
            profiles_seen: config::profiles_modified(),
            view,
            hero_slot: None,
            hero_persona: false,

            preview: None,
            hero_preview: None,
            hero_preview_input: None,
            hero_preview_error: None,
            // `--preview <item id>` opens the 3D preview right away
            pending_preview: std::env::args()
                .skip_while(|a| a != "--preview")
                .nth(1)
                .map(PreviewRequest::Item),
            only_favorites: false,
            sort: SortMode::Default,
            custom,
            files_window: None,
            gem_window: None,
            gem_tab: GemTab::Ethereal,
            gem_search: String::new(),
            gem_textures: None,
            catalog_job: None,

            setup_started: false,
            catalog_outdated,
            mounted_mod_dir: mod_dir,
            hero_sets: None,
            hero_typed: String::new(),
            hero_typed_at: Instant::now(),
            update_check: Some(crate::update::spawn_check(cc.egui_ctx.clone())),
            update_available: None,
            update_install: None,
            update_install_msg: None,
            update_dismissed: false,
            tray,
            hide_after_job: false,
            heroes_only_equipped: false,
            focus_search: false,
            rename_preset: None,
            confirm_clear_preset: None,
            confirm_delete_preset: None,
            fs_probe_at: Instant::now(),
            cached_dota_path: initial_dota_path,
            cached_dota_valid: initial_dota_valid,
            cached_has_dota: initial_has_dota,
            cached_dll_found: initial_dll_found,
            profiles_poll: Instant::now(),
            catalog_rev: 0,
            cached_rarities: initial_rarities,
            catalog_cache: None,
        }
    }

    // ------------------------------------------------------------ card actions

    fn handle_card_events(&mut self, events: Vec<(String, CardAction)>) {
        for (id, action) in events {
            match action {
                CardAction::Toggle => self.toggle_skin(&id),
                CardAction::Preview => self.pending_preview = Some(PreviewRequest::Item(id)),
                CardAction::Favorite => {
                    if !self.config.favorites.remove(&id) {
                        self.config.favorites.insert(id);
                    }
                    let _ = config::save_config(&self.config);
                }
                CardAction::Files => self.files_window = Some(id),
                CardAction::Style(n) => self.set_style(&id, n),
                CardAction::Gem => {
                    self.open_gems_dialog(id, None);
                }
                CardAction::None => {}
            }
        }
    }

    // ------------------------------------------------------------ own files

    fn attach_files(&mut self, id: &str, paths: Vec<PathBuf>) {
        if paths.is_empty() {
            return;
        }
        let model = self
            .catalog
            .skins
            .iter()
            .find(|s| s.id == id)
            .and_then(|s| s.model.clone());
        let outcome = attach::attach(id, model.as_deref(), &paths);
        let added = outcome.added.len();
        if added > 0 {
            let list = self.custom.entry(id.to_string()).or_default();
            for f in &outcome.added {
                list.retain(|x| x.to != f.to || x.from != f.from);
                list.push(f.clone());
            }
            self.catalog.merge_custom(&self.custom);
            if let Err(e) = config::save_custom_files(&self.custom) {
                self.set_status(StatusKind::Error, e);
                return;
            }
        }
        if outcome.errors.is_empty() {
            self.set_status(StatusKind::Ok, crate::trf!("Добавлено файлов: {added}", "Files added: {added}"));
        } else {
            self.set_status(
                StatusKind::Warn,
                crate::trf!("Добавлено: {added}. Пропущено: {}", "Added: {added}. Skipped: {}", outcome.errors.join("; ")),
            );
        }
    }

    fn remove_attached(&mut self, id: &str, file: &catalog::FileMap) {
        if let Some(list) = self.custom.get_mut(id) {
            list.retain(|f| f != file);
            if list.is_empty() {
                self.custom.remove(id);
            }
        }
        if let Some(skin) = self.catalog.skins.iter_mut().find(|s| s.id == id) {
            skin.files.retain(|f| f != file);
        }
        attach::remove_copy(file);
        let _ = config::save_custom_files(&self.custom);
    }


    // ------------------------------------------------------------ catalog refresh

    /// Re-downloads the item schema and rebuilds catalog.json in the current assets folder.
    fn start_catalog_refresh(&mut self, ctx: &egui::Context) {
        if self.catalog_job.is_some() {
            return;
        }
        let out = self.assets.clone();
        let (tx, rx) = std::sync::mpsc::channel();
        let ctx = ctx.clone();
        std::thread::Builder::new()
            .name("catalog-refresh".into())
            .spawn(move || {
                let result = crate::gencatalog::build_catalog(&out, true);
                let _ = tx.send(result);
                ctx.request_repaint();
            })
            .ok();
        self.catalog_job = Some(rx);
        self.set_status(StatusKind::Warn, crate::tr!("Обновляю каталог: скачиваю свежую схему предметов…", "Updating the catalog: downloading a fresh item schema…"));
    }

    /// Build the item catalog on first start; all resource readers are native.
    fn first_start_setup(&mut self, ctx: &egui::Context) {
        if self.setup_started { return; }
        self.setup_started = true;
        if self.catalog.skins.len() < 100 { self.start_catalog_refresh(ctx); }
    }

    fn poll_update(&mut self) {
        if let Some(rx) = &self.update_check {
            match rx.try_recv() {
                Ok(rel) => {
                    self.update_available = rel;
                    self.update_check = None;
                }
                Err(std::sync::mpsc::TryRecvError::Disconnected) => {
                    self.update_check = None;
                }
                Err(std::sync::mpsc::TryRecvError::Empty) => {}
            }
        }
        let mut restart_exe: Option<std::path::PathBuf> = None;
        let mut install_err: Option<String> = None;
        let mut clear_install = false;
        if let Some(rx) = &self.update_install {
            loop {
                match rx.try_recv() {
                    Ok(crate::update::InstallEvent::Progress(msg)) => {
                        self.update_install_msg = Some(msg);
                    }
                    Ok(crate::update::InstallEvent::ReadyToRestart(exe)) => {
                        restart_exe = Some(exe);
                        clear_install = true;
                        break;
                    }
                    Ok(crate::update::InstallEvent::Error(err)) => {
                        install_err = Some(err);
                        clear_install = true;
                        break;
                    }
                    Err(std::sync::mpsc::TryRecvError::Disconnected) => {
                        clear_install = true;
                        break;
                    }
                    Err(std::sync::mpsc::TryRecvError::Empty) => break,
                }
            }
        }
        if clear_install {
            self.update_install = None;
            self.update_install_msg = None;
        }
        if let Some(err) = install_err {
            self.set_status(StatusKind::Error, err);
        }
        if let Some(exe) = restart_exe {
            let _ = config::save_config(&self.config);
            if self.profiles_dirty {
                let _ = config::save_profiles(&self.profiles);
                self.profiles_dirty = false;
            }
            crate::win::release_single_instance();
            match std::process::Command::new(&exe).spawn() {
                Ok(_) => {
                    self.tray = None;
                    std::process::exit(0);
                }
                Err(e) => {
                    let _ = crate::win::single_instance(crate::WINDOW_TITLE);
                    self.set_status(
                        StatusKind::Error,
                        crate::trf!(
                            "Обновление установлено, но перезапуск не удался: {e}",
                            "Update installed, but restart failed: {e}"
                        ),
                    );
                }
            }
        }
    }


    fn poll_catalog_job(&mut self, ctx: &egui::Context) {
        let Some(rx) = &self.catalog_job else { return };
        let result = match rx.try_recv() {
            Ok(r) => r,
            Err(std::sync::mpsc::TryRecvError::Empty) => return,
            Err(std::sync::mpsc::TryRecvError::Disconnected) => {
                self.catalog_job = None;
                self.set_status(
                    StatusKind::Error,
                    crate::tr!("Фоновое обновление каталога прервалось", "Background catalog refresh stopped unexpectedly"),
                );
                return;
            }
        };
        self.catalog_job = None;
        match result {
            Ok(_) => {
                if let Some(build) = config::dota_build_id(&self.config.dota_path) {
                    self.config.catalog_build = build;
                    let _ = config::save_config(&self.config);
                }
                self.catalog_outdated = None;
                self.reload_catalog(ctx);
            }
            Err(e) => self.set_status(StatusKind::Error, crate::trf!("Обновление каталога не удалось: {e}", "Catalog update failed: {e}")),
        }
    }


    fn set_status(&mut self, kind: StatusKind, msg: impl Into<String>) {
        self.status = (kind, msg.into());
    }

    fn running(&self) -> bool {
        self.dota_running.load(Ordering::SeqCst)
    }

    /// Cached GSI state, refreshed at most every 2 s.
    fn game_state(&mut self) -> gsi::GameState {
        if self.game_state.0.elapsed() > Duration::from_secs(2) {
            self.game_state = (Instant::now(), gsi::query());
        }
        self.game_state.1.clone()
    }

    fn set_active(&mut self, i: usize) {
        self.active = i;
        self.config.active_profile = i;
        let _ = config::save_config(&self.config);
    }

    fn refresh_fs_probes(&mut self) {
        if self.cached_dota_path != self.config.dota_path || self.fs_probe_at.elapsed() >= Duration::from_secs(2) {
            self.cached_dota_path = self.config.dota_path.clone();
            self.cached_dota_valid = Path::new(&self.config.dota_path).is_file();
            self.cached_has_dota = vpk::game_dir_from_exe(&self.config.dota_path).is_some();
            self.cached_dll_found = crate::inject::find_dll().is_some();
            self.fs_probe_at = Instant::now();
        }
    }

    pub(crate) fn has_dota(&self) -> bool {
        self.cached_has_dota
    }

    pub(crate) fn rarities(&self) -> &[String] {
        &self.cached_rarities.1
    }

    fn active_index(&self) -> usize {
        self.active.min(self.profiles.len().saturating_sub(1))
    }

    fn selected_ids(&self) -> BTreeSet<String> {
        self.profiles[self.active_index()].skins.iter().cloned().collect()
    }

    /// Puts a whole set on (replacing the items of the same slots), or takes it
    /// off when every piece is worn already.
    fn wear_set(&mut self, name: &str, members: &[String]) {
        let idx = self.active_index();
        let catalog = &self.catalog;
        let profile = &mut self.profiles[idx];
        if members.iter().all(|m| profile.skins.contains(m)) {
            profile.skins.retain(|id| !members.contains(id));
            self.set_status(StatusKind::Ok, crate::trf!("Набор «{name}» снят", "Set “{name}” taken off"));
        } else {
            let items: Vec<&Skin> = catalog.skins.iter().filter(|s| members.contains(&s.id)).collect();
            crate::picks::wear(profile, catalog, &items);
            self.set_status(StatusKind::Ok, crate::trf!("Надет набор «{name}»: предметов {}", "Set “{name}” put on: {} items", members.len()));
        }
        self.profiles_dirty = true;
    }

    /// Adds or removes an item; adding replaces items of the same hero and slot.
    fn toggle_skin(&mut self, id: &str) {
        let idx = self.active_index();
        self.profiles_dirty = true;
        let list = &mut self.profiles[idx].skins;
        if let Some(pos) = list.iter().position(|s| s == id) {
            list.remove(pos);
            return;
        }

        let mut replaced: Vec<String> = Vec::new();
        if let Some(new_skin) = self.catalog.skins.iter().find(|s| s.id == id) {
            if catalog::is_persona_slot(&new_skin.slot) {
                for h in new_skin.hero_names() {
                    self.profiles[idx]
                        .persona_items
                        .remove(&catalog::persona_item_key(h, &new_skin.slot));
                }
            }
            let list = &mut self.profiles[idx].skins;
            list.retain(|other_id| {
                let other = self.catalog.skins.iter().find(|s| &s.id == other_id);
                match other {
                    Some(o) if new_skin.conflicts_with(o) => {
                        replaced.push(o.name.clone());
                        false
                    }
                    _ => true,
                }
            });
        }
        self.profiles[idx].skins.push(id.to_string());

        if !replaced.is_empty() {
            self.set_status(
                StatusKind::Ok,
                crate::trf!("Заменено: {}", "Replaced: {}", replaced.join(", ")),
            );
        }
    }

    /// Equips or removes a regular hero item inside a persona slot (Automaton `CanEquipFromSlotType`),
    /// independently of the hero's classic loadout.
    fn toggle_persona_item(&mut self, hero: &str, persona_slot: &str, id: &str) {
        let idx = self.active_index();
        self.profiles_dirty = true;
        let key = catalog::persona_item_key(hero, persona_slot);
        let profile = &mut self.profiles[idx];
        if profile.persona_items.get(&key).is_some_and(|cur| cur == id) {
            profile.persona_items.remove(&key);
            return;
        }
        // Clear any native item in the same persona slot from `profile.skins`.
        profile.skins.retain(|other_id| {
            !self
                .catalog
                .skins
                .iter()
                .any(|s| s.id == *other_id && s.slot == persona_slot && s.fits_hero(hero))
        });
        profile.persona_items.insert(key, id.to_string());
    }

    /// Chosen style of an item (and of its set's worn pieces) in the active preset.
    fn set_style(&mut self, id: &str, style: u32) {
        let Some(skin) = self.catalog.skins.iter().find(|s| s.id == id) else { return };
        let idx = self.active_index();
        let worn: Vec<String> = self
            .catalog
            .skins
            .iter()
            .filter(|s| self.profiles[idx].skins.contains(&s.id))
            .map(|s| s.name.clone())
            .collect();
        let name = skin.name.clone();
        crate::styles::set(&mut self.profiles[idx].styles, &name, style, &worn);
        self.profiles_dirty = true;
        let styles = crate::styles::of(&name);
        if let Some(n) = styles.get(style as usize) {
            let msg = if self.config.memory_swap {
                crate::trf!("Стиль «{}»: {n}", "Style of “{}”: {n}", name)
            } else {
                crate::trf!("Стиль «{}»: {n} — нажмите «Применить»", "Style of “{}”: {n} — press Apply", name)
            };
            self.set_status(StatusKind::Ok, msg);
        }
    }

    /// Chosen prismatic gem of an item in the active preset (`None` = item's own default colour).
    fn set_gem(&mut self, id: &str, color: Option<&str>) {
        let Some(skin) = self.catalog.skins.iter().find(|s| s.id == id) else { return };
        let name = skin.name.clone();
        let hero = skin.hero.clone();
        let same_hero_keys: Vec<String> = self
            .catalog
            .skins
            .iter()
            .filter(|s| !hero.is_empty() && hero != NO_HERO && s.hero == hero)
            .flat_map(|s| [s.id.clone(), s.name.clone()])
            .collect();
        let idx = self.active_index();
        let profile = &mut self.profiles[idx];
        // Keep one active prismatic colour per hero so `gems::lines` always applies the latest pick.
        for k in &same_hero_keys {
            profile.gems.remove(k);
        }
        profile.gems.remove(id);
        profile.gems.remove(&name);
        if let Some(c) = color.map(str::trim).filter(|c| !c.is_empty()) {
            profile.gems.insert(id.to_string(), c.to_string());
        }
        self.profiles_dirty = true;
    }

    /// Ensures a catalog item is equipped in the active preset when socketing a gem into it.
    fn ensure_item_selected(&mut self, id: &str) {
        if id.starts_with(crate::gems::HERO_KEY_PREFIX) {
            return;
        }
        let idx = self.active_index();
        if !self.profiles[idx].skins.iter().any(|s| s == id) {
            self.toggle_skin(id);
        }
    }

    fn toggle_kinetic_gem(&mut self, target_id: &str, hero_name: &str, kinetic_id: u32) {
        let idx = self.active_index();
        let is_hero_ctx = !hero_name.is_empty() && hero_name != NO_HERO;
        // If this kinetic gem is already active anywhere on this hero, remove it cleanly.
        let mut removed = false;
        let hero_skin_keys: Vec<String> = if is_hero_ctx {
            self.catalog
                .skins
                .iter()
                .filter(|s| s.fits_hero(hero_name))
                .flat_map(|s| [s.id.clone(), s.name.clone()])
                .collect()
        } else {
            Vec::new()
        };
        let keys_to_check: Vec<String> = self.profiles[idx]
            .kinetic_gems
            .keys()
            .filter(|k| {
                *k == target_id
                    || (is_hero_ctx
                        && (crate::gems::parse_hero_key(k).is_some_and(|(h, _)| h == hero_name)
                            || hero_skin_keys.iter().any(|sk| sk == *k)))
            })
            .cloned()
            .collect();
        for k in keys_to_check {
            if let Some(list) = self.profiles[idx].kinetic_gems.get_mut(&k) {
                let before = list.len();
                list.retain(|&id| id != kinetic_id);
                if list.len() != before {
                    removed = true;
                }
                if list.is_empty() {
                    self.profiles[idx].kinetic_gems.remove(&k);
                }
            }
        }
        if !removed {
            let entry = self.profiles[idx]
                .kinetic_gems
                .entry(target_id.to_string())
                .or_default();
            if !entry.contains(&kinetic_id) {
                entry.push(kinetic_id);
            }
            self.ensure_item_selected(target_id);
        }
        self.profiles_dirty = true;
    }

    fn clear_kinetic_gems(&mut self, target_id: &str, hero_name: &str) {
        let idx = self.active_index();
        let is_hero_ctx = !hero_name.is_empty() && hero_name != NO_HERO;
        let hero_skin_keys: std::collections::HashSet<String> = if is_hero_ctx {
            self.catalog
                .skins
                .iter()
                .filter(|s| s.fits_hero(hero_name))
                .flat_map(|s| [s.id.clone(), s.name.clone()])
                .collect()
        } else {
            Default::default()
        };
        let before = self.profiles[idx].kinetic_gems.len();
        self.profiles[idx].kinetic_gems.retain(|k, _| {
            k != target_id
                && !(is_hero_ctx
                    && (crate::gems::parse_hero_key(k).is_some_and(|(h, _)| h == hero_name)
                        || hero_skin_keys.contains(k)))
        });
        if self.profiles[idx].kinetic_gems.len() != before {
            self.profiles_dirty = true;
        }
    }

    fn set_ethereal_gem(&mut self, target_id: &str, effect: Option<u32>) {
        let idx = self.active_index();
        match effect {
            Some(eff_id) => {
                let prev_color = self.profiles[idx]
                    .ethereal_gems
                    .get(target_id)
                    .and_then(|p| p.color.clone());
                let target = if let Some((_, slot_opt)) = crate::gems::parse_hero_key(target_id) {
                    match slot_opt {
                        Some(s) => config::EtherealTarget::Slot(s.to_string()),
                        None => config::EtherealTarget::Hero,
                    }
                } else {
                    let is_wearable = self
                        .catalog
                        .skins
                        .iter()
                        .find(|s| s.id == target_id)
                        .is_some_and(|s| crate::schema::wearable_slot(&s.slot) && s.model.is_some());
                    if is_wearable {
                        config::EtherealTarget::Item
                    } else {
                        config::EtherealTarget::Hero
                    }
                };
                let keep_color = crate::gamedata::cached()
                    .and_then(|gd| gd.ethereal_gems.iter().find(|e| e.id == eff_id))
                    .is_some_and(|e| e.colorable);
                self.profiles[idx].ethereal_gems.insert(
                    target_id.to_string(),
                    config::EtherealPick {
                        effect: eff_id,
                        color: if keep_color { prev_color } else { None },
                        target,
                    },
                );
                self.ensure_item_selected(target_id);
            }
            None => {
                self.profiles[idx].ethereal_gems.remove(target_id);
            }
        }
        self.profiles_dirty = true;
    }

    fn set_ethereal_color(&mut self, target_id: &str, color: Option<String>) {
        let idx = self.active_index();
        if let Some(pick) = self.profiles[idx].ethereal_gems.get_mut(target_id) {
            pick.color = color.filter(|s| !s.trim().is_empty());
            self.profiles_dirty = true;
        }
    }

    fn reload_catalog(&mut self, ctx: &egui::Context) {
        let (assets, mut catalog, error) = load_catalog_with_fallback();
        catalog.merge_custom(&self.custom);
        self.assets = assets;
        self.catalog = catalog;
        self.catalog_rev = self.catalog_rev.wrapping_add(1);
        self.cached_rarities = (self.catalog_rev, present_rarities(&self.catalog));
        self.catalog_cache = None;
        self.hero_preview_input = None;
        self.catalog_error = error;
        self.icons = IconLoader::new(ctx, vpk::game_dir_from_exe(&self.config.dota_path));
        match self.catalog_error.clone() {
            Some(err) => self.set_status(StatusKind::Warn, crate::trf!("Перезагрузка: {err}", "Reload: {err}")),
            None => self.set_status(
                StatusKind::Ok,
                crate::trf!("Перезагружено предметов: {}, {}", "Items reloaded: {}, {}",
                    self.catalog.skins.len(),
                    self.icons.source
                ),
            ),
        }
    }

    fn open_assets_folder(&mut self) {
        let _ = std::fs::create_dir_all(&self.assets);
        match std::process::Command::new("explorer").arg(&self.assets).spawn() {
            Ok(_) => self.set_status(
                StatusKind::Ok,
                crate::trf!("Открыта папка {}", "Opened folder {}", self.assets.display()),
            ),
            Err(e) => self.set_status(StatusKind::Error, crate::trf!("Не удалось открыть папку: {e}", "Could not open the folder: {e}")),
        }
    }

    fn save_all(&mut self) {
        // If the override folder changed, unmount the old one in gameinfo.gi
        // and mount the new one instead.
        let now = config::resolve_mod_dir(&self.config);
        if now != self.mounted_mod_dir && !self.config.dota_path.is_empty() && !self.config.memory_swap {
            let old = self.mounted_mod_dir.clone();
            if let Err(e) = crate::mount::remove(&self.config.dota_path, &old) {
                self.set_status(
                    StatusKind::Warn,
                    crate::trf!("Не удалось снять старую папку оверрайдов: {e}", "Could not remove the old overrides folder: {e}"),
                );
            }
            match crate::mount::ensure(&self.config.dota_path, &now) {
                Ok(_) => self.mounted_mod_dir = now,
                Err(e) => {
                    self.set_status(
                        StatusKind::Error,
                        crate::trf!("Монтирование оверрайдов не удалось: {e}", "Mounting the overrides failed: {e}"),
                    );
                }
            }
        }
        let profiles = config::save_profiles(&self.profiles);
        self.profiles_seen = config::profiles_modified();
        let cfg = config::save_config(&self.config);
        match (profiles, cfg) {
            (Ok(_), Ok(_)) => self.set_status(StatusKind::Ok, crate::tr!("Пресеты и настройки сохранены.", "Presets and settings saved.")),
            (Err(e), _) | (_, Err(e)) => self.set_status(StatusKind::Error, e),
        }
    }

    fn build_plan(&self, restart: bool) -> job::Plan {
        let ids = self.selected_ids();
        let profile = &self.profiles[self.active_index()];
        let persona_extra = catalog::persona_slot_skins(&self.catalog, &profile.persona_items);
        let mut all: Vec<&Skin> = self.catalog.skins.iter().filter(|s| ids.contains(&s.id)).collect();
        all.extend(persona_extra.iter());
        // as the heroes look (a hero whose persona the preset has: its persona's items); its
        // classic items' swaps stay for the menu's classic look
        let chosen = catalog::worn(all.clone());
        let menu_only = catalog::menu_only(&all, &chosen);
        // the items the account wears: their files take the preset's too
        let owned = crate::vpk::game_dir_from_exe(&self.config.dota_path).map(|d| crate::owned::equipped(&d)).unwrap_or_default();
        let (overrides, schema_picks, unsupported) =
            crate::extract::plan(&all, &self.catalog, &self.config.override_targets, &owned);
        let emblem = crate::emblem::from_preset(&chosen);
        let mut general = crate::visuals::general_items(&chosen);
        let mut hero_items = crate::visuals::hero_items(&chosen);
        crate::visuals::with_siblings(&mut hero_items, &self.catalog, &owned);
        crate::visuals::with_styles(&mut general, &mut hero_items, &self.profiles[self.active_index()].styles);
        job::Plan {
            apply_tick: 0,
            install: Install::new(
                &chosen,
                &self.assets,
                config::resolve_mod_dir(&self.config),
                self.config.pack_vpk,
            ),
            overrides,
            schema_picks,
            unsupported,
            general,
            hero_items,

            emblem,
            dota_exe: self.config.dota_path.clone(),
            launch_args: self.config.launch_args.clone(),
            restart,
            memory_swap: self.config.memory_swap,
            owned,
            gems: crate::gems::chosen(&self.catalog, &self.profiles[self.active_index()].gems),
            kinetic_gems: crate::gems::chosen_kinetics(&chosen, &self.profiles[self.active_index()].kinetic_gems),
            kinetic_item_gems: crate::gems::chosen_kinetic_items(&chosen, &self.profiles[self.active_index()].kinetic_gems),
            ethereal_gems: crate::gems::chosen_ethereals(&chosen, &self.profiles[self.active_index()].ethereal_gems),
            menu_only,
            ability_effects: crate::ability_fx::chosen(
                &self.catalog,
                &self.profiles[self.active_index()].ability_effects,
                &self.profiles[self.active_index()].styles,
            ),
        }
    }

    fn start_job(&mut self, ctx: &egui::Context, restart: bool) {
        if self.job.is_some() {
            return;
        }
        let _ = config::save_config(&self.config);
        let will_launch = !self.running() || restart;
        self.hide_after_job = self.config.minimize_to_tray_on_launch && will_launch;
        self.job = Some(job::spawn(self.build_plan(restart), ctx.clone()));
        self.set_status(StatusKind::Warn, crate::tr!("Выполняется…", "Working…"));
    }

    /// Apply button: plain apply when Dota is closed; when it runs, restart it
    /// but only from the menu (GSI), asking first if the state is unknown.
    fn request_apply(&mut self, ctx: &egui::Context) {
        if self.config.memory_swap {
            // No restart: a running Dota gets the new table; an empty preset
            // brings the default looks back.
            self.start_job(ctx, false);
            return;
        }
        if self.selected_ids().is_empty() {
            self.set_status(StatusKind::Warn, crate::tr!("В этом пресете ничего не выбрано.", "Nothing is selected in this preset."));
            return;
        }
        if !self.running() {
            self.start_job(ctx, false);
            return;
        }
        self.game_state.0 = Instant::now() - Duration::from_secs(60);
        let state = self.game_state();
        if state.safe_to_close() {
            self.start_job(ctx, true);
        } else if state == gsi::GameState::Unknown {
            self.confirm_restart = true;
        } else {
            self.set_status(
                StatusKind::Warn,
                crate::tr!("Идёт матч: перезапуск возможен только в меню или после игры.", "A match is on: restarting is only possible in the menu or after the game."),
            );
        }
    }

    fn launch_current(&mut self, ctx: &egui::Context) {
        if self.running() {
            self.set_status(StatusKind::Warn, crate::tr!("Dota 2 уже запущена.", "Dota 2 is already running."));
            return;
        }
        if self.config.memory_swap {
            // The DLL must be injected at start; the job builds its table and launches.
            self.start_job(ctx, false);
            return;
        }
        if let Some(dir) = vpk::game_dir_from_exe(&self.config.dota_path) {
            let _ = gsi::install_cfg(&dir);
        }
        // Steam may rewrite gameinfo.gi on update; re-check before launching.
        let mod_dir = config::resolve_mod_dir(&self.config);
        match crate::mount::ensure(&self.config.dota_path, &mod_dir) {
            Ok(_) => {}
            Err(e) => {
                self.set_status(StatusKind::Error, crate::trf!("Монтирование оверрайдов: {e}", "Mounting the overrides: {e}"));
                return;
            }
        }
        let args = gsi::with_launch_flag(&self.config.launch_args);
        match dota::launch(&self.config.dota_path, &args) {
            Ok(msg) => {
                self.set_status(StatusKind::Ok, msg);
                if self.config.minimize_to_tray_on_launch {
                    crate::tray::set_window_hidden(true);
                    ctx.send_viewport_cmd(egui::ViewportCommand::Visible(false));
                }
            }
            Err(e) => self.set_status(StatusKind::Error, crate::trf!("Не удалось запустить: {e}", "Could not start: {e}")),
        }
    }

    fn poll_job(&mut self, ctx: &egui::Context) {
        let Some(rx) = &self.job else { return };
        let mut finished = false;
        let mut succeeded = false;
        let mut latest: Option<(StatusKind, String)> = None;
        loop {
            match rx.try_recv() {
                Ok(job::Msg::Step(s)) => latest = Some((StatusKind::Warn, s)),
                Ok(job::Msg::Done(Ok(s))) => {
                    latest = Some((StatusKind::Ok, s));
                    finished = true;
                    succeeded = true;
                }
                Ok(job::Msg::Done(Err(e))) => {
                    latest = Some((StatusKind::Error, e));
                    finished = true;
                }
                Err(std::sync::mpsc::TryRecvError::Empty) => break,
                Err(std::sync::mpsc::TryRecvError::Disconnected) => {
                    if !finished {
                        latest = Some((
                            StatusKind::Error,
                            crate::tr!("Фоновая задача завершилась аварийно", "Background task terminated unexpectedly").into(),
                        ));
                        finished = true;
                    }
                    break;
                }
            }
        }
        if let Some((k, s)) = latest {
            self.set_status(k, s);
        }
        if finished {
            self.job = None;
            let hide = std::mem::take(&mut self.hide_after_job);
            if hide && succeeded {
                crate::tray::set_window_hidden(true);
                ctx.send_viewport_cmd(egui::ViewportCommand::Visible(false));
            }
        }
    }


    /// Reverts all launcher changes (memory swap table, schema mount, file overrides, autoexec, GSI); keeps presets.
    fn revert_all(&mut self) {
        let dota = self.config.dota_path.clone();
        let mod_dir = config::resolve_mod_dir(&self.config);
        let mut errors: Vec<String> = Vec::new();
        // an empty table: the DLL drops its swaps, glows, taunts and slot icons
        if let Err(e) = crate::inject::write_config(&[], &[], &std::collections::HashMap::new(), &std::collections::HashSet::new(), &std::collections::HashSet::new()) {
            errors.push(e);
        }
        if !dota.is_empty() {
            if let Err(e) = crate::schema_mount::remove(&dota) {
                errors.push(e);
            }
            if let Err(e) = crate::mount::remove(&dota, &mod_dir) {
                errors.push(e);
            }
        }
        if let Err(e) = apply::clear_mod(&mod_dir) {
            errors.push(e);
        }
        if let Some(game_dir) = vpk::game_dir_from_exe(&dota) {
            for r in [
                crate::autoexec::keep_ring(&game_dir, false).map(|_| ()),
                crate::autoexec::keep_weather(&game_dir, None).map(|_| ()),
                crate::autoexec::keep_river(&game_dir, None).map(|_| ()),
                crate::autoexec::keep_combine_off(&game_dir, false).map(|_| ()),
                crate::gsi::remove_cfg(&game_dir),
            ] {
                if let Err(e) = r {
                    errors.push(e);
                }
            }
        }
        let _ = std::fs::remove_file(config::app_dir().join("schema_loaded.txt"));
        if errors.is_empty() {
            let mut msg = crate::tr!("Все изменения откачены, файлы игры в исходном виде", "Everything reverted, the game files are as Steam shipped them").to_string();
            if self.running() {
                msg.push_str(crate::tr!(" – в запущенной Dota модели вернутся со следующей загрузки, всё остальное — после перезапуска",
                    " – in the running Dota models come back on their next load, the rest after a restart"));
            }
            self.set_status(StatusKind::Ok, msg);
        } else {
            self.set_status(StatusKind::Error, crate::trf!("Откат не полный: {}", "Revert incomplete: {}", errors.join("; ")));
        }
    }


    // ------------------------------------------------------------ top bar

    /// The bar at the top of the content panel: search and filters, catalog actions.
    /// Returns its bottom edge.
    fn top_bar(&mut self, ctx: &egui::Context) -> f32 {
        let mut heroes = self.catalog.heroes();
        if self.catalog.skins.iter().any(Skin::is_general) {
            heroes.insert(0, NO_HERO.to_string());
        }
        let slots = self.catalog.slots();
        let mut want_refresh = false;
        let refreshing = self.catalog_job.is_some();
        let outdated = self.catalog_outdated.is_some();
        let show_search = self.view == View::Catalog;
        if show_search
            && ctx.input_mut(|i| i.consume_key(egui::Modifiers::COMMAND, egui::Key::F))
        {
            self.focus_search = true;
        }

        let bar = egui::TopBottomPanel::top("top")
            .frame(
                egui::Frame::none()
                    .outer_margin(egui::Margin { left: 0.0, right: PANEL_GAP, top: PANEL_GAP, bottom: 0.0 })
                    .inner_margin(egui::Margin { left: 18.0, right: 12.0, top: 12.0, bottom: 12.0 }),
            )
            .show_separator_line(false)
            .show(ctx, |ui| {
                ui.horizontal(|ui| {
                    ui.set_min_height(theme::CONTROL_H);
                    ui.spacing_mut().item_spacing.x = 8.0;
                    // a narrow window: the catalog button keeps its icon only and the
                    // search and dropdowns give up some width
                    let narrow = ui.available_width() < 900.0;
                    if self.view == View::Settings {
                        ui.label(
                            egui::RichText::new(crate::tr!("Настройки", "Settings"))
                                .font(bold_font(16.0))
                                .color(theme::TEXT),
                        );
                    } else {
                        let (search_w, hero_w, slot_w) = if narrow { (150.0, 140.0, 120.0) } else { (270.0, 175.0, 155.0) };
                        if show_search {
                            let hint = if narrow {
                                crate::tr!("Поиск", "Search")
                            } else {
                                crate::tr!("Поиск: предмет, герой, слот", "Search: item, hero, slot")
                            };
                            let search_resp = theme::input_ex(
                                ui,
                                &mut self.search,
                                hint,
                                search_w,
                                Some(Icon::Search),
                                true,
                                if narrow { None } else { Some("Ctrl+F") },
                            );
                            if std::mem::take(&mut self.focus_search) {
                                search_resp.request_focus();
                            }
                        } else {
                            self.focus_search = false;
                        }

                        combo(ui, "hero_filter", crate::tr!("Все герои", "All heroes"), hero_w, &mut self.hero_filter, &heroes, |h| {
                            if h == NO_HERO {
                                crate::tr!("Без героя (общие)", "No hero (general)").to_string()
                            } else {
                                h.to_string()
                            }
                        });
                        if self.view == View::Catalog {
                            combo(ui, "slot_filter", crate::tr!("Все слоты", "All slots"), slot_w, &mut self.slot_filter, &slots, |s| {
                                catalog::slot_label(s)
                            });
                        }

                        let any_filter = (show_search && !self.search.is_empty())
                            || !self.hero_filter.is_empty()
                            || !self.slot_filter.is_empty()
                            || self.rarity_filter.is_some()
                            || self.only_selected
                            || self.only_favorites
                            || self.heroes_only_equipped;
                        let reset = |ui: &mut egui::Ui| {
                            if narrow {
                                theme::icon_button(ui, Icon::Close, "")
                            } else {
                                theme::button(ui, Some(Icon::Close), crate::tr!("Сбросить", "Reset"), egui::Vec2::ZERO, Kind::Ghost)
                            }
                        };
                        if any_filter && reset(ui).on_hover_text(crate::tr!("Сбросить все фильтры", "Reset all filters")).clicked() {
                            self.search.clear();
                            self.hero_filter.clear();
                            self.slot_filter.clear();
                            self.rarity_filter = None;
                            self.only_selected = false;
                            self.only_favorites = false;
                            self.heroes_only_equipped = false;
                        }
                    }

                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        ui.spacing_mut().item_spacing.x = 4.0;
                        let hint = if outdated {
                            crate::tr!("Dota обновилась после последнего обновления каталога: скачать свежую схему предметов", "Dota has updated since the last catalog update: download a fresh item schema")
                        } else {
                            crate::tr!("Скачать свежую схему предметов и пересобрать каталог (около минуты)", "Download a fresh item schema and rebuild the catalog (about a minute)")
                        };
                        if refreshing {
                            if !narrow {
                                theme::button(ui, None, crate::tr!("Обновление…", "Updating…"), egui::Vec2::ZERO, Kind::Secondary).on_hover_text(hint);
                            }
                            ui.add(egui::Spinner::new().size(14.0).color(theme::TEXT_DIM)).on_hover_text(hint);
                        } else {
                            let label = if narrow { "" } else { crate::tr!("Обновить каталог", "Update catalog") };
                            let size = if narrow { egui::vec2(theme::CONTROL_H, 0.0) } else { egui::Vec2::ZERO };
                            let update = theme::button(ui, Some(Icon::Download), label, size, Kind::Secondary)
                                .on_hover_text(hint);
                            if outdated {
                                theme::dot(ui.painter(), update.rect.right_top() + egui::vec2(-5.0, 5.0), theme::FAVORITE);
                            }
                            if update.clicked() {
                                want_refresh = true;
                            }
                        }
                    });
                });
            });

        if want_refresh {
            self.start_catalog_refresh(ctx);
        }
        bar.response.rect.max.y
    }

    // ------------------------------------------------------------ side panel

    fn side_panel(&mut self, ctx: &egui::Context) {
        let mut want_apply = false;
        let mut want_launch = false;
        let selected_count = self.profiles[self.active_index()].skins.len();
        let running = self.running();
        let busy = self.job.is_some();

        egui::SidePanel::left("side")
            .exact_width(SIDE_W)
            .resizable(false)
            .show_separator_line(false)
            .frame(
                egui::Frame::none()
                    .fill(theme::BG_DEEP)
                    .inner_margin(egui::Margin { left: 12.0, right: 12.0, top: 14.0, bottom: 12.0 }),
            )
            .show(ctx, |ui| {
                let full_w = ui.available_width();

                // Bottom block first, so it stays pinned while the rest scrolls.
                egui::TopBottomPanel::bottom("side_actions")
                    .frame(egui::Frame::none().inner_margin(egui::Margin {
                        left: 0.0,
                        right: 0.0,
                        top: 12.0,
                        bottom: 0.0,
                    }))
                    .show_separator_line(false)
                    .show_inside(ui, |ui| {
                        ui.spacing_mut().item_spacing.y = 8.0;
                        let memory = self.config.memory_swap;
                        let dll_found = self.cached_dll_found;
                        // Subtle mode pill showing active swap mode; clicking opens Settings.
                        let (mode_icon, mode_text, mode_color) = if memory {
                            if dll_found {
                                (Icon::Bolt, crate::tr!("Режим памяти", "Memory mode"), theme::EQUIPPED)
                            } else {
                                (Icon::Warning, crate::tr!("changer.dll не найдена", "changer.dll missing"), theme::DANGER)
                            }
                        } else {
                            (Icon::Folder, crate::tr!("Файловый режим", "File mode"), theme::TEXT_DIM)
                        };
                        if mode_pill(ui, full_w, mode_icon, mode_text, mode_color)
                            .on_hover_text(crate::tr!("Открыть настройки режима подмены", "Open swap mode settings"))
                            .clicked()
                        {
                            self.view = View::Settings;
                        }
                        // In memory mode the preset is applied by launching, so
                        // there is no separate apply button.
                        if !memory {
                            let base = if busy {
                                crate::tr!("Выполняется…", "Working…")
                            } else if running {
                                crate::tr!("Применить и перезапустить", "Apply and restart")
                            } else {
                                crate::tr!("Применить пресет", "Apply preset")
                            };
                            let apply_label = if selected_count == 0 || busy {
                                base.to_string()
                            } else {
                                format!("{base} · {selected_count}")
                            };
                            let hint = if running {
                                crate::tr!("Dota запущена: лаунчер закроет её (только в меню), применит пресет и запустит снова через Steam", "Dota is running: the launcher will close it (menu only), apply the preset and start it again through Steam")
                            } else {
                                crate::tr!("Собрать файлы выбранных предметов в папку оверрайдов", "Put the files of the selected items into the overrides folder")
                            };
                            if theme::button(ui, Some(Icon::Check), &apply_label, egui::vec2(full_w, 38.0), Kind::Secondary)
                                .on_hover_text(hint)
                                .clicked()
                                && !busy
                            {
                                want_apply = true;
                            }
                        }
                        let (launch_icon, launch_label) = match (memory, busy, running) {
                            (true, true, _) => (None, crate::tr!("Выполняется…", "Working…")),
                            (true, false, true) => (Some(Icon::Check), crate::tr!("Применить пресет", "Apply preset")),
                            (false, _, true) => (None, crate::tr!("Dota 2 запущена", "Dota 2 is running")),
                            _ => (Some(Icon::Play), crate::tr!("Запустить Dota 2", "Launch Dota 2")),
                        };
                        let launch = theme::cta_button(ui, launch_icon, launch_label, egui::vec2(full_w, 46.0), busy);
                        let launch = if memory {
                            launch.on_hover_text(if running {
                                crate::tr!("Без перезапуска: уже загруженные модели сменятся со следующей загрузки героя \
                                 (например, в следующем матче)", "Without a restart: models already loaded change on the hero's next load (the next match, say)")
                            } else {
                                crate::tr!("Запустить Dota с выбранным пресетом", "Launch Dota with the selected preset")
                            })
                        } else {
                            launch
                        };
                        if launch.clicked() && !busy {
                            if memory && running {
                                want_apply = true;
                            } else {
                                want_launch = true;
                            }
                        }
                    });

                brand(ui);
                ui.add_space(18.0);
                ui.spacing_mut().item_spacing.y = 2.0;
                let pages = [
                    (View::Heroes, Icon::Heroes, crate::tr!("Герои", "Heroes"), crate::tr!("Слоты героя, как в арсенале Dota", "Hero slots, as in the Dota armory")),
                    (View::Catalog, Icon::Catalog, crate::tr!("Каталог", "Catalog"), crate::tr!("Все предметы с фильтрами", "Every item, with filters")),
                    (View::Settings, Icon::Settings, crate::tr!("Настройки", "Settings"), crate::tr!("Путь к игре, режим подмены, язык", "Game path, swap mode, language")),
                ];
                for (view, icon, label, hint) in pages {
                    if theme::nav_item(ui, icon, label, self.view == view).on_hover_text(hint).clicked() {
                        if view == View::Heroes {
                            self.hero_slot = None;
                        }
                        self.view = view;
                    }
                }
                ui.add_space(20.0);

                egui::ScrollArea::vertical()
                    .auto_shrink([false, false])
                    .show(ui, |ui| {
                        self.profiles_section(ui, full_w);
                    });
            });

        if want_apply {
            self.request_apply(ctx);
        }
        if want_launch {
            self.launch_current(ctx);
        }
    }


    // ------------------------------------------------------------ status bar

    fn status_bar(&mut self, ctx: &egui::Context) {
        let color = self.status.0.color();
        let busy = self.job.is_some() || self.catalog_job.is_some();
        let game = if self.running() {
            let gs = self.game_state();
            let c = match gs {
                gsi::GameState::InMatch(_) => theme::ACCENT_HI,
                gsi::GameState::Unknown => theme::TEXT_FAINT,
                _ => theme::EQUIPPED,
            };
            (format!("Dota 2: {}", gs.label()), c)
        } else {
            (crate::tr!("Dota 2 не запущена", "Dota 2 is not running").to_string(), theme::TEXT_FAINT)
        };
        egui::TopBottomPanel::bottom("status")
            .frame(
                egui::Frame::none()
                    .fill(theme::BG_DEEP)
                    .inner_margin(egui::Margin { left: 10.0, right: 16.0, top: 6.0, bottom: 7.0 }),
            )
            .show_separator_line(false)
            .show(ctx, |ui| {
                ui.horizontal(|ui| {
                    if busy {
                        ui.add(egui::Spinner::new().size(12.0).color(theme::WARN));
                    } else {
                        let (dot, _) = ui.allocate_exact_size(egui::vec2(10.0, 14.0), Sense::hover());
                        theme::dot(ui.painter(), dot.center(), color);
                    }
                    ui.add_space(2.0);
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        // Compact pill badge for Dota 2 status
                        let pill_bg = if self.running() {
                            game.1.gamma_multiply(0.11)
                        } else {
                            theme::SURFACE
                        };
                        let pill_stroke = if self.running() {
                            game.1.gamma_multiply(0.32)
                        } else {
                            theme::BORDER
                        };
                        egui::Frame::none()
                            .fill(pill_bg)
                            .stroke(Stroke::new(1.0_f32, pill_stroke))
                            .rounding(Rounding::same(11.0))
                            .inner_margin(egui::Margin::symmetric(9.0, 2.0))
                            .show(ui, |ui| {
                                ui.horizontal(|ui| {
                                    ui.spacing_mut().item_spacing.x = 6.0;
                                    let (d, _) = ui.allocate_exact_size(egui::vec2(7.0, 14.0), Sense::hover());
                                    if self.running() {
                                        theme::dot(ui.painter(), d.center(), game.1);
                                    } else {
                                        ui.painter().circle_filled(d.center(), 3.0, game.1);
                                    }
                                    ui.label(egui::RichText::new(&game.0).size(11.5).color(game.1));
                                });
                            });
                        ui.add_space(12.0);
                        ui.with_layout(egui::Layout::left_to_right(egui::Align::Center), |ui| {
                            ui.add(
                                egui::Label::new(
                                    egui::RichText::new(&self.status.1)
                                        .size(12.0)
                                        .color(theme::TEXT_DIM),
                                )
                                .truncate(),
                            );
                        });
                    });
                });
            });
    }

    // ------------------------------------------------------------ central grid

    fn central(&mut self, ctx: &egui::Context) {
        let gem_textures = self.ensure_gem_textures(ctx);
        let selected = self.selected_ids();
        let query = self.search.trim().to_lowercase();
        let rarity = self.rarity_filter.clone();
        let only_selected = self.only_selected;

        let mut events: Vec<(String, CardAction)> = Vec::new();
        let mut want_reload = false;
        let mut want_open = false;
        let mut new_rarity: Option<Option<String>> = None;
        let mut toggle_only_selected = false;
        let mut toggle_only_fav = false;
        let mut new_sort: Option<SortMode> = None;
        let has_dota = self.has_dota();
        let rarities = self.rarities().to_vec();
        let total = self.catalog.skins.len();
        let empty = total == 0;
        let error_text = self
            .catalog_error
            .clone()
            .unwrap_or_else(|| crate::tr!("catalog.json пуст", "catalog.json is empty").to_string());

        let sort = self.sort;
        let only_fav = self.only_favorites;
        let filter_key = CatalogFilterKey {
            catalog_rev: self.catalog_rev,
            query: query.clone(),
            hero: self.hero_filter.clone(),
            slot: self.slot_filter.clone(),
            rarity: rarity.clone(),
            only_selected,
            only_favorites: only_fav,
            sort,
            selected: if only_selected { selected.clone() } else { BTreeSet::new() },
            favorites: if only_fav { self.config.favorites.clone() } else { BTreeSet::new() },
        };
        let cache_hit = self.catalog_cache.as_ref().is_some_and(|(k, _)| *k == filter_key);
        if !cache_hit {
            let hero = &self.hero_filter;
            let slot = &self.slot_filter;
            let favorites = &self.config.favorites;
            let mut filtered: Vec<(usize, &Skin)> = self
                .catalog
                .skins
                .iter()
                .enumerate()
                .filter(|(_, skin)| {
                    (!only_selected || selected.contains(&skin.id))
                        && (!only_fav || favorites.contains(&skin.id))
                        && rarity.as_ref().map_or(true, |r| skin.rarity == *r)
                        && (slot.is_empty() || skin.slot == *slot)
                        && (hero.is_empty()
                            || (hero == NO_HERO && skin.is_general())
                            || skin.fits_hero(hero))
                        && (query.is_empty()
                            || query.split_whitespace().all(|w| skin.search.contains(w)))
                })
                .collect();
            sort_indexed_skins(&mut filtered, sort);
            let indices = filtered.into_iter().map(|(i, _)| i).collect();
            self.catalog_cache = Some((filter_key, indices));
        }

        let cat = &self.catalog;
        let favorites = &self.config.favorites;
        let active_styles = self.profiles[self.active_index()].styles.clone();
        let active_gems = self.profiles[self.active_index()].gems.clone();
        let active_kinetics = self.profiles[self.active_index()].kinetic_gems.clone();
        let active_ethereals = self.profiles[self.active_index()].ethereal_gems.clone();
        let cached_gd = crate::gamedata::cached();
        let gem_items_list = cached_gd.map(|gd| gd.index.gem_items());
        let gem_palette = cached_gd
            .map(|gd| crate::gems::palette(&gd.index))
            .unwrap_or_default();
        let ethereal_list: &[crate::gems::EtherealGem] = cached_gd
            .map(|gd| gd.ethereal_gems.as_slice())
            .unwrap_or(&[]);
        let visible: Vec<&Skin> = self
            .catalog_cache
            .as_ref()
            .map(|(_, idxs)| idxs.iter().filter_map(|&i| cat.skins.get(i)).collect())
            .unwrap_or_default();

        let assets = &self.assets;
        let icons = &mut self.icons;
        icons.begin_frame(ctx);

        egui::CentralPanel::default()
            .frame(page_frame())
            .show(ctx, |ui| {
                if empty {
                    empty_state(ui, &error_text, assets, &mut want_reload, &mut want_open);
                    return;
                }

                // ---- filter row
                ui.horizontal_wrapped(|ui| {
                    ui.spacing_mut().item_spacing.x = 6.0;
                    if theme::chip(ui, crate::tr!("Все", "All"), rarity.is_none(), None).clicked() {
                        new_rarity = Some(None);
                    }
                    for r in &rarities {
                        let active = rarity.as_deref() == Some(r.as_str());
                        let label = catalog::rarity_label(r);
                        if theme::chip(ui, &label, active, Some(catalog::rarity_color(r))).clicked() {
                            new_rarity = Some(if active { None } else { Some(r.clone()) });
                        }
                    }
                });
                ui.add_space(6.0);
                ui.horizontal(|ui| {
                    ui.spacing_mut().item_spacing.x = 6.0;
                    if theme::toggle_chip(ui, Icon::Check, crate::tr!("Выбранные", "Selected"), selected.len(), only_selected, theme::EQUIPPED).clicked() {
                        toggle_only_selected = true;
                    }
                    if theme::toggle_chip(ui, Icon::StarFill, crate::tr!("Избранное", "Favorites"), favorites.len(), only_fav, theme::FAVORITE).clicked() {
                        toggle_only_fav = true;
                    }
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        ui.add_space(8.0);
                        if let Some(s) = sort_combo(ui, "catalog_sort", sort) {
                            new_sort = Some(s);
                        }
                        ui.label(
                            egui::RichText::new(crate::trf!("{} из {}", "{} of {}", visible.len(), total))
                                .size(12.5)
                                .color(theme::TEXT_FAINT),
                        );
                    });
                });
                ui.add_space(12.0);

                if visible.is_empty() {
                    nothing_found(ui, crate::tr!("Попробуйте другого героя, слот, редкость или запрос", "Try another hero, slot, rarity or query"));
                    return;
                }

                // ---- responsive, virtualized grid
                let available = ui.available_width() - 8.0;
                let cols = (((available + CARD_GAP) / (CARD_MIN_W + CARD_GAP)).floor() as usize)
                    .max(1);
                let card_w = (available - CARD_GAP * (cols as f32 - 1.0)) / cols as f32;
                let rows = visible.len().div_ceil(cols);
                let row_h = CARD_H + CARD_GAP;

                egui::ScrollArea::vertical().id_salt("catalog_page")
                    .auto_shrink([false, false])
                    .show_rows(ui, row_h, rows, |ui, range| {
                        ui.spacing_mut().item_spacing.y = 0.0;
                        for row_index in range {
                            let start = row_index * cols;
                            let end = (start + cols).min(visible.len());
                            ui.horizontal_top(|ui| {
                                ui.spacing_mut().item_spacing.x = CARD_GAP;
                                for skin in &visible[start..end] {
                                    let is_selected = selected.contains(&skin.id);
                                    let tex = icons.get(
                                        &skin.id,
                                        skin.icon.as_deref(),
                                        skin.preview.as_deref().map(|p| assets.join(p)),
                                    );
                                    let can_3d = has_dota && cat.can_preview(skin);
                                    let is_fav = favorites.contains(&skin.id);
                                    let styles = crate::styles::of(&skin.name);
                                    let style = active_styles.get(&skin.name).copied().unwrap_or(0);
                                    let gem_badge = card_gem_badge_for(
                                        skin,
                                        &active_gems,
                                        &active_kinetics,
                                        &active_ethereals,
                                        gem_items_list.as_deref(),
                                        &gem_palette,
                                        ethereal_list,
                                    );
                                    let action = draw_card(ui, skin, is_selected, is_fav, tex.as_ref(), card_w, can_3d, styles, style, &gem_badge, gem_textures.as_ref(), true);
                                    if action != CardAction::None {
                                        events.push((skin.id.clone(), action));
                                    }
                                }
                            });
                            ui.add_space(CARD_GAP);
                        }
                    });
            });

        self.handle_card_events(events);
        if toggle_only_fav {
            self.only_favorites = !self.only_favorites;
        }
        if let Some(s) = new_sort {
            self.sort = s;
        }
        if let Some(r) = new_rarity {
            self.rarity_filter = r;
        }
        if toggle_only_selected {
            self.only_selected = !self.only_selected;
        }
        if want_open {
            self.open_assets_folder();
        }
        if want_reload {
            self.reload_catalog(ctx);
        }
    }
}

impl eframe::App for LauncherApp {
    fn update(&mut self, ctx: &egui::Context, frame: &mut eframe::Frame) {
        if ctx.input(|i| i.focused) {
            crate::tray::set_window_hidden(false);
        }
        self.refresh_fs_probes();
        self.poll_job(ctx);
        self.first_start_setup(ctx);
        self.poll_catalog_job(ctx);

        self.poll_update();
        if let Some(req) = self.pending_preview.take() {
            self.open_preview(ctx, frame.gl(), &req);
        }
        // the sidebar runs the window's full height; the content panel floats in
        // what is left, above the status line
        self.side_panel(ctx);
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
        self.sync_hero_preview(ctx,frame.gl());
        match self.view {
            View::Catalog => self.central(ctx),
            View::Heroes => self.heroes_central(ctx,frame.gl()),
            View::Settings => self.settings_central(ctx),
        }
        painter.hline(panel.min.x + 1.0..=panel.max.x - 1.0, bar_bottom, Stroke::new(1.0_f32, theme::BORDER));
        painter.rect_stroke(panel, Rounding::same(theme::R_LG), Stroke::new(1.0_f32, theme::BORDER));
        self.confirm_dialog(ctx);
        self.revert_dialog(ctx);
        self.preset_dialogs(ctx);
        self.files_dialog(ctx);
        self.gem_dialog(ctx);
        if self.catalog_job.is_some() {
            ctx.request_repaint_after(Duration::from_millis(500));
        }

        self.sync_preview(ctx, frame.gl());
        if let Some(p) = &mut self.preview {
            p.show(ctx, frame.gl());
            if !p.open {
                p.destroy(frame.gl());
                self.preview = None;
            }
        }

        // Remember the hero for the next start.
        if self.config.ui_hero != self.hero_filter {
            self.config.ui_hero = self.hero_filter.clone();
            let _ = config::save_config(&self.config);
        }

        // In-game picks change presets through profiles.json.
        if self.profiles_dirty {
            self.profiles_dirty = false;
            if let Err(e) = config::save_profiles(&self.profiles) {
                self.set_status(StatusKind::Error, e);
            }
            self.profiles_seen = config::profiles_modified();
            self.profiles_poll = Instant::now();
        } else if self.profiles_poll.elapsed() >= Duration::from_millis(250) {
            self.profiles_poll = Instant::now();
            let modified = config::profiles_modified();
            if modified != self.profiles_seen {
                self.profiles_seen = modified;
                let fresh = config::load_profiles();
                if !fresh.is_empty() && fresh != self.profiles {
                    self.profiles = fresh;
                    if self.active >= self.profiles.len() {
                        self.active = self.profiles.len() - 1;
                    }
                    self.set_status(StatusKind::Ok, crate::tr!("Пресет изменён из игры.", "Preset changed from the game."));
                }
            }
        }
        let hidden_or_min = crate::tray::is_window_hidden()
            || ctx.input(|i| i.viewport().minimized.unwrap_or(false));
        if self.job.is_some() {
            ctx.request_repaint_after(Duration::from_millis(250));
        } else if self.running() && !hidden_or_min {
            ctx.request_repaint_after(Duration::from_secs(5));
        }
    }

    fn on_exit(&mut self, gl: Option<&eframe::glow::Context>) {
        if let Some(preview)=&mut self.hero_preview { preview.destroy_context(gl); }
        if let Some(preview)=&mut self.preview { preview.destroy_context(gl); }
        if let Some(mut tray) = self.tray.take() {
            tray.shutdown();
        }
        if self.profiles_dirty {
            let _ = config::save_profiles(&self.profiles);
        }
        let _ = config::save_config(&self.config);
    }

    fn clear_color(&self, _visuals: &egui::Visuals) -> [f32; 4] {
        theme::BG_DEEP.to_normalized_gamma_f32()
    }
}


/// Rarities that actually occur in the catalog, in canonical order.
fn present_rarities(catalog: &Catalog) -> Vec<String> {
    let found: BTreeSet<&str> = catalog
        .skins
        .iter()
        .map(|s| s.rarity.as_str())
        .filter(|r| !r.is_empty())
        .collect();
    let mut out: Vec<String> = RARITY_ORDER
        .iter()
        .filter(|r| found.contains(**r))
        .map(|r| r.to_string())
        .collect();
    for r in found {
        if !RARITY_ORDER.contains(&r) {
            out.push(r.to_string());
        }
    }
    out
}

/// Returns the new Dota build id when `items_game.txt` changed since the last catalog refresh.
fn check_catalog_build(cfg: &mut Config) -> Option<String> {
    let build = config::dota_build_id(&cfg.dota_path)?;
    if cfg.catalog_build.is_empty() || (cfg.catalog_build != build && same_item_table(&cfg.dota_path)) {
        cfg.catalog_build = build;
        let _ = config::save_config(cfg);
        return None;
    }
    (cfg.catalog_build != build).then_some(build)
}

/// Whether the game's catalog-relevant item definitions match `cache\items_game.txt`.
/// Ignores non-catalog metadata tweaks (prices, dates, `skip_model_combine`, tickets/stickers).
fn same_item_table(dota_exe: &str) -> bool {
    let Some(dir) = crate::vpk::game_dir_from_exe(dota_exe) else { return false };
    let Ok(game) = crate::gamedata::raw_table(&dir) else { return false };
    let Ok(made) = std::fs::read(config::app_dir().join("cache").join("items_game.txt")) else { return false };
    catalog_items_hash(game) == catalog_items_hash(&made)
}

fn catalog_items_hash(raw: &[u8]) -> u64 {
    const KEEP: [&[u8]; 6] = [
        b"\"name\"",
        b"\"prefab\"",
        b"\"item_slot\"",
        b"\"item_rarity\"",
        b"\"model_player\"",
        b"\"image_inventory\"",
    ];
    const SKIP_PREFABS: [&[u8]; 7] = [
        b"sticker",
        b"player_card",
        b"league",
        b"ticket",
        b"fantasy",
        b"autograph",
        b"pennant",
    ];
    let mut h: u64 = 0xcbf29ce484222325;
    let feed = |h: &mut u64, bytes: &[u8]| {
        for &b in bytes {
            *h ^= b as u64;
            *h = h.wrapping_mul(0x100000001b3);
        }
        *h ^= 0xff;
        *h = h.wrapping_mul(0x100000001b3);
    };

    let mut section: u8 = 0; // 1 = items, 2 = attribute_controlled_attached_particles
    let mut depth: usize = 0;
    let mut cur_id: Option<&[u8]> = None;
    let mut fields: [Option<&[u8]>; 6] = [None; 6];
    let flush_item = |h: &mut u64, cur_id: &mut Option<&[u8]>, fields: &mut [Option<&[u8]>; 6]| {
        if let Some(id) = cur_id.take() {
            let skip = fields[1].is_some_and(|prefab| {
                SKIP_PREFABS.iter().any(|pat| prefab.windows(pat.len()).any(|w| w.eq_ignore_ascii_case(pat)))
            });
            if !skip {
                feed(h, id);
                for f in fields.iter().flatten() {
                    feed(h, f);
                }
            }
        }
        *fields = [None; 6];
    };

    for raw_line in raw.split(|&b| b == b'\n') {
        let line = raw_line.strip_suffix(b"\r").unwrap_or(raw_line);
        let s = line.trim_ascii();
        if s.is_empty() || s.starts_with(b"//") {
            continue;
        }
        if section == 0 {
            if line == b"\t\"items\"" {
                section = 1;
                depth = 0;
            } else if line == b"\t\"attribute_controlled_attached_particles\"" {
                section = 2;
                depth = 0;
            }
            continue;
        }
        if s == b"{" {
            depth += 1;
            continue;
        }
        if s == b"}" {
            if depth == 0 {
                section = 0;
                continue;
            }
            depth -= 1;
            if section == 1 && depth == 1 {
                flush_item(&mut h, &mut cur_id, &mut fields);
            }
            if depth == 0 {
                if section == 1 {
                    flush_item(&mut h, &mut cur_id, &mut fields);
                }
                section = 0;
            }
            continue;
        }
        if section == 1 {
            if depth == 1 && line.starts_with(b"\t\t\"") && s.ends_with(b"\"") {
                flush_item(&mut h, &mut cur_id, &mut fields);
                cur_id = Some(s);
            } else if depth == 2 && cur_id.is_some() {
                for (i, k) in KEEP.iter().enumerate() {
                    if s.starts_with(k) {
                        fields[i] = Some(s);
                        break;
                    }
                }
            }
        } else if section == 2 && depth == 1 && s.starts_with(b"\"") && s.ends_with(b"\"") {
            feed(&mut h, s);
        }
    }
    h
}

/// Tries every candidate location; if nothing exists, seeds the demo catalog
/// into %APPDATA%\dota-skins\assets so the window is never blank.
fn load_catalog_with_fallback() -> (PathBuf, Catalog, Option<String>) {
    let assets = config::assets_dir();

    match Catalog::load(&assets) {
        Ok(catalog) if !catalog.skins.is_empty() => (assets, catalog, None),
        Ok(_) => (
            assets,
            Catalog::default(),
            Some(crate::tr!("catalog.json найден, но в нём нет предметов", "catalog.json found, but it has no items").to_string()),
        ),
        Err(err) => {
            let seed_dir = config::app_dir().join("assets");
            let seed_file = seed_dir.join("catalog.json");
            let seeded = std::fs::create_dir_all(&seed_dir).is_ok()
                && std::fs::write(&seed_file, DEMO_CATALOG).is_ok();

            if !seeded {
                return (assets, Catalog::default(), Some(err));
            }

            match Catalog::load(&seed_dir) {
                Ok(catalog) => (
                    seed_dir.clone(),
                    catalog,
                    Some(crate::trf!("{err} — демо-каталог записан в {}", "{err}, demo catalog written to {}",
                        seed_file.display()
                    )),
                ),
                Err(seed_err) => (assets, Catalog::default(), Some(seed_err)),
            }
        }
    }
}


