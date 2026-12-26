use super::*;

const MAX_PRESET_IMPORT_BYTES: usize = 4 * 1024 * 1024;

impl LauncherApp {
    pub(super) fn profiles_section(&mut self, ui: &mut egui::Ui, full_w: f32) {
        ui.horizontal(|ui| {
            ui.add_space(12.0);
            theme::caption(ui, crate::tr!("Пресеты", "Presets"));
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                ui.spacing_mut().item_spacing.x = 0.0;
                if theme::icon_button_ex(
                    ui,
                    Icon::Add,
                    26.0,
                    theme::TEXT_FAINT,
                    crate::tr!("Новый пресет", "New preset"),
                )
                .clicked()
                {
                    let prefix = crate::tr!("Пресет", "Preset");
                    self.mutate_profiles_atomic(true, |profiles, active, _| {
                        let name = format!("{prefix} {}", profiles.len() + 1);
                        profiles.push(Profile {
                            id: config::next_profile_id(),
                            name,
                            ..Default::default()
                        });
                        *active = profiles.len().saturating_sub(1);
                        ((), true)
                    });
                }
            });
        });
        ui.add_space(4.0);

        let can_delete = self.profiles.len() > 1;
        let mut activate: Option<usize> = None;
        let mut action: Option<(usize, PresetMenuAction)> = None;
        let active_idx = self.active_index();
        for (i, profile) in self.profiles.iter().enumerate() {
            let (clicked, menu_act) = profile_row(
                ui,
                &ProfileRow {
                    w: full_w,
                    profile_id: profile.id,
                    name: &profile.name,
                    count: profile.skins.len(),
                    can_clear: !profile.is_empty(),
                    active: i == active_idx,
                    can_delete,
                },
            );
            if clicked {
                activate = Some(i);
            }
            if let Some(act) = menu_act {
                action = Some((i, act));
            }
        }
        if let Some(i) = activate {
            self.set_active(i);
        }
        if let Some((idx, act)) = action {
            match act {
                PresetMenuAction::Rename => {
                    if let Some(p) = self.profiles.get(idx) {
                        self.modals.active = Some(ActiveModal::RenamePreset {
                            id: p.id,
                            draft: p.name.clone(),
                            need_focus: true,
                        });
                    }
                }
                PresetMenuAction::Duplicate => self.duplicate_preset(idx),
                PresetMenuAction::ExportFile => self.export_preset_file(idx),
                PresetMenuAction::ImportFile => self.import_preset_file(),
                PresetMenuAction::CopyClipboard => self.copy_preset_clipboard(ui.ctx(), idx),
                PresetMenuAction::PasteClipboard => self.paste_preset_clipboard(),
                PresetMenuAction::Clear => {
                    if let Some(p) = self.profiles.get(idx) {
                        self.modals.active = Some(ActiveModal::ConfirmClearPreset(p.id));
                    }
                }
                PresetMenuAction::Delete => {
                    if let Some(p) = self.profiles.get(idx) {
                        self.modals.active = Some(ActiveModal::ConfirmDeletePreset(p.id));
                    }
                }
            }
        }
    }

    pub(super) fn duplicate_preset(&mut self, idx: usize) {
        let Some(src_id) = self.profiles.get(idx).map(|p| p.id) else {
            return;
        };
        let suffix = crate::tr!("копия", "copy");
        if let Some(Some(name)) = self.mutate_profiles_atomic(true, |profiles, active, _| {
            let Some(src) = profiles.iter().find(|p| p.id == src_id).cloned() else {
                return (None, false);
            };
            let mut copy = src;
            copy.id = config::next_profile_id();
            copy.name = format!("{} ({suffix})", copy.name);
            let name = copy.name.clone();
            profiles.push(copy);
            *active = profiles.len().saturating_sub(1);
            (Some(name), true)
        }) {
            self.set_status(
                StatusKind::Ok,
                crate::trf!(
                    "Создана копия пресета: «{name}»",
                    "Preset duplicated: “{name}”"
                ),
            );
        }
    }

    pub(super) fn export_preset_file(&mut self, idx: usize) {
        let Some(profile) = self.profiles.get(idx) else {
            return;
        };
        let safe_name: String = profile
            .name
            .chars()
            .map(|c| {
                if c.is_alphanumeric() || c == '-' || c == '_' || c == ' ' {
                    c
                } else {
                    '_'
                }
            })
            .collect();
        let file_name = format!(
            "{}.json",
            if safe_name.trim().is_empty() {
                "preset"
            } else {
                safe_name.trim()
            }
        );
        let Some(path) = rfd::FileDialog::new()
            .add_filter("Preset JSON", &["json"])
            .set_file_name(&file_name)
            .save_file()
        else {
            return;
        };
        match serde_json::to_string_pretty(profile)
            .map_err(|e| e.to_string())
            .and_then(|s| std::fs::write(&path, s).map_err(|e| e.to_string()))
        {
            Ok(()) => self.set_status(
                StatusKind::Ok,
                crate::trf!("Пресет сохранён: {}", "Preset saved: {}", path.display()),
            ),
            Err(e) => self.set_status(
                StatusKind::Error,
                crate::trf!(
                    "Не удалось сохранить пресет: {e}",
                    "Could not save preset: {e}"
                ),
            ),
        }
    }

    pub(super) fn import_preset_json(&mut self, raw: &str) {
        if raw.len() > MAX_PRESET_IMPORT_BYTES {
            self.set_status(
                StatusKind::Error,
                crate::tr!(
                    "Файл пресета слишком большой (максимум 4 МБ)",
                    "Preset data is too large (max 4 MB)"
                ),
            );
            return;
        }
        let trimmed = raw.trim();
        let imported: Vec<Profile> = if let Ok(one) = serde_json::from_str::<Profile>(trimmed) {
            vec![one]
        } else if let Ok(many) = serde_json::from_str::<Vec<Profile>>(trimmed) {
            many
        } else {
            self.set_status(
                StatusKind::Error,
                crate::tr!(
                    "Неверный формат пресета (ожидается JSON)",
                    "Invalid preset format (JSON expected)"
                ),
            );
            return;
        };
        if imported.is_empty() {
            self.set_status(
                StatusKind::Warn,
                crate::tr!("Файл пресета пуст", "Preset file is empty"),
            );
            return;
        }
        let added = imported.len();
        let prefix = crate::tr!("Импорт", "Imported");
        if let Some(active_name) = self.mutate_profiles_atomic(true, |profiles, active, catalog| {
            for mut p in imported {
                if p.name.trim().is_empty() {
                    p.name = format!("{prefix} {}", profiles.len() + 1);
                }
                p.id = config::next_profile_id();
                crate::profile_ops::normalize_profiles(std::slice::from_mut(&mut p), catalog);
                profiles.push(p);
            }
            *active = profiles.len().saturating_sub(1);
            (profiles[*active].name.clone(), true)
        }) {
            self.set_status(
                StatusKind::Ok,
                crate::trf!(
                    "Импортировано пресетов: {added} ({active_name})",
                    "Imported presets: {added} ({active_name})",
                ),
            );
        }
    }

    pub(super) fn import_preset_file(&mut self) {
        let picked = rfd::FileDialog::new()
            .add_filter("Preset JSON", &["json"])
            .pick_file();
        self.sync_store_from_bg();
        let Some(path) = picked else {
            return;
        };
        let file = match std::fs::File::open(&path) {
            Ok(f) => f,
            Err(e) => {
                self.set_status(
                    StatusKind::Error,
                    crate::trf!("Не удалось прочитать файл: {e}", "Could not read file: {e}"),
                );
                return;
            }
        };
        let mut buf = Vec::new();
        if let Err(e) = std::io::Read::read_to_end(
            &mut std::io::Read::take(file, (MAX_PRESET_IMPORT_BYTES + 1) as u64),
            &mut buf,
        ) {
            self.set_status(
                StatusKind::Error,
                crate::trf!("Не удалось прочитать файл: {e}", "Could not read file: {e}"),
            );
            return;
        }
        if buf.len() > MAX_PRESET_IMPORT_BYTES {
            self.set_status(
                StatusKind::Error,
                crate::tr!(
                    "Файл пресета слишком большой (максимум 4 МБ)",
                    "Preset file is too large (max 4 MB)"
                ),
            );
            return;
        }
        match String::from_utf8(buf) {
            Ok(raw) => self.import_preset_json(&raw),
            Err(e) => self.set_status(
                StatusKind::Error,
                crate::trf!("Не удалось прочитать файл: {e}", "Could not read file: {e}"),
            ),
        }
    }

    pub(super) fn copy_preset_clipboard(&mut self, ctx: &egui::Context, idx: usize) {
        let Some(profile) = self.profiles.get(idx) else {
            return;
        };
        match serde_json::to_string(profile) {
            Ok(json) => {
                ctx.copy_text(json);
                self.set_status(
                    StatusKind::Ok,
                    crate::tr!(
                        "Пресет скопирован в буфер обмена",
                        "Preset copied to clipboard"
                    ),
                );
            }
            Err(e) => self.set_status(StatusKind::Error, e.to_string()),
        }
    }

    pub(super) fn paste_preset_clipboard(&mut self) {
        match crate::win::clipboard_text() {
            Some(text) if !text.trim().is_empty() => self.import_preset_json(&text),
            _ => self.set_status(
                StatusKind::Warn,
                crate::tr!("Буфер обмена пуст", "Clipboard is empty"),
            ),
        }
    }

    pub(super) fn build_diagnostic_report(&self) -> String {
        let app_dir = config::app_dir();
        let tail = |name: &str, lines: usize| -> String {
            let Ok(raw) = std::fs::read_to_string(app_dir.join(name)) else {
                return String::from("(missing)");
            };
            let all: Vec<&str> = raw.lines().collect();
            let start = all.len().saturating_sub(lines);
            all[start..].join("\n")
        };
        let profile = self.active_profile();
        let file_mode_desc = match self.config.file_mount {
            config::FileMountMode::LanguageFolder => match &self.runtime.fs_probe.lang_pak {
                Some(lp) => format!(
                    "files/lang_folder (dota_{}/pak{:02}_dir.vpk{})",
                    lp.lang,
                    lp.slot,
                    if lp.enabled { "" } else { ".off" }
                ),
                None => "files/lang_folder (none)".to_string(),
            },
            config::FileMountMode::GameInfo => "files/gameinfo".to_string(),
        };
        let steam_ver = self
            .runtime
            .patch
            .steam_inf
            .as_ref()
            .map(crate::patch_watch::SteamInf::display_label)
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| "(unknown)".to_string());
        format!(
            "Launcher v{}\n\
             Mode: {}\n\
             Dota path valid: {}\n\
             Dota steam.inf: {}\n\
             Patch-affected custom mods: {}\n\
             changer.dll found: {}\n\
             Resource reader: native\n\
             Catalog items: {} (build: {})\n\
             Active preset items: {}, styles: {}, gems: {}, ability_fx: {}\n\
             \n--- launcher.log (last 25) ---\n{}\n",
            crate::update::CURRENT_VERSION,
            if self.config.memory_swap {
                "memory".to_string()
            } else {
                file_mode_desc
            },
            std::path::Path::new(&self.config.dota_path).is_file(),
            steam_ver,
            self.runtime.patch.impact.affected_count(),
            crate::inject::find_dll().is_some(),
            self.catalog.skins.len(),
            self.config.catalog_build,
            profile.skins.len(),
            profile.styles.len(),
            profile.gems.len(),
            profile.ability_effects.len(),
            tail("launcher.log", 25),
        )
    }

    // ------------------------------------------------------------ settings page

    pub(super) fn settings_central(&mut self, ctx: &egui::Context) {
        let mut revert = false;
        let mut reload = false;
        let mut lang_changed = false;
        let mut save = false;
        let mut remount = false;
        let mut target_mount: Option<config::FileMountMode> = None;
        let mut switch_to_memory = false;
        let mut toggle_off = false;
        let mut check_patch_now = false;
        let mut ack_item: Option<String> = None;
        let mut ack_all = false;
        let mut browse_dota = false;
        let mut browse_mod_dir = false;
        self.refresh_fs_probes(ctx);
        let dota_valid = self.runtime.fs_probe.dota_valid;
        let dll_found = self.runtime.fs_probe.dll_found;
        let lang_pak = self.runtime.fs_probe.lang_pak.clone();
        let lang_res = self.runtime.fs_probe.lang_res.clone();
        let patch_steam = self.runtime.patch.steam_inf.clone();
        let patch_repair = self.runtime.patch.last_repair.clone();
        let patch_impact = self.runtime.patch.impact.clone();
        let patch_checking = self.runtime.patch.checking;
        let busy = self.runtime.busy();
        let catalog_len = self.catalog.skins.len();
        let active_items = self.active_profile().skins.len();

        egui::CentralPanel::default().frame(page_frame()).show(ctx, |ui| {
            egui::ScrollArea::vertical().id_salt("settings_page").auto_shrink([false, false]).show(ui, |ui| {
                let col_w = ui.available_width().min(780.0);
                let side_pad = ((ui.available_width() - col_w) * 0.5).max(0.0);
                ui.horizontal(|ui| {
                    ui.add_space(side_pad);
                    ui.vertical(|ui| {
                        ui.set_width(col_w);
                        ui.add_space(4.0);

                        theme::section_ex(
                            ui,
                            Some(Icon::Play),
                            crate::tr!("Игра", "Game"),
                            crate::tr!("Где установлена Dota 2 и с какими параметрами её запускать", "Where Dota 2 is installed and what to start it with"),
                            |ui| {
                                ui.horizontal(|ui| {
                                    field_label(ui, "dota2.exe");
                                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                                        if dota_valid {
                                            theme::badge(ui, crate::tr!("Найдена", "Found"), theme::EQUIPPED, true);
                                        } else {
                                            theme::badge(ui, crate::tr!("Не найдена", "Not found"), theme::WARN, true);
                                        }
                                    });
                                });
                                ui.horizontal(|ui| {
                                    let w = (ui.available_width() - 134.0).max(160.0);
                                    let edit = theme::input(ui, &mut self.config.dota_path, r"C:\...\dota2.exe", w, None, false);
                                    if edit.lost_focus() && self.config.dota_path != self.persist.applied_dota_path {
                                        reload = true; // icons come from this install
                                        save = true;
                                    }
                                    if theme::button(ui, Some(Icon::Folder), "", egui::vec2(theme::CONTROL_H, 0.0), Kind::Secondary)
                                        .on_hover_text(crate::tr!("Выбрать файл dota2.exe…", "Browse for dota2.exe…"))
                                        .clicked()
                                    {
                                        browse_dota = true;
                                    }
                                    if theme::button(ui, Some(Icon::Search), crate::tr!("Найти", "Find"), egui::vec2(84.0, 0.0), Kind::Secondary).clicked() {
                                        match config::detect_dota() {
                                            Some(path) => {
                                                self.config.dota_path = path.to_string_lossy().to_string();
                                                reload = true;
                                                save = true;
                                            }
                                            None => self.set_status(
                                                StatusKind::Warn,
                                                crate::tr!("Библиотека Steam с Dota 2 не найдена.", "Steam library with Dota 2 not found."),
                                            ),
                                        }
                                    }
                                });
                                ui.add_space(2.0);
                                field_label(ui, crate::tr!("Параметры запуска", "Launch options"));
                                let w = ui.available_width();
                                if theme::input(ui, &mut self.config.launch_args, "-novid", w, None, false).lost_focus() {
                                    save = true;
                                }
                            },
                        );
                        ui.add_space(12.0);

                        theme::section_ex(
                            ui,
                            Some(Icon::Swap),
                            crate::tr!("Режим подмены", "Swap mode"),
                            crate::tr!("Как лаунчер показывает предметы в игре", "How the launcher puts the items into the game"),
                            |ui| {
                                let card_w = ((ui.available_width() - 10.0) / 2.0).max(180.0);
                                ui.horizontal(|ui| {
                                    ui.spacing_mut().item_spacing.x = 10.0;
                                    if swap_mode_card(
                                        ui,
                                        card_w,
                                        Icon::Bolt,
                                        crate::tr!("Подмена в памяти (DLL)", "Memory mode (DLL)"),
                                        crate::tr!(
                                            "Выбор предметов в игре. Лаунчер обновляет файлы конфигурации",
                                            "In-game item selection. The launcher updates game configuration files"
                                        ),
                                        self.config.memory_swap,
                                    )
                                    .clicked()
                                        && !self.config.memory_swap
                                    {
                                        self.config.memory_swap = true;
                                        self.config.swap_mode_chosen = true;
                                        self.persist.mod_dir_draft.clone_from(&self.config.mod_dir);
                                        switch_to_memory = true;
                                        save = true;
                                    }
                                    if swap_mode_card(
                                        ui,
                                        card_w,
                                        Icon::Folder,
                                        crate::tr!("Файловый режим (VPK)", "File mode (VPK)"),
                                        crate::tr!(
                                            "Без DLL и правки gameinfo.gi: dota_<lang>/pakNN_dir.vpk, стили, частицы, пустые слоты",
                                            "No DLL or gameinfo.gi edits: dota_<lang>/pakNN_dir.vpk, styles, particles, empty slots"
                                        ),
                                        !self.config.memory_swap,
                                    )
                                    .clicked()
                                        && self.config.memory_swap
                                    {
                                        remount = true;
                                    }
                                });
                                ui.add_space(8.0);
                                if self.config.memory_swap {
                                    let (text, color) = if dll_found {
                                        (
                                            crate::tr!("changer.dll найдена — Dota запускается кнопкой лаунчера", "changer.dll found — Dota is started by the launcher button"),
                                            theme::EQUIPPED,
                                        )
                                    } else {
                                        (
                                            crate::tr!("changer.dll не найдена рядом с лаунчером", "changer.dll not found next to the launcher"),
                                            theme::DANGER,
                                        )
                                    };
                                    status_line(ui, text, color).on_hover_text(
                                        crate::tr!("Лаунчер может менять таблицу предметов, конфигурацию игры, autoexec.cfg и GSI, а также удалять свои файловые оверрайды. Свои файлы в этом режиме не применяются. Внедрение changer.dll может привести к VAC-бану.", "The launcher may update the item table, game configuration, autoexec.cfg and GSI, and remove its file overrides. Custom files do not apply in this mode. Injecting changer.dll can lead to a VAC ban."),
                                    );
                                    ui.label(
                                        egui::RichText::new(
                                            crate::tr!("В игре: кнопка «ВЫБРАТЬ» у любого предмета или сета в Dota — надеть его", "In game: the «SELECT» button on any item or set in Dota equips it"),
                                        )
                                        .size(12.0)
                                        .color(theme::TEXT_FAINT),
                                    )
                                    .on_hover_text(
                                        crate::tr!("Пока открыт лаунчер. Предмет кладётся в активный пресет вместо предмета того же слота.", "While the launcher is open. The item goes into the active preset in place of the item of the same slot."),
                                    );
                                } else {
                                    field_label(ui, crate::tr!("Способ монтирования", "Mount method"));
                                    let mount_label = |m: config::FileMountMode| match m {
                                        config::FileMountMode::LanguageFolder => crate::tr!(
                                            "Языковая папка dota_<lang> (рекомендуется, без правки gameinfo.gi)",
                                            "Language folder dota_<lang> (recommended, no gameinfo.gi edits)"
                                        ),
                                        config::FileMountMode::GameInfo => crate::tr!(
                                            "Своя папка через gameinfo.gi (для свободных файлов)",
                                            "Custom folder via gameinfo.gi (for loose files)"
                                        ),
                                    };
                                    let mut mount_mode = self.config.file_mount;
                                    theme::combo(ui, "file_mount_mode", mount_label(mount_mode), ui.available_width(), |ui| {
                                        for m in [config::FileMountMode::LanguageFolder, config::FileMountMode::GameInfo] {
                                            ui.selectable_value(&mut mount_mode, m, mount_label(m));
                                        }
                                    });
                                    if mount_mode != self.config.file_mount {
                                        target_mount = Some(mount_mode);
                                        remount = true;
                                    }
                                    ui.add_space(8.0);

                                    if self.config.file_mount == config::FileMountMode::LanguageFolder {
                                        field_label(ui, crate::tr!("Языковая папка (boot.vcfg)", "Language folder (boot.vcfg)"));
                                        let mut chosen_lang = self.config.lang_folder.clone();
                                        theme::combo(
                                            ui,
                                            "file_lang_folder",
                                            crate::gamelang::folder_label(&chosen_lang),
                                            320.0,
                                            |ui| {
                                                for code in ["", "russian", "schinese", "koreana"] {
                                                    ui.selectable_value(
                                                        &mut chosen_lang,
                                                        code.to_string(),
                                                        crate::gamelang::folder_label(code),
                                                    );
                                                }
                                            },
                                        );
                                        if chosen_lang != self.config.lang_folder {
                                            self.config.lang_folder = chosen_lang;
                                            save = true;
                                        }
                                        ui.add_space(6.0);
                                        if dota_valid {
                                            if let Some(lp) = &lang_pak {
                                                ui.horizontal(|ui| {
                                                    let (text, color) = if lp.enabled {
                                                        (
                                                            crate::trf!(
                                                                "Активен: dota_{}/pak{:02}_dir.vpk",
                                                                "Active: dota_{}/pak{:02}_dir.vpk",
                                                                lp.lang,
                                                                lp.slot
                                                            ),
                                                            theme::EQUIPPED,
                                                        )
                                                    } else {
                                                        (
                                                            crate::trf!(
                                                                "Отключён: dota_{}/pak{:02}_dir.vpk.off",
                                                                "Disabled: dota_{}/pak{:02}_dir.vpk.off",
                                                                lp.lang,
                                                                lp.slot
                                                            ),
                                                            theme::WARN,
                                                        )
                                                    };
                                                    status_line(ui, &text, color);
                                                    ui.add_space(8.0);
                                                    let btn = if lp.enabled {
                                                        crate::tr!("Выключить (.off)", "Disable (.off)")
                                                    } else {
                                                        crate::tr!("Включить", "Enable")
                                                    };
                                                    if theme::button(
                                                        ui,
                                                        None,
                                                        btn,
                                                        egui::Vec2::ZERO,
                                                        Kind::Secondary,
                                                    )
                                                    .clicked()
                                                        && !busy
                                                    {
                                                        toggle_off = true;
                                                    }
                                                });
                                            } else if let Some(resolved) = &lang_res {
                                                let hint = crate::trf!(
                                                    "Пресет будет собран в game\\dota_{}\\pakNN_dir.vpk (без правки gameinfo.gi)",
                                                    "Preset will be packed into game\\dota_{}\\pakNN_dir.vpk (no gameinfo.gi edits)",
                                                    resolved.folder
                                                );
                                                status_line(ui, &hint, theme::TEXT_DIM);
                                            }
                                            if lang_res
                                                .as_ref()
                                                .is_some_and(|r| r.steam_blocks_mount)
                                            {
                                                status_line(
                                                    ui,
                                                    crate::tr!(
                                                        "Внимание: в параметрах запуска задан конфликтующий флаг -language — Dota не смонтирует dota_<lang>",
                                                        "Warning: launch options contain a conflicting -language flag — Dota will not mount dota_<lang>"
                                                    ),
                                                    theme::WARN,
                                                );
                                            }
                                        }
                                    } else {
                                        field_label(ui, crate::tr!("Папка оверрайдов", "Overrides folder"));
                                        ui.horizontal(|ui| {
                                            let w = (ui.available_width() - theme::CONTROL_H - 8.0).max(160.0);
                                            if theme::input(ui, &mut self.persist.mod_dir_draft, crate::tr!("пусто = <dota>\\game\\dota_skins", "empty = <dota>\\game\\dota_skins"), w, None, false)
                                                .lost_focus()
                                            {
                                                remount = true;
                                            }
                                            if theme::button(ui, Some(Icon::Folder), "", egui::vec2(theme::CONTROL_H, 0.0), Kind::Secondary)
                                                .on_hover_text(crate::tr!("Выбрать папку оверрайдов…", "Choose overrides folder…"))
                                                .clicked()
                                            {
                                                browse_mod_dir = true;
                                            }
                                        });
                                        ui.add_space(4.0);
                                        if theme::toggle(ui, &mut self.config.pack_vpk, crate::tr!("Собирать в pak01_dir.vpk", "Pack into pak01_dir.vpk"))
                                            .on_hover_text(crate::tr!("Иначе файлы копируются в папку оверрайдов как есть", "Otherwise files are copied into the overrides folder as they are"))
                                            .changed()
                                        {
                                            save = true;
                                        }
                                    }
                                }
                            },
                        );
                        ui.add_space(12.0);

                        theme::section_ex(
                            ui,
                            Some(Icon::Settings),
                            crate::tr!("Интерфейс", "Interface"),
                            crate::tr!("Язык приложения и поведение окна", "Application language and window behavior"),
                            |ui| {
                                field_label(ui, crate::tr!("Язык", "Language"));
                                // auto (as in Windows) / Russian / English
                                let lang_label = |code: &str| match code {
                                    "ru" => "Русский",
                                    "en" => "English",
                                    _ => crate::tr!("Авто (как в Windows)", "Auto (as Windows)"),
                                };
                                let mut lang = self.config.language.clone();
                                theme::combo(ui, "ui_language", lang_label(&lang), 280.0, |ui| {
                                    for code in ["", "ru", "en"] {
                                        ui.selectable_value(&mut lang, code.to_string(), lang_label(code));
                                    }
                                });
                                if lang != self.config.language {
                                    self.config.language = lang;
                                    crate::i18n::set(&self.config.language);
                                    lang_changed = true;
                                    save = true;
                                    ui.ctx().request_repaint();
                                }
                                ui.add_space(10.0);
                                if theme::toggle(
                                    ui,
                                    &mut self.config.minimize_to_tray_on_launch,
                                    crate::tr!("Сворачивать в трей при запуске игры", "Minimize to tray when launching the game"),
                                )
                                .on_hover_text(crate::tr!(
                                    "После запуска Dota 2 окно лаунчера скроется в системный трей; развернуть можно кликом по иконке в трее",
                                    "Hides the launcher window into the system tray after starting Dota 2; click the tray icon to restore it"
                                ))
                                .changed()
                                {
                                    save = true;
                                }
                            },
                        );
                        ui.add_space(12.0);

                        theme::section_ex(
                            ui,
                            Some(Icon::Info),
                            crate::tr!("Диагностика и система", "Diagnostics & System"),
                            crate::tr!("Состояние каталога и логи для поиска ошибок", "Catalog status and logs for troubleshooting"),
                            |ui| {
                                ui.horizontal_wrapped(|ui| {
                                    ui.spacing_mut().item_spacing.x = 6.0;
                                    theme::badge(ui, &format!("v{}", crate::update::CURRENT_VERSION), theme::TEXT_DIM, false);
                                    theme::badge(ui, &crate::trf!("Предметов: {catalog_len}", "Items: {catalog_len}"), theme::TEXT_DIM, false);
                                    theme::badge(ui, &crate::trf!("В пресете: {active_items}", "In preset: {active_items}"), theme::EQUIPPED, active_items > 0);
                                });
                                ui.add_space(8.0);
                                ui.horizontal(|ui| {
                                    ui.spacing_mut().item_spacing.x = 8.0;
                                    if theme::button(ui, Some(Icon::Folder), crate::tr!("Открыть папку логов", "Open logs folder"), egui::Vec2::ZERO, Kind::Secondary)
                                        .clicked()
                                    {
                                        crate::win::open_folder(&config::app_dir());
                                    }
                                    if theme::button(ui, Some(Icon::Copy), crate::tr!("Скопировать отчёт", "Copy report"), egui::Vec2::ZERO, Kind::Secondary)
                                        .on_hover_text(crate::tr!("Скопировать краткую сводку и последние строки логов в буфер обмена", "Copy a concise summary and recent log lines to the clipboard"))
                                        .clicked()
                                    {
                                        let report = self.build_diagnostic_report();
                                        ui.ctx().copy_text(report);
                                        self.set_status(StatusKind::Ok, crate::tr!("Диагностический отчёт скопирован в буфер обмена", "Diagnostic report copied to clipboard"));
                                    }
                                });
                            },
                        );
                        ui.add_space(12.0);

                        theme::section_ex(
                            ui,
                            Some(Icon::Shield),
                            crate::tr!("Патчи Dota 2 и влияние на моды", "Dota 2 Patches & Update Impact"),
                            crate::tr!(
                                "Отслеживает steam.inf и dota.signatures, автоматически чинит слетевшие пути после патчей Steam и проверяет CRC файлов Valve для ваших модов",
                                "Monitors steam.inf and dota.signatures, auto-repairs mounts after Steam updates, and compares Valve pak01 CRCs for your custom mods"
                            ),
                            |ui| {
                                ui.horizontal_wrapped(|ui| {
                                    ui.spacing_mut().item_spacing.x = 6.0;
                                    let ver_text = patch_steam
                                        .as_ref()
                                        .map(crate::patch_watch::SteamInf::display_label)
                                        .filter(|s| !s.is_empty())
                                        .unwrap_or_else(|| crate::tr!("версия неизвестна", "version unknown").to_string());
                                    theme::badge(ui, &format!("Dota {ver_text}"), theme::TEXT_DIM, false);

                                    if dota_valid {
                                        let (repair_label, repair_color) = match &patch_repair {
                                            crate::patch_watch::RepairStatus::Healthy => (
                                                crate::tr!("Подписи и пути в порядке", "Signatures & mounts OK"),
                                                theme::EQUIPPED,
                                            ),
                                            crate::patch_watch::RepairStatus::Repaired(_) => (
                                                crate::tr!("Автопочинка выполнена", "Auto-repaired"),
                                                theme::EQUIPPED,
                                            ),
                                            crate::patch_watch::RepairStatus::DeferredBusy => (
                                                crate::tr!("Отложено (идёт игра / обновление)", "Deferred (game / update busy)"),
                                                theme::WARN,
                                            ),
                                            crate::patch_watch::RepairStatus::Failed(_) => (
                                                crate::tr!("Ошибка автопочинки", "Auto-repair failed"),
                                                theme::DANGER,
                                            ),
                                        };
                                        theme::badge(ui, repair_label, repair_color, true);
                                    }

                                    if patch_impact.checked_items > 0 {
                                        theme::badge(
                                            ui,
                                            &crate::trf!(
                                                "Своих модов: {} ({} ф.)",
                                                "Custom mods: {} ({} files)",
                                                patch_impact.checked_items,
                                                patch_impact.checked_paths
                                            ),
                                            if patch_impact.affected.is_empty() {
                                                theme::TEXT_DIM
                                            } else {
                                                theme::WARN
                                            },
                                            !patch_impact.affected.is_empty(),
                                        );
                                    }
                                });
                                if let crate::patch_watch::RepairStatus::Repaired(msg) = &patch_repair {
                                    ui.add_space(4.0);
                                    status_line(ui, msg, theme::EQUIPPED);
                                } else if let crate::patch_watch::RepairStatus::Failed(err) = &patch_repair {
                                    ui.add_space(4.0);
                                    status_line(ui, err, theme::DANGER);
                                }

                                ui.add_space(8.0);
                                ui.horizontal(|ui| {
                                    ui.spacing_mut().item_spacing.x = 8.0;
                                    let btn_label = if patch_checking {
                                        crate::tr!("Проверка…", "Checking…")
                                    } else {
                                        crate::tr!("Проверить сейчас", "Check now")
                                    };
                                    if theme::button(ui, Some(Icon::Search), btn_label, egui::Vec2::ZERO, Kind::Secondary)
                                        .clicked()
                                        && !patch_checking
                                    {
                                        check_patch_now = true;
                                    }
                                    if !patch_impact.affected.is_empty()
                                        && theme::button(
                                            ui,
                                            Some(Icon::Check),
                                            crate::tr!("Пометить все актуальными", "Mark all up to date"),
                                            egui::Vec2::ZERO,
                                            Kind::Secondary,
                                        )
                                        .clicked()
                                    {
                                        ack_all = true;
                                    }
                                });

                                if patch_impact.affected.is_empty() {
                                    if patch_impact.checked_items > 0 {
                                        ui.add_space(6.0);
                                        status_line(
                                            ui,
                                            crate::tr!(
                                                "Все прикреплённые пользовательские моды совпадают с актуальной версией pak01_dir.vpk",
                                                "All attached custom mods match the current pak01_dir.vpk baseline"
                                            ),
                                            theme::EQUIPPED,
                                        );
                                    }
                                } else {
                                    ui.add_space(8.0);
                                    for (id, impact) in &patch_impact.affected {
                                        let item_name = self
                                            .catalog
                                            .get(id)
                                            .map(|s| s.name.as_str())
                                            .unwrap_or(id.as_str());
                                        let hover_paths: String = impact
                                            .changed_files
                                            .iter()
                                            .take(12)
                                            .map(|c| c.path.as_str())
                                            .collect::<Vec<_>>()
                                            .join("\n");
                                        egui::Frame::none()
                                            .fill(theme::WARN.gamma_multiply(0.08))
                                            .rounding(Rounding::same(theme::R_SM))
                                            .inner_margin(egui::Margin::symmetric(10.0, 6.0))
                                            .show(ui, |ui| {
                                                ui.horizontal(|ui| {
                                                    ui.vertical(|ui| {
                                                        ui.label(
                                                            egui::RichText::new(format!(
                                                                "{item_name} — {}",
                                                                crate::trf!(
                                                                    "до патча v{} (изменено ф.: {})",
                                                                    "before v{} ({} changed)",
                                                                    if impact.recorded_version.is_empty() { "?" } else { &impact.recorded_version },
                                                                    impact.changed_files.len()
                                                                )
                                                            ))
                                                            .font(bold_font(12.0))
                                                            .color(theme::WARN),
                                                        )
                                                        .on_hover_text(&hover_paths);
                                                        if let Some(first) = impact.changed_files.first() {
                                                            let tail = if impact.changed_files.len() > 1 {
                                                                format!(" (+{})", impact.changed_files.len() - 1)
                                                            } else {
                                                                String::new()
                                                            };
                                                            ui.label(
                                                                egui::RichText::new(format!("{}{tail}", first.path))
                                                                    .monospace()
                                                                    .size(10.5)
                                                                    .color(theme::TEXT_DIM),
                                                            )
                                                            .on_hover_text(&hover_paths);
                                                        }
                                                    });
                                                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                                                        if theme::button(
                                                            ui,
                                                            Some(Icon::Check),
                                                            crate::tr!("Актуален", "Up to date"),
                                                            egui::Vec2::ZERO,
                                                            Kind::Secondary,
                                                        )
                                                        .clicked()
                                                        {
                                                            ack_item = Some(id.clone());
                                                        }
                                                    });
                                                });
                                            });
                                        ui.add_space(4.0);
                                    }
                                }
                            },
                        );
                        ui.add_space(12.0);

                        theme::section_ex(
                            ui,
                            Some(Icon::Revert),
                            crate::tr!("Сброс", "Reset"),
                            crate::tr!("Вернуть файлы игры в исходный вид. Пресеты и настройки лаунчера останутся.", "Put the game files back as Steam shipped them. Presets and launcher settings stay."),
                            |ui| {
                                if theme::button(ui, None, crate::tr!("Откатить все изменения", "Revert everything"), egui::Vec2::ZERO, Kind::Danger).clicked() {
                                    revert = true;
                                }
                            },
                        );
                        ui.add_space(20.0);
                    });
                });
            });
        });

        if browse_dota {
            let picked = rfd::FileDialog::new()
                .set_title(crate::tr!("Укажите dota2.exe", "Select dota2.exe"))
                .add_filter("dota2.exe", &["exe"])
                .pick_file();
            self.sync_store_from_bg();
            if let Some(path) = picked {
                self.config.dota_path = path.to_string_lossy().to_string();
                reload = true;
                save = true;
            }
        }
        if browse_mod_dir {
            let picked = rfd::FileDialog::new()
                .set_title(crate::tr!("Папка оверрайдов", "Overrides folder"))
                .pick_folder();
            self.sync_store_from_bg();
            if let Some(dir) = picked {
                self.persist.mod_dir_draft = dir.to_string_lossy().to_string();
                remount = true;
            }
        }
        if toggle_off {
            self.toggle_file_overrides();
        }
        if check_patch_now {
            self.trigger_patch_check(true);
        }
        if ack_all {
            self.acknowledge_patch_impact(None);
        } else if let Some(id) = ack_item {
            self.acknowledge_patch_impact(Some(vec![id]));
        }
        if remount && !switch_to_memory {
            // a new overrides folder or mount mode is transacted atomically
            self.save_file_mode(target_mount);
        } else if save {
            self.autosave_config();
            if switch_to_memory {
                self.trigger_patch_check(false);
            }
        }
        if reload {
            self.reload_catalog(ctx);
        } else if lang_changed {
            self.on_language_changed(ctx);
        }
        if revert {
            self.modals.active = Some(ActiveModal::ConfirmRevert);
        }
    }
}
