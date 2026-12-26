use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Mutex;

// Keep the bytes we actually read or saved. The launcher owns one config,
// profile list and attachment map. A temporary read error must not turn a
// later autosave into permission to replace a different version.
#[derive(Default)]
struct Snapshot {
    primary: Option<Vec<u8>>,
    recovery: Option<Vec<u8>>,
}

type Snapshots = BTreeMap<PathBuf, Result<Snapshot, String>>;
static JSON_FILES: Mutex<Snapshots> = Mutex::new(BTreeMap::new());
static NEXT_PROFILE_ID: AtomicU64 = AtomicU64::new(1);

pub fn next_profile_id() -> u64 {
    NEXT_PROFILE_ID.fetch_add(1, Ordering::Relaxed)
}

#[derive(Serialize, Deserialize, Clone, Copy, Debug, Default, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum FileMountMode {
    /// Mount via `game/dota_<AudioLanguage>/pakNN_dir.vpk` + `boot.vcfg` without editing `gameinfo.gi`.
    #[default]
    LanguageFolder,
    /// Legacy/custom folder mounted via `game/dota/gameinfo.gi`.
    GameInfo,
}

fn default_true() -> bool {
    true
}

#[derive(Serialize, Deserialize, Clone)]
#[serde(default)]
pub struct Config {
    /// Full path to dota2.exe
    pub dota_path: String,
    /// Folder where override files are written in `GameInfo` mode (relative to Dota install or absolute).
    pub mod_dir: String,
    /// Extra launch arguments, e.g. "-novid -console"
    pub launch_args: String,
    /// Pack preset files into pak01_dir.vpk instead of loose files (`GameInfo` mode).
    pub pack_vpk: bool,
    /// Apply presets in memory (changer.dll injected into dota2.exe), the
    /// default; `false` = file mode, override files in the game folder.
    pub memory_swap: bool,
    /// Whether the user has completed the initial swap-mode selection.
    /// Fresh installs (`Config::default()`) start with `false` to show the chooser;
    /// legacy `config.json` files missing this field deserialize as `true`.
    #[serde(default = "default_true")]
    pub swap_mode_chosen: bool,
    /// How file mode mounts its override pack (`LanguageFolder` avoids editing `gameinfo.gi`).
    pub file_mount: FileMountMode,
    /// Explicit Dota voice folder override (`"russian"`, `"schinese"`, `"koreana"`), or empty for auto.
    pub lang_folder: String,
    /// Index of the selected preset.
    pub active_profile: usize,
    /// Interface language: "ru", "en" or empty = as Windows (i18n.rs).
    pub language: String,
    /// Last opened hero on the Heroes tab, restored on start.
    pub ui_hero: String,
    /// Starred item ids.
    pub favorites: std::collections::BTreeSet<String>,
    /// Dota build id (appmanifest_570.acf) the catalog was last refreshed for.
    pub catalog_build: String,
    /// Item id -> model path that is actually loaded in game, used when the
    /// hero has no default file for that slot (see extract::requests).
    #[serde(default)]
    pub override_targets: std::collections::BTreeMap<String, String>,
    /// Hide the launcher into the system tray after launching Dota 2.
    pub minimize_to_tray_on_launch: bool,
}

impl Default for Config {
    fn default() -> Self {
        Self {
            dota_path: String::new(),
            mod_dir: String::new(),
            launch_args: "-novid".to_string(),
            pack_vpk: true,
            memory_swap: true,
            swap_mode_chosen: false,
            file_mount: FileMountMode::LanguageFolder,
            lang_folder: String::new(),
            active_profile: 0,
            language: String::new(),
            ui_hero: String::new(),
            favorites: Default::default(),
            catalog_build: String::new(),
            override_targets: Default::default(),
            minimize_to_tray_on_launch: false,
        }
    }
}

#[derive(Serialize, Deserialize, Clone, Debug, Default, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum EtherealTarget {
    /// Attach the effect to the whole hero body.
    #[default]
    Hero,
    /// Attach the effect directly to the socketed item's own wearable model (any slot).
    Item,
    /// Legacy alias for `Slot("weapon")` (kept for backward compatibility with saved profiles).
    Weapon,
    /// Attach the effect to a specific hero wearable slot (e.g. `"weapon"`, `"head"`, `"back"`, `"shoulder"`, `"arms"`, `"armor"`, `"mount"`).
    Slot(String),
}

impl EtherealTarget {
    /// Returns the explicit target slot name if this target refers to a specific hero slot
    /// (`Weapon` -> `"weapon"`, `Slot(s)` -> `s`).
    pub fn slot_name(&self) -> Option<&str> {
        match self {
            EtherealTarget::Weapon => Some("weapon"),
            EtherealTarget::Slot(s) if !s.trim().is_empty() => Some(s.as_str()),
            _ => None,
        }
    }
}

