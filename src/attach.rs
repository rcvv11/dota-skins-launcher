//! Attaching the user's own files (models, materials, a whole mod .vpk) to an item.
//! Files are copied into %APPDATA%\dota-skins\custom\<item>\, so the originals can
//! be moved or deleted later; the mapping lives in custom_files.json.

use std::collections::HashSet;
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};

use crate::catalog::FileMap;
use crate::{config, vpk};

/// Top-level game folders; a path is placed in the game from the first of these.
const GAME_ROOTS: &[&str] = &[
    "models",
    "materials",
    "particles",
    "sounds",
    "soundevents",
    "panorama",
    "scripts",
    "resource",
    "maps",
    "characters",
];

pub struct Outcome {
    pub added: Vec<FileMap>,
    pub errors: Vec<String>,
}

/// One writer, polled by the UI. No messages accumulate during a large copy.
#[derive(Default)]
pub(crate) struct Progress {
    copied: AtomicU64,
    total: AtomicU64,
    cancelled: AtomicBool,
}

impl Progress {
    pub fn cancel(&self) {
        self.cancelled.store(true, Ordering::Relaxed);
    }

    pub fn cancelled(&self) -> bool {
        self.cancelled.load(Ordering::Relaxed)
    }

    pub fn bytes(&self) -> (u64, u64) {
        (
            self.copied.load(Ordering::Relaxed),
            self.total.load(Ordering::Relaxed),
        )
    }
}

/// Where a file goes inside the game, or None if that cannot be told.
/// `.vpk` -> "" (all of its files); a lone `.vmdl_c` -> the item's own model.
pub fn game_path(file: &Path, item_model: Option<&str>) -> Option<String> {
    let ext = file
        .extension()
        .and_then(|e| e.to_str())
        .unwrap_or("")
        .to_lowercase();
    if ext == "vpk" {
        return Some(String::new());
    }
    let parts: Vec<String> = file
        .components()
        .filter_map(|c| c.as_os_str().to_str().map(|s| s.to_lowercase()))
        .collect();
    if let Some(i) = parts.iter().rposition(|p| GAME_ROOTS.contains(&p.as_str())) {
        return Some(parts[i..].join("/"));
    }
    if ext == "vmdl_c" {
        if let Some(model) = item_model {
            return Some(format!(
                "{}_c",
                model.trim().trim_start_matches('/').to_lowercase()
            ));
        }
    }
    None
}

/// Copies files or folders without changing any existing mappings.
pub(crate) fn import(
    item_id: &str,
    item_model: Option<&str>,
    paths: &[PathBuf],
    progress: &Progress,
) -> Outcome {
    import_to(&config::custom_dir(item_id), item_model, paths, progress)
}

#[cfg(test)]
pub fn attach(item_id: &str, item_model: Option<&str>, paths: &[PathBuf]) -> Outcome {
    import(item_id, item_model, paths, &Progress::default())
}

fn path_key(path: &Path) -> PathBuf {
    PathBuf::from(path.to_string_lossy().to_lowercase())
}

fn volume_index(path: &Path) -> Option<PathBuf> {
    let name = path.file_name()?.to_str()?.to_ascii_lowercase();
    let (stem, number) = name.strip_suffix(".vpk")?.rsplit_once('_')?;
    let id = number.parse::<u16>().ok()?;
    (number == format!("{id:03}"))
        .then(|| path_key(&path.with_file_name(format!("{stem}_dir.vpk"))))
}

/// Older folder imports registered both the index and its data volumes.
/// A numbered name alone may also be a perfectly valid independent archive.
pub(crate) fn normalize_mappings(custom: &mut config::CustomFiles) {
    for maps in custom.values_mut() {
        let mut volumes = HashSet::new();
        if maps
            .iter()
            .any(|m| m.to.is_empty() && volume_index(Path::new(&m.from)).is_some())
        {
            for m in maps.iter().filter(|m| m.to.is_empty()) {
                if let Ok(parts) = vpk::companion_files(Path::new(&m.from)) {
                    volumes.extend(parts.iter().map(|p| path_key(p)));
                }
            }
        }
        // Keep the last occurrence, just like the apply operation.
        let mut seen = HashSet::new();
        maps.reverse();
        maps.retain(|m| {
            let src = path_key(Path::new(&m.from));
            (!m.to.is_empty() || !volumes.contains(&src))
                && seen.insert((src, path_key(Path::new(&m.to))))
        });
        maps.reverse();
    }
}

