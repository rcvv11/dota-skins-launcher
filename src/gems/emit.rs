use super::*;

/// Emits `gemcolor|`, `gemitem|`, `gempick|`, and `gem|` config lines for `changer.dll`.
pub fn lines(
    table: &Table,
    gems: &[(HeroItem, String)],
    in_use: &[HeroItem],
    owned: &HashSet<u32>,
    units: &HashMap<String, String>,
    npcs: &HashMap<String, String>,
) -> Vec<String> {
    let palette = palette(table);
    let mut out: Vec<String> = palette
        .iter()
        .map(|c| format!("gemcolor|{}|{}", c.name, c.hex))
        .collect();
    for (item, def) in table.gem_item_defs() {
        let icon = table
            .image_inventory(&crate::visuals::ItemRef {
                name: item.clone(),
                index: Some(def),
                style: 0,
            })
            .map(|i| format!("file://{{images}}/{}.png", i.trim()))
            .unwrap_or_default();
        out.push(format!("gemitem|{}|{icon}|{def}", item.replace('|', " ")));
    }
    let mut models: BTreeMap<String, String> = BTreeMap::new();
    for (h, color) in gems {
        let Some(entry) = palette
            .iter()
            .find(|c| c.name.eq_ignore_ascii_case(color.trim()))
        else {
            continue;
        };
        let (name, hex) = (&entry.name, &entry.hex);
        let def = h.item.index.unwrap_or(0);
        out.push(format!(
            "gempick|{}|{name}|{def}",
            h.item.name.replace('|', " ")
        ));
        let worn = in_use.iter().any(|w| w.item.name == h.item.name)
            || h.item.index.is_some_and(|d| owned.contains(&d));
        // the body the item puts on the hero (the arcana's model); an item without one:
        // the hero's own model and the bodies the preset's items give it, while it is worn
        let mut targets = bodies(table, h);
        if targets.is_empty() {
            if !worn {
                continue;
            }
            for hero in &h.heroes {
                if let Some(model) = npcs
                    .get(&crate::schema::norm(hero))
                    .and_then(|npc| units.get(npc))
                {
                    targets.push(model.clone());
                }
            }
            for other in in_use
                .iter()
                .filter(|o| o.heroes.iter().any(|x| h.heroes.contains(x)))
            {
                targets.extend(bodies(table, other));
            }
        }
        for m in targets {
            let m = m.trim().to_ascii_lowercase();
            if m.ends_with(".vmdl") {
                models.entry(m).or_insert_with(|| hex.clone());
            }
        }
    }
    out.extend(
        models
            .into_iter()
            .map(|(model, hex)| format!("gem|{model}|{hex}")),
    );
    out
}

/// The preset's gems (item id -> colour's name) with their catalog items.
pub fn chosen(
    catalog: &crate::catalog::Catalog,
    gems: &BTreeMap<String, String>,
) -> Vec<(HeroItem, String)> {
    gems.iter()
        .filter_map(|(id, color)| {
            let skin = catalog.get(id)?;
            let item = crate::visuals::hero_items(&[skin]).into_iter().next()?;
            Some((item, color.clone()))
        })
        .collect()
}

/// The models an item puts on its hero or summon (`entity_model` modifiers).
fn bodies(table: &Table, h: &HeroItem) -> Vec<String> {
    table
        .modifiers(&h.item)
        .unwrap_or_default()
        .into_iter()
        .filter(|m| {
            m.kind == "entity_model"
                && m.asset
                    .as_deref()
                    .is_some_and(|a| a.starts_with("npc_dota_"))
        })
        .filter_map(|m| m.modifier)
        .collect()
}

/// Collects active `(hero display name, kinetic asset_modifier id)` pairs from worn skins + hero-level keys.
pub fn chosen_kinetics(
    worn: &[&crate::catalog::Skin],
    kinetic_gems: &BTreeMap<String, Vec<u32>>,
) -> Vec<(String, u32)> {
    let mut out: Vec<(String, u32)> = Vec::new();
    let mut push = |hero: &str, id: u32| {
        let entry = (hero.to_string(), id);
        if !out.contains(&entry) {
            out.push(entry);
        }
    };
    for skin in worn {
        if let Some(ids) = kinetic_gems
            .get(&skin.id)
            .or_else(|| kinetic_gems.get(&skin.name))
        {
            for hero in skin.hero_names() {
                for &id in ids {
                    push(hero, id);
                }
            }
        }
    }
    for (key, ids) in kinetic_gems {
        if let Some((hero, _slot)) = parse_hero_key(key) {
            for &id in ids {
                push(hero, id);
            }
        }
    }
    out
}

