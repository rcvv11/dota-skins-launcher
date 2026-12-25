//! Builds and applies Source 2 binary `.vmdl_c` patches (`src/s2patch/`) for file mode:
//! styles (`model_skin`), bodygroups (`bodygroup_visibility` / `arcana_level`),
//! ambient effects (`particle_create`), empty-slot & `additional_wearable` mesh merges,
//! activity-modifier promotion, and online `ASEQ` sequence alignment.

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};

use super::{JobBuild, Plan};
use crate::extract::{compiled_path, Req, Skip};
use crate::gamedata::GameData;
use crate::s2patch::model_sequences::ActivityModSpec;
use crate::s2patch::{self, ModelPatchSpec};

#[derive(Clone, Debug)]
struct PendingWearable {
    item_name: String,
    src_vmdl_c: String,
    style_skin: u32,
    bodygroups: Vec<(String, u32)>,
    ambient_particles: Vec<String>,
}

#[derive(Clone, Debug, Default)]
struct PendingModelPatch {
    style_skin: u32,
    bodygroups: Vec<(String, u32)>,
    ambient_particles: Vec<String>,
    activity_modifiers: Vec<ActivityModSpec>,
    align_to_stock_dst: bool,
    merge_wearables: Vec<PendingWearable>,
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
/// necessary self-override `Req`s (e.g. hero body models hosting merged empty-slot
/// wearables, bodygroups, styles, ambient particles, or promoted activity modifiers).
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

    // Map hero_item name -> metadata for quick lookup when resolving schema_picks & glows.
    let mut hero_item_by_name: HashMap<&str, &crate::visuals::HeroItem> = HashMap::new();
    for h in &plan.hero_items {
        hero_item_by_name.entry(h.item.name.as_str()).or_insert(h);
    }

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

    // 3. Determine which `plan.schema_picks` will actually be merged into a hero body,
    // filtering out `menu_only` classic items (suppressed when a persona is active) and
    // persona slots already satisfied by `persona_defaults` swaps in `build.reqs`.
    struct PlannedMerge {
        item_name: String,
        body_dst: String,
        src_c: String,
        style_skin: u32,
        bodygroups: Vec<(String, u32)>,
    }
    let mut mergeable_pick_names: HashSet<String> = HashSet::new();
    let mut resolved_schema_picks: HashSet<String> = HashSet::new();
    let mut planned_merges: Vec<PlannedMerge> = Vec::new();
    for pick in &plan.schema_picks {
        if plan.menu_only.contains(&pick.name) {
            resolved_schema_picks.insert(pick.name.clone());
            continue;
        }
        // Persona slots swapped via `persona_defaults` already have a `Req` in `build.reqs`.
        if winning
            .iter()
            .any(|r| r.id == pick.name && r.dst.ends_with(".vmdl_c"))
        {
            resolved_schema_picks.insert(pick.name.clone());
            continue;
        }
        let raw_model = pick.model.trim();
        let npc = npcs.get(&crate::schema::norm(&pick.hero));
        let body_dst = npc.and_then(|n| hero_body_dst(n));
        if !crate::schema::wearable_slot_any(&pick.slot) || !raw_model.ends_with(".vmdl") {
            build.skipped.push(Skip::new(
                &pick.name,
                crate::tr!(
                    "пустой слот, файла для подмены нет",
                    "empty slot, no file to replace"
                ),
            ));
            continue;
        }
        let Some(body_dst) = body_dst else {
            build.skipped.push(Skip::new(
                &pick.name,
                crate::tr!(
                    "пустой слот: не найдена модель тела героя",
                    "empty slot: hero body model not found"
                ),
            ));
            continue;
        };

        // Resolve style_model and model_swaps (e.g. Arcana refits) before computing `src_c`.
        let mut effective_model = raw_model.to_string();
        if let Some(hi) = hero_item_by_name.get(pick.name.as_str()) {
            if let Some(sm) = index.style_model(&hi.item) {
                if sm.trim().ends_with(".vmdl") {
                    effective_model = sm.trim().to_string();
                }
            }
        }
        let mut src_c = compiled_path(&effective_model).to_ascii_lowercase();
        if let Some(swapped) = model_swaps.get(&src_c) {
            src_c = swapped.to_ascii_lowercase();
            effective_model = src_c.strip_suffix("_c").unwrap_or(&src_c).to_string();
        }

        let style_skin = wanted_skins.get(&src_c).copied().unwrap_or(0);
        let mut bodygroups = Vec::new();
        if let Some(&lvl) = arcana_levels.get(&effective_model.to_ascii_lowercase()) {
            bodygroups.push(("arcana".to_string(), lvl));
        }
        if let Some(hi) = hero_item_by_name.get(pick.name.as_str()) {
            for (target_vmdl, group, choice) in index.bodygroup_choices(&hi.item) {
                let applies = target_vmdl
                    .as_deref()
                    .is_none_or(|t| compiled_path(t).eq_ignore_ascii_case(&src_c));
                if applies {
                    bodygroups.push((group, choice));
                }
            }
        }
        mergeable_pick_names.insert(pick.name.clone());
        resolved_schema_picks.insert(pick.name.clone());
        planned_merges.push(PlannedMerge {
            item_name: pick.name.clone(),
            body_dst,
            src_c,
            style_skin,
            bodygroups,
        });
    }

