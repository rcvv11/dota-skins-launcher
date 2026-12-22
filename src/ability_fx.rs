//! Per-ability cosmetic effect overrides indexed from `items_game.txt`.

use std::collections::{BTreeMap, HashMap};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Mutex;

use eframe::egui;

use crate::catalog::Catalog;
use crate::visuals::ItemRef;

/// An explicit ability-effect override chosen by the user for one hero ability slot.
#[derive(Clone, Debug, PartialEq)]
pub struct AbilityEffectPick {
    /// Hero display name (as in catalog, e.g. "Bane").
    pub hero: String,
    /// Ability effects slot number (`1..=9`, matching `apply_when_equipped_in_ability_effects_slot`).
    pub slot: u32,
    /// The chosen item (with its selected style from `Profile::styles`).
    pub item: ItemRef,
}

/// One ability-effect slot of a hero and all items that can supply effects for it.
#[derive(Clone, Debug)]
pub struct SlotInfo {
    pub slot: u32,
    pub title_ru: String,
    pub title_en: String,
    pub defs: Vec<u32>,
}

impl SlotInfo {
    pub fn label(&self) -> String {
        let title = if crate::i18n::is_en() {
            if !self.title_en.is_empty() {
                &self.title_en
            } else {
                &self.title_ru
            }
        } else if !self.title_ru.is_empty() {
            &self.title_ru
        } else {
            &self.title_en
        };
        if title.is_empty() {
            crate::trf!("Способность {}", "Ability {}", self.slot)
        } else {
            crate::trf!("Способность {} · {}", "Ability {} · {}", self.slot, title)
        }
    }
}

/// Profile key for `(hero, ability_slot)`.
pub fn key(hero: &str, slot: u32) -> String {
    format!("{hero}|{slot}")
}

/// Resolves `Profile::ability_effects` entries against the catalog and `Profile::styles`.
pub fn chosen(
    catalog: &Catalog,
    picks: &BTreeMap<String, String>,
    styles: &BTreeMap<String, u32>,
) -> Vec<AbilityEffectPick> {
    let mut out = Vec::new();
    for (k, item_id) in picks {
        let Some((hero, slot_str)) = k.rsplit_once('|') else {
            continue;
        };
        let Ok(slot) = slot_str.parse::<u32>() else {
            continue;
        };
        let Some(skin) = catalog
            .get(item_id)
            .or_else(|| catalog.get_by_name_ci(item_id))
        else {
            continue;
        };
        let mut item = ItemRef::of(skin);
        item.style = styles.get(&skin.name).copied().unwrap_or(0);
        out.push(AbilityEffectPick {
            hero: hero.to_string(),
            slot,
            item,
        });
    }
    out
}

/// Normalized hero display name -> ordered list of ability-effect slots.
static INDEX: Mutex<Option<HashMap<String, Vec<SlotInfo>>>> = Mutex::new(None);
static LOADED_FOR: Mutex<Option<(String, Option<std::time::SystemTime>)>> = Mutex::new(None);
static GENERATION: AtomicU64 = AtomicU64::new(0);
static VERSION: AtomicU64 = AtomicU64::new(0);

/// Increments whenever the ability-effect index is refreshed or cleared.
pub fn version() -> u64 {
    VERSION.load(Ordering::Acquire)
}

#[derive(Clone, Debug)]
pub struct HeroAbility {
    pub name: String,
    pub icon: String,
    pub innate: bool,
    title_ru: String,
    title_en: String,
}

impl HeroAbility {
    pub fn label(&self) -> &str {
        if crate::i18n::is_en() {
            &self.title_en
        } else {
            &self.title_ru
        }
    }
}

static HERO_ABILITIES: Mutex<Option<HashMap<String, Vec<HeroAbility>>>> = Mutex::new(None);

#[derive(PartialEq)]
struct LoadoutIconKey {
    hero: String,
    persona: bool,
    items: Vec<(ItemRef, String)>,
    picks: Vec<AbilityEffectPick>,
}

struct CosmeticIcons {
    data: std::sync::Arc<crate::gamedata::GameData>,
    pak: Option<crate::vpk::IconPak>,
    cache: Option<(LoadoutIconKey, HashMap<String, String>)>,
}

static COSMETIC_ICONS: Mutex<Option<CosmeticIcons>> = Mutex::new(None);

