use super::*;

#[derive(Clone, Copy, PartialEq)]
pub(super) enum View {
    Catalog,
    Heroes,
    Settings,
}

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

/// Hold the game-file lock from the click through handoff to the new process.
pub(super) struct InstallTask {
    pub(super) events: Receiver<crate::update::InstallEvent>,
    pub(super) _guard: std::sync::MutexGuard<'static, ()>,
}

/// Auto-update check and download/install job state.
pub(super) struct UpdateState {
    pub(super) check: Option<Receiver<Option<crate::update::Release>>>,
    pub(super) available: Option<crate::update::Release>,
    pub(super) install: Option<InstallTask>,
    pub(super) install_msg: Option<String>,
    pub(super) dismissed: bool,
}

struct FsProbeCmd {
    dota_path: String,
    memory_swap: bool,
    force_steam_rescan: bool,
}

enum ProbeMsg {
    Update(FsProbeCmd),
    Shutdown,
}

struct FsProbeResult {
    dota_path: String,
    dota_valid: bool,
    has_dota: bool,
    dll_found: bool,
    steam_update: crate::dota::SteamUpdateState,
    lang_pak: Option<crate::lang_pak::LangPakState>,
    boot_audio: Option<String>,
    boot_ui: Option<String>,
    steam_lang_arg: Option<String>,
}

/// Cached filesystem checks refreshed on a background thread (never blocks the UI thread
/// with multi-MB `localconfig.vdf` or VPK directory scans).
pub(super) struct FsProbeCache {
    tx: std::sync::mpsc::Sender<ProbeMsg>,
    rx: Receiver<FsProbeResult>,
    handle: Option<std::thread::JoinHandle<()>>,
    dota_path: String,
    lang_folder: String,
    launch_args: String,
    memory_swap: bool,
    boot_audio: Option<String>,
    boot_ui: Option<String>,
    steam_lang_arg: Option<String>,
    pub(super) dota_valid: bool,
    pub(super) has_dota: bool,
    pub(super) dll_found: bool,
    pub(super) steam_update: crate::dota::SteamUpdateState,
    pub(super) lang_pak: Option<crate::lang_pak::LangPakState>,
    pub(super) lang_res: Option<crate::gamelang::LangResolution>,
}

impl FsProbeCache {
    pub(super) fn new(
        ctx: egui::Context,
        dota_path: String,
        lang_folder: String,
        launch_args: String,
        memory_swap: bool,
        has_dota: bool,
    ) -> Self {
        let dota_valid = Path::new(&dota_path).is_file();
        let dll_found = crate::inject::find_dll().is_some();
        let steam_update = if !dota_path.is_empty() {
            crate::dota::steam_update_state(&dota_path)
        } else {
            crate::dota::SteamUpdateState::Ready
        };
        let (cmd_tx, cmd_rx) = std::sync::mpsc::channel();
        let (res_tx, res_rx) = std::sync::mpsc::channel();
        let initial = FsProbeCmd {
            dota_path: dota_path.clone(),
            memory_swap,
            force_steam_rescan: true,
        };
        let handle = std::thread::Builder::new()
            .name("fs-probe".into())
            .spawn(move || fs_probe_loop(ctx, initial, cmd_rx, res_tx))
            .ok();
        Self {
            tx: cmd_tx,
            rx: res_rx,
            handle,
            dota_path,
            lang_folder,
            launch_args,
            memory_swap,
            boot_audio: None,
            boot_ui: None,
            steam_lang_arg: None,
            dota_valid,
            has_dota,
            dll_found,
            steam_update,
            lang_pak: None,
            lang_res: None,
        }
    }

    fn recompute_lang_res(&mut self) {
        if self.dota_valid && !self.memory_swap {
            let launcher_arg = crate::gamelang::extract_language_flag(&self.launch_args);
            self.lang_res = Some(crate::gamelang::resolve_from_parts(
                &self.lang_folder,
                launcher_arg.as_deref(),
                self.steam_lang_arg.as_deref(),
                self.boot_audio.as_deref(),
                self.boot_ui.as_deref(),
            ));
        } else {
            self.lang_res = None;
        }
    }

