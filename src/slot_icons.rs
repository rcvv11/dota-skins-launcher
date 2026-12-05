//! Item icons in Dota's slot tiles. The hero page shows each slot's equipped item
//! (the default one, or one you own) as a small icon, in the "equipped" row and in
//! the wardrobe's slot list; changer.dll puts the preset's item there instead.
//! A tile is known by the hero page's hero name and the tile's slot caption, so
//! the swap table gets `slotdef|<HERO>|<CAPTION>|<item>|<style>` (keys upper case,
//! letters and digits only; a caption in English and in Russian). The "equipped"
//! row's tiles have no caption: they follow the hero script's slot order, given as
//! `slotdef|<HERO>|#<position>|<item>|<style>` and `slotdef|<HERO>|#LEN|<count>|0`.
//! Then the item's icon as a Panorama image path (an item in a style: that style's
//! icon) and its rarity: the script lays the icon over the game's own and colours the
//! rarity strip itself, so the game redrawing a tile does not show.
//! A persona's slots have the classic ones' captions: theirs are `PERSONA<CAPTION>`,
//! and the persona's "equipped" row `#P<position>`/`#PLEN` (its slots shown in the
//! loadout) and `#Q<position>`/`#QLEN` (all its item slots); the script takes these
//! while the hero page shows the persona.

use crate::visuals::HeroItem;

/// Upper case, letters and digits only: how the interface script compares names.
pub fn key(s: &str) -> String {
    s.chars().filter(|c| c.is_alphanumeric()).flat_map(|c| c.to_uppercase()).collect()
}

pub fn config_lines(data: &crate::gamedata::GameData, items: &[HeroItem]) -> Vec<String> {
    let mut lines = Vec::new();
    let mut seen = std::collections::HashSet::new();
    // always our icon (an item in a style: that style's): Dota redraws the tile with the
    // account's own item, and only our image over it keeps the preset's showing
    let icon = |h: &HeroItem| -> String {
        data.index.style_icon(&h.item).map(|i| format!("file://{{images}}/{}.png", i.trim())).unwrap_or_default()
    };
    // the tile's rarity strip (the script colours it itself: Dota's redraws reset it)
    let rarity = |h: &HeroItem| data.index.rarity(&h.item).unwrap_or_default();
    for h in items {
        let Some(def) = h.item.index else { continue };
        let icon = icon(h);
        let rarity = rarity(h);
        for hero in &h.heroes {
            let Some(npc) = data.npcs.get(&crate::schema::norm(hero)) else { continue };
            let mut captions = data.slot_texts.get(&(npc.to_ascii_lowercase(), h.slot.to_ascii_lowercase())).cloned().unwrap_or_default();
            if captions.is_empty() {
                captions.push(h.slot.clone());
            }
            let prefix = if h.slot.ends_with("_persona_1") { "PERSONA" } else { "" };
            for caption in captions {
                let caption = format!("{prefix}{caption}");
                let line = format!("slotdef|{}|{}|{def}|{}|{icon}|{rarity}", key(hero), key(&caption), h.item.style);
                // one item per hero and caption: the first wins
                if seen.insert((key(hero), key(&caption))) {
                    lines.push(line);
                }
            }
        }
    }
    // the "equipped" row: positions in the hero's slot order
    let mut heroes: Vec<(&String, String)> = Vec::new();
    for h in items {
        for hero in &h.heroes {
            if let Some(npc) = data.npcs.get(&crate::schema::norm(hero)) {
                if !heroes.iter().any(|(_, n)| n == npc) {
                    heroes.push((hero, npc.clone()));
                }
            }
        }
    }
    for (hero, npc) in heroes {
        let npc = npc.to_ascii_lowercase();
        let orders = [("#", data.slot_order.get(&npc)), ("#P", data.persona_order.get(&npc)), ("#Q", data.persona_all.get(&npc))];
        for (tag, order) in orders {
            let Some(order) = order else { continue };
            lines.push(format!("slotdef|{}|{tag}LEN|{}|0", key(hero), order.len()));
            for (pos, slot) in order.iter().enumerate() {
                let picked = items.iter().find(|h| h.slot.eq_ignore_ascii_case(slot) && h.heroes.iter().any(|x| x == hero));
                if let Some(h) = picked {
                    if let Some(def) = h.item.index {
                        lines.push(format!("slotdef|{}|{tag}{pos}|{def}|{}|{}|{}", key(hero), h.item.style, icon(h), rarity(h)));
                    }
                }
            }
        }
    }
    lines
}

