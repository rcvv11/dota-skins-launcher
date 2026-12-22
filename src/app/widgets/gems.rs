use super::*;

pub(in crate::app) fn gem_badge_for(
    skin: &Skin,
    active_gems: &std::collections::BTreeMap<String, String>,
    gem_items: Option<&[String]>,
    palette: &[crate::gems::GemColor],
) -> Option<Option<(String, [u8; 3])>> {
    if !crate::gems::supports_gem(skin, gem_items) {
        return None;
    }
    let picked = active_gems
        .get(&skin.id)
        .or_else(|| active_gems.get(&skin.name));
    let Some(color_name) = picked else {
        return Some(None);
    };
    if let Some(gc) = palette
        .iter()
        .find(|c| c.name.eq_ignore_ascii_case(color_name.trim()))
    {
        Some(Some((gc.label.clone(), gc.rgb)))
    } else {
        Some(Some((
            crate::gems::pretty_name(color_name),
            [0xA0, 0xD0, 0xFF],
        )))
    }
}

pub(crate) fn card_gem_badge_for(
    skin: &Skin,
    active_gems: &std::collections::BTreeMap<String, String>,
    active_kinetics: &std::collections::BTreeMap<String, Vec<u32>>,
    active_ethereals: &std::collections::BTreeMap<String, config::EtherealPick>,
    gem_items: Option<&[String]>,
    palette: &[crate::gems::GemColor],
    ethereals: &[crate::gems::EtherealGem],
) -> CardGemBadge {
    let can_open = !skin.is_general() && skin.slot != "set";
    if !can_open {
        return CardGemBadge::default();
    }
    let prism = gem_badge_for(skin, active_gems, gem_items, palette);
    let kin_count = active_kinetics
        .get(&skin.id)
        .or_else(|| active_kinetics.get(&skin.name))
        .map_or(0, Vec::len);
    let eth_pick = active_ethereals
        .get(&skin.id)
        .or_else(|| active_ethereals.get(&skin.name));
    let eth_info = eth_pick.map(|p| {
        if let Some(e) = ethereals.iter().find(|e| e.id == p.effect) {
            let rgb = crate::gems::ethereal_rgb(e, p.color.as_deref(), palette)
                .unwrap_or([0x88, 0xD4, 0xFF]);
            (e.label().to_string(), rgb)
        } else {
            (
                crate::tr!("Эфирный", "Ethereal").to_string(),
                [0x88, 0xD4, 0xFF],
            )
        }
    });

    let mut parts: Vec<String> = Vec::new();
    if let Some(Some((ref lbl, _))) = prism {
        parts.push(lbl.clone());
    }
    if kin_count > 0 {
        parts.push(crate::trf!("Кин. ×{kin_count}", "Kin. ×{kin_count}"));
    }
    if let Some((ref lbl, _)) = eth_info {
        parts.push(lbl.clone());
    }
    let summary = (!parts.is_empty()).then(|| parts.join(" · "));

    let (pill, kind) = if let Some(Some((lbl, rgb))) = prism {
        let txt = if parts.len() > 1 {
            parts.join(" · ")
        } else {
            lbl
        };
        (Some((txt, Some(rgb))), Some(SlotGemKind::Prismatic(rgb)))
    } else if let Some((lbl, rgb)) = eth_info {
        let txt = if kin_count > 0 {
            crate::trf!("{lbl} · Кин. ×{kin_count}", "{lbl} · Kin. ×{kin_count}")
        } else {
            lbl
        };
        (Some((txt, Some(rgb))), Some(SlotGemKind::Ethereal(rgb)))
    } else if kin_count > 0 {
        (
            Some((
                crate::trf!("Кин. ×{kin_count}", "Kin. ×{kin_count}"),
                Some([0xD4, 0xA8, 0x6A]),
            )),
            Some(SlotGemKind::Kinetic),
        )
    } else if prism.is_some() {
        (
            Some((crate::tr!("Призм. гем", "Prismatic gem").to_string(), None)),
            None,
        )
    } else {
        (None, None)
    };

    CardGemBadge {
        can_open,
        pill,
        kind,
        summary,
    }
}

