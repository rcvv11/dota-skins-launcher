use super::*;

#[derive(Clone, Copy, PartialEq, Eq)]
enum ModalChoice {
    Open,
    Cancel,
    Confirm,
}

struct ConfirmModal<'a> {
    id: &'a str,
    width: f32,
    title: &'a str,
    body: &'a str,
    note: Option<(&'a str, Color32)>,
    confirm_icon: Option<Icon>,
    confirm_label: &'a str,
    confirm_kind: Kind,
}

fn confirm_modal(ctx: &egui::Context, modal: &ConfirmModal<'_>) -> ModalChoice {
    let mut choice = if ctx.input(|i| i.key_pressed(egui::Key::Escape)) {
        ModalChoice::Cancel
    } else {
        ModalChoice::Open
    };
    theme::modal(ctx, modal.id, modal.width, |ui| {
        dialog_title(ui, modal.title);
        dialog_text(ui, modal.body, theme::TEXT_DIM);
        if let Some((text, color)) = modal.note {
            dialog_text(ui, text, color);
        }
        ui.add_space(14.0);
        dialog_buttons(ui, |ui| {
            if theme::button(
                ui,
                modal.confirm_icon,
                modal.confirm_label,
                egui::Vec2::ZERO,
                modal.confirm_kind,
            )
            .clicked()
            {
                choice = ModalChoice::Confirm;
            }
            if theme::button(
                ui,
                None,
                crate::tr!("Отмена", "Cancel"),
                egui::Vec2::ZERO,
                Kind::Secondary,
            )
            .clicked()
            {
                choice = ModalChoice::Cancel;
            }
        });
    });
    choice
}

impl LauncherApp {
    pub(super) fn discard_dialog(&mut self, ctx: &egui::Context) {
        if !self.persist.saves.confirm_discard {
            return;
        }
        let Some(error) = &self.persist.saves.error else {
            return;
        };
        match confirm_modal(
            ctx,
            &ConfirmModal {
                id: "discard_config",
                width: 420.0,
                title: crate::tr!("Закрыть без сохранения?", "Close without saving?"),
                body: crate::tr!(
                    "Несохранённые настройки будут потеряны. Нажмите «Отмена», чтобы вернуться в лаунчер и повторить сохранение.",
                    "Unsaved settings will be lost. Select Cancel to return to the launcher and retry saving."
                ),
                note: Some((error, theme::DANGER)),
                confirm_icon: None,
                confirm_label: crate::tr!("Закрыть без сохранения", "Close without saving"),
                confirm_kind: Kind::Danger,
            },
        ) {
            ModalChoice::Confirm if !self.runtime.busy() => {
                self.persist.saves.discarded = true;
                ctx.send_viewport_cmd(egui::ViewportCommand::Close);
            }
            ModalChoice::Cancel | ModalChoice::Confirm => self.persist.saves.confirm_discard = false,
            ModalChoice::Open => {}
        }
    }

