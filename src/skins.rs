//! Material-group and arcana mesh-group style overrides read natively from `.vmdl_c` KV3 data.

use std::collections::HashMap;
use std::path::Path;

use crate::extract::{compiled_path, Req};
use crate::kv3::Kv3;
use crate::visuals::{HeroItem, Table};

/// Model (`.vmdl`, lower-case) -> its material groups, each a list of `.vmat`.
pub type Groups = HashMap<String, Vec<Vec<String>>>;

/// Extracts material groups directly from a `.vmdl_c` `DATA`/`MDAT` KV3 tree.
pub fn parse_groups_kv3(root: &Kv3) -> Vec<Vec<String>> {
    let Some(groups) = root.get("m_materialGroups").and_then(Kv3::as_arr) else {
        return Vec::new();
    };
    groups
        .iter()
        .map(|g| {
            g.get("m_materials")
                .and_then(Kv3::as_arr)
                .map(|mats| {
                    mats.iter()
                        .filter_map(Kv3::as_str)
                        .filter(|p| p.ends_with(".vmat"))
                        .map(str::to_string)
                        .collect()
                })
                .unwrap_or_default()
        })
        .collect()
}

/// Extracts mesh group names directly from a `.vmdl_c` `DATA`/`MDAT` KV3 tree.
pub fn parse_mesh_groups_kv3(root: &Kv3) -> Vec<Vec<String>> {
    let Some(names) = root.get("m_meshGroups").and_then(Kv3::as_arr) else {
        return Vec::new();
    };
    let list: Vec<String> = names
        .iter()
        .filter_map(Kv3::as_str)
        .map(str::to_string)
        .collect();
    vec![list]
}

/// Material groups of `models`, cached in `cache\material_groups.txt` until the game pak changes.
pub fn material_groups_cached(pak: &Path, models: &[String]) -> Groups {
    data_cached(pak, models, "material_groups.txt", parse_groups_kv3)
}

/// Mesh groups of `models`, cached in `cache\mesh_groups.txt` until the game pak changes.
pub fn mesh_groups_cached(pak: &Path, models: &[String]) -> Groups {
    data_cached(pak, models, "mesh_groups.txt", parse_mesh_groups_kv3)
}

/// Extracts per-resource structured KV3 `DATA` fields via `parse`, cached in `cache\<file>`.
pub(crate) fn data_cached(
    pak: &Path,
    models: &[String],
    file: &str,
    parse: fn(&Kv3) -> Vec<Vec<String>>,
) -> Groups {
    static LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());
    let _guard = LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let path = crate::config::app_dir().join("cache").join(file);
    let Ok(stamp) = crate::gamedata::archive_stamp(pak) else {
        return Default::default();
    };
    let text = std::fs::read_to_string(&path).unwrap_or_default();
    let mut lines = text.lines();
    let mut cache = Groups::new();
    if lines.next() == Some(stamp.as_str()) {
        for l in lines {
            let Some((m, g)) = l.split_once('\t') else {
                continue;
            };
            let groups = if g.is_empty() {
                Vec::new()
            } else {
                g.split(';')
                    .map(|grp| {
                        grp.split(',')
                            .filter(|s| !s.is_empty())
                            .map(String::from)
                            .collect()
                    })
                    .collect()
            };
            cache.insert(m.to_string(), groups);
        }
    }
    let missing: Vec<String> = models
        .iter()
        .filter(|m| !cache.contains_key(&m.to_ascii_lowercase()))
        .cloned()
        .collect();
    if !missing.is_empty() {
        let Ok(kv_map) = crate::s2res::metadata_kv3(pak, &missing, b"DATA") else {
            return Groups::new();
        };
        for m in &missing {
            let key = m.to_ascii_lowercase();
            let g = kv_map.get(&key).map(parse).unwrap_or_default();
            cache.insert(key, g);
        }
        let mut out = format!("{stamp}\n");
        for (m, g) in &cache {
            let groups: Vec<String> = g.iter().map(|grp| grp.join(",")).collect();
            out.push_str(&format!("{m}\t{}\n", groups.join(";")));
        }
        if let Some(parent) = path.parent() {
            let _ = std::fs::create_dir_all(parent);
        }
        let _ = crate::config::atomic_write(&path, out.as_bytes());
    }
    models
        .iter()
        .filter_map(|m| {
            let key = m.to_ascii_lowercase();
            cache
                .get(&key)
                .filter(|g| !g.is_empty())
                .map(|g| (key, g.clone()))
        })
        .collect()
}

