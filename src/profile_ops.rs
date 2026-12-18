//! Shared in-process state and profile mutation helpers used by both the UI (`app.rs`)
//! and the in-game pick listener (`card.rs`) so presets, config, and catalog never diverge.

use std::collections::HashSet;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};

use crate::catalog::{self, Catalog, NO_HERO, Skin};
use crate::config::{self, Config, EtherealPick, EtherealTarget, Profile};
use crate::gamedata::GameData;

struct StoreInner {
    profiles: Vec<Profile>,
    rev: u64,
    catalog: Arc<Catalog>,
    assets: PathBuf,
    /// `config.active_profile` is the sole source of truth for the active preset index.
    config: Config,
}

/// Process-wide synchronized store for profiles, active catalog, assets dir, and config.
/// Serializes all `profiles.json` saves with in-memory updates so UI and background
/// in-game picks cannot overwrite each other's changes.
pub struct SharedStore {
    inner: Mutex<StoreInner>,
}

#[derive(Clone)]
pub struct StoreSnapshot {
    pub profiles: Vec<Profile>,
    pub active: usize,
    pub rev: u64,
}

pub enum ReplaceError {
    /// Another writer committed a newer revision before this CAS replace ran.
    Conflict(StoreSnapshot),
    /// Persisting `profiles.json` failed; in-memory state was left untouched.
    Persist(String),
}

impl SharedStore {
    pub fn new(
        profiles: Vec<Profile>,
        active: usize,
        catalog: Arc<Catalog>,
        assets: PathBuf,
        mut config: Config,
    ) -> Self {
        config.active_profile = clamp_index(active, profiles.len());
        Self {
            inner: Mutex::new(StoreInner {
                profiles,
                rev: 0,
                catalog,
                assets,
                config,
            }),
        }
    }

    pub fn config(&self) -> Config {
        self.inner.lock().unwrap_or_else(|e| e.into_inner()).config.clone()
    }

    pub fn set_config(&self, mut config: Config) {
        let mut g = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        config.active_profile = clamp_index(config.active_profile, g.profiles.len());
        g.config = config;
    }

    pub fn set_catalog(&self, catalog: Arc<Catalog>, assets: PathBuf) {
        let mut g = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        g.catalog = catalog;
        g.assets = assets;
    }

    pub fn catalog_and_assets(&self) -> (Arc<Catalog>, PathBuf) {
        let g = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        (Arc::clone(&g.catalog), g.assets.clone())
    }

    fn snapshot_locked(g: &StoreInner) -> StoreSnapshot {
        StoreSnapshot {
            profiles: g.profiles.clone(),
            active: clamp_index(g.config.active_profile, g.profiles.len()),
            rev: g.rev,
        }
    }

    /// Returns a fresh snapshot only when `rev` differs from `seen_rev`.
    pub fn snapshot_if_changed(&self, seen_rev: u64) -> Option<StoreSnapshot> {
        let g = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        if g.rev == seen_rev {
            return None;
        }
        Some(Self::snapshot_locked(&g))
    }

    /// Compare-and-swap replace of profiles from the UI, persisting `profiles.json` before
    /// committing to memory so write errors or concurrent updates never drop changes.
    pub fn replace_profiles(
        &self,
        expected_rev: u64,
        profiles: &[Profile],
        active: usize,
    ) -> Result<u64, ReplaceError> {
        self.replace_profiles_with(expected_rev, profiles, active, config::save_profiles)
    }

    fn replace_profiles_with<F>(
        &self,
        expected_rev: u64,
        profiles: &[Profile],
        active: usize,
        persist: F,
    ) -> Result<u64, ReplaceError>
    where
        F: FnOnce(&[Profile]) -> Result<(), String>,
    {
        let mut g = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        if g.rev != expected_rev {
            return Err(ReplaceError::Conflict(Self::snapshot_locked(&g)));
        }
        if let Err(e) = persist(profiles) {
            return Err(ReplaceError::Persist(e));
        }
        g.profiles = profiles.to_vec();
        g.config.active_profile = clamp_index(active, g.profiles.len());
        g.rev = g.rev.wrapping_add(1);
        Ok(g.rev)
    }

    /// Applies a UI mutation directly to a cloned copy of the latest profiles under the store lock.
    /// When `mutate` reports `changed == true`, persists `profiles.json` before committing so
    /// concurrent background updates are never overwritten and persist failures roll back cleanly.
    pub fn update_profiles<T, F>(&self, mutate: F) -> Result<(T, StoreSnapshot), String>
    where
        F: FnOnce(&mut Vec<Profile>, &mut usize, &Catalog) -> (T, bool),
    {
        self.update_profiles_with(mutate, config::save_profiles)
    }

