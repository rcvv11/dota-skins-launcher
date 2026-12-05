

use std::time::{Duration, Instant, SystemTime};

use eframe::egui;

use crate::apply::Install;
use crate::catalog::{Catalog, Skin};
use crate::config::{self, Config, Profile};
use crate::{job, win};

pub fn start(ctx: egui::Context) {
    std::thread::Builder::new()
        .name("ingame-picks".into())
        .spawn(move || run(ctx))
        .ok();
}

fn run(ctx: egui::Context) {
    let assets = config::assets_dir();
    let mut catalog = Catalog::load(&assets).unwrap_or_default();
    catalog.merge_custom(&config::load_custom_files());

    // names of items and sets as Dota shows them (built in the background: ~1 s)
    let names: std::sync::Arc<std::sync::OnceLock<crate::sets::NameIndex>> = Default::default();
    {
        let names = names.clone();
        let dota = config::load_config().dota_path;
        std::thread::spawn(move || {
            if let Some(dir) = crate::vpk::game_dir_from_exe(&dota) {
                if let Ok(index) = crate::sets::NameIndex::load(&dir) {
                    let _ = names.set(index);
                }
            }
        });
    }
    // the game's item table, parsed in advance: the first pick is fast too
    crate::gamedata::warm_up(config::load_config().dota_path);
    // Warm only the active preset. Scanning the entire catalog competes with
    // actual equips for disk/CPU and can keep CLI processes busy for minutes.
    let cfg = config::load_config();
    if let Some(cli) = crate::preview::find_cli(&cfg.vrf_cli_path) {
        let profiles = config::load_profiles();
        let index = cfg.active_profile.min(profiles.len().saturating_sub(1));
        if let Some(profile) = profiles.get(index) {
            let selected: Vec<&Skin> = catalog.skins.iter().filter(|s| profile.skins.contains(&s.id)).collect();
            if !selected.is_empty() {
                crate::glow::warm_up(cfg.dota_path, cli, crate::visuals::hero_items(&selected));
            }
        }
    }
    let mut enabled = config::load_config().memory_swap;
    let mut slow_check = Instant::now();
    let mut equips_mtime: Option<SystemTime> = None;
    let equips_path = crate::picks::equips_path();
    let mut watcher = equips_path.parent().and_then(|dir| {
        let _ = std::fs::create_dir_all(dir);
        win::DirWatcher::new(dir)
    });
    // presses made before the launcher started are not replayed
    let mut handled = crate::picks::latest_equip().map_or(0, |p| p.tick);

    loop {
        if slow_check.elapsed() >= Duration::from_secs(2) {
            slow_check = Instant::now();
            enabled = config::load_config().memory_swap;
        }

        let mtime = std::fs::metadata(&equips_path).and_then(|m| m.modified()).ok();
        if mtime != equips_mtime {
            equips_mtime = mtime;
            // every press since last time, in order: while one was being applied,
            // more may have come; their items are put on in one apply
            let mut picks: Vec<(Vec<String>, Option<u32>)> = Vec::new();
            let mut picks_tick = 0;
            for press in crate::picks::presses_after(handled) {
                handled = press.tick;
                crate::picks::trace(&format!("press {} seen ({} ms after it)", press.tick, crate::picks::now_ms().saturating_sub(press.tick)));
                if !enabled {
                    continue;
                }
                // a prismatic gem picked on Dota's item page: «@gem», the colour's name
                // («-»: the item's own gem again), the item's names on the page
                if press.labels.first().map(String::as_str) == Some("@gem") {
                    if !picks.is_empty() {
                        let _ = wear(&ctx, &std::mem::take(&mut picks), picks_tick);
                    }
                    let color = press.labels.get(1).filter(|c| c.as_str() != "-").cloned().unwrap_or_default();
                    let names_on_page: Vec<String> = press.labels.iter().skip(2).cloned().collect();
                    // the item of that exact name, else as a press names it (a localized name)
                    let item = names_on_page
                        .iter()
                        .find_map(|n| catalog.skins.iter().find(|s| s.name.eq_ignore_ascii_case(n.trim())))
                        .or_else(|| {
                            let at = crate::picks::Press { tick: press.tick, def: press.def, labels: names_on_page.clone() };
                            crate::picks::items_at(&catalog, &at, names.get()).into_iter().next()
                        })
                        .map(|s| s.id.clone());
                    crate::picks::trace(&format!(
                        "  gem {} for {}",
                        if color.is_empty() { "-" } else { &color },
                        item.as_deref().unwrap_or("an unknown item")
                    ));
                    if let Some(id) = item {
                        let _ = set_gem(&ctx, &id, &color);
                    }
                    continue;
                }
                // Dota's persona switch: «@persona», hero name, «on» or «off» (none: the
                // other look than the preset's)
                if press.labels.first().map(String::as_str) == Some("@persona") {
                    if !picks.is_empty() {
                        let _ = wear(&ctx, &std::mem::take(&mut picks), picks_tick);
                    }
                    let hero = press.labels.get(1).cloned().unwrap_or_default();
                    let want = match press.labels.get(2).map(|s| s.trim()) {
                        Some("on") => Some(true),
                        Some("off") => Some(false),
                        _ => None,
                    };
                    crate::picks::trace(&format!("  persona {} for {hero}", match want { Some(true) => "on", Some(false) => "off", None => "switched" }));
                    let _ = set_persona(&ctx, &hero, want);
                    continue;
                }
                let ids: Vec<String> = crate::picks::items_at(&catalog, &press, names.get()).iter().map(|s| s.id.clone()).collect();
                crate::picks::trace(&format!("  items: {}", ids.join(", ")));
                if !ids.is_empty() {
                    // the style picked with the arrows on Dota's item card («2 / 2»)
                    let style = crate::styles::from_labels(&press.labels);
                    crate::quick_equip::request(&catalog, &ids, style, press.tick);
                    picks.push((ids, style));
                    picks_tick = press.tick;
                } else if let Some((npc, slot)) = default_item_slot(press.def).or_else(|| default_named(&press.labels, names.get())) {
                    // a slot's default item («Razor's Weapon»): the preset's item there out
                    if !picks.is_empty() {
                        let _ = wear(&ctx, &std::mem::take(&mut picks), picks_tick);
                    }
                    crate::picks::trace(&format!("  default item {} of {npc}: «{slot}» back to it", press.def));
                    let _ = unwear_slot(&ctx, &npc, &slot, press.tick);
                }
            }
            if !picks.is_empty() {
                // blocks until applied; presses meanwhile are taken next time
                let _ = wear(&ctx, &picks, picks_tick);
            }
        }

        if let Some(w) = &watcher {
            if w.wait(2000) {
                // Brief settle so temp-file write + rename finishes before reading.
                std::thread::sleep(Duration::from_millis(5));
            }
        } else {
            std::thread::sleep(Duration::from_millis(100));
            if let Some(dir) = equips_path.parent() {
                watcher = win::DirWatcher::new(dir);
            }
        }
    }
}

