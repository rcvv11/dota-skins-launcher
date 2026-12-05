//! Per-ability cosmetic effect overrides (independent of the worn wearable model,
//! like Dota 2's "Ability Effects" slot on the hero page).
//!
//! Each item in `items_game.txt` tags its spell-specific particles, icons and
//! summon models with `"apply_when_equipped_in_ability_effects_slot" "<N>"`.
//! This module indexes those options per hero from the installed game's VPK
//! (reusing `gamedata::load`) and resolves localized ability names.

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
    pub ability: String,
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
    std::thread::Builder::new()
        .name("ability-fx-index".into())
        .spawn(move || {
            let Some(game_dir) = crate::vpk::game_dir_from_exe(&dota_exe) else { return };
            let Ok(data) = crate::gamedata::load(&game_dir) else { return };
            let built = build_index(data, &game_dir);
            *INDEX.lock().unwrap_or_else(|e| e.into_inner()) = Some(built);
            ctx.request_repaint();
        })
        .ok();
}

fn build_index(data: &crate::gamedata::GameData, game_dir: &std::path::Path) -> HashMap<String, Vec<SlotInfo>> {
    let mut en_tokens: HashMap<String, Vec<String>> = HashMap::new();
    let mut ru_tokens: HashMap<String, Vec<String>> = HashMap::new();
    if let Ok(Some(bytes)) = crate::vpk::read_file(game_dir, "resource/localization/abilities_english.txt") {
        crate::sets::parse_tokens(&bytes, &mut en_tokens);
    }
    if let Ok(Some(bytes)) = crate::vpk::read_file(game_dir, "resource/localization/abilities_russian.txt") {
        crate::sets::parse_tokens(&bytes, &mut ru_tokens);
    }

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
                ability,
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
    fn prettifies_ability_internal_names() {
        assert_eq!(prettify_ability("bane_nightmare", "npc_dota_hero_bane"), "Nightmare");
        assert_eq!(prettify_ability("bane_fiends_grip", "npc_dota_hero_bane"), "Fiends Grip");
        assert_eq!(prettify_ability("faceless_void_chronosphere", "npc_dota_hero_faceless_void"), "Chronosphere");
    }
}