    fn update_profiles_with<T, F, P>(&self, mutate: F, persist: P) -> Result<(T, StoreSnapshot), String>
    where
        F: FnOnce(&mut Vec<Profile>, &mut usize, &Catalog) -> (T, bool),
        P: FnOnce(&[Profile]) -> Result<(), String>,
    {
        let mut g = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        let catalog = Arc::clone(&g.catalog);
        let mut next_profiles = g.profiles.clone();
        let mut next_active = clamp_index(g.config.active_profile, next_profiles.len());
        let (value, changed) = mutate(&mut next_profiles, &mut next_active, &catalog);
        next_active = clamp_index(next_active, next_profiles.len());
        if changed {
            persist(&next_profiles)?;
            g.profiles = next_profiles;
            g.config.active_profile = next_active;
            g.rev = g.rev.wrapping_add(1);
        } else {
            g.config.active_profile = next_active;
        }
        Ok((value, Self::snapshot_locked(&g)))
    }

    /// Applies `mutate` to the active profile under the store lock. When `mutate` returns
    /// `Ok(Some(value))`, persists `profiles.json` while still holding the lock and returns
    /// the cloned snapshot needed to run an apply job outside the lock.
    pub fn mutate_active<T, F>(&self, mutate: F) -> Result<Option<(T, Config, Arc<Catalog>, PathBuf, Profile)>, String>
    where
        F: FnOnce(&mut Profile, &Catalog, &Config) -> Result<Option<T>, String>,
    {
        self.mutate_active_with(mutate, config::save_profiles)
    }

    fn mutate_active_with<T, F, P>(
        &self,
        mutate: F,
        persist: P,
    ) -> Result<Option<(T, Config, Arc<Catalog>, PathBuf, Profile)>, String>
    where
        F: FnOnce(&mut Profile, &Catalog, &Config) -> Result<Option<T>, String>,
        P: FnOnce(&[Profile]) -> Result<(), String>,
    {
        let mut g = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        if g.profiles.is_empty() {
            return Err("no active profile".into());
        }
        let idx = clamp_index(g.config.active_profile, g.profiles.len());
        let catalog = Arc::clone(&g.catalog);
        let cfg = g.config.clone();
        let assets = g.assets.clone();
        let before = g.profiles[idx].clone();
        let value = match mutate(&mut g.profiles[idx], &catalog, &cfg) {
            Ok(Some(v)) => v,
            Ok(None) => {
                g.profiles[idx] = before;
                return Ok(None);
            }
            Err(e) => {
                g.profiles[idx] = before;
                return Err(e);
            }
        };
        if let Err(e) = persist(&g.profiles) {
            g.profiles[idx] = before;
            return Err(format!("save profiles: {e}"));
        }
        g.config.active_profile = idx;
        g.rev = g.rev.wrapping_add(1);
        let profile = g.profiles[idx].clone();
        Ok(Some((value, cfg, catalog, assets, profile)))
    }
}

pub fn clamp_index(active: usize, len: usize) -> usize {
    if len == 0 { 0 } else { active.min(len - 1) }
}

/// Compares hero display names ignoring case, whitespace, and punctuation.
pub fn same_hero(a: &str, b: &str) -> bool {
    let norm = |s: &str| s.chars().filter(|c| c.is_alphanumeric()).collect::<String>().to_lowercase();
    !a.trim().is_empty() && norm(a) == norm(b)
}

pub enum ToggleOutcome {
    Removed,
    Added { replaced: Vec<String> },
}

/// Adds an item if missing (replacing conflicting items in the same hero/slot) or removes it if already worn.
pub fn toggle_skin(profile: &mut Profile, catalog: &Catalog, id: &str) -> ToggleOutcome {
    if let Some(pos) = profile.skins.iter().position(|s| s == id) {
        profile.skins.remove(pos);
        return ToggleOutcome::Removed;
    }
    let replaced = equip_skin(profile, catalog, id);
    ToggleOutcome::Added { replaced }
}

/// Removes cross-equipped `persona_items` entries overridden by equipping a native persona item.
pub fn clear_persona_item_for(profile: &mut Profile, skin: &Skin) -> bool {
    if !catalog::is_persona_slot(&skin.slot) {
        return false;
    }
    let mut removed = false;
    for h in skin.hero_names() {
        removed |= profile
            .persona_items
            .remove(&catalog::persona_item_key(h, &skin.slot))
            .is_some();
    }
    removed
}