    // 4. Collect unplaced ambient particles (`particle_create` glows).
    // Only divert glows to `empty_slot_glows` for picks that will actually be merged;
    // for all other items, patch EVERY matching `.vmdl_c` dst (including owned donor siblings).
    let mut empty_slot_glows: HashMap<String, Vec<String>> = HashMap::new();
    for g in &build.file_glows {
        if g.place == 1 {
            continue;
        }
        if mergeable_pick_names.contains(&g.item) {
            push_unique(
                empty_slot_glows.entry(g.item.clone()).or_default(),
                &g.particle,
            );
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

    // Finalize planned empty-slot merges now that `empty_slot_glows` is populated.
    for PlannedMerge {
        item_name,
        body_dst,
        src_c,
        style_skin,
        bodygroups,
    } in planned_merges
    {
        let ambient_particles = empty_slot_glows
            .get(&item_name)
            .cloned()
            .unwrap_or_default();
        ensure_self_req(&mut build.reqs, &item_name, &body_dst);
        let entry = out.patches.entry(body_dst).or_default();
        if !entry.merge_wearables.iter().any(|w| w.src_vmdl_c == src_c) {
            entry.merge_wearables.push(PendingWearable {
                item_name,
                src_vmdl_c: src_c,
                style_skin,
                bodygroups,
                ambient_particles,
            });
        }
    }
    build
        .skipped
        .retain(|s| !resolved_schema_picks.contains(&s.name));

    // 5. `additional_wearable` modifiers: if the slot's default item already spawns an
    // `additional_wearable`, swap it cleanly via `Req` (or skip if identical) instead of
    // duplicating it on the hero body; otherwise merge into the hero body.
    for h in &plan.hero_items {
        let extra = index.additional_wearables(&h.item);
        if extra.is_empty() {
            continue;
        }
        let skin = index
            .visual_skin(&h.item)
            .filter(|&s| s > 0)
            .unwrap_or(h.item.style);
        let raw_bg = index.bodygroup_choices(&h.item);
        for hero in &h.heroes {
            let Some(npc) = npcs.get(&crate::schema::norm(hero)) else {
                continue;
            };
            let default_extras = index.default_additional_wearables(npc, &h.slot);
            for (idx_w, add_model) in extra.iter().enumerate() {
                let src_c = compiled_path(add_model).to_ascii_lowercase();
                if default_extras
                    .iter()
                    .any(|d| compiled_path(d).eq_ignore_ascii_case(&src_c))
                {
                    continue;
                }
                let bg: Vec<(String, u32)> = raw_bg
                    .iter()
                    .filter(|(t, _, _)| {
                        t.as_deref()
                            .is_none_or(|m| compiled_path(m).eq_ignore_ascii_case(&src_c))
                    })
                    .map(|(_, g, c)| (g.clone(), *c))
                    .collect();
                if let Some(def_extra) = default_extras.get(idx_w) {
                    let dst_c = compiled_path(def_extra).to_ascii_lowercase();
                    if !build
                        .reqs
                        .iter()
                        .any(|r| r.dst.eq_ignore_ascii_case(&dst_c))
                    {
                        build.reqs.push(Req {
                            id: h.item.name.clone(),
                            src: src_c,
                            dst: dst_c.clone(),
                        });
                    }
                    if skin > 0 || !bg.is_empty() {
                        let entry = out.patches.entry(dst_c).or_default();
                        if skin > 0 && entry.style_skin == 0 {
                            entry.style_skin = skin;
                        }
                        for (g, c) in &bg {
                            push_bodygroup(entry, g, *c);
                        }
                    }
                    continue;
                }
                let Some(body_dst) = hero_body_dst(npc) else {
                    continue;
                };
                ensure_self_req(&mut build.reqs, &h.item.name, &body_dst);
                let entry = out.patches.entry(body_dst).or_default();
                if !entry.merge_wearables.iter().any(|w| w.src_vmdl_c == src_c) {
                    entry.merge_wearables.push(PendingWearable {
                        item_name: h.item.name.clone(),
                        src_vmdl_c: src_c,
                        style_skin: skin,
                        bodygroups: bg,
                        ambient_particles: Vec::new(),
                    });
                }
            }
        }
    }

    // 6. Item & kinetic-gem `activity` modifiers -> promote in hero body `ASEQ` / `ANIM`,
    // preserving optional `ACT_*` activity scoping from `m.asset`.
    let mut hero_actmods: HashMap<String, Vec<ActivityModSpec>> = HashMap::new();
    for h in &plan.hero_items {
        let Some(mods) = index.modifiers(&h.item) else {
            continue;
        };
        let acts: Vec<ActivityModSpec> = mods
            .into_iter()
            .filter(|m| m.kind == "activity")
            .filter_map(|m| {
                let name = m.modifier?.trim().to_string();
                (!name.is_empty()).then(|| ActivityModSpec::scoped(m.asset.as_deref(), name))
            })
            .collect();
        if acts.is_empty() {
            continue;
        }
        for hero in &h.heroes {
            if let Some(npc) = npcs.get(&crate::schema::norm(hero)) {
                let list = hero_actmods.entry(npc.clone()).or_default();
                for a in &acts {
                    push_unique_actmod(list, a);
                }
            }
        }
    }
    if !plan.kinetic_gems.is_empty() {
        for line in crate::gems::kinetic_actmod_lines(data, &plan.kinetic_gems) {
            let mut parts = line.splitn(3, '|');
            if let (Some("actmod"), Some(npc), Some(act)) =
                (parts.next(), parts.next(), parts.next())
            {
                let spec = ActivityModSpec::unscoped(act.trim());
                push_unique_actmod(hero_actmods.entry(npc.to_string()).or_default(), &spec);
            }
        }
    }
    for (npc, acts) in hero_actmods {
        if let Some(body_dst) = hero_body_dst(&npc) {
            ensure_self_req(&mut build.reqs, &npc, &body_dst);
            let entry = out.patches.entry(body_dst).or_default();
            for a in &acts {
                push_unique_actmod(&mut entry.activity_modifiers, a);
            }
        }
    }

    // 7. Online `ASEQ` alignment whenever a hero body model is replaced by a different model.
    for r in &winning {
        if r.dst.ends_with(".vmdl_c")
            && !r.src.eq_ignore_ascii_case(&r.dst)
            && all_hero_bodies.contains(&r.dst.to_ascii_lowercase())
        {
            out.patches
                .entry(r.dst.to_ascii_lowercase())
                .or_default()
                .align_to_stock_dst = true;
        }
    }

    out
}

/// Applies all planned binary `.vmdl_c` patches to the extracted files, returning
/// a map of `lowercased_dst -> patched_bytes`.
pub(super) fn apply_file_patches(
    game_dir: &Path,
    extracted: &[(String, PathBuf)],
    patch_plan: &FilePatchPlan,
    skipped: &mut Vec<Skip>,
) -> Result<HashMap<String, Vec<u8>>, String> {
    let mut patched = HashMap::new();
    if patch_plan.is_empty() {
        return Ok(patched);
    }

    let pak_path = game_dir.join("pak01_dir.vpk");
    let mut pak = crate::s2res::PakIndex::open(&pak_path)?;

    for (dst, cached_path) in extracted {
        let key = dst.to_ascii_lowercase();
        let Some(pending) = patch_plan.patches.get(&key) else {
            continue;
        };
        let raw =
            std::fs::read(cached_path).map_err(|e| format!("{}: {e}", cached_path.display()))?;

        let stock_model_for_seq_align = if pending.align_to_stock_dst {
            pak.read(&key)
        } else {
            None
        };

        let mut merged_wearables = Vec::with_capacity(pending.merge_wearables.len());
        let mut merge_names = Vec::with_capacity(pending.merge_wearables.len());
        for w in &pending.merge_wearables {
            let Some(wear_raw) = pak.read(&w.src_vmdl_c) else {
                skipped.push(Skip::new(
                    &w.item_name,
                    crate::trf!(
                        "{} нет в pak01_dir.vpk",
                        "{} is not in pak01_dir.vpk",
                        w.src_vmdl_c
                    ),
                ));
                continue;
            };
            let wear_spec = ModelPatchSpec {
                style_skin: w.style_skin,
                bodygroups: w.bodygroups.clone(),
                ambient_particles: w.ambient_particles.clone(),
                ..Default::default()
            };
            let final_wear = s2patch::patch_vmdl(&wear_raw, &wear_spec).unwrap_or(wear_raw);
            merged_wearables.push(final_wear);
            merge_names.push(w.item_name.clone());
        }

        let spec = ModelPatchSpec {
            style_skin: pending.style_skin,
            bodygroups: pending.bodygroups.clone(),
            ambient_particles: pending.ambient_particles.clone(),
            activity_modifiers: pending.activity_modifiers.clone(),
            stock_model_for_seq_align,
            merged_wearables,
        };
        let outcome = s2patch::patch_vmdl_detailed(&raw, &spec);
        for failed_idx in outcome.failed_merges {
            if let Some(name) = merge_names.get(failed_idx) {
                skipped.push(Skip::new(
                    name,
                    crate::tr!(
                        "не удалось объединить модель предмета с моделью героя в файловом режиме",
                        "could not merge item model into hero body in file mode"
                    ),
                ));
            }
        }
        if let Some(bytes) = outcome.bytes {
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

fn push_unique_actmod(list: &mut Vec<ActivityModSpec>, spec: &ActivityModSpec) {
    if spec.modifier.trim().is_empty() {
        return;
    }
    if !list.iter().any(|x| {
        x.scoped_activity == spec.scoped_activity && x.modifier.eq_ignore_ascii_case(&spec.modifier)
    }) {
        list.push(spec.clone());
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
