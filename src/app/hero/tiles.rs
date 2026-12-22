use super::*;

pub(super) fn draw_hero_model_pane(
    ui: &mut egui::Ui,
    hero_preview: Option<&mut Preview>,
    hero_preview_error: Option<&str>,
    gl: Option<&Arc<eframe::glow::Context>>,
    height: f32,
) {
    let width = ui.available_width();
    if let Some(preview) = hero_preview {
        preview.show_inline(ui, gl, egui::vec2(width, height));
    } else {
        let (rect, _) = ui.allocate_exact_size(egui::vec2(width, height), Sense::hover());
        ui.painter()
            .rect_filled(rect, Rounding::same(theme::R_MD), theme::BG_DEEP);
        let message = hero_preview_error.unwrap_or(crate::tr!(
            "Модель героя недоступна",
            "Hero model unavailable"
        ));
        let text = theme::galley(
            ui,
            message,
            egui::FontId::proportional(12.5),
            theme::TEXT_DIM,
            (width - 32.0).max(1.0),
        );
        ui.painter()
            .galley(rect.center() - text.size() * 0.5, text, theme::TEXT_DIM);
    }
}

#[derive(Clone, Copy, PartialEq)]
pub(super) enum SlotAction {
    None,
    Select,
    Clear,
    Gems,
}

pub(super) struct SlotTile<'a> {
    pub(super) w: f32,
    pub(super) slot: &'a str,
    pub(super) item: Option<&'a Skin>,
    pub(super) tex: Option<&'a egui::TextureHandle>,
    pub(super) count: usize,
    pub(super) active: bool,
    pub(super) can_clear: bool,
    pub(super) can_gems: bool,
    pub(super) gem_kind: Option<SlotGemKind>,
    pub(super) gem_textures: Option<&'a GemTextures>,
}