/// Equips `id` in `profile`, removing conflicting items in `profile.skins` and overlapping persona overrides.
pub fn equip_skin(profile: &mut Profile, catalog: &Catalog, id: &str) -> Vec<String> {
    if profile.skins.iter().any(|s| s == id) {
        return Vec::new();
    }
    let mut replaced: Vec<String> = Vec::new();
    if let Some(new_skin) = catalog.get(id) {
        clear_persona_item_for(profile, new_skin);
        profile.skins.retain(|other_id| match catalog.get(other_id) {
            Some(o) if new_skin.conflicts_with(o) => {
                replaced.push(o.name.clone());
                false
            }
            _ => true,
        });
    }
    profile.skins.push(id.to_string());
    replaced
}

/// Ensures an existing catalog item is equipped in `profile` when socketing a gem into it (skips `hero:` keys).
pub fn ensure_item_selected(profile: &mut Profile, catalog: &Catalog, id: &str) {
    if id.starts_with(crate::gems::HERO_KEY_PREFIX) || catalog.get(id).is_none() {
        return;
    }
    equip_skin(profile, catalog, id);
}

/// Ensures the hero's `persona_selector` is equipped in `profile`. Returns `true` if added.
pub fn ensure_persona_equipped(profile: &mut Profile, catalog: &Catalog, hero: &str) -> bool {
    let has_persona = profile
        .skins
        .iter()
        .filter_map(|id| catalog.get(id))
        .any(|s| s.slot == "persona_selector" && s.fits_hero(hero));
    if has_persona {
        return false;
    }
    if let Some(p) = catalog
        .skins_for_hero(hero)
        .into_iter()
        .find(|s| s.slot == "persona_selector")
    {
        return crate::picks::wear(profile, catalog, &[p]);
    }
    false
}

/// Equips `id` into `persona_slot` for `hero`, removing any native item in the same persona slot
/// and ensuring `persona_selector` is equipped. Returns `true` if `profile` changed.
pub fn equip_persona_item(profile: &mut Profile, catalog: &Catalog, hero: &str, persona_slot: &str, id: &str) -> bool {
    let mut changed = false;
    let before = profile.skins.len();
    profile.skins.retain(|other_id| {
        !catalog
            .get(other_id)
            .is_some_and(|s| s.slot == persona_slot && s.fits_hero(hero))
    });
    changed |= profile.skins.len() != before;
    let key = catalog::persona_item_key(hero, persona_slot);
    if profile.persona_items.get(&key).map(String::as_str) != Some(id) {
        profile.persona_items.insert(key, id.to_string());
        changed = true;
    }
    changed |= ensure_persona_equipped(profile, catalog, hero);
    changed
}

/// Toggles a regular hero item inside a persona slot (removes if already active, equips otherwise).
pub fn toggle_persona_item(profile: &mut Profile, catalog: &Catalog, hero: &str, persona_slot: &str, id: &str) -> bool {
    let key = catalog::persona_item_key(hero, persona_slot);
    if profile.persona_items.get(&key).is_some_and(|cur| cur == id) {
        profile.persona_items.remove(&key);
        return false;
    }
    equip_persona_item(profile, catalog, hero, persona_slot, id);
    true
}

/// Puts the hero's persona selector on (`want = Some(true)`), off (`Some(false)`), or toggles (`None`).
/// Returns `Ok((now_on, changed))` or `Err` if no persona exists for `hero`.
pub fn set_persona(profile: &mut Profile, catalog: &Catalog, hero: &str, want: Option<bool>) -> Result<(bool, bool), String> {
    let personas: Vec<&Skin> = if !catalog.heroes().is_empty() {
        let mut seen = HashSet::new();
        catalog
            .heroes()
            .iter()
            .filter(|h| same_hero(h, hero))
            .flat_map(|h| catalog.skins_for_hero(h))
            .filter(|s| s.slot == "persona_selector" && seen.insert(s.id.as_str()))
            .collect()
    } else {
        catalog
            .skins
            .iter()
            .filter(|s| s.slot == "persona_selector" && s.hero_names().iter().any(|h| same_hero(h, hero)))
            .collect()
    };
    let Some(first) = personas.first() else {
        return Err(format!("no persona found for {hero}"));
    };
    let worn = profile.skins.iter().any(|id| personas.iter().any(|p| &p.id == id));
    let on = want.unwrap_or(!worn);
    if on == worn {
        return Ok((worn, false));
    }
    if worn {
        profile.skins.retain(|id| !personas.iter().any(|p| &p.id == id));
    } else {
        crate::picks::wear(profile, catalog, &[*first]);
    }
    Ok((on, true))
}