#[derive(Serialize, Deserialize, Clone, Debug, Default, PartialEq, Eq)]
pub struct EtherealPick {
    /// Particle effect ID from `items_game.txt` `attribute_controlled_attached_particles`
    /// (e.g. `826` = Frostbloom, `15` = Ethereal Flame).
    pub effect: u32,
    /// Optional prismatic gem colour name (`"UnusualBrightPurple"`, etc.) for colourable ethereal gems.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub color: Option<String>,
    /// Whether to attach the effect to the hero body or the weapon model.
    #[serde(default)]
    pub target: EtherealTarget,
}

#[derive(Serialize, Deserialize, Clone, Default, PartialEq)]
pub struct Profile {
    /// Ephemeral per-session stable identifier used for UI widget and modal IDs.
    #[serde(skip)]
    pub id: u64,
    pub name: String,
    pub skins: Vec<String>,
    /// Chosen style per item name, matching styles::set and visuals::with_styles.
    #[serde(default)]
    pub styles: std::collections::BTreeMap<String, u32>,
    /// Chosen prismatic gem per item id: the colour's name ("UnusualDungeonDoom"),
    /// picked on Dota's item page (see gems.rs). Absent = the item's own gem.
    #[serde(default)]
    pub gems: std::collections::BTreeMap<String, String>,
    /// Socketed kinetic gem IDs (`asset_modifiers` IDs) per item id or `"hero:<Hero>"`.
    #[serde(default)]
    pub kinetic_gems: std::collections::BTreeMap<String, Vec<u32>>,
    /// Socketed ethereal / unusual effect gem per item id or `"hero:<Hero>"`.
    #[serde(default)]
    pub ethereal_gems: std::collections::BTreeMap<String, EtherealPick>,
    /// Chosen ability-effect override per `"{hero}|{slot}"` -> catalog item id
    /// (independent of the worn wearable model, like Dota 2's Ability Effects).
    #[serde(default)]
    pub ability_effects: std::collections::BTreeMap<String, String>,
    /// Regular hero items equipped into a persona slot via `CanEquipFromSlotType`
    /// (`"{hero}|{persona_slot}"` -> catalog item id).
    #[serde(default)]
    pub persona_items: std::collections::BTreeMap<String, String>,
}

impl Profile {
    /// Whether the preset has no selections across items, styles, gems, ability effects, or persona slots.
    pub fn is_empty(&self) -> bool {
        self.skins.is_empty()
            && self.gems.is_empty()
            && self.kinetic_gems.is_empty()
            && self.ethereal_gems.is_empty()
            && self.ability_effects.is_empty()
            && self.persona_items.is_empty()
            && self.styles.is_empty()
    }

    /// Styles use item names, gems use item IDs. Keep canonical values when both
    /// keys are present and leave unknown entries untouched.
    pub fn normalize_keys(&mut self, catalog: &crate::catalog::Catalog) -> bool {
        if catalog.skins.is_empty() {
            return false;
        }
        let worn: std::collections::HashSet<&str> = self.skins.iter().map(String::as_str).collect();
        let resolve = |key: &str| -> Option<String> {
            if key.starts_with("hero:") || catalog.get(key).is_some() {
                return None;
            }
            let candidates = catalog.skins_by_name(key);
            let matched = candidates
                .iter()
                .copied()
                .find(|s| s.name == key && worn.contains(s.id.as_str()))
                .or_else(|| candidates.into_iter().find(|s| s.name == key))?;
            (matched.id != key).then(|| matched.id.clone())
        };

        let mut changed = false;

        let legacy_styles: Vec<_> = self
            .styles
            .keys()
            .filter_map(|key| {
                let skin = catalog.get(key)?;
                (skin.name != *key
                    && !skin.name.is_empty()
                    && catalog.skins_by_name(key).is_empty())
                .then(|| (key.clone(), skin.name.clone()))
            })
            .collect();
        for (old, name) in legacy_styles {
            if let Some(style) = self.styles.remove(&old) {
                self.styles.entry(name).or_insert(style);
                changed = true;
            }
        }

        let gem_moves: Vec<(String, String)> = self
            .gems
            .keys()
            .filter_map(|k| resolve(k).map(|id| (k.clone(), id)))
            .collect();
        for (old, id) in gem_moves {
            if let Some(val) = self.gems.remove(&old) {
                self.gems.entry(id).or_insert(val);
                changed = true;
            }
        }

        let eth_moves: Vec<(String, String)> = self
            .ethereal_gems
            .keys()
            .filter_map(|k| resolve(k).map(|id| (k.clone(), id)))
            .collect();
        for (old, id) in eth_moves {
            if let Some(val) = self.ethereal_gems.remove(&old) {
                self.ethereal_gems.entry(id).or_insert(val);
                changed = true;
            }
        }

        let kin_moves: Vec<(String, String)> = self
            .kinetic_gems
            .keys()
            .filter_map(|k| resolve(k).map(|id| (k.clone(), id)))
            .collect();
        for (old, id) in kin_moves {
            if let Some(vals) = self.kinetic_gems.remove(&old) {
                let dst = self.kinetic_gems.entry(id).or_default();
                for v in vals {
                    if !dst.contains(&v) {
                        dst.push(v);
                    }
                }
                changed = true;
            }
        }

        changed
    }
}