/// Hero items whose visuals pick a material group other than the default,
/// with that group: `(item, model, group)`.
pub fn wanted<'a>(table: &Table, items: &'a [HeroItem]) -> Vec<(&'a HeroItem, String, usize)> {
    let swaps = crate::visuals::model_swaps(table, items);
    items
        .iter()
        .flat_map(|h| {
            // A set piece without styles of its own follows the set's style;
            // a model without that group is left as it is.
            let skin = table
                .visual_skin(&h.item)
                .filter(|&s| s > 0)
                .unwrap_or(h.item.style);
            if skin == 0 {
                return Vec::new();
            }
            // The item's own model, style-specific model_player, and any hero body/entity models it overrides.
            let mut models: Vec<String> = h.model.iter().map(|m| m.trim().to_string()).collect();
            if let Some(sm) = table.style_model(&h.item) {
                models.push(sm.trim().to_string());
            }
            for m in table.modifiers(&h.item).unwrap_or_default() {
                if m.kind == "entity_model" {
                    models.extend(m.modifier.map(|p| p.trim().to_string()));
                }
            }
            // the model another item turns this one into (the arcana's refits)
            let swapped: Vec<String> = models
                .iter()
                .filter_map(|m| swaps.get(&compiled_path(m)))
                .map(|c| c.strip_suffix("_c").unwrap_or(c).to_string())
                .collect();
            models.extend(swapped);
            models.retain(|m| m.ends_with(".vmdl"));
            models.dedup();
            models.into_iter().map(|m| (h, m, skin as usize)).collect()
        })
        .collect()
}

/// Emits `matgroup|<model>|<group>` config lines for active item styles.
pub fn group_lines(
    table: &Table,
    items: &[HeroItem],
    wanted: &[(&HeroItem, String, usize)],
) -> Vec<String> {
    let mut out: std::collections::BTreeMap<String, usize> = std::collections::BTreeMap::new();
    // a piece another item turns into another model (the arcana's refits): that one too
    let swaps = crate::visuals::model_swaps(table, items);
    for (h, model, skin) in wanted {
        out.entry(model.trim().to_ascii_lowercase())
            .or_insert(*skin);
        let body = table
            .modifiers(&h.item)
            .unwrap_or_default()
            .iter()
            .any(|m| {
                m.kind == "entity_model"
                    && m.asset
                        .as_deref()
                        .is_some_and(|a| a.starts_with("npc_dota_hero_"))
            });
        if !body {
            continue;
        }
        for other in items
            .iter()
            .filter(|o| o.heroes.iter().any(|x| h.heroes.contains(x)))
        {
            if let Some(m) = other
                .model
                .as_deref()
                .map(str::trim)
                .filter(|m| m.ends_with(".vmdl"))
            {
                out.entry(m.to_ascii_lowercase()).or_insert(*skin);
                if let Some(to) = swaps.get(&compiled_path(m)) {
                    out.entry(to.strip_suffix("_c").unwrap_or(to).to_ascii_lowercase())
                        .or_insert(*skin);
                }
            }
        }
    }
    out.into_iter()
        .map(|(model, skin)| format!("matgroup|{model}|{skin}"))
        .collect()
}