/// Paints Dota 2's native socket indicator (`socket_full` when socketed, `socket_empty` when empty).
pub(crate) fn paint_dota_gem_icon(
    ui: &egui::Ui,
    rect: Rect,
    kind: Option<SlotGemKind>,
    textures: Option<&GemTextures>,
    alpha: f32,
) {
    let side = rect.width().min(rect.height());
    let sq = Rect::from_center_size(rect.center(), egui::vec2(side, side));
    let uv = Rect::from_min_max(Pos2::new(0.14, 0.14), Pos2::new(0.86, 0.86));
    match (kind, textures) {
        (
            Some(k),
            Some(GemTextures {
                socket_full: Some(tex),
                ..
            }),
        ) => {
            let base = Color32::from_rgb(225, 232, 240);
            let tint = match k {
                SlotGemKind::Prismatic([r, g, b]) | SlotGemKind::Ethereal([r, g, b]) => {
                    theme::lerp_color(base, Color32::from_rgb(r, g, b), 0.35)
                }
                SlotGemKind::Kinetic => base,
            };
            egui::Image::new(egui::load::SizedTexture::new(tex.id(), sq.size()))
                .uv(uv)
                .tint(tint.gamma_multiply(alpha))
                .paint_at(ui, sq);
        }
        (
            None,
            Some(GemTextures {
                socket_empty: Some(tex),
                ..
            }),
        ) => {
            egui::Image::new(egui::load::SizedTexture::new(tex.id(), sq.size()))
                .uv(uv)
                .tint(Color32::from_rgb(212, 220, 228).gamma_multiply(alpha))
                .paint_at(ui, sq);
        }
        _ => {
            let base = Color32::from_rgb(212, 220, 228);
            let col = match kind {
                Some(SlotGemKind::Prismatic([r, g, b]))
                | Some(SlotGemKind::Ethereal([r, g, b])) => {
                    theme::lerp_color(base, Color32::from_rgb(r, g, b), 0.35)
                }
                Some(SlotGemKind::Kinetic) | None => base,
            }
            .gamma_multiply(alpha);
            let c = sq.center();
            let hex_pts = |r: f32| -> Vec<Pos2> {
                (0..6)
                    .map(|i| {
                        let ang = (i as f32) * std::f32::consts::FRAC_PI_3;
                        Pos2::new(c.x + r * ang.cos(), c.y + r * ang.sin())
                    })
                    .collect()
            };
            let outer = hex_pts(side * 0.42);
            ui.painter().add(egui::Shape::closed_line(
                outer,
                Stroke::new((side * 0.12).max(1.4), col),
            ));
            if kind.is_some() {
                ui.painter().add(egui::Shape::convex_polygon(
                    hex_pts(side * 0.22),
                    col,
                    Stroke::NONE,
                ));
            }
        }
    }
}

#[derive(Clone, Copy)]
pub(in crate::app) enum SocketCardIcon<'a> {
    Prismatic(
        Option<(&'a egui::TextureHandle, &'a egui::TextureHandle)>,
        Option<[u8; 3]>,
    ),
    Plain(Option<&'a egui::TextureHandle>),
}

pub(in crate::app) struct GemSocketCard<'a> {
    pub(in crate::app) title: &'a str,
    pub(in crate::app) value: &'a str,
    pub(in crate::app) icon: SocketCardIcon<'a>,
    pub(in crate::app) accent_rgb: Option<[u8; 3]>,
    pub(in crate::app) selected: bool,
    pub(in crate::app) can_clear: bool,
    pub(in crate::app) w: f32,
}

