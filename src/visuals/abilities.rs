//! Ability icon selection and the effect slots available to each hero.

use super::{AbilityEffectSlotMap, ItemRef, Modifier, Table};
use std::collections::HashMap;

impl Table {
    /// Custom ability icons (`ability_icon` asset modifiers) for `item` in its
    /// chosen style: `(ability_name_lowercase, texture_modifier)`. Style-specific
    /// modifiers take precedence over unstyled fallbacks for the same ability.
    pub fn ability_icons(&self, item: &ItemRef) -> Vec<(String, String)> {
        self.ability_icons_matching(item, |_| true)
    }

    /// Like `ability_icons`, but only modifiers tagged for `ability_slot`.
    pub fn ability_icons_for_slot(
        &self,
        item: &ItemRef,
        ability_slot: u32,
    ) -> Vec<(String, String)> {
        self.ability_icons_matching(item, |m| m.ability_slot == Some(ability_slot))
    }

    /// Like `ability_icons`, skipping modifiers whose `ability_slot` is in `skip_slots`.
    pub fn ability_icons_skipping(
        &self,
        item: &ItemRef,
        skip_slots: &std::collections::HashSet<u32>,
    ) -> Vec<(String, String)> {
        if skip_slots.is_empty() {
            return self.ability_icons(item);
        }
        self.ability_icons_matching(item, |m| {
            m.ability_slot.is_none_or(|s| !skip_slots.contains(&s))
        })
    }

    fn ability_icons_matching(
        &self,
        item: &ItemRef,
        keep: impl Fn(&Modifier) -> bool,
    ) -> Vec<(String, String)> {
        let Some(mods) = self.modifiers(item) else {
            return Vec::new();
        };
        let mut by_ability: std::collections::BTreeMap<String, (bool, String)> =
            std::collections::BTreeMap::new();
        for m in mods
            .into_iter()
            .filter(|m| m.kind == "ability_icon" && keep(m))
        {
            let Some(asset) = m
                .asset
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty() && !s.contains('|'))
            else {
                continue;
            };
            let Some(modifier) = m
                .modifier
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty() && !s.contains('|'))
            else {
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
    pub fn ability_effect_slots(&self) -> HashMap<String, AbilityEffectSlotMap> {
        let mut out: HashMap<String, AbilityEffectSlotMap> = HashMap::new();
        for (npc, items) in &self.hero_items {
            for &(def, block) in items {
                let body = &self.text[block.0..=block.1];
                if crate::schema::has_scalar(body, b"baseitem", b"1")
                    || crate::schema::has_scalar(body, b"prefab", b"default_item")
                {
                    continue;
                }
                let mut slots_seen: std::collections::BTreeMap<u32, Option<String>> =
                    Default::default();
                for m in self.modifiers_in(block) {
                    let Some(slot) = m.ability_slot else { continue };
                    let supported = matches!(
                        m.kind.as_str(),
                        "particle"
                            | "particle_clientside"
                            | "ability_icon"
                            | "entity_model"
                            | "entity_clientside_model"
                            | "model"
                    );
                    if !supported {
                        continue;
                    }
                    let entry = slots_seen.entry(slot).or_insert(None);
                    if entry.is_none() && m.kind == "ability_icon" {
                        if let Some(a) = m.asset.as_deref().map(str::trim).filter(|s| !s.is_empty())
                        {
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
        for (_, (open, close)) in self
            .hero_items
            .get(&npc.to_ascii_lowercase())
            .into_iter()
            .flatten()
        {
            let item_slot = crate::schema::slot_of(&self.text[*open..=*close])
                .unwrap_or_else(|| "weapon".into());
            if !item_slot.eq_ignore_ascii_case(slot) {
                continue;
            }
            for m in self.modifiers_in((*open, *close)) {
                if m.kind != "ability_icon" {
                    continue;
                }
                let Some(asset) = m
                    .asset
                    .as_deref()
                    .map(str::trim)
                    .filter(|s| !s.is_empty() && !s.contains('|'))
                else {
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
                let slot = crate::schema::slot_of(&self.text[block.0..=block.1])
                    .unwrap_or_else(|| "weapon".into());
                if !crate::schema::quick_equip_slot(&slot) {
                    continue;
                }
                for m in self.modifiers_in(*block) {
                    if m.kind != "ability_icon" {
                        continue;
                    }
                    let Some(asset) = m
                        .asset
                        .as_deref()
                        .map(str::trim)
                        .filter(|s| !s.is_empty() && !s.contains('|'))
                    else {
                        continue;
                    };
                    let Some(modifier) = m
                        .modifier
                        .as_deref()
                        .map(str::trim)
                        .filter(|s| !s.is_empty() && !s.contains('|'))
                    else {
                        continue;
                    };
                    out.push((
                        *def,
                        npc.clone(),
                        slot.clone(),
                        m.style,
                        asset.to_ascii_lowercase(),
                        modifier.to_string(),
                    ));
                }
            }
        }
        out.sort_by(|a, b| (a.0, &a.1, a.3, &a.4).cmp(&(b.0, &b.1, b.3, &b.4)));
        out.dedup();
        out
    }
}
