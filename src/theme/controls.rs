use super::*;

// ---------------------------------------------------------------- buttons

/// Look of a [`button`].
#[derive(Clone, Copy, PartialEq)]
pub enum Kind {
    /// Filled with the accent.
    Primary,
    /// A surface with an outline.
    Secondary,
    /// Text only until hovered.
    Ghost,
    /// Red outline: takes something away.
    Danger,
    /// Solid plum-violet midpoint of the launcher crimson-to-violet palette.
    Brand,
}

/// A button with an optional icon. `size.x` 0: as wide as its text;
/// `size.y` 0: [`CONTROL_H`].
pub fn button(ui: &mut Ui, icon: Option<Icon>, label: &str, size: Vec2, kind: Kind) -> Response {
    let font = bold_font(13.0);
    let measured = galley(ui, label, font.clone(), Color32::PLACEHOLDER, f32::INFINITY);
    let icon_w = match (icon, label.is_empty()) {
        (None, _) => 0.0,
        (Some(_), true) => 16.0,
        (Some(_), false) => 22.0,
    };
    let h = if size.y > 0.0 { size.y } else { CONTROL_H };
    let w = if size.x > 0.0 {
        size.x
    } else {
        measured.size().x + icon_w + 28.0
    };
    let (rect, resp) = ui.allocate_exact_size(egui::vec2(w, h), Sense::click());
    if ui.is_rect_visible(rect) {
        let hover = ui
            .ctx()
            .animate_bool_with_time(resp.id.with("h"), resp.hovered(), 0.1);
        let press = resp.is_pointer_button_down_on();
        let (fill, stroke, text) = match kind {
            Kind::Primary => {
                let fill = if press {
                    ACCENT_LO
                } else {
                    lerp_color(ACCENT, ACCENT_HI, hover)
                };
                (fill, Color32::TRANSPARENT, Color32::WHITE)
            }
            Kind::Secondary => {
                let fill = if press {
                    INPUT
                } else {
                    lerp_color(SURFACE, SURFACE_HI, hover)
                };
                (fill, lerp_color(BORDER, BORDER_HI, hover), TEXT)
            }
            Kind::Ghost => {
                let fill = if press {
                    SURFACE
                } else {
                    SURFACE_HI.gamma_multiply(hover)
                };
                (
                    fill,
                    Color32::TRANSPARENT,
                    lerp_color(TEXT_DIM, TEXT, hover),
                )
            }
            Kind::Danger => {
                let mult = if press { 0.18 } else { 0.06 + 0.09 * hover };
                (
                    DANGER.gamma_multiply(mult),
                    DANGER.gamma_multiply(0.35 + 0.35 * hover),
                    lerp_color(DANGER, ACCENT_HI, hover),
                )
            }
            Kind::Brand => {
                let hover_fill = Color32::from_rgb(0x1c, 0x6b, 0x48);
                let press_fill = Color32::from_rgb(0x16, 0x54, 0x38);
                let hover_border = Color32::from_rgb(0x2d, 0x99, 0x68);
                let fill = if press {
                    press_fill
                } else {
                    lerp_color(SURFACE, hover_fill, hover)
                };
                let stroke = lerp_color(BORDER, hover_border, hover);
                let text = lerp_color(TEXT, Color32::WHITE, hover);
                (fill, stroke, text)
            }
        };
        let p = ui.painter();
        let border = if stroke == Color32::TRANSPARENT {
            Stroke::NONE
        } else {
            Stroke::new(1.0_f32, stroke)
        };
        p.rect(rect, Rounding::same(R_MD), fill, border);
        let max_w = (rect.width() - icon_w - 16.0).max(0.0);
        let g = if measured.size().x <= max_w {
            measured
        } else {
            galley(ui, label, font, Color32::PLACEHOLDER, max_w)
        };
        let total = icon_w + g.size().x;
        let x0 = rect.center().x - total / 2.0;
        if let Some(icon) = icon {
            paint_icon(p, Pos2::new(x0 + 8.0, rect.center().y), icon, 14.0, text);
        }
        p.galley(
            Pos2::new(x0 + icon_w, rect.center().y - g.size().y / 2.0),
            g,
            text,
        );
    }
    resp.on_hover_cursor(egui::CursorIcon::PointingHand)
}

