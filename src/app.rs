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

mod hero;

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

    fn files_dialog(&mut self, ctx: &egui::Context) {
        let Some(id) = self.files_window.clone() else { return };
        let Some(skin) = self.catalog.skins.iter().find(|s| s.id == id) else {
            self.files_window = None;
            return;
        };
        let name = skin.name.clone();
        let files = skin.files.clone();
        let has_model = skin.model.is_some();
        let slot_label = catalog::slot_label(&skin.slot);
        // Slots the game has no default file for (e.g. Anti-Mage's shoulders):
        // the override has to go over whatever model is actually loaded.
        let body = catalog::is_body_slot(&skin.slot);
        let has_default = skin.hero_names().iter().any(|h| {
            self.catalog
                .hero_models
                .get(*h)
                .is_some_and(|hm| body || hm.defaults.contains_key(&skin.slot))
        });
        let needs_target = has_model && !has_default;
        let mut donor = self
            .config
            .override_targets
            .get(&id)
            .cloned()
            .unwrap_or_default();
        // Items of the same hero and slot that the user could be wearing:
        // picking one of them beats typing a model path by hand.
        let donors: Vec<(String, String)> = if needs_target {
            self.catalog
                .skins
                .iter()
                .filter(|s| {
                    s.id != id
                        && s.slot == skin.slot
                        && s.model.as_deref().is_some_and(|m| !m.trim().is_empty())
                        && s.hero_names().iter().any(|h| skin.hero_names().contains(h))
                })
                .map(|s| (s.name.clone(), s.model.clone().unwrap_or_default()))
                .collect()
        } else {
            Vec::new()
        };
        let donor_label = donors
            .iter()
            .find(|(_, m)| m.trim() == donor.trim())
            .map(|(n, _)| n.clone());
        let mut picked_donor: Option<String> = None;

        // files dropped onto the window while this dialog is open belong to this item
        let dropped: Vec<PathBuf> = ctx.input(|i| {
            i.raw.dropped_files.iter().filter_map(|f| f.path.clone()).collect()
        });
        let hovering = ctx.input(|i| !i.raw.hovered_files.is_empty());

        let mut open = true;
        let mut pick_files = false;
        let mut pick_folder = false;
        let mut remove: Option<catalog::FileMap> = None;
        egui::Window::new(egui::RichText::new(crate::trf!("Свои файлы – {name}", "Own files – {name}")).font(bold_font(13.5)))
            .id(egui::Id::new("own_files"))
            .open(&mut open)
            .collapsible(false)
            .resizable(true)
            .default_size([520.0, 380.0])
            .show(ctx, |ui| {
                ui.label(
                    egui::RichText::new(
                        crate::tr!("Файлы мода для этого предмета. Путь в игре берётся из папок models/, materials/, \
                         particles/… в пути файла. Одиночный .vmdl_c заменяет модель предмета, .vpk \
                         добавляется целиком. При «Применить» всё это попадёт в pak01_dir.vpk.", "Mod files for this item. The in-game path is taken from the models/, materials/, particles/… folders in the file path. A single .vmdl_c replaces the item model, a .vpk is added whole. On «Apply» all of it goes into pak01_dir.vpk."),
                    )
                    .size(11.5)
                    .color(theme::TEXT_DIM),
                );
                ui.add_space(6.0);
                ui.horizontal(|ui| {
                    if theme::button(ui, Some(Icon::Add), crate::tr!("Добавить файлы…", "Add files…"), egui::Vec2::ZERO, Kind::Secondary).clicked() {
                        pick_files = true;
                    }
                    if theme::button(ui, Some(Icon::Folder), crate::tr!("Добавить папку…", "Add folder…"), egui::Vec2::ZERO, Kind::Secondary).clicked() {
                        pick_folder = true;
                    }
                });
                let hint = if hovering {
                    crate::tr!("Отпустите файлы, чтобы добавить их", "Release the files to add them")
                } else {
                    crate::tr!("…или перетащите файлы и папки прямо в окно лаунчера", "…or drag files and folders right into the launcher window")
                };
                ui.label(egui::RichText::new(hint).size(11.5).color(if hovering {
                    theme::EQUIPPED
                } else {
                    theme::TEXT_FAINT
                }));
                if !has_model {
                    ui.label(
                        egui::RichText::new(crate::tr!("У предмета нет модели в схеме: одиночный .vmdl_c без пути models/… не подставится.", "The item has no model in the schema: a single .vmdl_c without a models/… path will not be used."))
                            .size(11.0)
                            .color(theme::TEXT_FAINT),
                    );
                }
                if needs_target {
                    ui.add_space(8.0);
                    ui.separator();
                    ui.label(
                        egui::RichText::new(crate::trf!("Слот «{slot_label}»: у героя нет стандартного файла — подменять нечего. \
                             Наденьте в игре любой предмет в этом слоте и укажите его: модель выбранного \
                             предмета запишется по пути надетого, и игра покажет её.", "Slot «{slot_label}»: the hero has no default file, nothing to replace. Equip any item in this slot in the game and pick it here: the selected item's model is written to the equipped item's path, and the game will show it."
                        ))
                        .size(11.0)
                        .color(theme::ACCENT),
                    );
                    if donors.is_empty() {
                        ui.label(
                            egui::RichText::new(
                                crate::tr!("В каталоге нет других предметов этого героя в этом слоте — впишите путь вручную.", "The catalog has no other items of this hero in this slot, type the path by hand."),
                            )
                            .size(11.0)
                            .color(theme::TEXT_FAINT),
                        );
                    } else {
                        let shown = donor_label
                            .clone()
                            .unwrap_or_else(|| crate::tr!("выберите надетый предмет…", "choose the equipped item…").to_string());
                        let width = ui.available_width() - 10.0;
                        theme::combo(ui, "donor_pick", egui::RichText::new(shown).size(12.5), width, |ui| {
                            for (n, m) in &donors {
                                let is_sel = donor_label.as_deref() == Some(n.as_str());
                                if ui.selectable_label(is_sel, egui::RichText::new(n).size(12.5)).clicked() {
                                    picked_donor = Some(m.clone());
                                }
                            }
                        });
                    }
                    ui.horizontal(|ui| {
                        let width = ui.available_width() - 80.0;
                        theme::input(
                            ui,
                            &mut donor,
                            crate::tr!("или путь вручную: models/items/…/надетый.vmdl", "or a path by hand: models/items/…/equipped.vmdl"),
                            width,
                            None,
                            false,
                        );
                        if theme::button(ui, None, crate::tr!("Сброс", "Reset"), egui::Vec2::ZERO, Kind::Ghost).clicked() {
                            donor.clear();
                        }
                    });
                    if !donor.trim().is_empty() && !crate::extract::is_model_path(&donor) {
                        ui.label(
                            egui::RichText::new(crate::tr!("Путь должен содержать папку и оканчиваться на .vmdl или .vmdl_c", "The path must contain a folder and end with .vmdl or .vmdl_c"))
                                .size(11.0)
                                .color(theme::DANGER),
                        );
                    }
                }
                ui.add_space(8.0);
                theme::caption(ui, &crate::trf!("Файлы ({})", "Files ({})", files.len()));
                egui::ScrollArea::vertical().max_height(220.0).show(ui, |ui| {
                    if files.is_empty() {
                        ui.label(egui::RichText::new(crate::tr!("Пока пусто", "Empty so far")).color(theme::TEXT_FAINT));
                    }
                    for f in &files {
                        ui.horizontal(|ui| {
                            let target = if f.to.is_empty() {
                                crate::trf!(
                                    "VPK целиком: {}", "Whole VPK: {}",
                                    Path::new(&f.from).file_name().and_then(|n| n.to_str()).unwrap_or("?")
                                )
                            } else {
                                f.to.clone()
                            };
                            if attach::is_custom(f) {
                                if theme::icon_button_ex(ui, Icon::Close, 22.0, theme::TEXT_FAINT, crate::tr!("Убрать файл", "Remove file")).clicked() {
                                    remove = Some(f.clone());
                                }
                            } else {
                                ui.label(egui::RichText::new(crate::tr!("из каталога", "from the catalog")).size(10.5).color(theme::TEXT_FAINT));
                            }
                            ui.label(egui::RichText::new(target).monospace().size(11.5).color(theme::TEXT));
                        });
                    }
                });
            });

        if pick_files {
            if let Some(paths) = rfd::FileDialog::new()
                .set_title(crate::tr!("Файлы мода", "Mod files"))
                .add_filter(crate::tr!("Файлы Source 2 и VPK", "Source 2 files and VPK"), &["vpk", "vmdl_c", "vmat_c", "vtex_c", "vpcf_c", "vsnd_c", "vmesh_c", "vanim_c"])
                .add_filter(crate::tr!("Все файлы", "All files"), &["*"])
                .pick_files()
            {
                self.attach_files(&id, paths);
            }
        }
        if pick_folder {
            if let Some(dir) = rfd::FileDialog::new().set_title(crate::tr!("Папка мода", "Mod folder")).pick_folder() {
                self.attach_files(&id, vec![dir]);
            }
        }
        if !dropped.is_empty() {
            self.attach_files(&id, dropped);
        }
        if let Some(f) = remove {
            self.remove_attached(&id, &f);
        }
        if let Some(m) = picked_donor {
            donor = m;
        }
        if needs_target {
            let current = self.config.override_targets.get(&id).cloned().unwrap_or_default();
            if donor.trim() != current {
                if donor.trim().is_empty() {
                    self.config.override_targets.remove(&id);
                } else {
                    self.config
                        .override_targets
                        .insert(id.clone(), donor.trim().to_string());
                }
                let _ = config::save_config(&self.config);
            }
        }
        if !open {
            self.files_window = None;
        }
    }

    fn open_gems_dialog(&mut self, target_id: String, preferred: Option<GemTab>) {
        let cached_gd = crate::gamedata::cached();
        let gem_items = cached_gd.map(|gd| gd.index.gem_items());
        let skin = self.catalog.skins.iter().find(|s| s.id == target_id);
        let hero_name = skin
            .map(|s| s.hero.as_str())
            .or_else(|| crate::gems::parse_hero_key(&target_id).map(|(h, _)| h))
            .unwrap_or("");
        let supports_prismatic =
            skin.is_some_and(|s| crate::gems::supports_gem(s, gem_items.as_deref()));
        let has_kinetics = cached_gd
            .and_then(|gd| {
                let npc = gd.npcs.get(&crate::schema::norm(hero_name))?.to_ascii_lowercase();
                Some(gd.kinetic_gems.iter().any(|k| k.npc == npc))
            })
            .unwrap_or(false);
        self.gem_tab = match preferred {
            Some(GemTab::Prismatic) if supports_prismatic => GemTab::Prismatic,
            Some(GemTab::Kinetic) if has_kinetics => GemTab::Kinetic,
            Some(GemTab::Ethereal) => GemTab::Ethereal,
            _ if supports_prismatic => GemTab::Prismatic,
            _ => GemTab::Ethereal,
        };
        self.gem_window = Some(target_id);
        self.gem_search.clear();
    }

    pub(crate) fn ensure_gem_textures(&mut self, ctx: &egui::Context) -> Option<GemTextures> {
        if self.gem_textures.as_ref().is_some_and(|(p, _)| *p == self.config.dota_path) {
            return self.gem_textures.as_ref().and_then(|(_, t)| t.clone());
        }
        let loaded = crate::vpk::game_dir_from_exe(&self.config.dota_path).and_then(|dir| {
            let load_one = |vpk_path: &str, name: &str| -> Option<egui::TextureHandle> {
                let blob = crate::vpk::read_file(&dir, vpk_path).ok()??;
                let (size, rgba) = crate::s2res::decode_vtex_rgba(&blob)?;
                let img = egui::ColorImage::from_rgba_unmultiplied(size, &rgba);
                Some(ctx.load_texture(name, img, egui::TextureOptions::LINEAR))
            };
            let color_base = load_one("panorama/images/econ/sockets/gem_color_png.vtex_c", "dsl_gem_color")?;
            let color_mask = load_one("panorama/images/econ/sockets/gem_color_mask_png.vtex_c", "dsl_gem_color_mask")?;
            let kinetic = load_one("panorama/images/econ/sockets/gem_animation_png.vtex_c", "dsl_gem_kinetic");
            let ethereal = load_one("panorama/images/econ/sockets/gem_effect_png.vtex_c", "dsl_gem_ethereal");
            let socket_empty = load_one("panorama/images/control_icons/socket_empty_png.vtex_c", "dsl_socket_empty");
            let socket_full = load_one("panorama/images/control_icons/socket_full_png.vtex_c", "dsl_socket_full");
            let gem_stat_empty = load_one("panorama/images/econ/sockets/gem_stat_empty_png.vtex_c", "dsl_gem_stat_empty");
            Some(GemTextures {
                color_base,
                color_mask,
                kinetic,
                ethereal,
                socket_empty,
                socket_full,
                gem_stat_empty,
            })
        });
        self.gem_textures = Some((self.config.dota_path.clone(), loaded.clone()));
        loaded
    }

    fn gem_dialog(&mut self, ctx: &egui::Context) {
        let Some(target_id) = self.gem_window.clone() else { return };
        let gem_tex = self.ensure_gem_textures(ctx);

        let skin_opt = self.catalog.skins.iter().find(|s| s.id == target_id).cloned();
        let parsed_hero_key = crate::gems::parse_hero_key(&target_id).map(|(h, s)| (h.to_string(), s.map(str::to_string)));
        let hero_name = if let Some(ref skin) = skin_opt {
            skin.hero.clone()
        } else if let Some((ref h, _)) = parsed_hero_key {
            h.clone()
        } else {
            self.gem_window = None;
            return;
        };

        let cached_gd = crate::gamedata::cached();
        if cached_gd.is_none() && !self.config.dota_path.is_empty() {
            ctx.request_repaint_after(Duration::from_millis(200));
        }
        let gem_items = cached_gd.map(|gd| gd.index.gem_items());
        let palette = cached_gd
            .map(|gd| crate::gems::palette(&gd.index))
            .unwrap_or_default();
        let hero_npc = cached_gd
            .and_then(|gd| gd.npcs.get(&crate::schema::norm(&hero_name)))
            .map(|s| s.to_ascii_lowercase());
        let hero_kinetics: Vec<&crate::gems::KineticGem> = match (cached_gd, hero_npc.as_deref()) {
            (Some(gd), Some(npc)) => gd.kinetic_gems.iter().filter(|k| k.npc == npc).collect(),
            _ => Vec::new(),
        };
        let all_ethereals: &[crate::gems::EtherealGem] = cached_gd
            .map(|gd| gd.ethereal_gems.as_slice())
            .unwrap_or(&[]);

        let idx = self.active_index();
        let profile = &self.profiles[idx];
        let selected_set: std::collections::HashSet<&str> = profile.skins.iter().map(String::as_str).collect();
        let is_hero_ctx = !hero_name.is_empty() && hero_name != NO_HERO;

        let prismatic_item_id: Option<String> = skin_opt
            .as_ref()
            .filter(|s| crate::gems::supports_gem(s, gem_items.as_deref()))
            .map(|s| s.id.clone());
        let cur_prismatic: Option<String> = prismatic_item_id.as_ref().and_then(|pid| {
            let pskin = self.catalog.skins.iter().find(|s| s.id == *pid);
            profile
                .gems
                .get(pid)
                .or_else(|| pskin.and_then(|s| profile.gems.get(&s.name)))
                .cloned()
        });

        // Collect ALL active kinetic gem IDs for this hero (across worn items + hero keys),
        // so kinetics stay consistent regardless of which slot chip is clicked.
        let mut cur_kinetics: Vec<u32> = Vec::new();
        if is_hero_ctx {
            for (k, ids) in &profile.kinetic_gems {
                let belongs_hero = crate::gems::parse_hero_key(k).is_some_and(|(h, _)| h == hero_name)
                    || self
                        .catalog
                        .skins
                        .iter()
                        .any(|s| (s.id == *k || s.name == *k) && s.fits_hero(&hero_name) && (selected_set.contains(s.id.as_str()) || s.id == target_id));
                if belongs_hero {
                    for &kid in ids {
                        if !cur_kinetics.contains(&kid) {
                            cur_kinetics.push(kid);
                        }
                    }
                }
            }
        } else if let Some(ids) = profile.kinetic_gems.get(&target_id) {
            cur_kinetics.extend(ids.iter().copied());
        }

        let cur_ethereal = profile.ethereal_gems.get(&target_id).cloned();

        // Keep `self.gem_tab` valid for the current target.
        let mut active_tab = self.gem_tab;
        if active_tab == GemTab::Prismatic && prismatic_item_id.is_none() {
            active_tab = GemTab::Ethereal;
        }
        if active_tab == GemTab::Kinetic && hero_kinetics.is_empty() {
            active_tab = GemTab::Ethereal;
        }
        self.gem_tab = active_tab;

        let mut open = true;
        let mut next_tab: Option<GemTab> = None;
        let mut pick_prismatic: Option<Option<String>> = None;
        let mut toggle_kinetic: Option<u32> = None;
        let mut clear_kinetics = false;
        let mut pick_ethereal: Option<Option<u32>> = None;
        let mut pick_ethereal_color: Option<Option<String>> = None;

        let title = if let Some(ref s) = skin_opt {
            crate::trf!("Самоцветы — {}", "Gems — {}", s.name)
        } else if let Some((ref h, Some(ref slot))) = parsed_hero_key {
            crate::trf!("Самоцветы — {h}: {}", "Gems — {h}: {}", catalog::slot_label(slot))
        } else if is_hero_ctx {
            crate::trf!("Самоцветы — {}", "Gems — {}", hero_name)
        } else {
            crate::tr!("Самоцветы", "Gems").to_string()
        };

        egui::Window::new(title)
            .id(egui::Id::new("dsl_gems_modal"))
            .open(&mut open)
            .collapsible(false)
            .resizable(true)
            .default_width(660.0)
            .min_width(500.0)
            .max_height(660.0)
            .anchor(egui::Align2::CENTER_CENTER, egui::vec2(0.0, 0.0))
            .show(ctx, |ui| {
                if cached_gd.is_none() {
                    let msg = if self.config.dota_path.is_empty() {
                        crate::tr!(
                            "Укажите путь к Dota 2 в настройках, чтобы загрузить список самоцветов.",
                            "Set the Dota 2 path in settings to load gems from the game."
                        )
                    } else {
                        crate::tr!("Загрузка данных самоцветов из игры…", "Loading gem data from game…")
                    };
                    ui.label(egui::RichText::new(msg).size(13.0).color(theme::TEXT_DIM));
                    return;
                }

                // ---- 1. Visual Dota-style Socket Cards (show what's socketed + click to edit)
                let color_tex_ref = gem_tex.as_ref().map(|t| (&t.color_base, &t.color_mask));
                let kinetic_tex_ref = gem_tex.as_ref().and_then(|t| t.kinetic.as_ref());
                let ethereal_tex_ref = gem_tex.as_ref().and_then(|t| t.ethereal.as_ref());

                let mut socket_kinds: Vec<GemTab> = Vec::new();
                if prismatic_item_id.is_some() {
                    socket_kinds.push(GemTab::Prismatic);
                }
                socket_kinds.push(GemTab::Ethereal);
                if !hero_kinetics.is_empty() {
                    socket_kinds.push(GemTab::Kinetic);
                }
                let sock_gap = 8.0f32;
                let sock_avail = ui.available_width();
                let sock_w = (sock_avail - sock_gap * (socket_kinds.len().saturating_sub(1) as f32))
                    / socket_kinds.len().max(1) as f32;

                ui.horizontal(|ui| {
                    ui.spacing_mut().item_spacing.x = sock_gap;
                    for &kind in &socket_kinds {
                        let selected_card = active_tab == kind;
                        match kind {
                            GemTab::Prismatic => {
                                let gc = cur_prismatic
                                    .as_deref()
                                    .and_then(|n| palette.iter().find(|c| c.name.eq_ignore_ascii_case(n.trim())));
                                let val = gc
                                    .map(|c| c.label.as_str())
                                    .unwrap_or(crate::tr!("По умолчанию", "Default"));
                                let (clicked, cleared) = gem_socket_card(
                                    ui,
                                    crate::tr!("Призматический", "Prismatic"),
                                    val,
                                    SocketCardIcon::Prismatic(color_tex_ref, gc.map(|c| c.rgb)),
                                    gc.map(|c| c.rgb),
                                    selected_card,
                                    cur_prismatic.is_some(),
                                    sock_w,
                                );
                                if cleared {
                                    pick_prismatic = Some(None);
                                } else if clicked {
                                    next_tab = Some(GemTab::Prismatic);
                                }
                            }
                            GemTab::Ethereal => {
                                let eth = cur_ethereal
                                    .as_ref()
                                    .and_then(|p| all_ethereals.iter().find(|e| e.id == p.effect));
                                let rgb = eth.map(|e| {
                                    crate::gems::ethereal_rgb(
                                        e,
                                        cur_ethereal.as_ref().and_then(|p| p.color.as_deref()),
                                        &palette,
                                    )
                                    .unwrap_or([0x88, 0xD4, 0xFF])
                                });
                                let val = eth
                                    .map(|e| e.label())
                                    .unwrap_or(crate::tr!("Пусто", "Empty"));
                                let eth_icon = if cur_ethereal.is_some() {
                                    ethereal_tex_ref
                                } else {
                                    gem_tex.as_ref().and_then(|t| t.gem_stat_empty.as_ref()).or(ethereal_tex_ref)
                                };
                                let (clicked, cleared) = gem_socket_card(
                                    ui,
                                    crate::tr!("Потусторонний", "Ethereal"),
                                    val,
                                    SocketCardIcon::Plain(eth_icon),
                                    rgb,
                                    selected_card,
                                    cur_ethereal.is_some(),
                                    sock_w,
                                );
                                if cleared {
                                    pick_ethereal = Some(None);
                                } else if clicked {
                                    next_tab = Some(GemTab::Ethereal);
                                }
                            }
                            GemTab::Kinetic => {
                                let val = if cur_kinetics.is_empty() {
                                    crate::tr!("Пусто", "Empty").to_string()
                                } else if cur_kinetics.len() == 1 {
                                    hero_kinetics
                                        .iter()
                                        .find(|k| k.id == cur_kinetics[0])
                                        .map(|k| k.label().to_string())
                                        .unwrap_or_else(|| "1".to_string())
                                } else {
                                    crate::trf!("Выбрано: {}", "Active: {}", cur_kinetics.len())
                                };
                                let kin_icon = if !cur_kinetics.is_empty() {
                                    kinetic_tex_ref
                                } else {
                                    gem_tex.as_ref().and_then(|t| t.gem_stat_empty.as_ref()).or(kinetic_tex_ref)
                                };
                                let (clicked, cleared) = gem_socket_card(
                                    ui,
                                    crate::tr!("Кинетические", "Kinetic"),
                                    &val,
                                    SocketCardIcon::Plain(kin_icon),
                                    (!cur_kinetics.is_empty()).then_some([0xD4, 0xA8, 0x6A]),
                                    selected_card,
                                    !cur_kinetics.is_empty(),
                                    sock_w,
                                );
                                if cleared {
                                    clear_kinetics = true;
                                } else if clicked {
                                    next_tab = Some(GemTab::Kinetic);
                                }
                            }
                        }
                    }
                });
                ui.add_space(10.0);

                // ---- 3. Inline color swatch strip for tintable classic Ethereal gems (zero screen switching!)
                if active_tab == GemTab::Ethereal {
                    let selected_eth = cur_ethereal
                        .as_ref()
                        .and_then(|p| all_ethereals.iter().find(|e| e.id == p.effect));
                    if let Some(eth) = selected_eth.filter(|e| e.colorable) {
                        let cur_col = cur_ethereal.as_ref().and_then(|p| p.color.as_deref());
                        ui.horizontal(|ui| {
                            ui.label(
                                egui::RichText::new(crate::tr!("Цвет эффекта:", "Effect color:"))
                                    .size(12.0)
                                    .color(theme::TEXT_DIM),
                            );
                            egui::ScrollArea::horizontal()
                                .id_salt(("ethereal_swatch_strip", &target_id))
                                .show(ui, |ui| {
                                    ui.horizontal(|ui| {
                                        ui.spacing_mut().item_spacing.x = 5.0;
                                        let def_rgb = eth.default_color.unwrap_or([0xD0, 0x3D, 0x33]);
                                        if color_swatch_dot(
                                            ui,
                                            def_rgb,
                                            cur_col.is_none(),
                                            crate::tr!("По умолчанию", "Default"),
                                        )
                                        .clicked()
                                        {
                                            pick_ethereal_color = Some(None);
                                        }
                                        for c in &palette {
                                            let is_cur = cur_col.is_some_and(|n| n.eq_ignore_ascii_case(&c.name));
                                            if color_swatch_dot(ui, c.rgb, is_cur, &c.label).clicked() {
                                                pick_ethereal_color = Some(Some(c.name.clone()));
                                            }
                                        }
                                    });
                                });
                        });
                        ui.add_space(8.0);
                    }
                }

                // ---- 4. Search bar
                ui.horizontal(|ui| {
                    let hint = match active_tab {
                        GemTab::Prismatic => crate::tr!("Поиск цвета…", "Search color…"),
                        GemTab::Kinetic => crate::tr!("Поиск кинетического самоцвета…", "Search kinetic gem…"),
                        GemTab::Ethereal => crate::tr!("Поиск эффекта (Frostbloom, Flame…)", "Search effect (Frostbloom, Flame…)"),
                    };
                    ui.add(
                        egui::TextEdit::singleline(&mut self.gem_search)
                            .hint_text(hint)
                            .desired_width(280.0)
                            .margin(egui::Margin::symmetric(10.0, 6.0)),
                    );
                    if !self.gem_search.is_empty()
                        && theme::icon_button_ex(ui, Icon::Close, 26.0, theme::TEXT_DIM, crate::tr!("Очистить", "Clear"))
                            .clicked()
                    {
                        self.gem_search.clear();
                    }
                });
                ui.add_space(8.0);

                // ---- 5. Picker grid
                let q = self.gem_search.trim().to_ascii_lowercase();
                let avail = ui.available_width() - 8.0;
                let gap = 8.0f32;

                match active_tab {
                    GemTab::Prismatic => {
                        let filtered: Vec<&crate::gems::GemColor> = palette
                            .iter()
                            .filter(|c| {
                                q.is_empty()
                                    || c.label.to_ascii_lowercase().contains(&q)
                                    || c.name.to_ascii_lowercase().contains(&q)
                                    || c.hex.to_ascii_lowercase().contains(&q)
                            })
                            .collect();
                        let cols = (((avail + gap) / (190.0 + gap)).floor() as usize).max(1);
                        let cell_w = (avail - gap * (cols as f32 - 1.0)) / cols as f32;
                        egui::ScrollArea::vertical()
                            .id_salt(("gem_picker_prismatic", &target_id))
                            .max_height(370.0)
                            .auto_shrink([false, false])
                            .show(ui, |ui| {
                                if q.is_empty() {
                                    if gem_color_tile(
                                        ui,
                                        crate::tr!("По умолчанию", "Default"),
                                        crate::tr!("Оригинальный цвет", "Original color"),
                                        None,
                                        color_tex_ref,
                                        cur_prismatic.is_none(),
                                        avail,
                                        44.0,
                                    )
                                    .clicked()
                                    {
                                        pick_prismatic = Some(None);
                                    }
                                    ui.add_space(8.0);
                                }
                                if filtered.is_empty() {
                                    ui.label(egui::RichText::new(crate::tr!("Ничего не найдено", "Nothing found")).size(12.5).color(theme::TEXT_FAINT));
                                    return;
                                }
                                for row in filtered.chunks(cols) {
                                    ui.horizontal(|ui| {
                                        ui.spacing_mut().item_spacing.x = gap;
                                        for c in row {
                                            let active = cur_prismatic
                                                .as_deref()
                                                .is_some_and(|cur| cur.eq_ignore_ascii_case(&c.name));
                                            let hex_txt = format!("#{}", c.hex);
                                            if gem_color_tile(ui, &c.label, &hex_txt, Some(c.rgb), color_tex_ref, active, cell_w, 48.0).clicked() {
                                                pick_prismatic = Some(Some(c.name.clone()));
                                            }
                                        }
                                    });
                                    ui.add_space(gap);
                                }
                            });
                    }
                    GemTab::Kinetic => {
                        let filtered: Vec<&crate::gems::KineticGem> = hero_kinetics
                            .iter()
                            .copied()
                            .filter(|k| {
                                q.is_empty()
                                    || k.label().to_ascii_lowercase().contains(&q)
                                    || k.label_en.to_ascii_lowercase().contains(&q)
                                    || k.name.to_ascii_lowercase().contains(&q)
                            })
                            .collect();
                        let cols = (((avail + gap) / (250.0 + gap)).floor() as usize).max(1);
                        let cell_w = (avail - gap * (cols as f32 - 1.0)) / cols as f32;
                        egui::ScrollArea::vertical()
                            .id_salt(("gem_picker_kinetic", &target_id))
                            .max_height(370.0)
                            .auto_shrink([false, false])
                            .show(ui, |ui| {
                                if filtered.is_empty() {
                                    ui.label(egui::RichText::new(crate::tr!("Ничего не найдено", "Nothing found")).size(12.5).color(theme::TEXT_FAINT));
                                    return;
                                }
                                for row in filtered.chunks(cols) {
                                    ui.horizontal(|ui| {
                                        ui.spacing_mut().item_spacing.x = gap;
                                        for k in row {
                                            let active = cur_kinetics.contains(&k.id);
                                            let mut tags = Vec::new();
                                            if k.has_activity() { tags.push(crate::tr!("Анимации", "Animations")); }
                                            if k.has_particle() { tags.push(crate::tr!("Эффекты", "Effects")); }
                                            if k.has_ability_icon() { tags.push(crate::tr!("Иконка", "Icon")); }
                                            let sub = tags.join(" · ");
                                            if gem_socket_tile(ui, k.label(), &sub, kinetic_tex_ref, Some([0xD4, 0xA8, 0x6A]), active, cell_w, 52.0).clicked() {
                                                toggle_kinetic = Some(k.id);
                                            }
                                        }
                                    });
                                    ui.add_space(gap);
                                }
                            });
                    }
                    GemTab::Ethereal => {
                        let filtered: Vec<&crate::gems::EtherealGem> = all_ethereals
                            .iter()
                            .filter(|e| {
                                q.is_empty()
                                    || e.label().to_ascii_lowercase().contains(&q)
                                    || e.label_en.to_ascii_lowercase().contains(&q)
                                    || e.system.to_ascii_lowercase().contains(&q)
                            })
                            .collect();
                        let seasonal: Vec<&crate::gems::EtherealGem> = filtered.iter().copied().filter(|e| e.seasonal).collect();
                        let classic: Vec<&crate::gems::EtherealGem> = filtered.iter().copied().filter(|e| !e.seasonal).collect();
                        let cols = (((avail + gap) / (196.0 + gap)).floor() as usize).max(1);
                        let cell_w = (avail - gap * (cols as f32 - 1.0)) / cols as f32;
                        egui::ScrollArea::vertical()
                            .id_salt(("gem_picker_ethereal", &target_id))
                            .max_height(370.0)
                            .auto_shrink([false, false])
                            .show(ui, |ui| {
                                if filtered.is_empty() {
                                    ui.label(egui::RichText::new(crate::tr!("Ничего не найдено", "Nothing found")).size(12.5).color(theme::TEXT_FAINT));
                                    return;
                                }
                                if !seasonal.is_empty() {
                                    theme::caption(ui, crate::tr!("Необычные эффекты", "Unusual effects"));
                                    ui.add_space(4.0);
                                    for row in seasonal.chunks(cols) {
                                        ui.horizontal(|ui| {
                                            ui.spacing_mut().item_spacing.x = gap;
                                            for e in row {
                                                let active = cur_ethereal.as_ref().is_some_and(|p| p.effect == e.id);
                                                if gem_socket_tile(ui, e.label(), crate::tr!("Необычный", "Unusual"), ethereal_tex_ref, Some([0x88, 0xD4, 0xFF]), active, cell_w, 52.0).clicked() {
                                                    pick_ethereal = Some(if active { None } else { Some(e.id) });
                                                }
                                            }
                                        });
                                        ui.add_space(gap);
                                    }
                                    ui.add_space(6.0);
                                }
                                if !classic.is_empty() {
                                    theme::caption(ui, crate::tr!("Классические потусторонние", "Classic ethereal"));
                                    ui.add_space(4.0);
                                    for row in classic.chunks(cols) {
                                        ui.horizontal(|ui| {
                                            ui.spacing_mut().item_spacing.x = gap;
                                            for e in row {
                                                let active = cur_ethereal.as_ref().is_some_and(|p| p.effect == e.id);
                                                let dot = if active {
                                                    crate::gems::ethereal_rgb(
                                                        e,
                                                        cur_ethereal.as_ref().and_then(|p| p.color.as_deref()),
                                                        &palette,
                                                    )
                                                } else {
                                                    e.default_color
                                                };
                                                let sub = if e.colorable {
                                                    crate::tr!("Смена цвета", "Tintable")
                                                } else {
                                                    crate::tr!("Эффект", "Effect")
                                                };
                                                if gem_socket_tile(ui, e.label(), sub, ethereal_tex_ref, dot, active, cell_w, 52.0).clicked() {
                                                    pick_ethereal = Some(if active { None } else { Some(e.id) });
                                                }
                                            }
                                        });
                                        ui.add_space(gap);
                                    }
                                }
                            });
                    }
                }
            });

        if let Some(t) = next_tab {
            self.gem_tab = t;
            self.gem_search.clear();
        }
        if let Some(choice) = pick_prismatic {
            if let Some(pid) = prismatic_item_id {
                self.set_gem(&pid, choice.as_deref());
            }
        }
        if let Some(kid) = toggle_kinetic {
            self.toggle_kinetic_gem(&target_id, &hero_name, kid);
        }
        if clear_kinetics {
            self.clear_kinetic_gems(&target_id, &hero_name);
        }
        if let Some(choice) = pick_ethereal {
            self.set_ethereal_gem(&target_id, choice);
        }
        if let Some(col_choice) = pick_ethereal_color {
            self.set_ethereal_color(&target_id, col_choice);
        }
        if !open {
            self.gem_window = None;
        }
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
            self.tray = None;
            crate::win::release_single_instance();
            match std::process::Command::new(&exe).spawn() {
                Ok(_) => std::process::exit(0),
                Err(e) => {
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

    fn update_banner(&mut self, ctx: &egui::Context) {
        if self.update_dismissed {
            return;
        }
        let Some(rel) = self.update_available.clone() else { return };
        let mut open_release = false;
        let mut start_auto_update = false;
        let mut dismiss = false;
        let installing = self.update_install.is_some();
        let install_msg = self.update_install_msg.clone();
        egui::TopBottomPanel::top("update_banner")
            .frame(
                egui::Frame::none()
                    .outer_margin(egui::Margin { left: 0.0, right: PANEL_GAP, top: 0.0, bottom: 0.0 })
                    .inner_margin(egui::Margin { left: 20.0, right: 12.0, top: 10.0, bottom: 2.0 }),
            )
            .show_separator_line(false)
            .show(ctx, |ui| {
                egui::Frame::none()
                    .fill(theme::INPUT)
                    .stroke(Stroke::new(1.0_f32, theme::BORDER))
                    .rounding(Rounding::same(theme::R_MD))
                    .inner_margin(egui::Margin::symmetric(14.0, 8.0))
                    .show(ui, |ui| {
                        ui.horizontal(|ui| {
                            ui.set_min_height(30.0);
                            ui.spacing_mut().item_spacing.x = 8.0;

                            let (dot_rect, _) = ui.allocate_exact_size(egui::vec2(8.0, 30.0), Sense::hover());
                            ui.painter().circle_filled(dot_rect.center(), 3.5, theme::ACCENT);

                            ui.label(
                                egui::RichText::new(crate::tr!(
                                    "Доступна новая версия",
                                    "New version available"
                                ))
                                .font(bold_font(13.0))
                                .color(theme::TEXT),
                            );

                            egui::Frame::none()
                                .fill(theme::SURFACE)
                                .stroke(Stroke::new(1.0_f32, theme::BORDER))
                                .rounding(Rounding::same(theme::R_SM))
                                .inner_margin(egui::Margin::symmetric(7.0, 2.0))
                                .show(ui, |ui| {
                                    ui.label(
                                        egui::RichText::new(&rel.tag)
                                            .font(bold_font(12.0))
                                            .color(theme::TEXT_DIM),
                                    );
                                });

                            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                                ui.spacing_mut().item_spacing.x = 8.0;

                                let later_resp = ui
                                    .add_enabled_ui(!installing, |ui| {
                                        theme::button(
                                            ui,
                                            None,
                                            crate::tr!("Позже", "Later"),
                                            egui::vec2(0.0, 30.0),
                                            Kind::Secondary,
                                        )
                                    })
                                    .inner;
                                if later_resp.clicked() && !installing {
                                    dismiss = true;
                                }

                                let gh_resp = theme::button(
                                    ui,
                                    None,
                                    crate::tr!("Открыть на GitHub", "Open on GitHub"),
                                    egui::vec2(0.0, 30.0),
                                    Kind::Secondary,
                                )
                                .on_hover_text(crate::trf!(
                                    "Установлена v{}",
                                    "Installed v{}",
                                    crate::update::CURRENT_VERSION
                                ));
                                if gh_resp.clicked() {
                                    open_release = true;
                                }

                                if rel.zip_url.is_some() && rel.sha256_url.is_some() {
                                    let auto_label = if installing {
                                        install_msg
                                            .unwrap_or_else(|| crate::tr!("Обновление...", "Updating...").to_string())
                                    } else {
                                        crate::tr!("Обновить и перезапустить", "Update and restart").to_string()
                                    };
                                    let auto_resp = ui
                                        .add_enabled_ui(!installing, |ui| {
                                            theme::button(
                                                ui,
                                                Some(Icon::Download),
                                                &auto_label,
                                                egui::vec2(0.0, 30.0),
                                                if installing { Kind::Secondary } else { Kind::Brand },
                                            )
                                        })
                                        .inner
                                        .on_hover_text(crate::trf!(
                                            "Скачать {} и автоматически перезапустить лаунчер",
                                            "Download {} and automatically restart the launcher",
                                            rel.tag
                                        ));
                                    if auto_resp.clicked() && !installing {
                                        start_auto_update = true;
                                    }
                                }
                            });
                        });
                    });
            });
        if open_release {
            crate::win::open_url(&rel.url);
        }
        if start_auto_update {
            if let (Some(zip_url), Some(sha256_url)) = (rel.zip_url, rel.sha256_url) {
                self.update_install_msg = Some(crate::tr!("Подготовка...", "Preparing...").to_string());
                self.update_install = Some(crate::update::spawn_install(ctx.clone(), zip_url, sha256_url));
            }
        }
        if dismiss {
            self.update_dismissed = true;
        }
    }

    fn poll_catalog_job(&mut self, ctx: &egui::Context) {
        let Some(rx) = &self.catalog_job else { return };
        let Ok(result) = rx.try_recv() else { return };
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

    /// Builds lightweight effect descriptors for worn skins (with chosen style & gems).
    fn fx_items_for(&self, skins: &[&catalog::Skin], hero: Option<&str>) -> Vec<crate::preview_fx::PreviewFxItem> {
        let profile = &self.profiles[self.active_index()];
        let mut out: Vec<crate::preview_fx::PreviewFxItem> = skins
            .iter()
            .map(|s| crate::preview_fx::PreviewFxItem {
                name: s.name.clone(),
                slot: s.slot.clone(),
                index: s.index,
                style: profile
                    .styles
                    .get(&s.id)
                    .or_else(|| profile.styles.get(&s.name))
                    .copied()
                    .unwrap_or(0),
                model: s.model.clone(),
                gem: profile
                    .gems
                    .get(&s.id)
                    .or_else(|| profile.gems.get(&s.name))
                    .cloned(),
                kinetics: profile
                    .kinetic_gems
                    .get(&s.id)
                    .or_else(|| profile.kinetic_gems.get(&s.name))
                    .cloned()
                    .unwrap_or_default(),
                ethereal: profile
                    .ethereal_gems
                    .get(&s.id)
                    .or_else(|| profile.ethereal_gems.get(&s.name))
                    .cloned(),
            })
            .collect();
        if let Some(h) = hero.filter(|h| !h.is_empty() && *h != NO_HERO) {
            let mut h_kin: Vec<u32> = Vec::new();
            for (k, ids) in &profile.kinetic_gems {
                if crate::gems::parse_hero_key(k).is_some_and(|(kh, _)| kh == h) {
                    for &id in ids {
                        if !h_kin.contains(&id) {
                            h_kin.push(id);
                        }
                    }
                }
            }
            if !h_kin.is_empty() {
                out.push(crate::preview_fx::PreviewFxItem {
                    name: String::new(),
                    slot: String::new(),
                    index: None,
                    style: 0,
                    model: None,
                    gem: None,
                    kinetics: h_kin,
                    ethereal: None,
                });
            }
            for (k, pick) in &profile.ethereal_gems {
                if let Some((kh, slot)) = crate::gems::parse_hero_key(k) {
                    if kh == h {
                        let mut pick = pick.clone();
                        if let Some(s) = slot {
                            if pick.target == config::EtherealTarget::Hero {
                                pick.target = config::EtherealTarget::Slot(s.to_string());
                            }
                        }
                        out.push(crate::preview_fx::PreviewFxItem {
                            name: String::new(),
                            slot: slot.unwrap_or("").to_string(),
                            index: None,
                            style: 0,
                            model: None,
                            gem: None,
                            kinetics: Vec::new(),
                            ethereal: Some(pick),
                        });
                    }
                }
            }
        }
        out
    }

    /// Resolves a request into a subject, its model list, and its worn items for effects.
    fn preview_plan(
        &self,
        req: &PreviewRequest,
    ) -> Result<(String, Subject, Vec<String>, Vec<crate::preview_fx::PreviewFxItem>), String> {
        let selected = self.selected_ids();
        let persona_items = &self.profiles[self.active_index()].persona_items;
        match req {
            PreviewRequest::Item(id) => {
                let skin = self
                    .catalog
                    .skins
                    .iter()
                    .find(|s| &s.id == id)
                    .ok_or_else(|| crate::trf!("Предмет {id} не найден в каталоге", "Item {id} is not in the catalog"))?;
                let persona = catalog::is_persona_slot(&skin.slot);
                let on_hero = skin.hero_names().into_iter().find_map(|h| {
                    self.catalog
                        .outfit_with_persona(h, persona, &selected, persona_items, Some(id))
                        .map(|models| {
                            let worn = self.catalog.outfit_skins_with_persona(h, persona, &selected, persona_items, Some(id));
                            let refs: Vec<&Skin> = worn.iter().collect();
                            (h.to_string(), models, self.fx_items_for(&refs, Some(h)))
                        })
                });
                Ok(match on_hero {
                    Some((hero, models, fx_items)) => (
                        format!("{hero} – {}", skin.name),
                        Subject::Hero {
                            hero,
                            persona,
                            forced: Some(id.clone()),
                        },
                        models,
                        fx_items,
                    ),
                    None => {
                        let model = skin
                            .model
                            .clone()
                            .ok_or_else(|| crate::trf!("У «{}» нет 3D-модели в схеме", "«{}» has no 3D model in the schema", skin.name))?;
                        let fx_items = self.fx_items_for(&[skin], None);
                        (skin.name.clone(), Subject::Item, vec![model], fx_items)
                    }
                })
            }
            PreviewRequest::Hero { hero, persona } => {
                let models = self
                    .catalog
                    .outfit_with_persona(hero, *persona, &selected, persona_items, None)
                    .ok_or_else(|| crate::trf!("Нет данных о модели героя {hero}: пересоберите каталог", "No hero model data for {hero}: rebuild the catalog"))?;
                let worn = self.catalog.outfit_skins_with_persona(hero, *persona, &selected, persona_items, None);
                let refs: Vec<&Skin> = worn.iter().collect();
                let fx_items = self.fx_items_for(&refs, Some(hero));
                let title = if *persona {
                    crate::trf!("{hero} – персона", "{hero} – persona")
                } else {
                    hero.clone()
                };
                Ok((
                    title,
                    Subject::Hero {
                        hero: hero.clone(),
                        persona: *persona,
                        forced: None,
                    },
                    models,
                    fx_items,
                ))
            }
        }
    }

    fn open_preview(
        &mut self,
        ctx: &egui::Context,
        gl: Option<&Arc<eframe::glow::Context>>,
        req: &PreviewRequest,
    ) {
        let (title, subject, models, fx_items) = match self.preview_plan(req) {
            Ok(plan) => plan,
            Err(e) => {
                self.set_status(StatusKind::Warn, e);
                return;
            }
        };
        let Some(game_dir) = vpk::game_dir_from_exe(&self.config.dota_path) else {
            self.set_status(StatusKind::Warn, crate::tr!("Не найдена установка Dota 2 (настройки → dota2.exe)", "Dota 2 installation not found (settings → dota2.exe)"));
            return;
        };
        if let Some(mut old) = self.preview.take() {
            old.destroy(gl);
        }
        self.preview = Some(Preview::new(
            ctx,
            title,
            subject,
            game_dir.join("pak01_dir.vpk"),
            models,
            fx_items,
        ));
    }

    /// Keeps an open hero preview in sync with the preset (items, styles, or gems changed).
    fn sync_preview(&mut self, ctx: &egui::Context, gl: Option<&Arc<eframe::glow::Context>>) {
        let Some(p) = &self.preview else { return };
        let Subject::Hero { hero, persona, forced } = &p.subject else {
            return;
        };
        let hero = hero.clone();
        let persona = *persona;
        let forced = forced.clone();
        let selected = self.selected_ids();
        let persona_items = &self.profiles[self.active_index()].persona_items;
        let Some(models) = self.catalog.outfit_with_persona(&hero, persona, &selected, persona_items, forced.as_deref()) else {
            return;
        };
        let worn = self.catalog.outfit_skins_with_persona(&hero, persona, &selected, persona_items, forced.as_deref());
        let refs: Vec<&Skin> = worn.iter().collect();
        let fx_items = self.fx_items_for(&refs, Some(&hero));
        if let Some(p) = &mut self.preview {
            if p.models != models || p.fx_items != fx_items {
                p.reload(ctx, gl, models, fx_items);
            }
        }
    }

    /// Resolve the outfit only when its inputs change, not on animation frames.
    fn sync_hero_preview(&mut self, ctx: &egui::Context, gl: Option<&Arc<eframe::glow::Context>>) {
        if self.view!=View::Heroes || self.hero_filter.is_empty() || self.hero_filter==NO_HERO {
            if let Some(mut old)=self.hero_preview.take() { old.destroy(gl); }
            self.hero_preview_input=None;
            self.hero_preview_error=None;
            return;
        }
        let profile=&self.profiles[self.active_index()];
        let unchanged=self.hero_preview_input.as_ref().is_some_and(|input|
            input.hero==self.hero_filter && input.persona==self.hero_persona
                && input.dota_path==self.config.dota_path && input.profile==*profile
                && input.catalog_size==self.catalog.skins.len());
        if unchanged { return; }
        let same_install=self.hero_preview_input.as_ref().is_some_and(|input|input.dota_path==self.config.dota_path);
        self.hero_preview_input=Some(HeroPreviewInput {
            hero:self.hero_filter.clone(),persona:self.hero_persona,dota_path:self.config.dota_path.clone(),
            profile:profile.clone(),catalog_size:self.catalog.skins.len(),
        });
        let plan=crate::vpk::game_dir_from_exe(&self.config.dota_path)
            .ok_or_else(||crate::tr!("Укажите путь к Dota 2 в настройках", "Set the Dota 2 path in Settings").to_string())
            .and_then(|dir|self.preview_plan(&PreviewRequest::Hero {hero:self.hero_filter.clone(),persona:self.hero_persona})
                .map(|plan|(dir.join("pak01_dir.vpk"),plan)));
        match plan {
            Ok((pak,(title,subject,models,fx_items))) => {
                self.hero_preview_error=None;
                if let Some(p)=&mut self.hero_preview {
                    if same_install && p.subject==subject {
                        if p.models!=models || p.fx_items!=fx_items { p.reload(ctx,gl,models,fx_items); }
                        return;
                    }
                }
                if let Some(mut old)=self.hero_preview.take() { old.destroy(gl); }
                self.hero_preview=Some(Preview::new(ctx,title,subject,pak,models,fx_items));
            }
            Err(message) => {
                if let Some(mut old)=self.hero_preview.take() { old.destroy(gl); }
                self.hero_preview_error=Some(message);
            }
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
        while let Ok(msg) = rx.try_recv() {
            match msg {
                job::Msg::Step(s) => latest = Some((StatusKind::Warn, s)),
                job::Msg::Done(Ok(s)) => {
                    latest = Some((StatusKind::Ok, s));
                    finished = true;
                    succeeded = true;
                }
                job::Msg::Done(Err(e)) => {
                    latest = Some((StatusKind::Error, e));
                    finished = true;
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

    fn confirm_dialog(&mut self, ctx: &egui::Context) {
        if !self.confirm_restart {
            return;
        }
        let mut close = ctx.input(|i| i.key_pressed(egui::Key::Escape));
        let mut go = false;
        theme::modal(ctx, "confirm_restart", 400.0, |ui| {
            dialog_title(ui, crate::tr!("Перезапустить Dota 2?", "Restart Dota 2?"));
            dialog_text(
                ui,
                crate::tr!("Не удалось узнать, идёт ли матч: Dota запущена без параметра \
                 -gamestateintegration (лаунчер добавляет его сам, когда запускает игру).", "Could not tell whether a match is on: Dota was started without -gamestateintegration (the launcher adds it itself when it starts the game)."),
                theme::TEXT_DIM,
            );
            dialog_text(ui, crate::tr!("Перезапускайте только из главного меню.", "Restart only from the main menu."), theme::ACCENT_HI);
            ui.add_space(14.0);
            dialog_buttons(ui, |ui| {
                if theme::button(ui, None, crate::tr!("Я в меню, перезапустить", "I am in the menu, restart"), egui::Vec2::ZERO, Kind::Primary).clicked() {
                    go = true;
                }
                if theme::button(ui, None, crate::tr!("Отмена", "Cancel"), egui::Vec2::ZERO, Kind::Secondary).clicked() {
                    close = true;
                }
            });
        });
        if go {
            self.confirm_restart = false;
            self.start_job(ctx, true);
        } else if close {
            self.confirm_restart = false;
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

    fn revert_dialog(&mut self, ctx: &egui::Context) {
        if !self.confirm_revert {
            return;
        }
        let mut close = ctx.input(|i| i.key_pressed(egui::Key::Escape));
        let mut go = false;
        theme::modal(ctx, "confirm_revert", 420.0, |ui| {
            dialog_title(ui, crate::tr!("Откатить все изменения?", "Revert everything?"));
            dialog_text(
                ui,
                crate::tr!(
                    "Лаунчер уберёт всё, что менял в игре: подмены моделей и эффектов (в памяти и файлами), \
                     таблицу предметов для пустых слотов и её строки в gameinfo и dota.signatures, \
                     свои строки в autoexec.cfg и конфиг GSI.",
                    "The launcher takes back everything it changed in the game: model and effect swaps (in memory \
                     and as files), the item table for empty slots with its gameinfo and dota.signatures lines, \
                     its autoexec.cfg lines and the GSI config."
                ),
                theme::TEXT_DIM,
            );
            dialog_text(ui, crate::tr!("Пресеты и настройки лаунчера останутся.", "Presets and launcher settings stay."), theme::TEXT_FAINT);
            ui.add_space(14.0);
            dialog_buttons(ui, |ui| {
                if theme::button(ui, Some(Icon::Revert), crate::tr!("Откатить", "Revert"), egui::Vec2::ZERO, Kind::Danger).clicked() {
                    go = true;
                }
                if theme::button(ui, None, crate::tr!("Отмена", "Cancel"), egui::Vec2::ZERO, Kind::Secondary).clicked() {
                    close = true;
                }
            });
        });
        if go {
            self.confirm_revert = false;
            self.revert_all();
        } else if close {
            self.confirm_revert = false;
        }
    }

    fn preset_dialogs(&mut self, ctx: &egui::Context) {
        // ---- rename preset modal
        if let Some((idx, mut draft, need_focus)) = self.rename_preset.take() {
            if idx < self.profiles.len() {
                let mut cancel = ctx.input(|i| i.key_pressed(egui::Key::Escape));
                let mut save = false;
                theme::modal(ctx, "rename_preset", 380.0, |ui| {
                    dialog_title(ui, crate::tr!("Переименовать пресет", "Rename preset"));
                    ui.add_space(4.0);
                    let w = ui.available_width();
                    let resp = theme::input(
                        ui,
                        &mut draft,
                        crate::tr!("Название пресета", "Preset name"),
                        w,
                        None,
                        true,
                    );
                    if need_focus {
                        resp.request_focus();
                    }
                    if resp.has_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter)) {
                        save = true;
                    }
                    ui.add_space(14.0);
                    dialog_buttons(ui, |ui| {
                        if theme::button(ui, None, crate::tr!("Сохранить", "Save"), egui::Vec2::ZERO, Kind::Primary).clicked() {
                            save = true;
                        }
                        if theme::button(ui, None, crate::tr!("Отмена", "Cancel"), egui::Vec2::ZERO, Kind::Secondary).clicked() {
                            cancel = true;
                        }
                    });
                });
                if save {
                    let trimmed = draft.trim();
                    if !trimmed.is_empty() {
                        self.profiles[idx].name = trimmed.to_string();
                        self.profiles_dirty = true;
                    }
                } else if !cancel {
                    self.rename_preset = Some((idx, draft, false));
                }
            }
        }

        // ---- confirm clear preset modal
        if let Some(idx) = self.confirm_clear_preset {
            if idx >= self.profiles.len() {
                self.confirm_clear_preset = None;
            } else {
                let name = self.profiles[idx].name.clone();
                let count = self.profiles[idx].skins.len();
                let mut close = ctx.input(|i| i.key_pressed(egui::Key::Escape));
                let mut go = false;
                theme::modal(ctx, "confirm_clear_preset", 400.0, |ui| {
                    dialog_title(ui, crate::tr!("Очистить пресет?", "Clear preset?"));
                    dialog_text(
                        ui,
                        &crate::trf!(
                            "Из пресета «{name}» будут сняты все выбранные предметы ({count}), стили, гемы и эффекты способностей.",
                            "All selected items ({count}), styles, gems and ability effects will be removed from preset “{name}”."
                        ),
                        theme::TEXT_DIM,
                    );
                    ui.add_space(14.0);
                    dialog_buttons(ui, |ui| {
                        if theme::button(ui, Some(Icon::Delete), crate::tr!("Очистить", "Clear"), egui::Vec2::ZERO, Kind::Danger).clicked() {
                            go = true;
                        }
                        if theme::button(ui, None, crate::tr!("Отмена", "Cancel"), egui::Vec2::ZERO, Kind::Secondary).clicked() {
                            close = true;
                        }
                    });
                });
                if go {
                    self.profiles[idx].skins.clear();
                    self.profiles[idx].styles.clear();
                    self.profiles[idx].gems.clear();
                    self.profiles[idx].ability_effects.clear();
                    if idx == self.active_index() {
                        self.only_selected = false;
                        self.heroes_only_equipped = false;
                    }
                    self.profiles_dirty = true;
                    self.set_status(
                        StatusKind::Ok,
                        crate::trf!("Пресет «{name}» очищен", "Preset “{name}” cleared"),
                    );
                    self.confirm_clear_preset = None;
                } else if close {
                    self.confirm_clear_preset = None;
                }
            }
        }

        // ---- confirm delete preset modal
        if let Some(idx) = self.confirm_delete_preset {
            if idx >= self.profiles.len() || self.profiles.len() <= 1 {
                self.confirm_delete_preset = None;
            } else {
                let name = self.profiles[idx].name.clone();
                let count = self.profiles[idx].skins.len();
                let mut close = ctx.input(|i| i.key_pressed(egui::Key::Escape));
                let mut go = false;
                theme::modal(ctx, "confirm_delete_preset", 400.0, |ui| {
                    dialog_title(ui, crate::tr!("Удалить пресет?", "Delete preset?"));
                    dialog_text(
                        ui,
                        &crate::trf!(
                            "Пресет «{name}» (предметов: {count}) будет удалён без возможности восстановления.",
                            "Preset “{name}” ({count} items) will be permanently deleted."
                        ),
                        theme::TEXT_DIM,
                    );
                    ui.add_space(14.0);
                    dialog_buttons(ui, |ui| {
                        if theme::button(ui, Some(Icon::Delete), crate::tr!("Удалить", "Delete"), egui::Vec2::ZERO, Kind::Danger).clicked() {
                            go = true;
                        }
                        if theme::button(ui, None, crate::tr!("Отмена", "Cancel"), egui::Vec2::ZERO, Kind::Secondary).clicked() {
                            close = true;
                        }
                    });
                });
                if go {
                    self.profiles.remove(idx);
                    let next = if self.active > idx {
                        self.active - 1
                    } else {
                        self.active.min(self.profiles.len().saturating_sub(1))
                    };
                    self.set_active(next);
                    self.profiles_dirty = true;
                    self.set_status(
                        StatusKind::Ok,
                        crate::trf!("Пресет «{name}» удалён", "Preset “{name}” deleted"),
                    );
                    self.confirm_delete_preset = None;
                } else if close {
                    self.confirm_delete_preset = None;
                }
            }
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

    fn profiles_section(&mut self, ui: &mut egui::Ui, full_w: f32) {
        ui.horizontal(|ui| {
            ui.add_space(12.0);
            theme::caption(ui, crate::tr!("Пресеты", "Presets"));
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                ui.spacing_mut().item_spacing.x = 0.0;
                if theme::icon_button_ex(ui, Icon::Add, 26.0, theme::TEXT_FAINT, crate::tr!("Новый пресет", "New preset")).clicked() {
                    let name = crate::trf!("Пресет {}", "Preset {}", self.profiles.len() + 1);
                    self.profiles.push(Profile {
                        name,
                        ..Default::default()
                    });
                    self.set_active(self.profiles.len().saturating_sub(1));
                    self.profiles_dirty = true;
                }
            });
        });
        ui.add_space(4.0);

        let can_delete = self.profiles.len() > 1;
        let mut activate: Option<usize> = None;
        let mut action: Option<(usize, PresetMenuAction)> = None;
        for (i, profile) in self.profiles.iter().enumerate() {
            let (clicked, menu_act) = profile_row(
                ui,
                full_w,
                i,
                &profile.name,
                profile.skins.len(),
                i == self.active,
                can_delete,
            );
            if clicked {
                activate = Some(i);
            }
            if let Some(act) = menu_act {
                action = Some((i, act));
            }
        }
        if let Some(i) = activate {
            self.set_active(i);
        }
        if let Some((idx, act)) = action {
            match act {
                PresetMenuAction::Rename => {
                    if let Some(p) = self.profiles.get(idx) {
                        self.rename_preset = Some((idx, p.name.clone(), true));
                    }
                }
                PresetMenuAction::Duplicate => self.duplicate_preset(idx),
                PresetMenuAction::ExportFile => self.export_preset_file(idx),
                PresetMenuAction::ImportFile => self.import_preset_file(),
                PresetMenuAction::CopyClipboard => self.copy_preset_clipboard(ui.ctx(), idx),
                PresetMenuAction::PasteClipboard => self.paste_preset_clipboard(),
                PresetMenuAction::Clear => self.confirm_clear_preset = Some(idx),
                PresetMenuAction::Delete => self.confirm_delete_preset = Some(idx),
            }
        }
    }

    fn duplicate_preset(&mut self, idx: usize) {
        let Some(src) = self.profiles.get(idx).cloned() else { return };
        let mut copy = src;
        copy.name = crate::trf!("{} (копия)", "{} (copy)", copy.name);
        let name = copy.name.clone();
        self.profiles.push(copy);
        self.set_active(self.profiles.len().saturating_sub(1));
        self.profiles_dirty = true;
        self.set_status(
            StatusKind::Ok,
            crate::trf!("Создана копия пресета: «{name}»", "Preset duplicated: “{name}”"),
        );
    }

    fn export_preset_file(&mut self, idx: usize) {
        let Some(profile) = self.profiles.get(idx) else { return };
        let safe_name: String = profile
            .name
            .chars()
            .map(|c| if c.is_alphanumeric() || c == '-' || c == '_' || c == ' ' { c } else { '_' })
            .collect();
        let file_name = format!("{}.json", if safe_name.trim().is_empty() { "preset" } else { safe_name.trim() });
        let Some(path) = rfd::FileDialog::new()
            .add_filter("Preset JSON", &["json"])
            .set_file_name(&file_name)
            .save_file()
        else {
            return;
        };
        match serde_json::to_string_pretty(profile).map_err(|e| e.to_string()).and_then(|s| std::fs::write(&path, s).map_err(|e| e.to_string())) {
            Ok(()) => self.set_status(StatusKind::Ok, crate::trf!("Пресет сохранён: {}", "Preset saved: {}", path.display())),
            Err(e) => self.set_status(StatusKind::Error, crate::trf!("Не удалось сохранить пресет: {e}", "Could not save preset: {e}")),
        }
    }

    fn import_preset_json(&mut self, raw: &str) {
        let trimmed = raw.trim();
        let imported: Vec<Profile> = if let Ok(one) = serde_json::from_str::<Profile>(trimmed) {
            vec![one]
        } else if let Ok(many) = serde_json::from_str::<Vec<Profile>>(trimmed) {
            many
        } else {
            self.set_status(StatusKind::Error, crate::tr!("Неверный формат пресета (ожидается JSON)", "Invalid preset format (JSON expected)"));
            return;
        };
        if imported.is_empty() {
            self.set_status(StatusKind::Warn, crate::tr!("Файл пресета пуст", "Preset file is empty"));
            return;
        }
        let added = imported.len();
        for mut p in imported {
            if p.name.trim().is_empty() {
                p.name = crate::trf!("Импорт {}", "Imported {}", self.profiles.len() + 1);
            }
            self.profiles.push(p);
        }
        self.set_active(self.profiles.len().saturating_sub(1));
        self.profiles_dirty = true;
        self.set_status(
            StatusKind::Ok,
            crate::trf!(
                "Импортировано пресетов: {added} ({})",
                "Imported presets: {added} ({})",
                self.profiles[self.active_index()].name
            ),
        );
    }

    fn import_preset_file(&mut self) {
        let Some(path) = rfd::FileDialog::new()
            .add_filter("Preset JSON", &["json"])
            .pick_file()
        else {
            return;
        };
        match std::fs::read_to_string(&path) {
            Ok(raw) => self.import_preset_json(&raw),
            Err(e) => self.set_status(StatusKind::Error, crate::trf!("Не удалось прочитать файл: {e}", "Could not read file: {e}")),
        }
    }

    fn copy_preset_clipboard(&mut self, ctx: &egui::Context, idx: usize) {
        let Some(profile) = self.profiles.get(idx) else { return };
        match serde_json::to_string(profile) {
            Ok(json) => {
                ctx.copy_text(json);
                self.set_status(StatusKind::Ok, crate::tr!("Пресет скопирован в буфер обмена", "Preset copied to clipboard"));
            }
            Err(e) => self.set_status(StatusKind::Error, e.to_string()),
        }
    }

    fn paste_preset_clipboard(&mut self) {
        match crate::win::clipboard_text() {
            Some(text) if !text.trim().is_empty() => self.import_preset_json(&text),
            _ => self.set_status(StatusKind::Warn, crate::tr!("Буфер обмена пуст", "Clipboard is empty")),
        }
    }

    fn build_diagnostic_report(&self) -> String {
        let app_dir = config::app_dir();
        let tail = |name: &str, lines: usize| -> String {
            let Ok(raw) = std::fs::read_to_string(app_dir.join(name)) else {
                return String::from("(missing)");
            };
            let all: Vec<&str> = raw.lines().collect();
            let start = all.len().saturating_sub(lines);
            all[start..].join("\n")
        };
        let profile = &self.profiles[self.active_index()];
        format!(
            "Dota Skins Launcher v{}\n\
             Mode: {}\n\
             Dota path valid: {}\n\
             changer.dll found: {}\n\
             Resource reader: native\n\
             Catalog items: {} (build: {})\n\
             Active preset items: {}, styles: {}, gems: {}, ability_fx: {}\n\
             \n--- model_swap.log (last 25) ---\n{}\n\
             \n--- launcher.log (last 25) ---\n{}\n",
            crate::update::CURRENT_VERSION,
            if self.config.memory_swap { "memory" } else { "files" },
            std::path::Path::new(&self.config.dota_path).is_file(),
            crate::inject::find_dll().is_some(),
            self.catalog.skins.len(),
            self.config.catalog_build,
            profile.skins.len(),
            profile.styles.len(),
            profile.gems.len(),
            profile.ability_effects.len(),
            tail("model_swap.log", 25),
            tail("launcher.log", 25),
        )
    }

    // ------------------------------------------------------------ settings page

    fn settings_central(&mut self, ctx: &egui::Context) {
        let mut revert = false;
        let mut reload = false;
        let mut save = false;
        let mut remount = false;
        let mut browse_dota = false;
        let mut browse_mod_dir = false;
        self.refresh_fs_probes();
        let dota_valid = self.cached_dota_valid;
        let dll_found = self.cached_dll_found;
        let catalog_len = self.catalog.skins.len();
        let active_items = self.profiles[self.active_index()].skins.len();

        egui::CentralPanel::default().frame(page_frame()).show(ctx, |ui| {
            egui::ScrollArea::vertical().id_salt("settings_page").auto_shrink([false, false]).show(ui, |ui| {
                let col_w = ui.available_width().min(780.0);
                let side_pad = ((ui.available_width() - col_w) * 0.5).max(0.0);
                ui.horizontal(|ui| {
                    ui.add_space(side_pad);
                    ui.vertical(|ui| {
                        ui.set_width(col_w);
                        ui.add_space(4.0);

                        theme::section_ex(
                            ui,
                            Some(Icon::Play),
                            crate::tr!("Игра", "Game"),
                            crate::tr!("Где установлена Dota 2 и с какими параметрами её запускать", "Where Dota 2 is installed and what to start it with"),
                            |ui| {
                                ui.horizontal(|ui| {
                                    field_label(ui, "dota2.exe");
                                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                                        if dota_valid {
                                            theme::badge(ui, crate::tr!("Найдена", "Found"), theme::EQUIPPED, true);
                                        } else {
                                            theme::badge(ui, crate::tr!("Не найдена", "Not found"), theme::WARN, true);
                                        }
                                    });
                                });
                                ui.horizontal(|ui| {
                                    let w = (ui.available_width() - 134.0).max(160.0);
                                    let edit = theme::input(ui, &mut self.config.dota_path, r"C:\...\dota2.exe", w, None, false);
                                    if edit.lost_focus() {
                                        reload = true; // icons come from this install
                                        save = true;
                                    }
                                    if theme::button(ui, Some(Icon::Folder), "", egui::vec2(theme::CONTROL_H, 0.0), Kind::Secondary)
                                        .on_hover_text(crate::tr!("Выбрать файл dota2.exe…", "Browse for dota2.exe…"))
                                        .clicked()
                                    {
                                        browse_dota = true;
                                    }
                                    if theme::button(ui, Some(Icon::Search), crate::tr!("Найти", "Find"), egui::vec2(84.0, 0.0), Kind::Secondary).clicked() {
                                        match config::detect_dota() {
                                            Some(path) => {
                                                self.config.dota_path = path.to_string_lossy().to_string();
                                                reload = true;
                                                save = true;
                                            }
                                            None => self.set_status(
                                                StatusKind::Warn,
                                                crate::tr!("Библиотека Steam с Dota 2 не найдена.", "Steam library with Dota 2 not found."),
                                            ),
                                        }
                                    }
                                });
                                ui.add_space(2.0);
                                field_label(ui, crate::tr!("Параметры запуска", "Launch options"));
                                let w = ui.available_width();
                                if theme::input(ui, &mut self.config.launch_args, "-novid", w, None, false).lost_focus() {
                                    save = true;
                                }
                            },
                        );
                        ui.add_space(12.0);

                        theme::section_ex(
                            ui,
                            Some(Icon::Bolt),
                            crate::tr!("Режим подмены", "Swap mode"),
                            crate::tr!("Как лаунчер показывает предметы в игре", "How the launcher puts the items into the game"),
                            |ui| {
                                let card_w = ((ui.available_width() - 10.0) / 2.0).max(180.0);
                                ui.horizontal(|ui| {
                                    ui.spacing_mut().item_spacing.x = 10.0;
                                    if swap_mode_card(
                                        ui,
                                        card_w,
                                        Icon::Bolt,
                                        crate::tr!("Подмена в памяти (DLL)", "Memory mode (DLL)"),
                                        crate::tr!(
                                            "Мгновенный выбор в игре кнопкой «ВЫБРАТЬ», файлы игры не меняются",
                                            "Instant in-game «SELECT» equipping, game files stay untouched"
                                        ),
                                        self.config.memory_swap,
                                    )
                                    .clicked()
                                        && !self.config.memory_swap
                                    {
                                        self.config.memory_swap = true;
                                        save = true;
                                    }
                                    if swap_mode_card(
                                        ui,
                                        card_w,
                                        Icon::Folder,
                                        crate::tr!("Файловый режим (VPK)", "File mode (VPK)"),
                                        crate::tr!(
                                            "Без DLL: папка оверрайдов и gameinfo.gi, работают свои файлы",
                                            "No DLL: overrides folder via gameinfo.gi, supports custom files"
                                        ),
                                        !self.config.memory_swap,
                                    )
                                    .clicked()
                                        && self.config.memory_swap
                                    {
                                        self.config.memory_swap = false;
                                        save = true;
                                    }
                                });
                                ui.add_space(8.0);
                                if self.config.memory_swap {
                                    let (text, color) = if dll_found {
                                        (
                                            crate::tr!("changer.dll найдена — Dota запускается кнопкой лаунчера", "changer.dll found — Dota is started by the launcher button"),
                                            theme::EQUIPPED,
                                        )
                                    } else {
                                        (
                                            crate::tr!("changer.dll не найдена рядом с лаунчером", "changer.dll not found next to the launcher"),
                                            theme::DANGER,
                                        )
                                    };
                                    status_line(ui, text, color).on_hover_text(
                                        crate::tr!("Файлы игры не трогаются: лаунчер сам запускает Dota и внедряет changer.dll, \
                                         которая подменяет модели при загрузке. Свои файлы в этом режиме не применяются. \
                                         Внедрение DLL в dota2.exe может привести к VAC-бану.", "Game files are not touched: the launcher starts Dota itself and injects changer.dll, which swaps models as they load. Own files do not apply in this mode. Injecting a DLL into dota2.exe can lead to a VAC ban."),
                                    );
                                    ui.label(
                                        egui::RichText::new(
                                            crate::tr!("В игре: кнопка «ВЫБРАТЬ» у любого предмета или сета в Dota — надеть его", "In game: the «SELECT» button on any item or set in Dota equips it"),
                                        )
                                        .size(12.0)
                                        .color(theme::TEXT_FAINT),
                                    )
                                    .on_hover_text(
                                        crate::tr!("Пока открыт лаунчер. Предмет кладётся в активный пресет вместо предмета того же слота.", "While the launcher is open. The item goes into the active preset in place of the item of the same slot."),
                                    );
                                } else {
                                    field_label(ui, crate::tr!("Папка оверрайдов", "Overrides folder"));
                                    ui.horizontal(|ui| {
                                        let w = (ui.available_width() - theme::CONTROL_H - 8.0).max(160.0);
                                        if theme::input(ui, &mut self.config.mod_dir, crate::tr!("пусто = <dota>\\game\\dota_skins", "empty = <dota>\\game\\dota_skins"), w, None, false)
                                            .lost_focus()
                                        {
                                            remount = true;
                                        }
                                        if theme::button(ui, Some(Icon::Folder), "", egui::vec2(theme::CONTROL_H, 0.0), Kind::Secondary)
                                            .on_hover_text(crate::tr!("Выбрать папку оверрайдов…", "Choose overrides folder…"))
                                            .clicked()
                                        {
                                            browse_mod_dir = true;
                                        }
                                    });
                                    ui.add_space(4.0);
                                    if theme::toggle(ui, &mut self.config.pack_vpk, crate::tr!("Собирать в pak01_dir.vpk", "Pack into pak01_dir.vpk"))
                                        .on_hover_text(crate::tr!("Иначе файлы копируются в папку оверрайдов как есть", "Otherwise files are copied into the overrides folder as they are"))
                                        .changed()
                                    {
                                        save = true;
                                    }
                                }
                            },
                        );
                        ui.add_space(12.0);

                        theme::section_ex(
                            ui,
                            Some(Icon::Settings),
                            crate::tr!("Интерфейс", "Interface"),
                            crate::tr!("Язык приложения и поведение окна", "Application language and window behavior"),
                            |ui| {
                                field_label(ui, crate::tr!("Язык", "Language"));
                                // auto (as in Windows) / Russian / English
                                let lang_label = |code: &str| match code {
                                    "ru" => "Русский",
                                    "en" => "English",
                                    _ => crate::tr!("Авто (как в Windows)", "Auto (as Windows)"),
                                };
                                let mut lang = self.config.language.clone();
                                theme::combo(ui, "ui_language", lang_label(&lang), 280.0, |ui| {
                                    for code in ["", "ru", "en"] {
                                        ui.selectable_value(&mut lang, code.to_string(), lang_label(code));
                                    }
                                });
                                if lang != self.config.language {
                                    self.config.language = lang;
                                    crate::i18n::set(&self.config.language);
                                    save = true;
                                    ui.ctx().request_repaint();
                                }
                                ui.add_space(10.0);
                                if theme::toggle(
                                    ui,
                                    &mut self.config.minimize_to_tray_on_launch,
                                    crate::tr!("Сворачивать в трей при запуске игры", "Minimize to tray when launching the game"),
                                )
                                .on_hover_text(crate::tr!(
                                    "После запуска Dota 2 окно лаунчера скроется в системный трей; развернуть можно кликом по иконке в трее",
                                    "Hides the launcher window into the system tray after starting Dota 2; click the tray icon to restore it"
                                ))
                                .changed()
                                {
                                    save = true;
                                }
                            },
                        );
                        ui.add_space(12.0);

                        theme::section_ex(
                            ui,
                            Some(Icon::Info),
                            crate::tr!("Диагностика и система", "Diagnostics & System"),
                            crate::tr!("Состояние каталога и логи для поиска ошибок", "Catalog status and logs for troubleshooting"),
                            |ui| {
                                ui.horizontal_wrapped(|ui| {
                                    ui.spacing_mut().item_spacing.x = 6.0;
                                    theme::badge(ui, &format!("v{}", crate::update::CURRENT_VERSION), theme::TEXT_DIM, false);
                                    theme::badge(ui, &crate::trf!("Предметов: {catalog_len}", "Items: {catalog_len}"), theme::TEXT_DIM, false);
                                    theme::badge(ui, &crate::trf!("В пресете: {active_items}", "In preset: {active_items}"), theme::EQUIPPED, active_items > 0);
                                });
                                ui.add_space(8.0);
                                ui.horizontal(|ui| {
                                    ui.spacing_mut().item_spacing.x = 8.0;
                                    if theme::button(ui, Some(Icon::Folder), crate::tr!("Открыть папку логов", "Open logs folder"), egui::Vec2::ZERO, Kind::Secondary)
                                        .clicked()
                                    {
                                        crate::win::open_folder(&config::app_dir());
                                    }
                                    if theme::button(ui, Some(Icon::Copy), crate::tr!("Скопировать отчёт", "Copy report"), egui::Vec2::ZERO, Kind::Secondary)
                                        .on_hover_text(crate::tr!("Скопировать краткую сводку и последние строки логов в буфер обмена", "Copy a concise summary and recent log lines to the clipboard"))
                                        .clicked()
                                    {
                                        let report = self.build_diagnostic_report();
                                        ui.ctx().copy_text(report);
                                        self.set_status(StatusKind::Ok, crate::tr!("Диагностический отчёт скопирован в буфер обмена", "Diagnostic report copied to clipboard"));
                                    }
                                });
                            },
                        );
                        ui.add_space(12.0);

                        theme::section_ex(
                            ui,
                            Some(Icon::Revert),
                            crate::tr!("Сброс", "Reset"),
                            crate::tr!("Вернуть файлы игры в исходный вид. Пресеты и настройки лаунчера останутся.", "Put the game files back as Steam shipped them. Presets and launcher settings stay."),
                            |ui| {
                                if theme::button(ui, Some(Icon::Revert), crate::tr!("Откатить все изменения", "Revert everything"), egui::Vec2::ZERO, Kind::Danger).clicked() {
                                    revert = true;
                                }
                            },
                        );
                        ui.add_space(20.0);
                    });
                });
            });
        });

        if browse_dota {
            if let Some(path) = rfd::FileDialog::new()
                .set_title(crate::tr!("Укажите dota2.exe", "Select dota2.exe"))
                .add_filter("dota2.exe", &["exe"])
                .pick_file()
            {
                self.config.dota_path = path.to_string_lossy().to_string();
                reload = true;
                save = true;
            }
        }
        if browse_mod_dir {
            if let Some(dir) = rfd::FileDialog::new()
                .set_title(crate::tr!("Папка оверрайдов", "Overrides folder"))
                .pick_folder()
            {
                self.config.mod_dir = dir.to_string_lossy().to_string();
                remount = true;
            }
        }
        if remount {
            // a new overrides folder is mounted in place of the old one
            self.save_all();
        } else if save {
            let _ = config::save_config(&self.config);
        }
        if reload {
            self.reload_catalog(ctx);
        }
        if revert {
            self.confirm_revert = true;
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
        let _ = config::save_profiles(&self.profiles);
        let _ = config::save_config(&self.config);
    }

    fn clear_color(&self, _visuals: &egui::Visuals) -> [f32; 4] {
        theme::BG_DEEP.to_normalized_gamma_f32()
    }
}

// ---------------------------------------------------------------- pieces

/// Filter dropdown; empty `value` means "all".
fn combo(
    ui: &mut egui::Ui,
    id: &str,
    all_label: &str,
    width: f32,
    value: &mut String,
    options: &[String],
    label: impl Fn(&str) -> String,
) {
    let shown = if value.is_empty() {
        all_label.to_string()
    } else {
        label(value)
    };
    theme::combo(ui, id, shown, width, |ui| {
        ui.selectable_value(value, String::new(), all_label);
        for opt in options {
            ui.selectable_value(value, opt.clone(), label(opt));
        }
    });
}

/// Frame of a page on the content panel: inside the panel, with its padding.
fn page_frame() -> egui::Frame {
    egui::Frame::none()
        .outer_margin(egui::Margin { left: 0.0, right: PANEL_GAP, top: 0.0, bottom: 0.0 })
        .inner_margin(egui::Margin { left: 20.0, right: 12.0, top: 16.0, bottom: 0.0 })
}

/// A coloured dot and a line of text after it.
fn status_line(ui: &mut egui::Ui, text: &str, color: Color32) -> egui::Response {
    ui.horizontal(|ui| {
        let (d, _) = ui.allocate_exact_size(egui::vec2(12.0, 16.0), Sense::hover());
        ui.painter().circle_filled(d.center(), 3.5, color);
        ui.label(egui::RichText::new(text).size(12.5).color(theme::TEXT_DIM));
    })
    .response
}

fn dialog_title(ui: &mut egui::Ui, text: &str) {
    ui.label(egui::RichText::new(text).font(bold_font(17.0)).color(theme::TEXT));
    ui.add_space(4.0);
}

fn dialog_text(ui: &mut egui::Ui, text: &str, color: Color32) {
    ui.label(egui::RichText::new(text).size(13.0).color(color));
}

/// A dialog's row of buttons, right-aligned (the first one added is rightmost).
fn dialog_buttons(ui: &mut egui::Ui, add: impl FnOnce(&mut egui::Ui)) {
    let size = egui::vec2(ui.available_width(), theme::CONTROL_H);
    ui.allocate_ui_with_layout(size, egui::Layout::right_to_left(egui::Align::Center), add);
}

/// The empty result of a search or filter.
fn nothing_found(ui: &mut egui::Ui, hint: &str) {
    ui.add_space(70.0);
    ui.vertical_centered(|ui| {
        let (r, _) = ui.allocate_exact_size(egui::vec2(48.0, 48.0), Sense::hover());
        ui.painter().rect_filled(r, Rounding::same(theme::R_LG), theme::SURFACE);
        theme::paint_icon(ui.painter(), r.center(), Icon::Search, 20.0, theme::TEXT_FAINT);
        ui.add_space(8.0);
        ui.label(
            egui::RichText::new(crate::tr!("Ничего не найдено", "Nothing found"))
                .font(bold_font(15.0))
                .color(theme::TEXT),
        );
        ui.label(egui::RichText::new(hint).size(12.5).color(theme::TEXT_FAINT));
    });
}

fn brand(ui: &mut egui::Ui) {
    ui.horizontal(|ui| {
        ui.add_space(6.0);
        brand_mark(ui, 32.0);
        ui.add_space(2.0);
        ui.vertical(|ui| {
            ui.spacing_mut().item_spacing.y = 0.0;
            // manual letter spacing: extra_letter_spacing with Segoe UI splits the pair «DO»
            spaced_label(ui, "DOTA SKINS", bold_font(14.5), theme::TEXT, 1.4);
            ui.label(
                egui::RichText::new(crate::tr!("лаунчер косметики", "cosmetics launcher"))
                    .size(11.5)
                    .color(theme::TEXT_FAINT),
            );
        });
    });
}

/// The launcher icon, `size` points square.
fn brand_mark(ui: &mut egui::Ui, size: f32) {
    let (rect, _) = ui.allocate_exact_size(egui::vec2(size, size), Sense::hover());
    // the launcher icon (res/icon.png), scaled once to the screen's pixel size
    let ppp = ui.ctx().pixels_per_point();
    let id = egui::Id::new("brand_icon");
    let tex = ui.ctx().data(|d| d.get_temp::<egui::TextureHandle>(id)).unwrap_or_else(|| {
        let px = (size * ppp).round().max(1.0) as u32;
        let img = image::load_from_memory(include_bytes!("../res/icon.png"))
            .map(|i| i.resize_exact(px, px, image::imageops::FilterType::Lanczos3).into_rgba8())
            .unwrap_or_default();
        let size = [img.width() as usize, img.height() as usize];
        let color = egui::ColorImage::from_rgba_unmultiplied(size, img.as_raw());
        let tex = ui.ctx().load_texture("brand_icon", color, egui::TextureOptions::LINEAR);
        ui.ctx().data_mut(|d| d.insert_temp(id, tex.clone()));
        tex
    });
    egui::Image::new(egui::load::SizedTexture::new(tex.id(), rect.size()))
        .rounding(Rounding::same(size * 0.25))
        .paint_at(ui, rect);
}

/// Text with even letter spacing: each glyph laid out on its own and placed by
/// its own width, so no kerning pair can open a gap.
/// Bold face read directly for exact outline metrics (egui only exposes pixel-rounded,
/// padded glyph boxes, which makes optical spacing uneven by up to a pixel).
fn bold_outlines() -> Option<&'static ab_glyph::FontArc> {
    static FONT: std::sync::OnceLock<Option<ab_glyph::FontArc>> = std::sync::OnceLock::new();
    FONT.get_or_init(|| {
        // the same face the "bold" family uses
        theme::SEMIBOLD_FILES.iter().find_map(|name| {
            let bytes = std::fs::read(format!(r"C:\Windows\Fonts\{name}")).ok()?;
            ab_glyph::FontArc::try_from_vec(bytes).ok()
        })
    })
    .as_ref()
}

fn spaced_label(ui: &mut egui::Ui, text: &str, font: egui::FontId, color: Color32, spacing: f32) {
    use ab_glyph::Font as _;
    // Optical spacing: an even gap between the exact glyph outlines (from the font file)
    // plus the pair's kerning; the font's advance is not used: with it Segoe UI Bold's «D» drifts apart.
    struct G {
        galley: std::sync::Arc<egui::Galley>,
        id: Option<ab_glyph::GlyphId>,
        ink: Option<(f32, f32)>, // left/right edge of the outline from the glyph's origin, pt
        advance: f32,
    }
    let outlines = bold_outlines();
    let glyphs: Vec<G> = text
        .chars()
        .map(|c| {
            let galley = ui.fonts(|f| f.layout_no_wrap(c.to_string(), font.clone(), color));
            let first = galley.rows.first().and_then(|r| r.glyphs.first()).cloned();
            let advance = first.as_ref().map_or(galley.size().x, |g| g.advance_width);
            let id = outlines.map(|f| f.glyph_id(c));
            let exact = outlines.zip(id).and_then(|(f, id)| {
                let units = f.h_advance_unscaled(id);
                let b = f.outline(id)?.bounds;
                (units > 0.0).then(|| {
                    let k = advance / units;
                    (b.min.x * k, b.max.x * k)
                })
            });
            let ink = exact.or_else(|| {
                first
                    .filter(|g| g.uv_rect.size.x > 0.0)
                    .map(|g| (g.pos.x + g.uv_rect.offset.x, g.pos.x + g.uv_rect.offset.x + g.uv_rect.size.x))
            });
            G { galley, id, ink, advance }
        })
        .collect();
    // kerning of a pair in pt (negative for «TA», «AV»…)
    let kern = |a: &G, b: &G| -> f32 {
        match (outlines, a.id, b.id) {
            (Some(f), Some(x), Some(y)) if a.ink.is_some() && b.ink.is_some() => {
                let units = f.h_advance_unscaled(x);
                if units > 0.0 { f.kern_unscaled(x, y) * a.advance / units } else { 0.0 }
            }
            _ => 0.0,
        }
    };
    // egui lays out a lone space almost zero wide: set it ourselves
    let space_w = font.size * 0.35;
    let ppp = ui.ctx().pixels_per_point();
    // layout: x is the left edge of the next letter's outline
    let mut placed = Vec::with_capacity(glyphs.len());
    let mut x = 0.0f32;
    for (i, g) in glyphs.iter().enumerate() {
        if i > 0 {
            x += spacing + kern(&glyphs[i - 1], g);
        }
        let (left, w) = match g.ink {
            Some((l, r)) => (l, r - l),
            None => (0.0, g.advance.max(space_w)),
        };
        placed.push(x - left);
        x += w;
    }
    let height = glyphs.iter().map(|g| g.galley.size().y).fold(0.0, f32::max);
    let (rect, _) = ui.allocate_exact_size(egui::vec2(x.max(0.0), height), Sense::hover());
    for (g, off) in glyphs.into_iter().zip(placed) {
        let px = ((rect.min.x + off) * ppp).round() / ppp;
        ui.painter().galley(egui::pos2(px, rect.min.y), g.galley, color);
    }
}

pub(crate) fn field_label(ui: &mut egui::Ui, text: &str) {
    ui.add_space(2.0);
    ui.label(egui::RichText::new(text).size(12.0).color(theme::TEXT_DIM));
}

/// Clickable swap-mode summary pill in the sidebar above Launch.
fn mode_pill(ui: &mut egui::Ui, w: f32, icon: Icon, label: &str, color: Color32) -> egui::Response {
    let (rect, resp) = ui.allocate_exact_size(egui::vec2(w, 28.0), Sense::click());
    if ui.is_rect_visible(rect) {
        let hover = ui.ctx().animate_bool_with_time(resp.id.with("h"), resp.hovered(), 0.1);
        let p = ui.painter();
        let fill = theme::lerp_color(theme::SURFACE, theme::SURFACE_HI, hover);
        let stroke = theme::lerp_color(theme::BORDER, theme::BORDER_HI, hover);
        p.rect(rect, Rounding::same(theme::R_MD), fill, Stroke::new(1.0_f32, stroke));
        theme::paint_icon(p, Pos2::new(rect.min.x + 15.0, rect.center().y), icon, 12.0, color);
        let text_c = theme::lerp_color(theme::TEXT_DIM, theme::TEXT, hover);
        let g = theme::galley(ui, label, FontId::proportional(11.5), text_c, w - 38.0);
        p.galley(Pos2::new(rect.min.x + 28.0, rect.center().y - g.size().y / 2.0), g, text_c);
    }
    resp.on_hover_cursor(egui::CursorIcon::PointingHand)
}

/// Interactive selectable mode card on the Settings page.
fn swap_mode_card(
    ui: &mut egui::Ui,
    w: f32,
    icon: Icon,
    title: &str,
    subtitle: &str,
    active: bool,
) -> egui::Response {
    let (rect, resp) = ui.allocate_exact_size(egui::vec2(w, 84.0), Sense::click());
    if ui.is_rect_visible(rect) {
        let hover = ui.ctx().animate_bool_with_time(resp.id.with("h"), resp.hovered(), 0.1);
        let act = ui.ctx().animate_bool_with_time(resp.id.with("a"), active, 0.15);
        let p = ui.painter();
        let base_fill = theme::lerp_color(theme::INPUT, theme::SURFACE_HI, hover * 0.55);
        let act_fill = theme::lerp_color(theme::SURFACE_HI, theme::ACCENT.gamma_multiply(0.14), 0.35);
        let fill = theme::lerp_color(base_fill, act_fill, act);
        let stroke = theme::lerp_color(
            theme::lerp_color(theme::BORDER, theme::BORDER_HI, hover),
            theme::ACCENT.gamma_multiply(0.85),
            act,
        );
        p.rect(rect, Rounding::same(theme::R_MD + 2.0), fill, Stroke::new(1.0 + 0.5 * act, stroke));

        // Icon badge top-left
        let badge = Rect::from_min_size(rect.min + egui::vec2(12.0, 12.0), egui::vec2(26.0, 26.0));
        let badge_fill = theme::lerp_color(theme::SURFACE, theme::ACCENT.gamma_multiply(0.22), act);
        p.rect_filled(badge, Rounding::same(theme::R_SM), badge_fill);
        theme::paint_icon(
            p,
            badge.center(),
            icon,
            13.0,
            theme::lerp_color(theme::TEXT_DIM, theme::ACCENT_HI, act),
        );

        // Radio indicator top-right
        let rc = Pos2::new(rect.max.x - 18.0, rect.min.y + 21.0);
        p.circle_stroke(rc, 6.5, Stroke::new(1.5_f32, theme::lerp_color(theme::BORDER_HI, theme::ACCENT_HI, act)));
        if act > 0.05 {
            p.circle_filled(rc, 3.5 * act, theme::ACCENT_HI);
        }

        // Title & wrapped subtitle
        let tg = theme::galley(ui, title, bold_font(13.0), theme::TEXT, w - 74.0);
        p.galley(Pos2::new(rect.min.x + 46.0, rect.min.y + 16.0), tg, theme::TEXT);

        let sub_color = theme::lerp_color(theme::TEXT_FAINT, theme::TEXT_DIM, act.max(hover));
        let mut job = egui::text::LayoutJob::simple(subtitle.to_owned(), FontId::proportional(11.5), sub_color, w - 24.0);
        job.wrap.max_rows = 2;
        job.wrap.break_anywhere = false;
        let sg = ui.fonts(|f| f.layout_job(job));
        p.galley(Pos2::new(rect.min.x + 12.0, rect.min.y + 44.0), sg, sub_color);
    }
    resp.on_hover_cursor(egui::CursorIcon::PointingHand)
}

#[derive(Clone, Copy)]
enum PresetMenuAction {
    Rename,
    Duplicate,
    ExportFile,
    ImportFile,
    CopyClipboard,
    PasteClipboard,
    Clear,
    Delete,
}

/// One row inside a preset dropdown menu: leading icon + clear label.
fn preset_menu_item(ui: &mut egui::Ui, icon: Icon, label: &str, danger: bool) -> egui::Response {
    let w = ui.available_width().max(196.0);
    let (rect, resp) = ui.allocate_exact_size(egui::vec2(w, 28.0), Sense::click());
    if ui.is_rect_visible(rect) {
        let hover = ui.ctx().animate_bool_with_time(resp.id.with("h"), resp.hovered(), 0.08);
        let p = ui.painter();
        let fill = if danger {
            theme::DANGER.gamma_multiply(0.14 * hover)
        } else {
            theme::SURFACE_HI.gamma_multiply(hover)
        };
        p.rect_filled(rect, Rounding::same(theme::R_SM), fill);
        let icon_c = if danger {
            theme::DANGER
        } else {
            theme::lerp_color(theme::TEXT_DIM, theme::TEXT, hover)
        };
        let text_c = if danger {
            theme::lerp_color(theme::DANGER, theme::ACCENT_HI, hover)
        } else {
            theme::lerp_color(theme::TEXT_DIM, theme::TEXT, 0.7 + 0.3 * hover)
        };
        theme::paint_icon(p, Pos2::new(rect.min.x + 15.0, rect.center().y), icon, 12.5, icon_c);
        let g = theme::galley(ui, label, FontId::proportional(12.5), text_c, w - 36.0);
        p.galley(Pos2::new(rect.min.x + 30.0, rect.center().y - g.size().y / 2.0), g, text_c);
    }
    resp.on_hover_cursor(egui::CursorIcon::PointingHand)
}

/// A preset in the sidebar: a dot (lit when active), its name, item count and a (...) menu.
#[allow(clippy::too_many_arguments)]
fn profile_row(
    ui: &mut egui::Ui,
    w: f32,
    index: usize,
    name: &str,
    count: usize,
    active: bool,
    can_delete: bool,
) -> (bool, Option<PresetMenuAction>) {
    let (rect, resp) = ui.allocate_exact_size(egui::vec2(w, 34.0), Sense::click());
    let more_rect = Rect::from_min_size(
        Pos2::new(rect.max.x - 28.0, rect.center().y - 11.0),
        egui::vec2(22.0, 22.0),
    );
    let more_resp = ui
        .interact(more_rect, resp.id.with(("more", index)), Sense::click())
        .on_hover_cursor(egui::CursorIcon::PointingHand)
        .on_hover_text(crate::tr!("Действия с пресетом", "Preset actions"));

    let popup_id = ui.make_persistent_id(("preset_menu", index));
    let popup_open = ui.memory(|m| m.is_popup_open(popup_id));

    if more_resp.clicked() {
        ui.memory_mut(|m| m.toggle_popup(popup_id));
    } else if resp.secondary_clicked() {
        ui.memory_mut(|m| m.open_popup(popup_id));
    }

    if ui.is_rect_visible(rect) {
        let row_hovered = resp.hovered() || more_resp.hovered() || popup_open;
        let hover = ui
            .ctx()
            .animate_bool_with_time(resp.id.with("h"), row_hovered, 0.1);
        let act = ui
            .ctx()
            .animate_bool_with_time(resp.id.with("a"), active, 0.15);
        let more_h = ui
            .ctx()
            .animate_bool_with_time(more_resp.id.with("mh"), more_resp.hovered() || popup_open, 0.1);
        let p = ui.painter();
        let fill = theme::lerp_color(theme::SURFACE.gamma_multiply(hover), theme::SURFACE_HI, act);
        let stroke = theme::lerp_color(Color32::TRANSPARENT, theme::BORDER, act);
        p.rect(rect, Rounding::same(theme::R_MD), fill, Stroke::new(1.0_f32, stroke));

        let dot = Pos2::new(rect.min.x + 15.0, rect.center().y);
        if act > 0.01 {
            p.circle_filled(dot, 6.5, theme::ACCENT.gamma_multiply(0.22 * act));
        }
        p.circle_filled(dot, 3.2, theme::lerp_color(theme::BORDER_HI, theme::ACCENT_HI, act));

        // (...) menu trigger on the right edge
        let show_more = if active || popup_open { 1.0 } else { hover };
        if show_more > 0.02 {
            p.rect_filled(
                more_rect,
                Rounding::same(theme::R_SM),
                theme::BG.gamma_multiply(0.65 * more_h),
            );
            let dot_c = theme::lerp_color(theme::TEXT_FAINT, theme::TEXT, more_h).gamma_multiply(show_more);
            for dx in [-4.5_f32, 0.0, 4.5] {
                p.circle_filled(Pos2::new(more_rect.center().x + dx, more_rect.center().y), 1.3, dot_c);
            }
        }

        // Item count pill to the left of (...)
        let count_txt = count.to_string();
        let count_color = if count > 0 {
            theme::lerp_color(theme::EQUIPPED.gamma_multiply(0.85), theme::EQUIPPED, act)
        } else {
            theme::lerp_color(theme::TEXT_FAINT, theme::TEXT_DIM, act)
        };
        let cg = theme::galley(ui, &count_txt, bold_font(11.0), count_color, f32::INFINITY);
        let pill_w = (cg.size().x + 11.0).max(20.0);
        let pill_right = more_rect.min.x - 4.0;
        let pill = Rect::from_min_size(
            Pos2::new(pill_right - pill_w, rect.center().y - 9.5),
            egui::vec2(pill_w, 19.0),
        );
        let pill_bg = if count > 0 {
            theme::EQUIPPED.gamma_multiply(0.11 + 0.05 * act)
        } else {
            theme::BG.gamma_multiply(0.7)
        };
        p.rect_filled(pill, Rounding::same(9.5), pill_bg);
        p.galley(pill.center() - cg.size() / 2.0, cg, count_color);

        let text_color = theme::lerp_color(theme::TEXT_DIM, theme::TEXT, act.max(hover));
        let font = if active { bold_font(13.5) } else { FontId::proportional(13.5) };
        let ng = theme::galley(ui, name, font, text_color, (pill.min.x - rect.min.x - 34.0).max(20.0));
        p.galley(
            Pos2::new(rect.min.x + 28.0, rect.center().y - ng.size().y / 2.0),
            ng,
            text_color,
        );
    }

    let mut chosen: Option<PresetMenuAction> = None;
    egui::popup_below_widget(
        ui,
        popup_id,
        &more_resp,
        egui::PopupCloseBehavior::CloseOnClick,
        |ui| {
            ui.set_min_width(204.0);
            ui.spacing_mut().item_spacing.y = 2.0;
            if preset_menu_item(ui, Icon::Edit, crate::tr!("Переименовать…", "Rename…"), false).clicked() {
                chosen = Some(PresetMenuAction::Rename);
            }
            if preset_menu_item(ui, Icon::Copy, crate::tr!("Дублировать", "Duplicate"), false).clicked() {
                chosen = Some(PresetMenuAction::Duplicate);
            }
            ui.separator();
            if preset_menu_item(ui, Icon::Upload, crate::tr!("Экспорт в JSON…", "Export to JSON…"), false).clicked() {
                chosen = Some(PresetMenuAction::ExportFile);
            }
            if preset_menu_item(ui, Icon::Download, crate::tr!("Импорт из JSON…", "Import from JSON…"), false).clicked() {
                chosen = Some(PresetMenuAction::ImportFile);
            }
            if preset_menu_item(ui, Icon::Save, crate::tr!("Копировать код", "Copy JSON"), false).clicked() {
                chosen = Some(PresetMenuAction::CopyClipboard);
            }
            if preset_menu_item(ui, Icon::Paste, crate::tr!("Вставить из буфера", "Paste from clipboard"), false).clicked() {
                chosen = Some(PresetMenuAction::PasteClipboard);
            }
            if count > 0 || can_delete {
                ui.separator();
            }
            if count > 0 {
                let clear_lbl = crate::trf!("Очистить пресет ({count})…", "Clear preset ({count})…");
                if preset_menu_item(ui, Icon::Close, &clear_lbl, true).clicked() {
                    chosen = Some(PresetMenuAction::Clear);
                }
            }
            if can_delete {
                if preset_menu_item(ui, Icon::Delete, crate::tr!("Удалить пресет…", "Delete preset…"), true).clicked() {
                    chosen = Some(PresetMenuAction::Delete);
                }
            }
            if chosen.is_some() {
                ui.memory_mut(|m| m.close_popup());
            }
        },
    );

    let clicked = resp.on_hover_cursor(egui::CursorIcon::PointingHand).clicked() && !more_resp.clicked();
    (clicked, chosen)
}

fn empty_state(
    ui: &mut egui::Ui,
    error_text: &str,
    assets: &Path,
    want_reload: &mut bool,
    want_open: &mut bool,
) {
    let searched: Vec<String> = config::assets_candidates()
        .iter()
        .map(|p| p.display().to_string())
        .collect();

    ui.add_space(50.0);
    ui.vertical_centered(|ui| {
        egui::Frame::none()
            .fill(theme::SURFACE)
            .stroke(Stroke::new(1.0_f32, theme::BORDER))
            .rounding(Rounding::same(theme::R_LG + 2.0))
            .inner_margin(egui::Margin::same(28.0))
            .show(ui, |ui| {
                ui.set_max_width(520.0);
                ui.vertical_centered(|ui| {
                    let (r, _) = ui.allocate_exact_size(egui::vec2(52.0, 52.0), Sense::hover());
                    ui.painter().rect_filled(r, Rounding::same(theme::R_LG), theme::DANGER.gamma_multiply(0.12));
                    theme::paint_icon(ui.painter(), r.center(), Icon::Warning, 22.0, theme::DANGER);
                    ui.add_space(8.0);
                    ui.label(
                        egui::RichText::new(crate::tr!("Каталог не загружен", "Catalog not loaded"))
                            .font(bold_font(20.0))
                            .color(theme::TEXT),
                    );
                    ui.add_space(2.0);
                    ui.label(egui::RichText::new(error_text).color(theme::DANGER));
                    ui.add_space(14.0);
                    theme::caption(ui, crate::tr!("Где искали catalog.json", "Where catalog.json was searched"));
                    for path in &searched {
                        ui.label(
                            egui::RichText::new(path)
                                .monospace()
                                .size(11.5)
                                .color(theme::TEXT_DIM),
                        );
                    }
                    ui.add_space(8.0);
                    ui.label(
                        egui::RichText::new(crate::trf!("Текущая папка assets: {}", "Current assets folder: {}", assets.display()))
                            .size(11.5)
                            .color(theme::TEXT_FAINT),
                    );
                    ui.add_space(16.0);
                    ui.horizontal(|ui| {
                        let w = 180.0;
                        let pad = (ui.available_width() - w * 2.0 - 8.0).max(0.0) / 2.0;
                        ui.add_space(pad);
                        if theme::button(ui, Some(Icon::Reload), crate::tr!("Перезагрузить", "Reload"), egui::vec2(w, 0.0), Kind::Secondary).clicked() {
                            *want_reload = true;
                        }
                        if theme::button(ui, Some(Icon::Folder), crate::tr!("Открыть папку assets", "Open the assets folder"), egui::vec2(w, 0.0), Kind::Primary).clicked() {
                            *want_open = true;
                        }
                    });
                });
            });
    });
}

#[derive(Clone, Copy, PartialEq)]
enum CardAction {
    None,
    Toggle,
    Preview,
    Favorite,
    Files,
    /// Next style of the item (`Profile::styles`).
    Style(u32),
    /// Open prismatic gem colour picker (`Profile::gems`).
    Gem,
}

/// Catalog sort orders.
#[derive(Clone, Copy, PartialEq, Eq)]
enum SortMode {
    Default,
    Rarity,
    Name,
    Newest,
}

impl SortMode {
    const ALL: [SortMode; 4] = [SortMode::Default, SortMode::Rarity, SortMode::Newest, SortMode::Name];

    fn label(self) -> &'static str {
        match self {
            SortMode::Default => crate::tr!("По герою и слоту", "By hero and slot"),
            SortMode::Rarity => crate::tr!("Сначала редкие", "Rarest first"),
            SortMode::Name => crate::tr!("По названию", "By name"),
            SortMode::Newest => crate::tr!("Сначала новые", "Newest first"),
        }
    }
}

fn rarity_rank(r: &str) -> usize {
    RARITY_ORDER.iter().position(|x| *x == r).unwrap_or(0)
}

fn sort_skins(list: &mut [&Skin], mode: SortMode) {
    match mode {
        SortMode::Default => {}
        SortMode::Rarity => list.sort_by_key(|s| std::cmp::Reverse(rarity_rank(&s.rarity))),
        SortMode::Name => list.sort_by_cached_key(|s| s.name.to_lowercase()),
        SortMode::Newest => list.sort_by_key(|s| std::cmp::Reverse(s.index.unwrap_or(0))),
    }
}

fn sort_indexed_skins(list: &mut [(usize, &Skin)], mode: SortMode) {
    match mode {
        SortMode::Default => {}
        SortMode::Rarity => list.sort_by_key(|(_, s)| std::cmp::Reverse(rarity_rank(&s.rarity))),
        SortMode::Name => list.sort_by_cached_key(|(_, s)| s.name.to_lowercase()),
        SortMode::Newest => list.sort_by_key(|(_, s)| std::cmp::Reverse(s.index.unwrap_or(0))),
    }
}

fn sort_combo(ui: &mut egui::Ui, id: &str, current: SortMode) -> Option<SortMode> {
    let mut picked = current;
    theme::combo(ui, id, current.label(), 160.0, |ui| {
        for m in SortMode::ALL {
            ui.selectable_value(&mut picked, m, m.label());
        }
    });
    (picked != current).then_some(picked)
}

fn gem_badge_for(
    skin: &Skin,
    active_gems: &std::collections::BTreeMap<String, String>,
    gem_items: Option<&[String]>,
    palette: &[crate::gems::GemColor],
) -> Option<Option<(String, [u8; 3])>> {
    if !crate::gems::supports_gem(skin, gem_items) {
        return None;
    }
    let picked = active_gems
        .get(&skin.id)
        .or_else(|| active_gems.get(&skin.name));
    let Some(color_name) = picked else {
        return Some(None);
    };
    if let Some(gc) = palette.iter().find(|c| c.name.eq_ignore_ascii_case(color_name.trim())) {
        Some(Some((gc.label.clone(), gc.rgb)))
    } else {
        Some(Some((crate::gems::pretty_name(color_name), [0xA0, 0xD0, 0xFF])))
    }
}

pub(crate) fn card_gem_badge_for(
    skin: &Skin,
    active_gems: &std::collections::BTreeMap<String, String>,
    active_kinetics: &std::collections::BTreeMap<String, Vec<u32>>,
    active_ethereals: &std::collections::BTreeMap<String, config::EtherealPick>,
    gem_items: Option<&[String]>,
    palette: &[crate::gems::GemColor],
    ethereals: &[crate::gems::EtherealGem],
) -> CardGemBadge {
    let can_open = !skin.is_general() && skin.slot != "set";
    if !can_open {
        return CardGemBadge::default();
    }
    let prism = gem_badge_for(skin, active_gems, gem_items, palette);
    let kin_count = active_kinetics
        .get(&skin.id)
        .or_else(|| active_kinetics.get(&skin.name))
        .map_or(0, Vec::len);
    let eth_pick = active_ethereals
        .get(&skin.id)
        .or_else(|| active_ethereals.get(&skin.name));
    let eth_info = eth_pick.map(|p| {
        if let Some(e) = ethereals.iter().find(|e| e.id == p.effect) {
            let rgb = crate::gems::ethereal_rgb(e, p.color.as_deref(), palette)
                .unwrap_or([0x88, 0xD4, 0xFF]);
            (e.label().to_string(), rgb)
        } else {
            (crate::tr!("Эфирный", "Ethereal").to_string(), [0x88, 0xD4, 0xFF])
        }
    });

    let mut parts: Vec<String> = Vec::new();
    if let Some(Some((ref lbl, _))) = prism {
        parts.push(lbl.clone());
    }
    if kin_count > 0 {
        parts.push(crate::trf!("Кин. ×{kin_count}", "Kin. ×{kin_count}"));
    }
    if let Some((ref lbl, _)) = eth_info {
        parts.push(lbl.clone());
    }
    let summary = (!parts.is_empty()).then(|| parts.join(" · "));

    let (pill, kind) = if let Some(Some((lbl, rgb))) = prism {
        let txt = if parts.len() > 1 { parts.join(" · ") } else { lbl };
        (Some((txt, Some(rgb))), Some(SlotGemKind::Prismatic(rgb)))
    } else if let Some((lbl, rgb)) = eth_info {
        let txt = if kin_count > 0 {
            crate::trf!("{lbl} · Кин. ×{kin_count}", "{lbl} · Kin. ×{kin_count}")
        } else {
            lbl
        };
        (Some((txt, Some(rgb))), Some(SlotGemKind::Ethereal(rgb)))
    } else if kin_count > 0 {
        (
            Some((
                crate::trf!("Кин. ×{kin_count}", "Kin. ×{kin_count}"),
                Some([0xD4, 0xA8, 0x6A]),
            )),
            Some(SlotGemKind::Kinetic),
        )
    } else if prism.is_some() {
        (Some((crate::tr!("Призм. гем", "Prismatic gem").to_string(), None)), None)
    } else {
        (None, None)
    };

    CardGemBadge { can_open, pill, kind, summary }
}

/// Paints Dota 2's native socket indicator (`socket_full` when socketed, `socket_empty` when empty).
pub(crate) fn paint_dota_gem_icon(
    ui: &egui::Ui,
    rect: Rect,
    kind: Option<SlotGemKind>,
    textures: Option<&GemTextures>,
    alpha: f32,
) {
    let side = rect.width().min(rect.height());
    let sq = Rect::from_center_size(rect.center(), egui::vec2(side, side));
    let uv = Rect::from_min_max(Pos2::new(0.14, 0.14), Pos2::new(0.86, 0.86));
    match (kind, textures) {
        (Some(k), Some(t)) if t.socket_full.is_some() => {
            let tex = t.socket_full.as_ref().unwrap();
            let base = Color32::from_rgb(225, 232, 240);
            let tint = match k {
                SlotGemKind::Prismatic([r, g, b]) | SlotGemKind::Ethereal([r, g, b]) => {
                    theme::lerp_color(base, Color32::from_rgb(r, g, b), 0.35)
                }
                SlotGemKind::Kinetic => base,
            };
            egui::Image::new(egui::load::SizedTexture::new(tex.id(), sq.size()))
                .uv(uv)
                .tint(tint.gamma_multiply(alpha))
                .paint_at(ui, sq);
        }
        (None, Some(t)) if t.socket_empty.is_some() => {
            let tex = t.socket_empty.as_ref().unwrap();
            egui::Image::new(egui::load::SizedTexture::new(tex.id(), sq.size()))
                .uv(uv)
                .tint(Color32::from_rgb(212, 220, 228).gamma_multiply(alpha))
                .paint_at(ui, sq);
        }
        _ => {
            let base = Color32::from_rgb(212, 220, 228);
            let col = match kind {
                Some(SlotGemKind::Prismatic([r, g, b])) | Some(SlotGemKind::Ethereal([r, g, b])) => {
                    theme::lerp_color(base, Color32::from_rgb(r, g, b), 0.35)
                }
                Some(SlotGemKind::Kinetic) | None => base,
            }
            .gamma_multiply(alpha);
            let c = sq.center();
            let hex_pts = |r: f32| -> Vec<Pos2> {
                (0..6)
                    .map(|i| {
                        let ang = (i as f32) * std::f32::consts::FRAC_PI_3;
                        Pos2::new(c.x + r * ang.cos(), c.y + r * ang.sin())
                    })
                    .collect()
            };
            let outer = hex_pts(side * 0.42);
            ui.painter().add(egui::Shape::closed_line(outer, Stroke::new((side * 0.12).max(1.4), col)));
            if kind.is_some() {
                ui.painter().add(egui::Shape::convex_polygon(hex_pts(side * 0.22), col, Stroke::NONE));
            }
        }
    }
}

enum SocketCardIcon<'a> {
    Prismatic(Option<(&'a egui::TextureHandle, &'a egui::TextureHandle)>, Option<[u8; 3]>),
    Plain(Option<&'a egui::TextureHandle>),
}

/// Visual Dota-style socket slot card shown in the Gems modal header.
/// Returns `(card_clicked, clear_clicked)`.
#[allow(clippy::too_many_arguments)]
fn gem_socket_card(
    ui: &mut egui::Ui,
    title: &str,
    value: &str,
    icon: SocketCardIcon<'_>,
    accent_rgb: Option<[u8; 3]>,
    selected: bool,
    can_clear: bool,
    w: f32,
) -> (bool, bool) {
    let h = 56.0f32;
    let (rect, resp) = ui.allocate_exact_size(egui::vec2(w, h), Sense::click());
    let resp = resp.on_hover_cursor(egui::CursorIcon::PointingHand);
    let pointer = ui.ctx().pointer_hover_pos();
    let clear_rect = Rect::from_min_size(
        Pos2::new(rect.max.x - 26.0, rect.center().y - 10.0),
        egui::vec2(20.0, 20.0),
    );
    let on_clear = can_clear && pointer.is_some_and(|p| clear_rect.contains(p));

    let p = ui.painter();
    let fill = if selected {
        theme::SURFACE_HI
    } else if resp.hovered() {
        theme::SURFACE_HI.gamma_multiply(0.82)
    } else {
        theme::SURFACE
    };
    let border = if selected {
        accent_rgb
            .map(|[r, g, b]| Color32::from_rgb(r, g, b))
            .unwrap_or(theme::ACCENT_HI)
    } else if resp.hovered() {
        theme::BORDER_HI
    } else {
        theme::BORDER
    };
    p.rect(rect, Rounding::same(theme::R_MD), fill, Stroke::new(if selected { 1.6_f32 } else { 1.0_f32 }, border));

    let icon_rect = Rect::from_min_size(
        Pos2::new(rect.min.x + 8.0, rect.center().y - 16.0),
        egui::vec2(48.0, 32.0),
    );
    let round = Rounding::same(5.0);
    let text_x = match icon {
        SocketCardIcon::Prismatic(Some((base, mask)), rgb) => {
            egui::Image::new(egui::load::SizedTexture::new(base.id(), icon_rect.size()))
                .rounding(round)
                .paint_at(ui, icon_rect);
            let tint = rgb
                .map(|[r, g, b]| Color32::from_rgb(r, g, b))
                .unwrap_or(Color32::from_rgb(0xC2, 0xCC, 0xDA));
            egui::Image::new(egui::load::SizedTexture::new(mask.id(), icon_rect.size()))
                .rounding(round)
                .tint(tint)
                .paint_at(ui, icon_rect);
            p.rect_stroke(icon_rect, round, Stroke::new(1.0_f32, Color32::from_white_alpha(32)));
            icon_rect.max.x + 10.0
        }
        SocketCardIcon::Plain(Some(tex)) => {
            egui::Image::new(egui::load::SizedTexture::new(tex.id(), icon_rect.size()))
                .rounding(round)
                .paint_at(ui, icon_rect);
            let bcol = accent_rgb
                .map(|[r, g, b]| Color32::from_rgba_unmultiplied(r, g, b, 160))
                .unwrap_or(Color32::from_white_alpha(28));
            p.rect_stroke(icon_rect, round, Stroke::new(1.1_f32, bcol));
            icon_rect.max.x + 10.0
        }
        _ => {
            let sc = Pos2::new(rect.min.x + 18.0, rect.center().y);
            let col = accent_rgb
                .map(|[r, g, b]| Color32::from_rgb(r, g, b))
                .unwrap_or(theme::TEXT_DIM);
            p.circle_filled(sc, 7.0, col);
            rect.min.x + 34.0
        }
    };

    let max_tw = (rect.max.x - text_x - if can_clear { 30.0 } else { 10.0 }).max(20.0);
    let tg = theme::galley(ui, title, FontId::proportional(11.0), theme::TEXT_FAINT, max_tw);
    let vg = theme::galley(
        ui,
        value,
        bold_font(12.5),
        if can_clear { theme::TEXT } else { theme::TEXT_DIM },
        max_tw,
    );
    let total_h = tg.size().y + vg.size().y + 1.0;
    let top_y = rect.center().y - total_h * 0.5;
    p.galley(Pos2::new(text_x, top_y), tg, theme::TEXT_FAINT);
    p.galley(Pos2::new(text_x, top_y + total_h - vg.size().y), vg, if can_clear { theme::TEXT } else { theme::TEXT_DIM });

    if can_clear {
        if on_clear {
            p.circle_filled(clear_rect.center(), 9.0, Color32::from_white_alpha(24));
        }
        theme::paint_icon(
            p,
            clear_rect.center(),
            Icon::Close,
            9.5,
            if on_clear { theme::TEXT } else { theme::TEXT_FAINT },
        );
    }

    let clicked = resp.clicked();
    (clicked && !on_clear, clicked && on_clear)
}

fn color_swatch_dot(ui: &mut egui::Ui, rgb: [u8; 3], active: bool, tooltip: &str) -> egui::Response {
    let (rect, resp) = ui.allocate_exact_size(egui::vec2(22.0, 22.0), Sense::click());
    let resp = resp
        .on_hover_cursor(egui::CursorIcon::PointingHand)
        .on_hover_text(tooltip);
    let p = ui.painter();
    let col = Color32::from_rgb(rgb[0], rgb[1], rgb[2]);
    let r = if active || resp.hovered() { 8.5 } else { 7.5 };
    if active {
        p.circle_stroke(rect.center(), 10.5, Stroke::new(1.8_f32, Color32::WHITE));
    } else if resp.hovered() {
        p.circle_stroke(rect.center(), 10.0, Stroke::new(1.2_f32, Color32::from_white_alpha(170)));
    }
    p.circle_filled(rect.center(), r, col);
    resp
}

#[allow(clippy::too_many_arguments)]
fn gem_socket_tile(
    ui: &mut egui::Ui,
    label: &str,
    sub: &str,
    icon_tex: Option<&egui::TextureHandle>,
    accent_rgb: Option<[u8; 3]>,
    active: bool,
    w: f32,
    h: f32,
) -> egui::Response {
    let (rect, resp) = ui.allocate_exact_size(egui::vec2(w, h), Sense::click());
    let resp = resp.on_hover_cursor(egui::CursorIcon::PointingHand);
    if !ui.is_rect_visible(rect) {
        return resp;
    }
    let p = ui.painter();
    let fill = if active {
        theme::SURFACE_HI
    } else if resp.hovered() {
        theme::SURFACE_HI.gamma_multiply(0.85)
    } else {
        theme::SURFACE
    };
    let stroke = if active {
        Stroke::new(1.5_f32, theme::EQUIPPED)
    } else if resp.hovered() {
        Stroke::new(1.0_f32, theme::BORDER_HI)
    } else {
        Stroke::new(1.0_f32, theme::BORDER)
    };
    p.rect(rect, Rounding::same(theme::R_MD), fill, stroke);

    let text_x = if let Some(tex) = icon_tex {
        let icon_w = 48.0_f32;
        let icon_h = 32.0_f32;
        let icon_rect = Rect::from_min_size(
            Pos2::new(rect.min.x + 8.0, rect.center().y - icon_h * 0.5),
            egui::vec2(icon_w, icon_h),
        );
        let round = Rounding::same(5.0);
        egui::Image::new(egui::load::SizedTexture::new(tex.id(), icon_rect.size()))
            .rounding(round)
            .paint_at(ui, icon_rect);
        if let Some([r, g, b]) = accent_rgb {
            let border_col = Color32::from_rgba_unmultiplied(r, g, b, if active || resp.hovered() { 180 } else { 95 });
            p.rect_stroke(icon_rect, round, Stroke::new(1.2_f32, border_col));
            // Subtle color dot in bottom-right of the icon for colorable ethereals
            let dot = Pos2::new(icon_rect.max.x - 5.5, icon_rect.max.y - 5.5);
            p.circle_filled(dot, 4.0, Color32::from_black_alpha(190));
            p.circle_filled(dot, 2.8, Color32::from_rgb(r, g, b));
        } else {
            p.rect_stroke(icon_rect, round, Stroke::new(1.0_f32, Color32::from_white_alpha(28)));
        }
        icon_rect.max.x + 10.0
    } else {
        let sc = Pos2::new(rect.min.x + 20.0, rect.center().y);
        let col = accent_rgb
            .map(|[r, g, b]| Color32::from_rgb(r, g, b))
            .unwrap_or(theme::ACCENT_HI);
        p.circle_filled(sc, 10.0, col.gamma_multiply(0.25));
        p.circle_filled(sc, 6.5, col);
        rect.min.x + 36.0
    };

    let max_tw = (rect.max.x - text_x - if active { 26.0 } else { 10.0 }).max(20.0);
    let lg = theme::galley(ui, label, bold_font(12.0), theme::TEXT, max_tw);
    let sg = theme::galley(ui, sub, FontId::proportional(10.5), theme::TEXT_FAINT, max_tw);
    let total_h = lg.size().y + sg.size().y + 1.0;
    let top_y = rect.center().y - total_h * 0.5;
    p.galley(Pos2::new(text_x, top_y), lg, theme::TEXT);
    p.galley(Pos2::new(text_x, top_y + total_h - sg.size().y), sg, theme::TEXT_FAINT);

    if active {
        let ck = Pos2::new(rect.max.x - 14.0, rect.center().y);
        p.circle_filled(ck, 8.0, theme::EQUIPPED);
        theme::paint_icon(p, ck, Icon::Check, 8.5, Color32::from_rgb(0x04, 0x1c, 0x10));
    }
    resp
}

#[allow(clippy::too_many_arguments)]
fn gem_color_tile(
    ui: &mut egui::Ui,
    label: &str,
    sub: &str,
    rgb: Option<[u8; 3]>,
    gem_tex: Option<(&egui::TextureHandle, &egui::TextureHandle)>,
    active: bool,
    w: f32,
    h: f32,
) -> egui::Response {
    let (rect, resp) = ui.allocate_exact_size(egui::vec2(w, h), Sense::click());
    let resp = resp.on_hover_cursor(egui::CursorIcon::PointingHand);
    if !ui.is_rect_visible(rect) {
        return resp;
    }
    let p = ui.painter();
    let fill = if active {
        theme::SURFACE_HI
    } else if resp.hovered() {
        theme::SURFACE_HI.gamma_multiply(0.85)
    } else {
        theme::SURFACE
    };
    let stroke = if active {
        Stroke::new(1.5_f32, theme::EQUIPPED)
    } else if resp.hovered() {
        Stroke::new(1.0_f32, theme::BORDER_HI)
    } else {
        Stroke::new(1.0_f32, theme::BORDER)
    };
    p.rect(rect, Rounding::same(theme::R_MD), fill, stroke);

    let text_x = if let Some((base_tex, mask_tex)) = gem_tex {
        let icon_w = 48.0_f32;
        let icon_h = 32.0_f32;
        let icon_rect = Rect::from_min_size(
            Pos2::new(rect.min.x + 8.0, rect.center().y - icon_h * 0.5),
            egui::vec2(icon_w, icon_h),
        );
        let round = Rounding::same(5.0);
        egui::Image::new(egui::load::SizedTexture::new(base_tex.id(), icon_rect.size()))
            .rounding(round)
            .paint_at(ui, icon_rect);
        let stone_tint = match rgb {
            Some([r, g, b]) => Color32::from_rgb(r, g, b),
            None => Color32::from_rgb(0xC2, 0xCC, 0xDA),
        };
        egui::Image::new(egui::load::SizedTexture::new(mask_tex.id(), icon_rect.size()))
            .rounding(round)
            .tint(stone_tint)
            .paint_at(ui, icon_rect);
        let border_col = match rgb {
            Some([r, g, b]) if active || resp.hovered() => Color32::from_rgba_unmultiplied(r, g, b, 140),
            _ => Color32::from_white_alpha(28),
        };
        p.rect_stroke(icon_rect, round, Stroke::new(1.0_f32, border_col));
        icon_rect.max.x + 10.0
    } else {
        let sc = Pos2::new(rect.min.x + 20.0, rect.center().y);
        if let Some([r, g, b]) = rgb {
            let col = Color32::from_rgb(r, g, b);
            p.circle_filled(sc, 11.5, col.gamma_multiply(0.28));
            p.circle_filled(sc, 8.0, col);
            p.circle_stroke(sc, 8.0, Stroke::new(1.0_f32, Color32::from_white_alpha(90)));
        } else {
            p.circle_stroke(sc, 8.0, Stroke::new(1.5_f32, theme::TEXT_DIM));
            p.circle_filled(sc, 3.0, theme::TEXT_DIM);
        }
        rect.min.x + 38.0
    };

    let max_tw = (rect.max.x - text_x - if active { 26.0 } else { 10.0 }).max(20.0);
    let lg = theme::galley(ui, label, bold_font(12.0), theme::TEXT, max_tw);
    let sg = theme::galley(ui, sub, FontId::proportional(10.5), theme::TEXT_FAINT, max_tw);
    let total_h = lg.size().y + sg.size().y + 1.0;
    let top_y = rect.center().y - total_h * 0.5;
    p.galley(Pos2::new(text_x, top_y), lg, theme::TEXT);
    p.galley(Pos2::new(text_x, top_y + total_h - sg.size().y), sg, theme::TEXT_FAINT);

    if active {
        let ck = Pos2::new(rect.max.x - 14.0, rect.center().y);
        p.circle_filled(ck, 8.0, theme::EQUIPPED);
        theme::paint_icon(p, ck, Icon::Check, 8.5, Color32::from_rgb(0x04, 0x1c, 0x10));
    }
    resp
}

/// One item card. Clicking the card toggles it; the "3D" badge opens the preview,
/// the star toggles favourite, right click opens a menu.
#[allow(clippy::too_many_arguments)]
fn draw_card(
    ui: &mut egui::Ui,
    skin: &Skin,
    is_selected: bool,
    is_fav: bool,
    tex: Option<&egui::TextureHandle>,
    w: f32,
    can_3d: bool,
    styles: &[String],
    style: u32,
    gem: &CardGemBadge,
    gem_textures: Option<&GemTextures>,
    show_meta: bool,
) -> CardAction {
    let card_h = if show_meta { CARD_H } else { CARD_H_COMPACT };
    let (rect, resp) = ui.allocate_exact_size(egui::vec2(w, card_h), Sense::click());
    if !ui.is_rect_visible(rect) {
        return CardAction::None;
    }
    let resp = resp.on_hover_cursor(egui::CursorIcon::PointingHand);

    let ctx = ui.ctx().clone();
    let hover = ctx.animate_bool_with_time(resp.id.with("hover"), resp.hovered(), 0.12);
    let sel = ctx.animate_bool_with_time(resp.id.with("sel"), is_selected, 0.15);
    let accent = catalog::rarity_color(&skin.rarity);
    let round = theme::R_LG;
    let p = ui.painter();

    if hover > 0.02 {
        p.add(
            egui::Shadow {
                offset: egui::vec2(0.0, 4.0),
                blur: 14.0,
                spread: -2.0,
                color: Color32::from_black_alpha((90.0 * hover) as u8),
            }
            .as_shape(rect, Rounding::same(round)),
        );
    }

    p.rect_filled(rect, Rounding::same(round), theme::lerp_color(theme::SURFACE, theme::SURFACE_HI, hover));

    // picture, inset into the card (cover-cropped, a little closer on hover)
    let pic = Rect::from_min_size(
        rect.min + egui::vec2(CARD_PAD, CARD_PAD),
        egui::vec2(w - CARD_PAD * 2.0, PREVIEW_H),
    );
    let pr = round - CARD_PAD + 2.0;
    p.rect_filled(pic, Rounding::same(pr), theme::BG);
    if let Some(tex) = tex {
        let [tw, th] = tex.size();
        let uv = zoom_uv(cover_uv(tw as f32 / th.max(1) as f32, pic.aspect_ratio()), 1.0 + 0.045 * hover);
        let tint = theme::lerp_color(Color32::from_gray(224), Color32::WHITE, hover.max(sel * 0.5));
        egui::Image::new(egui::load::SizedTexture::new(tex.id(), pic.size()))
            .uv(uv)
            .rounding(Rounding::same(pr))
            .tint(tint)
            .paint_at(ui, pic);
    } else {
        let label = skin
            .hero_names()
            .first()
            .map(|h| h.to_string())
            .unwrap_or_else(|| catalog::slot_label(&skin.slot));
        let initials: String = label
            .split_whitespace()
            .filter_map(|w| w.chars().next())
            .take(2)
            .collect();
        p.text(
            pic.center(),
            egui::Align2::CENTER_CENTER,
            if initials.is_empty() { "?".to_string() } else { initials },
            bold_font(30.0),
            accent.gamma_multiply(0.4),
        );
    }
    // the rarity's colour rising from the picture's bottom edge
    let glow = Rect::from_min_max(Pos2::new(pic.min.x, pic.max.y - 48.0), pic.max);
    theme::fade_up(
        ui,
        glow,
        Rounding { nw: 0.0, ne: 0.0, sw: pr, se: pr },
        accent.gamma_multiply(0.28 + 0.16 * hover),
    );
    // crisp rarity accent bar along the bottom edge of the picture
    let bar = Rect::from_min_max(Pos2::new(pic.min.x + 2.0, pic.max.y - 2.5), Pos2::new(pic.max.x - 2.0, pic.max.y));
    p.rect_filled(bar, Rounding::same(1.5), accent.gamma_multiply(0.75 + 0.25 * hover));

    // rarity pill
    let tag_txt = catalog::rarity_label(&skin.rarity);
    if !tag_txt.is_empty() {
        let g = theme::galley(ui, &tag_txt, bold_font(10.5), theme::TEXT, w * 0.6);
        let tag = Rect::from_min_size(pic.min + egui::vec2(8.0, 8.0), egui::vec2(g.size().x + 25.0, 20.0));
        p.rect(
            tag,
            Rounding::same(10.0),
            Color32::from_black_alpha(168),
            Stroke::new(1.0_f32, Color32::from_white_alpha(22)),
        );
        p.circle_filled(Pos2::new(tag.min.x + 10.5, tag.center().y), 3.0, accent);
        p.galley(Pos2::new(tag.min.x + 18.0, tag.center().y - g.size().y / 2.0), g, theme::TEXT);
    }

    // selected check
    if sel > 0.01 {
        let c = Pos2::new(pic.max.x - 17.0, pic.min.y + 17.0);
        p.circle_filled(c, 11.0 * sel, theme::EQUIPPED);
        theme::paint_icon(p, c, Icon::Check, 11.0 * sel, Color32::from_rgb(0x04, 0x1c, 0x10));
    }

    // texts
    let text_x = rect.min.x + 12.0;
    let text_w = w - 24.0;
    let files_w = if skin.files.is_empty() { 0.0 } else { 14.0 };
    let show_hint = is_selected || hover > 0.05;
    let (hint, hint_color) = if is_selected {
        (crate::tr!("Выбрано", "Selected"), theme::EQUIPPED)
    } else {
        (crate::tr!("Выбрать", "Select"), theme::TEXT_DIM.gamma_multiply(hover))
    };
    let hg = theme::galley(ui, hint, bold_font(11.5), hint_color, 90.0);
    let hint_w = if show_hint { hg.size().x + 10.0 } else { 0.0 };

    if show_meta {
        let name_y = pic.max.y + 9.0;
        let name = theme::galley(ui, &skin.name, bold_font(13.5), theme::TEXT, text_w - files_w);
        let name_h = name.size().y;
        p.galley(Pos2::new(text_x, name_y), name, theme::TEXT);
        if files_w > 0.0 {
            // has files to apply (catalog or attached by the user)
            p.circle_filled(Pos2::new(rect.max.x - 15.0, name_y + name_h / 2.0), 3.0, theme::EQUIPPED.gamma_multiply(0.85));
        }

        let meta_y = name_y + name_h + 1.0;
        let meta = format!(
            "{} · {}",
            if skin.hero.is_empty() || skin.hero == "—" { crate::tr!("Общее", "General") } else { &skin.hero },
            catalog::slot_label(&skin.slot)
        );
        let mg = theme::galley(ui, &meta, FontId::proportional(12.0), theme::TEXT_FAINT, text_w - hint_w);
        let meta_h = mg.size().y;
        p.galley(Pos2::new(text_x, meta_y), mg, theme::TEXT_FAINT);
        if show_hint {
            p.galley(
                Pos2::new(rect.max.x - 12.0 - hg.size().x, meta_y + (meta_h - hg.size().y) / 2.0),
                hg,
                hint_color,
            );
        }
    } else {
        let footer_cy = (pic.max.y + rect.max.y) * 0.5;
        let right_reserve = hint_w + files_w;
        let name = theme::galley(ui, &skin.name, bold_font(13.5), theme::TEXT, (text_w - right_reserve).max(20.0));
        p.galley(Pos2::new(text_x, footer_cy - name.size().y / 2.0), name, theme::TEXT);
        let mut right_x = rect.max.x - 12.0;
        if show_hint {
            right_x -= hg.size().x;
            p.galley(Pos2::new(right_x, footer_cy - hg.size().y / 2.0), hg, hint_color);
            right_x -= 8.0;
        }
        if files_w > 0.0 {
            p.circle_filled(Pos2::new(right_x - 3.0, footer_cy), 3.0, theme::EQUIPPED.gamma_multiply(0.85));
        }
    }

    // outline
    let outline = theme::lerp_color(
        theme::lerp_color(theme::BORDER, theme::BORDER_HI, hover),
        theme::EQUIPPED.gamma_multiply(0.9),
        sel,
    );
    p.rect_stroke(rect, Rounding::same(round), Stroke::new(1.0 + 0.5 * sel, outline));

    // "3D" in the picture's bottom-right corner
    let badge = Rect::from_min_size(Pos2::new(pic.max.x - 52.0, pic.max.y - 31.0), egui::vec2(44.0, 22.0));
    let pointer = ui.ctx().pointer_hover_pos();
    let on_badge = can_3d && pointer.is_some_and(|p| badge.contains(p));
    if can_3d && hover > 0.05 {
        let p = ui.painter();
        let fill = if on_badge { theme::ACCENT } else { Color32::from_black_alpha(180) };
        let stroke = if on_badge { theme::ACCENT_HI } else { Color32::from_white_alpha(28) };
        p.rect(
            badge,
            Rounding::same(theme::R_SM),
            fill.gamma_multiply(hover),
            Stroke::new(1.0_f32, stroke.gamma_multiply(hover)),
        );
        theme::paint_icon(
            p,
            Pos2::new(badge.min.x + 12.0, badge.center().y),
            Icon::Cube,
            11.0,
            Color32::WHITE.gamma_multiply(hover),
        );
        p.text(
            Pos2::new(badge.min.x + 29.0, badge.center().y),
            egui::Align2::CENTER_CENTER,
            "3D",
            bold_font(11.0),
            Color32::WHITE.gamma_multiply(hover),
        );
    }

    // "Гемы / Gems" quick button in the bottom-right corner on hover for every hero item card
    let mut on_gem_btn = false;
    if gem.can_open && hover > 0.05 {
        let gtxt = crate::tr!("Гемы", "Gems");
        let gg = theme::galley(ui, gtxt, bold_font(10.5), Color32::WHITE, 60.0);
        let icon_w = 14.0;
        let gw = gg.size().x + icon_w + 13.0;
        let gx = if can_3d { badge.min.x - gw - 5.0 } else { pic.max.x - gw - 8.0 };
        let gbtn = Rect::from_min_size(Pos2::new(gx, pic.max.y - 31.0), egui::vec2(gw, 22.0));
        on_gem_btn = pointer.is_some_and(|p| gbtn.contains(p));
        let p = ui.painter();
        let fill = if on_gem_btn { theme::ACCENT } else { Color32::from_black_alpha(185) };
        let stroke = if on_gem_btn { theme::ACCENT_HI } else { Color32::from_white_alpha(32) };
        p.rect(
            gbtn,
            Rounding::same(theme::R_SM),
            fill.gamma_multiply(hover),
            Stroke::new(1.0_f32, stroke.gamma_multiply(hover)),
        );
        let icon_rect = Rect::from_min_size(
            Pos2::new(gbtn.min.x + 5.0, gbtn.center().y - 7.0),
            egui::vec2(icon_w, 14.0),
        );
        paint_dota_gem_icon(ui, icon_rect, gem.kind, gem_textures, hover);
        p.galley(
            Pos2::new(icon_rect.max.x + 4.0, gbtn.center().y - gg.size().y * 0.5),
            gg,
            Color32::WHITE.gamma_multiply(hover),
        );
    }

    // favourite star in the picture's bottom-left corner
    let star = Rect::from_min_size(Pos2::new(pic.min.x + 8.0, pic.max.y - 31.0), egui::vec2(26.0, 22.0));
    let on_star = pointer.is_some_and(|p| star.contains(p));
    if is_fav || hover > 0.05 {
        let p = ui.painter();
        let a = if is_fav { 1.0 } else { hover };
        p.rect(
            star,
            Rounding::same(theme::R_SM),
            Color32::from_black_alpha((180.0 * a) as u8),
            Stroke::new(1.0_f32, Color32::from_white_alpha((26.0 * a) as u8)),
        );
        let (icon, color) = if is_fav {
            (Icon::StarFill, theme::FAVORITE)
        } else if on_star {
            (Icon::StarFill, theme::FAVORITE.gamma_multiply(0.85))
        } else {
            (Icon::Star, Color32::from_gray(200).gamma_multiply(a))
        };
        theme::paint_icon(p, star.center(), icon, 12.0, color);
    }

    // style switcher (items with styles): a pill under the rarity pill, a click
    // takes the next style
    let mut on_style = false;
    if styles.len() > 1 {
        let cur = (style as usize).min(styles.len() - 1);
        let txt = format!("{}/{}  {}", cur + 1, styles.len(), styles[cur]);
        let g = theme::galley(ui, &txt, bold_font(10.5), theme::TEXT, w - 50.0);
        let pill = Rect::from_min_size(pic.min + egui::vec2(8.0, 32.0), egui::vec2(g.size().x + 30.0, 20.0));
        on_style = pointer.is_some_and(|p| pill.contains(p));
        let p = ui.painter();
        p.rect(
            pill,
            Rounding::same(10.0),
            Color32::from_black_alpha(if on_style { 220 } else { 168 }),
            Stroke::new(1.0_f32, if on_style { theme::ACCENT_HI } else { Color32::from_white_alpha(24) }),
        );
        theme::paint_icon(p, Pos2::new(pill.min.x + 12.0, pill.center().y), Icon::Palette, 10.5, theme::TEXT_DIM);
        p.galley(Pos2::new(pill.min.x + 22.0, pill.center().y - g.size().y / 2.0), g, theme::TEXT);
    }

    // gem badge pill (Prismatic, Kinetic, or Ethereal gems on this item)
    let mut on_gem = false;
    if let Some((ref txt, dot_rgb)) = gem.pill {
        let g = theme::galley(ui, txt, bold_font(10.5), theme::TEXT, w - 58.0);
        let y_off = if styles.len() > 1 { 56.0 } else { 32.0 };
        let icon_w = 14.0;
        let pill = Rect::from_min_size(pic.min + egui::vec2(8.0, y_off), egui::vec2(g.size().x + icon_w + 15.0, 20.0));
        on_gem = pointer.is_some_and(|p| pill.contains(p));
        let p = ui.painter();
        let dot_col = dot_rgb
            .map(|[r, g, b]| Color32::from_rgb(r, g, b))
            .unwrap_or(theme::ACCENT_HI);
        p.rect(
            pill,
            Rounding::same(10.0),
            Color32::from_black_alpha(if on_gem { 225 } else { 176 }),
            Stroke::new(1.0_f32, if on_gem { dot_col } else { Color32::from_white_alpha(28) }),
        );
        let icon_rect = Rect::from_min_size(
            Pos2::new(pill.min.x + 5.0, pill.center().y - 7.0),
            egui::vec2(icon_w, 14.0),
        );
        paint_dota_gem_icon(ui, icon_rect, gem.kind, gem_textures, 1.0);
        p.galley(Pos2::new(icon_rect.max.x + 5.0, pill.center().y - g.size().y / 2.0), g, theme::TEXT);
    }

    if on_gem_btn {
        on_gem = true;
    }

    let mut action = CardAction::None;
    let resp = if on_gem {
        resp.on_hover_text(crate::tr!(
            "Самоцветы — нажмите, чтобы настроить призматический, кинетический или потусторонний гем",
            "Gems — click to configure prismatic, kinetic, or ethereal gems"
        ))
    } else if on_style {
        resp.on_hover_ui_at_pointer(|ui| {
            ui.label(egui::RichText::new(crate::tr!("Стиль предмета — нажмите, чтобы сменить", "Item style — click to change")).strong());
            for (i, n) in styles.iter().enumerate() {
                let mark = if i as u32 == style { "▶ " } else { "    " };
                ui.label(format!("{mark}{}. {n}", i + 1));
            }
        })
    } else if on_badge {
        resp.on_hover_text(crate::tr!("Открыть 3D-превью", "Open 3D preview"))
    } else if on_star {
        resp.on_hover_text(if is_fav { crate::tr!("Убрать из избранного", "Remove from favorites") } else { crate::tr!("В избранное", "Add to favorites") })
    } else {
        resp.on_hover_ui_at_pointer(|ui| card_tooltip(ui, skin, accent))
    };
    resp.context_menu(|ui| {
        ui.spacing_mut().item_spacing.y = 2.0;
        ui.spacing_mut().button_padding = egui::vec2(10.0, 5.0);
        ui.spacing_mut().interact_size.y = 28.0;
        let fav = if is_fav { crate::tr!("Убрать из избранного", "Remove from favorites") } else { crate::tr!("В избранное", "Add to favorites") };
        if ui.button(fav).clicked() {
            action = CardAction::Favorite;
            ui.close_menu();
        }
        let files = if skin.files.is_empty() {
            crate::tr!("Свои файлы…", "Own files…").to_string()
        } else {
            crate::trf!("Свои файлы ({})…", "Own files ({})…", skin.files.len())
        };
        if ui.button(files).clicked() {
            action = CardAction::Files;
            ui.close_menu();
        }
        if can_3d && ui.button(crate::tr!("3D-превью", "3D preview")).clicked() {
            action = CardAction::Preview;
            ui.close_menu();
        }
        if gem.can_open {
            let glbl = match gem.summary.as_deref() {
                Some(sum) => crate::trf!("Самоцветы ({sum})…", "Gems ({sum})…"),
                None => crate::tr!("Самоцветы…", "Gems…").to_string(),
            };
            if ui.button(glbl).clicked() {
                action = CardAction::Gem;
                ui.close_menu();
            }
        }
        if styles.len() > 1 {
            ui.separator();
            for (i, n) in styles.iter().enumerate() {
                let label = format!("{}  {n}", if i as u32 == style { "◆" } else { "◇" });
                if ui.button(label).clicked() {
                    action = CardAction::Style(i as u32);
                    ui.close_menu();
                }
            }
        }
    });
    if action != CardAction::None {
        return action;
    }
    if !resp.clicked() {
        CardAction::None
    } else if on_gem {
        CardAction::Gem
    } else if on_style {
        CardAction::Style((style + 1) % styles.len() as u32)
    } else if on_badge {
        CardAction::Preview
    } else if on_star {
        CardAction::Favorite
    } else {
        CardAction::Toggle
    }
}

fn card_tooltip(ui: &mut egui::Ui, skin: &Skin, accent: Color32) {
    ui.set_max_width(300.0);
    ui.spacing_mut().item_spacing.y = 3.0;
    ui.label(
        egui::RichText::new(&skin.name)
            .font(bold_font(14.0))
            .color(theme::TEXT),
    );
    let rarity_lbl = catalog::rarity_label(&skin.rarity);
    if !rarity_lbl.is_empty() {
        theme::badge(ui, &rarity_lbl, accent, true);
    }
    ui.add_space(3.0);
    ui.separator();
    ui.add_space(2.0);
    let heroes = skin.hero_names();
    let heroes = if heroes.is_empty() {
        crate::tr!("общий предмет, не для героя", "general item, not for a hero").to_string()
    } else {
        heroes.join(", ")
    };
    let row = |ui: &mut egui::Ui, k: &str, v: &str| {
        ui.horizontal_wrapped(|ui| {
            ui.label(egui::RichText::new(k).size(12.0).color(theme::TEXT_FAINT));
            ui.label(egui::RichText::new(v).size(12.0).color(theme::TEXT_DIM));
        });
    };
    row(ui, crate::tr!("Герой:", "Hero:"), &heroes);
    row(ui, crate::tr!("Слот:", "Slot:"), &catalog::slot_label(&skin.slot));
    let files = if skin.files.is_empty() {
        crate::tr!("нет (нечего применять)", "none (nothing to apply)").to_string()
    } else {
        skin.files.len().to_string()
    };
    row(ui, crate::tr!("Файлов:", "Files:"), &files);
    row(ui, "ID:", &skin.id);
}

/// UV rect that crops an image of `img_aspect` to fill a box of `box_aspect`.
fn cover_uv(img_aspect: f32, box_aspect: f32) -> Rect {
    if img_aspect > box_aspect {
        let u = box_aspect / img_aspect;
        let off = (1.0 - u) / 2.0;
        Rect::from_min_max(Pos2::new(off, 0.0), Pos2::new(off + u, 1.0))
    } else {
        let v = img_aspect / box_aspect;
        let off = (1.0 - v) * 0.4;
        Rect::from_min_max(Pos2::new(0.0, off), Pos2::new(1.0, off + v))
    }
}

/// The middle of a UV rect, `k` times closer.
fn zoom_uv(uv: Rect, k: f32) -> Rect {
    Rect::from_center_size(uv.center(), uv.size() / k.max(0.01))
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


