//! Item styles (`visuals` > `styles` in the game's item table): their display
//! names, read once from the game's packs in the background. A preset keeps the
//! chosen style of an item in `Profile::styles` (item name -> style number).

use std::collections::{BTreeMap, HashMap};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, RwLock};

use crate::sets::parse_tokens;
use crate::vdf::for_each_token;

const LOCALIZATION: &[&str] = &[
    "resource/localization/dota_english.txt",
    "resource/localization/dota_russian.txt",
    "resource/localization/items_english.txt",
    "resource/localization/items_russian.txt",
];

/// Item name (lowercase) -> its styles' display names, style 0 first.
pub type Styles = HashMap<String, Vec<String>>;

static STYLES: RwLock<Option<Arc<Styles>>> = RwLock::new(None);
static LOADED_FOR: Mutex<Option<(String, bool)>> = Mutex::new(None);
static GENERATION: AtomicU64 = AtomicU64::new(0);

/// Styles once loaded (`None` until then, or if the game was not found).
pub fn get() -> Option<Arc<Styles>> {
    STYLES.read().unwrap_or_else(|e| e.into_inner()).clone()
}

/// Display names of the item's styles; empty when it has fewer than two.
pub fn of(item_name: &str) -> Vec<String> {
    let key = item_name.trim().to_lowercase();
    STYLES
        .read()
        .unwrap_or_else(|e| e.into_inner())
        .as_ref()
        .and_then(|s| s.get(&key))
        .cloned()
        .unwrap_or_default()
}

/// Clears cached styles so the next `load_in_background` reloads for the current path and language.
pub fn reset() {
    let mut loaded = LOADED_FOR.lock().unwrap_or_else(|e| e.into_inner());
    let mut styles = STYLES.write().unwrap_or_else(|e| e.into_inner());
    GENERATION.fetch_add(1, Ordering::SeqCst);
    *loaded = None;
    *styles = None;
}

/// Starts reading the styles from the game's packs in the background.
pub fn load_in_background(dota_exe: String, ctx: egui::Context) {
    if dota_exe.is_empty() {
        return;
    }
    let is_en = crate::i18n::is_en();
    let key = (dota_exe.clone(), is_en);
    let gen = {
        let mut loaded = LOADED_FOR.lock().unwrap_or_else(|e| e.into_inner());
        if loaded.as_ref() == Some(&key) {
            return;
        }
        let _styles = STYLES.write().unwrap_or_else(|e| e.into_inner());
        *loaded = Some(key);
        GENERATION.fetch_add(1, Ordering::SeqCst) + 1
    };
    let _ = std::thread::Builder::new()
        .name("styles-load".into())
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
            let mut tokens = HashMap::new();
            // the UI language's file last: its text is taken first below
            let mut files: Vec<&str> = LOCALIZATION.to_vec();
            if is_en {
                files.reverse();
            }
            let loc_set: std::collections::HashSet<&str> = files.iter().copied().collect();
            if let Ok(blobs) = crate::vpk::read_matching(&dir, |p| loc_set.contains(p)) {
                for f in files {
                    if let Some(text) = blobs.get(f) {
                        parse_tokens(text, &mut tokens);
                    }
                }
            }
            let resolved = Arc::new(resolve(parse(&table), &tokens, is_en));
            let mut styles = STYLES.write().unwrap_or_else(|e| e.into_inner());
            if GENERATION.load(Ordering::SeqCst) == gen {
                *styles = Some(resolved);
                drop(styles);
                ctx.request_repaint();
            }
        });
}

/// Tokens -> texts (the token itself when it has no text).
fn resolve(
    raw: HashMap<String, Vec<String>>,
    tokens: &HashMap<String, Vec<String>>,
    is_en: bool,
) -> Styles {
    raw.into_iter()
        .map(|(item, names)| {
            let texts = names
                .into_iter()
                .enumerate()
                .map(|(i, n)| {
                    let key = n.trim_start_matches('#').to_lowercase();
                    // the last file read wins (parse_tokens appends)
                    tokens
                        .get(&key)
                        .and_then(|t| t.last().cloned())
                        .filter(|t| !t.is_empty())
                        .unwrap_or_else(|| {
                            if n.is_empty() {
                                if is_en {
                                    format!("Style {}", i + 1)
                                } else {
                                    format!("Стиль {}", i + 1)
                                }
                            } else {
                                n
                            }
                        })
                })
                .collect();
            (item, texts)
        })
        .collect()
}

