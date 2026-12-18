//! The game's item table, parsed once per game version and kept in memory: a
//! pick in Dota is applied in a fraction of a second instead of re-reading and
//! re-indexing the ~50 MB table every time.

use std::collections::HashMap;
use std::path::Path;
use std::sync::{Arc, Mutex};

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
    /// `(npc_dota_hero_*, slot)` -> the slot's caption in the loadout, in English
    /// and Russian (the hero script's `ItemSlots` > `SlotText` token).
    pub slot_texts: HashMap<(String, String), Vec<String>>,
    /// npc_dota_hero_* -> its slots in the order of the hero page's "equipped" row
    /// (the script's order, without persona slots and slots not shown in the loadout).
    pub slot_order: HashMap<String, Vec<String>>,
    /// npc_dota_hero_* -> its persona's slots shown in the loadout, in the script's order.
    pub persona_order: HashMap<String, Vec<String>>,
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

/// Returns already-loaded game data without blocking on disk/VPK loading.
pub fn cached() -> Option<Arc<GameData>> {
    CACHE.lock().unwrap_or_else(|e| e.into_inner()).as_ref().map(|(_, d)| Arc::clone(d))
}

/// Serializes expensive VPK reads/parsing in `load()` so `CACHE` is only ever held for microseconds.
static LOAD_LOCK: Mutex<()> = Mutex::new(());
/// `(game version key, data)`. Replacing the cache drops the old version once readers finish.
static CACHE: Mutex<Option<(String, Arc<GameData>)>> = Mutex::new(None);
static RAW_TABLE: Mutex<Option<(String, Arc<[u8]>)>> = Mutex::new(None);

/// Size and time of the game's pak: changes with every game update.
fn version_key(game_dir: &Path) -> String {
    std::fs::metadata(game_dir.join("pak01_dir.vpk"))
        .map(|m| format!("{}|{:?}", m.len(), m.modified().ok()))
        .unwrap_or_default()
}

/// Reads `scripts/items/items_game.txt` once per game version and shares the bytes across all loaders.
pub fn raw_table(game_dir: &Path) -> Result<Arc<[u8]>, String> {
    let key = version_key(game_dir);
    let mut guard = RAW_TABLE.lock().unwrap_or_else(|e| e.into_inner());
    if let Some((k, bytes)) = guard.as_ref() {
        if !key.is_empty() && *k == key {
            return Ok(Arc::clone(bytes));
        }
    }
    let table = crate::vpk::read_file(game_dir, crate::schema::SCHEMA_PATH)?.ok_or_else(|| {
        crate::trf!("в pak01_dir.vpk игры нет {}", "the game's pak01_dir.vpk has no {}", crate::schema::SCHEMA_PATH)
    })?;
    let shared: Arc<[u8]> = Arc::from(table);
    *guard = Some((key, Arc::clone(&shared)));
    Ok(shared)
}

