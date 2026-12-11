//! Particle glow driver/part extraction and caching for `changer.dll`.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::Mutex;

/// One control point of a glow: `(cp, attach type, attachment)`.
pub type Driver = (u32, String, String);

/// A glow's "hero" for an effect on whichever hero you play (the emblem).
pub const ANY_HERO: &str = "*";

/// `(hero model, particle)` -> the particles the DLL creates on the hero.
type Parts = HashMap<(String, String), Vec<String>>;

/// The glow caches, read from their files once and kept in memory. Their locks are
/// held only to look up and to merge: the metadata reads happen outside them, so a pick
/// does not wait for the background warm-up's runs.
static DRIVERS: Mutex<Option<HashMap<String, Vec<Driver>>>> = Mutex::new(None);
static PARTS: Mutex<Option<Parts>> = Mutex::new(None);

fn cache_file(name: &str) -> PathBuf {
    crate::config::app_dir().join("cache").join(name)
}

// "2": control point 0 and world-origin offsets are read too (older entries lack them)
// (4: a driver with no control point given is control point 0, the field's default; one
// on the `parent` entity is marked with "^")
const DRIVERS_FILE: &str = "glow_drivers_native1.txt";
const PARTS_FILE: &str = "glow_parts_native1.txt";

fn with_drivers<R>(f: impl FnOnce(&mut HashMap<String, Vec<Driver>>) -> R) -> R {
    let mut guard = DRIVERS.lock().unwrap_or_else(|e| e.into_inner());
    let cache = guard.get_or_insert_with(|| {
        std::fs::read_to_string(cache_file(DRIVERS_FILE))
            .unwrap_or_default()
            .lines()
            .filter_map(|l| {
                let (p, d) = l.split_once('\t')?;
                Some((p.to_string(), parse_line(d)))
            })
            .collect()
    });
    f(cache)
}

fn with_parts<R>(f: impl FnOnce(&mut Parts) -> R) -> R {
    let mut guard = PARTS.lock().unwrap_or_else(|e| e.into_inner());
    let cache = guard.get_or_insert_with(|| {
        // model \t particle \t part,part,…
        std::fs::read_to_string(cache_file(PARTS_FILE))
            .unwrap_or_default()
            .lines()
            .filter_map(|l| {
                let mut f = l.splitn(3, '\t');
                let (model, particle, parts) = (f.next()?, f.next()?, f.next()?);
                let parts = parts.split(',').filter(|p| !p.is_empty()).map(str::to_string).collect();
                Some(((model.to_string(), particle.to_string()), parts))
            })
            .collect()
    });
    f(cache)
}

/// Drivers of each particle, from the cache (`cache/glow_drivers2.txt`) or read
/// natively from VPK and added to it: a pick should not wait for resource reads
/// on every glow again.
pub fn drivers_cached(pak: &Path, particles: &[&str]) -> HashMap<String, Vec<Driver>> {
    let mut missing: Vec<&str> = with_drivers(|cache| particles.iter().copied().filter(|p| !cache.contains_key(*p)).collect());
    missing.sort();
    missing.dedup();
    // batch missing particle definitions: all missing particles in one call (in chunks:
    // the command line has a length limit)
    let mut found = HashMap::new();
    for chunk in missing.chunks(150) {
        if let Some(f) = drivers_many(pak, chunk) {
            found.extend(f);
        }
    }
    with_drivers(|cache| {
        if !found.is_empty() {
            cache.extend(found);
            let mut text = String::new();
            for (p, d) in cache.iter() {
                text.push_str(&format!("{p}\t{}\n", drivers_text(d)));
            }
            let path = cache_file(DRIVERS_FILE);
            let _ = std::fs::create_dir_all(path.parent().unwrap());
            let _ = std::fs::write(&path, text);
        }
        particles.iter().filter_map(|p| cache.get(*p).map(|d| (p.to_string(), d.clone()))).collect()
    })
}

