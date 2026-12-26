//! Background "apply (and restart)" job shared by the launcher and the companion.

use std::sync::mpsc::{self, Receiver};
use std::time::Duration;

use eframe::egui;

use crate::{apply, dota, gsi, vpk};

mod effects;
mod file_patches;
mod files;
mod layout;
mod memory;
mod plan;
use effects::{
    apply_emblem, apply_item_effects, apply_kinetic_gems, filter_invalid_swaps, populate_hero_map,
};
use file_patches::FilePatchPlan;
use files::run_file_mode;
pub(crate) use layout::schema_layout;
use layout::SchemaLayout;
use memory::{apply_memory_extras, finish_memory_mode};
pub use plan::Plan;

pub enum Msg {
    Step(String),
    Done(Result<String, String>, JobEffects),
}

#[derive(Default)]
pub struct JobEffects {
    pub launched: bool,
    /// True whenever this job intended to launch or restart Dota 2 (computed on the worker
    /// against live `dota::is_running()`, eliminating UI-thread TOCTOU mismatches).
    pub launch_attempted: bool,
    /// Non-Ready Steam update/integrity state if that was the exact reason launch was blocked.
    pub blocked_update: Option<dota::SteamUpdateState>,
    /// True when the error message tells the user to open Steam (e.g. missing gameinfo*.gi).
    pub suggest_open_steam: bool,
    /// Only a completed mount/unmount changes the UI's view of this installation.
    pub mount: Option<(String, std::path::PathBuf)>,
    pub warnings: Vec<String>,
}

impl JobEffects {
    pub fn should_hide(&self, enabled: bool, success: bool) -> bool {
        enabled && success && self.launched && self.warnings.is_empty()
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Restart {
    No,
    IfSafe,
    ConfirmedUnknown,
}

impl Restart {
    fn allowed(self, state: &gsi::GameState) -> bool {
        self != Self::No
            && (state.safe_to_close()
                || self == Self::ConfirmedUnknown && *state == gsi::GameState::Unknown)
    }
}

// Applies, UI changes and startup maintenance all edit the same game files.
static GAME_FILES: std::sync::Mutex<()> = std::sync::Mutex::new(());

pub(crate) fn lock_game_files() -> std::sync::MutexGuard<'static, ()> {
    GAME_FILES.lock().unwrap_or_else(|e| e.into_inner())
}

pub(crate) fn try_game_files() -> Result<std::sync::MutexGuard<'static, ()>, String> {
    match GAME_FILES.try_lock() {
        Ok(guard) => Ok(guard),
        Err(std::sync::TryLockError::Poisoned(e)) => Ok(e.into_inner()),
        Err(std::sync::TryLockError::WouldBlock) => Err(crate::tr!(
            "Файлы игры обновляются. Дождитесь завершения операции.",
            "Game files are being updated. Wait for the operation to finish."
        )
        .into()),
    }
}

pub fn spawn(build: impl FnOnce() -> Plan + Send + 'static, ctx: egui::Context) -> Receiver<Msg> {
    let (tx, rx) = mpsc::channel();
    std::thread::Builder::new()
        .name("apply-job".into())
        .spawn(move || {
            let send = |m: Msg| {
                let _ = tx.send(m);
                ctx.request_repaint();
            };
            let plan = build();
            let mut effects = JobEffects::default();
            let result = run(
                &plan,
                &|s: &str| send(Msg::Step(s.to_string())),
                &mut effects,
            );
            send(Msg::Done(result, effects));
        })
        .ok();
    rx
}

pub fn run_sync(plan: &Plan, step: &dyn Fn(&str)) -> Result<String, String> {
    run(plan, step, &mut JobEffects::default())
}

type DeferredSchema = (std::sync::Arc<crate::gamedata::GameData>, SchemaLayout);

