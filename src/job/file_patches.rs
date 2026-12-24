//! Builds and applies Source 2 binary `.vmdl_c` patches (`src/s2patch/`) for file mode:
//! styles (`model_skin`), bodygroups (`bodygroup_visibility` / `arcana_level`),
//! and ambient effects (`particle_create`).

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};

use super::{JobBuild, Plan};
use crate::extract::{compiled_path, Req, Skip};
use crate::gamedata::GameData;
use crate::s2patch::{self, ModelPatchSpec};

#[derive(Clone, Debug, Default)]
struct PendingModelPatch {
    style_skin: u32,
    bodygroups: Vec<(String, u32)>,
    ambient_particles: Vec<String>,
}

#[derive(Clone, Debug, Default)]
pub(super) struct FilePatchPlan {
    patches: HashMap<String, PendingModelPatch>,
}

impl FilePatchPlan {
    pub(super) fn is_empty(&self) -> bool {
        self.patches.is_empty()
    }
}

/// Returns winning `Req` entries by lowercased `dst` (first wins, matching `extract::extract`).
fn active_reqs(reqs: &[Req]) -> Vec<Req> {
    let mut seen = HashSet::with_capacity(reqs.len());
    reqs.iter()
        .filter(|r| seen.insert(r.dst.to_ascii_lowercase()))
        .cloned()
        .collect()
}