// Physical copies have unique directories, but reattaching a VPK with the
// same name or a loose file at the same game path replaces that logical entry.
fn attachment_key(map: &FileMap) -> (bool, PathBuf) {
    if map.to.is_empty() {
        let path = Path::new(&map.from);
        (
            true,
            path_key(path.file_name().map(Path::new).unwrap_or(path)),
        )
    } else {
        (false, path_key(Path::new(&map.to)))
    }
}

pub(crate) fn replace_mappings(list: &mut Vec<FileMap>, added: &[FileMap]) -> Vec<FileMap> {
    let mut keys = HashSet::new();
    let mut replaced = Vec::new();
    let mut unique = Vec::new();
    // The last occurrence in a multi-file drop wins too.
    for file in added.iter().rev() {
        if keys.insert(attachment_key(file)) {
            unique.push(file.clone());
        } else {
            replaced.push(file.clone());
        }
    }
    list.retain(|file| {
        let keep = !keys.contains(&attachment_key(file));
        if !keep {
            replaced.push(file.clone());
        }
        keep
    });
    list.extend(unique.into_iter().rev());
    replaced
}

#[cfg(test)]
fn attach_to(dest_root: &Path, item_model: Option<&str>, paths: &[PathBuf]) -> Outcome {
    import_to(dest_root, item_model, paths, &Progress::default())
}

fn import_to(
    dest_root: &Path,
    item_model: Option<&str>,
    paths: &[PathBuf],
    progress: &Progress,
) -> Outcome {
    let mut out = Outcome {
        added: Vec::new(),
        errors: Vec::new(),
    };
    let mut files = Vec::new();
    for path in paths {
        if progress.cancelled() {
            return out;
        }
        if path.is_dir() {
            files.extend(walk(path, progress));
        } else {
            files.push(path.clone());
        }
    }
    // A folder walk usually encounters _000 before _dir. Read every selected
    // index first, then skip only the volumes its directory actually references.
    let mut volumes = HashSet::new();
    let mut inputs = Vec::new();
    for path in files {
        if progress.cancelled() {
            return out;
        }
        match vpk::companion_files(&path) {
            Ok(parts) => {
                volumes.extend(parts.iter().map(|p| path_key(p)));
                inputs.push((path, parts));
            }
            Err(error) => out.errors.push(error),
        }
    }
    inputs.retain(|(path, _)| !volumes.contains(&path_key(path)));
    let mut total = 0u64;
    for (path, parts) in &inputs {
        for file in std::iter::once(path).chain(parts) {
            if progress.cancelled() {
                return out;
            }
            if let Ok(meta) = file.metadata() {
                total = total.saturating_add(meta.len());
            }
        }
    }
    progress.total.store(total, Ordering::Relaxed);
    for (path, parts) in inputs {
        if progress.cancelled() {
            break;
        }
        add_one(
            &path,
            &parts,
            game_path(&path, item_model),
            dest_root,
            &mut out,
            progress,
        );
    }
    out
}

/// Allocate an immutable location. The only publication step is saving the
/// mappings after all data has been copied and the staged index validated.
fn new_copy_dir(parent: &Path) -> Result<PathBuf, String> {
    static SEQ: AtomicU64 = AtomicU64::new(0);
    std::fs::create_dir_all(parent).map_err(|e| format!("{}: {e}", parent.display()))?;
    loop {
        let n = SEQ.fetch_add(1, Ordering::Relaxed);
        let dir = parent.join(format!("copy.{}.{n}", std::process::id()));
        match std::fs::create_dir(&dir) {
            Ok(()) => return Ok(dir),
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => continue,
            Err(e) => return Err(format!("{}: {e}", dir.display())),
        }
    }
}

fn copy_stream(
    mut input: impl Read,
    mut output: impl Write,
    progress: &Progress,
) -> std::io::Result<()> {
    let mut buffer = vec![0u8; 256 * 1024];
    loop {
        if progress.cancelled() {
            return Err(std::io::Error::other(crate::tr!(
                "Импорт отменён",
                "Import cancelled"
            )));
        }
        match input.read(&mut buffer) {
            Ok(0) => return Ok(()),
            Ok(n) => {
                output.write_all(&buffer[..n])?;
                progress.copied.fetch_add(n as u64, Ordering::Relaxed);
            }
            Err(e) if e.kind() == std::io::ErrorKind::Interrupted => continue,
            Err(e) => return Err(e),
        }
    }
}