fn ability_icon_path(texture: &str) -> String {
    let path = texture
        .trim()
        .trim_start_matches("file://{images}/")
        .trim_start_matches('/')
        .trim_end_matches(".png")
        .replace('\\', "/");
    if path.starts_with("spellicons/") {
        path
    } else {
        format!("spellicons/{path}")
    }
}

/// Resolve against the in-memory item table only when the outfit changes.
/// Texture identity includes its path, so style/effect changes cannot reuse
/// the old ability texture from IconLoader's cache.
pub fn loadout_abilities(
    hero: &str,
    persona: bool,
    items: &[crate::visuals::HeroItem],
    picks: &[AbilityEffectPick],
) -> Vec<HeroAbility> {
    let mut abilities = hero_abilities(hero);
    if abilities.is_empty() {
        return abilities;
    }
    let mut state = COSMETIC_ICONS.lock().unwrap_or_else(|e| e.into_inner());
    let Some(state) = state.as_mut() else {
        return abilities;
    };
    let key = LoadoutIconKey {
        hero: crate::schema::norm(hero),
        persona,
        items: items
            .iter()
            .map(|h| (h.item.clone(), h.slot.clone()))
            .collect(),
        picks: picks.to_vec(),
    };
    if state
        .cache
        .as_ref()
        .is_none_or(|(cached, _)| cached != &key)
    {
        let npc = state
            .data
            .npcs
            .get(&key.hero)
            .map(String::as_str)
            .unwrap_or("");
        let icons = crate::slot_icons::ability_icon_overrides(&state.data, items, picks)
            .into_iter()
            .filter(|((owner, look, _), modifier)| {
                owner.eq_ignore_ascii_case(npc) && *look == u8::from(persona) && modifier != "-"
            })
            .filter_map(|((_, _, ability), modifier)| {
                let path = ability_icon_path(&modifier);
                state
                    .pak
                    .as_ref()
                    .is_some_and(|pak| pak.contains_icon(&path))
                    .then_some((ability, path))
            })
            .collect();
        state.cache = Some((key, icons));
    }
    if let Some((_, icons)) = &state.cache {
        for ability in &mut abilities {
            if let Some(icon) = icons.get(&ability.name) {
                ability.icon = icon.clone();
            }
        }
    }
    abilities
}

/// Default hero abilities in authored slot order, excluding talents and hidden
/// helper spells. Loaded alongside the existing ability-effect index.
pub fn hero_abilities(hero: &str) -> Vec<HeroAbility> {
    HERO_ABILITIES
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .as_ref()
        .and_then(|index| index.get(&crate::schema::norm(hero)))
        .cloned()
        .unwrap_or_default()
}

/// Returns all ability-effect slots available for `hero` (empty until loaded or if hero has none).
pub fn for_hero(hero: &str) -> Vec<SlotInfo> {
    let norm = crate::schema::norm(hero);
    INDEX
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .as_ref()
        .and_then(|map| map.get(&norm))
        .cloned()
        .unwrap_or_default()
}

fn pak_mtime(dota_exe: &str) -> Option<std::time::SystemTime> {
    let dir = crate::vpk::game_dir_from_exe(dota_exe)?;
    std::fs::metadata(dir.join("pak01_dir.vpk"))
        .and_then(|m| m.modified())
        .ok()
}

/// Clears cached ability-effect state and invalidates any in-flight load.
pub fn reset() {
    let mut loaded = LOADED_FOR.lock().unwrap_or_else(|e| e.into_inner());
    let mut index = INDEX.lock().unwrap_or_else(|e| e.into_inner());
    let mut abilities = HERO_ABILITIES.lock().unwrap_or_else(|e| e.into_inner());
    let mut cosmetic = COSMETIC_ICONS.lock().unwrap_or_else(|e| e.into_inner());
    GENERATION.fetch_add(1, Ordering::SeqCst);
    *loaded = None;
    *index = None;
    *abilities = None;
    *cosmetic = None;
    VERSION.fetch_add(1, Ordering::Release);
}

fn clear_loaded_for_if_gen(gen: u64) {
    let mut loaded = LOADED_FOR.lock().unwrap_or_else(|e| e.into_inner());
    if GENERATION.load(Ordering::SeqCst) == gen {
        *loaded = None;
    }
}