/// The launch button: the icon's violet running into the accent.
pub fn cta_button(
    ui: &mut Ui,
    icon: Option<Icon>,
    label: &str,
    size: Vec2,
    busy: bool,
) -> Response {
    let (rect, resp) = ui.allocate_exact_size(size, Sense::click());
    if ui.is_rect_visible(rect) {
        let hover =
            ui.ctx()
                .animate_bool_with_time(resp.id.with("h"), resp.hovered() && !busy, 0.12);
        let press = resp.is_pointer_button_down_on() && !busy;
        let r = Rounding::same(R_MD + 2.0);
        let p = ui.painter();
        p.add(
            egui::Shadow {
                offset: egui::vec2(0.0, 8.0),
                blur: 28.0,
                spread: -5.0,
                color: ACCENT.gamma_multiply(0.22 + 0.28 * hover),
            }
            .as_shape(rect, r),
        );
        let tex = gradient_texture(
            ui.ctx(),
            "cta",
            &[Color32::from_rgb(0xa8, 0x22, 0x44), VIOLET],
            false,
        );
        let tint = if busy {
            Color32::from_gray(195)
        } else if press {
            Color32::from_gray(205)
        } else {
            lerp_color(Color32::from_gray(232), Color32::WHITE, hover)
        };
        egui::Image::new(egui::load::SizedTexture::new(tex.id(), rect.size()))
            .rounding(r)
            .tint(tint)
            .paint_at(ui, rect);

        let g = galley(
            ui,
            label,
            bold_font(14.5),
            Color32::WHITE,
            rect.width() - 48.0,
        );
        let lead_w = if busy || icon.is_some() { 24.0 } else { 0.0 };
        let x0 = rect.center().x - (lead_w + g.size().x) / 2.0;
        if busy {
            let t = ui.input(|i| i.time) as f32;
            let c = Pos2::new(x0 + 8.0, rect.center().y);
            for k in 0..8 {
                let a = t * 5.0 + k as f32 * std::f32::consts::TAU / 8.0;
                let alpha = 0.2 + 0.8 * (k as f32 / 7.0);
                p.circle_filled(
                    c + egui::vec2(a.cos(), a.sin()) * 6.0,
                    1.5,
                    Color32::WHITE.gamma_multiply(alpha),
                );
            }
            ui.ctx()
                .request_repaint_after(std::time::Duration::from_millis(32));
        } else if let Some(icon) = icon {
            paint_icon(
                p,
                Pos2::new(x0 + 8.0, rect.center().y),
                icon,
                14.0,
                Color32::WHITE,
            );
        }
        p.galley(
            Pos2::new(x0 + lead_w, rect.center().y - g.size().y / 2.0),
            g,
            Color32::WHITE,
        );
    }
    resp.on_hover_cursor(if busy {
        egui::CursorIcon::Progress
    } else {
        egui::CursorIcon::PointingHand
    })
}

/// Square, frameless icon button.
pub fn icon_button(ui: &mut Ui, icon: Icon, tooltip: &str) -> Response {
    icon_button_ex(ui, icon, 32.0, TEXT_DIM, tooltip)
}

/// Icon button of a given side and resting colour.
pub fn icon_button_ex(
    ui: &mut Ui,
    icon: Icon,
    side: f32,
    color: Color32,
    tooltip: &str,
) -> Response {
    let (rect, resp) = ui.allocate_exact_size(egui::vec2(side, side), Sense::click());
    if ui.is_rect_visible(rect) {
        let hover = ui
            .ctx()
            .animate_bool_with_time(resp.id.with("h"), resp.hovered(), 0.1);
        let p = ui.painter();
        p.rect_filled(rect, Rounding::same(R_MD), SURFACE_HI.gamma_multiply(hover));
        let size = (side * 0.45).round().clamp(11.0, 16.0);
        paint_icon(p, rect.center(), icon, size, lerp_color(color, TEXT, hover));
    }
    let resp = resp.on_hover_cursor(egui::CursorIcon::PointingHand);
    if tooltip.is_empty() {
        resp
    } else {
        resp.on_hover_text(tooltip)
    }
}

// ---------------------------------------------------------------- pills

