//! Visual theme: palette, fonts, egui style and the launcher's own widgets.
//!
//! Dark and quiet: near-black surfaces a few steps apart, light text and one
//! accent, the icon's neon red (its violet joins in on the launch button). The
//! colour on a page comes from the items' rarities.

use std::collections::HashSet;
use std::sync::OnceLock;

use eframe::egui::{
    self, Color32, FontFamily, FontId, Mesh, Pos2, Rect, Response, RichText, Rounding, Sense,
    Shape, Stroke, TextStyle, Ui, Vec2,
};

// ---------------------------------------------------------------- palette

/// Window background: the sidebar and the status line sit on it.
pub const BG_DEEP: Color32 = Color32::from_rgb(0x0e, 0x12, 0x1a);
/// The content panel.
pub const BG: Color32 = Color32::from_rgb(0x13, 0x18, 0x22);
/// Cards, tiles, buttons.
pub const SURFACE: Color32 = Color32::from_rgb(0x1a, 0x20, 0x2d);
pub const SURFACE_HI: Color32 = Color32::from_rgb(0x23, 0x2b, 0x3b);
pub const INPUT: Color32 = Color32::from_rgb(0x16, 0x1c, 0x27);
pub const BORDER: Color32 = Color32::from_rgb(0x26, 0x2f, 0x40);
pub const BORDER_HI: Color32 = Color32::from_rgb(0x38, 0x44, 0x59);
pub const TEXT: Color32 = Color32::from_rgb(0xec, 0xf0, 0xf7);
pub const TEXT_DIM: Color32 = Color32::from_rgb(0x9a, 0xa5, 0xb8);
pub const TEXT_FAINT: Color32 = Color32::from_rgb(0x64, 0x70, 0x87);
pub const ACCENT: Color32 = Color32::from_rgb(0xd8, 0x36, 0x58);
pub const ACCENT_HI: Color32 = Color32::from_rgb(0xf0, 0x4c, 0x6e);
pub const ACCENT_LO: Color32 = Color32::from_rgb(0xa3, 0x22, 0x3e);
/// The icon's violet: the launch button runs between crimson and violet.
pub const VIOLET: Color32 = Color32::from_rgb(0x73, 0x38, 0xb8);
pub const EQUIPPED: Color32 = Color32::from_rgb(0x3d, 0xd6, 0x8c);
pub const DANGER: Color32 = Color32::from_rgb(0xf2, 0x55, 0x5a);
pub const FAVORITE: Color32 = Color32::from_rgb(0xff, 0xc5, 0x3d);
pub const WARN: Color32 = Color32::from_rgb(0xe8, 0xb3, 0x41);

pub const R_SM: f32 = 6.0;
pub const R_MD: f32 = 8.0;
pub const R_LG: f32 = 12.0;

/// Height of buttons, inputs and dropdowns in a row.
pub const CONTROL_H: f32 = 34.0;

/// Embedded launcher PNG icon shared by the window title bar and sidebar brand mark.
pub const APP_ICON_PNG: &[u8] = include_bytes!("../res/icon.png");

// ---------------------------------------------------------------- fonts

/// Segoe UI Semibold, else Bold: the face of headings and labels.
pub const SEMIBOLD_FILES: [&str; 2] = ["seguisb.ttf", "segoeuib.ttf"];

fn windows_fonts_dir() -> std::path::PathBuf {
    std::env::var_os("WINDIR")
        .filter(|v| !v.is_empty())
        .map(|w| std::path::PathBuf::from(w).join("Fonts"))
        .unwrap_or_else(|| std::path::PathBuf::from(r"C:\Windows\Fonts"))
}

