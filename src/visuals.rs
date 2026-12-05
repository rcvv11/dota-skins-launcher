//! Item visuals from the game's item table, turned into plain file overrides.
//!
//! An item's `visuals` say things like "unit X gets model Y", "particle A is
//! replaced by particle B" or "the map shader is material M". Copying Y over
//! the unit's default model (from `scripts/npc/npc_units.txt`), B over A, or M
//! over the default shader gives the same picture without touching the game
//! process. Map items (creeps, towers, couriers, wards, shaders…) are applied
//! entirely this way; hero items get their particle swaps (ability effects of
//! immortals and arcanas) on top of their model.

use std::collections::HashMap;

use crate::catalog::Skin;
use crate::extract::{compiled_path, Req, Skip};
use crate::schema::{block_end, find_from, items_section, scalar};

/// The map's post-process material, used when no shader item is equipped.
pub const DEFAULT_MAP_SHADER: &str = "materials/dev/deferred_post_process.vmat";
/// An effect that shows nothing (Twilight Schism's in place of Luna's glaive glow).
const NULL_FX: &str = "particles/error/null.vpcf";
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
        Self { name: skin.name.clone(), index: skin.index, style: 0 }
    }
}

/// Sets each item's chosen style from the preset (`Profile::styles`).
pub fn with_styles(general: &mut [ItemRef], heroes: &mut [HeroItem], styles: &std::collections::BTreeMap<String, u32>) {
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
    /// An `arcana_level` modifier's level (`"level"`).
    pub level: Option<u32>,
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
pub fn with_siblings(items: &mut [HeroItem], catalog: &crate::catalog::Catalog, owned: &std::collections::HashSet<u32>) {
    for h in items.iter_mut() {
        if crate::catalog::is_body_slot(&h.slot) {
            continue;
        }
        h.siblings = catalog
            .skins
            .iter()
            .filter(|o| o.name != h.item.name && o.slot == h.slot && o.hero_names().iter().any(|n| h.heroes.iter().any(|x| x == n)))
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
        let Some(child_open) = find_from(text, b"{", pos).filter(|&o| o < close) else { break };
        let Some(child_close) = block_end(text, child_open) else { break };
        if let Some(key) = key_before(text, child_open) {
            out.push((key, child_open, child_close));
        }
        pos = child_close + 1;
    }
    out
}

/// The item table with its `"items"` blocks indexed once (the table is ~50 MB).
pub struct Table<'a> {
    text: &'a [u8],
    items: HashMap<String, (usize, usize)>,
    /// `(npc_dota_hero_*, slot)` -> the hero's `default_item` block for that slot.
    defaults: HashMap<(String, String), (usize, usize)>,
    /// `(type, asset) -> modifier` of the default courier: what a courier item replaces.
    couriers: HashMap<(String, String), String>,
    /// `npc_dota_hero_*` (lowercase) -> the items it uses: definition index and block.
    hero_items: HashMap<String, Vec<(u32, (usize, usize))>>,
    /// `gem_items`, worked out once (a pass over the whole table: ~0.1 s every pick)
    gem_items: std::sync::OnceLock<Vec<String>>,
    taunt_defs: std::sync::OnceLock<Vec<(String, ItemRef)>>,
}

