use super::*;

/// Computes `(columns, card_width)` for a responsive card grid within `avail_w`.
pub(in crate::app) fn card_grid_layout(avail_w: f32) -> (usize, f32) {
    let avail = avail_w - 8.0;
    let cols = (((avail + CARD_GAP) / (CARD_MIN_W + CARD_GAP)).floor() as usize).max(1);
    let card_w = (avail - CARD_GAP * (cols as f32 - 1.0)) / cols as f32;
    (cols, card_w)
}

/// Shared read-only context used by all skin card grids to build and draw a single card.
pub(in crate::app) struct SkinCardEnv<'a> {
    pub(in crate::app) icons: &'a mut crate::icons::IconLoader,
    pub(in crate::app) assets: &'a Path,
    pub(in crate::app) favorites: &'a std::collections::BTreeSet<String>,
    pub(in crate::app) active_styles: &'a std::collections::BTreeMap<String, u32>,
    pub(in crate::app) active_gems: &'a std::collections::BTreeMap<String, String>,
    pub(in crate::app) active_kinetics: &'a std::collections::BTreeMap<String, Vec<u32>>,
    pub(in crate::app) active_ethereals:
        &'a std::collections::BTreeMap<String, config::EtherealPick>,
    pub(in crate::app) gem_items_list: Option<&'a [String]>,
    pub(in crate::app) gem_palette: &'a [crate::gems::GemColor],
    pub(in crate::app) ethereal_list: &'a [crate::gems::EtherealGem],
    pub(in crate::app) gem_textures: Option<&'a GemTextures>,
    pub(in crate::app) patch_impact: &'a crate::update_impact::UpdateImpactReport,
}

/// Draws one catalog item card inside a stable `ui.push_id(&skin.id, ...)` scope.
pub(in crate::app) fn draw_skin_card(
    ui: &mut egui::Ui,
    env: &mut SkinCardEnv<'_>,
    skin: &Skin,
    is_selected: bool,
    w: f32,
    can_3d: bool,
    show_meta: bool,
) -> CardAction {
    let tex = env.icons.get(
        &skin.id,
        skin.icon.as_deref(),
        skin.preview.as_deref().map(|p| env.assets.join(p)),
    );
    let is_fav = env.favorites.contains(&skin.id);
    let styles = crate::styles::of(&skin.name);
    let style = env.active_styles.get(&skin.name).copied().unwrap_or(0);
    let gem_badge = card_gem_badge_for(
        skin,
        env.active_gems,
        env.active_kinetics,
        env.active_ethereals,
        env.gem_items_list,
        env.gem_palette,
        env.ethereal_list,
    );
    ui.push_id(&skin.id, |ui| {
        draw_card(
            ui,
            &CardDrawCtx {
                skin,
                is_selected,
                is_fav,
                tex: tex.as_ref(),
                w,
                can_3d,
                styles: &styles,
                style,
                gem: &gem_badge,
                gem_textures: env.gem_textures,
                show_meta,
                patch_affected: env.patch_impact.is_affected(&skin.id),
            },
        )
    })
    .inner
}

pub(in crate::app) struct CardDrawCtx<'a> {
    pub(in crate::app) skin: &'a Skin,
    pub(in crate::app) is_selected: bool,
    pub(in crate::app) is_fav: bool,
    pub(in crate::app) tex: Option<&'a egui::TextureHandle>,
    pub(in crate::app) w: f32,
    pub(in crate::app) can_3d: bool,
    pub(in crate::app) styles: &'a [String],
    pub(in crate::app) style: u32,
    pub(in crate::app) gem: &'a CardGemBadge,
    pub(in crate::app) gem_textures: Option<&'a GemTextures>,
    pub(in crate::app) show_meta: bool,
    pub(in crate::app) patch_affected: bool,
}

#[derive(Clone, Copy)]
struct CardHoverHits {
    on_badge: bool,
    on_star: bool,
    on_style: bool,
    on_gem: bool,
}