/// Parses ability-effect options from the installed game in a background thread.
pub fn load_in_background(dota_exe: String, ctx: egui::Context) {
    if dota_exe.is_empty() {
        return;
    }
    let key = (dota_exe.clone(), pak_mtime(&dota_exe));
    let gen = {
        let mut loaded = LOADED_FOR.lock().unwrap_or_else(|e| e.into_inner());
        if loaded.as_ref() == Some(&key) {
            return;
        }
        let _index = INDEX.lock().unwrap_or_else(|e| e.into_inner());
        *loaded = Some(key);
        GENERATION.fetch_add(1, Ordering::SeqCst) + 1
    };
    let spawned = std::thread::Builder::new()
        .name("ability-fx-index".into())
        .spawn(move || {
            let Some(game_dir) = crate::vpk::game_dir_from_exe(&dota_exe) else {
                clear_loaded_for_if_gen(gen);
                return;
            };
            let Ok(data) = crate::gamedata::load(&game_dir) else {
                clear_loaded_for_if_gen(gen);
                return;
            };
            let pak = crate::vpk::IconPak::open(&game_dir).ok();
            let (built_index, built_abilities) = build_index(&data, &game_dir, pak.as_ref());
            let mut index = INDEX.lock().unwrap_or_else(|e| e.into_inner());
            let mut abilities = HERO_ABILITIES.lock().unwrap_or_else(|e| e.into_inner());
            let mut cosmetic = COSMETIC_ICONS.lock().unwrap_or_else(|e| e.into_inner());
            if GENERATION.load(Ordering::SeqCst) == gen {
                *index = Some(built_index);
                *abilities = Some(built_abilities);
                *cosmetic = Some(CosmeticIcons {
                    data,
                    pak,
                    cache: None,
                });
                VERSION.fetch_add(1, Ordering::Release);
                drop(cosmetic);
                drop(abilities);
                drop(index);
                ctx.request_repaint();
            }
        });
    if spawned.is_err() {
        clear_loaded_for_if_gen(gen);
    }
}

fn build_index(
    data: &crate::gamedata::GameData,
    game_dir: &std::path::Path,
    icons: Option<&crate::vpk::IconPak>,
) -> (
    HashMap<String, Vec<SlotInfo>>,
    HashMap<String, Vec<HeroAbility>>,
) {
    const LOC_EN: &str = "resource/localization/abilities_english.txt";
    const LOC_RU: &str = "resource/localization/abilities_russian.txt";
    let mut en_tokens: HashMap<String, Vec<String>> = HashMap::new();
    let mut ru_tokens: HashMap<String, Vec<String>> = HashMap::new();
    let mut scripts = crate::vpk::read_matching(game_dir, |path| {
        path == LOC_EN
            || path == LOC_RU
            || path == "scripts/npc/npc_heroes.txt"
            || path == "scripts/npc/npc_abilities.txt"
            || (path.starts_with("scripts/npc/heroes/") && path.ends_with(".txt"))
    })
    .unwrap_or_default();
    if let Some(bytes) = scripts.remove(LOC_EN) {
        crate::sets::parse_tokens(&bytes, &mut en_tokens);
    }
    if let Some(bytes) = scripts.remove(LOC_RU) {
        crate::sets::parse_tokens(&bytes, &mut ru_tokens);
    }
    let mut abilities = build_hero_abilities(&scripts, &data.npcs, &en_tokens, &ru_tokens);
    // Some innate/helper abilities deliberately have no separate HUD texture.
    // Only show spells that have an authored icon, not empty placeholder tiles.
    if let Some(icons) = icons {
        for list in abilities.values_mut() {
            list.retain(|ability| icons.contains_icon(&ability.icon));
        }
    }

    // npc_dota_hero_* -> normalized hero display names (there can be aliases)
    let mut npc_to_norms: HashMap<String, Vec<String>> = HashMap::new();
    for (norm_name, npc) in &data.npcs {
        npc_to_norms
            .entry(npc.to_ascii_lowercase())
            .or_default()
            .push(norm_name.clone());
    }

    let raw = data.index.ability_effect_slots();
    let mut out: HashMap<String, Vec<SlotInfo>> = HashMap::new();
    for (npc, slots) in raw {
        let mut list = Vec::new();
        for (slot, (ability_opt, defs)) in slots {
            let ability = ability_opt.unwrap_or_default();
            let tok_key = format!("dota_tooltip_ability_{}", ability.to_ascii_lowercase());
            let title_en = en_tokens
                .get(&tok_key)
                .and_then(|v| v.first())
                .cloned()
                .unwrap_or_else(|| prettify_ability(&ability, &npc));
            let title_ru = ru_tokens
                .get(&tok_key)
                .and_then(|v| v.first())
                .cloned()
                .unwrap_or_else(|| title_en.clone());
            list.push(SlotInfo {
                slot,
                title_ru,
                title_en,
                defs,
            });
        }
        if let Some(norms) = npc_to_norms.get(&npc) {
            for norm_name in norms {
                out.insert(norm_name.clone(), list.clone());
            }
        }
    }
    (out, abilities)
}

