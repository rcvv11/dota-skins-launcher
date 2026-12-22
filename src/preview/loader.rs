use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use eframe::egui;

use crate::preview_fx::{self, FxScene, PreviewFxItem};
use crate::s2model::{self, NativePart};

use super::Subject;
pub(super) struct ModelData {
    pub(super) parts: Vec<NativePart>,
    pub(super) textures: s2model::TexturePool,
    pub(super) center: [f32; 3],
    pub(super) half: [f32; 3],
    pub(super) radius: f32,
    pub(super) triangles: usize,
    pub(super) fx: FxScene,
    pub(super) animator: s2model::NativeAnimator,
    pub(super) rig: preview_fx::ModelRig,
    pub(super) wardrobe: Option<crate::s2wardrobe::WardrobePreset>,
}

pub(super) enum Load {
    Working(&'static str),
    Ready(Box<ModelData>),
    Failed(String),
}

/// Loads all models, materials, textures, idle pose, and ambient particle FX
/// natively from `pak01_dir.vpk` on a background worker thread.
fn load(
    pak: &Path,
    models: &[String],
    fx_items: &[PreviewFxItem],
    hero: bool,
    hero_hint: Option<(&str, bool)>,
    step: &dyn Fn(&'static str),
) -> Result<ModelData, String> {
    let game_dir = pak
        .parent()
        .ok_or_else(|| "missing game directory".to_string())?;
    let gd = if fx_items.is_empty() && hero_hint.is_none() {
        None
    } else {
        Some(crate::gamedata::load(game_dir)?)
    };
    let assets = prepare_assets(models, fx_items, gd.as_deref().map(|d| &d.index));
    let models = assets.models.as_slice();
    let mut fx_items = assets.items.clone();
    let mut wardrobe = hero_hint.and_then(|(name, persona)| {
        let npc = gd.as_deref()?.npcs.get(&crate::schema::norm(name))?;
        match crate::s2wardrobe::load(pak, npc, persona, models) {
            Ok(preset) => Some(preset),
            Err(error) => {
                eprintln!("Wardrobe preset: {error}");
                None
            }
        }
    });
    let activity = wardrobe.as_ref().map(|p| p.animation_activity.as_str());
    let target_activity = activity.unwrap_or("ACT_DOTA_LOADOUT");
    let mut active_modifiers: Vec<String> = assets
        .activity_modifiers
        .iter()
        .filter(|(asset, _)| {
            asset.as_deref().is_none_or(|a| {
                a.eq_ignore_ascii_case("ALL") || a.eq_ignore_ascii_case(target_activity)
            })
        })
        .map(|(_, modifier)| modifier.clone())
        .collect();
    if let Some(gd) = gd.as_deref() {
        for it in &fx_items {
            for &kid in &it.kinetics {
                if let Some(kgem) = gd.kinetic_gems.iter().find(|k| k.id == kid) {
                    for km in kgem.modifiers.iter().filter(|m| m.kind == "activity") {
                        let asset_ok = km.asset.is_empty()
                            || km.asset.eq_ignore_ascii_case("ALL")
                            || km.asset.eq_ignore_ascii_case(target_activity);
                        let m = km.modifier.trim();
                        if asset_ok
                            && !m.is_empty()
                            && !active_modifiers.iter().any(|x| x.eq_ignore_ascii_case(m))
                        {
                            active_modifiers.push(m.to_string());
                        }
                    }
                }
            }
        }
    }
    let mut scene = s2model::load_native_scene(
        pak,
        models,
        &assets.styles,
        hero,
        activity,
        &active_modifiers,
        step,
    )?;
    // Include the hero's default ambient_effects and weapon effects whenever those
    // slots have no custom item equipped, retaining any cross-item particle swaps & hero gem.
    if hero {
        if let Some((table, npc, persona)) = gd.as_deref().and_then(|d| {
            let (name, persona) = hero_hint?;
            Some((&d.index, d.npcs.get(&crate::schema::norm(name))?, persona))
        }) {
            let hero_gem = fx_items.iter().find_map(|i| i.gem.clone());
            let cloaked_only = scene.parts.iter().all(|p| p.mat.fully_cloaked);
            let default_slots: &[&str] = if !persona {
                &["ambient_effects", "weapon"]
            } else if cloaked_only {
                &["ambient_effects"]
            } else {
                &[]
            };
            for &slot in default_slots {
                let slot_defs = table.slot_defs(npc, slot);
                if !fx_items
                    .iter()
                    .any(|i| i.index.is_some_and(|id| slot_defs.contains(&id)))
                {
                    if let Some(index) = table.default_def(npc, slot) {
                        let def_model = table.player_model(&crate::visuals::ItemRef {
                            index: Some(index),
                            ..Default::default()
                        });
                        fx_items.push(PreviewFxItem {
                            name: String::new(),
                            slot: slot.to_string(),
                            index: Some(index),
                            style: 0,
                            model: def_model,
                            gem: hero_gem.clone(),
                            kinetics: Vec::new(),
                            ethereal: None,
                        });
                    }
                }
            }
        }
    }
    if let Some(preset) = &mut wardrobe {
        if let Some(model) = &assets.portrait_model {
            preset.background_model = Some(model.clone());
        }
        if let Some(map) = &assets.portrait_map {
            preset.background_map = Some(map.clone());
        }
        scene.set_entity_scale(preset.entity_scale);
        scene.set_hero_rotation(preset.hero_angles_s2);
    }
    // Apply active prismatic gem tint to `F_COLOR_WARP` hero materials.
    if let Some(gd) = gd.as_deref() {
        if let Some(gem_name) = fx_items.iter().find_map(|i| i.gem.as_deref()) {
            if let Some(gc) = gd
                .gem_palette
                .iter()
                .find(|c| c.name.eq_ignore_ascii_case(gem_name.trim()))
            {
                let rgb = [
                    gc.rgb[0] as f32 / 255.0,
                    gc.rgb[1] as f32 / 255.0,
                    gc.rgb[2] as f32 / 255.0,
                ];
                let mut tinted_textures: HashMap<usize, usize> = HashMap::new();
                for part in &mut scene.parts {
                    if part.mat.color_warp {
                        part.mat.rim_color = rgb;
                        part.mat.spec_color = rgb;
                        for (name, val) in &mut part.mat.shader_vectors {
                            if *name == "u_detail_tint" {
                                *val = rgb;
                            }
                        }
                        if let Some(orig_idx) = part.color_tex {
                            let tinted_idx =
                                *tinted_textures.entry(orig_idx).or_insert_with(|| {
                                    let mut image = scene.textures.textures[orig_idx].image.clone();
                                    for px in image.1.as_chunks_mut::<4>().0 {
                                        let r = px[0] as f32 / 255.0;
                                        let g = px[1] as f32 / 255.0;
                                        let b = px[2] as f32 / 255.0;
                                        let mx = r.max(g).max(b);
                                        let mn = r.min(g).min(b);
                                        let w = ((mx - mn) * 2.2).clamp(0.0, 1.0);
                                        if w > 0.01 {
                                            px[0] = ((r * (1.0 - w) + mx * rgb[0] * w)
                                                .clamp(0.0, 1.0)
                                                * 255.0)
                                                as u8;
                                            px[1] = ((g * (1.0 - w) + mx * rgb[1] * w)
                                                .clamp(0.0, 1.0)
                                                * 255.0)
                                                as u8;
                                            px[2] = ((b * (1.0 - w) + mx * rgb[2] * w)
                                                .clamp(0.0, 1.0)
                                                * 255.0)
                                                as u8;
                                        }
                                    }
                                    scene
                                        .textures
                                        .push_unique_texture(s2model::TextureKind::Srgb, image)
                                });
                            part.color_tex = Some(tinted_idx);
                        }
                    }
                }
                if !tinted_textures.is_empty() {
                    scene.textures.compact_unused(&mut scene.parts);
                }
            }
        }
    }
    // Draw opaque geometry first, translucent/additive overlays second.
    scene
        .parts
        .sort_by_key(|p| i32::from(p.mat.translucent || p.mat.additive));

    let mut data = finish(scene.parts, scene.textures, scene.min, scene.max)?;
    let mut fx_models = models.to_vec();
    if let Some(preset) = &wardrobe {
        if let Some(model) = &preset.background_model {
            let styles = HashMap::from([(model_key(model), assets.portrait_skin)]);
            if let Ok(mut pedestal) = s2model::load_native_scene(
                pak,
                std::slice::from_ref(model),
                &styles,
                false,
                None,
                &[],
                step,
            ) {
                let key = model_key(model);
                scene
                    .rig
                    .item_bones
                    .insert(key.clone(), pedestal.rig.hero_bones);
                scene
                    .rig
                    .item_skin_mats
                    .insert(key.clone(), pedestal.rig.hero_skin_mats);
                scene.rig.item_points.insert(key, pedestal.rig.hero_points);
                fx_models.push(model.clone());
                data.textures
                    .merge_from(pedestal.textures, &mut pedestal.parts);
                for mut part in pedestal.parts {
                    // This is a separate world entity, never bone-merged into the hero.
                    part.skin = None;
                    data.parts.push(part);
                }
            }
        }
    }
    scene.rig.center = data.center;
    scene.rig.radius = data.radius;

    if !fx_items.is_empty() {
        let hero_npc = hero_hint.and_then(|(name, _)| {
            gd.as_deref()
                .and_then(|d| d.npcs.get(&crate::schema::norm(name)).map(String::as_str))
        });
        let effects = match gd.as_deref() {
            Some(d) => preview_fx::resolve_effects(d, &fx_items, hero_npc),
            None => Vec::new(),
        };
        if !effects.is_empty() {
            for mp in preview_fx::resolve_model_particles(pak, &fx_models, &effects) {
                let (mut parts, pool) = scene.animator.build_particle_model(
                    pak,
                    &s2model::ParticleModelSpec {
                        model_path: &mp.model,
                        bone_name: &mp.bone_name,
                        attach_pos_s2: mp.attach_pos_s2,
                        attach_rot_s2: mp.attach_rot_s2,
                        euler_s2: mp.euler_s2,
                        scale: mp.scale,
                        color: mp.color,
                    },
                );
                data.textures.merge_from(pool, &mut parts);
                data.parts.extend(parts);
            }
            data.fx = preview_fx::load_scene(pak, &fx_models, &effects, &scene.rig, step);
        }
    }
    data.animator = scene.animator;
    if let Some(preset) = &wardrobe {
        data.animator
            .set_playback(preset.animation_rate, preset.animation_cycle);
    }
    data.rig = scene.rig;
    data.wardrobe = wardrobe;
    data.parts
        .sort_by_key(|p| i32::from(p.mat.translucent || p.mat.additive));
    data.triangles = data.parts.iter().map(|p| p.indices.len() / 3).sum();
    Ok(data)
}

struct PreviewAssets {
    models: Vec<String>,
    items: Vec<PreviewFxItem>,
    /// Actual model material groups; these need not equal cosmetic style IDs.
    styles: HashMap<String, u32>,
    portrait_model: Option<String>,
    portrait_map: Option<String>,
    portrait_skin: u32,
    /// Cosmetic `activity` modifiers from `items_game.txt`: `(optional asset/activity filter, modifier)`.
    activity_modifiers: Vec<(Option<String>, String)>,
}

use crate::s2res::norm_res as model_key;

/// Keep geometry, material styles and particle attachment keys on the same
/// actual model path, including a style's separate model and arcana refits.
fn prepare_assets(
    models: &[String],
    items: &[PreviewFxItem],
    table: Option<&crate::visuals::Table>,
) -> PreviewAssets {
    let material_groups: Vec<_> = items
        .iter()
        .map(|item| {
            let iref = crate::visuals::ItemRef {
                name: item.name.clone(),
                index: item.index,
                style: item.style,
            };
            table
                .and_then(|table| table.visual_skin(&iref))
                .or_else(|| (item.style != 0).then_some(item.style))
        })
        .collect();
    let mut swaps = HashMap::new();
    let mut owners = Vec::new();
    let mut portrait_model = None;
    let mut portrait_map = None;
    let mut portrait_skin = 0;
    let mut activity_modifiers = Vec::new();
    if let Some(table) = table {
        for (item, &material_group) in items.iter().zip(&material_groups) {
            let iref = crate::visuals::ItemRef {
                name: item.name.clone(),
                index: item.index,
                style: item.style,
            };
            let base = crate::visuals::ItemRef {
                style: 0,
                ..iref.clone()
            };
            let base_mods = table.modifiers(&base).unwrap_or_default();
            for m in table.modifiers(&iref).unwrap_or_default() {
                if m.kind == "portrait_background_model" {
                    portrait_model = m
                        .modifier
                        .as_deref()
                        .or(m.asset.as_deref())
                        .filter(|p| p.ends_with(".vmdl"))
                        .map(model_key);
                    portrait_skin = m.skin.unwrap_or(0);
                } else if m.kind == "portrait_background_map" {
                    portrait_map = m
                        .modifier
                        .as_deref()
                        .or(m.asset.as_deref())
                        .filter(|p| p.ends_with(".vmap"))
                        .map(model_key);
                } else if m.kind == "activity" {
                    if let Some(modifier) = m
                        .modifier
                        .as_deref()
                        .map(str::trim)
                        .filter(|s| !s.is_empty())
                    {
                        let asset = m
                            .asset
                            .as_deref()
                            .map(str::trim)
                            .filter(|s| !s.is_empty())
                            .map(str::to_string);
                        let entry = (asset, modifier.to_string());
                        if !activity_modifiers.contains(&entry) {
                            activity_modifiers.push(entry);
                        }
                    }
                }
                if !matches!(
                    m.kind.as_str(),
                    "model" | "hero_model_change" | "entity_model" | "entity_clientside_model"
                ) {
                    continue;
                }
                let Some(to) = m.modifier.as_deref().filter(|p| p.ends_with(".vmdl")) else {
                    continue;
                };
                if let Some(group) = material_group {
                    owners.push((model_key(to), group));
                }
                if let Some(from) = m.asset.as_deref().filter(|p| p.ends_with(".vmdl")) {
                    swaps.insert(model_key(from), model_key(to));
                }
                if let Some(old) = base_mods
                    .iter()
                    .find(|old| old.kind == m.kind && old.asset == m.asset)
                    .and_then(|old| old.modifier.as_deref())
                {
                    if old != to {
                        swaps.insert(model_key(old), model_key(to));
                    }
                }
            }
            if let (Some(from), Some(to)) = (&item.model, table.style_model(&iref)) {
                swaps.insert(model_key(from), model_key(&to));
            }
        }
    }
    let resolve = |path: &str| {
        let mut path = model_key(path);
        let mut seen = std::collections::HashSet::new();
        while seen.insert(path.clone()) {
            let Some(to) = swaps.get(&path) else { break };
            path = to.clone();
        }
        path
    };
    let mut styles = HashMap::new();
    let mut items = items.to_vec();
    for (item, &material_group) in items.iter_mut().zip(&material_groups) {
        if let Some(path) = &item.model {
            let resolved = resolve(path);
            if let Some(group) = material_group {
                styles.insert(resolved.clone(), group);
            }
            item.model = Some(resolved);
        }
    }
    for (path, style) in owners {
        styles.entry(resolve(&path)).or_insert(style);
    }
    PreviewAssets {
        models: models.iter().map(|p| resolve(p)).collect(),
        items,
        styles,
        portrait_model,
        portrait_map,
        portrait_skin,
        activity_modifiers,
    }
}

fn finish(
    parts: Vec<NativePart>,
    textures: s2model::TexturePool,
    min: [f32; 3],
    max: [f32; 3],
) -> Result<ModelData, String> {
    if parts.is_empty() {
        return Err(crate::tr!("в модели нет геометрии", "the model has no geometry").into());
    }
    if (0..3).any(|k| !min[k].is_finite() || !max[k].is_finite() || min[k] > max[k]) {
        return Err(crate::tr!("некорректные границы модели", "invalid model bounds").into());
    }
    let center = [
        (min[0] + max[0]) / 2.0,
        (min[1] + max[1]) / 2.0,
        (min[2] + max[2]) / 2.0,
    ];
    let half = [
        (max[0] - min[0]) / 2.0,
        (max[1] - min[1]) / 2.0,
        (max[2] - min[2]) / 2.0,
    ];
    let radius = (half[0] * half[0] + half[1] * half[1] + half[2] * half[2])
        .sqrt()
        .max(1e-4);
    if !radius.is_finite() || !center.iter().all(|v| v.is_finite()) {
        return Err(crate::tr!("некорректные границы модели", "invalid model bounds").into());
    }
    let triangles = parts.iter().map(|p| p.indices.len() / 3).sum();
    Ok(ModelData {
        parts,
        textures,
        center,
        half,
        radius,
        triangles,
        fx: FxScene::default(),
        animator: s2model::NativeAnimator::default(),
        rig: preview_fx::ModelRig::default(),
        wardrobe: None,
    })
}

pub(super) fn spawn_load(
    ctx: &egui::Context,
    pak: PathBuf,
    models: Vec<String>,
    fx_items: Vec<PreviewFxItem>,
    subject: Subject,
) -> Arc<Mutex<Load>> {
    let state = Arc::new(Mutex::new(Load::Working(crate::tr!(
        "Чтение моделей из игры…",
        "Reading models from the game…"
    ))));
    let worker_state = Arc::downgrade(&state);
    let ctx = ctx.clone();
    let spawn = std::thread::Builder::new()
        .name("model-preview".into())
        .spawn(move || {
            // Superseded pages/presets drop their state. Skip their queued
            // work before touching the VPK instead of delaying the current hero.
            static QUEUE: Mutex<()> = Mutex::new(());
            let _queue = QUEUE
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            if worker_state.strong_count() == 0 {
                return;
            }
            let step = |msg: &'static str| {
                if let Some(state) = worker_state.upgrade() {
                    if let Ok(mut s) = state.lock() {
                        *s = Load::Working(msg);
                    }
                    ctx.request_repaint();
                }
            };
            let hint = match &subject {
                Subject::Hero { hero, persona, .. } => Some((hero.as_str(), *persona)),
                Subject::Item => None,
            };
            let result = load(&pak, &models, &fx_items, hint.is_some(), hint, &step);
            if let Some(state) = worker_state.upgrade() {
                if let Ok(mut s) = state.lock() {
                    *s = match result {
                        Ok(m) => Load::Ready(Box::new(m)),
                        Err(e) => Load::Failed(e),
                    };
                }
                ctx.request_repaint();
            }
        });
    if let Err(e) = spawn {
        if let Ok(mut s) = state.lock() {
            *s = Load::Failed(format!("thread: {e}"));
        }
    }
    state
}