/// Loads and caches the semibold UI font bytes once as a static slice so egui and ab_glyph share one RAM copy.
pub fn semibold_font_bytes() -> Option<&'static [u8]> {
    static BYTES: OnceLock<Option<Box<[u8]>>> = OnceLock::new();
    BYTES
        .get_or_init(|| {
            let dir = windows_fonts_dir();
            SEMIBOLD_FILES
                .iter()
                .find_map(|name| std::fs::read(dir.join(name)).ok())
                .map(Vec::into_boxed_slice)
        })
        .as_deref()
}

/// Icon fonts: Segoe Fluent Icons (Windows 11), Segoe MDL2 Assets (Windows 10).
const ICON_FONTS: [(&str, &str); 2] = [("fluent", "SegoeIcons.ttf"), ("mdl2", "segmdl2.ttf")];

/// Custom family holding the semibold face.
pub fn bold() -> FontFamily {
    FontFamily::Name("bold".into())
}

pub fn bold_font(size: f32) -> FontId {
    FontId::new(size, bold())
}

/// egui's built-in fonts only (no Segoe), so emoji glyphs render correctly.
pub fn icon_font(size: f32) -> FontId {
    FontId::new(size, FontFamily::Name("icons".into()))
}

fn fluent() -> FontFamily {
    FontFamily::Name("fluent".into())
}

/// The icon glyphs the icon fonts on this system have.
static GLYPHS: OnceLock<HashSet<char>> = OnceLock::new();

// ---------------------------------------------------------------- setup

pub fn install(ctx: &egui::Context) {
    install_fonts(ctx);
    install_style(ctx);
}

fn install_fonts(ctx: &egui::Context) {
    use ab_glyph::Font as _;
    let mut fonts = egui::FontDefinitions::default();
    let fonts_dir = windows_fonts_dir();
    let read = |name: &str| std::fs::read(fonts_dir.join(name)).ok();

    let base: Vec<String> = fonts
        .families
        .get(&FontFamily::Proportional)
        .cloned()
        .unwrap_or_default();

    fonts
        .families
        .insert(FontFamily::Name("icons".into()), base.clone());

    let mut regular = base.clone();
    if let Some(bytes) = read("segoeui.ttf") {
        fonts
            .font_data
            .insert("segoe".into(), egui::FontData::from_owned(bytes));
        regular.insert(0, "segoe".into());
    }

    let mut bold_list = base.clone();
    if let Some(bytes) = semibold_font_bytes() {
        fonts
            .font_data
            .insert("segoe-bold".into(), egui::FontData::from_static(bytes));
        bold_list.insert(0, "segoe-bold".into());
    } else if regular.first().map(String::as_str) == Some("segoe") {
        bold_list.insert(0, "segoe".into());
    }

    let mut icon_list = Vec::new();
    let mut present = HashSet::new();
    for (key, file) in ICON_FONTS {
        let Some(bytes) = read(file) else { continue };
        if let Ok(face) = ab_glyph::FontRef::try_from_slice(&bytes) {
            for icon in Icon::ALL {
                let c = icon.glyph().0;
                if face.glyph_id(c).0 != 0 {
                    present.insert(c);
                }
            }
        }
        fonts
            .font_data
            .insert(key.into(), egui::FontData::from_owned(bytes));
        icon_list.push(key.to_string());
    }
    let _ = GLYPHS.set(present);
    icon_list.extend(base);

    fonts.families.insert(FontFamily::Proportional, regular);
    fonts.families.insert(bold(), bold_list);
    fonts.families.insert(fluent(), icon_list);
    ctx.set_fonts(fonts);
}

