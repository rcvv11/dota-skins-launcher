//! Makes the game actually load the override folder.
//!
//! Dota 2 reads only what `game/dota/gameinfo.gi` lists in `SearchPaths`
//! (paths are relative to `<Dota 2 beta>\game`). This module adds a
//! `Game <folder>/` line to `SearchPaths` right before the main `Game dota`
//! line, so override files win over the game's own content, and re-installs
//! the line whenever it disappears — Steam rewrites gameinfo.gi on updates.

use std::path::{Path, PathBuf};

/// `<Dota 2 beta>` root derived from the dota2.exe path
/// (`<root>/game/bin/win64/dota2.exe`).
pub fn game_root(dota_exe: &str) -> Option<PathBuf> {
    Path::new(dota_exe).ancestors().nth(4).map(|p| p.to_path_buf())
}

/// Default override folder: `<Dota 2 beta>\game\dota_skins`.
pub fn default_mod_dir(dota_exe: &str) -> Option<PathBuf> {
    game_root(dota_exe).map(|root| root.join("game").join("dota_skins"))
}

fn gameinfo_path(dota_exe: &str) -> Result<PathBuf, String> {
    game_root(dota_exe)
        .map(|root| root.join("game").join("dota").join("gameinfo.gi"))
        .ok_or_else(|| crate::trf!("не удалось определить папку Dota по пути {dota_exe}", "could not determine the Dota folder from the path {dota_exe}"))
}

/// Strips Windows `\\?\` verbatim path prefix when present.
fn strip_verbatim(path: &Path) -> PathBuf {
    let s = path.to_string_lossy();
    if let Some(rest) = s.strip_prefix(r"\\?\UNC\") {
        PathBuf::from(format!(r"\\{rest}"))
    } else if let Some(rest) = s.strip_prefix(r"\\?\") {
        PathBuf::from(rest)
    } else {
        path.to_path_buf()
    }
}

/// Lexically resolves `.` and `..` components without touching the filesystem.
/// Returns `None` if `..` would escape above the path's root/prefix.
fn lexical_normalize(path: &Path) -> Option<PathBuf> {
    use std::path::Component;
    let mut out = PathBuf::new();
    let mut normal_depth = 0usize;
    for comp in path.components() {
        match comp {
            Component::Prefix(_) | Component::RootDir => out.push(comp.as_os_str()),
            Component::CurDir => {}
            Component::ParentDir => {
                if normal_depth == 0 {
                    return None;
                }
                out.pop();
                normal_depth -= 1;
            }
            Component::Normal(p) => {
                out.push(p);
                normal_depth += 1;
            }
        }
    }
    Some(out)
}

/// Canonicalizes `path` if it exists, or canonicalizes its nearest existing ancestor
/// and re-attaches the remaining non-existent components, stripping any `\\?\` prefix.
/// Resolves `.` and `..` lexically first so `..` components are never silently dropped.
fn normalize_path(path: &Path) -> Option<PathBuf> {
    let clean = lexical_normalize(&strip_verbatim(path))?;
    if let Ok(canon) = clean.canonicalize() {
        return Some(strip_verbatim(&canon));
    }
    let mut tail = Vec::new();
    let mut cur: &Path = &clean;
    while let Some(parent) = cur.parent() {
        if let Some(name) = cur.file_name() {
            tail.push(name.to_os_string());
        }
        if std::fs::symlink_metadata(cur).is_ok_and(|m| m.file_type().is_symlink()) {
            return None;
        }
        if parent.exists() {
            let mut base = parent
                .canonicalize()
                .map(|c| strip_verbatim(&c))
                .unwrap_or_else(|_| strip_verbatim(parent));
            for part in tail.into_iter().rev() {
                base.push(part);
            }
            return Some(base);
        }
        cur = parent;
    }
    Some(clean)
}