/// Active kinetic gem IDs per worn item def (`(def, ids)`).
pub fn chosen_kinetic_items(
    worn: &[&crate::catalog::Skin],
    kinetic_gems: &BTreeMap<String, Vec<u32>>,
) -> Vec<(u32, Vec<u32>)> {
    let mut out: Vec<(u32, Vec<u32>)> = Vec::new();
    for skin in worn {
        let Some(def) = skin.index else { continue };
        let Some(ids) = kinetic_gems
            .get(&skin.id)
            .or_else(|| kinetic_gems.get(&skin.name))
        else {
            continue;
        };
        if ids.is_empty() {
            continue;
        }
        if let Some((_, existing)) = out.iter_mut().find(|(d, _)| *d == def) {
            for &id in ids {
                if !existing.contains(&id) {
                    existing.push(id);
                }
            }
        } else {
            out.push((def, ids.clone()));
        }
    }
    out
}

/// One active Ethereal / Unusual Effect Gem pick ready for job/config generation.
#[derive(Clone, Debug)]
pub struct ChosenEthereal {
    pub hero: String,
    /// Display name of the socketed item (empty if attached via `hero:<Hero>`).
    pub item_name: String,
    /// Item def index of the socketed item (if any).
    pub item_def: Option<u32>,
    /// Wearable slot of the socketed item (empty if attached via `hero:<Hero>`).
    pub item_slot: String,
    /// Model of the socketed item (if any).
    pub item_model: Option<String>,
    pub pick: crate::config::EtherealPick,
}

/// Best hero attachment point fallback for a wearable slot (used for classic point/sphere
/// Ethereal Gems and for merged wearables in matches).
pub fn slot_attachment_point(slot: &str) -> &'static str {
    match slot.trim().to_ascii_lowercase().as_str() {
        "weapon" | "weapon_persona_1" | "arms" | "arms_persona_1" | "gloves" => "attach_attack1",
        "offhand_weapon" | "offhand_weapon_persona_1" => "attach_attack2",
        "head" | "head_persona_1" | "neck" => "attach_head",
        _ => "attach_hitloc",
    }
}

/// Collects active Ethereal / Unusual Effect Gems from worn skins + hero-level keys.
pub fn chosen_ethereals(
    worn: &[&crate::catalog::Skin],
    ethereal_gems: &BTreeMap<String, crate::config::EtherealPick>,
) -> Vec<ChosenEthereal> {
    let mut out: Vec<ChosenEthereal> = Vec::new();
    for skin in worn {
        if let Some(pick) = ethereal_gems
            .get(&skin.id)
            .or_else(|| ethereal_gems.get(&skin.name))
        {
            let item_model = crate::schema::wearable_slot_any(&skin.slot)
                .then(|| skin.model.clone())
                .flatten();
            for hero in skin.hero_names() {
                let entry = ChosenEthereal {
                    hero: hero.to_string(),
                    item_name: skin.name.clone(),
                    item_def: skin.index,
                    item_slot: skin.slot.clone(),
                    item_model: item_model.clone(),
                    pick: pick.clone(),
                };
                if !out.iter().any(|e| {
                    e.hero == entry.hero
                        && e.item_slot == entry.item_slot
                        && e.item_model == entry.item_model
                        && e.pick == entry.pick
                }) {
                    out.push(entry);
                }
            }
        }
    }
    for (key, pick) in ethereal_gems {
        if let Some((hero, slot)) = parse_hero_key(key) {
            let mut pick = pick.clone();
            if let Some(s) = slot {
                if pick.target == crate::config::EtherealTarget::Hero {
                    pick.target = crate::config::EtherealTarget::Slot(s.to_string());
                }
            }
            let entry = ChosenEthereal {
                hero: hero.to_string(),
                item_name: String::new(),
                item_def: None,
                item_slot: slot.unwrap_or("").to_string(),
                item_model: None,
                pick,
            };
            if !out.iter().any(|e| {
                e.hero == entry.hero
                    && e.item_slot == entry.item_slot
                    && e.item_model == entry.item_model
                    && e.pick == entry.pick
            }) {
                out.push(entry);
            }
        }
    }
    out
}

