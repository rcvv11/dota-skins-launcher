//! Background "apply (and restart)" job shared by the launcher and the companion.

use std::sync::mpsc::{self, Receiver};
use std::time::Duration;

use eframe::egui;

use crate::apply::{self, Install};
use crate::{dota, gsi, vpk};

pub enum Msg {
    Step(String),
    Done(Result<String, String>),
}

pub struct Plan {
    /// Last in-game click included in this snapshot; zero for manual applies.
    pub apply_tick: u64,
    pub install: Install,
    /// Overrides built from the item catalog: game VPK file -> default slot file.
    pub overrides: Vec<crate::extract::Req>,
    /// Items to write into the game's item table (slots with no file to swap).
    pub schema_picks: Vec<crate::schema::Pick>,
    /// Items that cannot be overridden (no model / no default for the slot).
    pub unsupported: Vec<crate::extract::Skip>,
    /// Map items (creeps, towers, wards…), applied from their table visuals.
    pub general: Vec<crate::visuals::ItemRef>,
    /// Hero items: their particle swaps are applied on top of the model.
    pub hero_items: Vec<crate::visuals::HeroItem>,
    /// The preset's emblem: its effect on the hero you play (the DLL; the
    /// selection ring in file mode), its attack effect on that hero's attacks (the DLL).
    pub emblem: Option<crate::visuals::ItemRef>,
    pub dota_exe: String,
    pub launch_args: String,
    /// Close a running Dota first and start it again afterwards.
    pub restart: bool,
    /// Apply runtime swaps in memory via `changer.dll` (`inject.rs`). Empty-slot
    /// stand-in models still mount a patched `items_game.txt` via `schema_mount.rs`
    /// (`game/dota_skins_schema/pak01_dir.vpk`, `gameinfo_branchspecific.gi`, `dota.signatures`).
    pub memory_swap: bool,
    /// The items the account wears (owned.rs): their files take the preset's too.
    pub owned: std::collections::HashSet<u32>,
    /// The prismatic gems picked per item (gems.rs): the item and the colour's name.
    pub gems: Vec<(crate::visuals::HeroItem, String)>,
    /// Active kinetic gems for worn hero items (or hero-level fallback): `(hero display name, kinetic id)`.
    pub kinetic_gems: Vec<(String, u32)>,
    /// Active kinetic gems keyed by specific worn item def: `(def, kinetic ids)`.
    pub kinetic_item_gems: Vec<(u32, Vec<u32>)>,
    /// Active ethereal / unusual effect gems (hero- or item/slot-attached).
    pub ethereal_gems: Vec<crate::gems::ChosenEthereal>,
    /// Items whose swaps are the menu's only (a hero's classic items while the preset has
    /// its persona: Dota's switch shows the classic look at once, a match the persona).
    pub menu_only: std::collections::HashSet<String>,
    /// Explicit per-ability cosmetic effect overrides (independent of worn wearables).
    pub ability_effects: Vec<crate::ability_fx::AbilityEffectPick>,
    /// Shared catalog snapshot (avoids re-reading catalog.json from disk inside `run`).
    pub catalog: std::sync::Arc<crate::catalog::Catalog>,
}

impl Plan {
    /// Builds an install/apply plan for the given preset profile.
    pub fn build(
        config: &crate::config::Config,
        catalog_arc: &std::sync::Arc<crate::catalog::Catalog>,
        assets: &std::path::Path,
        profile: &crate::config::Profile,
        restart: bool,
    ) -> Self {
        let catalog = catalog_arc.as_ref();
        let persona_extra = crate::catalog::persona_slot_skins(catalog, &profile.persona_items);
        let mut seen_ids: std::collections::HashSet<&str> = std::collections::HashSet::with_capacity(profile.skins.len());
        let mut all: Vec<&crate::catalog::Skin> = Vec::with_capacity(profile.skins.len() + persona_extra.len());
        for id in &profile.skins {
            if seen_ids.insert(id.as_str()) {
                if let Some(s) = catalog.get(id) {
                    all.push(s);
                }
            }
        }
        all.extend(persona_extra.iter());
        // Active hero view uses persona items when a persona is equipped;
        // classic items stay for menu swaps.
        let chosen = crate::catalog::worn(all.clone());
        let menu_only = crate::catalog::menu_only(&all, &chosen);
        let owned = vpk::game_dir_from_exe(&config.dota_path)
            .map(|d| crate::owned::equipped(&d))
            .unwrap_or_default();
        let (overrides, schema_picks, unsupported) =
            crate::extract::plan(&all, catalog, &config.override_targets, &owned);
        let mut general = crate::visuals::general_items(&chosen);
        let mut hero_items = crate::visuals::hero_items(&chosen);
        crate::visuals::with_siblings(&mut hero_items, catalog, &owned);
        crate::visuals::with_styles(&mut general, &mut hero_items, &profile.styles);
        Self {
            apply_tick: 0,
            install: Install::new(&chosen, assets, crate::config::resolve_mod_dir(config), config.pack_vpk),
            overrides,
            schema_picks,
            unsupported,
            general,
            hero_items,
            emblem: crate::emblem::from_preset(&chosen),
            dota_exe: config.dota_path.clone(),
            launch_args: config.launch_args.clone(),
            restart,
            memory_swap: config.memory_swap,
            owned,
            gems: crate::gems::chosen(catalog, &profile.gems),
            kinetic_gems: crate::gems::chosen_kinetics(&chosen, &profile.kinetic_gems),
            kinetic_item_gems: crate::gems::chosen_kinetic_items(&chosen, &profile.kinetic_gems),
            ethereal_gems: crate::gems::chosen_ethereals(&chosen, &profile.ethereal_gems),
            menu_only,
            ability_effects: crate::ability_fx::chosen(catalog, &profile.ability_effects, &profile.styles),
            catalog: std::sync::Arc::clone(catalog_arc),
        }
    }
}

