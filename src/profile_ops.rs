//! Shared in-process state and profile mutation helpers used by both the UI (`app.rs`)
//! and the in-game pick listener (`card.rs`) so presets, config, and catalog never diverge.

use std::collections::HashSet;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};

use crate::catalog::{self, Catalog, Skin, NO_HERO};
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

/// Cloned snapshot returned by [`SharedStore::mutate_active`] after persisting a change.
pub type ActiveMutation<T> = (T, Config, Arc<Catalog>, PathBuf, Profile);

/// Run on startup, preset import and every catalog replacement. Unknown IDs
/// survive the demo catalog and are resolved when the complete one arrives.
pub fn normalize_profiles(profiles: &mut [Profile], catalog: &Catalog) -> bool {
    let mut changed = false;
    for profile in profiles {
        let before = profile.skins.len();
        crate::picks::dedupe_slots(profile, catalog);
        changed |= before != profile.skins.len();
        changed |= profile.normalize_keys(catalog);
    }
    changed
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
        self.inner
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .config
            .clone()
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

    /// Keep a concurrent pick from landing between migration and publication.
    pub fn replace_catalog(
        &self,
        catalog: Arc<Catalog>,
        assets: PathBuf,
        persist: impl FnOnce(&[Profile]) -> Result<(), String>,
    ) -> Result<StoreSnapshot, String> {
        let mut g = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        let mut profiles = g.profiles.clone();
        if normalize_profiles(&mut profiles, &catalog) {
            persist(&profiles)?;
            g.profiles = profiles;
            g.rev = g.rev.wrapping_add(1);
        }
        g.catalog = catalog;
        g.assets = assets;
        Ok(Self::snapshot_locked(&g))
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

    /// Applies a UI mutation directly to a cloned copy of the latest profiles under the store lock.
    /// When `mutate` reports `changed == true`, persists `profiles.json` before committing so
    /// concurrent background updates are never overwritten and persist failures roll back cleanly.
    pub fn update_profiles<T, F>(&self, mutate: F) -> Result<(T, StoreSnapshot), String>
    where
        F: FnOnce(&mut Vec<Profile>, &mut usize, &Catalog) -> (T, bool),
    {
        self.update_profiles_with(mutate, config::save_profiles)
    }

    fn update_profiles_with<T, F, P>(
        &self,
        mutate: F,
        persist: P,
    ) -> Result<(T, StoreSnapshot), String>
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
    pub fn mutate_active<T, F>(&self, mutate: F) -> Result<Option<ActiveMutation<T>>, String>
    where
        F: FnOnce(&mut Profile, &Catalog, &Config) -> Result<Option<T>, String>,
    {
        self.mutate_active_with(mutate, config::save_profiles)
    }

    fn mutate_active_with<T, F, P>(
        &self,
        mutate: F,
        persist: P,
    ) -> Result<Option<ActiveMutation<T>>, String>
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
    if len == 0 {
        0
    } else {
        active.min(len - 1)
    }
}

/// Compares hero display names ignoring case, whitespace, and punctuation.
pub fn same_hero(a: &str, b: &str) -> bool {
    let norm = |s: &str| {
        s.chars()
            .filter(|c| c.is_alphanumeric())
            .collect::<String>()
            .to_lowercase()
    };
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
        profile
            .skins
            .retain(|other_id| match catalog.get(other_id) {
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

/// Ensures an existing catalog item is equipped in `profile` when socketing a gem into it
/// (skips `hero:` keys and items currently active via `persona_items`).
pub fn ensure_item_selected(profile: &mut Profile, catalog: &Catalog, id: &str) {
    if id.starts_with(crate::gems::HERO_KEY_PREFIX) {
        return;
    }
    let Some(skin) = catalog.get(id) else {
        return;
    };
    let active_in_persona = profile.persona_items.iter().any(|(key, val)| {
        val == id
            && (skin.slot.ends_with("_persona_1")
                || key.rsplit_once('|').is_some_and(|(hero, _)| {
                    profile
                        .skins
                        .iter()
                        .filter_map(|sid| catalog.get(sid))
                        .any(|s| s.slot == "persona_selector" && s.fits_hero(hero))
                }))
    });
    if active_in_persona {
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
pub fn equip_persona_item(
    profile: &mut Profile,
    catalog: &Catalog,
    hero: &str,
    persona_slot: &str,
    id: &str,
) -> bool {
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
pub fn toggle_persona_item(
    profile: &mut Profile,
    catalog: &Catalog,
    hero: &str,
    persona_slot: &str,
    id: &str,
) -> bool {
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
pub fn set_persona(
    profile: &mut Profile,
    catalog: &Catalog,
    hero: &str,
    want: Option<bool>,
) -> Result<(bool, bool), String> {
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
            .filter(|s| {
                s.slot == "persona_selector" && s.hero_names().iter().any(|h| same_hero(h, hero))
            })
            .collect()
    };
    let Some(first) = personas.first() else {
        return Err(format!("no persona found for {hero}"));
    };
    let worn = profile
        .skins
        .iter()
        .any(|id| personas.iter().any(|p| &p.id == id));
    let on = want.unwrap_or(!worn);
    if on == worn {
        return Ok((worn, false));
    }
    if worn {
        profile
            .skins
            .retain(|id| !personas.iter().any(|p| &p.id == id));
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
    let mut seen_ids: HashSet<&str> =
        HashSet::with_capacity(profile.skins.len() + profile.persona_items.len());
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

mod gems;
pub use gems::*;

#[cfg(test)]
mod tests;