pub const APP_DIR_NAME: &str = "WinCache_4f2a";
const LEGACY_APP_DIR_NAME: &str = "dota-skins";

/// Once per launcher start, before reading config: try to move the legacy
/// `%APPDATA%\dota-skins` folder to the neutral name. If the rename fails the
/// folder stays in place and `app_dir()` keeps using it (no empty-profile reset).
pub fn migrate_legacy_app_dir() {
    let Ok(appdata) = std::env::var("APPDATA") else {
        return;
    };
    let base = PathBuf::from(appdata);
    let old = base.join(LEGACY_APP_DIR_NAME);
    let new = base.join(APP_DIR_NAME);
    if !new.exists() && old.is_dir() {
        let _ = std::fs::rename(&old, &new);
    }
}

/// Active launcher data folder. Prefers the neutral name; falls back to the
/// legacy folder while it still exists (e.g. a failed migration rename).
pub fn app_dir() -> PathBuf {
    let base = std::env::var("APPDATA")
        .map(PathBuf::from)
        .unwrap_or_else(|_| PathBuf::from("."));
    let new = base.join(APP_DIR_NAME);
    let old = base.join(LEGACY_APP_DIR_NAME);
    if !new.exists() && old.is_dir() {
        old
    } else {
        new
    }
}

/// Removes diagnostic logs left by builds that logged inside the game process.
pub fn cleanup_legacy_logs() {
    let dir = app_dir();
    for name in ["model_swap.log", "model_swap.prev.log"] {
        let _ = std::fs::remove_file(dir.join(name));
    }
}

/// Places where an `assets` folder with `catalog.json` may live.
/// Never walks up into parent source trees so running from `dist\` or `target\`
/// cannot overwrite the tracked demo `assets/catalog.json` in a git repo.
pub fn assets_candidates() -> Vec<PathBuf> {
    let mut list: Vec<PathBuf> = Vec::new();

    if let Ok(exe) = std::env::current_exe() {
        if let Some(exe_dir) = exe.parent() {
            // Portable `assets\` next to the launcher exe (skip Cargo source-tree dirs).
            if !exe_dir.join("Cargo.toml").is_file() {
                list.push(exe_dir.join("assets"));
            }
        }
    }

    list.push(app_dir().join("assets"));
    let mut seen = std::collections::HashSet::new();
    list.retain(|p| seen.insert(p.clone()));
    // Both the UI and background readers try the newest candidate first.
    // Missing or unreadable metadata must not hide another valid catalog.
    list.sort_by_cached_key(|dir| {
        std::cmp::Reverse(
            std::fs::metadata(dir.join("catalog.json"))
                .and_then(|m| m.modified())
                .ok(),
        )
    });
    list
}

/// The first candidate by date, before checking the catalog itself.
#[cfg(test)]
pub fn assets_dir() -> PathBuf {
    assets_candidates()
        .into_iter()
        .find(|dir| dir.join("catalog.json").is_file())
        .unwrap_or_else(|| app_dir().join("assets"))
}

fn config_file() -> PathBuf {
    app_dir().join("config.json")
}

fn profiles_file() -> PathBuf {
    app_dir().join("profiles.json")
}

fn ensure_app_dir() -> Result<(), String> {
    std::fs::create_dir_all(app_dir()).map_err(|e| format!("cannot create app dir: {e}"))
}

pub fn load_config() -> Config {
    let mut cfg: Config = load_json(&config_file(), false);

    if cfg.dota_path.is_empty() {
        if let Some(found) = detect_dota() {
            cfg.dota_path = found.to_string_lossy().to_string();
        }
    }
    cfg
}

#[derive(Debug)]
pub enum SaveError {
    /// A later read or atomic replace may succeed without user intervention.
    Io(String),
    /// Never schedule an automatic retry of a snapshot conflict or corrupt file.
    Blocked(String),
}

impl From<String> for SaveError {
    fn from(error: String) -> Self {
        Self::Io(error)
    }
}

impl From<SaveError> for String {
    fn from(error: SaveError) -> Self {
        match error {
            SaveError::Io(message) | SaveError::Blocked(message) => message,
        }
    }
}

pub fn save_config(cfg: &Config) -> Result<(), SaveError> {
    ensure_app_dir()?;
    save_json(&config_file(), cfg, false)
}

pub fn load_profiles() -> Vec<Profile> {
    load_profiles_from(&profiles_file())
}

fn load_profiles_from(path: &Path) -> Vec<Profile> {
    load_json(path, true)
}

pub fn save_profiles(profiles: &[Profile]) -> Result<(), String> {
    ensure_app_dir()?;
    save_profiles_to(&profiles_file(), profiles)
}