/// Filter pill. A `dot` colour (a rarity) goes before the label.
pub fn chip(ui: &mut Ui, label: &str, active: bool, dot: Option<Color32>) -> Response {
    let measured = galley(
        ui,
        label,
        bold_font(12.5),
        Color32::PLACEHOLDER,
        f32::INFINITY,
    );
    let lead = if dot.is_some() { 13.0 } else { 0.0 };
    let size = egui::vec2(measured.size().x + lead + 24.0, 28.0);
    let (rect, resp) = ui.allocate_exact_size(size, Sense::click());
    if ui.is_rect_visible(rect) {
        let hover = ui
            .ctx()
            .animate_bool_with_time(resp.id.with("h"), resp.hovered(), 0.1);
        let act = ui
            .ctx()
            .animate_bool_with_time(resp.id.with("a"), active, 0.12);
        let (act_fill, act_stroke) = match dot {
            Some(c) => (c.gamma_multiply(0.16), c.gamma_multiply(0.55)),
            None => (SURFACE_HI, BORDER_HI),
        };
        let fill = lerp_color(SURFACE.gamma_multiply(hover), act_fill, act);
        let stroke = lerp_color(lerp_color(BORDER, BORDER_HI, hover), act_stroke, act);
        let text = lerp_color(lerp_color(TEXT_DIM, TEXT, hover), TEXT, act);
        let p = ui.painter();
        p.rect(
            rect,
            Rounding::same(rect.height() / 2.0),
            fill,
            Stroke::new(1.0_f32, stroke),
        );
        let mut x = rect.min.x + 12.0;
        if let Some(c) = dot {
            let dc = Pos2::new(x + 3.0, rect.center().y);
            if act > 0.05 {
                p.circle_filled(dc, 6.0, c.gamma_multiply(0.24 * act));
            }
            p.circle_filled(dc, 3.5, c);
            x += lead;
        }
        let g = if active {
            measured
        } else {
            galley(
                ui,
                label,
                FontId::proportional(12.5),
                Color32::PLACEHOLDER,
                f32::INFINITY,
            )
        };
        p.galley(Pos2::new(x, rect.center().y - g.size().y / 2.0), g, text);
    }
    resp.on_hover_cursor(egui::CursorIcon::PointingHand)
}

/// On/off pill with an icon and a count ("Favourites 3").
pub fn toggle_chip(
    ui: &mut Ui,
    icon: Icon,
    label: &str,
    count: usize,
    active: bool,
    color: Color32,
) -> Response {
    let font = FontId::proportional(12.5);
    let count = count.to_string();
    let label_g = galley(ui, label, font, Color32::PLACEHOLDER, f32::INFINITY);
    let count_g = galley(
        ui,
        &count,
        bold_font(11.5),
        Color32::PLACEHOLDER,
        f32::INFINITY,
    );
    let lw = label_g.size().x;
    let cw = count_g.size().x;
    let size = egui::vec2(12.0 + 14.0 + 7.0 + lw + 8.0 + cw + 12.0, 28.0);
    let (rect, resp) = ui.allocate_exact_size(size, Sense::click());
    if ui.is_rect_visible(rect) {
        let hover = ui
            .ctx()
            .animate_bool_with_time(resp.id.with("h"), resp.hovered(), 0.1);
        let act = ui
            .ctx()
            .animate_bool_with_time(resp.id.with("a"), active, 0.12);
        let fill = lerp_color(
            SURFACE.gamma_multiply(hover),
            color.gamma_multiply(0.13),
            act,
        );
        let stroke = lerp_color(
            lerp_color(BORDER, BORDER_HI, hover),
            color.gamma_multiply(0.55),
            act,
        );
        let text = lerp_color(lerp_color(TEXT_DIM, TEXT, hover), TEXT, act);
        let p = ui.painter();
        p.rect(
            rect,
            Rounding::same(rect.height() / 2.0),
            fill,
            Stroke::new(1.0_f32, stroke),
        );
        let icon_c = lerp_color(lerp_color(TEXT_FAINT, TEXT_DIM, hover), color, act);
        paint_icon(
            p,
            Pos2::new(rect.min.x + 19.0, rect.center().y),
            icon,
            12.5,
            icon_c,
        );
        let x = rect.min.x + 33.0;
        p.galley(
            Pos2::new(x, rect.center().y - label_g.size().y / 2.0),
            label_g,
            text,
        );
        let cc = lerp_color(TEXT_FAINT, TEXT_DIM, act.max(hover));
        p.galley(
            Pos2::new(x + lw + 8.0, rect.center().y - count_g.size().y / 2.0),
            count_g,
            cc,
        );
    }
    resp.on_hover_cursor(egui::CursorIcon::PointingHand)
}