impl<'a> Table<'a> {
    pub fn new(text: &'a [u8]) -> Self {
        let items = items_section(text)
            .and_then(|open| Some((open, block_end(text, open)?)))
            .map(|range| {
                children(text, range)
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
        let mut defaults = HashMap::new();
        let mut hero_items: HashMap<String, Vec<(u32, (usize, usize))>> = HashMap::new();
        for (key, &(open, close)) in &table.items {
            let block = &text[open..=close];
            let Some(hero) = crate::schema::hero_of(block) else { continue };
            if let Ok(index) = key.trim().parse::<u32>() {
                hero_items.entry(hero.to_ascii_lowercase()).or_default().push((index, (open, close)));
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
        let default = ItemRef { name: DEFAULT_COURIER.into(), index: None, style: 0 };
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
        let text = self.text;
        let Some(at) = find_from(text, b"\n\t\"colors\"", 0) else { return Vec::new() };
        let Some(open) = find_from(text, b"{", at) else { return Vec::new() };
        let Some(close) = block_end(text, open) else { return Vec::new() };
        children(text, (open, close))
            .into_iter()
            .filter_map(|(key, o, c)| {
                let body = &text[o..=c];
                Some((key, scalar(body, b"color_name")?, scalar(body, b"hex_color")?))
            })
            .collect()
    }

    /// Items whose effects follow a prismatic gem (`affected_by_color_gems`), and the
    /// bodies (`hero_base` with an `entity_model`) of their heroes: a gem colours its
    /// hero, so their item pages offer one. Sorted, once each.
    pub fn gem_items(&self) -> Vec<String> {
        self.gem_items.get_or_init(|| self.find_gem_items()).clone()
    }

    fn find_gem_items(&self) -> Vec<String> {
        let text = self.text;
        let mut names = Vec::new();
        let mut heroes = std::collections::HashSet::new();
        for &(open, close) in self.items.values() {
            let block = &text[open..=close];
            if find_from(block, b"\"affected_by_color_gems\"", 0).is_none() {
                continue;
            }
            names.extend(scalar(block, b"name"));
            heroes.extend(crate::schema::hero_of(block).map(|h| h.to_ascii_lowercase()));
        }
        for hero in &heroes {
            for (_, (open, close)) in self.hero_items.get(hero).into_iter().flatten() {
                let block = &text[*open..=*close];
                if crate::schema::slot_of(block).as_deref() == Some("hero_base")
                    && find_from(block, b"\"entity_model\"", 0).is_some()
                {
                    names.extend(scalar(block, b"name"));
                }
            }
        }
        names.sort();
        names.dedup();
        names
    }

    /// The definition index of the hero's `default_item` for `slot` (the key before its block).
    pub fn default_def(&self, npc: &str, slot: &str) -> Option<u32> {
        let (open, _) = self.default_item(npc, slot)?;
        key_before(self.text, open)?.trim().parse().ok()
    }

    /// The hero's `default_item` block for `slot` (first one in the table).
    fn default_item(&self, npc: &str, slot: &str) -> Option<(usize, usize)> {
        self.defaults.get(&(npc.to_ascii_lowercase(), slot.to_string())).copied()
    }

    /// Byte range (`{` .. `}`) of the item's block.
    /// The item's inventory icon (`image_inventory`, e.g. "econ/items/x/y").
    pub fn image_inventory(&self, item: &ItemRef) -> Option<String> {
        let (open, close) = self.find(item)?;
        scalar(&self.text[open..=close], b"image_inventory").filter(|s| !s.trim().is_empty())
    }

    pub fn player_model(&self, item: &ItemRef) -> Option<String> {
        let (open, close) = self.find(item)?;
        scalar(&self.text[open..=close], b"model_player").filter(|p| p.ends_with(".vmdl"))
    }

    /// The item's icon in its chosen style: the style's alternate icon (`visuals` >
    /// `styles` > `<style>` > `alternate_icon` N, `alternate_icons` > N > `icon_path`),
    /// else its own icon.
    pub fn style_icon(&self, item: &ItemRef) -> Option<String> {
        let (open, close) = self.find(item)?;
        let text = self.text;
        let child = |range: (usize, usize), name: &str| {
            children(text, range).into_iter().find(|(k, ..)| k.eq_ignore_ascii_case(name)).map(|(_, o, c)| (o, c))
        };
        let alternate = (item.style > 0)
            .then(|| child((open, close), "visuals"))
            .flatten()
            .and_then(|v| {
                let style = child(v, "styles").and_then(|s| child(s, &item.style.to_string()))?;
                let n = scalar(&text[style.0..=style.1], b"alternate_icon")?;
                let icons = child(v, "alternate_icons").and_then(|a| child(a, n.trim()))?;
                scalar(&text[icons.0..=icons.1], b"icon_path")
            })
            .filter(|s| !s.trim().is_empty());
        alternate.or_else(|| self.image_inventory(item))
    }

    /// The item's rarity (`item_rarity`, lower case; "common" when it names none).
    pub fn rarity(&self, item: &ItemRef) -> Option<String> {
        let (open, close) = self.find(item)?;
        let rarity = scalar(&self.text[open..=close], b"item_rarity").map(|r| r.trim().to_ascii_lowercase());
        Some(rarity.filter(|r| !r.is_empty()).unwrap_or_else(|| "common".to_string()))
    }

    fn find(&self, item: &ItemRef) -> Option<(usize, usize)> {
        if let Some(i) = item.index {
            return self.items.get(&i.to_string()).copied();
        }
        self.items.values().copied().find(|&(open, close)| {
            scalar(&self.text[open..=close], b"name")
                .is_some_and(|n| n.eq_ignore_ascii_case(item.name.trim()))
        })
    }

    /// Whether the item's visuals say `"skip_model_combine" "1"`.
    pub fn skips_model_combine(&self, item: &ItemRef) -> bool {
        let text = self.text;
        let Some(block) = self.find(item) else { return false };
        children(text, block)
            .into_iter()
            .find(|(k, ..)| k.eq_ignore_ascii_case("visuals"))
            .is_some_and(|(_, open, close)| {
                scalar(&text[open..=close], b"skip_model_combine").is_some_and(|v| v.trim() == "1")
            })
    }

    /// `weather_type` of a weather item's `"type" "weather"` modifier.
    pub fn weather_type(&self, item: &ItemRef) -> Option<u32> {
        let text = self.text;
        let block = self.find(item)?;
        let (_, v_open, v_close) = children(text, block)
            .into_iter()
            .find(|(k, ..)| k.eq_ignore_ascii_case("visuals"))?;
        children(text, (v_open, v_close)).into_iter().find_map(|(_, open, close)| {
            let body = &text[open..=close];
            (scalar(body, b"type").as_deref() == Some("weather"))
                .then(|| scalar(body, b"weather_type")?.trim().parse().ok())
                .flatten()
        })
    }

    /// The material group the item's `visuals` pick (`"skin" "2"` right in
    /// `visuals`, not inside an `asset_modifier`).
    pub fn visual_skin(&self, item: &ItemRef) -> Option<u32> {
        let text = self.text;
        let block = self.find(item)?;
        let (_, v_open, v_close) = children(text, block)
            .into_iter()
            .find(|(k, ..)| k.eq_ignore_ascii_case("visuals"))?;
        // Blank out the nested blocks, then look for the key at the top level.
        let mut top = text[v_open + 1..v_close].to_vec();
        for (_, open, close) in children(text, (v_open, v_close)) {
            for b in &mut top[open - v_open - 1..=close - v_open - 1] {
                *b = b' ';
            }
        }
        // the chosen style's material group: a style-bound model_skin modifier (what the
        // game puts on the hero: Monkey King's arcana's third style is the body's "3", its
        // "styles" > "2" > "skin" says "2"), else "styles" > "<n>" > "skin"; else the
        // visuals' own "skin"
        for (_, o, c) in children(text, (v_open, v_close)) {
            let body = &text[o..=c];
            if scalar(body, b"type").as_deref() == Some("model_skin")
                && scalar(body, b"style").and_then(|v| v.trim().parse::<u32>().ok()) == Some(item.style)
            {
                if let Some(skin) = scalar(body, b"skin").and_then(|v| v.trim().parse().ok()) {
                    return Some(skin);
                }
            }
        }
        if let Some((_, s_open, s_close)) = children(text, (v_open, v_close))
            .into_iter()
            .find(|(k, ..)| k.eq_ignore_ascii_case("styles"))
        {
            if let Some((_, o, c)) = children(text, (s_open, s_close))
                .into_iter()
                .find(|(k, ..)| k.trim() == item.style.to_string())
            {
                if let Some(skin) = scalar(&text[o..=c], b"skin").and_then(|v| v.trim().parse().ok()) {
                    return Some(skin);
                }
            }
        }
        if let Some(skin) = scalar(&top, b"skin").and_then(|v| v.trim().parse().ok()) {
            return Some(skin);
        }
        // a model_skin modifier for every style (Legion Commander's Blades of Voth Domosh:
        // the body's group "1")
        children(text, (v_open, v_close)).into_iter().find_map(|(_, o, c)| {
            let body = &text[o..=c];
            (scalar(body, b"type").as_deref() == Some("model_skin") && scalar(body, b"style").is_none())
                .then(|| scalar(body, b"skin").and_then(|v| v.trim().parse().ok()))
                .flatten()
        })
    }

    /// Whether the item gives the hero another body in any of its styles (an
    /// `entity_model` modifier: Phantom Assassin's Manifold Paradox, Razor's Tormentor).
    pub fn gives_body(&self, item: &ItemRef) -> bool {
        self.find(item).is_some_and(|block| {
            let Some(npc) = crate::schema::hero_of(&self.text[block.0..=block.1]) else { return false };
            self.modifiers_in(block).iter().any(|m| {
                matches!(m.kind.as_str(), "entity_model" | "entity_clientside_model")
                    && m.asset.as_deref().is_some_and(|a| a.eq_ignore_ascii_case(&npc))
                    && m.modifier.as_deref().is_some_and(|p| p.ends_with(".vmdl"))
            })
        })
    }

    /// Definitions in a hero's wearable slot, independent of the inventory cache.
    pub fn slot_defs(&self, npc: &str, slot: &str) -> Vec<u32> {
        self.hero_items.get(&npc.to_ascii_lowercase()).into_iter().flatten()
            .filter(|(_, (open, close))| {
                crate::schema::slot_of(&self.text[*open..=*close]).as_deref().unwrap_or("weapon") == slot
            })
            .map(|(def, _)| *def)
            .collect()
    }

    /// Custom ability icons (`ability_icon` asset modifiers) for `item` in its
    /// chosen style: `(ability_name_lowercase, texture_modifier)`. Style-specific
    /// modifiers take precedence over unstyled fallbacks for the same ability.
    pub fn ability_icons(&self, item: &ItemRef) -> Vec<(String, String)> {
        self.ability_icons_matching(item, |_| true)
    }

    /// Like `ability_icons`, but only modifiers tagged for `ability_slot`.
    pub fn ability_icons_for_slot(&self, item: &ItemRef, ability_slot: u32) -> Vec<(String, String)> {
        self.ability_icons_matching(item, |m| m.ability_slot == Some(ability_slot))
    }

    /// Like `ability_icons`, skipping modifiers whose `ability_slot` is in `skip_slots`.
    pub fn ability_icons_skipping(&self, item: &ItemRef, skip_slots: &std::collections::HashSet<u32>) -> Vec<(String, String)> {
        if skip_slots.is_empty() {
            return self.ability_icons(item);
        }
        self.ability_icons_matching(item, |m| m.ability_slot.is_none_or(|s| !skip_slots.contains(&s)))
    }

    fn ability_icons_matching(&self, item: &ItemRef, keep: impl Fn(&Modifier) -> bool) -> Vec<(String, String)> {
        let Some(mods) = self.modifiers(item) else { return Vec::new() };
        let mut by_ability: std::collections::BTreeMap<String, (bool, String)> = std::collections::BTreeMap::new();
        for m in mods.into_iter().filter(|m| m.kind == "ability_icon" && keep(m)) {
            let Some(asset) = m.asset.as_deref().map(str::trim).filter(|s| !s.is_empty() && !s.contains('|')) else {
                continue;
            };
            let Some(modifier) = m.modifier.as_deref().map(str::trim).filter(|s| !s.is_empty() && !s.contains('|')) else {
                continue;
            };
            let key = asset.to_ascii_lowercase();
            let styled = m.style.is_some();
            match by_ability.get(&key) {
                Some((true, _)) if !styled => {}
                _ => {
                    by_ability.insert(key, (styled, modifier.to_string()));
                }
            }
        }
        by_ability.into_iter().map(|(k, (_, v))| (k, v)).collect()
    }

    /// Per hero (`npc_dota_hero_*`, lowercase): ability effect slot (`1..=9`) ->
    /// `(first_known_ability_name, item_defs)` across all non-default items.
    pub fn ability_effect_slots(
        &self,
    ) -> HashMap<String, std::collections::BTreeMap<u32, (Option<String>, Vec<u32>)>> {
        let mut out: HashMap<String, std::collections::BTreeMap<u32, (Option<String>, Vec<u32>)>> = HashMap::new();
        for (npc, items) in &self.hero_items {
            for &(def, block) in items {
                let body = &self.text[block.0..=block.1];
                if crate::schema::has_scalar(body, b"baseitem", b"1")
                    || crate::schema::has_scalar(body, b"prefab", b"default_item")
                {
                    continue;
                }
                let mut slots_seen: std::collections::BTreeMap<u32, Option<String>> = Default::default();
                for m in self.modifiers_in(block) {
                    let Some(slot) = m.ability_slot else { continue };
                    let supported = matches!(
                        m.kind.as_str(),
                        "particle" | "particle_clientside" | "ability_icon" | "entity_model" | "entity_clientside_model" | "model"
                    );
                    if !supported {
                        continue;
                    }
                    let entry = slots_seen.entry(slot).or_insert(None);
                    if entry.is_none() && m.kind == "ability_icon" {
                        if let Some(a) = m.asset.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
                            *entry = Some(a.to_ascii_lowercase());
                        }
                    }
                }
                if slots_seen.is_empty() {
                    continue;
                }
                let hero_map = out.entry(npc.clone()).or_default();
                for (slot, ability) in slots_seen {
                    let slot_entry = hero_map.entry(slot).or_insert_with(|| (None, Vec::new()));
                    if slot_entry.0.is_none() && ability.is_some() {
                        slot_entry.0 = ability;
                    }
                    if !slot_entry.1.contains(&def) {
                        slot_entry.1.push(def);
                    }
                }
            }
        }
        for slots in out.values_mut() {
            for (_, defs) in slots.values_mut() {
                defs.sort_unstable();
            }
        }
        out
    }

    /// Ability names that any item in `(npc, slot)` (in any style) can modify
    /// with an `ability_icon`: used to clear an account-owned immortal's custom
    /// icon when the preset replaces that slot with a plain item.
    pub fn slot_ability_icons(&self, npc: &str, slot: &str) -> Vec<String> {
        let mut out = Vec::new();
        for (_, (open, close)) in self.hero_items.get(&npc.to_ascii_lowercase()).into_iter().flatten() {
            let item_slot = crate::schema::slot_of(&self.text[*open..=*close]).unwrap_or_else(|| "weapon".into());
            if !item_slot.eq_ignore_ascii_case(slot) {
                continue;
            }
            for m in self.modifiers_in((*open, *close)) {
                if m.kind != "ability_icon" {
                    continue;
                }
                let Some(asset) = m.asset.as_deref().map(str::trim).filter(|s| !s.is_empty() && !s.contains('|')) else {
                    continue;
                };
                let key = asset.to_ascii_lowercase();
                if !out.contains(&key) {
                    out.push(key);
                }
            }
        }
        out.sort();
        out
    }

    /// Every `(def, npc, slot, style_opt, ability_name, modifier)` `ability_icon`
    /// across all hero items for the immediate-equip catalog (`equip_catalog.cfg`).
    pub fn all_ability_icon_defs(&self) -> Vec<(u32, String, String, Option<u32>, String, String)> {
        let mut out = Vec::new();
        for (npc, items) in &self.hero_items {
            for (def, block) in items {
                let slot = crate::schema::slot_of(&self.text[block.0..=block.1]).unwrap_or_else(|| "weapon".into());
                if !crate::schema::quick_equip_slot(&slot) {
                    continue;
                }
                for m in self.modifiers_in(*block) {
                    if m.kind != "ability_icon" {
                        continue;
                    }
                    let Some(asset) = m.asset.as_deref().map(str::trim).filter(|s| !s.is_empty() && !s.contains('|')) else {
                        continue;
                    };
                    let Some(modifier) = m.modifier.as_deref().map(str::trim).filter(|s| !s.is_empty() && !s.contains('|')) else {
                        continue;
                    };
                    out.push((*def, npc.clone(), slot.clone(), m.style, asset.to_ascii_lowercase(), modifier.to_string()));
                }
            }
        }
        out.sort_by(|a, b| (a.0, &a.1, a.3, &a.4).cmp(&(b.0, &b.1, b.3, &b.4)));
        out.dedup();
        out
    }

    /// Metadata for immediate local loadout changes; generated once per game build.
    pub fn equip_definitions(&self) -> Vec<EquipDefinition> {
        let mut out = Vec::new();
        for (npc, items) in &self.hero_items {
            let mut refits: HashMap<String, Vec<String>> = HashMap::new();
            for (_, block) in items {
                for m in self.modifiers_in(*block) {
                    if !matches!(m.kind.as_str(), "model" | "hero_model_change") { continue; }
                    if let (Some(asset), Some(model)) = (m.asset, m.modifier) {
                        if asset.ends_with(".vmdl") && model.ends_with(".vmdl") {
                            refits.entry(asset).or_default().push(model);
                        }
                    }
                }
            }
            for (def, block) in items {
                let restore_account = crate::schema::has_scalar(&self.text[block.0..=block.1], b"prefab", b"default_item");
                let slot = crate::schema::slot_of(&self.text[block.0..=block.1]).unwrap_or_else(|| "weapon".into());
                if !crate::schema::quick_equip_slot(&slot) { continue; }
                let item = ItemRef { index: Some(*def), ..Default::default() };
                let mut assets = self.style_models(*block);
                assets.extend(self.player_model(&item));
                assets.extend(self.modifiers_in(*block).into_iter().filter_map(|m| m.modifier)
                    .filter(|m| m.ends_with(".vmdl") || m.ends_with(".vpcf") || m.ends_with(".vmat")));
                let mut seen: std::collections::HashSet<String> = assets.iter().cloned().collect();
                let mut i = 0;
                while i < assets.len() {
                    if let Some(models) = refits.get(&assets[i]) {
                        for model in models {
                            if seen.insert(model.clone()) { assets.push(model.clone()); }
                        }
                    }
                    i += 1;
                }
                assets.sort();
                assets.dedup();
                out.push(EquipDefinition { def: *def, npc: npc.clone(), slot, assets, restore_account });
            }
        }
        out.sort_by(|a, b| (&a.npc, a.def).cmp(&(&b.npc, b.def)));
        out
    }

    /// Body-changing definitions in this slot, including items missing from an older catalog.
    /// Summoned units' entity models do not change the hero's body.
    pub fn body_defs(&self, npc: &str, slot: &str) -> Vec<u32> {
        self.slot_defs(npc, slot).into_iter()
            .filter(|def| {
                slot == "hero_base" || self.gives_body(&ItemRef { index: Some(*def), ..Default::default() })
            })
            .collect()
    }

    /// Definition metadata for runtime inventory lookup; does not depend on the .soc cache.
    pub fn taunt_definitions(&self) -> &[(String, ItemRef)] {
        self.taunt_defs.get_or_init(|| {
            let mut defs: Vec<u32> = self.items.keys().filter_map(|key| key.parse().ok()).collect();
            defs.sort_unstable();
            defs.into_iter().filter_map(|def| {
                let item = ItemRef { index: Some(def), ..Default::default() };
                let (open, close) = self.find(&item)?;
                let block = &self.text[open..=close];
                // Most real taunts inherit their slot from the "taunt" prefab
                // (PL's Pole Position has no item_slot in its own block).
                let slot = crate::schema::slot_of(block).or_else(|| {
                    scalar(block, b"prefab")?.split_whitespace().any(|p| p == "taunt").then(|| "taunt".into())
                })?;
                if slot != "taunt" && slot != "taunt_persona_1" { return None; }
                let npc = crate::schema::hero_of(block)?;
                Some((npc, ItemRef { name: scalar(block, b"name").unwrap_or_default(), ..item }))
            }).collect()
        })
    }

    /// Every `asset_modifier` in the item's `visuals`; `None` if the item is not in the table.
    pub fn modifiers(&self, item: &ItemRef) -> Option<Vec<Modifier>> {
        let mut mods = self.modifiers_in(self.find(item)?);
        // style-bound modifiers only for the chosen style
        mods.retain(|m| m.style.map_or(true, |s| s == item.style));
        Some(mods)
    }

    /// The models an item's styles give (`visuals` > `styles` > `N` > `model_player`).
    fn style_models(&self, block: (usize, usize)) -> Vec<String> {
        let text = self.text;
        let child = |range: (usize, usize), name: &str| {
            children(text, range).into_iter().find(|(k, ..)| k.eq_ignore_ascii_case(name)).map(|(_, o, c)| (o, c))
        };
        let Some(styles) = child(block, "visuals").and_then(|v| child(v, "styles")) else { return Vec::new() };
        let mut out: Vec<String> = Vec::new();
        for (_, open, close) in children(text, styles) {
            let body = &text[open..=close];
            for key in [&b"model_player"[..], b"model_player1", b"model_player2", b"model_player3"] {
                if let Some(m) = scalar(body, key).map(|m| m.trim().to_string()).filter(|m| m.ends_with(".vmdl")) {
                    if !out.contains(&m) {
                        out.push(m);
                    }
                }
            }
        }
        out
    }

    /// The model the item's chosen style gives instead of its usual one (`visuals` >
    /// `styles` > `<style>` > `model_player`), when that style has one.
    pub fn style_model(&self, item: &ItemRef) -> Option<String> {
        if item.style == 0 {
            return None;
        }
        let text = self.text;
        let child = |range: (usize, usize), name: &str| {
            children(text, range).into_iter().find(|(k, ..)| k.trim().eq_ignore_ascii_case(name)).map(|(_, o, c)| (o, c))
        };
        let styles = child(self.find(item)?, "visuals").and_then(|v| child(v, "styles"))?;
        let (open, close) = child(styles, &item.style.to_string())?;
        scalar(&text[open..=close], b"model_player").map(|m| m.trim().to_string()).filter(|m| m.ends_with(".vmdl"))
    }

    /// The materials a map effect item sets, `(map|portrait|post, material)`, from its
    /// `map_effect` modifiers (`map_shader`, `portrait_shader`, `post_effect_shader`).
    pub fn map_effects(&self, item: &ItemRef) -> Vec<(&'static str, String)> {
        let Some(mods) = self.modifiers(item) else { return Vec::new() };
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
        let m = self.modifiers(item)?.into_iter().find(|m| m.kind == "map_override")?;
        let (from, to) = (map_base(m.asset.as_deref()?), map_base(m.modifier.as_deref()?));
        (!from.is_empty() && !to.is_empty() && from != to).then_some((from, to))
    }

    /// The HUD skin an interface item puts on: the folder of its images
    /// (`resource/flash3/images/hud_skins/<skin>`), from its `hud_skin` modifier.
    pub fn hud_skin(&self, item: &ItemRef) -> Option<String> {
        let m = self.modifiers(item)?.into_iter().find(|m| m.kind == "hud_skin")?;
        let skin = m.asset.or(m.modifier)?.trim().to_ascii_lowercase();
        (!skin.is_empty()).then_some(skin)
    }

    /// Global player-loadout items (`hero_id = 1000` in Dota 2) that the client reads
    /// directly via `GetItemInLoadout(1000, slot)`: announcers, mega-kill announcers,
    /// and music packs. Returns `(slot_name, item_def)`.
    pub fn global_loadout_item(&self, item: &ItemRef) -> Option<(&'static str, u32)> {
        let (open, close) = self.find(item)?;
        let block = &self.text[open..=close];
        let slot = scalar(block, b"item_slot").map(|s| s.trim().to_ascii_lowercase());
        let prefab = scalar(block, b"prefab").map(|s| s.trim().to_ascii_lowercase());
        let kind = match (slot.as_deref(), prefab.as_deref()) {
            (Some("announcer"), _) => "announcer",
            (Some("mega_kills"), _) => "mega_kills",
            (Some("music"), _) | (_, Some("music")) => "music",
            (None, Some("announcer")) => "announcer",
            _ => return None,
        };
        let def = item.index.or_else(|| key_before(self.text, open)?.trim().parse().ok())?;
        Some((kind, def))
    }

    /// For each hero asset, the files the hero's items, in any style, put in its
    /// place: the player may wear one of those items. Keys are `p|<particle>` for
    /// particle swaps (item effects only, `particles/econ/...`) and `m|<asset>` for
    /// model ones (a model, the hero's body, a unit such as Lycan's wolves).
    /// Only the items of `owned` (the account's, owned.rs): the others keep their look.
    pub fn asset_variants(&self, npc: &str, owned: &std::collections::HashSet<u32>) -> HashMap<String, Vec<String>> {
        let mut out: HashMap<String, Vec<String>> = HashMap::new();
        for &(index, block) in self.hero_items.get(&npc.to_ascii_lowercase()).map(Vec::as_slice).unwrap_or(&[]) {
            if !owned.contains(&index) {
                continue;
            }
            for m in self.modifiers_in(block) {
                let Some(group) = variant_group(&m.kind) else { continue };
                let (Some(asset), Some(file)) = (m.asset, m.modifier) else { continue };
                let lower = file.to_ascii_lowercase();
                let fits = if group == "p" {
                    lower.ends_with(".vpcf") && lower.starts_with("particles/econ/")
                } else {
                    lower.ends_with(".vmdl")
                };
                if !fits {
                    continue;
                }
                let list = out.entry(format!("{group}|{}", asset.to_ascii_lowercase())).or_default();
                if !list.contains(&file) {
                    list.push(file);
                }
            }
        }
        out
    }

    /// Every `asset_modifier` in the `visuals` of the block at `block`.
    fn modifiers_in(&self, block: (usize, usize)) -> Vec<Modifier> {
        let text = self.text;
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
                        level: scalar(body, b"level").and_then(|v| v.trim().parse().ok()),
                        loadout: scalar(body, b"spawn_in_loadout_only").and_then(|v| v.trim().parse().ok()),
                        control_point: scalar(body, b"control_point_number").and_then(|v| v.trim().parse().ok()),
                        cp_position: scalar(body, b"cp_position"),
                        ability_slot: scalar(body, b"apply_when_equipped_in_ability_effects_slot")
                            .and_then(|v| v.trim().parse().ok()),
                    }
                })
                .collect()
    }

}

