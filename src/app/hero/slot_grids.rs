use super::slots::{HeroSlotEvents, HeroSlotsView};
use super::tiles::{slot_tile, SlotAction, SlotTile};
use super::*;

pub(super) fn draw_hero_items_pane(
    ui: &mut egui::Ui,
    v: &HeroSlotsView<'_>,
    assets: &Path,
    icons: &mut IconLoader,
    ev: &mut HeroSlotEvents,
) {
    draw_slot_tiles_grid(ui, v, assets, icons, ev);
    draw_slot_options_header(ui, v, ev);
    if v.active_slot == ABILITY_FX {
        let mut card_env = v.card_env(assets, icons);
        draw_ability_fx_options(ui, v, &mut card_env, ev);
        return;
    }
    if v.active_slot == SETS {
        draw_sets_options(ui, v, icons, ev);
        return;
    }
    if v.option_indices.is_empty() {
        nothing_found(
            ui,
            crate::tr!(
                "Нет вариантов под текущие фильтры",
                "No variants for the current filters"
            ),
        );
        return;
    }
    let mut card_env = v.card_env(assets, icons);
    draw_slot_options_grid(ui, v, &mut card_env, ev);
}

fn resolve_slot_gem_kind(
    v: &HeroSlotsView<'_>,
    item: Option<&Skin>,
    slot_gem_key: &str,
) -> Option<SlotGemKind> {
    let active_ethereals = &v.profile.ethereal_gems;
    let active_gems = &v.profile.gems;
    let active_kinetics = &v.profile.kinetic_gems;
    active_ethereals
        .get(slot_gem_key)
        .or_else(|| item.and_then(|s| active_ethereals.get(&s.name)))
        .map(|p| {
            let rgb = v
                .ethereal_list
                .iter()
                .find(|e| e.id == p.effect)
                .and_then(|e| crate::gems::ethereal_rgb(e, p.color.as_deref(), v.gem_palette))
                .unwrap_or([0x88, 0xD4, 0xFF]);
            SlotGemKind::Ethereal(rgb)
        })
        .or_else(|| {
            item.and_then(|s| {
                gem_badge_for(s, active_gems, v.gem_items_list, v.gem_palette)
                    .flatten()
                    .map(|(_, rgb)| SlotGemKind::Prismatic(rgb))
            })
        })
        .or_else(|| {
            let has_kin = active_kinetics
                .get(slot_gem_key)
                .or_else(|| item.and_then(|s| active_kinetics.get(&s.name)))
                .is_some_and(|list| !list.is_empty());
            has_kin.then_some(SlotGemKind::Kinetic)
        })
}

fn draw_slot_tiles_grid(
    ui: &mut egui::Ui,
    v: &HeroSlotsView<'_>,
    assets: &Path,
    icons: &mut IconLoader,
    ev: &mut HeroSlotEvents,
) {
    theme::caption(
        ui,
        if v.persona {
            crate::tr!("Слоты персоны", "Persona slots")
        } else {
            crate::tr!("Слоты", "Slots")
        },
    );
    ui.add_space(2.0);
    let avail = ui.available_width() - 8.0;
    let cols = (((avail + GAP) / (TILE_W + GAP)).floor() as usize).max(1);
    let w = (avail - GAP * (cols as f32 - 1.0)) / cols as f32;
    let mut tiles: Vec<String> = Vec::new();
    if !v.sets.is_empty() {
        tiles.push(SETS.to_string());
    }
    tiles.extend(v.slots_cache.slots.iter().cloned());
    if !v.ability_slot_cards.is_empty() {
        tiles.push(ABILITY_FX.to_string());
    }
    for row in tiles.chunks(cols) {
        ui.horizontal_top(|ui| {
            ui.spacing_mut().item_spacing.x = GAP;
            for slot in row {
                let item = if slot == SETS {
                    v.sets.iter().find(|(_, m)| v.set_worn(m)).map(|(c, _)| c)
                } else if slot == ABILITY_FX {
                    v.ability_slot_cards.iter().find_map(|(info, _)| {
                        let id = v
                            .profile
                            .ability_effects
                            .get(&crate::ability_fx::key(v.hero, info.slot))?;
                        v.cat.get(id)
                    })
                } else {
                    v.equipped(slot)
                };
                let tex = item.and_then(|s| {
                    icons.get(
                        &s.id,
                        s.icon.as_deref(),
                        s.preview.as_deref().map(|p| assets.join(p)),
                    )
                });
                let count = if slot == SETS {
                    v.sets.len()
                } else if slot == ABILITY_FX {
                    v.ability_slot_cards.len()
                } else {
                    v.slots_cache.slot_indices.get(slot).map_or(0, Vec::len)
                };
                let can_clear = slot != SETS && slot != ABILITY_FX && item.is_some();
                let can_gems = v.hero != NO_HERO
                    && slot != SETS
                    && slot != ABILITY_FX
                    && (crate::schema::wearable_slot_any(slot)
                        || (slot == "hero_base" && item.is_some()));
                let slot_gem_key = item
                    .map(|s| s.id.clone())
                    .unwrap_or_else(|| crate::gems::hero_slot_key(v.hero, slot));
                let slot_gem_kind = if can_gems {
                    resolve_slot_gem_kind(v, item, &slot_gem_key)
                } else {
                    None
                };
                match slot_tile(
                    ui,
                    &SlotTile {
                        w,
                        slot,
                        item,
                        tex: tex.as_ref(),
                        count,
                        active: slot == v.active_slot,
                        can_clear,
                        can_gems,
                        gem_kind: slot_gem_kind,
                        gem_textures: v.gem_textures,
                    },
                ) {
                    SlotAction::Select => ev.new_slot = Some(slot.clone()),
                    SlotAction::Clear => {
                        if let Some(s) = item {
                            if v.persona && !is_persona_slot(&s.slot) {
                                ev.persona_toggles.push((slot.clone(), s.id.clone()));
                            } else {
                                ev.toggles.push(s.id.clone());
                            }
                        }
                    }
                    SlotAction::Gems => ev.open_gem_req = Some((slot_gem_key, None)),
                    SlotAction::None => {}
                }
            }
        });
        ui.add_space(GAP);
    }
}

