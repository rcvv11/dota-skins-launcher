//! Indexes `items_game.txt` `visuals` blocks and builds model/particle/material override lists.

mod abilities;
mod equipment;
mod global;
mod hero;
mod models;
mod swaps;

pub use hero::{
    account_overrides, hero_overrides_and_glows, hero_overrides_and_glows_with_ability_fx, Glow,
};
pub use models::{all_unit_models, model_swaps};
pub use swaps::overrides;

use std::collections::HashMap;

use crate::catalog::Skin;
use crate::schema::{block_end, find_from, items_section, scalar};

/// The map's post-process material, used when no shader item is equipped.
pub const DEFAULT_MAP_SHADER: &str = "materials/dev/deferred_post_process.vmat";

/// The item whose courier models are the ones every player has by default.
const DEFAULT_COURIER: &str = "Default Courier";

/// An item looked up in the item table: by definition index, or by name when
/// the catalog has no index.
#[derive(Clone, Debug, PartialEq, Default)]
pub struct ItemRef {
    pub name: String,
    pub index: Option<u32>,
    /// Chosen style (`visuals` > `styles`), 0 = the item's default look.
    pub style: u32,
}

impl ItemRef {
    pub fn of(skin: &Skin) -> Self {
        Self {
            name: skin.name.clone(),
            index: skin.index,
            style: 0,
        }
    }
}

/// Sets each item's chosen style from the preset (`Profile::styles`).
pub fn with_styles(
    general: &mut [ItemRef],
    heroes: &mut [HeroItem],
    styles: &std::collections::BTreeMap<String, u32>,
) {
    for g in general.iter_mut() {
        g.style = styles.get(&g.name).copied().unwrap_or(0);
    }
    for h in heroes.iter_mut() {
        h.item.style = styles.get(&h.item.name).copied().unwrap_or(0);
    }
}

/// One `asset_modifier` of an item.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Modifier {
    pub kind: String,
    pub asset: Option<String>,
    pub modifier: Option<String>,
    /// Style the modifier belongs to (`"style"`), None = every style.
    pub style: Option<u32>,
    /// Material group on this modifier's model (distinct from cosmetic style).
    pub skin: Option<u32>,
    /// An `arcana_level` modifier's level (`"level"`).
    pub level: Option<u32>,
    /// A `bodygroup_visibility` modifier's choice index (`"value"`).
    pub value: Option<u32>,
    /// A particle's `"spawn_in_loadout_only"`: 1 the menu's (loadout) models only, 2 the
    /// game only (Razor's arcana: its `_game` effects next to the loadout ones).
    pub loadout: Option<u32>,
    /// A `particle_control_point` modifier's control point and value ("100 0 0": Manifold
    /// Paradox's third style is its blades' CP 26 at 100)
    pub control_point: Option<u32>,
    pub cp_position: Option<String>,
    /// Ability effects slot (`"apply_when_equipped_in_ability_effects_slot"`), e.g. 1..=4.
    pub ability_slot: Option<u32>,
}

/// Items of the preset that belong to no hero (map items, emblem excluded):
/// they are applied entirely from their table visuals.
pub fn general_items(chosen: &[&Skin]) -> Vec<ItemRef> {
    chosen
        .iter()
        .filter(|s| s.is_general() && s.files.is_empty() && !crate::catalog::is_emblem(&s.slot))
        .map(|s| ItemRef::of(s))
        .collect()
}

/// A hero item of the preset, with what is needed to find its slot's default item.
#[derive(Clone, Debug, PartialEq)]
pub struct HeroItem {
    pub item: ItemRef,
    /// Display names, as the catalog has them.
    pub heroes: Vec<String>,
    pub slot: String,
    /// `model_player` from the catalog (for its material groups).
    pub model: Option<String>,
    /// The catalog's other items of its hero and slot (see `with_siblings`).
    pub siblings: Vec<ItemRef>,
}

pub struct EquipDefinition {
    pub def: u32,
    pub npc: String,
    pub slot: String,
    pub assets: Vec<String>,
    pub restore_account: bool,
}

