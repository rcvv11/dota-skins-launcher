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
    Path::new(dota_exe)
        .ancestors()
        .nth(4)
        .map(|p| p.to_path_buf())
}

/// Default override folder: `<Dota 2 beta>\game\dota_skins`.
pub fn default_mod_dir(dota_exe: &str) -> Option<PathBuf> {
    game_root(dota_exe).map(|root| root.join("game").join("dota_skins"))
}

fn gameinfo_path(dota_exe: &str) -> Result<PathBuf, String> {
    game_root(dota_exe)
        .map(|root| root.join("game").join("dota").join("gameinfo.gi"))
        .ok_or_else(|| {
            crate::trf!(
                "не удалось определить папку Dota по пути {dota_exe}",
                "could not determine the Dota folder from the path {dota_exe}"
            )
        })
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
    use std::os::windows::fs::MetadataExt;
    const FILE_ATTRIBUTE_REPARSE_POINT: u32 = 0x0400;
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
        if std::fs::symlink_metadata(cur).is_ok_and(|m| {
            m.file_type().is_symlink() || (m.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT) != 0
        }) {
            return None;
        }
        if parent.exists() {
            let mut base = strip_verbatim(&parent.canonicalize().ok()?);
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
        .ok_or_else(|| {
            crate::trf!(
                "не удалось определить папку Dota по пути {dota_exe}",
                "could not determine the Dota folder from the path {dota_exe}"
            )
        })?;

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
                    || s.chars().any(|ch| {
                        ch.is_whitespace()
                            || ch.is_control()
                            || matches!(ch, '/' | '\\' | '"' | '{' | '}')
                    })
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
        return Err(crate::tr!(
            "папка оверрайдов совпадает с game\\, так нельзя",
            "the overrides folder is game\\ itself, that is not allowed"
        )
        .into());
    }
    if reserved_root(&parts[0]) {
        return Err(crate::tr!(
            "Выберите отдельную папку оверрайдов вне системных папок игры.",
            "Choose a separate overrides folder outside the game's own directories."
        )
        .into());
    }
    Ok(parts.join("/"))
}

