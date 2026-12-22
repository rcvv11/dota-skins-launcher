//! The game's item table, parsed once per game version and kept in memory: a
//! pick in Dota is applied in a fraction of a second instead of re-reading and
//! re-indexing the ~50 MB table every time.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::SystemTime;

use crate::visuals::Table;

/// One `CanEquipFromSlotType` entry on a hero's persona slot (e.g. Automaton
/// personas allowing regular `weapon` / `head` / `arms` / `taunt` items).
#[derive(Clone, Debug, Default, PartialEq)]
pub struct SlotEquipRule {
    pub source_slot: String,
    pub has_inclusions: bool,
    pub inclusions: Vec<u32>,
    pub exclusions: Vec<u32>,
}

impl SlotEquipRule {
    pub fn allows(&self, source_slot: &str, def: Option<u32>) -> bool {
        if !self.source_slot.eq_ignore_ascii_case(source_slot) {
            return false;
        }
        if self.has_inclusions {
            def.is_some_and(|d| d > 0 && self.inclusions.contains(&d))
        } else {
            !def.is_some_and(|d| d > 0 && self.exclusions.contains(&d))
        }
    }
}

pub struct GameData {
    pub table: Arc<[u8]>,
    pub index: Table,
    /// Hero display name (normalized) -> `npc_dota_hero_*`.
    pub npcs: HashMap<String, String>,
    /// Unit name -> its model (heroes, creeps, buildings…).
    pub units: HashMap<String, String>,
    /// npc_dota_hero_* -> all its persona's item slots (shown in the loadout or not).
    pub persona_all: HashMap<String, Vec<String>>,
    /// npc_dota_hero_* -> the game's hero id (`HeroID`).
    pub hero_ids: HashMap<String, u32>,
    /// `(npc_dota_hero_*, persona_slot)` -> `CanEquipFromSlotType` rules for visible persona slots.
    pub persona_slot_rules: HashMap<(String, String), Vec<SlotEquipRule>>,
    /// Item def -> `(forced_slot_name, exception_defs)` from `force_default_item_into_slot_index_when_equipped`.
    pub force_default_slots: HashMap<u32, (String, Vec<u32>)>,
    /// Cached prismatic gem colour palette from `items_game.txt`.
    pub gem_palette: Vec<crate::gems::GemColor>,
    /// All Kinetic Gems parsed from `items_game.txt` `"asset_modifiers"`.
    pub kinetic_gems: Vec<crate::gems::KineticGem>,
    /// All Ethereal / Unusual Effect Gems parsed from `items_game.txt` `"attribute_controlled_attached_particles"`.
    pub ethereal_gems: Vec<crate::gems::EtherealGem>,
}

#[derive(PartialEq, Eq)]
struct VersionKey {
    game_dir: PathBuf,
    size: u64,
    modified: SystemTime,
}

fn version_key(game_dir: &Path) -> Option<VersionKey> {
    let game_dir = game_dir.canonicalize().ok()?;
    let pak = std::fs::metadata(game_dir.join("pak01_dir.vpk")).ok()?;
    Some(VersionKey {
        game_dir,
        size: pak.len(),
        modified: pak.modified().ok()?,
    })
}

/// Stable identity shared by disk caches as well as in-process lookups.
/// A directory pack can have the same size and timestamp in two Steam libraries.
pub(crate) fn archive_stamp(pak: &Path) -> Result<String, String> {
    let path = pak
        .canonicalize()
        .map_err(|e| format!("{}: {e}", pak.display()))?;
    let meta = path
        .metadata()
        .map_err(|e| format!("{}: {e}", path.display()))?;
    let time = meta
        .modified()
        .map_err(|e| format!("{}: {e}", path.display()))?;
    Ok(format!("v2|{path:?}|{}|{time:?}", meta.len()))
}

struct GameCache {
    selected: Option<VersionKey>,
    data: Option<Arc<GameData>>,
}

/// Serializes expensive VPK reads/parsing in `load()` without blocking the UI cache.
static LOAD_LOCK: Mutex<()> = Mutex::new(());
static CACHE: Mutex<GameCache> = Mutex::new(GameCache {
    selected: None,
    data: None,
});
static RAW_TABLE: Mutex<Option<(VersionKey, Arc<[u8]>)>> = Mutex::new(None);