/// The kind of file swap a modifier is, for its variants: `p` a particle, `m` a model.
fn variant_group(kind: &str) -> Option<&'static str> {
    match kind {
        "particle" | "particle_clientside" => Some("p"),
        "model" | "hero_model_change" | "entity_model" | "entity_clientside_model" => Some("m"),
        _ => None,
    }
}

/// `maps/dota.vmap` -> `dota`.
fn map_base(path: &str) -> String {
    let p = path.trim().replace('\\', "/").to_ascii_lowercase();
    let p = p.strip_prefix("maps/").unwrap_or(&p);
    p.strip_suffix(".vmap").unwrap_or(p).to_string()
}

/// Unit name -> its `Model`, from `npc_units.txt` or a hero script. Also
/// gives `<unit>_variant_<n>` for `Model<n>` (Tiny's growth stages, which items
/// call `npc_dota_hero_tiny_variant_<n>`) and the `BaseClass` of a unit
/// (`npc_dota_lone_druid_bear` for `npc_dota_lone_druid_bear1`).
pub fn unit_models(script: &str) -> HashMap<String, String> {
    let mut out = HashMap::new();
    let mut bases: Vec<(String, String)> = Vec::new();
    let mut stack: Vec<String> = Vec::new();
    let mut pending: Option<String> = None;
    for line in script.lines() {
        let line = line.split("//").next().unwrap_or("").as_bytes();
        let mut i = 0;
        while i < line.len() {
            match line[i] {
                b'"' => {
                    let Some(len) = line[i + 1..].iter().position(|&c| c == b'"') else { break };
                    let word = String::from_utf8_lossy(&line[i + 1..i + 1 + len]).into_owned();
                    i += len + 2;
                    match pending.take() {
                        Some(key) if stack.len() == 2 => {
                            let unit = &stack[1];
                            let lower = key.to_ascii_lowercase();
                            if lower == "model" {
                                out.entry(format!("{unit}_variant_0")).or_insert(word.clone());
                                out.entry(unit.clone()).or_insert(word);
                            } else if let Some(n) = lower
                                .strip_prefix("model")
                                .filter(|n| !n.is_empty() && n.chars().all(|c| c.is_ascii_digit()))
                            {
                                if word.ends_with(".vmdl") {
                                    out.entry(format!("{unit}_variant_{n}")).or_insert(word);
                                }
                            } else if lower == "baseclass" {
                                bases.push((unit.clone(), word));
                            }
                        }
                        Some(_) => {}
                        None => pending = Some(word),
                    }
                    continue;
                }
                b'{' => stack.push(pending.take().unwrap_or_default()),
                b'}' => {
                    pending = None;
                    stack.pop();
                }
                _ => {}
            }
            i += 1;
        }
    }
    for (unit, base) in bases {
        if let Some(model) = out.get(&unit).cloned() {
            out.entry(base).or_insert(model);
        }
    }
    out
}

