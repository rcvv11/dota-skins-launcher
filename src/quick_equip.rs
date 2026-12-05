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
            let mut keys: Vec<String> = data.slot_texts.get(&(npc.clone(), skin.slot.clone())).cloned()
                .unwrap_or_else(|| vec![skin.slot.clone()]).iter().map(|s| crate::slot_icons::key(s)).collect();
            let order = data.slot_order.get(npc);
            if let Some(pos) = order.and_then(|o| o.iter().position(|s| s == &skin.slot)) { keys.push(format!("#{pos}")); }
            text.push_str(&format!("quickui|{def}|{id}|{}|{}|{}|{}|{icon}|{rarity}\n",
                crate::slot_icons::key(hero), keys.join(","), order.map_or(0, Vec::len), skin.name.replace('|', " ")));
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
    let version = format!("quick-equip-6|{}|{:?}|{}|{:?}", pak.len(), pak.modified().ok(),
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
    for h in items.iter().filter(|h| crate::schema::quick_equip_slot(&h.slot)) {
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
pub fn request(catalog: &crate::catalog::Catalog, ids: &[String], style: Option<u32>, tick: u64) {
    let rows = request_rows(catalog, ids, style, tick, crate::styles::get());
    write_requests(rows, tick);
}

/// Restore a hero's slot to its account/default item immediately before the
/// background unwear job finishes.
pub fn request_default(data: &GameData, npc: &str, slot: &str, tick: u64) {
    if !crate::schema::quick_equip_slot(slot) { return; }
    let Some(def) = data.index.default_def(npc, slot) else { return };
    write_requests(vec![(tick, format!("{def}|@style=0"))], tick);
}

fn request_rows(catalog: &crate::catalog::Catalog, ids: &[String], style: Option<u32>, tick: u64, styles: Option<&crate::styles::Styles>) -> Vec<(u64, String)> {
    let mut rows = Vec::new();
    for skin in catalog.skins.iter().filter(|s| ids.contains(&s.id)) {
        if !crate::schema::quick_equip_slot(&skin.slot) { continue; }
        let Some(def) = skin.index else { continue };
        let styled = styles.and_then(|m| m.get(&skin.name.trim().to_lowercase())).is_some_and(|s| !s.is_empty());
        let style = if styled { style.unwrap_or(0) } else { 0 };
        rows.push((tick, format!("{def}|@hero={}\t@style={style}", skin.hero)));
    }
    rows
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{catalog::Skin, visuals::{self, Table}};

    fn data() -> GameData {
        let table = br#""items_game" { "items" {
            "1" { "prefab" "default_item" "item_slot" "weapon" "model_player" "models/default.vmdl" "used_by_heroes" { "npc_dota_hero_phantom_assassin" "1" } }
            "2" { "item_slot" "weapon" "model_player" "models/picked.vmdl" "used_by_heroes" { "npc_dota_hero_phantom_assassin" "1" }
                "visuals" { "styles" { "1" { "model_player" "models/picked_style.vmdl" } } } }
            "3" { "item_slot" "back" "used_by_heroes" { "npc_dota_hero_phantom_assassin" "1" }
                "visuals" { "asset_modifier" { "type" "model" "asset" "models/picked.vmdl" "modifier" "models/picked_refit.vmdl" } } }
            "4" { "item_slot" "taunt" "used_by_heroes" { "npc_dota_hero_phantom_assassin" "1" } }
            "5" { "item_slot" "shapeshift" "model_player" "models/wolf.vmdl" "used_by_heroes" { "npc_dota_hero_phantom_assassin" "1" } }
            "6" { "item_slot" "summon" "model_player" "models/summon.vmdl" "used_by_heroes" { "npc_dota_hero_phantom_assassin" "1" } }
            "7" { "item_slot" "weapon_persona_1" "model_player" "models/persona.vmdl" "used_by_heroes" { "npc_dota_hero_phantom_assassin" "1" } }
        } }"#;
        GameData {
            table, index: Table::new(table),
            hero_ids: [("npc_dota_hero_phantom_assassin".into(), 44)].into(),
            npcs: [("phantomassassin".into(), "npc_dota_hero_phantom_assassin".into())].into(),
            units: [("npc_dota_hero_phantom_assassin".into(), "models/hero.vmdl".into())].into(),
            slot_texts: Default::default(), slot_order: Default::default(),
            persona_order: Default::default(), persona_all: Default::default(),
        }
    }

    #[test]
    fn catalog_contains_styles_and_arcana_refits_without_owned_inventory() {
        let text = catalog_text(&data());
        let picked = text.lines().find(|line| line.starts_with("quickdef|2|44|")).unwrap();
        for model in ["models/picked.vmdl", "models/picked_style.vmdl", "models/picked_refit.vmdl", "models/hero.vmdl"] {
            assert!(picked.split('|').nth(5).unwrap().split(',').any(|p| p == model));
        }
        assert!(text.lines().find(|line| line.starts_with("quickdef|1|")).unwrap().ends_with("|1|0"));
        assert!(!text.contains("quickdef|4|"));  // taunts retain their separate runtime path
        assert!(text.contains("quickdef|5|44|npc_dota_hero_phantom_assassin|shapeshift|"));
        assert!(text.contains("quickdef|6|44|npc_dota_hero_phantom_assassin|summon|"));
        assert!(!text.contains("quickdef|7|"));  // persona slots keep their separate path
    }

    #[test]
    fn catalog_emits_quick_ability_icons_including_styles() {
        let table = br#""items_game" { "items" {
            "14964" { "item_slot" "back" "used_by_heroes" { "npc_dota_hero_bane" "1" }
                "visuals" {
                    "asset_modifier0" { "type" "ability_icon" "asset" "bane_fiends_grip" "modifier" "bane/origin_of_the_unmaking/bane_fiends_grip" }
                    "asset_modifier1" { "type" "ability_icon" "asset" "bane_fiends_grip" "modifier" "bane/origin_of_the_unmaking/bane_fiends_grip_alt" "style" "1" }
                }
            }
            "99999" { "item_slot" "weapon_persona_1" "used_by_heroes" { "npc_dota_hero_bane" "1" }
                "visuals" {
                    "asset_modifier0" { "type" "ability_icon" "asset" "bane_enfeeble" "modifier" "bane/persona/enfeeble" }
                }
            }
        } }"#;
        let data = GameData {
            table, index: Table::new(table),
            hero_ids: [("npc_dota_hero_bane".into(), 3)].into(),
            npcs: [("bane".into(), "npc_dota_hero_bane".into())].into(),
            units: [("npc_dota_hero_bane".into(), "models/heroes/bane/bane.vmdl".into())].into(),
            slot_texts: Default::default(), slot_order: Default::default(),
            persona_order: Default::default(), persona_all: Default::default(),
        };
        let text = catalog_text(&data);
        assert!(text.contains("quickabilityicon|14964|3|back|-1|bane_fiends_grip|bane/origin_of_the_unmaking/bane_fiends_grip"));
        assert!(text.contains("quickabilityicon|14964|3|back|1|bane_fiends_grip|bane/origin_of_the_unmaking/bane_fiends_grip_alt"));
        assert!(!text.contains("quickabilityicon|99999|"));  // persona slots keep their separate path
    }

    #[test]
    fn selected_items_supply_native_loadout_even_without_a_body_item() {
        let data = data();
        let skin = Skin { name: "Picked".into(), hero: "Phantom Assassin".into(), slot: "weapon".into(), index: Some(2), ..Default::default() };
        let mut items = visuals::hero_items(&[&skin]);
        items[0].item.style = 1;
        assert_eq!(loadout_lines(&data, &items), vec!["loadout|44|npc_dota_hero_phantom_assassin|weapon|2|1"]);
        assert!(loadout_lines(&data, &[]).is_empty());
        assert_eq!(crate::styles::from_labels(&["3 / 3".into(), "@style=1".into()]), Some(1));
    }

    #[test]
    fn equipped_slot_metadata_contains_name_icon_and_row_position() {
        let mut data = data();
        data.slot_order.insert("npc_dota_hero_phantom_assassin".into(), vec!["weapon".into()]);
        data.slot_texts.insert(("npc_dota_hero_phantom_assassin".into(), "weapon".into()), vec!["Weapon".into(), "Оружие".into()]);
        let catalog = crate::catalog::Catalog { skins: vec![Skin {
            name: "Card without definition".into(), hero: "Phantom Assassin".into(), slot: "weapon".into(), index: Some(2),
            icon: Some("econ/items/test/weapon".into()), ..Default::default()
        }], ..Default::default() };
        let text = ui_lines(&data, &catalog);
        assert!(text.contains("quickui|2|44|PHANTOMASSASSIN|WEAPON,ОРУЖИЕ,#0|1|Card without definition|file://{images}/econ/items/test/weapon.png|common"));
    }

    #[test]
    fn a_set_requests_all_pieces_but_only_styled_items_get_the_set_style() {
        let catalog = crate::catalog::Catalog { skins: vec![
            Skin { id: "body".into(), index: Some(1), name: "Manifold Paradox".into(), hero: "Phantom Assassin".into(), slot: "weapon".into(), ..Default::default() },
            Skin { id: "head".into(), index: Some(2), name: "Unstyled Head".into(), hero: "Phantom Assassin".into(), slot: "head".into(), ..Default::default() },
            Skin { id: "taunt".into(), index: Some(3), slot: "taunt".into(), ..Default::default() },
        ], ..Default::default() };
        let styles = [("manifold paradox".into(), vec!["one".into(), "two".into(), "three".into()])].into();
        let rows = request_rows(&catalog, &["body".into(), "head".into(), "taunt".into()], Some(2), 123, Some(&styles));
        assert_eq!(rows, vec![
            (123, "1|@hero=Phantom Assassin\t@style=2".into()),
            (123, "2|@hero=Phantom Assassin\t@style=0".into()),
        ]);
    }

    #[test]
    #[ignore = "requires DOTA_GAME_DIR for a read-only schema check"]
    fn installed_quick_catalog_and_frock_refits() {
        let game = std::path::PathBuf::from(std::env::var_os("DOTA_GAME_DIR").unwrap());
        let data = crate::gamedata::load(&game).unwrap();
        let text = catalog_text(data);
        let frock = text.lines().find(|line| line.starts_with("quickdef|23697|39|npc_dota_hero_queenofpain|shoulder|")).unwrap();
        assert!(frock.contains("models/items/queenofpain/qop_2022_immortal/qop_2022_immortal_arcana_refit.vmdl"));
        assert!(text.contains("quickdef|7247|44|npc_dota_hero_phantom_assassin|weapon|"));
        assert!(text.lines().any(|l| l.starts_with("quickabilityicon|14964|3|head|-1|bane_fiends_grip|")));
        assert!(text.lines().any(|l| l.starts_with("quickabilityicon|7692|3|shoulder|0|bane_nightmare|")));
        assert!(text.lines().any(|l| l.starts_with("quickabilityicon|7692|3|shoulder|0|bane_nightmare_end|")));
        if let Some(assets) = std::env::var_os("DOTA_ASSETS_DIR") {
            let catalog = crate::catalog::Catalog::load(std::path::Path::new(&assets)).unwrap();
            let ui = ui_lines(data, &catalog);
            for (def, name) in [(6857, "Flourishing Lodestar"), (29573, "Flutterstep of the Crimson Witness")] {
                let row = ui.lines().find(|line| line.starts_with(&format!("quickui|{def}|58|ENCHANTRESS|"))).unwrap();
                assert!(row.contains(name) && row.contains("file://{images}/econ/items/enchantress/"));
            }
        }
        println!("{} immediate equip definitions, {} bytes", text.lines().count(), text.len());
    }
}
