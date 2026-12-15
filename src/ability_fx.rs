//! Per-ability cosmetic effect overrides indexed from `items_game.txt`.

use std::collections::{BTreeMap, HashMap};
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
            if !self.title_en.is_empty() { &self.title_en } else { &self.title_ru }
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
        let Some((hero, slot_str)) = k.rsplit_once('|') else { continue };
        let Ok(slot) = slot_str.parse::<u32>() else { continue };
        let Some(skin) = catalog
            .skins
            .iter()
            .find(|s| s.id == *item_id || s.name.eq_ignore_ascii_case(item_id))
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
static LOADED_FOR: Mutex<String> = Mutex::new(String::new());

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
        if crate::i18n::is_en() { &self.title_en } else { &self.title_ru }
    }
}

static HERO_ABILITIES: Mutex<Option<HashMap<String, Vec<HeroAbility>>>> = Mutex::new(None);

#[derive(PartialEq)]
struct LoadoutIconKey {
    hero: String,
    persona: bool,
    items: Vec<(ItemRef,String)>,
    picks: Vec<AbilityEffectPick>,
}

struct CosmeticIcons {
    data: std::sync::Arc<crate::gamedata::GameData>,
    pak: Option<crate::vpk::IconPak>,
    cache: Option<(LoadoutIconKey,HashMap<String,String>)>,
}

static COSMETIC_ICONS: Mutex<Option<CosmeticIcons>> = Mutex::new(None);

fn ability_icon_path(texture: &str) -> String {
    let path=texture.trim().trim_start_matches("file://{images}/").trim_start_matches('/')
        .trim_end_matches(".png").replace('\\',"/");
    if path.starts_with("spellicons/") {path} else {format!("spellicons/{path}")}
}

/// Resolve against the in-memory item table only when the outfit changes.
/// Texture identity includes its path, so style/effect changes cannot reuse
/// the old ability texture from IconLoader's cache.
pub fn loadout_abilities(hero: &str,persona: bool,items: &[crate::visuals::HeroItem],picks: &[AbilityEffectPick]) -> Vec<HeroAbility> {
    let mut abilities=hero_abilities(hero);
    if abilities.is_empty() {return abilities;}
    let mut state=COSMETIC_ICONS.lock().unwrap_or_else(|e|e.into_inner());
    let Some(state)=state.as_mut() else {return abilities};
    let key=LoadoutIconKey{hero:crate::schema::norm(hero),persona,
        items:items.iter().map(|h|(h.item.clone(),h.slot.clone())).collect(),picks:picks.to_vec()};
    if state.cache.as_ref().is_none_or(|(cached,_)|cached!=&key) {
        let npc=state.data.npcs.get(&key.hero).map(String::as_str).unwrap_or("");
        let icons=crate::slot_icons::ability_icon_overrides(&state.data,items,picks).into_iter()
            .filter(|((owner,look,_),modifier)| owner==npc && *look==u8::from(persona) && modifier!="-")
            .filter_map(|((_,_,ability),modifier)| {
                let path=ability_icon_path(&modifier);
                state.pak.as_ref().is_some_and(|pak|pak.contains_icon(&path)).then_some((ability,path))
            }).collect();
        state.cache=Some((key,icons));
    }
    if let Some((_,icons))=&state.cache {
        for ability in &mut abilities {
            if let Some(icon)=icons.get(&ability.name) {ability.icon=icon.clone();}
        }
    }
    abilities
}