/// Relative path of `mod_dir` inside `game/`, normalized with `/` (e.g. `"dota_skins"` or `"mods/dota_skins"`).
fn rel_folder(dota_exe: &str, mod_dir: &Path) -> Result<String, String> {
    use std::path::Component;
    let game = game_root(dota_exe)
        .map(|root| root.join("game"))
        .ok_or_else(|| crate::trf!("не удалось определить папку Dota по пути {dota_exe}", "could not determine the Dota folder from the path {dota_exe}"))?;

    let err_outside = || {
        crate::trf!(
            "папка оверрайдов {} не внутри {}, игра её не увидит. Укажите папку внутри game\\ (например game\\dota_skins)",
            "overrides folder {} is not inside {}, the game will not see it. Pick a folder inside game\\ (game\\dota_skins, say)",
            mod_dir.display(),
            game.display()
        )
    };

    // Canonicalize (or resolve nearest existing ancestor) first so symlinks/junctions
    // inside `game/` cannot bypass the containment check via a matching lexical prefix.
    let game_c = normalize_path(&game).ok_or_else(err_outside)?;
    let mod_c = normalize_path(mod_dir).ok_or_else(err_outside)?;
    let rel = mod_c.strip_prefix(&game_c).map_err(|_| err_outside())?;

    let mut parts = Vec::new();
    for c in rel.components() {
        match c {
            Component::Normal(seg) => {
                let Some(s) = seg.to_str() else {
                    return Err(crate::tr!(
                        "путь папки оверрайдов содержит недопустимые символы",
                        "the overrides folder path contains invalid characters"
                    )
                    .into());
                };
                if s.is_empty()
                    || s.chars()
                        .any(|ch| ch.is_whitespace() || ch.is_control() || matches!(ch, '/' | '\\' | '"' | '{' | '}'))
                {
                    return Err(crate::tr!(
                        "имя папки оверрайдов не должно содержать пробелы, кавычки, скобки или управляющие символы",
                        "the overrides folder name must not contain whitespace, quotes, braces, or control characters"
                    )
                    .into());
                }
                parts.push(s.to_string());
            }
            _ => return Err(err_outside()),
        }
    }
    if parts.is_empty() {
        return Err(crate::tr!("папка оверрайдов совпадает с game\\, так нельзя", "the overrides folder is game\\ itself, that is not allowed").into());
    }
    Ok(parts.join("/"))
}

/// Normalizes a gameinfo line for comparison: strips `//` comments, collapses whitespace, lowercases.
fn norm(line: &str) -> String {
    line.split("//")
        .next()
        .unwrap_or("")
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
        .to_lowercase()
}

fn line_matches_folder(line: &str, folder: &str) -> bool {
    let folder = folder.trim_end_matches('/').to_lowercase();
    norm(line)
        .strip_prefix("game ")
        .is_some_and(|rest| rest.trim().trim_end_matches('/') == folder)
}

/// Whether `SearchPaths` already contains our entry (`Game <folder>` with or
/// without the trailing slash).
fn contains_entry(text: &str, folder: &str) -> bool {
    let mut inside = false;
    for line in text.lines() {
        let n = norm(line);
        if !inside {
            if n == "searchpaths" || n.starts_with("searchpaths ") {
                inside = true;
            }
            continue;
        }
        if n == "}" {
            break;
        }
        if line_matches_folder(line, folder) {
            return true;
        }
    }
    false
}

/// Inserts the entry right before the `Game dota` line inside `SearchPaths`.
/// Language paths stay ahead (gameinfo says they must be mounted first).
fn insert_entry(text: &str, entry: &str) -> Result<String, String> {
    let mut lines: Vec<&str> = text.lines().collect();
    let searchpaths = lines
        .iter()
        .position(|l| norm(l) == "searchpaths")
        .ok_or(crate::tr!("в gameinfo.gi нет строки SearchPaths", "gameinfo.gi has no SearchPaths line"))?;
    let opening = lines[searchpaths..]
        .iter()
        .position(|l| norm(l) == "{")
        .ok_or(crate::tr!("в gameinfo.gi нет { после SearchPaths", "gameinfo.gi has no { after SearchPaths"))?
        + searchpaths;
    let game_dota = lines[opening + 1..]
        .iter()
        .position(|l| {
            let n = norm(l);
            n == "game dota" || n == "game dota/"
        })
        .map(|i| i + opening + 1)
        .ok_or(crate::tr!("в gameinfo.gi не нашлась строка \"Game dota\" — проверьте файл вручную", "no \"Game dota\" line found in gameinfo.gi, check the file by hand"))?;
    lines.insert(game_dota, entry);
    Ok(join_like(text, &lines))
}

