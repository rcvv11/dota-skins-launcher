use std::collections::BTreeSet;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::Receiver;
use std::sync::Arc;
use std::time::{Duration, Instant};

use eframe::egui::{self, Color32, FontId, Pos2, Rect, Rounding, Sense, Stroke};

use crate::apply;
use crate::catalog::{self, Catalog, Skin};
use crate::config::{self, Config, Profile};
use crate::icons::IconLoader;
use crate::preview::{Preview, Subject};
use crate::theme::{self, bold_font, Icon, Kind};
use crate::{attach, dota, gsi, job, vpk};

mod dialogs;
mod gem_dialog;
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

use crate::catalog::NO_HERO;
/// Serialized representation of `NO_HERO` stored in `config.json` (avoids writing a NUL byte).
const NO_HERO_CONFIG: &str = "@general";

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

/// Auto-update check and download/install job state.
struct UpdateState {
    check: Option<Receiver<Option<crate::update::Release>>>,
    available: Option<crate::update::Release>,
    install: Option<Receiver<crate::update::InstallEvent>>,
    install_msg: Option<String>,
    dismissed: bool,
}

/// Cached filesystem checks (refreshed every 2s or on path change) to avoid per-frame `stat()`.
struct FsProbeCache {
    probed_at: Instant,
    dota_path: String,
    dota_valid: bool,
    has_dota: bool,
    dll_found: bool,
}

impl FsProbeCache {
    fn new(dota_path: String, has_dota: bool) -> Self {
        let dota_valid = Path::new(&dota_path).is_file();
        let dll_found = crate::inject::find_dll().is_some();
        Self {
            probed_at: Instant::now(),
            dota_path,
            dota_valid,
            has_dota,
            dll_found,
        }
    }

    fn refresh(&mut self, dota_path: &str) {
        if self.dota_path != dota_path || self.probed_at.elapsed() >= Duration::from_secs(2) {
            self.dota_path = dota_path.to_string();
            self.dota_valid = Path::new(dota_path).is_file();
            self.has_dota = vpk::game_dir_from_exe(dota_path).is_some();
            self.dll_found = crate::inject::find_dll().is_some();
            self.probed_at = Instant::now();
        }
    }
}

/// Active catalog / hero view filters and sort state.
struct FilterState {
    search: String,
    hero: String,
    slot: String,
    rarity: Option<String>,
    only_selected: bool,
    only_favorites: bool,
    sort: SortMode,
}

impl FilterState {
    fn new(hero: String) -> Self {
        Self {
            search: String::new(),
            hero,
            slot: String::new(),
            rarity: None,
            only_selected: false,
            only_favorites: false,
            sort: SortMode::Default,
        }
    }

    fn any_active(&self, include_search: bool) -> bool {
        (include_search && !self.search.is_empty())
            || !self.hero.is_empty()
            || !self.slot.is_empty()
            || self.rarity.is_some()
            || self.only_selected
            || self.only_favorites
    }

    fn clear(&mut self) {
        self.search.clear();
        self.hero.clear();
        self.slot.clear();
        self.rarity = None;
        self.only_selected = false;
        self.only_favorites = false;
    }
}

/// Single active modal dialog and its transient draft state.
#[derive(Clone)]
pub(super) enum ActiveModal {
    ConfirmRestart,
    ConfirmRevert,
    Files { id: String, donor_draft: String },
    Gem(String),
    RenamePreset { id: u64, draft: String, need_focus: bool },
    ConfirmClearPreset(u64),
    ConfirmDeletePreset(u64),
}

/// Open modal dialog and shared transient gem-picker tab/search state.
struct ModalState {
    active: Option<ActiveModal>,
    gem_tab: GemTab,
    gem_search: String,
}

impl Default for ModalState {
    fn default() -> Self {
        Self {
            active: None,
            gem_tab: GemTab::Ethereal,
            gem_search: String::new(),
        }
    }
}