/// Maps preset models to their active `arcana_level` mesh-group choice.
pub fn arcana_levels(table: &Table, items: &[HeroItem]) -> std::collections::BTreeMap<String, u32> {
    let swaps = crate::visuals::model_swaps(table, items);
    let mut levels: std::collections::BTreeMap<String, u32> = std::collections::BTreeMap::new();
    for h in items {
        let mods = table.modifiers(&h.item).unwrap_or_default();
        let Some(level) = mods
            .iter()
            .find(|m| m.kind == "arcana_level")
            .and_then(|m| m.level)
        else {
            continue;
        };
        for other in items
            .iter()
            .filter(|o| o.heroes.iter().any(|x| h.heroes.contains(x)))
        {
            let mut models: Vec<String> =
                other.model.iter().map(|m| m.trim().to_string()).collect();
            for m in table.modifiers(&other.item).unwrap_or_default() {
                if m.kind == "entity_model" {
                    models.extend(m.modifier.map(|p| p.trim().to_string()));
                }
            }
            for m in models.iter().filter(|m| m.ends_with(".vmdl")) {
                levels.entry(m.to_ascii_lowercase()).or_insert(level);
                if let Some(to) = swaps.get(&compiled_path(m)) {
                    levels
                        .entry(to.strip_suffix("_c").unwrap_or(to).to_ascii_lowercase())
                        .or_insert(level);
                }
            }
        }
    }
    levels
}

/// changer.dll's lines for the arcanas' levels, `meshmask|<model>|<clear>|<set>|<reset>`:
/// the model's mesh group mask without the body group "arcana"'s bits (`clear`), with
/// the level's choice (`set`; choice 0, `reset`, when the item leaves). A model without
/// that group, or without that choice, is left as it is.
pub fn mask_lines(
    levels: &std::collections::BTreeMap<String, u32>,
    meshes: &Groups,
) -> Vec<String> {
    let mut out = Vec::new();
    for (model, level) in levels {
        let Some(names) = meshes.get(model).and_then(|g| g.first()) else {
            continue;
        };
        let (mut clear, mut set, mut reset) = (0u64, 0u64, 0u64);
        for (bit, name) in names.iter().enumerate().take(64) {
            let Some(choice) = name
                .strip_prefix("arcana_@")
                .and_then(|r| r.split('_').next())
            else {
                continue;
            };
            let Ok(choice) = choice.parse::<u32>() else {
                continue;
            };
            clear |= 1 << bit;
            if choice == *level {
                set = 1 << bit;
            }
            if choice == 0 {
                reset = 1 << bit;
            }
        }
        if set != 0 {
            out.push(format!("meshmask|{model}|{clear}|{set}|{reset}"));
        }
    }
    out
}

/// True only for merged wearables without a body swap (uncombined models switch styles via `MatGroupTick`).
pub fn needs_vmat_override_in_memory(table: &Table, items: &[HeroItem], h: &HeroItem) -> bool {
    if table.skips_model_combine(&h.item) {
        return false;
    }
    let has_hero_body_swap = items
        .iter()
        .filter(|o| o.heroes.iter().any(|x| h.heroes.contains(x)))
        .any(|o| {
            table
                .modifiers(&o.item)
                .unwrap_or_default()
                .iter()
                .any(|m| {
                    m.kind == "entity_model"
                        && m.asset
                            .as_deref()
                            .is_some_and(|a| a.starts_with("npc_dota_hero_"))
                })
        });
    !has_hero_body_swap
}

/// Group N's materials over group 0's, for every wanted item.
pub fn overrides(wanted: &[(&HeroItem, String, usize)], groups: &Groups) -> Vec<Req> {
    let mut reqs = Vec::new();
    for (h, model, skin) in wanted {
        let Some(g) = groups.get(&model.to_ascii_lowercase()) else {
            continue;
        };
        let (Some(base), Some(chosen)) = (g.first(), g.get(*skin)) else {
            continue;
        };
        for (dst, src) in base.iter().zip(chosen) {
            let (src, dst) = (compiled_path(src), compiled_path(dst));
            if src != dst {
                reqs.push(Req {
                    id: h.item.name.clone(),
                    src,
                    dst,
                });
            }
        }
    }
    reqs
}
