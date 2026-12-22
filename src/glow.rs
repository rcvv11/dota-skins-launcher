//! Particle glow driver/part extraction and caching for `changer.dll`.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::Mutex;

use crate::kv3::Kv3;

/// One control point of a glow: `(cp, attach type, attachment)`.
pub type Driver = (u32, String, String);

/// A glow's "hero" for an effect on whichever hero you play (the emblem).
pub const ANY_HERO: &str = "*";

/// `(hero model, particle)` -> the particles the DLL creates on the hero.
type Parts = HashMap<(String, String), Vec<String>>;
type Drivers = HashMap<String, Vec<Driver>>;

/// The glow caches, read from their files once and kept in memory. Their locks are
/// held only to look up and to merge: the metadata reads happen outside them, so a pick
/// does not wait for the background warm-up's runs.
static DRIVERS: Mutex<Option<(String, Drivers)>> = Mutex::new(None);
static PARTS: Mutex<Option<(String, Parts)>> = Mutex::new(None);

fn cache_file(name: &str) -> PathBuf {
    crate::config::app_dir().join("cache").join(name)
}

fn pak_stamp(pak: &Path) -> String {
    match crate::gamedata::archive_stamp(pak) {
        Ok(stamp) => format!("#stamp\t{stamp}"),
        Err(_) => format!("#stamp\tmissing|{pak:?}"),
    }
}

// "2": control point 0 and world-origin offsets are read too (older entries lack them)
// (4: a driver with no control point given is control point 0, the field's default; one
// on the `parent` entity is marked with "^")
const DRIVERS_FILE: &str = "glow_drivers_native1.txt";
const PARTS_FILE: &str = "glow_parts_native1.txt";

fn with_drivers<R>(pak: &Path, f: impl FnOnce(&mut HashMap<String, Vec<Driver>>) -> R) -> R {
    let stamp = pak_stamp(pak);
    let mut guard = DRIVERS.lock().unwrap_or_else(|e| e.into_inner());
    let map = match guard.as_mut() {
        Some((s, map)) if *s == stamp => map,
        _ => {
            let text = std::fs::read_to_string(cache_file(DRIVERS_FILE)).unwrap_or_default();
            let mut lines = text.lines();
            let map = if lines.next() == Some(stamp.as_str()) {
                lines
                    .filter_map(|l| {
                        let (p, d) = l.split_once('\t')?;
                        Some((p.to_string(), parse_line(d)))
                    })
                    .collect()
            } else {
                HashMap::new()
            };
            &mut guard.insert((stamp, map)).1
        }
    };
    f(map)
}

fn with_parts<R>(pak: &Path, f: impl FnOnce(&mut Parts) -> R) -> R {
    let stamp = pak_stamp(pak);
    let mut guard = PARTS.lock().unwrap_or_else(|e| e.into_inner());
    let map = match guard.as_mut() {
        Some((s, map)) if *s == stamp => map,
        _ => {
            let text = std::fs::read_to_string(cache_file(PARTS_FILE)).unwrap_or_default();
            let mut lines = text.lines();
            let map = if lines.next() == Some(stamp.as_str()) {
                // model \t particle \t part,part,…
                lines
                    .filter_map(|l| {
                        let mut f = l.splitn(3, '\t');
                        let (model, particle, parts) = (f.next()?, f.next()?, f.next()?);
                        let parts = parts
                            .split(',')
                            .filter(|p| !p.is_empty())
                            .map(str::to_string)
                            .collect();
                        Some(((model.to_string(), particle.to_string()), parts))
                    })
                    .collect()
            } else {
                Parts::new()
            };
            &mut guard.insert((stamp, map)).1
        }
    };
    f(map)
}