/// Hero items of the preset: their effects are applied on top of the model.
pub fn hero_items(chosen: &[&Skin]) -> Vec<HeroItem> {
    chosen
        .iter()
        .filter(|s| !s.is_general() && s.files.is_empty())
        .map(|s| HeroItem {
            item: ItemRef::of(s),
            heroes: s.hero_names().iter().map(|h| h.to_string()).collect(),
            slot: s.slot.clone(),
            model: s.model.clone(),
            siblings: Vec::new(),
        })
        .collect()
}

/// Each hero item's siblings: the items of its hero and slot the account wears
/// (`owned`, owned.rs). The game then loads that item's files, not the default
/// ones, and those take the picked item's too. Not the others: they keep their
/// own look on their wardrobe cards and try-ons.
pub fn with_siblings(
    items: &mut [HeroItem],
    catalog: &crate::catalog::Catalog,
    owned: &std::collections::HashSet<u32>,
) {
    for h in items.iter_mut() {
        if crate::catalog::is_body_slot(&h.slot) {
            continue;
        }
        let mut seen = std::collections::HashSet::new();
        h.siblings = h
            .heroes
            .iter()
            .flat_map(|hero| catalog.skins_for_hero(hero))
            .filter(|o| o.name != h.item.name && o.slot == h.slot && seen.insert(o.id.as_str()))
            .filter(|o| o.index.is_some_and(|i| owned.contains(&i)))
            .map(ItemRef::of)
            .collect();
    }
}

/// The quoted key right before the `{` at `open`.
fn key_before(text: &[u8], open: usize) -> Option<String> {
    let head = &text[..open];
    let end = head.iter().rposition(|&c| c == b'"')?;
    let start = head[..end].iter().rposition(|&c| c == b'"')?;
    Some(String::from_utf8_lossy(&head[start + 1..end]).into_owned())
}

/// `(key, open, close)` of every `"key" { ... }` child of the block at `(open, close)`.
fn children(text: &[u8], (open, close): (usize, usize)) -> Vec<(String, usize, usize)> {
    let mut out = Vec::new();
    let mut pos = open + 1;
    while pos < close {
        let Some(child_open) = crate::vdf::next_open_brace(text, pos, close) else {
            break;
        };
        let Some(child_close) = block_end(text, child_open).filter(|&c| c < close) else {
            break;
        };
        if let Some(key) = key_before(text, child_open) {
            out.push((key, child_open, child_close));
        }
        pos = child_close + 1;
    }
    out
}

/// The item table with its `"items"` blocks indexed once (the table is ~50 MB).
pub struct Table {
    text: std::sync::Arc<[u8]>,
    items: HashMap<String, (usize, usize)>,
    /// `(npc_dota_hero_*, slot)` -> the hero's `default_item` block for that slot.
    defaults: HashMap<(String, String), (usize, usize)>,
    /// `(type, asset) -> modifier` of the default courier: what a courier item replaces.
    couriers: HashMap<(String, String), String>,
    /// `npc_dota_hero_*` (lowercase) -> the items it uses: definition index and block.
    hero_items: HashMap<String, Vec<HeroItemBlock>>,
    /// `gem_items`, worked out once.
    gem_items: std::sync::OnceLock<Vec<String>>,
    taunt_defs: std::sync::OnceLock<Vec<(String, ItemRef)>>,
}

type HeroItemBlock = (u32, (usize, usize));

/// Ability effect slot (`1..=9`) -> `(first_known_ability_name, item_defs)`.
pub type AbilityEffectSlotMap = std::collections::BTreeMap<u32, (Option<String>, Vec<u32>)>;