fn paint_card_picture(
    ui: &mut egui::Ui,
    c: &CardDrawCtx<'_>,
    pic: Rect,
    pr: f32,
    hover: f32,
    sel: f32,
    accent: Color32,
) {
    let CardDrawCtx { skin, tex, w, .. } = *c;
    let p = ui.painter();
    p.rect_filled(pic, Rounding::same(pr), theme::BG);
    if let Some(tex) = tex {
        let [tw, th] = tex.size();
        let uv = zoom_uv(
            cover_uv(tw as f32 / th.max(1) as f32, pic.aspect_ratio()),
            1.0 + 0.045 * hover,
        );
        let tint = theme::lerp_color(
            Color32::from_gray(224),
            Color32::WHITE,
            hover.max(sel * 0.5),
        );
        egui::Image::new(egui::load::SizedTexture::new(tex.id(), pic.size()))
            .uv(uv)
            .rounding(Rounding::same(pr))
            .tint(tint)
            .paint_at(ui, pic);
    } else {
        let label = skin
            .hero_names()
            .first()
            .map(|h| h.to_string())
            .unwrap_or_else(|| catalog::slot_label(&skin.slot));
        let initials: String = label
            .split_whitespace()
            .filter_map(|w| w.chars().next())
            .take(2)
            .collect();
        p.text(
            pic.center(),
            egui::Align2::CENTER_CENTER,
            if initials.is_empty() {
                "?".to_string()
            } else {
                initials
            },
            bold_font(30.0),
            accent.gamma_multiply(0.4),
        );
    }
    // the rarity's colour rising from the picture's bottom edge
    let glow = Rect::from_min_max(Pos2::new(pic.min.x, pic.max.y - 48.0), pic.max);
    theme::fade_up(
        ui,
        glow,
        Rounding {
            nw: 0.0,
            ne: 0.0,
            sw: pr,
            se: pr,
        },
        accent.gamma_multiply(0.28 + 0.16 * hover),
    );
    // crisp rarity accent bar along the bottom edge of the picture
    let bar = Rect::from_min_max(
        Pos2::new(pic.min.x + 2.0, pic.max.y - 2.5),
        Pos2::new(pic.max.x - 2.0, pic.max.y),
    );
    p.rect_filled(
        bar,
        Rounding::same(1.5),
        accent.gamma_multiply(0.75 + 0.25 * hover),
    );

    // rarity pill
    let tag_txt = catalog::rarity_label(&skin.rarity);
    if !tag_txt.is_empty() {
        let g = theme::galley(ui, &tag_txt, bold_font(10.5), theme::TEXT, w * 0.6);
        let tag = Rect::from_min_size(
            pic.min + egui::vec2(8.0, 8.0),
            egui::vec2(g.size().x + 25.0, 20.0),
        );
        p.rect(
            tag,
            Rounding::same(10.0),
            Color32::from_black_alpha(168),
            Stroke::new(1.0_f32, Color32::from_white_alpha(22)),
        );
        p.circle_filled(Pos2::new(tag.min.x + 10.5, tag.center().y), 3.0, accent);
        p.galley(
            Pos2::new(tag.min.x + 18.0, tag.center().y - g.size().y / 2.0),
            g,
            theme::TEXT,
        );
    }

    // selected check
    if sel > 0.01 {
        let c = Pos2::new(pic.max.x - 17.0, pic.min.y + 17.0);
        p.circle_filled(c, 11.0 * sel, theme::EQUIPPED);
        theme::paint_icon(
            p,
            c,
            Icon::Check,
            11.0 * sel,
            Color32::from_rgb(0x04, 0x1c, 0x10),
        );
    }
}

