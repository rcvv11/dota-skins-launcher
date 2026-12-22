use super::*;

/// Sets or clears the prismatic gem for `id`. Keeps at most one active prismatic colour per hero
/// and removes legacy name-keyed entries. Returns `true` if the item existed in `catalog`.
pub fn set_prismatic_gem(
    profile: &mut Profile,
    catalog: &Catalog,
    id: &str,
    color: Option<&str>,
) -> bool {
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

pub(super) fn is_ethereal_colorable_in(gems: &[crate::gems::EtherealGem], effect: u32) -> bool {
    gems.iter()
        .find(|e| e.id == effect)
        .is_some_and(|e| e.colorable)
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
                .or_else(|| {
                    legacy_name
                        .as_deref()
                        .and_then(|n| profile.ethereal_gems.get(n))
                })
                .and_then(|p| p.color.clone());
            let target = if let Some((_, slot_opt)) = crate::gems::parse_hero_key(target_id) {
                match slot_opt {
                    Some(s) => EtherealTarget::Slot(s.to_string()),
                    None => EtherealTarget::Hero,
                }
            } else if skin
                .is_some_and(|s| crate::schema::wearable_slot_any(&s.slot) && s.model.is_some())
            {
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
pub fn set_ethereal_color(
    profile: &mut Profile,
    catalog: &Catalog,
    target_id: &str,
    color: Option<String>,
) -> bool {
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
    pick.color = color
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty());
    true
}

/// The dialog and toggle must agree about which sockets are currently worn.
/// Keep saved gems on unequipped items available for when those items return.
pub fn active_kinetic_keys(
    profile: &Profile,
    catalog: &Catalog,
    target_id: Option<&str>,
    hero_name: &str,
) -> HashSet<String> {
    let mut keys: HashSet<_> = target_id.into_iter().map(str::to_owned).collect();
    if !is_real_hero(hero_name) {
        return keys;
    }
    let hero = crate::schema::norm(hero_name);
    for id in profile
        .skins
        .iter()
        .map(String::as_str)
        .chain(profile.persona_items.iter().filter_map(|(k, v)| {
            k.rsplit_once('|')
                .is_some_and(|(h, _)| crate::schema::norm(h) == hero)
                .then_some(v.as_str())
        }))
        .chain(target_id)
    {
        if let Some(skin) = catalog.get(id).filter(|s| s.fits_hero(hero_name)) {
            keys.insert(skin.id.clone());
            keys.insert(skin.name.clone());
        }
    }
    keys.extend(
        profile
            .kinetic_gems
            .keys()
            .filter(|k| {
                crate::gems::parse_hero_key(k).is_some_and(|(h, _)| crate::schema::norm(h) == hero)
            })
            .cloned(),
    );
    keys
}

fn is_real_hero(hero_name: &str) -> bool {
    !hero_name.is_empty() && hero_name != NO_HERO && hero_name != "—"
}

/// Removes `kinetic_id` from `target_id` and (when `hero_name` is non-empty) active item/hero keys for that hero.
pub fn remove_kinetic_gem(
    profile: &mut Profile,
    catalog: &Catalog,
    target_id: Option<&str>,
    hero_name: &str,
    kinetic_id: u32,
) -> bool {
    let active = active_kinetic_keys(profile, catalog, target_id, hero_name);
    let mut removed = false;
    profile.kinetic_gems.retain(|k, list| {
        if active.contains(k) {
            let before = list.len();
            list.retain(|&id| id != kinetic_id);
            removed |= list.len() != before;
        }
        !list.is_empty()
    });
    removed
}

/// Toggles `kinetic_id` on `target_id` (removing it from any slot on `hero_name` if already active).
pub fn toggle_kinetic_gem(
    profile: &mut Profile,
    catalog: &Catalog,
    target_id: &str,
    hero_name: &str,
    kinetic_id: u32,
) {
    if remove_kinetic_gem(profile, catalog, Some(target_id), hero_name, kinetic_id) {
        return;
    }
    let entry = profile
        .kinetic_gems
        .entry(target_id.to_string())
        .or_default();
    if !entry.contains(&kinetic_id) {
        entry.push(kinetic_id);
    }
    ensure_item_selected(profile, catalog, target_id);
}

/// Clears all kinetic gems matching `target_id` or `hero_name`. Returns `true` if any key was removed.
pub fn clear_kinetic_gems(
    profile: &mut Profile,
    catalog: &Catalog,
    target_id: Option<&str>,
    hero_name: &str,
) -> bool {
    let active = active_kinetic_keys(profile, catalog, target_id, hero_name);
    let before = profile.kinetic_gems.len();
    profile.kinetic_gems.retain(|k, _| !active.contains(k));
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