/// Dota's persona switch (changer.dll): every hero's persona, `personadef|<HERO>|<hero
/// id>|<persona item>|<npc>` (a press on the switch, on the hero page or the strategy
/// screen, shows it at once), and the ones the preset has, `persona|<hero id>`: the hero
/// page shows those as worn.
pub fn persona_lines(data: &crate::gamedata::GameData, catalog: &crate::catalog::Catalog, items: &[HeroItem]) -> Vec<String> {
    let mut lines = Vec::new();
    for s in catalog.skins.iter().filter(|s| s.slot == "persona_selector") {
        let Some(def) = s.index else { continue };
        for hero in s.hero_names() {
            let Some(npc) = data.npcs.get(&crate::schema::norm(hero)) else { continue };
            let Some(id) = data.hero_ids.get(&npc.to_ascii_lowercase()) else { continue };
            let classic = data.index.default_def(npc, "persona_selector").unwrap_or(0);
            lines.push(format!("personadef|{}|{id}|{def}|{}|{classic}", key(hero), npc.to_ascii_lowercase()));
            if items.iter().any(|h| h.slot == "persona_selector" && h.item.index == Some(def)) {
                lines.push(format!("persona|{id}"));
            }
        }
    }
    lines
}

/// The heroes the game dresses itself in the menu (changer.dll): a hero whose preset has a
/// body item (`hero_base`, an arcana: Legion Commander's Blades of Voth Domosh) gets its
/// skin, stance and effects from the game only, so all its preset items are shown as worn,
/// `wear|<hero id>|<npc>|<slot>|<item>|<style>|<own glows>`. Also a hero with an item giving
/// it another body (`entity_model`, Razor's Voidstorm Asylum Tormentor): the game then knows
/// the body is the item's, and makes the hero anew when the item goes (the page kept him,
/// given his own body by name in place, and drew nothing of it). The game makes none of such
/// an item's effects: "1", the script's glows stay on the hero.
pub fn wear_lines(data: &crate::gamedata::GameData, items: &[HeroItem]) -> Vec<String> {
    let mut lines = Vec::new();
    let mut bodies: Vec<(&String, bool)> = Vec::new();
    for h in items.iter().filter(|h| h.item.index.is_some()) {
        let entity_model = data.index.gives_body(&h.item);
        if h.slot != "hero_base" && !entity_model {
            continue;
        }
        for hero in &h.heroes {
            match bodies.iter_mut().find(|(n, _)| *n == hero) {
                Some(b) => b.1 |= entity_model,
                None => bodies.push((hero, entity_model)),
            }
        }
    }
    for (hero, own_glows) in bodies {
        let Some(npc) = data.npcs.get(&crate::schema::norm(hero)) else { continue };
        let Some(id) = data.hero_ids.get(&npc.to_ascii_lowercase()) else { continue };
        for h in items.iter().filter(|h| h.heroes.contains(hero) && !crate::catalog::is_persona_slot(&h.slot)) {
            if let Some(def) = h.item.index {
                lines.push(format!("wear|{id}|{npc}|{}|{def}|{}|{}", h.slot, h.item.style, u8::from(own_glows)));
            }
        }
    }
    lines
}