/// `actmod|npc|hero_id|modifier|0` lines for all active Kinetic Gems.
pub fn kinetic_actmod_lines(
    data: &crate::gamedata::GameData,
    picks: &[(String, u32)],
) -> Vec<String> {
    let mut lines = Vec::new();
    for (hero, kid) in picks {
        let Some(npc) = data.npcs.get(&crate::schema::norm(hero)) else {
            continue;
        };
        let npc_low = npc.to_ascii_lowercase();
        let Some(gem) = data
            .kinetic_gems
            .iter()
            .find(|g| g.id == *kid && g.npc == npc_low)
        else {
            continue;
        };
        let hero_id = data.hero_ids.get(&npc_low).copied().unwrap_or_default();
        for m in gem.modifiers.iter().filter(|m| m.kind == "activity") {
            let modifier = m.modifier.trim();
            if modifier.is_empty() || modifier.contains('|') {
                continue;
            }
            let line = format!("actmod|{npc}|{hero_id}|{modifier}|0");
            if !lines.contains(&line) {
                lines.push(line);
            }
        }
    }
    lines
}

/// Particle file swaps (`(npc, Req)`) for all active Kinetic Gems.
pub fn kinetic_particle_reqs(
    data: &crate::gamedata::GameData,
    picks: &[(String, u32)],
) -> Vec<(String, crate::extract::Req)> {
    let mut out = Vec::new();
    for (hero, kid) in picks {
        let Some(npc) = data.npcs.get(&crate::schema::norm(hero)) else {
            continue;
        };
        let npc_low = npc.to_ascii_lowercase();
        let Some(gem) = data
            .kinetic_gems
            .iter()
            .find(|g| g.id == *kid && g.npc == npc_low)
        else {
            continue;
        };
        for m in gem
            .modifiers
            .iter()
            .filter(|m| m.kind == "particle" || m.kind == "particle_clientside")
        {
            let a = m.asset.trim().replace('\\', "/");
            let b = m.modifier.trim().replace('\\', "/");
            if a.to_ascii_lowercase().ends_with(".vpcf")
                && b.to_ascii_lowercase().ends_with(".vpcf")
                && !a.eq_ignore_ascii_case(&b)
            {
                let dst = crate::extract::compiled_path(&a);
                let src = crate::extract::compiled_path(&b);
                let id = format!("kinetic:{}:{}", gem.id, gem.name);
                out.push((npc.clone(), crate::extract::Req { id, src, dst }));
            }
        }
    }
    out
}

/// Ability icon overrides (`abilityicon|npc|ability|modifier|0`) for active Kinetic Gems.
pub fn kinetic_ability_icon_lines(
    data: &crate::gamedata::GameData,
    picks: &[(String, u32)],
) -> Vec<String> {
    let mut lines = Vec::new();
    for (hero, kid) in picks {
        let Some(npc) = data.npcs.get(&crate::schema::norm(hero)) else {
            continue;
        };
        let npc_low = npc.to_ascii_lowercase();
        let Some(gem) = data
            .kinetic_gems
            .iter()
            .find(|g| g.id == *kid && g.npc == npc_low)
        else {
            continue;
        };
        for m in gem.modifiers.iter().filter(|m| m.kind == "ability_icon") {
            let ability = m.asset.trim();
            let icon = m.modifier.trim();
            if ability.is_empty() || icon.is_empty() || ability.contains('|') || icon.contains('|')
            {
                continue;
            }
            let line = format!("abilityicon|{npc_low}|{ability}|{icon}|0");
            if !lines.contains(&line) {
                lines.push(line);
            }
        }
    }
    lines
}