/// Item name (lowercase) -> style name tokens, for items with two or more styles.
pub fn parse(text: &[u8]) -> HashMap<String, Vec<String>> {
    let s = |b: &[u8]| String::from_utf8_lossy(b).into_owned();
    let mut out = HashMap::new();
    let mut path: Vec<String> = Vec::new();
    let mut key: Option<&[u8]> = None;
    let mut name = String::new();
    let mut styles: BTreeMap<u32, String> = BTreeMap::new();
    for_each_token(text, |t| match t {
        b"{" => {
            path.push(key.take().map(s).unwrap_or_default().to_lowercase());
            if path.len() == 3 && path[1] == "items" {
                name.clear();
                styles.clear();
            }
            if path.len() == 6 && path[1] == "items" && path[3] == "visuals" && path[4] == "styles"
            {
                if let Ok(n) = path[5].trim().parse::<u32>() {
                    if n < 64 {
                        styles.entry(n).or_default();
                    }
                }
            }
        }
        b"}" => {
            if path.len() == 3 && path[1] == "items" && styles.len() > 1 && !name.is_empty() {
                if let Some(&last) = styles.keys().last() {
                    let list = (0..=last.min(63))
                        .map(|i| styles.get(&i).cloned().unwrap_or_default())
                        .collect();
                    out.insert(name.trim().to_lowercase(), list);
                }
            }
            path.pop();
            key = None;
        }
        _ => match key.take() {
            None => key = Some(t),
            Some(k) => {
                if path.len() == 3 && path[1] == "items" && k.eq_ignore_ascii_case(b"name") {
                    name = s(t);
                } else if path.len() == 6
                    && path[1] == "items"
                    && path[3] == "visuals"
                    && path[4] == "styles"
                    && k.eq_ignore_ascii_case(b"name")
                {
                    if let Ok(n) = path[5].trim().parse::<u32>() {
                        if n < 64 {
                            styles.insert(n, s(t));
                        }
                    }
                }
            }
        },
    });
    out
}

/// Style picked in Dota's item card: its «2 / 3» label (1-based), if any.
pub fn from_labels(labels: &[String]) -> Option<u32> {
    if let Some(style) = labels.iter().find_map(|l| {
        l.strip_prefix("@style=")?
            .parse::<u32>()
            .ok()
            .filter(|s| *s <= 255)
    }) {
        return Some(style);
    }
    labels.iter().find_map(|l| {
        let (a, b) = l.split_once('/')?;
        let (a, b): (u32, u32) = (a.trim().parse().ok()?, b.trim().parse().ok()?);
        (b > 1 && a >= 1 && a <= b).then(|| a - 1)
    })
}

/// Puts the style of `item` into the preset, and the same style to the worn
/// pieces of its set (named "<item> - Bracers" etc.). Style 0 is not stored.
pub fn set(styles: &mut BTreeMap<String, u32>, item: &str, style: u32, worn: &[String]) {
    let base = item.trim();
    let mut names = vec![base.to_string()];
    for w in worn {
        if w != base && w.starts_with(base) && w[base.len()..].trim_start().starts_with('-') {
            names.push(w.clone());
        }
    }
    for n in names {
        if style == 0 {
            styles.remove(&n);
        } else {
            styles.insert(n, style);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn huge_style_index_does_not_oom() {
        let raw = br#""items_game" { "items" { "1" { "name" "Test" "visuals" { "styles" { "0" { "name" "A" } "999999999" { "name" "B" } "1" { "name" "C" } } } } } }"#;
        let parsed = parse(raw);
        assert_eq!(
            parsed.get("test").map(Vec::as_slice),
            Some(&["A".to_string(), "C".to_string()][..])
        );
    }
}