/// The model of the unit an item names. Items and unit scripts number levels
/// differently (`npc_dota_venomancer_plague_ward_1` vs `..._plague_ward`,
/// `npc_dota_lycan_wolf` vs `npc_dota_lycan_wolf1`), so the level suffix is
/// tried both ways.
fn unit_model<'u>(units: &'u HashMap<String, String>, asset: &str) -> Option<&'u String> {
    if let Some(m) = units.get(asset) {
        return Some(m);
    }
    let base = asset.trim_end_matches(|c: char| c.is_ascii_digit());
    if base.len() < asset.len() {
        if let Some(m) = units.get(base.trim_end_matches('_')) {
            return Some(m);
        }
    }
    let mut levels: Vec<(&String, &String)> = units
        .iter()
        .filter(|(k, _)| {
            k.strip_prefix(asset)
                .map(|rest| rest.trim_start_matches('_'))
                .is_some_and(|rest| !rest.is_empty() && rest.chars().all(|c| c.is_ascii_digit()))
        })
        .collect();
    levels.sort();
    levels.first().map(|(_, m)| *m)
}

/// Unit and hero name -> its `Model`, from `npc_units.txt` and the hero scripts
/// in the game's pak (heroes are what arcanas like Bladeform Legacy swap).
pub fn all_unit_models(game_dir: &std::path::Path) -> Result<HashMap<String, String>, String> {
    let scripts = crate::vpk::read_matching(game_dir, |p| {
        p == "scripts/npc/npc_units.txt"
            || p.strip_prefix("scripts/npc/heroes/").is_some_and(|f| f.ends_with(".txt"))
    })?;
    let mut out = HashMap::new();
    for bytes in scripts.values() {
        for (unit, model) in unit_models(&String::from_utf8_lossy(bytes)) {
            out.entry(unit).or_insert(model);
        }
    }
    Ok(out)
}

/// Compiled `asset -> modifier` of the hero items' `model` swaps.
pub fn model_swaps(table: &Table, items: &[HeroItem]) -> HashMap<String, String> {
    let mut out = HashMap::new();
    for h in items {
        for m in table.modifiers(&h.item).unwrap_or_default() {
            if m.kind != "model" {
                continue;
            }
            let (Some(asset), Some(modifier)) = (m.asset, m.modifier) else { continue };
            if asset.ends_with(".vmdl") && modifier.ends_with(".vmdl") {
                out.entry(compiled_path(&asset)).or_insert(compiled_path(&modifier));
            }
        }
    }
    out
}

/// File overrides from the items' visuals. With `report_empty`, items with
/// nothing a file can swap are returned as skipped (map items); without it
/// they are silently left as they are (hero items, already applied by model).
pub fn overrides(
    table: &Table,
    items: &[ItemRef],
    units: &HashMap<String, String>,
    report_empty: bool,
) -> (Vec<Req>, Vec<Skip>) {
    overrides_with_filter(table, items, units, report_empty, |_, _| true)
}

fn modifier_dst(m: &Modifier, units: &HashMap<String, String>, couriers: &HashMap<(String, String), String>) -> Option<String> {
    let (asset, modifier) = (m.asset.as_deref()?, m.modifier.as_deref()?);
    match m.kind.as_str() {
        "entity_model" | "entity_clientside_model" if modifier.ends_with(".vmdl") => {
            unit_model(units, asset).cloned()
        }
        "particle" | "particle_clientside" if asset.ends_with(".vpcf") && modifier.ends_with(".vpcf") => {
            Some(asset.to_string())
        }
        "model" | "hero_model_change" if asset.ends_with(".vmdl") && modifier.ends_with(".vmdl") => {
            Some(asset.to_string())
        }
        "map_effect" if asset == "map_shader" && modifier.ends_with(".vmat") => {
            Some(DEFAULT_MAP_SHADER.to_string())
        }
        "courier" | "courier_flying" if modifier.ends_with(".vmdl") => {
            couriers.get(&(m.kind.clone(), asset.to_string())).cloned()
        }
        _ => None,
    }
}

fn overrides_with_filter(
    table: &Table,
    items: &[ItemRef],
    units: &HashMap<String, String>,
    report_empty: bool,
    keep_mod: impl Fn(usize, &Modifier) -> bool,
) -> (Vec<Req>, Vec<Skip>) {
    let couriers = &table.couriers;
    let mut reqs = Vec::new();
    let mut skipped = Vec::new();
    for (idx, item) in items.iter().enumerate() {
        let Some(mods) = table.modifiers(item) else {
            if report_empty {
                skipped.push(Skip::new(&item.name, crate::tr!("нет в таблице предметов игры", "not in the game's item table")));
            }
            continue;
        };
        let before = reqs.len();
        // A terrain is mostly its map, which no file swap can change.
        let whole_map = mods.iter().any(|m| m.kind == "map_override");
        for m in mods {
            if !keep_mod(idx, &m) {
                continue;
            }
            let Some(modifier) = m.modifier.as_deref() else { continue };
            let Some(dst) = modifier_dst(&m, units, couriers) else { continue };
            let (src, dst) = (compiled_path(modifier), compiled_path(&dst));
            if src != dst {
                reqs.push(Req { id: item.name.clone(), src, dst });
            }
        }
        if report_empty && (reqs.len() == before || whole_map) {
            skipped.push(Skip::new(&item.name, crate::tr!("нет замен, которые можно сделать файлами", "nothing a file can replace")));
        }
    }
    (reqs, skipped)
}

/// Particle and summon-model overrides for explicit per-ability effect picks
/// (independent of worn wearables), plus overrides over account-owned items
/// modifying the same ability slot.
pub fn ability_effect_overrides(
    table: &Table,
    picks: &[crate::ability_fx::AbilityEffectPick],
    units: &HashMap<String, String>,
    npcs: &HashMap<String, String>,
    owned: &std::collections::HashSet<u32>,
) -> Vec<Req> {
    let mut reqs = Vec::new();
    for pick in picks {
        let Some(mods) = table.modifiers(&pick.item) else { continue };
        let mut chosen_by_dst: Vec<(String, String)> = Vec::new();
        for m in mods {
            if m.ability_slot != Some(pick.slot) {
                continue;
            }
            let Some(modifier) = m.modifier.as_deref() else { continue };
            let Some(dst) = modifier_dst(&m, units, &table.couriers) else { continue };
            let (src, dst_c) = (compiled_path(modifier), compiled_path(&dst));
            if src != dst_c {
                reqs.push(Req { id: pick.item.name.clone(), src: src.clone(), dst: dst_c.clone() });
                chosen_by_dst.push((dst_c, src));
            }
        }
        if chosen_by_dst.is_empty() {
            continue;
        }
        let Some(npc) = npcs.get(&crate::schema::norm(&pick.hero)) else { continue };
        for &(def, block) in table.hero_items.get(&npc.to_ascii_lowercase()).map(Vec::as_slice).unwrap_or(&[]) {
            if !owned.contains(&def) || pick.item.index == Some(def) {
                continue;
            }
            for m in table.modifiers_in(block) {
                if m.ability_slot != Some(pick.slot) {
                    continue;
                }
                let Some(owned_mod) = m.modifier.as_deref() else { continue };
                let Some(dst) = modifier_dst(&m, units, &table.couriers) else { continue };
                let dst_c = compiled_path(&dst);
                let owned_c = compiled_path(owned_mod);
                if let Some((_, want_src)) = chosen_by_dst.iter().find(|(d, _)| *d == dst_c) {
                    if *want_src != owned_c {
                        reqs.push(Req { id: pick.item.name.clone(), src: want_src.clone(), dst: owned_c });
                    }
                }
            }
        }
    }
    reqs
}

/// Hero particles spawned in a match (the loadout-preview ones left out). A
/// preset shows an item in its default style, so other styles' ones too.
fn hero_particles(mods: &[Modifier]) -> Vec<&str> {
    mods.iter()
        .filter(|m| m.kind == "particle_create" && m.asset.as_deref() != Some("npc_dota_loadout_generic"))
        .filter_map(|m| m.modifier.as_deref())
        .filter(|p| p.ends_with(".vpcf"))
        .collect()
}

/// File overrides for hero items, on top of their model: their particle swaps,
/// and their own particles in place of the ones the slot's default item spawns
/// (e.g. the Survivor blade glow instead of the default glaive glow, which
/// would otherwise float around the new model).
#[cfg(test)]
pub fn hero_overrides(
    table: &Table,
    items: &[HeroItem],
    units: &HashMap<String, String>,
    npcs: &HashMap<String, String>,
    owned: &std::collections::HashSet<u32>,
) -> Vec<Req> {
    hero_overrides_and_glows(table, items, units, npcs, owned).0
}

/// A glow an item creates that no file swap could place (the slot's default
/// item creates none): the DLL creates it on the hero in a match.
#[derive(Debug, Clone, PartialEq)]
pub struct Glow {
    pub npc: String,
    pub particle: String,
    /// The item it belongs to (its name, as in the swap requests) and the item's
    /// `model_player`: in the game the glow hangs on that model.
    pub item: String,
    pub model: Option<String>,
    /// Where the item spawns it (`Modifier::loadout`): 0 everywhere, 1 the menu's models
    /// (and the strategy screen's) only, 2 the game only.
    pub place: u32,
}

/// `hero_overrides`, plus the item glows left without a place. `owned`: the items
/// the account wears (owned.rs), whose files take the picked items' too.
pub fn hero_overrides_and_glows(
    table: &Table,
    items: &[HeroItem],
    units: &HashMap<String, String>,
    npcs: &HashMap<String, String>,
    owned: &std::collections::HashSet<u32>,
) -> (Vec<Req>, Vec<Glow>) {
    hero_overrides_and_glows_with_ability_fx(table, items, &[], units, npcs, owned)
}

