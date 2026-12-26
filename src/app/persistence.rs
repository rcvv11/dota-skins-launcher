use super::*;

#[derive(Default)]
pub(super) struct ConfigSaves {
    pub(super) save_at: Option<Instant>,
    pub(super) error: Option<String>,
    pub(super) confirm_discard: bool,
    pub(super) discarded: bool,
}

impl ConfigSaves {
    pub(super) fn debounce(&mut self, now: Instant) {
        // Keep a pending retry. A conflicting snapshot requires user action.
        if self.error.is_none() {
            self.save_at = Some(now + Duration::from_secs(2));
        }
    }

    fn record(
        &mut self,
        result: Result<(), config::SaveError>,
        now: Instant,
    ) -> Result<(), String> {
        self.save_at = None;
        match result {
            Ok(()) => {
                self.error = None;
                self.confirm_discard = false;
                Ok(())
            }
            Err(error) => {
                if matches!(error, config::SaveError::Io(_)) {
                    self.save_at = Some(now + Duration::from_secs(5));
                }
                let message = String::from(error);
                self.error = Some(message.clone());
                Err(message)
            }
        }
    }
}

impl LauncherApp {
    pub(super) fn persist_config(&mut self) -> Result<(), String> {
        self.persist
            .saves
            .record(config::save_config(&self.config), Instant::now())?;
        self.persist.store.set_config(self.config.clone());
        Ok(())
    }

    pub(super) fn autosave_config(&mut self) {
        let retry = self.persist.saves.error.as_deref() == Some(&self.status.1);
        if let Err(e) = self.persist_config() {
            self.set_status(StatusKind::Error, e);
        } else if retry {
            self.set_status(
                StatusKind::Ok,
                crate::tr!("Настройки сохранены.", "Settings saved."),
            );
        }
    }

    pub(super) fn poll_config(&mut self, ctx: &egui::Context) {
        if self.persist.saves.discarded {
            return;
        }
        let close = ctx.input(|i| i.viewport().close_requested());
        if close && self.runtime.busy() {
            ctx.send_viewport_cmd(egui::ViewportCommand::CancelClose);
            self.set_status(
                StatusKind::Warn,
                crate::tr!(
                    "Дождитесь окончания операции перед закрытием.",
                    "Wait for the current operation to finish before closing."
                ),
            );
        } else if close {
            if self.persist_config().is_err() {
                ctx.send_viewport_cmd(egui::ViewportCommand::CancelClose);
                self.persist.saves.confirm_discard = true;
            }
        } else if self
            .persist
            .saves
            .save_at
            .is_some_and(|at| Instant::now() >= at)
        {
            self.autosave_config();
            ctx.request_repaint();
        }
        if let Some(at) = self.persist.saves.save_at {
            ctx.request_repaint_after(at.saturating_duration_since(Instant::now()));
        }
        self.discard_dialog(ctx);
    }

    /// The folder, mount method, and switch to file mode are a single transaction. A
    /// rejected candidate never becomes a later autosave or a background job's config.
    pub(super) fn save_file_mode(&mut self, target_mount: Option<config::FileMountMode>) {
        let mut candidate = self.config.clone();
        candidate.memory_swap = false;
        candidate.swap_mode_chosen = true;
        if let Some(m) = target_mount {
            candidate.file_mount = m;
        }
        candidate.mod_dir.clone_from(&self.persist.mod_dir_draft);
        let now = config::resolve_mod_dir(&candidate);
        let save = || config::save_config(&candidate).map_err(String::from);
        let uses_gameinfo = candidate.file_mount == config::FileMountMode::GameInfo;
        let remount = uses_gameinfo
            && !candidate.dota_path.is_empty()
            && (now != self.persist.mounted_mod_dir || self.config.memory_swap);
        let result = if remount {
            let Some(_guard) = self.game_file_guard() else {
                self.persist.mod_dir_draft.clone_from(&self.config.mod_dir);
                return;
            };
            let old = &self.persist.mounted_mod_dir;
            let previous = (!old.as_os_str().is_empty()
                && self.persist.applied_dota_path == candidate.dota_path)
                .then_some(old.as_path());
            crate::mount::remount_with(&candidate.dota_path, previous, &now, save).map(|_| ())
        } else {
            save()
        };
        match result {
            Ok(()) => {
                if remount {
                    self.persist.mounted_mod_dir = now;
                } else if !uses_gameinfo {
                    self.persist.mounted_mod_dir.clear();
                }
                self.config = candidate;
                self.persist.store.set_config(self.config.clone());
                self.persist.saves = ConfigSaves::default();
                self.runtime
                    .fs_probe
                    .refresh_lang_pak(&self.config.dota_path);
                self.trigger_patch_check(false);
                self.set_status(
                    StatusKind::Ok,
                    crate::tr!("Настройки сохранены.", "Settings saved."),
                );
            }
            Err(e) => {
                self.persist.mod_dir_draft.clone_from(&self.config.mod_dir);
                self.set_status(
                    StatusKind::Error,
                    crate::trf!(
                        "Настройки файлового режима не сохранены. {e}",
                        "File mode settings were not saved. {e}"
                    ),
                );
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use config::SaveError;

    #[test]
    fn failed_save_retries_only_transient_errors_and_clears_on_success() {
        let mut saves = ConfigSaves::default();
        let now = Instant::now();
        saves.debounce(now);
        assert!(saves
            .record(Err(SaveError::Io("busy".into())), now)
            .is_err());
        assert_eq!(saves.error.as_deref(), Some("busy"));
        let retry = now + Duration::from_secs(5);
        saves.debounce(now);
        assert_eq!(saves.save_at, Some(retry));
        assert!(saves
            .record(Err(SaveError::Blocked("changed".into())), retry)
            .is_err());
        saves.debounce(retry);
        assert_eq!(saves.error.as_deref(), Some("changed"));
        assert!(saves.save_at.is_none());
        saves.confirm_discard = true;
        saves.record(Ok(()), retry).unwrap();
        assert!(saves.error.is_none());
        assert!(saves.save_at.is_none());
        assert!(!saves.confirm_discard);
    }
}