fn build_hero_abilities(
    scripts: &HashMap<String, Vec<u8>>,
    npcs: &HashMap<String, String>,
    en: &HashMap<String, Vec<String>>,
    ru: &HashMap<String, Vec<String>>,
) -> HashMap<String, Vec<HeroAbility>> {
    use crate::vdf::{Lexer, Tok};
    #[derive(Default)]
    struct Definition {
        icon: Option<String>,
        hidden: Option<bool>,
        innate: Option<bool>,
    }
    impl Definition {
        fn merge(&mut self, other: Self) {
            if other.icon.is_some() {
                self.icon = other.icon;
            }
            if other.hidden.is_some() {
                self.hidden = other.hidden;
            }
            if other.innate.is_some() {
                self.innate = other.innate;
            }
        }
        fn apply_field(&mut self, field: &str, value: &str) {
            if field == "AbilityTextureName" {
                if !value.is_empty() {
                    self.icon = Some(value.to_string());
                }
            } else if field == "AbilityBehavior" {
                self.hidden = Some(value.contains("DOTA_ABILITY_BEHAVIOR_HIDDEN"));
            } else if field == "AbilityIsInnate" || field == "Innate" {
                self.innate = Some(
                    value == "1"
                        || value.eq_ignore_ascii_case("true")
                        || value.parse::<f32>().ok() == Some(1.0),
                );
            }
        }
    }
    let mut definitions: HashMap<String, Definition> = HashMap::new();
    let mut heroes: HashMap<String, BTreeMap<u32, String>> = HashMap::new();
    let mut files: Vec<_> = scripts.iter().collect();
    // Aggregate defaults first; per-hero scripts can replace their slots/defs.
    files.sort_by_key(|(name, _)| (name.starts_with("scripts/npc/heroes/"), *name));
    for (path, bytes) in files {
        let text = String::from_utf8_lossy(bytes);
        let is_abilities_file = path.ends_with("npc_abilities.txt");
        let mut lex = Lexer::new(&text);
        let mut stack: Vec<String> = Vec::new();
        let mut pending: Option<String> = None;
        let mut cur_def: Option<(usize, String, bool, Definition)> = None;
        while let Some(tok) = lex.next() {
            match tok {
                Tok::Open => {
                    let name = pending.take().unwrap_or_default();
                    stack.push(name);
                    if stack.len() == 4
                        && stack[1].starts_with("npc_dota_hero_")
                        && stack[2] == "AbilityDefinitions"
                    {
                        cur_def = Some((4, stack[3].clone(), true, Definition::default()));
                    } else if is_abilities_file
                        && stack.len() == 2
                        && !stack[1].starts_with("npc_dota_hero_")
                    {
                        cur_def = Some((2, stack[1].clone(), false, Definition::default()));
                    }
                }
                Tok::Close => {
                    if let Some((depth, _, _, _)) = &cur_def {
                        if *depth == stack.len() {
                            if let Some((_, ability, merge, def)) = cur_def.take() {
                                if merge {
                                    definitions.entry(ability).or_default().merge(def);
                                } else {
                                    definitions.insert(ability, def);
                                }
                            }
                        }
                    }
                    stack.pop();
                    pending = None;
                }
                Tok::Str(s) => match pending.take() {
                    None => pending = Some(s.to_string()),
                    Some(field) => {
                        if stack.len() == 2 && stack[1].starts_with("npc_dota_hero_") {
                            if let Some(slot) = field
                                .strip_prefix("Ability")
                                .and_then(|n| n.parse::<u32>().ok())
                                .filter(|n| (1..=32).contains(n))
                            {
                                heroes
                                    .entry(stack[1].clone())
                                    .or_default()
                                    .insert(slot, s.to_string());
                            }
                        }
                        if let Some((depth, _, _, def)) = cur_def.as_mut() {
                            if *depth == stack.len() {
                                def.apply_field(&field, s);
                            }
                        }
                    }
                },
            }
        }
    }
    let mut out = HashMap::new();
    for (hero, npc) in npcs {
        let Some(slots) = heroes.get(npc) else {
            continue;
        };
        let mut seen = std::collections::HashSet::new();
        let mut abilities = Vec::new();
        for name in slots.values() {
            if name.is_empty()
                || name == "generic_hidden"
                || name == "attribute_bonus"
                || name.starts_with("special_bonus_")
                || !seen.insert(name)
            {
                continue;
            }
            let def = definitions.get(name);
            if def.is_some_and(|d| d.hidden == Some(true) && d.innate != Some(true)) {
                continue;
            }
            let key = format!("dota_tooltip_ability_{}", name.to_ascii_lowercase());
            let title_en = en
                .get(&key)
                .and_then(|v| v.first())
                .cloned()
                .unwrap_or_else(|| prettify_ability(name, npc));
            let title_ru = ru
                .get(&key)
                .and_then(|v| v.first())
                .cloned()
                .unwrap_or_else(|| title_en.clone());
            let icon = ability_icon_path(def.and_then(|d| d.icon.as_deref()).unwrap_or(name));
            abilities.push(HeroAbility {
                name: name.clone(),
                icon,
                innate: def.is_some_and(|d| d.innate == Some(true)),
                title_ru,
                title_en,
            });
        }
        out.insert(hero.clone(), abilities);
    }
    out
}

