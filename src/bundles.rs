//! Hero item sets (bundles) parsed once in the background from `items_game.txt`.

use std::collections::BTreeSet;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, RwLock};

use crate::catalog::{Catalog, Skin};
use crate::vdf::for_each_token;

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Bundle {
    /// The set's name in the table.
    pub name: String,
    /// Member item names (= catalog ids).
    pub members: Vec<String>,
    /// `image_inventory` of the set item.
    pub icon: Option<String>,
    pub rarity: String,
    pub index: Option<u32>,
}

static BUNDLES: RwLock<Option<Arc<Vec<Bundle>>>> = RwLock::new(None);
static LOADED_FOR: Mutex<Option<String>> = Mutex::new(None);
static GENERATION: AtomicU64 = AtomicU64::new(0);
static VERSION: AtomicU64 = AtomicU64::new(0);

/// Monotonic revision incremented whenever cached bundles are cleared or replaced.
pub fn version() -> u64 {
    VERSION.load(Ordering::Acquire)
}

/// Clears cached bundles so the next `load_in_background` reloads for the current install path.
pub fn reset() {
    let mut loaded = LOADED_FOR.lock().unwrap_or_else(|e| e.into_inner());
    let mut bundles = BUNDLES.write().unwrap_or_else(|e| e.into_inner());
    GENERATION.fetch_add(1, Ordering::SeqCst);
    *loaded = None;
    *bundles = None;
    VERSION.fetch_add(1, Ordering::Release);
}

/// Starts reading the sets from the game's packs in the background.
pub fn load_in_background(dota_exe: String, ctx: egui::Context) {
    if dota_exe.is_empty() {
        return;
    }
    let gen = {
        let mut loaded = LOADED_FOR.lock().unwrap_or_else(|e| e.into_inner());
        if loaded.as_deref() == Some(dota_exe.as_str()) {
            return;
        }
        let _bundles = BUNDLES.write().unwrap_or_else(|e| e.into_inner());
        *loaded = Some(dota_exe.clone());
        GENERATION.fetch_add(1, Ordering::SeqCst) + 1
    };
    let _ = std::thread::Builder::new()
        .name("bundles-load".into())
        .spawn(move || {
            let Some(dir) = crate::vpk::game_dir_from_exe(&dota_exe) else {
                return;
            };
            let Ok(table) = crate::gamedata::raw_table(&dir) else {
                let mut loaded = LOADED_FOR.lock().unwrap_or_else(|e| e.into_inner());
                if GENERATION.load(Ordering::SeqCst) == gen {
                    *loaded = None;
                }
                return;
            };
            let parsed = Arc::new(parse(&table));
            let mut bundles = BUNDLES.write().unwrap_or_else(|e| e.into_inner());
            if GENERATION.load(Ordering::SeqCst) == gen {
                *bundles = Some(parsed);
                VERSION.fetch_add(1, Ordering::Release);
                drop(bundles);
                ctx.request_repaint();
            }
        });
}

/// The hero's sets: at least two catalog pieces the hero wears, none for another
/// hero (persona sets only on the persona screen, the others only on the normal one).
pub fn for_hero<'a>(
    catalog: &'a Catalog,
    hero: &str,
    persona: bool,
) -> Vec<(Bundle, Vec<&'a Skin>)> {
    let Some(bundles) = BUNDLES.read().unwrap_or_else(|e| e.into_inner()).clone() else {
        return Vec::new();
    };
    let mut out = Vec::new();
    for b in bundles.iter() {
        // the set's pieces this hero wears; pieces of no hero (its loading screen)
        // come along, pieces missing from the catalog are left out
        let found: Vec<&Skin> = b.members.iter().filter_map(|m| catalog.get(m)).collect();
        let hero_pieces = found.iter().filter(|s| s.fits_hero(hero)).count();
        if hero_pieces < 2 || found.iter().any(|s| !s.fits_hero(hero) && !s.is_general()) {
            continue;
        }
        let persona_set = found
            .iter()
            .any(|s| crate::catalog::is_persona_slot(&s.slot));
        if persona_set == persona {
            out.push((b.clone(), found));
        }
    }
    out.sort_by_key(|(b, _)| std::cmp::Reverse(b.index.unwrap_or(0)));
    out
}

/// Sets under "items_game" > "items": items with a `bundle` block.
pub fn parse(text: &[u8]) -> Vec<Bundle> {
    let s = |b: &[u8]| String::from_utf8_lossy(b).into_owned();
    let mut out = Vec::new();
    let mut path: Vec<String> = Vec::new();
    let mut key: Option<&[u8]> = None;
    let mut cur = Bundle::default();
    for_each_token(text, |t| {
        match t {
            b"{" => {
                path.push(key.take().map(s).unwrap_or_default().to_lowercase());
                if path.len() == 3 && path[1] == "items" {
                    cur = Bundle {
                        index: path[2].trim().parse().ok(),
                        ..Default::default()
                    };
                }
            }
            b"}" => {
                if path.len() == 3
                    && path[1] == "items"
                    && !cur.name.is_empty()
                    && !cur.members.is_empty()
                {
                    // a set lists its members once; keep their order unique
                    let mut seen = BTreeSet::new();
                    cur.members.retain(|m| seen.insert(m.clone()));
                    out.push(std::mem::take(&mut cur));
                }
                path.pop();
                key = None;
            }
            _ => match key.take() {
                None => key = Some(t),
                Some(k) => {
                    if path.len() == 3 && path[1] == "items" {
                        match s(k).to_lowercase().as_str() {
                            "name" => cur.name = s(t),
                            "image_inventory" => cur.icon = Some(s(t)).filter(|i| !i.is_empty()),
                            "item_rarity" => cur.rarity = s(t).to_lowercase(),
                            _ => {}
                        }
                    } else if path.len() == 4 && path[1] == "items" && path[3] == "bundle" {
                        cur.members.push(s(k));
                    }
                }
            },
        }
    });
    out
}
