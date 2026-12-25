//! Mounts patched `items_game.txt` in `game/dota_local_pack/pak01_dir.vpk` via `gameinfo_branchspecific.gi` and `dota.signatures`.

use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::sync::Mutex;

static DETACHED_FOLDERS: Mutex<Option<HashSet<String>>> = Mutex::new(None);

fn detached_file() -> PathBuf {
    crate::config::app_dir().join("schema_detached.json")
}

fn folder_key(folder: &Path) -> String {
    folder.to_string_lossy().to_ascii_lowercase()
}

fn with_detached<R>(f: impl FnOnce(&mut HashSet<String>) -> R) -> R {
    let mut guard = DETACHED_FOLDERS.lock().unwrap_or_else(|e| e.into_inner());
    let set = guard.get_or_insert_with(|| {
        std::fs::read(detached_file())
            .ok()
            .and_then(|b| serde_json::from_slice(&b).ok())
            .unwrap_or_default()
    });
    f(set)
}

fn persist_detached(set: &HashSet<String>) {
    let path = detached_file();
    if set.is_empty() {
        let _ = std::fs::remove_file(path);
        return;
    }
    if let Some(parent) = path.parent() {
        let _ = std::fs::create_dir_all(parent);
    }
    if let Ok(bytes) = serde_json::to_vec(set) {
        let _ = crate::config::atomic_write(&path, &bytes);
    }
}

fn mark_detached(folder: &Path) {
    let key = folder_key(folder);
    with_detached(|set| {
        if set.insert(key) {
            persist_detached(set);
        }
    });
}

fn clear_detached(folder: &Path) {
    let key = folder_key(folder);
    with_detached(|set| {
        if set.remove(&key) {
            persist_detached(set);
        }
    });
}

fn is_detached(folder: &Path) -> bool {
    let key = folder_key(folder);
    with_detached(|set| set.contains(&key))
}

/// Our content folder, next to `dota` in `<Dota 2 beta>\game`.
const FOLDER: &str = "dota_local_pack";
/// Older builds used this folder name; still recognized for migration/removal.
const LEGACY_FOLDER: &str = "dota_skins_schema";
/// Written beside every line we add to a game file.
const MARKER: &str = "local pack";
/// Marker comment written by older builds.
const LEGACY_MARKER: &str = "dota-skins-launcher";
const SIG_PREFIX: &str = r"...\..\..\dota\gameinfo_branchspecific.gi~";

struct Paths {
    folder: PathBuf,
    legacy_folder: PathBuf,
    gameinfo: PathBuf,
    branch: PathBuf,
    signatures: PathBuf,
}

fn paths(dota_exe: &str) -> Result<Paths, String> {
    let game = crate::mount::game_root(dota_exe)
        .map(|r| r.join("game"))
        .ok_or_else(|| {
            crate::trf!(
                "не удалось определить папку Dota по пути {dota_exe}",
                "could not determine the Dota folder from the path {dota_exe}"
            )
        })?;
    Ok(Paths {
        folder: game.join(FOLDER),
        legacy_folder: game.join(LEGACY_FOLDER),
        gameinfo: game.join("dota").join("gameinfo.gi"),
        branch: game.join("dota").join("gameinfo_branchspecific.gi"),
        signatures: game.join("bin").join("win64").join("dota.signatures"),
    })
}

/// The invisible model every stand-in is a copy of (a game file; Monkey
/// King's transformation uses one like it).
const INVISIBLE: &str = "models/development/invisiblebox.vmdl_c";

/// Writes the changed table and registers it: every empty wearable slot of
/// `slots` (`(npc, slot)`) gets its stand-in model (schema::placeholder), the
/// default items of `no_merge` the "skip_model_combine" flag. None of it
/// depends on the preset, so it is written once (and again after a game
/// update): a pick for an empty slot is then a file swap like any other.
pub fn apply(
    dota_exe: &str,
    table: &[u8],
    slots: &std::collections::HashSet<(String, String)>,
    no_merge: &[(String, String)],
) -> Result<(), String> {
    prepare(dota_exe, table, slots, no_merge)?()
}