/// The parsed table of the installed game (read on first use).
pub fn load(game_dir: &Path) -> Result<Arc<GameData>, String> {
    let key = version_key(game_dir);
    if !key.is_empty() {
        let cache = CACHE.lock().unwrap_or_else(|e| e.into_inner());
        if let Some((k, data)) = cache.as_ref() {
            if *k == key {
                return Ok(Arc::clone(data));
            }
        }
    }
    let _loading = LOAD_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    if !key.is_empty() {
        let cache = CACHE.lock().unwrap_or_else(|e| e.into_inner());
        if let Some((k, data)) = cache.as_ref() {
            if *k == key {
                return Ok(Arc::clone(data));
            }
        }
    }
    let table = raw_table(game_dir)?;
    let units = crate::visuals::all_unit_models(game_dir)?;
    let slots = slot_texts(game_dir)?;
    let slots_complete = slots.complete;
    let index = Table::new(Arc::clone(&table));
    let force_default_slots = index.force_default_slots(&slots.by_index);
    let gem_palette = crate::gems::palette(&index);
    let npcs = crate::schema::hero_npcs(&table);
    let valid_npcs: std::collections::HashSet<String> = slots
        .hero_ids
        .keys()
        .cloned()
        .chain(npcs.values().map(|s| s.to_ascii_lowercase()))
        .collect();
    let kinetic_gems = crate::gems::parse_kinetic_gems(&table, &slots.loc_en, &slots.loc_ru, &valid_npcs);
    let ethereal_gems = crate::gems::parse_ethereal_gems(&table, &slots.loc_en, &slots.loc_ru);
    let data = Arc::new(GameData {
        table,
        index,
        npcs,
        units,
        slot_texts: slots.texts,
        slot_order: slots.order,
        persona_order: slots.persona_order,
        persona_all: slots.persona_all,
        hero_ids: slots.hero_ids,
        persona_slot_rules: slots.persona_rules,
        force_default_slots,
        gem_palette,
        kinetic_gems,
        ethereal_gems,
    });
    if slots_complete && !key.is_empty() {
        // Drop any previous GameData outside the CACHE lock so `cached()` never stalls on free.
        let old = {
            let mut cache = CACHE.lock().unwrap_or_else(|e| e.into_inner());
            cache.replace((key, Arc::clone(&data)))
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
                let _ = crate::quick_equip::write_catalog(&data, &dir);
                let _ = data.index.gem_items_slice();
                if crate::schema_mount::is_mounted(&dota_exe) && !crate::dota::is_running() {
                    if let Ok(catalog) = crate::catalog::Catalog::load(&crate::config::assets_dir()) {
                        let (slots, no_merge) = crate::job::schema_layout(&data, &catalog);
                        let _ = crate::schema_mount::apply(&dota_exe, &data.table, &slots, &no_merge);
                    }
                }
            }
        }
    });
}

