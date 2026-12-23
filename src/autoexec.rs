//! Manages launcher-owned lines in Dota's `autoexec.cfg` without touching user settings.

use std::path::Path;

/// The comment above our line; it is how the launcher recognises its own block.
/// Plain ASCII on purpose: game configs are read as bytes, not UTF-8.
pub const RING_MARK: &str = "// cfg-ring";
/// Any comment starting with this is ours (older builds wrote a translated one).
const RING_PREFIX: &str = "// cfg-ring";
const LEGACY_RING_PREFIX: &str = "// Dota Skins Launcher:";
/// The command that makes the ring visible.
pub const RING_LINE: &str = "r_draw_selected_ring 1";
/// Writes or removes `cl_weather <type>` in `autoexec.cfg`.
pub const WEATHER_MARK: &str = "// cfg-weather";
const LEGACY_WEATHER_MARK: &str = "// Dota Skins Launcher - weather";
/// Our river vial line: `dota_river_type <1..7>` turns on the chosen river look.
pub const RIVER_MARK: &str = "// cfg-river";
const LEGACY_RIVER_MARK: &str = "// Dota Skins Launcher - river";
/// Toggles `dota_combine_models 0` when the preset contains `skip_model_combine` items.
pub const COMBINE_MARK: &str = "// cfg-combine";
const LEGACY_COMBINE_MARK: &str = "// Dota Skins Launcher - model combine";
pub const COMBINE_LINE: &str = "dota_combine_models 0";

fn trim_ascii(mut s: &[u8]) -> &[u8] {
    while let Some((&first, rest)) = s.split_first() {
        if first.is_ascii_whitespace() {
            s = rest;
        } else {
            break;
        }
    }
    while let Some((&last, rest)) = s.split_last() {
        if last.is_ascii_whitespace() {
            s = rest;
        } else {
            break;
        }
    }
    s
}

fn split_byte_lines(bytes: &[u8]) -> (Vec<&[u8]>, &'static [u8]) {
    let eol: &'static [u8] = if bytes.windows(2).any(|w| w == b"\r\n") {
        b"\r\n"
    } else {
        b"\n"
    };
    let mut lines = Vec::new();
    let mut start = 0;
    for (i, &b) in bytes.iter().enumerate() {
        if b == b'\n' {
            let end = if i > start && bytes[i - 1] == b'\r' {
                i - 1
            } else {
                i
            };
            lines.push(&bytes[start..end]);
            start = i + 1;
        }
    }
    if start < bytes.len() {
        let end = if bytes.ends_with(b"\r") {
            bytes.len() - 1
        } else {
            bytes.len()
        };
        lines.push(&bytes[start..end]);
    }
    (lines, eol)
}

fn join_byte_lines(lines: &[Vec<u8>], eol: &[u8]) -> Vec<u8> {
    if lines.is_empty() {
        return Vec::new();
    }
    let mut out = Vec::new();
    for line in lines {
        out.extend_from_slice(line);
        out.extend_from_slice(eol);
    }
    out
}

fn with_ring_bytes(bytes: &[u8], on: bool) -> Vec<u8> {
    let (lines, eol) = split_byte_lines(bytes);
    let mut kept: Vec<Vec<u8>> = Vec::with_capacity(lines.len() + 2);
    let mut idx = 0;
    while idx < lines.len() {
        let trimmed = trim_ascii(lines[idx]);
        if trimmed.starts_with(RING_PREFIX.as_bytes())
            || trimmed.starts_with(LEGACY_RING_PREFIX.as_bytes())
        {
            if lines
                .get(idx + 1)
                .is_some_and(|l| trim_ascii(l) == RING_LINE.as_bytes())
            {
                idx += 2;
            } else {
                idx += 1;
            }
            continue;
        }
        kept.push(lines[idx].to_vec());
        idx += 1;
    }
    while kept.last().is_some_and(|l| trim_ascii(l).is_empty()) {
        kept.pop();
    }
    if on && !kept.iter().any(|l| trim_ascii(l) == RING_LINE.as_bytes()) {
        kept.push(RING_MARK.as_bytes().to_vec());
        kept.push(RING_LINE.as_bytes().to_vec());
    }
    join_byte_lines(&kept, eol)
}