/// The hero (npc name) and slot of a default item by its definition index (None: not one,
/// or the game's table could not be read).
fn default_item_slot(def: u32) -> Option<(String, String)> {
    if def == 0 {
        return None;
    }
    let dir = crate::vpk::game_dir_from_exe(&config::load_config().dota_path)?;
    let data = crate::gamedata::load(&dir).ok()?;
    crate::schema::default_item_slot(data.table, def)
}

/// The hero (npc name) and slot of the default item a press names: its hero from the
/// press's «@hero=<name>» label (the page's hero), the item by its name on the card (the
/// localized names of default items are shared by many heroes).
fn default_named(labels: &[String], names: Option<&crate::sets::NameIndex>) -> Option<(String, String)> {
    let names = names?;
    let hero = labels.iter().find_map(|l| l.strip_prefix("@hero="))?;
    let dir = crate::vpk::game_dir_from_exe(&config::load_config().dota_path)?;
    let data = crate::gamedata::load(&dir).ok()?;
    let npc = data.npcs.get(&crate::schema::norm(hero))?.to_ascii_lowercase();
    let slot = names.default_slot(&npc, labels)?;
    Some((npc, slot))
}

/// Takes the active preset's items of a hero's slot out (Dota's own default item in it
/// again) and applies the preset. Ok(whether any was taken out).
pub fn unwear_slot(ctx: &egui::Context, npc: &str, slot: &str, apply_tick: u64) -> Result<bool, ()> {
    let cfg = config::load_config();
    if !cfg.memory_swap {
        return Err(());
    }
    let assets = config::assets_dir();
    let mut catalog = Catalog::load(&assets).unwrap_or_default();
    catalog.merge_custom(&config::load_custom_files());
    let dir = crate::vpk::game_dir_from_exe(&cfg.dota_path).ok_or(())?;
    let data = crate::gamedata::load(&dir).map_err(|_| ())?;
    let of_slot = |s: &Skin| {
        s.slot.eq_ignore_ascii_case(slot)
            && s.hero_names().iter().any(|h| data.npcs.get(&crate::schema::norm(h)).is_some_and(|n| n.eq_ignore_ascii_case(npc)))
    };
    let mut profiles = config::load_profiles();
    let index = cfg.active_profile.min(profiles.len().saturating_sub(1));
    let profile = profiles.get_mut(index).ok_or(())?;
    let before = profile.skins.len();
    profile.skins.retain(|id| !catalog.skins.iter().any(|s| &s.id == id && of_slot(s)));
    if profile.skins.len() == before {
        return Ok(false);
    }
    crate::quick_equip::request_default(data, npc, slot, apply_tick);
    let mut plan = plan_for(&cfg, &catalog, &assets, profile);
    plan.apply_tick = apply_tick;
    config::save_profiles(&profiles).map_err(|_| ())?;
    let rx = job::spawn(plan, ctx.clone());
    let ok = rx.iter().find_map(|m| match m {
        job::Msg::Done(r) => Some(r.is_ok()),
        job::Msg::Step(_) => None,
    });
    ctx.request_repaint();
    if ok == Some(true) { Ok(true) } else { Err(()) }
}

