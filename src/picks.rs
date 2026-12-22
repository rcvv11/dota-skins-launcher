//! «SELECT» presses in Dota: changer.dll writes them to equips.txt (item definition
//! index and the row's texts); the item goes into the active preset and is applied in memory.

use crate::catalog::{Catalog, Skin};
use crate::config::Profile;

/// Presses older than this are not replayed.
const MAX_AGE_MS: u64 = 10 * 60 * 1000;

/// Puts the items into the preset, dropping whatever they conflict with
/// (same hero and slot). Returns whether the preset changed.
pub fn wear(profile: &mut Profile, catalog: &Catalog, items: &[&Skin]) -> bool {
    let before = profile.skins.clone();
    let mut persona_changed = false;
    profile.skins.retain(|id| {
        let Some(worn) = catalog.get(id) else {
            return true;
        };
        !items.iter().any(|new| new.conflicts_with(worn))
    });
    for s in items {
        persona_changed |= crate::profile_ops::clear_persona_item_for(profile, s);
        if !profile.skins.contains(&s.id) {
            profile.skins.push(s.id.clone());
        }
    }
    dedupe_slots(profile, catalog);
    profile.skins != before || persona_changed
}

/// One item per hero and slot: of conflicting items the last added stays
/// (presets from older versions could collect several).
pub fn dedupe_slots(profile: &mut Profile, catalog: &Catalog) {
    let mut kept: Vec<String> = Vec::new();
    for id in profile.skins.iter().rev() {
        let clash = catalog.get(id).is_some_and(|me| {
            kept.iter()
                .any(|k| catalog.get(k).is_some_and(|o| me.conflicts_with(o)))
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
    let _guard = LOG_LOCK
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let path = crate::config::app_dir().join("launcher.log");
    // kept small: started over past 256 KB
    let append = std::fs::metadata(&path).map_or(true, |m| m.len() < 256 * 1024);
    let file = std::fs::OpenOptions::new()
        .create(true)
        .write(true)
        .append(append)
        .truncate(!append)
        .open(&path);
    if let Ok(mut f) = file {
        let _ = writeln!(f, "{} {msg}", now_ms());
    }
}

/// Milliseconds since boot, the clock equips.txt is stamped with.
pub fn now_ms() -> u64 {
    crate::win::tick_count_ms()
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
                .map(|v| {
                    v.split('\t')
                        .map(str::trim)
                        .filter(|l| !l.is_empty())
                        .map(String::from)
                        .collect()
                })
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

/// Tracks the last processed tick and all entries already consumed at that exact tick
/// so multi-item batches appended incrementally with the same tick are never dropped.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Cursor {
    pub tick: u64,
    pub seen_at_tick: Vec<(u32, Vec<String>)>,
}

impl Cursor {
    pub fn advance(&mut self, press: &Press) {
        if press.tick > self.tick {
            self.tick = press.tick;
            self.seen_at_tick.clear();
            self.seen_at_tick.push((press.def, press.labels.clone()));
        } else if press.tick == self.tick {
            let key = (press.def, press.labels.clone());
            if !self.seen_at_tick.contains(&key) {
                self.seen_at_tick.push(key);
            }
        }
    }

    pub fn reset_if_future(&mut self, now: u64) {
        if self.tick > now.saturating_add(5_000) {
            self.tick = 0;
            self.seen_at_tick.clear();
        }
    }

    fn contains_same_tick(&self, press: &Press) -> bool {
        press.tick == self.tick
            && self
                .seen_at_tick
                .iter()
                .any(|(def, labels)| *def == press.def && *labels == press.labels)
    }
}

fn cursor_at_latest(text: &str, now: u64) -> Cursor {
    let recent: Vec<Press> = parse_presses(text)
        .into_iter()
        .filter(|p| is_recent(p.tick, now))
        .collect();
    let Some(max_tick) = recent.iter().map(|p| p.tick).max() else {
        return Cursor::default();
    };
    let mut cursor = Cursor {
        tick: max_tick,
        seen_at_tick: Vec::new(),
    };
    for p in recent.into_iter().filter(|p| p.tick == max_tick) {
        cursor.advance(&p);
    }
    cursor
}

fn recent_after(text: &str, cursor: &Cursor, now: u64) -> Vec<Press> {
    let mut out: Vec<Press> = parse_presses(text)
        .into_iter()
        .filter(|p| {
            is_recent(p.tick, now)
                && (p.tick > cursor.tick
                    || (p.tick == cursor.tick && !cursor.contains_same_tick(p)))
        })
        .collect();
    out.sort_by_key(|p| p.tick);
    out
}

/// Cursor positioned past all recent presses from the current boot.
pub fn latest_cursor() -> Cursor {
    let Ok(text) = std::fs::read_to_string(equips_path()) else {
        return Cursor::default();
    };
    cursor_at_latest(&text, now_ms())
}

/// Every recent press after `cursor`, oldest first: presses made while the
/// previous one was being applied (including same-tick multi-item batches) are not lost.
pub fn presses_after(cursor: &Cursor) -> Vec<Press> {
    let Ok(text) = std::fs::read_to_string(equips_path()) else {
        return Vec::new();
    };
    recent_after(&text, cursor, now_ms())
}

/// Items picked by a press: the row's name (a set name gives all its items),
/// else its item definition index.
pub fn items_at<'a>(
    catalog: &'a Catalog,
    press: &Press,
    names: Option<&crate::sets::NameIndex>,
) -> Vec<&'a Skin> {
    if let Some(index) = names {
        let ids = index.resolve(&press.labels);
        let by_name: Vec<&Skin> = ids.iter().filter_map(|id| catalog.get(id)).collect();
        if !by_name.is_empty() {
            return by_name;
        }
    }
    if press.def > 0 {
        return catalog.skins_by_index(press.def);
    }
    Vec::new()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cursor_does_not_drop_same_tick_set_items_appended_incrementally() {
        let now = 22_350_000;
        let mut cursor = Cursor::default();

        // First write lands with only 1 of 4 set items at tick 22342750.
        let part1 = "22342750|0|0|26751|@style=0\n";
        let p1 = recent_after(part1, &cursor, now);
        assert_eq!(p1.len(), 1);
        assert_eq!(p1[0].def, 26751);
        for p in &p1 {
            cursor.advance(p);
        }

        // Remaining 3 set items land later with the exact same tick.
        let part2 = concat!(
            "22342750|0|0|26751|@style=0\n",
            "22342750|0|0|26752|@style=0\n",
            "22342750|0|0|26753|@style=0\n",
            "22342750|0|0|26754|@style=0\n",
        );
        let p2 = recent_after(part2, &cursor, now);
        let defs: Vec<u32> = p2.iter().map(|p| p.def).collect();
        assert_eq!(defs, vec![26752, 26753, 26754]);
        for p in &p2 {
            cursor.advance(p);
        }

        // Re-reading the same file produces nothing new.
        assert!(recent_after(part2, &cursor, now).is_empty());

        // Startup cursor skips all entries already present at the latest tick.
        let startup = cursor_at_latest(part2, now);
        assert!(recent_after(part2, &startup, now).is_empty());
    }
}