/// `lines` joined with the line ending `text` uses (Valve ships gameinfo.gi
/// with CRLF; rewriting it with LF made the file differ from the original in
/// every line, not just ours).
fn join_like(text: &str, lines: &[&str]) -> String {
    let eol = if text.contains("\r\n") { "\r\n" } else { "\n" };
    let mut out = lines.join(eol);
    if text.ends_with('\n') {
        out.push_str(eol);
    }
    out
}

/// Adds the entry if missing. Idempotent; keeps a one-time backup next to the
/// file. Returns a short human message.
pub fn ensure(dota_exe: &str, mod_dir: &Path) -> Result<String, String> {
    let path = gameinfo_path(dota_exe)?;
    let text = std::fs::read_to_string(&path)
        .map_err(|e| crate::trf!("не удалось прочитать {}: {e}", "could not read {}: {e}", path.display()))?;
    let folder = rel_folder(dota_exe, mod_dir)?;
    let entry = format!("Game\t\t\t\t{folder}/");
    if contains_entry(&text, &folder) {
        return Ok(crate::tr!("папка оверрайдов уже смонтирована в gameinfo.gi", "the overrides folder is already mounted in gameinfo.gi").into());
    }
    let backup = path.with_extension("gi.launcher-backup");
    if !backup.is_file() {
        std::fs::copy(&path, &backup)
            .map_err(|e| crate::trf!("не удалось сделать резервную копию {}: {e}", "could not back up {}: {e}", backup.display()))?;
    }
    let updated = insert_entry(&text, &entry)?;
    crate::config::atomic_write(&path, updated.as_bytes())
        .map_err(|e| crate::trf!("не удалось записать {}: {e}", "could not write {}: {e}", path.display()))?;
    Ok(crate::trf!("добавлена строка \"{entry}\" в {}", "added the line \"{entry}\" to {}", path.display()))
}

/// Removes the entry (used when the user uninstalls or changes the folder).
pub fn remove(dota_exe: &str, mod_dir: &Path) -> Result<(), String> {
    let path = gameinfo_path(dota_exe)?;
    let text = std::fs::read_to_string(&path)
        .map_err(|e| crate::trf!("не удалось прочитать {}: {e}", "could not read {}: {e}", path.display()))?;
    let folder = rel_folder(dota_exe, mod_dir)?;
    if !contains_entry(&text, &folder) {
        return Ok(());
    }
    let filtered: Vec<&str> = text.lines().filter(|l| !line_matches_folder(l, &folder)).collect();
    let out = join_like(&text, &filtered);
    // Put Valve's own bytes back when nothing but our line differs from the
    // backup taken before the first mount (it also keeps the original CRLF).
    let backup = path.with_extension("gi.launcher-backup");
    let restored = std::fs::read(&backup)
        .ok()
        .filter(|b| String::from_utf8_lossy(b).lines().eq(out.lines()));
    let bytes = restored.unwrap_or_else(|| out.into_bytes());
    crate::config::atomic_write(&path, &bytes)
        .map_err(|e| crate::trf!("не удалось записать {}: {e}", "could not write {}: {e}", path.display()))
}

/// Old builds wrote overrides to `<root>\dota_skins`, which the game never
/// mounts. Move such an install into `<root>\game\dota_skins` when the target
/// is free and the source folder belongs to the launcher (or is empty).
pub fn migrate_legacy_dir(dota_exe: &str, new_mod_dir: &Path) -> Option<String> {
    let root = game_root(dota_exe)?;
    let old = root.join("dota_skins");
    if !old.is_dir() || old == new_mod_dir {
        return None;
    }
    if std::fs::read_dir(new_mod_dir).is_ok() {
        return None; // never overwrite an existing installation
    }
    let ours = old.join("installed.txt").is_file();
    let empty = std::fs::read_dir(&old)
        .map(|mut d| d.next().is_none())
        .unwrap_or(false);
    if !ours && !empty {
        return None;
    }
    let parent = new_mod_dir.parent()?;
    std::fs::create_dir_all(parent).ok()?;
    std::fs::rename(&old, new_mod_dir).ok()?;
    Some(crate::trf!("перенесены оверрайды: {} → {}", "moved the overrides: {} → {}",
        old.display(),
        new_mod_dir.display()
    ))
}