/// Updates styles for the given item names considering worn items from both `skins` and `persona_items`.
/// When `only_styled` is `true`, items with no known style names are skipped.
pub fn set_styles<'a>(
    profile: &mut Profile,
    catalog: &Catalog,
    item_names: impl IntoIterator<Item = &'a str>,
    style: u32,
    only_styled: bool,
) -> bool {
    let before = profile.styles.clone();
    let mut seen_ids: HashSet<&str> = HashSet::with_capacity(profile.skins.len() + profile.persona_items.len());
    let worn: Vec<String> = profile
        .skins
        .iter()
        .chain(profile.persona_items.values())
        .filter(|id| seen_ids.insert(id.as_str()))
        .filter_map(|id| catalog.get(id))
        .map(|s| s.name.clone())
        .collect();
    for name in item_names {
        if !only_styled || !crate::styles::of(name).is_empty() {
            crate::styles::set(&mut profile.styles, name, style, &worn);
        }
    }
    profile.styles != before
}

/// Sets or clears the prismatic gem for `id`. Keeps at most one active prismatic colour per hero
/// and removes legacy name-keyed entries. Returns `true` if the item existed in `catalog`.
pub fn set_prismatic_gem(profile: &mut Profile, catalog: &Catalog, id: &str, color: Option<&str>) -> bool {
    let Some(skin) = catalog.get(id) else {
        return false;
    };
    let name = skin.name.as_str();
    let heroes = skin.hero_names();
    if !heroes.is_empty() {
        for h in &heroes {
            for s in catalog.skins_for_hero(h) {
                profile.gems.remove(&s.id);
                profile.gems.remove(&s.name);
            }
        }
    }
    profile.gems.remove(id);
    profile.gems.remove(name);
    if let Some(c) = color.map(str::trim).filter(|c| !c.is_empty()) {
        profile.gems.insert(id.to_string(), c.to_string());
    }
    true
}

fn is_ethereal_colorable_in(gems: &[crate::gems::EtherealGem], effect: u32) -> bool {
    gems.iter().find(|e| e.id == effect).is_some_and(|e| e.colorable)
}

/// Returns whether ethereal effect `effect` supports custom tint colors according to `gamedata`.
pub fn is_ethereal_colorable(gamedata: Option<&GameData>, effect: u32) -> bool {
    gamedata.is_some_and(|gd| is_ethereal_colorable_in(&gd.ethereal_gems, effect))
}

/// Sets or clears the ethereal gem for `target_id` (catalog item id or `hero:` key).
/// Preserves existing tint color when `keep_color` is `true`, cleans legacy name keys,
/// and equips the item when socketing an effect.
pub fn set_ethereal_gem(
    profile: &mut Profile,
    catalog: &Catalog,
    target_id: &str,
    effect: Option<u32>,
    keep_color: bool,
) {
    let skin = catalog.get(target_id);
    let legacy_name = skin.map(|s| s.name.clone());
    match effect {
        Some(eff_id) => {
            let prev_color = profile
                .ethereal_gems
                .get(target_id)
                .or_else(|| legacy_name.as_deref().and_then(|n| profile.ethereal_gems.get(n)))
                .and_then(|p| p.color.clone());
            let target = if let Some((_, slot_opt)) = crate::gems::parse_hero_key(target_id) {
                match slot_opt {
                    Some(s) => EtherealTarget::Slot(s.to_string()),
                    None => EtherealTarget::Hero,
                }
            } else if skin.is_some_and(|s| crate::schema::wearable_slot(&s.slot) && s.model.is_some()) {
                EtherealTarget::Item
            } else {
                EtherealTarget::Hero
            };
            if let Some(ref name) = legacy_name {
                profile.ethereal_gems.remove(name);
            }
            profile.ethereal_gems.insert(
                target_id.to_string(),
                EtherealPick {
                    effect: eff_id,
                    color: if keep_color { prev_color } else { None },
                    target,
                },
            );
            if skin.is_some() {
                ensure_item_selected(profile, catalog, target_id);
            }
        }
        None => {
            profile.ethereal_gems.remove(target_id);
            if let Some(ref name) = legacy_name {
                profile.ethereal_gems.remove(name);
            }
        }
    }
}

