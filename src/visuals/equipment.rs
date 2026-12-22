//! Slot restrictions and the immediate-equip and taunt catalogs.

use super::{children, EquipDefinition, ItemRef, Table};
use crate::schema::{find_from, scalar};
use std::collections::HashMap;

impl Table {
    /// Items whose `named_value` asset modifiers force another slot back to its
    /// default item unless that slot holds an explicit exception def (e.g. Drow
    /// Ranger's `Dread Retribution` 19090 and Legion Commander's `Blades of Voth
    /// Domosh` 5810 forcing slot 0 `weapon` unless a compatible weapon is worn).
    /// Returns `def -> (forced_slot_name, exception_defs)`.
    pub fn force_default_slots(
        &self,
        slot_by_index: &HashMap<(String, u32), String>,
    ) -> HashMap<u32, (String, Vec<u32>)> {
        let text: &[u8] = &self.text;
        let mut out = HashMap::new();
        for (hero, items) in &self.hero_items {
            for &(def, (open, close)) in items {
                let block = &text[open..=close];
                if find_from(
                    block,
                    b"force_default_item_into_slot_index_when_equipped",
                    0,
                )
                .is_none()
                {
                    continue;
                }
                let Some((_, vis_o, vis_c)) = children(text, (open, close))
                    .into_iter()
                    .find(|(k, _, _)| k.eq_ignore_ascii_case("visuals"))
                else {
                    continue;
                };
                let mut slot_index: Option<u32> = None;
                let mut exceptions: Vec<u32> = Vec::new();
                for (k, mo, mc) in children(text, (vis_o, vis_c)) {
                    if !k.to_ascii_lowercase().starts_with("asset_modifier") {
                        continue;
                    }
                    let mb = &text[mo..=mc];
                    if scalar(mb, b"type").as_deref() != Some("named_value") {
                        continue;
                    }
                    let asset = scalar(mb, b"asset").unwrap_or_default();
                    let val = scalar(mb, b"value").and_then(|v| v.trim().parse::<u32>().ok());
                    if asset == "force_default_item_into_slot_index_when_equipped" {
                        slot_index = val;
                    } else if asset
                        == "force_default_item_into_slot_index_when_equipped_exception_itemdef"
                    {
                        if let Some(ex) = val {
                            if !exceptions.contains(&ex) {
                                exceptions.push(ex);
                            }
                        }
                    }
                }
                if let Some(si) = slot_index {
                    let slot = slot_by_index
                        .get(&(hero.to_ascii_lowercase(), si))
                        .cloned()
                        .unwrap_or_else(|| {
                            if si == 0 {
                                "weapon".to_string()
                            } else {
                                String::new()
                            }
                        });
                    if !slot.is_empty() {
                        out.insert(def, (slot, exceptions));
                    }
                }
            }
        }
        out
    }

    /// Whether the item gives the hero another body in any of its styles (an
    /// `entity_model` modifier: Phantom Assassin's Manifold Paradox, Razor's Tormentor).
    pub fn gives_body(&self, item: &ItemRef) -> bool {
        self.find(item).is_some_and(|block| {
            let Some(npc) = crate::schema::hero_of(&self.text[block.0..=block.1]) else {
                return false;
            };
            self.modifiers_in(block).iter().any(|m| {
                matches!(m.kind.as_str(), "entity_model" | "entity_clientside_model")
                    && m.asset
                        .as_deref()
                        .is_some_and(|a| a.eq_ignore_ascii_case(&npc))
                    && m.modifier.as_deref().is_some_and(|p| p.ends_with(".vmdl"))
            })
        })
    }

    /// Definitions in a hero's wearable slot, independent of the inventory cache.
    pub fn slot_defs(&self, npc: &str, slot: &str) -> Vec<u32> {
        self.hero_items
            .get(&npc.to_ascii_lowercase())
            .into_iter()
            .flatten()
            .filter(|(_, (open, close))| {
                crate::schema::slot_of(&self.text[*open..=*close])
                    .as_deref()
                    .unwrap_or("weapon")
                    == slot
            })
            .map(|(def, _)| *def)
            .collect()
    }