/// Accept only the exact decimal format the launcher writes. An extra
/// command, comment, or lookalike key makes the line user-owned.
fn command_value(line: &[u8], key: &str) -> Option<u32> {
    let text = std::str::from_utf8(line)
        .ok()?
        .strip_prefix(key)?
        .strip_prefix(' ')?;
    let n: u32 = text.parse().ok()?;
    (n.to_string() == text).then_some(n)
}

fn with_marked_bytes(
    bytes: &[u8],
    mark: &str,
    cmd_prefix: &str,
    exact_cmd: bool,
    new_cmd: Option<String>,
) -> (Vec<u8>, bool) {
    let (lines, eol) = split_byte_lines(bytes);
    let mut kept: Vec<Vec<u8>> = Vec::with_capacity(lines.len() + 2);
    let mut idx = 0;
    let mut edited = false;
    while idx < lines.len() {
        let trimmed = trim_ascii(lines[idx]);
        // Older markers had no value. New ones also let us recognize a
        // hand-edited numeric argument even when the command is still valid.
        let written = command_value(trimmed, mark);
        if trimmed == mark.as_bytes() || (!exact_cmd && written.is_some()) {
            let next_matches = lines.get(idx + 1).is_some_and(|l| {
                let t = trim_ascii(l);
                if exact_cmd {
                    t == cmd_prefix.as_bytes()
                } else {
                    command_value(t, cmd_prefix).is_some_and(|n| written.is_none_or(|v| v == n))
                }
            });
            edited |= !next_matches;
            idx += if next_matches { 2 } else { 1 };
            continue;
        }
        kept.push(lines[idx].to_vec());
        idx += 1;
    }
    while kept.last().is_some_and(|l| trim_ascii(l).is_empty()) {
        kept.pop();
    }
    if let Some(cmd) = new_cmd {
        kept.push(match command_value(cmd.as_bytes(), cmd_prefix) {
            Some(n) => format!("{mark} {n}").into_bytes(),
            None => mark.as_bytes().to_vec(),
        });
        kept.push(cmd.into_bytes());
    }
    (join_byte_lines(&kept, eol), edited)
}

fn update_autoexec(
    game_dir: &Path,
    skip_if_missing: bool,
    transform: impl FnOnce(&[u8]) -> Vec<u8>,
) -> Result<bool, String> {
    let file = game_dir.join("cfg").join("autoexec.cfg");
    let raw = match std::fs::read(&file) {
        Ok(b) => b,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            if skip_if_missing {
                return Ok(false);
            }
            Vec::new()
        }
        Err(e) => return Err(format!("{}: {e}", file.display())),
    };
    let next = transform(&raw);
    if next == raw {
        return Ok(false);
    }
    if let Some(parent) = file.parent() {
        std::fs::create_dir_all(parent).map_err(|e| format!("{}: {e}", parent.display()))?;
    }
    crate::config::atomic_write(&file, &next)?;
    Ok(true)
}

/// `text` with our block in it when `on`, without it otherwise.
/// Preserves a user-authored `r_draw_selected_ring 1` that does not carry our marker.
#[cfg(test)]
pub fn with_ring(text: &str, on: bool) -> String {
    String::from_utf8_lossy(&with_ring_bytes(text.as_bytes(), on)).into_owned()
}

/// `text` with our weather line set to `weather`, or without it for None.
#[cfg(test)]
pub fn with_weather(text: &str, weather: Option<u32>) -> String {
    let cmd = weather.map(|w| format!("cl_weather {w}"));
    String::from_utf8_lossy(
        &with_marked_bytes(text.as_bytes(), WEATHER_MARK, "cl_weather", false, cmd).0,
    )
    .into_owned()
}