fn paint_card_footer(ui: &mut egui::Ui, c: &CardDrawCtx<'_>, rect: Rect, pic: Rect, hover: f32) {
    let CardDrawCtx {
        skin,
        is_selected,
        w,
        show_meta,
        ..
    } = *c;
    let p = ui.painter();
    // texts
    let text_x = rect.min.x + 12.0;
    let text_w = w - 24.0;
    let files_w = if skin.files.is_empty() { 0.0 } else { 14.0 };
    let show_hint = is_selected || hover > 0.05;
    let (hint, hint_color) = if is_selected {
        (crate::tr!("Выбрано", "Selected"), theme::EQUIPPED)
    } else {
        (
            crate::tr!("Выбрать", "Select"),
            theme::TEXT_DIM.gamma_multiply(hover),
        )
    };
    let hg = theme::galley(ui, hint, bold_font(11.5), hint_color, 90.0);
    let hint_w = if show_hint { hg.size().x + 10.0 } else { 0.0 };

    if show_meta {
        let name_y = pic.max.y + 9.0;
        let name = theme::galley(
            ui,
            &skin.name,
            bold_font(13.5),
            theme::TEXT,
            text_w - files_w,
        );
        let name_h = name.size().y;
        p.galley(Pos2::new(text_x, name_y), name, theme::TEXT);
        if files_w > 0.0 {
            // has files to apply (catalog or attached by the user); amber if touched by a Dota patch
            let dot_col = if c.patch_affected {
                theme::WARN
            } else {
                theme::EQUIPPED.gamma_multiply(0.85)
            };
            p.circle_filled(
                Pos2::new(rect.max.x - 15.0, name_y + name_h / 2.0),
                3.0,
                dot_col,
            );
        }

        let meta_y = name_y + name_h + 1.0;
        let meta = format!(
            "{} · {}",
            if skin.hero.is_empty() || skin.hero == "—" {
                crate::tr!("Общее", "General")
            } else {
                &skin.hero
            },
            catalog::slot_label(&skin.slot)
        );
        let mg = theme::galley(
            ui,
            &meta,
            FontId::proportional(12.0),
            theme::TEXT_FAINT,
            text_w - hint_w,
        );
        let meta_h = mg.size().y;
        p.galley(Pos2::new(text_x, meta_y), mg, theme::TEXT_FAINT);
        if show_hint {
            p.galley(
                Pos2::new(
                    rect.max.x - 12.0 - hg.size().x,
                    meta_y + (meta_h - hg.size().y) / 2.0,
                ),
                hg,
                hint_color,
            );
        }
    } else {
        let footer_cy = (pic.max.y + rect.max.y) * 0.5;
        let right_reserve = hint_w + files_w;
        let name = theme::galley(
            ui,
            &skin.name,
            bold_font(13.5),
            theme::TEXT,
            (text_w - right_reserve).max(20.0),
        );
        p.galley(
            Pos2::new(text_x, footer_cy - name.size().y / 2.0),
            name,
            theme::TEXT,
        );
        let mut right_x = rect.max.x - 12.0;
        if show_hint {
            right_x -= hg.size().x;
            p.galley(
                Pos2::new(right_x, footer_cy - hg.size().y / 2.0),
                hg,
                hint_color,
            );
            right_x -= 8.0;
        }
        if files_w > 0.0 {
            let dot_col = if c.patch_affected {
                theme::WARN
            } else {
                theme::EQUIPPED.gamma_multiply(0.85)
            };
            p.circle_filled(Pos2::new(right_x - 3.0, footer_cy), 3.0, dot_col);
        }
    }
}