struct JobBuild {
    skipped: Vec<crate::extract::Skip>,
    mem_errors: Vec<crate::extract::Skip>,
    install: apply::Install,
    reqs: Vec<crate::extract::Req>,
    glow_lines: Vec<String>,
    file_glows: Vec<crate::visuals::Glow>,
    file_patches: FilePatchPlan,
    empty_slots: usize,
    weather: Option<u32>,
    river: Option<u32>,
    no_combine: bool,
    deferred_schema: Option<DeferredSchema>,
    hero_of: std::collections::HashMap<String, Vec<String>>,
}

impl JobBuild {
    fn from_plan(plan: &Plan) -> Self {
        Self {
            skipped: plan.unsupported.clone(),
            mem_errors: Vec::new(),
            install: plan.install.clone(),
            // Item models first: the first override of a file wins.
            reqs: plan.overrides.clone(),
            glow_lines: Vec::new(),
            file_glows: Vec::new(),
            file_patches: FilePatchPlan::default(),
            empty_slots: 0,
            weather: None,
            river: None,
            no_combine: false,
            deferred_schema: None,
            hero_of: std::collections::HashMap::new(),
        }
    }
}

fn run(plan: &Plan, step: &dyn Fn(&str), effects: &mut JobEffects) -> Result<String, String> {
    let _apply_guard = GAME_FILES.lock().unwrap_or_else(|e| e.into_inner());
    let was_running = dota::is_running();
    let will_launch = (plan.memory_swap && (!was_running || plan.restart != Restart::No))
        || (!plan.memory_swap && plan.restart != Restart::No && was_running);
    effects.launch_attempted = will_launch;
    if will_launch {
        let state = dota::steam_update_state(&plan.dota_exe);
        if let Err(e) = dota::check_installation(&plan.dota_exe) {
            if state != dota::SteamUpdateState::Ready {
                effects.blocked_update = Some(state);
            }
            effects.suggest_open_steam = true;
            return Err(e);
        }
    } else if !plan.memory_swap || !was_running {
        // Offline file build or non-running check: ensure files aren't actively updating/damaged,
        // while allowing live memory-mode swaps while Dota is already running.
        dota::check_installation_files(&plan.dota_exe)?;
    }

    let mut build = JobBuild::from_plan(plan);
    // memory mode: always, the item table with the stand-ins is mounted from
    // Dota's start whatever the preset
    let needs_table = !plan.general.is_empty()
        || !plan.hero_items.is_empty()
        || !plan.schema_picks.is_empty()
        || !plan.ability_effects.is_empty()
        || !plan.kinetic_gems.is_empty()
        || !plan.ethereal_gems.is_empty()
        || plan.emblem.is_some()
        || plan.memory_swap;
    let game_dir = if needs_table || !build.reqs.is_empty() {
        Some(vpk::game_dir_from_exe(&plan.dota_exe).ok_or(crate::tr!(
            "не найдена папка game/dota для извлечения файлов игры",
            "game/dota folder not found for extracting game files"
        ))?)
    } else {
        None
    };
    if let (true, Some(game_dir)) = (needs_table, &game_dir) {
        // parsed once per game version (gamedata.rs)
        let data_arc = crate::gamedata::load(game_dir)?;
        let data = data_arc.as_ref();
        if plan.memory_swap {
            crate::quick_equip::write_catalog(data, game_dir)?;
            build
                .glow_lines
                .extend(crate::quick_equip::loadout_lines(data, &plan.hero_items));
        }
        populate_hero_map(plan, &data.npcs, &mut build.hero_of);
        apply_kinetic_gems(plan, data, &mut build);
        if !plan.general.is_empty()
            || !plan.hero_items.is_empty()
            || !plan.ability_effects.is_empty()
        {
            apply_item_effects(plan, data, game_dir, step, &mut build);
        }
        if plan.memory_swap {
            apply_memory_extras(plan, &data_arc, game_dir, was_running, &mut build);
        } else {
            build.file_patches = file_patches::build_file_patch_plan(plan, data, &mut build);
        }
        // Weather and river vials: no file to swap, the game turns them on via convars.
        build.weather = plan.general.iter().find_map(|g| data.index.weather_type(g));
        build.river = plan.general.iter().find_map(|g| data.index.river_type(g));
        build.no_combine = plan
            .hero_items
            .iter()
            .any(|h| data.index.skips_model_combine(&h.item));
        apply_emblem(plan, &data.index, game_dir, step, &mut build);
    }

    filter_invalid_swaps(plan, game_dir.as_deref(), &mut build);
    if plan.memory_swap {
        return finish_memory_mode(plan, was_running, step, build, effects);
    }
    run_file_mode(plan, game_dir.as_deref(), was_running, step, build, effects)
}