pub fn spawn(plan: Plan, ctx: egui::Context) -> Receiver<Msg> {
    let (tx, rx) = mpsc::channel();
    std::thread::Builder::new()
        .name("apply-job".into())
        .spawn(move || {
            let send = |m: Msg| {
                let _ = tx.send(m);
                ctx.request_repaint();
            };
            let result = run(&plan, &|s: &str| send(Msg::Step(s.to_string())));
            send(Msg::Done(result));
        })
        .ok();
    rx
}

pub fn run_sync(plan: &Plan, step: &dyn Fn(&str)) -> Result<String, String> {
    run(plan, step)
}

fn run(plan: &Plan, step: &dyn Fn(&str)) -> Result<String, String> {
    static APPLY_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());
    let _apply_guard = APPLY_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    dota::check_installation(&plan.dota_exe)?;
    let was_running = dota::is_running();

    if plan.restart && was_running {
        step(crate::tr!("Проверяю, что вы не в матче…", "Checking that you are not in a match…"));
        if let gsi::GameState::InMatch(_) = gsi::query() {
            return Err(crate::tr!("Идёт матч, перезапуск отменён. Повторите после игры.", "A match is on, restart cancelled. Try again after the game.").into());
        }
        step(crate::tr!("Закрываю Dota 2…", "Closing Dota 2…"));
        dota::close_gracefully(Duration::from_secs(45))?;
    } else if was_running {
        // Applying under a running game may hit locked files; say so clearly.
        step(crate::tr!("Dota запущена, применяю без перезапуска…", "Dota is running, applying without a restart…"));
    }

    if !plan.memory_swap {
        step(crate::tr!("Проверяю монтирование оверрайдов…", "Checking the overrides mount…"));
        crate::mount::ensure(&plan.dota_exe, &plan.install.mod_dir)?;
    }

    let mut skipped = plan.unsupported.clone();
    let mut mem_errors: Vec<crate::extract::Skip> = Vec::new();
    let mut install = plan.install.clone();
    // Item models first: the first override of a file wins.
    let mut reqs = plan.overrides.clone();
    let mut glow_lines: Vec<String> = Vec::new();
    let mut empty_slots = 0usize;
    let mut weather: Option<u32> = None;
    let mut river: Option<u32> = None;
    let mut no_combine = false;
    // the item table with the stand-ins of empty slots, written after the swap
    // table when Dota is running (it takes a few seconds when it changes and
    // only counts after a restart anyway)
    type Layout = (std::collections::HashSet<(String, String)>, Vec<(String, String)>);
    let mut deferred_schema: Option<(std::sync::Arc<crate::gamedata::GameData>, Layout)> = None;
    // empty-slot picks the running Dota shows only after a restart
    let mut need_restart: Vec<String> = Vec::new();
    // hero items' names -> their heroes' npc names: in a match their swaps apply to
    // the hero you play only
    let mut hero_of: std::collections::HashMap<String, Vec<String>> = std::collections::HashMap::new();

    // Everything below needs the game's item table: item effects and the
    // emblem are read from it. Items for slots the hero has no file for
    // (memory mode) get a changed copy of it, see schema_mount.rs; the file
    // mode reports them as not applied.
    if !plan.memory_swap {
        for pick in &plan.schema_picks {
            skipped.push(crate::extract::Skip::new(&pick.name, crate::tr!("пустой слот, файла для подмены нет", "empty slot, no file to replace")));
        }
    }
    // memory mode: always, the item table with the stand-ins is mounted from
    // Dota's start whatever the preset
    let needs_table = !plan.general.is_empty()
        || !plan.hero_items.is_empty()
        || !plan.ability_effects.is_empty()
        || !plan.kinetic_gems.is_empty()
        || !plan.ethereal_gems.is_empty()
        || plan.emblem.is_some()
        || plan.memory_swap;
    let game_dir = if needs_table || !reqs.is_empty() {
        Some(
            vpk::game_dir_from_exe(&plan.dota_exe)
                .ok_or(crate::tr!("не найдена папка game/dota для извлечения файлов игры", "game/dota folder not found for extracting game files"))?,
        )
    } else {
        None
    };
    if let (true, Some(game_dir)) = (needs_table, &game_dir) {
        // parsed once per game version (gamedata.rs)
        let data_arc = crate::gamedata::load(game_dir)?;
        let data = data_arc.as_ref();
        let (table, index, npcs) = (&data.table[..], &data.index, &data.npcs);
        if plan.memory_swap {
            crate::quick_equip::write_catalog(data, game_dir)?;
            glow_lines.extend(crate::quick_equip::loadout_lines(data, &plan.hero_items));
        }
        for h in &plan.hero_items {
            let list: Vec<String> = h.heroes.iter().filter_map(|x| npcs.get(&crate::schema::norm(x)).cloned()).collect();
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

        // Kinetic Gems: particle swaps take precedence over default/item swaps for that hero,
        // while activity modifiers are sent to changer.dll.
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
        if !plan.general.is_empty() || !plan.hero_items.is_empty() || !plan.ability_effects.is_empty() {
            step(crate::tr!("Подменяю эффекты предметов…", "Swapping item effects…"));
            let units = &data.units;
            // An arcana swapping another item's model (Bladeform Legacy turns the
            // Ancient Exile pieces into their arcana versions): use the swapped
            // model for those pieces when they are in the preset too.
            let swaps = crate::visuals::model_swaps(&index, &plan.hero_items);
            for r in &mut reqs {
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
                    let base = h.model.as_deref().map(str::trim).filter(|m| m.ends_with(".vmdl"))?;
                    let style = index.style_model(&h.item)?;
                    Some((crate::extract::compiled_path(base), crate::extract::compiled_path(&style)))
                })
                .collect();
            for r in &mut reqs {
                if let Some(to) = styled.get(&r.src) {
                    r.src = to.clone();
                }
            }
            let (hero_reqs, glows) = crate::visuals::hero_overrides_and_glows_with_ability_fx(
                &index,
                &plan.hero_items,
                &plan.ability_effects,
                &units,
                &npcs,
                &plan.owned,
            );
            reqs.extend(hero_reqs);
            // Glows no file can place: the DLL creates them on the hero in a match.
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
                        swapped.get(&compiled).map(|s| s.trim_end_matches("_c").to_string()).unwrap_or(model)
                    })
                    .collect();
                let pairs: Vec<(&str, &str)> = glows.iter().zip(&models).map(|(g, m)| (g.particle.as_str(), m.as_str())).collect();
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
                    let list = parts.get(&(model.clone(), g.particle.clone())).cloned().unwrap_or_else(|| vec![g.particle.clone()]);
                    let item = item_model(&reqs, g);
                    let mut line = crate::glow::config_line(&g.npc, &g.particle, &d, item.as_deref(), &list);
                    // where the item spawns it: the menu's models only (1) or the game only (2)
                    if g.place != 0 {
                        line.push_str(&format!("|{}", g.place));
                    }
                    glow_lines.push(line);
                }
            }
            // The picked items' icons in Dota's slot tiles.
            if plan.memory_swap {
                glow_lines.extend(crate::slot_icons::config_lines(data, &plan.hero_items));
                // a hero with an arcana on its body: dressed by the game itself in the menu
                glow_lines.extend(crate::slot_icons::wear_lines(data, &plan.hero_items));
                glow_lines.extend(crate::slot_icons::body_slot_lines(data, &plan.hero_items));
                // the stance the preset's items give (an arcana's both swords in hand)
                glow_lines.extend(crate::slot_icons::actmod_lines(data, &plan.hero_items));
                // custom ability icons (`ability_icon` asset modifiers) in a match
                glow_lines.extend(crate::slot_icons::ability_icon_lines_with_overrides(data, &plan.hero_items, &plan.ability_effects));
                // the items' styles: a match's wearables of your hero told them (changer.dll's
                // StyleTick: the game then draws that style itself, its effects too)
                glow_lines.extend(
                    plan.hero_items
                        .iter()
                        .filter(|h| !crate::styles::of(&h.item.name).is_empty())
                        .filter_map(|h| h.item.index.map(|def| format!("itemstyle|{def}|{}", h.item.style))),
                );
                // the items not merged into the hero's model (see changer.dll's g_noMerge)
                glow_lines.extend(
                    plan.hero_items
                        .iter()
                        .filter(|h| data.index.skips_model_combine(&h.item))
                        .filter_map(|h| h.model.as_deref())
                        .map(|m| format!("nomerge|{}", m.trim_end_matches("_c").to_ascii_lowercase())),
                );
                // the preset's items by name, with their style: their wardrobe cards say
                // «SELECTED» (not the account's own item's) and show that style
                let items = plan.hero_items.iter().map(|h| &h.item).chain(plan.general.iter());
                glow_lines.extend(items.map(|i| format!("picked|{}|{}", i.name.replace('|', " "), i.style)));
            }
            // Colourings that are another material group of the model.
            let mut wanted = crate::skins::wanted(&index, &plan.hero_items);
            // a body item without a model of its own picks its hero's body's group (Legion
            // Commander's Blades of Voth Domosh: the body's group "1")
            for h in plan.hero_items.iter().filter(|h| h.slot == "hero_base" && h.model.is_none()) {
                let Some(skin) = index.visual_skin(&h.item).filter(|&s| s > 0) else { continue };
                for hero in &h.heroes {
                    if let Some(model) = npcs.get(&crate::schema::norm(hero)).and_then(|n| units.get(n)) {
                        wanted.push((h, model.clone(), skin as usize));
                    }
                }
            }
            let vmat_wanted: Vec<_> = if plan.memory_swap {
                wanted
                    .iter()
                    .filter(|(h, _, _)| crate::skins::needs_vmat_override_in_memory(&index, &plan.hero_items, h))
                    .cloned()
                    .collect()
            } else {
                wanted.clone()
            };
            if !vmat_wanted.is_empty() {
                step(crate::tr!("Подбираю раскраску предметов…", "Matching item colourings…"));
                let models: Vec<String> = vmat_wanted.iter().map(|(_, m, _)| m.clone()).collect();
                let groups = crate::skins::material_groups_cached(&game_dir.join("pak01_dir.vpk"), &models);
                reqs.extend(crate::skins::overrides(&vmat_wanted, &groups));
            }
            // the same styles switched on the models themselves by changer.dll (in the
            // running game too: a model already loaded keeps the materials it took)
            if plan.memory_swap {
                glow_lines.extend(crate::skins::group_lines(&index, &plan.hero_items, &wanted));
                // and the arcanas' levels: their pieces' meshes of the chosen style
                let levels = crate::skins::arcana_levels(&index, &plan.hero_items);
                if !levels.is_empty() {
                    let models: Vec<String> = levels.keys().cloned().collect();
                    let meshes = crate::skins::mesh_groups_cached(&game_dir.join("pak01_dir.vpk"), &models);
                    glow_lines.extend(crate::skins::mask_lines(&levels, &meshes));
                }
            }
            let (r, missed) = crate::visuals::overrides(&index, &plan.general, &units, true);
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
            let r: Vec<_> = r.into_iter().filter(|q| !(plan.memory_swap && q.dst == default_shader)).collect();
            reqs.extend(r);
            skipped.extend(missed.into_iter().filter(|s| !told.contains(&s.name)));
        }

        if plan.memory_swap {
            glow_lines.extend(crate::slot_icons::model_lines(data, &plan.hero_items, &reqs));
            for r in crate::visuals::account_overrides(index, &plan.hero_items, &data.units, npcs, &reqs) {
                if let Some(heroes) = hero_of.get(&r.id).filter(|n| !n.is_empty()) {
                    glow_lines.push(format!("accountswap|{}|{}|{}", heroes.join(","),
                        r.dst.trim_end_matches("_c"), r.src.trim_end_matches("_c")));
                }
            }
            glow_lines.extend(crate::taunts::definition_lines(data));
            // Only explicit picks override the live inventory. The game's sequence
            // lookup remains the fallback if a model has no matching sequence.
            let model_swaps = reqs.iter().filter(|r| r.dst.ends_with(".vmdl_c"))
                .map(|r| (r.dst.to_ascii_lowercase(), r.src.clone())).collect();
            glow_lines.extend(crate::taunts::config_lines(index, &plan.hero_items, npcs, &data.units,
                &model_swaps, &game_dir.join("pak01_dir.vpk")));
            // Prismatic gems: the item page's colours, the ones picked for the heroes.
            glow_lines.extend(crate::gems::lines(&index, &plan.gems, &plan.hero_items, &plan.owned, &data.units, npcs));
            // Ethereal & Kinetic gems UI tables and active picks for Dota's in-game Item Details page.
            glow_lines.extend(crate::gems::ethereal_ui_lines(data, &plan.ethereal_gems));
            glow_lines.extend(crate::gems::kinetic_ui_lines(data, &plan.kinetic_gems, &plan.kinetic_item_gems));
            // Kinetic gem ability icons (emitted last so they override default "-" icon resets).
            if !plan.kinetic_gems.is_empty() {
                for line in crate::gems::kinetic_ability_icon_lines(data, &plan.kinetic_gems) {
                    if !glow_lines.contains(&line) {
                        glow_lines.push(line);
                    }
                }
            }
            // Ethereal / Unusual Effect Gems (hero- or weapon-attached, resolved after weapon swaps).
            if !plan.ethereal_gems.is_empty() {
                let pak = game_dir.join("pak01_dir.vpk");
                for line in crate::gems::ethereal_glow_lines(data, &pak, &plan.hero_items, &reqs, &plan.ethereal_gems) {
                    if !glow_lines.contains(&line) {
                        glow_lines.push(line);
                    }
                }
            }
            // Items for empty slots: the slot's stand-in model is swapped for the item's.
            for pick in &plan.schema_picks {
                let Some(npc) = npcs.get(&crate::schema::norm(&pick.hero)) else { continue };
                if !crate::schema::wearable_slot(&pick.slot) || !pick.model.trim().ends_with(".vmdl") {
                    let skip = crate::extract::Skip::new(&pick.name, crate::tr!("пустой слот, файла для подмены нет", "empty slot, no file to replace"));
                    mem_errors.push(skip.clone());
                    skipped.push(skip);
                    continue;
                }
                reqs.push(crate::extract::Req {
                    id: pick.name.clone(),
                    src: crate::extract::compiled_path(pick.model.trim()),
                    dst: crate::extract::compiled_path(&crate::schema::placeholder(npc, &pick.slot)),
                });
                need_restart.push(pick.name.clone());
            }
            if !was_running || plan.restart || crate::schema_mount::loaded_current(&plan.dota_exe) {
                need_restart.clear();
            }
            let catalog = plan.catalog.as_ref();
            // Tag menu-only classic swaps with their hero NPC so changer.dll can suppress
            // them while the hero's Automaton/persona is shown in the menu.
            for name in &plan.menu_only {
                if hero_of.contains_key(name) {
                    continue;
                }
                if let Some(skin) = catalog.get_by_name_exact(name) {
                    let list: Vec<String> =
                        skin.hero_names().iter().filter_map(|x| npcs.get(&crate::schema::norm(x)).cloned()).collect();
                    if !list.is_empty() {
                        hero_of.insert(name.clone(), list);
                    }
                }
            }
            // Switches also work with an empty preset, including after its last
            // persona is removed. The definition table must always reach the DLL.
            glow_lines.extend(crate::slot_icons::persona_lines(data, catalog, &plan.hero_items));
            let layout = schema_layout(data, catalog);
            if was_running && !plan.restart {
                deferred_schema = Some((std::sync::Arc::clone(&data_arc), layout));
            } else {
                step(crate::tr!("Записываю таблицу предметов для пустых слотов…", "Writing the item table for empty slots…"));
                if let Err(e) = crate::schema_mount::apply(&plan.dota_exe, table, &layout.0, &layout.1) {
                    if crate::schema_mount::is_mounted(&plan.dota_exe) {
                        return Err(crate::trf!(
                            "Не удалось обновить таблицу предметов (dota_skins_schema): {e}",
                            "Failed to refresh the item table (dota_skins_schema): {e}"
                        ));
                    }
                    for pick in &plan.schema_picks {
                        let skip = crate::extract::Skip::new(&pick.name, crate::trf!("пустой слот: {e}", "empty slot: {e}"));
                        mem_errors.push(skip.clone());
                        skipped.push(skip);
                    }
                }
            }
            empty_slots = need_restart.len();
        }

        // Weather and river vials: no file to swap, the game turns them on via convars.
        weather = plan.general.iter().find_map(|g| index.weather_type(g));
        river = plan.general.iter().find_map(|g| index.river_type(g));
        no_combine = plan.hero_items.iter().any(|h| index.skips_model_combine(&h.item));

        if let Some(emblem) = &plan.emblem {
            step(crate::tr!("Применяю эмблему…", "Applying the emblem…"));
            // memory mode: the DLL creates the effect on the hero you play (over the
            // selection ring it moved to whatever unit was selected) and adds the attack
            // effect to that hero's attacks; file mode has the ring only
            let v = crate::emblem::visuals(&index, emblem).unwrap_or_default();
            let (effect, attack) = if plan.memory_swap { (v.effect, v.attack) } else { (None, None) };
            let r = if plan.memory_swap { Vec::new() } else { crate::emblem::ring_override(&index, emblem).unwrap_or_default() };
            if r.is_empty() && effect.is_none() && attack.is_none() {
                let skip = crate::extract::Skip::new(&emblem.name, crate::tr!("нет эффектов", "no effects"));
                mem_errors.push(skip.clone());
                skipped.push(skip);
            }
            reqs.extend(r);
            if let Some(attack) = attack {
                glow_lines.push(crate::emblem::attack_line(&attack));
            }
            if let Some(effect) = effect {
                let drivers = crate::glow::drivers_cached(&game_dir.join("pak01_dir.vpk"), &[effect.as_str()]).remove(&effect).unwrap_or_default();
                glow_lines.push(crate::emblem::glow_line(&effect, drivers));
            }
        }
    }
    // Drop swaps that replace a self-ending particle with an endless one.
    if let Some(game_dir) = &game_dir {
        for r in crate::fxlife::drop_endless_swaps(&game_dir.join("pak01_dir.vpk"), &mut reqs) {
            crate::picks::trace(&format!("  effect swap left out (never ends by itself): {} -> {}", r.dst, r.src));
        }
    }
    // Drop hero-item overrides targeting shared shop-item effects.
    let hero_items: std::collections::HashSet<&str> = plan.hero_items.iter().map(|h| h.item.name.as_str()).collect();
    reqs.retain(|r| {
        let shared = hero_items.contains(r.id.as_str()) && shared_item_effect(&r.dst);
        if shared {
            crate::picks::trace(&format!("  effect swap left out (a shop item's, every hero's): {} -> {}", r.dst, r.src));
        }
        !shared
    });
    // An item that got any file (an arcana with no model of its own, but a
    // body swap and effects) is applied.
    skipped.retain(|s| !reqs.iter().any(|r| r.id == s.name));
    mem_errors.retain(|s| !reqs.iter().any(|r| r.id == s.name));

    if plan.memory_swap {
        // items for empty slots wait for a Dota restart (the running one started
        // before the table had their stand-ins): the in-game button says so
        if let Some(line) = crate::schema_mount::restart_line(&need_restart) {
            glow_lines.push(line);
        }
        let mut result = run_in_memory(plan, &reqs, &glow_lines, &hero_of, empty_slots, weather, river, no_combine, skipped, mem_errors, was_running, step);
        if let (Ok(msg), Some((data, layout))) = (&mut result, deferred_schema) {
            step(crate::tr!("Записываю таблицу предметов для пустых слотов…", "Writing the item table for empty slots…"));
            if let Err(e) = crate::schema_mount::apply(&plan.dota_exe, &data.table, &layout.0, &layout.1) {
                crate::picks::trace(&format!("  deferred schema_mount::apply failed: {e}"));
                if crate::schema_mount::is_mounted(&plan.dota_exe) {
                    return Err(crate::trf!(
                        "Не удалось обновить таблицу предметов (dota_skins_schema): {e}",
                        "Failed to refresh the item table (dota_skins_schema): {e}"
                    ));
                }
                msg.push_str(&crate::trf!(" (таблица пустых слотов: {e})", " (empty-slot table: {e})"));
            }
        }
        return result;
    }
    // the file mode leaves the game's item table as Steam shipped it
    let _ = crate::schema_mount::remove(&plan.dota_exe);

    if let (false, Some(game_dir)) = (reqs.is_empty(), &game_dir) {
        step(crate::tr!("Извлекаю файлы предметов из игры…", "Extracting item files from the game…"));
        let cache = crate::config::app_dir().join("cache").join("item_files");
        let (extra, missed) = crate::extract::extract(&reqs, game_dir, &cache)?;
        skipped.extend(missed);
        install.files.extend(extra);
    }

    step(crate::tr!("Применяю пресет…", "Applying the preset…"));
    let written = apply::install(&install).map_err(|e| {
        if was_running && !plan.restart {
            crate::trf!("{e} (возможно, файлы заняты игрой, нужен перезапуск)", "{e} (the game may be holding the files, a restart is needed)")
        } else {
            e
        }
    })?;

    if let Some(game_dir) = vpk::game_dir_from_exe(&plan.dota_exe) {
        // The emblem effect replaces the selection ring, which is off by default.
        if let Err(e) = crate::autoexec::apply_all(&game_dir, plan.emblem.is_some(), weather, river, false) {
            skipped.push(crate::extract::Skip::new("autoexec.cfg", e));
        }
        let _ = gsi::install_cfg(&game_dir);
    }

    let mut summary = crate::trf!("Пресет применён: предметов {}, файлов {written}", "Preset applied: items {}, files {written}",
        install.ids.len()
    );
    if let Some(note) = skipped_note(&skipped) {
        summary.push_str(&note);
    }

    if plan.restart && was_running {
        step(crate::tr!("Запускаю Dota 2…", "Starting Dota 2…"));
        let msg = dota::launch(&plan.dota_exe, &gsi::with_launch_flag(&plan.launch_args))?;
        summary = format!("{summary}. {msg}");
    }
    Ok(summary)
}

