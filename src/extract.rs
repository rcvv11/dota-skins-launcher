//! Plans and extracts VPK resource overrides for selected catalog items.

use crate::catalog::{self, Catalog, Skin};
use std::collections::HashSet;
use std::path::{Path, PathBuf};

/// One override: copy `src` (inside the game VPK) over `dst` (inside the
/// override pak). Both are compiled paths ending in `_c`.
#[derive(Clone, Debug)]
pub struct Req {
    /// Item display name, used in "skipped" reports.
    pub id: String,
    pub src: String,
    pub dst: String,
}

/// Compiled file name for a dev path: `.../x.vmdl` -> `.../x.vmdl_c`.
pub fn compiled_path(model: &str) -> String {
    let m = model.trim().trim_start_matches('/').to_lowercase();
    if let Some(base) = m.strip_suffix(".vmdl") {
        format!("{base}.vmdl_c")
    } else if m.ends_with("_c") {
        m
    } else {
        format!("{m}_c")
    }
}

/// An item that will not show up in game, with a human-readable reason.
#[derive(Clone, Debug, PartialEq)]
pub struct Skip {
    pub name: String,
    pub reason: String,
}

impl Skip {
    pub fn new(name: &str, reason: impl Into<String>) -> Self {
        Self {
            name: name.to_string(),
            reason: reason.into(),
        }
    }
}

/// Why an item without a model cannot be swapped by files.
fn modelless_reason(slot: &str) -> String {
    match slot {
        "taunt" => crate::tr!(
            "насмешка — это анимация, файлом её не подменить",
            "a taunt is an animation, a file cannot replace it"
        )
        .into(),
        "ambient_effects" | "teleport_effect" | "streak_effect" | "map_effect" => crate::tr!(
            "эффект без модели, файлом не подменяется",
            "an effect without a model, a file cannot replace it"
        )
        .into(),
        "" => crate::tr!("у предмета нет модели", "the item has no model").into(),
        other => crate::trf!(
            "у предмета нет модели (слот «{}»)",
            "the item has no model (slot «{}»)",
            catalog::slot_label(other)
        ),
    }
}

/// The model a hidden piece becomes (the game's own invisible box).
const HIDDEN_MODEL: &str = "models/development/invisiblebox.vmdl";