fn copy_set(
    src: &Path,
    parts: &[PathBuf],
    parent: &Path,
    is_vpk: bool,
    progress: &Progress,
) -> Result<PathBuf, String> {
    let dir = new_copy_dir(parent)?;
    let result = (|| {
        let copy = |path: &Path| -> Result<PathBuf, String> {
            let name = path.file_name().ok_or("Missing file name")?;
            let dest = dir.join(name);
            let mut input =
                std::fs::File::open(path).map_err(|e| format!("{}: {e}", path.display()))?;
            let mut output =
                std::fs::File::create_new(&dest).map_err(|e| format!("{}: {e}", dest.display()))?;
            copy_stream(&mut input, &mut output, progress)
                .and_then(|_| output.sync_all())
                .map_err(|e| format!("{}: {e}", path.display()))?;
            Ok(dest)
        };
        let dest = copy(src)?;
        for part in parts {
            copy(part)?;
        }
        if is_vpk {
            vpk::validate_attachment(&dest)?;
        }
        Ok(dest)
    })();
    if result.is_err() {
        // The directory was exclusively created above and never published.
        let _ = std::fs::remove_dir_all(&dir);
    }
    result
}

fn add_one(
    src: &Path,
    parts: &[PathBuf],
    target: Option<String>,
    dest_root: &Path,
    out: &mut Outcome,
    progress: &Progress,
) {
    let name = src
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("?")
        .to_string();
    let Some(target) = target else {
        out.errors.push(crate::trf!("{name}: непонятно, куда в игре его класть (нужен путь вида models/…, materials/… или .vpk)", "{name}: unclear where it goes in the game (needs a path like models/…, materials/… or .vpk)"
        ));
        return;
    };
    let is_vpk = target.is_empty();
    let target = if is_vpk {
        target
    } else {
        match crate::apply::sanitize_rel_path(&target) {
            Ok(safe) => safe.to_string_lossy().replace('\\', "/"),
            Err(e) => {
                out.errors.push(format!("{name}: {e}"));
                return;
            }
        }
    };
    if is_vpk && volume_index(src).is_some() && !vpk::has_header(src) {
        out.errors.push(crate::trf!(
            "Для тома {name} выберите индекс *_dir.vpk",
            "Select the *_dir.vpk index for volume {name}"
        ));
        return;
    }
    let parent = dest_root.join(if is_vpk { "vpk" } else { "files" });
    let dest = match copy_set(src, parts, &parent, is_vpk, progress) {
        Ok(dest) => dest,
        Err(e) => {
            out.errors.push(format!("{name}: {e}"));
            return;
        }
    };
    out.added.push(FileMap {
        from: dest.to_string_lossy().into_owned(),
        to: target,
    });
}

fn walk(dir: &Path, progress: &Progress) -> Vec<PathBuf> {
    let mut out = Vec::new();
    let mut stack = vec![dir.to_path_buf()];
    while let Some(d) = stack.pop() {
        if progress.cancelled() {
            return Vec::new();
        }
        let Ok(entries) = std::fs::read_dir(&d) else {
            continue;
        };
        for e in entries.flatten() {
            if progress.cancelled() {
                return Vec::new();
            }
            let Ok(ft) = e.file_type() else { continue };
            if ft.is_symlink() {
                continue;
            }
            let p = e.path();
            if ft.is_dir() {
                stack.push(p);
            } else if ft.is_file() {
                out.push(p);
            }
        }
    }
    out.sort();
    out
}

fn is_inside(base: &Path, path: &Path) -> bool {
    if path
        .components()
        .any(|c| matches!(c, std::path::Component::ParentDir))
    {
        return false;
    }
    if let (Ok(canon_base), Ok(canon_path)) =
        (std::fs::canonicalize(base), std::fs::canonicalize(path))
    {
        return canon_path.starts_with(&canon_base);
    }
    path.starts_with(base)
}

/// Used after a successful mapping change, or to discard unpublished copies.
/// Check *all* items, including aliases differing in case. A locked index must
/// never lose its volumes, even if the user later removes the last mapping.
pub(crate) fn remove_unused(files: &[FileMap], current: &config::CustomFiles) -> Vec<String> {
    remove_unused_in(&config::app_dir().join("custom"), files, current)
}

