//! installed.txt only contains item IDs. A separate inventory records the files we
//! actually created. Never use paths read from an inventory for filesystem I/O.
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::io::ErrorKind;
use std::os::windows::fs::MetadataExt;
use std::path::{Path, PathBuf};

pub(super) const INDEX: &str = ".dota-skins-launcher.json";
const FORMAT: &str = "dota-skins-launcher/overrides/1";
const LEGACY_GAME_ROOTS: &[&str] = &[
    "models",
    "materials",
    "particles",
    "sound",
    "sounds",
    "soundevents",
    "panorama",
    "scripts",
    "resource",
    "maps",
    "characters",
    "cfg",
];

#[derive(Serialize, Deserialize, PartialEq, Eq)]
struct FileInfo {
    size: u64,
    written: u64,
    created: u64,
}

impl From<&fs::Metadata> for FileInfo {
    fn from(meta: &fs::Metadata) -> Self {
        Self {
            size: meta.len(),
            written: meta.last_write_time(),
            created: meta.creation_time(),
        }
    }
}

#[derive(Serialize, Deserialize)]
struct Inventory {
    format: String,
    files: BTreeMap<PathBuf, FileInfo>,
}

fn unverified(path: &Path) -> String {
    crate::trf!(
        "Не удалось подтвердить принадлежность {} лаунчеру. Файлы сохранены. Выберите отдельную пустую папку.",
        "Cannot verify ownership of {}. Files were preserved. Choose a separate empty folder.",
        path.display()
    )
}

fn error(path: &Path) -> impl Fn(std::io::Error) -> String + '_ {
    |e| format!("{}: {e}", path.display())
}

pub(crate) fn metadata(path: &Path) -> Result<Option<fs::Metadata>, String> {
    const FILE_ATTRIBUTE_REPARSE_POINT: u32 = 0x400;
    match fs::symlink_metadata(path) {
        Ok(m) if m.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0 => Err(unverified(path)),
        Ok(m) => Ok(Some(m)),
        Err(e) if e.kind() == ErrorKind::NotFound => Ok(None),
        Err(e) => Err(error(path)(e)),
    }
}

pub(super) fn record<'a>(root: &Path, names: impl Iterator<Item = &'a str>) -> Result<(), String> {
    let mut files = BTreeMap::new();
    let staging = root.canonicalize().map_err(error(root))?;
    for name in names.chain([super::MANIFEST]) {
        let rel = super::sanitize_rel_path(name)?;
        let path = root.join(&rel);
        let info = metadata(&path)?
            .filter(fs::Metadata::is_file)
            .ok_or_else(|| unverified(&path))?;
        // Two inputs can spell the same Windows directory differently. Store
        // the names returned by the filesystem, just as read_dir will see them.
        let actual = path.canonicalize().map_err(error(&path))?;
        let rel = actual
            .strip_prefix(&staging)
            .map_err(|_| unverified(&path))?;
        if files
            .insert(rel.to_owned(), FileInfo::from(&info))
            .is_some()
        {
            return Err(unverified(&path));
        }
    }
    let index = Inventory {
        format: FORMAT.into(),
        files,
    };
    let bytes = serde_json::to_vec(&index).map_err(|e| e.to_string())?;
    crate::config::atomic_write(&root.join(INDEX), &bytes)
}

#[derive(Default)]
struct Contents {
    complete: bool,
    files: Vec<PathBuf>,
    dirs: Vec<PathBuf>,
}

// Older inventories recorded the spelling from the input, even if an earlier
// file had already introduced a different spelling of the parent directory.
fn comparison_key(path: &Path) -> PathBuf {
    PathBuf::from(path.as_os_str().to_ascii_lowercase())
}