/// Options side by side, one chosen; the highlight slides between them.
/// Returns the option clicked.
pub fn segmented(ui: &mut Ui, id_salt: &str, options: &[String], selected: usize) -> Option<usize> {
    if options.is_empty() {
        return None;
    }
    let selected = selected.min(options.len() - 1);
    let font = FontId::proportional(13.0);
    let pad = 3.0;
    let h = CONTROL_H;
    let galleys: Vec<std::sync::Arc<egui::Galley>> = options
        .iter()
        .map(|o| galley(ui, o, font.clone(), Color32::PLACEHOLDER, 360.0))
        .collect();
    let widths: Vec<f32> = galleys.iter().map(|g| g.size().x + 30.0).collect();
    let total = widths.iter().sum::<f32>() + pad * 2.0;
    let (rect, _) = ui.allocate_exact_size(egui::vec2(total, h), Sense::hover());
    let id = ui.id().with(id_salt);
    let mut segs = Vec::with_capacity(widths.len());
    let mut x = rect.min.x + pad;
    for w in &widths {
        segs.push(Rect::from_min_size(
            Pos2::new(x, rect.min.y + pad),
            egui::vec2(*w, h - pad * 2.0),
        ));
        x += w;
    }
    let target = segs[selected];
    let rel_x = target.min.x - rect.min.x;
    let ax = rect.min.x + ui.ctx().animate_value_with_time(id.with("x"), rel_x, 0.16);
    let aw = ui
        .ctx()
        .animate_value_with_time(id.with("w"), target.width(), 0.16);
    let p = ui.painter();
    p.rect(
        rect,
        Rounding::same(R_MD + 1.0),
        SURFACE,
        Stroke::new(1.0_f32, BORDER),
    );
    let hi = Rect::from_min_size(Pos2::new(ax, target.min.y), egui::vec2(aw, target.height()));
    p.rect(
        hi,
        Rounding::same(R_MD - 1.0),
        SURFACE_HI,
        Stroke::new(1.0_f32, BORDER_HI),
    );
    let mut clicked = None;
    for (i, (seg, g)) in segs.iter().zip(galleys).enumerate() {
        let resp = ui
            .interact(*seg, id.with(i), Sense::click())
            .on_hover_cursor(egui::CursorIcon::PointingHand);
        let color = if i == selected || resp.hovered() {
            TEXT
        } else {
            TEXT_DIM
        };
        ui.painter().galley(seg.center() - g.size() / 2.0, g, color);
        if resp.clicked() && i != selected {
            clicked = Some(i);
        }
    }
    clicked
}

/// Sidebar navigation entry.
pub fn nav_item(ui: &mut Ui, icon: Icon, label: &str, active: bool) -> Response {
    let w = ui.available_width();
    let (rect, resp) = ui.allocate_exact_size(egui::vec2(w, 36.0), Sense::click());
    if ui.is_rect_visible(rect) {
        let hover = ui
            .ctx()
            .animate_bool_with_time(resp.id.with("h"), resp.hovered(), 0.1);
        let act = ui
            .ctx()
            .animate_bool_with_time(resp.id.with("a"), active, 0.15);
        let p = ui.painter();
        let fill = lerp_color(SURFACE.gamma_multiply(hover), SURFACE_HI, act);
        let stroke = lerp_color(Color32::TRANSPARENT, BORDER, act);
        p.rect(
            rect,
            Rounding::same(R_MD),
            fill,
            Stroke::new(1.0_f32, stroke),
        );
        if act > 0.02 {
            let bar_h = 16.0 * act;
            let bar = Rect::from_center_size(
                Pos2::new(rect.min.x + 2.5, rect.center().y),
                egui::vec2(3.0, bar_h),
            );
            p.rect_filled(bar, Rounding::same(1.5), ACCENT_HI.gamma_multiply(act));
        }
        let icon_c = lerp_color(lerp_color(TEXT_FAINT, TEXT_DIM, hover), ACCENT_HI, act);
        paint_icon(
            p,
            Pos2::new(rect.min.x + 20.0, rect.center().y),
            icon,
            15.0,
            icon_c,
        );
        let text = lerp_color(TEXT_DIM, TEXT, act.max(hover));
        let font = if active {
            bold_font(13.5)
        } else {
            FontId::proportional(13.5)
        };
        let g = galley(ui, label, font, text, rect.width() - 50.0);
        p.galley(
            Pos2::new(rect.min.x + 40.0, rect.center().y - g.size().y / 2.0),
            g,
            text,
        );
    }
    resp.on_hover_cursor(egui::CursorIcon::PointingHand)
}