fn remove_unused_in(base: &Path, files: &[FileMap], current: &config::CustomFiles) -> Vec<String> {
    if files.is_empty() {
        return Vec::new();
    }
    let keep: HashSet<_> = current
        .values()
        .flatten()
        .map(|m| path_key(Path::new(&m.from)))
        .collect();
    let protected = |p: &Path| {
        let key = path_key(p);
        keep.contains(&key)
            || volume_index(p).is_some_and(|index| {
                // A standalone numbered VPK can share a directory with a real
                // index. Keep it on ambiguity, but don't leak known non-volumes.
                keep.contains(&index)
                    && vpk::companion_files(&index)
                        .map_or(true, |parts| parts.iter().any(|part| path_key(part) == key))
            })
    };
    let mut errors = Vec::new();
    for file in files {
        let p = Path::new(&file.from);
        if !is_inside(base, p) || protected(p) {
            continue;
        }
        let parts = match vpk::companion_files(p) {
            Ok(parts) => parts,
            Err(e) => {
                errors.push(e);
                continue;
            }
        };
        if let Err(e) = std::fs::remove_file(p) {
            if e.kind() != std::io::ErrorKind::NotFound {
                errors.push(format!("{}: {e}", p.display()));
            }
            continue;
        }
        for part in parts {
            if is_inside(base, &part) && !protected(&part) {
                if let Err(e) = std::fs::remove_file(&part) {
                    if e.kind() != std::io::ErrorKind::NotFound {
                        errors.push(format!("{}: {e}", part.display()));
                    }
                }
            }
        }
        if let Some(dir) = p.parent() {
            if dir
                .file_name()
                .and_then(|n| n.to_str())
                .is_some_and(|n| n.starts_with("copy."))
            {
                let _ = std::fs::remove_dir(dir);
            }
        }
    }
    errors
}