impl Table {
    pub fn new(text: std::sync::Arc<[u8]>) -> Self {
        let slice: &[u8] = &text;
        let items = items_section(slice)
            .and_then(|open| Some((open, block_end(slice, open)?)))
            .map(|range| {
                children(slice, range)
                    .into_iter()
                    .map(|(key, open, close)| (key, (open, close)))
                    .collect()
            })
            .unwrap_or_default();
        let mut table = Self {
            text,
            items,
            defaults: HashMap::new(),
            couriers: HashMap::new(),
            hero_items: HashMap::new(),
            gem_items: std::sync::OnceLock::new(),
            taunt_defs: std::sync::OnceLock::new(),
        };
        let slice: &[u8] = &table.text;
        let mut defaults = HashMap::new();
        let mut hero_items: HashMap<String, Vec<HeroItemBlock>> = HashMap::new();
        for (key, &(open, close)) in &table.items {
            let block = &slice[open..=close];
            let Some(hero) = crate::schema::hero_of(block) else {
                continue;
            };
            if let Ok(index) = key.trim().parse::<u32>() {
                hero_items
                    .entry(hero.to_ascii_lowercase())
                    .or_default()
                    .push((index, (open, close)));
            }
            if !crate::schema::has_scalar(block, b"prefab", b"default_item") {
                continue;
            }
            // No `item_slot` means the schema default, "weapon".
            let slot = crate::schema::slot_of(block).unwrap_or_else(|| "weapon".into());
            let key = (hero.to_ascii_lowercase(), slot);
            match defaults.get(&key) {
                Some(&(o, _)) if o < open => {}
                _ => {
                    defaults.insert(key, (open, close));
                }
            }
        }
        table.defaults = defaults;
        for blocks in hero_items.values_mut() {
            blocks.sort_unstable();
        }
        table.hero_items = hero_items;
        let default = ItemRef {
            name: DEFAULT_COURIER.into(),
            index: None,
            style: 0,
        };
        table.couriers = table
            .modifiers(&default)
            .unwrap_or_default()
            .into_iter()
            .filter_map(|m| Some(((m.kind, m.asset?), m.modifier?)))
            .collect();
        table
    }

    /// The table's colours (top-level `colors`): key, `color_name`, `hex_color`, in
    /// table order (the prismatic gems' are the `unusual_*` ones).
    pub fn colors(&self) -> Vec<(String, String, String)> {
        let text: &[u8] = &self.text;
        let Some(at) = find_from(text, b"\n\t\"colors\"", 0) else {
            return Vec::new();
        };
        let Some(open) = crate::vdf::next_open_brace(text, at, text.len()) else {
            return Vec::new();
        };
        let Some(close) = block_end(text, open) else {
            return Vec::new();
        };
        children(text, (open, close))
            .into_iter()
            .filter_map(|(key, o, c)| {
                let body = &text[o..=c];
                Some((
                    key,
                    scalar(body, b"color_name")?,
                    scalar(body, b"hex_color")?,
                ))
            })
            .collect()
    }

    /// Cached list of items whose effects follow a prismatic gem (`affected_by_color_gems`).
    pub fn gem_items_slice(&self) -> &[String] {
        self.gem_items
            .get_or_init(|| self.find_gem_items())
            .as_slice()
    }

    /// `(name, def)` pairs for all prismatic-gem-capable items.
    pub fn gem_item_defs(&self) -> Vec<(String, u32)> {
        let text: &[u8] = &self.text;
        let mut out: Vec<(String, u32)> = Vec::new();
        let mut heroes = std::collections::HashSet::new();
        for (key, &(open, close)) in &self.items {
            let Ok(def) = key.trim().parse::<u32>() else {
                continue;
            };
            let block = &text[open..=close];
            if find_from(block, b"\"affected_by_color_gems\"", 0).is_none() {
                continue;
            }
            if let Some(name) = scalar(block, b"name") {
                out.push((name, def));
            }
            heroes.extend(crate::schema::hero_of(block).map(|h| h.to_ascii_lowercase()));
        }
        for hero in &heroes {
            for &(def, (open, close)) in self.hero_items.get(hero).into_iter().flatten() {
                let block = &text[open..=close];
                if crate::schema::slot_of(block).as_deref() == Some("hero_base")
                    && find_from(block, b"\"entity_model\"", 0).is_some()
                {
                    if let Some(name) = scalar(block, b"name") {
                        out.push((name, def));
                    }
                }
            }
        }
        for (key, def) in [("37161", 37161u32), ("6879", 6879u32), ("7380", 7380u32)] {
            if let Some(&(open, close)) = self.items.get(key) {
                if let Some(name) = scalar(&text[open..=close], b"name") {
                    out.push((name, def));
                }
            }
        }
        out.sort();
        out.dedup();
        out
    }