/// Computes per-output-`.vmdl_c` binary patches for file mode and injects any
/// necessary self-override `Req`s (e.g. hero body models hosting styles, bodygroups,
/// or ambient particles).
pub(super) fn build_file_patch_plan(
    plan: &Plan,
    data: &GameData,
    build: &mut JobBuild,
) -> FilePatchPlan {
    let mut out = FilePatchPlan::default();
    let (index, npcs, units) = (&data.index, &data.npcs, &data.units);

    let all_hero_bodies: HashSet<String> = units
        .iter()
        .filter(|(npc, _)| npc.starts_with("npc_dota_hero_"))
        .map(|(_, model)| compiled_path(model).to_ascii_lowercase())
        .collect();

    let hero_body_dst = |npc: &str| -> Option<String> {
        units
            .get(npc)
            .map(|m| compiled_path(m).to_ascii_lowercase())
            .filter(|m| m.ends_with(".vmdl_c"))
    };

    let model_swaps = crate::visuals::model_swaps(index, &plan.hero_items);
    let winning = active_reqs(&build.reqs);

    // 1. Material-group styles (`model_skin` / `styles/<n>/skin`), including hero-body
    // Arcana skin propagation to other wearables on the same hero (parity with memory mode).
    let mut wanted_skins: HashMap<String, u32> = HashMap::new();
    let wanted_entries = crate::skins::wanted(index, &plan.hero_items);
    for (h, model, skin) in &wanted_entries {
        if *skin == 0 {
            continue;
        }
        wanted_skins
            .entry(compiled_path(model).to_ascii_lowercase())
            .or_insert(*skin as u32);
        let is_body_swap = index
            .modifiers(&h.item)
            .unwrap_or_default()
            .iter()
            .any(|m| {
                m.kind == "entity_model"
                    && m.asset
                        .as_deref()
                        .is_some_and(|a| a.starts_with("npc_dota_hero_"))
            });
        if !is_body_swap {
            continue;
        }
        for other in plan
            .hero_items
            .iter()
            .filter(|o| o.heroes.iter().any(|x| h.heroes.contains(x)))
        {
            for candidate in other
                .model
                .iter()
                .cloned()
                .chain(index.style_model(&other.item))
            {
                let trimmed = candidate.trim();
                if !trimmed.ends_with(".vmdl") {
                    continue;
                }
                let c = compiled_path(trimmed).to_ascii_lowercase();
                wanted_skins.entry(c.clone()).or_insert(*skin as u32);
                if let Some(swapped) = model_swaps.get(&c) {
                    wanted_skins
                        .entry(swapped.to_ascii_lowercase())
                        .or_insert(*skin as u32);
                }
            }
        }
    }
    for r in &winning {
        if r.dst.ends_with(".vmdl_c") {
            let src_key = r.src.to_ascii_lowercase();
            if let Some(&skin) = wanted_skins.get(&src_key) {
                let entry = out.patches.entry(r.dst.to_ascii_lowercase()).or_default();
                if entry.style_skin == 0 {
                    entry.style_skin = skin;
                }
            }
        }
    }
    // Hero-body items without a model of their own pick a material group on the hero's body.
    for h in plan
        .hero_items
        .iter()
        .filter(|h| h.slot == "hero_base" && h.model.is_none())
    {
        let Some(skin) = index.visual_skin(&h.item).filter(|&s| s > 0) else {
            continue;
        };
        for hero in &h.heroes {
            let Some(npc) = npcs.get(&crate::schema::norm(hero)) else {
                continue;
            };
            let Some(body_dst) = hero_body_dst(npc) else {
                continue;
            };
            ensure_self_req(&mut build.reqs, &h.item.name, &body_dst);
            let entry = out.patches.entry(body_dst).or_default();
            if entry.style_skin == 0 {
                entry.style_skin = skin;
            }
        }
    }

    // 2. Bodygroups (`arcana_level` and `bodygroup_visibility`).
    let arcana_levels = crate::skins::arcana_levels(index, &plan.hero_items);
    for (model, level) in &arcana_levels {
        let compiled = compiled_path(model).to_ascii_lowercase();
        let mut matched_any = false;
        for r in &winning {
            if r.dst.ends_with(".vmdl_c") && r.src.eq_ignore_ascii_case(&compiled) {
                push_bodygroup(
                    out.patches.entry(r.dst.to_ascii_lowercase()).or_default(),
                    "arcana",
                    *level,
                );
                matched_any = true;
            }
        }
        if !matched_any && all_hero_bodies.contains(&compiled) {
            ensure_self_req(&mut build.reqs, "arcana", &compiled);
            push_bodygroup(out.patches.entry(compiled).or_default(), "arcana", *level);
        }
    }
    for h in &plan.hero_items {
        let choices = index.bodygroup_choices(&h.item);
        if choices.is_empty() {
            continue;
        }
        for (target_vmdl, group, choice) in &choices {
            if let Some(target) = target_vmdl {
                let target_c = compiled_path(target).to_ascii_lowercase();
                let mut matched_any = false;
                for r in &winning {
                    if r.dst.ends_with(".vmdl_c")
                        && (r.src.eq_ignore_ascii_case(&target_c)
                            || r.dst.eq_ignore_ascii_case(&target_c))
                    {
                        push_bodygroup(
                            out.patches.entry(r.dst.to_ascii_lowercase()).or_default(),
                            group,
                            *choice,
                        );
                        matched_any = true;
                    }
                }
                if !matched_any && all_hero_bodies.contains(&target_c) {
                    ensure_self_req(&mut build.reqs, &h.item.name, &target_c);
                    push_bodygroup(out.patches.entry(target_c).or_default(), group, *choice);
                }
            } else {
                for r in &winning {
                    if r.id == h.item.name && r.dst.ends_with(".vmdl_c") {
                        push_bodygroup(
                            out.patches.entry(r.dst.to_ascii_lowercase()).or_default(),
                            group,
                            *choice,
                        );
                    }
                }
                for hero in &h.heroes {
                    if let Some(body_dst) = npcs
                        .get(&crate::schema::norm(hero))
                        .and_then(|npc| hero_body_dst(npc))
                    {
                        ensure_self_req(&mut build.reqs, &h.item.name, &body_dst);
                        push_bodygroup(out.patches.entry(body_dst).or_default(), group, *choice);
                    }
                }
            }
        }
    }

    // 3. Collect unplaced ambient particles (`particle_create` glows) onto every
    // matching `.vmdl_c` dst (including owned donor siblings).
    for g in &build.file_glows {
        if g.place == 1 {
            continue;
        }
        let mut targets = find_item_model_dsts(&winning, &g.item, g.model.as_deref());
        if targets.is_empty() {
            if let Some(body) = hero_body_dst(&g.npc) {
                ensure_self_req(&mut build.reqs, &g.item, &body);
                targets.push(body);
            }
        }
        for dst in targets {
            let entry = out.patches.entry(dst).or_default();
            push_unique(&mut entry.ambient_particles, &g.particle);
        }
    }

    out
}