/// Select the installation visible to the UI before starting its background loaders.
/// A pending load of a previously selected installation cannot publish its result.
pub fn activate(game_dir: Option<&Path>) {
    let selected = game_dir.and_then(version_key);
    let mut cache = CACHE.lock().unwrap_or_else(|e| e.into_inner());
    if cache.selected == selected {
        return;
    }
    cache.selected = selected;
    let old = cache.data.take();
    drop(cache);
    drop(old);
}

/// Returns already-loaded game data without blocking on disk/VPK loading.
pub fn cached() -> Option<Arc<GameData>> {
    CACHE.lock().unwrap_or_else(|e| e.into_inner()).data.clone()
}

fn cached_version(key: &VersionKey) -> Option<Arc<GameData>> {
    let cache = CACHE.lock().unwrap_or_else(|e| e.into_inner());
    if cache.selected.as_ref()? == key {
        cache.data.clone()
    } else {
        None
    }
}

/// Reads `scripts/items/items_game.txt` once per game version and shares the bytes across all loaders.
pub fn raw_table(game_dir: &Path) -> Result<Arc<[u8]>, String> {
    let mut guard = RAW_TABLE.lock().unwrap_or_else(|e| e.into_inner());
    let key = version_key(game_dir);
    if let Some((k, bytes)) = guard.as_ref() {
        if Some(k) == key.as_ref() {
            return Ok(Arc::clone(bytes));
        }
    }
    let table = crate::vpk::read_file(game_dir, crate::schema::SCHEMA_PATH)?.ok_or_else(|| {
        crate::trf!(
            "в pak01_dir.vpk игры нет {}",
            "the game's pak01_dir.vpk has no {}",
            crate::schema::SCHEMA_PATH
        )
    })?;
    let shared: Arc<[u8]> = Arc::from(table);
    if let Some(key) = key.filter(|k| version_key(game_dir).as_ref() == Some(k)) {
        *guard = Some((key, Arc::clone(&shared)));
    }
    Ok(shared)
}

/// The parsed table of the installed game (read on first use).
pub fn load(game_dir: &Path) -> Result<Arc<GameData>, String> {
    if let Some(data) = version_key(game_dir).as_ref().and_then(cached_version) {
        return Ok(data);
    }
    let _loading = LOAD_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let key = version_key(game_dir);
    if let Some(data) = key.as_ref().and_then(cached_version) {
        return Ok(data);
    }
    let table = raw_table(game_dir)?;
    let units = crate::visuals::all_unit_models(game_dir)?;
    let slots = slot_texts(game_dir)?;
    let slots_complete = slots.complete;
    let index = Table::new(Arc::clone(&table));
    // Populate the gem items index off the UI thread before publishing to CACHE.
    let _ = index.gem_items_slice();
    let force_default_slots = index.force_default_slots(&slots.by_index);
    let gem_palette = crate::gems::palette(&index);
    let npcs = crate::schema::hero_npcs(&table);
    let valid_npcs: std::collections::HashSet<String> = slots
        .hero_ids
        .keys()
        .cloned()
        .chain(npcs.values().map(|s| s.to_ascii_lowercase()))
        .collect();
    let kinetic_gems =
        crate::gems::parse_kinetic_gems(&table, &slots.loc_en, &slots.loc_ru, &valid_npcs);
    let ethereal_gems = crate::gems::parse_ethereal_gems(&table, &slots.loc_en, &slots.loc_ru);
    let data = Arc::new(GameData {
        table,
        index,
        npcs,
        units,
        persona_all: slots.persona_all,
        hero_ids: slots.hero_ids,
        persona_slot_rules: slots.persona_rules,
        force_default_slots,
        gem_palette,
        kinetic_gems,
        ethereal_gems,
    });
    if let Some(key) = key.filter(|k| slots_complete && version_key(game_dir).as_ref() == Some(k)) {
        // Drop any previous GameData outside the CACHE lock so `cached()` never stalls on free.
        let old = {
            let mut cache = CACHE.lock().unwrap_or_else(|e| e.into_inner());
            if cache.selected.as_ref().map(|k| &k.game_dir) != Some(&key.game_dir) {
                return Ok(data);
            }
            cache.selected = Some(key);
            cache.data.replace(Arc::clone(&data))
        };
        drop(old);
    }
    Ok(data)
}