pub struct LauncherApp {
    assets: PathBuf,
    catalog: Arc<Catalog>,
    catalog_error: Option<String>,
    config: Config,
    profiles: Vec<Profile>,
    active: usize,
    store: Arc<crate::profile_ops::SharedStore>,
    store_rev: u64,
    icons: IconLoader,
    filters: FilterState,
    status: (StatusKind, String),
    dota_running: Arc<AtomicBool>,
    job: Option<Receiver<job::Msg>>,
    job_memory_swap: bool,
    modals: ModalState,
    profiles_dirty: bool,
    profiles_retry_at: Option<Instant>,
    applied_dota_path: String,
    view: View,
    /// Slot opened on the hero screen.
    hero_slot: Option<String>,
    /// Hero screen shows persona slots instead of the normal look.
    hero_persona: bool,
    preview: Option<Preview>,
    hero_preview: Option<Preview>,
    hero_preview_input: Option<HeroPreviewInput>,
    hero_preview_error: Option<String>,
    /// Dirty-check key for `sync_preview`: `(store_rev, catalog_rev, active_idx, hero, persona, forced)`.
    preview_sync_key: Option<(u64, u64, usize, String, bool, Option<String>)>,
    /// Pending debounced `config.json` save time (cleared on any immediate `persist_config`).
    config_save_at: std::cell::Cell<Option<Instant>>,
    /// Preview to open on the next frame (needs the GL context).
    pending_preview: Option<PreviewRequest>,
    /// Files attached by the user, per item id.
    custom: config::CustomFiles,
    /// Cached gem socket textures keyed by `dota_path` (failures back off and stop after a few retries).
    gem_textures: Option<(String, Result<GemTextures, (Instant, u32)>)>,
    /// Running catalog refresh (gencatalog), if any.
    catalog_job: Option<Receiver<Result<String, String>>>,
    /// First-start catalog setup was started.
    setup_started: bool,
    /// Dota build id when the game was updated after the last catalog refresh.
    catalog_outdated: Option<String>,
    /// Override folder currently mounted in gameinfo.gi.
    mounted_mod_dir: PathBuf,
    /// The Heroes tab's sets of one hero, as cards: (hero, persona, bundles version,
    /// catalog revision) -> (card, members). Worked out once, not every frame.
    hero_sets: Option<((String, bool, u64, u64), Vec<(Skin, Vec<String>)>)>,
    /// Cached hero picker tiles keyed by `(catalog_rev, store_rev, active_idx)`.
    hero_picker_cache: Option<((u64, u64, usize), HeroPickerCache)>,
    /// Cached hero slot bucketing keyed by `(hero, persona, catalog_rev, gd_loaded)`.
    hero_slots_cache: Option<(HeroSlotsKey, HeroSlotsCache)>,
    /// Cached sorted/filtered option indices for the active hero slot.
    hero_options_cache: Option<(HeroOptionsKey, Vec<usize>)>,
    /// Cached sorted/filtered ability-effect card indices for the active hero.
    hero_ability_cards_cache: Option<(HeroAbilityCardsKey, Vec<(crate::ability_fx::SlotInfo, Vec<usize>)>)>,
    /// Letters typed on the hero picker (type-to-find) and when the last one came.
    hero_typed: String,
    hero_typed_at: Instant,
    update: UpdateState,
    /// Windows system tray icon.
    tray: Option<crate::tray::Tray>,
    /// Hide the launcher into the tray once the current launch job succeeds.
    hide_after_job: bool,
    /// Hero picker: show only heroes with at least one equipped item in the active preset.
    heroes_only_equipped: bool,
    /// Focus the top-bar search input on the next frame (Ctrl+F).
    focus_search: bool,
    fs_probe: FsProbeCache,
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
    selected_rev: Option<(u64, usize)>,
    favorites: BTreeSet<String>,
}

struct HeroPickerCache {
    tiles: Vec<(String, Option<String>, usize, usize)>,
    equipped_heroes: usize,
}

#[derive(Clone, PartialEq, Eq)]
struct HeroSlotsKey {
    hero: String,
    persona: bool,
    catalog_rev: u64,
    gd_id: usize,
}

struct HeroSlotsCache {
    all_indices: Vec<usize>,
    skin_indices: Vec<usize>,
    has_persona: bool,
    persona_name: Option<String>,
    portrait: Option<String>,
    slots: Vec<String>,
    slot_indices: std::collections::HashMap<String, Vec<usize>>,
}

#[derive(Clone, PartialEq, Eq)]
struct HeroOptionsKey {
    hero: String,
    persona: bool,
    slot: String,
    rarity: Option<String>,
    sort: SortMode,
    catalog_rev: u64,
    gd_id: usize,
}

#[derive(Clone, PartialEq, Eq)]
struct HeroAbilityCardsKey {
    hero: String,
    persona: bool,
    rarity: Option<String>,
    sort: SortMode,
    catalog_rev: u64,
    ability_fx_ver: u64,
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
    store_rev: u64,
    active: usize,
    catalog_rev: u64,
}

pub(super) fn profile_at(profiles: &[Profile], idx: usize) -> &Profile {
    static FALLBACK: std::sync::OnceLock<Profile> = std::sync::OnceLock::new();
    profiles
        .get(idx)
        .unwrap_or_else(|| FALLBACK.get_or_init(Profile::default))
}

