//! Manages launcher-owned lines in Dota's `autoexec.cfg` without touching user settings.

use std::path::Path;

/// The comment above our line; it is how the launcher recognises its own block.
/// Plain ASCII on purpose: game configs are read as bytes, not UTF-8.
pub const RING_MARK: &str = "// Dota Skins Launcher: emblem ring";
/// Any comment starting with this is ours (older builds wrote a translated one).
const RING_PREFIX: &str = "// Dota Skins Launcher:";
/// The command that makes the ring visible.
pub const RING_LINE: &str = "r_draw_selected_ring 1";

/// `text` with our block in it when `on`, without it otherwise.
pub fn with_ring(text: &str, on: bool) -> String {
    let eol = if text.contains("\r\n") { "\r\n" } else { "\n" };
    let mut kept: Vec<&str> = Vec::new();
    let mut lines = text.lines();
    while let Some(line) = lines.next() {
        if line.trim().starts_with(RING_PREFIX) {
            // Drop the marker and the command under it, if it is ours.
            if lines.clone().next().is_some_and(|l| l.trim() == RING_LINE) {
                lines.next();
            }
            continue;
        }
        if line.trim() == RING_LINE {
            // A line we did not write (or one whose marker was removed) is still
            // the same switch; drop it so `on`/`off` are exact.
            continue;
        }
        kept.push(line);
    }
    while kept.last().is_some_and(|l| l.trim().is_empty()) {
        kept.pop();
    }
    if on && !kept.iter().any(|l| l.trim() == RING_LINE) {
        kept.push(RING_MARK);
        kept.push(RING_LINE);
    }
    if kept.is_empty() {
        String::new()
    } else {
        kept.join(eol) + eol
    }
}

/// Writes the ring switch into `<Dota>/game/dota/cfg/autoexec.cfg` when `on`,
/// takes it out otherwise. Returns `true` when the file changed.
pub fn keep_ring(game_dir: &Path, on: bool) -> Result<bool, String> {
    let file = game_dir.join("cfg").join("autoexec.cfg");
    let text = match std::fs::read(&file) {
        Ok(b) => String::from_utf8_lossy(&b).into_owned(),
        // Nothing to remove from a file that does not exist.
        Err(_) if !on => return Ok(false),
        Err(_) => String::new(),
    };
    let next = with_ring(&text, on);
    if next == text {
        return Ok(false);
    }
    if let Some(dir) = file.parent() {
        std::fs::create_dir_all(dir)
            .map_err(|e| crate::trf!("не удалось создать {}: {e}", "could not create {}: {e}", dir.display()))?;
    }
    std::fs::write(&file, next).map_err(|e| crate::trf!("не удалось записать {}: {e}", "could not write {}: {e}", file.display()))?;
    Ok(true)
}

/// Writes or removes `cl_weather <type>` in `autoexec.cfg`.
pub const WEATHER_MARK: &str = "// Dota Skins Launcher - weather";

/// `text` with our weather line set to `weather`, or without it for None.
pub fn with_weather(text: &str, weather: Option<u32>) -> String {
    let eol = if text.contains("\r\n") { "\r\n" } else { "\n" };
    let mut kept: Vec<String> = Vec::new();
    let mut lines = text.lines();
    while let Some(line) = lines.next() {
        if line.trim() == WEATHER_MARK {
            if lines.clone().next().is_some_and(|l| l.trim().starts_with("cl_weather")) {
                lines.next();
            }
            continue;
        }
        kept.push(line.to_string());
    }
    while kept.last().is_some_and(|l| l.trim().is_empty()) {
        kept.pop();
    }
    if let Some(w) = weather {
        kept.push(WEATHER_MARK.to_string());
        kept.push(format!("cl_weather {w}"));
    }
    if kept.is_empty() { String::new() } else { kept.join(eol) + eol }
}

/// Writes or removes the weather line in `<Dota>/game/dota/cfg/autoexec.cfg`.
pub fn keep_weather(game_dir: &Path, weather: Option<u32>) -> Result<bool, String> {
    let file = game_dir.join("cfg").join("autoexec.cfg");
    let text = match std::fs::read(&file) {
        Ok(b) => String::from_utf8_lossy(&b).into_owned(),
        Err(_) if weather.is_none() => return Ok(false),
        Err(_) => String::new(),
    };
    let next = with_weather(&text, weather);
    if next == text {
        return Ok(false);
    }
    if let Some(dir) = file.parent() {
        std::fs::create_dir_all(dir).map_err(|e| crate::trf!("не удалось создать {}: {e}", "could not create {}: {e}", dir.display()))?;
    }
    std::fs::write(&file, next).map_err(|e| crate::trf!("не удалось записать {}: {e}", "could not write {}: {e}", file.display()))?;
    Ok(true)
}

/// Our river vial line: `dota_river_type <1..7>` turns on the chosen river look.
pub const RIVER_MARK: &str = "// Dota Skins Launcher - river";

