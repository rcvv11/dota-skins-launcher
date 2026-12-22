//! The EXE is the commit point. Both files are replaced individually in place,
//! never renamed out of the way. A single immutable, synced journal makes the
//! observed hashes authoritative even after a crash between filesystem calls.
use super::{archive::verify_pe, legacy, random_hex_16, Sha256, TempDirGuard};
use serde::{Deserialize, Serialize};
use std::fs::{self, File, OpenOptions};
use std::io::{self, Read};
use std::os::windows::fs::{MetadataExt, OpenOptionsExt};
use std::path::{Path, PathBuf};

#[cfg(test)]
mod tests;

type Digest = [u8; 32];
const REPARSE: u32 = 0x400;
const SHARE_READ: u32 = 1;
const SHARE_DELETE: u32 = 4;
pub(super) const HELPER: &str = "installer.exe";
const OLD_DLL: &str = "previous.dll";
const NEXT_EXE: &str = "next.exe";
const NEXT_DLL: &str = "next.dll";

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Journal {
    id: String,
    old_exe: Digest,
    old_dll: Option<Digest>,
    new_exe: Digest,
    new_dll: Digest,
}

pub(super) struct Update {
    exe: PathBuf,
    dll: PathBuf,
    stage: PathBuf,
    record: Journal,
    digest: Digest,
}

fn pending(exe: &Path) -> PathBuf {
    exe.with_extension("exe.update-pending")
}

fn err(path: &Path, e: impl std::fmt::Display) -> String {
    format!("{}: {e}", path.display())
}

fn changed(path: &Path) -> String {
    err(
        path,
        crate::tr!(
            "Файл обновления изменён или отсутствует. Проверьте копии вручную.",
            "Update file changed or missing. Check the backups manually."
        ),
    )
}

fn stage_path(exe: &Path, id: &str) -> Result<PathBuf, String> {
    if id.len() != 32 || !id.bytes().all(|b| b.is_ascii_hexdigit()) {
        return Err(changed(&pending(exe)));
    }
    let name = exe
        .file_name()
        .and_then(|n| n.to_str())
        .ok_or_else(|| changed(exe))?;
    if !name.to_ascii_lowercase().ends_with(".exe") || name.contains(['/', '\\', ':']) {
        return Err(changed(exe));
    }
    Ok(exe.with_file_name(format!(".{name}.{id}.update")))
}

fn metadata(path: &Path) -> Result<Option<fs::Metadata>, String> {
    match fs::symlink_metadata(path) {
        Ok(m) if m.file_attributes() & REPARSE != 0 => Err(changed(path)),
        Ok(m) => Ok(Some(m)),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(err(path, e)),
    }
}

fn hash(mut reader: impl Read) -> io::Result<Digest> {
    let mut sha = Sha256::new();
    let mut buf = [0; 65536];
    loop {
        let n = reader.read(&mut buf)?;
        if n == 0 {
            return Ok(sha.finalize());
        }
        sha.update(&buf[..n]);
    }
}

fn digest(path: &Path) -> Result<Option<Digest>, String> {
    let Some(m) = metadata(path)? else {
        return Ok(None);
    };
    if !m.is_file() {
        return Err(changed(path));
    }
    File::open(path)
        .and_then(hash)
        .map(Some)
        .map_err(|e| err(path, e))
}

/// Keep writes denied between the last verification and CreateProcess / rename.
fn verified(path: &Path, expected: Digest, share: u32) -> Result<File, String> {
    if !metadata(path)?.is_some_and(|m| m.is_file()) {
        return Err(changed(path));
    }
    let file = OpenOptions::new()
        .read(true)
        .share_mode(share)
        .open(path)
        .map_err(|e| err(path, e))?;
    if hash(&file).map_err(|e| err(path, e))? != expected {
        return Err(changed(path));
    }
    Ok(file)
}

fn copy_synced(src: &Path, dst: &Path) -> Result<Digest, String> {
    if !metadata(src)?.is_some_and(|m| m.is_file()) {
        return Err(changed(src));
    }
    let mut source = File::open(src).map_err(|e| err(src, e))?;
    let mut target = File::create_new(dst).map_err(|e| err(dst, e))?;
    io::copy(&mut source, &mut target)
        .and_then(|_| target.sync_all())
        .map_err(|e| err(dst, e))?;
    digest(dst)?.ok_or_else(|| changed(dst))
}

