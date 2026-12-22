//! Resolve equipped items and gems into the effects to simulate.

use crate::s2res::norm_res;
use std::collections::{HashMap, HashSet};

/// Lightweight item descriptor passed from the UI thread to the preview worker.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PreviewFxItem {
    pub name: String,
    pub slot: String,
    pub index: Option<u32>,
    pub style: u32,
    pub model: Option<String>,
    pub gem: Option<String>,
    /// Socketed kinetic gem IDs (`asset_modifiers` IDs) on this item (or hero fallback).
    pub kinetics: Vec<u32>,
    /// Socketed ethereal / unusual effect gem on this item (or hero fallback).
    pub ethereal: Option<crate::config::EtherealPick>,
}

/// Resolves worn items (with their styles and prismatic/kinetic/ethereal gems) into concrete
/// [`EffectSpec`]s using already-loaded [`crate::gamedata::GameData`].
pub fn resolve_effects(
    data: &crate::gamedata::GameData,
    items: &[PreviewFxItem],
    hero_npc: Option<&str>,
) -> Vec<EffectSpec> {
    if items.is_empty() {
        return Vec::new();
    }
    let table = &data.index;

    // Resolve any active prismatic gem on the previewed items -> RGB 0..255.
    let mut hero_gem_rgb: Option<[f32; 3]> = None;
    let mut item_gems: Vec<Option<[f32; 3]>> = vec![None; items.len()];
    let has_any_gem = items.iter().any(|i| i.gem.is_some());
    if has_any_gem {
        for (idx, it) in items.iter().enumerate() {
            if let Some(gname) = it.gem.as_deref() {
                if let Some(gc) = data
                    .gem_palette
                    .iter()
                    .find(|c| c.name.eq_ignore_ascii_case(gname.trim()))
                {
                    let rgb = [gc.rgb[0] as f32, gc.rgb[1] as f32, gc.rgb[2] as f32];
                    item_gems[idx] = Some(rgb);
                    if hero_gem_rgb.is_none() {
                        hero_gem_rgb = Some(rgb);
                    }
                }
            }
        }
    }

    // Collect modifiers for every worn item, plus cross-item `particle` swaps.
    let mut all_mods: Vec<Vec<crate::visuals::Modifier>> = Vec::with_capacity(items.len());
    let mut swaps: HashMap<String, String> = HashMap::new();
    for it in items {
        let iref = crate::visuals::ItemRef {
            name: it.name.clone(),
            index: it.index,
            style: it.style,
        };
        let mods = table.modifiers(&iref).unwrap_or_default();
        for m in &mods {
            if matches!(m.kind.as_str(), "particle" | "particle_clientside") {
                if let (Some(a), Some(b)) = (m.asset.as_deref(), m.modifier.as_deref()) {
                    let a_norm = norm_res(a);
                    let b_norm = norm_res(b);
                    if a_norm.ends_with(".vpcf") && b_norm.ends_with(".vpcf") && a_norm != b_norm {
                        swaps.insert(a_norm, b_norm);
                    }
                }
            }
        }
        // Kinetic gem particle swaps also apply to ambient/loadout particles.
        for &kid in &it.kinetics {
            if let Some(kgem) = data.kinetic_gems.iter().find(|k| k.id == kid) {
                for km in &kgem.modifiers {
                    if matches!(km.kind.as_str(), "particle" | "particle_clientside") {
                        let a_norm = norm_res(&km.asset);
                        let b_norm = norm_res(&km.modifier);
                        if a_norm.ends_with(".vpcf")
                            && b_norm.ends_with(".vpcf")
                            && a_norm != b_norm
                        {
                            swaps.insert(a_norm, b_norm);
                        }
                    }
                }
            }
        }
        all_mods.push(mods);
    }

    let mut out = Vec::new();
    let mut seen: HashSet<(String, Option<String>, Option<String>)> = HashSet::new();

    for (idx, (it, mods)) in items.iter().zip(&all_mods).enumerate() {
        // Style/item `particle_control_point` overrides (e.g. PA Arcana style CP 26).
        let mut cp_overrides: Vec<(u32, [f32; 3])> = Vec::new();
        for m in mods {
            if m.kind == "particle_control_point" {
                if let (Some(cp), Some(pos_str)) = (m.control_point, m.cp_position.as_deref()) {
                    if let Some(v) = parse_cp_vec3(pos_str) {
                        if !cp_overrides.iter().any(|(c, _)| *c == cp) {
                            cp_overrides.push((cp, v));
                        }
                    }
                }
            }
        }

        // Every effect on a hero carrying a prismatic gem receives CP 15/16 (just like
        // Dota's C_DOTA_BaseNPC::ApplyGem); only particles that read CP 15/16 tint themselves.
        let gem_rgb = item_gems[idx].or(hero_gem_rgb);

        let portrait_model = mods
            .iter()
            .find(|m| m.kind == "portrait_background_model")
            .and_then(|m| m.modifier.as_ref().or(m.asset.as_ref()))
            .filter(|p| p.ends_with(".vmdl"));

        for m in mods {
            if m.kind == "particle_create" {
                if m.loadout == Some(2) {
                    continue;
                }
                let Some(raw) = m.modifier.as_deref() else {
                    continue;
                };
                let mut path = norm_res(raw);
                if !path.ends_with(".vpcf") || is_null_particle(&path) {
                    continue;
                }
                if let Some(swapped) = swaps.get(&path) {
                    path = swapped.clone();
                }
                if is_null_particle(&path) || !seen.insert((path.clone(), None, None)) {
                    continue;
                }
                out.push(EffectSpec {
                    particle: path,
                    item_model: if m.asset.as_deref() == Some("npc_dota_loadout_generic") {
                        portrait_model.cloned()
                    } else {
                        it.model.clone()
                    },
                    cp_overrides: cp_overrides.clone(),
                    gem_rgb,
                    anchor_slot: None,
                });
            }
        }

        // Also include swaps that replace a hero's own base ambient particle
        // (`particles/units/heroes/...ambient...`), while skipping cross-set refits
        // (`particles/econ/items/...`) for items that are not worn.
        for m in mods {
            if matches!(m.kind.as_str(), "particle" | "particle_clientside") {
                let (Some(a), Some(b)) = (m.asset.as_deref(), m.modifier.as_deref()) else {
                    continue;
                };
                let a_norm = norm_res(a);
                let b_norm = norm_res(b);
                if a_norm.starts_with("particles/units/heroes/")
                    && (a_norm.contains("ambient") || a_norm.contains("loadout"))
                    && b_norm.ends_with(".vpcf")
                    && !is_null_particle(&b_norm)
                    && seen.insert((b_norm.clone(), None, None))
                {
                    out.push(EffectSpec {
                        particle: b_norm,
                        item_model: it.model.clone(),
                        cp_overrides: cp_overrides.clone(),
                        gem_rgb,
                        anchor_slot: None,
                    });
                }
            }
        }
    }

    // Ethereal / Unusual Effect Gems (Frostbloom, Ethereal Flame, etc.) socketed on any wearable item, slot, or hero.
    let has_ethereal = items.iter().any(|it| it.ethereal.is_some());
    if has_ethereal {
        let palette = crate::gems::palette(table);
        let resolve_slot_vmdl = |slot: &str| -> Option<String> {
            if let Some(m) = items
                .iter()
                .find(|o| o.slot.eq_ignore_ascii_case(slot) && o.model.is_some())
                .and_then(|o| o.model.clone())
            {
                return Some(m);
            }
            let npc = hero_npc?;
            let def = table.default_def(npc, slot)?;
            table.player_model(&crate::visuals::ItemRef {
                index: Some(def),
                ..Default::default()
            })
        };
        for it in items {
            let Some(pick) = it.ethereal.as_ref() else {
                continue;
            };
            let Some(eth) = data.ethereal_gems.iter().find(|e| e.id == pick.effect) else {
                continue;
            };
            let path = norm_res(&eth.system);
            if !path.ends_with(".vpcf") || is_null_particle(&path) {
                continue;
            }
            let (item_model, anchor_slot): (Option<String>, Option<String>) = if !eth.seasonal {
                (None, None)
            } else {
                match &pick.target {
                    crate::config::EtherealTarget::Hero => (None, None),
                    crate::config::EtherealTarget::Item => {
                        let slot = if !it.slot.is_empty() {
                            it.slot.clone()
                        } else {
                            "misc".to_string()
                        };
                        let model = it.model.clone().or_else(|| resolve_slot_vmdl(&slot));
                        (model, Some(slot))
                    }
                    crate::config::EtherealTarget::Weapon => {
                        (resolve_slot_vmdl("weapon"), Some("weapon".to_string()))
                    }
                    crate::config::EtherealTarget::Slot(slot) => {
                        let s = if slot.trim().is_empty() {
                            "weapon"
                        } else {
                            slot.trim()
                        };
                        (resolve_slot_vmdl(s), Some(s.to_string()))
                    }
                }
            };
            let dedup_model = item_model.as_deref().map(norm_res);
            if !seen.insert((path.clone(), dedup_model, anchor_slot.clone())) {
                continue;
            }
            let rgb = crate::gems::ethereal_rgb(eth, pick.color.as_deref(), &palette)
                .map(|[r, g, b]| [r as f32, g as f32, b as f32]);
            out.push(EffectSpec {
                particle: path,
                item_model,
                cp_overrides: Vec::new(),
                gem_rgb: rgb,
                anchor_slot,
            });
        }
    }

    out
}

