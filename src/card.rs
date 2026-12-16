

use std::time::{Duration, Instant, SystemTime};

use eframe::egui;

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
    let mut custom_mtime = config::custom_files_modified();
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
            let cur_custom = config::custom_files_modified();
            if cur_cat != catalog_mtime || cur_custom != custom_mtime {
                catalog_mtime = cur_cat;
                custom_mtime = cur_custom;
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
                match press.labels.first().map(String::as_str) {
                    Some("@gem") => {
                        flush_picks(&ctx, &catalog, &assets, &mut picks, picks_tick);
                        let color = press.labels.get(1).filter(|c| c.as_str() != "-").cloned().unwrap_or_default();
                        let item = resolve_page_item(&catalog, &press, 2, names.get());
                        crate::picks::trace(&format!(
                            "  gem {} for {}",
                            if color.is_empty() { "-" } else { &color },
                            item.as_deref().unwrap_or("an unknown item")
                        ));
                        if let Some(id) = item {
                            log_err("gem", set_gem(&ctx, &catalog, &assets, &id, &color));
                        }
                    }
                    Some("@eth") => {
                        flush_picks(&ctx, &catalog, &assets, &mut picks, picks_tick);
                        let effect = press
                            .labels
                            .get(1)
                            .filter(|s| s.as_str() != "-")
                            .and_then(|s| s.trim().parse::<u32>().ok());
                        let item = resolve_page_item(&catalog, &press, 2, names.get());
                        crate::picks::trace(&format!(
                            "  ethereal {} for {}",
                            effect.map_or_else(|| "-".into(), |e| e.to_string()),
                            item.as_deref().unwrap_or("an unknown item")
                        ));
                        if let Some(id) = item {
                            log_err("ethereal", set_ethereal(&ctx, &catalog, &assets, &id, effect));
                        }
                    }
                    Some("@ethcol") => {
                        flush_picks(&ctx, &catalog, &assets, &mut picks, picks_tick);
                        let color = press
                            .labels
                            .get(1)
                            .filter(|s| s.as_str() != "-")
                            .map(|s| s.trim().to_string())
                            .filter(|s| !s.is_empty());
                        let item = resolve_page_item(&catalog, &press, 2, names.get());
                        crate::picks::trace(&format!(
                            "  ethereal color {} for {}",
                            color.as_deref().unwrap_or("-"),
                            item.as_deref().unwrap_or("an unknown item")
                        ));
                        if let Some(id) = item {
                            log_err("ethereal color", set_ethereal_color(&ctx, &catalog, &assets, &id, color));
                        }
                    }
                    Some("@kin") => {
                        flush_picks(&ctx, &catalog, &assets, &mut picks, picks_tick);
                        let op = press.labels.get(1).map(|s| s.trim()).unwrap_or("");
                        let npc = press.labels.get(2).map(|s| s.trim().to_ascii_lowercase()).unwrap_or_default();
                        let item = resolve_page_item(&catalog, &press, 3, names.get());
                        crate::picks::trace(&format!(
                            "  kinetic {op} ({npc}) for {}",
                            item.as_deref().unwrap_or("hero")
                        ));
                        log_err("kinetic", set_kinetic(&ctx, &catalog, &assets, item.as_deref(), &npc, op));
                    }
                    Some("@unequip") => {
                        flush_picks(&ctx, &catalog, &assets, &mut picks, picks_tick);
                        let ids = resolve_page_items(&catalog, &press, 1, names.get());
                        crate::picks::trace(&format!("  unequip {}", ids.join(", ")));
                        if !ids.is_empty() {
                            log_err("unequip", unequip_items(&ctx, &catalog, &assets, &ids, press.tick));
                        }
                    }
                    Some("@persona") => {
                        flush_picks(&ctx, &catalog, &assets, &mut picks, picks_tick);
                        let hero = press.labels.get(1).cloned().unwrap_or_default();
                        let want = match press.labels.get(2).map(|s| s.trim()) {
                            Some("on") => Some(true),
                            Some("off") => Some(false),
                            _ => None,
                        };
                        crate::picks::trace(&format!("  persona {} for {hero}", match want { Some(true) => "on", Some(false) => "off", None => "switched" }));
                        log_err("persona", set_persona(&ctx, &catalog, &assets, &hero, want));
                    }
                    _ => {
                        let ids: Vec<String> = crate::picks::items_at(&catalog, &press, names.get()).iter().map(|s| s.id.clone()).collect();
                        let persona_pick = press.labels.iter().any(|l| l == "@persona=1");
                        crate::picks::trace(&format!("  items{}: {}", if persona_pick { " (persona)" } else { "" }, ids.join(", ")));
                        if !ids.is_empty() {
                            let style = crate::styles::from_labels(&press.labels);
                            crate::quick_equip::request(&catalog, &ids, style, persona_pick, press.tick);
                            picks.push((ids, style, persona_pick));
                            picks_tick = press.tick;
                        } else if let Some((npc, slot)) = default_item_slot(press.def).or_else(|| default_named(&press.labels, names.get())) {
                            flush_picks(&ctx, &catalog, &assets, &mut picks, picks_tick);
                            crate::picks::trace(&format!("  default item {} of {npc}: «{slot}» back to it", press.def));
                            log_err("unwear_slot", unwear_slot(&ctx, &catalog, &assets, &npc, &slot, press.tick));
                        }
                    }
                }
            }
            flush_picks(&ctx, &catalog, &assets, &mut picks, picks_tick);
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
    crate::schema::default_item_slot(&data.table, def)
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

