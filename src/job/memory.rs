//! Preparation and publication for in-memory presets.
use super::{
    prepare_dota_for_apply, schema_layout, skipped_note, JobBuild, JobEffects, Plan, Restart,
};
use crate::{gsi, vpk};

pub(super) fn apply_memory_extras(
    plan: &Plan,
    data_arc: &std::sync::Arc<crate::gamedata::GameData>,
    game_dir: &std::path::Path,
    was_running: bool,
    build: &mut JobBuild,
) {
    let data = data_arc.as_ref();
    let (index, npcs) = (&data.index, &data.npcs);
    let JobBuild {
        glow_lines,
        reqs,
        hero_of,
        mem_errors,
        skipped,
        deferred_schema,
        empty_slots,
        ..
    } = build;
    let mut pending_slots = 0;
    glow_lines.extend(crate::slot_icons::model_lines(data, &plan.hero_items, reqs));
    for r in crate::visuals::account_overrides(index, &plan.hero_items, &data.units, npcs, reqs) {
        if let Some(heroes) = hero_of.get(&r.id).filter(|n| !n.is_empty()) {
            glow_lines.push(format!(
                "accountswap|{}|{}|{}",
                heroes.join(","),
                r.dst.trim_end_matches("_c"),
                r.src.trim_end_matches("_c")
            ));
        }
    }
    glow_lines.extend(crate::taunts::definition_lines(data));
    // Only explicit picks override the live inventory. The game's sequence
    // lookup remains the fallback if a model has no matching sequence.
    let model_swaps = reqs
        .iter()
        .filter(|r| r.dst.ends_with(".vmdl_c"))
        .map(|r| (r.dst.to_ascii_lowercase(), r.src.clone()))
        .collect();
    glow_lines.extend(crate::taunts::config_lines(
        index,
        &plan.hero_items,
        npcs,
        &data.units,
        &model_swaps,
        &game_dir.join("pak01_dir.vpk"),
    ));
    // Prismatic gems: the item page's colours, the ones picked for the heroes.
    glow_lines.extend(crate::gems::lines(
        index,
        &plan.gems,
        &plan.hero_items,
        &plan.owned,
        &data.units,
        npcs,
    ));
    // Ethereal & Kinetic gems UI tables and active picks for Dota's in-game Item Details page.
    glow_lines.extend(crate::gems::ethereal_ui_lines(data, &plan.ethereal_gems));
    glow_lines.extend(crate::gems::kinetic_ui_lines(
        data,
        &plan.kinetic_gems,
        &plan.kinetic_item_gems,
    ));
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
        for line in crate::gems::ethereal_glow_lines(
            data,
            &pak,
            &plan.hero_items,
            reqs,
            &plan.ethereal_gems,
        ) {
            if !glow_lines.contains(&line) {
                glow_lines.push(line);
            }
        }
    }
    // Items for empty slots: the slot's stand-in model is swapped for the item's.
    for pick in &plan.schema_picks {
        let Some(npc) = npcs.get(&crate::schema::norm(&pick.hero)) else {
            continue;
        };
        if !crate::schema::wearable_slot(&pick.slot) || !pick.model.trim().ends_with(".vmdl") {
            let skip = crate::extract::Skip::new(
                &pick.name,
                crate::tr!(
                    "пустой слот, файла для подмены нет",
                    "empty slot, no file to replace"
                ),
            );
            mem_errors.push(skip.clone());
            skipped.push(skip);
            continue;
        }
        reqs.push(crate::extract::Req {
            id: pick.name.clone(),
            src: crate::extract::compiled_path(pick.model.trim()),
            dst: crate::extract::compiled_path(&crate::schema::placeholder(npc, &pick.slot)),
        });
        pending_slots += 1;
    }
    if !was_running
        || plan.restart != Restart::No
        || crate::schema_mount::loaded_current(&plan.dota_exe)
    {
        pending_slots = 0;
    }
    let catalog = plan.catalog.as_ref();
    // Tag menu-only classic swaps with their hero NPC so changer.dll can suppress
    // them while the hero's Automaton/persona is shown in the menu.
    for name in &plan.menu_only {
        if hero_of.contains_key(name) {
            continue;
        }
        if let Some(skin) = catalog.get_by_name_exact(name) {
            let list: Vec<String> = skin
                .hero_names()
                .iter()
                .filter_map(|x| npcs.get(&crate::schema::norm(x)).cloned())
                .collect();
            if !list.is_empty() {
                hero_of.insert(name.clone(), list);
            }
        }
    }
    // Switches also work with an empty preset, including after its last
    // persona is removed. The definition table must always reach the DLL.
    glow_lines.extend(crate::slot_icons::persona_lines(
        data,
        catalog,
        &plan.hero_items,
    ));
    let layout = schema_layout(data, catalog);
    *deferred_schema = Some((std::sync::Arc::clone(data_arc), layout));
    *empty_slots = pending_slots;
}