/// Updates the tint color of an active ethereal gem (checking both `target_id` and legacy item name).
/// Returns `true` if a matching pick existed and was updated.
pub fn set_ethereal_color(profile: &mut Profile, catalog: &Catalog, target_id: &str, color: Option<String>) -> bool {
    let legacy_name = catalog.get(target_id).map(|s| s.name.clone());
    let pick = if profile.ethereal_gems.contains_key(target_id) {
        profile.ethereal_gems.get_mut(target_id)
    } else if let Some(ref name) = legacy_name {
        profile.ethereal_gems.get_mut(name)
    } else {
        None
    };
    let Some(pick) = pick else {
        return false;
    };
    pick.color = color.map(|s| s.trim().to_string()).filter(|s| !s.is_empty());
    true
}

fn hero_skin_keys(catalog: &Catalog, hero_name: &str) -> HashSet<String> {
    catalog
        .skins_for_hero(hero_name)
        .into_iter()
        .flat_map(|s| [s.id.clone(), s.name.clone()])
        .collect()
}

fn key_matches_hero(key: &str, hero_name: &str, skin_keys: &HashSet<String>) -> bool {
    crate::gems::parse_hero_key(key)
        .is_some_and(|(h, _)| crate::schema::norm(h) == crate::schema::norm(hero_name))
        || skin_keys.contains(key)
}

fn is_real_hero(hero_name: &str) -> bool {
    !hero_name.is_empty() && hero_name != NO_HERO && hero_name != "—"
}

/// Removes `kinetic_id` from `target_id` and (when `hero_name` is non-empty) any item/hero key of that hero.
pub fn remove_kinetic_gem(
    profile: &mut Profile,
    catalog: &Catalog,
    target_id: Option<&str>,
    hero_name: &str,
    kinetic_id: u32,
) -> bool {
    let is_hero_ctx = is_real_hero(hero_name);
    let skin_keys = if is_hero_ctx {
        hero_skin_keys(catalog, hero_name)
    } else {
        HashSet::new()
    };
    let mut removed = false;
    profile.kinetic_gems.retain(|k, list| {
        let matches = target_id.is_some_and(|t| k == t)
            || (is_hero_ctx && key_matches_hero(k, hero_name, &skin_keys));
        if matches {
            let before = list.len();
            list.retain(|&id| id != kinetic_id);
            removed |= list.len() != before;
        }
        !list.is_empty()
    });
    removed
}

/// Toggles `kinetic_id` on `target_id` (removing it from any slot on `hero_name` if already active).
pub fn toggle_kinetic_gem(profile: &mut Profile, catalog: &Catalog, target_id: &str, hero_name: &str, kinetic_id: u32) {
    if remove_kinetic_gem(profile, catalog, Some(target_id), hero_name, kinetic_id) {
        return;
    }
    let entry = profile.kinetic_gems.entry(target_id.to_string()).or_default();
    if !entry.contains(&kinetic_id) {
        entry.push(kinetic_id);
    }
    ensure_item_selected(profile, catalog, target_id);
}

/// Clears all kinetic gems matching `target_id` or `hero_name`. Returns `true` if any key was removed.
pub fn clear_kinetic_gems(profile: &mut Profile, catalog: &Catalog, target_id: Option<&str>, hero_name: &str) -> bool {
    let is_hero_ctx = is_real_hero(hero_name);
    let skin_keys = if is_hero_ctx {
        hero_skin_keys(catalog, hero_name)
    } else {
        HashSet::new()
    };
    let before = profile.kinetic_gems.len();
    profile.kinetic_gems.retain(|k, _| {
        !(target_id.is_some_and(|t| k == t) || (is_hero_ctx && key_matches_hero(k, hero_name, &skin_keys)))
    });
    profile.kinetic_gems.len() != before
}