/// Resolves the active `.vmdl` model for any hero wearable slot (explicit socketed item
/// model after style/arcana swaps, else worn custom item in `slot`, else default item in `slot`).
pub fn resolve_slot_model(
    data: &crate::gamedata::GameData,
    npc: &str,
    hero: &str,
    slot: &str,
    explicit_model: Option<&str>,
    hero_items: &[HeroItem],
    reqs: &[crate::extract::Req],
) -> Option<String> {
    let norm_vmdl = |m: &str| -> Option<String> {
        let s = m.trim().replace('\\', "/");
        let s = s.trim_end_matches("_c");
        s.to_ascii_lowercase()
            .ends_with(".vmdl")
            .then(|| s.to_string())
    };
    let resolve_swapped = |base: &str| -> String {
        let comp = crate::extract::compiled_path(base).to_ascii_lowercase();
        for r in reqs {
            if r.dst.to_ascii_lowercase() == comp && r.src.ends_with(".vmdl_c") {
                return r.src.trim_end_matches("_c").to_string();
            }
        }
        base.to_string()
    };
    if let Some(m) = explicit_model.and_then(norm_vmdl) {
        return Some(resolve_swapped(&m));
    }
    if slot.is_empty() {
        return None;
    }
    for h in hero_items {
        if h.slot.eq_ignore_ascii_case(slot)
            && h.heroes
                .iter()
                .any(|x| crate::schema::norm(x) == crate::schema::norm(hero))
        {
            if let Some(sm) = data.index.style_model(&h.item).and_then(|s| norm_vmdl(&s)) {
                return Some(resolve_swapped(&sm));
            }
            if let Some(m) = h.model.as_deref().and_then(norm_vmdl) {
                return Some(resolve_swapped(&m));
            }
        }
    }
    data.index
        .default_def(npc, slot)
        .and_then(|def| {
            data.index.player_model(&crate::visuals::ItemRef {
                index: Some(def),
                ..Default::default()
            })
        })
        .and_then(|m| norm_vmdl(&m))
        .map(|m| resolve_swapped(&m))
}

/// Emits `glow|...|3` config lines for active Ethereal / Unusual Effect Gems.
pub fn ethereal_glow_lines(
    data: &crate::gamedata::GameData,
    pak: &std::path::Path,
    hero_items: &[HeroItem],
    reqs: &[crate::extract::Req],
    picks: &[ChosenEthereal],
) -> Vec<String> {
    if picks.is_empty() {
        return Vec::new();
    }
    let palette = palette(&data.index);
    let particles: Vec<&str> = picks
        .iter()
        .filter_map(|e| data.ethereal_gems.iter().find(|g| g.id == e.pick.effect))
        .map(|e| e.system.as_str())
        .collect();
    let drivers_map = crate::glow::drivers_cached(pak, &particles);
    let mut out = Vec::new();
    for entry in picks {
        let Some(npc) = data.npcs.get(&crate::schema::norm(&entry.hero)) else {
            continue;
        };
        let Some(eth) = data
            .ethereal_gems
            .iter()
            .find(|e| e.id == entry.pick.effect)
        else {
            continue;
        };
        let mut drivers = drivers_map.get(&eth.system).cloned().unwrap_or_default();
        let on_item = entry.pick.target != crate::config::EtherealTarget::Hero;
        let eff_slot = entry
            .pick
            .target
            .slot_name()
            .unwrap_or(entry.item_slot.as_str());

        let default_cp0_attach = match eth.attach_type.as_str() {
            "renderorigin_follow" => "PATTACH_RENDERORIGIN_FOLLOW",
            "rootbone_follow" => "PATTACH_ROOTBONE_FOLLOW",
            _ => "PATTACH_ABSORIGIN_FOLLOW",
        };
        for d in &mut drivers {
            let att_low = d.2.trim_start_matches('^').to_ascii_lowercase();
            if att_low.contains("attach_eye") {
                d.1 = "PATTACH_POINT_FOLLOW".to_string();
                d.2 = "attach_hitloc".to_string();
            } else if d.1 == "PATTACH_CUSTOMORIGIN" {
                d.1 = default_cp0_attach.to_string();
                d.2.clear();
            }
        }
        if !drivers.iter().any(|d| d.0 == 0) {
            drivers.insert(0, (0, default_cp0_attach.to_string(), String::new()));
        }

        let host_model: Option<String> = if on_item && eth.seasonal {
            let explicit = match &entry.pick.target {
                crate::config::EtherealTarget::Item => entry.item_model.as_deref(),
                _ => None,
            };
            resolve_slot_model(data, npc, &entry.hero, eff_slot, explicit, hero_items, reqs)
        } else {
            None
        };

        if let Some([r, g, b]) = ethereal_rgb(eth, entry.pick.color.as_deref(), &palette) {
            drivers.retain(|d| d.0 != 15 && d.0 != 16);
            drivers.push((
                15,
                "PATTACH_WORLDORIGIN".to_string(),
                format!("{r},{g},{b}"),
            ));
            drivers.push((16, "PATTACH_WORLDORIGIN".to_string(), "1,0,0".to_string()));
        }
        let mut line = crate::glow::config_line(
            npc,
            &eth.system,
            &drivers,
            host_model.as_deref(),
            std::slice::from_ref(&eth.system),
        );
        line.push_str("|3");
        if !out.contains(&line) {
            out.push(line);
        }
        if let Some(ref hm) = host_model {
            let nm = format!("nomerge|{}", hm.to_ascii_lowercase());
            if !out.contains(&nm) {
                out.push(nm);
            }
        }
    }
    out
}

