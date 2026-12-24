//! A complete inventory travels with each directory. The journal stores only
//! numeric sibling IDs and inventory fingerprints. The two atomic renames
//! themselves encode progress, so a crash cannot leave a stale phase counter.
use super::{check_mod_ownership, ownership, plain_metadata, Install};
use serde::{Deserialize, Serialize};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

const FORMAT: &str = "dota-skins-launcher/install/1";

#[derive(Serialize, Deserialize, PartialEq, Eq)]
enum Snapshot {
    Empty,
    Legacy { length: usize, crc: u32 },
    Inventory { length: usize, crc: u32 },
}

fn snapshot(dir: &Path) -> Result<Option<Snapshot>, String> {
    if plain_metadata(dir)?.is_none() {
        return Ok(None);
    }
    check_mod_ownership(dir)?;
    let index = dir.join(ownership::INDEX);
    if plain_metadata(&index)?.is_none() {
        let manifest = dir.join(super::MANIFEST);
        if plain_metadata(&manifest)?.is_none() {
            return Ok(Some(Snapshot::Empty));
        }
        let bytes = fs::read(&manifest).map_err(|e| format!("{}: {e}", manifest.display()))?;
        return Ok(Some(Snapshot::Legacy {
            length: bytes.len(),
            crc: crate::vpk::crc32(&bytes),
        }));
    }
    let bytes = fs::read(&index).map_err(|e| format!("{}: {e}", index.display()))?;
    Ok(Some(Snapshot::Inventory {
        length: bytes.len(),
        crc: crate::vpk::crc32(&bytes),
    }))
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Journal {
    format: String,
    pid: u32,
    seq: u64,
    previous: Option<Snapshot>,
    next: Snapshot,
}

fn sibling(dir: &Path, suffix: &str) -> Result<PathBuf, String> {
    let name = dir.file_name().and_then(|n| n.to_str()).ok_or_else(|| {
        crate::trf!(
            "Некорректная папка: {}",
            "Invalid folder: {}",
            dir.display()
        )
    })?;
    Ok(dir.with_file_name(format!(".{name}.{suffix}")))
}

fn uncertain(path: &Path) -> String {
    crate::trf!(
        "Не удалось подтвердить состояние установки. Проверьте {}. Файлы сохранены.",
        "Cannot verify the installation state. Check {}. Files were preserved.",
        path.display()
    )
}

fn remove_journal(path: &Path) -> Result<(), String> {
    fs::remove_file(path).map_err(|e| format!("{}: {e}", path.display()))
}

/// Called under the game-files lock or before background work starts. A
/// missing live folder with a backup means publication never completed.
/// A verified new live folder means only cleanup may still be pending.
pub(crate) fn recover(dir: &Path) -> Result<(), String> {
    recover_with(dir, || Ok(()))
}

pub(crate) fn recover_with(
    dir: &Path,
    finish: impl FnOnce() -> Result<(), String>,
) -> Result<(), String> {
    let journal = sibling(dir, "install.json")?;
    let Some(meta) = plain_metadata(&journal)? else {
        return Ok(());
    };
    if !meta.is_file() || meta.len() > 4096 {
        return Err(uncertain(&journal));
    }
    let raw = fs::read(&journal).map_err(|e| format!("{}: {e}", journal.display()))?;
    let record: Journal = serde_json::from_slice(&raw).map_err(|_| uncertain(&journal))?;
    if record.format != FORMAT || !matches!(record.next, Snapshot::Inventory { .. }) {
        return Err(uncertain(&journal));
    }
    let stage = sibling(dir, &format!("stage.{}.{}", record.pid, record.seq))?;
    let backup = sibling(dir, &format!("bak.{}.{}", record.pid, record.seq))?;
    let current = snapshot(dir)?;
    let saved = snapshot(&backup)?;
    if current.as_ref() == Some(&record.next) && plain_metadata(&stage)?.is_none() {
        // A missing file after publication must never cost us the good backup.
        // Leave ambiguous trees intact unless we have a verified previous copy.
        if let Err(e) = ownership::check_complete(dir) {
            if saved.is_none() || saved != record.previous {
                return Err(e);
            }
            fs::rename(dir, &stage).map_err(|e| format!("{}: {e}", dir.display()))?;
        } else {
            if saved.is_some() && saved != record.previous && saved != Some(Snapshot::Empty) {
                return Err(uncertain(&backup));
            }
            // Complete the configured mount before retiring the previous copy.
            finish()?;
            if saved.is_some() && saved == record.previous {
                ownership::clear_backup(&backup)?;
            }
            return remove_journal(&journal);
        }
    }
    if saved.is_some() {
        if saved != record.previous || plain_metadata(dir)?.is_some() {
            return Err(uncertain(&backup));
        }
        fs::rename(&backup, dir).map_err(|e| format!("{}: {e}", backup.display()))?;
    } else if current != record.previous {
        return Err(uncertain(&journal));
    }
    // A previous recovery can have been interrupted just after removing the
    // stage inventory. Do not remove an unrelated (even empty) directory.
    if let Some(staged) = snapshot(&stage)? {
        if staged == record.next {
            ownership::clear_backup(&stage)?;
        } else if staged != Snapshot::Empty {
            return Err(uncertain(&stage));
        }
    }
    remove_journal(&journal)
}

pub(crate) struct Prepared {
    dir: PathBuf,
    stage: PathBuf,
    backup: PathBuf,
    journal: PathBuf,
    record: Journal,
    count: usize,
    staged: bool,
}

impl Drop for Prepared {
    fn drop(&mut self) {
        // Before the journal exists, cancellation (including a refused restart)
        // is just a discarded stage. Afterwards recovery owns both siblings.
        if self.staged {
            let _ = ownership::clear_backup(&self.stage);
        }
    }
}

pub(crate) fn prepare(plan: &Install) -> Result<Prepared, String> {
    static SEQ: AtomicU64 = AtomicU64::new(0);
    let dir = &plan.mod_dir;
    recover(dir)?;
    let previous = snapshot(dir)?;
    if let Some(parent) = dir.parent().filter(|p| !p.as_os_str().is_empty()) {
        fs::create_dir_all(parent).map_err(|e| format!("{}: {e}", parent.display()))?;
    }
    let pid = std::process::id();
    let (seq, stage, backup) = loop {
        let seq = SEQ.fetch_add(1, Ordering::Relaxed);
        let stage = sibling(dir, &format!("stage.{pid}.{seq}"))?;
        let backup = sibling(dir, &format!("bak.{pid}.{seq}"))?;
        if plain_metadata(&backup)?.is_some() {
            continue;
        }
        match fs::create_dir(&stage) {
            Ok(()) => break (seq, stage, backup),
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => continue,
            Err(e) => return Err(format!("{}: {e}", stage.display())),
        }
    };
    let built = super::stage(plan, &stage).and_then(|count| {
        let next = snapshot(&stage)?.ok_or_else(|| uncertain(&stage))?;
        Ok((count, next))
    });
    let (count, next) = built.inspect_err(|_| {
        // This directory was created exclusively above, with no pre-existing files.
        let _ = fs::remove_dir_all(&stage);
    })?;
    Ok(Prepared {
        dir: dir.clone(),
        stage,
        backup,
        journal: sibling(dir, "install.json")?,
        record: Journal {
            format: FORMAT.into(),
            pid,
            seq,
            previous,
            next,
        },
        count,
        staged: true,
    })
}

impl Prepared {
    fn begin(&mut self) -> Result<(), String> {
        if plain_metadata(&self.journal)?.is_some()
            || plain_metadata(&self.backup)?.is_some()
            || snapshot(&self.dir)? != self.record.previous
            || snapshot(&self.stage)?.as_ref() != Some(&self.record.next)
        {
            return Err(uncertain(&self.dir));
        }
        ownership::check_complete(&self.stage)?;
        let bytes = serde_json::to_vec(&self.record).map_err(|e| e.to_string())?;
        crate::config::atomic_write(&self.journal, &bytes)?;
        self.staged = false;
        Ok(())
    }

    #[cfg(test)]
    pub(crate) fn publish(self) -> Result<(usize, Option<String>), String> {
        self.publish_with(|| Ok(()))
    }

    /// The mount is updated only after both renames. Keep the previous
    /// directory and journal until the last fallible edit has succeeded.
    pub(crate) fn publish_with(
        mut self,
        commit: impl FnOnce() -> Result<(), String>,
    ) -> Result<(usize, Option<String>), String> {
        self.begin()?;
        let swap = || {
            if self.record.previous.is_some() {
                fs::rename(&self.dir, &self.backup)?;
            }
            fs::rename(&self.stage, &self.dir)
        };
        if let Err(e) = swap() {
            let err = format!("{}: {e}", self.dir.display());
            return match recover(&self.dir) {
                Ok(()) => Err(err),
                Err(rollback) => Err(crate::trf!(
                    "{err}. Не удалось восстановить {}: {rollback}",
                    "{err}. Could not restore {}: {rollback}",
                    self.backup.display()
                )),
            };
        }
        if let Err(e) = commit() {
            let rollback = fs::rename(&self.dir, &self.stage)
                .map_err(|e| format!("{}: {e}", self.dir.display()))
                .and_then(|_| recover(&self.dir));
            return match rollback {
                Ok(()) => Err(e),
                Err(rollback) => Err(crate::trf!(
                    "{e}. Не удалось восстановить {}: {rollback}",
                    "{e}. Could not restore {}: {rollback}",
                    self.backup.display()
                )),
            };
        }
        let mut warnings = Vec::new();
        if self.record.previous.is_some() {
            if let Err(e) = ownership::clear_backup(&self.backup) {
                warnings.push(format!("{}: {e}", self.backup.display()));
            }
        }
        if let Err(e) = remove_journal(&self.journal) {
            warnings.push(e);
        }
        Ok((
            self.count,
            (!warnings.is_empty()).then(|| warnings.join("\n")),
        ))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::file_tests::Fixture;

    #[test]
    fn restart_recovers_before_between_and_after_directory_renames() {
        let f = Fixture::new();
        for boundary in 0..=3 {
            let mut plan = f.plan();
            plan.mod_dir = f.game.join(format!("mods{boundary}"));
            prepare(&plan).unwrap().publish().unwrap();
            fs::write(&plan.files[0].1, b"replacement").unwrap();
            let mut job = prepare(&plan).unwrap();
            job.begin().unwrap();
            if boundary >= 1 {
                fs::rename(&job.dir, &job.backup).unwrap();
            }
            if boundary >= 2 {
                fs::rename(&job.stage, &job.dir).unwrap();
            }
            if boundary >= 3 {
                ownership::clear_backup(&job.backup).unwrap();
            }
            let paths = [job.stage.clone(), job.backup.clone(), job.journal.clone()];
            drop(job);
            for _ in 0..2 {
                crate::mount::recover(&f.exe, &plan.mod_dir).unwrap();
                let expected: &[u8] = if boundary < 2 {
                    b"item"
                } else {
                    b"replacement"
                };
                assert_eq!(
                    fs::read(plan.mod_dir.join("models/item.bin")).unwrap(),
                    expected
                );
                assert!(paths.iter().all(|p| !p.exists()));
            }
        }
    }

    #[test]
    fn first_install_recovers_on_either_side_of_publication() {
        let f = Fixture::new();
        let plan = f.plan();
        for committed in [false, true] {
            let mut job = prepare(&plan).unwrap();
            job.begin().unwrap();
            if committed {
                fs::rename(&job.stage, &job.dir).unwrap();
            }
            recover(&job.dir).unwrap();
            assert_eq!(job.dir.exists(), committed);
            assert!(!job.stage.exists() && !job.journal.exists());
        }
    }

    #[test]
    fn changed_backup_and_foreign_journal_are_never_removed() {
        let f = Fixture::new();
        let plan = f.plan();
        prepare(&plan).unwrap().publish().unwrap();
        let mut job = prepare(&plan).unwrap();
        job.begin().unwrap();
        fs::rename(&job.dir, &job.backup).unwrap();
        fs::rename(&job.stage, &job.dir).unwrap();
        let keep = job.backup.join("keep.txt");
        fs::write(&keep, b"user").unwrap();
        assert!(recover(&job.dir).is_err());
        assert_eq!(fs::read(keep).unwrap(), b"user");
        fs::write(&job.journal, b"unrelated").unwrap();
        assert!(prepare(&plan).is_err());
        assert_eq!(fs::read(&job.journal).unwrap(), b"unrelated");
    }

    #[test]
    fn changed_destination_blocks_commit_and_drops_private_stage() {
        let f = Fixture::new();
        let plan = f.plan();
        let job = prepare(&plan).unwrap();
        let stage = job.stage.clone();
        fs::create_dir(&job.dir).unwrap();
        let keep = job.dir.join("keep.txt");
        fs::write(&keep, b"user").unwrap();
        assert!(job.publish().is_err());
        assert_eq!(fs::read(keep).unwrap(), b"user");
        assert!(!stage.exists());
        assert!(super::super::sources(&plan, 1).is_err());
    }

    #[test]
    fn incomplete_stage_or_live_directory_never_replaces_the_only_good_copy() {
        let f = Fixture::new();
        let plan = f.plan();
        prepare(&plan).unwrap().publish().unwrap();
        fs::write(&plan.files[0].1, b"replacement").unwrap();
        let stage = prepare(&plan).unwrap();
        fs::remove_file(stage.stage.join("models/item.bin")).unwrap();
        assert!(stage.publish().is_err());
        let mut job = prepare(&plan).unwrap();
        job.begin().unwrap();
        fs::rename(&job.dir, &job.backup).unwrap();
        fs::rename(&job.stage, &job.dir).unwrap();
        fs::remove_file(job.dir.join("models/item.bin")).unwrap();
        recover(&job.dir).unwrap();
        assert_eq!(fs::read(job.dir.join("models/item.bin")).unwrap(), b"item");
        assert!(!job.journal.exists());
    }

    #[test]
    fn failed_mount_rolls_back_both_first_install_and_replacement() {
        let f = Fixture::new();
        let plan = f.plan();
        for previous in [false, true] {
            if previous {
                prepare(&plan).unwrap().publish().unwrap();
            }
            let job = prepare(&plan).unwrap();
            let err = job.publish_with(|| Err("mount error".into())).unwrap_err();
            assert_eq!(err, "mount error");
            assert_eq!(plan.mod_dir.exists(), previous);
            assert!(!sibling(&plan.mod_dir, "install.json").unwrap().exists());
        }
    }

    #[test]
    fn startup_resumes_mount_before_retiring_the_previous_preset() {
        let f = Fixture::new();
        let plan = f.plan();
        let cfg = crate::config::Config {
            dota_path: f.exe.clone(),
            memory_swap: false,
            file_mount: crate::config::FileMountMode::GameInfo,
            ..Default::default()
        };
        let info = f.game.join("dota/gameinfo.gi");
        fs::write(&info, b"invalid").unwrap();
        prepare(&plan).unwrap().publish().unwrap();
        fs::write(&plan.files[0].1, b"replacement").unwrap();
        let mut job = prepare(&plan).unwrap();
        job.begin().unwrap();
        fs::rename(&job.dir, &job.backup).unwrap();
        fs::rename(&job.stage, &job.dir).unwrap();
        assert!(crate::mount::recover_startup(&cfg).is_err());
        assert!(job.journal.exists() && job.backup.exists());
        fs::write(&info, "SearchPaths\n{\n Game dota\n}\n").unwrap();
        crate::mount::recover_startup(&cfg).unwrap();
        crate::mount::recover_startup(&cfg).unwrap();
        assert_eq!(
            fs::read_to_string(&info)
                .unwrap()
                .matches("dota_skins/")
                .count(),
            1
        );
        assert_eq!(
            fs::read(job.dir.join("models/item.bin")).unwrap(),
            b"replacement"
        );
        assert!(!job.journal.exists() && !job.backup.exists());
    }

    #[test]
    fn legacy_install_upgrades_and_uninstalls_while_rejecting_foreign_files() {
        let f = Fixture::new();
        let plan = f.plan();
        fs::create_dir_all(plan.mod_dir.join("models/legacy")).unwrap();
        fs::write(plan.mod_dir.join("installed.txt"), b"skin_old\n").unwrap();
        fs::write(plan.mod_dir.join("models/legacy/old.vmdl_c"), b"old").unwrap();
        let mut fake_vpk = Vec::new();
        fake_vpk.extend_from_slice(&0x55aa_1234u32.to_le_bytes());
        fake_vpk.extend_from_slice(&2u32.to_le_bytes());
        fake_vpk.extend_from_slice(&0u32.to_le_bytes());
        fake_vpk.extend_from_slice(&[0u8; 16]);
        fs::write(plan.mod_dir.join("pak01_dir.vpk"), &fake_vpk).unwrap();

        // Upgrading a pre-inventory folder succeeds and writes the new inventory.
        prepare(&plan).unwrap().publish().unwrap();
        assert!(plan.mod_dir.join(ownership::INDEX).exists());
        assert!(!plan.mod_dir.join("pak01_dir.vpk").exists());
        assert_eq!(
            fs::read(plan.mod_dir.join("models/item.bin")).unwrap(),
            b"item"
        );

        // Clearing a pre-inventory loose-file folder removes all owned legacy files.
        let legacy_dir = f.game.join("dota_skins_legacy");
        fs::create_dir_all(legacy_dir.join("models/sub")).unwrap();
        fs::write(legacy_dir.join("installed.txt"), b"skin_old\n").unwrap();
        fs::write(legacy_dir.join("models/sub/mesh.vmdl_c"), b"mesh").unwrap();
        ownership::clear_mod(&legacy_dir).unwrap();
        assert!(!legacy_dir.exists());

        // Foreign files alongside installed.txt must still be rejected for both replace and clear.
        let foreign_dir = f.game.join("dota_skins_foreign");
        fs::create_dir_all(&foreign_dir).unwrap();
        fs::write(foreign_dir.join("installed.txt"), b"skin_old\n").unwrap();
        fs::write(foreign_dir.join("user_notes.txt"), b"keep me").unwrap();
        assert!(ownership::check_mod_ownership(&foreign_dir).is_err());
        assert!(ownership::clear_mod(&foreign_dir).is_err());
        assert!(foreign_dir.join("user_notes.txt").exists());
    }
}