/// Default hero abilities in authored slot order, excluding talents and hidden
/// helper spells. Loaded alongside the existing ability-effect index.
pub fn hero_abilities(hero: &str) -> Vec<HeroAbility> {
    HERO_ABILITIES.lock().unwrap_or_else(|e|e.into_inner()).as_ref()
        .and_then(|index|index.get(&crate::schema::norm(hero))).cloned().unwrap_or_default()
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

/// Parses ability-effect options from the installed game in a background thread.
pub fn load_in_background(dota_exe: String, ctx: egui::Context) {
    if dota_exe.is_empty() {
        return;
    }
    {
        let mut loaded = LOADED_FOR.lock().unwrap_or_else(|e| e.into_inner());
        if *loaded == dota_exe {
            return;
        }
        *loaded = dota_exe.clone();
    }
    let exe_key = dota_exe.clone();
    let spawned = std::thread::Builder::new()
        .name("ability-fx-index".into())
        .spawn(move || {
            let reset_loaded = || {
                let mut loaded = LOADED_FOR.lock().unwrap_or_else(|e| e.into_inner());
                if *loaded == exe_key {
                    loaded.clear();
                }
            };
            let Some(game_dir) = crate::vpk::game_dir_from_exe(&exe_key) else {
                reset_loaded();
                return;
            };
            let Ok(data) = crate::gamedata::load(&game_dir) else {
                reset_loaded();
                return;
            };
            let pak = crate::vpk::IconPak::open(&game_dir).ok();
            let built = build_index(&data, &game_dir, pak.as_ref());
            *COSMETIC_ICONS.lock().unwrap_or_else(|e|e.into_inner())=Some(CosmeticIcons{
                data,pak,cache:None,
            });
            *INDEX.lock().unwrap_or_else(|e| e.into_inner()) = Some(built);
            ctx.request_repaint();
        });
    if spawned.is_err() {
        let mut loaded = LOADED_FOR.lock().unwrap_or_else(|e| e.into_inner());
        if *loaded == dota_exe {
            loaded.clear();
        }
    }
}

fn build_index(
    data: &crate::gamedata::GameData,
    game_dir: &std::path::Path,
    icons: Option<&crate::vpk::IconPak>,
) -> HashMap<String, Vec<SlotInfo>> {
    let mut en_tokens: HashMap<String, Vec<String>> = HashMap::new();
    let mut ru_tokens: HashMap<String, Vec<String>> = HashMap::new();
    if let Ok(Some(bytes)) = crate::vpk::read_file(game_dir, "resource/localization/abilities_english.txt") {
        crate::sets::parse_tokens(&bytes, &mut en_tokens);
    }
    if let Ok(Some(bytes)) = crate::vpk::read_file(game_dir, "resource/localization/abilities_russian.txt") {
        crate::sets::parse_tokens(&bytes, &mut ru_tokens);
    }

    let scripts=crate::vpk::read_matching(game_dir,|path|
        path=="scripts/npc/npc_heroes.txt" || path=="scripts/npc/npc_abilities.txt"
            || path.starts_with("scripts/npc/heroes/") && path.ends_with(".txt"))
        .unwrap_or_default();
    let mut abilities=build_hero_abilities(&scripts,&data.npcs,&en_tokens,&ru_tokens);
    // Some innate/helper abilities deliberately have no separate HUD texture.
    // Only show spells that have an authored icon, not empty placeholder tiles.
    if let Some(icons)=icons {
        for list in abilities.values_mut() { list.retain(|ability|icons.contains_icon(&ability.icon)); }
    }
    *HERO_ABILITIES.lock().unwrap_or_else(|e|e.into_inner())=Some(abilities);

    // npc_dota_hero_* -> normalized hero display names (there can be aliases)
    let mut npc_to_norms: HashMap<String, Vec<String>> = HashMap::new();
    for (norm_name, npc) in &data.npcs {
        npc_to_norms.entry(npc.to_ascii_lowercase()).or_default().push(norm_name.clone());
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
    out
}

fn build_hero_abilities(
    scripts: &HashMap<String,Vec<u8>>,
    npcs: &HashMap<String,String>,
    en: &HashMap<String,Vec<String>>,
    ru: &HashMap<String,Vec<String>>,
) -> HashMap<String,Vec<HeroAbility>> {
    use crate::kv3::Kv3;
    #[derive(Default)]
    struct Definition { icon: Option<String>, hidden: Option<bool>, innate: Option<bool> }
    impl Definition {
        fn merge(&mut self,other: Self) {
            if other.icon.is_some() {self.icon=other.icon;}
            if other.hidden.is_some() {self.hidden=other.hidden;}
            if other.innate.is_some() {self.innate=other.innate;}
        }
    }
    fn definition(value: &Kv3) -> Definition {
        Definition {
            icon:value.get("AbilityTextureName").and_then(Kv3::as_str).filter(|v|!v.is_empty()).map(str::to_string),
            hidden:value.get("AbilityBehavior").and_then(Kv3::as_str).map(|v|v.contains("DOTA_ABILITY_BEHAVIOR_HIDDEN")),
            innate:["AbilityIsInnate","Innate"].iter().find_map(|key|value.get(key))
                .map(|v|v.as_str()==Some("1") || v.as_f32()==Some(1.0) || v.as_bool()==Some(true)),
        }
    }
    let mut definitions=HashMap::new();
    let mut heroes:HashMap<String,BTreeMap<u32,String>>=HashMap::new();
    let mut files:Vec<_>=scripts.iter().collect();
    // Aggregate defaults first; per-hero scripts can replace their slots/defs.
    files.sort_by_key(|(name,_)| (name.starts_with("scripts/npc/heroes/"),*name));
    for (path,bytes) in files {
        let Ok(text)=std::str::from_utf8(bytes) else { continue };
        let Some(root)=text.find('{').and_then(|start|Kv3::parse(&text[start..])) else { continue };
        let Kv3::Obj(entries)=root else { continue };
        for (name,node) in entries {
            if name.starts_with("npc_dota_hero_") {
                if let Kv3::Obj(fields)=&node {
                    for (field,value) in fields {
                        if let Some(slot)=field.strip_prefix("Ability").and_then(|s|s.parse::<u32>().ok()).filter(|n|(1..=32).contains(n)) {
                            if let Some(ability)=value.as_str() {
                                heroes.entry(name.clone()).or_default().insert(slot,ability.to_string());
                            }
                        }
                    }
                }
                if let Some(Kv3::Obj(defs))=node.get("AbilityDefinitions") {
                    for (ability,value) in defs {
                        definitions.entry(ability.clone()).or_insert_with(Definition::default).merge(definition(value));
                    }
                }
            } else if path.ends_with("npc_abilities.txt") {
                definitions.insert(name,definition(&node));
            }
        }
    }
    let mut out=HashMap::new();
    for (hero,npc) in npcs {
        let Some(slots)=heroes.get(npc) else { continue };
        let mut seen=std::collections::HashSet::new();
        let mut abilities=Vec::new();
        for name in slots.values() {
            if name.is_empty() || name=="generic_hidden" || name=="attribute_bonus" || name.starts_with("special_bonus_") || !seen.insert(name) { continue; }
            let def=definitions.get(name);
            if def.is_some_and(|d|d.hidden==Some(true) && d.innate!=Some(true)) { continue; }
            let key=format!("dota_tooltip_ability_{}",name.to_ascii_lowercase());
            let title_en=en.get(&key).and_then(|v|v.first()).cloned().unwrap_or_else(||prettify_ability(name,npc));
            let title_ru=ru.get(&key).and_then(|v|v.first()).cloned().unwrap_or_else(||title_en.clone());
            let icon=ability_icon_path(def.and_then(|d|d.icon.as_deref()).unwrap_or(name));
            abilities.push(HeroAbility {name:name.clone(),icon,innate:def.is_some_and(|d|d.innate==Some(true)),title_ru,title_en});
        }
        out.insert(hero.clone(),abilities);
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