/// Whether a mapping is one of the user's attachments (not from catalog.json).
pub fn is_custom(file: &FileMap) -> bool {
    is_inside(&config::app_dir().join("custom"), Path::new(&file.from))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cancelled_import_does_not_read_another_chunk_or_leave_a_partial_copy() {
        struct CancelAfterWrite<'a>(&'a Progress);
        impl Write for CancelAfterWrite<'_> {
            fn write(&mut self, data: &[u8]) -> std::io::Result<usize> {
                self.0.cancel();
                Ok(data.len())
            }
            fn flush(&mut self) -> std::io::Result<()> {
                Ok(())
            }
        }
        let progress = Progress::default();
        let source = vec![1u8; 1024 * 1024];
        assert!(copy_stream(source.as_slice(), CancelAfterWrite(&progress), &progress).is_err());
        assert!(progress.cancelled());
        assert_eq!(progress.bytes().0, 256 * 1024);

        let root = std::env::temp_dir().join(format!("dsl-cancel-copy-{}", std::process::id()));
        std::fs::create_dir(&root).unwrap();
        let path = root.join("test.bin");
        std::fs::write(&path, &source).unwrap();
        let dest = root.join("dest");
        assert!(copy_set(&path, &[], &dest, false, &progress).is_err());
        assert_eq!(std::fs::read_dir(&dest).unwrap().count(), 0);
        assert_eq!(std::fs::read(&path).unwrap(), source);
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn import_without_a_game_path_is_rejected_before_publication() {
        let out = attach("example", None, &[PathBuf::from("unknown.bin")]);
        assert!(out.added.is_empty());
        assert_eq!(out.errors.len(), 1);
    }

    fn archive(path: &Path) -> FileMap {
        FileMap {
            from: path.to_string_lossy().into_owned(),
            to: String::new(),
        }
    }

    #[test]
    fn split_vpk_import_groups_folder_selection_and_sparse_volumes() {
        let root = std::env::temp_dir().join(format!("dsl-attach-vpk-{}", std::process::id()));
        std::fs::create_dir(&root).unwrap();
        let src = root.join("source");
        std::fs::create_dir(&src).unwrap();
        let index = src.join("mod_DIR.VPK");
        let part = src.join("mod_002.vpk");
        let expected = vec![("models/a.bin".to_string(), b"payload".to_vec())];
        vpk::write_vpk(&index, &expected).unwrap();
        // Move the sole entry to volume 002, intentionally skipping 000 and 001.
        let mut bytes = std::fs::read(&index).unwrap();
        let header = vpk::parse_vpk_header(&bytes, &index).unwrap();
        let archive_at = header.header_size + b"bin\0models\0a\0".len() + 6;
        bytes[archive_at..archive_at + 2].copy_from_slice(&2u16.to_le_bytes());
        bytes[12..16].fill(0);
        std::fs::write(
            &part,
            bytes.split_off(header.header_size + header.tree_size),
        )
        .unwrap();
        std::fs::write(&index, &bytes).unwrap();
        assert_eq!(vpk::read_all(&index).unwrap(), expected);

        let mut installed = Vec::new();
        for (dir, paths) in [
            ("folder", vec![src]),
            ("multiple", vec![part.clone(), index.clone()]),
            ("index", vec![index.clone()]),
        ] {
            let progress = Progress::default();
            let result = import_to(&root.join(dir), None, &paths, &progress);
            let size =
                std::fs::metadata(&index).unwrap().len() + std::fs::metadata(&part).unwrap().len();
            assert_eq!(progress.bytes(), (size, size));
            assert!(result.errors.is_empty(), "{:?}", result.errors);
            assert_eq!(result.added.len(), 1);
            let mapping = &result.added[0];
            assert!(mapping.to.is_empty());
            assert_eq!(vpk::read_all(Path::new(&mapping.from)).unwrap(), expected);
            installed.push(mapping.clone());
        }

        let single = part.with_file_name("mod_001.vpk");
        vpk::write_vpk(&single, &expected).unwrap();
        let mixed = attach_to(
            &root.join("mixed"),
            None,
            &[part.clone(), single.clone(), index.clone()],
        );
        assert!(mixed.errors.is_empty(), "{:?}", mixed.errors);
        assert_eq!(mixed.added.len(), 2);
        let mut saved = config::CustomFiles::from([("item".into(), mixed.added)]);
        normalize_mappings(&mut saved);
        assert_eq!(saved["item"].len(), 2);

        // Legacy imports put these together. Only 002 is named in the index.
        let mut legacy = config::CustomFiles::from([(
            "item".into(),
            vec![archive(&part), archive(&single), archive(&index)],
        )]);
        normalize_mappings(&mut legacy);
        assert_eq!(legacy["item"], [archive(&single), archive(&index)]);

        // Re-importing does not overwrite the old volume, even with its index
        // locked against replacement. Both copies are independently readable.
        use std::os::windows::fs::OpenOptionsExt;
        let dest = root.join("index");
        let old = Path::new(&installed[2].from);
        let lock = std::fs::OpenOptions::new()
            .read(true)
            .share_mode(1)
            .open(old)
            .unwrap();
        let new_payload = b"updated";
        std::fs::write(&part, new_payload).unwrap();
        let mut changed = bytes.clone();
        let crc = archive_at - 6;
        changed[crc..crc + 4].copy_from_slice(&vpk::crc32(new_payload).to_le_bytes());
        std::fs::write(&index, changed).unwrap();
        let next = attach_to(&dest, None, std::slice::from_ref(&index));
        assert!(next.errors.is_empty(), "{:?}", next.errors);
        let current = config::CustomFiles::from([("item".into(), next.added.clone())]);
        let old_files = &installed[2..];
        assert!(!remove_unused_in(&dest, old_files, &current).is_empty());
        drop(lock);
        let updated = Path::new(&next.added[0].from);
        assert_ne!(old, updated);
        assert_eq!(vpk::read_all(old).unwrap(), expected);
        assert_eq!(vpk::read_all(updated).unwrap()[0].1, new_payload);

        std::fs::write(&part, b"x").unwrap();
        let truncated = attach_to(&dest, None, std::slice::from_ref(&index));
        assert!(truncated.added.is_empty());
        assert!(!truncated.errors.is_empty());
        assert_eq!(vpk::read_all(updated).unwrap()[0].1, new_payload);

        // A missing volume fails before replacing a previous working attachment.
        std::fs::remove_file(part).unwrap();
        let missing = attach_to(&dest, None, &[index]);
        assert!(missing.added.is_empty());
        assert!(missing.errors[0].contains("mod_002.vpk"));
        assert_eq!(vpk::read_all(old).unwrap(), expected);
        assert_eq!(vpk::read_all(updated).unwrap()[0].1, new_payload);
        assert_eq!(std::fs::read_dir(dest.join("vpk")).unwrap().count(), 2);
        assert!(remove_unused_in(&dest, old_files, &current).is_empty());
        assert!(!old.parent().unwrap().exists());
        assert_eq!(vpk::read_all(updated).unwrap()[0].1, new_payload);
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn unavailable_index_preserves_numbered_files_and_dedupes_case_aliases() {
        let index = archive(Path::new("one/MOD_dir.vpk"));
        let part = archive(Path::new("one/mod_000.vpk"));
        let alias = archive(Path::new("ONE/MOD_000.VPK"));
        let mut custom = config::CustomFiles::from([
            ("a".into(), vec![alias, index.clone(), part.clone()]),
            ("b".into(), vec![part.clone()]),
        ]);
        normalize_mappings(&mut custom);
        assert_eq!(custom["a"], [index, part]);
        assert_eq!(custom["b"].len(), 1);
    }

    #[test]
    fn removing_one_item_keeps_case_alias_still_attached_elsewhere() {
        let root = std::env::temp_dir().join(format!("dsl-attach-alias-{}", std::process::id()));
        std::fs::create_dir(&root).unwrap();
        let path = root.join("Mod.vpk");
        let file = archive(&path);
        let alias = archive(&root.join("mod.VPK"));
        let current = config::CustomFiles::from([("other".into(), vec![alias])]);
        std::fs::write(&path, b"preserve").unwrap();
        assert!(remove_unused_in(&root, std::slice::from_ref(&file), &current).is_empty());
        assert_eq!(std::fs::read(&path).unwrap(), b"preserve");
        assert!(remove_unused_in(&root, &[file], &config::CustomFiles::new()).is_empty());
        assert!(!path.exists());
        std::fs::remove_dir(root).unwrap();
    }

    #[test]
    fn reattaching_archive_preserves_base_files_and_order_on_reload() {
        let mut cat = crate::catalog::Catalog::default();
        let base = archive(Path::new("base.vpk"));
        cat.skins.push(crate::catalog::Skin {
            id: "a".into(),
            files: vec![base.clone()],
            ..Default::default()
        });
        let mut fresh = cat.clone();
        let mut custom = config::CustomFiles::new();
        let first = archive(Path::new("copies/1/Мод.vpk"));
        let second = archive(Path::new("copies/2/other.vpk"));
        let newest = archive(Path::new("copies/3/мод.VPK"));
        custom.insert("a".into(), vec![first.clone(), second.clone()]);
        cat.merge_custom(&custom);
        let removed = replace_mappings(custom.get_mut("a").unwrap(), std::slice::from_ref(&newest));
        assert_eq!(removed, [first]);
        cat.merge_custom(&custom);
        fresh.merge_custom(&custom);
        assert_eq!(cat.skins[0].files, [base.clone(), second, newest]);
        assert_eq!(cat.skins[0].files, fresh.skins[0].files);
        cat.merge_custom(&config::CustomFiles::new());
        assert_eq!(cat.skins[0].files, [base]);
    }

    #[test]
    fn invalid_inline_archives_are_not_published() {
        let root = std::env::temp_dir().join(format!("dsl-attach-bad-vpk-{}", std::process::id()));
        std::fs::create_dir(&root).unwrap();
        let file = root.join("test.vpk");
        let dest = root.join("installed");
        let payload = vec![("models/a.bin".to_owned(), b"test".to_vec())];
        vpk::write_vpk(&file, &payload).unwrap();
        let original = attach_to(&dest, None, std::slice::from_ref(&file));
        let bytes = std::fs::read(&file).unwrap();
        let mut wrong_range = bytes.clone();
        let offset = 28 + b"bin\0models\0a\0".len() + 8;
        wrong_range[offset..offset + 4].copy_from_slice(&u32::MAX.to_le_bytes());
        let mut bad_end = bytes.clone();
        bad_end[offset + 8] = 0;
        for bad in [
            vec![],
            bytes[..bytes.len() - 1].to_vec(),
            wrong_range,
            bad_end,
        ] {
            std::fs::write(&file, bad).unwrap();
            let result = attach_to(&dest, None, std::slice::from_ref(&file));
            assert!(result.added.is_empty() && !result.errors.is_empty());
            assert_eq!(
                vpk::read_all(Path::new(&original.added[0].from)).unwrap(),
                payload
            );
        }
        vpk::write_vpk(&file, &[]).unwrap();
        assert!(attach_to(&dest, None, &[file]).added.is_empty());
        assert_eq!(std::fs::read_dir(dest.join("vpk")).unwrap().count(), 1);
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn game_path_uses_innermost_root_and_rejects_traversal() {
        let p = Path::new("C:/Users/models/Desktop/materials/items/axe.vmat_c");
        assert_eq!(
            game_path(p, None).as_deref(),
            Some("materials/items/axe.vmat_c")
        );

        let evil = FileMap {
            from: config::app_dir()
                .join("custom")
                .join("..")
                .join("config.json")
                .to_string_lossy()
                .into_owned(),
            to: "models/a.vmdl_c".into(),
        };
        assert!(!is_custom(&evil));
    }
}