/// Reads the table in the background, so the first pick is fast too.
/// If `dota_skins_schema` is already mounted and Dota is not running, also
/// keeps its patched `items_game.txt` and `dota.signatures` in sync after Steam updates.
pub fn warm_up(dota_exe: String) {
    std::thread::spawn(move || {
        if let Some(dir) = crate::vpk::game_dir_from_exe(&dota_exe) {
            if let Ok(data) = load(&dir) {
                // An active job owns maintenance. Check the mount only while
                // holding the same lock as revert, so a late warm-up cannot undo it.
                let Ok(_guard) = crate::job::try_game_files() else {
                    return;
                };
                // The selected Steam library can change while the initial load is in flight.
                if !cached().is_some_and(|active| Arc::ptr_eq(&active, &data)) {
                    return;
                }
                let _ = crate::quick_equip::write_catalog(&data, &dir);
                if crate::schema_mount::is_mounted(&dota_exe) && !crate::dota::is_running() {
                    if let Ok((_, catalog)) =
                        crate::catalog::Catalog::load_best(crate::config::assets_candidates())
                    {
                        let (slots, no_merge) = crate::job::schema_layout(&data, &catalog);
                        let _ =
                            crate::schema_mount::apply(&dota_exe, &data.table, &slots, &no_merge);
                    }
                }
            }
        }
    });
}

/// What the hero scripts say about the heroes' slots.
#[derive(Default)]
struct Slots {
    persona_all: HashMap<String, Vec<String>>,
    hero_ids: HashMap<String, u32>,
    by_index: HashMap<(String, u32), String>,
    persona_rules: HashMap<(String, String), Vec<SlotEquipRule>>,
    loc_en: HashMap<String, String>,
    loc_ru: HashMap<String, String>,
    complete: bool,
}

fn parse_def_list(raw: &str) -> Vec<u32> {
    raw.split([',', ';', ' ', '\t'])
        .filter_map(|t| t.trim().parse::<u32>().ok())
        .filter(|&d| d > 0)
        .collect()
}