/// Lines for Dota's in-game Item Details page Ethereal Gem socket (`РЕДКИЕ ГНЁЗДА` / `RARE SOCKETS`):
/// - `ethgem|<id>|<label>|<hex_or_empty>|<colorable:0/1>|<seasonal:0/1>`
/// - `ethpick|<item_name>|<effect_id>|<color_or_empty>`
pub fn ethereal_ui_lines(
    data: &crate::gamedata::GameData,
    picks: &[ChosenEthereal],
) -> Vec<String> {
    let mut out = Vec::with_capacity(data.ethereal_gems.len() + picks.len());
    for g in &data.ethereal_gems {
        let hex = g
            .default_color
            .map(|[r, gr, b]| format!("{r:02X}{gr:02X}{b:02X}"))
            .unwrap_or_default();
        let label = g.label().replace('|', " ");
        out.push(format!(
            "ethgem|{}|{}|{}|{}|{}",
            g.id,
            label,
            hex,
            u8::from(g.colorable),
            u8::from(g.seasonal)
        ));
    }
    let mut seen: HashSet<String> = HashSet::new();
    for p in picks {
        let name = p.item_name.trim();
        if name.is_empty() {
            continue;
        }
        let low = name.to_ascii_lowercase();
        if !seen.insert(low) {
            continue;
        }
        let color = p
            .pick
            .color
            .as_deref()
            .unwrap_or("")
            .trim()
            .replace('|', " ");
        let def = p.item_def.unwrap_or(0);
        out.push(format!(
            "ethpick|{}|{}|{}|{}",
            name.replace('|', " "),
            p.pick.effect,
            color,
            def
        ));
    }
    out
}

/// Lines for Dota's in-game Item Details page Common Sockets (`ОБЫЧНЫЕ ГНЁЗДА` / `COMMON SOCKETS`):
/// - `kingem|<npc>|<id>|<label>|<hero_id>`
/// - `kinpick|<npc>|<id1,id2,...>|<hero_id>`
/// - `kinitem|<def>|<id1,id2,...>`
pub fn kinetic_ui_lines(
    data: &crate::gamedata::GameData,
    picks: &[(String, u32)],
    item_picks: &[(u32, Vec<u32>)],
) -> Vec<String> {
    let mut out = Vec::with_capacity(data.kinetic_gems.len() + picks.len() + item_picks.len());
    for g in &data.kinetic_gems {
        if g.npc.is_empty() {
            continue;
        }
        let label = g.label().replace('|', " ");
        let hero_id = data.hero_ids.get(&g.npc).copied().unwrap_or(0);
        out.push(format!("kingem|{}|{}|{}|{}", g.npc, g.id, label, hero_id));
    }
    let mut by_npc: BTreeMap<String, Vec<u32>> = BTreeMap::new();
    for (hero, id) in picks {
        let Some(npc) = data.npcs.get(&crate::schema::norm(hero)) else {
            continue;
        };
        let list = by_npc.entry(npc.to_ascii_lowercase()).or_default();
        if !list.contains(id) {
            list.push(*id);
        }
    }
    for (npc, ids) in by_npc {
        let joined: Vec<String> = ids.iter().map(u32::to_string).collect();
        let hero_id = data.hero_ids.get(&npc).copied().unwrap_or(0);
        out.push(format!("kinpick|{}|{}|{}", npc, joined.join(","), hero_id));
    }
    for (def, ids) in item_picks {
        if *def == 0 || ids.is_empty() {
            continue;
        }
        let joined: Vec<String> = ids.iter().map(u32::to_string).collect();
        out.push(format!("kinitem|{}|{}", def, joined.join(",")));
    }
    out
}
