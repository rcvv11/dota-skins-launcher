use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant, SystemTime};

use eframe::egui;

use crate::catalog::{Catalog, Skin};
use crate::profile_ops::{self, SharedStore};
use crate::sets::NameIndex;
use crate::{job, win};

#[derive(Default)]
struct Generation {
    path: String,
    index: Arc<OnceLock<Arc<NameIndex>>>,
}

/// Every reload gets an independent slot. A slow reader of a previous
/// installation can finish safely without publishing into the new one.
#[derive(Default)]
pub struct ItemNames(Mutex<Generation>);

impl ItemNames {
    fn reset(&self, path: &str) -> Arc<OnceLock<Arc<NameIndex>>> {
        let next = Generation {
            path: path.into(),
            ..Default::default()
        };
        let slot = Arc::clone(&next.index);
        *self.0.lock().unwrap_or_else(|e| e.into_inner()) = next;
        slot
    }

    pub fn reload(&self, path: &str) {
        let slot = self.reset(path);
        let Some(dir) = crate::vpk::game_dir_from_exe(path) else {
            return;
        };
        let _ = std::thread::Builder::new()
            .name("item-names".into())
            .spawn(move || {
                if let Ok(index) = NameIndex::load(&dir) {
                    let _ = slot.set(Arc::new(index));
                }
            });
    }

    fn get(&self, path: &str) -> Option<Arc<NameIndex>> {
        let current = self.0.lock().unwrap_or_else(|e| e.into_inner());
        if current.path != path {
            return None;
        }
        current.index.get().cloned()
    }
}

#[test]
fn replacing_names_excludes_delayed_loads_even_for_the_same_path() {
    let names = ItemNames::default();
    let a = names.reset("a");
    let old = names.reset("b");
    let b = names.reset("b");
    assert!(a.set(Arc::default()).is_ok());
    assert!(old.set(Arc::default()).is_ok());
    assert!(names.get("a").is_none());
    assert!(names.get("b").is_none());
    assert!(b.set(Arc::default()).is_ok());
    assert!(names.get("b").is_some());
    assert!(names.get("a").is_none());
}

pub fn start(ctx: egui::Context, store: Arc<SharedStore>, names: Arc<ItemNames>) {
    std::thread::Builder::new()
        .name("ingame-picks".into())
        .spawn(move || run(ctx, store, names))
        .ok();
}