fn paint_card_overlays(
    ui: &mut egui::Ui,
    resp: &egui::Response,
    c: &CardDrawCtx<'_>,
    pic: Rect,
    hover: f32,
) -> CardHoverHits {
    let CardDrawCtx {
        is_fav,
        w,
        can_3d,
        styles,
        style,
        gem,
        gem_textures,
        ..
    } = *c;
    // "3D" in the picture's bottom-right corner
    let badge = Rect::from_min_size(
        Pos2::new(pic.max.x - 52.0, pic.max.y - 31.0),
        egui::vec2(44.0, 22.0),
    );
    let pointer = occluded_pointer(ui, resp);
    let on_badge = can_3d && hover > 0.05 && pointer.is_some_and(|p| badge.contains(p));
    if can_3d && hover > 0.05 {
        let p = ui.painter();
        let fill = if on_badge {
            theme::ACCENT
        } else {
            Color32::from_black_alpha(180)
        };
        let stroke = if on_badge {
            theme::ACCENT_HI
        } else {
            Color32::from_white_alpha(28)
        };
        p.rect(
            badge,
            Rounding::same(theme::R_SM),
            fill.gamma_multiply(hover),
            Stroke::new(1.0_f32, stroke.gamma_multiply(hover)),
        );
        theme::paint_icon(
            p,
            Pos2::new(badge.min.x + 12.0, badge.center().y),
            Icon::Cube,
            11.0,
            Color32::WHITE.gamma_multiply(hover),
        );
        p.text(
            Pos2::new(badge.min.x + 29.0, badge.center().y),
            egui::Align2::CENTER_CENTER,
            "3D",
            bold_font(11.0),
            Color32::WHITE.gamma_multiply(hover),
        );
    }

    // "Гемы / Gems" quick button in the bottom-right corner on hover for every hero item card
    let mut on_gem_btn = false;
    if gem.can_open && hover > 0.05 {
        let gtxt = crate::tr!("Гемы", "Gems");
        let gg = theme::galley(ui, gtxt, bold_font(10.5), Color32::WHITE, 60.0);
        let icon_w = 14.0;
        let gw = gg.size().x + icon_w + 13.0;
        let gx = if can_3d {
            badge.min.x - gw - 5.0
        } else {
            pic.max.x - gw - 8.0
        };
        let gbtn = Rect::from_min_size(Pos2::new(gx, pic.max.y - 31.0), egui::vec2(gw, 22.0));
        on_gem_btn = pointer.is_some_and(|p| gbtn.contains(p));
        let p = ui.painter();
        let fill = if on_gem_btn {
            theme::ACCENT
        } else {
            Color32::from_black_alpha(185)
        };
        let stroke = if on_gem_btn {
            theme::ACCENT_HI
        } else {
            Color32::from_white_alpha(32)
        };
        p.rect(
            gbtn,
            Rounding::same(theme::R_SM),
            fill.gamma_multiply(hover),
            Stroke::new(1.0_f32, stroke.gamma_multiply(hover)),
        );
        let icon_rect = Rect::from_min_size(
            Pos2::new(gbtn.min.x + 5.0, gbtn.center().y - 7.0),
            egui::vec2(icon_w, 14.0),
        );
        paint_dota_gem_icon(ui, icon_rect, gem.kind, gem_textures, hover);
        p.galley(
            Pos2::new(icon_rect.max.x + 4.0, gbtn.center().y - gg.size().y * 0.5),
            gg,
            Color32::WHITE.gamma_multiply(hover),
        );
    }

    // favourite star in the picture's bottom-left corner
    let star = Rect::from_min_size(
        Pos2::new(pic.min.x + 8.0, pic.max.y - 31.0),
        egui::vec2(26.0, 22.0),
    );
    let on_star = (is_fav || hover > 0.05) && pointer.is_some_and(|p| star.contains(p));
    if is_fav || hover > 0.05 {
        let p = ui.painter();
        let a = if is_fav { 1.0 } else { hover };
        p.rect(
            star,
            Rounding::same(theme::R_SM),
            Color32::from_black_alpha((180.0 * a) as u8),
            Stroke::new(1.0_f32, Color32::from_white_alpha((26.0 * a) as u8)),
        );
        let (icon, color) = if is_fav {
            (Icon::StarFill, theme::FAVORITE)
        } else if on_star {
            (Icon::StarFill, theme::FAVORITE.gamma_multiply(0.85))
        } else {
            (Icon::Star, Color32::from_gray(200).gamma_multiply(a))
        };
        theme::paint_icon(p, star.center(), icon, 12.0, color);
    }

    // Stack left-side overlay pills cleanly below the rarity badge: style -> gem -> "Pre-patch".
    let mut left_y = if catalog::rarity_label(&c.skin.rarity).is_empty() {
        8.0
    } else {
        32.0
    };

    // style switcher (items with styles): a pill under the rarity pill, a click
    // takes the next style
    let mut on_style = false;
    if styles.len() > 1 {
        let cur = (style as usize).min(styles.len() - 1);
        let txt = format!("{}/{}  {}", cur + 1, styles.len(), styles[cur]);
        let g = theme::galley(ui, &txt, bold_font(10.5), theme::TEXT, w - 50.0);
        let pill = Rect::from_min_size(
            pic.min + egui::vec2(8.0, left_y),
            egui::vec2(g.size().x + 30.0, 20.0),
        );
        left_y += 24.0;
        on_style = pointer.is_some_and(|p| pill.contains(p));
        let p = ui.painter();
        p.rect(
            pill,
            Rounding::same(10.0),
            Color32::from_black_alpha(if on_style { 220 } else { 168 }),
            Stroke::new(
                1.0_f32,
                if on_style {
                    theme::ACCENT_HI
                } else {
                    Color32::from_white_alpha(24)
                },
            ),
        );
        theme::paint_icon(
            p,
            Pos2::new(pill.min.x + 12.0, pill.center().y),
            Icon::Palette,
            10.5,
            theme::TEXT_DIM,
        );
        p.galley(
            Pos2::new(pill.min.x + 22.0, pill.center().y - g.size().y / 2.0),
            g,
            theme::TEXT,
        );
    }

    // gem badge pill (Prismatic, Kinetic, or Ethereal gems on this item)
    let mut on_gem = false;
    if let Some((ref txt, dot_rgb)) = gem.pill {
        let g = theme::galley(ui, txt, bold_font(10.5), theme::TEXT, w - 58.0);
        let icon_w = 14.0;
        let pill = Rect::from_min_size(
            pic.min + egui::vec2(8.0, left_y),
            egui::vec2(g.size().x + icon_w + 15.0, 20.0),
        );
        left_y += 24.0;
        on_gem = pointer.is_some_and(|p| pill.contains(p));
        let p = ui.painter();
        let dot_col = dot_rgb
            .map(|[r, g, b]| Color32::from_rgb(r, g, b))
            .unwrap_or(theme::ACCENT_HI);
        p.rect(
            pill,
            Rounding::same(10.0),
            Color32::from_black_alpha(if on_gem { 225 } else { 176 }),
            Stroke::new(
                1.0_f32,
                if on_gem {
                    dot_col
                } else {
                    Color32::from_white_alpha(28)
                },
            ),
        );
        let icon_rect = Rect::from_min_size(
            Pos2::new(pill.min.x + 5.0, pill.center().y - 7.0),
            egui::vec2(icon_w, 14.0),
        );
        paint_dota_gem_icon(ui, icon_rect, gem.kind, gem_textures, 1.0);
        p.galley(
            Pos2::new(icon_rect.max.x + 5.0, pill.center().y - g.size().y / 2.0),
            g,
            theme::TEXT,
        );
    }

    // "Pre-patch" amber pill stacked cleanly below rarity/style/gem pills (never overlaps).
    if c.patch_affected {
        let lbl = crate::tr!("До патча", "Pre-patch");
        let pg = theme::galley(ui, lbl, bold_font(10.0), theme::WARN, w * 0.6);
        let badge = Rect::from_min_size(
            pic.min + egui::vec2(8.0, left_y),
            egui::vec2(pg.size().x + 16.0, 18.0),
        );
        ui.painter().rect_filled(
            badge,
            Rounding::same(9.0),
            Color32::from_rgba_unmultiplied(44, 29, 7, 224),
        );
        ui.painter().galley(
            Pos2::new(badge.min.x + 8.0, badge.center().y - pg.size().y / 2.0),
            pg,
            theme::WARN,
        );
    }

    if on_gem_btn {
        on_gem = true;
    }
    CardHoverHits {
        on_badge,
        on_star,
        on_style,
        on_gem,
    }
}