    fn find_gem_items(&self) -> Vec<String> {
        let mut names: Vec<String> = self
            .gem_item_defs()
            .into_iter()
            .map(|(name, _)| name)
            .collect();
        names.sort();
        names.dedup();
        names
    }

    /// The definition index of the hero's `default_item` for `slot` (the key before its block).
    pub fn default_def(&self, npc: &str, slot: &str) -> Option<u32> {
        let (open, _) = self.default_item(npc, slot)?;
        key_before(&self.text, open)?.trim().parse().ok()
    }

    /// The hero's `default_item` block for `slot` (first one in the table).
    fn default_item(&self, npc: &str, slot: &str) -> Option<(usize, usize)> {
        self.defaults
            .get(&(npc.to_ascii_lowercase(), slot.to_string()))
            .copied()
    }

    /// Byte range (`{` .. `}`) of the item's block.
    fn find(&self, item: &ItemRef) -> Option<(usize, usize)> {
        if let Some(i) = item.index {
            return self.items.get(&i.to_string()).copied();
        }
        self.items
            .values()
            .copied()
            .filter(|&(open, close)| {
                scalar(&self.text[open..=close], b"name")
                    .is_some_and(|n| n.eq_ignore_ascii_case(item.name.trim()))
            })
            .min_by_key(|&(open, _)| open)
    }

    /// The item's inventory icon (`image_inventory`, e.g. "econ/items/x/y").
    pub fn image_inventory(&self, item: &ItemRef) -> Option<String> {
        let (open, close) = self.find(item)?;
        scalar(&self.text[open..=close], b"image_inventory").filter(|s| !s.trim().is_empty())
    }

    /// Every `asset_modifier` in the item's `visuals`; `None` if the item is not in the table.
    pub fn modifiers(&self, item: &ItemRef) -> Option<Vec<Modifier>> {
        let mut mods = self.modifiers_in(self.find(item)?);
        // style-bound modifiers only for the chosen style
        mods.retain(|m| m.style.is_none_or(|s| s == item.style));
        Some(mods)
    }

    /// Additional wearable `.vmdl` paths declared by an item (`asset_modifier` with
    /// `"type" "additional_wearable"` or top-level `"additional_wearable"` scalar).
    pub fn additional_wearables(&self, item: &ItemRef) -> Vec<String> {
        let Some(block) = self.find(item) else {
            return Vec::new();
        };
        self.additional_wearables_in_block(block, Some(item.style))
    }

    /// Additional wearable `.vmdl` paths declared by a hero slot's `default_item`.
    pub fn default_additional_wearables(&self, npc: &str, slot: &str) -> Vec<String> {
        let Some(block) = self.default_item(npc, slot) else {
            return Vec::new();
        };
        self.additional_wearables_in_block(block, Some(0))
    }

    fn additional_wearables_in_block(
        &self,
        block: (usize, usize),
        style: Option<u32>,
    ) -> Vec<String> {
        let mut out = Vec::new();
        let (open, close) = block;
        if let Some(m) = scalar(&self.text[open..=close], b"additional_wearable") {
            let trimmed = m.trim();
            if trimmed.ends_with(".vmdl") {
                out.push(trimmed.to_string());
            }
        }
        for m in self.modifiers_in(block) {
            if let Some(s) = style {
                if m.style.is_some_and(|ms| ms != s) {
                    continue;
                }
            }
            if m.kind == "additional_wearable" {
                let cand = m.asset.as_deref().or(m.modifier.as_deref());
                if let Some(p) = cand.map(str::trim).filter(|p| p.ends_with(".vmdl")) {
                    if !out.iter().any(|x| x.eq_ignore_ascii_case(p)) {
                        out.push(p.to_string());
                    }
                }
            }
        }
        out
    }

