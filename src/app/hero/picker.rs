use super::*;

impl LauncherApp {
    // ------------------------------------------------------------ hero grid

    pub(super) fn hero_picker(&mut self, ctx: &egui::Context) {
        let active_idx = self.active_index();
        let cache_key = (self.catalog_state.rev, self.persist.store_rev, active_idx);
        if self.hero.picker_cache.as_ref().map(|(k, _)| *k) != Some(cache_key) {
            let profile = profile_at(&self.profiles, active_idx);
            let selected: std::collections::HashSet<&str> =
                profile.skins.iter().map(String::as_str).collect();
            let active_ab_fx = &profile.ability_effects;
            let active_persona_items = &profile.persona_items;
            // hero -> (portrait, item count, equipped count); portraits come from single-hero items
            let mut heroes: std::collections::BTreeMap<String, (Option<String>, usize, usize)> =
                Default::default();
            let mut general = (0usize, 0usize);
            for skin in &self.catalog.skins {
                let eq = usize::from(selected.contains(skin.id.as_str()));
                if skin.is_general() {
                    general.0 += 1;
                    general.1 += eq;
                    continue;
                }
                let names = skin.hero_names();
                for h in &names {
                    let entry = heroes.entry(h.to_string()).or_default();
                    entry.1 += 1;
                    entry.2 += eq;
                    if entry.0.is_none() && names.len() == 1 {
                        entry.0 = skin.preview.clone();
                    }
                }
            }
            for key in active_ab_fx.keys().chain(active_persona_items.keys()) {
                if let Some((h, _)) = key.rsplit_once('|') {
                    if let Some(entry) = heroes.get_mut(h) {
                        entry.2 += 1;
                    }
                }
            }
            let mut tiles: Vec<(String, Option<String>, usize, usize)> =
                Vec::with_capacity(heroes.len() + 1);
            if general.0 > 0 {
                tiles.push((NO_HERO.to_string(), None, general.0, general.1));
            }
            tiles.extend(heroes.into_iter().map(|(h, (p, n, eq))| (h, p, n, eq)));
            let equipped_heroes = tiles.iter().filter(|(_, _, _, eq)| *eq > 0).count();
            self.hero.picker_cache = Some((
                cache_key,
                HeroPickerCache {
                    tiles,
                    equipped_heroes,
                },
            ));
        }
        let only_equipped = self.hero.only_equipped;

        // type-to-find: letters typed while no text field has the keyboard light up
        // the heroes whose names fit and dim the rest; Backspace takes a letter back,
        // Esc clears, Enter opens the first one. The letters fade after a moment.
        const TYPED_FOR: Duration = Duration::from_millis(3000);
        if !self.hero.typed.is_empty() && self.hero.typed_at.elapsed() > TYPED_FOR {
            self.hero.typed.clear();
        }
        let mut typed_changed = false;
        let mut open_typed = false;
        if self.modals.active.is_none() && ctx.memory(|m| m.focused().is_none()) {
            let events = ctx.input(|i| i.events.clone());
            for e in events {
                match e {
                    egui::Event::Text(t) => {
                        let t: String = t.chars().filter(|c| !c.is_control()).collect();
                        if !t.is_empty() && !(self.hero.typed.is_empty() && t.trim().is_empty()) {
                            self.hero.typed.push_str(&t);
                            typed_changed = true;
                        }
                    }
                    egui::Event::Key {
                        key: egui::Key::Backspace,
                        pressed: true,
                        ..
                    } if !self.hero.typed.is_empty() => {
                        self.hero.typed.pop();
                        typed_changed = true;
                    }
                    egui::Event::Key {
                        key: egui::Key::Escape,
                        pressed: true,
                        ..
                    } if !self.hero.typed.is_empty() => {
                        self.hero.typed.clear();
                        typed_changed = true;
                    }
                    egui::Event::Key {
                        key: egui::Key::Enter,
                        pressed: true,
                        ..
                    } => open_typed = true,
                    _ => {}
                }
            }
        }
        if typed_changed {
            self.hero.typed_at = Instant::now();
        }
        let typed = self.hero.typed.to_lowercase();
        let Some((_, cached_picker)) = self.hero.picker_cache.as_ref() else {
            return;
        };
        let equipped_heroes = cached_picker.equipped_heroes;
        let visible_tiles: Vec<&(String, Option<String>, usize, usize)> = cached_picker
            .tiles
            .iter()
            .filter(|(_, _, _, eq)| !only_equipped || *eq > 0)
            .collect();
        // the names that start so; else those with a word that does; else any that hold it
        let matches: Vec<usize> = if typed.is_empty() {
            Vec::new()
        } else {
            let names: Vec<String> = visible_tiles
                .iter()
                .map(|t| hero_title(&t.0).to_lowercase())
                .collect();
            let pick = |f: &dyn Fn(&str) -> bool| {
                (0..names.len())
                    .filter(|&i| f(&names[i]))
                    .collect::<Vec<_>>()
            };
            let starts = pick(&|n| n.starts_with(&typed));
            let words = if starts.is_empty() {
                pick(&|n| n.split([' ', '-']).any(|w| w.starts_with(&typed)))
            } else {
                starts
            };
            if words.is_empty() {
                pick(&|n| n.contains(&typed))
            } else {
                words
            }
        };
        let matched = matches.first().copied();
        // the letters stay a moment, then fade out
        let shown = self.hero.typed_at.elapsed().as_secs_f32();
        let fade = 1.0 - ((shown - 1.5) / 1.5).clamp(0.0, 1.0);
        if !self.hero.typed.is_empty() {
            // Avoid spinning at monitor refresh rate while opacity is still solid (first 1.5 s).
            if shown < 1.5 {
                ctx.request_repaint_after(Duration::from_secs_f32((1.5 - shown).max(0.016)));
            } else {
                ctx.request_repaint_after(Duration::from_millis(16));
            }
        }
        let typed_text = self.hero.typed.clone();

        let mut picked: Option<String> = None;
        let mut clear_from_grid: Option<String> = None;
        let mut toggle_only_equipped = false;
        if open_typed {
            if let Some(i) = matched {
                picked = Some(visible_tiles[i].0.clone());
            }
        }
        let assets = &self.assets;
        let icons = &mut self.icons;

        content_panel(ctx, |ui| {
            ui.horizontal(|ui| {
                ui.label(
                    egui::RichText::new(crate::tr!("Выберите героя", "Choose a hero"))
                        .font(bold_font(20.0))
                        .color(theme::TEXT),
                );
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    ui.add_space(8.0);
                    if theme::toggle_chip(
                        ui,
                        Icon::Check,
                        crate::tr!("С предметами", "Customized"),
                        equipped_heroes,
                        only_equipped,
                        theme::EQUIPPED,
                    )
                    .on_hover_text(crate::tr!(
                        "Показать только героев с выбранными предметами в этом пресете",
                        "Show only heroes with selected items in this preset"
                    ))
                    .clicked()
                    {
                        toggle_only_equipped = true;
                    }
                });
            });
            ui.add_space(12.0);
            if visible_tiles.is_empty() {
                let hint = if only_equipped && equipped_heroes == 0 {
                    crate::tr!(
                        "В этом пресете пока не выбрано ни одного предмета",
                        "No items selected in this preset yet"
                    )
                } else {
                    crate::tr!(
                        "Попробуйте другое имя или сбросьте фильтр",
                        "Try another name or reset the filter"
                    )
                };
                nothing_found(ui, hint);
                return;
            }

            let avail = ui.available_width() - 8.0;
            let cols = (((avail + GAP) / (HERO_W + GAP)).floor() as usize).max(1);
            let w = (avail - GAP * (cols as f32 - 1.0)) / cols as f32;
            let rows = visible_tiles.len().div_ceil(cols);
            let panel = ui.max_rect();
            let pitch = HERO_H + GAP;
            let mut scroll = egui::ScrollArea::vertical()
                .id_salt("hero_picker_page")
                .auto_shrink([false, false]);
            if typed_changed {
                if let Some(i) = matched {
                    // the found hero's row near the top
                    scroll =
                        scroll.vertical_scroll_offset(((i / cols) as f32 - 0.5).max(0.0) * pitch);
                }
            }
            ui.scope(|ui| {
                ui.spacing_mut().item_spacing.y = 0.0;
                scroll.show_rows(ui, pitch, rows, |ui, range| {
                    for row in range {
                        ui.horizontal_top(|ui| {
                            ui.spacing_mut().item_spacing.x = GAP;
                            for (k, (hero, portrait, count, eq)) in visible_tiles
                                [row * cols..((row + 1) * cols).min(visible_tiles.len())]
                                .iter()
                                .copied()
                                .enumerate()
                            {
                                let key = format!("hero:{hero}");
                                let tex = icons.get(
                                    &key,
                                    None,
                                    portrait.as_deref().map(|p| assets.join(p)),
                                );
                                let mark = (!typed.is_empty())
                                    .then(|| matches.contains(&(row * cols + k)));
                                let resp = hero_tile(
                                    ui,
                                    w,
                                    hero_title(hero),
                                    *count,
                                    tex.as_ref(),
                                    hero == NO_HERO,
                                    mark,
                                );
                                if *eq > 0 {
                                    resp.context_menu(|ui| {
                                        ui.spacing_mut().button_padding = egui::vec2(10.0, 5.0);
                                        let lbl = crate::trf!(
                                            "Снять всё с героя ({eq})",
                                            "Remove all from hero ({eq})"
                                        );
                                        if ui.button(lbl).clicked() {
                                            clear_from_grid = Some(hero.clone());
                                            ui.close_menu();
                                        }
                                    });
                                }
                                if resp.clicked() {
                                    picked = Some(hero.clone());
                                }
                            }
                        });
                        ui.add_space(GAP);
                    }
                });
            });

            if !typed_text.is_empty() {
                typed_overlay(ui.ctx(), panel, &typed_text, fade);
            }
        });
        if toggle_only_equipped {
            self.hero.only_equipped = !self.hero.only_equipped;
        }
        if !typed_text.is_empty() && picked.is_some() {
            self.hero.typed.clear();
        }

        if let Some(h) = clear_from_grid {
            self.clear_hero_items(&h);
        }
        if let Some(h) = picked {
            self.filters.hero = h;
            self.hero.slot = None;
        }
    }

    /// Removes every selected item, style and prismatic gem of `hero` from the active preset.
    pub(super) fn clear_hero_items(&mut self, hero: &str) {
        let items: Vec<(String, String)> = self
            .catalog
            .skins_for_hero(hero)
            .into_iter()
            .map(|s| (s.id.clone(), s.name.clone()))
            .collect();
        let id_set: std::collections::HashSet<&str> =
            items.iter().map(|(id, _)| id.as_str()).collect();
        let Some(removed) = self.mutate_active_atomic(|profile, _| {
            let before = profile.skins.len();
            profile.skins.retain(|id| !id_set.contains(id.as_str()));
            let removed = before.saturating_sub(profile.skins.len());
            for (id, name) in &items {
                profile.styles.remove(name);
                profile.styles.remove(id);
                profile.gems.remove(name);
                profile.gems.remove(id);
                profile.kinetic_gems.remove(name);
                profile.kinetic_gems.remove(id);
                profile.ethereal_gems.remove(name);
                profile.ethereal_gems.remove(id);
            }
            if hero != NO_HERO {
                let hero_norm = crate::schema::norm(hero);
                profile.gems.remove(hero);
                profile.kinetic_gems.retain(|k, _| {
                    !crate::gems::parse_hero_key(k)
                        .is_some_and(|(h, _)| crate::schema::norm(h) == hero_norm)
                });
                profile.ethereal_gems.retain(|k, _| {
                    !crate::gems::parse_hero_key(k)
                        .is_some_and(|(h, _)| crate::schema::norm(h) == hero_norm)
                });
                let prefix = format!("{hero}|");
                profile
                    .ability_effects
                    .retain(|k, _| !k.starts_with(&prefix));
                profile.persona_items.retain(|k, _| !k.starts_with(&prefix));
            }
            (removed, true)
        }) else {
            return;
        };
        self.set_status(
            StatusKind::Ok,
            crate::trf!(
                "С героя {} сняты все предметы ({removed})",
                "Removed all items from {} ({removed})",
                hero_title(hero)
            ),
        );
    }
}