fn attach_card_hover_and_menu(
    resp: egui::Response,
    c: &CardDrawCtx<'_>,
    accent: Color32,
    hits: CardHoverHits,
) -> (egui::Response, CardAction) {
    let CardDrawCtx {
        skin,
        is_fav,
        can_3d,
        styles,
        style,
        gem,
        ..
    } = *c;
    let CardHoverHits {
        on_badge,
        on_star,
        on_style,
        on_gem,
    } = hits;
    let mut action = CardAction::None;
    let resp = if on_gem {
        resp.on_hover_text(crate::tr!(
            "Самоцветы — нажмите, чтобы настроить призматический, кинетический или потусторонний гем",
            "Gems — click to configure prismatic, kinetic, or ethereal gems"
        ))
    } else if on_style {
        resp.on_hover_ui_at_pointer(|ui| {
            ui.label(
                egui::RichText::new(crate::tr!(
                    "Стиль предмета — нажмите, чтобы сменить",
                    "Item style — click to change"
                ))
                .strong(),
            );
            for (i, n) in styles.iter().enumerate() {
                let mark = if i as u32 == style { "▶ " } else { "    " };
                ui.label(format!("{mark}{}. {n}", i + 1));
            }
        })
    } else if on_badge {
        resp.on_hover_text(crate::tr!("Открыть 3D-превью", "Open 3D preview"))
    } else if on_star {
        resp.on_hover_text(if is_fav {
            crate::tr!("Убрать из избранного", "Remove from favorites")
        } else {
            crate::tr!("В избранное", "Add to favorites")
        })
    } else {
        resp.on_hover_ui_at_pointer(|ui| card_tooltip(ui, skin, accent))
    };
    resp.context_menu(|ui| {
        ui.spacing_mut().item_spacing.y = 2.0;
        ui.spacing_mut().button_padding = egui::vec2(10.0, 5.0);
        ui.spacing_mut().interact_size.y = 28.0;
        let fav = if is_fav {
            crate::tr!("Убрать из избранного", "Remove from favorites")
        } else {
            crate::tr!("В избранное", "Add to favorites")
        };
        if ui.button(fav).clicked() {
            action = CardAction::Favorite;
            ui.close_menu();
        }
        let files = if skin.files.is_empty() {
            crate::tr!("Свои файлы…", "Own files…").to_string()
        } else {
            crate::trf!("Свои файлы ({})…", "Own files ({})…", skin.files.len())
        };
        if ui.button(files).clicked() {
            action = CardAction::Files;
            ui.close_menu();
        }
        if can_3d && ui.button(crate::tr!("3D-превью", "3D preview")).clicked() {
            action = CardAction::Preview;
            ui.close_menu();
        }
        if gem.can_open {
            let glbl = match gem.summary.as_deref() {
                Some(sum) => crate::trf!("Самоцветы ({sum})…", "Gems ({sum})…"),
                None => crate::tr!("Самоцветы…", "Gems…").to_string(),
            };
            if ui.button(glbl).clicked() {
                action = CardAction::Gem;
                ui.close_menu();
            }
        }
        if styles.len() > 1 {
            ui.separator();
            for (i, n) in styles.iter().enumerate() {
                let label = format!("{}  {n}", if i as u32 == style { "◆" } else { "◇" });
                if ui.button(label).clicked() {
                    action = CardAction::Style(i as u32);
                    ui.close_menu();
                }
            }
        }
    });
    (resp, action)
}

