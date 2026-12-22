//! Windows will not atomically replace an executable while the process still
//! uses it. Run a verified copy of this build after the UI has saved its state.
//! No target paths come from command-line arguments or from the journal.
use super::checksum::parse_hex_32;
use super::transaction::{Update, HELPER};
use std::fmt::Write;
use std::os::windows::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::Command;

const SWITCH: &str = "--finish-launcher-update";

fn invalid() -> String {
    crate::tr!(
        "Некорректный запрос на установку обновления",
        "Invalid launcher update request"
    )
    .into()
}

pub fn spawn_install_helper(digest: &[u8; 32]) -> Result<(), String> {
    let exe = std::env::current_exe().map_err(|e| e.to_string())?;
    let update = Update::load(&exe, Some(*digest))?;
    let _locked = update.verify_helper()?;
    let mut hex = String::with_capacity(64);
    for b in digest {
        let _ = write!(hex, "{b:02x}");
    }
    Command::new(update.helper())
        .arg(SWITCH)
        .arg(std::process::id().to_string())
        .arg(hex)
        .arg(crate::i18n::code())
        .creation_flags(0x0800_0000)
        .spawn()
        .map_err(|e| e.to_string())?;
    Ok(())
}

fn target(helper: &Path) -> Result<PathBuf, String> {
    if helper.file_name().and_then(|n| n.to_str()) != Some(HELPER) {
        return Err(invalid());
    }
    let stage = helper.parent().ok_or_else(invalid)?;
    let dir = stage.parent().ok_or_else(invalid)?;
    let (name, id) = stage
        .file_name()
        .and_then(|n| n.to_str())
        .and_then(|n| n.strip_prefix('.'))
        .and_then(|n| n.strip_suffix(".update"))
        .and_then(|n| n.rsplit_once('.'))
        .ok_or_else(invalid)?;
    if id.len() != 32
        || !id.bytes().all(|b| b.is_ascii_hexdigit())
        || name.contains(['/', '\\', ':'])
        || !name.to_ascii_lowercase().ends_with(".exe")
    {
        return Err(invalid());
    }
    Ok(dir.join(name))
}

fn finish(parent: u32, digest: [u8; 32]) -> Result<(), String> {
    let helper = std::env::current_exe().map_err(|e| e.to_string())?;
    let exe = target(&helper)?;
    if parent == 0 || parent == std::process::id() {
        return Err(invalid());
    }
    // Keep the UI's single-instance mutex until the parent really exits.
    // A parent that has already exited no longer has a waitable handle.
    crate::win::wait_for_process_exit(parent);
    // A competing normal launch can win the handoff. It will see the original
    // pair and retire the pending transaction. Never publish concurrently.
    if !crate::win::single_instance(crate::WINDOW_TITLE) {
        return Ok(());
    }
    let update = Update::load(&exe, Some(digest))?;
    if update.helper() != helper {
        return Err(invalid());
    }
    super::check_dota_closed()?;
    update.publish()?;
    let _locked = update.verify_installed()?;
    crate::win::release_single_instance();
    Command::new(&exe).spawn().map_err(|e| {
        crate::trf!(
            "Обновление установлено. Запустите лаунчер вручную: {e}",
            "Update installed. Please start the launcher manually: {e}"
        )
    })?;
    Ok(())
}

pub fn run_install_helper() -> bool {
    let mut args = std::env::args().skip(1);
    if args.next().as_deref() != Some(SWITCH) {
        return false;
    }
    let pid = args.next().and_then(|p| p.parse::<u32>().ok());
    let digest = args.next().and_then(|s| parse_hex_32(&s));
    crate::i18n::set(&args.next().unwrap_or_default());
    let result = match (pid, digest, args.next()) {
        (Some(pid), Some(digest), None) => finish(pid, digest),
        _ => Err(invalid()),
    };
    if let Err(e) = result {
        rfd::MessageDialog::new()
            .set_title(crate::WINDOW_TITLE)
            .set_level(rfd::MessageLevel::Error)
            .set_description(&e)
            .show();
    }
    true
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn helper_derives_only_a_sibling_launcher_name() {
        let dir = std::env::temp_dir();
        let id = crate::update::random_hex_16();
        let valid = dir.join(format!(".my.launcher.exe.{id}.update"));
        assert_eq!(
            target(&valid.join(HELPER)).unwrap(),
            dir.join("my.launcher.exe")
        );
        assert!(target(&valid.join("other.exe")).is_err());
        for name in [
            format!(".my.dll.{id}.update"),
            format!(".C:foreign.exe.{id}.update"),
            ".my.exe.invalid.update".into(),
        ] {
            assert!(target(&dir.join(name).join(HELPER)).is_err());
        }
    }
}
