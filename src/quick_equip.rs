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

fn hero_key_lines_from(
    npcs: &std::collections::HashMap<String, String>,
    hero_ids: &std::collections::HashMap<String, u32>,
) -> String {
    let mut pairs: Vec<(u32, String)> = npcs
        .iter()
        .filter_map(|(name, npc)| {
            let id = *hero_ids.get(npc)?;
            let key = crate::slot_icons::key(name);
            if key.is_empty() { return None; }
            Some((id, key))
        })
        .collect();
    pairs.sort();
    pairs.dedup();
    let mut text = String::new();
    for (id, key) in pairs {
        text.push_str(&format!("quickhero|{id}|{key}\n"));
    }
    text
}

fn hero_key_lines(data: &GameData) -> String {
    hero_key_lines_from(&data.npcs, &data.hero_ids)
}

pub fn write_catalog(data: &GameData, game_dir: &Path) -> Result<(), String> {
    static WRITTEN: Mutex<String> = Mutex::new(String::new());
    let pak = std::fs::metadata(game_dir.join("pak01_dir.vpk")).map_err(|e| e.to_string())?;
    let version = format!("quick-equip-9|{}|{:?}", pak.len(), pak.modified().ok());
    let path = crate::config::app_dir().join("equip_catalog.cfg");
    let stamp = path.with_extension("version");
    let mut written = WRITTEN.lock().unwrap_or_else(|e| e.into_inner());
    if path.exists() && (*written == version || std::fs::read_to_string(&stamp).ok().as_deref() == Some(&version)) {
        *written = version;
        return Ok(());
    }
    let mut text = catalog_text(data);
    text.push_str(&hero_key_lines(data));
    std::fs::create_dir_all(crate::config::app_dir()).map_err(|e| e.to_string())?;
    crate::config::atomic_write(&path, text.as_bytes())?;
    crate::config::atomic_write(&stamp, version.as_bytes())?;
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
    let res = std::fs::create_dir_all(crate::config::app_dir())
        .map_err(|e| e.to_string())
        .and_then(|_| crate::config::atomic_write(&path, text.as_bytes()));
    if let Err(error) = res {
        crate::picks::trace(&format!("immediate equip request failed: {error}"));
    }
}

/// Send resolved items (including every member of a localized set) before the
/// full preset's effects/materials job. Keep recent presses so a later write
/// cannot hide an earlier slot change from the DLL's file watcher.
pub fn request(catalog: &crate::catalog::Catalog, ids: &[String], style: Option<u32>, persona: bool, tick: u64) {
    let styles = crate::styles::get();
    let rows = request_rows(catalog, ids, style, persona, tick, styles.as_deref());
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

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashMap;

    #[test]
    fn hero_key_lines_keeps_all_aliases_per_hero() {
        let mut hero_ids = HashMap::new();
        hero_ids.insert("npc_dota_hero_alpha".into(), 21);
        let mut npcs = HashMap::new();
        npcs.insert("npc_dota_hero_alpha".into(), "npc_dota_hero_alpha".into());
        npcs.insert("alpha".into(), "npc_dota_hero_alpha".into());
        npcs.insert("zeta".into(), "npc_dota_hero_alpha".into());
        let out = hero_key_lines_from(&npcs, &hero_ids);
        assert!(out.contains("quickhero|21|ALPHA\n"));
        assert!(out.contains("quickhero|21|NPCDOTAHEROALPHA\n"));
        assert!(out.contains("quickhero|21|ZETA\n"));
        assert_eq!(out.lines().count(), 3);
    }
}
