//! The DLL's local equip catalog is independent of the current preset. A click
//! can change the client's loadout before the background apply job finishes.
use crate::{gamedata::GameData, visuals::HeroItem};
use std::{path::Path, sync::Mutex};

pub fn catalog_text(data: &GameData) -> String {
    let mut text = String::new();
    for mut d in data.index.equip_definitions() {
        let Some(hero) = data.hero_ids.get(&d.npc) else { continue };
        // A cached classic body can contain the previous arcana's data.
        d.assets.extend(data.units.get(&d.npc).cloned());
        d.assets.sort();
        d.assets.dedup();
        let body = crate::catalog::is_body_slot(&d.slot) || data.index.gives_body(&crate::visuals::ItemRef { index: Some(d.def), ..Default::default() });
        text.push_str(&format!("quickdef|{}|{hero}|{}|{}|{}|{}|{}\n", d.def, d.npc, d.slot, d.assets.join(","), u8::from(d.restore_account), u8::from(body)));
    }
    for (def, npc, slot, style, ability, modifier) in data.index.all_ability_icon_defs() {
        let Some(hero) = data.hero_ids.get(&npc) else { continue };
        let style = style.map_or(-1_i32, |s| s as i32);
        text.push_str(&format!("quickabilityicon|{def}|{hero}|{slot}|{style}|{ability}|{modifier}\n"));
    }
    text
}

fn ui_lines(data: &GameData, catalog: &crate::catalog::Catalog) -> String {
    let mut text = String::new();
    for skin in &catalog.skins {
        if !crate::schema::quick_equip_slot(&skin.slot) { continue; }
        let Some(def) = skin.index else { continue };
        let item = crate::visuals::ItemRef::of(skin);
        let icon = data.index.style_icon(&item).or_else(|| skin.icon.clone())
            .map(|i| format!("file://{{images}}/{}.png", i.trim())).unwrap_or_default();
        let rarity = data.index.rarity(&item).filter(|r| !r.is_empty())
            .unwrap_or_else(|| if skin.rarity.is_empty() { "common".into() } else { skin.rarity.clone() });
        for hero in skin.hero_names() {
            let Some(npc) = data.npcs.get(&crate::schema::norm(hero)) else { continue };
            let Some(id) = data.hero_ids.get(npc) else { continue };
            let is_persona = skin.slot.ends_with("_persona_1");
            let prefix = if is_persona { "PERSONA" } else { "" };
            let mut keys: Vec<String> = data.slot_texts.get(&(npc.clone(), skin.slot.clone())).cloned()
                .unwrap_or_else(|| vec![skin.slot.clone()]).iter()
                .map(|s| crate::slot_icons::key(&format!("{prefix}{s}"))).collect();
            let order = if is_persona { data.persona_order.get(npc) } else { data.slot_order.get(npc) };
            let tag = if is_persona { "#P" } else { "#" };
            if let Some(pos) = order.and_then(|o| o.iter().position(|s| s == &skin.slot)) { keys.push(format!("{tag}{pos}")); }
            let count = if is_persona { 0 } else { order.map_or(0, Vec::len) };
            text.push_str(&format!("quickui|{def}|{id}|{}|{}|{count}|{}|{icon}|{rarity}\n",
                crate::slot_icons::key(hero), keys.join(","), skin.name.replace('|', " ")));
        }
        for style in 1..crate::styles::of(&skin.name).len() {
            let styled = crate::visuals::ItemRef { style: style as u32, ..item.clone() };
            if let Some(image) = data.index.style_icon(&styled) {
                let image = format!("file://{{images}}/{}.png", image.trim());
                if image != icon { text.push_str(&format!("quickicon|{def}|{style}|{image}\n")); }
            }
        }
    }
    text
}

