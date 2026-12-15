use super::*;

impl LauncherApp {
    pub(super) fn files_dialog(&mut self, ctx: &egui::Context) {
        let Some(id) = self.files_window.clone() else { return };
        let Some(skin) = self.catalog.get(&id) else {
            self.files_window = None;
            return;
        };
        let name = skin.name.clone();
        let files = skin.files.clone();
        let has_model = skin.model.is_some();
        let slot_label = catalog::slot_label(&skin.slot);
        // Slots the game has no default file for (e.g. Anti-Mage's shoulders):
        // the override has to go over whatever model is actually loaded.
        let body = catalog::is_body_slot(&skin.slot);
        let has_default = skin.hero_names().iter().any(|h| {
            self.catalog
                .hero_models
                .get(*h)
                .is_some_and(|hm| body || hm.defaults.contains_key(&skin.slot))
        });
        let needs_target = has_model && !has_default;
        let mut donor = self
            .config
            .override_targets
            .get(&id)
            .cloned()
            .unwrap_or_default();
        // Items of the same hero and slot that the user could be wearing:
        // picking one of them beats typing a model path by hand.
        let donors: Vec<(String, String)> = if needs_target {
            self.catalog
                .skins
                .iter()
                .filter(|s| {
                    s.id != id
                        && s.slot == skin.slot
                        && s.model.as_deref().is_some_and(|m| !m.trim().is_empty())
                        && s.hero_names().iter().any(|h| skin.hero_names().contains(h))
                })
                .map(|s| (s.name.clone(), s.model.clone().unwrap_or_default()))
                .collect()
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
            i.raw.dropped_files.iter().filter_map(|f| f.path.clone()).collect()
        });
        let hovering = ctx.input(|i| !i.raw.hovered_files.is_empty());