fn is_null_particle(path: &str) -> bool {
    path.ends_with("/null.vpcf") || path.ends_with("_null.vpcf")
}

fn parse_cp_vec3(s: &str) -> Option<[f32; 3]> {
    let nums: Vec<f32> = s
        .split(|c: char| c.is_ascii_whitespace() || c == ',')
        .filter(|t| !t.is_empty())
        .filter_map(|t| t.parse::<f32>().ok())
        .collect();
    match nums.len() {
        1 => Some([nums[0], 0.0, 0.0]),
        2 => Some([nums[0], nums[1], 0.0]),
        3.. => Some([nums[0], nums[1], nums[2]]),
        _ => None,
    }
}

/// One item ambient particle to display in the 3D preview.
#[derive(Clone, Debug, PartialEq)]
pub struct EffectSpec {
    /// Root `.vpcf` path inside `pak01_dir.vpk` (without `_c`).
    pub particle: String,
    /// Owning item's `.vmdl` path (if any), used to prefer its attachments/mesh.
    pub item_model: Option<String>,
    /// Style/item `particle_control_point` overrides (e.g. CP 26 = `[100, 0, 0]`).
    pub cp_overrides: Vec<(u32, [f32; 3])>,
    /// Active prismatic gem color (`0..=255` RGB), if the item/hero uses one.
    pub gem_rgb: Option<[f32; 3]>,
    /// Target wearable slot when this effect is an item/slot-attached ethereal gem (anchors CP0 to the wearable).
    pub anchor_slot: Option<String>,
}