/// A hero in the picker: the picture fills the tile, the name sits on its shaded
/// bottom; the general items' tile has no picture.
fn hero_tile(
    ui: &mut egui::Ui,
    w: f32,
    name: &str,
    count: usize,
    tex: Option<&egui::TextureHandle>,
    general: bool,
    mark: Option<bool>,
) -> egui::Response {
    let (rect, resp) = ui.allocate_exact_size(egui::vec2(w, HERO_H), Sense::click());
    if ui.is_rect_visible(rect) {
        // typing: the heroes that fit light up (`Some(true)`), the rest dim
        let lit_t = ui
            .ctx()
            .animate_bool_with_time(resp.id.with("lit"), mark == Some(true), 0.15);
        let dim_t = ui
            .ctx()
            .animate_bool_with_time(resp.id.with("dim"), mark == Some(false), 0.2);
        let hover = ui
            .ctx()
            .animate_bool_with_time(resp.id.with("h"), resp.hovered(), 0.12)
            .max(lit_t);
        let radius = theme::R_LG - 2.0;
        let r = Rounding::same(radius);
        if lit_t > 0.01 {
            // found by typing: an accent glow around the tile
            ui.painter().add(
                egui::Shadow {
                    offset: egui::Vec2::ZERO,
                    blur: 18.0,
                    spread: 1.0,
                    color: theme::ACCENT.gamma_multiply(0.55 * lit_t),
                }
                .as_shape(rect, r),
            );
        } else if hover > 0.02 {
            ui.painter().add(
                egui::Shadow {
                    offset: egui::vec2(0.0, 4.0),
                    blur: 14.0,
                    spread: -2.0,
                    color: Color32::from_black_alpha((100.0 * hover) as u8),
                }
                .as_shape(rect, r),
            );
        }
        let p = ui.painter();
        match tex {
            Some(tex) => {
                let [tw, th] = tex.size();
                let uv = zoom_uv(
                    cover_uv(tw as f32 / th.max(1) as f32, rect.aspect_ratio()),
                    1.0 + 0.06 * hover,
                );
                egui::Image::new(egui::load::SizedTexture::new(tex.id(), rect.size()))
                    .uv(uv)
                    .rounding(r)
                    .tint(theme::lerp_color(
                        Color32::from_gray(208),
                        Color32::WHITE,
                        hover,
                    ))
                    .paint_at(ui, rect);
            }
            None => {
                p.rect_filled(
                    rect,
                    r,
                    theme::lerp_color(theme::SURFACE, theme::SURFACE_HI, hover),
                );
                if general {
                    theme::fade_up(
                        ui,
                        rect,
                        r,
                        theme::VIOLET.gamma_multiply(0.14 + 0.08 * hover),
                    );
                }
                let icon = if general { Icon::Catalog } else { Icon::Heroes };
                let icon_c = if general {
                    theme::lerp_color(theme::VIOLET.gamma_multiply(0.75), theme::TEXT, hover)
                } else {
                    theme::TEXT_FAINT
                };
                theme::paint_icon(p, rect.center() - egui::vec2(0.0, 14.0), icon, 24.0, icon_c);
            }
        }
        // shade under the name
        let shade = Rect::from_min_max(Pos2::new(rect.min.x, rect.max.y - 60.0), rect.max);
        theme::fade_up(
            ui,
            shade,
            Rounding {
                nw: 0.0,
                ne: 0.0,
                sw: radius,
                se: radius,
            },
            Color32::from_black_alpha(235),
        );
        let cg = theme::galley(
            ui,
            &count.to_string(),
            FontId::proportional(11.0),
            Color32::from_white_alpha(150),
            44.0,
        );
        let g = theme::galley(
            ui,
            name,
            bold_font(13.5),
            Color32::WHITE,
            w - 28.0 - cg.size().x,
        );
        p.galley(
            Pos2::new(rect.min.x + 10.0, rect.max.y - 9.5 - g.size().y),
            g,
            Color32::WHITE,
        );
        p.galley(
            Pos2::new(
                rect.max.x - 10.0 - cg.size().x,
                rect.max.y - 10.0 - cg.size().y,
            ),
            cg,
            Color32::WHITE,
        );

        let outline = theme::lerp_color(
            Color32::from_white_alpha(16),
            Color32::from_white_alpha(95),
            hover,
        );
        p.rect_stroke(
            rect,
            r,
            Stroke::new(1.0_f32, theme::lerp_color(outline, theme::ACCENT_HI, lit_t)),
        );
        if lit_t > 0.01 {
            p.rect_stroke(rect, r, Stroke::new(2.0 * lit_t, theme::ACCENT_HI));
        }
        if dim_t > 0.01 {
            p.rect_filled(rect, r, Color32::from_black_alpha((185.0 * dim_t) as u8));
        }
    }
    resp.on_hover_cursor(egui::CursorIcon::PointingHand)
}