/// The model an item's glow hangs on in the game: the item's model as the swap
/// table has it (the DLL finds the wearable by it and by every model swapped to
/// it). Its own `model_player` first; an item in an empty slot gets its stand-in
/// swap later, its `model_player` is the swap's source all the same.
fn item_model(reqs: &[crate::extract::Req], glow: &crate::visuals::Glow) -> Option<String> {
    let own = glow.model.as_deref().map(str::trim).filter(|m| !m.is_empty()).map(crate::extract::compiled_path);
    let mut first: Option<&str> = None;
    for r in reqs.iter().filter(|r| r.id == glow.item && r.src.ends_with(".vmdl_c") && r.dst.ends_with(".vmdl_c")) {
        if own.as_deref() == Some(r.src.as_str()) {
            first = Some(&r.src);
            break;
        }
        first.get_or_insert(&r.src);
    }
    first.map(str::to_string).or(own).map(|m| m.trim_end_matches("_c").to_string())
}

/// The control point values the glow's item gives its effect in the picked style
/// (`particle_control_point` modifiers: Manifold Paradox's blades' CP 26 at 40 or 100):
/// `(cp, "x,y,z")`.
fn style_control_points(
    data: &crate::gamedata::GameData,
    items: &[crate::visuals::HeroItem],
    glow: &crate::visuals::Glow,
) -> Vec<(u32, String)> {
    let Some(h) = items.iter().find(|h| h.item.name == glow.item) else { return Vec::new() };
    let Some(mods) = data.index.modifiers(&h.item) else { return Vec::new() };
    mods.iter()
        .filter(|m| m.kind == "particle_control_point" && m.style.is_none_or(|s| s == h.item.style))
        .filter(|m| m.asset.as_deref().is_some_and(|a| a.trim().eq_ignore_ascii_case(glow.particle.trim())))
        .filter_map(|m| {
            let cp = m.control_point?;
            let v: Vec<f32> = m.cp_position.as_deref()?.split_whitespace().filter_map(|x| x.parse().ok()).collect();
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
        .is_some_and(|(n, _)| n.trim_end_matches("_fx").chars().all(|c| c.is_ascii_digit()) && n.ends_with("_fx"))
}

/// Computes catalog-wide empty-slot stand-ins and `skip_model_combine` slots for `dota_skins_schema`.
pub(crate) fn schema_layout(
    data: &crate::gamedata::GameData,
    catalog: &crate::catalog::Catalog,
) -> (std::collections::HashSet<(String, String)>, Vec<(String, String)>) {
    let mut slots = std::collections::HashSet::new();
    let mut no_merge = Vec::new();
    for s in catalog.skins.iter().filter(|s| !s.is_general()) {
        let npcs: Vec<String> =
            s.hero_names().iter().filter_map(|h| data.npcs.get(&crate::schema::norm(h)).cloned()).collect();
        if s.model.is_some() && crate::schema::wearable_slot(&s.slot) {
            for npc in &npcs {
                slots.insert((npc.to_ascii_lowercase(), s.slot.to_ascii_lowercase()));
            }
        }
        if data.index.skips_model_combine(&crate::visuals::ItemRef::of(s)) {
            for npc in npcs {
                no_merge.push((npc, s.slot.clone()));
            }
        }
    }
    // Keep persona heroes' wearables unmerged so live body swaps keep pieces attached.
    for s in catalog.skins.iter().filter(|s| s.slot == "persona_selector") {
        for hero in s.hero_names() {
            let Some(npc) = data.npcs.get(&crate::schema::norm(hero)) else { continue };
            let lower = npc.to_ascii_lowercase();
            let mut hero_slots: Vec<String> = slots.iter().filter(|(n, _)| *n == lower).map(|(_, slot)| slot.clone()).collect();
            if let Some(hm) = catalog.hero_models.get(hero) {
                hero_slots.extend(hm.defaults.keys().map(|k| k.to_ascii_lowercase()));
            }
            for slot in hero_slots {
                no_merge.push((npc.clone(), slot));
            }
        }
    }
    for ((npc, slot), rules) in &data.persona_slot_rules {
        let base = slot.strip_suffix("_persona_1").unwrap_or(slot);
        if crate::schema::wearable_slot(base) && rules.iter().any(|r| !r.has_inclusions || !r.inclusions.is_empty()) {
            slots.insert((npc.to_ascii_lowercase(), slot.to_ascii_lowercase()));
        }
    }
    no_merge.sort();
    no_merge.dedup();
    (slots, no_merge)
}

/// Memory mode: the overrides become changer.dll's table instead of files.
/// A running Dota gets the new table without a restart; otherwise Dota is
/// started with the DLL.
fn run_in_memory(
    plan: &Plan,
    reqs: &[crate::extract::Req],
    glows: &[String],
    hero_of: &std::collections::HashMap<String, Vec<String>>,
    empty_slots: usize,
    weather: Option<u32>,
    river: Option<u32>,
    no_combine: bool,
    skipped: Vec<crate::extract::Skip>,
    mem_errors: Vec<crate::extract::Skip>,
    was_running: bool,
    step: &dyn Fn(&str),
) -> Result<String, String> {
    step(crate::tr!("Записываю таблицу подмен…", "Writing the swap table…"));
    // the weather/river for the running game too (the DLL sets cl_weather / dota_river_type)
    let mut lines = glows.to_vec();
    lines.push(format!("applied|{}", plan.apply_tick));
    lines.push(format!("weather|{}", weather.unwrap_or(0)));
    lines.push(format!("river|{}", river.unwrap_or(0)));
    // a persona's swaps are for a match: in the menu the game shows it as worn
    let personas: std::collections::HashSet<String> =
        plan.hero_items.iter().filter(|h| h.slot == "persona_selector").map(|h| h.item.name.clone()).collect();
    let rules = crate::inject::write_config(reqs, &lines, hero_of, &personas, &plan.menu_only)?;
    crate::picks::trace("  swap table written");
    let mut mem_skipped: Vec<crate::extract::Skip> = Vec::new();
    if !plan.install.files.is_empty() {
        mem_skipped.push(crate::extract::Skip::new(crate::tr!("Свои файлы", "Own files"), crate::tr!("в режиме «в памяти» не применяются", "do not apply in memory mode")));
    }
    // Files left by the file mode would apply on top of the table.
    if apply::clear_mod(&plan.install.mod_dir).is_ok() {
        let _ = crate::mount::remove(&plan.dota_exe, &plan.install.mod_dir);
    }

    if let Some(game_dir) = vpk::game_dir_from_exe(&plan.dota_exe) {
        // the DLL shows the emblem on your hero: the selection ring stays the game's own;
        // weather & river vial are toggled by type; old dota_combine_models lines are cleared.
        let _ = no_combine;
        if let Err(e) = crate::autoexec::apply_all(&game_dir, false, weather, river, false) {
            mem_skipped.push(crate::extract::Skip::new("autoexec.cfg", e));
        }
        let _ = gsi::install_cfg(&game_dir);
    }

    let _ = rules;
    for s in &skipped {
        crate::picks::trace(&format!("  skipped in memory mode: {} ({})", s.name, s.reason));
    }
    mem_skipped.extend(mem_errors);
    let note = skipped_note(&mem_skipped);
    if was_running && !plan.restart {
        step(crate::tr!("Передаю пресет в запущенную Dota…", "Passing the preset to the running Dota…"));
        crate::inject::apply_to_running()?;
        let mut msg = String::from(crate::tr!("Пресет применён", "Preset applied"));
        if empty_slots > 0 {
            msg.push_str(&crate::trf!(", предметы для пустых слотов ({empty_slots}) появятся после перезапуска Dota", ", items for empty slots ({empty_slots}) appear after Dota restarts"));
        }
        if let Some(note) = note {
            msg.push_str(&note);
        }
        return Ok(msg);
    }
    crate::schema_mount::remember_loaded(&plan.dota_exe);
    crate::inject::launch_and_inject(&plan.dota_exe, &gsi::with_launch_flag(&plan.launch_args), step)?;
    let mut msg = String::from(crate::tr!("Dota 2 успешно запущена", "Dota 2 launched successfully"));
    if let Some(note) = note {
        msg.push_str(&note);
    }
    Ok(msg)
}

/// " – not applied: A, B" (in the UI language) or `None` when nothing was skipped.
fn skipped_note(skipped: &[crate::extract::Skip]) -> Option<String> {
    const SHOWN: usize = 4;
    let mut names: Vec<&str> = skipped.iter().map(|s| s.name.as_str()).collect();
    names.sort();
    names.dedup();
    if names.is_empty() {
        return None;
    }
    let mut note = crate::trf!(" – не применились: {}", " – not applied: {}", names[..names.len().min(SHOWN)].join(", "));
    if names.len() > SHOWN {
        note.push_str(&crate::trf!(" и ещё {}", " and {} more", names.len() - SHOWN));
    }
    Some(note)
}