pub(super) fn prepare(exe: &Path, new_exe: &Path, new_dll: &Path) -> Result<Digest, String> {
    recover(exe, true)?;
    legacy::cleanup_pair(exe)?;
    let mark = pending(exe);
    for path in [&mark, &legacy::receipt(exe)] {
        if metadata(path)?.is_some() {
            return Err(changed(path));
        }
    }
    let dll = exe.with_file_name(crate::inject::DLL_NAME);
    let id = random_hex_16();
    let stage = stage_path(exe, &id)?;
    fs::create_dir(&stage).map_err(|e| err(&stage, e))?;
    let guard = TempDirGuard(stage.clone());
    let record = Journal {
        id,
        old_exe: copy_synced(exe, &stage.join(HELPER))?,
        old_dll: metadata(&dll)?
            .map(|_| copy_synced(&dll, &stage.join(OLD_DLL)))
            .transpose()?,
        new_exe: copy_synced(new_exe, &stage.join(NEXT_EXE))?,
        new_dll: copy_synced(new_dll, &stage.join(NEXT_DLL))?,
    };
    verify_pe(&stage.join(NEXT_EXE), 64 * 1024)?;
    verify_pe(&stage.join(NEXT_DLL), 16 * 1024)?;
    let raw = serde_json::to_vec(&record).map_err(|e| err(&mark, e))?;
    let digest = hash(raw.as_slice()).map_err(|e| err(&mark, e))?;
    crate::config::atomic_write(&mark, &raw)?;
    // Transfer ownership only once the journal is visible. From this point on
    // recovery removes matching files individually and never recurses.
    guard.persist();
    Ok(digest)
}

impl Update {
    pub(super) fn load(exe: &Path, expected: Option<Digest>) -> Result<Self, String> {
        let mark = pending(exe);
        if !metadata(&mark)?.is_some_and(|m| m.is_file() && m.len() <= 4096) {
            return Err(changed(&mark));
        }
        let mut bytes = Vec::new();
        File::open(&mark)
            .and_then(|f| f.take(4097).read_to_end(&mut bytes))
            .map_err(|e| err(&mark, e))?;
        let digest = hash(bytes.as_slice()).map_err(|e| err(&mark, e))?;
        if expected.is_some_and(|v| v != digest) {
            return Err(changed(&mark));
        }
        let record: Journal = serde_json::from_slice(&bytes).map_err(|_| changed(&mark))?;
        let stage = stage_path(exe, &record.id)?;
        if metadata(&stage)?.is_some_and(|m| !m.is_dir()) {
            return Err(changed(&stage));
        }
        Ok(Self {
            exe: exe.into(),
            dll: exe.with_file_name(crate::inject::DLL_NAME),
            stage,
            record,
            digest,
        })
    }

    pub(super) fn helper(&self) -> PathBuf {
        self.stage.join(HELPER)
    }

    // The launcher mutex is session-local. Deny concurrent access to this
    // journal across Windows sessions as well, including replacement/deletion.
    fn lock_journal(&self) -> Result<File, String> {
        verified(&pending(&self.exe), self.digest, 0)
    }

    pub(super) fn verify_helper(&self) -> Result<File, String> {
        if digest(&self.exe)? != Some(self.record.old_exe) {
            return Err(changed(&self.exe));
        }
        verified(&self.helper(), self.record.old_exe, SHARE_READ)
    }

    pub(super) fn verify_installed(&self) -> Result<File, String> {
        if digest(&self.dll)? != Some(self.record.new_dll) {
            return Err(changed(&self.dll));
        }
        verified(&self.exe, self.record.new_exe, SHARE_READ)
    }

    fn install_dll(&self) -> Result<(), String> {
        let r = &self.record;
        if digest(&self.dll)? != r.old_dll {
            return Err(changed(&self.dll));
        }
        if let Some(old) = r.old_dll {
            verified(&self.stage.join(OLD_DLL), old, SHARE_READ)?;
        }
        let new = self.stage.join(NEXT_DLL);
        let _guard = verified(&new, r.new_dll, SHARE_READ | SHARE_DELETE)?;
        crate::win::move_file_replace(&new, &self.dll).map_err(|e| err(&self.dll, e))
    }

