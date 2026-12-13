//! «SELECT» presses in Dota: changer.dll writes them to equips.txt (item definition
//! index and the row's texts); the item goes into the active preset and is applied in memory.

use crate::catalog::{Catalog, Skin};
use crate::config::Profile;

/// Presses older than this are not replayed.
const MAX_AGE_MS: u64 = 10 * 60 * 1000;

#[link(name = "kernel32")]
extern "system" {
    fn GetTickCount64() -> u64;
}

/// Puts the items into the preset, dropping whatever they conflict with
/// (same hero and slot). Returns whether the preset changed.
pub fn wear(profile: &mut Profile, catalog: &Catalog, items: &[&Skin]) -> bool {
    let before = profile.skins.clone();
    profile.skins.retain(|id| {
        let Some(worn) = catalog.skins.iter().find(|s| &s.id == id) else { return true };
        !items.iter().any(|new| new.conflicts_with(worn))
    });
    for s in items {
        if !profile.skins.contains(&s.id) {
            profile.skins.push(s.id.clone());
        }
    }
    dedupe_slots(profile, catalog);
    profile.skins != before
}

/// One item per hero and slot: of conflicting items the last added stays
/// (presets from older versions could collect several).
pub fn dedupe_slots(profile: &mut Profile, catalog: &Catalog) {
    let mut kept: Vec<String> = Vec::new();
    for id in profile.skins.iter().rev() {
        let clash = catalog.skins.iter().find(|s| &s.id == id).is_some_and(|me| {
            kept.iter().any(|k| catalog.skins.iter().find(|s| &s.id == k).is_some_and(|o| me.conflicts_with(o)))
        });
        if !clash {
            kept.push(id.clone());
        }
    }
    kept.reverse();
    profile.skins = kept;
}

/// A line in `launcher.log`, stamped with the same clock as equips.txt and
/// changer.dll's log: where the time between a press and the new model goes.
pub fn trace(msg: &str) {
    use std::io::Write;
    use std::sync::Mutex;
    static LOG_LOCK: Mutex<()> = Mutex::new(());
    let _guard = LOG_LOCK.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
    let path = crate::config::app_dir().join("launcher.log");
    // kept small: started over past 256 KB
    let append = std::fs::metadata(&path).map_or(true, |m| m.len() < 256 * 1024);
    let file = std::fs::OpenOptions::new().create(true).write(true).append(append).truncate(!append).open(&path);
    if let Ok(mut f) = file {
        let _ = writeln!(f, "{} {msg}", now_ms());
    }
}

/// Milliseconds since boot, the clock equips.txt is stamped with.
pub fn now_ms() -> u64 {
    unsafe { GetTickCount64() }
}

pub fn equips_path() -> std::path::PathBuf {
    crate::config::app_dir().join("equips.txt")
}

/// A press reported by changer.dll in equips.txt (`tick|class|from|def|labels`).
#[derive(Clone, Debug, PartialEq, Default)]
pub struct Press {
    pub tick: u64,
    /// Item definition index read from the clicked row, 0 if unknown.
    pub def: u32,
    /// Texts of the clicked row (item or set name among them).
    pub labels: Vec<String>,
}

pub fn parse_presses(text: &str) -> Vec<Press> {
    text.lines()
        .filter_map(|l| {
            let mut f = l.split('|').map(str::trim);
            let tick = f.next()?.parse().ok()?;
            let def = f.nth(2).and_then(|v| v.parse().ok()).unwrap_or(0);
            let labels = f
                .next()
                .map(|v| v.split('\t').map(str::trim).filter(|l| !l.is_empty()).map(String::from).collect())
                .unwrap_or_default();
            Some(Press { tick, def, labels })
        })
        .collect()
}

/// Whether `tick` (`GetTickCount64`) is from the current boot and within `MAX_AGE_MS`.
/// A tick ahead of `now` (past small burst slack) comes from a previous boot with
/// longer uptime; treating it as recent via `saturating_sub` poisoned `handled`
/// and silently ignored every in-game SELECT click until uptime caught up.
fn is_recent(tick: u64, now: u64) -> bool {
    const FUTURE_SLACK_MS: u64 = 5_000;
    tick <= now.saturating_add(FUTURE_SLACK_MS) && now.saturating_sub(tick) <= MAX_AGE_MS
}

fn latest_recent(text: &str, now: u64) -> Option<Press> {
    parse_presses(text)
        .into_iter()
        .filter(|p| is_recent(p.tick, now))
        .max_by_key(|p| p.tick)
}

fn recent_after(text: &str, handled: u64, now: u64) -> Vec<Press> {
    let mut out: Vec<Press> = parse_presses(text)
        .into_iter()
        .filter(|p| p.tick > handled && is_recent(p.tick, now))
        .collect();
    out.sort_by_key(|p| p.tick);
    out
}

/// Newest press from the current boot, if it is recent.
pub fn latest_equip() -> Option<Press> {
    let text = std::fs::read_to_string(equips_path()).ok()?;
    latest_recent(&text, now_ms())
}

/// Every recent press after `handled`, oldest first: presses made while the
/// previous one was being applied are not lost.
pub fn presses_after(handled: u64) -> Vec<Press> {
    let Ok(text) = std::fs::read_to_string(equips_path()) else { return Vec::new() };
    recent_after(&text, handled, now_ms())
}

/// Items picked by a press: the row's name (a set name gives all its items),
/// else its item definition index.
pub fn items_at<'a>(catalog: &'a Catalog, press: &Press, names: Option<&crate::sets::NameIndex>) -> Vec<&'a Skin> {
    if let Some(index) = names {
        let ids = index.resolve(&press.labels);
        let by_name: Vec<&Skin> = catalog.skins.iter().filter(|s| ids.contains(&s.id)).collect();
        if !by_name.is_empty() {
            return by_name;
        }
    }
    if press.def > 0 {
        return catalog.skins.iter().filter(|s| s.index == Some(press.def)).collect();
    }
    Vec::new()
}