/// Build and validate the schema while Dota may still be running. Dropping
/// the returned action discards the private stage without publishing it.
pub(crate) fn prepare(
    dota_exe: &str,
    table: &[u8],
    slots: &std::collections::HashSet<(String, String)>,
    no_merge: &[(String, String)],
) -> Result<impl FnOnce() -> Result<(), String> + 'static, String> {
    let p = paths(dota_exe)?;
    let pak = p.folder.join("pak01_dir.vpk");
    let stamp_path = p.folder.join("stamp.txt");
    let stamp = content_stamp(table, slots, no_merge);
    let fresh = schema_files_owned(&p.folder)?
        && pak.is_file()
        && std::fs::read_to_string(&stamp_path).is_ok_and(|s| s == stamp);
    let staged = if !fresh {
        let game_dir = crate::vpk::game_dir_from_exe(dota_exe).ok_or(crate::tr!(
            "не найдена папка game/dota",
            "game/dota folder not found"
        ))?;
        let invisible = crate::vpk::read_file(&game_dir, INVISIBLE)?.ok_or_else(|| {
            crate::trf!(
                "в паке игры нет {INVISIBLE}",
                "the game's pak has no {INVISIBLE}"
            )
        })?;
        let (patched, placed) = crate::schema::with_placeholders(table, slots);
        let patched = crate::schema::skip_combine(&patched, no_merge);
        let mut files = vec![(crate::schema::SCHEMA_PATH.to_string(), patched)];
        for (npc, slot) in &placed {
            files.push((
                format!("{}_c", crate::schema::placeholder(npc, slot)),
                invisible.clone(),
            ));
        }
        Some(stage_schema(&p.folder, &files, &stamp)?)
    } else {
        None
    };

    let gameinfo = read_latin1(&p.gameinfo)?;
    let old_branch = read_latin1(&p.branch)?;
    let block = with_folder(&search_paths(&gameinfo)?)?;
    let new_branch = insert_block(&strip_branch(&old_branch), &block)?;
    let old_sigs = read_latin1(&p.signatures)?;
    let line = signature_line(&to_latin1(&new_branch));
    let new_sigs = format!("{}{line}\r\n", strip_signatures(&old_sigs));
    Ok(move || {
        for (path, expected) in [
            (&p.gameinfo, &gameinfo),
            (&p.branch, &old_branch),
            (&p.signatures, &old_sigs),
        ] {
            if &read_latin1(path)? != expected {
                return Err(crate::trf!(
                    "Файл изменился: {}",
                    "File changed: {}",
                    path.display()
                ));
            }
        }
        if let Some(stage) = staged {
            stage.publish(&p.folder)?;
        } else if !schema_files_owned(&p.folder)?
            || !pak.is_file()
            || !std::fs::read_to_string(&stamp_path).is_ok_and(|s| s == stamp)
        {
            return Err(crate::trf!(
                "Схема изменилась: {}",
                "Schema changed: {}",
                p.folder.display()
            ));
        }
        commit_pair(
            &p,
            Some((&old_branch, &new_branch)),
            Some((&old_sigs, &new_sigs)),
        )?;
        clear_detached(&p.folder);
        // Best-effort migration: drop the old folder once the branch no longer mounts it.
        if schema_files_owned(&p.legacy_folder).unwrap_or(false) {
            let _ = cleanup_owned_folder(&p.legacy_folder);
        }
        Ok(())
    })
}

fn cleanup_owned_folder(folder: &Path) -> Result<(), String> {
    for name in ["pak01_dir.vpk", "stamp.txt"] {
        let file = folder.join(name);
        if let Err(e) = std::fs::remove_file(&file) {
            if e.kind() != std::io::ErrorKind::NotFound {
                return Err(format!("{}: {e}", file.display()));
            }
        }
    }
    if let Err(e) = std::fs::remove_dir(folder) {
        if !matches!(
            e.kind(),
            std::io::ErrorKind::DirectoryNotEmpty | std::io::ErrorKind::NotFound
        ) {
            return Err(format!("{}: {e}", folder.display()));
        }
    }
    Ok(())
}

struct StagedSchema {
    path: PathBuf,
    id: String,
}

impl Drop for StagedSchema {
    fn drop(&mut self) {
        for name in ["pak01_dir.vpk", "stamp.txt"] {
            let _ = std::fs::remove_file(self.path.join(name));
        }
        let _ = std::fs::remove_dir(&self.path);
    }
}

#[cfg(test)]
fn publish_schema(folder: &Path, files: &[(String, Vec<u8>)], stamp: &str) -> Result<(), String> {
    stage_schema(folder, files, stamp)?.publish(folder)
}

fn stage_schema(
    folder: &Path,
    files: &[(String, Vec<u8>)],
    stamp: &str,
) -> Result<StagedSchema, String> {
    use std::fs;
    use std::sync::atomic::{AtomicU64, Ordering};
    static SEQ: AtomicU64 = AtomicU64::new(0);
    let (stage, id) = loop {
        let id = format!(
            "{}.{}",
            std::process::id(),
            SEQ.fetch_add(1, Ordering::Relaxed)
        );
        let stage = folder.with_file_name(format!(".{FOLDER}.stage.{id}"));
        match fs::create_dir(&stage) {
            Ok(()) => break (stage, id),
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => continue,
            Err(e) => return Err(format!("{}: {e}", stage.display())),
        }
    };
    let staged = StagedSchema { path: stage, id };
    crate::vpk::write_vpk(&staged.path.join("pak01_dir.vpk"), files)?;
    crate::config::atomic_write(&staged.path.join("stamp.txt"), stamp.as_bytes())?;
    Ok(staged)
}