fn read_existing(path: &Path) -> Result<Option<Vec<u8>>, String> {
    let mut retries = 2;
    loop {
        match std::fs::read(path) {
            Ok(bytes) => return Ok(Some(bytes)),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
            // Windows sharing / byte-range lock violations can be short-lived.
            Err(e) if retries > 0 && matches!(e.raw_os_error(), Some(32 | 33)) => {
                retries -= 1;
                std::thread::sleep(std::time::Duration::from_millis(25));
            }
            Err(e) => return Err(format!("{}: {e}", path.display())),
        }
    }
}

fn read_json<T: serde::de::DeserializeOwned + Default>(
    path: &Path,
    backup: bool,
) -> Result<(T, Snapshot), String> {
    let primary = read_existing(path)?;
    let parse = |p: &Path, bytes: &[u8]| {
        serde_json::from_slice::<T>(bytes).map_err(|e| format!("{}: {e}", p.display()))
    };
    let parsed = primary
        .as_deref()
        .map(|bytes| parse(path, bytes))
        .transpose();
    if backup && !matches!(&parsed, Ok(Some(_))) {
        let other = path.with_extension("json.bak");
        if let Some(bytes) = read_existing(&other)? {
            let value = parse(&other, &bytes)?;
            return Ok((
                value,
                Snapshot {
                    primary,
                    recovery: Some(bytes),
                },
            ));
        }
    }
    Ok((
        parsed?.unwrap_or_default(),
        Snapshot {
            primary,
            recovery: None,
        },
    ))
}

fn load_json<T: serde::de::DeserializeOwned + Default>(path: &Path, backup: bool) -> T {
    let mut files = JSON_FILES.lock().unwrap_or_else(|e| e.into_inner());
    match read_json(path, backup) {
        Ok((value, snapshot)) => {
            files.insert(path.to_owned(), Ok(snapshot));
            value
        }
        Err(e) => {
            // A second read in the same process can reuse a known good version.
            // Saving it still requires an exact match on disk.
            if let Some(Ok(snapshot)) = files.get(path) {
                if let Some(bytes) = snapshot.recovery.as_ref().or(snapshot.primary.as_ref()) {
                    if let Ok(value) = serde_json::from_slice(bytes) {
                        return value;
                    }
                }
            }
            let message = crate::trf!(
                "Сохранение приостановлено. Проверьте файл и перезапустите лаунчер. {e}",
                "Saving paused. Check the file and restart the launcher. {e}"
            );
            files.insert(path.to_owned(), Err(message));
            T::default()
        }
    }
}

pub fn load_error() -> Option<String> {
    let files = JSON_FILES.lock().unwrap_or_else(|e| e.into_inner());
    [config_file(), profiles_file(), custom_file()]
        .iter()
        .find_map(|path| files.get(path)?.as_ref().err().cloned())
}

fn check_snapshot(files: &Snapshots, path: &Path, backup: bool) -> Result<(), SaveError> {
    let empty = Snapshot::default();
    let expected = match files.get(path) {
        Some(Ok(s)) => s,
        Some(Err(message)) => return Err(SaveError::Blocked(message.clone())),
        None => &empty, // Direct first save is safe only when the file is absent.
    };
    if read_existing(path)? != expected.primary
        || (backup
            && (expected.primary.is_none() || expected.recovery.is_some())
            && read_existing(&path.with_extension("json.bak"))? != expected.recovery)
    {
        return Err(SaveError::Blocked(crate::trf!(
            "Файл {} изменён извне. Перезапустите лаунчер перед сохранением.",
            "{} changed on disk. Restart the launcher before saving.",
            path.display()
        )));
    }
    Ok(())
}

fn save_json(
    path: &Path,
    value: &(impl Serialize + ?Sized),
    backup: bool,
) -> Result<(), SaveError> {
    let raw = serde_json::to_vec_pretty(value).map_err(|e| SaveError::Blocked(e.to_string()))?;
    let mut files = JSON_FILES.lock().unwrap_or_else(|e| e.into_inner());
    check_snapshot(&files, path, backup)?;
    if let Some(Ok(snapshot)) = files.get(path) {
        if snapshot.primary.as_deref() == Some(&raw) {
            return Ok(());
        }
        if let (true, Some(bytes)) = (backup, &snapshot.primary) {
            // Rotating a damaged primary over its recovery copy loses both.
            let suffix = if snapshot.recovery.is_some() {
                "corrupt.bak"
            } else {
                "json.bak"
            };
            let other = path.with_extension(suffix);
            atomic_write(&other, bytes).map_err(|e| format!("{}: {e}", other.display()))?;
        }
    }
    atomic_write(path, &raw).map_err(|e| format!("{}: {e}", path.display()))?;
    files.insert(
        path.to_owned(),
        Ok(Snapshot {
            primary: Some(raw),
            recovery: None,
        }),
    );
    Ok(())
}

fn save_profiles_to(path: &Path, profiles: &[Profile]) -> Result<(), String> {
    save_json(path, profiles, true).map_err(Into::into)
}