/// Visual Dota-style socket slot card shown in the Gems modal header.
/// Returns `(card_clicked, clear_clicked)`.
pub(in crate::app) fn gem_socket_card(ui: &mut egui::Ui, card: &GemSocketCard<'_>) -> (bool, bool) {
    let GemSocketCard {
        title,
        value,
        icon,
        accent_rgb,
        selected,
        can_clear,
        w,
    } = *card;
    let h = 56.0f32;
    let (rect, resp) = ui.allocate_exact_size(egui::vec2(w, h), Sense::click());
    let resp = resp.on_hover_cursor(egui::CursorIcon::PointingHand);
    let pointer = occluded_pointer(ui, &resp);
    let clear_rect = Rect::from_min_size(
        Pos2::new(rect.max.x - 26.0, rect.center().y - 10.0),
        egui::vec2(20.0, 20.0),
    );
    let on_clear = can_clear && pointer.is_some_and(|p| clear_rect.contains(p));

    let p = ui.painter();
    let fill = if selected {
        theme::SURFACE_HI
    } else if resp.hovered() {
        theme::SURFACE_HI.gamma_multiply(0.82)
    } else {
        theme::SURFACE
    };
    let border = if selected {
        accent_rgb
            .map(|[r, g, b]| Color32::from_rgb(r, g, b))
            .unwrap_or(theme::ACCENT_HI)
    } else if resp.hovered() {
        theme::BORDER_HI
    } else {
        theme::BORDER
    };
    p.rect(
        rect,
        Rounding::same(theme::R_MD),
        fill,
        Stroke::new(if selected { 1.6_f32 } else { 1.0_f32 }, border),
    );

    let icon_rect = Rect::from_min_size(
        Pos2::new(rect.min.x + 8.0, rect.center().y - 16.0),
        egui::vec2(48.0, 32.0),
    );
    let round = Rounding::same(5.0);
    let text_x = match icon {
        SocketCardIcon::Prismatic(Some((base, mask)), rgb) => {
            egui::Image::new(egui::load::SizedTexture::new(base.id(), icon_rect.size()))
                .rounding(round)
                .paint_at(ui, icon_rect);
            let tint = rgb
                .map(|[r, g, b]| Color32::from_rgb(r, g, b))
                .unwrap_or(Color32::from_rgb(0xC2, 0xCC, 0xDA));
            egui::Image::new(egui::load::SizedTexture::new(mask.id(), icon_rect.size()))
                .rounding(round)
                .tint(tint)
                .paint_at(ui, icon_rect);
            p.rect_stroke(
                icon_rect,
                round,
                Stroke::new(1.0_f32, Color32::from_white_alpha(32)),
            );
            icon_rect.max.x + 10.0
        }
        SocketCardIcon::Plain(Some(tex)) => {
            egui::Image::new(egui::load::SizedTexture::new(tex.id(), icon_rect.size()))
                .rounding(round)
                .paint_at(ui, icon_rect);
            let bcol = accent_rgb
                .map(|[r, g, b]| Color32::from_rgba_unmultiplied(r, g, b, 160))
                .unwrap_or(Color32::from_white_alpha(28));
            p.rect_stroke(icon_rect, round, Stroke::new(1.1_f32, bcol));
            icon_rect.max.x + 10.0
        }
        _ => {
            let sc = Pos2::new(rect.min.x + 18.0, rect.center().y);
            let col = accent_rgb
                .map(|[r, g, b]| Color32::from_rgb(r, g, b))
                .unwrap_or(theme::TEXT_DIM);
            p.circle_filled(sc, 7.0, col);
            rect.min.x + 34.0
        }
    };

    let max_tw = (rect.max.x - text_x - if can_clear { 30.0 } else { 10.0 }).max(20.0);
    let tg = theme::galley(
        ui,
        title,
        FontId::proportional(11.0),
        theme::TEXT_FAINT,
        max_tw,
    );
    let vg = theme::galley(
        ui,
        value,
        bold_font(12.5),
        if can_clear {
            theme::TEXT
        } else {
            theme::TEXT_DIM
        },
        max_tw,
    );
    let total_h = tg.size().y + vg.size().y + 1.0;
    let top_y = rect.center().y - total_h * 0.5;
    p.galley(Pos2::new(text_x, top_y), tg, theme::TEXT_FAINT);
    p.galley(
        Pos2::new(text_x, top_y + total_h - vg.size().y),
        vg,
        if can_clear {
            theme::TEXT
        } else {
            theme::TEXT_DIM
        },
    );

    if can_clear {
        if on_clear {
            p.circle_filled(clear_rect.center(), 9.0, Color32::from_white_alpha(24));
        }
        theme::paint_icon(
            p,
            clear_rect.center(),
            Icon::Close,
            9.5,
            if on_clear {
                theme::TEXT
            } else {
                theme::TEXT_FAINT
            },
        );
    }

    let clicked = resp.clicked();
    (clicked && !on_clear, clicked && on_clear)
}