impl StagedSchema {
    /// Publish the first installation with a single directory rename. A pre-existing
    /// folder can contain unrelated files, so only replace the two known files there.
    fn publish(self, folder: &Path) -> Result<(), String> {
        use std::fs;
        let stage = &self.path;
        let id = &self.id;
        if crate::apply::plain_metadata(folder)?.is_none() {
            return fs::rename(stage, folder).map_err(|e| format!("{}: {e}", folder.display()));
        }

        let owned = schema_files_owned(folder)?;
        let pak = folder.join("pak01_dir.vpk");
        let has_pack = crate::apply::plain_metadata(&pak)?.is_some();
        if has_pack && !owned {
            // A schema-shaped pack without a stamp might be from an interrupted
            // legacy install. Keep a separate copy before replacing anything.
            let backup = folder.join(format!("pak01_dir.vpk.unverified.{id}.bak"));
            let mut original =
                fs::File::open(&pak).map_err(|e| format!("{}: {e}", pak.display()))?;
            let mut saved =
                fs::File::create_new(&backup).map_err(|e| format!("{}: {e}", backup.display()))?;
            std::io::copy(&mut original, &mut saved)
                .and_then(|_| saved.sync_all())
                .map_err(|e| format!("{}: {e}", backup.display()))?;
        }
        // A stamp on its own is safe to retry or remove. When updating a
        // previous pack, don't mark it current before the new data is active.
        let order = if has_pack {
            ["pak01_dir.vpk", "stamp.txt"]
        } else {
            ["stamp.txt", "pak01_dir.vpk"]
        };
        for name in order {
            let dst = folder.join(name);
            crate::win::move_file_replace(&stage.join(name), &dst)
                .map_err(|e| format!("{}: {e}", dst.display()))?;
        }
        Ok(())
    }
}

/// The table version the running Dota read at its start (`schema_loaded.txt`).
fn loaded_path() -> std::path::PathBuf {
    crate::config::app_dir().join("schema_loaded.txt")
}

/// Called right before the launcher starts Dota: remembers the table version
/// it is going to read.
pub fn remember_loaded(dota_exe: &str) {
    let stamp = paths(dota_exe)
        .ok()
        .and_then(|p| std::fs::read_to_string(p.folder.join("stamp.txt")).ok());
    let _ = crate::config::atomic_write(&loaded_path(), stamp.unwrap_or_default().as_bytes());
}

/// Whether the running Dota read the current table (its stand-ins) at its start.
pub fn loaded_current(dota_exe: &str) -> bool {
    let Ok(p) = paths(dota_exe) else { return false };
    let current = std::fs::read_to_string(p.folder.join("stamp.txt")).unwrap_or_default();
    let loaded = std::fs::read_to_string(loaded_path()).unwrap_or_default();
    !current.is_empty() && current == loaded
}

/// Whether one of our exact `// marker` comment lines is present in a game file.
fn has_marker(text: &str) -> bool {
    text.lines().any(|line| {
        let trimmed = line.trim();
        trimmed == format!("// {MARKER}") || trimmed == format!("// {LEGACY_MARKER}")
    })
}

/// Whether our schema folder is currently registered in `gameinfo_branchspecific.gi`.
pub fn is_mounted(dota_exe: &str) -> bool {
    paths(dota_exe)
        .ok()
        .and_then(|p| read_latin1(&p.branch).ok())
        .is_some_and(|b| has_marker(&b))
}

/// Whether `dota_local_pack` has been installed by us (either active in `gameinfo_branchspecific.gi`
/// or previously created on disk and NOT intentionally detached via Revert/mode switch) so a Steam
/// patch overwriting `gameinfo_branchspecific.gi` or `dota.signatures` should be repaired automatically.
pub fn has_installed_pack(dota_exe: &str) -> bool {
    let Ok(p) = paths(dota_exe) else {
        return false;
    };
    if is_mounted(dota_exe) {
        return true;
    }
    if is_detached(&p.folder) {
        return false;
    }
    schema_files_owned(&p.folder).unwrap_or(false) && p.folder.join("pak01_dir.vpk").is_file()
}

