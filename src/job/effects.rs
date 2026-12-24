//! Derive item effects and filter unsuitable swaps before any game changes.
use super::{JobBuild, Plan};

pub(super) fn populate_hero_map(
    plan: &Plan,
    npcs: &std::collections::HashMap<String, String>,
    hero_of: &mut std::collections::HashMap<String, Vec<String>>,
) {
    for h in &plan.hero_items {
        let list: Vec<String> = h
            .heroes
            .iter()
            .filter_map(|x| npcs.get(&crate::schema::norm(x)).cloned())
            .collect();
        if !list.is_empty() {
            hero_of.insert(h.item.name.clone(), list);
        }
    }
    for pick in &plan.schema_picks {
        if let Some(npc) = npcs.get(&crate::schema::norm(&pick.hero)) {
            let list = hero_of.entry(pick.name.clone()).or_default();
            if !list.contains(npc) {
                list.push(npc.clone());
            }
        }
    }
    for pick in &plan.ability_effects {
        if let Some(npc) = npcs.get(&crate::schema::norm(&pick.hero)) {
            let list = hero_of.entry(pick.item.name.clone()).or_default();
            if !list.contains(npc) {
                list.push(npc.clone());
            }
        }
    }
}

pub(super) fn apply_kinetic_gems(
    plan: &Plan,
    data: &crate::gamedata::GameData,
    build: &mut JobBuild,
) {
    let JobBuild {
        hero_of,
        reqs,
        glow_lines,
        ..
    } = build;
    if !plan.kinetic_gems.is_empty() {
        let kreqs = crate::gems::kinetic_particle_reqs(data, &plan.kinetic_gems);
        for (npc, req) in kreqs {
            let list = hero_of.entry(req.id.clone()).or_default();
            if !list.contains(&npc) {
                list.push(npc);
            }
            reqs.push(req);
        }
        if plan.memory_swap {
            for line in crate::gems::kinetic_actmod_lines(data, &plan.kinetic_gems) {
                if !glow_lines.contains(&line) {
                    glow_lines.push(line);
                }
            }
        }
    }
}

pub(super) fn apply_item_effects(
    plan: &Plan,
    data: &crate::gamedata::GameData,
    game_dir: &std::path::Path,
    step: &dyn Fn(&str),
    build: &mut JobBuild,
) {
    step(crate::tr!(
        "Подменяю эффекты предметов…",
        "Swapping item effects…"
    ));
    let (index, npcs, units) = (&data.index, &data.npcs, &data.units);
    let reqs = &mut build.reqs;
    // An arcana swapping another item's model (Bladeform Legacy turns the
    // Ancient Exile pieces into their arcana versions): use the swapped
    // model for those pieces when they are in the preset too.
    let swaps = crate::visuals::model_swaps(index, &plan.hero_items);
    for r in &mut *reqs {
        if let Some(to) = swaps.get(&r.src) {
            r.src = to.clone();
        }
    }
    // A style with a model of its own (Lion's Gazing Eye «alternate»): that model
    // in place of the item's usual one.
    let styled: std::collections::HashMap<String, String> = plan
        .hero_items
        .iter()
        .filter_map(|h| {
            let base = h
                .model
                .as_deref()
                .map(str::trim)
                .filter(|m| m.ends_with(".vmdl"))?;
            let style = index.style_model(&h.item)?;
            Some((
                crate::extract::compiled_path(base),
                crate::extract::compiled_path(&style),
            ))
        })
        .collect();
    for r in &mut *reqs {
        if let Some(to) = styled.get(&r.src) {
            r.src = to.clone();
        }
    }
    let (hero_reqs, glows) = crate::visuals::hero_overrides_and_glows_with_ability_fx(
        index,
        &plan.hero_items,
        &plan.ability_effects,
        units,
        npcs,
        &plan.owned,
    );
    reqs.extend(hero_reqs);
    if plan.memory_swap {
        append_hero_glow_lines(plan, data, game_dir, &glows, reqs, &mut build.glow_lines);
        append_memory_item_lines(plan, data, &mut build.glow_lines);
    } else {
        build.file_glows.extend(glows);
    }
    apply_material_groups(plan, data, game_dir, step, reqs, &mut build.glow_lines);
    apply_general_overrides(
        plan,
        index,
        units,
        reqs,
        &mut build.glow_lines,
        &mut build.skipped,
    );
}