    /// Bodygroup choices declared by an item (`bodygroup_visibility` / `bodygroup` modifiers):
    /// returns `(optional_target_vmdl, bodygroup_name, choice_index)`.
    pub fn bodygroup_choices(&self, item: &ItemRef) -> Vec<(Option<String>, String, u32)> {
        let mut out = Vec::new();
        let Some(mods) = self.modifiers(item) else {
            return out;
        };
        for m in mods {
            if m.kind == "bodygroup_visibility" {
                let Some(group) = m
                    .modifier
                    .as_deref()
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                else {
                    continue;
                };
                let target = m
                    .asset
                    .as_deref()
                    .map(str::trim)
                    .filter(|s| s.ends_with(".vmdl"))
                    .map(str::to_string);
                let choice = m.value.or(m.level).unwrap_or(1);
                out.push((target, group.to_string(), choice));
            } else if m.kind == "bodygroup" {
                let asset = m.asset.as_deref().map(str::trim).filter(|s| !s.is_empty());
                if let Some(a) = asset.filter(|s| s.ends_with(".vmdl")) {
                    if let Some(group) = m
                        .modifier
                        .as_deref()
                        .map(str::trim)
                        .filter(|s| !s.is_empty())
                    {
                        let choice = m.value.or(m.level).unwrap_or(1);
                        out.push((Some(a.to_string()), group.to_string(), choice));
                    }
                } else if let Some(group) = asset {
                    let choice = m
                        .value
                        .or_else(|| {
                            m.modifier
                                .as_deref()
                                .and_then(|v| v.trim().parse::<u32>().ok())
                        })
                        .or(m.level)
                        .unwrap_or(1);
                    out.push((None, group.to_string(), choice));
                }
            }
        }
        out
    }