/// Returns `true` when `dota_local_pack` is expected to be active, yet either:
/// - `gameinfo_branchspecific.gi` lost our `SearchPaths` marker,
/// - `dota.signatures` no longer matches the current `gameinfo_branchspecific.gi` hash, or
/// - `dota_local_pack/pak01_dir.vpk` / `stamp.txt` is missing.
pub fn needs_repair(dota_exe: &str) -> bool {
    let Ok(p) = paths(dota_exe) else {
        return false;
    };
    if !has_installed_pack(dota_exe) {
        return false;
    }
    let Ok(branch) = read_latin1(&p.branch) else {
        return true;
    };
    if !has_marker(&branch) {
        return true;
    }
    let Ok(sigs) = read_latin1(&p.signatures) else {
        return true;
    };
    let expected = signature_line(&to_latin1(&branch));
    if !sigs.lines().any(|line| line.trim() == expected) {
        return true;
    }
    !p.folder.join("pak01_dir.vpk").is_file() || !p.folder.join("stamp.txt").is_file()
}

/// Returns `true` when `dota_local_pack` is mounted, validly signed in `dota.signatures`,
/// and its `stamp.txt` matches the current `items_game.txt` table and layout.
pub fn is_up_to_date(
    dota_exe: &str,
    table: &[u8],
    slots: &std::collections::HashSet<(String, String)>,
    no_merge: &[(String, String)],
) -> bool {
    if needs_repair(dota_exe) {
        return false;
    }
    let Ok(p) = paths(dota_exe) else {
        return false;
    };
    let expected = content_stamp(table, slots, no_merge);
    std::fs::read_to_string(p.folder.join("stamp.txt")).is_ok_and(|s| s == expected)
}

/// Deterministic SHA-256 fingerprint of the patched table inputs: slots, merge flags, and `items_game.txt`.
fn content_stamp(
    table: &[u8],
    slots: &std::collections::HashSet<(String, String)>,
    no_merge: &[(String, String)],
) -> String {
    let mut h = crate::update::Sha256::new();
    h.update(&(table.len() as u64).to_le_bytes());
    h.update(table);
    let mut slots: Vec<&(String, String)> = slots.iter().collect();
    slots.sort();
    for (npc, slot) in slots {
        h.update(b"\x01");
        h.update(npc.as_bytes());
        h.update(b"\x00");
        h.update(slot.as_bytes());
    }
    let mut no_merge: Vec<&(String, String)> = no_merge.iter().collect();
    no_merge.sort();
    no_merge.dedup();
    for (npc, slot) in no_merge {
        h.update(b"\x02");
        h.update(npc.as_bytes());
        h.update(b"\x00");
        h.update(slot.as_bytes());
    }
    let digest = h.finalize();
    let mut hex = String::with_capacity(64);
    for b in digest {
        use std::fmt::Write;
        let _ = write!(&mut hex, "{b:02x}");
    }
    format!("v6 {hex}")
}

/// Old builds wrote a version stamp and a very specific archive, without a
/// separate manifest. Verify both before touching these two names. Other files
/// in this directory never belong to the launcher.
fn schema_files_owned(folder: &Path) -> Result<bool, String> {
    use crate::apply::plain_metadata;
    let unverified = || {
        crate::trf!(
            "Не удалось подтвердить принадлежность файлов схемы в {}. Файлы сохранены.",
            "Cannot verify the schema files in {}. Files were preserved.",
            folder.display()
        )
    };
    let Some(dir) = plain_metadata(folder)? else {
        return Ok(false);
    };
    if !dir.is_dir() {
        return Err(unverified());
    }
    let stamp = folder.join("stamp.txt");
    let archive = folder.join("pak01_dir.vpk");
    let pak = plain_metadata(&archive)?;
    let stamp_info = plain_metadata(&stamp)?;
    if let Some(meta) = &stamp_info {
        if !meta.is_file() || meta.len() != 67 {
            return Err(unverified());
        }
        let text =
            std::fs::read_to_string(&stamp).map_err(|e| format!("{}: {e}", stamp.display()))?;
        let valid_stamp = text
            .strip_prefix('v')
            .and_then(|rest| rest.split_once(' '))
            .is_some_and(|(ver, hex)| {
                matches!(ver, "1" | "2" | "3" | "4" | "5" | "6")
                    && hex.len() == 64
                    && hex.bytes().all(|b| b.is_ascii_hexdigit())
            });
        if !valid_stamp {
            return Err(unverified());
        }
    }
    // A previous cleanup may have removed the pack before failing on the stamp.
    if let Some(meta) = pak {
        if !meta.is_file() {
            return Err(unverified());
        }
        let (_, _, tree) = crate::vpk::open_vpk_tree(&archive)?;
        let mut table = false;
        crate::vpk::walk_vpk_tree(&tree, |entry| {
            if entry.archive != crate::vpk::DIR_ARCHIVE {
                return Err(unverified());
            }
            if (entry.dir, entry.name, entry.ext) == ("scripts/items", "items_game", "txt") {
                table = true;
            } else if !(entry.dir.starts_with("models/items/slot_proxy/")
                || entry.dir.starts_with("models/items/dota_skins_slots/"))
                || entry.ext != "vmdl_c"
            {
                return Err(unverified());
            }
            Ok(())
        })?;
        if !table {
            return Err(unverified());
        }
    }
    // Missing stamp: allow unmounting but do not delete the archive.
    Ok(stamp_info.is_some())
}

