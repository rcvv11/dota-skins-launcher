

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
    {
        let profiles = config::load_profiles();
        let index = cfg.active_profile.min(profiles.len().saturating_sub(1));
        if let Some(profile) = profiles.get(index) {
            let selected: Vec<&Skin> = catalog.skins.iter().filter(|s| profile.skins.contains(&s.id)).collect();
            if !selected.is_empty() {
                crate::glow::warm_up(cfg.dota_path, crate::visuals::hero_items(&selected));
            }
        }
    }
    let mut enabled = config::load_config().memory_swap;
    let mut slow_check = Instant::now();
    let catalog_path = assets.join("catalog.json");
    let mut catalog_mtime = std::fs::metadata(&catalog_path).and_then(|m| m.modified()).ok();
    let mut equips_mtime: Option<SystemTime> = None;
    let equips_path = crate::picks::equips_path();
    let mut watcher = equips_path.parent().and_then(|dir| {
        let _ = std::fs::create_dir_all(dir);
        win::DirWatcher::new(dir)
    });
    // presses made before the launcher started are not replayed
    let mut handled = crate::picks::latest_equip().map_or(0, |p| p.tick);
    let mut woke = false;

    loop {
        if slow_check.elapsed() >= Duration::from_secs(2) {
            slow_check = Instant::now();
            enabled = config::load_config().memory_swap;
            let cur_cat = std::fs::metadata(&catalog_path).and_then(|m| m.modified()).ok();
            if cur_cat != catalog_mtime {
                catalog_mtime = cur_cat;
                if let Ok(fresh) = Catalog::load(&assets) {
                    catalog = fresh;
                    catalog.merge_custom(&config::load_custom_files());
                }
            }
        }
        if handled > crate::picks::now_ms().saturating_add(5_000) {
            handled = 0;
        }

        let mtime = std::fs::metadata(&equips_path).and_then(|m| m.modified()).ok();
        if woke || mtime != equips_mtime {
            woke = false;
            equips_mtime = mtime;
            // every press since last time, in order: while one was being applied,
            // more may have come; their items are put on in one apply
            let mut picks: Vec<(Vec<String>, Option<u32>, bool)> = Vec::new();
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
                // an ethereal gem picked on Dota's item page: «@eth», effect id («-»: remove),
                // the item's names on the page
                if press.labels.first().map(String::as_str) == Some("@eth") {
                    if !picks.is_empty() {
                        let _ = wear(&ctx, &std::mem::take(&mut picks), picks_tick);
                    }
                    let effect = press
                        .labels
                        .get(1)
                        .filter(|s| s.as_str() != "-")
                        .and_then(|s| s.trim().parse::<u32>().ok());
                    let names_on_page: Vec<String> = press.labels.iter().skip(2).cloned().collect();
                    let item = names_on_page
                        .iter()
                        .find_map(|n| catalog.skins.iter().find(|s| s.name.eq_ignore_ascii_case(n.trim())))
                        .or_else(|| {
                            let at = crate::picks::Press { tick: press.tick, def: press.def, labels: names_on_page.clone() };
                            crate::picks::items_at(&catalog, &at, names.get()).into_iter().next()
                        })
                        .map(|s| s.id.clone());
                    crate::picks::trace(&format!(
                        "  ethereal {} for {}",
                        effect.map_or_else(|| "-".into(), |e| e.to_string()),
                        item.as_deref().unwrap_or("an unknown item")
                    ));
                    if let Some(id) = item {
                        let _ = set_ethereal(&ctx, &id, effect);
                    }
                    continue;
                }
                // an ethereal gem tint picked on Dota's item page: «@ethcol», colour name
                // («-»: default colour), the item's names on the page
                if press.labels.first().map(String::as_str) == Some("@ethcol") {
                    if !picks.is_empty() {
                        let _ = wear(&ctx, &std::mem::take(&mut picks), picks_tick);
                    }
                    let color = press
                        .labels
                        .get(1)
                        .filter(|s| s.as_str() != "-")
                        .map(|s| s.trim().to_string())
                        .filter(|s| !s.is_empty());
                    let names_on_page: Vec<String> = press.labels.iter().skip(2).cloned().collect();
                    let item = names_on_page
                        .iter()
                        .find_map(|n| catalog.skins.iter().find(|s| s.name.eq_ignore_ascii_case(n.trim())))
                        .or_else(|| {
                            let at = crate::picks::Press { tick: press.tick, def: press.def, labels: names_on_page.clone() };
                            crate::picks::items_at(&catalog, &at, names.get()).into_iter().next()
                        })
                        .map(|s| s.id.clone());
                    crate::picks::trace(&format!(
                        "  ethereal color {} for {}",
                        color.as_deref().unwrap_or("-"),
                        item.as_deref().unwrap_or("an unknown item")
                    ));
                    if let Some(id) = item {
                        let _ = set_ethereal_color(&ctx, &id, color);
                    }
                    continue;
                }
                // a kinetic gem action on Dota's item page: «@kin», op («+id», «-id», «old:new», «-»),
                // hero npc, the item's names on the page
                if press.labels.first().map(String::as_str) == Some("@kin") {
                    if !picks.is_empty() {
                        let _ = wear(&ctx, &std::mem::take(&mut picks), picks_tick);
                    }
                    let op = press.labels.get(1).map(|s| s.trim()).unwrap_or("");
                    let npc = press.labels.get(2).map(|s| s.trim().to_ascii_lowercase()).unwrap_or_default();
                    let names_on_page: Vec<String> = press.labels.iter().skip(3).cloned().collect();
                    let item = names_on_page
                        .iter()
                        .find_map(|n| catalog.skins.iter().find(|s| s.name.eq_ignore_ascii_case(n.trim())))
                        .or_else(|| {
                            let at = crate::picks::Press { tick: press.tick, def: press.def, labels: names_on_page.clone() };
                            crate::picks::items_at(&catalog, &at, names.get()).into_iter().next()
                        })
                        .map(|s| s.id.clone());
                    crate::picks::trace(&format!(
                        "  kinetic {op} ({npc}) for {}",
                        item.as_deref().unwrap_or("hero")
                    ));
                    let _ = set_kinetic(&ctx, item.as_deref(), &npc, op);
                    continue;
                }
                // unequip from Dota's item details page: «@unequip», the item's names on the page
                if press.labels.first().map(String::as_str) == Some("@unequip") {
                    if !picks.is_empty() {
                        let _ = wear(&ctx, &std::mem::take(&mut picks), picks_tick);
                    }
                    let names_on_page: Vec<String> = press.labels.iter().skip(1).cloned().collect();
                    let at = crate::picks::Press { tick: press.tick, def: press.def, labels: names_on_page.clone() };
                    let mut ids: Vec<String> = crate::picks::items_at(&catalog, &at, names.get())
                        .into_iter()
                        .map(|s| s.id.clone())
                        .collect();
                    if ids.is_empty() {
                        if let Some(s) = names_on_page
                            .iter()
                            .find_map(|n| catalog.skins.iter().find(|s| s.name.eq_ignore_ascii_case(n.trim())))
                        {
                            ids.push(s.id.clone());
                        }
                    }
                    crate::picks::trace(&format!("  unequip {}", ids.join(", ")));
                    if !ids.is_empty() {
                        let _ = unequip_items(&ctx, &ids, press.tick);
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
                let persona_pick = press.labels.iter().any(|l| l == "@persona=1");
                crate::picks::trace(&format!("  items{}: {}", if persona_pick { " (persona)" } else { "" }, ids.join(", ")));
                if !ids.is_empty() {
                    // the style picked with the arrows on Dota's item card («2 / 2»)
                    let style = crate::styles::from_labels(&press.labels);
                    crate::quick_equip::request(&catalog, &ids, style, persona_pick, press.tick);
                    picks.push((ids, style, persona_pick));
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
                woke = true;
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
    let before_persona = profile.persona_items.len();
    profile.skins.retain(|id| !catalog.skins.iter().any(|s| &s.id == id && of_slot(s)));
    profile.persona_items.retain(|key, _| {
        let Some((h, s)) = key.rsplit_once('|') else { return true };
        !(s.eq_ignore_ascii_case(slot)
            && data.npcs.get(&crate::schema::norm(h)).is_some_and(|n| n.eq_ignore_ascii_case(npc)))
    });
    if profile.skins.len() == before && profile.persona_items.len() == before_persona {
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

/// Gives the item (catalog id) the ethereal gem `effect` in the active preset (`None`: remove)
/// and applies the preset.
pub fn set_ethereal(ctx: &egui::Context, id: &str, effect: Option<u32>) -> Result<(), ()> {
    let cfg = config::load_config();
    if !cfg.memory_swap {
        return Err(());
    }
    let assets = config::assets_dir();
    let mut catalog = Catalog::load(&assets).unwrap_or_default();
    catalog.merge_custom(&config::load_custom_files());
    let gamedata = crate::vpk::game_dir_from_exe(&cfg.dota_path).and_then(|d| crate::gamedata::load(&d).ok());
    let mut profiles = config::load_profiles();
    let index = cfg.active_profile.min(profiles.len().saturating_sub(1));
    let profile = profiles.get_mut(index).ok_or(())?;
    let skin = catalog.skins.iter().find(|s| s.id == id);
    match effect {
        Some(eff_id) => {
            let prev_color = profile
                .ethereal_gems
                .get(id)
                .or_else(|| skin.and_then(|s| profile.ethereal_gems.get(&s.name)))
                .and_then(|p| p.color.clone());
            let target = if skin.is_some_and(|s| crate::schema::wearable_slot(&s.slot) && s.model.is_some()) {
                config::EtherealTarget::Item
            } else {
                config::EtherealTarget::Hero
            };
            let keep_color = gamedata
                .and_then(|gd| gd.ethereal_gems.iter().find(|e| e.id == eff_id))
                .is_some_and(|e| e.colorable);
            if let Some(s) = skin {
                profile.ethereal_gems.remove(&s.name);
                if !profile.skins.contains(&s.id) {
                    crate::picks::wear(profile, &catalog, &[s]);
                }
            }
            profile.ethereal_gems.insert(
                id.to_string(),
                config::EtherealPick {
                    effect: eff_id,
                    color: if keep_color { prev_color } else { None },
                    target,
                },
            );
        }
        None => {
            profile.ethereal_gems.remove(id);
            if let Some(s) = skin {
                profile.ethereal_gems.remove(&s.name);
            }
        }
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

/// Updates the tint colour of an item's active colourable ethereal gem and applies the preset.
pub fn set_ethereal_color(ctx: &egui::Context, id: &str, color: Option<String>) -> Result<(), ()> {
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
    let skin_name = catalog.skins.iter().find(|s| s.id == id).map(|s| s.name.clone());
    let pick = if profile.ethereal_gems.contains_key(id) {
        profile.ethereal_gems.get_mut(id)
    } else if let Some(ref name) = skin_name {
        profile.ethereal_gems.get_mut(name)
    } else {
        None
    };
    let Some(pick) = pick else { return Ok(()) };
    pick.color = color;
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

/// Applies a kinetic gem edit (`+id`, `-id`, `old:new`, or `-`) from Dota's item details page.
pub fn set_kinetic(ctx: &egui::Context, item_id: Option<&str>, npc: &str, op: &str) -> Result<(), ()> {
    let cfg = config::load_config();
    if !cfg.memory_swap {
        return Err(());
    }
    let assets = config::assets_dir();
    let mut catalog = Catalog::load(&assets).unwrap_or_default();
    catalog.merge_custom(&config::load_custom_files());
    let gamedata = crate::vpk::game_dir_from_exe(&cfg.dota_path).and_then(|d| crate::gamedata::load(&d).ok());
    let mut profiles = config::load_profiles();
    let index = cfg.active_profile.min(profiles.len().saturating_sub(1));
    let profile = profiles.get_mut(index).ok_or(())?;
    let skin = item_id.and_then(|id| catalog.skins.iter().find(|s| s.id == id));

    let hero_display = skin
        .and_then(|s| s.hero_names().into_iter().next().map(str::to_string))
        .or_else(|| {
            gamedata
                .and_then(|gd| {
                    catalog.skins.iter().find_map(|s| {
                        s.hero_names().into_iter().find(|h| {
                            gd.npcs
                                .get(&crate::schema::norm(h))
                                .is_some_and(|n| n.eq_ignore_ascii_case(npc))
                        })
                    })
                })
                .map(str::to_string)
        });

    let remove_id = |profile: &mut Profile, kid: u32| {
        profile.kinetic_gems.retain(|k, list| {
            let matches_hero = if let Some((h, _)) = crate::gems::parse_hero_key(k) {
                hero_display
                    .as_deref()
                    .is_some_and(|hd| crate::schema::norm(h) == crate::schema::norm(hd))
            } else {
                catalog.skins.iter().any(|s| {
                    (&s.id == k || &s.name == k)
                        && hero_display
                            .as_deref()
                            .is_some_and(|hd| s.fits_hero(hd))
                })
            };
            if matches_hero {
                list.retain(|&x| x != kid);
            }
            !list.is_empty()
        });
    };

    let add_id = |profile: &mut Profile, kid: u32| {
        if let Some(s) = skin {
            if !profile.skins.contains(&s.id) {
                crate::picks::wear(profile, &catalog, &[s]);
            }
            let list = profile.kinetic_gems.entry(s.id.clone()).or_default();
            if !list.contains(&kid) {
                list.push(kid);
            }
        } else if let Some(ref hd) = hero_display {
            let list = profile.kinetic_gems.entry(format!("hero:{hd}")).or_default();
            if !list.contains(&kid) {
                list.push(kid);
            }
        }
    };

    if op == "-" {
        if let Some(ref hd) = hero_display {
            profile.kinetic_gems.retain(|k, _| {
                if let Some((h, _)) = crate::gems::parse_hero_key(k) {
                    crate::schema::norm(h) != crate::schema::norm(hd)
                } else {
                    !catalog.skins.iter().any(|s| (&s.id == k || &s.name == k) && s.fits_hero(hd))
                }
            });
        }
    } else if let Some(rest) = op.strip_prefix('+') {
        if let Ok(kid) = rest.parse::<u32>() {
            add_id(profile, kid);
        }
    } else if let Some(rest) = op.strip_prefix('-') {
        if let Ok(kid) = rest.parse::<u32>() {
            remove_id(profile, kid);
        }
    } else if let Some((old_s, new_s)) = op.split_once(':') {
        if let Ok(old_id) = old_s.parse::<u32>() {
            remove_id(profile, old_id);
        }
        if let Ok(new_id) = new_s.parse::<u32>() {
            add_id(profile, new_id);
        }
    } else if let Ok(kid) = op.parse::<u32>() {
        add_id(profile, kid);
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

/// Removes the given catalog item ids from the active preset, restores their default slots,
/// and applies the updated preset live.
pub fn unequip_items(ctx: &egui::Context, ids: &[String], apply_tick: u64) -> Result<bool, ()> {
    let cfg = config::load_config();
    if !cfg.memory_swap {
        return Err(());
    }
    let assets = config::assets_dir();
    let mut catalog = Catalog::load(&assets).unwrap_or_default();
    catalog.merge_custom(&config::load_custom_files());
    let gamedata = crate::vpk::game_dir_from_exe(&cfg.dota_path).and_then(|d| crate::gamedata::load(&d).ok());
    let mut profiles = config::load_profiles();
    let index = cfg.active_profile.min(profiles.len().saturating_sub(1));
    let profile = profiles.get_mut(index).ok_or(())?;

    let before_skins = profile.skins.len();
    let before_persona = profile.persona_items.len();
    let mut restored: Vec<(String, String)> = Vec::new();
    for id in ids {
        if let Some(skin) = catalog.skins.iter().find(|s| &s.id == id) {
            if profile.skins.contains(id) {
                for h in skin.hero_names() {
                    if let Some(npc) = gamedata.and_then(|gd| gd.npcs.get(&crate::schema::norm(h))) {
                        restored.push((npc.clone(), skin.slot.clone()));
                    }
                }
            }
        }
    }
    profile.skins.retain(|id| !ids.contains(id));
    profile.persona_items.retain(|key, id| {
        if ids.contains(id) {
            if let Some((h, s)) = key.rsplit_once('|') {
                if let Some(npc) = gamedata.and_then(|gd| gd.npcs.get(&crate::schema::norm(h))) {
                    restored.push((npc.clone(), s.to_string()));
                }
            }
            false
        } else {
            true
        }
    });
    if profile.skins.len() == before_skins && profile.persona_items.len() == before_persona {
        return Ok(false);
    }
    if let Some(data) = gamedata {
        for (npc, slot) in &restored {
            crate::quick_equip::request_default(data, npc, slot, apply_tick);
        }
    }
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

/// Install plan for a preset, as the launcher's «Apply» builds it.
fn plan_for(config: &Config, catalog: &Catalog, assets: &std::path::Path, profile: &Profile) -> job::Plan {
    let persona_extra = crate::catalog::persona_slot_skins(catalog, &profile.persona_items);
    let mut all: Vec<&Skin> = catalog.skins.iter().filter(|s| profile.skins.contains(&s.id)).collect();
    all.extend(persona_extra.iter());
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

        emblem: crate::emblem::from_preset(&chosen),
        dota_exe: config.dota_path.clone(),
        launch_args: config.launch_args.clone(),
        restart: false,
        memory_swap: config.memory_swap,
        owned,
        gems: crate::gems::chosen(catalog, &profile.gems),
        kinetic_gems: crate::gems::chosen_kinetics(&chosen, &profile.kinetic_gems),
        kinetic_item_gems: crate::gems::chosen_kinetic_items(&chosen, &profile.kinetic_gems),
        ethereal_gems: crate::gems::chosen_ethereals(&chosen, &profile.ethereal_gems),
        menu_only,
        ability_effects: crate::ability_fx::chosen(catalog, &profile.ability_effects, &profile.styles),
    }
}

/// Target `*_persona_1` slot for equipping a regular hero item onto a hero's
/// Automaton/persona via `CanEquipFromSlotType` (or a matching `*_persona_1` slot).
fn matching_persona_slot(data: &crate::gamedata::GameData, hero: &str, item: &Skin) -> Option<String> {
    let npc = data.npcs.get(&crate::schema::norm(hero))?.to_ascii_lowercase();
    for ((n, pslot), rules) in &data.persona_slot_rules {
        if *n == npc && rules.iter().any(|r| r.allows(&item.slot, item.index)) {
            return Some(pslot.clone());
        }
    }
    let candidate = format!("{}_persona_1", item.slot);
    if data
        .persona_all
        .get(&npc)
        .is_some_and(|slots| slots.iter().any(|s| s.eq_ignore_ascii_case(&candidate)))
    {
        return Some(candidate);
    }
    None
}

/// Puts items into the active preset and applies it in memory, blocking until
/// done. Ok(false) = already worn.
pub fn wear(ctx: &egui::Context, picks: &[(Vec<String>, Option<u32>, bool)], apply_tick: u64) -> Result<bool, ()> {
    let cfg = config::load_config();
    if !cfg.memory_swap {
        return Err(());
    }
    let assets = config::assets_dir();
    let mut catalog = Catalog::load(&assets).unwrap_or_default();
    catalog.merge_custom(&config::load_custom_files());
    let gamedata = crate::vpk::game_dir_from_exe(&cfg.dota_path).and_then(|d| crate::gamedata::load(&d).ok());
    let mut profiles = config::load_profiles();
    let index = cfg.active_profile.min(profiles.len().saturating_sub(1));
    let profile = profiles.get_mut(index).ok_or(())?;
    let mut changed = false;
    let prev_bases: Vec<(String, Vec<String>)> = catalog
        .skins
        .iter()
        .filter(|s| s.slot == "hero_base" && profile.skins.contains(&s.id))
        .map(|s| (s.id.clone(), s.hero_names().into_iter().map(str::to_string).collect()))
        .collect();
    // in the order pressed: a later pick of the same slot wins
    for (ids, style, persona) in picks {
        let items: Vec<&Skin> = catalog.skins.iter().filter(|s| ids.contains(&s.id)).collect();
        if items.is_empty() {
            continue;
        }
        let mut regular_items: Vec<&Skin> = Vec::new();
        for item in &items {
            if crate::catalog::is_persona_slot(&item.slot) {
                for h in item.hero_names() {
                    if profile
                        .persona_items
                        .remove(&crate::catalog::persona_item_key(h, &item.slot))
                        .is_some()
                    {
                        changed = true;
                    }
                }
                regular_items.push(item);
                continue;
            }
            if *persona {
                if let Some(data) = gamedata {
                    let mut placed = false;
                    for h in item.hero_names() {
                        if let Some(pslot) = matching_persona_slot(data, h, item) {
                            let before_skins = profile.skins.len();
                            profile.skins.retain(|other_id| {
                                !catalog
                                    .skins
                                    .iter()
                                    .any(|s| s.id == *other_id && s.slot == pslot && s.fits_hero(h))
                            });
                            changed |= profile.skins.len() != before_skins;
                            let key = crate::catalog::persona_item_key(h, &pslot);
                            if profile.persona_items.get(&key).map(String::as_str) != Some(item.id.as_str()) {
                                profile.persona_items.insert(key, item.id.clone());
                                changed = true;
                            }
                            // Ensure the hero's persona is in the preset so worn(), extract, and
                            // changer.dll's persona loadout table apply this item in menu & match.
                            let has_persona = catalog
                                .skins
                                .iter()
                                .any(|s| s.slot == "persona_selector" && s.fits_hero(h) && profile.skins.contains(&s.id));
                            if !has_persona {
                                if let Some(p) = catalog
                                    .skins
                                    .iter()
                                    .find(|s| s.slot == "persona_selector" && s.fits_hero(h))
                                {
                                    changed |= crate::picks::wear(profile, &catalog, &[p]);
                                }
                            }
                            placed = true;
                        }
                    }
                    if placed {
                        continue;
                    }
                }
            }
            regular_items.push(item);
        }
        if !regular_items.is_empty() {
            changed |= crate::picks::wear(profile, &catalog, &regular_items);
        }
        if let Some(style) = *style {
            let before = profile.styles.clone();
            let worn: Vec<String> = catalog
                .skins
                .iter()
                .filter(|s| {
                    profile.skins.contains(&s.id)
                        || profile.persona_items.values().any(|id| id == &s.id)
                })
                .map(|s| s.name.clone())
                .collect();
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
    // If equipping a regular weapon ejected a conflicting `hero_base` (e.g. Drow's
    // Dread Retribution 19090 or LC's Blades of Voth Domosh 5810), immediately send
    // the default `hero_base` to changer.dll so the hero model & animations revert at once.
    if let Some(data) = gamedata {
        for (id, heroes) in &prev_bases {
            if profile.skins.contains(id) {
                continue;
            }
            for hero in heroes {
                let has_new_base = catalog
                    .skins
                    .iter()
                    .any(|s| s.slot == "hero_base" && s.fits_hero(hero) && profile.skins.contains(&s.id));
                if !has_new_base {
                    if let Some(npc) = data.npcs.get(&crate::schema::norm(hero)) {
                        crate::quick_equip::request_default(data, npc, "hero_base", apply_tick);
                    }
                }
            }
        }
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