fn append_hero_glow_lines(
    plan: &Plan,
    data: &crate::gamedata::GameData,
    game_dir: &std::path::Path,
    glows: &[crate::visuals::Glow],
    reqs: &[crate::extract::Req],
    glow_lines: &mut Vec<String>,
) {
    let units = &data.units;
    if !glows.is_empty() {
        let pak = game_dir.join("pak01_dir.vpk");
        let particles: Vec<&str> = glows.iter().map(|g| g.particle.as_str()).collect();
        let drivers = crate::glow::drivers_cached(&pak, &particles);
        // the hero's skeleton (an arcana's when it swaps the model) decides
        // which of a glow's children can hang on it
        let swapped: std::collections::HashMap<String, String> = reqs
            .iter()
            .filter(|r| r.dst.ends_with(".vmdl_c"))
            .map(|r| (r.dst.to_ascii_lowercase(), r.src.clone()))
            .collect();
        let models: Vec<String> = glows
            .iter()
            .map(|g| {
                let model = units.get(&g.npc).cloned().unwrap_or_default();
                let compiled = crate::extract::compiled_path(&model).to_ascii_lowercase();
                swapped
                    .get(&compiled)
                    .map(|s| s.trim_end_matches("_c").to_string())
                    .unwrap_or(model)
            })
            .collect();
        let pairs: Vec<(&str, &str)> = glows
            .iter()
            .zip(&models)
            .map(|(g, m)| (g.particle.as_str(), m.as_str()))
            .collect();
        // (known ones only: the rest is worked out in the background)
        let parts = crate::glow::parts_now(&pak, &pairs);
        for (g, model) in glows.iter().zip(&models) {
            let mut d = drivers.get(&g.particle).cloned().unwrap_or_default();
            // the item's style as control point values of the effect (the game sets them
            // for a style you unlocked only)
            for (cp, value) in style_control_points(data, &plan.hero_items, g) {
                d.retain(|x| x.0 != cp);
                d.push((cp, "PATTACH_WORLDORIGIN".to_string(), value));
            }
            let list = parts
                .get(&(model.clone(), g.particle.clone()))
                .cloned()
                .unwrap_or_else(|| vec![g.particle.clone()]);
            let item = item_model(reqs, g);
            let mut line =
                crate::glow::config_line(&g.npc, &g.particle, &d, item.as_deref(), &list);
            // where the item spawns it: the menu's models only (1) or the game only (2)
            if g.place != 0 {
                line.push_str(&format!("|{}", g.place));
            }
            glow_lines.push(line);
        }
    }
}

fn append_memory_item_lines(
    plan: &Plan,
    data: &crate::gamedata::GameData,
    glow_lines: &mut Vec<String>,
) {
    // a hero with an arcana on its body: dressed by the game itself in the menu
    glow_lines.extend(crate::slot_icons::wear_lines(data, &plan.hero_items));
    glow_lines.extend(crate::slot_icons::body_slot_lines(data, &plan.hero_items));
    // the stance the preset's items give (an arcana's both swords in hand)
    glow_lines.extend(crate::slot_icons::actmod_lines(data, &plan.hero_items));
    // custom ability icons (`ability_icon` asset modifiers) in a match
    glow_lines.extend(crate::slot_icons::ability_icon_lines_with_overrides(
        data,
        &plan.hero_items,
        &plan.ability_effects,
    ));
    // the items' styles: a match's wearables of your hero told them (changer.dll's
    // StyleTick: the game then draws that style itself, its effects too)
    glow_lines.extend(
        plan.hero_items
            .iter()
            .filter(|h| !crate::styles::of(&h.item.name).is_empty())
            .filter_map(|h| {
                h.item
                    .index
                    .map(|def| format!("itemstyle|{def}|{}", h.item.style))
            }),
    );
    // the items not merged into the hero's model (see changer.dll's g_noMerge)
    glow_lines.extend(
        plan.hero_items
            .iter()
            .filter(|h| data.index.skips_model_combine(&h.item))
            .filter_map(|h| h.model.as_deref())
            .map(|m| format!("nomerge|{}", m.trim_end_matches("_c").to_ascii_lowercase())),
    );
}