/// Drivers of each particle, from the cache (`cache/glow_drivers2.txt`) or read
/// natively from VPK and added to it: a pick should not wait for resource reads
/// on every glow again.
pub fn drivers_cached(pak: &Path, particles: &[&str]) -> HashMap<String, Vec<Driver>> {
    let mut missing: Vec<&str> = with_drivers(pak, |cache| {
        particles
            .iter()
            .copied()
            .filter(|p| !cache.contains_key(*p))
            .collect()
    });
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
    let stamp = pak_stamp(pak);
    with_drivers(pak, |cache| {
        if !found.is_empty() {
            cache.extend(found);
            let mut text = format!("{stamp}\n");
            for (p, d) in cache.iter() {
                text.push_str(&format!("{p}\t{}\n", drivers_text(d)));
            }
            let path = cache_file(DRIVERS_FILE);
            if let Some(parent) = path.parent() {
                let _ = std::fs::create_dir_all(parent);
            }
            let _ = crate::config::atomic_write(&path, text.as_bytes());
        }
        particles
            .iter()
            .filter_map(|p| cache.get(*p).map(|d| (p.to_string(), d.clone())))
            .collect()
    })
}

/// Drivers of several particles parsed directly from native VPK KV3 metadata.
fn drivers_many(pak: &Path, particles: &[&str]) -> Option<HashMap<String, Vec<Driver>>> {
    let kvs = kv3_many(pak, particles)?;
    Some(
        particles
            .iter()
            .map(|p| {
                let drivers = kvs
                    .get(&key(p))
                    .map(parse_kv3)
                    .unwrap_or_else(|| vec![(0, "PATTACH_ABSORIGIN_FOLLOW".into(), String::new())]);
                (p.to_string(), drivers)
            })
            .collect(),
    )
}

/// Lookup key of a resource: lower case, without the compiled `_c`.
fn key(path: &str) -> String {
    path.trim_end_matches("_c").to_ascii_lowercase()
}

fn kv3_many<S: AsRef<str>>(pak: &Path, files: &[S]) -> Option<HashMap<String, Kv3>> {
    crate::s2res::metadata_kv3(pak, files, b"DATA").ok()
}

/// Resolves (with `cache/glow_parts.txt`) which child particles can safely attach to `hero_model`.
pub fn parts_cached(pak: &Path, glows: &[(&str, &str)]) -> Parts {
    let wanted: Vec<(String, String)> = glows
        .iter()
        .map(|(p, m)| (m.to_string(), p.to_string()))
        .collect();
    let mut missing: Vec<(String, String)> = with_parts(pak, |cache| {
        wanted
            .iter()
            .filter(|k| !cache.contains_key(*k))
            .cloned()
            .collect()
    });
    missing.sort();
    missing.dedup();
    let found = if missing.is_empty() {
        Parts::new()
    } else {
        split_glows(pak, &missing)
    };
    let stamp = pak_stamp(pak);
    with_parts(pak, |cache| {
        if !found.is_empty() {
            cache.extend(found);
            let mut text = format!("{stamp}\n");
            for ((model, particle), parts) in cache.iter() {
                text.push_str(&format!("{model}\t{particle}\t{}\n", parts.join(",")));
            }
            let path = cache_file(PARTS_FILE);
            if let Some(parent) = path.parent() {
                let _ = std::fs::create_dir_all(parent);
            }
            let _ = crate::config::atomic_write(&path, text.as_bytes());
        }
        wanted
            .into_iter()
            .filter_map(|k| cache.get(&k).cloned().map(|v| (k, v)))
            .collect()
    })
}

/// Returns cached glow parts immediately and computes missing entries in the background.
pub fn parts_now(pak: &Path, glows: &[(&str, &str)]) -> Parts {
    let wanted: Vec<(String, String)> = glows
        .iter()
        .map(|(p, m)| (m.to_string(), p.to_string()))
        .collect();
    let (known, missing): (Parts, Vec<(String, String)>) = with_parts(pak, |cache| {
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
        let pairs: Vec<(&str, &str)> = missing
            .iter()
            .map(|(m, p)| (p.as_str(), m.as_str()))
            .collect();
        parts_cached(&pak, &pairs);
    });
    out
}