/// What the hero scripts say about the heroes' slots.
#[derive(Default)]
struct Slots {
    texts: HashMap<(String, String), Vec<String>>,
    order: HashMap<String, Vec<String>>,
    persona_order: HashMap<String, Vec<String>>,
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

/// The loadout captions of every hero's slots, from the hero scripts and the
/// game's English and Russian texts; their order, the persona's, the hero ids.
fn slot_texts(game_dir: &Path) -> Result<Slots, String> {
    let mut tokens: HashMap<String, Vec<String>> = HashMap::new();
    let mut loc_en: HashMap<String, String> = HashMap::new();
    let mut loc_ru: HashMap<String, String> = HashMap::new();
    let parse_lang = |text: &[u8], tokens: &mut HashMap<String, Vec<String>>, loc: &mut HashMap<String, String>| {
        crate::vdf::parse_loc_tokens_with_depth(text, |depth, k, v| {
            let key_low = String::from_utf8_lossy(k).to_lowercase();
            let val = String::from_utf8_lossy(v).into_owned();
            if depth == 2 {
                let list = tokens.entry(key_low.clone()).or_default();
                if !list.contains(&val) {
                    list.push(val.clone());
                }
            }
            loc.entry(key_low).or_insert(val);
        });
    };
    if let Some(text) = crate::vpk::read_file(game_dir, "resource/localization/dota_english.txt")? {
        parse_lang(&text, &mut tokens, &mut loc_en);
    }
    if let Some(text) = crate::vpk::read_file(game_dir, "resource/localization/dota_russian.txt")? {
        parse_lang(&text, &mut tokens, &mut loc_ru);
    }
    let scripts = crate::vpk::read_matching(game_dir, |p| {
        p.strip_prefix("scripts/npc/heroes/").is_some_and(|f| f.ends_with(".txt")) || p == "scripts/npc/npc_heroes.txt"
    })?;
    let complete = !scripts.is_empty();
    let mut out = HashMap::new();
    let mut order: HashMap<String, Vec<String>> = HashMap::new();
    let mut persona_order: HashMap<String, Vec<String>> = HashMap::new();
    let mut persona_all: HashMap<String, Vec<String>> = HashMap::new();
    let mut hero_ids: HashMap<String, u32> = HashMap::new();
    let mut by_index: HashMap<(String, u32), String> = HashMap::new();
    let mut persona_rules: HashMap<(String, String), Vec<SlotEquipRule>> = HashMap::new();
    for bytes in scripts.values() {
        // "npc_dota_hero_x" { ... "ItemSlots" { "0" { "SlotName" "weapon" "SlotText" "#LoadoutSlot_Weapon" } } }
        let s = |b: &[u8]| String::from_utf8_lossy(b).into_owned();
        let mut path: Vec<String> = Vec::new();
        let mut key: Option<&[u8]> = None;
        let (mut slot, mut text, mut shown) = (String::new(), String::new(), true);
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
                        text.clear();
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
                    let slot_block = path.len() >= 3 && path[path.len() - 2].eq_ignore_ascii_case("ItemSlots");
                    if slot_block && path.len() >= 4 && !slot.is_empty() {
                        let hero = path[path.len() - 3].to_ascii_lowercase();
                        let texts = tokens.get(&text.trim_start_matches('#').to_lowercase()).cloned().unwrap_or_default();
                        let name = slot.to_ascii_lowercase();
                        if let Some(si) = slot_index {
                            by_index.entry((hero.clone(), si)).or_insert_with(|| name.clone());
                        }
                        if shown && !name.contains("persona") {
                            order.entry(hero.clone()).or_default().push(name.clone());
                        }
                        // the persona's item slots (its abilities' effects are no item tiles)
                        if name.ends_with("_persona_1") && !name.starts_with("ability_effects") {
                            persona_all.entry(hero.clone()).or_default().push(name.clone());
                            if shown {
                                persona_order.entry(hero.clone()).or_default().push(name.clone());
                                if !slot_rules.is_empty() {
                                    persona_rules.insert((hero.clone(), name.clone()), std::mem::take(&mut slot_rules));
                                }
                            }
                        }
                        out.entry((hero, name)).or_insert(texts);
                    }
                    path.pop();
                    key = None;
                    if slot_block {
                        slot.clear();
                        text.clear();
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
                            && path[path.len() - 2].eq_ignore_ascii_case("CanEquipFromSlotType") =>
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
                    Some(_) if !(path.len() >= 3 && path[path.len() - 2].eq_ignore_ascii_case("ItemSlots")) => {}
                    Some(k) => {
                        if k.eq_ignore_ascii_case(b"SlotIndex") {
                            if let Ok(si) = s(tok).trim().parse::<u32>() {
                                slot_index = Some(si);
                            }
                        } else if k.eq_ignore_ascii_case(b"SlotName") {
                            slot = s(tok);
                        } else if k.eq_ignore_ascii_case(b"SlotText") {
                            text = s(tok);
                        } else if k.eq_ignore_ascii_case(b"DisplayInLoadout") {
                            shown = s(tok).trim() != "0";
                        }
                    }
                },
            }
        });
    }
    Ok(Slots { texts: out, order, persona_order, persona_all, hero_ids, by_index, persona_rules, loc_en, loc_ru, complete })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::mpsc;
    use std::time::{Duration, Instant};

    #[test]
    fn cached_does_not_block_while_load_lock_is_held() {
        let (locked_tx, locked_rx) = mpsc::channel();
        let (release_tx, release_rx) = mpsc::channel();
        let holder = std::thread::spawn(move || {
            let _guard = LOAD_LOCK.lock().unwrap_or_else(|e| e.into_inner());
            let _ = locked_tx.send(());
            let _ = release_rx.recv_timeout(Duration::from_secs(2));
        });
        locked_rx.recv_timeout(Duration::from_secs(1)).expect("holder acquired LOAD_LOCK");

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