fn log_err<T>(action: &str, res: Result<T, String>) {
    if let Err(e) = res {
        crate::picks::trace(&format!("  {action} failed: {e}"));
    }
}

fn flush_picks(
    ctx: &egui::Context,
    catalog: &Catalog,
    assets: &std::path::Path,
    picks: &mut Vec<(Vec<String>, Option<u32>, bool)>,
    picks_tick: u64,
) {
    if !picks.is_empty() {
        let batch = std::mem::take(picks);
        log_err("wear", wear(ctx, catalog, assets, &batch, picks_tick));
    }
}

/// Resolves a single catalog item id from trailing labels of an in-game action press.
fn resolve_page_item(
    catalog: &Catalog,
    press: &crate::picks::Press,
    skip: usize,
    names: Option<&crate::sets::NameIndex>,
) -> Option<String> {
    let names_on_page: Vec<String> = press.labels.iter().skip(skip).cloned().collect();
    names_on_page
        .iter()
        .find_map(|n| catalog.skins.iter().find(|s| s.name.eq_ignore_ascii_case(n.trim())))
        .or_else(|| {
            let at = crate::picks::Press { tick: press.tick, def: press.def, labels: names_on_page.clone() };
            crate::picks::items_at(catalog, &at, names).into_iter().next()
        })
        .map(|s| s.id.clone())
}

/// Resolves one or more catalog item ids from trailing labels (prefers `items_at` for multi-piece matches).
fn resolve_page_items(
    catalog: &Catalog,
    press: &crate::picks::Press,
    skip: usize,
    names: Option<&crate::sets::NameIndex>,
) -> Vec<String> {
    let names_on_page: Vec<String> = press.labels.iter().skip(skip).cloned().collect();
    let at = crate::picks::Press { tick: press.tick, def: press.def, labels: names_on_page.clone() };
    let mut ids: Vec<String> = crate::picks::items_at(catalog, &at, names)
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
    ids
}

fn load_active_profile(cfg: &Config) -> Result<(Vec<Profile>, usize), String> {
    let profiles = config::load_profiles();
    let index = cfg.active_profile.min(profiles.len().saturating_sub(1));
    if profiles.get(index).is_none() {
        return Err("no active profile".into());
    }
    Ok((profiles, index))
}

fn save_and_apply(
    ctx: &egui::Context,
    cfg: &Config,
    catalog: &Catalog,
    assets: &std::path::Path,
    profiles: &[Profile],
    index: usize,
    apply_tick: u64,
    trace_steps: bool,
) -> Result<(), String> {
    let mut plan = job::Plan::build(cfg, catalog, assets, &profiles[index], false);
    plan.apply_tick = apply_tick;
    config::save_profiles(profiles).map_err(|e| format!("save profiles: {e}"))?;
    let start = Instant::now();
    if trace_steps {
        crate::picks::trace("apply: preset saved, job started");
    }
    let rx = job::spawn(plan, ctx.clone());
    let done = rx.iter().find_map(|m| match m {
        job::Msg::Done(r) => {
            if trace_steps {
                crate::picks::trace(&format!(
                    "apply: done in {} ms: {}",
                    start.elapsed().as_millis(),
                    match &r { Ok(s) | Err(s) => s }
                ));
            }
            Some(r)
        }
        job::Msg::Step(s) => {
            if trace_steps {
                crate::picks::trace(&format!("  {} ms  {s}", start.elapsed().as_millis()));
            }
            None
        }
    });
    ctx.request_repaint();
    match done {
        Some(Ok(_)) => Ok(()),
        Some(Err(e)) => Err(e),
        None => Err("apply job closed without result".into()),
    }
}

