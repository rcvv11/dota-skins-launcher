#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod ability_fx;
mod app;
mod apply;
mod attach;
mod autoexec;
mod bundles;
mod card;
mod catalog;
mod config;
mod dota;
mod downloads;
mod emblem;
mod extract;
mod gamedata;
mod fxlife;
mod gems;
mod glow;
mod gsi;
#[macro_use]
mod i18n;
mod icons;
mod inject;
mod job;
mod mount;
mod owned;
mod picks;
mod quick_equip;
mod preview;
mod schema;
mod schema_mount;
mod sets;
mod skins;
mod slot_icons;
mod styles;
mod taunts;
mod theme;
mod tray;
mod update;
mod visuals;
mod vpk;
mod win;

use eframe::egui;

pub const WINDOW_TITLE: &str = concat!("Dota Skins Launcher ", env!("CARGO_PKG_VERSION"));

fn main() -> eframe::Result<()> {
    if std::env::args().any(|a| a == "--companion") {
        // the old companion's autostart: the companion is gone
        return Ok(());
    }

    // changer.dll is injected into dota2.exe: the launcher runs as administrator from the start
    // (a debug build runs with the rights it was started with: for working on the UI)
    if !cfg!(debug_assertions) && !win::is_elevated() {
        if win::relaunch_elevated() {
            return Ok(());
        }
        // UAC prompt declined: run without the rights (injection may fail)
    }

    // one launcher at a time (checked in the process that stays: the one that asked
    // for the rights has exited already)
    if !win::single_instance(WINDOW_TITLE) {
        return Ok(());
    }

    i18n::set(&config::load_config().language);

    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_inner_size([1240.0, 780.0])
            .with_min_inner_size([900.0, 560.0])
            .with_title(WINDOW_TITLE)
            .with_icon(window_icon()),
        // the 3D preview needs a depth buffer
        depth_buffer: 24,
        ..Default::default()
    };

    eframe::run_native(
        "dota-skins-launcher",
        options,
        Box::new(|cc| Ok(Box::new(app::LauncherApp::new(cc)))),
    )
}

/// The launcher icon for the window title and taskbar (res/icon.png).
fn window_icon() -> egui::IconData {
    let img = image::load_from_memory(include_bytes!("../res/icon.png"))
        .map(|i| i.into_rgba8())
        .unwrap_or_default();
    let (width, height) = img.dimensions();
    egui::IconData { rgba: img.into_raw(), width, height }
}
