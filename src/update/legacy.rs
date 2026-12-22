//! v1 launchers only wrote a receipt after both binaries were in place.
//! Incomplete v1 updates have no journal. Never infer ownership from a filename.
use super::archive::verify_pe;
use std::path::{Path, PathBuf};

pub(super) const COMPLETE: &str = "dota-skins-launcher:installed-pair-v1:";

pub(super) fn receipt(exe: &Path) -> PathBuf {
    exe.with_extension("exe.update-complete")
}

pub(super) fn cleanup_pair(exe: &Path) -> Result<(), String> {
    let Some(dir) = exe.parent() else {
        return Ok(());
    };
    let dll = dir.join(crate::inject::DLL_NAME);
    let mark = receipt(exe);
    let Ok(data) = std::fs::read_to_string(&mark) else {
        return Ok(());
    };
    // Only the transaction id is stored. Paths are always derived locally.
    let Some(id) = data
        .strip_prefix(COMPLETE)
        .filter(|s| s.len() == 32 && s.bytes().all(|c| c.is_ascii_hexdigit()))
    else {
        return Ok(());
    };
    verify_pe(exe, 64 * 1024)?;
    verify_pe(&dll, 16 * 1024)?;
    for path in [old_backup_path(exe, id), old_backup_path(&dll, id), mark] {
        if let Err(e) = std::fs::remove_file(&path) {
            if e.kind() != std::io::ErrorKind::NotFound {
                return Err(format!("{}: {e}", path.display()));
            }
        }
    }
    Ok(())
}

pub(super) fn old_backup_path(path: &Path, id: &str) -> PathBuf {
    let mut name = path.as_os_str().to_os_string();
    name.push(format!(".{id}.old"));
    PathBuf::from(name)
}