pub fn write_catalog(data: &GameData, game_dir: &Path) -> Result<(), String> {
    static WRITTEN: Mutex<String> = Mutex::new(String::new());
    let pak = std::fs::metadata(game_dir.join("pak01_dir.vpk")).map_err(|e| e.to_string())?;
    let assets = crate::config::assets_dir();
    let catalog_file = std::fs::metadata(assets.join("catalog.json")).ok();
    let version = format!("quick-equip-7|{}|{:?}|{}|{:?}", pak.len(), pak.modified().ok(),
        catalog_file.as_ref().map_or(0, |m| m.len()), catalog_file.and_then(|m| m.modified().ok()));
    let path = crate::config::app_dir().join("equip_catalog.cfg");
    let stamp = path.with_extension("version");
    let mut written = WRITTEN.lock().unwrap_or_else(|e| e.into_inner());
    if path.exists() && (*written == version || std::fs::read_to_string(&stamp).ok().as_deref() == Some(&version)) {
        *written = version;
        return Ok(());
    }
    let tmp = path.with_extension("cfg.tmp");
    let mut text = catalog_text(data);
    text.push_str(&ui_lines(data, &crate::catalog::Catalog::load(&assets)?));
    std::fs::create_dir_all(crate::config::app_dir())
        .and_then(|_| std::fs::write(&tmp, text))
        .and_then(|_| std::fs::rename(&tmp, &path))
        .and_then(|_| std::fs::write(stamp, &version)).map_err(|e| e.to_string())?;
    *written = version;
    Ok(())
}

pub fn loadout_lines(data: &GameData, items: &[HeroItem]) -> Vec<String> {
    let mut lines = Vec::new();
    for h in items.iter().filter(|h| {
        crate::schema::quick_equip_slot(&h.slot)
            || (h.slot.ends_with("_persona_1")
                && !h.slot.starts_with("hero_effigy")
                && !h.slot.starts_with("ability_effects"))
    }) {
        let Some(def) = h.item.index else { continue };
        for hero in &h.heroes {
            let Some(npc) = data.npcs.get(&crate::schema::norm(hero)) else { continue };
            let Some(id) = data.hero_ids.get(npc) else { continue };
            lines.push(format!("loadout|{id}|{npc}|{}|{def}|{}", h.slot, h.item.style));
        }
    }
    lines
}

fn write_requests(rows: Vec<(u64, String)>, tick: u64) {
    if rows.is_empty() { return; }
    static RECENT: Mutex<Vec<(u64, String)>> = Mutex::new(Vec::new());
    let mut recent = RECENT.lock().unwrap_or_else(|e| e.into_inner());
    recent.retain(|(at, _)| tick.saturating_sub(*at) < 15_000);
    recent.extend(rows);
    let text: String = recent.iter().map(|(at, payload)| format!("{at}|{payload}\n")).collect();
    let path = crate::config::app_dir().join("quick_picks.cfg");
    let tmp = path.with_extension("cfg.tmp");
    if let Err(error) = std::fs::write(&tmp, text).and_then(|_| std::fs::rename(tmp, path)) {
        crate::picks::trace(&format!("immediate equip request failed: {error}"));
    }
}

/// Send resolved items (including every member of a localized set) before the
/// full preset's effects/materials job. Keep recent presses so a later write
/// cannot hide an earlier slot change from the DLL's file watcher.
pub fn request(catalog: &crate::catalog::Catalog, ids: &[String], style: Option<u32>, persona: bool, tick: u64) {
    let rows = request_rows(catalog, ids, style, persona, tick, crate::styles::get());
    write_requests(rows, tick);
}

/// Restore a hero's slot to its account/default item immediately before the
/// background unwear job finishes.
pub fn request_default(data: &GameData, npc: &str, slot: &str, tick: u64) {
    if !crate::schema::quick_equip_slot(slot) { return; }
    let Some(def) = data.index.default_def(npc, slot) else { return };
    let persona_tag = if slot.ends_with("_persona_1") { "\t@persona=1" } else { "" };
    write_requests(vec![(tick, format!("{def}|@style=0{persona_tag}"))], tick);
}

fn request_rows(catalog: &crate::catalog::Catalog, ids: &[String], style: Option<u32>, persona: bool, tick: u64, styles: Option<&crate::styles::Styles>) -> Vec<(u64, String)> {
    let mut rows = Vec::new();
    for skin in catalog.skins.iter().filter(|s| ids.contains(&s.id)) {
        if !crate::schema::quick_equip_slot(&skin.slot) { continue; }
        let Some(def) = skin.index else { continue };
        let styled = styles.and_then(|m| m.get(&skin.name.trim().to_lowercase())).is_some_and(|s| !s.is_empty());
        let style = if styled { style.unwrap_or(0) } else { 0 };
        let persona_tag = if persona || skin.slot.ends_with("_persona_1") { "\t@persona=1" } else { "" };
        rows.push((tick, format!("{def}|@hero={}\t@style={style}{persona_tag}", skin.hero)));
    }
    rows
}