pub fn with_river(text: &str, river: Option<u32>) -> String {
    let eol = if text.contains("\r\n") { "\r\n" } else { "\n" };
    let mut kept: Vec<String> = Vec::new();
    let mut lines = text.lines();
    while let Some(line) = lines.next() {
        if line.trim() == RIVER_MARK {
            if lines.clone().next().is_some_and(|l| l.trim().starts_with("dota_river_type")) {
                lines.next();
            }
            continue;
        }
        kept.push(line.to_string());
    }
    while kept.last().is_some_and(|l| l.trim().is_empty()) {
        kept.pop();
    }
    if let Some(r) = river {
        kept.push(RIVER_MARK.to_string());
        kept.push(format!("dota_river_type {r}"));
    }
    if kept.is_empty() { String::new() } else { kept.join(eol) + eol }
}

/// Writes or removes the river vial line in `<Dota>/game/dota/cfg/autoexec.cfg`.
pub fn keep_river(game_dir: &Path, river: Option<u32>) -> Result<bool, String> {
    let file = game_dir.join("cfg").join("autoexec.cfg");
    let text = match std::fs::read(&file) {
        Ok(b) => String::from_utf8_lossy(&b).into_owned(),
        Err(_) if river.is_none() => return Ok(false),
        Err(_) => String::new(),
    };
    let next = with_river(&text, river);
    if next == text {
        return Ok(false);
    }
    if let Some(dir) = file.parent() {
        std::fs::create_dir_all(dir).map_err(|e| crate::trf!("не удалось создать {}: {e}", "could not create {}: {e}", dir.display()))?;
    }
    std::fs::write(&file, next).map_err(|e| crate::trf!("не удалось записать {}: {e}", "could not write {}: {e}", file.display()))?;
    Ok(true)
}

/// Toggles `dota_combine_models 0` when the preset contains `skip_model_combine` items.
pub const COMBINE_MARK: &str = "// Dota Skins Launcher - model combine";
pub const COMBINE_LINE: &str = "dota_combine_models 0";

/// `text` with our model-combine line when `on`, without it otherwise.
pub fn with_combine(text: &str, on: bool) -> String {
    let eol = if text.contains("\r\n") { "\r\n" } else { "\n" };
    let mut kept: Vec<String> = Vec::new();
    let mut lines = text.lines();
    while let Some(line) = lines.next() {
        if line.trim() == COMBINE_MARK {
            if lines.clone().next().is_some_and(|l| l.trim() == COMBINE_LINE) {
                lines.next();
            }
            continue;
        }
        kept.push(line.to_string());
    }
    while kept.last().is_some_and(|l| l.trim().is_empty()) {
        kept.pop();
    }
    if on {
        kept.push(COMBINE_MARK.to_string());
        kept.push(COMBINE_LINE.to_string());
    }
    if kept.is_empty() { String::new() } else { kept.join(eol) + eol }
}

pub fn keep_combine_off(game_dir: &Path, on: bool) -> Result<bool, String> {
    let file = game_dir.join("cfg").join("autoexec.cfg");
    let text = match std::fs::read(&file) {
        Ok(b) => String::from_utf8_lossy(&b).into_owned(),
        Err(_) if !on => return Ok(false),
        Err(_) => String::new(),
    };
    let next = with_combine(&text, on);
    if next == text {
        return Ok(false);
    }
    if let Some(dir) = file.parent() {
        std::fs::create_dir_all(dir).map_err(|e| crate::trf!("не удалось создать {}: {e}", "could not create {}: {e}", dir.display()))?;
    }
    std::fs::write(&file, next).map_err(|e| crate::trf!("не удалось записать {}: {e}", "could not write {}: {e}", file.display()))?;
    Ok(true)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn combine_preserves_crlf_and_lf() {
        let crlf = "rate 80000\r\n";
        let added = with_combine(crlf, true);
        assert_eq!(added, format!("rate 80000\r\n{COMBINE_MARK}\r\n{COMBINE_LINE}\r\n"));
        assert_eq!(with_combine(&added, false), crlf);

        let lf = "rate 80000\n";
        let added_lf = with_combine(lf, true);
        assert_eq!(added_lf, format!("rate 80000\n{COMBINE_MARK}\n{COMBINE_LINE}\n"));
        assert_eq!(with_combine(&added_lf, false), lf);
    }

    #[test]
    fn ring_weather_river_roundtrip() {
        let s = with_ring("", true);
        assert!(s.contains(RING_LINE));
        assert_eq!(with_ring(&s, false), "");

        let w = with_weather("fps_max 144\n", Some(3));
        assert!(w.contains("cl_weather 3"));
        assert_eq!(with_weather(&w, None), "fps_max 144\n");

        let r = with_river("fps_max 144\n", Some(5));
        assert!(r.contains("dota_river_type 5"));
        assert_eq!(with_river(&r, None), "fps_max 144\n");
    }
}