/// Applies an in-game kinetic gem operation (`-`, `+id`, `-id`, `old:new`, or `id`).
pub fn apply_kinetic_op(
    profile: &mut Profile,
    catalog: &Catalog,
    item_id: Option<&str>,
    hero_display: Option<&str>,
    op: &str,
) {
    let hero_name = hero_display.unwrap_or("");
    let add_id = |profile: &mut Profile, kid: u32| {
        if let Some(id) = item_id {
            if catalog.get(id).is_some() {
                ensure_item_selected(profile, catalog, id);
                let list = profile.kinetic_gems.entry(id.to_string()).or_default();
                if !list.contains(&kid) {
                    list.push(kid);
                }
                return;
            }
        }
        if is_real_hero(hero_name) {
            let list = profile
                .kinetic_gems
                .entry(format!("{}{hero_name}", crate::gems::HERO_KEY_PREFIX))
                .or_default();
            if !list.contains(&kid) {
                list.push(kid);
            }
        }
    };

    if op == "-" {
        clear_kinetic_gems(profile, catalog, item_id, hero_name);
    } else if let Some(rest) = op.strip_prefix('+') {
        if let Ok(kid) = rest.parse::<u32>() {
            add_id(profile, kid);
        }
    } else if let Some(rest) = op.strip_prefix('-') {
        if let Ok(kid) = rest.parse::<u32>() {
            remove_kinetic_gem(profile, catalog, item_id, hero_name, kid);
        }
    } else if let Some((old_s, new_s)) = op.split_once(':') {
        if let Ok(old_id) = old_s.parse::<u32>() {
            remove_kinetic_gem(profile, catalog, item_id, hero_name, old_id);
        }
        if let Ok(new_id) = new_s.parse::<u32>() {
            add_id(profile, new_id);
        }
    } else if let Ok(kid) = op.parse::<u32>() {
        add_id(profile, kid);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample_catalog() -> Catalog {
        let json = serde_json::json!({
            "skins": [
                { "id": "10", "name": "Blade A", "hero": "HeroA", "heroes": ["HeroA"], "slot": "weapon", "model": "models/a.vmdl" },
                { "id": "11", "name": "Blade B", "hero": "HeroA", "heroes": ["HeroA"], "slot": "weapon", "model": "models/b.vmdl" },
                { "id": "12", "name": "Persona A", "hero": "HeroA", "heroes": ["HeroA"], "slot": "persona_selector" },
                { "id": "13", "name": "Persona Blade", "hero": "HeroA", "heroes": ["HeroA"], "slot": "weapon_persona_1", "model": "models/pb.vmdl" },
                { "id": "14", "name": "Blade A - Offhand", "hero": "HeroA", "heroes": ["HeroA"], "slot": "offhand_weapon", "model": "models/o.vmdl" },
                { "id": "15", "name": "Shared Crown", "hero": "HeroA +1", "heroes": ["HeroA", "HeroB"], "slot": "head", "model": "models/c.vmdl" },
                { "id": "16", "name": "HeroB Helm", "hero": "HeroB", "heroes": ["HeroB"], "slot": "head", "model": "models/h.vmdl" },
                { "id": "17", "name": "General One", "hero": "—", "heroes": [], "slot": "courier", "model": "models/g1.vmdl" },
                { "id": "18", "name": "General Two", "hero": "—", "heroes": [], "slot": "courier", "model": "models/g2.vmdl" },
                { "id": "19", "name": "Spaced Blade", "hero": "Hero A", "heroes": ["Hero A"], "slot": "weapon", "model": "models/s.vmdl" }
            ]
        });
        let mut cat: Catalog = serde_json::from_value(json).unwrap();
        cat.rebuild_index();
        cat
    }

    #[test]
    fn toggle_persona_item_equips_persona_selector_and_clears_native_slot() {
        let cat = sample_catalog();
        let mut p = Profile::default();
        p.skins.push("13".into());
        assert!(toggle_persona_item(&mut p, &cat, "HeroA", "weapon_persona_1", "10"));
        assert!(!p.skins.contains(&"13".into()));
        assert!(p.skins.contains(&"12".into()));
        assert_eq!(p.persona_items.get("HeroA|weapon_persona_1").map(String::as_str), Some("10"));
        assert!(!toggle_persona_item(&mut p, &cat, "HeroA", "weapon_persona_1", "10"));
        assert!(!p.persona_items.contains_key("HeroA|weapon_persona_1"));
    }

    #[test]
    fn prismatic_gem_keeps_one_color_per_hero_and_cleans_legacy_keys() {
        let cat = sample_catalog();
        let mut p = Profile::default();
        p.gems.insert("Blade B".into(), "OldColor".into());
        assert!(set_prismatic_gem(&mut p, &cat, "10", Some("  NewColor  ")));
        assert_eq!(p.gems.len(), 1);
        assert_eq!(p.gems.get("10").map(String::as_str), Some("NewColor"));
        assert!(set_prismatic_gem(&mut p, &cat, "10", None));
        assert!(p.gems.is_empty());
    }

    #[test]
    fn ethereal_and_kinetic_ops_handle_legacy_keys_and_selection() {
        let cat = sample_catalog();
        let mut p = Profile::default();
        p.ethereal_gems.insert("Blade A".into(), EtherealPick {
            effect: 1,
            color: Some("Red".into()),
            target: EtherealTarget::Item,
        });
        assert!(set_ethereal_color(&mut p, &cat, "10", Some(" Blue ".into())));
        assert_eq!(p.ethereal_gems.get("Blade A").and_then(|e| e.color.as_deref()), Some("Blue"));

        set_ethereal_gem(&mut p, &cat, "10", Some(2), true);
        assert!(!p.ethereal_gems.contains_key("Blade A"));
        assert_eq!(p.ethereal_gems.get("10").and_then(|e| e.color.as_deref()), Some("Blue"));
        assert!(p.skins.contains(&"10".into()));
        set_ethereal_gem(&mut p, &cat, "10", Some(3), false);
        assert_eq!(p.ethereal_gems.get("10").and_then(|e| e.color.as_deref()), None);

        toggle_kinetic_gem(&mut p, &cat, "10", "HeroA", 42);
        assert_eq!(p.kinetic_gems.get("10"), Some(&vec![42]));
        apply_kinetic_op(&mut p, &cat, Some("11"), Some("HeroA"), "42:99");
        assert!(!p.kinetic_gems.contains_key("10"));
        assert_eq!(p.kinetic_gems.get("11"), Some(&vec![99]));
        assert!(clear_kinetic_gems(&mut p, &cat, None, "HeroA"));
        assert!(p.kinetic_gems.is_empty());
    }

    #[test]
    fn set_persona_toggles_and_errors_on_unknown_hero() {
        let cat = sample_catalog();
        let mut p = Profile::default();
        assert_eq!(set_persona(&mut p, &cat, "hero a", Some(true)), Ok((true, true)));
        assert_eq!(set_persona(&mut p, &cat, "HeroA", Some(true)), Ok((true, false)));
        assert_eq!(set_persona(&mut p, &cat, "HeroA", None), Ok((false, true)));
        assert!(set_persona(&mut p, &cat, "Missing", None).is_err());
    }

    #[test]
    fn shared_store_serializes_concurrent_updates_and_rolls_back_on_error() {
        let cat = Arc::new(sample_catalog());
        let store = Arc::new(SharedStore::new(
            vec![Profile::default()],
            0,
            Arc::clone(&cat),
            PathBuf::new(),
            Config::default(),
        ));
        let err = store.mutate_active_with(
            |p, _, _| {
                p.skins.push("10".into());
                Ok(Some(()))
            },
            |_| Err("disk full".into()),
        );
        assert!(err.is_err());
        assert!(store.snapshot_if_changed(0).is_none());

        let mut threads = Vec::new();
        for i in 0..8usize {
            let s = Arc::clone(&store);
            threads.push(std::thread::spawn(move || {
                let _ = s.mutate_active_with(
                    |p, _, _| {
                        p.skins.push(format!("k{i}"));
                        Ok(Some(()))
                    },
                    |_| Ok(()),
                );
            }));
        }
        for t in threads {
            t.join().unwrap();
        }
        let snap = store.snapshot_if_changed(0).unwrap();
        assert_eq!(snap.rev, 8);
        assert_eq!(snap.profiles[0].skins.len(), 8);
    }

    #[test]
    fn shared_store_replace_cas_rollback_and_single_active_source() {
        let cat = Arc::new(sample_catalog());
        let p0 = Profile { id: 1, name: "A".into(), ..Default::default() };
        let p1 = Profile { id: 2, name: "B".into(), ..Default::default() };
        let store = SharedStore::new(vec![p0.clone(), p1.clone()], 0, cat, PathBuf::new(), Config::default());

        // Persist failure rolls back cleanly without bumping rev or active_profile.
        let err = store.replace_profiles_with(0, &[p0.clone()], 1, |_| Err("io".into()));
        assert!(matches!(err, Err(ReplaceError::Persist(_))));
        assert!(store.snapshot_if_changed(0).is_none());
        assert_eq!(store.config().active_profile, 0);

        // mutate_active_with rolls back in-place edits on Ok(None) and Err.
        let _ = store.mutate_active_with::<(), _, _>(
            |p, _, _| {
                p.skins.push("10".into());
                Ok(None)
            },
            |_| Ok(()),
        );
        let _ = store.mutate_active_with::<(), _, _>(
            |p, _, _| {
                p.skins.push("10".into());
                Err("abort".into())
            },
            |_| Ok(()),
        );
        assert!(store.snapshot_if_changed(0).is_none());

        // Valid replace updates rev and config.active_profile (sole source of truth).
        let Ok(rev1) = store.replace_profiles_with(0, &[p0.clone(), p1.clone()], 1, |_| Ok(())) else {
            panic!("expected CAS replace to succeed");
        };
        assert_eq!(rev1, 1);
        assert_eq!(store.config().active_profile, 1);

        // Stale expected_rev triggers Conflict without overwriting.
        let conflict = store.replace_profiles_with(0, &[p0.clone()], 0, |_| Ok(()));
        assert!(matches!(conflict, Err(ReplaceError::Conflict(ref s)) if s.rev == 1 && s.profiles.len() == 2));

        // update_profiles_with rolls back on persist error and preserves active index sync.
        let upd_err = store.update_profiles_with(
            |ps, active, _| {
                ps.remove(0);
                *active = 0;
                ((), true)
            },
            |_| Err("busy".into()),
        );
        assert!(upd_err.is_err());
        assert_eq!(store.config().active_profile, 1);
        assert_eq!(store.snapshot_if_changed(0).unwrap().profiles.len(), 2);

        let ((), snap) = store
            .update_profiles_with(
                |ps, active, _| {
                    ps.remove(0);
                    *active = 0;
                    ((), true)
                },
                |_| Ok(()),
            )
            .unwrap();
        assert_eq!(snap.rev, 2);
        assert_eq!(snap.active, 0);
        assert_eq!(store.config().active_profile, 0);
    }

    #[test]
    fn equip_toggle_styles_and_gem_edge_cases() {
        let cat = sample_catalog();
        let mut p = Profile::default();
        p.persona_items.insert("HeroA|weapon_persona_1".into(), "10".into());

        // Equipping native persona weapon clears overlapping cross-equipped persona_item.
        assert!(equip_skin(&mut p, &cat, "13").is_empty());
        assert!(!p.persona_items.contains_key("HeroA|weapon_persona_1"));
        assert!(matches!(toggle_skin(&mut p, &cat, "10"), ToggleOutcome::Added { replaced } if replaced.is_empty()));
        assert!(matches!(toggle_skin(&mut p, &cat, "11"), ToggleOutcome::Added { replaced } if replaced == vec!["Blade A"]));
        assert!(matches!(toggle_skin(&mut p, &cat, "11"), ToggleOutcome::Removed));

        // set_styles propagates to matching set pieces worn via persona_items too.
        p.persona_items.insert("HeroA|offhand_weapon_persona_1".into(), "14".into());
        assert!(set_styles(&mut p, &cat, ["Blade A"], 1, false));
        assert_eq!(p.styles.get("Blade A"), Some(&1));
        assert_eq!(p.styles.get("Blade A - Offhand"), Some(&1));
        assert!(set_styles(&mut p, &cat, ["Blade A"], 0, false));
        assert!(p.styles.is_empty());

        // Prismatic gem on general items does not clear other general items; multi-hero clears both heroes.
        assert!(set_prismatic_gem(&mut p, &cat, "17", Some("Gold")));
        assert!(set_prismatic_gem(&mut p, &cat, "18", Some("Silver")));
        assert_eq!(p.gems.get("17").map(String::as_str), Some("Gold"));
        assert_eq!(p.gems.get("18").map(String::as_str), Some("Silver"));
        assert!(set_prismatic_gem(&mut p, &cat, "16", Some("OldB")));
        assert!(set_prismatic_gem(&mut p, &cat, "15", Some("Multi")));
        assert!(!p.gems.contains_key("16"));
        assert_eq!(p.gems.get("15").map(String::as_str), Some("Multi"));

        // Unknown id in set_ethereal_gem must not be inserted into profile.skins.
        set_ethereal_gem(&mut p, &cat, "9999", Some(5), false);
        assert!(!p.skins.contains(&"9999".into()));

        // apply_kinetic_op "-" without hero clears item_id; schema::norm matches hyphenated/spaced hero keys.
        p.kinetic_gems.insert("17".into(), vec![7]);
        apply_kinetic_op(&mut p, &cat, Some("17"), None, "-");
        assert!(!p.kinetic_gems.contains_key("17"));
        p.kinetic_gems.insert("hero:Hero-A".into(), vec![33]);
        assert!(remove_kinetic_gem(&mut p, &cat, None, "Hero A", 33));
        assert!(p.kinetic_gems.is_empty());

        // is_ethereal_colorable handles None and EtherealGem entries.
        assert!(!is_ethereal_colorable(None, 1));
        let gems = vec![crate::gems::EtherealGem {
            id: 15,
            label_en: "E".into(),
            label_ru: "E".into(),
            system: "p".into(),
            attach_type: String::new(),
            default_color: None,
            seasonal: false,
            colorable: true,
        }];
        assert!(is_ethereal_colorable_in(&gems, 15));
        assert!(!is_ethereal_colorable_in(&gems, 99));
    }
}
