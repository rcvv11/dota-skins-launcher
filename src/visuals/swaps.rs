//! Resolve individual asset modifiers to the files they replace.

use super::{models::unit_model, ItemRef, Modifier, Table, DEFAULT_MAP_SHADER};
use crate::extract::{compiled_path, Req, Skip};
use std::collections::HashMap;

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

fn modifier_dst(
    m: &Modifier,
    units: &HashMap<String, String>,
    couriers: &HashMap<(String, String), String>,
) -> Option<String> {
    let (asset, modifier) = (m.asset.as_deref()?, m.modifier.as_deref()?);
    match m.kind.as_str() {
        "entity_model" | "entity_clientside_model" if modifier.ends_with(".vmdl") => {
            unit_model(units, asset).cloned()
        }
        "particle" | "particle_clientside"
            if asset.ends_with(".vpcf") && modifier.ends_with(".vpcf") =>
        {
            Some(asset.to_string())
        }
        "model" | "hero_model_change"
            if asset.ends_with(".vmdl") && modifier.ends_with(".vmdl") =>
        {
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

pub(super) fn overrides_with_filter(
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
                skipped.push(Skip::new(
                    &item.name,
                    crate::tr!(
                        "нет в таблице предметов игры",
                        "not in the game's item table"
                    ),
                ));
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
            let Some(modifier) = m.modifier.as_deref() else {
                continue;
            };
            let Some(dst) = modifier_dst(&m, units, couriers) else {
                continue;
            };
            let (src, dst) = (compiled_path(modifier), compiled_path(&dst));
            if src != dst {
                reqs.push(Req {
                    id: item.name.clone(),
                    src,
                    dst,
                });
            }
        }
        if report_empty && (reqs.len() == before || whole_map) {
            skipped.push(Skip::new(
                &item.name,
                crate::tr!(
                    "нет замен, которые можно сделать файлами",
                    "nothing a file can replace"
                ),
            ));
        }
    }
    (reqs, skipped)
}

/// Particle and summon-model overrides for explicit per-ability effect picks
/// (independent of worn wearables), plus overrides over account-owned items
/// modifying the same ability slot.
pub(super) fn ability_effect_overrides(
    table: &Table,
    picks: &[crate::ability_fx::AbilityEffectPick],
    units: &HashMap<String, String>,
    npcs: &HashMap<String, String>,
    owned: &std::collections::HashSet<u32>,
) -> Vec<Req> {
    let mut reqs = Vec::new();
    for pick in picks {
        let Some(mods) = table.modifiers(&pick.item) else {
            continue;
        };
        let mut chosen_by_dst: Vec<(String, String)> = Vec::new();
        for m in mods {
            if m.ability_slot != Some(pick.slot) {
                continue;
            }
            let Some(modifier) = m.modifier.as_deref() else {
                continue;
            };
            let Some(dst) = modifier_dst(&m, units, &table.couriers) else {
                continue;
            };
            let (src, dst_c) = (compiled_path(modifier), compiled_path(&dst));
            if src != dst_c {
                reqs.push(Req {
                    id: pick.item.name.clone(),
                    src: src.clone(),
                    dst: dst_c.clone(),
                });
                chosen_by_dst.push((dst_c, src));
            }
        }
        if chosen_by_dst.is_empty() {
            continue;
        }
        let Some(npc) = npcs.get(&crate::schema::norm(&pick.hero)) else {
            continue;
        };
        for &(def, block) in table
            .hero_items
            .get(&npc.to_ascii_lowercase())
            .map(Vec::as_slice)
            .unwrap_or(&[])
        {
            if !owned.contains(&def) || pick.item.index == Some(def) {
                continue;
            }
            for m in table.modifiers_in(block) {
                if m.ability_slot != Some(pick.slot) {
                    continue;
                }
                let Some(owned_mod) = m.modifier.as_deref() else {
                    continue;
                };
                let Some(dst) = modifier_dst(&m, units, &table.couriers) else {
                    continue;
                };
                let dst_c = compiled_path(&dst);
                let owned_c = compiled_path(owned_mod);
                if let Some((_, want_src)) = chosen_by_dst.iter().find(|(d, _)| *d == dst_c) {
                    if *want_src != owned_c {
                        reqs.push(Req {
                            id: pick.item.name.clone(),
                            src: want_src.clone(),
                            dst: owned_c,
                        });
                    }
                }
            }
        }
    }
    reqs
}
