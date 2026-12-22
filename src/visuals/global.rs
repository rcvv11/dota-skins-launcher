//! Weather, terrain, map materials and account-wide loadout items.

use super::{children, key_before, ItemRef, Table};
use crate::schema::scalar;

impl Table {
    /// `weather_type` of a weather item's `"type" "weather"` modifier.
    pub fn weather_type(&self, item: &ItemRef) -> Option<u32> {
        let text: &[u8] = &self.text;
        let block = self.find(item)?;
        let (_, v_open, v_close) = children(text, block)
            .into_iter()
            .find(|(k, ..)| k.eq_ignore_ascii_case("visuals"))?;
        children(text, (v_open, v_close))
            .into_iter()
            .find_map(|(_, open, close)| {
                let body = &text[open..=close];
                (scalar(body, b"type").as_deref() == Some("weather"))
                    .then(|| scalar(body, b"weather_type")?.trim().parse().ok())
                    .flatten()
            })
    }

    /// The materials a map effect item sets, `(map|portrait|post, material)`, from its
    /// `map_effect` modifiers (`map_shader`, `portrait_shader`, `post_effect_shader`).
    pub fn map_effects(&self, item: &ItemRef) -> Vec<(&'static str, String)> {
        let Some(mods) = self.modifiers(item) else {
            return Vec::new();
        };
        mods.into_iter()
            .filter(|m| m.kind == "map_effect")
            .filter_map(|m| {
                let kind = match m.asset.as_deref()? {
                    "map_shader" => "map",
                    "portrait_shader" => "portrait",
                    "post_effect_shader" => "post",
                    _ => return None,
                };
                let material = m.modifier?.trim().to_ascii_lowercase();
                material.ends_with(".vmat").then_some((kind, material))
            })
            .collect()
    }

    /// The map a terrain loads in place of the regular one, as map base names:
    /// `("dota", "dota_desert")` from its `map_override` (`maps/dota.vmap` ->
    /// `maps/dota_desert.vmap`).
    pub fn map_override(&self, item: &ItemRef) -> Option<(String, String)> {
        let m = self
            .modifiers(item)?
            .into_iter()
            .find(|m| m.kind == "map_override")?;
        let (from, to) = (
            map_base(m.asset.as_deref()?),
            map_base(m.modifier.as_deref()?),
        );
        (!from.is_empty() && !to.is_empty() && from != to).then_some((from, to))
    }

    /// The HUD skin an interface item puts on: the folder of its images
    /// (`resource/flash3/images/hud_skins/<skin>`), from its `hud_skin` modifier.
    pub fn hud_skin(&self, item: &ItemRef) -> Option<String> {
        let m = self
            .modifiers(item)?
            .into_iter()
            .find(|m| m.kind == "hud_skin")?;
        let skin = m.asset.or(m.modifier)?.trim().to_ascii_lowercase();
        (!skin.is_empty()).then_some(skin)
    }

    /// Global player-loadout items (`hero_id = 1000` in Dota 2) that the client reads
    /// directly via `GetItemInLoadout(1000, slot)`: announcers, mega-kill announcers,
    /// music packs, cursor packs, kill streak effects, multikill banners, loading screens,
    /// and versus screens. Returns `(slot_name, item_def)`.
    pub fn global_loadout_item(&self, item: &ItemRef) -> Option<(&'static str, u32)> {
        let (open, close) = self.find(item)?;
        let block = &self.text[open..=close];
        let slot = scalar(block, b"item_slot").map(|s| s.trim().to_ascii_lowercase());
        let prefab = scalar(block, b"prefab").map(|s| s.trim().to_ascii_lowercase());
        let kind = match (slot.as_deref(), prefab.as_deref()) {
            (Some("announcer"), _) | (None, Some("announcer")) => "announcer",
            (Some("mega_kills"), _) => "mega_kills",
            (Some("music"), _) | (_, Some("music")) => "music",
            (Some("cursor_pack"), _) | (_, Some("cursor_pack")) => "cursor_pack",
            (Some("streak_effect"), _) | (_, Some("streak_effect")) => "streak_effect",
            (Some("multikill_banner"), _) | (_, Some("multikill_banner")) => "multikill_banner",
            (Some("loading_screen"), _) | (_, Some("loading_screen")) => "loading_screen",
            (Some("versus_screen"), _) | (_, Some("versus_screen")) => "versus_screen",
            _ => return None,
        };
        let def = item
            .index
            .or_else(|| key_before(&self.text, open)?.trim().parse().ok())?;
        Some((kind, def))
    }

    /// The `dota_river_type` index (`1..=7`) of a River Vial item:
    /// 1=Chrome, 2=Dry, 3=Slime, 4=Oil, 5=Electric, 6=Potion, 7=Blood.
    pub fn river_type(&self, item: &ItemRef) -> Option<u32> {
        if let Some(id) = item.index {
            match id {
                17022 => return Some(1),
                17023 => return Some(2),
                17024 => return Some(3),
                17025 => return Some(4),
                17026 => return Some(5),
                17027 => return Some(6),
                17047 => return Some(7),
                _ => {}
            }
        }
        let n = item.name.trim().to_ascii_lowercase();
        if let Some(kind) = n.strip_prefix("river vial:") {
            return match kind.trim() {
                "chrome" => Some(1),
                "dry" => Some(2),
                "slime" => Some(3),
                "oil" => Some(4),
                "electric" | "electrified" => Some(5),
                "potion" => Some(6),
                "blood" => Some(7),
                _ => None,
            };
        }
        None
    }
}

/// `maps/dota.vmap` -> `dota`.
fn map_base(path: &str) -> String {
    let p = path.trim().replace('\\', "/").to_ascii_lowercase();
    let p = p.strip_prefix("maps/").unwrap_or(&p);
    p.strip_suffix(".vmap").unwrap_or(p).to_string()
}
