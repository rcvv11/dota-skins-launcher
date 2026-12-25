//! Copy, validation and obsolete-file cleanup run off the UI thread. The UI
//! owns publication, so it can reject stale results and serialize map changes.
use std::sync::mpsc::{self, Sender, TryRecvError};

use super::*;
use catalog::FileMap;

type Report = (StatusKind, String);
type Cleanup = (Vec<FileMap>, config::CustomFiles);
type Reply = Sender<Result<Cleanup, String>>;

enum Event {
    Ready(Vec<FileMap>, Reply),
    Finished(Report),
}

pub(super) struct ImportTask {
    id: String,
    catalog_rev: u64,
    progress: Arc<attach::Progress>,
    events: Receiver<Event>,
    finishing: bool,
    published_paths: Option<Vec<String>>,
    _guard: std::sync::MutexGuard<'static, ()>,
}

impl ImportTask {
    pub(super) fn show(&self, ui: &mut egui::Ui) {
        let (copied, total) = self.progress.bytes();
        ui.horizontal(|ui| {
            if self.finishing {
                ui.label(crate::tr!("Завершение импорта…", "Finishing import…"));
            } else if self.progress.cancelled() {
                ui.label(crate::tr!("Отмена импорта…", "Cancelling import…"));
            } else {
                if ui.small_button(crate::tr!("Отмена", "Cancel")).clicked() {
                    self.progress.cancel();
                }
                if total == 0 {
                    ui.label(crate::tr!("Подготовка импорта…", "Preparing import…"));
                } else {
                    ui.label(crate::tr!("Импорт", "Import"));
                    ui.add(egui::ProgressBar::new(copied as f32 / total as f32).show_percentage());
                }
            }
        });
    }
}

fn worker(
    id: String,
    model: Option<String>,
    paths: Vec<PathBuf>,
    progress: &attach::Progress,
    events: &Sender<Event>,
    ctx: &egui::Context,
) -> Report {
    if let Err(e) = config::check_custom_writable() {
        return (StatusKind::Error, e);
    }
    let outcome = attach::import(&id, model.as_deref(), &paths, progress);
    finish(outcome, events, ctx, attach::remove_unused)
}

fn finish(
    outcome: attach::Outcome,
    events: &Sender<Event>,
    ctx: &egui::Context,
    cleanup: impl FnOnce(&[FileMap], &config::CustomFiles) -> Vec<String>,
) -> Report {
    let (tx, rx) = mpsc::channel();
    let result = if events.send(Event::Ready(outcome.added.clone(), tx)).is_ok() {
        ctx.request_repaint();
        rx.recv().ok()
    } else {
        None
    };
    let (obsolete, current) = match result {
        Some(Ok(cleanup)) => cleanup,
        rejected => {
            // These immutable copies never reached the mapping file.
            let mut errors = cleanup(&outcome.added, &config::CustomFiles::new());
            if let Some(Err(e)) = rejected {
                errors.insert(0, e);
            }
            if errors.is_empty() {
                return (
                    StatusKind::Warn,
                    crate::tr!("Импорт отменён.", "Import cancelled.").into(),
                );
            }
            return (StatusKind::Error, errors.join("; "));
        }
    };
    let added = outcome.added.len();
    let mut errors = outcome.errors;
    errors.extend(cleanup(&obsolete, &current));
    if errors.is_empty() {
        (
            StatusKind::Ok,
            crate::trf!("Добавлено файлов: {added}", "Files added: {added}"),
        )
    } else {
        (
            StatusKind::Warn,
            crate::trf!(
                "Добавлено файлов: {added}. Ошибки: {}",
                "Files added: {added}. Errors: {}",
                errors.join("; ")
            ),
        )
    }
}

/// Dropping the reply before publication tells the worker to discard its copies.
fn acknowledge(
    reply: Reply,
    progress: &attach::Progress,
    stale: bool,
    publish: impl FnOnce() -> Result<Cleanup, String>,
) {
    if progress.cancelled() {
        return;
    }
    let result = if stale {
        Err(crate::tr!(
            "Каталог изменился во время импорта. Повторите добавление файлов.",
            "The catalog changed during import. Please add the files again."
        )
        .into())
    } else {
        publish()
    };
    let _ = reply.send(result);
}