fn prepare_dota_for_apply(
    plan: &Plan,
    was_running: bool,
    step: &dyn Fn(&str),
    effects: &mut JobEffects,
) -> Result<(), String> {
    // A long extraction can outlive a change of match or process. Re-check
    // both just before closing the game, while still holding GAME_FILES.
    if effects.launch_attempted {
        let state = dota::steam_update_state(&plan.dota_exe);
        if let Err(e) = dota::check_installation(&plan.dota_exe) {
            if state != dota::SteamUpdateState::Ready {
                effects.blocked_update = Some(state);
            }
            effects.suggest_open_steam = true;
            return Err(e);
        }
    } else if !plan.memory_swap || !was_running {
        dota::check_installation_files(&plan.dota_exe)?;
    }
    if dota::is_running() != was_running {
        return Err(crate::tr!(
            "Состояние Dota изменилось. Повторите применение.",
            "Dota changed state. Apply again."
        )
        .into());
    }
    if plan.restart != Restart::No && was_running {
        step(crate::tr!(
            "Проверяю, что вы не в матче…",
            "Checking that you are not in a match…"
        ));
        let state = gsi::query();
        if !plan.restart.allowed(&state) {
            return Err(crate::trf!(
                "Перезапуск отменён ({}). Проверьте состояние игры и повторите.",
                "Restart cancelled ({}). Check the game state and try again.",
                state.label()
            ));
        }
        step(crate::tr!("Закрываю Dota 2…", "Closing Dota 2…"));
        dota::close_gracefully(Duration::from_secs(45))?;
    } else if was_running {
        // Applying under a running game may hit locked files; say so clearly.
        step(crate::tr!(
            "Dota запущена, применяю без перезапуска…",
            "Dota is running, applying without a restart…"
        ));
    }

    Ok(())
}

/// " – not applied: A, B" (in the UI language) or `None` when nothing was skipped.
fn skipped_note(skipped: &[crate::extract::Skip]) -> Option<String> {
    const SHOWN: usize = 4;
    let mut names: Vec<&str> = skipped.iter().map(|s| s.name.as_str()).collect();
    names.sort();
    names.dedup();
    if names.is_empty() {
        return None;
    }
    let mut note = crate::trf!(
        " – не применились: {}",
        " – not applied: {}",
        names[..names.len().min(SHOWN)].join(", ")
    );
    if names.len() > SHOWN {
        note.push_str(&crate::trf!(
            " и ещё {}",
            " and {} more",
            names.len() - SHOWN
        ));
    }
    Some(note)
}

#[cfg(test)]
mod restart_tests {
    use super::{gsi::GameState, Restart};

    #[test]
    fn file_apply_without_launch_keeps_the_window_visible() {
        let mut effects = super::JobEffects::default();
        assert!(!effects.should_hide(true, true));
        effects.launched = true;
        assert!(effects.should_hide(true, true));
        assert!(!effects.should_hide(false, true));
        effects.warnings.push("test".to_string());
        assert!(!effects.should_hide(true, true));
    }

    #[test]
    fn permission_is_checked_again_after_waiting_for_game_files() {
        assert!(Restart::IfSafe.allowed(&GameState::Menu));
        assert!(!Restart::IfSafe.allowed(&GameState::Unknown));
        assert!(Restart::ConfirmedUnknown.allowed(&GameState::Unknown));
        assert!(!Restart::ConfirmedUnknown.allowed(&GameState::InMatch("playing".into())));
        assert!(!Restart::No.allowed(&GameState::PostGame));
    }
}
