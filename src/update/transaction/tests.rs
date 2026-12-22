use super::*;
use crate::update::tests::pe;

struct Case {
    _dir: TempDirGuard,
    txn: Update,
}

impl Case {
    fn new(had_dll: bool) -> Self {
        let dir = super::super::create_private_stage_dir(&std::env::temp_dir()).unwrap();
        let exe = dir.join("test.launcher.exe");
        let dll = dir.join(crate::inject::DLL_NAME);
        fs::write(&exe, pe(1)).unwrap();
        if had_dll {
            fs::write(&dll, pe(2)).unwrap();
        }
        let next_exe = dir.join("new.exe");
        let next_dll = dir.join("new.dll");
        fs::write(&next_exe, pe(3)).unwrap();
        fs::write(&next_dll, pe(4)).unwrap();
        let id = prepare(&exe, &next_exe, &next_dll).unwrap();
        let txn = Update::load(&exe, Some(id)).unwrap();
        Self {
            _dir: TempDirGuard(dir),
            txn,
        }
    }

    fn assert_pair(&self, new: bool) {
        let t = &self.txn;
        let r = &t.record;
        assert_eq!(
            digest(&t.exe).unwrap(),
            Some(if new { r.new_exe } else { r.old_exe })
        );
        assert_eq!(
            digest(&t.dll).unwrap(),
            if new { Some(r.new_dll) } else { r.old_dll }
        );
    }

    fn recover_twice(&self, new: bool) {
        let t = &self.txn;
        for _ in 0..2 {
            recover(&t.exe, true).unwrap();
            self.assert_pair(new);
            assert!(!t.stage.exists());
            assert!(!pending(&t.exe).exists());
        }
    }
}

#[test]
fn crash_at_each_publication_boundary_keeps_an_exe_and_recovers_the_pair() {
    for had_dll in [false, true] {
        for phase in 0..=2 {
            let case = Case::new(had_dll);
            let t = &case.txn;
            if phase > 0 {
                t.install_dll().unwrap();
            }
            if phase > 1 {
                t.install_exe().unwrap();
            }
            assert!(t.exe.is_file());
            case.recover_twice(phase == 2);
        }
    }
}

#[test]
fn interrupted_rollback_or_retirement_is_retryable() {
    let case = Case::new(true);
    let t = &case.txn;
    t.install_dll().unwrap();
    t.reconcile().unwrap();
    fs::remove_file(t.helper()).unwrap();
    case.recover_twice(false);

    let case = Case::new(true);
    let t = &case.txn;
    t.publish().unwrap();
    let _locked = t.verify_installed().unwrap();
    fs::remove_file(t.helper()).unwrap();
    fs::remove_file(t.stage.join(OLD_DLL)).unwrap();
    fs::remove_dir(&t.stage).unwrap();
    case.recover_twice(true);
}

#[test]
fn blocked_exe_replacement_rolls_back_the_dll_immediately() {
    for had_dll in [false, true] {
        let case = Case::new(had_dll);
        let t = &case.txn;
        let lock = verified(&t.exe, t.record.old_exe, SHARE_READ).unwrap();
        assert!(t.publish().is_err());
        assert!(!t.stage.join(NEXT_DLL).exists());
        case.assert_pair(false);
        drop(lock);
        case.recover_twice(false);
    }
}

#[test]
fn locked_rollback_stays_recoverable() {
    let case = Case::new(true);
    let t = &case.txn;
    t.install_dll().unwrap();
    let lock = verified(&t.dll, t.record.new_dll, SHARE_READ).unwrap();
    assert!(recover(&t.exe, false).is_err());
    assert!(t.stage.join(OLD_DLL).is_file());
    assert!(pending(&t.exe).is_file());
    drop(lock);
    case.recover_twice(false);
}

#[test]
fn edited_dll_backup_or_helper_is_never_used_for_recovery() {
    let case = Case::new(true);
    let t = &case.txn;
    fs::write(t.helper(), pe(9)).unwrap();
    assert!(t.verify_helper().is_err());
    assert!(t.publish().is_err());
    case.assert_pair(false);
    fs::write(t.helper(), pe(1)).unwrap();
    t.install_dll().unwrap();
    let previous = t.stage.join(OLD_DLL);
    fs::write(&previous, pe(10)).unwrap();
    assert!(recover(&t.exe, false).is_err());
    assert_eq!(fs::read(&t.dll).unwrap(), pe(4));
    assert_eq!(fs::read(&previous).unwrap(), pe(10));
    fs::write(&previous, pe(2)).unwrap();
    fs::write(&t.dll, pe(11)).unwrap();
    assert!(recover(&t.exe, false).is_err());
    assert_eq!(fs::read(&t.dll).unwrap(), pe(11));
    assert_eq!(fs::read(previous).unwrap(), pe(2));
}

#[test]
fn pending_metadata_cannot_redirect_recovery_or_accept_a_modified_plan() {
    let case = Case::new(true);
    let t = &case.txn;
    assert!(Update::load(&t.exe, Some([0; 32])).is_err());
    let mut raw = serde_json::to_value(&t.record).unwrap();
    raw["id"] = "../outside".into();
    fs::write(pending(&t.exe), serde_json::to_vec(&raw).unwrap()).unwrap();
    assert!(recover(&t.exe, false).is_err());
    assert!(t.helper().is_file());
    case.assert_pair(false);
}

#[test]
fn cleanup_defers_locked_files_and_keeps_unrelated_files() {
    let case = Case::new(true);
    let t = &case.txn;
    t.publish().unwrap();
    let lock = verified(&t.helper(), t.record.old_exe, SHARE_READ).unwrap();
    recover(&t.exe, false).unwrap();
    assert!(pending(&t.exe).is_file());
    assert!(recover(&t.exe, true).is_err());
    drop(lock);
    let keep = t.stage.join("my-data");
    fs::write(&keep, b"user").unwrap();
    recover(&t.exe, false).unwrap();
    assert_eq!(fs::read(&keep).unwrap(), b"user");
    case.assert_pair(true);
    fs::remove_file(&keep).unwrap();
    case.recover_twice(true);
}

#[test]
fn competing_session_cannot_retire_or_change_an_active_update() {
    let case = Case::new(true);
    let t = &case.txn;
    let active = t.lock_journal().unwrap();
    assert!(recover(&t.exe, false).is_err());
    assert!(t.publish().is_err());
    assert!(fs::remove_file(pending(&t.exe)).is_err());
    case.assert_pair(false);
    drop(active);
    t.publish().unwrap();
    case.recover_twice(true);
}

#[test]
fn orphan_marker_alone_cannot_remove_a_dll() {
    let case = Case::new(false);
    let t = &case.txn;
    t.install_dll().unwrap();
    fs::remove_file(t.helper()).unwrap();
    assert!(recover(&t.exe, false).is_err());
    assert_eq!(fs::read(&t.dll).unwrap(), pe(4));
}