pub(in crate::app) fn color_swatch_dot(
    ui: &mut egui::Ui,
    rgb: [u8; 3],
    active: bool,
    tooltip: &str,
) -> egui::Response {
    let (rect, resp) = ui.allocate_exact_size(egui::vec2(22.0, 22.0), Sense::click());
    let resp = resp
        .on_hover_cursor(egui::CursorIcon::PointingHand)
        .on_hover_text(tooltip);
    let p = ui.painter();
    let col = Color32::from_rgb(rgb[0], rgb[1], rgb[2]);
    let r = if active || resp.hovered() { 8.5 } else { 7.5 };
    if active {
        p.circle_stroke(rect.center(), 10.5, Stroke::new(1.8_f32, Color32::WHITE));
    } else if resp.hovered() {
        p.circle_stroke(
            rect.center(),
            10.0,
            Stroke::new(1.2_f32, Color32::from_white_alpha(170)),
        );
    }
    p.circle_filled(rect.center(), r, col);
    resp
}

pub(in crate::app) struct GemTile<'a> {
    pub(in crate::app) label: &'a str,
    pub(in crate::app) sub: &'a str,
    pub(in crate::app) active: bool,
    pub(in crate::app) w: f32,
    pub(in crate::app) h: f32,
}

fn gem_tile_shell(
    ui: &mut egui::Ui,
    tile: &GemTile<'_>,
    paint_left: impl FnOnce(&mut egui::Ui, Rect, bool) -> f32,
) -> egui::Response {
    let GemTile {
        label,
        sub,
        active,
        w,
        h,
    } = *tile;
    let (rect, resp) = ui.allocate_exact_size(egui::vec2(w, h), Sense::click());
    let resp = resp.on_hover_cursor(egui::CursorIcon::PointingHand);
    if !ui.is_rect_visible(rect) {
        return resp;
    }
    let hovered = resp.hovered();
    let fill = if active {
        theme::SURFACE_HI
    } else if hovered {
        theme::SURFACE_HI.gamma_multiply(0.85)
    } else {
        theme::SURFACE
    };
    let stroke = if active {
        Stroke::new(1.5_f32, theme::EQUIPPED)
    } else if hovered {
        Stroke::new(1.0_f32, theme::BORDER_HI)
    } else {
        Stroke::new(1.0_f32, theme::BORDER)
    };
    ui.painter()
        .rect(rect, Rounding::same(theme::R_MD), fill, stroke);

    let text_x = paint_left(ui, rect, hovered);

    let p = ui.painter();
    let max_tw = (rect.max.x - text_x - if active { 26.0 } else { 10.0 }).max(20.0);
    let lg = theme::galley(ui, label, bold_font(12.0), theme::TEXT, max_tw);
    let sg = theme::galley(
        ui,
        sub,
        FontId::proportional(10.5),
        theme::TEXT_FAINT,
        max_tw,
    );
    let total_h = lg.size().y + sg.size().y + 1.0;
    let top_y = rect.center().y - total_h * 0.5;
    p.galley(Pos2::new(text_x, top_y), lg, theme::TEXT);
    p.galley(
        Pos2::new(text_x, top_y + total_h - sg.size().y),
        sg,
        theme::TEXT_FAINT,
    );

    if active {
        let ck = Pos2::new(rect.max.x - 14.0, rect.center().y);
        p.circle_filled(ck, 8.0, theme::EQUIPPED);
        theme::paint_icon(p, ck, Icon::Check, 8.5, Color32::from_rgb(0x04, 0x1c, 0x10));
    }
    resp
}

