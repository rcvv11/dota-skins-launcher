//! Generates `slotdef|`, `personadef|`, `wear|`, `bodyslot|`, `slotmodel|`, and `actmod|` lines for `changer.dll`.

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

/// Emits `wear|` lines for heroes dressed natively in menu (body / `hero_base` / `entity_model` items).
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

/// Emits `bodyslot|` lines to normalize account-owned body items back to slot defaults in menu.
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
            if !seen.insert((npc.clone(), h.slot.to_ascii_lowercase())) {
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
    // If the preset equips a non-exception weapon on a hero whose `hero_base` arcana
    // declares `force_default_item_into_slot_index_when_equipped` (Drow 19090, LC 5810)
    // and the preset has no `hero_base` selected, also normalize `hero_base` back to its
    // default item so an account-owned arcana body doesn't stay over the regular weapon.
    for h in items.iter().filter(|h| h.item.index.is_some() && !crate::catalog::is_persona_slot(&h.slot)) {
        let worn_def = h.item.index.unwrap();
        for hero in &h.heroes {
            let Some(npc) = data.npcs.get(&crate::schema::norm(hero)) else { continue };
            let npc = npc.to_ascii_lowercase();
            let has_base = items.iter().any(|o| o.slot == "hero_base" && o.heroes.iter().any(|x| x == hero));
            let key = (npc.clone(), "hero_base".to_string());
            if has_base || seen.contains(&key) {
                continue;
            }
            let Some(id) = data.hero_ids.get(&npc) else { continue };
            let Some(classic) = data.index.default_def(&npc, "hero_base") else { continue };
            let defs: Vec<u32> = data
                .index
                .slot_defs(&npc, "hero_base")
                .into_iter()
                .filter(|d| *d != classic)
                .filter(|d| {
                    data.force_default_slots.get(d).is_some_and(|(forced_slot, ex)| {
                        forced_slot.eq_ignore_ascii_case(&h.slot) && !ex.contains(&worn_def)
                    })
                })
                .collect();
            if !defs.is_empty() {
                seen.insert(key);
                let list: Vec<String> = defs.iter().map(u32::to_string).collect();
                lines.push(format!("bodyslot|{id}|hero_base|{classic}|{}", list.join(",")));
            }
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


pub fn ability_icon_lines_with_overrides(
    data: &crate::gamedata::GameData,
    items: &[HeroItem],
    ability_effects: &[crate::ability_fx::AbilityEffectPick],
) -> Vec<String> {
    ability_icon_overrides(data,items,ability_effects).into_iter()
        .map(|((npc, persona, ability), modifier)| format!("abilityicon|{npc}|{ability}|{modifier}|{persona}"))
        .collect()
}

/// Shared by the game config and launcher so styles and explicit spell-effect
/// picks follow the same precedence in both views.
pub fn ability_icon_overrides(
    data: &crate::gamedata::GameData,
    items: &[HeroItem],
    ability_effects: &[crate::ability_fx::AbilityEffectPick],
) -> std::collections::BTreeMap<(String,u8,String),String> {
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
}