/// Turns `"bane_nightmare"` for `"npc_dota_hero_bane"` into `"Nightmare"`.
fn prettify_ability(ability: &str, npc: &str) -> String {
    if ability.is_empty() {
        return String::new();
    }
    let hero_prefix = npc.strip_prefix("npc_dota_hero_").unwrap_or("");
    let rest = if !hero_prefix.is_empty() {
        ability
            .strip_prefix(hero_prefix)
            .and_then(|s| s.strip_prefix('_'))
            .unwrap_or(ability)
    } else {
        ability
    };
    rest.split('_')
        .filter(|w| !w.is_empty())
        .map(|w| {
            let mut ch = w.chars();
            match ch.next() {
                Some(first) => format!("{}{}", first.to_ascii_uppercase(), ch.as_str()),
                None => String::new(),
            }
        })
        .collect::<Vec<_>>()
        .join(" ")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn build_hero_abilities_streams_kv1_with_overrides_and_innates() {
        let mut scripts = HashMap::new();
        scripts.insert(
            "scripts/npc/npc_abilities.txt".to_string(),
            br#"#base "abilities_base.txt"
"DOTAAbilities"
{
    "test_q"
    {
        "AbilityTextureName" "custom_q"
        "AbilityValues" { "AbilityTextureName" "ignored_nested" }
    }
    "test_hidden"
    {
        "AbilityBehavior" "DOTA_ABILITY_BEHAVIOR_HIDDEN"
    }
    "test_innate"
    {
        "AbilityBehavior" "DOTA_ABILITY_BEHAVIOR_HIDDEN | DOTA_ABILITY_BEHAVIOR_PASSIVE"
        "Innate" "1"
    }
}"#
            .to_vec(),
        );
        scripts.insert(
            "scripts/npc/npc_heroes.txt".to_string(),
            br#""DOTAHeroes"
{
    "npc_dota_hero_test"
    {
        "Ability1" "test_q"
        "Ability2" "test_hidden"
        "Ability3" "test_innate"
        "Ability4" "generic_hidden"
    }
}"#
            .to_vec(),
        );
        scripts.insert(
            "scripts/npc/heroes/npc_dota_hero_test.txt".to_string(),
            br#""DOTAHeroes"
{
    "npc_dota_hero_test"
    {
        "AbilityDefinitions"
        {
            "test_innate"
            {
                "AbilityTextureName" "innate_icon"
            }
        }
    }
}"#
            .to_vec(),
        );
        let npcs = HashMap::from([("test".to_string(), "npc_dota_hero_test".to_string())]);
        let en = HashMap::from([(
            "dota_tooltip_ability_test_q".to_string(),
            vec!["Strike".to_string()],
        )]);
        let ru = HashMap::new();

        let res = build_hero_abilities(&scripts, &npcs, &en, &ru);
        let list = res.get("test").expect("hero parsed");
        assert_eq!(list.len(), 2);
        assert_eq!(list[0].name, "test_q");
        assert_eq!(list[0].icon, "spellicons/custom_q");
        assert!(!list[0].innate);
        assert_eq!(list[1].name, "test_innate");
        assert_eq!(list[1].icon, "spellicons/innate_icon");
        assert!(list[1].innate);
    }
}