/// Atomically replaces `path` via write -> sync_all -> MoveFileExW(MOVEFILE_REPLACE_EXISTING).
pub(crate) fn atomic_write(path: &Path, data: &[u8]) -> Result<(), String> {
    use std::io::Write;
    atomic_write_with(path, |file| file.write_all(data))
}

/// Streams to a new sibling file, then publishes it only after a successful sync.
pub(crate) fn atomic_write_with(
    path: &Path,
    write: impl FnOnce(&mut std::fs::File) -> std::io::Result<()>,
) -> Result<(), String> {
    static SEQ: AtomicU64 = AtomicU64::new(0);
    let (tmp, mut f) = loop {
        let n = SEQ.fetch_add(1, Ordering::Relaxed);
        let tmp = path.with_extension(format!("tmp.{}.{n}", std::process::id()));
        match std::fs::File::create_new(&tmp) {
            Ok(file) => break (tmp, file),
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => continue,
            Err(e) => return Err(e.to_string()),
        }
    };
    let result = write(&mut f).and_then(|_| f.sync_all());
    drop(f);

    if let Err(err) = result.and_then(|_| crate::win::move_file_replace(&tmp, path)) {
        let _ = std::fs::remove_file(&tmp);
        return Err(err.to_string());
    }
    Ok(())
}

// ---------------------------------------------------------------- own files

/// Item id -> files the user attached (copied into %APPDATA%\dota-skins\custom).
pub type CustomFiles = std::collections::BTreeMap<String, Vec<crate::catalog::FileMap>>;

fn custom_file() -> PathBuf {
    app_dir().join("custom_files.json")
}

/// Folder that holds the user's copies for one item.
pub fn custom_dir(item_id: &str) -> PathBuf {
    let safe: String = item_id
        .chars()
        .map(|c| {
            if c.is_alphanumeric() || c == '-' || c == '_' {
                c
            } else {
                '_'
            }
        })
        .collect();
    app_dir().join("custom").join(safe)
}

pub fn load_custom_files() -> CustomFiles {
    load_json(&custom_file(), false)
}

pub fn check_custom_writable() -> Result<(), String> {
    let files = JSON_FILES.lock().unwrap_or_else(|e| e.into_inner());
    check_snapshot(&files, &custom_file(), false).map_err(Into::into)
}

pub fn save_custom_files(files: &CustomFiles) -> Result<(), String> {
    ensure_app_dir()?;
    save_json(&custom_file(), files, false).map_err(Into::into)
}

/// Steam build id of the installed Dota 2 (from appmanifest_570.acf).
pub fn dota_build_id(dota_exe: &str) -> Option<String> {
    let steamapps = Path::new(dota_exe).ancestors().find(|p| {
        p.file_name()
            .is_some_and(|n| n.eq_ignore_ascii_case("steamapps"))
    })?;
    let text = std::fs::read_to_string(steamapps.join("appmanifest_570.acf")).ok()?;
    text.lines()
        .map(str::trim)
        .find(|l| l.starts_with("\"buildid\""))
        .and_then(last_quoted)
        .map(str::to_string)
}

/// Best-effort lookup of dota2.exe across the usual Steam library layouts.
pub fn detect_dota() -> Option<PathBuf> {
    let mut roots: Vec<PathBuf> = Vec::new();

    if let Some(steam) = crate::dota::steam_exe() {
        if let Some(root) = steam.parent() {
            roots.push(root.to_path_buf());
        }
    }
    for base in [
        r"C:\Program Files (x86)\Steam",
        r"C:\Program Files\Steam",
        r"D:\Steam",
        r"E:\Steam",
        r"F:\Steam",
    ] {
        roots.push(PathBuf::from(base));
    }

    if let Ok(steam_path) = std::env::var("STEAM_PATH") {
        roots.push(PathBuf::from(steam_path));
    }

    // Additional library folders declared in libraryfolders.vdf
    let mut extra: Vec<PathBuf> = Vec::new();
    for root in roots.clone() {
        let vdf = root.join("steamapps").join("libraryfolders.vdf");
        if let Ok(text) = std::fs::read_to_string(&vdf) {
            for line in text.lines() {
                let trimmed = line.trim();
                if !trimmed.starts_with("\"path\"") {
                    continue;
                }
                if let Some(value) = last_quoted(trimmed) {
                    extra.push(PathBuf::from(value.replace("\\\\", "\\")));
                }
            }
        }
    }
    roots.extend(extra);

    for root in roots {
        let exe = root
            .join("steamapps")
            .join("common")
            .join("dota 2 beta")
            .join("game")
            .join("bin")
            .join("win64")
            .join("dota2.exe");
        if exe.is_file() {
            return Some(exe);
        }
    }
    None
}