fn draw_slot_options_header(ui: &mut egui::Ui, v: &HeroSlotsView<'_>, ev: &mut HeroSlotEvents) {
    ui.add_space(4.0);
    ui.separator();
    ui.add_space(6.0);
    ui.horizontal(|ui| {
        ui.set_min_height(theme::CONTROL_H);
        ui.label(
            egui::RichText::new(tile_label(v.active_slot))
                .font(bold_font(17.0))
                .color(theme::TEXT),
        );
        ui.label(
            egui::RichText::new(crate::trf!(
                "вариантов: {}",
                "variants: {}",
                if v.active_slot == SETS {
                    v.set_cards.len()
                } else if v.active_slot == ABILITY_FX {
                    v.ability_slot_cards
                        .iter()
                        .map(|(_, list)| list.len())
                        .sum()
                } else {
                    v.option_indices.len()
                }
            ))
            .size(12.5)
            .color(theme::TEXT_FAINT),
        );
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            ui.add_space(8.0);
            if let Some(s) = sort_combo(ui, "hero_sort", v.sort) {
                ev.new_sort = Some(s);
            }
            if v.active_slot == ABILITY_FX && v.ability_fx_equipped > 0 {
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
                    ev.clear_all_ability_fx = true;
                }
            } else if let Some(id) = v.current {
                if theme::button(
                    ui,
                    Some(Icon::Revert),
                    crate::tr!("Вернуть стандартный", "Back to default"),
                    egui::Vec2::ZERO,
                    Kind::Secondary,
                )
                .on_hover_text(crate::tr!(
                    "Убрать выбранный предмет из этого слота",
                    "Remove the selected item from this slot"
                ))
                .clicked()
                {
                    let is_cross = v.persona
                        && v.profile
                            .persona_items
                            .get(&catalog::persona_item_key(v.hero, v.active_slot))
                            .is_some_and(|cur| cur == id);
                    if is_cross {
                        ev.persona_toggles
                            .push((v.active_slot.to_string(), id.to_string()));
                    } else {
                        ev.toggles.push(id.to_string());
                    }
                }
            }
        });
    });
    ui.add_space(8.0);
    ui.horizontal_wrapped(|ui| {
        ui.spacing_mut().item_spacing.x = 6.0;
        if theme::chip(ui, crate::tr!("Все", "All"), v.rarity.is_none(), None).clicked() {
            ev.new_rarity = Some(None);
        }
        for r in v.rarities {
            let active = v.rarity == Some(r.as_str());
            let label = catalog::rarity_label(r);
            if theme::chip(ui, &label, active, Some(catalog::rarity_color(r))).clicked() {
                ev.new_rarity = Some(if active { None } else { Some(r.clone()) });
            }
        }
    });
    ui.add_space(14.0);
}

