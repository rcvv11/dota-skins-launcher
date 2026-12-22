use super::*;

// ---------------------------------------------------------------- icons

/// Icons: Segoe Fluent Icons glyphs, with a plain character where the system's
/// icon fonts don't have one.
#[derive(Clone, Copy, PartialEq)]
pub enum Icon {
    Heroes,
    Catalog,
    Settings,
    Search,
    Play,
    Reload,
    Save,
    Folder,
    Download,
    Add,
    Delete,
    Star,
    StarFill,
    Check,
    Back,
    Close,
    ChevronDown,
    Cube,
    Warning,
    Revert,
    Palette,
    Copy,
    Paste,
    Upload,
    Bolt,
    Info,
    Edit,
}

impl Icon {
    pub(super) const ALL: [Icon; 27] = [
        Icon::Heroes,
        Icon::Catalog,
        Icon::Settings,
        Icon::Search,
        Icon::Play,
        Icon::Reload,
        Icon::Save,
        Icon::Folder,
        Icon::Download,
        Icon::Add,
        Icon::Delete,
        Icon::Star,
        Icon::StarFill,
        Icon::Check,
        Icon::Back,
        Icon::Close,
        Icon::ChevronDown,
        Icon::Cube,
        Icon::Warning,
        Icon::Revert,
        Icon::Palette,
        Icon::Copy,
        Icon::Paste,
        Icon::Upload,
        Icon::Bolt,
        Icon::Info,
        Icon::Edit,
    ];

    /// The icon font's glyph, and the stand-in from egui's own fonts.
    pub(super) fn glyph(self) -> (char, &'static str) {
        match self {
            Icon::Heroes => ('\u{E77B}', "👤"),
            Icon::Catalog => ('\u{E8A9}', "▦"),
            Icon::Settings => ('\u{E713}', "⚙"),
            Icon::Search => ('\u{E721}', "🔍"),
            Icon::Play => ('\u{E768}', "▶"),
            Icon::Reload => ('\u{E72C}', "⟳"),
            Icon::Save => ('\u{E74E}', "💾"),
            Icon::Folder => ('\u{E8B7}', "📁"),
            Icon::Download => ('\u{E896}', "⬇"),
            Icon::Add => ('\u{E710}', "+"),
            Icon::Delete => ('\u{E74D}', "🗑"),
            Icon::Star => ('\u{E734}', "☆"),
            Icon::StarFill => ('\u{E735}', "★"),
            Icon::Check => ('\u{E73E}', "✔"),
            Icon::Back => ('\u{E72B}', "←"),
            Icon::Close => ('\u{E711}', "✕"),
            Icon::ChevronDown => ('\u{E70D}', "⏷"),
            Icon::Cube => ('\u{F158}', "◈"),
            Icon::Warning => ('\u{E7BA}', "⚠"),
            Icon::Revert => ('\u{E7A7}', "↺"),
            Icon::Palette => ('\u{E790}', "◆"),
            Icon::Copy => ('\u{E8C8}', "⧉"),
            Icon::Paste => ('\u{E77F}', "📋"),
            Icon::Upload => ('\u{E898}', "⬆"),
            Icon::Bolt => ('\u{E945}', "⚡"),
            Icon::Info => ('\u{E946}', "ⓘ"),
            Icon::Edit => ('\u{E70F}', "✎"),
        }
    }
}

/// Paints an icon centred on `center`, `size` points tall.
pub fn paint_icon(p: &egui::Painter, center: Pos2, icon: Icon, size: f32, color: Color32) {
    let (glyph, stand_in) = icon.glyph();
    if GLYPHS.get().is_some_and(|g| g.contains(&glyph)) {
        p.text(
            center,
            egui::Align2::CENTER_CENTER,
            glyph,
            FontId::new(size, fluent()),
            color,
        );
    } else {
        p.text(
            center,
            egui::Align2::CENTER_CENTER,
            stand_in,
            icon_font(size),
            color,
        );
    }
}