#[cfg(test)]
pub fn with_river(text: &str, river: Option<u32>) -> String {
    let cmd = river.map(|r| format!("dota_river_type {r}"));
    String::from_utf8_lossy(
        &with_marked_bytes(text.as_bytes(), RIVER_MARK, "dota_river_type", false, cmd).0,
    )
    .into_owned()
}

/// `text` with our model-combine line when `on`, without it otherwise.
#[cfg(test)]
pub fn with_combine(text: &str, on: bool) -> String {
    let cmd = on.then(|| COMBINE_LINE.to_string());
    String::from_utf8_lossy(
        &with_marked_bytes(text.as_bytes(), COMBINE_MARK, COMBINE_LINE, true, cmd).0,
    )
    .into_owned()
}

/// Updates the launcher directives in a single atomic read-modify-write.
/// Returns whether the file changed and whether a user edit was preserved.
pub fn apply_all(
    game_dir: &Path,
    ring: bool,
    weather: Option<u32>,
    river: Option<u32>,
    combine_off: bool,
) -> Result<(bool, bool), String> {
    let skip_if_missing = !ring && weather.is_none() && river.is_none() && !combine_off;
    let mut edited = false;
    let changed = update_autoexec(game_dir, skip_if_missing, |raw| {
        let b = with_ring_bytes(raw, ring);
        // Drop marker lines written by older builds (the game only runs the
        // commands, but we do not want their old signatures left in the file).
        let (b, legacy_w) = with_marked_bytes(&b, LEGACY_WEATHER_MARK, "cl_weather", false, None);
        let (b, legacy_r) =
            with_marked_bytes(&b, LEGACY_RIVER_MARK, "dota_river_type", false, None);
        let (b, legacy_c) = with_marked_bytes(&b, LEGACY_COMBINE_MARK, COMBINE_LINE, true, None);
        let (b, weather_edit) = with_marked_bytes(
            &b,
            WEATHER_MARK,
            "cl_weather",
            false,
            weather.map(|w| format!("cl_weather {w}")),
        );
        let (b, river_edit) = with_marked_bytes(
            &b,
            RIVER_MARK,
            "dota_river_type",
            false,
            river.map(|r| format!("dota_river_type {r}")),
        );
        let (b, combine_edit) = with_marked_bytes(
            &b,
            COMBINE_MARK,
            COMBINE_LINE,
            true,
            combine_off.then(|| COMBINE_LINE.to_string()),
        );
        edited = legacy_w || legacy_r || legacy_c || weather_edit || river_edit || combine_edit;
        b
    })?;
    Ok((changed, edited))
}