fn read_optional(path: &Path) -> Result<Option<String>, String> {
    if crate::apply::plain_metadata(path)?.is_none() {
        return Ok(None);
    }
    read_latin1(path).map(Some)
}

/// Prepare both edits first. On a signature-file write failure, restore the
/// branch only if no third party has changed the version we just published.
fn commit_pair(
    paths: &Paths,
    branch: Option<(&str, &str)>,
    sigs: Option<(&str, &str)>,
) -> Result<(), String> {
    let branch = branch.filter(|(old, new)| old != new);
    let sigs = sigs.filter(|(old, new)| old != new);
    if let Some((_, new)) = branch {
        write_latin1(&paths.branch, new)?;
    }
    if let Some((_, new)) = sigs {
        if let Err(e) = write_latin1(&paths.signatures, new) {
            if let Some((before, after)) = branch {
                let restore = read_latin1(&paths.branch).and_then(|current| {
                    if current != after {
                        return Err(format!("{} changed", paths.branch.display()));
                    }
                    write_latin1(&paths.branch, before)
                });
                if let Err(rollback) = restore {
                    return Err(crate::trf!(
                        "{e}. Ошибка отката: {rollback}",
                        "{e}. Rollback failed: {rollback}"
                    ));
                }
            }
            return Err(e);
        }
    }
    Ok(())
}

pub fn remove(dota_exe: &str) -> Result<(), String> {
    let removal = prepare_removal(dota_exe)?;
    removal.detach()?;
    removal.cleanup()
}

pub(crate) struct Removal {
    paths: Paths,
    branch: Option<String>,
    sigs: Option<String>,
    owned: bool,
    legacy_owned: bool,
    clean_branch: Option<String>,
    clean_sigs: Option<String>,
}

pub(crate) fn prepare_removal(dota_exe: &str) -> Result<Removal, String> {
    let p = paths(dota_exe)?;
    let branch = read_optional(&p.branch)?;
    let sigs = read_optional(&p.signatures)?;
    let owned = schema_files_owned(&p.folder)?;
    let legacy_owned = schema_files_owned(&p.legacy_folder)?;
    let mounted = branch.as_deref().is_some_and(has_marker);
    let clean_branch = branch.as_deref().filter(|_| mounted).map(strip_branch);
    if clean_branch.as_deref().is_some_and(has_marker) {
        return Err(crate::trf!(
            "Не удалось снять изменения в {}",
            "Could not revert {}",
            p.branch.display()
        ));
    }
    let clean_sigs = sigs
        .as_deref()
        .filter(|text| {
            (mounted || owned || legacy_owned)
                && text.lines().any(|line| line.starts_with(SIG_PREFIX))
        })
        .map(strip_signatures);
    Ok(Removal {
        paths: p,
        branch,
        sigs,
        owned,
        legacy_owned,
        clean_branch,
        clean_sigs,
    })
}

impl Removal {
    pub(crate) fn detach(&self) -> Result<(), String> {
        let p = &self.paths;
        if read_optional(&p.branch)? != self.branch
            || read_optional(&p.signatures)? != self.sigs
            || schema_files_owned(&p.folder)? != self.owned
            || schema_files_owned(&p.legacy_folder)? != self.legacy_owned
        {
            return Err(crate::tr!(
                "Файлы схемы изменились. Повторите операцию.",
                "Schema files changed. Try again."
            )
            .into());
        }
        commit_pair(
            p,
            self.branch.as_deref().zip(self.clean_branch.as_deref()),
            self.sigs.as_deref().zip(self.clean_sigs.as_deref()),
        )?;
        if self.owned || self.branch.as_deref().is_some_and(has_marker) {
            mark_detached(&p.folder);
        }
        Ok(())
    }

    /// The schema has already been unmounted. A locked obsolete file is a
    /// retryable cleanup problem and cannot invalidate the active preset.
    pub(crate) fn cleanup(self) -> Result<(), String> {
        let p = &self.paths;
        for (folder, owned) in [
            (&p.folder, self.owned),
            (&p.legacy_folder, self.legacy_owned),
        ] {
            if owned && schema_files_owned(folder)? {
                cleanup_owned_folder(folder)?;
            }
        }
        clear_detached(&p.folder);
        Ok(())
    }
}

fn read_latin1(path: &Path) -> Result<String, String> {
    std::fs::read(path)
        .map(|b| b.iter().map(|&c| c as char).collect())
        .map_err(|e| format!("{}: {e}", path.display()))
}