    pub(super) fn refresh(
        &mut self,
        dota_path: &str,
        lang_folder: &str,
        launch_args: &str,
        memory_swap: bool,
    ) {
        let mut latest = None;
        while let Ok(res) = self.rx.try_recv() {
            latest = Some(res);
        }
        if let Some(res) = latest {
            if res.dota_path == self.dota_path {
                self.dota_valid = res.dota_valid;
                self.has_dota = res.has_dota;
                self.dll_found = res.dll_found;
                self.steam_update = res.steam_update;
                self.lang_pak = res.lang_pak;
                self.boot_audio = res.boot_audio;
                self.boot_ui = res.boot_ui;
                self.steam_lang_arg = res.steam_lang_arg;
                self.recompute_lang_res();
            }
        }

        let path_changed = self.dota_path != dota_path;
        let mode_changed = self.memory_swap != memory_swap;
        let args_or_lang_changed =
            self.lang_folder != lang_folder || self.launch_args != launch_args;

        if path_changed || mode_changed {
            self.dota_path = dota_path.to_string();
            self.lang_folder = lang_folder.to_string();
            self.launch_args = launch_args.to_string();
            self.memory_swap = memory_swap;
            if path_changed {
                self.boot_audio = None;
                self.boot_ui = None;
                self.steam_lang_arg = None;
                self.lang_pak = None;
                self.lang_res = None;
            } else {
                self.recompute_lang_res();
            }
            let _ = self.tx.send(ProbeMsg::Update(FsProbeCmd {
                dota_path: self.dota_path.clone(),
                memory_swap: self.memory_swap,
                force_steam_rescan: path_changed || !memory_swap,
            }));
        } else if args_or_lang_changed {
            // Pure in-memory re-evaluation on keystrokes: zero disk I/O on the UI thread.
            self.lang_folder = lang_folder.to_string();
            self.launch_args = launch_args.to_string();
            self.recompute_lang_res();
        }
    }

    pub(super) fn refresh_lang_pak(&mut self, dota_path: &str) {
        self.dota_path = dota_path.to_string();
        let _ = self.tx.send(ProbeMsg::Update(FsProbeCmd {
            dota_path: self.dota_path.clone(),
            memory_swap: self.memory_swap,
            force_steam_rescan: false,
        }));
    }

    pub(super) fn shutdown(&mut self) {
        let _ = self.tx.send(ProbeMsg::Shutdown);
        if let Some(h) = self.handle.take() {
            let _ = h.join();
        }
    }
}

impl Drop for FsProbeCache {
    fn drop(&mut self) {
        self.shutdown();
    }
}

type ProbeKey = (
    bool,
    bool,
    bool,
    crate::dota::SteamUpdateState,
    Option<crate::lang_pak::LangPakState>,
    Option<String>,
    Option<String>,
    Option<String>,
);

struct FsProbeWorker {
    ctx: egui::Context,
    res_tx: std::sync::mpsc::Sender<FsProbeResult>,
    cached_steam_arg: Option<String>,
    last_steam_scan: Option<Instant>,
    last_sent: Option<ProbeKey>,
}

impl FsProbeWorker {
    fn run(&mut self, st: &FsProbeCmd, force_steam: bool, force_send: bool) {
        const STEAM_RESCAN: Duration = Duration::from_secs(30);
        let dota_valid = Path::new(&st.dota_path).is_file();
        let has_dota = vpk::game_dir_from_exe(&st.dota_path).is_some();
        let dll_found = crate::inject::find_dll().is_some();
        // Always inspect Steam manifest/registry when dota_path is configured, even if
        // `dota2.exe` is missing (`FilesDamaged` / mid-repair).
        let steam_update = if !st.dota_path.is_empty() {
            crate::dota::steam_update_state(&st.dota_path)
        } else {
            crate::dota::SteamUpdateState::Ready
        };
        let (lang_pak, boot_audio, boot_ui, steam_lang_arg) = if !st.memory_swap && dota_valid {
            let lp = crate::lang_pak::active_state(&st.dota_path);
            let (ba, bu) = crate::gamelang::read_boot_languages(&st.dota_path);
            let need_steam = force_steam
                || self
                    .last_steam_scan
                    .is_none_or(|t| t.elapsed() >= STEAM_RESCAN);
            if need_steam {
                self.cached_steam_arg = crate::gamelang::read_steam_launch_language(&st.dota_path);
                self.last_steam_scan = Some(Instant::now());
            }
            (lp, ba, bu, self.cached_steam_arg.clone())
        } else {
            (None, None, None, None)
        };
        let key: ProbeKey = (
            dota_valid,
            has_dota,
            dll_found,
            steam_update,
            lang_pak.clone(),
            boot_audio.clone(),
            boot_ui.clone(),
            steam_lang_arg.clone(),
        );
        if force_send || self.last_sent.as_ref() != Some(&key) {
            self.last_sent = Some(key);
            let _ = self.res_tx.send(FsProbeResult {
                dota_path: st.dota_path.clone(),
                dota_valid,
                has_dota,
                dll_found,
                steam_update,
                lang_pak,
                boot_audio,
                boot_ui,
                steam_lang_arg,
            });
            self.ctx.request_repaint();
        }
    }
}