fn install_style(ctx: &egui::Context) {
    let mut v = egui::Visuals::dark();
    v.panel_fill = BG_DEEP;
    v.window_fill = SURFACE;
    v.extreme_bg_color = INPUT;
    v.faint_bg_color = SURFACE;
    v.code_bg_color = INPUT;
    v.window_rounding = Rounding::same(R_LG);
    v.menu_rounding = Rounding::same(R_MD + 2.0);
    v.window_stroke = Stroke::new(1.0_f32, BORDER_HI);
    v.hyperlink_color = ACCENT_HI;
    v.selection.bg_fill = Color32::from_rgb(0x2c, 0x36, 0x4a);
    v.selection.stroke = Stroke::new(1.0_f32, TEXT);
    v.text_cursor.stroke = Stroke::new(1.5_f32, TEXT);
    v.interact_cursor = Some(egui::CursorIcon::PointingHand);
    v.window_shadow = egui::Shadow {
        offset: egui::vec2(0.0, 14.0),
        blur: 36.0,
        spread: 0.0,
        color: Color32::from_black_alpha(170),
    };
    v.popup_shadow = egui::Shadow {
        offset: egui::vec2(0.0, 8.0),
        blur: 24.0,
        spread: 0.0,
        color: Color32::from_black_alpha(150),
    };

    let rounding = Rounding::same(R_MD);
    let w = &mut v.widgets;
    w.noninteractive.bg_fill = SURFACE;
    w.noninteractive.weak_bg_fill = SURFACE;
    w.noninteractive.bg_stroke = Stroke::new(1.0_f32, BORDER);
    w.noninteractive.fg_stroke = Stroke::new(1.0_f32, TEXT_DIM);
    w.noninteractive.rounding = rounding;

    w.inactive.bg_fill = SURFACE_HI;
    w.inactive.weak_bg_fill = SURFACE;
    w.inactive.bg_stroke = Stroke::new(1.0_f32, BORDER);
    w.inactive.fg_stroke = Stroke::new(1.0_f32, TEXT);
    w.inactive.rounding = rounding;

    w.hovered.bg_fill = Color32::from_rgb(0x2a, 0x34, 0x47);
    w.hovered.weak_bg_fill = SURFACE_HI;
    w.hovered.bg_stroke = Stroke::new(1.0_f32, BORDER_HI);
    w.hovered.fg_stroke = Stroke::new(1.5_f32, TEXT);
    w.hovered.rounding = rounding;
    w.hovered.expansion = 0.0;

    w.active.bg_fill = Color32::from_rgb(0x31, 0x3c, 0x52);
    w.active.weak_bg_fill = Color32::from_rgb(0x27, 0x30, 0x42);
    w.active.bg_stroke = Stroke::new(1.0_f32, BORDER_HI);
    w.active.fg_stroke = Stroke::new(1.5_f32, TEXT);
    w.active.rounding = rounding;
    w.active.expansion = 0.0;

    w.open = w.hovered;

    ctx.set_visuals(v);

    ctx.style_mut(|s| {
        s.spacing.item_spacing = egui::vec2(8.0, 8.0);
        s.spacing.button_padding = egui::vec2(12.0, 7.0);
        s.spacing.interact_size.y = 30.0;
        s.spacing.combo_height = 420.0;
        s.spacing.menu_margin = egui::Margin::same(6.0);
        s.spacing.window_margin = egui::Margin::same(14.0);
        s.spacing.icon_spacing = 6.0;
        let mut scroll = egui::style::ScrollStyle::floating();
        scroll.bar_width = 6.0;
        scroll.floating_width = 3.0;
        scroll.floating_allocated_width = 0.0;
        scroll.bar_inner_margin = 4.0;
        scroll.bar_outer_margin = 3.0;
        scroll.handle_min_length = 28.0;
        s.spacing.scroll = scroll;
        s.text_styles = [
            (TextStyle::Small, FontId::proportional(11.5)),
            (TextStyle::Body, FontId::proportional(13.5)),
            (TextStyle::Button, FontId::proportional(13.5)),
            (TextStyle::Heading, bold_font(20.0)),
            (TextStyle::Monospace, FontId::monospace(12.0)),
        ]
        .into();
    });
}

// ---------------------------------------------------------------- painting helpers