fn to_latin1(text: &str) -> Vec<u8> {
    text.chars().map(|c| c as u32 as u8).collect()
}

fn write_latin1(path: &Path, text: &str) -> Result<(), String> {
    crate::config::atomic_write(path, &to_latin1(text))
        .map_err(|e| format!("{}: {e}", path.display()))
}

/// Position of the `}` closing the first `{` at or after `from`, ignoring quoted strings and `//` comments.
fn block_end(text: &str, from: usize) -> Option<(usize, usize)> {
    let open = crate::vdf::next_open_brace(text.as_bytes(), from, text.len())?;
    let close = crate::schema::block_end(text.as_bytes(), open)?;
    Some((open, close))
}

/// The `SearchPaths { ... }` block of gameinfo.gi, as text.
fn search_paths(gameinfo: &str) -> Result<String, String> {
    let at = gameinfo.find("SearchPaths").ok_or(crate::tr!(
        "gameinfo.gi: нет блока SearchPaths",
        "gameinfo.gi: no SearchPaths block"
    ))?;
    let (_, close) = block_end(gameinfo, at).ok_or(crate::tr!(
        "gameinfo.gi: блок SearchPaths не закрыт",
        "gameinfo.gi: SearchPaths block is not closed"
    ))?;
    Ok(gameinfo[at..=close].to_string())
}

/// The block with our folder as the first Game path (the engine makes it the
/// MOD path, which items_game.txt is read from) and the first Mod path.
fn with_folder(block: &str) -> Result<String, String> {
    let mut out = Vec::new();
    let (mut game, mut modp) = (false, false);
    for line in block.lines() {
        let words: Vec<&str> = line
            .split("//")
            .next()
            .unwrap_or("")
            .split_whitespace()
            .collect();
        let indent: String = line.chars().take_while(|c| c.is_whitespace()).collect();
        if !game && words == ["Game", "dota"] {
            out.push(format!("{indent}Game\t\t\t\t{FOLDER}\t\t// {MARKER}"));
            game = true;
        }
        if !modp && words == ["Mod", "dota"] {
            out.push(format!("{indent}Mod\t\t\t\t{FOLDER}\t\t// {MARKER}"));
            modp = true;
        }
        out.push(line.to_string());
    }
    if !game || !modp {
        return Err(crate::tr!(
            "gameinfo.gi: не найдены строки «Game dota» / «Mod dota»",
            "gameinfo.gi: «Game dota» / «Mod dota» lines not found"
        )
        .into());
    }
    Ok(out.join("\r\n"))
}

/// The branch file with the block at the end of its FileSystem section.
fn insert_block(branch: &str, block: &str) -> Result<String, String> {
    let eol = if branch.contains("\r\n") {
        "\r\n"
    } else {
        "\n"
    };
    let at = branch.find("FileSystem").ok_or(crate::tr!(
        "gameinfo_branchspecific.gi: нет блока FileSystem",
        "gameinfo_branchspecific.gi: no FileSystem block"
    ))?;
    let (_, close) = block_end(branch, at).ok_or(crate::tr!(
        "gameinfo_branchspecific.gi: блок FileSystem не закрыт",
        "gameinfo_branchspecific.gi: FileSystem block is not closed"
    ))?;
    let head = branch[..close].trim_end_matches([' ', '\t']);
    let body: Vec<String> = block
        .lines()
        .map(|l| {
            if l.trim().is_empty() {
                String::new()
            } else {
                format!("\t\t{}", l.trim())
            }
        })
        .collect();
    Ok(format!(
        "{head}\t\t// {MARKER}{eol}{}{eol}\t{}",
        body.join(eol),
        &branch[close..]
    ))
}

/// The branch file without our block, as Steam shipped it: everything from our
/// leading marker line to the end of our SearchPaths block comes out, and the
/// FileSystem section gets back its "\r\n\t" before the closing brace.
fn strip_branch(branch: &str) -> String {
    let eol = if branch.contains("\r\n") {
        "\r\n"
    } else {
        "\n"
    };
    let mut text = branch.to_string();
    loop {
        let mut found = None;
        for marker in [MARKER, LEGACY_MARKER] {
            for tail in ["\r\n", "\n"] {
                let lead = format!("\t\t// {marker}{tail}");
                if let Some(pos) = text.find(&lead) {
                    found = Some(pos);
                    break;
                }
            }
            if found.is_some() {
                break;
            }
        }
        let Some(start) = found else {
            return text;
        };
        let Some(sp) = text[start..].find("SearchPaths").map(|o| start + o) else {
            return text;
        };
        let Some((_, close)) = block_end(&text, sp) else {
            return text;
        };
        let rest = text[close + 1..].trim_start_matches(['\r', '\n', ' ', '\t']);
        text = format!(
            "{}{eol}\t{rest}",
            text[..start].trim_end_matches(['\r', '\n', ' ', '\t'])
        );
    }
}