/// Hero name as Dota shows it ("ANTI-MAGE") compared with the catalog's.
fn same_hero(a: &str, b: &str) -> bool {
    let n = |s: &str| s.chars().filter(|c| c.is_alphanumeric()).collect::<String>().to_lowercase();
    !a.trim().is_empty() && n(a) == n(b)
}

/// Puts the hero's persona into the active preset (`want` true) or takes it out (back
/// to the classic look; `None`: whichever the preset does not have), and applies the
/// preset. Ok(whether the persona is worn now).
pub fn set_persona(ctx: &egui::Context, hero: &str, want: Option<bool>) -> Result<bool, ()> {
    let cfg = config::load_config();
    if !cfg.memory_swap {
        return Err(());
    }
    let assets = config::assets_dir();
    let mut catalog = Catalog::load(&assets).unwrap_or_default();
    catalog.merge_custom(&config::load_custom_files());
    let personas: Vec<&Skin> = catalog
        .skins
        .iter()
        .filter(|s| s.slot == "persona_selector" && s.hero_names().iter().any(|h| same_hero(h, hero)))
        .collect();
    let Some(first) = personas.first() else { return Err(()) };
    let mut profiles = config::load_profiles();
    let index = cfg.active_profile.min(profiles.len().saturating_sub(1));
    let profile = profiles.get_mut(index).ok_or(())?;
    let worn = profile.skins.iter().any(|id| personas.iter().any(|p| &p.id == id));
    let on = want.unwrap_or(!worn);
    if on == worn {
        return Ok(worn);
    }
    if worn {
        profile.skins.retain(|id| !personas.iter().any(|p| &p.id == id));
    } else {
        crate::picks::wear(profile, &catalog, &[*first]);
    }
    let plan = plan_for(&cfg, &catalog, &assets, profile);
    config::save_profiles(&profiles).map_err(|_| ())?;
    let rx = job::spawn(plan, ctx.clone());
    let ok = rx.iter().find_map(|m| match m {
        job::Msg::Done(r) => Some(r.is_ok()),
        job::Msg::Step(_) => None,
    });
    ctx.request_repaint();
    if ok == Some(true) { Ok(on) } else { Err(()) }
}

/// Gives the item (catalog id) the prismatic gem `color` in the active preset (an
/// empty name: its own gem again) and applies the preset.
pub fn set_gem(ctx: &egui::Context, id: &str, color: &str) -> Result<(), ()> {
    let cfg = config::load_config();
    if !cfg.memory_swap {
        return Err(());
    }
    let assets = config::assets_dir();
    let mut catalog = Catalog::load(&assets).unwrap_or_default();
    catalog.merge_custom(&config::load_custom_files());
    let mut profiles = config::load_profiles();
    let index = cfg.active_profile.min(profiles.len().saturating_sub(1));
    let profile = profiles.get_mut(index).ok_or(())?;
    if color.trim().is_empty() {
        profile.gems.remove(id);
    } else {
        profile.gems.insert(id.to_string(), color.trim().to_string());
    }
    let plan = plan_for(&cfg, &catalog, &assets, profile);
    config::save_profiles(&profiles).map_err(|_| ())?;
    let rx = job::spawn(plan, ctx.clone());
    let ok = rx.iter().find_map(|m| match m {
        job::Msg::Done(r) => Some(r.is_ok()),
        job::Msg::Step(_) => None,
    });
    ctx.request_repaint();
    if ok == Some(true) { Ok(()) } else { Err(()) }
}