/// The letters typed on the hero picker, large in the middle of the page; `fade` 1..0 as they go.
fn typed_overlay(ctx: &egui::Context, panel: Rect, typed: &str, fade: f32) {
    if fade <= 0.0 {
        return;
    }
    let p = ctx.layer_painter(egui::LayerId::new(
        egui::Order::Foreground,
        egui::Id::new("hero_typed"),
    ));
    let letters =
        ctx.fonts(|f| f.layout_no_wrap(typed.to_uppercase(), bold_font(72.0), Color32::WHITE));
    let center = panel.center();
    let lpos = Pos2::new(
        center.x - letters.size().x / 2.0,
        center.y - letters.size().y / 2.0,
    );
    // a soft dark cloud behind, so the letters read over any picture
    let cloud = Rect::from_center_size(
        center,
        egui::vec2(letters.size().x + 80.0, letters.size().y + 40.0),
    );
    p.add(
        egui::Shadow {
            offset: egui::Vec2::ZERO,
            blur: 60.0,
            spread: 0.0,
            color: Color32::from_black_alpha((150.0 * fade) as u8),
        }
        .as_shape(cloud.shrink(30.0), Rounding::same(40.0)),
    );
    p.galley_with_override_text_color(
        lpos + egui::vec2(0.0, 3.0),
        letters.clone(),
        Color32::from_black_alpha((120.0 * fade) as u8),
    );
    p.galley_with_override_text_color(lpos, letters, Color32::WHITE.gamma_multiply(fade));
}