/// The signature list without our lines (they come after the DIGEST line,
/// or anywhere in the file if no DIGEST line is present).
fn strip_signatures(text: &str) -> String {
    let eol = if text.contains("\r\n") { "\r\n" } else { "\n" };
    let lines: Vec<&str> = text.lines().collect();
    let digest = lines.iter().position(|l| l.starts_with("DIGEST:"));
    let mut kept: Vec<&str> = lines
        .iter()
        .enumerate()
        .filter(|(i, l)| {
            if let Some(d) = digest {
                *i <= d || !l.starts_with(SIG_PREFIX)
            } else {
                !l.starts_with(SIG_PREFIX)
            }
        })
        .map(|(_, l)| *l)
        .collect();
    while kept.last().is_some_and(|l| l.trim().is_empty()) {
        kept.pop();
    }
    if kept.is_empty() {
        String::new()
    } else {
        kept.join(eol) + eol
    }
}

/// `...\gameinfo_branchspecific.gi~SHA1:<hex>;CRC:<hex>` (CRC little-endian).
fn signature_line(file: &[u8]) -> String {
    let sha: String = sha1(file).iter().map(|b| format!("{b:02X}")).collect();
    let crc: String = crate::vpk::crc32(file)
        .to_le_bytes()
        .iter()
        .map(|b| format!("{b:02X}"))
        .collect();
    format!("{SIG_PREFIX}SHA1:{sha};CRC:{crc}")
}