/// Maps classic hero slots onto persona models (and hides leftover classic pieces) for match play.
fn persona_defaults(skins: &[&Skin], catalog: &Catalog, owned: &HashSet<u32>) -> Vec<Req> {
    let mut out = Vec::new();
    for persona in skins.iter().filter(|s| s.slot == "persona_selector") {
        for hero in persona.hero_names() {
            let Some(hm) = catalog.hero_models.get(hero) else {
                continue;
            };
            let piece = |slot: &str, default: &str| -> String {
                skins
                    .iter()
                    .find(|s| s.slot == slot && s.fits_hero(hero))
                    .and_then(|s| s.model.clone())
                    .unwrap_or_else(|| default.to_string())
            };
            let mut classic: Vec<(&String, &String)> = hm
                .defaults
                .iter()
                .filter(|(slot, _)| !catalog::is_persona_slot(slot))
                .collect();
            let mut pieces: Vec<(&String, String)> = Vec::new();
            let mut leftover: Vec<String> = Vec::new();
            let mut covered_persona_slots: HashSet<String> = HashSet::new();
            for (slot, default) in hm
                .defaults
                .iter()
                .filter(|(slot, _)| slot.ends_with("_persona_1"))
            {
                covered_persona_slots.insert(slot.clone());
                let src = piece(slot, default);
                let base = slot.strip_suffix("_persona_1").unwrap_or(slot);
                match classic.iter().position(|(c, _)| c.as_str() == base) {
                    Some(i) => pieces.push((classic.remove(i).0, src)),
                    None => leftover.push(src),
                }
            }
            // Cross-equipped or native persona items in empty persona slots (e.g. Automaton
            // Axe/Lich `head_persona_1`, where the persona default has no model_player).
            for s in skins
                .iter()
                .filter(|s| s.slot.ends_with("_persona_1") && s.fits_hero(hero))
            {
                let Some(src) = s.model.as_deref().map(str::trim).filter(|m| !m.is_empty()) else {
                    continue;
                };
                if !covered_persona_slots.insert(s.slot.clone()) {
                    continue;
                }
                let base = s.slot.strip_suffix("_persona_1").unwrap_or(&s.slot);
                match classic.iter().position(|(c, _)| c.as_str() == base) {
                    Some(i) => pieces.push((classic.remove(i).0, src.to_string())),
                    None => leftover.push(src.to_string()),
                }
            }
            for (slot, _) in classic {
                let src = if leftover.is_empty() {
                    HIDDEN_MODEL.to_string()
                } else {
                    leftover.remove(0)
                };
                pieces.push((slot, src));
            }
            for (slot, src) in pieces {
                let src = compiled_path(&src);
                let mut dsts: Vec<String> = hm
                    .defaults
                    .get(slot)
                    .map(|d| compiled_path(d))
                    .into_iter()
                    .collect();
                // the own items worn in that slot instead of its default
                dsts.extend(
                    catalog
                        .skins_for_hero(hero)
                        .into_iter()
                        .filter(|o| &o.slot == slot && o.index.is_some_and(|i| owned.contains(&i)))
                        .filter_map(|o| {
                            o.model
                                .as_deref()
                                .map(str::trim)
                                .filter(|m| !m.is_empty())
                                .map(compiled_path)
                        }),
                );
                for dst in dsts {
                    if dst != src {
                        out.push(Req {
                            id: persona.name.clone(),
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

/// Builds the file-override plan, empty-slot schema picks, and skipped items for the selected skins.
pub fn plan(
    skins: &[&Skin],
    catalog: &Catalog,
    targets: &std::collections::BTreeMap<String, String>,
    owned: &HashSet<u32>,
) -> (Vec<Req>, Vec<crate::schema::Pick>, Vec<Skip>) {
    let mut reqs = persona_defaults(skins, catalog, owned);
    let mut picks = Vec::new();
    let mut unsupported = Vec::new();
    for s in skins {
        let has_files = !s.files.is_empty();
        // Map items and emblems are applied from the item table (`visuals.rs`, `emblem.rs`).
        if s.is_general() && !has_files {
            continue;
        }
        let Some(model) = s.model.as_deref().map(str::trim).filter(|m| !m.is_empty()) else {
            // Emblems are handled by `emblem.rs` (item table + attack projectile).
            if !has_files && !catalog::is_emblem(&s.slot) {
                unsupported.push(Skip::new(&s.name, modelless_reason(&s.slot)));
            }
            continue;
        };
        let mut any = false;
        let mut empty_slot = false;
        for hero in s.hero_names() {
            let Some(hm) = catalog.hero_models.get(hero) else {
                continue;
            };
            let slot = s.slot.as_str();
            let base = if catalog::is_body_slot(slot) {
                if catalog::is_persona_slot(slot) {
                    hm.persona_model.as_deref()
                } else {
                    Some(hm.model.as_str())
                }
            } else {
                hm.defaults.get(slot).map(String::as_str)
            };
            let Some(dst) = base else {
                empty_slot = true;
                continue;
            };
            reqs.push(Req {
                id: s.name.clone(),
                src: compiled_path(model),
                dst: compiled_path(dst),
            });
            any = true;
        }
        if any || has_files {
            continue;
        }
        // A donor file the user picked wins over everything else.
        if let Some(donor) = targets
            .get(&s.id)
            .map(|t| t.trim())
            .filter(|t| !t.is_empty())
        {
            reqs.push(Req {
                id: s.name.clone(),
                src: compiled_path(model),
                dst: compiled_path(donor),
            });
            continue;
        }
        // The hero's default item has no model for this slot: patch the table.
        if empty_slot && !s.hero_names().is_empty() {
            for hero in s.hero_names() {
                picks.push(crate::schema::Pick {
                    hero: hero.to_string(),
                    slot: s.slot.clone(),
                    model: model.to_string(),
                    name: s.name.clone(),
                });
            }
            continue;
        }
        let reason = if empty_slot {
            crate::tr!(
                "у героя по умолчанию пустой слот, заменять нечего",
                "the hero's default slot is empty, nothing to replace"
            )
            .to_string()
        } else if s.hero_names().is_empty() {
            crate::tr!(
                "предмет не привязан к герою",
                "the item is not tied to a hero"
            )
            .to_string()
        } else {
            crate::tr!(
                "нет данных о стандартных моделях героя в каталоге",
                "no data about the hero's default models in the catalog"
            )
            .to_string()
        };
        unsupported.push(Skip::new(&s.name, reason));
    }
    reqs.extend(same_slot_items(skins, catalog, owned));
    (reqs, picks, unsupported)
}

/// Also overrides models of account-equipped (`owned`) items in the same hero slot.
fn same_slot_items(skins: &[&Skin], catalog: &Catalog, owned: &HashSet<u32>) -> Vec<Req> {
    let chosen_models: std::collections::HashSet<String> = skins
        .iter()
        .filter_map(|s| s.model.as_deref())
        .map(compiled_path)
        .collect();
    let mut out = Vec::new();
    for s in skins {
        if s.is_general() || catalog::is_body_slot(&s.slot) || !s.files.is_empty() {
            continue;
        }
        let Some(model) = s.model.as_deref().map(str::trim).filter(|m| !m.is_empty()) else {
            continue;
        };
        let src = compiled_path(model);
        let mut seen_other = HashSet::new();
        for hero in s.hero_names() {
            for other in catalog.skins_for_hero(hero) {
                if other.id == s.id || other.slot != s.slot || !seen_other.insert(other.id.as_str())
                {
                    continue;
                }
                if !other.index.is_some_and(|i| owned.contains(&i)) {
                    continue;
                }
                let Some(m) = other
                    .model
                    .as_deref()
                    .map(str::trim)
                    .filter(|m| !m.is_empty())
                else {
                    continue;
                };
                let dst = compiled_path(m);
                if dst == src || chosen_models.contains(&dst) {
                    continue;
                }
                out.push(Req {
                    id: s.name.clone(),
                    src: src.clone(),
                    dst,
                });
            }
        }
    }
    out
}

/// Whether `path` looks like a model path usable as an override target.
pub fn is_model_path(path: &str) -> bool {
    let p = path.trim().to_lowercase();
    (p.ends_with(".vmdl_c") || p.ends_with(".vmdl")) && p.contains('/')
}

fn cache_filename(dst: &str) -> String {
    let mut h: u64 = 0xcbf2_9ce4_8422_2325;
    for b in dst.bytes() {
        h ^= b as u64;
        h = h.wrapping_mul(0x0000_0100_0000_01b3);
    }
    let base = dst.rsplit(['/', '\\']).next().unwrap_or("file");
    let safe: String = base
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || c == '.' || c == '-' || c == '_' {
                c
            } else {
                '_'
            }
        })
        .collect();
    format!("{h:016x}_{safe}")
}

/// Extracted VPK files `(game_rel_path, cached_file)` alongside any skipped items.
pub type ExtractedFiles = (Vec<(String, PathBuf)>, Vec<Skip>);

/// Reads every requested file from the game VPK into the cache folder and
/// returns `(files, skipped)`. `files` are ready to append to `Install::files`.
/// A missing model is reported, a broken VPK is an error.
pub fn extract(reqs: &[Req], game_dir: &Path, cache_dir: &Path) -> Result<ExtractedFiles, String> {
    std::fs::create_dir_all(cache_dir).map_err(|e| {
        crate::trf!(
            "не удалось создать кэш {}: {e}",
            "could not create the cache {}: {e}",
            cache_dir.display()
        )
    })?;
    let mut files = Vec::new();
    let mut skipped = Vec::new();
    let mut seen_dst = HashSet::new();
    let mut deduped: Vec<(&Req, String)> = Vec::new();
    let mut wanted_src: HashSet<String> = HashSet::new();
    for r in reqs {
        if !seen_dst.insert(r.dst.clone()) {
            continue;
        }
        let src_key = r.src.trim().trim_start_matches('/').to_lowercase();
        wanted_src.insert(src_key.clone());
        deduped.push((r, src_key));
    }
    if deduped.is_empty() {
        return Ok((files, skipped));
    }
    // Keep only source ranges. A large preset must not expand the entire
    // batch in RAM while populating the cache.
    use crate::vpk::Payload;
    let mut sources = std::collections::HashMap::new();
    crate::vpk::visit_game_files(game_dir, &wanted_src, |name, source| {
        sources.insert(name, source);
        Ok(())
    })?;
    for (r, src_key) in deduped {
        match sources.get(&src_key) {
            Some(source) => {
                let name = cache_filename(&r.dst);
                let path = cache_dir.join(&name);
                crate::config::atomic_write_with(&path, |out| source.copy_to(out))
                    .map_err(|e| format!("{}: {e}", path.display()))?;
                files.push((r.dst.clone(), path));
            }
            None => skipped.push(Skip::new(
                &r.id,
                crate::trf!(
                    "{} нет в pak01_dir.vpk",
                    "{} is not in pak01_dir.vpk",
                    r.src
                ),
            )),
        }
    }
    Ok((files, skipped))
}