fn reserved_root(name: &str) -> bool {
    matches!(
        name.to_ascii_lowercase().as_str(),
        "dota" | "core" | "bin" | "platform" | "dota_local_pack" | "dota_skins_schema"
    )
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

const MARKER: &str = "dota-skins-launcher:overrides";

/// Never search past the closing brace for a path to edit.
fn search_paths(text: &str) -> Option<std::ops::Range<usize>> {
    let mut lines = text.lines().enumerate();
    let (header, line) =
        lines.find(|(_, s)| matches!(norm(s).as_str(), "searchpaths" | "searchpaths {"))?;
    let opening = if norm(line) == "searchpaths {" {
        header
    } else {
        let (i, line) = lines.find(|(_, s)| !norm(s).is_empty())?;
        if norm(line) != "{" {
            return None;
        }
        i
    };
    let (end, _) = lines.find(|(_, s)| norm(s) == "}")?;
    Some(opening + 1..end)
}

fn contains_entry(text: &str, folder: &str) -> bool {
    search_paths(text).is_some_and(|range| {
        text.lines()
            .skip(range.start)
            .take(range.len())
            .any(|l| line_matches_folder(l, folder))
    })
}

fn is_override_entry(line: &str) -> bool {
    let Some((entry, comment)) = line.split_once("//") else {
        return false;
    };
    if comment.trim() != MARKER {
        return false;
    }
    let mut fields = entry.split_whitespace();
    let (Some(kind), Some(path), None) = (fields.next(), fields.next(), fields.next()) else {
        return false;
    };
    kind.eq_ignore_ascii_case("Game")
        && path.ends_with('/')
        && path
            .split('/')
            .next()
            .is_some_and(|root| !reserved_root(root))
        && crate::apply::sanitize_rel_path(path).is_ok()
}

/// Recognizes unmarked `Game\t\t\t\t<folder>/` lines written before `MARKER` was introduced.
/// Preserves hand-edited lines (different indentation/spacing or user comments) and reserved roots.
fn is_legacy_override_entry(line: &str, legacy_folders: &[&str]) -> bool {
    if legacy_folders.is_empty() {
        return false;
    }
    let Some(rest) = line
        .trim_end_matches(['\r', '\n'])
        .strip_prefix("Game\t\t\t\t")
    else {
        return false;
    };
    let Some(folder) = rest.strip_suffix('/') else {
        return false;
    };
    legacy_folders
        .iter()
        .any(|f| !reserved_root(f) && folder.eq_ignore_ascii_case(f))
}

/// Reconcile the entire marked set (plus known unmarked legacy folders) even when a
/// previous job changed the mount after the UI took its snapshot.
fn without_override_entries(text: &str, legacy_folders: &[&str]) -> Result<String, String> {
    let range = search_paths(text).ok_or(crate::tr!(
        "Не найден блок SearchPaths",
        "Missing SearchPaths block"
    ))?;
    Ok(text
        .split_inclusive('\n')
        .enumerate()
        .filter_map(|(i, line)| {
            let ours = range.contains(&i)
                && (is_override_entry(line) || is_legacy_override_entry(line, legacy_folders));
            (!ours).then_some(line)
        })
        .collect())
}

/// Inserts the entry right before the `Game dota` line inside `SearchPaths`.
/// Language paths stay ahead (gameinfo says they must be mounted first).
fn insert_entry(text: &str, entry: &str) -> Result<String, String> {
    let lines: Vec<&str> = text.split_inclusive('\n').collect();
    let range = search_paths(text).ok_or(crate::tr!(
        "Не найден блок SearchPaths",
        "Missing SearchPaths block"
    ))?;
    let game_dota = lines[range.clone()]
        .iter()
        .position(|l| line_matches_folder(l, "dota"))
        .map(|i| i + range.start)
        .ok_or(crate::tr!(
            "в gameinfo.gi не нашлась строка \"Game dota\" — проверьте файл вручную",
            "no \"Game dota\" line found in gameinfo.gi, check the file by hand"
        ))?;
    let eol = if lines[game_dota].ends_with("\r\n") {
        "\r\n"
    } else {
        "\n"
    };
    let mut updated = text.to_owned();
    let offset = lines[..game_dota].iter().map(|line| line.len()).sum();
    updated.insert_str(offset, &format!("{entry}{eol}"));
    Ok(updated)
}

/// Adds the entry if missing. Idempotent; keeps a one-time backup next to the
/// file. Returns a short human message.
pub fn ensure(dota_exe: &str, mod_dir: &Path) -> Result<String, String> {
    remount(dota_exe, None, mod_dir)
}

/// Returns `true` when `mod_dir` is a valid launcher override folder inside `game/`.
pub fn is_valid_mod_dir(dota_exe: &str, mod_dir: &Path) -> bool {
    rel_folder(dota_exe, mod_dir).is_ok()
}

/// Returns `true` when `mod_dir` is currently mounted inside `game/dota/gameinfo.gi`.
pub fn is_mounted(dota_exe: &str, mod_dir: &Path) -> bool {
    let Ok(path) = gameinfo_path(dota_exe) else {
        return false;
    };
    let Ok(folder) = rel_folder(dota_exe, mod_dir) else {
        return false;
    };
    let Ok(text) = std::fs::read_to_string(path) else {
        return false;
    };
    contains_entry(&text, &folder)
}

pub fn remount(dota_exe: &str, old: Option<&Path>, mod_dir: &Path) -> Result<String, String> {
    remount_with(dota_exe, old, mod_dir, || Ok(()))
}

/// The selected folder may be empty when Dota is not configured.
pub fn recover(dota_exe: &str, mod_dir: &Path) -> Result<(), String> {
    if dota_exe.is_empty() || mod_dir.file_name().is_none() {
        return Ok(());
    }
    rel_folder(dota_exe, mod_dir)?;
    crate::apply::recover(mod_dir)
}

/// The UI will normally ensure the configured mount on every startup. When
/// interrupted just after the directory swap, finish the paired schema edit
/// first and retain the previous directory until both edits have succeeded.
pub(crate) fn recover_startup(cfg: &crate::config::Config) -> Result<(), String> {
    let dir = crate::config::resolve_mod_dir(cfg);
    let exe = &cfg.dota_path;
    if cfg.memory_swap
        || cfg.file_mount != crate::config::FileMountMode::GameInfo
        || exe.is_empty()
        || dir.file_name().is_none()
    {
        // Only recover an orphaned stage/backup when `dir` actually resides inside `game/`;
        // a stale external `mod_dir` from another drive must not break Memory or LanguageFolder mode.
        if !exe.is_empty() && dir.file_name().is_some() && rel_folder(exe, &dir).is_ok() {
            return crate::apply::recover(&dir);
        }
        return Ok(());
    }
    rel_folder(exe, &dir)?;
    crate::apply::recover_with(&dir, || {
        let edit = read_edit(exe, None, &dir)?;
        let schema = crate::schema_mount::prepare_removal(exe)?;
        edit.commit_with(|| schema.detach())?;
        schema.cleanup()
    })
}

/// The old mount might have been unmarked, absent or different from the UI's
/// last snapshot. Keep the exact original bytes until persistence succeeds.
pub fn remount_with(
    dota_exe: &str,
    old: Option<&Path>,
    mod_dir: &Path,
    save: impl FnOnce() -> Result<(), String>,
) -> Result<String, String> {
    prepare(dota_exe, old, mod_dir)?
        .commit_with(save)
        .map(|(message, ())| message)
}

pub(crate) struct MountEdit {
    path: PathBuf,
    text: String,
    updated: String,
    entry: String,
}

pub(crate) fn prepare(
    dota_exe: &str,
    old: Option<&Path>,
    mod_dir: &Path,
) -> Result<MountEdit, String> {
    recover(dota_exe, mod_dir)?;
    read_edit(dota_exe, old, mod_dir)
}

fn read_edit(dota_exe: &str, old: Option<&Path>, mod_dir: &Path) -> Result<MountEdit, String> {
    let path = gameinfo_path(dota_exe)?;
    let text = std::fs::read_to_string(&path).map_err(|e| {
        crate::trf!(
            "не удалось прочитать {}: {e}",
            "could not read {}: {e}",
            path.display()
        )
    })?;
    let folder = rel_folder(dota_exe, mod_dir)?;
    crate::apply::check_mod_ownership(mod_dir)?;
    let entry = format!("Game\t\t\t\t{folder}/ // {MARKER}");
    let old_folder = old.map(|p| rel_folder(dota_exe, p)).transpose()?;
    let mut legacy = vec![folder.as_str()];
    if let Some(prev) = old_folder.as_deref() {
        legacy.push(prev);
    }
    let mut updated = without_override_entries(&text, &legacy)?;
    if !contains_entry(&updated, &folder) {
        updated = insert_entry(&updated, &entry)?;
    }
    Ok(MountEdit {
        path,
        text,
        updated,
        entry,
    })
}

impl MountEdit {
    fn check(&self, expected: &str) -> Result<(), String> {
        let path = &self.path;
        if std::fs::read(path).map_err(|e| format!("{}: {e}", path.display()))?
            != expected.as_bytes()
        {
            return Err(crate::trf!(
                "{} изменён извне. Файл сохранён без перезаписи.",
                "{} changed externally. The file was left intact.",
                path.display()
            ));
        }
        Ok(())
    }

    pub(crate) fn commit_with<T>(
        self,
        publish: impl FnOnce() -> Result<T, String>,
    ) -> Result<(String, T), String> {
        use std::io::Write;
        let path = &self.path;
        self.check(&self.text)?;
        if self.updated == self.text {
            return Ok((
                crate::tr!(
                    "папка оверрайдов уже смонтирована в gameinfo.gi",
                    "the overrides folder is already mounted in gameinfo.gi"
                )
                .into(),
                publish()?,
            ));
        }
        let backup = path.with_extension("gi.launcher-backup");
        if crate::apply::plain_metadata(&backup)?.is_none() {
            let mut file = std::fs::File::create_new(&backup)
                .map_err(|e| format!("{}: {e}", backup.display()))?;
            if let Err(e) = file
                .write_all(self.text.as_bytes())
                .and_then(|_| file.sync_all())
            {
                drop(file);
                let _ = std::fs::remove_file(&backup);
                return Err(format!("{}: {e}", backup.display()));
            }
        } else if !backup.is_file() {
            return Err(format!("{}: expected a file", backup.display()));
        }
        let write = |text: &str| {
            crate::config::atomic_write(path, text.as_bytes())
                .map_err(|e| format!("{}: {e}", path.display()))
        };
        write(&self.updated)?;
        let result = publish().map_err(|err| {
            match self.check(&self.updated).and_then(|_| write(&self.text)) {
                Ok(()) => err,
                Err(rollback) => crate::trf!(
                    "{err}. Не удалось восстановить монтирование: {rollback}",
                    "{err}. Mount rollback failed: {rollback}"
                ),
            }
        })?;
        let entry = self.entry;
        Ok((
            crate::trf!(
                "добавлена строка \"{entry}\" в {}",
                "added the line \"{entry}\" to {}",
                path.display()
            ),
            result,
        ))
    }
}

/// Removes the entry (used when the user uninstalls or changes the folder).
pub fn remove(dota_exe: &str, mod_dir: &Path) -> Result<(), String> {
    let path = gameinfo_path(dota_exe)?;
    let text = std::fs::read_to_string(&path).map_err(|e| {
        crate::trf!(
            "не удалось прочитать {}: {e}",
            "could not read {}: {e}",
            path.display()
        )
    })?;
    let folder = rel_folder(dota_exe, mod_dir)?;
    let out = without_override_entries(&text, &[folder.as_str()])?;
    if out == text {
        return Ok(());
    }
    crate::config::atomic_write(&path, out.as_bytes()).map_err(|e| {
        crate::trf!(
            "не удалось записать {}: {e}",
            "could not write {}: {e}",
            path.display()
        )
    })
}

/// Removal of override files is only allowed after validating the installation
/// and successfully editing its own gameinfo.gi.
pub fn uninstall(dota_exe: &str, mod_dir: &Path) -> Result<(), String> {
    recover(dota_exe, mod_dir)?;
    remove(dota_exe, mod_dir)?;
    crate::apply::clear_mod(mod_dir)
}

#[cfg(test)]
mod tests {
    use super::{
        contains_entry, insert_entry, line_matches_folder, rel_folder, without_override_entries,
        MARKER,
    };

    #[test]
    fn removal_finds_stale_overrides_even_without_a_previous_path() {
        let original = format!(
            "SearchPaths\n{{\n Game user/\n Game my_mod/ // {MARKER} edited\n Game dota\n}}\nGame unrelated/ // {MARKER}\n"
        );
        let stale = original.replace(
            " Game dota",
            &format!(" Game mods/a/ // {MARKER}\n Game b/ // {MARKER}\n Game dota"),
        );
        assert_eq!(without_override_entries(&stale, &[]).unwrap(), original);
    }

    #[test]
    fn legacy_unmarked_override_entry_is_removed_and_upgraded_without_touching_user_comments() {
        let legacy = "SearchPaths\n{\nGame\t\t\t\tdota_skins/\n\tGame other/\nGame\t\t\t\tcustom/ // user\n\tGame\t\t\t\tdota\n}\n";
        let stripped =
            without_override_entries(legacy, &["dota_skins", "other", "custom"]).unwrap();
        assert!(!stripped.contains("dota_skins"));
        assert!(stripped.contains("\tGame other/\n"));
        assert!(stripped.contains("Game\t\t\t\tcustom/ // user"));
    }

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
        assert!(line_matches_folder(
            "\tGame\tmods/dota_skins // comment",
            "mods/dota_skins"
        ));
        assert!(line_matches_folder(
            "\tGame\tmods/dota_skins/",
            "mods/dota_skins"
        ));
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
        assert!(rel_folder(
            &exe.to_string_lossy(),
            &game.join("a").join("..").join("..").join("outside")
        )
        .is_err());
        assert!(rel_folder(
            &exe.to_string_lossy(),
            &lower_game.join("a").join("..").join("..").join("outside")
        )
        .is_err());
        assert!(rel_folder(&exe.to_string_lossy(), &game.join("a").join("..")).is_err());
        // Internal `..` staying inside game/ resolves cleanly to a normal relative path.
        assert_eq!(
            rel_folder(
                &exe.to_string_lossy(),
                &game.join("sub").join("..").join("dota_skins")
            )
            .as_deref(),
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