/// Drivers of several particles from native VPK metadata.
fn drivers_many(pak: &Path, particles: &[&str]) -> Option<std::collections::HashMap<String, Vec<Driver>>> {
    let texts = texts_many(pak, particles)?;
    // a particle missing from the pak gets the default (as one CLI call per file did)
    Some(
        particles
            .iter()
            .map(|p| (p.to_string(), parse(texts.get(&key(p)).map(String::as_str).unwrap_or(""))))
            .collect(),
    )
}

/// Lookup key of a resource: lower case, without the compiled `_c`.
fn key(path: &str) -> String {
    path.trim_end_matches("_c").to_ascii_lowercase()
}

/// Canonical native KV3 metadata (DATA block) for several resources
/// (its output has a `[i/n] path_c` header before each file), by [`key`];
/// a resource missing from the pak is empty. None if the CLI could not run.
fn texts_many<S: AsRef<str>>(pak: &Path, files: &[S]) -> Option<std::collections::HashMap<String, String>> {
    crate::s2res::metadata_texts(pak, files, b"DATA").ok()
}

/// Resolves (with `cache/glow_parts.txt`) which child particles can safely attach to `hero_model`.
pub fn parts_cached(pak: &Path, glows: &[(&str, &str)]) -> Parts {
    let wanted: Vec<(String, String)> = glows.iter().map(|(p, m)| (m.to_string(), p.to_string())).collect();
    let mut missing: Vec<(String, String)> = with_parts(|cache| wanted.iter().filter(|k| !cache.contains_key(*k)).cloned().collect());
    missing.sort();
    missing.dedup();
    let found = if missing.is_empty() { Parts::new() } else { split_glows(pak, &missing) };
    with_parts(|cache| {
        if !found.is_empty() {
            cache.extend(found);
            let mut text = String::new();
            for ((model, particle), parts) in cache.iter() {
                text.push_str(&format!("{model}\t{particle}\t{}\n", parts.join(",")));
            }
            let path = cache_file(PARTS_FILE);
            let _ = std::fs::create_dir_all(path.parent().unwrap());
            let _ = std::fs::write(&path, text);
        }
        wanted.into_iter().filter_map(|k| cache.get(&k).cloned().map(|v| (k, v))).collect()
    })
}

/// Returns cached glow parts immediately and computes missing entries in the background.
pub fn parts_now(pak: &Path, glows: &[(&str, &str)]) -> Parts {
    let wanted: Vec<(String, String)> = glows.iter().map(|(p, m)| (m.to_string(), p.to_string())).collect();
    let (known, missing): (Parts, Vec<(String, String)>) = with_parts(|cache| {
        let mut known = Parts::new();
        let mut missing = Vec::new();
        for k in wanted {
            match cache.get(&k) {
                Some(v) => {
                    known.insert(k, v.clone());
                }
                None => missing.push(k),
            }
        }
        (known, missing)
    });
    if missing.is_empty() {
        return known;
    }
    let mut out = known;
    for k in &missing {
        out.insert(k.clone(), vec![k.1.clone()]);
    }
    let pak = pak.to_path_buf();
    std::thread::spawn(move || {
        let pairs: Vec<(&str, &str)> = missing.iter().map(|(m, p)| (p.as_str(), m.as_str())).collect();
        parts_cached(&pak, &pairs);
    });
    out
}

/// Works out the selected items's glows once in the background (their control points
/// and the parts a hero can carry), so a pick needs no resource decoding for them. In chunks:
/// the caches grow (and are saved) as it goes.
pub fn warm_up(dota_exe: String, items: Vec<crate::visuals::HeroItem>) {
    std::thread::spawn(move || warm(&dota_exe, &&items));
}

