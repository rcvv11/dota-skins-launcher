//! "Heroes" tab: pick a hero, see its slots like the in-game armory, and choose
//! an item per slot for the active preset.

use super::*;

const TILE_W: f32 = 128.0;
const TILE_H: f32 = 104.0;
const HERO_W: f32 = 150.0;
const HERO_H: f32 = 100.0;
const GAP: f32 = 12.0;

/// Display order of slots; unknown slots go last, persona variants after their base.
const SLOT_ORDER: &[&str] = &[
    "weapon", "offhand_weapon", "weapon2", "head", "shoulder", "arms", "armor", "back", "belt",
    "neck", "legs", "tail", "gloves", "mount", "summon", "misc", "body_head", "costume",
    "shapeshift", "hero_base", "ability1", "ability2", "ability3", "ability4", "ability_ultimate",
    "ambient_effects", "taunt", "voice", "persona_selector",
    // general (not hero) slots
    "courier", "ward", "terrain", "weather", "emblem", "hud_skin", "cursor_pack", "announcer",
    "mega_kills", "music", "loading_screen", "versus_screen", "teleport_effect", "streak_effect",
    "map_effect", "multikill_banner", "heroic_statue", "pet_effigy", "radiant_creeps",
    "dire_creeps", "radiant_siege_creeps", "dire_siege_creeps", "radiant_towers", "dire_towers",
    "roshan", "tormentor",
];

/// The "Sets" tile's key among the slots.
const SETS: &str = "__sets";
/// The "Ability Effects" tile's key among the slots.
const ABILITY_FX: &str = "__ability_fx";

fn slot_rank(slot: &str) -> (usize, usize, String) {
    let (base, persona) = match slot.strip_suffix("_persona_1") {
        Some(b) => (b, 1),
        None => (slot, 0),
    };
    let pos = SLOT_ORDER.iter().position(|s| *s == base).unwrap_or(SLOT_ORDER.len());
    (persona, pos, slot.to_string())
}

use crate::catalog::is_persona_slot;

/// Slot caption without the "(persona)" suffix — the tab already says it.
fn tile_label(slot: &str) -> String {
    if slot == SETS {
        return crate::tr!("Наборы", "Sets").to_string();
    }
    if slot == ABILITY_FX {
        return crate::tr!("Эффекты способностей", "Ability Effects").to_string();
    }
    match slot.strip_suffix("_persona_1") {
        Some(base) => catalog::slot_label(base),
        None if slot == "persona_selector" => crate::tr!("Персона", "Persona").to_string(),
        None => catalog::slot_label(slot),
    }
}

fn belongs(skin: &Skin, hero: &str) -> bool {
    if hero == NO_HERO {
        skin.is_general()
    } else {
        skin.fits_hero(hero)
    }
}

fn hero_title(hero: &str) -> &str {
    if hero == NO_HERO {
        crate::tr!("Общее", "General")
    } else {
        hero
    }
}

impl LauncherApp {
    pub(super) fn heroes_central(&mut self, ctx: &egui::Context) {
        self.icons.begin_frame(ctx);
        if self.hero_filter.is_empty() {
            self.hero_picker(ctx);
        } else {
            let hero = self.hero_filter.clone();
            self.hero_slots(ctx, &hero);
        }
    }

    // ------------------------------------------------------------ hero grid