/// Takes the active preset's items of a hero's slot out (Dota's own default item in it
/// again) and applies the preset. Ok(whether any was taken out).
fn unwear_slot(ctx: &egui::Context, catalog: &Catalog, assets: &std::path::Path, npc: &str, slot: &str, apply_tick: u64) -> Result<bool, String> {
    let cfg = config::load_config();
    if !cfg.memory_swap {
        return Err("memory_swap disabled".into());
    }
    let dir = crate::vpk::game_dir_from_exe(&cfg.dota_path).ok_or_else(|| "game dir not found".to_string())?;
    let data = crate::gamedata::load(&dir).map_err(|e| format!("gamedata load: {e}"))?;
    let of_slot = |s: &Skin| {
        s.slot.eq_ignore_ascii_case(slot)
            && s.hero_names().iter().any(|h| data.npcs.get(&crate::schema::norm(h)).is_some_and(|n| n.eq_ignore_ascii_case(npc)))
    };
    let (mut profiles, index) = load_active_profile(&cfg)?;
    let profile = &mut profiles[index];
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
    crate::quick_equip::request_default(&data, npc, slot, apply_tick);
    save_and_apply(ctx, &cfg, catalog, assets, &profiles, index, apply_tick, false)?;
    Ok(true)
}

/// Hero name as Dota shows it compared with the catalog's.
fn same_hero(a: &str, b: &str) -> bool {
    let n = |s: &str| s.chars().filter(|c| c.is_alphanumeric()).collect::<String>().to_lowercase();
    !a.trim().is_empty() && n(a) == n(b)
}

/// Puts the hero's persona into the active preset (`want` true) or takes it out and applies.
fn set_persona(ctx: &egui::Context, catalog: &Catalog, assets: &std::path::Path, hero: &str, want: Option<bool>) -> Result<bool, String> {
    let cfg = config::load_config();
    if !cfg.memory_swap {
        return Err("memory_swap disabled".into());
    }
    let personas: Vec<&Skin> = catalog
        .skins
        .iter()
        .filter(|s| s.slot == "persona_selector" && s.hero_names().iter().any(|h| same_hero(h, hero)))
        .collect();
    let Some(first) = personas.first() else { return Err(format!("no persona found for {hero}")) };
    let (mut profiles, index) = load_active_profile(&cfg)?;
    let profile = &mut profiles[index];
    let worn = profile.skins.iter().any(|id| personas.iter().any(|p| &p.id == id));
    let on = want.unwrap_or(!worn);
    if on == worn {
        return Ok(worn);
    }
    if worn {
        profile.skins.retain(|id| !personas.iter().any(|p| &p.id == id));
    } else {
        crate::picks::wear(profile, catalog, &[*first]);
    }
    save_and_apply(ctx, &cfg, catalog, assets, &profiles, index, 0, false)?;
    Ok(on)
}

/// Gives the item (catalog id) the prismatic gem `color` in the active preset and applies.
fn set_gem(ctx: &egui::Context, catalog: &Catalog, assets: &std::path::Path, id: &str, color: &str) -> Result<(), String> {
    let cfg = config::load_config();
    if !cfg.memory_swap {
        return Err("memory_swap disabled".into());
    }
    let (mut profiles, index) = load_active_profile(&cfg)?;
    let profile = &mut profiles[index];
    if color.trim().is_empty() {
        profile.gems.remove(id);
    } else {
        profile.gems.insert(id.to_string(), color.trim().to_string());
    }
    save_and_apply(ctx, &cfg, catalog, assets, &profiles, index, 0, false)
}