fn warm(dota_exe: &str, items: &[crate::visuals::HeroItem]) {
    {
        let Some(dir) = crate::vpk::game_dir_from_exe(dota_exe) else { return };
        let Ok(data) = crate::gamedata::load(&dir) else { return };
        let pak = dir.join("pak01_dir.vpk");
        let started = std::time::Instant::now();
        let (reqs, glows) = crate::visuals::hero_overrides_and_glows(&data.index, items, &data.units, &data.npcs, &Default::default());
        let mut pairs: Vec<(String, String)> = glows
            .iter()
            .filter_map(|g| data.units.get(&g.npc).map(|m| (g.particle.clone(), m.clone())))
            .collect();
        pairs.sort();
        pairs.dedup();
        let mut particles: Vec<&str> = pairs.iter().map(|(p, _)| p.as_str()).collect();
        particles.dedup();
        drivers_cached(&pak, &particles);
        for chunk in pairs.chunks(60) {
            let chunk: Vec<(&str, &str)> = chunk.iter().map(|(p, m)| (p.as_str(), m.as_str())).collect();
            parts_cached(&pak, &chunk);
        }
        // the colourings too: the material groups of the item models that have them
        let mut models: Vec<String> = crate::skins::wanted(&data.index, items).into_iter().map(|(_, m, _)| m).collect();
        models.sort();
        models.dedup();
        for chunk in models.chunks(100) {
            crate::skins::material_groups_cached(&pak, chunk);
        }
        // how the swapped effects live (a pick checks that no effect ending by itself gets an
        // endless one in its place: read natively, children too, 1-3 s for a new item).
        // In small chunks: a pick meanwhile waits for one chunk only
        let mut effects: Vec<String> = reqs
            .iter()
            .filter(|r| r.src.ends_with(".vpcf_c") && r.dst.ends_with(".vpcf_c"))
            .flat_map(|r| [r.src.trim_end_matches("_c").to_ascii_lowercase(), r.dst.trim_end_matches("_c").to_ascii_lowercase()])
            .collect();
        effects.sort();
        effects.dedup();
        for chunk in effects.chunks(60) {
            crate::fxlife::lives(&pak, chunk);
        }
        crate::picks::trace(&format!(
            "warm-up: {} glows, {} effect swaps and {} coloured models of {} items in {} ms",
            pairs.len(),
            effects.len(),
            models.len(),
            items.len(),
            started.elapsed().as_millis()
        ));
    }
}

/// The parts of each missing `(hero model, particle)`, from their particle trees
/// read natively from the game VPK.
fn split_glows(pak: &Path, missing: &[(String, String)]) -> Parts {
    let mut out = Parts::new();
    // the particle trees and the hero models, level by level: one native read each
    let mut texts: std::collections::HashMap<String, String> = std::collections::HashMap::new();
    let mut want: Vec<String> = missing.iter().flat_map(|(m, p)| [m.clone(), p.clone()]).filter(|f| !f.is_empty()).collect();
    for _depth in 0..8 {
        want.sort();
        want.dedup();
        want.retain(|w| !texts.contains_key(&key(w)));
        if want.is_empty() {
            break;
        }
        let mut found = std::collections::HashMap::new();
        for chunk in want.chunks(150) {
            match texts_many(pak, chunk) {
                Some(t) => found.extend(t),
                // without resource metadata nothing is split (and nothing is cached)
                None => return out,
            }
        }
        want = found.values().flat_map(|t| children(t).into_iter().map(|c| c.0).chain(snapshot(t))).collect();
        texts.extend(found);
    }
    for (model, particle) in missing {
        let bones: std::collections::HashSet<String> =
            quoted_in(texts.get(&key(model)).map(String::as_str).unwrap_or(""), "m_boneName").iter().map(|b| b.to_ascii_lowercase()).collect();
        // a hero whose skeleton could not be read keeps the whole glow
        let parts = if bones.is_empty() { vec![particle.clone()] } else { expand(particle, None, &texts, &bones, 0) };
        out.insert((model.clone(), particle.clone()), parts);
    }
    out
}