/// Works out the selected items's glows once in the background (their control points
/// and the parts a hero can carry), so a pick needs no resource decoding for them. In chunks:
/// the caches grow (and are saved) as it goes.
pub fn warm_up(dota_exe: String, items: Vec<crate::visuals::HeroItem>) {
    std::thread::spawn(move || warm(&dota_exe, &items));
}

fn warm(dota_exe: &str, items: &[crate::visuals::HeroItem]) {
    {
        let Some(dir) = crate::vpk::game_dir_from_exe(dota_exe) else {
            return;
        };
        let Ok(data) = crate::gamedata::load(&dir) else {
            return;
        };
        let pak = dir.join("pak01_dir.vpk");
        let started = std::time::Instant::now();
        let (reqs, glows) = crate::visuals::hero_overrides_and_glows(
            &data.index,
            items,
            &data.units,
            &data.npcs,
            &Default::default(),
        );
        let mut pairs: Vec<(String, String)> = glows
            .iter()
            .filter_map(|g| {
                data.units
                    .get(&g.npc)
                    .map(|m| (g.particle.clone(), m.clone()))
            })
            .collect();
        pairs.sort();
        pairs.dedup();
        let mut particles: Vec<&str> = pairs.iter().map(|(p, _)| p.as_str()).collect();
        particles.dedup();
        drivers_cached(&pak, &particles);
        for chunk in pairs.chunks(60) {
            let chunk: Vec<(&str, &str)> = chunk
                .iter()
                .map(|(p, m)| (p.as_str(), m.as_str()))
                .collect();
            parts_cached(&pak, &chunk);
        }
        // the colourings too: the material groups of the item models that have them
        let mut models: Vec<String> = crate::skins::wanted(&data.index, items)
            .into_iter()
            .map(|(_, m, _)| m)
            .collect();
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
            .flat_map(|r| {
                [
                    r.src.trim_end_matches("_c").to_ascii_lowercase(),
                    r.dst.trim_end_matches("_c").to_ascii_lowercase(),
                ]
            })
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
/// read natively from the game VPK as KV3.
fn split_glows(pak: &Path, missing: &[(String, String)]) -> Parts {
    let mut out = Parts::new();
    let mut kvs: HashMap<String, Kv3> = HashMap::new();
    let mut want: Vec<String> = missing
        .iter()
        .flat_map(|(m, p)| [m.clone(), p.clone()])
        .filter(|f| !f.is_empty())
        .collect();
    for _depth in 0..8 {
        want.sort();
        want.dedup();
        want.retain(|w| !kvs.contains_key(&key(w)));
        if want.is_empty() {
            break;
        }
        let mut found = HashMap::new();
        for chunk in want.chunks(150) {
            match kv3_many(pak, chunk) {
                Some(t) => found.extend(t),
                None => return out,
            }
        }
        want = found
            .values()
            .flat_map(|kv| {
                children_kv3(kv)
                    .into_iter()
                    .map(|c| c.0)
                    .chain(snapshot_kv3(kv))
            })
            .collect();
        kvs.extend(found);
    }
    for (model, particle) in missing {
        let mut bone_list = Vec::new();
        if let Some(mkv) = kvs.get(&key(model)) {
            collect_strings_for_key(mkv, "m_boneName", &mut bone_list);
        }
        let bones: std::collections::HashSet<String> = bone_list
            .into_iter()
            .map(|b| b.to_ascii_lowercase())
            .collect();
        let parts = if bones.is_empty() {
            vec![particle.clone()]
        } else {
            expand(particle, None, &kvs, &bones, 0)
        };
        out.insert((model.clone(), particle.clone()), parts);
    }
    out
}

fn expand(
    particle: &str,
    inherited_snapshot: Option<&str>,
    kvs: &HashMap<String, Kv3>,
    bones: &std::collections::HashSet<String>,
    depth: u32,
) -> Vec<String> {
    let Some(kv) = kvs.get(&key(particle)) else {
        return vec![particle.to_string()];
    };
    let own_snapshot = snapshot_kv3(kv);
    let snap = own_snapshot.as_deref().or(inherited_snapshot);
    if skins_snapshot_kv3(kv) {
        if let Some(s) = snap {
            if let Some(skv) = kvs.get(&key(s)) {
                let mut snap_bones = Vec::new();
                collect_strings_for_key(skv, "string_list", &mut snap_bones);
                if snap_bones
                    .iter()
                    .any(|b| !bones.contains(&b.to_ascii_lowercase()))
                {
                    return Vec::new();
                }
            }
        }
    }
    let kids = children_kv3(kv);
    if kids.is_empty() || depth >= 8 {
        return vec![particle.to_string()];
    }
    let parts: Vec<Vec<String>> = kids
        .iter()
        .map(|(c, _)| expand(c, snap, kvs, bones, depth + 1))
        .collect();
    if parts
        .iter()
        .zip(&kids)
        .all(|(p, (c, _))| p.len() == 1 && &p[0] == c)
    {
        return vec![particle.to_string()];
    }
    let all_gone = parts.iter().all(Vec::is_empty);
    if draws_kv3(kv) || (own_snapshot.is_some() && !all_gone) {
        return vec![particle.to_string()];
    }
    parts
        .into_iter()
        .zip(&kids)
        .filter(|(_, (_, skip))| !skip)
        .flat_map(|(p, _)| p)
        .collect()
}

/// `m_Children` of a particle: `(path, end-cap or disabled)`.
fn children_kv3(kv: &Kv3) -> Vec<(String, bool)> {
    let Some(arr) = kv.get("m_Children").and_then(Kv3::as_arr) else {
        return Vec::new();
    };
    arr.iter()
        .filter_map(|entry| {
            let path = entry.get("m_ChildRef").and_then(Kv3::as_str)?.trim();
            if path.is_empty() {
                return None;
            }
            let skip = entry.get("m_bEndCap").and_then(Kv3::as_bool) == Some(true)
                || entry.get("m_bDisableChild").and_then(Kv3::as_bool) == Some(true);
            Some((path.to_string(), skip))
        })
        .collect()
}

fn snapshot_kv3(kv: &Kv3) -> Option<String> {
    kv.get("m_hSnapshot")
        .and_then(Kv3::as_str)
        .map(str::trim)
        .filter(|p| !p.is_empty())
        .map(str::to_string)
}

fn skins_snapshot_kv3(kv: &Kv3) -> bool {
    const CLASSES: [&str; 3] = [
        "C_INIT_InitSkinnedPositionFromCPSnapshot",
        "C_OP_SnapshotRigidSkinToBones",
        "C_OP_SnapshotSkinToBones",
    ];
    for section in ["m_Initializers", "m_Operators"] {
        if let Some(arr) = kv.get(section).and_then(Kv3::as_arr) {
            if arr.iter().any(|op| {
                op.get("_class")
                    .and_then(Kv3::as_str)
                    .is_some_and(|c| CLASSES.contains(&c))
            }) {
                return true;
            }
        }
    }
    false
}

fn draws_kv3(kv: &Kv3) -> bool {
    kv.get("m_Renderers")
        .and_then(Kv3::as_arr)
        .is_some_and(|arr| {
            arr.iter()
                .any(|r| r.get("_class").and_then(Kv3::as_str).is_some())
        })
}

fn collect_strings_for_key(kv: &Kv3, target_key: &str, out: &mut Vec<String>) {
    match kv {
        Kv3::Obj(entries) => {
            for (k, v) in entries {
                if k == target_key {
                    match v {
                        Kv3::Str(s) if !s.is_empty() => out.push(s.clone()),
                        Kv3::Arr(items) => {
                            for item in items {
                                if let Some(s) = item.as_str().filter(|s| !s.is_empty()) {
                                    out.push(s.to_string());
                                }
                            }
                        }
                        _ => {}
                    }
                } else {
                    collect_strings_for_key(v, target_key, out);
                }
            }
        }
        Kv3::Arr(items) => {
            for item in items {
                collect_strings_for_key(item, target_key, out);
            }
        }
        _ => {}
    }
}

fn drivers_text(drivers: &[Driver]) -> String {
    drivers
        .iter()
        .map(|(cp, kind, att)| format!("{cp}:{kind}:{att}"))
        .collect::<Vec<_>>()
        .join(";")
}

fn parse_line(text: &str) -> Vec<Driver> {
    text.split(';')
        .filter_map(|d| {
            let mut f = d.splitn(3, ':');
            Some((
                f.next()?.parse().ok()?,
                f.next()?.to_string(),
                f.next().unwrap_or("").to_string(),
            ))
        })
        .collect()
}

/// Parses control-point drivers (`(cp, attach_type, attachment)`) directly from KV3 particle metadata.
pub fn parse_kv3(kv: &Kv3) -> Vec<Driver> {
    let mut out: Vec<Driver> = Vec::new();
    if let Some(drivers) = kv
        .get("m_controlPointConfigurations")
        .and_then(Kv3::as_arr)
        .and_then(|cfgs| cfgs.first())
        .and_then(|cfg| cfg.get("m_drivers"))
        .and_then(Kv3::as_arr)
    {
        for entry in drivers {
            let entity = entry.get("m_entityName").and_then(Kv3::as_str);
            let kind = entry.get("m_iAttachType").and_then(Kv3::as_str);
            if kind.is_none() && entity.is_none() {
                continue;
            }
            let parent = entity == Some("parent");
            let cp = entry
                .get("m_iControlPoint")
                .and_then(Kv3::as_i32)
                .unwrap_or(0)
                .max(0) as u32;
            let kind = kind.unwrap_or("PATTACH_ABSORIGIN_FOLLOW").to_string();
            let attachment = if kind == "PATTACH_WORLDORIGIN" {
                entry
                    .get("m_vecOffset")
                    .and_then(Kv3::as_vec3)
                    .map(|[x, y, z]| format!("{x},{y},{z}"))
                    .unwrap_or_default()
            } else {
                let name = entry
                    .get("m_attachmentName")
                    .and_then(Kv3::as_str)
                    .unwrap_or("");
                if parent {
                    format!("^{name}")
                } else {
                    name.to_string()
                }
            };
            out.push((cp, kind, attachment));
        }
    }
    if let Some(cp) = kv
        .get("m_nSnapshotControlPoint")
        .and_then(Kv3::as_i32)
        .filter(|&v| v >= 0)
    {
        let cp = cp as u32;
        if !out.iter().any(|d| d.0 == cp) {
            out.push((cp, "PATTACH_ABSORIGIN_FOLLOW".into(), String::new()));
        }
    }
    if !out.iter().any(|d| d.0 == 0) {
        out.insert(0, (0, "PATTACH_ABSORIGIN_FOLLOW".into(), String::new()));
    }
    out
}

/// Config line for the DLL: `glow|npc|particle|cp:type:attachment;...|item model|part,part`.
/// The DLL hangs the particle on the item's own model in the game (the wearable
/// whose model the swap table turns into `item`); where that is not found, it
/// creates `parts` on the hero (see [`parts_cached`]).
pub fn config_line(
    npc: &str,
    particle: &str,
    drivers: &[Driver],
    item: Option<&str>,
    parts: &[String],
) -> String {
    let drivers: Vec<Driver> = drivers.iter().cloned().map(on_entity).collect();
    format!(
        "glow|{npc}|{particle}|{}|{}|{}",
        drivers_text(&drivers),
        item.unwrap_or(""),
        parts.join(",")
    )
}

/// Forces CP0 onto the entity (preview files sometimes leave CP0 at world origin).
fn on_entity(d: Driver) -> Driver {
    if d.0 == 0 && d.1 == "PATTACH_WORLDORIGIN" {
        (0, "PATTACH_ABSORIGIN_FOLLOW".to_string(), String::new())
    } else {
        d
    }
}