fn apply_material_groups(
    plan: &Plan,
    data: &crate::gamedata::GameData,
    game_dir: &std::path::Path,
    step: &dyn Fn(&str),
    reqs: &mut Vec<crate::extract::Req>,
    glow_lines: &mut Vec<String>,
) {
    let (index, npcs, units) = (&data.index, &data.npcs, &data.units);
    let mut wanted = crate::skins::wanted(index, &plan.hero_items);
    // a body item without a model of its own picks its hero's body's group (Legion
    // Commander's Blades of Voth Domosh: the body's group "1")
    for h in plan
        .hero_items
        .iter()
        .filter(|h| h.slot == "hero_base" && h.model.is_none())
    {
        let Some(skin) = index.visual_skin(&h.item).filter(|&s| s > 0) else {
            continue;
        };
        for hero in &h.heroes {
            if let Some(model) = npcs
                .get(&crate::schema::norm(hero))
                .and_then(|n| units.get(n))
            {
                wanted.push((h, model.clone(), skin as usize));
            }
        }
    }
    // In file mode, material-group styles are baked directly into `.vmdl_c` by `s2patch::model_skin`,
    // avoiding global `.vmat` overwrites that leak onto unrelated models.
    let vmat_wanted: Vec<_> = if plan.memory_swap {
        wanted
            .iter()
            .filter(|(h, _, _)| {
                crate::skins::needs_vmat_override_in_memory(index, &plan.hero_items, h)
            })
            .cloned()
            .collect()
    } else {
        Vec::new()
    };
    if !vmat_wanted.is_empty() {
        step(crate::tr!(
            "Подбираю раскраску предметов…",
            "Matching item colourings…"
        ));
        let models: Vec<String> = vmat_wanted.iter().map(|(_, m, _)| m.clone()).collect();
        let groups = crate::skins::material_groups_cached(&game_dir.join("pak01_dir.vpk"), &models);
        reqs.extend(crate::skins::overrides(&vmat_wanted, &groups));
    }
    // the same styles switched on the models themselves by changer.dll (in the
    // running game too: a model already loaded keeps the materials it took)
    if plan.memory_swap {
        glow_lines.extend(crate::skins::group_lines(index, &plan.hero_items, &wanted));
        // and the arcanas' levels: their pieces' meshes of the chosen style
        let levels = crate::skins::arcana_levels(index, &plan.hero_items);
        if !levels.is_empty() {
            let models: Vec<String> = levels.keys().cloned().collect();
            let meshes = crate::skins::mesh_groups_cached(&game_dir.join("pak01_dir.vpk"), &models);
            glow_lines.extend(crate::skins::mask_lines(&levels, &meshes));
        }
    }
}

fn apply_general_overrides(
    plan: &Plan,
    index: &crate::visuals::Table,
    units: &std::collections::HashMap<String, String>,
    reqs: &mut Vec<crate::extract::Req>,
    glow_lines: &mut Vec<String>,
    skipped: &mut Vec<crate::extract::Skip>,
) {
    let (r, missed) = crate::visuals::overrides(index, &plan.general, units, true);
    // A terrain (another map for the world) and a HUD skin have no file to swap:
    // changer.dll tells the game the preset's, its terrain at every map load, its
    // skin to the HUD (no restart for either)
    let mut told: Vec<String> = Vec::new();
    if plan.memory_swap {
        for g in &plan.general {
            if let Some((from, to)) = index.map_override(g) {
                glow_lines.push(format!("terrain|{from}|{to}"));
                told.push(g.name.clone());
            }
            if let Some(skin) = index.hud_skin(g) {
                glow_lines.push(format!("hudskin|{skin}"));
                told.push(g.name.clone());
            }
            if let Some((slot, def)) = index.global_loadout_item(g) {
                glow_lines.push(format!("globalitem|{slot}|{def}"));
                told.push(g.name.clone());
            }
            if index.river_type(g).is_some() {
                told.push(g.name.clone());
            }
            // a map effect: its materials set by the game's own setters (in
            // the running game too), not over the default post-process file
            for (kind, material) in index.map_effects(g) {
                glow_lines.push(format!("shader|{kind}|{material}"));
                told.push(g.name.clone());
            }
        }
    }
    let default_shader = crate::extract::compiled_path(crate::visuals::DEFAULT_MAP_SHADER);
    let r: Vec<_> = r
        .into_iter()
        .filter(|q| !(plan.memory_swap && q.dst == default_shader))
        .collect();
    reqs.extend(r);
    skipped.extend(missed.into_iter().filter(|s| !told.contains(&s.name)));
}

pub(super) fn apply_emblem(
    plan: &Plan,
    index: &crate::visuals::Table,
    game_dir: &std::path::Path,
    step: &dyn Fn(&str),
    build: &mut JobBuild,
) {
    let JobBuild {
        mem_errors,
        skipped,
        reqs,
        glow_lines,
        ..
    } = build;
    if let Some(emblem) = &plan.emblem {
        step(crate::tr!("Применяю эмблему…", "Applying the emblem…"));
        // memory mode: the DLL creates the effect on the hero you play (over the
        // selection ring it moved to whatever unit was selected) and adds the attack
        // effect to that hero's attacks; file mode has the ring only
        let v = crate::emblem::visuals(index, emblem).unwrap_or_default();
        let (effect, attack) = if plan.memory_swap {
            (v.effect, v.attack)
        } else {
            (None, None)
        };
        let r = if plan.memory_swap {
            Vec::new()
        } else {
            crate::emblem::ring_override(index, emblem).unwrap_or_default()
        };
        if r.is_empty() && effect.is_none() && attack.is_none() {
            let skip =
                crate::extract::Skip::new(&emblem.name, crate::tr!("нет эффектов", "no effects"));
            mem_errors.push(skip.clone());
            skipped.push(skip);
        }
        reqs.extend(r);
        if let Some(attack) = attack {
            glow_lines.push(crate::emblem::attack_line(&attack));
        }
        if let Some(effect) = effect {
            let drivers =
                crate::glow::drivers_cached(&game_dir.join("pak01_dir.vpk"), &[effect.as_str()])
                    .remove(&effect)
                    .unwrap_or_default();
            glow_lines.push(crate::emblem::glow_line(&effect, drivers));
        }
    }
}