/// The parts of `particle` that can hang on a hero with these bones (see
/// [`parts_cached`]): none when it skins a snapshot to a bone the hero lacks;
/// itself when all its children can; else its children's parts. A parent that
/// draws or holds a snapshot of its own stays whole (its children need it).
fn expand(
    particle: &str,
    inherited_snapshot: Option<&str>,
    texts: &std::collections::HashMap<String, String>,
    bones: &std::collections::HashSet<String>,
    depth: u32,
) -> Vec<String> {
    let text = texts.get(&key(particle)).map(String::as_str).unwrap_or("");
    let own_snapshot = snapshot(text);
    let snap = own_snapshot.as_deref().or(inherited_snapshot);
    if skins_snapshot(text) {
        if let Some(s) = snap {
            let snap_text = texts.get(&key(s)).map(String::as_str).unwrap_or("");
            if quoted_in(snap_text, "string_list").iter().any(|b| !bones.contains(&b.to_ascii_lowercase())) {
                return Vec::new();
            }
        }
    }
    let kids = children(text);
    if kids.is_empty() || depth >= 8 {
        return vec![particle.to_string()];
    }
    let parts: Vec<Vec<String>> = kids.iter().map(|(c, _)| expand(c, snap, texts, bones, depth + 1)).collect();
    if parts.iter().zip(&kids).all(|(p, (c, _))| p.len() == 1 && &p[0] == c) {
        return vec![particle.to_string()];
    }
    let all_gone = parts.iter().all(Vec::is_empty);
    if draws(text) || (own_snapshot.is_some() && !all_gone) {
        return vec![particle.to_string()];
    }
    // created on its own, a child plays at once: end-cap and disabled ones are left out
    parts.into_iter().zip(&kids).filter(|(_, (_, skip))| !skip).flat_map(|(p, _)| p).collect()
}

/// `m_Children` of a particle: `(path, end-cap or disabled)`.
fn children(text: &str) -> Vec<(String, bool)> {
    let Some(start) = text.find("m_Children") else { return Vec::new() };
    let body = &text[start..];
    let body = &body[..matching_close(body).unwrap_or(body.len())];
    body.split('}')
        .filter_map(|entry| {
            let path = resource(&field(entry, "m_ChildRef")?);
            let skip = field(entry, "m_bEndCap").as_deref() == Some("true") || field(entry, "m_bDisableChild").as_deref() == Some("true");
            (!path.is_empty()).then_some((path, skip))
        })
        .collect()
}

/// The snapshot file a particle sets (`m_hSnapshot`).
fn snapshot(text: &str) -> Option<String> {
    field(text, "m_hSnapshot").map(|v| resource(&v)).filter(|p| !p.is_empty())
}

/// A particle placing its particles on a snapshot skinned to the bones of the
/// control point's entity.
fn skins_snapshot(text: &str) -> bool {
    ["C_INIT_InitSkinnedPositionFromCPSnapshot", "C_OP_SnapshotRigidSkinToBones", "C_OP_SnapshotSkinToBones"].iter().any(|c| text.contains(c))
}

/// A particle with renderers of its own.
fn draws(text: &str) -> bool {
    let Some(start) = text.find("m_Renderers") else { return false };
    let body = &text[start..];
    body[..matching_close(body).unwrap_or(body.len())].contains("_class")
}

/// `resource:"path"` (quotes partly trimmed already) -> `path`.
fn resource(value: &str) -> String {
    value.trim().trim_start_matches("resource_name:").trim_start_matches("resource:").trim_matches('"').to_string()
}

/// Non-empty quoted strings of the `key = [ … ]` list (bone names of a model's
/// skeleton, of a snapshot's skinning).
fn quoted_in(text: &str, key: &str) -> Vec<String> {
    let Some(start) = text.find(&format!("{key} =")) else { return Vec::new() };
    let body = &text[start..];
    let body = &body[..matching_close(body).unwrap_or(body.len())];
    body.split('"').skip(1).step_by(2).filter(|s| !s.is_empty()).map(str::to_string).collect()
}

fn drivers_text(drivers: &[Driver]) -> String {
    drivers.iter().map(|(cp, kind, att)| format!("{cp}:{kind}:{att}")).collect::<Vec<_>>().join(";")
}