        let mut open = true;
        let mut pick_files = false;
        let mut pick_folder = false;
        let mut remove: Option<catalog::FileMap> = None;
        egui::Window::new(egui::RichText::new(crate::trf!("Свои файлы – {name}", "Own files – {name}")).font(bold_font(13.5)))
            .id(egui::Id::new("own_files"))
            .open(&mut open)
            .collapsible(false)
            .resizable(true)
            .default_size([520.0, 380.0])
            .show(ctx, |ui| {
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
                    if theme::button(ui, Some(Icon::Add), crate::tr!("Добавить файлы…", "Add files…"), egui::Vec2::ZERO, Kind::Secondary).clicked() {
                        pick_files = true;
                    }
                    if theme::button(ui, Some(Icon::Folder), crate::tr!("Добавить папку…", "Add folder…"), egui::Vec2::ZERO, Kind::Secondary).clicked() {
                        pick_folder = true;
                    }
                });
                let hint = if hovering {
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
                .add_filter(crate::tr!("Файлы Source 2 и VPK", "Source 2 files and VPK"), &["vpk", "vmdl_c", "vmat_c", "vtex_c", "vpcf_c", "vsnd_c", "vmesh_c", "vanim_c"])
                .add_filter(crate::tr!("Все файлы", "All files"), &["*"])
                .pick_files()
            {
                self.attach_files(&id, paths);
            }
        }
        if pick_folder {
            if let Some(dir) = rfd::FileDialog::new().set_title(crate::tr!("Папка мода", "Mod folder")).pick_folder() {
                self.attach_files(&id, vec![dir]);
            }
        }
        if !dropped.is_empty() {
            self.attach_files(&id, dropped);
        }
        if let Some(f) = remove {
            self.remove_attached(&id, &f);
        }
        if let Some(m) = picked_donor {
            donor = m;
            donor_commit = true;
        }
        if needs_target {
            let trimmed = donor.trim();
            let current = self.config.override_targets.get(&id).cloned().unwrap_or_default();
            if trimmed != current {
                if trimmed.is_empty() {
                    self.config.override_targets.remove(&id);
                } else {
                    self.config
                        .override_targets
                        .insert(id.clone(), trimmed.to_string());
                }
            }
            if donor_commit || donor_reset || !open {
                let _ = config::save_config(&self.config);
            }
        }
        if !open {
            self.files_window = None;
        }
    }

    pub(super) fn open_gems_dialog(&mut self, target_id: String, preferred: Option<GemTab>) {
        let cached_gd = crate::gamedata::cached();
        let gem_items = cached_gd.as_deref().map(|gd| gd.index.gem_items_slice());
        let skin = self.catalog.get(&target_id);
        let hero_name = skin
            .map(|s| s.hero.as_str())
            .or_else(|| crate::gems::parse_hero_key(&target_id).map(|(h, _)| h))
            .unwrap_or("");
        let supports_prismatic =
            skin.is_some_and(|s| crate::gems::supports_gem(s, gem_items));
        let has_kinetics = cached_gd
            .as_deref()
            .and_then(|gd| {
                let npc = gd.npcs.get(&crate::schema::norm(hero_name))?.to_ascii_lowercase();
                Some(gd.kinetic_gems.iter().any(|k| k.npc == npc))
            })
            .unwrap_or(false);
        self.gem_tab = match preferred {
            Some(GemTab::Prismatic) if supports_prismatic => GemTab::Prismatic,
            Some(GemTab::Kinetic) if has_kinetics => GemTab::Kinetic,
            Some(GemTab::Ethereal) => GemTab::Ethereal,
            _ if supports_prismatic => GemTab::Prismatic,
            _ => GemTab::Ethereal,
        };
        self.gem_window = Some(target_id);
        self.gem_search.clear();
    }

    pub(crate) fn ensure_gem_textures(&mut self, ctx: &egui::Context) -> Option<GemTextures> {
        if self.gem_textures.as_ref().is_some_and(|(p, _)| *p == self.config.dota_path) {
            return self.gem_textures.as_ref().and_then(|(_, t)| t.clone());
        }
        let loaded = crate::vpk::game_dir_from_exe(&self.config.dota_path).and_then(|dir| {
            let load_one = |vpk_path: &str, name: &str| -> Option<egui::TextureHandle> {
                let blob = crate::vpk::read_file(&dir, vpk_path).ok()??;
                let (size, rgba) = crate::s2res::decode_vtex_rgba(&blob)?;
                let img = egui::ColorImage::from_rgba_unmultiplied(size, &rgba);
                Some(ctx.load_texture(name, img, egui::TextureOptions::LINEAR))
            };
            let color_base = load_one("panorama/images/econ/sockets/gem_color_png.vtex_c", "dsl_gem_color")?;
            let color_mask = load_one("panorama/images/econ/sockets/gem_color_mask_png.vtex_c", "dsl_gem_color_mask")?;
            let kinetic = load_one("panorama/images/econ/sockets/gem_animation_png.vtex_c", "dsl_gem_kinetic");
            let ethereal = load_one("panorama/images/econ/sockets/gem_effect_png.vtex_c", "dsl_gem_ethereal");
            let socket_empty = load_one("panorama/images/control_icons/socket_empty_png.vtex_c", "dsl_socket_empty");
            let socket_full = load_one("panorama/images/control_icons/socket_full_png.vtex_c", "dsl_socket_full");
            let gem_stat_empty = load_one("panorama/images/econ/sockets/gem_stat_empty_png.vtex_c", "dsl_gem_stat_empty");
            Some(GemTextures {
                color_base,
                color_mask,
                kinetic,
                ethereal,
                socket_empty,
                socket_full,
                gem_stat_empty,
            })
        });
        self.gem_textures = Some((self.config.dota_path.clone(), loaded.clone()));
        loaded
    }

    pub(super) fn gem_dialog(&mut self, ctx: &egui::Context) {
        let Some(target_id) = self.gem_window.clone() else { return };
        let gem_tex = self.ensure_gem_textures(ctx);

        let skin_opt = self.catalog.get(&target_id).cloned();
        let parsed_hero_key = crate::gems::parse_hero_key(&target_id).map(|(h, s)| (h.to_string(), s.map(str::to_string)));
        let hero_name = if let Some(ref skin) = skin_opt {
            skin.hero.clone()
        } else if let Some((ref h, _)) = parsed_hero_key {
            h.clone()
        } else {
            self.gem_window = None;
            return;
        };

        let cached_gd = crate::gamedata::cached();
        if cached_gd.is_none() && !self.config.dota_path.is_empty() {
            ctx.request_repaint_after(Duration::from_millis(200));
        }
        let gem_items = cached_gd.as_deref().map(|gd| gd.index.gem_items_slice());
        let palette: &[crate::gems::GemColor] = cached_gd
            .as_deref()
            .map(|gd| gd.gem_palette.as_slice())
            .unwrap_or(&[]);
        let hero_npc = cached_gd
            .as_deref()
            .and_then(|gd| gd.npcs.get(&crate::schema::norm(&hero_name)))
            .map(|s| s.to_ascii_lowercase());
        let hero_kinetics: Vec<&crate::gems::KineticGem> = match (cached_gd.as_deref(), hero_npc.as_deref()) {
            (Some(gd), Some(npc)) => gd.kinetic_gems.iter().filter(|k| k.npc == npc).collect(),
            _ => Vec::new(),
        };
        let all_ethereals: &[crate::gems::EtherealGem] = cached_gd
            .as_deref()
            .map(|gd| gd.ethereal_gems.as_slice())
            .unwrap_or(&[]);

        let idx = self.active_index();
        let profile = &self.profiles[idx];
        let selected_set: std::collections::HashSet<&str> = profile.skins.iter().map(String::as_str).collect();
        let is_hero_ctx = !hero_name.is_empty() && hero_name != NO_HERO;

        let prismatic_item_id: Option<String> = skin_opt
            .as_ref()
            .filter(|s| crate::gems::supports_gem(s, gem_items))
            .map(|s| s.id.clone());
        let cur_prismatic: Option<String> = prismatic_item_id.as_ref().and_then(|pid| {
            let pskin = self.catalog.get(pid);
            profile
                .gems
                .get(pid)
                .or_else(|| pskin.and_then(|s| profile.gems.get(&s.name)))
                .cloned()
        });

        // Collect ALL active kinetic gem IDs for this hero (across worn items + hero keys),
        // so kinetics stay consistent regardless of which slot chip is clicked.
        let mut cur_kinetics: Vec<u32> = Vec::new();
        if is_hero_ctx {
            for (k, ids) in &profile.kinetic_gems {
                let belongs_hero = crate::gems::parse_hero_key(k).is_some_and(|(h, _)| h == hero_name)
                    || self
                        .catalog
                        .skins
                        .iter()
                        .any(|s| (s.id == *k || s.name == *k) && s.fits_hero(&hero_name) && (selected_set.contains(s.id.as_str()) || s.id == target_id));
                if belongs_hero {
                    for &kid in ids {
                        if !cur_kinetics.contains(&kid) {
                            cur_kinetics.push(kid);
                        }
                    }
                }
            }
        } else if let Some(ids) = profile.kinetic_gems.get(&target_id) {
            cur_kinetics.extend(ids.iter().copied());
        }

        let cur_ethereal = profile.ethereal_gems.get(&target_id).cloned();

        // Keep `self.gem_tab` valid for the current target.
        let mut active_tab = self.gem_tab;
        if active_tab == GemTab::Prismatic && prismatic_item_id.is_none() {
            active_tab = GemTab::Ethereal;
        }
        if active_tab == GemTab::Kinetic && hero_kinetics.is_empty() {
            active_tab = GemTab::Ethereal;
        }
        self.gem_tab = active_tab;

        let mut open = true;
        let mut next_tab: Option<GemTab> = None;
        let mut pick_prismatic: Option<Option<String>> = None;
        let mut toggle_kinetic: Option<u32> = None;
        let mut clear_kinetics = false;
        let mut pick_ethereal: Option<Option<u32>> = None;
        let mut pick_ethereal_color: Option<Option<String>> = None;

        let title = if let Some(ref s) = skin_opt {
            crate::trf!("Самоцветы — {}", "Gems — {}", s.name)
        } else if let Some((ref h, Some(ref slot))) = parsed_hero_key {
            crate::trf!("Самоцветы — {h}: {}", "Gems — {h}: {}", catalog::slot_label(slot))
        } else if is_hero_ctx {
            crate::trf!("Самоцветы — {}", "Gems — {}", hero_name)
        } else {
            crate::tr!("Самоцветы", "Gems").to_string()
        };

        egui::Window::new(title)
            .id(egui::Id::new("dsl_gems_modal"))
            .open(&mut open)
            .collapsible(false)
            .resizable(true)
            .default_width(660.0)
            .min_width(500.0)
            .max_height(660.0)
            .anchor(egui::Align2::CENTER_CENTER, egui::vec2(0.0, 0.0))
            .show(ctx, |ui| {
                if cached_gd.is_none() {
                    let msg = if self.config.dota_path.is_empty() {
                        crate::tr!(
                            "Укажите путь к Dota 2 в настройках, чтобы загрузить список самоцветов.",
                            "Set the Dota 2 path in settings to load gems from the game."
                        )
                    } else {
                        crate::tr!("Загрузка данных самоцветов из игры…", "Loading gem data from game…")
                    };
                    ui.label(egui::RichText::new(msg).size(13.0).color(theme::TEXT_DIM));
                    return;
                }

                // ---- 1. Visual Dota-style Socket Cards (show what's socketed + click to edit)
                let color_tex_ref = gem_tex.as_ref().map(|t| (&t.color_base, &t.color_mask));
                let kinetic_tex_ref = gem_tex.as_ref().and_then(|t| t.kinetic.as_ref());
                let ethereal_tex_ref = gem_tex.as_ref().and_then(|t| t.ethereal.as_ref());

                let mut socket_kinds: Vec<GemTab> = Vec::new();
                if prismatic_item_id.is_some() {
                    socket_kinds.push(GemTab::Prismatic);
                }
                socket_kinds.push(GemTab::Ethereal);
                if !hero_kinetics.is_empty() {
                    socket_kinds.push(GemTab::Kinetic);
                }
                let sock_gap = 8.0f32;
                let sock_avail = ui.available_width();
                let sock_w = (sock_avail - sock_gap * (socket_kinds.len().saturating_sub(1) as f32))
                    / socket_kinds.len().max(1) as f32;

                ui.horizontal(|ui| {
                    ui.spacing_mut().item_spacing.x = sock_gap;
                    for &kind in &socket_kinds {
                        let selected_card = active_tab == kind;
                        match kind {
                            GemTab::Prismatic => {
                                let gc = cur_prismatic
                                    .as_deref()
                                    .and_then(|n| palette.iter().find(|c| c.name.eq_ignore_ascii_case(n.trim())));
                                let val = gc
                                    .map(|c| c.label.as_str())
                                    .unwrap_or(crate::tr!("По умолчанию", "Default"));
                                let (clicked, cleared) = gem_socket_card(
                                    ui,
                                    crate::tr!("Призматический", "Prismatic"),
                                    val,
                                    SocketCardIcon::Prismatic(color_tex_ref, gc.map(|c| c.rgb)),
                                    gc.map(|c| c.rgb),
                                    selected_card,
                                    cur_prismatic.is_some(),
                                    sock_w,
                                );
                                if cleared {
                                    pick_prismatic = Some(None);
                                } else if clicked {
                                    next_tab = Some(GemTab::Prismatic);
                                }
                            }
                            GemTab::Ethereal => {
                                let eth = cur_ethereal
                                    .as_ref()
                                    .and_then(|p| all_ethereals.iter().find(|e| e.id == p.effect));
                                let rgb = eth.map(|e| {
                                    crate::gems::ethereal_rgb(
                                        e,
                                        cur_ethereal.as_ref().and_then(|p| p.color.as_deref()),
                                        &palette,
                                    )
                                    .unwrap_or([0x88, 0xD4, 0xFF])
                                });
                                let val = eth
                                    .map(|e| e.label())
                                    .unwrap_or(crate::tr!("Пусто", "Empty"));
                                let eth_icon = if cur_ethereal.is_some() {
                                    ethereal_tex_ref
                                } else {
                                    gem_tex.as_ref().and_then(|t| t.gem_stat_empty.as_ref()).or(ethereal_tex_ref)
                                };
                                let (clicked, cleared) = gem_socket_card(
                                    ui,
                                    crate::tr!("Потусторонний", "Ethereal"),
                                    val,
                                    SocketCardIcon::Plain(eth_icon),
                                    rgb,
                                    selected_card,
                                    cur_ethereal.is_some(),
                                    sock_w,
                                );
                                if cleared {
                                    pick_ethereal = Some(None);
                                } else if clicked {
                                    next_tab = Some(GemTab::Ethereal);
                                }
                            }
                            GemTab::Kinetic => {
                                let val = if cur_kinetics.is_empty() {
                                    crate::tr!("Пусто", "Empty").to_string()
                                } else if cur_kinetics.len() == 1 {
                                    hero_kinetics
                                        .iter()
                                        .find(|k| k.id == cur_kinetics[0])
                                        .map(|k| k.label().to_string())
                                        .unwrap_or_else(|| "1".to_string())
                                } else {
                                    crate::trf!("Выбрано: {}", "Active: {}", cur_kinetics.len())
                                };
                                let kin_icon = if !cur_kinetics.is_empty() {
                                    kinetic_tex_ref
                                } else {
                                    gem_tex.as_ref().and_then(|t| t.gem_stat_empty.as_ref()).or(kinetic_tex_ref)
                                };
                                let (clicked, cleared) = gem_socket_card(
                                    ui,
                                    crate::tr!("Кинетические", "Kinetic"),
                                    &val,
                                    SocketCardIcon::Plain(kin_icon),
                                    (!cur_kinetics.is_empty()).then_some([0xD4, 0xA8, 0x6A]),
                                    selected_card,
                                    !cur_kinetics.is_empty(),
                                    sock_w,
                                );
                                if cleared {
                                    clear_kinetics = true;
                                } else if clicked {
                                    next_tab = Some(GemTab::Kinetic);
                                }
                            }
                        }
                    }
                });
                ui.add_space(10.0);

                // ---- 3. Inline color swatch strip for tintable classic Ethereal gems (zero screen switching!)
                if active_tab == GemTab::Ethereal {
                    let selected_eth = cur_ethereal
                        .as_ref()
                        .and_then(|p| all_ethereals.iter().find(|e| e.id == p.effect));
                    if let Some(eth) = selected_eth.filter(|e| e.colorable) {
                        let cur_col = cur_ethereal.as_ref().and_then(|p| p.color.as_deref());
                        ui.horizontal(|ui| {
                            ui.label(
                                egui::RichText::new(crate::tr!("Цвет эффекта:", "Effect color:"))
                                    .size(12.0)
                                    .color(theme::TEXT_DIM),
                            );
                            egui::ScrollArea::horizontal()
                                .id_salt(("ethereal_swatch_strip", &target_id))
                                .show(ui, |ui| {
                                    ui.horizontal(|ui| {
                                        ui.spacing_mut().item_spacing.x = 5.0;
                                        let def_rgb = eth.default_color.unwrap_or([0xD0, 0x3D, 0x33]);
                                        if color_swatch_dot(
                                            ui,
                                            def_rgb,
                                            cur_col.is_none(),
                                            crate::tr!("По умолчанию", "Default"),
                                        )
                                        .clicked()
                                        {
                                            pick_ethereal_color = Some(None);
                                        }
                                        for c in palette {
                                            let is_cur = cur_col.is_some_and(|n| n.eq_ignore_ascii_case(&c.name));
                                            if color_swatch_dot(ui, c.rgb, is_cur, &c.label).clicked() {
                                                pick_ethereal_color = Some(Some(c.name.clone()));
                                            }
                                        }
                                    });
                                });
                        });
                        ui.add_space(8.0);
                    }
                }

                // ---- 4. Search bar
                ui.horizontal(|ui| {
                    let hint = match active_tab {
                        GemTab::Prismatic => crate::tr!("Поиск цвета…", "Search color…"),
                        GemTab::Kinetic => crate::tr!("Поиск кинетического самоцвета…", "Search kinetic gem…"),
                        GemTab::Ethereal => crate::tr!("Поиск эффекта (Frostbloom, Flame…)", "Search effect (Frostbloom, Flame…)"),
                    };
                    ui.add(
                        egui::TextEdit::singleline(&mut self.gem_search)
                            .hint_text(hint)
                            .desired_width(280.0)
                            .margin(egui::Margin::symmetric(10.0, 6.0)),
                    );
                    if !self.gem_search.is_empty()
                        && theme::icon_button_ex(ui, Icon::Close, 26.0, theme::TEXT_DIM, crate::tr!("Очистить", "Clear"))
                            .clicked()
                    {
                        self.gem_search.clear();
                    }
                });
                ui.add_space(8.0);

                // ---- 5. Picker grid
                let q = self.gem_search.trim().to_ascii_lowercase();
                let avail = ui.available_width() - 8.0;
                let gap = 8.0f32;

                match active_tab {
                    GemTab::Prismatic => {
                        let filtered: Vec<&crate::gems::GemColor> = palette
                            .iter()
                            .filter(|c| {
                                q.is_empty()
                                    || c.label.to_ascii_lowercase().contains(&q)
                                    || c.name.to_ascii_lowercase().contains(&q)
                                    || c.hex.to_ascii_lowercase().contains(&q)
                            })
                            .collect();
                        let cols = (((avail + gap) / (190.0 + gap)).floor() as usize).max(1);
                        let cell_w = (avail - gap * (cols as f32 - 1.0)) / cols as f32;
                        egui::ScrollArea::vertical()
                            .id_salt(("gem_picker_prismatic", &target_id))
                            .max_height(370.0)
                            .auto_shrink([false, false])
                            .show(ui, |ui| {
                                if q.is_empty() {
                                    if gem_color_tile(
                                        ui,
                                        crate::tr!("По умолчанию", "Default"),
                                        crate::tr!("Оригинальный цвет", "Original color"),
                                        None,
                                        color_tex_ref,
                                        cur_prismatic.is_none(),
                                        avail,
                                        44.0,
                                    )
                                    .clicked()
                                    {
                                        pick_prismatic = Some(None);
                                    }
                                    ui.add_space(8.0);
                                }
                                if filtered.is_empty() {
                                    ui.label(egui::RichText::new(crate::tr!("Ничего не найдено", "Nothing found")).size(12.5).color(theme::TEXT_FAINT));
                                    return;
                                }
                                for row in filtered.chunks(cols) {
                                    ui.horizontal(|ui| {
                                        ui.spacing_mut().item_spacing.x = gap;
                                        for c in row {
                                            let active = cur_prismatic
                                                .as_deref()
                                                .is_some_and(|cur| cur.eq_ignore_ascii_case(&c.name));
                                            let hex_txt = format!("#{}", c.hex);
                                            if gem_color_tile(ui, &c.label, &hex_txt, Some(c.rgb), color_tex_ref, active, cell_w, 48.0).clicked() {
                                                pick_prismatic = Some(Some(c.name.clone()));
                                            }
                                        }
                                    });
                                    ui.add_space(gap);
                                }
                            });
                    }
                    GemTab::Kinetic => {
                        let filtered: Vec<&crate::gems::KineticGem> = hero_kinetics
                            .iter()
                            .copied()
                            .filter(|k| {
                                q.is_empty()
                                    || k.label().to_ascii_lowercase().contains(&q)
                                    || k.label_en.to_ascii_lowercase().contains(&q)
                                    || k.name.to_ascii_lowercase().contains(&q)
                            })
                            .collect();
                        let cols = (((avail + gap) / (250.0 + gap)).floor() as usize).max(1);
                        let cell_w = (avail - gap * (cols as f32 - 1.0)) / cols as f32;
                        egui::ScrollArea::vertical()
                            .id_salt(("gem_picker_kinetic", &target_id))
                            .max_height(370.0)
                            .auto_shrink([false, false])
                            .show(ui, |ui| {
                                if filtered.is_empty() {
                                    ui.label(egui::RichText::new(crate::tr!("Ничего не найдено", "Nothing found")).size(12.5).color(theme::TEXT_FAINT));
                                    return;
                                }
                                for row in filtered.chunks(cols) {
                                    ui.horizontal(|ui| {
                                        ui.spacing_mut().item_spacing.x = gap;
                                        for k in row {
                                            let active = cur_kinetics.contains(&k.id);
                                            let mut tags = Vec::new();
                                            if k.has_activity() { tags.push(crate::tr!("Анимации", "Animations")); }
                                            if k.has_particle() { tags.push(crate::tr!("Эффекты", "Effects")); }
                                            if k.has_ability_icon() { tags.push(crate::tr!("Иконка", "Icon")); }
                                            let sub = tags.join(" · ");
                                            if gem_socket_tile(ui, k.label(), &sub, kinetic_tex_ref, Some([0xD4, 0xA8, 0x6A]), active, cell_w, 52.0).clicked() {
                                                toggle_kinetic = Some(k.id);
                                            }
                                        }
                                    });
                                    ui.add_space(gap);
                                }
                            });
                    }
                    GemTab::Ethereal => {
                        let filtered: Vec<&crate::gems::EtherealGem> = all_ethereals
                            .iter()
                            .filter(|e| {
                                q.is_empty()
                                    || e.label().to_ascii_lowercase().contains(&q)
                                    || e.label_en.to_ascii_lowercase().contains(&q)
                                    || e.system.to_ascii_lowercase().contains(&q)
                            })
                            .collect();
                        let seasonal: Vec<&crate::gems::EtherealGem> = filtered.iter().copied().filter(|e| e.seasonal).collect();
                        let classic: Vec<&crate::gems::EtherealGem> = filtered.iter().copied().filter(|e| !e.seasonal).collect();
                        let cols = (((avail + gap) / (196.0 + gap)).floor() as usize).max(1);
                        let cell_w = (avail - gap * (cols as f32 - 1.0)) / cols as f32;
                        egui::ScrollArea::vertical()
                            .id_salt(("gem_picker_ethereal", &target_id))
                            .max_height(370.0)
                            .auto_shrink([false, false])
                            .show(ui, |ui| {
                                if filtered.is_empty() {
                                    ui.label(egui::RichText::new(crate::tr!("Ничего не найдено", "Nothing found")).size(12.5).color(theme::TEXT_FAINT));
                                    return;
                                }
                                if !seasonal.is_empty() {
                                    theme::caption(ui, crate::tr!("Необычные эффекты", "Unusual effects"));
                                    ui.add_space(4.0);
                                    for row in seasonal.chunks(cols) {
                                        ui.horizontal(|ui| {
                                            ui.spacing_mut().item_spacing.x = gap;
                                            for e in row {
                                                let active = cur_ethereal.as_ref().is_some_and(|p| p.effect == e.id);
                                                if gem_socket_tile(ui, e.label(), crate::tr!("Необычный", "Unusual"), ethereal_tex_ref, Some([0x88, 0xD4, 0xFF]), active, cell_w, 52.0).clicked() {
                                                    pick_ethereal = Some(if active { None } else { Some(e.id) });
                                                }
                                            }
                                        });
                                        ui.add_space(gap);
                                    }
                                    ui.add_space(6.0);
                                }
                                if !classic.is_empty() {
                                    theme::caption(ui, crate::tr!("Классические потусторонние", "Classic ethereal"));
                                    ui.add_space(4.0);
                                    for row in classic.chunks(cols) {
                                        ui.horizontal(|ui| {
                                            ui.spacing_mut().item_spacing.x = gap;
                                            for e in row {
                                                let active = cur_ethereal.as_ref().is_some_and(|p| p.effect == e.id);
                                                let dot = if active {
                                                    crate::gems::ethereal_rgb(
                                                        e,
                                                        cur_ethereal.as_ref().and_then(|p| p.color.as_deref()),
                                                        &palette,
                                                    )
                                                } else {
                                                    e.default_color
                                                };
                                                let sub = if e.colorable {
                                                    crate::tr!("Смена цвета", "Tintable")
                                                } else {
                                                    crate::tr!("Эффект", "Effect")
                                                };
                                                if gem_socket_tile(ui, e.label(), sub, ethereal_tex_ref, dot, active, cell_w, 52.0).clicked() {
                                                    pick_ethereal = Some(if active { None } else { Some(e.id) });
                                                }
                                            }
                                        });
                                        ui.add_space(gap);
                                    }
                                }
                            });
                    }
                }
            });

        if let Some(t) = next_tab {
            self.gem_tab = t;
            self.gem_search.clear();
        }
        if let Some(choice) = pick_prismatic {
            if let Some(pid) = prismatic_item_id {
                self.set_gem(&pid, choice.as_deref());
            }
        }
        if let Some(kid) = toggle_kinetic {
            self.toggle_kinetic_gem(&target_id, &hero_name, kid);
        }
        if clear_kinetics {
            self.clear_kinetic_gems(&target_id, &hero_name);
        }
        if let Some(choice) = pick_ethereal {
            self.set_ethereal_gem(&target_id, choice);
        }
        if let Some(col_choice) = pick_ethereal_color {
            self.set_ethereal_color(&target_id, col_choice);
        }
        if !open {
            self.gem_window = None;
        }
    }

    pub(super) fn update_banner(&mut self, ctx: &egui::Context) {
        if self.update_dismissed {
            return;
        }
        let Some(rel) = self.update_available.clone() else { return };
        let mut open_release = false;
        let mut start_auto_update = false;
        let mut dismiss = false;
        let installing = self.update_install.is_some();
        let install_msg = self.update_install_msg.clone();
        egui::TopBottomPanel::top("update_banner")
            .frame(
                egui::Frame::none()
                    .outer_margin(egui::Margin { left: 0.0, right: PANEL_GAP, top: 0.0, bottom: 0.0 })
                    .inner_margin(egui::Margin { left: 20.0, right: 12.0, top: 10.0, bottom: 2.0 }),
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

                            let (dot_rect, _) = ui.allocate_exact_size(egui::vec2(8.0, 30.0), Sense::hover());
                            ui.painter().circle_filled(dot_rect.center(), 3.5, theme::ACCENT);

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

                            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                                ui.spacing_mut().item_spacing.x = 8.0;

                                let later_resp = ui
                                    .add_enabled_ui(!installing, |ui| {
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
                                        install_msg
                                            .unwrap_or_else(|| crate::tr!("Обновление...", "Updating...").to_string())
                                    } else {
                                        crate::tr!("Обновить и перезапустить", "Update and restart").to_string()
                                    };
                                    let auto_resp = ui
                                        .add_enabled_ui(!installing, |ui| {
                                            theme::button(
                                                ui,
                                                Some(Icon::Download),
                                                &auto_label,
                                                egui::vec2(0.0, 30.0),
                                                if installing { Kind::Secondary } else { Kind::Brand },
                                            )
                                        })
                                        .inner
                                        .on_hover_text(crate::trf!(
                                            "Скачать {} и автоматически перезапустить лаунчер",
                                            "Download {} and automatically restart the launcher",
                                            rel.tag
                                        ));
                                    if auto_resp.clicked() && !installing {
                                        start_auto_update = true;
                                    }
                                }
                            });
                        });
                    });
            });
        if open_release {
            crate::win::open_url(&rel.url);
        }
        if start_auto_update {
            if let (Some(zip_url), Some(sha256_url)) = (rel.zip_url, rel.sha256_url) {
                self.update_install_msg = Some(crate::tr!("Подготовка...", "Preparing...").to_string());
                self.update_install = Some(crate::update::spawn_install(ctx.clone(), zip_url, sha256_url));
            }
        }
        if dismiss {
            self.update_dismissed = true;
        }
    }

    pub(super) fn confirm_dialog(&mut self, ctx: &egui::Context) {
        if !self.confirm_restart {
            return;
        }
        let mut close = ctx.input(|i| i.key_pressed(egui::Key::Escape));
        let mut go = false;
        theme::modal(ctx, "confirm_restart", 400.0, |ui| {
            dialog_title(ui, crate::tr!("Перезапустить Dota 2?", "Restart Dota 2?"));
            dialog_text(
                ui,
                crate::tr!("Не удалось узнать, идёт ли матч: Dota запущена без параметра \
                 -gamestateintegration (лаунчер добавляет его сам, когда запускает игру).", "Could not tell whether a match is on: Dota was started without -gamestateintegration (the launcher adds it itself when it starts the game)."),
                theme::TEXT_DIM,
            );
            dialog_text(ui, crate::tr!("Перезапускайте только из главного меню.", "Restart only from the main menu."), theme::ACCENT_HI);
            ui.add_space(14.0);
            dialog_buttons(ui, |ui| {
                if theme::button(ui, None, crate::tr!("Я в меню, перезапустить", "I am in the menu, restart"), egui::Vec2::ZERO, Kind::Primary).clicked() {
                    go = true;
                }
                if theme::button(ui, None, crate::tr!("Отмена", "Cancel"), egui::Vec2::ZERO, Kind::Secondary).clicked() {
                    close = true;
                }
            });
        });
        if go {
            self.confirm_restart = false;
            self.start_job(ctx, true);
        } else if close {
            self.confirm_restart = false;
        }
    }

    pub(super) fn revert_dialog(&mut self, ctx: &egui::Context) {
        if !self.confirm_revert {
            return;
        }
        let mut close = ctx.input(|i| i.key_pressed(egui::Key::Escape));
        let mut go = false;
        theme::modal(ctx, "confirm_revert", 420.0, |ui| {
            dialog_title(ui, crate::tr!("Откатить все изменения?", "Revert everything?"));
            dialog_text(
                ui,
                crate::tr!(
                    "Лаунчер уберёт всё, что менял в игре: подмены моделей и эффектов (в памяти и файлами), \
                     таблицу предметов для пустых слотов и её строки в gameinfo и dota.signatures, \
                     свои строки в autoexec.cfg и конфиг GSI.",
                    "The launcher takes back everything it changed in the game: model and effect swaps (in memory \
                     and as files), the item table for empty slots with its gameinfo and dota.signatures lines, \
                     its autoexec.cfg lines and the GSI config."
                ),
                theme::TEXT_DIM,
            );
            dialog_text(ui, crate::tr!("Пресеты и настройки лаунчера останутся.", "Presets and launcher settings stay."), theme::TEXT_FAINT);
            ui.add_space(14.0);
            dialog_buttons(ui, |ui| {
                if theme::button(ui, Some(Icon::Revert), crate::tr!("Откатить", "Revert"), egui::Vec2::ZERO, Kind::Danger).clicked() {
                    go = true;
                }
                if theme::button(ui, None, crate::tr!("Отмена", "Cancel"), egui::Vec2::ZERO, Kind::Secondary).clicked() {
                    close = true;
                }
            });
        });
        if go {
            self.confirm_revert = false;
            self.revert_all();
        } else if close {
            self.confirm_revert = false;
        }
    }

    pub(super) fn preset_dialogs(&mut self, ctx: &egui::Context) {
        // ---- rename preset modal
        if let Some((idx, mut draft, need_focus)) = self.rename_preset.take() {
            if idx < self.profiles.len() {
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
                    if resp.has_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter)) {
                        save = true;
                    }
                    ui.add_space(14.0);
                    dialog_buttons(ui, |ui| {
                        if theme::button(ui, None, crate::tr!("Сохранить", "Save"), egui::Vec2::ZERO, Kind::Primary).clicked() {
                            save = true;
                        }
                        if theme::button(ui, None, crate::tr!("Отмена", "Cancel"), egui::Vec2::ZERO, Kind::Secondary).clicked() {
                            cancel = true;
                        }
                    });
                });
                if save {
                    let trimmed = draft.trim();
                    if !trimmed.is_empty() {
                        self.profiles[idx].name = trimmed.to_string();
                        self.profiles_dirty = true;
                    }
                } else if !cancel {
                    self.rename_preset = Some((idx, draft, false));
                }
            }
        }

        // ---- confirm clear preset modal
        if let Some(idx) = self.confirm_clear_preset {
            if idx >= self.profiles.len() {
                self.confirm_clear_preset = None;
            } else {
                let name = self.profiles[idx].name.clone();
                let count = self.profiles[idx].skins.len();
                let mut close = ctx.input(|i| i.key_pressed(egui::Key::Escape));
                let mut go = false;
                theme::modal(ctx, "confirm_clear_preset", 400.0, |ui| {
                    dialog_title(ui, crate::tr!("Очистить пресет?", "Clear preset?"));
                    dialog_text(
                        ui,
                        &crate::trf!(
                            "Из пресета «{name}» будут сняты все выбранные предметы ({count}), стили, гемы и эффекты способностей.",
                            "All selected items ({count}), styles, gems and ability effects will be removed from preset “{name}”."
                        ),
                        theme::TEXT_DIM,
                    );
                    ui.add_space(14.0);
                    dialog_buttons(ui, |ui| {
                        if theme::button(ui, Some(Icon::Delete), crate::tr!("Очистить", "Clear"), egui::Vec2::ZERO, Kind::Danger).clicked() {
                            go = true;
                        }
                        if theme::button(ui, None, crate::tr!("Отмена", "Cancel"), egui::Vec2::ZERO, Kind::Secondary).clicked() {
                            close = true;
                        }
                    });
                });
                if go {
                    self.profiles[idx].skins.clear();
                    self.profiles[idx].styles.clear();
                    self.profiles[idx].gems.clear();
                    self.profiles[idx].kinetic_gems.clear();
                    self.profiles[idx].ethereal_gems.clear();
                    self.profiles[idx].ability_effects.clear();
                    self.profiles[idx].persona_items.clear();
                    if idx == self.active_index() {
                        self.only_selected = false;
                        self.heroes_only_equipped = false;
                    }
                    self.profiles_dirty = true;
                    self.set_status(
                        StatusKind::Ok,
                        crate::trf!("Пресет «{name}» очищен", "Preset “{name}” cleared"),
                    );
                    self.confirm_clear_preset = None;
                } else if close {
                    self.confirm_clear_preset = None;
                }
            }
        }

        // ---- confirm delete preset modal
        if let Some(idx) = self.confirm_delete_preset {
            if idx >= self.profiles.len() || self.profiles.len() <= 1 {
                self.confirm_delete_preset = None;
            } else {
                let name = self.profiles[idx].name.clone();
                let count = self.profiles[idx].skins.len();
                let mut close = ctx.input(|i| i.key_pressed(egui::Key::Escape));
                let mut go = false;
                theme::modal(ctx, "confirm_delete_preset", 400.0, |ui| {
                    dialog_title(ui, crate::tr!("Удалить пресет?", "Delete preset?"));
                    dialog_text(
                        ui,
                        &crate::trf!(
                            "Пресет «{name}» (предметов: {count}) будет удалён без возможности восстановления.",
                            "Preset “{name}” ({count} items) will be permanently deleted."
                        ),
                        theme::TEXT_DIM,
                    );
                    ui.add_space(14.0);
                    dialog_buttons(ui, |ui| {
                        if theme::button(ui, Some(Icon::Delete), crate::tr!("Удалить", "Delete"), egui::Vec2::ZERO, Kind::Danger).clicked() {
                            go = true;
                        }
                        if theme::button(ui, None, crate::tr!("Отмена", "Cancel"), egui::Vec2::ZERO, Kind::Secondary).clicked() {
                            close = true;
                        }
                    });
                });
                if go {
                    self.profiles.remove(idx);
                    let next = if self.active > idx {
                        self.active - 1
                    } else {
                        self.active.min(self.profiles.len().saturating_sub(1))
                    };
                    self.set_active(next);
                    self.profiles_dirty = true;
                    self.set_status(
                        StatusKind::Ok,
                        crate::trf!("Пресет «{name}» удалён", "Preset “{name}” deleted"),
                    );
                    self.confirm_delete_preset = None;
                } else if close {
                    self.confirm_delete_preset = None;
                }
            }
        }
    }
}