    pub(super) fn files_dialog(&mut self, ctx: &egui::Context) {
        if !matches!(self.modals.active, Some(ActiveModal::Files { .. })) {
            return;
        }
        let Some(ActiveModal::Files {
            id,
            donor_draft: mut donor,
        }) = self.modals.active.take()
        else {
            return;
        };
        let Some(skin) = self.catalog.get(&id) else {
            return;
        };
        let name = skin.name.clone();
        let files = skin.files.clone();
        let has_model = skin.model.is_some();
        let slot_label = catalog::slot_label(&skin.slot);
        // Slots without a default file must override whatever model is actually loaded.
        let body = catalog::is_body_slot(&skin.slot);
        let has_default = skin.hero_names().iter().any(|h| {
            self.catalog
                .hero_models
                .get(*h)
                .is_some_and(|hm| body || hm.defaults.contains_key(&skin.slot))
        });
        let needs_target = has_model && !has_default;
        // Items of the same hero and slot that the user could be wearing:
        // picking one of them beats typing a model path by hand.
        let donors: Vec<(String, String)> = if needs_target {
            let mut seen = std::collections::HashSet::new();
            let mut list = Vec::new();
            for h in skin.hero_names() {
                for s in self.catalog.skins_for_hero(h) {
                    if s.id != id
                        && s.slot == skin.slot
                        && s.model.as_deref().is_some_and(|m| !m.trim().is_empty())
                        && seen.insert(s.id.as_str())
                    {
                        list.push((s.name.clone(), s.model.clone().unwrap_or_default()));
                    }
                }
            }
            list
        } else {
            Vec::new()
        };
        let donor_label = donors
            .iter()
            .find(|(_, m)| m.trim() == donor.trim())
            .map(|(n, _)| n.clone());
        let mut picked_donor: Option<String> = None;
        let mut donor_commit = false;
        let mut donor_reset = false;

        // files dropped onto the window while this dialog is open belong to this item
        let dropped: Vec<PathBuf> = ctx.input(|i| {
            i.raw
                .dropped_files
                .iter()
                .filter_map(|f| f.path.clone())
                .collect()
        });
        let hovering = ctx.input(|i| !i.raw.hovered_files.is_empty());

        let mut open = true;
        let mut pick_files = false;
        let mut pick_folder = false;
        let mut remove: Option<catalog::FileMap> = None;
        let mut ack_impact = false;
        let item_impact = self.runtime.patch.impact.affected.get(&id).cloned();
        egui::Window::new(egui::RichText::new(crate::trf!("Свои файлы – {name}", "Own files – {name}")).font(bold_font(13.5)))
            .id(egui::Id::new("own_files"))
            .open(&mut open)
            .collapsible(false)
            .resizable(true)
            .default_size([520.0, 380.0])
            .show(ctx, |ui| {
                if let Some(impact) = &item_impact {
                    egui::Frame::none()
                        .fill(theme::WARN.gamma_multiply(0.11))
                        .rounding(Rounding::same(theme::R_MD))
                        .inner_margin(egui::Margin::symmetric(10.0, 8.0))
                        .show(ui, |ui| {
                            let alert_title = crate::trf!(
                                "Затронут патчем Dota (мод до v{}, сейчас v{})",
                                "Affected by Dota patch (mod before v{}, now v{})",
                                if impact.recorded_version.is_empty() { "?" } else { &impact.recorded_version },
                                if impact.current_version.is_empty() { "?" } else { &impact.current_version },
                            );
                            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                                if theme::button(
                                    ui,
                                    Some(Icon::Check),
                                    crate::tr!("Пометить актуальным", "Mark up to date"),
                                    egui::Vec2::ZERO,
                                    Kind::Secondary,
                                )
                                .clicked()
                                {
                                    ack_impact = true;
                                }
                                ui.with_layout(
                                    egui::Layout::left_to_right(egui::Align::Center),
                                    |ui| {
                                        ui.add(
                                            egui::Label::new(
                                                egui::RichText::new(&alert_title)
                                                    .font(bold_font(12.0))
                                                    .color(theme::WARN),
                                            )
                                            .truncate(),
                                        )
                                        .on_hover_text(&alert_title);
                                    },
                                );
                            });
                            ui.label(
                                egui::RichText::new(crate::trf!(
                                    "Valve обновила стоковые файлы в pak01_dir.vpk, перекрытые этим модом ({}):",
                                    "Valve updated stock files in pak01_dir.vpk overridden by this mod ({}):",
                                    impact.changed_files.len()
                                ))
                                .size(11.0)
                                .color(theme::TEXT_DIM),
                            );
                            for cf in impact.changed_files.iter().take(6) {
                                ui.label(
                                    egui::RichText::new(format!("• {}", cf.path))
                                        .monospace()
                                        .size(10.5)
                                        .color(theme::TEXT),
                                );
                            }
                            if impact.changed_files.len() > 6 {
                                ui.label(
                                    egui::RichText::new(crate::trf!(
                                        "… и ещё {} файлов",
                                        "… and {} more files",
                                        impact.changed_files.len() - 6
                                    ))
                                    .size(10.5)
                                    .color(theme::TEXT_FAINT),
                                );
                            }
                        });
                    ui.add_space(6.0);
                }
                ui.label(
                    egui::RichText::new(
                        crate::tr!("Файлы мода для этого предмета. Путь в игре берётся из папок models/, materials/, \
                         particles/… в пути файла. Одиночный .vmdl_c заменяет модель предмета, .vpk \
                         добавляется целиком. При «Применить» всё это попадёт в pak01_dir.vpk.", "Mod files for this item. The in-game path is taken from the models/, materials/, particles/… folders in the file path. A single .vmdl_c replaces the item model, a .vpk is added whole. On «Apply» all of it goes into pak01_dir.vpk."),
                    )
                    .size(11.5)
                    .color(theme::TEXT_DIM),
                );
                ui.add_space(6.0);
                ui.horizontal(|ui| {
                    if self.runtime.busy() { ui.disable(); }
                    if theme::button(ui, Some(Icon::Add), crate::tr!("Добавить файлы…", "Add files…"), egui::Vec2::ZERO, Kind::Secondary).clicked() {
                        pick_files = true;
                    }
                    if theme::button(ui, Some(Icon::Folder), crate::tr!("Добавить папку…", "Add folder…"), egui::Vec2::ZERO, Kind::Secondary).clicked() {
                        pick_folder = true;
                    }
                });
                let hint = if self.runtime.busy() {
                    crate::tr!("Дождитесь завершения текущей операции.", "Wait for the current operation to finish.")
                } else if hovering {
                    crate::tr!("Отпустите файлы, чтобы добавить их", "Release the files to add them")
                } else {
                    crate::tr!("…или перетащите файлы и папки прямо в окно лаунчера", "…or drag files and folders right into the launcher window")
                };
                ui.label(egui::RichText::new(hint).size(11.5).color(if hovering {
                    theme::EQUIPPED
                } else {
                    theme::TEXT_FAINT
                }));
                if !has_model {
                    ui.label(
                        egui::RichText::new(crate::tr!("У предмета нет модели в схеме: одиночный .vmdl_c без пути models/… не подставится.", "The item has no model in the schema: a single .vmdl_c without a models/… path will not be used."))
                            .size(11.0)
                            .color(theme::TEXT_FAINT),
                    );
                }
                if needs_target {
                    ui.add_space(8.0);
                    ui.separator();
                    ui.label(
                        egui::RichText::new(crate::trf!("Слот «{slot_label}»: у героя нет стандартного файла — подменять нечего. \
                             Наденьте в игре любой предмет в этом слоте и укажите его: модель выбранного \
                             предмета запишется по пути надетого, и игра покажет её.", "Slot «{slot_label}»: the hero has no default file, nothing to replace. Equip any item in this slot in the game and pick it here: the selected item's model is written to the equipped item's path, and the game will show it."
                        ))
                        .size(11.0)
                        .color(theme::ACCENT),
                    );
                    if donors.is_empty() {
                        ui.label(
                            egui::RichText::new(
                                crate::tr!("В каталоге нет других предметов этого героя в этом слоте — впишите путь вручную.", "The catalog has no other items of this hero in this slot, type the path by hand."),
                            )
                            .size(11.0)
                            .color(theme::TEXT_FAINT),
                        );
                    } else {
                        let shown = donor_label
                            .clone()
                            .unwrap_or_else(|| crate::tr!("выберите надетый предмет…", "choose the equipped item…").to_string());
                        let width = ui.available_width() - 10.0;
                        theme::combo(ui, "donor_pick", egui::RichText::new(shown).size(12.5), width, |ui| {
                            for (n, m) in &donors {
                                let is_sel = donor_label.as_deref() == Some(n.as_str());
                                if ui.selectable_label(is_sel, egui::RichText::new(n).size(12.5)).clicked() {
                                    picked_donor = Some(m.clone());
                                }
                            }
                        });
                    }
                    ui.horizontal(|ui| {
                        let width = ui.available_width() - 80.0;
                        let resp = theme::input(
                            ui,
                            &mut donor,
                            crate::tr!("или путь вручную: models/items/…/надетый.vmdl", "or a path by hand: models/items/…/equipped.vmdl"),
                            width,
                            None,
                            false,
                        );
                        if resp.lost_focus() {
                            donor_commit = true;
                        }
                        if theme::button(ui, None, crate::tr!("Сброс", "Reset"), egui::Vec2::ZERO, Kind::Ghost).clicked() {
                            donor.clear();
                            donor_reset = true;
                        }
                    });
                    if !donor.trim().is_empty() && !crate::extract::is_model_path(&donor) {
                        ui.label(
                            egui::RichText::new(crate::tr!("Путь должен содержать папку и оканчиваться на .vmdl или .vmdl_c", "The path must contain a folder and end with .vmdl or .vmdl_c"))
                                .size(11.0)
                                .color(theme::DANGER),
                        );
                    }
                }
                ui.add_space(8.0);
                theme::caption(ui, &crate::trf!("Файлы ({})", "Files ({})", files.len()));
                egui::ScrollArea::vertical().max_height(220.0).show(ui, |ui| {
                    if files.is_empty() {
                        ui.label(egui::RichText::new(crate::tr!("Пока пусто", "Empty so far")).color(theme::TEXT_FAINT));
                    }
                    for f in &files {
                        ui.horizontal(|ui| {
                            let target = if f.to.is_empty() {
                                crate::trf!(
                                    "VPK целиком: {}", "Whole VPK: {}",
                                    Path::new(&f.from).file_name().and_then(|n| n.to_str()).unwrap_or("?")
                                )
                            } else {
                                f.to.clone()
                            };
                            if attach::is_custom(f) {
                                if self.runtime.busy() { ui.disable(); }
                                if theme::icon_button_ex(ui, Icon::Close, 22.0, theme::TEXT_FAINT, crate::tr!("Убрать файл", "Remove file")).clicked() {
                                    remove = Some(f.clone());
                                }
                            } else {
                                ui.label(egui::RichText::new(crate::tr!("из каталога", "from the catalog")).size(10.5).color(theme::TEXT_FAINT));
                            }
                            ui.label(egui::RichText::new(target).monospace().size(11.5).color(theme::TEXT));
                        });
                    }
                });
            });

        if pick_files {
            if let Some(paths) = rfd::FileDialog::new()
                .set_title(crate::tr!("Файлы мода", "Mod files"))
                .add_filter(
                    crate::tr!("Файлы Source 2 и VPK", "Source 2 files and VPK"),
                    &[
                        "vpk", "vmdl_c", "vmat_c", "vtex_c", "vpcf_c", "vsnd_c", "vmesh_c",
                        "vanim_c",
                    ],
                )
                .add_filter(crate::tr!("Все файлы", "All files"), &["*"])
                .pick_files()
            {
                self.attach_files(ctx, &id, paths);
            }
        }
        if pick_folder {
            if let Some(dir) = rfd::FileDialog::new()
                .set_title(crate::tr!("Папка мода", "Mod folder"))
                .pick_folder()
            {
                self.attach_files(ctx, &id, vec![dir]);
            }
        }
        if !dropped.is_empty() {
            self.attach_files(ctx, &id, dropped);
        }
        if let Some(f) = remove {
            self.remove_attached(&id, &f);
        }
        if ack_impact {
            self.acknowledge_patch_impact(Some(vec![id.clone()]));
        }
        if let Some(m) = picked_donor {
            donor = m;
            donor_commit = true;
        }
        if needs_target && (donor_commit || donor_reset || !open) {
            let trimmed = donor.trim();
            let valid = trimmed.is_empty() || crate::extract::is_model_path(trimmed);
            if valid {
                let current = self
                    .config
                    .override_targets
                    .get(&id)
                    .cloned()
                    .unwrap_or_default();
                if trimmed != current {
                    if trimmed.is_empty() {
                        self.config.override_targets.remove(&id);
                    } else {
                        self.config
                            .override_targets
                            .insert(id.clone(), trimmed.to_string());
                    }
                    self.autosave_config();
                }
            }
        }
        if open && self.modals.active.is_none() {
            self.modals.active = Some(ActiveModal::Files {
                id,
                donor_draft: donor,
            });
        }
    }

    pub(super) fn update_banner(&mut self, ctx: &egui::Context) {
        if self.runtime.update.dismissed {
            return;
        }
        let Some(rel) = self.runtime.update.available.clone() else {
            return;
        };
        let mut open_release = false;
        let mut start_auto_update = false;
        let mut dismiss = false;
        let installing = self.runtime.update.install.is_some();
        let can_install = !self.runtime.busy() && self.catalog_state.job.is_none();
        let install_msg = self.runtime.update.install_msg.clone();
        egui::TopBottomPanel::top("update_banner")
            .frame(
                egui::Frame::none()
                    .outer_margin(egui::Margin {
                        left: 0.0,
                        right: PANEL_GAP,
                        top: 0.0,
                        bottom: 0.0,
                    })
                    .inner_margin(egui::Margin {
                        left: 20.0,
                        right: 12.0,
                        top: 10.0,
                        bottom: 2.0,
                    }),
            )
            .show_separator_line(false)
            .show(ctx, |ui| {
                egui::Frame::none()
                    .fill(theme::INPUT)
                    .stroke(Stroke::new(1.0_f32, theme::BORDER))
                    .rounding(Rounding::same(theme::R_MD))
                    .inner_margin(egui::Margin::symmetric(14.0, 8.0))
                    .show(ui, |ui| {
                        ui.horizontal(|ui| {
                            ui.set_min_height(30.0);
                            ui.spacing_mut().item_spacing.x = 8.0;

                            let (dot_rect, _) =
                                ui.allocate_exact_size(egui::vec2(8.0, 30.0), Sense::hover());
                            ui.painter()
                                .circle_filled(dot_rect.center(), 3.5, theme::ACCENT);

                            ui.label(
                                egui::RichText::new(crate::tr!(
                                    "Доступна новая версия",
                                    "New version available"
                                ))
                                .font(bold_font(13.0))
                                .color(theme::TEXT),
                            );

                            egui::Frame::none()
                                .fill(theme::SURFACE)
                                .stroke(Stroke::new(1.0_f32, theme::BORDER))
                                .rounding(Rounding::same(theme::R_SM))
                                .inner_margin(egui::Margin::symmetric(7.0, 2.0))
                                .show(ui, |ui| {
                                    ui.label(
                                        egui::RichText::new(&rel.tag)
                                            .font(bold_font(12.0))
                                            .color(theme::TEXT_DIM),
                                    );
                                });

                            ui.with_layout(
                                egui::Layout::right_to_left(egui::Align::Center),
                                |ui| {
                                    ui.spacing_mut().item_spacing.x = 8.0;

                                    let later_resp = ui
                                        .add_enabled_ui(can_install, |ui| {
                                            theme::button(
                                                ui,
                                                None,
                                                crate::tr!("Позже", "Later"),
                                                egui::vec2(0.0, 30.0),
                                                Kind::Secondary,
                                            )
                                        })
                                        .inner;
                                    if later_resp.clicked() && !installing {
                                        dismiss = true;
                                    }

                                    let gh_resp = theme::button(
                                        ui,
                                        None,
                                        crate::tr!("Открыть на GitHub", "Open on GitHub"),
                                        egui::vec2(0.0, 30.0),
                                        Kind::Secondary,
                                    )
                                    .on_hover_text(crate::trf!(
                                        "Установлена v{}",
                                        "Installed v{}",
                                        crate::update::CURRENT_VERSION
                                    ));
                                    if gh_resp.clicked() {
                                        open_release = true;
                                    }

                                    if rel.zip_url.is_some() && rel.sha256_url.is_some() {
                                        let auto_label = if installing {
                                            install_msg.unwrap_or_else(|| {
                                                crate::tr!("Обновление...", "Updating...")
                                                    .to_string()
                                            })
                                        } else {
                                            crate::tr!(
                                                "Обновить и перезапустить",
                                                "Update and restart"
                                            )
                                            .to_string()
                                        };
                                        let auto_resp = ui
                                            .add_enabled_ui(can_install, |ui| {
                                                theme::button(
                                                    ui,
                                                    Some(Icon::Download),
                                                    &auto_label,
                                                    egui::vec2(0.0, 30.0),
                                                    if installing {
                                                        Kind::Secondary
                                                    } else {
                                                        Kind::Brand
                                                    },
                                                )
                                            })
                                            .inner
                                            .on_hover_text(crate::trf!(
                                            "Скачать {} и автоматически перезапустить лаунчер",
                                            "Download {} and automatically restart the launcher",
                                            rel.tag
                                        ));
                                        if auto_resp.clicked() && can_install {
                                            start_auto_update = true;
                                        }
                                    }
                                },
                            );
                        });
                    });
            });
        if open_release {
            crate::win::open_url(&rel.url);
        }
        if start_auto_update {
            if let (Some(zip_url), Some(sha256_url)) = (rel.zip_url, rel.sha256_url) {
                let Some(guard) = self.game_file_guard() else {
                    return;
                };
                self.runtime.update.install_msg =
                    Some(crate::tr!("Подготовка...", "Preparing...").to_string());
                self.runtime.update.install = Some(InstallTask {
                    events: crate::update::spawn_install(ctx.clone(), zip_url, sha256_url),
                    _guard: guard,
                });
            }
        }
        if dismiss {
            self.runtime.update.dismissed = true;
        }
    }

    pub(super) fn dota_update_banner(&mut self, ctx: &egui::Context) {
        let state = self.runtime.fs_probe.steam_update;
        if state == dota::SteamUpdateState::Ready {
            return;
        }
        let (headline, accent, show_steam_btn) = match state {
            dota::SteamUpdateState::Ready => return,
            dota::SteamUpdateState::UpdateRequired => (
                crate::tr!(
                    "Требуется обновление Dota 2 в Steam — обновите игру перед запуском",
                    "Dota 2 update required in Steam — update the game before launching"
                ),
                theme::WARN,
                true,
            ),
            dota::SteamUpdateState::Updating => (
                crate::tr!(
                    "Steam сейчас обновляет или проверяет файлы Dota 2 — запуск временно недоступен",
                    "Steam is updating or verifying Dota 2 files — launch is paused"
                ),
                theme::WARN,
                true,
            ),
            dota::SteamUpdateState::FilesDamaged => (
                crate::tr!(
                    "Файлы Dota 2 повреждены или отсутствуют — проверьте целостность в Steam",
                    "Dota 2 files are missing or damaged — verify game files in Steam"
                ),
                theme::DANGER,
                true,
            ),
        };
        let mut open_steam = false;
        egui::TopBottomPanel::top("dota_update_banner")
            .frame(
                egui::Frame::none()
                    .outer_margin(egui::Margin {
                        left: 0.0,
                        right: PANEL_GAP,
                        top: 0.0,
                        bottom: 0.0,
                    })
                    .inner_margin(egui::Margin {
                        left: 20.0,
                        right: 12.0,
                        top: 8.0,
                        bottom: 2.0,
                    }),
            )
            .show_separator_line(false)
            .show(ctx, |ui| {
                egui::Frame::none()
                    .fill(accent.gamma_multiply(0.12))
                    .rounding(Rounding::same(theme::R_MD))
                    .inner_margin(egui::Margin::symmetric(14.0, 7.0))
                    .show(ui, |ui| {
                        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                            ui.set_min_height(28.0);
                            ui.spacing_mut().item_spacing.x = 8.0;
                            if show_steam_btn
                                && theme::button(
                                    ui,
                                    Some(Icon::Download),
                                    crate::tr!("Открыть Steam", "Open Steam"),
                                    egui::vec2(0.0, 28.0),
                                    Kind::Secondary,
                                )
                                .clicked()
                            {
                                open_steam = true;
                            }
                            ui.with_layout(
                                egui::Layout::left_to_right(egui::Align::Center),
                                |ui| {
                                    ui.spacing_mut().item_spacing.x = 8.0;
                                    let (dot_rect, _) = ui
                                        .allocate_exact_size(egui::vec2(8.0, 28.0), Sense::hover());
                                    ui.painter().circle_filled(dot_rect.center(), 3.5, accent);
                                    ui.add(
                                        egui::Label::new(
                                            egui::RichText::new(headline)
                                                .font(bold_font(12.5))
                                                .color(theme::TEXT),
                                        )
                                        .truncate(),
                                    )
                                    .on_hover_text(headline);
                                },
                            );
                        });
                    });
            });
        if open_steam {
            dota::open_steam_downloads();
        }
    }

    pub(super) fn patch_impact_banner(&mut self, ctx: &egui::Context) {
        if self.runtime.patch.banner_dismissed || self.runtime.patch.impact.affected.is_empty() {
            return;
        }
        let affected_count = self.runtime.patch.impact.affected_count();
        let ver = self
            .runtime
            .patch
            .steam_inf
            .as_ref()
            .map(crate::patch_watch::SteamInf::display_label)
            .filter(|s| !s.is_empty())
            .unwrap_or_default();
        let mut open_settings = false;
        let mut dismiss = false;
        egui::TopBottomPanel::top("patch_impact_banner")
            .frame(
                egui::Frame::none()
                    .outer_margin(egui::Margin {
                        left: 0.0,
                        right: PANEL_GAP,
                        top: 0.0,
                        bottom: 0.0,
                    })
                    .inner_margin(egui::Margin {
                        left: 20.0,
                        right: 12.0,
                        top: 8.0,
                        bottom: 2.0,
                    }),
            )
            .show_separator_line(false)
            .show(ctx, |ui| {
                egui::Frame::none()
                    .fill(theme::WARN.gamma_multiply(0.11))
                    .rounding(Rounding::same(theme::R_MD))
                    .inner_margin(egui::Margin::symmetric(14.0, 7.0))
                    .show(ui, |ui| {
                        let headline = if ver.is_empty() {
                            crate::trf!(
                                "Патч Dota затронул пользовательские моды ({affected_count})",
                                "Dota patch affected custom mods ({affected_count})"
                            )
                        } else {
                            crate::trf!(
                                "Патч Dota {ver} затронул пользовательские моды ({affected_count})",
                                "Dota patch {ver} affected custom mods ({affected_count})"
                            )
                        };
                        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                            ui.set_min_height(28.0);
                            ui.spacing_mut().item_spacing.x = 8.0;
                            if theme::button(
                                ui,
                                None,
                                crate::tr!("Скрыть", "Dismiss"),
                                egui::vec2(0.0, 28.0),
                                Kind::Ghost,
                            )
                            .clicked()
                            {
                                dismiss = true;
                            }
                            if theme::button(
                                ui,
                                Some(Icon::Info),
                                crate::tr!("Подробнее", "Details"),
                                egui::vec2(0.0, 28.0),
                                Kind::Secondary,
                            )
                            .clicked()
                            {
                                open_settings = true;
                            }
                            ui.with_layout(
                                egui::Layout::left_to_right(egui::Align::Center),
                                |ui| {
                                    ui.spacing_mut().item_spacing.x = 8.0;
                                    let (dot_rect, _) = ui
                                        .allocate_exact_size(egui::vec2(8.0, 28.0), Sense::hover());
                                    ui.painter()
                                        .circle_filled(dot_rect.center(), 3.5, theme::WARN);
                                    ui.add(
                                        egui::Label::new(
                                            egui::RichText::new(&headline)
                                                .font(bold_font(12.5))
                                                .color(theme::TEXT),
                                        )
                                        .truncate(),
                                    )
                                    .on_hover_text(&headline);
                                },
                            );
                        });
                    });
            });
        if open_settings {
            self.view = View::Settings;
        }
        if dismiss {
            self.runtime.patch.banner_dismissed = true;
        }
    }

    pub(super) fn swap_mode_dialog(&mut self, ctx: &egui::Context) {
        let Some(ActiveModal::ChooseSwapMode { mut memory_swap }) = self.modals.active.clone()
        else {
            return;
        };
        let dll_found = self.runtime.fs_probe.dll_found;
        let mut confirm =
            !self.persist.saves.confirm_discard && ctx.input(|i| i.key_pressed(egui::Key::Enter));
        theme::modal(ctx, "choose_swap_mode", 580.0, |ui| {
            ui.horizontal(|ui| {
                let (r, _) = ui.allocate_exact_size(egui::vec2(34.0, 34.0), Sense::hover());
                ui.painter().rect(
                    r,
                    Rounding::same(theme::R_MD),
                    theme::SURFACE_HI,
                    Stroke::new(1.0_f32, theme::BORDER_HI),
                );
                theme::paint_icon(ui.painter(), r.center(), Icon::Swap, 16.0, theme::ACCENT_HI);
                ui.add_space(4.0);
                ui.vertical(|ui| {
                    ui.spacing_mut().item_spacing.y = 2.0;
                    ui.label(
                        egui::RichText::new(crate::tr!(
                            "Выберите режим подмены",
                            "Choose swap mode"
                        ))
                        .font(bold_font(17.0))
                        .color(theme::TEXT),
                    );
                    ui.label(
                        egui::RichText::new(crate::tr!(
                            "Как лаунчер будет применять косметику в Dota 2. Режим всегда можно сменить в Настройках.",
                            "How the launcher applies cosmetics in Dota 2. You can always switch later in Settings."
                        ))
                        .size(12.5)
                        .color(theme::TEXT_DIM),
                    );
                });
            });
            ui.add_space(14.0);

            let card_w = ((ui.available_width() - 12.0) / 2.0).max(200.0);
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = 12.0;
                let mem_bullets = [
                    crate::tr!(
                        "Выбор предметов прямо в игре (кнопка «ВЫБРАТЬ»)",
                        "Equip items right inside Dota («SELECT» button)"
                    ),
                    crate::tr!(
                        "Без сборки VPK — запуск сразу с пресетом",
                        "No VPK packing — launches straight with preset"
                    ),
                    crate::tr!(
                        "Внедряет changer.dll в процесс игры (риск VAC)",
                        "Injects changer.dll into the game (VAC risk)"
                    ),
                ];
                let (mem_tag, mem_tag_color) = if dll_found {
                    (crate::tr!("Мгновенно", "Instant"), theme::EQUIPPED)
                } else {
                    (
                        crate::tr!("Нет changer.dll", "No changer.dll"),
                        theme::DANGER,
                    )
                };
                if onboarding_mode_card(
                    ui,
                    &OnboardingModeCard {
                        w: card_w,
                        icon: Icon::Bolt,
                        title: crate::tr!("Подмена в памяти (DLL)", "Memory mode (DLL)"),
                        tag: mem_tag,
                        tag_color: mem_tag_color,
                        bullets: &mem_bullets,
                        active: memory_swap,
                    },
                )
                .clicked()
                {
                    memory_swap = true;
                }

                let file_bullets = [
                    crate::tr!(
                        "Без DLL и правки gameinfo.gi (папка dota_<lang>)",
                        "No DLL or gameinfo.gi edits (dota_<lang> folder)"
                    ),
                    crate::tr!(
                        "Стили, частицы, пустые слоты и свои моды",
                        "Styles, particles, empty slots & custom mods"
                    ),
                    crate::tr!(
                        "Быстрое отключение оверрайдов одной кнопкой (.off)",
                        "Instant one-click overrides toggle (.off)"
                    ),
                ];
                if onboarding_mode_card(
                    ui,
                    &OnboardingModeCard {
                        w: card_w,
                        icon: Icon::Folder,
                        title: crate::tr!("Файловый режим (VPK)", "File mode (VPK)"),
                        tag: crate::tr!("Без DLL", "No DLL"),
                        tag_color: theme::ACCENT_HI,
                        bullets: &file_bullets,
                        active: !memory_swap,
                    },
                )
                .clicked()
                {
                    memory_swap = false;
                }
            });

            ui.add_space(10.0);
            let (hint_text, hint_color) = if memory_swap {
                if dll_found {
                    (
                        crate::tr!(
                            "changer.dll найдена. Запускайте Dota 2 кнопкой лаунчера для применения пресета.",
                            "changer.dll found. Start Dota 2 using the launcher button to apply your preset."
                        ),
                        theme::EQUIPPED,
                    )
                } else {
                    (
                        crate::tr!(
                            "changer.dll не найдена рядом с лаунчером — выберите файловый режим или положите changer.dll рядом с exe.",
                            "changer.dll was not found next to the launcher — pick File mode or place changer.dll beside the exe."
                        ),
                        theme::DANGER,
                    )
                }
            } else {
                (
                    crate::tr!(
                        "Пресет собирается в game\\dota_<lang>\\pakNN_dir.vpk без изменения gameinfo.gi.",
                        "Presets pack into game\\dota_<lang>\\pakNN_dir.vpk without touching gameinfo.gi."
                    ),
                    theme::TEXT_DIM,
                )
            };
            status_line(ui, hint_text, hint_color);

            ui.add_space(14.0);
            dialog_buttons(ui, |ui| {
                if theme::button(
                    ui,
                    Some(Icon::Check),
                    crate::tr!("Продолжить", "Continue"),
                    egui::Vec2::ZERO,
                    Kind::Primary,
                )
                .clicked()
                {
                    confirm = true;
                }
            });
        });

        if confirm {
            self.modals.active = None;
            self.config.memory_swap = memory_swap;
            self.config.swap_mode_chosen = true;
            if !memory_swap {
                self.config.file_mount = config::FileMountMode::LanguageFolder;
            }
            self.autosave_config();
            self.runtime
                .fs_probe
                .refresh_lang_pak(&self.config.dota_path);
            self.trigger_patch_check(false);
            if self.persist.saves.error.is_none() {
                let msg = if memory_swap {
                    crate::tr!(
                        "Выбран режим подмены в памяти (DLL)",
                        "Selected memory swap mode (DLL)"
                    )
                } else {
                    crate::tr!(
                        "Выбран файловый режим (VPK)",
                        "Selected file swap mode (VPK)"
                    )
                };
                self.set_status(StatusKind::Ok, msg);
            }
        } else {
            self.modals.active = Some(ActiveModal::ChooseSwapMode { memory_swap });
        }
    }

    pub(super) fn launch_blocked_dialog(&mut self, ctx: &egui::Context) {
        let Some(ActiveModal::LaunchBlocked {
            title,
            message,
            open_steam,
            just_opened,
        }) = self.modals.active.clone()
        else {
            return;
        };
        // Ignore the Enter keypress on the same frame the Launch button opened this modal.
        let mut close = !just_opened
            && ctx.input(|i| i.key_pressed(egui::Key::Escape) || i.key_pressed(egui::Key::Enter));
        let mut want_steam = false;
        let accent = if open_steam {
            theme::WARN
        } else {
            theme::DANGER
        };
        theme::modal(ctx, "launch_blocked", 440.0, |ui| {
            ui.horizontal(|ui| {
                let (r, _) = ui.allocate_exact_size(egui::vec2(32.0, 32.0), Sense::hover());
                ui.painter().rect_filled(
                    r,
                    Rounding::same(theme::R_MD),
                    accent.gamma_multiply(0.16),
                );
                theme::paint_icon(ui.painter(), r.center(), Icon::Warning, 15.0, accent);
                ui.add_space(4.0);
                ui.label(
                    egui::RichText::new(&title)
                        .font(bold_font(16.0))
                        .color(theme::TEXT),
                );
            });
            ui.add_space(10.0);
            dialog_text(ui, &message, theme::TEXT_DIM);
            ui.add_space(16.0);
            dialog_buttons(ui, |ui| {
                if open_steam
                    && theme::button(
                        ui,
                        Some(Icon::Download),
                        crate::tr!("Открыть Steam", "Open Steam"),
                        egui::Vec2::ZERO,
                        Kind::Primary,
                    )
                    .clicked()
                {
                    want_steam = true;
                    close = true;
                }
                if theme::button(
                    ui,
                    None,
                    crate::tr!("Понятно", "Close"),
                    egui::Vec2::ZERO,
                    if open_steam {
                        Kind::Secondary
                    } else {
                        Kind::Primary
                    },
                )
                .clicked()
                {
                    close = true;
                }
            });
        });
        if want_steam {
            dota::open_steam_downloads();
        }
        if close {
            self.modals.active = None;
        } else if just_opened {
            self.modals.active = Some(ActiveModal::LaunchBlocked {
                title,
                message,
                open_steam,
                just_opened: false,
            });
        }
    }

    pub(super) fn confirm_dialog(&mut self, ctx: &egui::Context) {
        if !matches!(self.modals.active, Some(ActiveModal::ConfirmRestart)) {
            return;
        }
        match confirm_modal(
            ctx,
            &ConfirmModal {
                id: "confirm_restart",
                width: 400.0,
                title: crate::tr!("Перезапустить Dota 2?", "Restart Dota 2?"),
                body: crate::tr!(
                    "Не удалось узнать, идёт ли матч: Dota запущена без параметра \
                     -gamestateintegration (лаунчер добавляет его сам, когда запускает игру).",
                    "Could not tell whether a match is on: Dota was started without -gamestateintegration (the launcher adds it itself when it starts the game)."
                ),
                note: Some((
                    crate::tr!(
                        "Перезапускайте только из главного меню.",
                        "Restart only from the main menu."
                    ),
                    theme::ACCENT_HI,
                )),
                confirm_icon: None,
                confirm_label: crate::tr!("Я в меню, перезапустить", "I am in the menu, restart"),
                confirm_kind: Kind::Primary,
            },
        ) {
            ModalChoice::Confirm => {
                self.modals.active = None;
                self.start_job(ctx, job::Restart::ConfirmedUnknown);
            }
            ModalChoice::Cancel => self.modals.active = None,
            ModalChoice::Open => {}
        }
    }

    pub(super) fn revert_dialog(&mut self, ctx: &egui::Context) {
        if !matches!(self.modals.active, Some(ActiveModal::ConfirmRevert)) {
            return;
        }
        match confirm_modal(
            ctx,
            &ConfirmModal {
                id: "confirm_revert",
                width: 420.0,
                title: crate::tr!("Откатить все изменения?", "Revert everything?"),
                body: crate::tr!(
                    "Лаунчер уберёт всё, что менял в игре: подмены моделей и эффектов (в памяти и файлами), \
                     таблицу предметов для пустых слотов и её строки в gameinfo и dota.signatures, \
                     свои строки в autoexec.cfg и конфиг GSI.",
                    "The launcher takes back everything it changed in the game: model and effect swaps (in memory \
                     and as files), the item table for empty slots with its gameinfo and dota.signatures lines, \
                     its autoexec.cfg lines and the GSI config."
                ),
                note: Some((
                    crate::tr!(
                        "Пресеты и настройки лаунчера останутся.",
                        "Presets and launcher settings stay."
                    ),
                    theme::TEXT_FAINT,
                )),
                confirm_icon: Some(Icon::Revert),
                confirm_label: crate::tr!("Откатить", "Revert"),
                confirm_kind: Kind::Danger,
            },
        ) {
            ModalChoice::Confirm => {
                self.modals.active = None;
                self.revert_all();
            }
            ModalChoice::Cancel => self.modals.active = None,
            ModalChoice::Open => {}
        }
    }

    pub(super) fn preset_dialogs(&mut self, ctx: &egui::Context) {
        match self.modals.active.take() {
            Some(ActiveModal::RenamePreset {
                id,
                mut draft,
                need_focus,
            }) => {
                if self.profile_index_by_id(id).is_some() {
                    let mut cancel = ctx.input(|i| i.key_pressed(egui::Key::Escape));
                    let mut save = false;
                    theme::modal(ctx, "rename_preset", 380.0, |ui| {
                        dialog_title(ui, crate::tr!("Переименовать пресет", "Rename preset"));
                        ui.add_space(4.0);
                        let w = ui.available_width();
                        let resp = theme::input(
                            ui,
                            &mut draft,
                            crate::tr!("Название пресета", "Preset name"),
                            w,
                            None,
                            true,
                        );
                        if need_focus {
                            resp.request_focus();
                        }
                        if resp.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter)) {
                            save = true;
                        }
                        ui.add_space(14.0);
                        dialog_buttons(ui, |ui| {
                            if theme::button(
                                ui,
                                None,
                                crate::tr!("Сохранить", "Save"),
                                egui::Vec2::ZERO,
                                Kind::Primary,
                            )
                            .clicked()
                            {
                                save = true;
                            }
                            if theme::button(
                                ui,
                                None,
                                crate::tr!("Отмена", "Cancel"),
                                egui::Vec2::ZERO,
                                Kind::Secondary,
                            )
                            .clicked()
                            {
                                cancel = true;
                            }
                        });
                    });
                    if save {
                        let trimmed = draft.trim().to_string();
                        if !trimmed.is_empty() {
                            self.mutate_profiles_atomic(false, |profiles, _, _| {
                                if let Some(p) = profiles.iter_mut().find(|p| p.id == id) {
                                    if p.name != trimmed {
                                        p.name = trimmed;
                                        return ((), true);
                                    }
                                }
                                ((), false)
                            });
                        }
                    } else if !cancel {
                        self.modals.active = Some(ActiveModal::RenamePreset {
                            id,
                            draft,
                            need_focus: false,
                        });
                    }
                }
            }
            Some(ActiveModal::ConfirmClearPreset(id)) => {
                if let Some(idx) = self.profile_index_by_id(id) {
                    let name = self.profiles[idx].name.clone();
                    let count = self.profiles[idx].skins.len();
                    let body = crate::trf!(
                        "Из пресета «{name}» будут сняты все выбранные предметы ({count}), стили, гемы и эффекты способностей.",
                        "All selected items ({count}), styles, gems and ability effects will be removed from preset “{name}”."
                    );
                    match confirm_modal(
                        ctx,
                        &ConfirmModal {
                            id: "confirm_clear_preset",
                            width: 400.0,
                            title: crate::tr!("Очистить пресет?", "Clear preset?"),
                            body: &body,
                            note: None,
                            confirm_icon: Some(Icon::Delete),
                            confirm_label: crate::tr!("Очистить", "Clear"),
                            confirm_kind: Kind::Danger,
                        },
                    ) {
                        ModalChoice::Confirm => {
                            if let Some(Some(was_active)) =
                                self.mutate_profiles_atomic(false, |profiles, active, _| {
                                    let Some(pos) = profiles.iter().position(|p| p.id == id) else {
                                        return (None, false);
                                    };
                                    let p = &mut profiles[pos];
                                    p.skins.clear();
                                    p.styles.clear();
                                    p.gems.clear();
                                    p.kinetic_gems.clear();
                                    p.ethereal_gems.clear();
                                    p.ability_effects.clear();
                                    p.persona_items.clear();
                                    (Some(pos == *active), true)
                                })
                            {
                                if was_active {
                                    self.filters.only_selected = false;
                                    self.hero.only_equipped = false;
                                }
                                self.set_status(
                                    StatusKind::Ok,
                                    crate::trf!(
                                        "Пресет «{name}» очищен",
                                        "Preset “{name}” cleared"
                                    ),
                                );
                            }
                        }
                        ModalChoice::Open => {
                            self.modals.active = Some(ActiveModal::ConfirmClearPreset(id));
                        }
                        ModalChoice::Cancel => {}
                    }
                }
            }
            Some(ActiveModal::ConfirmDeletePreset(id)) => {
                if let Some(idx) = self
                    .profile_index_by_id(id)
                    .filter(|_| self.profiles.len() > 1)
                {
                    let name = self.profiles[idx].name.clone();
                    let count = self.profiles[idx].skins.len();
                    let body = crate::trf!(
                        "Пресет «{name}» (предметов: {count}) будет удалён без возможности восстановления.",
                        "Preset “{name}” ({count} items) will be permanently deleted."
                    );
                    match confirm_modal(
                        ctx,
                        &ConfirmModal {
                            id: "confirm_delete_preset",
                            width: 400.0,
                            title: crate::tr!("Удалить пресет?", "Delete preset?"),
                            body: &body,
                            note: None,
                            confirm_icon: Some(Icon::Delete),
                            confirm_label: crate::tr!("Удалить", "Delete"),
                            confirm_kind: Kind::Danger,
                        },
                    ) {
                        ModalChoice::Confirm => {
                            if self.mutate_profiles_atomic(true, |profiles, active, _| {
                                let Some(pos) = profiles
                                    .iter()
                                    .position(|p| p.id == id)
                                    .filter(|_| profiles.len() > 1)
                                else {
                                    return (false, false);
                                };
                                profiles.remove(pos);
                                *active = if *active > pos {
                                    *active - 1
                                } else {
                                    (*active).min(profiles.len().saturating_sub(1))
                                };
                                (true, true)
                            }) == Some(true)
                            {
                                self.set_status(
                                    StatusKind::Ok,
                                    crate::trf!(
                                        "Пресет «{name}» удалён",
                                        "Preset “{name}” deleted"
                                    ),
                                );
                            }
                        }
                        ModalChoice::Open => {
                            self.modals.active = Some(ActiveModal::ConfirmDeletePreset(id));
                        }
                        ModalChoice::Cancel => {}
                    }
                }
            }
            other => self.modals.active = other,
        }
    }
}