fn last_quoted(line: &str) -> Option<&str> {
    let bytes = line.as_bytes();
    let mut i = 0usize;
    let mut count = 0usize;
    let mut last: Option<&str> = None;
    while i < bytes.len() {
        if bytes[i] == b'"' {
            let start = i + 1;
            i = start;
            while i < bytes.len() && bytes[i] != b'"' {
                if bytes[i] == b'\\' && i + 1 < bytes.len() {
                    i += 2;
                } else {
                    i += 1;
                }
            }
            if i < bytes.len() {
                count += 1;
                last = Some(&line[start..i]);
                i += 1;
            }
        } else {
            i += 1;
        }
    }
    if count >= 2 {
        last.filter(|v| !v.is_empty())
    } else {
        None
    }
}

/// Resolve a possibly-relative override folder against the Dota install root.
pub fn resolve_mod_dir(cfg: &Config) -> PathBuf {
    let raw = cfg.mod_dir.trim();
    if raw.is_empty() {
        // Inside game\ — the only place the game can mount (see mount.rs).
        return crate::mount::default_mod_dir(&cfg.dota_path).unwrap_or_default();
    }
    let path = Path::new(raw);
    if path.is_absolute() {
        path.to_path_buf()
    } else {
        crate::mount::game_root(&cfg.dota_path)
            .map(|root| root.join("game").join(path))
            .unwrap_or_else(|| PathBuf::from(raw))
    }
}

#[cfg(test)]
mod tests {
    use super::{
        atomic_write, atomic_write_with, last_quoted, load_profiles_from, save_profiles_to,
    };
    use std::{fs, path::Path};

    fn with_profile_path(test: impl FnOnce(&Path)) {
        let dir = std::env::temp_dir().join(format!(
            "dsl-cfg-test-{}-{}",
            std::process::id(),
            std::thread::current().name().unwrap().replace(':', "_")
        ));
        fs::create_dir(&dir).unwrap();
        test(&dir.join("profiles.json"));
        fs::remove_dir_all(dir).unwrap();
    }

    const ORIGINAL: &[u8] = br#"[{"name":"old","skins":["hat"]}]"#;

    #[test]
    fn preferred_assets_location_is_one_of_the_candidates() {
        assert!(super::assets_candidates().contains(&super::assets_dir()));
    }

    #[test]
    fn busy_profiles_never_rotate_a_stale_backup_over_the_current_snapshot() {
        use std::os::windows::fs::OpenOptionsExt;
        with_profile_path(|path| {
            let latest = br#"[{"name":"latest","skins":["coat"]}]"#;
            let backup = path.with_extension("json.bak");
            fs::write(path, latest).unwrap();
            fs::write(&backup, ORIGINAL).unwrap();
            let lock = fs::OpenOptions::new()
                .read(true)
                .share_mode(0)
                .open(path)
                .unwrap();
            let loaded = load_profiles_from(path);
            assert!(loaded.is_empty());
            drop(lock);
            for _ in 0..2 {
                assert!(save_profiles_to(path, &loaded).is_err());
            }
            assert_eq!(fs::read(path).unwrap(), latest);
            assert_eq!(fs::read(&backup).unwrap(), ORIGINAL);
            let mut profiles = load_profiles_from(path);
            assert_eq!(profiles[0].name, "latest");
            profiles[0].name = "next".into();
            save_profiles_to(path, &profiles).unwrap();
            assert_eq!(fs::read(backup).unwrap(), latest);
        });
    }

    #[test]
    fn outside_changes_are_detected_before_primary_or_backup_is_written() {
        with_profile_path(|path| {
            fs::write(path, ORIGINAL).unwrap();
            let old = load_profiles_from(path);
            fs::write(path, b"[]").unwrap();
            assert!(save_profiles_to(path, &old).is_err());
            assert_eq!(fs::read(path).unwrap(), b"[]");
            assert!(!path.with_extension("json.bak").exists());
        });
    }

    #[test]
    fn config_save_can_retry_a_lock_but_never_overwrite_an_external_edit() {
        use std::os::windows::fs::OpenOptionsExt;
        with_profile_path(|path| {
            fs::write(path, b"{}").unwrap();
            let mut cfg: super::Config = super::load_json(path, false);
            cfg.favorites.insert("pick".into());
            let lock = fs::OpenOptions::new()
                .read(true)
                .share_mode(0)
                .open(path)
                .unwrap();
            assert!(matches!(
                super::save_json(path, &cfg, false),
                Err(super::SaveError::Io(_))
            ));
            drop(lock);
            super::save_json(path, &cfg, false).unwrap();
            assert!(fs::read_to_string(path).unwrap().contains("pick"));
            fs::write(path, b"{}").unwrap();
            assert!(matches!(
                super::save_json(path, &cfg, false),
                Err(super::SaveError::Blocked(_))
            ));
            assert_eq!(fs::read(path).unwrap(), b"{}");
        });
    }