pub(in crate::app) fn gem_socket_tile(
    ui: &mut egui::Ui,
    tile: &GemTile<'_>,
    icon_tex: Option<&egui::TextureHandle>,
    accent_rgb: Option<[u8; 3]>,
) -> egui::Response {
    let active = tile.active;
    gem_tile_shell(ui, tile, |ui, rect, hovered| {
        if let Some(tex) = icon_tex {
            let icon_rect = Rect::from_min_size(
                Pos2::new(rect.min.x + 8.0, rect.center().y - 16.0),
                egui::vec2(48.0, 32.0),
            );
            let round = Rounding::same(5.0);
            egui::Image::new(egui::load::SizedTexture::new(tex.id(), icon_rect.size()))
                .rounding(round)
                .paint_at(ui, icon_rect);
            let p = ui.painter();
            if let Some([r, g, b]) = accent_rgb {
                let border_col = Color32::from_rgba_unmultiplied(
                    r,
                    g,
                    b,
                    if active || hovered { 180 } else { 95 },
                );
                p.rect_stroke(icon_rect, round, Stroke::new(1.2_f32, border_col));
                let dot = Pos2::new(icon_rect.max.x - 5.5, icon_rect.max.y - 5.5);
                p.circle_filled(dot, 4.0, Color32::from_black_alpha(190));
                p.circle_filled(dot, 2.8, Color32::from_rgb(r, g, b));
            } else {
                p.rect_stroke(
                    icon_rect,
                    round,
                    Stroke::new(1.0_f32, Color32::from_white_alpha(28)),
                );
            }
            icon_rect.max.x + 10.0
        } else {
            let p = ui.painter();
            let sc = Pos2::new(rect.min.x + 20.0, rect.center().y);
            let col = accent_rgb
                .map(|[r, g, b]| Color32::from_rgb(r, g, b))
                .unwrap_or(theme::ACCENT_HI);
            p.circle_filled(sc, 10.0, col.gamma_multiply(0.25));
            p.circle_filled(sc, 6.5, col);
            rect.min.x + 36.0
        }
    })
}

pub(in crate::app) fn gem_color_tile(
    ui: &mut egui::Ui,
    tile: &GemTile<'_>,
    rgb: Option<[u8; 3]>,
    gem_tex: Option<(&egui::TextureHandle, &egui::TextureHandle)>,
) -> egui::Response {
    let active = tile.active;
    gem_tile_shell(ui, tile, |ui, rect, hovered| {
        if let Some((base_tex, mask_tex)) = gem_tex {
            let icon_rect = Rect::from_min_size(
                Pos2::new(rect.min.x + 8.0, rect.center().y - 16.0),
                egui::vec2(48.0, 32.0),
            );
            let round = Rounding::same(5.0);
            egui::Image::new(egui::load::SizedTexture::new(
                base_tex.id(),
                icon_rect.size(),
            ))
            .rounding(round)
            .paint_at(ui, icon_rect);
            let stone_tint = match rgb {
                Some([r, g, b]) => Color32::from_rgb(r, g, b),
                None => Color32::from_rgb(0xC2, 0xCC, 0xDA),
            };
            egui::Image::new(egui::load::SizedTexture::new(
                mask_tex.id(),
                icon_rect.size(),
            ))
            .rounding(round)
            .tint(stone_tint)
            .paint_at(ui, icon_rect);
            let border_col = match rgb {
                Some([r, g, b]) if active || hovered => {
                    Color32::from_rgba_unmultiplied(r, g, b, 140)
                }
                _ => Color32::from_white_alpha(28),
            };
            ui.painter()
                .rect_stroke(icon_rect, round, Stroke::new(1.0_f32, border_col));
            icon_rect.max.x + 10.0
        } else {
            let p = ui.painter();
            let sc = Pos2::new(rect.min.x + 20.0, rect.center().y);
            if let Some([r, g, b]) = rgb {
                let col = Color32::from_rgb(r, g, b);
                p.circle_filled(sc, 11.5, col.gamma_multiply(0.28));
                p.circle_filled(sc, 8.0, col);
                p.circle_stroke(sc, 8.0, Stroke::new(1.0_f32, Color32::from_white_alpha(90)));
            } else {
                p.circle_stroke(sc, 8.0, Stroke::new(1.5_f32, theme::TEXT_DIM));
                p.circle_filled(sc, 3.0, theme::TEXT_DIM);
            }
            rect.min.x + 38.0
        }
    })
}