/// A slot of the hero: its caption and count, the item chosen for it (or an
/// empty place for the default) and that item's name.
pub(super) fn slot_tile(ui: &mut egui::Ui, tile: &SlotTile<'_>) -> SlotAction {
    let SlotTile {
        w,
        slot,
        item,
        tex,
        count,
        active,
        can_clear,
        can_gems,
        gem_kind,
        gem_textures,
    } = *tile;
    let (rect, resp) = ui.allocate_exact_size(egui::vec2(w, TILE_H), Sense::click());
    let mut on_clear = false;
    let mut on_gems = false;
    if ui.is_rect_visible(rect) {
        let hover = ui
            .ctx()
            .animate_bool_with_time(resp.id.with("h"), resp.hovered(), 0.12);
        let act = ui
            .ctx()
            .animate_bool_with_time(resp.id.with("a"), active, 0.15);
        let p = ui.painter();
        let r = Rounding::same(theme::R_LG - 2.0);
        let accent = item
            .map(|s| catalog::rarity_color(&s.rarity))
            .unwrap_or(theme::BORDER_HI);
        let base_fill = theme::lerp_color(theme::SURFACE, theme::SURFACE_HI, hover.max(act * 0.8));
        let act_fill = theme::lerp_color(base_fill, theme::ACCENT.gamma_multiply(0.14), 0.35 * act);
        p.rect_filled(rect, r, act_fill);

        // slot caption and how many items it has
        let cap_color = theme::lerp_color(theme::TEXT_FAINT, theme::TEXT, act.max(hover * 0.7));
        let cg = theme::galley(
            ui,
            &count.to_string(),
            FontId::proportional(11.0),
            theme::TEXT_FAINT,
            40.0,
        );
        let g = theme::galley(
            ui,
            &tile_label(slot),
            if active {
                bold_font(12.0)
            } else {
                FontId::proportional(12.0)
            },
            cap_color,
            w - 30.0 - cg.size().x,
        );
        p.galley(rect.min + egui::vec2(10.0, 7.0), g, cap_color);
        p.galley(
            Pos2::new(rect.max.x - 10.0 - cg.size().x, rect.min.y + 8.0),
            cg,
            theme::TEXT_FAINT,
        );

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
                let fade_r = Rect::from_min_max(Pos2::new(pic.min.x, pic.max.y - 18.0), pic.max);
                theme::fade_up(
                    ui,
                    fade_r,
                    Rounding {
                        nw: 0.0,
                        ne: 0.0,
                        sw: theme::R_SM,
                        se: theme::R_SM,
                    },
                    accent.gamma_multiply(0.32),
                );
                let bar = Rect::from_min_max(
                    Pos2::new(pic.min.x + 2.0, pic.max.y - 2.0),
                    Pos2::new(pic.max.x - 2.0, pic.max.y),
                );
                p.rect_filled(bar, Rounding::same(1.0), accent.gamma_multiply(0.85));
            }
            (Some(_), None) => {
                p.rect_filled(pic, pr, accent.gamma_multiply(0.15));
            }
            (None, _) => {
                p.rect(pic, pr, theme::BG, Stroke::new(1.0_f32, theme::BORDER));
                let empty_icon = if slot == SETS {
                    Icon::Catalog
                } else if slot == ABILITY_FX {
                    Icon::Bolt
                } else {
                    Icon::Add
                };
                theme::paint_icon(
                    p,
                    pic.center(),
                    empty_icon,
                    13.5,
                    theme::lerp_color(theme::TEXT_FAINT, theme::TEXT_DIM, hover.max(act)),
                );
            }
        }

        let pointer = occluded_pointer(ui, &resp);
        // Quick-clear button on hover for equipped normal slots
        if can_clear && hover > 0.05 {
            let cb = Rect::from_min_size(
                Pos2::new(pic.max.x - 21.0, pic.min.y + 3.0),
                egui::vec2(18.0, 18.0),
            );
            on_clear = pointer.is_some_and(|pt| cb.contains(pt));
            let fill = if on_clear {
                theme::DANGER
            } else {
                Color32::from_black_alpha(185)
            };
            p.rect(
                cb,
                Rounding::same(4.0),
                fill.gamma_multiply(hover),
                Stroke::new(1.0_f32, Color32::from_white_alpha((32.0 * hover) as u8)),
            );
            theme::paint_icon(
                p,
                cb.center(),
                Icon::Close,
                8.5,
                Color32::WHITE.gamma_multiply(hover),
            );
        }

        // Dota 2 socket icon (socket_full / socket_empty) in the bottom-right corner of the slot thumbnail
        if can_gems && (gem_kind.is_some() || hover > 0.05) {
            let gb = Rect::from_min_size(
                Pos2::new(pic.max.x - 23.0, pic.max.y - 23.0),
                egui::vec2(20.0, 20.0),
            );
            on_gems = pointer.is_some_and(|pt| gb.contains(pt));
            let a = if gem_kind.is_some() { 1.0 } else { hover };
            let accent_col = match gem_kind {
                Some(SlotGemKind::Prismatic([r, g, b]))
                | Some(SlotGemKind::Ethereal([r, g, b])) => Color32::from_rgb(r, g, b),
                Some(SlotGemKind::Kinetic) => Color32::from_rgb(0xD4, 0xA8, 0x6A),
                None => Color32::from_white_alpha(60),
            };
            let fill = Color32::from_black_alpha((if on_gems { 235.0 } else { 215.0 } * a) as u8);
            let border = if on_gems {
                theme::ACCENT_HI
            } else if gem_kind.is_some() {
                accent_col.gamma_multiply(0.7)
            } else {
                Color32::from_white_alpha((32.0 * a) as u8)
            };
            p.rect(gb, Rounding::same(3.5), fill, Stroke::new(1.0_f32, border));
            paint_dota_gem_icon(ui, gb.shrink(2.0), gem_kind, gem_textures, a);
        }

        // item name, or default
        match item {
            Some(s) => {
                let y = rect.max.y - 15.0;
                p.circle_filled(Pos2::new(rect.min.x + 13.0, y), 3.0, accent);
                let g = theme::galley(ui, &s.name, bold_font(12.5), theme::TEXT, w - 32.0);
                p.galley(
                    Pos2::new(rect.min.x + 21.0, y - g.size().y / 2.0),
                    g,
                    theme::TEXT,
                );
            }
            None => {
                let empty_lbl = if slot == SETS {
                    crate::tr!("Выбрать набор", "Pick a set")
                } else if slot == ABILITY_FX {
                    crate::tr!("От предметов", "From items")
                } else {
                    crate::tr!("Стандартный", "Default")
                };
                let g = theme::galley(
                    ui,
                    empty_lbl,
                    FontId::proportional(12.0),
                    theme::TEXT_FAINT,
                    w - 20.0,
                );
                p.galley(
                    Pos2::new(rect.min.x + 10.0, rect.max.y - 15.0 - g.size().y / 2.0),
                    g,
                    theme::TEXT_FAINT,
                );
            }
        }

        let rest_border = if item.is_some() {
            accent.gamma_multiply(0.32)
        } else {
            theme::BORDER
        };
        let outline = theme::lerp_color(
            theme::lerp_color(rest_border, theme::BORDER_HI, hover),
            theme::ACCENT,
            act,
        );
        p.rect_stroke(rect, r, Stroke::new(1.0 + 0.5 * act, outline));
        if act > 0.05 {
            let ind = Rect::from_center_size(
                Pos2::new(rect.center().x, rect.max.y - 1.5),
                egui::vec2((w * 0.45) * act, 2.5),
            );
            p.rect_filled(
                ind,
                Rounding::same(1.25),
                theme::ACCENT_HI.gamma_multiply(act),
            );
        }
    }
    let resp = resp.on_hover_cursor(egui::CursorIcon::PointingHand);
    let resp = if on_clear {
        resp.on_hover_text(crate::tr!(
            "Снять предмет из этого слота",
            "Remove item from this slot"
        ))
    } else if on_gems {
        resp.on_hover_text(crate::trf!("Самоцветы: {}", "Gems: {}", tile_label(slot)))
    } else {
        match item {
            Some(s) => resp.on_hover_text(format!("{}: {}", tile_label(slot), s.name)),
            None => resp.on_hover_text(crate::trf!(
                "{}: стандартный предмет",
                "{}: default item",
                tile_label(slot)
            )),
        }
    };
    if !resp.clicked() {
        SlotAction::None
    } else if on_clear {
        SlotAction::Clear
    } else if on_gems {
        SlotAction::Gems
    } else {
        SlotAction::Select
    }
}