pub(super) fn finish_memory_mode(
    plan: &Plan,
    was_running: bool,
    step: &dyn Fn(&str),
    mut build: JobBuild,
    effects: &mut JobEffects,
) -> Result<String, String> {
    let will_launch = !was_running || plan.restart != Restart::No;
    let preflight_dll = if will_launch {
        // Verify updater state and DLL PE integrity before editing game files or closing/launching Dota.
        let state = crate::dota::steam_update_state(&plan.dota_exe);
        if let Err(e) = crate::dota::check_installation(&plan.dota_exe) {
            if state != crate::dota::SteamUpdateState::Ready {
                effects.blocked_update = Some(state);
            }
            effects.suggest_open_steam = true;
            return Err(e);
        }
        Some(crate::inject::preflight_dll()?)
    } else {
        None
    };
    if will_launch {
        let (data, layout) = build.deferred_schema.take().ok_or("Missing item table")?;
        step(crate::tr!(
            "Готовлю таблицу предметов для пустых слотов…",
            "Preparing the item table for empty slots…"
        ));
        let publish =
            crate::schema_mount::prepare(&plan.dota_exe, &data.table, &layout.0, &layout.1)
                .map_err(|e| {
                    crate::trf!(
                "Ошибка подготовки таблицы предметов (dota_local_pack): {e} — запуск отменён",
                "Failed to prepare item table (dota_local_pack): {e} — launch cancelled"
            )
                })?;
        prepare_dota_for_apply(plan, was_running, step, effects)?;
        publish().map_err(|e| {
            crate::trf!(
                "Ошибка применения таблицы предметов (dota_local_pack): {e} — запуск отменён",
                "Failed to apply item table (dota_local_pack): {e} — launch cancelled"
            )
        })?;
    } else {
        prepare_dota_for_apply(plan, was_running, step, effects)?;
    }
    let mut result = run_in_memory(
        MemoryRun {
            plan,
            reqs: &build.reqs,
            glows: &build.glow_lines,
            hero_of: &build.hero_of,
            empty_slots: build.empty_slots,
            weather: build.weather,
            river: build.river,
            no_combine: build.no_combine,
            skipped: build.skipped,
            mem_errors: build.mem_errors,
            was_running,
            dll_bytes: preflight_dll.as_deref(),
        },
        step,
        effects,
    );
    if let (Ok(msg), Some((data, layout))) = (&mut result, build.deferred_schema) {
        step(crate::tr!(
            "Записываю таблицу предметов для пустых слотов…",
            "Writing the item table for empty slots…"
        ));
        if let Err(e) =
            crate::schema_mount::apply(&plan.dota_exe, &data.table, &layout.0, &layout.1)
        {
            crate::picks::trace(&format!("  deferred schema_mount::apply failed: {e}"));
            if crate::schema_mount::is_mounted(&plan.dota_exe) {
                return Err(crate::trf!(
                    "Не удалось обновить таблицу предметов (dota_local_pack): {e}",
                    "Failed to refresh the item table (dota_local_pack): {e}"
                ));
            }
            msg.push_str(&crate::trf!(
                " (таблица пустых слотов: {e})",
                " (empty-slot table: {e})"
            ));
        }
    }
    result
}

struct MemoryRun<'a> {
    plan: &'a Plan,
    reqs: &'a [crate::extract::Req],
    glows: &'a [String],
    hero_of: &'a std::collections::HashMap<String, Vec<String>>,
    empty_slots: usize,
    weather: Option<u32>,
    river: Option<u32>,
    no_combine: bool,
    skipped: Vec<crate::extract::Skip>,
    mem_errors: Vec<crate::extract::Skip>,
    was_running: bool,
    dll_bytes: Option<&'a [u8]>,
}