    fn hero_picker(&mut self, ctx: &egui::Context) {
        let query = self.search.trim().to_lowercase();

        let selected = self.selected_ids();
        let active_ab_fx = &self.profiles[self.active_index()].ability_effects;
        // hero -> (portrait, item count, equipped count); portraits come from single-hero items
        let mut heroes: std::collections::BTreeMap<String, (Option<String>, usize, usize)> =
            Default::default();
        let mut general = (0usize, 0usize);
        for skin in &self.catalog.skins {
            let eq = usize::from(selected.contains(&skin.id));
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
        for key in active_ab_fx.keys() {
            if let Some((h, _)) = key.rsplit_once('|') {
                if let Some(entry) = heroes.get_mut(h) {
                    entry.2 += 1;
                }
            }
        }
        let mut tiles: Vec<(String, Option<String>, usize, usize)> = Vec::new();
        if general.0 > 0 {
            tiles.push((NO_HERO.to_string(), None, general.0, general.1));
        }
        tiles.extend(heroes.into_iter().map(|(h, (p, n, eq))| (h, p, n, eq)));
        tiles.retain(|(h, _, _, _)| query.is_empty() || hero_title(h).to_lowercase().contains(&query));

        // type-to-find: letters typed while no text field has the keyboard light up
        // the heroes whose names fit and dim the rest; Backspace takes a letter back,
        // Esc clears, Enter opens the first one. The letters fade after a moment.
        const TYPED_FOR: Duration = Duration::from_millis(3000);
        if !self.hero_typed.is_empty() && self.hero_typed_at.elapsed() > TYPED_FOR {
            self.hero_typed.clear();
        }
        let mut typed_changed = false;
        let mut open_typed = false;
        if ctx.memory(|m| m.focused().is_none()) {
            let events = ctx.input(|i| i.events.clone());
            for e in events {
                match e {
                    egui::Event::Text(t) => {
                        let t: String = t.chars().filter(|c| !c.is_control()).collect();
                        if !t.is_empty() && !(self.hero_typed.is_empty() && t.trim().is_empty()) {
                            self.hero_typed.push_str(&t);
                            typed_changed = true;
                        }
                    }
                    egui::Event::Key { key: egui::Key::Backspace, pressed: true, .. } if !self.hero_typed.is_empty() => {
                        self.hero_typed.pop();
                        typed_changed = true;
                    }
                    egui::Event::Key { key: egui::Key::Escape, pressed: true, .. } if !self.hero_typed.is_empty() => {
                        self.hero_typed.clear();
                        typed_changed = true;
                    }
                    egui::Event::Key { key: egui::Key::Enter, pressed: true, .. } => open_typed = true,
                    _ => {}
                }
            }
        }
        if typed_changed {
            self.hero_typed_at = Instant::now();
        }
        let typed = self.hero_typed.to_lowercase();
        // the names that start so; else those with a word that does; else any that hold it
        let matches: Vec<usize> = if typed.is_empty() {
            Vec::new()
        } else {
            let names: Vec<String> = tiles.iter().map(|t| hero_title(&t.0).to_lowercase()).collect();
            let pick = |f: &dyn Fn(&str) -> bool| (0..names.len()).filter(|&i| f(&names[i])).collect::<Vec<_>>();
            let starts = pick(&|n| n.starts_with(&typed));
            let words = if starts.is_empty() { pick(&|n| n.split([' ', '-']).any(|w| w.starts_with(&typed))) } else { starts };
            if words.is_empty() { pick(&|n| n.contains(&typed)) } else { words }
        };
        let matched = matches.first().copied();
        // the letters stay a moment, then fade out
        let shown = self.hero_typed_at.elapsed().as_secs_f32();
        let fade = 1.0 - ((shown - 1.5) / 1.5).clamp(0.0, 1.0);
        if !self.hero_typed.is_empty() {
            // the letters fade on their own: wake up to clear them
            ctx.request_repaint();
        }
        let typed_text = self.hero_typed.clone();

        let mut picked: Option<String> = None;
        let mut clear_from_grid: Option<String> = None;
        if open_typed {
            if let Some(i) = matched {
                picked = Some(tiles[i].0.clone());
            }
        }
        let assets = &self.assets;
        let icons = &mut self.icons;

        content_panel(ctx, |ui| {
            ui.spacing_mut().item_spacing.y = 2.0;
            ui.label(
                egui::RichText::new(crate::tr!("Выберите героя", "Choose a hero"))
                    .font(bold_font(20.0))
                    .color(theme::TEXT),
            );
            ui.label(
                egui::RichText::new(crate::tr!("Слоты героя и выбранные предметы текущего пресета", "Hero slots and the selected items of the current preset"))
                    .size(12.5)
                    .color(theme::TEXT_FAINT),
            );
            ui.add_space(14.0);
            if tiles.is_empty() {
                nothing_found(ui, crate::tr!("Попробуйте другое имя", "Try another name"));
                return;
            }

            let avail = ui.available_width() - 8.0;
            let cols = (((avail + GAP) / (HERO_W + GAP)).floor() as usize).max(1);
            let w = (avail - GAP * (cols as f32 - 1.0)) / cols as f32;
            let rows = tiles.len().div_ceil(cols);
            let panel = ui.max_rect();
            let mut scroll = egui::ScrollArea::vertical().id_salt("hero_picker_page").auto_shrink([false, false]);
            if typed_changed {
                if let Some(i) = matched {
                    // the found hero's row near the top
                    let pitch = HERO_H + GAP + ui.spacing().item_spacing.y;
                    scroll = scroll.vertical_scroll_offset(((i / cols) as f32 - 0.5).max(0.0) * pitch);
                }
            }
            scroll.show_rows(ui, HERO_H + GAP, rows, |ui, range| {
                ui.spacing_mut().item_spacing.y = 0.0;
                for row in range {
                    ui.horizontal_top(|ui| {
                        ui.spacing_mut().item_spacing.x = GAP;
                        for (k, (hero, portrait, count, eq)) in
                            tiles[row * cols..((row + 1) * cols).min(tiles.len())].iter().enumerate()
                        {
                            let key = format!("hero:{hero}");
                            let tex = icons.get(&key, None, portrait.as_deref().map(|p| assets.join(p)));
                            let mark = (!typed.is_empty()).then(|| matches.contains(&(row * cols + k)));
                            let resp = hero_tile(ui, w, hero_title(hero), *count, *eq, tex.as_ref(), hero == NO_HERO, mark);
                            if *eq > 0 {
                                resp.context_menu(|ui| {
                                    ui.spacing_mut().button_padding = egui::vec2(10.0, 5.0);
                                    let lbl = crate::trf!("Снять всё с героя ({eq})", "Remove all from hero ({eq})");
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

            if !typed_text.is_empty() {
                typed_overlay(ui.ctx(), panel, &typed_text, matched.map(|i| hero_title(&tiles[i].0)), fade);
            }
        });
        if !typed_text.is_empty() && picked.is_some() {
            self.hero_typed.clear();
        }

        if let Some(h) = clear_from_grid {
            self.clear_hero_items(&h);
        }
        if let Some(h) = picked {
            self.hero_filter = h;
            self.hero_slot = None;
        }
    }

    /// Removes every selected item, style and prismatic gem of `hero` from the active preset.
    fn clear_hero_items(&mut self, hero: &str) {
        let items: Vec<(String, String)> = self
            .catalog
            .skins
            .iter()
            .filter(|s| belongs(s, hero))
            .map(|s| (s.id.clone(), s.name.clone()))
            .collect();
        let id_set: std::collections::HashSet<&str> = items.iter().map(|(id, _)| id.as_str()).collect();
        let idx = self.active_index();
        let profile = &mut self.profiles[idx];
        let before = profile.skins.len();
        profile.skins.retain(|id| !id_set.contains(id.as_str()));
        let removed = before.saturating_sub(profile.skins.len());
        for (id, name) in &items {
            profile.styles.remove(name);
            profile.styles.remove(id);
            profile.gems.remove(name);
            profile.gems.remove(id);
        }
        if hero != NO_HERO {
            profile.gems.remove(hero);
            let prefix = format!("{hero}|");
            profile.ability_effects.retain(|k, _| !k.starts_with(&prefix));
        }
        self.profiles_dirty = true;
        self.set_status(
            StatusKind::Ok,
            crate::trf!(
                "С героя {} сняты все предметы ({removed})",
                "Removed all items from {} ({removed})",
                hero_title(hero)
            ),
        );
    }

    // ------------------------------------------------------------ hero slots

    fn hero_slots(&mut self, ctx: &egui::Context, hero: &str) {
        let selected = self.selected_ids();
        let query = self.search.trim().to_lowercase();
        let rarity = self.rarity_filter.clone();

        let all_skins: Vec<&Skin> = self.catalog.skins.iter().filter(|s| belongs(s, hero)).collect();
        let has_persona = all_skins.iter().any(|s| is_persona_slot(&s.slot));
        let persona = has_persona && self.hero_persona;
        // Normal look and persona never share a screen.
        let skins: Vec<&Skin> = all_skins
            .iter()
            .copied()
            .filter(|s| is_persona_slot(&s.slot) == persona)
            .collect();
        let persona_name = all_skins
            .iter()
            .find(|s| s.slot == "persona_selector")
            .map(|s| s.name.clone());
        let mut slots: Vec<String> = skins.iter().map(|s| s.slot.clone()).filter(|s| !s.is_empty()).collect();
        slots.sort_by_key(|s| slot_rank(s));
        slots.dedup();

        // the hero's sets, shown like items: (card, members); worked out once per
        // hero and look (and again when the sets or the catalog change)
        let sets_key = (hero.to_string(), persona, crate::bundles::all().len(), self.catalog.skins.len());
        if self.hero_sets.as_ref().map(|(k, _)| k) != Some(&sets_key) {
            let built = if hero == NO_HERO {
                Vec::new()
            } else {
                crate::bundles::for_hero(&self.catalog, hero, persona)
                .into_iter()
                .map(|(b, members)| {
                    let card = Skin {
                        id: format!("set:{}", b.name),
                        name: b.name.clone(),
                        hero: hero.to_string(),
                        slot: "set".into(),
                        rarity: if b.rarity.is_empty() { "common".into() } else { b.rarity.clone() },
                        icon: b.icon.clone(),
                        index: b.index,
                        ..Default::default()
                    };
                    (card, members.iter().map(|s| s.id.clone()).collect())
                })
                .collect()
            };
            self.hero_sets = Some((sets_key, built));
        }
        let sets: Vec<(Skin, Vec<String>)> = self.hero_sets.as_ref().map(|(_, s)| s.clone()).unwrap_or_default();
        let set_worn = |members: &Vec<String>| members.iter().all(|m| selected.contains(m));

        let ability_slot_cards: Vec<(crate::ability_fx::SlotInfo, Vec<&Skin>)> = if hero != NO_HERO && !persona {
            crate::ability_fx::for_hero(hero)
                .into_iter()
                .filter_map(|info| {
                    let mut list: Vec<&Skin> = all_skins
                        .iter()
                        .copied()
                        .filter(|s| s.index.is_some_and(|d| info.defs.contains(&d)))
                        .filter(|s| rarity.as_ref().map_or(true, |r| s.rarity == *r))
                        .filter(|s| query.is_empty() || query.split_whitespace().all(|w| s.search.contains(w)))
                        .collect();
                    let has_any = all_skins
                        .iter()
                        .any(|s| s.index.is_some_and(|d| info.defs.contains(&d)));
                    if !has_any {
                        return None;
                    }
                    sort_skins(&mut list, self.sort);
                    Some((info, list))
                })
                .collect()
        } else {
            Vec::new()
        };
        let active_ability_fx = self.profiles[self.active_index()].ability_effects.clone();
        let ability_fx_prefix = format!("{hero}|");
        let ability_fx_equipped = active_ability_fx
            .keys()
            .filter(|k| k.starts_with(&ability_fx_prefix))
            .count();

        let active_slot = self
            .hero_slot
            .clone()
            .filter(|s| {
                slots.contains(s)
                    || (s == SETS && !sets.is_empty())
                    || (s == ABILITY_FX && !ability_slot_cards.is_empty())
            })
            .or_else(|| slots.first().cloned())
            .unwrap_or_default();
        let set_cards: Vec<&(Skin, Vec<String>)> = sets
            .iter()
            .filter(|_| active_slot == SETS)
            .filter(|(c, _)| rarity.as_ref().map_or(true, |r| c.rarity == *r))
            .filter(|(c, _)| query.is_empty() || query.split_whitespace().all(|w| c.name.to_lowercase().contains(w)))
            .collect();

        let equipped = |slot: &str| -> Option<&Skin> {
            skins
                .iter()
                .copied()
                .find(|s| s.slot == slot && selected.contains(&s.id))
        };
        let equipped_count = slots.iter().filter(|s| equipped(s).is_some()).count();
        let total_hero_equipped = all_skins.iter().filter(|s| selected.contains(&s.id)).count() + ability_fx_equipped;

        let mut options: Vec<&Skin> = skins
            .iter()
            .copied()
            .filter(|s| s.slot == active_slot)
            .filter(|s| rarity.as_ref().map_or(true, |r| s.rarity == *r))
            .filter(|s| query.is_empty() || query.split_whitespace().all(|w| s.search.contains(w)))
            .collect();
        let sort = self.sort;
        sort_skins(&mut options, sort);
        let current = equipped(&active_slot).map(|s| s.id.clone());
        let rarities = present_rarities(&self.catalog);
        let portrait = skins
            .iter()
            .find(|s| s.hero_names().len() == 1)
            .and_then(|s| s.preview.clone());

        let mut back = false;
        let mut switch_persona: Option<bool> = None;
        let mut clear_hero = false;
        let mut new_slot: Option<String> = None;
        let mut toggles: Vec<String> = Vec::new();
        let mut new_rarity: Option<Option<String>> = None;
        let mut events: Vec<(String, CardAction)> = Vec::new();
        let mut new_sort: Option<SortMode> = None;
        let mut open_hero_3d = false;
        let mut set_events: Vec<(String, Vec<String>)> = Vec::new();
        let mut ability_fx_events: Vec<(u32, Option<String>)> = Vec::new();
        let mut clear_all_ability_fx = false;
        let favorites = &self.config.favorites;
        let active_styles = self.profiles[self.active_index()].styles.clone();
        let has_cli = self.vrf_cli.is_some();
        let cat = &self.catalog;
        let can_hero_3d = has_cli
            && self
                .catalog
                .hero_models
                .get(hero)
                .is_some_and(|h| !persona || h.persona_model.is_some());

        let assets = &self.assets;
        let icons = &mut self.icons;

        content_panel(ctx, |ui| {
            // ---- header
            if theme::button(ui, Some(Icon::Back), crate::tr!("Все герои", "All heroes"), egui::vec2(0.0, 30.0), Kind::Ghost).clicked() {
                back = true;
            }
            ui.add_space(6.0);
            ui.horizontal(|ui| {
                let (rect, _) = ui.allocate_exact_size(egui::vec2(92.0, 52.0), Sense::hover());
                let key = format!("hero:{hero}");
                match icons.get(&key, None, portrait.as_deref().map(|p| assets.join(p))) {
                    Some(tex) => {
                        let [tw, th] = tex.size();
                        egui::Image::new(egui::load::SizedTexture::new(tex.id(), rect.size()))
                            .uv(cover_uv(tw as f32 / th.max(1) as f32, rect.aspect_ratio()))
                            .rounding(Rounding::same(theme::R_MD + 2.0))
                            .paint_at(ui, rect);
                    }
                    None => {
                        ui.painter().rect_filled(rect, Rounding::same(theme::R_MD + 2.0), theme::SURFACE_HI);
                        theme::paint_icon(ui.painter(), rect.center(), Icon::Catalog, 20.0, theme::TEXT_FAINT);
                    }
                }
                ui.painter().rect_stroke(rect, Rounding::same(theme::R_MD + 2.0), Stroke::new(1.0_f32, Color32::from_white_alpha(14)));
                ui.add_space(6.0);
                ui.vertical(|ui| {
                    ui.spacing_mut().item_spacing.y = 2.0;
                    ui.add_space(4.0);
                    ui.label(
                        egui::RichText::new(hero_title(hero))
                            .font(bold_font(22.0))
                            .color(theme::TEXT),
                    );
                    ui.label(
                        egui::RichText::new(crate::trf!("Выбрано в слотах: {equipped_count} из {}, {} предметов", "Selected in slots: {equipped_count} of {}, {} items",
                            slots.len(),
                            skins.len()
                        ))
                        .size(12.5)
                        .color(theme::TEXT_FAINT),
                    );
                });
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    // a narrow window: the short label, so the hero's name keeps its place
                    let label = if ui.available_width() < 520.0 {
                        crate::tr!("Снять всё", "Remove all")
                    } else {
                        crate::tr!("Снять всё с героя", "Remove everything from the hero")
                    };
                    if total_hero_equipped > 0
                        && theme::button(ui, Some(Icon::Revert), label, egui::Vec2::ZERO, Kind::Danger)
                            .on_hover_text(crate::tr!(
                                "Снять с героя все предметы, стили и гемы текущего пресета",
                                "Remove all of this preset's items, styles and gems from the hero"
                            ))
                            .clicked()
                    {
                        clear_hero = true;
                    }
                    if can_hero_3d
                        && theme::button(ui, Some(Icon::Cube), crate::tr!("3D на герое", "3D on the hero"), egui::Vec2::ZERO, Kind::Secondary)
                            .on_hover_text(crate::tr!("Герой с предметами текущего пресета, обновляется при смене предметов", "The hero with the current preset's items, updates when items change"))
                            .clicked()
                    {
                        open_hero_3d = true;
                    }
                });
            });
            ui.add_space(14.0);
            if has_persona {
                let looks = [
                    crate::tr!("Обычный облик", "Classic look").to_string(),
                    match &persona_name {
                        Some(n) => crate::trf!("Персона: {}", "Persona: {}", n),
                        None => crate::tr!("Персона", "Persona").to_string(),
                    },
                ];
                if let Some(i) = theme::segmented(ui, "persona", &looks, usize::from(persona)) {
                    switch_persona = Some(i == 1);
                }
                ui.add_space(12.0);
            }

            egui::ScrollArea::vertical().id_salt("hero_slots_page")
                .auto_shrink([false, false])
                .show(ui, |ui| {
                    // ---- slot tiles
                    theme::caption(ui, if persona { crate::tr!("Слоты персоны", "Persona slots") } else { crate::tr!("Слоты", "Slots") });
                    ui.add_space(2.0);
                    let avail = ui.available_width() - 8.0;
                    let cols = (((avail + GAP) / (TILE_W + GAP)).floor() as usize).max(1);
                    let w = (avail - GAP * (cols as f32 - 1.0)) / cols as f32;
                    let mut tiles: Vec<String> = Vec::new();
                    if !sets.is_empty() {
                        tiles.push(SETS.to_string());
                    }
                    tiles.extend(slots.iter().cloned());
                    if !ability_slot_cards.is_empty() {
                        tiles.push(ABILITY_FX.to_string());
                    }
                    for row in tiles.chunks(cols) {
                        ui.horizontal_top(|ui| {
                            ui.spacing_mut().item_spacing.x = GAP;
                            for slot in row {
                                let item = if slot == SETS {
                                    sets.iter().find(|(_, m)| set_worn(m)).map(|(c, _)| c)
                                } else if slot == ABILITY_FX {
                                    ability_slot_cards.iter().find_map(|(info, _)| {
                                        let id = active_ability_fx.get(&crate::ability_fx::key(hero, info.slot))?;
                                        all_skins.iter().copied().find(|s| &s.id == id)
                                    })
                                } else {
                                    equipped(slot)
                                };
                                let tex = item.and_then(|s| {
                                    icons.get(&s.id, s.icon.as_deref(), s.preview.as_deref().map(|p| assets.join(p)))
                                });
                                let count = if slot == SETS {
                                    sets.len()
                                } else if slot == ABILITY_FX {
                                    ability_slot_cards.len()
                                } else {
                                    skins.iter().filter(|s| &s.slot == slot).count()
                                };
                                if slot_tile(ui, w, slot, item, tex.as_ref(), count, *slot == active_slot)
                                    .clicked()
                                {
                                    new_slot = Some(slot.clone());
                                }
                            }
                        });
                        ui.add_space(GAP);
                    }

                    // ---- options for the active slot
                    ui.add_space(8.0);
                    ui.horizontal(|ui| {
                        ui.set_min_height(theme::CONTROL_H);
                        ui.label(
                            egui::RichText::new(tile_label(&active_slot))
                                .font(bold_font(17.0))
                                .color(theme::TEXT),
                        );
                        ui.label(
                            egui::RichText::new(crate::trf!(
                                "вариантов: {}", "variants: {}",
                                if active_slot == SETS {
                                    set_cards.len()
                                } else if active_slot == ABILITY_FX {
                                    ability_slot_cards.iter().map(|(_, list)| list.len()).sum()
                                } else {
                                    options.len()
                                }
                            ))
                            .size(12.5)
                            .color(theme::TEXT_FAINT),
                        );
                        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                            ui.add_space(8.0);
                            if let Some(s) = sort_combo(ui, "hero_sort", sort) {
                                new_sort = Some(s);
                            }
                            if active_slot == ABILITY_FX && ability_fx_equipped > 0 {
                                if theme::button(
                                    ui,
                                    Some(Icon::Revert),
                                    crate::tr!("Сбросить все эффекты", "Reset all effects"),
                                    egui::Vec2::ZERO,
                                    Kind::Secondary,
                                )
                                .on_hover_text(crate::tr!(
                                    "Вернуть эффекты способностей от надетых предметов",
                                    "Use ability effects from worn items again"
                                ))
                                .clicked()
                                {
                                    clear_all_ability_fx = true;
                                }
                            } else if let Some(id) = &current {
                                if theme::button(ui, Some(Icon::Revert), crate::tr!("Вернуть стандартный", "Back to default"), egui::Vec2::ZERO, Kind::Secondary)
                                    .on_hover_text(crate::tr!("Убрать выбранный предмет из этого слота", "Remove the selected item from this slot"))
                                    .clicked()
                                {
                                    toggles.push(id.clone());
                                }
                            }
                        });
                    });
                    ui.add_space(8.0);
                    ui.horizontal_wrapped(|ui| {
                        ui.spacing_mut().item_spacing.x = 6.0;
                        if theme::chip(ui, crate::tr!("Все", "All"), rarity.is_none(), None).clicked() {
                            new_rarity = Some(None);
                        }
                        for r in &rarities {
                            let active = rarity.as_deref() == Some(r.as_str());
                            let label = catalog::rarity_label(r);
                            if theme::chip(ui, &label, active, Some(catalog::rarity_color(r))).clicked() {
                                new_rarity = Some(if active { None } else { Some(r.clone()) });
                            }
                        }
                    });
                    ui.add_space(14.0);

                    if active_slot == ABILITY_FX {
                        ui.label(
                            egui::RichText::new(crate::tr!(
                                "Выберите эффекты и иконки способностей отдельно от надетых моделей (как в арсенале Dota 2).",
                                "Choose spell effects and ability icons independently from worn models (like Dota 2's armory)."
                            ))
                            .size(12.5)
                            .color(theme::TEXT_DIM),
                        );
                        ui.add_space(10.0);
                        let avail = ui.available_width() - 8.0;
                        let cols = (((avail + CARD_GAP) / (CARD_MIN_W + CARD_GAP)).floor() as usize).max(1);
                        let card_w = (avail - CARD_GAP * (cols as f32 - 1.0)) / cols as f32;
                        for (info, list) in &ability_slot_cards {
                            if list.is_empty() {
                                continue;
                            }
                            let key = crate::ability_fx::key(hero, info.slot);
                            let chosen_id = active_ability_fx.get(&key);
                            ui.horizontal(|ui| {
                                ui.label(
                                    egui::RichText::new(info.label())
                                        .font(bold_font(14.5))
                                        .color(theme::TEXT),
                                );
                                if chosen_id.is_some() {
                                    ui.add_space(6.0);
                                    if theme::button(
                                        ui,
                                        Some(Icon::Revert),
                                        crate::tr!("От надетого предмета", "From worn item"),
                                        egui::vec2(0.0, 24.0),
                                        Kind::Ghost,
                                    )
                                    .clicked()
                                    {
                                        ability_fx_events.push((info.slot, None));
                                    }
                                } else {
                                    ui.label(
                                        egui::RichText::new(crate::tr!("(от надетого предмета)", "(from worn item)"))
                                            .size(12.0)
                                            .color(theme::TEXT_FAINT),
                                    );
                                }
                            });
                            ui.add_space(6.0);
                            for row in list.chunks(cols) {
                                ui.horizontal_top(|ui| {
                                    ui.spacing_mut().item_spacing.x = CARD_GAP;
                                    for skin in row {
                                        let is_selected = chosen_id.is_some_and(|id| id == &skin.id);
                                        let probe = ui.available_rect_before_wrap();
                                        let visible = ui.is_rect_visible(Rect::from_min_size(
                                            probe.min,
                                            egui::vec2(card_w, CARD_H),
                                        ));
                                        let tex = if visible {
                                            icons.get(&skin.id, skin.icon.as_deref(), skin.preview.as_deref().map(|p| assets.join(p)))
                                        } else {
                                            None
                                        };
                                        let can_3d = has_cli && cat.can_preview(skin);
                                        let is_fav = favorites.contains(&skin.id);
                                        let styles = crate::styles::of(&skin.name);
                                        let style = active_styles.get(&skin.name).copied().unwrap_or(0);
                                        let action = draw_card(ui, skin, is_selected, is_fav, tex.as_ref(), card_w, can_3d, styles, style);
                                        match action {
                                            CardAction::Toggle => {
                                                let next = if is_selected { None } else { Some(skin.id.clone()) };
                                                ability_fx_events.push((info.slot, next));
                                            }
                                            CardAction::None => {}
                                            other => events.push((skin.id.clone(), other)),
                                        }
                                    }
                                });
                                ui.add_space(CARD_GAP);
                            }
                            ui.add_space(6.0);
                        }
                        return;
                    }
                    if active_slot == SETS {
                        let avail = ui.available_width() - 8.0;
                        let cols = (((avail + CARD_GAP) / (CARD_MIN_W + CARD_GAP)).floor() as usize).max(1);
                        let card_w = (avail - CARD_GAP * (cols as f32 - 1.0)) / cols as f32;
                        for row in set_cards.chunks(cols) {
                            ui.horizontal_top(|ui| {
                                ui.spacing_mut().item_spacing.x = CARD_GAP;
                                for (card, members) in row.iter().map(|x| (&x.0, &x.1)) {
                                    let probe = ui.available_rect_before_wrap();
                                    let visible = ui.is_rect_visible(Rect::from_min_size(probe.min, egui::vec2(card_w, CARD_H)));
                                    let tex = if visible { icons.get(&card.id, card.icon.as_deref(), None) } else { None };
                                    let action = draw_card(ui, card, set_worn(members), false, tex.as_ref(), card_w, false, &[], 0);
                                    if action == CardAction::Toggle {
                                        set_events.push((card.name.clone(), members.clone()));
                                    }
                                }
                            });
                            ui.add_space(CARD_GAP);
                        }
                        return;
                    }
                    if options.is_empty() {
                        nothing_found(ui, crate::tr!("Нет вариантов под текущие фильтры", "No variants for the current filters"));
                        return;
                    }
                    let avail = ui.available_width() - 8.0;
                    let cols = (((avail + CARD_GAP) / (CARD_MIN_W + CARD_GAP)).floor() as usize).max(1);
                    let card_w = (avail - CARD_GAP * (cols as f32 - 1.0)) / cols as f32;
                    for row in options.chunks(cols) {
                        ui.horizontal_top(|ui| {
                            ui.spacing_mut().item_spacing.x = CARD_GAP;
                            for skin in row {
                                let is_selected = selected.contains(&skin.id);
                                // decode icons only for cards that are on screen
                                let probe = ui.available_rect_before_wrap();
                                let visible = ui.is_rect_visible(Rect::from_min_size(
                                    probe.min,
                                    egui::vec2(card_w, CARD_H),
                                ));
                                let tex = if visible {
                                    icons.get(&skin.id, skin.icon.as_deref(), skin.preview.as_deref().map(|p| assets.join(p)))
                                } else {
                                    None
                                };
                                let can_3d = has_cli && cat.can_preview(skin);
                                let is_fav = favorites.contains(&skin.id);
                                let styles = crate::styles::of(&skin.name);
                                let style = active_styles.get(&skin.name).copied().unwrap_or(0);
                                let action = draw_card(ui, skin, is_selected, is_fav, tex.as_ref(), card_w, can_3d, styles, style);
                                if action != CardAction::None {
                                    events.push((skin.id.clone(), action));
                                }
                            }
                        });
                        ui.add_space(CARD_GAP);
                    }
                });
        });

        if back {
            self.hero_filter.clear();
            self.hero_slot = None;
            self.hero_persona = false;
        }
        if let Some(p) = switch_persona {
            self.hero_persona = p;
            self.hero_slot = None;
        }
        if let Some(s) = new_slot {
            self.hero_slot = Some(s);
        }
        if let Some(r) = new_rarity {
            self.rarity_filter = r;
        }
        if clear_hero {
            self.clear_hero_items(hero);
        }
        if clear_all_ability_fx {
            let idx = self.active_index();
            let prefix = format!("{hero}|");
            self.profiles[idx].ability_effects.retain(|k, _| !k.starts_with(&prefix));
            self.profiles_dirty = true;
            self.set_status(
                StatusKind::Ok,
                crate::trf!(
                    "Эффекты способностей {} сброшены к надетым предметам",
                    "{} ability effects reset to worn items",
                    hero_title(hero)
                ),
            );
        }
        for (slot, next) in ability_fx_events {
            let idx = self.active_index();
            let key = crate::ability_fx::key(hero, slot);
            match next {
                Some(id) => {
                    let name = self
                        .catalog
                        .skins
                        .iter()
                        .find(|s| s.id == id)
                        .map(|s| s.name.clone())
                        .unwrap_or_else(|| id.clone());
                    self.profiles[idx].ability_effects.insert(key, id);
                    self.set_status(
                        StatusKind::Ok,
                        crate::trf!(
                            "Эффект способности {} ({}): {}",
                            "Ability {} effect ({}): {}",
                            slot,
                            hero_title(hero),
                            name
                        ),
                    );
                }
                None => {
                    self.profiles[idx].ability_effects.remove(&key);
                    self.set_status(
                        StatusKind::Ok,
                        crate::trf!(
                            "Эффект способности {} ({}) возвращён к надетому предмету",
                            "Ability {} effect ({}) reset to worn item",
                            slot,
                            hero_title(hero)
                        ),
                    );
                }
            }
            self.profiles_dirty = true;
        }
        for id in toggles {
            self.toggle_skin(&id);
        }
        for (name, members) in set_events {
            self.wear_set(&name, &members);
        }
        self.handle_card_events(events);
        if let Some(s) = new_sort {
            self.sort = s;
        }
        if open_hero_3d {
            self.pending_preview = Some(PreviewRequest::Hero {
                hero: hero.to_string(),
                persona,
            });
        }
    }
}

/// A page on the content panel.
fn content_panel(ctx: &egui::Context, add: impl FnOnce(&mut egui::Ui)) {
    egui::CentralPanel::default().frame(page_frame()).show(ctx, add);
}

/// A hero in the picker: the picture fills the tile, the name sits on its shaded
/// bottom; the general items' tile has no picture.
#[allow(clippy::too_many_arguments)]
fn hero_tile(
    ui: &mut egui::Ui,
    w: f32,
    name: &str,
    count: usize,
    equipped: usize,
    tex: Option<&egui::TextureHandle>,
    general: bool,
    mark: Option<bool>,
) -> egui::Response {
    let (rect, resp) = ui.allocate_exact_size(egui::vec2(w, HERO_H), Sense::click());
    if ui.is_rect_visible(rect) {
        // typing: the heroes that fit light up (`Some(true)`), the rest dim
        let lit_t = ui.ctx().animate_bool_with_time(resp.id.with("lit"), mark == Some(true), 0.15);
        let dim_t = ui.ctx().animate_bool_with_time(resp.id.with("dim"), mark == Some(false), 0.2);
        let hover = ui.ctx().animate_bool_with_time(resp.id.with("h"), resp.hovered(), 0.12).max(lit_t);
        if lit_t > 0.01 {
            // found by typing: an accent glow around the tile
            ui.painter().add(
                egui::Shadow { offset: egui::Vec2::ZERO, blur: 18.0, spread: 1.0, color: theme::ACCENT.gamma_multiply(0.55 * lit_t) }
                    .as_shape(rect, Rounding::same(theme::R_LG - 2.0)),
            );
        }
        let p = ui.painter();
        let radius = theme::R_LG - 2.0;
        let r = Rounding::same(radius);
        match tex {
            Some(tex) => {
                let [tw, th] = tex.size();
                let uv = zoom_uv(cover_uv(tw as f32 / th.max(1) as f32, rect.aspect_ratio()), 1.0 + 0.06 * hover);
                egui::Image::new(egui::load::SizedTexture::new(tex.id(), rect.size()))
                    .uv(uv)
                    .rounding(r)
                    .tint(theme::lerp_color(Color32::from_gray(200), Color32::WHITE, hover))
                    .paint_at(ui, rect);
            }
            None => {
                p.rect_filled(rect, r, theme::lerp_color(theme::SURFACE, theme::SURFACE_HI, hover));
                let icon = if general { Icon::Catalog } else { Icon::Heroes };
                theme::paint_icon(p, rect.center() - egui::vec2(0.0, 14.0), icon, 24.0, theme::TEXT_FAINT);
            }
        }
        // shade under the name
        let shade = Rect::from_min_max(Pos2::new(rect.min.x, rect.max.y - 58.0), rect.max);
        theme::fade_up(ui, shade, Rounding { nw: 0.0, ne: 0.0, sw: radius, se: radius }, Color32::from_black_alpha(230));
        let cg = theme::galley(ui, &count.to_string(), FontId::proportional(11.5), Color32::from_white_alpha(140), 44.0);
        let g = theme::galley(ui, name, bold_font(13.5), Color32::WHITE, w - 30.0 - cg.size().x);
        p.galley(Pos2::new(rect.min.x + 11.0, rect.max.y - 10.0 - g.size().y), g, Color32::WHITE);
        p.galley(
            Pos2::new(rect.max.x - 11.0 - cg.size().x, rect.max.y - 10.5 - cg.size().y),
            cg,
            Color32::WHITE,
        );
        let outline = theme::lerp_color(Color32::from_white_alpha(14), Color32::from_white_alpha(80), hover);
        let outline = if equipped > 0 {
            theme::lerp_color(theme::EQUIPPED.gamma_multiply(0.55), theme::EQUIPPED, hover)
        } else {
            outline
        };
        p.rect_stroke(rect, r, Stroke::new(1.0_f32, theme::lerp_color(outline, theme::ACCENT_HI, lit_t)));
        if equipped > 0 {
            let txt = equipped.to_string();
            let eg = theme::galley(ui, &txt, bold_font(10.5), Color32::WHITE, 40.0);
            let pill_w = (eg.size().x + 12.0).max(20.0);
            let pill = Rect::from_min_size(Pos2::new(rect.max.x - pill_w - 7.0, rect.min.y + 7.0), egui::vec2(pill_w, 18.0));
            p.rect_filled(pill, Rounding::same(9.0), Color32::from_black_alpha(190));
            p.rect_stroke(pill, Rounding::same(9.0), Stroke::new(1.0_f32, theme::EQUIPPED.gamma_multiply(0.85)));
            p.galley(
                Pos2::new(pill.center().x - eg.size().x / 2.0, pill.center().y - eg.size().y / 2.0),
                eg,
                theme::EQUIPPED,
            );
        }
        if lit_t > 0.01 {
            p.rect_stroke(rect, r, Stroke::new(2.0 * lit_t, theme::ACCENT_HI));
        }
        if dim_t > 0.01 {
            p.rect_filled(rect, r, Color32::from_black_alpha((185.0 * dim_t) as u8));
        }
    }
    resp.on_hover_cursor(egui::CursorIcon::PointingHand)
}

/// The letters typed on the hero picker, large in the middle of the page (with
/// "no such hero" under them when none fits); `fade` 1..0 as they go.
fn typed_overlay(ctx: &egui::Context, panel: Rect, typed: &str, found: Option<&str>, fade: f32) {
    if fade <= 0.0 {
        return;
    }
    let p = ctx.layer_painter(egui::LayerId::new(egui::Order::Foreground, egui::Id::new("hero_typed")));
    let layout = |text: &str, font: FontId| ctx.fonts(|f| f.layout_no_wrap(text.to_string(), font, Color32::WHITE));
    let letters = layout(&typed.to_uppercase(), bold_font(72.0));
    let (hint, hint_color) = match found {
        Some(_) => (String::new(), theme::TEXT),
        None => (crate::tr!("Нет такого героя", "No such hero").to_string(), theme::DANGER),
    };
    let hint = layout(&hint, bold_font(15.0));
    let center = panel.center();
    let lpos = Pos2::new(center.x - letters.size().x / 2.0, center.y - letters.size().y / 2.0 - 12.0);
    let hpos = Pos2::new(center.x - hint.size().x / 2.0, lpos.y + letters.size().y + 4.0);
    // a soft dark cloud behind, so the letters read over any picture
    let cloud = Rect::from_center_size(center, egui::vec2(letters.size().x.max(hint.size().x) + 80.0, letters.size().y + 50.0));
    p.add(
        egui::Shadow { offset: egui::Vec2::ZERO, blur: 60.0, spread: 0.0, color: Color32::from_black_alpha((150.0 * fade) as u8) }
            .as_shape(cloud.shrink(30.0), Rounding::same(40.0)),
    );
    p.galley_with_override_text_color(lpos + egui::vec2(0.0, 3.0), letters.clone(), Color32::from_black_alpha((120.0 * fade) as u8));
    p.galley_with_override_text_color(lpos, letters, Color32::WHITE.gamma_multiply(fade));
    p.galley_with_override_text_color(hpos, hint, hint_color.gamma_multiply(0.9 * fade));
}

/// A slot of the hero: its caption and count, the item chosen for it (or an
/// empty place for the default) and that item's name.
fn slot_tile(
    ui: &mut egui::Ui,
    w: f32,
    slot: &str,
    item: Option<&Skin>,
    tex: Option<&egui::TextureHandle>,
    count: usize,
    active: bool,
) -> egui::Response {
    let (rect, resp) = ui.allocate_exact_size(egui::vec2(w, TILE_H), Sense::click());
    if ui.is_rect_visible(rect) {
        let hover = ui.ctx().animate_bool_with_time(resp.id.with("h"), resp.hovered(), 0.12);
        let act = ui.ctx().animate_bool_with_time(resp.id.with("a"), active, 0.15);
        let p = ui.painter();
        let r = Rounding::same(theme::R_LG - 2.0);
        let accent = item.map(|s| catalog::rarity_color(&s.rarity)).unwrap_or(theme::BORDER_HI);
        p.rect_filled(rect, r, theme::lerp_color(theme::SURFACE, theme::SURFACE_HI, hover.max(act)));

        // slot caption and how many items it has
        let cap_color = theme::lerp_color(theme::TEXT_FAINT, theme::TEXT_DIM, act.max(hover));
        let cg = theme::galley(ui, &count.to_string(), FontId::proportional(11.0), theme::TEXT_FAINT, 40.0);
        let g = theme::galley(ui, &tile_label(slot), FontId::proportional(12.0), cap_color, w - 30.0 - cg.size().x);
        p.galley(rect.min + egui::vec2(10.0, 7.0), g, cap_color);
        p.galley(Pos2::new(rect.max.x - 10.0 - cg.size().x, rect.min.y + 8.0), cg, theme::TEXT_FAINT);

        // picture
        let pic = Rect::from_min_max(
            rect.min + egui::vec2(8.0, 27.0),
            Pos2::new(rect.max.x - 8.0, rect.max.y - 29.0),
        );
        let pr = Rounding::same(theme::R_SM);
        match (item, tex) {
            (Some(_), Some(tex)) => {
                let [tw, th] = tex.size();
                egui::Image::new(egui::load::SizedTexture::new(tex.id(), pic.size()))
                    .uv(cover_uv(tw as f32 / th.max(1) as f32, pic.aspect_ratio()))
                    .rounding(pr)
                    .paint_at(ui, pic);
            }
            (Some(_), None) => {
                p.rect_filled(pic, pr, accent.gamma_multiply(0.15));
            }
            (None, _) => {
                p.rect(pic, pr, theme::BG, Stroke::new(1.0_f32, theme::BORDER));
                theme::paint_icon(
                    p,
                    pic.center(),
                    Icon::Add,
                    13.0,
                    theme::lerp_color(theme::TEXT_FAINT, theme::TEXT_DIM, hover),
                );
            }
        }

        // item name, or default
        match item {
            Some(s) => {
                let y = rect.max.y - 15.0;
                p.circle_filled(Pos2::new(rect.min.x + 13.0, y), 3.0, accent);
                let g = theme::galley(ui, &s.name, bold_font(12.5), theme::TEXT, w - 32.0);
                p.galley(Pos2::new(rect.min.x + 21.0, y - g.size().y / 2.0), g, theme::TEXT);
            }
            None => {
                let g = theme::galley(ui, crate::tr!("Стандартный", "Default"), FontId::proportional(12.5), theme::TEXT_FAINT, w - 20.0);
                p.galley(Pos2::new(rect.min.x + 10.0, rect.max.y - 15.0 - g.size().y / 2.0), g, theme::TEXT_FAINT);
            }
        }

        let outline = theme::lerp_color(
            theme::lerp_color(theme::BORDER, theme::BORDER_HI, hover),
            theme::ACCENT,
            act,
        );
        p.rect_stroke(rect, r, Stroke::new(1.0 + 0.5 * act, outline));
    }
    let resp = resp.on_hover_cursor(egui::CursorIcon::PointingHand);
    match item {
        Some(s) => resp.on_hover_text(format!("{}: {}", tile_label(slot), s.name)),
        None => resp.on_hover_text(crate::trf!("{}: стандартный предмет", "{}: default item", tile_label(slot))),
    }
}