pub fn apply_checked(
    game_dir: &Path,
    ring: bool,
    weather: Option<u32>,
    river: Option<u32>,
    combine_off: bool,
) -> Result<(), String> {
    let (_, edited) = apply_all(game_dir, ring, weather, river, combine_off)?;
    if edited {
        return Err(crate::tr!(
            "В autoexec.cfg сохранены изменённые вручную команды. Проверьте их перед запуском.",
            "Manually edited commands were preserved in autoexec.cfg. Review them before launching."
        )
        .into());
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn combine_preserves_crlf_and_lf() {
        let crlf = "rate 80000\r\n";
        let added = with_combine(crlf, true);
        assert_eq!(
            added,
            format!("rate 80000\r\n{COMBINE_MARK}\r\n{COMBINE_LINE}\r\n")
        );
        assert_eq!(with_combine(&added, false), crlf);

        let lf = "rate 80000\n";
        let added_lf = with_combine(lf, true);
        assert_eq!(
            added_lf,
            format!("rate 80000\n{COMBINE_MARK}\n{COMBINE_LINE}\n")
        );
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

    #[test]
    fn legacy_launcher_markers_are_dropped_on_update() {
        let old = "rate 80000\n// Dota Skins Launcher - weather\ncl_weather 3\n// Dota Skins Launcher - river\ndota_river_type 2\n// Dota Skins Launcher - model combine\ndota_combine_models 0\n";
        let out = String::from_utf8(
            with_marked_bytes(
                &with_marked_bytes(
                    &with_marked_bytes(
                        old.as_bytes(),
                        LEGACY_WEATHER_MARK,
                        "cl_weather",
                        false,
                        None,
                    )
                    .0,
                    LEGACY_RIVER_MARK,
                    "dota_river_type",
                    false,
                    None,
                )
                .0,
                LEGACY_COMBINE_MARK,
                COMBINE_LINE,
                true,
                None,
            )
            .0,
        )
        .unwrap();
        assert!(!out.contains("Dota Skins Launcher"));
        assert_eq!(out, "rate 80000\n");
    }

    #[test]
    fn preserve_user_edits_after_new_and_legacy_markers() {
        let old = format!("{WEATHER_MARK}\ncl_weather 1; exec my_settings\n");
        assert_eq!(with_weather(&old, None), "cl_weather 1; exec my_settings\n");
        let plain = format!("{RIVER_MARK}\ndota_river_type 4\n");
        assert_eq!(with_river(&plain, None), "");
        let edited = with_river("", Some(1)).replace("dota_river_type 1", "dota_river_type 4");
        let (text, conflict) = with_marked_bytes(
            edited.as_bytes(),
            RIVER_MARK,
            "dota_river_type",
            false,
            None,
        );
        assert!(conflict);
        assert_eq!(text, b"dota_river_type 4\n");
        let extra = format!("{RIVER_MARK}\ndota_river_type_extra 7\n");
        assert_eq!(with_river(&extra, None), "dota_river_type_extra 7\n");
    }

    #[test]
    fn preserves_user_ring_and_non_utf8_bytes() {
        let user = "r_draw_selected_ring 1\nfps_max 144\n";
        // Turning launcher ring off must not delete the user's unmarked line.
        assert_eq!(with_ring(user, false), user);
        // Turning launcher ring on must not duplicate it.
        assert_eq!(with_ring(user, true), user);

        // Non-UTF-8 bytes (e.g. CP1251 comment) survive byte-level edits verbatim.
        let cp1251 = b"// \xCF\xF0\xE8\xE2\xE5\xF2\nfps_max 144\n";
        let (added, _) = with_marked_bytes(
            cp1251,
            WEATHER_MARK,
            "cl_weather",
            false,
            Some("cl_weather 2".into()),
        );
        assert!(added.starts_with(b"// \xCF\xF0\xE8\xE2\xE5\xF2\n"));
        let (stripped, _) = with_marked_bytes(&added, WEATHER_MARK, "cl_weather", false, None);
        assert_eq!(stripped, cp1251);
    }

    #[test]
    fn non_not_found_read_error_does_not_overwrite_and_creates_cfg_dir() {
        let base = std::env::temp_dir().join(format!(
            "dsl_autoexec_test_{}_{}",
            std::process::id(),
            crate::win::tick_count_ms()
        ));
        let _ = std::fs::remove_dir_all(&base);

        // Missing cfg/ directory should be created automatically when enabling an option.
        let fresh = base.join("fresh");
        assert_eq!(
            apply_all(&fresh, true, None, None, false),
            Ok((true, false))
        );
        assert!(fresh.join("cfg").join("autoexec.cfg").is_file());

        // When autoexec.cfg cannot be read (e.g. directory / PermissionDenied), do not overwrite.
        let blocked = base.join("blocked");
        let dir_as_file = blocked.join("cfg").join("autoexec.cfg");
        std::fs::create_dir_all(&dir_as_file).unwrap();
        let res = apply_all(&blocked, true, None, None, false);
        assert!(
            res.is_err(),
            "expected read error when autoexec.cfg is unreadable"
        );
        assert!(dir_as_file.is_dir(), "must not replace unreadable target");

        let _ = std::fs::remove_dir_all(&base);
    }
}