fn fs_probe_loop(
    ctx: egui::Context,
    mut state: FsProbeCmd,
    cmd_rx: Receiver<ProbeMsg>,
    res_tx: std::sync::mpsc::Sender<FsProbeResult>,
) {
    const POLL: Duration = Duration::from_secs(3);
    let mut worker = FsProbeWorker {
        ctx,
        res_tx,
        cached_steam_arg: None,
        last_steam_scan: None,
        last_sent: None,
    };

    worker.run(&state, true, true);
    loop {
        match cmd_rx.recv_timeout(POLL) {
            Ok(ProbeMsg::Shutdown) | Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => break,
            Ok(ProbeMsg::Update(mut next)) => {
                // Drain queued updates to coalesce rapid changes.
                while let Ok(msg) = cmd_rx.try_recv() {
                    match msg {
                        ProbeMsg::Shutdown => return,
                        ProbeMsg::Update(newer) => {
                            let force = next.force_steam_rescan || newer.force_steam_rescan;
                            next = newer;
                            next.force_steam_rescan = force;
                        }
                    }
                }
                if next.dota_path != state.dota_path {
                    worker.cached_steam_arg = None;
                    worker.last_steam_scan = None;
                    worker.last_sent = None;
                }
                let force = next.force_steam_rescan;
                state = next;
                worker.run(&state, force, true);
            }
            Err(std::sync::mpsc::RecvTimeoutError::Timeout) => {
                worker.run(&state, false, false);
            }
        }
    }
}

/// Active catalog / hero view filters and sort state.
pub(super) struct FilterState {
    pub(super) search: String,
    pub(super) hero: String,
    pub(super) slot: String,
    pub(super) rarity: Option<String>,
    pub(super) only_selected: bool,
    pub(super) only_favorites: bool,
    pub(super) sort: SortMode,
}