    fn install_exe(&self) -> Result<(), String> {
        let new = self.stage.join(NEXT_EXE);
        let _guard = verified(&new, self.record.new_exe, SHARE_READ | SHARE_DELETE)?;
        crate::win::move_file_replace(&new, &self.exe).map_err(|e| err(&self.exe, e))
    }

    pub(super) fn publish(&self) -> Result<(), String> {
        let _journal = self.lock_journal()?;
        let _helper = self.verify_helper()?;
        self.install_dll()?;
        if let Err(e) = self.install_exe() {
            if let Err(restore) = self.reconcile() {
                return Err(format!("{e}\n{restore}"));
            }
            return Err(e);
        }
        Ok(())
    }

    /// The new EXE is never published before the new DLL. A crash with only
    /// the DLL replaced means the old EXE is still running, so restore its DLL.
    /// If either file was edited outside this protocol, preserve all evidence.
    fn reconcile(&self) -> Result<(), String> {
        let r = &self.record;
        let exe = digest(&self.exe)?;
        let dll = digest(&self.dll)?;
        if exe == Some(r.new_exe) && dll == Some(r.new_dll) {
            return Ok(());
        }
        if exe != Some(r.old_exe) {
            return Err(changed(&self.exe));
        }
        if dll == r.old_dll {
            return Ok(());
        }
        if dll != Some(r.new_dll) {
            return Err(changed(&self.dll));
        }
        // A pending marker alone cannot authorize removing a DLL. The
        // original launcher backup must be present for an unfinished swap.
        let _helper = verified(&self.helper(), r.old_exe, SHARE_READ)?;
        let backup = self.stage.join(OLD_DLL);
        if let Some(old) = r.old_dll {
            let _backup = verified(&backup, old, SHARE_READ | SHARE_DELETE)?;
            // MoveFileEx cannot overwrite a target with a live handle, even
            // when the handle allows FILE_SHARE_DELETE. Close it before moving.
            verified(&self.dll, r.new_dll, SHARE_READ)?;
            crate::win::move_file_replace(&backup, &self.dll).map_err(|e| err(&self.dll, e))?;
        } else {
            if metadata(&backup)?.is_some() {
                return Err(changed(&backup));
            }
            fs::remove_file(&self.dll).map_err(|e| err(&self.dll, e))?;
        }
        Ok(())
    }

    fn retire(&self, journal: File) -> Result<(), String> {
        let r = &self.record;
        for (name, expected) in [
            (HELPER, Some(r.old_exe)),
            (OLD_DLL, r.old_dll),
            (NEXT_EXE, Some(r.new_exe)),
            (NEXT_DLL, Some(r.new_dll)),
        ] {
            let path = self.stage.join(name);
            if let Some(actual) = digest(&path)? {
                if Some(actual) != expected {
                    return Err(changed(&path));
                }
                fs::remove_file(&path).map_err(|e| err(&path, e))?;
            }
        }
        if metadata(&self.stage)?.is_some() {
            fs::remove_dir(&self.stage).map_err(|e| err(&self.stage, e))?;
        }
        drop(journal);
        let mark = pending(&self.exe);
        if digest(&mark)? != Some(self.digest) {
            return Err(changed(&mark));
        }
        fs::remove_file(&mark).map_err(|e| err(&mark, e))
    }
}

fn recover(exe: &Path, before_update: bool) -> Result<(), String> {
    if metadata(&pending(exe))?.is_none() {
        return Ok(());
    }
    let update = Update::load(exe, None)?;
    let journal = update.lock_journal()?;
    update.reconcile()?;
    // The newly launched process can run before Windows has unmapped the
    // helper. A retained journal is safe to retry when the pair is coherent.
    match update.retire(journal) {
        Err(e) if !before_update => {
            eprintln!("Update backups retained: {e}");
            Ok(())
        }
        other => other,
    }
}

pub fn cleanup_old_files() -> Result<(), String> {
    let exe = std::env::current_exe().map_err(|e| e.to_string())?;
    recover(&exe, false).map_err(|e| {
        crate::trf!(
            "Не удалось восстановить обновление. Резервные копии сохранены.\n{e}",
            "Update recovery failed. Backups have been retained.\n{e}"
        )
    })?;
    if let Err(e) = legacy::cleanup_pair(&exe) {
        eprintln!("Update backups retained: {e}");
    }
    Ok(())
}