/// Install plan for a preset, as the launcher's «Apply» builds it.
fn plan_for(config: &Config, catalog: &Catalog, assets: &std::path::Path, profile: &Profile) -> job::Plan {
    let all: Vec<&Skin> = catalog.skins.iter().filter(|s| profile.skins.contains(&s.id)).collect();
    // as the heroes look (a hero whose persona the preset has: its persona's items); its
    // classic items' swaps stay for the menu's classic look
    let chosen = crate::catalog::worn(all.clone());
    let menu_only = crate::catalog::menu_only(&all, &chosen);
    // the items the account wears: their files take the preset's too
    let owned = crate::vpk::game_dir_from_exe(&config.dota_path).map(|d| crate::owned::equipped(&d)).unwrap_or_default();
    let (overrides, schema_picks, unsupported) = crate::extract::plan(&all, catalog, &config.override_targets, &owned);
    let mut general = crate::visuals::general_items(&chosen);
    let mut hero_items = crate::visuals::hero_items(&chosen);
    crate::visuals::with_siblings(&mut hero_items, catalog, &owned);
    crate::visuals::with_styles(&mut general, &mut hero_items, &profile.styles);
    job::Plan {
        apply_tick: 0,
        install: Install::new(&chosen, assets, config::resolve_mod_dir(config), config.pack_vpk),
        overrides,
        schema_picks,
        unsupported,
        general,
        hero_items,
        vrf_cli: crate::preview::find_cli(&config.vrf_cli_path),
        emblem: crate::emblem::from_preset(&chosen),
        dota_exe: config.dota_path.clone(),
        launch_args: config.launch_args.clone(),
        restart: false,
        memory_swap: config.memory_swap,
        owned,
        gems: crate::gems::chosen(catalog, &profile.gems),
        menu_only,
        ability_effects: crate::ability_fx::chosen(catalog, &profile.ability_effects, &profile.styles),
    }
}

/// Puts items into the active preset and applies it in memory, blocking until
/// done. Ok(false) = already worn.
pub fn wear(ctx: &egui::Context, picks: &[(Vec<String>, Option<u32>)], apply_tick: u64) -> Result<bool, ()> {
    let cfg = config::load_config();
    if !cfg.memory_swap {
        return Err(());
    }
    let assets = config::assets_dir();
    let mut catalog = Catalog::load(&assets).unwrap_or_default();
    catalog.merge_custom(&config::load_custom_files());
    let mut profiles = config::load_profiles();
    let index = cfg.active_profile.min(profiles.len().saturating_sub(1));
    let profile = profiles.get_mut(index).ok_or(())?;
    let mut changed = false;
    // in the order pressed: a later pick of the same slot wins
    for (ids, style) in picks {
        let items: Vec<&Skin> = catalog.skins.iter().filter(|s| ids.contains(&s.id)).collect();
        if items.is_empty() {
            continue;
        }
        changed |= crate::picks::wear(profile, &catalog, &items);
        if let Some(style) = *style {
            let before = profile.styles.clone();
            let worn: Vec<String> =
                catalog.skins.iter().filter(|s| profile.skins.contains(&s.id)).map(|s| s.name.clone()).collect();
            for item in &items {
                // only items that have styles: a set's name row picks all its pieces
                if !crate::styles::of(&item.name).is_empty() {
                    crate::styles::set(&mut profile.styles, &item.name, style, &worn);
                }
            }
            changed |= profile.styles != before;
        }
    }
    if !changed {
        return Ok(false);
    }
    let mut plan = plan_for(&cfg, &catalog, &assets, profile);
    plan.apply_tick = apply_tick;
    config::save_profiles(&profiles).map_err(|_| ())?;
    let start = std::time::Instant::now();
    crate::picks::trace("apply: preset saved, job started");
    let rx = job::spawn(plan, ctx.clone());
    let ok = rx.iter().find_map(|m| match m {
        job::Msg::Done(r) => {
            crate::picks::trace(&format!("apply: done in {} ms: {}", start.elapsed().as_millis(), match &r { Ok(s) | Err(s) => s }));
            Some(r.is_ok())
        }
        job::Msg::Step(s) => {
            crate::picks::trace(&format!("  {} ms  {s}", start.elapsed().as_millis()));
            None
        }
    });
    ctx.request_repaint();
    if ok == Some(true) { Ok(true) } else { Err(()) }
}

/// The hotkey companion of older versions is gone: drop its Windows autostart
/// entry and close a copy that is still running.
pub fn remove_legacy_companion() {
    const RUN_KEY: &str = r"Software\Microsoft\Windows\CurrentVersion\Run";
    if win::read_hkcu_string(RUN_KEY, "DotaSkinsCompanion").is_some() {
        let _ = win::write_hkcu_string(RUN_KEY, "DotaSkinsCompanion", None);
    }
    if let Some(hwnd) = win::find_window("Dota Skins — пресеты") {
        win::terminate_window_process(hwnd);
    }
}