fn run(ctx: egui::Context, store: Arc<SharedStore>, index: Arc<ItemNames>) {
    let initial_cfg = store.config();
    // the game's item table, parsed in advance: the first pick is fast too
    crate::gamedata::warm_up(initial_cfg.dota_path.clone());
    // Warm only the active preset. Scanning the entire catalog competes with
    // actual equips for disk/CPU and can keep CLI processes busy for minutes.
    if let Some(snap) = store.snapshot_if_changed(u64::MAX) {
        let (catalog, _) = store.catalog_and_assets();
        if let Some(profile) = snap.profiles.get(snap.active) {
            let selected: Vec<&Skin> = profile
                .skins
                .iter()
                .filter_map(|id| catalog.get(id))
                .collect();
            if !selected.is_empty() {
                crate::glow::warm_up(initial_cfg.dota_path, crate::visuals::hero_items(&selected));
            }
        }
    }
    let mut equips_mtime: Option<SystemTime> = None;
    let equips_path = crate::picks::equips_path();
    let mut watcher = equips_path.parent().and_then(|dir| {
        let _ = std::fs::create_dir_all(dir);
        win::DirWatcher::new(dir)
    });
    // presses made before the launcher started are not replayed
    let mut cursor = crate::picks::latest_cursor();
    let mut woke = false;

    loop {
        cursor.reset_if_future(crate::picks::now_ms());

        let mtime = std::fs::metadata(&equips_path)
            .and_then(|m| m.modified())
            .ok();
        if woke || mtime != equips_mtime {
            woke = false;
            equips_mtime = mtime;
            let cfg = store.config();
            let names = index.get(&cfg.dota_path);
            let enabled = cfg.memory_swap;
            let (catalog, _) = store.catalog_and_assets();
            // every press since last time, in order: while one was being applied,
            // more may have come; their items are put on in one apply
            let mut picks: Vec<(Vec<String>, Option<u32>, bool)> = Vec::new();
            let mut picks_tick = 0;
            for press in crate::picks::presses_after(&cursor) {
                cursor.advance(&press);
                crate::picks::trace(&format!(
                    "press {} seen ({} ms after it)",
                    press.tick,
                    crate::picks::now_ms().saturating_sub(press.tick)
                ));
                if !enabled {
                    continue;
                }
                match press.labels.first().map(String::as_str) {
                    Some("@gem") => {
                        flush_picks(&ctx, &store, &mut picks, picks_tick);
                        let color = press
                            .labels
                            .get(1)
                            .filter(|c| c.as_str() != "-")
                            .cloned()
                            .unwrap_or_default();
                        let item = resolve_page_item(&catalog, &press, 2, names.as_deref());
                        crate::picks::trace(&format!(
                            "  gem {} for {}",
                            if color.is_empty() { "-" } else { &color },
                            item.as_deref().unwrap_or("an unknown item")
                        ));
                        if let Some(id) = item {
                            log_err("gem", set_gem(&ctx, &store, &id, &color));
                        }
                    }
                    Some("@eth") => {
                        flush_picks(&ctx, &store, &mut picks, picks_tick);
                        let raw_eff = press.labels.get(1).map(|s| s.trim()).unwrap_or("");
                        let parsed = if raw_eff == "-" {
                            Some(None)
                        } else {
                            raw_eff.parse::<u32>().ok().map(Some)
                        };
                        let item = resolve_page_item(&catalog, &press, 2, names.as_deref());
                        crate::picks::trace(&format!(
                            "  ethereal {raw_eff} for {}",
                            item.as_deref().unwrap_or("an unknown item")
                        ));
                        if let (Some(effect), Some(id)) = (parsed, item) {
                            log_err("ethereal", set_ethereal(&ctx, &store, &id, effect));
                        }
                    }
                    Some("@ethcol") => {
                        flush_picks(&ctx, &store, &mut picks, picks_tick);
                        let color = press
                            .labels
                            .get(1)
                            .filter(|s| s.as_str() != "-")
                            .map(|s| s.trim().to_string())
                            .filter(|s| !s.is_empty());
                        let item = resolve_page_item(&catalog, &press, 2, names.as_deref());
                        crate::picks::trace(&format!(
                            "  ethereal color {} for {}",
                            color.as_deref().unwrap_or("-"),
                            item.as_deref().unwrap_or("an unknown item")
                        ));
                        if let Some(id) = item {
                            log_err(
                                "ethereal color",
                                set_ethereal_color(&ctx, &store, &id, color),
                            );
                        }
                    }
                    Some("@kin") => {
                        flush_picks(&ctx, &store, &mut picks, picks_tick);
                        let op = press.labels.get(1).map(|s| s.trim()).unwrap_or("");
                        let npc = press
                            .labels
                            .get(2)
                            .map(|s| s.trim().to_ascii_lowercase())
                            .unwrap_or_default();
                        let item = resolve_page_item(&catalog, &press, 3, names.as_deref());
                        crate::picks::trace(&format!(
                            "  kinetic {op} ({npc}) for {}",
                            item.as_deref().unwrap_or("hero")
                        ));
                        log_err(
                            "kinetic",
                            set_kinetic(&ctx, &store, item.as_deref(), &npc, op),
                        );
                    }
                    Some("@unequip") => {
                        flush_picks(&ctx, &store, &mut picks, picks_tick);
                        let ids = resolve_page_items(&catalog, &press, 1, names.as_deref());
                        crate::picks::trace(&format!("  unequip {}", ids.join(", ")));
                        if !ids.is_empty() {
                            log_err("unequip", unequip_items(&ctx, &store, &ids, press.tick));
                        }
                    }
                    Some("@persona") => {
                        flush_picks(&ctx, &store, &mut picks, picks_tick);
                        let hero = press.labels.get(1).cloned().unwrap_or_default();
                        let want = match press.labels.get(2).map(|s| s.trim()) {
                            Some("on") => Some(true),
                            Some("off") => Some(false),
                            _ => None,
                        };
                        crate::picks::trace(&format!(
                            "  persona {} for {hero}",
                            match want {
                                Some(true) => "on",
                                Some(false) => "off",
                                None => "switched",
                            }
                        ));
                        log_err("persona", set_persona(&ctx, &store, &hero, want));
                    }
                    _ => {
                        let ids: Vec<String> =
                            crate::picks::items_at(&catalog, &press, names.as_deref())
                                .iter()
                                .map(|s| s.id.clone())
                                .collect();
                        let persona_pick = press.labels.iter().any(|l| l == "@persona=1");
                        crate::picks::trace(&format!(
                            "  items{}: {}",
                            if persona_pick { " (persona)" } else { "" },
                            ids.join(", ")
                        ));
                        if !ids.is_empty() {
                            let style = crate::styles::from_labels(&press.labels);
                            crate::quick_equip::request(
                                &catalog,
                                &ids,
                                style,
                                persona_pick,
                                press.tick,
                            );
                            picks.push((ids, style, persona_pick));
                            picks_tick = press.tick;
                        } else if let Some((npc, slot)) =
                            default_item_slot(&cfg.dota_path, press.def).or_else(|| {
                                default_named(&cfg.dota_path, &press.labels, names.as_deref())
                            })
                        {
                            flush_picks(&ctx, &store, &mut picks, picks_tick);
                            crate::picks::trace(&format!(
                                "  default item {} of {npc}: «{slot}» back to it",
                                press.def
                            ));
                            log_err(
                                "unwear_slot",
                                unwear_slot(&ctx, &store, &npc, &slot, press.tick),
                            );
                        }
                    }
                }
            }
            flush_picks(&ctx, &store, &mut picks, picks_tick);
        }

        if let Some(w) = &watcher {
            match w.wait(2000) {
                Some(true) => {
                    woke = true;
                    // Brief settle so temp-file write + rename finishes before reading.
                    std::thread::sleep(Duration::from_millis(5));
                }
                Some(false) => {}
                None => {
                    // Watch handle became invalid (e.g. directory removed); avoid busy-spin and recreate.
                    // Still trigger one pass in case a write landed right before `FindNextChangeNotification` failed.
                    woke = true;
                    watcher = None;
                    std::thread::sleep(Duration::from_millis(250));
                }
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
fn default_item_slot(dota_path: &str, def: u32) -> Option<(String, String)> {
    if def == 0 {
        return None;
    }
    let dir = crate::vpk::game_dir_from_exe(dota_path)?;
    let data = crate::gamedata::load(&dir).ok()?;
    crate::schema::default_item_slot(&data.table, def)
}

/// The hero (npc name) and slot of the default item a press names: its hero from the
/// press's «@hero=<name>» label (the page's hero), the item by its name on the card (the
/// localized names of default items are shared by many heroes).
fn default_named(
    dota_path: &str,
    labels: &[String],
    names: Option<&crate::sets::NameIndex>,
) -> Option<(String, String)> {
    let names = names?;
    let hero = labels.iter().find_map(|l| l.strip_prefix("@hero="))?;
    let dir = crate::vpk::game_dir_from_exe(dota_path)?;
    let data = crate::gamedata::load(&dir).ok()?;
    let npc = data
        .npcs
        .get(&crate::schema::norm(hero))?
        .to_ascii_lowercase();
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
    store: &SharedStore,
    picks: &mut Vec<(Vec<String>, Option<u32>, bool)>,
    picks_tick: u64,
) {
    if !picks.is_empty() {
        let batch = std::mem::take(picks);
        log_err("wear", wear(ctx, store, &batch, picks_tick));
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
        .find_map(|n| catalog.get_by_name_ci(n))
        .or_else(|| {
            let at = crate::picks::Press {
                tick: press.tick,
                def: press.def,
                labels: names_on_page.clone(),
            };
            crate::picks::items_at(catalog, &at, names)
                .into_iter()
                .next()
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
    let at = crate::picks::Press {
        tick: press.tick,
        def: press.def,
        labels: names_on_page.clone(),
    };
    let mut ids: Vec<String> = crate::picks::items_at(catalog, &at, names)
        .into_iter()
        .map(|s| s.id.clone())
        .collect();
    if ids.is_empty() {
        if let Some(s) = names_on_page.iter().find_map(|n| catalog.get_by_name_ci(n)) {
            ids.push(s.id.clone());
        }
    }
    ids
}

fn apply_snapshot(
    ctx: &egui::Context,
    cfg: &crate::config::Config,
    catalog: &Arc<Catalog>,
    assets: &std::path::Path,
    profile: &crate::config::Profile,
    apply_tick: u64,
    trace_steps: bool,
) -> Result<(), String> {
    let mut plan = job::Plan::build(cfg, catalog, assets, profile, job::Restart::No);
    plan.apply_tick = apply_tick;
    ctx.request_repaint();
    let start = Instant::now();
    if trace_steps {
        crate::picks::trace("apply: preset saved, job started");
    }
    let res = job::run_sync(&plan, &|s| {
        if trace_steps {
            crate::picks::trace(&format!("  {} ms  {s}", start.elapsed().as_millis()));
        }
    });
    if trace_steps {
        crate::picks::trace(&format!(
            "apply: done in {} ms: {}",
            start.elapsed().as_millis(),
            match &res {
                Ok(s) | Err(s) => s,
            }
        ));
    }
    ctx.request_repaint();
    res.map(|_| ())
}

fn load_gamedata(dota_path: &str) -> Option<Arc<crate::gamedata::GameData>> {
    crate::vpk::game_dir_from_exe(dota_path).and_then(|d| crate::gamedata::load(&d).ok())
}

/// Takes the active preset's items of a hero's slot out (Dota's own default item in it
/// again) and applies the preset. Ok(whether any was taken out).
fn unwear_slot(
    ctx: &egui::Context,
    store: &SharedStore,
    npc: &str,
    slot: &str,
    apply_tick: u64,
) -> Result<bool, String> {
    let cfg = store.config();
    if !cfg.memory_swap {
        return Err("memory_swap disabled".into());
    }
    let dir = crate::vpk::game_dir_from_exe(&cfg.dota_path)
        .ok_or_else(|| "game dir not found".to_string())?;
    let data = crate::gamedata::load(&dir).map_err(|e| format!("gamedata load: {e}"))?;
    let Some((_, cfg, catalog, assets, profile)) =
        store.mutate_active(|profile, catalog, cfg| {
            if !cfg.memory_swap {
                return Err("memory_swap disabled".into());
            }
            let of_slot = |s: &Skin| {
                s.slot.eq_ignore_ascii_case(slot)
                    && s.hero_names().iter().any(|h| {
                        data.npcs
                            .get(&crate::schema::norm(h))
                            .is_some_and(|n| n.eq_ignore_ascii_case(npc))
                    })
            };
            let before = profile.skins.len();
            let before_persona = profile.persona_items.len();
            profile
                .skins
                .retain(|id| !catalog.get(id).is_some_and(of_slot));
            profile.persona_items.retain(|key, _| {
                let Some((h, s)) = key.rsplit_once('|') else {
                    return true;
                };
                !(s.eq_ignore_ascii_case(slot)
                    && data
                        .npcs
                        .get(&crate::schema::norm(h))
                        .is_some_and(|n| n.eq_ignore_ascii_case(npc)))
            });
            if profile.skins.len() == before && profile.persona_items.len() == before_persona {
                return Ok(None);
            }
            Ok(Some(()))
        })?
    else {
        return Ok(false);
    };
    crate::quick_equip::request_default(&data, npc, slot, apply_tick);
    apply_snapshot(ctx, &cfg, &catalog, &assets, &profile, apply_tick, false)?;
    Ok(true)
}

/// Puts the hero's persona into the active preset (`want` true) or takes it out and applies.
fn set_persona(
    ctx: &egui::Context,
    store: &SharedStore,
    hero: &str,
    want: Option<bool>,
) -> Result<bool, String> {
    let mut final_on = false;
    let updated = store.mutate_active(|profile, catalog, cfg| {
        if !cfg.memory_swap {
            return Err("memory_swap disabled".into());
        }
        let (on, changed) = profile_ops::set_persona(profile, catalog, hero, want)?;
        final_on = on;
        Ok(changed.then_some(()))
    })?;
    if let Some((_, cfg, catalog, assets, profile)) = updated {
        apply_snapshot(ctx, &cfg, &catalog, &assets, &profile, 0, false)?;
    }
    Ok(final_on)
}

/// Gives the item (catalog id) the prismatic gem `color` in the active preset and applies.
fn set_gem(ctx: &egui::Context, store: &SharedStore, id: &str, color: &str) -> Result<(), String> {
    let updated = store.mutate_active(|profile, catalog, cfg| {
        if !cfg.memory_swap {
            return Err("memory_swap disabled".into());
        }
        let picked = Some(str::trim(color)).filter(|c| !c.is_empty());
        if !profile_ops::set_prismatic_gem(profile, catalog, id, picked) {
            return Ok(None);
        }
        Ok(Some(()))
    })?;
    if let Some((_, cfg, catalog, assets, profile)) = updated {
        apply_snapshot(ctx, &cfg, &catalog, &assets, &profile, 0, false)?;
    }
    Ok(())
}

/// Gives the item (catalog id) the ethereal gem `effect` in the active preset (`None`: remove) and applies.
fn set_ethereal(
    ctx: &egui::Context,
    store: &SharedStore,
    id: &str,
    effect: Option<u32>,
) -> Result<(), String> {
    let cfg = store.config();
    if !cfg.memory_swap {
        return Err("memory_swap disabled".into());
    }
    let gamedata = load_gamedata(&cfg.dota_path);
    let keep_color =
        effect.is_some_and(|e| profile_ops::is_ethereal_colorable(gamedata.as_deref(), e));
    let updated = store.mutate_active(|profile, catalog, cfg| {
        if !cfg.memory_swap {
            return Err("memory_swap disabled".into());
        }
        let before_eth = profile.ethereal_gems.clone();
        let before_skins = profile.skins.clone();
        profile_ops::set_ethereal_gem(profile, catalog, id, effect, keep_color);
        if profile.ethereal_gems == before_eth && profile.skins == before_skins {
            return Ok(None);
        }
        Ok(Some(()))
    })?;
    if let Some((_, cfg, catalog, assets, profile)) = updated {
        apply_snapshot(ctx, &cfg, &catalog, &assets, &profile, 0, false)?;
    }
    Ok(())
}

/// Updates the tint colour of an item's active colourable ethereal gem and applies the preset.
fn set_ethereal_color(
    ctx: &egui::Context,
    store: &SharedStore,
    id: &str,
    color: Option<String>,
) -> Result<(), String> {
    let updated = store.mutate_active(|profile, catalog, cfg| {
        if !cfg.memory_swap {
            return Err("memory_swap disabled".into());
        }
        if !profile_ops::set_ethereal_color(profile, catalog, id, color) {
            return Ok(None);
        }
        Ok(Some(()))
    })?;
    if let Some((_, cfg, catalog, assets, profile)) = updated {
        apply_snapshot(ctx, &cfg, &catalog, &assets, &profile, 0, false)?;
    }
    Ok(())
}

/// Applies a kinetic gem edit (`+id`, `-id`, `old:new`, or `-`) from Dota's item details page.
fn set_kinetic(
    ctx: &egui::Context,
    store: &SharedStore,
    item_id: Option<&str>,
    npc: &str,
    op: &str,
) -> Result<(), String> {
    let cfg = store.config();
    if !cfg.memory_swap {
        return Err("memory_swap disabled".into());
    }
    let gamedata = load_gamedata(&cfg.dota_path);
    let updated = store.mutate_active(|profile, catalog, cfg| {
        if !cfg.memory_swap {
            return Err("memory_swap disabled".into());
        }
        let skin = item_id.and_then(|id| catalog.get(id));
        let hero_display = skin
            .and_then(|s| s.hero_names().into_iter().next().map(str::to_string))
            .or_else(|| {
                gamedata
                    .as_deref()
                    .and_then(|gd| {
                        catalog.heroes().iter().find(|h| {
                            gd.npcs
                                .get(&crate::schema::norm(h))
                                .is_some_and(|n| n.eq_ignore_ascii_case(npc))
                        })
                    })
                    .cloned()
            });
        let before_kin = profile.kinetic_gems.clone();
        let before_skins = profile.skins.clone();
        profile_ops::apply_kinetic_op(profile, catalog, item_id, hero_display.as_deref(), op);
        if profile.kinetic_gems == before_kin && profile.skins == before_skins {
            return Ok(None);
        }
        Ok(Some(()))
    })?;
    if let Some((_, cfg, catalog, assets, profile)) = updated {
        apply_snapshot(ctx, &cfg, &catalog, &assets, &profile, 0, false)?;
    }
    Ok(())
}

/// Removes the given catalog item ids from the active preset, restores their default slots,
/// and applies the updated preset live.
fn unequip_items(
    ctx: &egui::Context,
    store: &SharedStore,
    ids: &[String],
    apply_tick: u64,
) -> Result<bool, String> {
    let cfg = store.config();
    if !cfg.memory_swap {
        return Err("memory_swap disabled".into());
    }
    let gamedata = load_gamedata(&cfg.dota_path);
    let updated = store.mutate_active(|profile, catalog, cfg| {
        if !cfg.memory_swap {
            return Err("memory_swap disabled".into());
        }
        let before_skins = profile.skins.len();
        let before_persona = profile.persona_items.len();
        let mut restored: Vec<(String, String)> = Vec::new();
        for id in ids {
            if let Some(skin) = catalog.get(id) {
                if profile.skins.contains(id) {
                    for h in skin.hero_names() {
                        if let Some(npc) = gamedata
                            .as_deref()
                            .and_then(|gd| gd.npcs.get(&crate::schema::norm(h)))
                        {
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
                    if let Some(npc) = gamedata
                        .as_deref()
                        .and_then(|gd| gd.npcs.get(&crate::schema::norm(h)))
                    {
                        restored.push((npc.clone(), s.to_string()));
                    }
                }
                false
            } else {
                true
            }
        });
        if profile.skins.len() == before_skins && profile.persona_items.len() == before_persona {
            return Ok(None);
        }
        Ok(Some(restored))
    })?;
    let Some((restored, cfg, catalog, assets, profile)) = updated else {
        return Ok(false);
    };
    if let Some(data) = gamedata.as_deref() {
        for (npc, slot) in &restored {
            crate::quick_equip::request_default(data, npc, slot, apply_tick);
        }
    }
    apply_snapshot(ctx, &cfg, &catalog, &assets, &profile, apply_tick, false)?;
    Ok(true)
}

/// Target `*_persona_1` slot for equipping a regular hero item onto a hero's
/// Automaton/persona via `CanEquipFromSlotType` (or a matching `*_persona_1` slot).
fn matching_persona_slot(
    data: &crate::gamedata::GameData,
    hero: &str,
    item: &Skin,
) -> Option<String> {
    let npc = data
        .npcs
        .get(&crate::schema::norm(hero))?
        .to_ascii_lowercase();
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
fn wear(
    ctx: &egui::Context,
    store: &SharedStore,
    picks: &[(Vec<String>, Option<u32>, bool)],
    apply_tick: u64,
) -> Result<bool, String> {
    let cfg = store.config();
    if !cfg.memory_swap {
        return Err("memory_swap disabled".into());
    }
    let gamedata = load_gamedata(&cfg.dota_path);
    let updated = store.mutate_active(|profile, catalog, cfg| {
        if !cfg.memory_swap {
            return Err("memory_swap disabled".into());
        }
        let mut changed = false;
        let prev_bases: Vec<(String, Vec<String>)> = profile
            .skins
            .iter()
            .filter_map(|id| catalog.get(id))
            .filter(|s| s.slot == "hero_base")
            .map(|s| {
                (
                    s.id.clone(),
                    s.hero_names().into_iter().map(str::to_string).collect(),
                )
            })
            .collect();
        // in the order pressed: a later pick of the same slot wins
        for (ids, style, persona) in picks {
            let items: Vec<&Skin> = ids.iter().filter_map(|id| catalog.get(id)).collect();
            if items.is_empty() {
                continue;
            }
            let mut regular_items: Vec<&Skin> = Vec::new();
            for item in &items {
                if !crate::catalog::is_persona_slot(&item.slot) && *persona {
                    if let Some(data) = gamedata.as_deref() {
                        let mut placed = false;
                        for h in item.hero_names() {
                            if let Some(pslot) = matching_persona_slot(data, h, item) {
                                changed |= profile_ops::equip_persona_item(
                                    profile, catalog, h, &pslot, &item.id,
                                );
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
                changed |= profile_ops::set_styles(
                    profile,
                    catalog,
                    items.iter().map(|s| s.name.as_str()),
                    style,
                    true,
                );
            }
        }
        if !changed {
            return Ok(None);
        }
        let mut reverted_bases: Vec<String> = Vec::new();
        for (id, heroes) in prev_bases {
            if profile.skins.contains(&id) {
                continue;
            }
            for hero in heroes {
                let has_new_base = profile
                    .skins
                    .iter()
                    .filter_map(|sid| catalog.get(sid))
                    .any(|s| s.slot == "hero_base" && s.fits_hero(&hero));
                if !has_new_base && !reverted_bases.contains(&hero) {
                    reverted_bases.push(hero);
                }
            }
        }
        Ok(Some(reverted_bases))
    })?;
    let Some((reverted_bases, cfg, catalog, assets, profile)) = updated else {
        return Ok(false);
    };
    // If equipping a regular item ejected a conflicting `hero_base`, immediately send
    // the default `hero_base` to changer.dll so the hero model & animations revert at once.
    if let Some(data) = gamedata.as_deref() {
        for hero in &reverted_bases {
            if let Some(npc) = data.npcs.get(&crate::schema::norm(hero)) {
                crate::quick_equip::request_default(data, npc, "hero_base", apply_tick);
            }
        }
    }
    apply_snapshot(ctx, &cfg, &catalog, &assets, &profile, apply_tick, true)?;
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
        win::post_close_window(hwnd);
    }
}
