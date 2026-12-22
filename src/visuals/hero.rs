//! Combine worn items with owned variants, body replacements and residual glows.

use super::swaps::{ability_effect_overrides, overrides_with_filter};
use super::{HeroItem, ItemRef, Modifier, Table};
use crate::extract::{compiled_path, Req};
use crate::schema::scalar;
use std::collections::HashMap;

/// An effect that shows nothing (Twilight Schism's in place of Luna's glaive glow).
const NULL_FX: &str = "particles/error/null.vpcf";

impl Table {
    /// For each hero asset, the files the hero's items, in any style, put in its
    /// place: the player may wear one of those items. Keys are `p|<particle>` for
    /// particle swaps (item effects only, `particles/econ/...`) and `m|<asset>` for
    /// model ones (a model, the hero's body, a unit such as Lycan's wolves).
    /// Only the items of `owned` (the account's, owned.rs): the others keep their look.
    pub fn asset_variants(
        &self,
        npc: &str,
        owned: &std::collections::HashSet<u32>,
    ) -> HashMap<String, Vec<String>> {
        let mut out: HashMap<String, Vec<String>> = HashMap::new();
        for &(index, block) in self
            .hero_items
            .get(&npc.to_ascii_lowercase())
            .map(Vec::as_slice)
            .unwrap_or(&[])
        {
            if !owned.contains(&index) {
                continue;
            }
            for m in self.modifiers_in(block) {
                let Some(group) = variant_group(&m.kind) else {
                    continue;
                };
                let (Some(asset), Some(file)) = (m.asset, m.modifier) else {
                    continue;
                };
                let lower = file.to_ascii_lowercase();
                let fits = if group == "p" {
                    lower.ends_with(".vpcf") && lower.starts_with("particles/econ/")
                } else {
                    lower.ends_with(".vmdl")
                };
                if !fits {
                    continue;
                }
                let list = out
                    .entry(format!("{group}|{}", asset.to_ascii_lowercase()))
                    .or_default();
                if !list.contains(&file) {
                    list.push(file);
                }
            }
        }
        out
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

/// Hero particles spawned in a match (the loadout-preview ones left out). A
/// preset shows an item in its default style, so other styles' ones too.
fn hero_particles(mods: &[Modifier]) -> Vec<&str> {
    mods.iter()
        .filter(|m| {
            m.kind == "particle_create" && m.asset.as_deref() != Some("npc_dota_loadout_generic")
        })
        .filter_map(|m| m.modifier.as_deref())
        .filter(|p| p.ends_with(".vpcf"))
        .collect()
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
        let Some(slot) = m.ability_slot else {
            return true;
        };
        !items[idx].heroes.iter().any(|h| {
            overridden_slots
                .get(&crate::schema::norm(h))
                .is_some_and(|s| s.contains(&slot))
        })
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
        let Some(mods) = table.modifiers(&h.item) else {
            continue;
        };
        let own = hero_particles(&mods);
        // How many of the item's glows already took a default item's place.
        let mut placed = 0;
        for hero in &h.heroes {
            let Some(npc) = npcs.get(&crate::schema::norm(hero)) else {
                continue;
            };
            let Some(block) = table.default_item(npc, &h.slot) else {
                continue;
            };
            let defaults = table.modifiers_in(block);
            let defaults = hero_particles(&defaults);
            placed = placed.max(defaults.len().min(own.len()));
            for (src, dst) in own.iter().zip(defaults) {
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
        // Owned slot item replaces default item effects; cap glow slots to its own count.
        if !h.siblings.is_empty() {
            let theirs = h
                .siblings
                .iter()
                .filter_map(|s| table.find(s))
                .map(|b| {
                    let mods = table.modifiers_in(b);
                    let mut seen = std::collections::HashSet::new();
                    hero_particles(&mods)
                        .into_iter()
                        .filter(|p| seen.insert(p.to_ascii_lowercase()))
                        .count()
                })
                .max()
                .unwrap_or(0);
            placed = placed.min(theirs);
        }
        sibling_reqs.extend(sibling_overrides(table, h, &own[..placed], &keep));
        // Remaining glows have no default particle to replace and are spawned by changer.dll.
        for particle in own.iter().skip(placed) {
            for hero in &h.heroes {
                if let Some(npc) = npcs.get(&crate::schema::norm(hero)) {
                    let place = mods
                        .iter()
                        .find(|m| {
                            m.kind == "particle_create" && m.modifier.as_deref() == Some(*particle)
                        })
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

/// Redirects an account-owned sibling item's models and effects to the preset's picked item.
fn sibling_overrides(
    table: &Table,
    h: &HeroItem,
    placed: &[&str],
    keep: &std::collections::HashSet<String>,
) -> Vec<Req> {
    let mut out = Vec::new();
    let model = h
        .model
        .as_deref()
        .map(str::trim)
        .filter(|m| m.ends_with(".vmdl"))
        .map(compiled_path);
    for sib in &h.siblings {
        let Some(block) = table.find(sib) else {
            continue;
        };
        if let Some(model) = &model {
            for m in table.style_models(block) {
                let dst = compiled_path(&m);
                if &dst != model && !keep.contains(&dst) {
                    out.push(Req {
                        id: h.item.name.clone(),
                        src: model.clone(),
                        dst,
                    });
                }
            }
        }
        let mods = table.modifiers_in(block);
        let mut seen = std::collections::HashSet::new();
        let theirs: Vec<&str> = hero_particles(&mods)
            .into_iter()
            .filter(|p| seen.insert(p.to_ascii_lowercase()))
            .collect();
        for (i, fx) in theirs.iter().enumerate() {
            let dst = compiled_path(fx);
            let src = compiled_path(placed.get(i).copied().unwrap_or(NULL_FX));
            if dst != src && !keep.contains(&dst) {
                out.push(Req {
                    id: h.item.name.clone(),
                    src,
                    dst,
                });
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
            let Some(npc) = npcs.get(&crate::schema::norm(hero)) else {
                continue;
            };
            let Some((open, close)) = table.default_item(npc, &h.slot) else {
                continue;
            };
            if let (Some(base), Some(model)) =
                (scalar(&table.text[open..=close], b"model_player"), &h.model)
            {
                desired.insert(compiled_path(&base), compiled_path(model));
            }
        }
    }
    // Explicit body/refit modifiers take precedence over a slot's model.
    desired.extend(
        reqs.iter()
            .filter(|r| r.dst.ends_with(".vmdl_c"))
            .map(|r| (r.dst.clone(), r.src.clone())),
    );
    let mut out = Vec::new();
    let mut seen = std::collections::HashSet::new();
    for h in items {
        for sib in h.siblings.iter().filter(|s| table.gives_body(s)) {
            let Some(block) = table.find(sib) else {
                continue;
            };
            for m in table.modifiers_in(block) {
                let (Some(asset), Some(model)) = (m.asset.as_deref(), m.modifier.as_deref()) else {
                    continue;
                };
                if !model.ends_with(".vmdl") {
                    continue;
                }
                let base = match m.kind.as_str() {
                    "entity_model" | "entity_clientside_model"
                        if h.heroes.iter().any(|hero| {
                            npcs.get(&crate::schema::norm(hero))
                                .is_some_and(|npc| npc.eq_ignore_ascii_case(asset))
                        }) =>
                    {
                        units.get(asset).map(String::as_str)
                    }
                    "model" | "hero_model_change" if asset.ends_with(".vmdl") => Some(asset),
                    _ => None,
                };
                let Some(base) = base else { continue };
                let base = compiled_path(base);
                let src = desired.get(&base).cloned().unwrap_or(base);
                let dst = compiled_path(model);
                if src != dst && !keep.contains(&dst) && seen.insert(dst.clone()) {
                    out.push(Req {
                        id: h.item.name.clone(),
                        src,
                        dst,
                    });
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
        if crate::catalog::is_body_slot(&h.slot)
            || crate::catalog::is_persona_slot(&h.slot)
            || table.gives_body(&h.item)
        {
            continue;
        }
        let mut defs = std::collections::BTreeSet::new();
        for hero in &h.heroes {
            if let Some(npc) = npcs.get(&crate::schema::norm(hero)) {
                defs.extend(table.body_defs(npc, &h.slot));
            }
        }
        h.siblings = defs
            .into_iter()
            .filter(|d| Some(*d) != h.item.index)
            .map(|def| ItemRef {
                index: Some(def),
                ..Default::default()
            })
            .collect();
        // Resolve styles and model refits exactly as the main override plan did.
        let base = h.model.clone();
        let defaults: std::collections::HashSet<String> = h
            .heroes
            .iter()
            .filter_map(|hero| {
                let npc = npcs.get(&crate::schema::norm(hero))?;
                let (open, close) = table.default_item(npc, &h.slot)?;
                Some(compiled_path(&scalar(
                    &table.text[open..=close],
                    b"model_player",
                )?))
            })
            .collect();
        h.model = reqs
            .iter()
            .find(|r| r.id == h.item.name && defaults.contains(&r.dst))
            .map(|r| r.src.trim_end_matches("_c").to_string())
            .or_else(|| table.style_model(&h.item))
            .or(base);
        if let Some(model) = &h.model {
            let src = compiled_path(model);
            for sibling in &h.siblings {
                if let Some(arcana) = table.player_model(sibling) {
                    let dst = compiled_path(&arcana);
                    if src != dst && !keep.contains(&dst) {
                        out.push(Req {
                            id: h.item.name.clone(),
                            src: src.clone(),
                            dst,
                        });
                    }
                }
            }
        }
        out.extend(sibling_overrides(table, h, &[], &keep));
    }
    out.extend(body_model_restores(
        table,
        &candidates,
        units,
        npcs,
        reqs,
        &keep,
    ));
    out
}

/// Also redirects owned-item asset swaps (e.g. another style of the same slot) to the preset's files.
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
        let Some(mods) = table.modifiers(&h.item) else {
            continue;
        };
        for m in &mods {
            let Some(group) = variant_group(&m.kind) else {
                continue;
            };
            let (Some(asset), Some(modifier)) = (m.asset.as_deref(), m.modifier.as_deref()) else {
                continue;
            };
            let ext = if group == "p" { ".vpcf" } else { ".vmdl" };
            if !modifier.ends_with(ext) || (group == "p" && !asset.ends_with(".vpcf")) {
                continue;
            }
            let src = compiled_path(modifier);
            let key = format!("{group}|{}", asset.to_ascii_lowercase());
            for hero in &h.heroes {
                let Some(npc) = npcs.get(&crate::schema::norm(hero)) else {
                    continue;
                };
                let of_hero = variants
                    .entry(npc.clone())
                    .or_insert_with(|| table.asset_variants(npc, owned));
                for other in of_hero.get(&key).map(Vec::as_slice).unwrap_or(&[]) {
                    let dst = compiled_path(other);
                    if dst != src
                        && !picked.contains(dst.as_str())
                        && !out.iter().any(|r| r.dst == dst)
                    {
                        out.push(Req {
                            id: h.item.name.clone(),
                            src: src.clone(),
                            dst,
                        });
                    }
                }
            }
        }
    }
    out
}
