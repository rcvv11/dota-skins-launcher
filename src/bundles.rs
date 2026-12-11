//! Hero item sets (bundles) parsed once in the background from `items_game.txt`.

use std::collections::BTreeSet;
use std::sync::OnceLock;

use crate::catalog::{Catalog, Skin};
use crate::sets::tokenize;

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Bundle {
    /// The set's name in the table (e.g. "Jagged Honor").
    pub name: String,
    /// Member item names (= catalog ids).
    pub members: Vec<String>,
    /// `image_inventory` of the set item.
    pub icon: Option<String>,
    pub rarity: String,
    pub index: Option<u32>,
}

static BUNDLES: OnceLock<Vec<Bundle>> = OnceLock::new();

/// Sets once loaded (empty until then, or if the game was not found).
pub fn all() -> &'static [Bundle] {
    BUNDLES.get().map(Vec::as_slice).unwrap_or(&[])
}

/// Starts reading the sets from the game's packs (once).
pub fn load_in_background(dota_exe: String, ctx: egui::Context) {
    if BUNDLES.get().is_some() {
        return;
    }
    std::thread::spawn(move || {
        let Some(dir) = crate::vpk::game_dir_from_exe(&dota_exe) else { return };
        let Ok(Some(table)) = crate::vpk::read_file(&dir, crate::schema::SCHEMA_PATH) else { return };
        let _ = BUNDLES.set(parse(&table));
        ctx.request_repaint();
    });
}

/// The hero's sets: at least two catalog pieces the hero wears, none for another
/// hero (persona sets only on the persona screen, the others only on the normal one).
pub fn for_hero<'a>(catalog: &'a Catalog, hero: &str, persona: bool) -> Vec<(&'static Bundle, Vec<&'a Skin>)> {
    let by_id: std::collections::HashMap<&str, &Skin> = catalog.skins.iter().map(|s| (s.id.as_str(), s)).collect();
    let mut out = Vec::new();
    for b in all() {
        // the set's pieces this hero wears; pieces of no hero (its loading screen)
        // come along, pieces missing from the catalog are left out
        let found: Vec<&Skin> = b.members.iter().filter_map(|m| by_id.get(m.as_str()).copied()).collect();
        let hero_pieces = found.iter().filter(|s| s.fits_hero(hero)).count();
        if hero_pieces < 2 || found.iter().any(|s| !s.fits_hero(hero) && !s.is_general()) {
            continue;
        }
        let persona_set = found.iter().any(|s| crate::catalog::is_persona_slot(&s.slot));
        if persona_set == persona {
            out.push((b, found));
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
    for t in tokenize(text) {
        match t {
            b"{" => {
                path.push(key.take().map(s).unwrap_or_default().to_lowercase());
                if path.len() == 3 && path[1] == "items" {
                    cur = Bundle { index: path[2].trim().parse().ok(), ..Default::default() };
                }
            }
            b"}" => {
                if path.len() == 3 && path[1] == "items" && !cur.name.is_empty() && !cur.members.is_empty() {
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
    }
    out
}