/// The preset's slots whose items can give the hero another body (changer.dll), `bodyslot|<hero
/// id>|<slot>|<slot's default item>|<item>,<item>,...`: one of those worn on the account, the
/// hero page is given the slot's default item instead, and the preset's item goes over it as a
/// file swap. Else the game dressed the hero in the account's item: Phantom Assassin kept
/// Manifold Paradox's body and effects under the preset's Hell's Usher. Only a slot the preset
/// has an item for (a slot it leaves alone keeps the account's item), and not when that item
/// is a body item itself (the hero is dressed by `wear` lines then).
pub fn body_slot_lines(data: &crate::gamedata::GameData, items: &[HeroItem]) -> Vec<String> {
    let gives_body = |slot: &str, item: &crate::visuals::ItemRef| slot == "hero_base" || data.index.gives_body(item);
    let mut lines = Vec::new();
    let mut seen = std::collections::HashSet::new();
    for h in items.iter().filter(|h| h.item.index.is_some() && !crate::catalog::is_persona_slot(&h.slot)) {
        if gives_body(&h.slot, &h.item) {
            continue;
        }
        for hero in &h.heroes {
            let Some(npc) = data.npcs.get(&crate::schema::norm(hero)) else { continue };
            let npc = npc.to_ascii_lowercase();
            if !seen.insert((npc.clone(), h.slot.clone())) {
                continue;
            }
            let Some(id) = data.hero_ids.get(&npc) else { continue };
            let Some(classic) = data.index.default_def(&npc, &h.slot) else { continue };
            let defs: Vec<u32> = data.index.body_defs(&npc, &h.slot).into_iter()
                .filter(|d| *d != classic)
                .collect();
            if defs.is_empty() {
                continue;
            }
            let list: Vec<String> = defs.iter().map(u32::to_string).collect();
            lines.push(format!("bodyslot|{id}|{}|{classic}|{}", h.slot, list.join(",")));
        }
    }
    lines
}

/// A wearable's actual definition identifies its slot even when the account's
/// equipped item is missing from .soc. Only live local wearables use these models;
/// shared files and wardrobe cards keep their usual replacements.
pub fn model_lines(data: &crate::gamedata::GameData, items: &[HeroItem], reqs: &[crate::extract::Req]) -> Vec<String> {
    let mut lines = Vec::new();
    for h in items.iter().filter(|h| crate::schema::wearable_slot(&h.slot)) {
        for hero in &h.heroes {
            let Some(npc) = data.npcs.get(&crate::schema::norm(hero)) else { continue };
            let default = data.index.default_def(npc, &h.slot)
                .and_then(|def| data.index.player_model(&crate::visuals::ItemRef { index: Some(def), ..Default::default() }))
                .map(|m| crate::extract::compiled_path(&m));
            let model = reqs.iter().find(|r| r.id == h.item.name && default.as_deref() == Some(r.dst.as_str()))
                .map(|r| r.src.trim_end_matches("_c").to_string())
                .or_else(|| data.index.style_model(&h.item)).or_else(|| h.model.clone());
            let Some(model) = model.filter(|m| m.ends_with(".vmdl")) else { continue };
            let mut defs = data.index.slot_defs(npc, &h.slot);
            defs.sort_unstable();
            defs.dedup();
            if !defs.is_empty() {
                lines.push(format!("slotmodel|{npc}|{model}|{}", defs.iter().map(u32::to_string).collect::<Vec<_>>().join(",")));
            }
        }
    }
    lines
}

/// The stance the preset's items give the hero in the menu (changer.dll): their activity
/// modifiers, `actmod|<npc>|<hero id>|<modifier>|<1: a persona's>` (Legion Commander's
/// arcana: `dualwield` and `arcana`, both swords in hand). A taunt's is its animation, not
/// a stance.
pub fn actmod_lines(data: &crate::gamedata::GameData, items: &[HeroItem]) -> Vec<String> {
    let mut lines = Vec::new();
    for h in items.iter().filter(|h| !h.slot.eq_ignore_ascii_case("taunt")) {
        let Some(mods) = data.index.modifiers(&h.item) else { continue };
        let persona = u8::from(crate::catalog::is_persona_slot(&h.slot));
        for m in mods.iter().filter(|m| m.kind == "activity") {
            // on every activity ("ALL", or none said): one for a single activity is a taunt's
            if m.asset.as_deref().is_some_and(|a| !a.is_empty() && !a.eq_ignore_ascii_case("ALL")) {
                continue;
            }
            let Some(modifier) = m.modifier.as_deref().map(str::trim).filter(|s| !s.is_empty() && !s.contains('|')) else {
                continue;
            };
            for hero in &h.heroes {
                let Some(npc) = data.npcs.get(&crate::schema::norm(hero)) else { continue };
                let id = data.hero_ids.get(&npc.to_ascii_lowercase()).copied().unwrap_or_default();
                let line = format!("actmod|{npc}|{id}|{modifier}|{persona}");
                if !lines.contains(&line) {
                    lines.push(line);
                }
            }
        }
    }
    lines
}