#[cfg(test)]
mod tests {
    use super::{contains_entry, insert_entry, line_matches_folder, rel_folder};

    #[test]
    fn nested_mod_dir_is_matched_and_not_duplicated() {
        let base = "\"GameInfo\"\n{\n\tFileSystem\n\t{\n\t\tSearchPaths\n\t\t{\n\t\t\tGame\t\t\t\tdota\n\t\t}\n\t}\n}\n";
        let entry = "Game\t\t\t\tmods/dota_skins/";
        assert!(!contains_entry(base, "mods/dota_skins"));
        let mounted = insert_entry(base, entry).unwrap();
        assert!(contains_entry(&mounted, "mods/dota_skins"));
        assert!(!contains_entry(&mounted, "dota_skins"));
        // Comments and trailing slashes must be handled consistently.
        assert!(!contains_entry("\"GameInfo\"\n{\n\tSearchPaths\n\t{\n\t\t// Game mods/dota_skins/\n\t\tGame dota\n\t}\n}\n", "mods/dota_skins"));
        assert!(line_matches_folder("\tGame\tmods/dota_skins // comment", "mods/dota_skins"));
        assert!(line_matches_folder("\tGame\tmods/dota_skins/", "mods/dota_skins"));
    }

    #[test]
    fn rel_folder_handles_nonexistent_mod_dir_and_windows_case_mismatch() {
        let root = std::env::temp_dir().join(format!(
            "dsl_mount_test_{}_{}",
            std::process::id(),
            crate::win::tick_count_ms()
        ));
        let _ = std::fs::remove_dir_all(&root);
        let game = root.join("game");
        std::fs::create_dir_all(game.join("bin").join("win64")).unwrap();
        let exe = game.join("bin").join("win64").join("dota2.exe");

        // Non-existent nested mod_dir whose prefix has different ASCII casing on Windows.
        let lower_game = std::path::PathBuf::from(game.to_string_lossy().to_ascii_lowercase());
        let missing_mod = lower_game.join("mods").join("dota_skins");
        assert_eq!(
            rel_folder(&exe.to_string_lossy(), &missing_mod).as_deref(),
            Ok("mods/dota_skins")
        );

        // Outside game/ (directly or via `..` traversal) must be rejected.
        assert!(rel_folder(&exe.to_string_lossy(), &root.join("outside")).is_err());
        assert!(rel_folder(&exe.to_string_lossy(), &game.join("a").join("..").join("..").join("outside")).is_err());
        assert!(rel_folder(&exe.to_string_lossy(), &lower_game.join("a").join("..").join("..").join("outside")).is_err());
        assert!(rel_folder(&exe.to_string_lossy(), &game.join("a").join("..")).is_err());
        // Internal `..` staying inside game/ resolves cleanly to a normal relative path.
        assert_eq!(
            rel_folder(&exe.to_string_lossy(), &game.join("sub").join("..").join("dota_skins")).as_deref(),
            Ok("dota_skins")
        );
        // Whitespace and KV syntax characters must be rejected so gameinfo.gi cannot break.
        assert!(rel_folder(&exe.to_string_lossy(), &game.join("my mods")).is_err());
        assert!(rel_folder(&exe.to_string_lossy(), &game.join("bad{dir}")).is_err());
        assert!(rel_folder(&exe.to_string_lossy(), &game.join("bad\"dir")).is_err());
        assert!(rel_folder(&exe.to_string_lossy(), &game.join("bad\ndir")).is_err());

        // If symlink creation is permitted, a link inside game/ pointing outside must be rejected.
        let outside = root.join("outside_target");
        std::fs::create_dir_all(&outside).unwrap();
        let link = game.join("escaped_link");
        if std::os::windows::fs::symlink_dir(&outside, &link).is_ok() {
            assert!(rel_folder(&exe.to_string_lossy(), &link).is_err());
            assert!(rel_folder(&exe.to_string_lossy(), &link.join("nested")).is_err());
            let _ = std::fs::remove_dir(&link);
        }

        let _ = std::fs::remove_dir_all(&root);
    }
}