fn sha1(data: &[u8]) -> [u8; 20] {
    let mut h: [u32; 5] = [0x67452301, 0xEFCDAB89, 0x98BADCFE, 0x10325476, 0xC3D2E1F0];
    let mut msg = data.to_vec();
    let bits = (data.len() as u64).wrapping_mul(8);
    msg.push(0x80);
    while msg.len() % 64 != 56 {
        msg.push(0);
    }
    msg.extend_from_slice(&bits.to_be_bytes());
    for chunk in msg.chunks(64) {
        let mut w = [0u32; 80];
        for i in 0..16 {
            w[i] = u32::from_be_bytes([
                chunk[4 * i],
                chunk[4 * i + 1],
                chunk[4 * i + 2],
                chunk[4 * i + 3],
            ]);
        }
        for i in 16..80 {
            w[i] = (w[i - 3] ^ w[i - 8] ^ w[i - 14] ^ w[i - 16]).rotate_left(1);
        }
        let (mut a, mut b, mut c, mut d, mut e) = (h[0], h[1], h[2], h[3], h[4]);
        for (i, wi) in w.iter().enumerate() {
            let (f, k) = match i {
                0..=19 => ((b & c) | (!b & d), 0x5A827999),
                20..=39 => (b ^ c ^ d, 0x6ED9EBA1),
                40..=59 => ((b & c) | (b & d) | (c & d), 0x8F1BBCDC),
                _ => (b ^ c ^ d, 0xCA62C1D6u32),
            };
            let t = a
                .rotate_left(5)
                .wrapping_add(f)
                .wrapping_add(e)
                .wrapping_add(k)
                .wrapping_add(*wi);
            e = d;
            d = c;
            c = b.rotate_left(30);
            b = a;
            a = t;
        }
        h[0] = h[0].wrapping_add(a);
        h[1] = h[1].wrapping_add(b);
        h[2] = h[2].wrapping_add(c);
        h[3] = h[3].wrapping_add(d);
        h[4] = h[4].wrapping_add(e);
    }
    let mut out = [0u8; 20];
    for (i, v) in h.iter().enumerate() {
        out[4 * i..4 * i + 4].copy_from_slice(&v.to_be_bytes());
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn interrupted_schema_publication_is_retryable_and_preserves_orphans() {
        use std::fs;
        let root = std::env::temp_dir().join(format!(
            "dsl_schema_publish_{}_{}",
            std::process::id(),
            crate::win::tick_count_ms()
        ));
        let game = root.join("game");
        fs::create_dir_all(&game).unwrap();
        let exe = game
            .join("bin/win64/dota2.exe")
            .to_string_lossy()
            .into_owned();
        let folder = game.join(FOLDER);
        let stamp = format!("v5 {}", "e".repeat(64));
        let bad = vec![("models/.txt".into(), vec![1])];
        assert!(publish_schema(&folder, &bad, &stamp).is_err());
        assert_eq!(fs::read_dir(&game).unwrap().count(), 0);
        let original = vec![(crate::schema::SCHEMA_PATH.to_string(), b"old".to_vec())];
        publish_schema(&folder, &original, &stamp).unwrap();
        assert!(schema_files_owned(&folder).unwrap());

        // Legacy v4 stamps from older releases remain recognized; invalid versions are rejected.
        let v4_stamp = format!("v4 {}", "a".repeat(64));
        fs::write(folder.join("stamp.txt"), &v4_stamp).unwrap();
        assert!(schema_files_owned(&folder).unwrap());
        let bad_stamp = format!("v9 {}", "a".repeat(64));
        fs::write(folder.join("stamp.txt"), &bad_stamp).unwrap();
        assert!(schema_files_owned(&folder).is_err());
        fs::write(folder.join("stamp.txt"), &stamp).unwrap();

        // A crash in an older build could leave just an unstamped archive.
        fs::remove_file(folder.join("stamp.txt")).unwrap();
        let pak = folder.join("pak01_dir.vpk");
        let bytes = fs::read(&pak).unwrap();
        remove(&exe).unwrap();
        assert_eq!(fs::read(&pak).unwrap(), bytes);
        fs::write(folder.join("keep.txt"), b"user").unwrap();
        let replacement = vec![(crate::schema::SCHEMA_PATH.to_string(), b"new".to_vec())];
        publish_schema(&folder, &replacement, &stamp).unwrap();
        assert_eq!(crate::vpk::read_all(&pak).unwrap(), replacement);
        remove(&exe).unwrap();
        assert!(!pak.exists());
        assert_eq!(fs::read(folder.join("keep.txt")).unwrap(), b"user");
        let backup = fs::read_dir(&folder)
            .unwrap()
            .flatten()
            .find(|e| e.file_name().to_string_lossy().ends_with(".bak"))
            .unwrap();
        assert_eq!(fs::read(backup.path()).unwrap(), bytes);
        fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn branch_mount_and_strip_support_lf_crlf_and_comments() {
        let search_paths = "SearchPaths\n{\n\tGame\t\t\t\tdota/sub // comment\n\tGame\t\t\t\tdota\n\tMod\t\t\t\tdota\n}";
        let patched_block = with_folder(search_paths).unwrap();
        assert!(patched_block.contains(FOLDER));
        assert!(patched_block.contains("dota/sub // comment"));
        // Only the exact `Game dota` line should trigger insertion, not `dota/sub`.
        assert_eq!(
            patched_block
                .matches(&format!("Game\t\t\t\t{FOLDER}"))
                .count(),
            1
        );
        assert_eq!(
            patched_block
                .matches(&format!("Mod\t\t\t\t{FOLDER}"))
                .count(),
            1
        );

        let branch_lf = "\"GameInfo\"\n{\n\tFileSystem\n\t{\n\t\tSteamAppId\t570\n\t}\n}\n";
        let mounted_lf = insert_block(branch_lf, &patched_block).unwrap();
        assert!(mounted_lf.contains(MARKER));
        assert!(!mounted_lf.contains("\r\n"));
        assert_eq!(strip_branch(&mounted_lf), branch_lf);

        let branch_crlf = branch_lf.replace('\n', "\r\n");
        let mounted_crlf = insert_block(&branch_crlf, &patched_block).unwrap();
        assert!(mounted_crlf.contains("\r\n"));
        assert_eq!(strip_branch(&mounted_crlf), branch_crlf);

        // Legacy markers/folders are recognized by exact comment line only.
        let legacy = format!(
            "\"GameInfo\"\n{{\n\tFileSystem\n\t{{\n\t\t// {LEGACY_MARKER}\n\t\tSearchPaths\n\t\t{{\n\t\t\tGame\t\t\t\t{LEGACY_FOLDER}\t\t// {LEGACY_MARKER}\n\t\t\tMod\t\t\t\t{LEGACY_FOLDER}\t\t// {LEGACY_MARKER}\n\t\t}}\n\t}}\n}}\n"
        );
        assert!(has_marker(&legacy));
        assert!(!has_marker(&strip_branch(&legacy)));
        assert!(!has_marker("// something mentions local pack in prose\n"));
    }

    #[test]
    fn strip_signatures_works_with_and_without_digest() {
        let sig = format!("{SIG_PREFIX}SHA1:AABB;CRC:CCDD");
        let with_digest = format!("header\r\nDIGEST:1234\r\n{sig}\r\n");
        assert_eq!(strip_signatures(&with_digest), "header\r\nDIGEST:1234\r\n");

        // Without DIGEST:, our signature line must still be stripped and trailing newline normalized.
        let without_digest = format!("other_entry\r\n{sig}");
        assert_eq!(strip_signatures(&without_digest), "other_entry\r\n");
        assert_eq!(strip_signatures(&sig), "");
    }
}