/// Like `hero_overrides_and_glows`, also applying explicit per-ability effect picks
/// and suppressing the replaced ability slots on worn items for the same hero.
pub fn hero_overrides_and_glows_with_ability_fx(
    table: &Table,
    items: &[HeroItem],
    ability_effects: &[crate::ability_fx::AbilityEffectPick],
    units: &HashMap<String, String>,
    npcs: &HashMap<String, String>,
    owned: &std::collections::HashSet<u32>,
) -> (Vec<Req>, Vec<Glow>) {
    let mut overridden_slots: HashMap<String, std::collections::HashSet<u32>> = HashMap::new();
    for p in ability_effects {
        overridden_slots
            .entry(crate::schema::norm(&p.hero))
            .or_default()
            .insert(p.slot);
    }
    let refs: Vec<ItemRef> = items.iter().map(|h| h.item.clone()).collect();
    let mut reqs = ability_effect_overrides(table, ability_effects, units, npcs, owned);
    let (worn_reqs, _) = overrides_with_filter(table, &refs, units, false, |idx, m| {
        let Some(slot) = m.ability_slot else { return true };
        !items[idx]
            .heroes
            .iter()
            .any(|h| overridden_slots.get(&crate::schema::norm(h)).is_some_and(|s| s.contains(&slot)))
    });
    reqs.extend(worn_reqs);
    let mut glows = Vec::new();
    // files the picked items show themselves: never a sibling's place to fill
    let mut keep: std::collections::HashSet<String> = reqs.iter().map(|r| r.src.clone()).collect();
    for h in items {
        if let Some(mods) = table.modifiers(&h.item) {
            keep.extend(hero_particles(&mods).into_iter().map(compiled_path));
        }
        if let Some(m) = h.model.as_deref().filter(|m| m.trim().ends_with(".vmdl")) {
            keep.insert(compiled_path(m));
        }
    }
    let mut sibling_reqs = Vec::new();
    for h in items {
        let Some(mods) = table.modifiers(&h.item) else { continue };
        let own = hero_particles(&mods);
        // How many of the item's glows already took a default item's place.
        let mut placed = 0;
        for hero in &h.heroes {
            let Some(npc) = npcs.get(&crate::schema::norm(hero)) else { continue };
            let Some(block) = table.default_item(npc, &h.slot) else { continue };
            let defaults = table.modifiers_in(block);
            let defaults = hero_particles(&defaults);
            placed = placed.max(defaults.len().min(own.len()));
            for (src, dst) in own.iter().zip(defaults) {
                let (src, dst) = (compiled_path(src), compiled_path(dst));
                if src != dst {
                    reqs.push(Req { id: h.item.name.clone(), src, dst });
                }
            }
        }
        // The account wears its own item there: the default item's effects never show,
        // only that item's do, so only as many glows have a place as it has effects
        // (Chrononaut Continuum, a weapon without any, left Mace of Aeons' glow unseen)
        if !h.siblings.is_empty() {
            let theirs = h
                .siblings
                .iter()
                .filter_map(|s| table.find(s))
                .map(|b| {
                    let mods = table.modifiers_in(b);
                    let mut seen = std::collections::HashSet::new();
                    hero_particles(&mods).into_iter().filter(|p| seen.insert(p.to_ascii_lowercase())).count()
                })
                .max()
                .unwrap_or(0);
            placed = placed.min(theirs);
        }
        sibling_reqs.extend(sibling_overrides(table, h, &own[..placed], &keep));
        // Glows no default item's effect stands in for: the DLL creates them on
        // the hero, always, as the item does. (An item that blanks out a hero
        // effect, like Twilight Schism turning Luna's luna_ambient_moon_glaive
        // into null.vpcf, keeps that blank: putting its glow in that effect's
        // place showed it only while Moon Glaive was learned, never in the menu.)
        for particle in own.iter().skip(placed) {
            for hero in &h.heroes {
                if let Some(npc) = npcs.get(&crate::schema::norm(hero)) {
                    let place = mods
                        .iter()
                        .find(|m| m.kind == "particle_create" && m.modifier.as_deref() == Some(*particle))
                        .and_then(|m| m.loadout)
                        .filter(|p| *p == 1 || *p == 2)
                        .unwrap_or(0);
                    glows.push(Glow {
                        npc: npc.clone(),
                        particle: particle.to_string(),
                        item: h.item.name.clone(),
                        model: h.model.clone(),
                        place,
                    });
                }
            }
        }
    }
    sibling_reqs.extend(body_model_restores(table, items, units, npcs, &reqs, &keep));
    let variants = variant_overrides(table, items, npcs, &reqs, owned);
    reqs.extend(variants);
    for r in sibling_reqs {
        if !reqs.iter().any(|q| q.dst == r.dst) {
            reqs.push(r);
        }
    }
    (reqs, glows)
}

/// The player's own item in the slot (a sibling: another item of the hero and
/// slot) instead of the default one: the game loads its files, not the default's.
/// Its usual model takes the picked one already (`extract::same_slot_items`), and
/// here its models in other styles too. Its effects take the picked item's that
/// went in the default item's place (`placed`), the rest show nothing: the DLL
/// creates the picked item's other glows itself. `keep`: files never replaced.
fn sibling_overrides(
    table: &Table,
    h: &HeroItem,
    placed: &[&str],
    keep: &std::collections::HashSet<String>,
) -> Vec<Req> {
    let mut out = Vec::new();
    let model = h.model.as_deref().map(str::trim).filter(|m| m.ends_with(".vmdl")).map(compiled_path);
    for sib in &h.siblings {
        let Some(block) = table.find(sib) else { continue };
        if let Some(model) = &model {
            for m in table.style_models(block) {
                let dst = compiled_path(&m);
                if &dst != model && !keep.contains(&dst) {
                    out.push(Req { id: h.item.name.clone(), src: model.clone(), dst });
                }
            }
        }
        let mods = table.modifiers_in(block);
        let mut seen = std::collections::HashSet::new();
        let theirs: Vec<&str> = hero_particles(&mods).into_iter().filter(|p| seen.insert(p.to_ascii_lowercase())).collect();
        for (i, fx) in theirs.iter().enumerate() {
            let dst = compiled_path(fx);
            let src = compiled_path(placed.get(i).copied().unwrap_or(NULL_FX));
            if dst != src && !keep.contains(&dst) {
                out.push(Req { id: h.item.name.clone(), src, dst });
            }
        }
    }
    out
}

/// An owned arcana can still supply its body and refitted pieces even when the
/// preset picks an ordinary weapon. Replace those models with the preset's look
/// (or the original model when that slot is untouched), in every arcana style.
fn body_model_restores(
    table: &Table,
    items: &[HeroItem],
    units: &HashMap<String, String>,
    npcs: &HashMap<String, String>,
    reqs: &[Req],
    keep: &std::collections::HashSet<String>,
) -> Vec<Req> {
    let mut desired = HashMap::new();
    for h in items {
        for hero in &h.heroes {
            let Some(npc) = npcs.get(&crate::schema::norm(hero)) else { continue };
            let Some((open, close)) = table.default_item(npc, &h.slot) else { continue };
            if let (Some(base), Some(model)) = (scalar(&table.text[open..=close], b"model_player"), &h.model) {
                desired.insert(compiled_path(&base), compiled_path(model));
            }
        }
    }
    // Explicit body/refit modifiers take precedence over a slot's model.
    desired.extend(reqs.iter().filter(|r| r.dst.ends_with(".vmdl_c")).map(|r| (r.dst.clone(), r.src.clone())));
    let mut out = Vec::new();
    let mut seen = std::collections::HashSet::new();
    for h in items {
        for sib in h.siblings.iter().filter(|s| table.gives_body(s)) {
            let Some(block) = table.find(sib) else { continue };
            for m in table.modifiers_in(block) {
                let (Some(asset), Some(model)) = (m.asset.as_deref(), m.modifier.as_deref()) else { continue };
                if !model.ends_with(".vmdl") { continue; }
                let base = match m.kind.as_str() {
                    "entity_model" | "entity_clientside_model" if h.heroes.iter().any(|hero| {
                        npcs.get(&crate::schema::norm(hero)).is_some_and(|npc| npc.eq_ignore_ascii_case(asset))
                    }) => units.get(asset).map(String::as_str),
                    "model" | "hero_model_change" if asset.ends_with(".vmdl") => Some(asset),
                    _ => None,
                };
                let Some(base) = base else { continue };
                let base = compiled_path(base);
                let src = desired.get(&base).cloned().unwrap_or(base);
                let dst = compiled_path(model);
                if src != dst && !keep.contains(&dst) && seen.insert(dst.clone()) {
                    out.push(Req { id: h.item.name.clone(), src, dst });
                }
            }
        }
    }
    out
}

/// In-match fallbacks for body-changing items the account may have equipped.
/// Unlike the ordinary owned-item overrides, these must not depend on .soc:
/// Dota can keep wearing Manifold Paradox even when that cache is empty.
pub fn account_overrides(
    table: &Table,
    items: &[HeroItem],
    units: &HashMap<String, String>,
    npcs: &HashMap<String, String>,
    reqs: &[Req],
) -> Vec<Req> {
    let keep: std::collections::HashSet<String> = reqs.iter().map(|r| r.src.clone()).collect();
    let mut candidates = items.to_vec();
    let mut out = Vec::new();
    for h in &mut candidates {
        h.siblings.clear();
        if crate::catalog::is_body_slot(&h.slot) || crate::catalog::is_persona_slot(&h.slot) || table.gives_body(&h.item) {
            continue;
        }
        let mut defs = std::collections::BTreeSet::new();
        for hero in &h.heroes {
            if let Some(npc) = npcs.get(&crate::schema::norm(hero)) {
                defs.extend(table.body_defs(npc, &h.slot));
            }
        }
        h.siblings = defs.into_iter().filter(|d| Some(*d) != h.item.index)
            .map(|def| ItemRef { index: Some(def), ..Default::default() }).collect();
        // Resolve styles and model refits exactly as the main override plan did.
        let base = h.model.clone();
        let defaults: std::collections::HashSet<String> = h.heroes.iter().filter_map(|hero| {
            let npc = npcs.get(&crate::schema::norm(hero))?;
            let (open, close) = table.default_item(npc, &h.slot)?;
            Some(compiled_path(&scalar(&table.text[open..=close], b"model_player")?))
        }).collect();
        h.model = reqs.iter().find(|r| r.id == h.item.name && defaults.contains(&r.dst))
            .map(|r| r.src.trim_end_matches("_c").to_string())
            .or_else(|| table.style_model(&h.item)).or(base);
        if let Some(model) = &h.model {
            let src = compiled_path(model);
            for sibling in &h.siblings {
                if let Some(arcana) = table.player_model(sibling) {
                    let dst = compiled_path(&arcana);
                    if src != dst && !keep.contains(&dst) {
                        out.push(Req { id: h.item.name.clone(), src: src.clone(), dst });
                    }
                }
            }
        }
        out.extend(sibling_overrides(table, h, &[], &keep));
    }
    out.extend(body_model_restores(table, &candidates, units, npcs, reqs, &keep));
    out
}