impl LauncherApp {
    pub(super) fn attach_files(&mut self, ctx: &egui::Context, id: &str, paths: Vec<PathBuf>) {
        if paths.is_empty() {
            return;
        }
        let Some(guard) = self.game_file_guard() else {
            return;
        };
        let Some(item) = self.catalog.get(id) else {
            return;
        };
        let model = item.model.clone();
        let ctx = ctx.clone();
        let (tx, events) = mpsc::channel();
        let progress = Arc::new(attach::Progress::default());
        let background = Arc::clone(&progress);
        let target = id.to_owned();
        if let Err(e) = std::thread::Builder::new()
            .name("file-import".into())
            .spawn(move || {
                let report = worker(target, model, paths, &background, &tx, &ctx);
                let _ = tx.send(Event::Finished(report));
                ctx.request_repaint();
            })
        {
            self.set_status(StatusKind::Error, e.to_string());
            return;
        }
        self.runtime.import = Some(ImportTask {
            id: id.into(),
            catalog_rev: self.catalog_state.rev,
            progress,
            events,
            finishing: false,
            published_paths: None,
            _guard: guard,
        });
    }

    fn publish_import(&mut self, id: &str, added: &[FileMap]) -> Result<Cleanup, String> {
        if added.is_empty() {
            return Ok(Default::default());
        }
        let mut next = self.persist.custom.clone();
        let old = attach::replace_mappings(next.entry(id.to_owned()).or_default(), added);
        // Defer PatchWatcher sync until `ImportTask` finishes and drops `_guard`.
        self.commit_custom_files(next, false)?;
        Ok((old, self.persist.custom.clone()))
    }

    pub(super) fn poll_import(&mut self) {
        let Some(mut task) = self.runtime.import.take() else {
            return;
        };
        match task.events.try_recv() {
            Ok(Event::Ready(added, tx)) => {
                let stale = task.catalog_rev != self.catalog_state.rev
                    || self.catalog.get(&task.id).is_none();
                let mut committed = false;
                acknowledge(tx, &task.progress, stale, || {
                    let res = self.publish_import(&task.id, &added);
                    committed = res.is_ok() && !added.is_empty();
                    res
                });
                if committed {
                    let (paths, _) =
                        crate::update_impact::overridden_paths_checked(&self.assets, &added);
                    task.published_paths = Some(paths);
                }
                task.finishing = true;
            }
            Ok(Event::Finished(report)) => {
                let id = task.id.clone();
                let published = task.published_paths.take();
                // Drop `task` (and its `GAME_FILES` guard) before waking `PatchWatcher`.
                drop(task);
                self.status = report;
                if let Some(paths) = published {
                    self.acknowledge_patch_impact_silent(id, paths);
                }
                return;
            }
            Err(TryRecvError::Disconnected) => {
                self.set_status(
                    StatusKind::Error,
                    crate::tr!("Импорт файлов прерван.", "File import interrupted."),
                );
                return;
            }
            Err(TryRecvError::Empty) => {}
        }
        self.runtime.import = Some(task);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rejected_or_cancelled_import_cleans_only_unpublished_files() {
        for (cancel, stale, save_fails) in [
            (true, false, false),
            (false, true, false),
            (false, false, true),
            (false, false, false),
        ] {
            let (events, rx) = mpsc::channel();
            let accepted = !cancel && !stale && !save_fails;
            let worker = std::thread::spawn(move || {
                let new = FileMap {
                    from: "new".into(),
                    to: "target".into(),
                };
                let staged = attach::Outcome {
                    added: vec![new],
                    errors: vec![],
                };
                finish(
                    staged,
                    &events,
                    &egui::Context::default(),
                    |obsolete, current| {
                        if accepted {
                            assert_eq!(obsolete[0].from, "old");
                            assert_eq!(current["item"][0].from, "new");
                        } else {
                            assert_eq!(obsolete[0].from, "new");
                            assert!(current.is_empty());
                        }
                        vec![]
                    },
                )
            });
            let Event::Ready(files, reply) = rx.recv_timeout(Duration::from_secs(5)).unwrap()
            else {
                panic!()
            };
            let progress = attach::Progress::default();
            if cancel {
                progress.cancel();
            }
            acknowledge(reply, &progress, stale, || {
                assert!(!cancel && !stale);
                if save_fails {
                    return Err("locked".into());
                }
                let old = FileMap {
                    from: "old".into(),
                    to: "target".into(),
                };
                Ok((
                    vec![old],
                    config::CustomFiles::from([("item".into(), files)]),
                ))
            });
            let (status, _) = worker.join().unwrap();
            assert_eq!(matches!(status, StatusKind::Ok), accepted);
            assert_eq!(matches!(status, StatusKind::Warn), cancel);
        }
    }
}
