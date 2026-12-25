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
mod emblem;
mod extract;
#[cfg(test)]
mod file_tests;
mod fxlife;
mod gamedata;
mod gamelang;
mod gems;
mod gencatalog;
mod glow;
mod gsi;
#[macro_use]
mod i18n;
mod icons;
mod inject;
mod job;
mod kv3;
mod lang_pak;
mod manual_map;
mod math;
mod mount;
mod owned;
mod patch_watch;
mod picks;
mod preview;
mod preview_fx;
mod profile_ops;
mod quick_equip;
mod s2model;
mod s2patch;
mod s2res;
mod s2wardrobe;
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
mod update_impact;
mod vdf;
mod visuals;
mod vpk;
mod win;

use eframe::egui;

pub const WINDOW_TITLE: &str = concat!("Dota Skins Launcher ", env!("CARGO_PKG_VERSION"));

fn main() -> eframe::Result<()> {
    let default_hook = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        use std::io::Write;
        let path = std::env::var_os("DSL_CRASH_LOG")
            .map(std::path::PathBuf::from)
            .unwrap_or_else(|| config::app_dir().join("crash.log"));
        if let Some(parent) = path.parent() {
            let _ = std::fs::create_dir_all(parent);
        }
        if let Ok(mut file) = std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(path)
        {
            let _ = writeln!(
                file,
                "{info}\n{}",
                std::backtrace::Backtrace::force_capture()
            );
        }
        default_hook(info);
    }));
    let mut cli_args = std::env::args().skip(1);
    if cli_args.next().as_deref() == Some("--gencatalog") {
        if let Err(e) = gencatalog::run_cli(cli_args) {
            eprintln!("error: {e}");
            std::process::exit(1);
        }
        return Ok(());
    }
    if std::env::args().any(|a| a == "--companion") {
        // the old companion's autostart: the companion is gone
        return Ok(());
    }

    if update::run_install_helper() {
        return Ok(());
    }

    // Focus an existing instance before popping a UAC prompt.
    if win::activate_existing_instance(WINDOW_TITLE) {
        return Ok(());
    }

    // changer.dll is injected into dota2.exe: the launcher runs as administrator from the start
    // (a debug build runs with the rights it was started with: for working on the UI)
    if !cfg!(debug_assertions) && !win::is_elevated() && win::relaunch_elevated() {
        return Ok(());
    }
    // UAC prompt declined: run without the rights (injection may fail)

    // one launcher at a time (checked in the process that stays: the one that asked
    // for the rights has exited already)
    if !win::single_instance(WINDOW_TITLE) {
        return Ok(());
    }

    config::migrate_legacy_app_dir();
    let initial_config = config::load_config();
    i18n::set(&initial_config.language);
    config::cleanup_legacy_logs();

    if let Err(err) = update::cleanup_old_files() {
        rfd::MessageDialog::new()
            .set_title(WINDOW_TITLE)
            .set_level(rfd::MessageLevel::Error)
            .set_description(&err)
            .show();
        return Ok(());
    }
    let recovery = mount::recover_startup(&initial_config);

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
        "Dota Skins Launcher",
        options,
        Box::new(move |cc| {
            Ok(Box::new(app::LauncherApp::new(
                cc,
                initial_config,
                recovery,
            )))
        }),
    )
}

/// The launcher icon for the window title and taskbar (res/icon.png).
fn window_icon() -> egui::IconData {
    let img = image::load_from_memory(theme::APP_ICON_PNG)
        .map(|i| i.into_rgba8())
        .unwrap_or_default();
    let (width, height) = img.dimensions();
    egui::IconData {
        rgba: img.into_raw(),
        width,
        height,
    }
}