/// Applies all planned binary `.vmdl_c` patches to the extracted files, returning
/// a map of `lowercased_dst -> patched_bytes`.
pub(super) fn apply_file_patches(
    _game_dir: &Path,
    extracted: &[(String, PathBuf)],
    patch_plan: &FilePatchPlan,
    _skipped: &mut [Skip],
) -> Result<HashMap<String, Vec<u8>>, String> {
    let mut patched = HashMap::new();
    if patch_plan.is_empty() {
        return Ok(patched);
    }

    for (dst, cached_path) in extracted {
        let key = dst.to_ascii_lowercase();
        let Some(pending) = patch_plan.patches.get(&key) else {
            continue;
        };
        let raw =
            std::fs::read(cached_path).map_err(|e| format!("{}: {e}", cached_path.display()))?;
        let spec = ModelPatchSpec {
            style_skin: pending.style_skin,
            bodygroups: pending.bodygroups.clone(),
            ambient_particles: pending.ambient_particles.clone(),
        };
        if let Some(bytes) = s2patch::patch_vmdl(&raw, &spec) {
            patched.insert(key, bytes);
        }
    }

    Ok(patched)
}

fn ensure_self_req(reqs: &mut Vec<Req>, id: &str, dst: &str) {
    if !reqs.iter().any(|r| r.dst.eq_ignore_ascii_case(dst)) {
        reqs.push(Req {
            id: id.to_string(),
            src: dst.to_string(),
            dst: dst.to_string(),
        });
    }
}

/// Returns all matching `.vmdl_c` destination paths for `item_name` (including owned
/// donor-slot overrides so ambient particles bake onto every actually-loaded model).
fn find_item_model_dsts(reqs: &[Req], item_name: &str, own_model: Option<&str>) -> Vec<String> {
    let own_c = own_model
        .map(str::trim)
        .filter(|m| m.ends_with(".vmdl"))
        .map(|m| compiled_path(m).to_ascii_lowercase());
    let mut matched_own = Vec::new();
    let mut all_item = Vec::new();
    for r in reqs
        .iter()
        .filter(|r| r.id == item_name && r.dst.ends_with(".vmdl_c"))
    {
        let dst = r.dst.to_ascii_lowercase();
        if !all_item.contains(&dst) {
            all_item.push(dst.clone());
        }
        if own_c
            .as_deref()
            .is_some_and(|o| r.src.eq_ignore_ascii_case(o))
            && !matched_own.contains(&dst)
        {
            matched_own.push(dst);
        }
    }
    if !matched_own.is_empty() {
        matched_own
    } else {
        all_item
    }
}

fn push_unique(list: &mut Vec<String>, value: &str) {
    let trimmed = value.trim();
    if !trimmed.is_empty() && !list.iter().any(|x| x.eq_ignore_ascii_case(trimmed)) {
        list.push(trimmed.to_string());
    }
}

fn push_bodygroup(patch: &mut PendingModelPatch, group: &str, choice: u32) {
    if let Some((_, existing)) = patch
        .bodygroups
        .iter_mut()
        .find(|(g, _)| g.eq_ignore_ascii_case(group))
    {
        *existing = choice;
    } else {
        patch.bodygroups.push((group.to_string(), choice));
    }
}