/// Gives the item (catalog id) the ethereal gem `effect` in the active preset (`None`: remove) and applies.
fn set_ethereal(ctx: &egui::Context, catalog: &Catalog, assets: &std::path::Path, id: &str, effect: Option<u32>) -> Result<(), String> {
    let cfg = config::load_config();
    if !cfg.memory_swap {
        return Err("memory_swap disabled".into());
    }
    let gamedata = crate::vpk::game_dir_from_exe(&cfg.dota_path).and_then(|d| crate::gamedata::load(&d).ok());
    let (mut profiles, index) = load_active_profile(&cfg)?;
    let profile = &mut profiles[index];
    let skin = catalog.get(id);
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
                .as_deref()
                .is_some_and(|gd| gd.ethereal_gems.iter().find(|e| e.id == eff_id).is_some_and(|e| e.colorable));
            if let Some(s) = skin {
                profile.ethereal_gems.remove(&s.name);
                if !profile.skins.contains(&s.id) {
                    crate::picks::wear(profile, catalog, &[s]);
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
    save_and_apply(ctx, &cfg, catalog, assets, &profiles, index, 0, false)
}

/// Updates the tint colour of an item's active colourable ethereal gem and applies the preset.
fn set_ethereal_color(ctx: &egui::Context, catalog: &Catalog, assets: &std::path::Path, id: &str, color: Option<String>) -> Result<(), String> {
    let cfg = config::load_config();
    if !cfg.memory_swap {
        return Err("memory_swap disabled".into());
    }
    let (mut profiles, index) = load_active_profile(&cfg)?;
    let profile = &mut profiles[index];
    let skin_name = catalog.get(id).map(|s| s.name.clone());
    let pick = if profile.ethereal_gems.contains_key(id) {
        profile.ethereal_gems.get_mut(id)
    } else if let Some(ref name) = skin_name {
        profile.ethereal_gems.get_mut(name)
    } else {
        None
    };
    let Some(pick) = pick else { return Ok(()) };
    pick.color = color;
    save_and_apply(ctx, &cfg, catalog, assets, &profiles, index, 0, false)
}

/// Applies a kinetic gem edit (`+id`, `-id`, `old:new`, or `-`) from Dota's item details page.
fn set_kinetic(ctx: &egui::Context, catalog: &Catalog, assets: &std::path::Path, item_id: Option<&str>, npc: &str, op: &str) -> Result<(), String> {
    let cfg = config::load_config();
    if !cfg.memory_swap {
        return Err("memory_swap disabled".into());
    }
    let gamedata = crate::vpk::game_dir_from_exe(&cfg.dota_path).and_then(|d| crate::gamedata::load(&d).ok());
    let (mut profiles, index) = load_active_profile(&cfg)?;
    let profile = &mut profiles[index];
    let skin = item_id.and_then(|id| catalog.get(id));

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
                crate::picks::wear(profile, catalog, &[s]);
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

    save_and_apply(ctx, &cfg, catalog, assets, &profiles, index, 0, false)
}

/// Removes the given catalog item ids from the active preset, restores their default slots,
/// and applies the updated preset live.
fn unequip_items(ctx: &egui::Context, catalog: &Catalog, assets: &std::path::Path, ids: &[String], apply_tick: u64) -> Result<bool, String> {
    let cfg = config::load_config();
    if !cfg.memory_swap {
        return Err("memory_swap disabled".into());
    }
    let gamedata = crate::vpk::game_dir_from_exe(&cfg.dota_path).and_then(|d| crate::gamedata::load(&d).ok());
    let (mut profiles, index) = load_active_profile(&cfg)?;
    let profile = &mut profiles[index];

    let before_skins = profile.skins.len();
    let before_persona = profile.persona_items.len();
    let mut restored: Vec<(String, String)> = Vec::new();
    for id in ids {
        if let Some(skin) = catalog.get(id) {
            if profile.skins.contains(id) {
                for h in skin.hero_names() {
                    if let Some(npc) = gamedata.as_deref().and_then(|gd| gd.npcs.get(&crate::schema::norm(h))) {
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
                if let Some(npc) = gamedata.as_deref().and_then(|gd| gd.npcs.get(&crate::schema::norm(h))) {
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
    if let Some(data) = gamedata.as_deref() {
        for (npc, slot) in &restored {
            crate::quick_equip::request_default(&data, npc, slot, apply_tick);
        }
    }
    save_and_apply(ctx, &cfg, catalog, assets, &profiles, index, apply_tick, false)?;
    Ok(true)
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
fn wear(ctx: &egui::Context, catalog: &Catalog, assets: &std::path::Path, picks: &[(Vec<String>, Option<u32>, bool)], apply_tick: u64) -> Result<bool, String> {
    let cfg = config::load_config();
    if !cfg.memory_swap {
        return Err("memory_swap disabled".into());
    }
    let gamedata = crate::vpk::game_dir_from_exe(&cfg.dota_path).and_then(|d| crate::gamedata::load(&d).ok());
    let (mut profiles, index) = load_active_profile(&cfg)?;
    let profile = &mut profiles[index];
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
                if let Some(data) = gamedata.as_deref() {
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
                                    changed |= crate::picks::wear(profile, catalog, &[p]);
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
            changed |= crate::picks::wear(profile, catalog, &regular_items);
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
                        crate::quick_equip::request_default(&data, npc, "hero_base", apply_tick);
                    }
                }
            }
        }
    }
    save_and_apply(ctx, &cfg, catalog, assets, &profiles, index, apply_tick, true)?;
    Ok(true)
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