impl FilterState {
    pub(super) fn new(hero: String) -> Self {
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

    pub(super) fn any_active(&self, include_search: bool) -> bool {
        (include_search && !self.search.is_empty())
            || !self.hero.is_empty()
            || !self.slot.is_empty()
            || self.rarity.is_some()
            || self.only_selected
            || self.only_favorites
    }

    pub(super) fn clear(&mut self) {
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
    ChooseSwapMode {
        memory_swap: bool,
    },
    LaunchBlocked {
        title: String,
        message: String,
        open_steam: bool,
        just_opened: bool,
    },
    ConfirmRestart,
    ConfirmRevert,
    Files {
        id: String,
        donor_draft: String,
    },
    Gem(String),
    RenamePreset {
        id: u64,
        draft: String,
        need_focus: bool,
    },
    ConfirmClearPreset(u64),
    ConfirmDeletePreset(u64),
}

/// Open modal dialog and shared transient gem-picker tab/search state.
pub(super) struct ModalState {
    pub(super) active: Option<ActiveModal>,
    pub(super) gem_tab: GemTab,
    pub(super) gem_search: String,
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

pub(super) struct DecodedGemTextures {
    pub(super) color_base: egui::ColorImage,
    pub(super) color_mask: egui::ColorImage,
    pub(super) kinetic: Option<egui::ColorImage>,
    pub(super) ethereal: Option<egui::ColorImage>,
    pub(super) socket_empty: Option<egui::ColorImage>,
    pub(super) socket_full: Option<egui::ColorImage>,
    pub(super) gem_stat_empty: Option<egui::ColorImage>,
}

pub(super) enum GemTexturesState {
    Ready(GemTextures),
    Loading {
        rx: Receiver<Option<DecodedGemTextures>>,
        prev_fails: u32,
    },
    Failed {
        at: Instant,
        fails: u32,
    },
}

pub(super) type GemTexturesCache = (String, GemTexturesState);
pub(super) type HeroSetsKey = (String, bool, u64, u64);
pub(super) type HeroSetCard = (Skin, Vec<String>);
pub(super) type HeroAbilityCard = (crate::ability_fx::SlotInfo, Vec<usize>);

#[derive(Clone, PartialEq, Eq)]
pub(super) struct CatalogFilterKey {
    pub(super) catalog_rev: u64,
    pub(super) query: String,
    pub(super) hero: String,
    pub(super) slot: String,
    pub(super) rarity: Option<String>,
    pub(super) only_selected: bool,
    pub(super) only_favorites: bool,
    pub(super) sort: SortMode,
    pub(super) selected_rev: Option<(u64, usize)>,
    pub(super) favorites: BTreeSet<String>,
}

pub(super) struct HeroPickerCache {
    pub(super) tiles: Vec<(String, Option<String>, usize, usize)>,
    pub(super) equipped_heroes: usize,
}

#[derive(Clone, PartialEq, Eq)]
pub(super) struct HeroSlotsKey {
    pub(super) hero: String,
    pub(super) persona: bool,
    pub(super) catalog_rev: u64,
    pub(super) gd_id: usize,
}

pub(super) struct HeroSlotsCache {
    pub(super) all_indices: Vec<usize>,
    pub(super) skin_indices: Vec<usize>,
    pub(super) has_persona: bool,
    pub(super) persona_name: Option<String>,
    pub(super) portrait: Option<String>,
    pub(super) slots: Vec<String>,
    pub(super) slot_indices: std::collections::HashMap<String, Vec<usize>>,
}

#[derive(Clone, PartialEq, Eq)]
pub(super) struct HeroOptionsKey {
    pub(super) hero: String,
    pub(super) persona: bool,
    pub(super) slot: String,
    pub(super) rarity: Option<String>,
    pub(super) sort: SortMode,
    pub(super) catalog_rev: u64,
    pub(super) gd_id: usize,
}

#[derive(Clone, PartialEq, Eq)]
pub(super) struct HeroAbilityCardsKey {
    pub(super) hero: String,
    pub(super) persona: bool,
    pub(super) rarity: Option<String>,
    pub(super) sort: SortMode,
    pub(super) catalog_rev: u64,
    pub(super) ability_fx_ver: u64,
}

pub(super) enum PreviewRequest {
    /// "3D" on a card: the item on its hero, or alone for general items.
    Item(String),
    /// The hero page's automatically displayed outfit.
    Hero { hero: String, persona: bool },
}

pub(super) struct HeroPreviewInput {
    pub(super) hero: String,
    pub(super) persona: bool,
    pub(super) dota_path: String,
    pub(super) store_rev: u64,
    pub(super) active: usize,
    pub(super) catalog_rev: u64,
}

pub(super) fn profile_at(profiles: &[Profile], idx: usize) -> &Profile {
    static FALLBACK: std::sync::OnceLock<Profile> = std::sync::OnceLock::new();
    profiles
        .get(idx)
        .unwrap_or_else(|| FALLBACK.get_or_init(Profile::default))
}

pub(super) type PreviewSyncKey = (u64, u64, usize, String, bool, Option<String>);

pub(super) struct CatalogState {
    pub(super) error: Option<String>,
    /// Running catalog refresh (gencatalog), if any.
    pub(super) job: Option<Receiver<Result<PathBuf, String>>>,
    /// First-start catalog setup was started.
    pub(super) setup_started: bool,
    /// Dota build id when the game was updated after the last catalog refresh.
    pub(super) outdated: Option<String>,
    /// Monotonic counter incremented when `catalog` is reloaded.
    pub(super) rev: u64,
    /// Cached present rarities for the current catalog revision.
    pub(super) cached_rarities: (u64, Vec<String>),
    /// Cached filtered and sorted indices into `catalog.skins` for the Catalog view.
    pub(super) filter_cache: Option<(CatalogFilterKey, Vec<usize>)>,
    /// Cached gem socket textures keyed by `dota_path` (failures back off and stop after a few retries).
    pub(super) gem_textures: Option<GemTexturesCache>,
}

pub(super) struct PersistState {
    pub(super) store: Arc<crate::profile_ops::SharedStore>,
    pub(super) store_rev: u64,
    pub(super) saves: persistence::ConfigSaves,
    pub(super) applied_dota_path: String,
    /// Do not persist a half-typed or rejected override path.
    pub(super) mod_dir_draft: String,
    /// Override folder currently mounted in gameinfo.gi.
    pub(super) mounted_mod_dir: PathBuf,
    /// Files attached by the user, per item id.
    pub(super) custom: config::CustomFiles,
}

pub(super) struct PatchWatchState {
    pub(super) watcher: crate::patch_watch::PatchWatcher,
    pub(super) steam_inf: Option<crate::patch_watch::SteamInf>,
    pub(super) last_repair: crate::patch_watch::RepairStatus,
    pub(super) impact: crate::update_impact::UpdateImpactReport,
    pub(super) banner_dismissed: bool,
    pub(super) checking: bool,
}

pub(super) struct RuntimeState {
    pub(super) dota_running: Arc<AtomicBool>,
    /// Keep a failed startup recovery visible across background status updates.
    pub(super) recovery_error: Option<String>,
    pub(super) names: Arc<crate::card::ItemNames>,
    pub(super) import: Option<imports::ImportTask>,
    pub(super) job: Option<Receiver<job::Msg>>,
    pub(super) job_is_launch: bool,
    pub(super) update: UpdateState,
    pub(super) patch: PatchWatchState,
    /// Windows system tray icon.
    pub(super) tray: Option<crate::tray::Tray>,
    pub(super) fs_probe: FsProbeCache,
}

impl RuntimeState {
    pub(super) fn busy(&self) -> bool {
        self.job.is_some() || self.update.install.is_some() || self.import.is_some()
    }
}

pub(super) struct HeroViewState {
    /// Slot opened on the hero screen.
    pub(super) slot: Option<String>,
    /// Hero screen shows persona slots instead of the normal look.
    pub(super) persona: bool,
    /// Hero picker: show only heroes with at least one equipped item in the active preset.
    pub(super) only_equipped: bool,
    /// The Heroes tab's sets of one hero, as cards: (hero, persona, bundles version,
    /// catalog revision) -> (card, members). Worked out once, not every frame.
    pub(super) sets: Option<(HeroSetsKey, Vec<HeroSetCard>)>,
    /// Cached hero picker tiles keyed by `(catalog_rev, store_rev, active_idx)`.
    pub(super) picker_cache: Option<((u64, u64, usize), HeroPickerCache)>,
    /// Cached hero slot bucketing keyed by `(hero, persona, catalog_rev, gd_loaded)`.
    pub(super) slots_cache: Option<(HeroSlotsKey, HeroSlotsCache)>,
    /// Cached sorted/filtered option indices for the active hero slot.
    pub(super) options_cache: Option<(HeroOptionsKey, Vec<usize>)>,
    /// Cached sorted/filtered ability-effect card indices for the active hero.
    pub(super) ability_cards_cache: Option<(HeroAbilityCardsKey, Vec<HeroAbilityCard>)>,
    /// Letters typed on the hero picker (type-to-find) and when the last one came.
    pub(super) typed: String,
    pub(super) typed_at: Instant,
}

pub(super) struct PreviewHostState {
    pub(super) item: Option<Preview>,
    pub(super) hero: Option<Preview>,
    pub(super) hero_input: Option<HeroPreviewInput>,
    pub(super) hero_error: Option<String>,
    /// Dirty-check key for `sync_preview`: `(store_rev, catalog_rev, active_idx, hero, persona, forced)`.
    pub(super) sync_key: Option<PreviewSyncKey>,
    /// Preview to open on the next frame (needs the GL context).
    pub(super) pending: Option<PreviewRequest>,
}