/// One item card. Clicking the card toggles it; the "3D" badge opens the preview,
/// the star toggles favourite, right click opens a menu.
pub(in crate::app) fn draw_card(ui: &mut egui::Ui, c: &CardDrawCtx<'_>) -> CardAction {
    let CardDrawCtx {
        skin,
        is_selected,
        w,
        styles,
        style,
        show_meta,
        ..
    } = *c;
    let card_h = if show_meta { CARD_H } else { CARD_H_COMPACT };
    let (rect, resp) = ui.allocate_exact_size(egui::vec2(w, card_h), Sense::click());
    if !ui.is_rect_visible(rect) {
        return CardAction::None;
    }
    let resp = resp.on_hover_cursor(egui::CursorIcon::PointingHand);

    let ctx = ui.ctx().clone();
    let hover = ctx.animate_bool_with_time(resp.id.with("hover"), resp.hovered(), 0.12);
    let sel = ctx.animate_bool_with_time(resp.id.with("sel"), is_selected, 0.15);
    let accent = catalog::rarity_color(&skin.rarity);
    let round = theme::R_LG;
    {
        let p = ui.painter();
        if hover > 0.02 {
            p.add(
                egui::Shadow {
                    offset: egui::vec2(0.0, 4.0),
                    blur: 14.0,
                    spread: -2.0,
                    color: Color32::from_black_alpha((90.0 * hover) as u8),
                }
                .as_shape(rect, Rounding::same(round)),
            );
        }
        p.rect_filled(
            rect,
            Rounding::same(round),
            theme::lerp_color(theme::SURFACE, theme::SURFACE_HI, hover),
        );
    }

    // picture, inset into the card (cover-cropped, a little closer on hover)
    let pic = Rect::from_min_size(
        rect.min + egui::vec2(CARD_PAD, CARD_PAD),
        egui::vec2(w - CARD_PAD * 2.0, PREVIEW_H),
    );
    let pr = round - CARD_PAD + 2.0;
    paint_card_picture(ui, c, pic, pr, hover, sel, accent);
    paint_card_footer(ui, c, rect, pic, hover);

    let outline = theme::lerp_color(
        theme::lerp_color(theme::BORDER, theme::BORDER_HI, hover),
        theme::EQUIPPED.gamma_multiply(0.9),
        sel,
    );
    ui.painter().rect_stroke(
        rect,
        Rounding::same(round),
        Stroke::new(1.0 + 0.5 * sel, outline),
    );

    let hits = paint_card_overlays(ui, &resp, c, pic, hover);
    let (resp, action) = attach_card_hover_and_menu(resp, c, accent, hits);
    if action != CardAction::None {
        return action;
    }
    if !resp.clicked() {
        CardAction::None
    } else if hits.on_gem {
        CardAction::Gem
    } else if hits.on_style {
        CardAction::Style((style + 1) % styles.len() as u32)
    } else if hits.on_badge {
        CardAction::Preview
    } else if hits.on_star {
        CardAction::Favorite
    } else {
        CardAction::Toggle
    }
}