impl LauncherApp {
    pub fn new(cc: &eframe::CreationContext<'_>, config: config::Config) -> Self {
        theme::install(&cc.egui_ctx);
        gsi::start_server();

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
        let mounted_mod_dir = if !config.memory_swap && mount_result.is_ok() {
            mod_dir
        } else {
            PathBuf::new()
        };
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
                cleaned |= p.normalize_keys(&catalog);
            }
            if cleaned {
                let _ = config::save_profiles(&profiles);
            }
        }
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
        if let Err(e) = &mount_result {
            if !config.dota_path.is_empty() {
                status = (
                    StatusKind::Error,
                    crate::trf!("Монтирование оверрайдов не удалось: {e}", "Mounting the overrides failed: {e}"),
                );
            }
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
        crate::card::start(cc.egui_ctx.clone(), Arc::clone(&store));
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

        let fs_probe = FsProbeCache::new(config.dota_path.clone(), initial_has_dota);
        let initial_rarities = (0, present_rarities(&catalog));

        let applied_dota_path = config.dota_path.clone();
        Self {
            assets,
            catalog,
            catalog_error,
            config,
            profiles,
            active,
            store,
            store_rev: 0,
            icons,
            filters: FilterState::new(hero_filter),
            status,
            dota_running: dota::spawn_watcher(cc.egui_ctx.clone()),
            job: None,
            job_memory_swap: false,
            modals: ModalState::default(),
            profiles_dirty: false,
            profiles_retry_at: None,
            applied_dota_path,
            view,
            hero_slot: None,
            hero_persona: false,

            preview: None,
            hero_preview: None,
            hero_preview_input: None,
            hero_preview_error: None,
            preview_sync_key: None,
            config_save_at: std::cell::Cell::new(None),
            // `--preview <item id>` opens the 3D preview right away
            pending_preview: std::env::args()
                .skip_while(|a| a != "--preview")
                .nth(1)
                .map(PreviewRequest::Item),
            custom,
            gem_textures: None,
            catalog_job: None,

            setup_started: false,
            catalog_outdated,
            mounted_mod_dir,
            hero_sets: None,
            hero_picker_cache: None,
            hero_slots_cache: None,
            hero_options_cache: None,
            hero_ability_cards_cache: None,
            hero_typed: String::new(),
            hero_typed_at: Instant::now(),
            update: UpdateState {
                check: Some(crate::update::spawn_check(cc.egui_ctx.clone())),
                available: None,
                install: None,
                install_msg: None,
                dismissed: false,
            },
            tray,
            hide_after_job: false,
            heroes_only_equipped: false,
            focus_search: false,
            fs_probe,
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
                    let _ = self.persist_config();
                }
                CardAction::Files => {
                    let donor_draft = self.config.override_targets.get(&id).cloned().unwrap_or_default();
                    self.modals.active = Some(ActiveModal::Files { id, donor_draft });
                }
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
            .get(id)
            .and_then(|s| s.model.clone());
        let outcome = attach::attach(id, model.as_deref(), &paths);
        let added = outcome.added.len();
        if added > 0 {
            let list = self.custom.entry(id.to_string()).or_default();
            for f in &outcome.added {
                list.retain(|x| x.to != f.to || x.from != f.from);
                list.push(f.clone());
            }
            Arc::make_mut(&mut self.catalog).merge_custom(&self.custom);
            self.store.set_catalog(Arc::clone(&self.catalog), self.assets.clone());
            self.catalog_rev = self.catalog_rev.wrapping_add(1);
            self.catalog_cache = None;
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
        if let Some(skin) = Arc::make_mut(&mut self.catalog).get_mut(id) {
            skin.files.retain(|f| f != file);
            self.store.set_catalog(Arc::clone(&self.catalog), self.assets.clone());
            self.catalog_rev = self.catalog_rev.wrapping_add(1);
            self.catalog_cache = None;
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
        if let Some(rx) = &self.update.check {
            match rx.try_recv() {
                Ok(rel) => {
                    self.update.available = rel;
                    self.update.check = None;
                }
                Err(std::sync::mpsc::TryRecvError::Disconnected) => {
                    self.update.check = None;
                }
                Err(std::sync::mpsc::TryRecvError::Empty) => {}
            }
        }
        let mut restart_exe: Option<std::path::PathBuf> = None;
        let mut install_err: Option<String> = None;
        let mut clear_install = false;
        if let Some(rx) = &self.update.install {
            loop {
                match rx.try_recv() {
                    Ok(crate::update::InstallEvent::Progress(msg)) => {
                        self.update.install_msg = Some(msg);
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
            self.update.install = None;
            self.update.install_msg = None;
        }
        if let Some(err) = install_err {
            self.set_status(StatusKind::Error, err);
        }
        if let Some(exe) = restart_exe {
            if self.profiles_dirty {
                let _ = self.flush_profiles();
            }
            let _ = self.persist_config();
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
                    let _ = self.persist_config();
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

    /// Non-blocking GSI state (in-process Mutex when we own the port, background-refreshed cache otherwise).
    fn game_state(&self, ctx: &egui::Context) -> gsi::GameState {
        gsi::query_nonblocking(ctx)
    }

    fn set_active(&mut self, i: usize) {
        if self.profiles_dirty {
            if let Err(e) = self.flush_profiles() {
                self.set_status(StatusKind::Error, e);
                return;
            }
        }
        let fallback_name = crate::tr!("Основной", "Main").to_string();
        self.mutate_profiles_atomic(true, |profiles, active, _| {
            let mut changed = false;
            if profiles.is_empty() {
                profiles.push(Profile {
                    id: config::next_profile_id(),
                    name: fallback_name,
                    ..Default::default()
                });
                changed = true;
            }
            *active = crate::profile_ops::clamp_index(i, profiles.len());
            ((), changed)
        });
    }

    pub(super) fn persist_config(&self) -> Result<(), String> {
        self.config_save_at.set(None);
        self.store.set_config(self.config.clone());
        config::save_config(&self.config)
    }

    fn apply_store_snapshot(&mut self, mut snap: crate::profile_ops::StoreSnapshot, persist_active: bool) {
        assign_profile_ids(&mut snap.profiles);
        self.profiles = snap.profiles;
        self.active = clamp_profile_index(snap.active, self.profiles.len());
        self.store_rev = snap.rev;
        if persist_active && self.config.active_profile != self.active {
            self.config.active_profile = self.active;
            let _ = self.persist_config();
        }
    }

    /// Runs a UI profile-list mutation directly under `SharedStore`'s lock so background
    /// in-game picks are never overwritten and `profiles.json` persists before `config.json`.
    pub(super) fn mutate_profiles_atomic<T, F>(&mut self, persist_active: bool, f: F) -> Option<T>
    where
        F: FnOnce(&mut Vec<Profile>, &mut usize, &Catalog) -> (T, bool),
    {
        match self.store.update_profiles(f) {
            Ok((val, snap)) => {
                self.apply_store_snapshot(snap, persist_active);
                self.profiles_dirty = false;
                self.profiles_retry_at = None;
                Some(val)
            }
            Err(e) => {
                self.set_status(StatusKind::Error, e);
                None
            }
        }
    }

    /// Runs a UI mutation against the active profile under `SharedStore`'s lock.
    pub(super) fn mutate_active_atomic<T, F>(&mut self, f: F) -> Option<T>
    where
        F: FnOnce(&mut Profile, &Catalog) -> (T, bool),
    {
        let fallback_name = crate::tr!("Основной", "Main").to_string();
        self.mutate_profiles_atomic(false, |profiles, active, catalog| {
            let mut ensured = false;
            if profiles.is_empty() {
                profiles.push(Profile {
                    id: config::next_profile_id(),
                    name: fallback_name,
                    ..Default::default()
                });
                *active = 0;
                ensured = true;
            }
            let idx = clamp_profile_index(*active, profiles.len());
            *active = idx;
            let (val, changed) = f(&mut profiles[idx], catalog);
            (val, changed || ensured)
        })
    }

    fn flush_profiles(&mut self) -> Result<(), String> {
        match self.store.replace_profiles(self.store_rev, &self.profiles, self.active) {
            Ok(rev) => {
                self.store_rev = rev;
                self.profiles_dirty = false;
                self.profiles_retry_at = None;
                Ok(())
            }
            Err(crate::profile_ops::ReplaceError::Conflict(snap)) => {
                self.apply_store_snapshot(snap, false);
                self.profiles_dirty = false;
                self.profiles_retry_at = None;
                Err(crate::tr!("Пресет изменился из игры, повторите действие.", "Preset changed from the game, please retry.").into())
            }
            Err(crate::profile_ops::ReplaceError::Persist(e)) => {
                self.profiles_dirty = true;
                self.profiles_retry_at = Some(Instant::now() + Duration::from_secs(2));
                Err(e)
            }
        }
    }

    pub(super) fn sync_store_from_bg(&mut self) {
        if self.profiles_dirty {
            return;
        }
        if let Some(snap) = self.store.snapshot_if_changed(self.store_rev) {
            let changed = !snap.profiles.is_empty() && snap.profiles != self.profiles;
            self.apply_store_snapshot(snap, false);
            if changed {
                self.set_status(StatusKind::Ok, crate::tr!("Пресет изменён из игры.", "Preset changed from the game."));
            }
        }
    }

    pub(super) fn profile_index_by_id(&self, id: u64) -> Option<usize> {
        self.profiles.iter().position(|p| p.id == id)
    }

    fn refresh_fs_probes(&mut self, ctx: &egui::Context) {
        let had_dota = self.fs_probe.has_dota;
        self.fs_probe.refresh(&self.config.dota_path);
        if !had_dota && self.fs_probe.has_dota {
            crate::styles::reset();
            crate::styles::load_in_background(self.config.dota_path.clone(), ctx.clone());
            crate::bundles::reset();
            crate::bundles::load_in_background(self.config.dota_path.clone(), ctx.clone());
            crate::ability_fx::reset();
            crate::ability_fx::load_in_background(self.config.dota_path.clone(), ctx.clone());
            if self.gem_textures.as_ref().is_some_and(|(_, s)| s.is_err()) {
                self.gem_textures = None;
            }
        }
    }

    pub(crate) fn has_dota(&self) -> bool {
        self.fs_probe.has_dota
    }

    fn active_index(&self) -> usize {
        clamp_profile_index(self.active, self.profiles.len())
    }

    pub(super) fn active_profile(&self) -> &Profile {
        profile_at(&self.profiles, self.active_index())
    }

    fn selected_ids(&self) -> BTreeSet<String> {
        self.active_profile().skins.iter().cloned().collect()
    }

    /// Puts a whole set on (replacing the items of the same slots), or takes it
    /// off when every piece is worn already.
    fn wear_set(&mut self, name: &str, members: &[String]) {
        let Some(removed) = self.mutate_active_atomic(|profile, catalog| {
            if members.iter().all(|m| profile.skins.contains(m)) {
                let before = profile.skins.len();
                profile.skins.retain(|id| !members.contains(id));
                (true, profile.skins.len() != before)
            } else {
                let items: Vec<&Skin> = members.iter().filter_map(|m| catalog.get(m)).collect();
                let changed = crate::picks::wear(profile, catalog, &items);
                (false, changed)
            }
        }) else {
            return;
        };
        if removed {
            self.set_status(StatusKind::Ok, crate::trf!("Набор «{name}» снят", "Set “{name}” taken off"));
        } else {
            self.set_status(StatusKind::Ok, crate::trf!("Надет набор «{name}»: предметов {}", "Set “{name}” put on: {} items", members.len()));
        }
    }

    /// Adds or removes an item; adding replaces items of the same hero and slot.
    fn toggle_skin(&mut self, id: &str) {
        if let Some(crate::profile_ops::ToggleOutcome::Added { replaced }) =
            self.mutate_active_atomic(|profile, catalog| (crate::profile_ops::toggle_skin(profile, catalog, id), true))
        {
            if !replaced.is_empty() {
                self.set_status(
                    StatusKind::Ok,
                    crate::trf!("Заменено: {}", "Replaced: {}", replaced.join(", ")),
                );
            }
        }
    }

    /// Equips or removes a regular hero item inside a persona slot (Automaton `CanEquipFromSlotType`),
    /// independently of the hero's classic loadout.
    fn toggle_persona_item(&mut self, hero: &str, persona_slot: &str, id: &str) {
        self.mutate_active_atomic(|profile, catalog| {
            crate::profile_ops::toggle_persona_item(profile, catalog, hero, persona_slot, id);
            ((), true)
        });
    }

    /// Chosen style of an item (and of its set's worn pieces) in the active preset.
    fn set_style(&mut self, id: &str, style: u32) {
        let Some(name) = self.catalog.get(id).map(|s| s.name.clone()) else { return };
        if self
            .mutate_active_atomic(|profile, catalog| {
                let changed = crate::profile_ops::set_styles(profile, catalog, [name.as_str()], style, false);
                ((), changed)
            })
            .is_none()
        {
            return;
        }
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
        self.mutate_active_atomic(|profile, catalog| {
            let changed = crate::profile_ops::set_prismatic_gem(profile, catalog, id, color);
            ((), changed)
        });
    }

    fn toggle_kinetic_gem(&mut self, target_id: &str, hero_name: &str, kinetic_id: u32) {
        self.mutate_active_atomic(|profile, catalog| {
            crate::profile_ops::toggle_kinetic_gem(profile, catalog, target_id, hero_name, kinetic_id);
            ((), true)
        });
    }

    fn clear_kinetic_gems(&mut self, target_id: &str, hero_name: &str) {
        self.mutate_active_atomic(|profile, catalog| {
            let changed = crate::profile_ops::clear_kinetic_gems(profile, catalog, Some(target_id), hero_name);
            ((), changed)
        });
    }

    fn set_ethereal_gem(&mut self, target_id: &str, effect: Option<u32>) {
        let gd = crate::gamedata::cached();
        let keep_color = effect.is_some_and(|e| crate::profile_ops::is_ethereal_colorable(gd.as_deref(), e));
        self.mutate_active_atomic(|profile, catalog| {
            crate::profile_ops::set_ethereal_gem(profile, catalog, target_id, effect, keep_color);
            ((), true)
        });
    }

    fn set_ethereal_color(&mut self, target_id: &str, color: Option<String>) {
        self.mutate_active_atomic(|profile, catalog| {
            let changed = crate::profile_ops::set_ethereal_color(profile, catalog, target_id, color);
            ((), changed)
        });
    }

    pub(super) fn on_language_changed(&mut self, ctx: &egui::Context) {
        Arc::make_mut(&mut self.catalog).rebuild_localized();
        self.store.set_catalog(Arc::clone(&self.catalog), self.assets.clone());
        self.catalog_rev = self.catalog_rev.wrapping_add(1);
        self.catalog_cache = None;
        self.hero_sets = None;
        crate::styles::reset();
        crate::styles::load_in_background(self.config.dota_path.clone(), ctx.clone());
        crate::bundles::reset();
        crate::bundles::load_in_background(self.config.dota_path.clone(), ctx.clone());
    }

    fn reload_catalog(&mut self, ctx: &egui::Context) {
        let (assets, mut catalog, error) = load_catalog_with_fallback();
        catalog.merge_custom(&self.custom);
        self.assets = assets;
        self.catalog = Arc::new(catalog);
        self.store.set_catalog(Arc::clone(&self.catalog), self.assets.clone());
        self.catalog_rev = self.catalog_rev.wrapping_add(1);
        self.cached_rarities = (self.catalog_rev, present_rarities(&self.catalog));
        self.catalog_cache = None;
        self.hero_sets = None;
        self.hero_preview_input = None;
        self.gem_textures = None;
        self.applied_dota_path = self.config.dota_path.clone();
        self.catalog_error = error;
        self.icons = IconLoader::new(ctx, vpk::game_dir_from_exe(&self.config.dota_path));
        crate::styles::reset();
        crate::styles::load_in_background(self.config.dota_path.clone(), ctx.clone());
        crate::bundles::reset();
        crate::bundles::load_in_background(self.config.dota_path.clone(), ctx.clone());
        crate::ability_fx::reset();
        crate::ability_fx::load_in_background(self.config.dota_path.clone(), ctx.clone());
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
        // If the override folder changed (or we switched from memory mode to file mode),
        // unmount the old one in gameinfo.gi and mount the new one instead.
        let now = config::resolve_mod_dir(&self.config);
        let mut mount_err = false;
        if now != self.mounted_mod_dir && !self.config.dota_path.is_empty() && !self.config.memory_swap {
            let old = self.mounted_mod_dir.clone();
            if !old.as_os_str().is_empty() {
                match crate::mount::remove(&self.config.dota_path, &old) {
                    Ok(_) => self.mounted_mod_dir.clear(),
                    Err(e) => {
                        mount_err = true;
                        self.set_status(
                            StatusKind::Warn,
                            crate::trf!("Не удалось снять старую папку оверрайдов: {e}", "Could not remove the old overrides folder: {e}"),
                        );
                    }
                }
            }
            match crate::mount::ensure(&self.config.dota_path, &now) {
                Ok(_) => self.mounted_mod_dir = now,
                Err(e) => {
                    mount_err = true;
                    self.set_status(
                        StatusKind::Error,
                        crate::trf!("Монтирование оверрайдов не удалось: {e}", "Mounting the overrides failed: {e}"),
                    );
                }
            }
        }
        let profiles = if self.profiles_dirty { self.flush_profiles() } else { Ok(()) };
        let cfg = self.persist_config();
        match (profiles, cfg) {
            (Ok(_), Ok(_)) if !mount_err => {
                self.set_status(StatusKind::Ok, crate::tr!("Пресеты и настройки сохранены.", "Presets and settings saved."));
            }
            (Ok(_), Ok(_)) => {}
            (Err(e), _) | (_, Err(e)) => self.set_status(StatusKind::Error, e),
        }
    }

    fn build_plan(&self, restart: bool) -> job::Plan {
        job::Plan::build(
            &self.config,
            &self.catalog,
            &self.assets,
            self.active_profile(),
            restart,
        )
    }

    fn start_job(&mut self, ctx: &egui::Context, restart: bool) {
        if self.job.is_some() {
            return;
        }
        if self.profiles_dirty {
            let _ = self.flush_profiles();
        }
        let _ = self.persist_config();
        let will_launch = !self.running() || restart;
        self.hide_after_job = self.config.minimize_to_tray_on_launch && will_launch;
        self.job_memory_swap = self.config.memory_swap;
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
        let state = self.game_state(ctx);
        if state.safe_to_close() {
            self.start_job(ctx, true);
        } else if state == gsi::GameState::Unknown {
            self.modals.active = Some(ActiveModal::ConfirmRestart);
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
            Ok(_) => self.mounted_mod_dir = mod_dir,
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
            if std::mem::take(&mut self.job_memory_swap) {
                self.mounted_mod_dir.clear();
            }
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
            match crate::mount::remove(&dota, &mod_dir) {
                Ok(_) => self.mounted_mod_dir.clear(),
                Err(e) => errors.push(e),
            }
        }
        if let Err(e) = apply::clear_mod(&mod_dir) {
            errors.push(e);
        }
        if let Some(game_dir) = vpk::game_dir_from_exe(&dota) {
            for r in [
                crate::autoexec::apply_all(&game_dir, false, None, None, false).map(|_| ()),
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
        let catalog = Arc::clone(&self.catalog);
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
                                &mut self.filters.search,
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

                        let prev_hero = self.filters.hero.clone();
                        combo(ui, "hero_filter", crate::tr!("Все герои", "All heroes"), hero_w, &mut self.filters.hero, catalog.heroes_with_general(), |h| {
                            if h == NO_HERO {
                                crate::tr!("Без героя (общие)", "No hero (general)").to_string()
                            } else {
                                h.to_string()
                            }
                        });
                        if self.filters.hero != prev_hero {
                            self.hero_persona = false;
                            self.hero_slot = None;
                        }
                        if self.view == View::Catalog {
                            combo(ui, "slot_filter", crate::tr!("Все слоты", "All slots"), slot_w, &mut self.filters.slot, catalog.slots(), |s| {
                                catalog::slot_label(s)
                            });
                        }

                        let any_filter = self.filters.any_active(show_search) || self.heroes_only_equipped;
                        let reset = |ui: &mut egui::Ui| {
                            if narrow {
                                theme::icon_button(ui, Icon::Close, "")
                            } else {
                                theme::button(ui, Some(Icon::Close), crate::tr!("Сбросить", "Reset"), egui::Vec2::ZERO, Kind::Ghost)
                            }
                        };
                        if any_filter && reset(ui).on_hover_text(crate::tr!("Сбросить все фильтры", "Reset all filters")).clicked() {
                            self.filters.clear();
                            self.heroes_only_equipped = false;
                            self.hero_persona = false;
                            self.hero_slot = None;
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
        let selected_count = self.active_profile().skins.len();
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
                        let dll_found = self.fs_probe.dll_found;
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
            let gs = self.game_state(ctx);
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
        let active_idx = self.active_index();
        let query = self.filters.search.trim().to_lowercase();
        let rarity = self.filters.rarity.clone();
        let only_selected = self.filters.only_selected;

        let mut events: Vec<(String, CardAction)> = Vec::new();
        let mut want_reload = false;
        let mut want_open = false;
        let mut new_rarity: Option<Option<String>> = None;
        let mut toggle_only_selected = false;
        let mut toggle_only_fav = false;
        let mut new_sort: Option<SortMode> = None;
        let has_dota = self.has_dota();
        let total = self.catalog.skins.len();
        let empty = total == 0;
        let error_text = self
            .catalog_error
            .clone()
            .unwrap_or_else(|| crate::tr!("catalog.json пуст", "catalog.json is empty").to_string());

        let sort = self.filters.sort;
        let only_fav = self.filters.only_favorites;
        let filter_key = CatalogFilterKey {
            catalog_rev: self.catalog_rev,
            query: query.clone(),
            hero: self.filters.hero.clone(),
            slot: self.filters.slot.clone(),
            rarity: rarity.clone(),
            only_selected,
            only_favorites: only_fav,
            sort,
            selected_rev: only_selected.then_some((self.store_rev, active_idx)),
            favorites: if only_fav { self.config.favorites.clone() } else { BTreeSet::new() },
        };
        let cache_hit = self.catalog_cache.as_ref().is_some_and(|(k, _)| *k == filter_key);
        if !cache_hit {
            let hero = &self.filters.hero;
            let slot = &self.filters.slot;
            let favorites = &self.config.favorites;
            let selected_set: std::collections::HashSet<&str> = if only_selected {
                profile_at(&self.profiles, active_idx)
                    .skins
                    .iter()
                    .map(String::as_str)
                    .collect()
            } else {
                std::collections::HashSet::new()
            };
            let mut filtered: Vec<(usize, &Skin)> = self
                .catalog
                .skins
                .iter()
                .enumerate()
                .filter(|(_, skin)| {
                    (!only_selected || selected_set.contains(skin.id.as_str()))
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
        let rarities = &self.cached_rarities.1;
        let favorites = &self.config.favorites;
        let profile = profile_at(&self.profiles, active_idx);
        let selected: std::collections::HashSet<&str> = profile.skins.iter().map(String::as_str).collect();
        let active_styles = &profile.styles;
        let active_gems = &profile.gems;
        let active_kinetics = &profile.kinetic_gems;
        let active_ethereals = &profile.ethereal_gems;
        let cached_gd = crate::gamedata::cached();
        let gem_items_list: Option<&[String]> = cached_gd.as_deref().map(|gd| gd.index.gem_items_slice());
        let gem_palette: &[crate::gems::GemColor] = cached_gd
            .as_deref()
            .map(|gd| gd.gem_palette.as_slice())
            .unwrap_or(&[]);
        let ethereal_list: &[crate::gems::EtherealGem] = cached_gd
            .as_deref()
            .map(|gd| gd.ethereal_gems.as_slice())
            .unwrap_or(&[]);
        let visible_idxs: &[usize] = self
            .catalog_cache
            .as_ref()
            .map(|(_, idxs)| idxs.as_slice())
            .unwrap_or(&[]);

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
                    for r in rarities {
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
                            egui::RichText::new(crate::trf!("{} из {}", "{} of {}", visible_idxs.len(), total))
                                .size(12.5)
                                .color(theme::TEXT_FAINT),
                        );
                    });
                });
                ui.add_space(12.0);

                if visible_idxs.is_empty() {
                    nothing_found(ui, crate::tr!("Попробуйте другого героя, слот, редкость или запрос", "Try another hero, slot, rarity or query"));
                    return;
                }

                // ---- responsive, virtualized grid
                let (cols, card_w) = card_grid_layout(ui.available_width());
                let rows = visible_idxs.len().div_ceil(cols);
                let row_h = CARD_H + CARD_GAP;
                let mut card_env = SkinCardEnv {
                    icons,
                    assets,
                    favorites,
                    active_styles,
                    active_gems,
                    active_kinetics,
                    active_ethereals,
                    gem_items_list,
                    gem_palette,
                    ethereal_list,
                    gem_textures: gem_textures.as_ref(),
                };

                egui::ScrollArea::vertical().id_salt("catalog_page")
                    .auto_shrink([false, false])
                    .show_rows(ui, row_h, rows, |ui, range| {
                        ui.spacing_mut().item_spacing.y = 0.0;
                        for row_index in range {
                            let start = row_index * cols;
                            let end = (start + cols).min(visible_idxs.len());
                            ui.horizontal_top(|ui| {
                                ui.spacing_mut().item_spacing.x = CARD_GAP;
                                for &skin_idx in &visible_idxs[start..end] {
                                    let Some(skin) = cat.skins.get(skin_idx) else { continue };
                                    let is_selected = selected.contains(skin.id.as_str());
                                    let can_3d = has_dota && cat.can_preview(skin);
                                    let action = draw_skin_card(ui, &mut card_env, skin, is_selected, card_w, can_3d, true);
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
            self.filters.only_favorites = !self.filters.only_favorites;
        }
        if let Some(s) = new_sort {
            self.filters.sort = s;
        }
        if let Some(r) = new_rarity {
            self.filters.rarity = r;
        }
        if toggle_only_selected {
            self.filters.only_selected = !self.filters.only_selected;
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
        self.sync_store_from_bg();
        self.refresh_fs_probes(ctx);
        self.poll_job(ctx);
        self.first_start_setup(ctx);
        self.poll_catalog_job(ctx);

        self.poll_update();
        if let Some(req) = self.pending_preview.take() {
            self.open_preview(ctx, frame.gl(), &req);
        }
        // the sidebar runs the window's full height; the content panel floats in
        // what is left, above the status line
        let prev_view = self.view;
        self.side_panel(ctx);
        if prev_view == View::Settings && self.view != View::Settings && self.config.dota_path != self.applied_dota_path {
            let _ = self.persist_config();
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
                self.preview_sync_key = None;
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
            self.store.set_config(self.config.clone());
            self.config_save_at.set(Some(Instant::now() + Duration::from_secs(2)));
        }
        if let Some(at) = self.config_save_at.get() {
            let now = Instant::now();
            if now >= at {
                self.config_save_at.set(None);
                let _ = self.persist_config();
            } else {
                ctx.request_repaint_after(at.saturating_duration_since(now));
            }
        }

        if self.profiles_dirty && self.profiles_retry_at.is_none_or(|t| Instant::now() >= t) {
            if let Err(e) = self.flush_profiles() {
                self.set_status(StatusKind::Error, e);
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
            let _ = self.flush_profiles();
        }
        let _ = self.persist_config();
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
    catalog::items_hash(&game) == catalog::items_hash(&made)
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
            let seeded = seed_demo_catalog(&seed_dir).is_ok();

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

fn clamp_profile_index(active: usize, len: usize) -> usize {
    active.min(len.saturating_sub(1))
}

fn seed_demo_catalog(seed_dir: &Path) -> Result<(), String> {
    std::fs::create_dir_all(seed_dir).map_err(|e| e.to_string())?;
    let seed_file = seed_dir.join("catalog.json");
    if seed_file.is_file() {
        let backup = seed_dir.join("catalog.json.corrupt.bak");
        let _ = std::fs::copy(&seed_file, &backup);
    }
    config::atomic_write(&seed_file, DEMO_CATALOG.as_bytes())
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
    fn seed_demo_catalog_backs_up_corrupt_file() {
        let dir = std::env::temp_dir().join(format!(
            "dsl_seed_cat_test_{}_{}",
            std::process::id(),
            crate::win::tick_count_ms()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let cat = dir.join("catalog.json");
        std::fs::write(&cat, b"{ broken json").unwrap();

        seed_demo_catalog(&dir).unwrap();

        assert_eq!(std::fs::read(dir.join("catalog.json.corrupt.bak")).unwrap(), b"{ broken json");
        assert_eq!(std::fs::read_to_string(&cat).unwrap(), DEMO_CATALOG);

        let _ = std::fs::remove_dir_all(&dir);
    }
}