pub(super) fn filter_invalid_swaps(
    plan: &Plan,
    game_dir: Option<&std::path::Path>,
    build: &mut JobBuild,
) {
    let JobBuild {
        reqs,
        skipped,
        mem_errors,
        ..
    } = build;
    // Drop swaps that replace a self-ending particle with an endless one.
    if let Some(game_dir) = &game_dir {
        for r in crate::fxlife::drop_endless_swaps(&game_dir.join("pak01_dir.vpk"), reqs) {
            crate::picks::trace(&format!(
                "  effect swap left out (never ends by itself): {} -> {}",
                r.dst, r.src
            ));
        }
    }
    // Drop hero-item overrides targeting shared shop-item effects.
    let hero_items: std::collections::HashSet<&str> = plan
        .hero_items
        .iter()
        .map(|h| h.item.name.as_str())
        .collect();
    reqs.retain(|r| {
        let shared = hero_items.contains(r.id.as_str()) && shared_item_effect(&r.dst);
        if shared {
            crate::picks::trace(&format!(
                "  effect swap left out (a shop item's, every hero's): {} -> {}",
                r.dst, r.src
            ));
        }
        !shared
    });
    // An item that got any file (an arcana with no model of its own, but a
    // body swap and effects) is applied.
    skipped.retain(|s| !reqs.iter().any(|r| r.id == s.name));
    mem_errors.retain(|s| !reqs.iter().any(|r| r.id == s.name));
}

/// The model an item's glow hangs on in the game: the item's model as the swap
/// table has it (the DLL finds the wearable by it and by every model swapped to
/// it). Its own `model_player` first; an item in an empty slot gets its stand-in
/// swap later, its `model_player` is the swap's source all the same.
fn item_model(reqs: &[crate::extract::Req], glow: &crate::visuals::Glow) -> Option<String> {
    let own = glow
        .model
        .as_deref()
        .map(str::trim)
        .filter(|m| !m.is_empty())
        .map(crate::extract::compiled_path);
    let mut first: Option<&str> = None;
    for r in reqs
        .iter()
        .filter(|r| r.id == glow.item && r.src.ends_with(".vmdl_c") && r.dst.ends_with(".vmdl_c"))
    {
        if own.as_deref() == Some(r.src.as_str()) {
            first = Some(&r.src);
            break;
        }
        first.get_or_insert(&r.src);
    }
    first
        .map(str::to_string)
        .or(own)
        .map(|m| m.trim_end_matches("_c").to_string())
}

/// The control point values the glow's item gives its effect in the picked style
/// (`particle_control_point` modifiers: Manifold Paradox's blades' CP 26 at 40 or 100):
/// `(cp, "x,y,z")`.
fn style_control_points(
    data: &crate::gamedata::GameData,
    items: &[crate::visuals::HeroItem],
    glow: &crate::visuals::Glow,
) -> Vec<(u32, String)> {
    let Some(h) = items.iter().find(|h| h.item.name == glow.item) else {
        return Vec::new();
    };
    let Some(mods) = data.index.modifiers(&h.item) else {
        return Vec::new();
    };
    mods.iter()
        .filter(|m| m.kind == "particle_control_point" && m.style.is_none_or(|s| s == h.item.style))
        .filter(|m| {
            m.asset
                .as_deref()
                .is_some_and(|a| a.trim().eq_ignore_ascii_case(glow.particle.trim()))
        })
        .filter_map(|m| {
            let cp = m.control_point?;
            let v: Vec<f32> = m
                .cp_position
                .as_deref()?
                .split_whitespace()
                .filter_map(|x| x.parse().ok())
                .collect();
            (v.len() == 3).then(|| (cp, format!("{:.1},{:.1},{:.1}", v[0], v[1], v[2])))
        })
        .collect()
}

/// Whether an effect is one of the shop items' (`particles/items_fx/`, `items2_fx/`, ...): every
/// hero's, not the hero's own.
fn shared_item_effect(path: &str) -> bool {
    let p = path.trim_start_matches('/').to_ascii_lowercase();
    p.strip_prefix("particles/items")
        .and_then(|rest| rest.split_once('/'))
        .is_some_and(|(n, _)| {
            n.trim_end_matches("_fx")
                .chars()
                .all(|c| c.is_ascii_digit())
                && n.ends_with("_fx")
        })
}