/// Memory mode: the overrides become changer.dll's table instead of files.
/// A running Dota gets the new table without a restart; otherwise Dota is
/// started with the DLL.
fn run_in_memory(
    run: MemoryRun<'_>,
    step: &dyn Fn(&str),
    effects: &mut JobEffects,
) -> Result<String, String> {
    let MemoryRun {
        plan,
        reqs,
        glows,
        hero_of,
        empty_slots,
        weather,
        river,
        no_combine,
        skipped,
        mem_errors,
        was_running,
        dll_bytes,
    } = run;
    step(crate::tr!(
        "Записываю таблицу подмен…",
        "Writing the swap table…"
    ));
    // the weather/river for the running game too (the DLL sets cl_weather / dota_river_type)
    let mut lines = glows.to_vec();
    lines.push(format!("applied|{}", plan.apply_tick));
    lines.push(format!("weather|{}", weather.unwrap_or(0)));
    lines.push(format!("river|{}", river.unwrap_or(0)));
    // a persona's swaps are for a match: in the menu the game shows it as worn
    let personas: std::collections::HashSet<String> = plan
        .hero_items
        .iter()
        .filter(|h| h.slot == "persona_selector")
        .map(|h| h.item.name.clone())
        .collect();
    let rules = crate::inject::write_config(reqs, &lines, hero_of, &personas, &plan.menu_only)?;
    crate::picks::trace("  swap table written");
    let mut mem_skipped: Vec<crate::extract::Skip> = Vec::new();
    if !plan.install.files.is_empty() {
        mem_skipped.push(crate::extract::Skip::new(
            crate::tr!("Свои файлы", "Own files"),
            crate::tr!(
                "в режиме «в памяти» не применяются",
                "do not apply in memory mode"
            ),
        ));
    }
    let will_launch = !was_running || plan.restart != Restart::No;
    // Files left by the file mode would apply on top of the table.
    // If `config.mod_dir` holds an outdated absolute path outside `game/`, fall back
    // to uninstalling `default_mod_dir` instead of blocking memory-mode launches.
    let uninstall_res = match crate::mount::uninstall(&plan.dota_exe, &plan.install.mod_dir) {
        Ok(msg) => Ok(msg),
        Err(e) => match crate::mount::default_mod_dir(&plan.dota_exe) {
            Some(default_dir) if default_dir != plan.install.mod_dir => {
                crate::mount::uninstall(&plan.dota_exe, &default_dir)
            }
            _ => Err(e),
        },
    };
    if let Err(e) = uninstall_res {
        if will_launch {
            return Err(crate::trf!(
                "Не удалось убрать файловые оверрайды: {e} — запуск отменён",
                "Failed to remove file overrides: {e} — launch cancelled"
            ));
        }
        mem_skipped.push(crate::extract::Skip::new(
            crate::tr!("Файловые оверрайды", "File overrides"),
            e,
        ));
    } else {
        effects.mount = Some((plan.dota_exe.clone(), Default::default()));
    }
    if let Err(e) = crate::lang_pak::remove_all_owned(&plan.dota_exe) {
        if will_launch {
            return Err(crate::trf!(
                "Не удалось убрать языковой пак: {e} — запуск отменён",
                "Failed to remove language pak: {e} — launch cancelled"
            ));
        }
        mem_skipped.push(crate::extract::Skip::new(
            crate::tr!("Языковой пак", "Language pak"),
            e,
        ));
    }

    if let Some(game_dir) = vpk::game_dir_from_exe(&plan.dota_exe) {
        // the DLL shows the emblem on your hero: the selection ring stays the game's own;
        // weather & river vial are toggled by type; old dota_combine_models lines are cleared.
        let _ = no_combine;
        if let Err(e) = crate::autoexec::apply_checked(&game_dir, false, weather, river, false) {
            if will_launch {
                return Err(crate::trf!(
                    "Ошибка записи autoexec.cfg: {e} — запуск отменён",
                    "Failed to write autoexec.cfg: {e} — launch cancelled"
                ));
            }
            effects.warnings.push(e);
        }
        if let Err(e) = gsi::install_cfg(&game_dir) {
            if will_launch {
                return Err(crate::trf!(
                    "Ошибка установки конфига GSI: {e} — запуск отменён",
                    "Failed to install GSI config: {e} — launch cancelled"
                ));
            }
            effects.warnings.push(e);
        }
    }

    let _ = rules;
    for s in &skipped {
        crate::picks::trace(&format!(
            "  skipped in memory mode: {} ({})",
            s.name, s.reason
        ));
    }
    mem_skipped.extend(mem_errors);
    let note = skipped_note(&mem_skipped);
    if was_running && plan.restart == Restart::No {
        step(crate::tr!(
            "Передаю пресет в запущенную Dota…",
            "Passing the preset to the running Dota…"
        ));
        crate::inject::apply_to_running()?;
        let mut msg = String::from(crate::tr!("Пресет применён", "Preset applied"));
        if empty_slots > 0 {
            msg.push_str(&crate::trf!(
                ", предметы для пустых слотов ({empty_slots}) появятся после перезапуска Dota",
                ", items for empty slots ({empty_slots}) appear after Dota restarts"
            ));
        }
        if let Some(note) = note {
            msg.push_str(&note);
        }
        return Ok(msg);
    }
    crate::schema_mount::remember_loaded(&plan.dota_exe);
    let owned_bytes;
    let dll_slice = match dll_bytes {
        Some(b) => b,
        None => {
            owned_bytes = crate::inject::preflight_dll()?;
            &owned_bytes
        }
    };
    if let Err(e) = crate::inject::launch_and_inject(
        &plan.dota_exe,
        &gsi::with_launch_flag(&plan.launch_args),
        dll_slice,
        step,
    ) {
        let state = crate::dota::steam_update_state(&plan.dota_exe);
        if state != crate::dota::SteamUpdateState::Ready {
            effects.blocked_update = Some(state);
            effects.suggest_open_steam = true;
        }
        return Err(e);
    }
    effects.launched = true;
    let mut msg = String::from(crate::tr!(
        "Dota 2 успешно запущена",
        "Dota 2 launched successfully"
    ));
    if let Some(note) = note {
        msg.push_str(&note);
    }
    Ok(msg)
}
