use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Mutex;

static PROFILES_IO_LOCK: Mutex<()> = Mutex::new(());
static NEXT_PROFILE_ID: AtomicU64 = AtomicU64::new(1);

pub fn next_profile_id() -> u64 {
    NEXT_PROFILE_ID.fetch_add(1, Ordering::Relaxed)
}

#[derive(Serialize, Deserialize, Clone)]
#[serde(default)]
pub struct Config {
    /// Full path to dota2.exe
    pub dota_path: String,
    /// Folder where override files are written (relative to Dota install or absolute).
    pub mod_dir: String,
    /// Extra launch arguments, e.g. "-novid -console"
    pub launch_args: String,
    /// Pack preset files into pak01_dir.vpk instead of loose files.
    pub pack_vpk: bool,
    /// Apply presets in memory (changer.dll injected into dota2.exe), the
    /// default; `false` = file mode, override files in the game folder.
    pub memory_swap: bool,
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
    /// Chosen style per item id (absent = default style 0).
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

    /// Migrates legacy item-name keys in `gems`, `kinetic_gems`, and `ethereal_gems`
    /// to canonical `skin.id` keys using `catalog`. Preserves `"hero:..."` keys and
    /// gives precedence to already-migrated `skin.id` entries.
    pub fn normalize_keys(&mut self, catalog: &crate::catalog::Catalog) -> bool {
        if catalog.skins.is_empty() {
            return false;
        }
        let worn: std::collections::HashSet<&str> = self.skins.iter().map(String::as_str).collect();
        let mut by_name: std::collections::HashMap<&str, &str> = std::collections::HashMap::new();
        for s in &catalog.skins {
            let prefer = worn.contains(s.id.as_str());
            by_name
                .entry(s.name.as_str())
                .and_modify(|existing| {
                    if prefer && !worn.contains(*existing) {
                        *existing = s.id.as_str();
                    }
                })
                .or_insert(s.id.as_str());
        }
        let resolve = |key: &str| -> Option<String> {
            if key.starts_with("hero:") || catalog.get(key).is_some() {
                return None;
            }
            by_name.get(key).filter(|&&id| id != key).map(|&id| id.to_string())
        };

        let mut changed = false;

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

/// %APPDATA%\dota-skins
pub fn app_dir() -> PathBuf {
    let base = std::env::var("APPDATA")
        .map(PathBuf::from)
        .unwrap_or_else(|_| PathBuf::from("."));
    base.join("dota-skins")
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
    list
}

/// The candidate whose catalog.json is the most recently written, so a stale
/// copy next to an old build never shadows a freshly generated catalog.
pub fn assets_dir() -> PathBuf {
    assets_candidates()
        .into_iter()
        .filter_map(|dir| {
            let modified = std::fs::metadata(dir.join("catalog.json"))
                .and_then(|m| m.modified())
                .ok()?;
            Some((modified, dir))
        })
        .max_by_key(|(modified, _)| *modified)
        .map(|(_, dir)| dir)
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
    let mut cfg: Config = std::fs::read_to_string(config_file())
        .ok()
        .and_then(|raw| serde_json::from_str(&raw).ok())
        .unwrap_or_default();

    if cfg.dota_path.is_empty() {
        if let Some(found) = detect_dota() {
            cfg.dota_path = found.to_string_lossy().to_string();
        }
    }
    cfg
}

pub fn save_config(cfg: &Config) -> Result<(), String> {
    ensure_app_dir()?;
    let raw = serde_json::to_string_pretty(cfg).map_err(|e| e.to_string())?;
    atomic_write(&config_file(), raw.as_bytes()).map_err(|e| format!("cannot save config: {e}"))
}

pub fn load_profiles() -> Vec<Profile> {
    let _guard = PROFILES_IO_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let path = profiles_file();
    if let Ok(raw) = std::fs::read_to_string(&path) {
        match serde_json::from_str::<Vec<Profile>>(&raw) {
            Ok(v) => return v,
            Err(_) if !raw.trim().is_empty() => {
                // Preserve corrupt profiles.json instead of silently discarding user presets.
                let corrupt = path.with_extension("corrupt.bak");
                let _ = std::fs::write(&corrupt, raw.as_bytes());
            }
            Err(_) => {}
        }
    }
    let backup = path.with_extension("json.bak");
    std::fs::read_to_string(&backup)
        .ok()
        .and_then(|raw| serde_json::from_str::<Vec<Profile>>(&raw).ok())
        .unwrap_or_default()
}

pub fn save_profiles(profiles: &[Profile]) -> Result<(), String> {
    let _guard = PROFILES_IO_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    ensure_app_dir()?;
    let path = profiles_file();
    if path.is_file() {
        let _ = std::fs::copy(&path, path.with_extension("json.bak"));
    }
    let raw = serde_json::to_string_pretty(profiles).map_err(|e| e.to_string())?;
    atomic_write(&path, raw.as_bytes()).map_err(|e| format!("cannot save profiles: {e}"))
}

/// Atomically replaces `path` via write -> sync_all -> MoveFileExW(MOVEFILE_REPLACE_EXISTING).
pub(crate) fn atomic_write(path: &Path, data: &[u8]) -> Result<(), String> {
    use std::io::Write;
    use std::sync::atomic::{AtomicU64, Ordering};

    static SEQ: AtomicU64 = AtomicU64::new(0);
    let n = SEQ.fetch_add(1, Ordering::Relaxed);
    let tmp = path.with_extension(format!("tmp.{}.{n}", std::process::id()));
    let mut f = std::fs::File::create(&tmp).map_err(|e| e.to_string())?;
    f.write_all(data).map_err(|e| e.to_string())?;
    f.sync_all().map_err(|e| e.to_string())?;
    drop(f);

    if let Err(err) = crate::win::move_file_replace(&tmp, path) {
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
        .map(|c| if c.is_alphanumeric() || c == '-' || c == '_' { c } else { '_' })
        .collect();
    app_dir().join("custom").join(safe)
}

pub fn load_custom_files() -> CustomFiles {
    std::fs::read_to_string(custom_file())
        .ok()
        .and_then(|raw| serde_json::from_str(&raw).ok())
        .unwrap_or_default()
}

pub fn save_custom_files(files: &CustomFiles) -> Result<(), String> {
    ensure_app_dir()?;
    let raw = serde_json::to_string_pretty(files).map_err(|e| e.to_string())?;
    atomic_write(&custom_file(), raw.as_bytes()).map_err(|e| format!("cannot save custom files: {e}"))
}

/// Steam build id of the installed Dota 2 (from appmanifest_570.acf).
pub fn dota_build_id(dota_exe: &str) -> Option<String> {
    let steamapps = Path::new(dota_exe)
        .ancestors()
        .find(|p| p.file_name().is_some_and(|n| n.eq_ignore_ascii_case("steamapps")))?;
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
    use super::{atomic_write, last_quoted};

    #[test]
    fn atomic_write_replaces_existing_file_cleanly() {
        let dir = std::env::temp_dir().join(format!("dsl-cfg-test-{}", std::process::id()));
        let _ = std::fs::create_dir_all(&dir);
        let target = dir.join("profiles.json");
        atomic_write(&target, b"first").unwrap();
        assert_eq!(std::fs::read(&target).unwrap(), b"first");
        atomic_write(&target, b"second-payload").unwrap();
        assert_eq!(std::fs::read(&target).unwrap(), b"second-payload");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn last_quoted_handles_valid_and_empty_vdf_values() {
        assert_eq!(last_quoted("\"buildid\"\t\t\"12345678\""), Some("12345678"));
        assert_eq!(last_quoted("\"path\"\t\t\"D:\\\\Steam\""), Some("D:\\\\Steam"));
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
        p.gems.insert("Item Alpha".into(), "ColorOne".into());
        p.ethereal_gems.insert(
            "Item Alpha".into(),
            EtherealPick { effect: 42, color: None, target: EtherealTarget::Item },
        );
        p.kinetic_gems.insert("Item Alpha".into(), vec![7, 8]);
        p.kinetic_gems.insert("1001".into(), vec![8, 9]);
        p.kinetic_gems.insert("hero:Hero A".into(), vec![10]);

        assert!(p.normalize_keys(&catalog));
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
}