fn parse_line(text: &str) -> Vec<Driver> {
    text.split(';')
        .filter_map(|d| {
            let mut f = d.splitn(3, ':');
            Some((f.next()?.parse().ok()?, f.next()?.to_string(), f.next().unwrap_or("").to_string()))
        })
        .collect()
}

/// Parses control-point drivers (`(cp, attach_type, attachment)`) from KV3 particle metadata.
pub fn parse(text: &str) -> Vec<Driver> {
    let mut out: Vec<Driver> = Vec::new();
    if let Some(start) = text.find("m_controlPointConfigurations") {
        let rest = &text[start..];
        // the first configuration's drivers only
        if let Some(d) = rest.find("m_drivers") {
            let body = &rest[d..];
            let end = matching_close(body).unwrap_or(body.len());
            let body = &body[..end];
            for entry in body.split('}') {
                let entity = field(entry, "m_entityName");
                let kind = field(entry, "m_iAttachType");
                if kind.is_none() && entity.is_none() {
                    continue;
                }
                // Prefix parent-entity attachments with '^'.
                let parent = entity.as_deref() == Some("parent");
                // Omitted control point index defaults to CP 0.
                let cp = field(entry, "m_iControlPoint").and_then(|v| v.parse().ok()).unwrap_or(0);
                let kind = kind.unwrap_or_else(|| "PATTACH_ABSORIGIN_FOLLOW".into());
                let attachment = if kind == "PATTACH_WORLDORIGIN" {
                    field(entry, "m_vecOffset")
                        .map(|v| v.trim_matches(|c| c == '[' || c == ']' || c == ' ').replace(' ', ""))
                        .unwrap_or_default()
                } else {
                    let name = field(entry, "m_attachmentName").unwrap_or_default();
                    if parent { format!("^{name}") } else { name }
                };
                out.push((cp, kind, attachment));
            }
        }
    }
    if let Some(cp) = field(text, "m_nSnapshotControlPoint").and_then(|v| v.parse::<u32>().ok()) {
        if !out.iter().any(|d| d.0 == cp) {
            out.push((cp, "PATTACH_ABSORIGIN_FOLLOW".into(), String::new()));
        }
    }
    if !out.iter().any(|d| d.0 == 0) {
        out.insert(0, (0, "PATTACH_ABSORIGIN_FOLLOW".into(), String::new()));
    }
    out
}

/// Value of `key = value` (quotes dropped) on the first line that has it.
fn field(text: &str, key: &str) -> Option<String> {
    let at = text.find(&format!("{key} ="))?;
    let line = text[at + key.len() + 2..].lines().next()?.trim();
    Some(line.trim_matches('"').to_string())
}

/// Position of the `]` closing the first `[` in `text`.
fn matching_close(text: &str) -> Option<usize> {
    let open = text.find('[')?;
    let mut depth = 0;
    for (i, c) in text[open..].char_indices() {
        match c {
            '[' => depth += 1,
            ']' => {
                depth -= 1;
                if depth == 0 {
                    return Some(open + i);
                }
            }
            _ => {}
        }
    }
    None
}

/// Config line for the DLL: `glow|npc|particle|cp:type:attachment;...|item model|part,part`.
/// The DLL hangs the particle on the item's own model in the game (the wearable
/// whose model the swap table turns into `item`); where that is not found, it
/// creates `parts` on the hero (see [`parts_cached`]).
pub fn config_line(npc: &str, particle: &str, drivers: &[Driver], item: Option<&str>, parts: &[String]) -> String {
    let drivers: Vec<Driver> = drivers.iter().cloned().map(on_entity).collect();
    format!("glow|{npc}|{particle}|{}|{}|{}", drivers_text(&drivers), item.unwrap_or(""), parts.join(","))
}

/// Forces CP0 onto the entity (preview files sometimes leave CP0 at world origin).
fn on_entity(d: Driver) -> Driver {
    if d.0 == 0 && d.1 == "PATTACH_WORLDORIGIN" {
        (0, "PATTACH_ABSORIGIN_FOLLOW".to_string(), String::new())
    } else {
        d
    }
}