/// Read hero, slot and persona rules plus the localization used for gems.
fn slot_texts(game_dir: &Path) -> Result<Slots, String> {
    let mut loc_en = HashMap::new();
    let mut loc_ru = HashMap::new();
    let parse_lang = |text: &[u8], loc: &mut HashMap<String, String>| {
        crate::vdf::parse_loc_tokens_with_depth(text, |_, k, v| {
            loc.entry(String::from_utf8_lossy(k).to_lowercase())
                .or_insert_with(|| String::from_utf8_lossy(v).into_owned());
        });
    };
    if let Some(text) = crate::vpk::read_file(game_dir, "resource/localization/dota_english.txt")? {
        parse_lang(&text, &mut loc_en);
    }
    if let Some(text) = crate::vpk::read_file(game_dir, "resource/localization/dota_russian.txt")? {
        parse_lang(&text, &mut loc_ru);
    }
    let scripts = crate::vpk::read_matching(game_dir, |p| {
        p.strip_prefix("scripts/npc/heroes/")
            .is_some_and(|f| f.ends_with(".txt"))
            || p == "scripts/npc/npc_heroes.txt"
    })?;
    let complete = !scripts.is_empty();
    let mut persona_all: HashMap<String, Vec<String>> = HashMap::new();
    let mut hero_ids: HashMap<String, u32> = HashMap::new();
    let mut by_index: HashMap<(String, u32), String> = HashMap::new();
    let mut persona_rules: HashMap<(String, String), Vec<SlotEquipRule>> = HashMap::new();
    for bytes in scripts.values() {
        // "npc_dota_hero_x" { ... "ItemSlots" { "0" { "SlotName" "weapon" "SlotText" "#LoadoutSlot_Weapon" } } }
        let s = |b: &[u8]| String::from_utf8_lossy(b).into_owned();
        let mut path: Vec<String> = Vec::new();
        let mut key: Option<&[u8]> = None;
        let (mut slot, mut shown) = (String::new(), true);
        let mut slot_index: Option<u32> = None;
        let mut slot_rules: Vec<SlotEquipRule> = Vec::new();
        let mut cur_rule = SlotEquipRule::default();
        crate::vdf::for_each_token(bytes, |tok| {
            match tok {
                b"{" => {
                    path.push(key.take().map(s).unwrap_or_default());
                    // a slot block opens (<hero> > ItemSlots > <n>); nested blocks
                    // (GeneratesUnits of a summon slot) leave the slot's fields alone
                    if path.len() >= 3 && path[path.len() - 2].eq_ignore_ascii_case("ItemSlots") {
                        slot.clear();
                        shown = true;
                        slot_index = path.last().and_then(|v| v.trim().parse::<u32>().ok());
                        slot_rules.clear();
                    } else if path.len() >= 5
                        && path[path.len() - 4].eq_ignore_ascii_case("ItemSlots")
                        && path[path.len() - 2].eq_ignore_ascii_case("CanEquipFromSlotType")
                    {
                        cur_rule = SlotEquipRule::default();
                    }
                }
                b"}" => {
                    let rule_block = path.len() >= 5
                        && path[path.len() - 4].eq_ignore_ascii_case("ItemSlots")
                        && path[path.len() - 2].eq_ignore_ascii_case("CanEquipFromSlotType");
                    if rule_block && !cur_rule.source_slot.is_empty() {
                        slot_rules.push(std::mem::take(&mut cur_rule));
                    }
                    // closing a slot block: <hero> > ItemSlots > <n>
                    let slot_block =
                        path.len() >= 3 && path[path.len() - 2].eq_ignore_ascii_case("ItemSlots");
                    if slot_block && path.len() >= 4 && !slot.is_empty() {
                        let hero = path[path.len() - 3].to_ascii_lowercase();
                        let name = slot.to_ascii_lowercase();
                        if let Some(si) = slot_index {
                            by_index
                                .entry((hero.clone(), si))
                                .or_insert_with(|| name.clone());
                        }
                        // the persona's item slots (its abilities' effects are no item tiles)
                        if name.ends_with("_persona_1") && !name.starts_with("ability_effects") {
                            persona_all
                                .entry(hero.clone())
                                .or_default()
                                .push(name.clone());
                            if shown && !slot_rules.is_empty() {
                                persona_rules.insert((hero, name), std::mem::take(&mut slot_rules));
                            }
                        }
                    }
                    path.pop();
                    key = None;
                    if slot_block {
                        slot.clear();
                        shown = true;
                        slot_index = None;
                        slot_rules.clear();
                    }
                }
                _ => match key.take() {
                    None => key = Some(tok),
                    // the hero's own keys: <file root> > <hero> > HeroID
                    Some(k) if path.len() == 2 && k.eq_ignore_ascii_case(b"HeroID") => {
                        if let Ok(id) = s(tok).trim().parse::<u32>() {
                            hero_ids.insert(path[1].to_ascii_lowercase(), id);
                        }
                    }
                    // CanEquipFromSlotType entry keys
                    Some(k)
                        if path.len() >= 5
                            && path[path.len() - 4].eq_ignore_ascii_case("ItemSlots")
                            && path[path.len() - 2]
                                .eq_ignore_ascii_case("CanEquipFromSlotType") =>
                    {
                        if k.eq_ignore_ascii_case(b"SlotTypeName") {
                            cur_rule.source_slot = s(tok).trim().to_ascii_lowercase();
                        } else if k.eq_ignore_ascii_case(b"ItemDefInclusions") {
                            cur_rule.has_inclusions = true;
                            cur_rule.inclusions.extend(parse_def_list(&s(tok)));
                        } else if k.eq_ignore_ascii_case(b"ItemDefExclusions") {
                            cur_rule.exclusions.extend(parse_def_list(&s(tok)));
                        }
                    }
                    // only the slot block's own keys
                    Some(_)
                        if !(path.len() >= 3
                            && path[path.len() - 2].eq_ignore_ascii_case("ItemSlots")) => {}
                    Some(k) => {
                        if k.eq_ignore_ascii_case(b"SlotIndex") {
                            if let Ok(si) = s(tok).trim().parse::<u32>() {
                                slot_index = Some(si);
                            }
                        } else if k.eq_ignore_ascii_case(b"SlotName") {
                            slot = s(tok);
                        } else if k.eq_ignore_ascii_case(b"DisplayInLoadout") {
                            shown = s(tok).trim() != "0";
                        }
                    }
                },
            }
        });
    }
    Ok(Slots {
        persona_all,
        hero_ids,
        by_index,
        persona_rules,
        loc_en,
        loc_ru,
        complete,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs::{self, File, FileTimes};
    use std::sync::mpsc;
    use std::time::{Duration, Instant};

    #[test]
    fn caches_follow_selected_installation_even_when_archives_share_size_and_mtime() {
        let root = std::env::temp_dir().join(format!(
            "dsl-cache-{}-{}",
            std::process::id(),
            SystemTime::now()
                .duration_since(SystemTime::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        fs::create_dir(&root).unwrap();
        let a = root.join("first");
        let b = root.join("second");
        let stamp = SystemTime::UNIX_EPOCH + Duration::from_secs(1_700_000_000);
        for (dir, text) in [(&a, b"alpha"), (&b, b"bravo")] {
            fs::create_dir(dir).unwrap();
            let pak = dir.join("pak01_dir.vpk");
            crate::vpk::write_vpk(
                &pak,
                &[
                    (crate::schema::SCHEMA_PATH.to_string(), text.to_vec()),
                    (
                        "scripts/npc/npc_heroes.txt".to_string(),
                        b"heroes {}".to_vec(),
                    ),
                ],
            )
            .unwrap();
            File::options()
                .write(true)
                .open(pak)
                .unwrap()
                .set_times(FileTimes::new().set_modified(stamp))
                .unwrap();
        }

        assert_ne!(
            archive_stamp(&a.join("pak01_dir.vpk")).unwrap(),
            archive_stamp(&b.join("pak01_dir.vpk")).unwrap()
        );
        activate(Some(&a));
        assert_eq!(raw_table(&a).unwrap().as_ref(), b"alpha");
        let first = load(&a).unwrap();
        assert!(Arc::ptr_eq(&cached().unwrap(), &first));
        // A read for another path must return its own data without changing the UI.
        assert_eq!(load(&b).unwrap().table.as_ref(), b"bravo");
        assert!(Arc::ptr_eq(&cached().unwrap(), &first));

        activate(Some(&b));
        assert!(cached().is_none());
        assert_eq!(raw_table(&b).unwrap().as_ref(), b"bravo");
        let second = load(&b).unwrap();
        assert!(Arc::ptr_eq(&cached().unwrap(), &second));
        // A late worker for the old path cannot replace the active entry.
        assert_eq!(load(&a).unwrap().table.as_ref(), b"alpha");
        assert!(Arc::ptr_eq(&cached().unwrap(), &second));
        activate(Some(&b));
        assert!(Arc::ptr_eq(&cached().unwrap(), &second));
        activate(None);
        assert!(cached().is_none());

        for dir in [a, b] {
            fs::remove_file(dir.join("pak01_dir.vpk")).unwrap();
            fs::remove_dir(dir).unwrap();
        }
        fs::remove_dir(root).unwrap();
    }

    #[test]
    fn cached_does_not_block_while_load_lock_is_held() {
        let (locked_tx, locked_rx) = mpsc::channel();
        let (release_tx, release_rx) = mpsc::channel();
        let holder = std::thread::spawn(move || {
            let _guard = LOAD_LOCK.lock().unwrap_or_else(|e| e.into_inner());
            let _ = locked_tx.send(());
            let _ = release_rx.recv_timeout(Duration::from_secs(2));
        });
        locked_rx
            .recv_timeout(Duration::from_secs(1))
            .expect("holder acquired LOAD_LOCK");

        let start = Instant::now();
        let _ = cached();
        let elapsed = start.elapsed();

        let _ = release_tx.send(());
        let _ = holder.join();
        assert!(
            elapsed < Duration::from_millis(100),
            "cached() must not wait for LOAD_LOCK (took {elapsed:?})"
        );
    }
}