/// The player's own items: one of theirs (a bought weapon, or the picked item in
/// another style, worn or in the ability effects slot) puts its own particle in
/// place of a hero particle, or its own model in place of a hero model, body or
/// unit (Lycan's wolves), and the game then loads that file, not the hero's. So the
/// picked item's file takes those files too (Luna's TI9 glaive owned in its default
/// style kept her attack purple under the picked crimson one). After the item's own
/// swaps; a picked item's own file is never overwritten.
fn variant_overrides(
    table: &Table,
    items: &[HeroItem],
    npcs: &HashMap<String, String>,
    reqs: &[Req],
    owned: &std::collections::HashSet<u32>,
) -> Vec<Req> {
    let picked: std::collections::HashSet<&str> = reqs.iter().map(|r| r.src.as_str()).collect();
    let mut variants: HashMap<String, HashMap<String, Vec<String>>> = HashMap::new();
    let mut out: Vec<Req> = Vec::new();
    for h in items {
        let Some(mods) = table.modifiers(&h.item) else { continue };
        for m in &mods {
            let Some(group) = variant_group(&m.kind) else { continue };
            let (Some(asset), Some(modifier)) = (m.asset.as_deref(), m.modifier.as_deref()) else { continue };
            let ext = if group == "p" { ".vpcf" } else { ".vmdl" };
            if !modifier.ends_with(ext) || (group == "p" && !asset.ends_with(".vpcf")) {
                continue;
            }
            let src = compiled_path(modifier);
            let key = format!("{group}|{}", asset.to_ascii_lowercase());
            for hero in &h.heroes {
                let Some(npc) = npcs.get(&crate::schema::norm(hero)) else { continue };
                let of_hero = variants.entry(npc.clone()).or_insert_with(|| table.asset_variants(npc, owned));
                for other in of_hero.get(&key).map(Vec::as_slice).unwrap_or(&[]) {
                    let dst = compiled_path(other);
                    if dst != src && !picked.contains(dst.as_str()) && !out.iter().any(|r| r.dst == dst) {
                        out.push(Req { id: h.item.name.clone(), src: src.clone(), dst });
                    }
                }
            }
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    const TABLE: &str = r#""items_game"
{
	"items"
	{
		"595"
		{
			"name"		"Default Courier"
			"prefab"		"courier"
			"visuals"
			{
				"asset_modifier0"
				{
					"type"		"courier"
					"modifier"		"models/props_gameplay/donkey.vmdl"
					"asset"		"radiant"
				}
				"asset_modifier1"
				{
					"type"		"courier_flying"
					"modifier"		"models/props_gameplay/donkey_wings.vmdl"
					"asset"		"radiant"
				}
			}
		}
		"19014"
		{
			"name"		"Dire Nemestice Creeps"
			"prefab"		"dire_creeps"
			"visuals"
			{
				"asset_modifier"
				{
					"type"		"entity_clientside_model"
					"asset"		"npc_dota_creep_badguys_melee"
					"modifier"		"models/creeps/lane_creeps/creep_bad_melee/creep_bad_melee_crystal.vmdl"
					"replace_animations"		"1"
				}
				"asset_modifier"
				{
					"type"		"particle_clientside"
					"asset"		"particles/siege_fx/siege_bad_death_01.vpcf"
					"modifier"		"particles/econ/creeps/x/death.vpcf"
				}
				"asset_modifier"
				{
					"type"		"portrait_game"
					"asset"		"npc_dota_creep_badguys_melee"
					"modifier"
					{
						"PortraitFOV"		"16"
					}
				}
			}
		}
		"500"
		{
			"name"		"Some Teleport"
			"prefab"		"teleport_effect"
			"visuals"
			{
				"asset_modifier0"
				{
					"type"		"particle"
					"asset"		"particles/items2_fx/teleport_start.vpcf"
					"modifier"		"particles/econ/events/x/teleport_start_x.vpcf"
				}
			}
		}
		"18713"
		{
			"name"		"Aghanim's Labyrinth Shader Effect"
			"prefab"		"map_effect"
			"visuals"
			{
				"asset_modifier0"
				{
					"type"		"map_effect"
					"asset"		"map_shader"
					"modifier"		"materials/dev/deferred_post_process_aghanim_bp.vmat"
				}
			}
		}
		"700"
		{
			"name"		"Some Courier"
			"prefab"		"courier"
			"visuals"
			{
				"asset_modifier0"
				{
					"type"		"courier"
					"modifier"		"models/items/courier/x/x.vmdl"
					"asset"		"radiant"
				}
				"asset_modifier1"
				{
					"type"		"courier_flying"
					"modifier"		"models/items/courier/x/x_flying.vmdl"
					"asset"		"radiant"
				}
			}
		}
		"600"
		{
			"name"		"Music"
			"prefab"		"music"
		}
	}
}
"#;

    const UNITS: &str = "\"DOTAUnits\"\n{\n\t\"Version\"\t\"1\"\n\t\"npc_dota_creep_badguys_melee\"\n\t{\n\t\t\"Model\"\t\"models/creeps/lane_creeps/creep_bad_melee/creep_bad_melee.vmdl\" // base\n\t\t\"Creature\"\n\t\t{\n\t\t\t\"Model\"\t\"nested.vmdl\"\n\t\t}\n\t}\n}\n";

    fn item(name: &str, index: Option<u32>) -> ItemRef {
        ItemRef { name: name.into(), index, style: 0 }
    }

    fn pairs(reqs: &[Req]) -> Vec<(&str, &str)> {
        reqs.iter().map(|r| (r.src.as_str(), r.dst.as_str())).collect()
    }

    #[test]
    fn replacing_owned_pa_arcana_restores_body_refits_and_particles() {
        let table = Table::new(include_bytes!("testdata/loadout_items.txt"));
        let mut weapon = HeroItem {
            item: item("Hell's Usher", Some(8000)), heroes: vec!["Phantom Assassin".into()],
            slot: "weapon".into(), model: Some("models/items/phantom_assassin/hells_guide/hells_guide.vmdl".into()),
            siblings: vec![item("Manifold Paradox", Some(7247))],
        };
        let npcs = [("phantomassassin".into(), "npc_dota_hero_phantom_assassin".into())].into();
        let units = [("npc_dota_hero_phantom_assassin".into(), "models/heroes/phantom_assassin/phantom_assassin.vmdl".into())].into();
        let owned = [7247].into();
        let (reqs, _) = hero_overrides_and_glows(&table, &[weapon.clone()], &units, &npcs, &owned);
        let pairs = pairs(&reqs);
        for body in ["pa_arcana", "pa_arcana_alt"] {
            assert!(pairs.contains(&("models/heroes/phantom_assassin/phantom_assassin.vmdl_c",
                format!("models/heroes/phantom_assassin/{body}.vmdl_c").as_str())));
        }
        assert!(pairs.contains(&("models/heroes/phantom_assassin/phantom_assassin_helmet.vmdl_c",
            "models/heroes/phantom_assassin/pa_arcana_helmet.vmdl_c")));
        assert!(pairs.contains(&("particles/error/null.vpcf_c", "particles/econ/pa/arcana.vpcf_c")));

        // A selected helmet wins over the refit's original, and another selected
        // body wins over the classic body. Never reset a model the preset uses.
        let helmet = HeroItem { item: item("Picked Helmet", Some(8001)), slot: "head".into(),
            model: Some("models/items/phantom_assassin/picked/helmet.vmdl".into()), siblings: vec![], ..weapon.clone() };
        let costume = HeroItem { item: item("Picked Costume", Some(8002)), slot: "costume".into(),
            model: None, siblings: vec![], ..weapon.clone() };
        let (reqs, _) = hero_overrides_and_glows(&table, &[weapon.clone(), helmet, costume], &units, &npcs, &owned);
        assert!(reqs.iter().any(|r| r.dst.ends_with("pa_arcana_helmet.vmdl_c") && r.src.ends_with("picked/helmet.vmdl_c")));
        assert!(reqs.iter().any(|r| r.dst.ends_with("pa_arcana.vmdl_c") && r.src.ends_with("picked/body.vmdl_c")));
        weapon.siblings.clear();
        let (reqs, _) = hero_overrides_and_glows(&table, &[weapon], &units, &npcs, &Default::default());
        assert!(reqs.is_empty(), "an unequipped arcana must keep its own preview");
    }

    #[test]
    fn account_arcana_fallbacks_work_without_owned_items_or_siblings() {
        let table = Table::new(include_bytes!("testdata/loadout_items.txt"));
        let weapon = HeroItem {
            item: item("Hell's Usher", Some(8000)), heroes: vec!["Phantom Assassin".into()],
            slot: "weapon".into(), model: Some("models/items/phantom_assassin/hells_guide/hells_guide.vmdl".into()), siblings: vec![],
        };
        let npcs = [("phantomassassin".into(), "npc_dota_hero_phantom_assassin".into())].into();
        let units = [("npc_dota_hero_phantom_assassin".into(), "models/heroes/phantom_assassin/phantom_assassin.vmdl".into())].into();
        let rules = account_overrides(&table, &[weapon.clone()], &units, &npcs, &[]);
        assert!(rules.iter().any(|r| r.dst.ends_with("pa_arcana_weapons.vmdl_c") && r.src.ends_with("hells_guide.vmdl_c")));
        assert!(rules.iter().any(|r| r.dst.ends_with("pa_arcana.vmdl_c") && r.src.ends_with("phantom_assassin.vmdl_c")));
        assert!(rules.iter().any(|r| r.dst.ends_with("arcana.vpcf_c") && r.src == "particles/error/null.vpcf_c"));
        let styled = [Req { id: weapon.item.name.clone(), dst: "models/heroes/phantom_assassin/phantom_assassin_weapon.vmdl_c".into(),
            src: "models/items/phantom_assassin/picked/style2.vmdl_c".into() }];
        let rules = account_overrides(&table, &[weapon.clone()], &units, &npcs, &styled);
        assert!(rules.iter().any(|r| r.dst.ends_with("pa_arcana_weapons.vmdl_c") && r.src.ends_with("style2.vmdl_c")));
        let arcana = HeroItem { item: item("Manifold Paradox", Some(7247)), ..weapon };
        assert!(account_overrides(&table, &[arcana], &units, &npcs, &[]).is_empty());
        assert!(account_overrides(&table, &[], &units, &npcs, &[]).is_empty());
    }

    #[test]
    fn unit_models_take_the_top_level_model() {
        let u = unit_models(UNITS);
        assert_eq!(
            u.get("npc_dota_creep_badguys_melee").map(String::as_str),
            Some("models/creeps/lane_creeps/creep_bad_melee/creep_bad_melee.vmdl")
        );
        assert_eq!(u.len(), 2, "unit + its _variant_0");
    }

    #[test]
    fn unit_lookup_tries_level_suffixes() {
        let units: HashMap<String, String> = [
            ("npc_dota_venomancer_plague_ward".to_string(), "ward.vmdl".to_string()),
            ("npc_dota_lycan_wolf2".to_string(), "wolf2.vmdl".to_string()),
            ("npc_dota_lycan_wolf1".to_string(), "wolf1.vmdl".to_string()),
        ]
        .into();
        assert_eq!(unit_model(&units, "npc_dota_venomancer_plague_ward_3").map(String::as_str), Some("ward.vmdl"));
        assert_eq!(unit_model(&units, "npc_dota_lycan_wolf").map(String::as_str), Some("wolf1.vmdl"));
        assert_eq!(unit_model(&units, "npc_dota_lycan"), None);
    }

    #[test]
    fn unit_models_know_variants_and_base_classes() {
        let tiny = "\"DOTAHeroes\"
{
	\"npc_dota_hero_tiny\"
	{
		\"Model\"	\"t1.vmdl\"
		\"Model1\"	\"t2.vmdl\"
		\"ModelScale\"	\"0.93\"
	}
	\"npc_dota_lone_druid_bear1\"
	{
		\"Model\"	\"bear.vmdl\"
		\"BaseClass\"	\"npc_dota_lone_druid_bear\"
	}
}
";
        let u = unit_models(tiny);
        assert_eq!(u.get("npc_dota_hero_tiny_variant_0").map(String::as_str), Some("t1.vmdl"));
        assert_eq!(u.get("npc_dota_hero_tiny_variant_1").map(String::as_str), Some("t2.vmdl"));
        assert_eq!(u.get("npc_dota_lone_druid_bear").map(String::as_str), Some("bear.vmdl"));
        assert!(!u.contains_key("npc_dota_hero_tiny_variant_scale"));
    }

    #[test]
    fn map_items_become_file_overrides() {
        let units = unit_models(UNITS);
        let table = Table::new(TABLE.as_bytes());
        let items = [
            item("Dire Nemestice Creeps", Some(19014)),
            item("Some Teleport", None),
            item("Aghanim's Labyrinth Shader Effect", Some(18713)),
            item("Some Courier", Some(700)),
            item("Music", Some(600)),
            item("Missing", Some(1)),
        ];
        let (reqs, skipped) = overrides(&table, &items, &units, true);
        assert_eq!(
            pairs(&reqs),
            vec![
                (
                    "models/creeps/lane_creeps/creep_bad_melee/creep_bad_melee_crystal.vmdl_c",
                    "models/creeps/lane_creeps/creep_bad_melee/creep_bad_melee.vmdl_c"
                ),
                ("particles/econ/creeps/x/death.vpcf_c", "particles/siege_fx/siege_bad_death_01.vpcf_c"),
                ("particles/econ/events/x/teleport_start_x.vpcf_c", "particles/items2_fx/teleport_start.vpcf_c"),
                (
                    "materials/dev/deferred_post_process_aghanim_bp.vmat_c",
                    "materials/dev/deferred_post_process.vmat_c"
                ),
                ("models/items/courier/x/x.vmdl_c", "models/props_gameplay/donkey.vmdl_c"),
                ("models/items/courier/x/x_flying.vmdl_c", "models/props_gameplay/donkey_wings.vmdl_c"),
            ]
        );
        let names: Vec<&str> = skipped.iter().map(|s| s.name.as_str()).collect();
        assert_eq!(names, vec!["Music", "Missing"]);
    }

    #[test]
    fn hero_particles_replace_the_default_items() {
        let text = r#""items_game"
{
	"items"
	{
		"1"
		{
			"name"		"Anti-Mage's Glaive"
			"prefab"		"default_item"
			"item_slot"		"weapon"
			"used_by_heroes"
			{
				"npc_dota_hero_antimage"		"1"
			}
			"visuals"
			{
				"asset_modifier0"
				{
					"type"		"particle_create"
					"modifier"		"particles/units/heroes/hero_antimage/antimage_blade_primary.vpcf"
				}
			}
		}
		"8734"
		{
			"name"		"Blade of the Survivor"
			"prefab"		"wearable"
			"item_slot"		"weapon"
			"visuals"
			{
				"asset_modifier0"
				{
					"type"		"particle_create"
					"modifier"		"particles/econ/items/antimage/godeater/blade_primary_godeater.vpcf"
				}
				"asset_modifier1"
				{
					"type"		"particle"
					"asset"		"particles/units/heroes/hero_antimage/antimage_blink_start.vpcf"
					"modifier"		"particles/econ/items/antimage/godeater/blink_start.vpcf"
				}
			}
		}
	}
}
"#;
        let table = Table::new(text.as_bytes());
        let npcs: HashMap<String, String> =
            [("antimage".to_string(), "npc_dota_hero_antimage".to_string())].into();
        let item = HeroItem {
            item: item("Blade of the Survivor", Some(8734)),
            heroes: vec!["Anti-Mage".into()],
            slot: "weapon".into(),
            model: None,
            siblings: Vec::new(),
        };
        let reqs = hero_overrides(&table, &[item], &HashMap::new(), &npcs, &Default::default());
        assert_eq!(
            pairs(&reqs),
            vec![
                (
                    "particles/econ/items/antimage/godeater/blink_start.vpcf_c",
                    "particles/units/heroes/hero_antimage/antimage_blink_start.vpcf_c"
                ),
                (
                    "particles/econ/items/antimage/godeater/blade_primary_godeater.vpcf_c",
                    "particles/units/heroes/hero_antimage/antimage_blade_primary.vpcf_c"
                ),
            ]
        );
    }

    #[test]
    fn blanked_hero_effect_stays_blank_and_the_glow_is_created() {
        let text = r#""items_game"
{
	"items"
	{
		"9000"
		{
			"name"		"Twilight Schism"
			"prefab"		"wearable"
			"item_slot"		"weapon"
			"visuals"
			{
				"asset_modifier"
				{
					"type"		"particle_create"
					"modifier"		"particles/econ/items/luna/ti9/weapon_ambient.vpcf"
				}
				"asset_modifier"
				{
					"type"		"particle"
					"asset"		"particles/units/heroes/hero_luna/luna_ambient_moon_glaive.vpcf"
					"modifier"		"particles/error/null.vpcf"
				}
			}
		}
	}
}
"#;
        let table = Table::new(text.as_bytes());
        assert_eq!(table.visual_skin(&item("Twilight Schism", Some(9000))), None);
        let schism = HeroItem {
            item: item("Twilight Schism", Some(9000)),
            heroes: vec!["Luna".into()],
            slot: "weapon".into(),
            model: None,
            siblings: Vec::new(),
        };
        let npcs: HashMap<String, String> = [("luna".to_string(), "npc_dota_hero_luna".to_string())].into();
        let (reqs, glows) = hero_overrides_and_glows(&table, &[schism], &HashMap::new(), &npcs, &Default::default());
        assert_eq!(
            pairs(&reqs),
            vec![("particles/error/null.vpcf_c", "particles/units/heroes/hero_luna/luna_ambient_moon_glaive.vpcf_c")]
        );
        assert_eq!(
            glows.iter().map(|g| (g.npc.as_str(), g.particle.as_str())).collect::<Vec<_>>(),
            vec![("npc_dota_hero_luna", "particles/econ/items/luna/ti9/weapon_ambient.vpcf")]
        );
    }

    #[test]
    fn owned_items_particles_take_the_picked_one() {
        let text = r#""items_game"
{
	"items"
	{
		"100"
		{
			"name"		"Luna TI9 Glaive"
			"prefab"		"wearable"
			"item_slot"		"weapon"
			"used_by_heroes"
			{
				"npc_dota_hero_luna"		"1"
			}
			"visuals"
			{
				"asset_modifier"
				{
					"type"		"particle"
					"asset"		"particles/units/heroes/hero_luna/luna_base_attack.vpcf"
					"modifier"		"particles/econ/items/luna/ti9/base_attack.vpcf"
				}
			}
		}
		"101"
		{
			"name"		"Luna TI9 Glaive Crimson"
			"prefab"		"wearable"
			"item_slot"		"weapon"
			"used_by_heroes"
			{
				"npc_dota_hero_luna"		"1"
			}
			"visuals"
			{
				"asset_modifier"
				{
					"type"		"particle"
					"asset"		"particles/units/heroes/hero_luna/luna_base_attack.vpcf"
					"modifier"		"particles/econ/items/luna/ti9/crimson_base_attack.vpcf"
				}
			}
		}
		"102"
		{
			"name"		"Drow Bow"
			"prefab"		"wearable"
			"item_slot"		"weapon"
			"used_by_heroes"
			{
				"npc_dota_hero_drow_ranger"		"1"
			}
			"visuals"
			{
				"asset_modifier"
				{
					"type"		"particle"
					"asset"		"particles/units/heroes/hero_luna/luna_base_attack.vpcf"
					"modifier"		"particles/econ/items/drow/bow/attack.vpcf"
				}
			}
		}
	}
}
"#;
        let table = Table::new(text.as_bytes());
        let crimson = HeroItem {
            item: item("Luna TI9 Glaive Crimson", Some(101)),
            heroes: vec!["Luna".into()],
            slot: "weapon".into(),
            model: None,
            siblings: Vec::new(),
        };
        let npcs: HashMap<String, String> = [("luna".to_string(), "npc_dota_hero_luna".to_string())].into();
        // the account wears the default-style glaive (100), not the Drow bow
        let reqs = hero_overrides(&table, &[crimson], &HashMap::new(), &npcs, &[100u32, 102].into_iter().collect());
        assert!(hero_overrides(&table, &[HeroItem {
            item: item("Luna TI9 Glaive Crimson", Some(101)),
            heroes: vec!["Luna".into()],
            slot: "weapon".into(),
            model: None,
            siblings: Vec::new(),
        }], &HashMap::new(), &npcs, &Default::default()).len() == 1, "nothing the account does not wear");
        assert_eq!(
            pairs(&reqs),
            vec![
                ("particles/econ/items/luna/ti9/crimson_base_attack.vpcf_c", "particles/units/heroes/hero_luna/luna_base_attack.vpcf_c"),
                // the same glaive in its default style, if the player owns it; not another hero's item
                ("particles/econ/items/luna/ti9/crimson_base_attack.vpcf_c", "particles/econ/items/luna/ti9/base_attack.vpcf_c"),
            ]
        );
    }

    #[test]
    fn terrain_map_and_hud_skin() {
        let text = r#""items_game"
{
	"items"
	{
		"11339"
		{
			"name"		"Desert Terrain"
			"prefab"		"terrain"
			"visuals"
			{
				"asset_modifier0"
				{
					"type"		"map_override"
					"asset"		"maps/dota.vmap"
					"modifier"		"maps/dota_desert.vmap"
					"style"		"0"
				}
			}
		}
		"10149"
		{
			"name"		"Dreamleague"
			"prefab"		"hud_skin"
			"visuals"
			{
				"asset_modifier1"
				{
					"type"		"hud_skin"
					"asset"		"Dreamleague"
					"modifier"		"day_night"
				}
			}
		}
	}
}
"#;
        let table = Table::new(text.as_bytes());
        assert_eq!(table.map_override(&item("Desert Terrain", Some(11339))), Some(("dota".into(), "dota_desert".into())));
        assert_eq!(table.hud_skin(&item("Dreamleague", Some(10149))), Some("dreamleague".into()));
        assert_eq!(table.hud_skin(&item("Desert Terrain", Some(11339))), None);
    }

    #[test]
    fn an_owned_item_in_the_slot_takes_the_picked_one() {
        let text = r#""items_game"
{
	"items"
	{
		"1"
		{
			"name"		"Lycan's Blades"
			"prefab"		"default_item"
			"item_slot"		"weapon"
			"used_by_heroes"
			{
				"npc_dota_hero_lycan"		"1"
			}
			"visuals"
			{
				"asset_modifier0"
				{
					"type"		"particle_create"
					"modifier"		"particles/units/heroes/hero_lycan/blades_glow.vpcf"
				}
			}
		}
		"10"
		{
			"name"		"Picked Blades"
			"prefab"		"wearable"
			"item_slot"		"weapon"
			"used_by_heroes"
			{
				"npc_dota_hero_lycan"		"1"
			}
			"visuals"
			{
				"asset_modifier0"
				{
					"type"		"particle_create"
					"modifier"		"particles/econ/items/lycan/picked/glow.vpcf"
				}
				"asset_modifier1"
				{
					"type"		"particle_create"
					"modifier"		"particles/econ/items/lycan/picked/glow2.vpcf"
				}
				"asset_modifier2"
				{
					"type"		"entity_model"
					"asset"		"npc_dota_lycan_wolf1"
					"modifier"		"models/items/lycan/picked/wolf.vmdl"
				}
			}
		}
		"11"
		{
			"name"		"Owned Blades"
			"prefab"		"wearable"
			"item_slot"		"weapon"
			"used_by_heroes"
			{
				"npc_dota_hero_lycan"		"1"
			}
			"visuals"
			{
				"asset_modifier0"
				{
					"type"		"particle_create"
					"modifier"		"particles/econ/items/lycan/owned/glow.vpcf"
				}
				"asset_modifier1"
				{
					"type"		"particle_create"
					"modifier"		"particles/econ/items/lycan/owned/sparks.vpcf"
				}
				"asset_modifier2"
				{
					"type"		"entity_model"
					"asset"		"npc_dota_lycan_wolf1"
					"modifier"		"models/items/lycan/owned/wolf.vmdl"
				}
				"styles"
				{
					"0"
					{
						"name"		"plain"
					}
					"1"
					{
						"name"		"gold"
						"model_player"		"models/items/lycan/owned/blades_gold.vmdl"
					}
				}
			}
		}
	}
}
"#;
        let table = Table::new(text.as_bytes());
        let picked = HeroItem {
            item: item("Picked Blades", Some(10)),
            heroes: vec!["Lycan".into()],
            slot: "weapon".into(),
            model: Some("models/items/lycan/picked/blades.vmdl".into()),
            siblings: vec![item("Owned Blades", Some(11))],
        };
        let npcs: HashMap<String, String> = [("lycan".to_string(), "npc_dota_hero_lycan".to_string())].into();
        let units: HashMap<String, String> = [("npc_dota_lycan_wolf1".to_string(), "models/heroes/lycan/summon_wolves.vmdl".to_string())].into();
        let (reqs, glows) = hero_overrides_and_glows(&table, &[picked], &units, &npcs, &[11u32].into_iter().collect());
        let got = pairs(&reqs);
        for want in [
            // the picked wolves over the default ones, and over the owned item's wolves
            ("models/items/lycan/picked/wolf.vmdl_c", "models/heroes/lycan/summon_wolves.vmdl_c"),
            ("models/items/lycan/picked/wolf.vmdl_c", "models/items/lycan/owned/wolf.vmdl_c"),
            // the picked glow that took the default glow's place takes the owned item's first one
            ("particles/econ/items/lycan/picked/glow.vpcf_c", "particles/units/heroes/hero_lycan/blades_glow.vpcf_c"),
            ("particles/econ/items/lycan/picked/glow.vpcf_c", "particles/econ/items/lycan/owned/glow.vpcf_c"),
            // the owned item's other effect shows nothing (the DLL creates glow2 itself)
            ("particles/error/null.vpcf_c", "particles/econ/items/lycan/owned/sparks.vpcf_c"),
            // the owned item's model in another style
            ("models/items/lycan/picked/blades.vmdl_c", "models/items/lycan/owned/blades_gold.vmdl_c"),
        ] {
            assert!(got.contains(&want), "missing {want:?} in {got:?}");
        }
        assert_eq!(glows.iter().map(|g| g.particle.as_str()).collect::<Vec<_>>(), vec!["particles/econ/items/lycan/picked/glow2.vpcf"]);

        // an owned weapon without effects (Chrononaut Continuum under Mace of Aeons): the
        // default glow never shows, so both picked glows are the DLL's
        let plain = text.replace(
            "\"particles/econ/items/lycan/owned/glow.vpcf\"",
            "\"models/x.vmdl\"",
        )
        .replace("\"particles/econ/items/lycan/owned/sparks.vpcf\"", "\"models/y.vmdl\"");
        let table = Table::new(plain.as_bytes());
        let picked = HeroItem {
            item: item("Picked Blades", Some(10)),
            heroes: vec!["Lycan".into()],
            slot: "weapon".into(),
            model: Some("models/items/lycan/picked/blades.vmdl".into()),
            siblings: vec![item("Owned Blades", Some(11))],
        };
        let (_, glows) = hero_overrides_and_glows(&table, &[picked], &units, &npcs, &[11u32].into_iter().collect());
        assert_eq!(
            glows.iter().map(|g| g.particle.as_str()).collect::<Vec<_>>(),
            vec!["particles/econ/items/lycan/picked/glow.vpcf", "particles/econ/items/lycan/picked/glow2.vpcf"]
        );
    }

    #[test]
    fn a_style_with_a_model_of_its_own() {
        let text = r#""items_game"
{
	"items"
	{
		"4544"
		{
			"name"		"Gazing Eye of the Demon Witch"
			"prefab"		"wearable"
			"model_player"		"models/items/lion/hellssight_02/hellssight_02.vmdl"
			"visuals"
			{
				"styles"
				{
					"0"
					{
						"name"		"plain"
						"model_player"		"models/items/lion/hellssight_02/hellssight_02.vmdl"
					}
					"1"
					{
						"name"		"alternate"
						"model_player"		"models/items/lion/gazing_eye_alternate/gazing_eye_alternate.vmdl"
					}
				}
			}
		}
	}
}
"#;
        let table = Table::new(text.as_bytes());
        let mut eye = item("Gazing Eye of the Demon Witch", Some(4544));
        assert_eq!(table.style_model(&eye), None);
        eye.style = 1;
        assert_eq!(table.style_model(&eye).as_deref(), Some("models/items/lion/gazing_eye_alternate/gazing_eye_alternate.vmdl"));
    }

    #[test]
    fn map_effect_materials() {
        let text = r#""items_game"
{
	"items"
	{
		"18713"
		{
			"name"		"Aghanim's Labyrinth Shader Effect"
			"prefab"		"map_effect"
			"visuals"
			{
				"asset_modifier0"
				{
					"type"		"map_effect"
					"asset"		"map_shader"
					"modifier"		"materials/dev/deferred_post_process_aghanim_bp.vmat"
				}
				"asset_modifier1"
				{
					"type"		"map_effect"
					"asset"		"portrait_shader"
					"modifier"		"materials/dev/deferred_post_process_graphic_ui.vmat"
				}
			}
		}
	}
}
"#;
        let table = Table::new(text.as_bytes());
        assert_eq!(
            table.map_effects(&item("Aghanim's Labyrinth Shader Effect", Some(18713))),
            vec![
                ("map", "materials/dev/deferred_post_process_aghanim_bp.vmat".to_string()),
                ("portrait", "materials/dev/deferred_post_process_graphic_ui.vmat".to_string()),
            ]
        );
    }

    #[test]
    fn hero_items_are_not_reported() {
        let table = Table::new(TABLE.as_bytes());
        let (reqs, skipped) = overrides(&table, &[item("Music", Some(600))], &HashMap::new(), false);
        assert!(reqs.is_empty() && skipped.is_empty());
    }

    #[test]
    fn global_loadout_audio_items() {
        let text = r#""items_game"
{
	"items"
	{
		"10008"
		{
			"name"		"Announcer: Dr. Kleiner"
			"prefab"		"announcer"
			"item_slot"		"announcer"
		}
		"10009"
		{
			"name"		"Mega-Kills: Juggernaut"
			"prefab"		"announcer"
			"item_slot"		"mega_kills"
		}
		"10850"
		{
			"name"		"The International 2014 Music Pack"
			"prefab"		"music"
		}
	}
}
"#;
        let table = Table::new(text.as_bytes());
        assert_eq!(table.global_loadout_item(&item("Announcer: Dr. Kleiner", Some(10008))), Some(("announcer", 10008)));
        assert_eq!(table.global_loadout_item(&item("Mega-Kills: Juggernaut", None)), Some(("mega_kills", 10009)));
        assert_eq!(table.global_loadout_item(&item("The International 2014 Music Pack", Some(10850))), Some(("music", 10850)));
    }

    #[test]
    fn ability_effect_override_replaces_ability_only_without_wearable_ambient() {
        let text = r#""items_game"
{
	"items"
	{
		"7692"
		{
			"name"		"Slumbering Terror"
			"item_slot"		"shoulder"
			"used_by_heroes"	{ "npc_dota_hero_bane" "1" }
			"visuals"
			{
				"asset_modifier0"
				{
					"type"		"particle"
					"asset"		"particles/units/heroes/hero_bane/bane_nightmare.vpcf"
					"modifier"		"particles/econ/items/bane/slumbering_terror/bane_slumber_nightmare.vpcf"
					"apply_when_equipped_in_ability_effects_slot"		"3"
				}
				"asset_modifier1"
				{
					"type"		"particle"
					"asset"		"particles/units/heroes/hero_bane/bane_ambient.vpcf"
					"modifier"		"particles/econ/items/bane/slumbering_terror/bane_ambient_immortal.vpcf"
				}
				"asset_modifier2"
				{
					"type"		"ability_icon"
					"asset"		"bane_nightmare"
					"modifier"		"bane/slumbering_terror/bane_nightmare"
					"apply_when_equipped_in_ability_effects_slot"		"3"
				}
			}
		}
		"8888"
		{
			"name"		"Other Bane Shoulder"
			"item_slot"		"shoulder"
			"used_by_heroes"	{ "npc_dota_hero_bane" "1" }
			"visuals"
			{
				"asset_modifier0"
				{
					"type"		"particle"
					"asset"		"particles/units/heroes/hero_bane/bane_nightmare.vpcf"
					"modifier"		"particles/econ/items/bane/other/other_nightmare.vpcf"
					"apply_when_equipped_in_ability_effects_slot"		"3"
				}
				"asset_modifier1"
				{
					"type"		"particle"
					"asset"		"particles/units/heroes/hero_bane/bane_ambient.vpcf"
					"modifier"		"particles/econ/items/bane/other/other_ambient.vpcf"
				}
			}
		}
	}
}
"#;
        let table = Table::new(text.as_bytes());
        let npcs = HashMap::from([("bane".to_string(), "npc_dota_hero_bane".to_string())]);
        let worn = vec![HeroItem {
            item: item("Other Bane Shoulder", Some(8888)),
            heroes: vec!["Bane".into()],
            slot: "shoulder".into(),
            model: None,
            siblings: Vec::new(),
        }];
        let picks = vec![crate::ability_fx::AbilityEffectPick {
            hero: "Bane".into(),
            slot: 3,
            item: item("Slumbering Terror", Some(7692)),
        }];
        let (reqs, _) = hero_overrides_and_glows_with_ability_fx(
            &table,
            &worn,
            &picks,
            &HashMap::new(),
            &npcs,
            &std::collections::HashSet::new(),
        );
        let pairs: Vec<(&str, &str)> = reqs.iter().map(|r| (r.dst.as_str(), r.src.as_str())).collect();
        // Nightmare uses Slumbering Terror's effect; ambient keeps worn item's effect (NOT Slumbering Terror's)
        assert_eq!(
            pairs,
            vec![
                (
                    "particles/units/heroes/hero_bane/bane_nightmare.vpcf_c",
                    "particles/econ/items/bane/slumbering_terror/bane_slumber_nightmare.vpcf_c"
                ),
                (
                    "particles/units/heroes/hero_bane/bane_ambient.vpcf_c",
                    "particles/econ/items/bane/other/other_ambient.vpcf_c"
                ),
            ]
        );
        assert_eq!(
            table.ability_icons_for_slot(&item("Slumbering Terror", Some(7692)), 3),
            vec![("bane_nightmare".to_string(), "bane/slumbering_terror/bane_nightmare".to_string())]
        );
    }
}