    /// Metadata for immediate local loadout changes; generated once per game build.
    pub fn equip_definitions(&self) -> Vec<EquipDefinition> {
        let mut out = Vec::new();
        for (npc, items) in &self.hero_items {
            let mut refits: HashMap<String, Vec<String>> = HashMap::new();
            for (_, block) in items {
                for m in self.modifiers_in(*block) {
                    if !matches!(m.kind.as_str(), "model" | "hero_model_change") {
                        continue;
                    }
                    if let (Some(asset), Some(model)) = (m.asset, m.modifier) {
                        if asset.ends_with(".vmdl") && model.ends_with(".vmdl") {
                            refits.entry(asset).or_default().push(model);
                        }
                    }
                }
            }
            for (def, block) in items {
                let restore_account = crate::schema::has_scalar(
                    &self.text[block.0..=block.1],
                    b"prefab",
                    b"default_item",
                );
                let slot = crate::schema::slot_of(&self.text[block.0..=block.1])
                    .unwrap_or_else(|| "weapon".into());
                if !crate::schema::quick_equip_slot(&slot) {
                    continue;
                }
                let item = ItemRef {
                    index: Some(*def),
                    ..Default::default()
                };
                let mut assets = self.style_models(*block);
                assets.extend(self.player_model(&item));
                assets.extend(
                    self.modifiers_in(*block)
                        .into_iter()
                        .filter_map(|m| m.modifier)
                        .filter(|m| {
                            m.ends_with(".vmdl") || m.ends_with(".vpcf") || m.ends_with(".vmat")
                        }),
                );
                let mut seen: std::collections::HashSet<String> = assets.iter().cloned().collect();
                let mut i = 0;
                while i < assets.len() {
                    if let Some(models) = refits.get(&assets[i]) {
                        for model in models {
                            if seen.insert(model.clone()) {
                                assets.push(model.clone());
                            }
                        }
                    }
                    i += 1;
                }
                assets.sort();
                assets.dedup();
                out.push(EquipDefinition {
                    def: *def,
                    npc: npc.clone(),
                    slot,
                    assets,
                    restore_account,
                });
            }
        }
        out.sort_by(|a, b| (&a.npc, a.def).cmp(&(&b.npc, b.def)));
        out
    }

    /// Body-changing definitions in this slot, including items missing from an older catalog.
    /// Summoned units' entity models do not change the hero's body.
    pub fn body_defs(&self, npc: &str, slot: &str) -> Vec<u32> {
        self.slot_defs(npc, slot)
            .into_iter()
            .filter(|def| {
                slot == "hero_base"
                    || self.gives_body(&ItemRef {
                        index: Some(*def),
                        ..Default::default()
                    })
            })
            .collect()
    }

    /// Definition metadata for runtime inventory lookup; does not depend on the .soc cache.
    pub fn taunt_definitions(&self) -> &[(String, ItemRef)] {
        self.taunt_defs.get_or_init(|| {
            let mut defs: Vec<u32> = self
                .items
                .keys()
                .filter_map(|key| key.parse().ok())
                .collect();
            defs.sort_unstable();
            defs.into_iter()
                .filter_map(|def| {
                    let item = ItemRef {
                        index: Some(def),
                        ..Default::default()
                    };
                    let (open, close) = self.find(&item)?;
                    let block = &self.text[open..=close];
                    // Most real taunts inherit their slot from the "taunt" prefab
                    // (PL's Pole Position has no item_slot in its own block).
                    let slot = crate::schema::slot_of(block).or_else(|| {
                        scalar(block, b"prefab")?
                            .split_whitespace()
                            .any(|p| p == "taunt")
                            .then(|| "taunt".into())
                    })?;
                    if slot != "taunt" && slot != "taunt_persona_1" {
                        return None;
                    }
                    let npc = crate::schema::hero_of(block)?;
                    Some((
                        npc,
                        ItemRef {
                            name: scalar(block, b"name").unwrap_or_default(),
                            ..item
                        },
                    ))
                })
                .collect()
        })
    }
}