fn draw_ability_fx_options(
    ui: &mut egui::Ui,
    v: &HeroSlotsView<'_>,
    card_env: &mut SkinCardEnv<'_>,
    ev: &mut HeroSlotEvents,
) {
    ui.label(
        egui::RichText::new(crate::tr!(
            "Выберите эффекты и иконки способностей отдельно от надетых моделей.",
            "Choose spell effects and ability icons independently from worn models."
        ))
        .size(12.5)
        .color(theme::TEXT_DIM),
    );
    ui.add_space(10.0);
    let (cols, card_w) = card_grid_layout(ui.available_width());
    let row_h = CARD_H_COMPACT + CARD_GAP;
    for (info, list) in v.ability_slot_cards {
        if list.is_empty() {
            continue;
        }
        let key = crate::ability_fx::key(v.hero, info.slot);
        let chosen_id = v.profile.ability_effects.get(&key);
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
                    ev.ability_fx_events.push((info.slot, None));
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
        show_virtual_rows(
            ui,
            ("ab_fx_grid", info.slot),
            row_h,
            list.len().div_ceil(cols),
            |ui, row_idx| {
                let start = row_idx * cols;
                let end = (start + cols).min(list.len());
                ui.horizontal_top(|ui| {
                    ui.spacing_mut().item_spacing.x = CARD_GAP;
                    for &skin_idx in &list[start..end] {
                        let Some(skin) = v.cat.skins.get(skin_idx) else {
                            continue;
                        };
                        let is_selected = chosen_id.is_some_and(|id| id == &skin.id);
                        let can_3d = v.hero == NO_HERO && v.has_dota && v.cat.can_preview(skin);
                        match draw_skin_card(ui, card_env, skin, is_selected, card_w, can_3d, false)
                        {
                            CardAction::Toggle => {
                                let next = (!is_selected).then(|| skin.id.clone());
                                ev.ability_fx_events.push((info.slot, next));
                            }
                            CardAction::None => {}
                            other => ev.events.push((skin.id.clone(), other)),
                        }
                    }
                });
                ui.add_space(CARD_GAP);
            },
        );
        ui.add_space(6.0);
    }
}

fn draw_sets_options(
    ui: &mut egui::Ui,
    v: &HeroSlotsView<'_>,
    icons: &mut IconLoader,
    ev: &mut HeroSlotEvents,
) {
    let (cols, card_w) = card_grid_layout(ui.available_width());
    let row_h = CARD_H_COMPACT + CARD_GAP;
    show_virtual_rows(
        ui,
        "sets_grid",
        row_h,
        v.set_cards.len().div_ceil(cols),
        |ui, row_idx| {
            let start = row_idx * cols;
            let end = (start + cols).min(v.set_cards.len());
            ui.horizontal_top(|ui| {
                ui.spacing_mut().item_spacing.x = CARD_GAP;
                for &(card, members) in &v.set_cards[start..end] {
                    let tex = icons.get(&card.id, card.icon.as_deref(), None);
                    let no_gem = CardGemBadge::default();
                    let action = ui
                        .push_id(&card.id, |ui| {
                            draw_card(
                                ui,
                                &CardDrawCtx {
                                    skin: card,
                                    is_selected: v.set_worn(members),
                                    is_fav: false,
                                    tex: tex.as_ref(),
                                    w: card_w,
                                    can_3d: false,
                                    styles: &[],
                                    style: 0,
                                    gem: &no_gem,
                                    gem_textures: v.gem_textures,
                                    show_meta: false,
                                    patch_affected: members
                                        .iter()
                                        .any(|m| v.patch_impact.is_affected(m)),
                                },
                            )
                        })
                        .inner;
                    if action == CardAction::Toggle {
                        ev.set_events.push((card.name.clone(), members.clone()));
                    }
                }
            });
            ui.add_space(CARD_GAP);
        },
    );
}

fn draw_slot_options_grid(
    ui: &mut egui::Ui,
    v: &HeroSlotsView<'_>,
    card_env: &mut SkinCardEnv<'_>,
    ev: &mut HeroSlotEvents,
) {
    let (cols, card_w) = card_grid_layout(ui.available_width());
    let row_h = CARD_H_COMPACT + CARD_GAP;
    show_virtual_rows(
        ui,
        ("slot_grid", v.active_slot),
        row_h,
        v.option_indices.len().div_ceil(cols),
        |ui, row_idx| {
            let start = row_idx * cols;
            let end = (start + cols).min(v.option_indices.len());
            ui.horizontal_top(|ui| {
                ui.spacing_mut().item_spacing.x = CARD_GAP;
                for &skin_idx in &v.option_indices[start..end] {
                    let Some(skin) = v.cat.skins.get(skin_idx) else {
                        continue;
                    };
                    let is_cross = v.persona && !is_persona_slot(&skin.slot);
                    let is_selected = if is_cross {
                        v.profile
                            .persona_items
                            .get(&catalog::persona_item_key(v.hero, v.active_slot))
                            .is_some_and(|cur| cur == &skin.id)
                    } else {
                        v.selected.contains(skin.id.as_str())
                    };
                    let can_3d = v.hero == NO_HERO && v.has_dota && v.cat.can_preview(skin);
                    match draw_skin_card(ui, card_env, skin, is_selected, card_w, can_3d, false) {
                        CardAction::Toggle if is_cross => {
                            ev.persona_toggles
                                .push((v.active_slot.to_string(), skin.id.clone()));
                        }
                        CardAction::None => {}
                        other => ev.events.push((skin.id.clone(), other)),
                    }
                }
            });
            ui.add_space(CARD_GAP);
        },
    );
}