/// Returns the pointer position only when `resp` is not occluded by an upper layer.
pub(in crate::app) fn occluded_pointer(ui: &egui::Ui, resp: &egui::Response) -> Option<Pos2> {
    if resp.hovered() {
        ui.ctx().pointer_hover_pos()
    } else if resp.clicked() {
        resp.interact_pointer_pos()
    } else {
        None
    }
}

pub(in crate::app) fn card_tooltip(ui: &mut egui::Ui, skin: &Skin, accent: Color32) {
    ui.set_max_width(300.0);
    ui.spacing_mut().item_spacing.y = 3.0;
    ui.label(
        egui::RichText::new(&skin.name)
            .font(bold_font(14.0))
            .color(theme::TEXT),
    );
    let rarity_lbl = catalog::rarity_label(&skin.rarity);
    if !rarity_lbl.is_empty() {
        theme::badge(ui, &rarity_lbl, accent, true);
    }
    ui.add_space(3.0);
    ui.separator();
    ui.add_space(2.0);
    let heroes = skin.hero_names();
    let heroes = if heroes.is_empty() {
        crate::tr!(
            "общий предмет, не для героя",
            "general item, not for a hero"
        )
        .to_string()
    } else {
        heroes.join(", ")
    };
    let row = |ui: &mut egui::Ui, k: &str, v: &str| {
        ui.horizontal_wrapped(|ui| {
            ui.label(egui::RichText::new(k).size(12.0).color(theme::TEXT_FAINT));
            ui.label(egui::RichText::new(v).size(12.0).color(theme::TEXT_DIM));
        });
    };
    row(ui, crate::tr!("Герой:", "Hero:"), &heroes);
    row(
        ui,
        crate::tr!("Слот:", "Slot:"),
        &catalog::slot_label(&skin.slot),
    );
    let files = if skin.files.is_empty() {
        crate::tr!("нет (нечего применять)", "none (nothing to apply)").to_string()
    } else {
        skin.files.len().to_string()
    };
    row(ui, crate::tr!("Файлов:", "Files:"), &files);
    row(ui, "ID:", &skin.id);
}

/// UV rect that crops an image of `img_aspect` to fill a box of `box_aspect`.
pub(in crate::app) fn cover_uv(img_aspect: f32, box_aspect: f32) -> Rect {
    if img_aspect > box_aspect {
        let u = box_aspect / img_aspect;
        let off = (1.0 - u) / 2.0;
        Rect::from_min_max(Pos2::new(off, 0.0), Pos2::new(off + u, 1.0))
    } else {
        let v = img_aspect / box_aspect;
        let off = (1.0 - v) * 0.4;
        Rect::from_min_max(Pos2::new(0.0, off), Pos2::new(1.0, off + v))
    }
}

/// The middle of a UV rect, `k` times closer.
pub(in crate::app) fn zoom_uv(uv: Rect, k: f32) -> Rect {
    Rect::from_center_size(uv.center(), uv.size() / k.max(0.01))
}