    /// Every `asset_modifier` in the `visuals` of the block at `block`.
    fn modifiers_in(&self, block: (usize, usize)) -> Vec<Modifier> {
        let text: &[u8] = &self.text;
        let Some((_, v_open, v_close)) = children(text, block)
            .into_iter()
            .find(|(k, ..)| k.eq_ignore_ascii_case("visuals"))
        else {
            return Vec::new();
        };
        children(text, (v_open, v_close))
            .into_iter()
            .filter(|(k, ..)| k.to_ascii_lowercase().starts_with("asset_modifier"))
            .map(|(_, open, close)| {
                let body = &text[open..=close];
                Modifier {
                    kind: scalar(body, b"type").unwrap_or_default(),
                    asset: scalar(body, b"asset"),
                    modifier: scalar(body, b"modifier"),
                    style: scalar(body, b"style").and_then(|v| v.trim().parse().ok()),
                    skin: scalar(body, b"skin").and_then(|v| v.trim().parse().ok()),
                    level: scalar(body, b"level").and_then(|v| v.trim().parse().ok()),
                    value: scalar(body, b"value").and_then(|v| v.trim().parse().ok()),
                    loadout: scalar(body, b"spawn_in_loadout_only")
                        .and_then(|v| v.trim().parse().ok()),
                    control_point: scalar(body, b"control_point_number")
                        .and_then(|v| v.trim().parse().ok()),
                    cp_position: scalar(body, b"cp_position"),
                    ability_slot: scalar(body, b"apply_when_equipped_in_ability_effects_slot")
                        .and_then(|v| v.trim().parse().ok()),
                }
            })
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn selected_style_drives_models_icons_swaps_and_unplaced_glows() {
        let schema = br#""items" {
            "1" {
                "prefab" "default_item"
                "used_by_heroes" { "npc_dota_hero_test" "1" }
                "visuals" {
                    "asset_modifier" { "type" "particle_create" "modifier" "old.vpcf" }
                }
            }
            "2" {
                "name" "Item"
                "used_by_heroes" { "npc_dota_hero_test" "1" }
                "visuals" {
                    "styles" { "2" { "model_player" "blue.vmdl" } }
                    "asset_modifier0" { "type" "ability_icon" "asset" "Spell" "modifier" "base" }
                    "asset_modifier1" {
                        "type" "ability_icon" "asset" "Spell" "modifier" "blue"
                        "style" "2" "apply_when_equipped_in_ability_effects_slot" "1"
                    }
                    "asset_modifier2" { "type" "particle_create" "style" "1" "modifier" "red.vpcf" }
                    "asset_modifier3" { "type" "particle_create" "style" "2" "modifier" "blue.vpcf" }
                    "asset_modifier4" {
                        "type" "particle_create" "modifier" "extra.vpcf" "spawn_in_loadout_only" "2"
                    }
                }
            }
        }"#;
        let table = Table::new(std::sync::Arc::from(schema.as_slice()));
        let item = ItemRef {
            name: "Item".into(),
            index: Some(2),
            style: 2,
        };
        assert_eq!(table.style_model(&item).as_deref(), Some("blue.vmdl"));
        assert_eq!(
            table.ability_icons(&item),
            [("spell".into(), "blue".into())]
        );
        let npc = "npc_dota_hero_test";
        assert_eq!(table.default_def(npc, "weapon"), Some(1));
        assert_eq!(
            table.ability_effect_slots()[npc][&1],
            (Some("spell".into()), vec![2])
        );
        let worn = HeroItem {
            model: table.style_model(&item),
            item,
            heroes: vec!["Test".into()],
            slot: "weapon".into(),
            siblings: vec![],
        };
        let (swaps, glows) = hero_overrides_and_glows(
            &table,
            &[worn],
            &HashMap::new(),
            &HashMap::from([("test".into(), npc.into())]),
            &Default::default(),
        );
        assert_eq!(swaps.len(), 1);
        assert_eq!(swaps[0].dst, "old.vpcf_c");
        assert_eq!(swaps[0].src, "blue.vpcf_c");
        assert_eq!(glows.len(), 1);
        assert_eq!(glows[0].particle, "extra.vpcf");
        assert_eq!(glows[0].place, 2);
    }

    #[test]
    fn visual_skin_ignores_braces_in_strings_and_comments() {
        let raw = br#""items_game"
{
	"items"
	{
		"1234"
		{
			"name"		"Test Item"
			"visuals"
			{
				"note"		"contains { open brace"
				// { commented brace
				"skin"		"2"
				"asset_modifier0"
				{
					"type"		"particle"
					"skin"		"9"
				}
			}
		}
	}
}
"#;
        let table = Table::new(std::sync::Arc::from(raw.as_slice()));
        let item = ItemRef {
            name: "Test Item".into(),
            index: Some(1234),
            style: 0,
        };
        assert_eq!(table.visual_skin(&item), Some(2));
    }

    #[test]
    fn bodygroup_visibility_parses_asset_target_modifier_group_and_value_choice() {
        let raw = br#""items_game"
{
	"items"
	{
		"42"
		{
			"name"		"Tide Piece"
			"visuals"
			{
				"asset_modifier0"
				{
					"type"		"bodygroup_visibility"
					"asset"		"models/items/tidehunter/tidehunter_arcana/tidehunter_arcana.vmdl"
					"modifier"	"arm_l"
					"value"		"1"
				}
			}
		}
	}
}
"#;
        let table = Table::new(std::sync::Arc::from(raw.as_slice()));
        let item = ItemRef {
            name: "Tide Piece".into(),
            index: Some(42),
            style: 0,
        };
        assert_eq!(
            table.bodygroup_choices(&item),
            vec![(
                Some("models/items/tidehunter/tidehunter_arcana/tidehunter_arcana.vmdl".into()),
                "arm_l".into(),
                1
            )]
        );
    }
}