    #[test]
    fn first_load_failure_blocks_config_and_attachment_autosaves() {
        use std::os::windows::fs::OpenOptionsExt;
        with_profile_path(|path| {
            fs::write(path, br#"{"favorites":["mine"]}"#).unwrap();
            let lock = fs::OpenOptions::new()
                .read(true)
                .share_mode(0)
                .open(path)
                .unwrap();
            let cfg: super::Config = super::load_json(path, false);
            drop(lock);
            assert!(super::save_json(path, &cfg, false).is_err());
            let good: super::Config = super::load_json(path, false);
            assert!(good.favorites.contains("mine"));
            let files = path.with_file_name("custom_files.json");
            fs::write(&files, b"{bad").unwrap();
            let custom: super::CustomFiles = super::load_json(&files, false);
            assert!(super::save_json(&files, &custom, false).is_err());
            assert_eq!(fs::read(files).unwrap(), b"{bad");
        });
    }

    #[test]
    fn cached_snapshot_is_rechecked_after_a_temporary_failure() {
        use std::os::windows::fs::OpenOptionsExt;
        with_profile_path(|path| {
            fs::write(path, ORIGINAL).unwrap();
            let _ = load_profiles_from(path);
            let lock = fs::OpenOptions::new()
                .read(true)
                .share_mode(0)
                .open(path)
                .unwrap();
            let loaded = load_profiles_from(path);
            assert_eq!(loaded[0].name, "old");
            drop(lock);
            fs::write(path, b"[]").unwrap();
            assert!(save_profiles_to(path, &loaded).is_err());
            assert_eq!(fs::read(path).unwrap(), b"[]");
        });
    }

    #[test]
    fn atomic_write_replaces_existing_file_cleanly() {
        use std::io::{Error, Write};
        with_profile_path(|path| {
            atomic_write(path, b"first").unwrap();
            let result = atomic_write_with(path, |file| {
                file.write_all(b"partial")?;
                Err(Error::other("write failed"))
            });
            assert!(result.is_err());
            assert_eq!(fs::read(path).unwrap(), b"first");
            assert_eq!(fs::read_dir(path.parent().unwrap()).unwrap().count(), 1);
            atomic_write(path, b"second-payload").unwrap();
            assert_eq!(fs::read(path).unwrap(), b"second-payload");
        });
    }

    #[test]
    fn profiles_first_save_then_rotate_previous_version() {
        with_profile_path(|path| {
            let backup = path.with_extension("json.bak");
            let mut profiles = vec![super::Profile::default()];
            save_profiles_to(path, &profiles).unwrap();
            let first = fs::read(path).unwrap();
            assert!(!backup.exists());
            profiles[0].name = "new".into();
            save_profiles_to(path, &profiles).unwrap();
            assert_eq!(fs::read(backup).unwrap(), first);
            assert_eq!(load_profiles_from(path)[0].name, "new");
        });
    }

    #[test]
    fn recovered_profiles_keep_valid_backup_and_preserve_corrupt_bytes() {
        with_profile_path(|path| {
            let backup = path.with_extension("json.bak");
            fs::write(&backup, ORIGINAL).unwrap();
            fs::write(path, b"{bad").unwrap();
            let mut profiles = load_profiles_from(path);
            assert_eq!(profiles[0].name, "old");
            profiles[0].name = "new".into();
            save_profiles_to(path, &profiles).unwrap();
            assert_eq!(load_profiles_from(path)[0].name, "new");
            assert_eq!(fs::read(backup).unwrap(), ORIGINAL);
            assert_eq!(
                fs::read(path.with_extension("corrupt.bak")).unwrap(),
                b"{bad"
            );
        });
    }

    #[test]
    fn failed_replacement_keeps_recovered_profiles_readable() {
        use std::os::windows::fs::OpenOptionsExt;
        with_profile_path(|path| {
            let backup = path.with_extension("json.bak");
            fs::write(&backup, ORIGINAL).unwrap();
            fs::write(path, b"{bad").unwrap();
            let mut profiles = load_profiles_from(path);
            profiles[0].name = "new".into();
            // FILE_SHARE_READ allows validation but prevents atomic replacement.
            let lock = fs::OpenOptions::new()
                .read(true)
                .share_mode(1)
                .open(path)
                .unwrap();
            assert!(save_profiles_to(path, &profiles).is_err());
            drop(lock);
            assert_eq!(fs::read(backup).unwrap(), ORIGINAL);
            assert_eq!(fs::read(path).unwrap(), b"{bad");
            assert_eq!(load_profiles_from(path)[0].name, "old");
        });
    }

    #[test]
    fn failed_profile_reads_do_not_reset_existing_files() {
        with_profile_path(|path| {
            let backup = path.with_extension("json.bak");
            let initial = [super::Profile::default()];
            fs::write(path, b"\xff").unwrap();
            assert!(save_profiles_to(path, &initial).is_err());
            fs::write(&backup, b"{bad").unwrap();
            assert!(save_profiles_to(path, &initial).is_err());
            assert_eq!(fs::read(path).unwrap(), b"\xff");
            fs::remove_file(path).unwrap();
            assert!(save_profiles_to(path, &initial).is_err());
            assert!(!path.exists());
            assert_eq!(fs::read(&backup).unwrap(), b"{bad");
            fs::create_dir(path).unwrap();
            fs::write(&backup, ORIGINAL).unwrap();
            assert!(save_profiles_to(path, &initial).is_err());
            assert_eq!(fs::read(backup).unwrap(), ORIGINAL);
        });
    }

    #[test]
    fn last_quoted_handles_valid_and_empty_vdf_values() {
        assert_eq!(last_quoted("\"buildid\"\t\t\"12345678\""), Some("12345678"));
        assert_eq!(
            last_quoted("\"path\"\t\t\"D:\\\\Steam\""),
            Some("D:\\\\Steam")
        );
        assert_eq!(last_quoted("\"path\"\t\t\"\""), None);
        assert_eq!(last_quoted("\"buildid\"\t\t\"\""), None);
        assert_eq!(last_quoted("\"onlykey\""), None);
    }

    #[test]
    fn profile_normalize_keys_migrates_legacy_names_and_preserves_hero_keys() {
        use super::{EtherealPick, EtherealTarget, Profile};
        use crate::catalog::{Catalog, Skin};

        let mut catalog = Catalog::default();
        catalog.skins.push(Skin {
            id: "1001".into(),
            name: "Item Alpha".into(),
            hero: "Hero A".into(),
            slot: "weapon".into(),
            index: Some(1001),
            ..Skin::default()
        });
        catalog.rebuild_index();

        let mut p = Profile::default();
        p.skins.push("1001".into());
        p.styles.insert("1001".into(), 1);
        assert!(p.normalize_keys(&catalog));
        assert_eq!(p.styles.get("Item Alpha"), Some(&1));
        p.styles.insert("1001".into(), 2);
        p.gems.insert("Item Alpha".into(), "ColorOne".into());
        p.ethereal_gems.insert(
            "Item Alpha".into(),
            EtherealPick {
                effect: 42,
                color: None,
                target: EtherealTarget::Item,
            },
        );
        p.kinetic_gems.insert("Item Alpha".into(), vec![7, 8]);
        p.kinetic_gems.insert("1001".into(), vec![8, 9]);
        p.kinetic_gems.insert("hero:Hero A".into(), vec![10]);

        assert!(p.normalize_keys(&catalog));
        assert_eq!(p.styles.get("Item Alpha"), Some(&1));
        assert!(!p.styles.contains_key("1001"));
        assert_eq!(p.gems.get("1001").map(String::as_str), Some("ColorOne"));
        assert!(!p.gems.contains_key("Item Alpha"));
        assert_eq!(p.ethereal_gems.get("1001").map(|e| e.effect), Some(42));
        assert_eq!(p.kinetic_gems.get("1001"), Some(&vec![8, 9, 7]));
        assert_eq!(p.kinetic_gems.get("hero:Hero A"), Some(&vec![10]));
        assert!(!p.normalize_keys(&catalog));
    }

    #[test]
    fn profile_is_empty_checks_all_selection_fields() {
        use super::{EtherealPick, Profile};
        assert!(Profile::default().is_empty());
        let mut p = Profile::default();
        p.styles.insert("a".into(), 1);
        assert!(!p.is_empty());
        let mut p = Profile::default();
        p.gems.insert("a".into(), "c".into());
        assert!(!p.is_empty());
        let mut p = Profile::default();
        p.kinetic_gems.insert("a".into(), vec![1]);
        assert!(!p.is_empty());
        let mut p = Profile::default();
        p.ethereal_gems.insert("a".into(), EtherealPick::default());
        assert!(!p.is_empty());
        let mut p = Profile::default();
        p.ability_effects.insert("h|0".into(), "1".into());
        assert!(!p.is_empty());
        let mut p = Profile::default();
        p.persona_items.insert("h|w_persona_1".into(), "1".into());
        assert!(!p.is_empty());
    }

    #[test]
    fn swap_mode_chosen_prompts_only_on_fresh_install_or_explicit_false() {
        use super::Config;
        // Fresh install (no config.json on disk) uses Default -> prompts user.
        assert!(!Config::default().swap_mode_chosen);

        // Existing legacy config.json without the field -> treated as already chosen.
        let legacy: Config = serde_json::from_str(r#"{"memory_swap":false}"#).unwrap();
        assert!(legacy.swap_mode_chosen);
        assert!(!legacy.memory_swap);

        // Explicitly saved false (e.g. closed before confirming) -> still prompts.
        let pending: Config =
            serde_json::from_str(r#"{"memory_swap":true,"swap_mode_chosen":false}"#).unwrap();
        assert!(!pending.swap_mode_chosen);

        // Confirmed choice round-trips as true.
        let confirmed: Config =
            serde_json::from_str(r#"{"memory_swap":false,"swap_mode_chosen":true}"#).unwrap();
        assert!(confirmed.swap_mode_chosen);
    }
}