/// Vertical gradient over a rectangle (square corners).
pub fn vgradient(rect: Rect, top: Color32, bottom: Color32) -> Shape {
    let mut mesh = Mesh::default();
    mesh.colored_vertex(rect.left_top(), top);
    mesh.colored_vertex(rect.right_top(), top);
    mesh.colored_vertex(rect.left_bottom(), bottom);
    mesh.colored_vertex(rect.right_bottom(), bottom);
    mesh.add_triangle(0, 1, 2);
    mesh.add_triangle(1, 2, 3);
    Shape::mesh(mesh)
}

/// A small texture holding a gradient (horizontal, or vertical when `vertical`),
/// made once per key. Painted as an image it keeps rounded corners smooth, which a
/// coloured mesh can't.
fn gradient_texture(
    ctx: &egui::Context,
    key: &str,
    stops: &[Color32],
    vertical: bool,
) -> egui::TextureHandle {
    let stops = if stops.is_empty() {
        &[Color32::TRANSPARENT][..]
    } else {
        stops
    };
    let id = egui::Id::new(("gradient", key, vertical, stops));
    if let Some(tex) = ctx.data(|d| d.get_temp::<egui::TextureHandle>(id)) {
        return tex;
    }
    const N: usize = 128;
    let pixels: Vec<Color32> = (0..N)
        .map(|i| {
            let t = i as f32 / (N - 1) as f32 * (stops.len() - 1) as f32;
            let k = (t.floor() as usize).min(stops.len().saturating_sub(2));
            lerp_color(stops[k], stops[(k + 1).min(stops.len() - 1)], t - k as f32)
        })
        .collect();
    let size = if vertical { [1, N] } else { [N, 1] };
    let image = egui::ColorImage { size, pixels };
    let tex = ctx.load_texture(
        format!("gradient-{key}"),
        image,
        egui::TextureOptions::LINEAR,
    );
    ctx.data_mut(|d| d.insert_temp(id, tex.clone()));
    tex
}

/// Paints a vertical fade, clear at the top and `color` at the bottom, with the
/// given corners rounded.
pub fn fade_up(ui: &Ui, rect: Rect, rounding: Rounding, color: Color32) {
    let tex = gradient_texture(
        ui.ctx(),
        "fade",
        &[Color32::TRANSPARENT, Color32::WHITE],
        true,
    );
    egui::Image::new(egui::load::SizedTexture::new(tex.id(), rect.size()))
        .rounding(rounding)
        .tint(color)
        .paint_at(ui, rect);
}

/// Lays out single-line text truncated with an ellipsis to `max_w`.
pub fn galley(
    ui: &Ui,
    text: &str,
    font: FontId,
    color: Color32,
    max_w: f32,
) -> std::sync::Arc<egui::Galley> {
    let mut job = egui::text::LayoutJob::simple_singleline(text.to_owned(), font, color);
    job.wrap = egui::text::TextWrapping::truncate_at_width(max_w);
    ui.fonts(|f| f.layout_job(job))
}

/// Blend of two colours (premultiplied, so it works for translucent ones too).
pub fn lerp_color(a: Color32, b: Color32, t: f32) -> Color32 {
    let t = t.clamp(0.0, 1.0);
    let l = |x: u8, y: u8| (x as f32 + (y as f32 - x as f32) * t).round() as u8;
    Color32::from_rgba_premultiplied(
        l(a.r(), b.r()),
        l(a.g(), b.g()),
        l(a.b(), b.b()),
        l(a.a(), b.a()),
    )
}

/// Section caption: small and faint.
pub fn caption(ui: &mut Ui, text: &str) {
    ui.label(RichText::new(text).font(bold_font(12.0)).color(TEXT_FAINT));
}

/// A status dot with a soft halo.
pub fn dot(p: &egui::Painter, center: Pos2, color: Color32) {
    p.circle_filled(center, 7.0, color.gamma_multiply(0.16));
    p.circle_filled(center, 3.5, color);
}

mod controls;
mod icons;
mod inputs;

pub use controls::*;
pub use icons::*;
pub use inputs::*;