/// Check the whole tree before deleting anything. During replacement the entire
/// old tree must be ours. During cleanup leave unrelated additions in place.
fn inspect(root: &Path, replacing: bool) -> Result<Contents, String> {
    let mut owned = Contents::default();
    let Some(meta) = metadata(root)? else {
        return Ok(owned);
    };
    if !meta.is_dir() {
        return Err(unverified(root));
    }
    let index_path = root.join(INDEX);
    if metadata(&index_path)?.is_none() {
        if fs::read_dir(root).map_err(error(root))?.next().is_none() {
            return Ok(owned);
        }
        return inspect_legacy(root);
    }
    let bytes = fs::read(&index_path).map_err(error(&index_path))?;
    let index: Inventory = serde_json::from_slice(&bytes).map_err(|_| unverified(root))?;
    if index.format != FORMAT || !index.files.contains_key(Path::new(super::MANIFEST)) {
        return Err(unverified(root));
    }
    let mut expected = BTreeMap::new();
    for (name, info) in index.files {
        if expected.insert(comparison_key(&name), info).is_some() {
            return Err(unverified(&index_path));
        }
    }
    let dirs: BTreeSet<PathBuf> = expected
        .keys()
        .flat_map(|p| p.ancestors().skip(1))
        .map(Path::to_owned)
        .collect();
    let mut pending = vec![root.to_path_buf()];
    while let Some(dir) = pending.pop() {
        for entry in fs::read_dir(&dir).map_err(error(&dir))? {
            let path = entry.map_err(error(&dir))?.path();
            if path == index_path {
                continue;
            }
            let rel = comparison_key(path.strip_prefix(root).map_err(|_| unverified(&path))?);
            let Some(m) = metadata(&path)? else { continue };
            if dirs.contains(&rel) {
                if !m.is_dir() {
                    return Err(unverified(&path));
                }
                owned.dirs.push(path.clone());
                pending.push(path);
            } else if let Some(info) = expected.remove(&rel) {
                if !m.is_file() || info != FileInfo::from(&m) {
                    return Err(unverified(&path));
                }
                owned.files.push(path);
            } else if replacing {
                return Err(unverified(&path));
            }
        }
    }
    // Keep the index until every data file is gone so a partial cleanup is retryable.
    owned.complete = expected.is_empty();
    owned.files.push(index_path);
    Ok(owned)
}

/// Recognizes legacy launcher override folders written before `INDEX` existed:
/// must contain `installed.txt` and only `pak01_dir.vpk` and/or known game-root subtrees.
/// Any unrelated entry is rejected for both replacement and cleanup.
fn inspect_legacy(root: &Path) -> Result<Contents, String> {
    let manifest_path = root.join(super::MANIFEST);
    let Some(manifest_meta) = metadata(&manifest_path)? else {
        return Err(unverified(root));
    };
    if !manifest_meta.is_file() {
        return Err(unverified(&manifest_path));
    }
    let mut owned = Contents::default();
    let mut pending_dirs = Vec::new();
    for entry in fs::read_dir(root).map_err(error(root))? {
        let path = entry.map_err(error(root))?.path();
        if path == manifest_path {
            continue;
        }
        let Some(m) = metadata(&path)? else { continue };
        let name = path
            .file_name()
            .and_then(|n| n.to_str())
            .map(str::to_ascii_lowercase)
            .unwrap_or_default();
        if m.is_file() && name == super::PAK_NAME && crate::vpk::has_header(&path) {
            owned.files.push(path);
        } else if m.is_dir() && LEGACY_GAME_ROOTS.contains(&name.as_str()) {
            owned.dirs.push(path.clone());
            pending_dirs.push(path);
        } else {
            return Err(unverified(&path));
        }
    }
    while let Some(dir) = pending_dirs.pop() {
        for entry in fs::read_dir(&dir).map_err(error(&dir))? {
            let path = entry.map_err(error(&dir))?.path();
            let Some(m) = metadata(&path)? else { continue };
            if m.is_dir() {
                owned.dirs.push(path.clone());
                pending_dirs.push(path);
            } else if m.is_file() {
                owned.files.push(path);
            } else {
                return Err(unverified(&path));
            }
        }
    }
    // Keep installed.txt until every data file is gone so partial cleanup remains retryable.
    owned.complete = true;
    owned.files.push(manifest_path);
    Ok(owned)
}

pub(crate) fn check_mod_ownership(root: &Path) -> Result<(), String> {
    inspect(root, true).map(|_| ())
}

/// Missing files are tolerated when retiring a partially cleaned backup, but
/// publishing a new installation requires every entry in the inventory.
pub(super) fn check_complete(root: &Path) -> Result<(), String> {
    if !inspect(root, true)?.complete {
        return Err(unverified(root));
    }
    Ok(())
}

pub fn clear_mod(root: &Path) -> Result<(), String> {
    clear(root, false)
}

pub(super) fn clear_backup(root: &Path) -> Result<(), String> {
    clear(root, true)
}

fn clear(root: &Path, backup: bool) -> Result<(), String> {
    let contents = inspect(root, false)?;
    if contents.files.is_empty() && !backup {
        // A pre-existing empty folder is valid for installation but doesn't
        // belong to the launcher until we publish an inventory there.
        return Ok(());
    }
    for file in contents.files {
        fs::remove_file(&file).map_err(error(&file))?;
    }
    for dir in contents.dirs.into_iter().rev().chain([root.to_owned()]) {
        match fs::remove_dir(&dir) {
            Ok(()) => {}
            Err(e) if matches!(e.kind(), ErrorKind::DirectoryNotEmpty | ErrorKind::NotFound) => {}
            Err(e) => return Err(error(&dir)(e)),
        }
    }
    Ok(())
}