/// Custom ability icons for the local hero in a match (`ability_icon` asset
/// modifiers): `abilityicon|<npc>|<ability>|<modifier_or_->|<persona>`.
/// A `-` modifier explicitly restores the default icon when a preset item
/// replaces a slot where an account-owned item could otherwise supply a custom
/// ability icon.
#[cfg(test)]
pub fn ability_icon_lines(data: &crate::gamedata::GameData, items: &[HeroItem]) -> Vec<String> {
    ability_icon_lines_with_overrides(data, items, &[])
}

pub fn ability_icon_lines_with_overrides(
    data: &crate::gamedata::GameData,
    items: &[HeroItem],
    ability_effects: &[crate::ability_fx::AbilityEffectPick],
) -> Vec<String> {
    let mut icons: std::collections::BTreeMap<(String, u8, String), String> = std::collections::BTreeMap::new();
    let mut overridden_slots: std::collections::HashMap<String, std::collections::HashSet<u32>> = Default::default();
    for pick in ability_effects {
        let Some(npc) = data.npcs.get(&crate::schema::norm(&pick.hero)) else { continue };
        let npc = npc.to_ascii_lowercase();
        overridden_slots.entry(npc.clone()).or_default().insert(pick.slot);
        for (ability, modifier) in data.index.ability_icons_for_slot(&pick.item, pick.slot) {
            icons.insert((npc.clone(), 0, ability), modifier);
        }
    }
    let empty_slots = std::collections::HashSet::new();
    for h in items {
        let persona = u8::from(crate::catalog::is_persona_slot(&h.slot));
        for hero in &h.heroes {
            let Some(npc) = data.npcs.get(&crate::schema::norm(hero)) else { continue };
            let npc = npc.to_ascii_lowercase();
            let skip = if persona == 0 {
                overridden_slots.get(&npc).unwrap_or(&empty_slots)
            } else {
                &empty_slots
            };
            let mods = data.index.ability_icons_skipping(&h.item, skip);
            for (ability, modifier) in mods {
                icons.entry((npc.clone(), persona, ability)).or_insert(modifier);
            }
        }
    }
    for h in items {
        let persona = u8::from(crate::catalog::is_persona_slot(&h.slot));
        for hero in &h.heroes {
            let Some(npc) = data.npcs.get(&crate::schema::norm(hero)) else { continue };
            let npc = npc.to_ascii_lowercase();
            for ability in data.index.slot_ability_icons(&npc, &h.slot) {
                icons.entry((npc.clone(), persona, ability)).or_insert_with(|| "-".to_string());
            }
        }
    }
    icons
        .into_iter()
        .map(|((npc, persona, ability), modifier)| format!("abilityicon|{npc}|{ability}|{modifier}|{persona}"))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::catalog::{Catalog, Skin};
    use crate::gamedata::GameData;
    use crate::visuals::{self, Table};

    fn data() -> GameData {
        let table = include_bytes!("testdata/loadout_items.txt");
        let mut npcs = crate::schema::hero_npcs(table);
        npcs.insert("lifestealer".into(), "npc_dota_hero_life_stealer".into());
        GameData {
            table, index: Table::new(table), npcs, units: Default::default(),
            slot_texts: Default::default(), slot_order: Default::default(),
            persona_order: Default::default(), persona_all: Default::default(),
            hero_ids: [("phantom_assassin", 44), ("life_stealer", 54), ("tidehunter", 29), ("lich", 31), ("sven", 18), ("pugna", 45)]
                .into_iter().map(|(npc, id)| (format!("npc_dota_hero_{npc}"), id)).collect(),
        }
    }

    fn skin(hero: &str, slot: &str, def: u32) -> Skin {
        Skin { id: def.to_string(), hero: hero.into(), slot: slot.into(), index: Some(def), ..Default::default() }
    }

    #[test]
    fn all_five_new_automatons_have_switch_and_classic_definitions() {
        let data = data();
        let skins: Vec<_> = [("Lifestealer", 31136), ("Tidehunter", 31356), ("Lich", 36192), ("Sven", 36258), ("Pugna", 33977)]
            .into_iter().map(|(hero, def)| skin(hero, "persona_selector", def)).collect();
        let catalog = Catalog { skins, ..Default::default() };
        for s in &catalog.skins {
            let items = visuals::hero_items(&[s]);
            let lines = persona_lines(&data, &catalog, &items);
            let npc = &data.npcs[&crate::schema::norm(&s.hero)];
            let id = data.hero_ids[npc];
            let classic = data.index.default_def(npc, "persona_selector").unwrap();
            assert!(lines.contains(&format!("personadef|{}|{id}|{}|{npc}|{classic}", key(&s.hero), s.index.unwrap())));
            assert_eq!(lines.iter().filter(|l| l.starts_with("persona|")).collect::<Vec<_>>(), vec![&format!("persona|{id}")]);
            assert!(!persona_lines(&data, &catalog, &[]).iter().any(|l| l.starts_with("persona|")));
        }
    }

    #[test]
    fn ordinary_pa_weapon_resets_owned_arcana_even_if_catalog_lacks_it() {
        let data = data();
        let weapon = skin("Phantom Assassin", "weapon", 8000);
        let items = visuals::hero_items(&[&weapon]);
        assert_eq!(body_slot_lines(&data, &items), vec!["bodyslot|44|weapon|140|7247"]);
        assert!(wear_lines(&data, &items).is_empty());
        assert!(body_slot_lines(&data, &[]).is_empty());
        let arcana = skin("Phantom Assassin", "weapon", 7247);
        let items = visuals::hero_items(&[&arcana]);
        assert!(body_slot_lines(&data, &items).is_empty());
        assert_eq!(wear_lines(&data, &items), vec!["wear|44|npc_dota_hero_phantom_assassin|weapon|7247|0|1"]);
    }

    #[test]
    fn summoned_model_does_not_dress_hero_as_an_arcana() {
        let data = data();
        assert!(!data.index.gives_body(&visuals::ItemRef { index: Some(9000), ..Default::default() }));
        assert!(data.index.body_defs("npc_dota_hero_lycan", "summon").is_empty());
    }

    #[test]
    fn slot_models_use_selected_refit_without_owned_inventory() {
        let table = br#""items_game" { "items" {
            "1" { "prefab" "default_item" "item_slot" "shoulder" "model_player" "models/default.vmdl" "used_by_heroes" { "npc_dota_hero_queenofpain" "1" } }
            "2" { "item_slot" "shoulder" "model_player" "models/account.vmdl" "used_by_heroes" { "npc_dota_hero_queenofpain" "1" } }
            "23697" { "item_slot" "shoulder" "model_player" "models/frock.vmdl" "used_by_heroes" { "npc_dota_hero_queenofpain" "1" } }
            "4" { "item_slot" "head" "used_by_heroes" { "npc_dota_hero_queenofpain" "1" } }
        } }"#;
        let mut data = data();
        data.table = table;
        data.index = Table::new(table);
        data.npcs.insert("queenofpain".into(), "npc_dota_hero_queenofpain".into());
        let mut frock = skin("Queen of Pain", "shoulder", 23697);
        frock.name = "Bloodfeather Frock".into();
        frock.model = Some("models/frock.vmdl".into());
        let items = visuals::hero_items(&[&frock]);
        let reqs = vec![crate::extract::Req {
            id: frock.name.clone(), src: "models/frock_refit.vmdl_c".into(), dst: "models/default.vmdl_c".into(),
        }];
        assert_eq!(model_lines(&data, &items, &reqs), vec![
            "slotmodel|npc_dota_hero_queenofpain|models/frock_refit.vmdl|1,2,23697",
        ]);
        assert_eq!(model_lines(&data, &items, &[]), vec![
            "slotmodel|npc_dota_hero_queenofpain|models/frock.vmdl|1,2,23697",
        ]);
        assert!(model_lines(&data, &[], &reqs).is_empty());
    }

    #[test]
    fn ability_icon_lines_emits_custom_styled_reset_and_persona() {
        let table = br#""items_game" { "items" {
            "14964" { "item_slot" "back" "used_by_heroes" { "npc_dota_hero_bane" "1" }
                "visuals" {
                    "asset_modifier0" { "type" "ability_icon" "asset" "bane_fiends_grip" "modifier" "bane/origin_of_the_unmaking/bane_fiends_grip" }
                }
            }
            "8100" { "item_slot" "back" "used_by_heroes" { "npc_dota_hero_bane" "1" } }
            "7692" { "item_slot" "head" "used_by_heroes" { "npc_dota_hero_bane" "1" }
                "visuals" {
                    "asset_modifier0" { "type" "ability_icon" "asset" "bane_nightmare" "modifier" "bane/slumbering_terror/bane_nightmare" }
                    "asset_modifier1" { "type" "ability_icon" "asset" "bane_nightmare_end" "modifier" "bane/slumbering_terror/bane_nightmare_end" }
                }
            }
            "9000" { "item_slot" "weapon" "used_by_heroes" { "npc_dota_hero_bane" "1" }
                "visuals" {
                    "asset_modifier0" { "type" "ability_icon" "asset" "bane_brain_sap" "modifier" "bane/styled/sap_base" }
                    "asset_modifier1" { "type" "ability_icon" "asset" "bane_brain_sap" "modifier" "bane/styled/sap_alt" "style" "1" }
                }
            }
            "9001" { "item_slot" "weapon_persona_1" "used_by_heroes" { "npc_dota_hero_bane" "1" }
                "visuals" {
                    "asset_modifier0" { "type" "ability_icon" "asset" "bane_enfeeble" "modifier" "bane/persona/enfeeble" }
                }
            }
        } }"#;
        let mut data = data();
        data.table = table;
        data.index = Table::new(table);
        data.npcs.insert("bane".into(), "npc_dota_hero_bane".into());

        // Custom icons for equipped immortals + style-specific override + persona flag; untouched slots emit nothing.
        let back_imm = skin("Bane", "back", 14964);
        let head_imm = skin("Bane", "head", 7692);
        let weapon_styled = skin("Bane", "weapon", 9000);
        let persona_weapon = skin("Bane", "weapon_persona_1", 9001);
        let mut items = visuals::hero_items(&[&back_imm, &head_imm, &weapon_styled, &persona_weapon]);
        items[2].item.style = 1;
        assert_eq!(ability_icon_lines(&data, &items), vec![
            "abilityicon|npc_dota_hero_bane|bane_brain_sap|bane/styled/sap_alt|0",
            "abilityicon|npc_dota_hero_bane|bane_fiends_grip|bane/origin_of_the_unmaking/bane_fiends_grip|0",
            "abilityicon|npc_dota_hero_bane|bane_nightmare|bane/slumbering_terror/bane_nightmare|0",
            "abilityicon|npc_dota_hero_bane|bane_nightmare_end|bane/slumbering_terror/bane_nightmare_end|0",
            "abilityicon|npc_dota_hero_bane|bane_enfeeble|bane/persona/enfeeble|1",
        ]);

        // Plain item in back slot emits explicit "-" reset for bane_fiends_grip; style 0 falls back to unstyled modifier.
        let back_plain = skin("Bane", "back", 8100);
        let items = visuals::hero_items(&[&back_plain, &weapon_styled]);
        assert_eq!(ability_icon_lines(&data, &items), vec![
            "abilityicon|npc_dota_hero_bane|bane_brain_sap|bane/styled/sap_base|0",
            "abilityicon|npc_dota_hero_bane|bane_fiends_grip|-|0",
        ]);

        // Empty preset emits nothing so account-owned icons are left untouched.
        assert!(ability_icon_lines(&data, &[]).is_empty());
    }

    #[test]
    #[ignore = "requires DOTA_GAME_DIR and DOTA_ASSETS_DIR for read-only checks against an installed game"]
    fn installed_loadout_definitions_and_pa_models() {
        let game = std::path::PathBuf::from(std::env::var_os("DOTA_GAME_DIR").expect("DOTA_GAME_DIR"));
        let assets = std::path::PathBuf::from(std::env::var_os("DOTA_ASSETS_DIR").expect("DOTA_ASSETS_DIR"));
        let data = crate::gamedata::load(&game).unwrap();
        let catalog = Catalog::load(&assets).unwrap();
        let lines = persona_lines(data, &catalog, &[]);
        for (hero, id, def) in [("Lifestealer", 54, 31136), ("Tidehunter", 29, 31356), ("Lich", 31, 36192), ("Sven", 18, 36258), ("Pugna", 45, 33977)] {
            let npc = &data.npcs[&crate::schema::norm(hero)];
            let classic = data.index.default_def(npc, "persona_selector").unwrap();
            assert!(lines.contains(&format!("personadef|{}|{id}|{def}|{npc}|{classic}", key(hero))));
        }
        let weapon = catalog.skins.iter().find(|s| s.name == "Hell's Usher").expect("Hell's Usher in catalog");
        let mut items = visuals::hero_items(&[weapon]);
        let uncached = visuals::account_overrides(&data.index, &items, &data.units, &data.npcs, &[]);
        assert!(uncached.iter().any(|r| r.dst == "models/heroes/phantom_assassin/pa_arcana_weapons.vmdl_c"
            && r.src == "models/items/phantom_assassin/hells_guide/hells_guide.vmdl_c"));
        assert!(uncached.iter().any(|r| r.dst == "models/heroes/phantom_assassin/pa_arcana.vmdl_c"
            && r.src == "models/heroes/phantom_assassin/phantom_assassin.vmdl_c"));
        visuals::with_siblings(&mut items, &catalog, &[7247].into());
        assert_eq!(body_slot_lines(data, &items), vec!["bodyslot|44|weapon|140|7247"]);
        let (reqs, _) = visuals::hero_overrides_and_glows(&data.index, &items, &data.units, &data.npcs, &[7247].into());
        let arcana = visuals::ItemRef { index: Some(7247), ..Default::default() };
        for m in data.index.modifiers(&arcana).unwrap().iter().filter(|m| m.kind == "entity_model") {
            let model = crate::extract::compiled_path(m.modifier.as_deref().unwrap());
            assert!(reqs.iter().any(|r| r.dst == model && r.src == "models/heroes/phantom_assassin/phantom_assassin.vmdl_c"));
        }
        // The account shoulder seen in the QoP log must resolve to the selected
        // Frock's arcana refit without any inventory-cache sibling information.
        let frock = catalog.skins.iter().find(|s| s.index == Some(23697)).unwrap();
        let qop_arcana = catalog.skins.iter().find(|s| s.index == Some(12930)).unwrap();
        let qop_items = visuals::hero_items(&[frock, qop_arcana]);
        let refits = visuals::model_swaps(&data.index, &qop_items);
        let refit = &refits[&crate::extract::compiled_path(frock.model.as_deref().unwrap())];
        assert!(refit.ends_with("qop_2022_immortal_arcana_refit.vmdl_c"));
        let default = data.index.default_def("npc_dota_hero_queenofpain", "shoulder").unwrap();
        let default = data.index.player_model(&visuals::ItemRef { index: Some(default), ..Default::default() }).unwrap();
        let lines = model_lines(data, &qop_items, &[crate::extract::Req {
            id: frock.name.clone(), src: refit.clone(), dst: crate::extract::compiled_path(&default),
        }]);
        let line = lines.iter().find(|l| l.contains("qop_2022_immortal_arcana_refit.vmdl|")).unwrap();
        let account_def = data.index.slot_defs("npc_dota_hero_queenofpain", "shoulder").into_iter().find(|def| {
            data.index.player_model(&visuals::ItemRef { index: Some(*def), ..Default::default() }).as_deref()
                == Some("models/items/queenofpain/queen_of_pain_armor/queen_of_pain_armor.vmdl")
        }).expect("account shoulder definition in installed schema");
        assert!(line.rsplit('|').next().unwrap().split(',').any(|d| d == account_def.to_string()));
        // Bane immortals emit custom ability icons (including sub-abilities like bane_nightmare_end).
        let bane_back = catalog.skins.iter().find(|s| s.index == Some(14964)).expect("Bane Origin of the Unmaking");
        let bane_head = catalog.skins.iter().find(|s| s.index == Some(7692)).expect("Bane Slumbering Terror");
        let bane_icons = ability_icon_lines(data, &visuals::hero_items(&[bane_back, bane_head]));
        assert!(bane_icons.iter().any(|l| l.starts_with("abilityicon|npc_dota_hero_bane|bane_fiends_grip|") && l.ends_with("|0")));
        assert!(bane_icons.iter().any(|l| l.starts_with("abilityicon|npc_dota_hero_bane|bane_nightmare|") && l.ends_with("|0")));
        assert!(bane_icons.iter().any(|l| l.starts_with("abilityicon|npc_dota_hero_bane|bane_nightmare_end|") && l.ends_with("|0")));
    }

    #[test]
    fn keys_compare_like_the_script() {
        assert_eq!(super::key("Anti-Mage"), "ANTIMAGE");
        assert_eq!(super::key("Доп. оружие"), "ДОПОРУЖИЕ");
        assert_eq!(super::key("LIFESTEALER"), "LIFESTEALER");
    }
}
