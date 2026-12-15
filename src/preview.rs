//! 3D item preview.
//!
//! Reads compiled Source 2 `.vmdl_c` models, `.vmat_c` materials, `.vtex_c`
//! textures, `ANIM` idle stances, and `.vpcf_c` ambient particle effects
//! directly from Dota 2's `pak01_dir.vpk` (read-only, zero external CLI
//! processes or temporary disk caches) and renders them with a Dota 2
//! `hero.vfx`-style HDR OpenGL shader inside an egui window.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::Instant;

use eframe::egui::{self, Color32, Pos2, Rect, Rounding, Sense, Stroke};
use eframe::glow::{self, HasContext};

use crate::preview_fx::{self, BlendMode, FxBatch, FxLight, FxScene, MAX_FX_LIGHTS, PreviewFxItem};
use crate::s2model::{self, HeroMaterialParams, NativePart};
use crate::s2res;
use crate::theme::{self, bold_font};

/// Camera distance for a model normalised to radius 1 with a 35° field of view:
/// 1 / sin(17.5°) ≈ 3.33, plus a margin.
const DEFAULT_DISTANCE: f32 = 3.7;

// ---------------------------------------------------------------- CPU side

struct ModelData {
    parts: Vec<NativePart>,
    center: [f32; 3],
    half: [f32; 3],
    radius: f32,
    triangles: usize,
    fx: FxScene,
    animator: s2model::NativeAnimator,
    rig: preview_fx::ModelRig,
    wardrobe: Option<crate::s2wardrobe::WardrobePreset>,
}

enum Load {
    Working(&'static str),
    Ready(ModelData),
    Failed(String),
}

/// Loads all models, materials, textures, idle pose, and ambient particle FX
/// natively from `pak01_dir.vpk` on a background worker thread.
fn load(
    pak: &Path,
    models: &[String],
    fx_items: &[PreviewFxItem],
    hero: bool,
    hero_hint: Option<(&str,bool)>,
    step: &dyn Fn(&'static str),
) -> Result<ModelData, String> {
    let game_dir = pak.parent().ok_or_else(|| "missing game directory".to_string())?;
    let gd = if fx_items.is_empty() && hero_hint.is_none() { None } else { Some(crate::gamedata::load(game_dir)?) };
    let assets = prepare_assets(models, fx_items, gd.as_deref().map(|d| &d.index));
    let models = assets.models.as_slice();
    let mut fx_items = assets.items.clone();
    let mut wardrobe = hero_hint.and_then(|(name,persona)| {
        let npc = gd.as_deref()?.npcs.get(&crate::schema::norm(name))?;
        match crate::s2wardrobe::load(pak,npc,persona,models) {
            Ok(preset) => Some(preset),
            Err(error) => { eprintln!("Wardrobe preset: {error}"); None }
        }
    });
    let activity = wardrobe.as_ref().map(|p| p.animation_activity.as_str());
    let target_activity = activity.unwrap_or("ACT_DOTA_LOADOUT");
    let mut active_modifiers: Vec<String> = assets.activity_modifiers.iter()
        .filter(|(asset, _)| {
            asset.as_deref().is_none_or(|a| a.eq_ignore_ascii_case("ALL") || a.eq_ignore_ascii_case(target_activity))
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
                        if asset_ok && !m.is_empty() && !active_modifiers.iter().any(|x| x.eq_ignore_ascii_case(m)) {
                            active_modifiers.push(m.to_string());
                        }
                    }
                }
            }
        }
    }
    let mut scene = s2model::load_native_scene(pak, models, &assets.styles, hero, activity, &active_modifiers, step)?;
    // Include the hero's default ambient_effects (e.g. Io's body, Terrorblade's feet flames)
    // and default weapon effects (e.g. Terrorblade's default glowing blades) whenever those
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
                if !fx_items.iter().any(|i| i.index.is_some_and(|id| slot_defs.contains(&id))) {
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
        if let Some(model)=&assets.portrait_model { preset.background_model=Some(model.clone()); }
        if let Some(map)=&assets.portrait_map { preset.background_map=Some(map.clone()); }
        scene.set_entity_scale(preset.entity_scale);
        scene.set_hero_rotation(preset.hero_angles_s2);
    }
    // Apply active prismatic gem tint to `F_COLOR_WARP` hero materials.
    if let Some(gd) = gd.as_deref() {
        if let Some(gem_name) = fx_items.iter().find_map(|i| i.gem.as_deref()) {
            if let Some(gc) = gd.gem_palette.iter().find(|c| c.name.eq_ignore_ascii_case(gem_name.trim())) {
                let rgb = [gc.rgb[0] as f32 / 255.0, gc.rgb[1] as f32 / 255.0, gc.rgb[2] as f32 / 255.0];
                for part in &mut scene.parts {
                    if part.mat.color_warp {
                        part.mat.rim_color = rgb;
                        part.mat.spec_color = rgb;
                        for (name, val) in &mut part.mat.shader_vectors {
                            if *name == "u_detail_tint" {
                                *val = rgb;
                            }
                        }
                        if let Some((_, rgba)) = &mut part.color_tex {
                            for px in rgba.chunks_exact_mut(4) {
                                let r = px[0] as f32 / 255.0;
                                let g = px[1] as f32 / 255.0;
                                let b = px[2] as f32 / 255.0;
                                let mx = r.max(g).max(b);
                                let mn = r.min(g).min(b);
                                let w = ((mx - mn) * 2.2).clamp(0.0, 1.0);
                                if w > 0.01 {
                                    px[0] = ((r * (1.0 - w) + mx * rgb[0] * w).clamp(0.0, 1.0) * 255.0) as u8;
                                    px[1] = ((g * (1.0 - w) + mx * rgb[1] * w).clamp(0.0, 1.0) * 255.0) as u8;
                                    px[2] = ((b * (1.0 - w) + mx * rgb[2] * w).clamp(0.0, 1.0) * 255.0) as u8;
                                }
                            }
                        }
                    }
                }
            }
        }
    }
    // Draw opaque geometry first, translucent/additive overlays second.
    scene.parts.sort_by_key(|p| i32::from(p.mat.translucent || p.mat.additive));

    let mut data = finish(scene.parts, scene.min, scene.max)?;
    let mut fx_models = models.to_vec();
    if let Some(preset) = &wardrobe {
        if let Some(model) = &preset.background_model {
            let styles = HashMap::from([(model_key(model), assets.portrait_skin)]);
            if let Ok(pedestal) = s2model::load_native_scene(pak,&[model.clone()],&styles,false,None,&[],step) {
                let key = model_key(model);
                scene.rig.item_bones.insert(key.clone(),pedestal.rig.hero_bones);
                scene.rig.item_skin_mats.insert(key.clone(),pedestal.rig.hero_skin_mats);
                scene.rig.item_points.insert(key,pedestal.rig.hero_points);
                fx_models.push(model.clone());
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
                let parts = scene.animator.build_particle_model(
                    pak,
                    &mp.model,
                    &mp.bone_name,
                    mp.attach_pos_s2,
                    mp.attach_rot_s2,
                    mp.euler_s2,
                    mp.scale,
                    mp.color,
                );
                data.parts.extend(parts);
            }
            data.fx = preview_fx::load_scene(pak, &fx_models, &effects, &scene.rig, step);
        }
    }
    data.animator = scene.animator;
    if let Some(preset) = &wardrobe { data.animator.set_playback(preset.animation_rate,preset.animation_cycle); }
    data.rig = scene.rig;
    data.wardrobe = wardrobe;
    data.parts.sort_by_key(|p| i32::from(p.mat.translucent || p.mat.additive));
    data.triangles = data.parts.iter().map(|p| p.indices.len()/3).sum();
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

fn model_key(path: &str) -> String {
    path.trim().replace('\\', "/").trim_start_matches('/').trim_end_matches("_c").to_ascii_lowercase()
}

/// Keep geometry, material styles and particle attachment keys on the same
/// actual model path, including a style's separate model and arcana refits.
fn prepare_assets(models: &[String], items: &[PreviewFxItem], table: Option<&crate::visuals::Table>) -> PreviewAssets {
    let material_groups: Vec<_>=items.iter().map(|item| {
        let iref=crate::visuals::ItemRef {name:item.name.clone(),index:item.index,style:item.style};
        table.and_then(|table|table.visual_skin(&iref))
            .or_else(|| (item.style!=0).then_some(item.style))
    }).collect();
    let mut swaps = HashMap::new();
    let mut owners = Vec::new();
    let mut portrait_model=None;
    let mut portrait_map=None;
    let mut portrait_skin=0;
    let mut activity_modifiers = Vec::new();
    if let Some(table) = table {
        for (item,&material_group) in items.iter().zip(&material_groups) {
            let iref = crate::visuals::ItemRef { name: item.name.clone(), index: item.index, style: item.style };
            let base = crate::visuals::ItemRef { style: 0, ..iref.clone() };
            let base_mods = table.modifiers(&base).unwrap_or_default();
            for m in table.modifiers(&iref).unwrap_or_default() {
                if m.kind=="portrait_background_model" {
                    portrait_model=m.modifier.as_deref().or(m.asset.as_deref()).filter(|p| p.ends_with(".vmdl")).map(model_key);
                    portrait_skin=m.skin.unwrap_or(0);
                } else if m.kind=="portrait_background_map" {
                    portrait_map=m.modifier.as_deref().or(m.asset.as_deref()).filter(|p| p.ends_with(".vmap")).map(model_key);
                } else if m.kind == "activity" {
                    if let Some(modifier) = m.modifier.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
                        let asset = m.asset.as_deref().map(str::trim).filter(|s| !s.is_empty()).map(str::to_string);
                        let entry = (asset, modifier.to_string());
                        if !activity_modifiers.contains(&entry) {
                            activity_modifiers.push(entry);
                        }
                    }
                }
                if !matches!(m.kind.as_str(), "model" | "hero_model_change" | "entity_model" | "entity_clientside_model") { continue; }
                let Some(to) = m.modifier.as_deref().filter(|p| p.ends_with(".vmdl")) else { continue };
                if let Some(group) = material_group { owners.push((model_key(to), group)); }
                if let Some(from) = m.asset.as_deref().filter(|p| p.ends_with(".vmdl")) {
                    swaps.insert(model_key(from), model_key(to));
                }
                if let Some(old) = base_mods.iter().find(|old| old.kind == m.kind && old.asset == m.asset).and_then(|old| old.modifier.as_deref()) {
                    if old != to { swaps.insert(model_key(old), model_key(to)); }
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
    for (item,&material_group) in items.iter_mut().zip(&material_groups) {
        if let Some(path) = &item.model {
            let resolved = resolve(path);
            if let Some(group) = material_group { styles.insert(resolved.clone(), group); }
            item.model = Some(resolved);
        }
    }
    for (path, style) in owners { styles.entry(resolve(&path)).or_insert(style); }
    PreviewAssets { models: models.iter().map(|p| resolve(p)).collect(), items, styles, portrait_model, portrait_map, portrait_skin, activity_modifiers }
}

fn finish(parts: Vec<NativePart>, min: [f32; 3], max: [f32; 3]) -> Result<ModelData, String> {
    if parts.is_empty() {
        return Err(crate::tr!("в модели нет геометрии", "the model has no geometry").into());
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
    let triangles = parts.iter().map(|p| p.indices.len() / 3).sum();
    Ok(ModelData {
        parts,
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

// ---------------------------------------------------------------- math (column-major)

type Mat4 = [f32; 16];
const IDENTITY: Mat4 = [
    1.0, 0.0, 0.0, 0.0,
    0.0, 1.0, 0.0, 0.0,
    0.0, 0.0, 1.0, 0.0,
    0.0, 0.0, 0.0, 1.0,
];

fn mul(a: &Mat4, b: &Mat4) -> Mat4 {
    let mut out = [0.0; 16];
    for c in 0..4 {
        for r in 0..4 {
            out[c * 4 + r] = (0..4).map(|k| a[k * 4 + r] * b[c * 4 + k]).sum();
        }
    }
    out
}

fn invert_mat4(m: &Mat4) -> Option<Mat4> {
    let mut inv = [0.0f32; 16];
    inv[0] = m[5]*m[10]*m[15] - m[5]*m[11]*m[14] - m[9]*m[6]*m[15] + m[9]*m[7]*m[14] + m[13]*m[6]*m[11] - m[13]*m[7]*m[10];
    inv[4] = -m[4]*m[10]*m[15] + m[4]*m[11]*m[14] + m[8]*m[6]*m[15] - m[8]*m[7]*m[14] - m[12]*m[6]*m[11] + m[12]*m[7]*m[10];
    inv[8] = m[4]*m[9]*m[15] - m[4]*m[11]*m[13] - m[8]*m[5]*m[15] + m[8]*m[7]*m[13] + m[12]*m[5]*m[11] - m[12]*m[7]*m[9];
    inv[12] = -m[4]*m[9]*m[14] + m[4]*m[10]*m[13] + m[8]*m[5]*m[14] - m[8]*m[6]*m[13] - m[12]*m[5]*m[10] + m[12]*m[6]*m[9];
    inv[1] = -m[1]*m[10]*m[15] + m[1]*m[11]*m[14] + m[9]*m[2]*m[15] - m[9]*m[3]*m[14] - m[13]*m[2]*m[11] + m[13]*m[3]*m[10];
    inv[5] = m[0]*m[10]*m[15] - m[0]*m[11]*m[14] - m[8]*m[2]*m[15] + m[8]*m[3]*m[14] + m[12]*m[2]*m[11] - m[12]*m[3]*m[10];
    inv[9] = -m[0]*m[9]*m[15] + m[0]*m[11]*m[13] + m[8]*m[1]*m[15] - m[8]*m[3]*m[13] - m[12]*m[1]*m[11] + m[12]*m[3]*m[9];
    inv[13] = m[0]*m[9]*m[14] - m[0]*m[10]*m[13] - m[8]*m[1]*m[14] + m[8]*m[2]*m[13] + m[12]*m[1]*m[10] - m[12]*m[2]*m[9];
    inv[2] = m[1]*m[6]*m[15] - m[1]*m[7]*m[14] - m[5]*m[2]*m[15] + m[5]*m[3]*m[14] + m[13]*m[2]*m[7] - m[13]*m[3]*m[6];
    inv[6] = -m[0]*m[6]*m[15] + m[0]*m[7]*m[14] + m[4]*m[2]*m[15] - m[4]*m[3]*m[14] - m[12]*m[2]*m[7] + m[12]*m[3]*m[6];
    inv[10] = m[0]*m[5]*m[15] - m[0]*m[7]*m[13] - m[4]*m[1]*m[15] + m[4]*m[3]*m[13] + m[12]*m[1]*m[7] - m[12]*m[3]*m[5];
    inv[14] = -m[0]*m[5]*m[14] + m[0]*m[6]*m[13] + m[4]*m[1]*m[14] - m[4]*m[2]*m[13] - m[12]*m[1]*m[6] + m[12]*m[2]*m[5];
    inv[3] = -m[1]*m[6]*m[11] + m[1]*m[7]*m[10] + m[5]*m[2]*m[11] - m[5]*m[3]*m[10] - m[9]*m[2]*m[7] + m[9]*m[3]*m[6];
    inv[7] = m[0]*m[6]*m[11] - m[0]*m[7]*m[10] - m[4]*m[2]*m[11] + m[4]*m[3]*m[10] + m[8]*m[2]*m[7] - m[8]*m[3]*m[6];
    inv[11] = -m[0]*m[5]*m[11] + m[0]*m[7]*m[9] + m[4]*m[1]*m[11] - m[4]*m[3]*m[9] - m[8]*m[1]*m[7] + m[8]*m[3]*m[5];
    inv[15] = m[0]*m[5]*m[10] - m[0]*m[6]*m[9] - m[4]*m[1]*m[10] + m[4]*m[2]*m[9] + m[8]*m[1]*m[6] - m[8]*m[2]*m[5];
    let det = m[0]*inv[0] + m[1]*inv[4] + m[2]*inv[8] + m[3]*inv[12];
    if !det.is_finite() || det.abs() < 1e-12 {
        return None;
    }
    let inv_det = 1.0 / det;
    for x in &mut inv {
        *x *= inv_det;
    }
    Some(inv)
}

fn normalize(v: [f32; 3]) -> [f32; 3] {
    let l = (v[0] * v[0] + v[1] * v[1] + v[2] * v[2]).sqrt().max(1e-6);
    [v[0] / l, v[1] / l, v[2] / l]
}

fn srgb_channel_to_linear(c: f32) -> f32 {
    if c<=0.04045 { c/12.92 } else { ((c+0.055)/1.055).powf(2.4) }
}

fn sub(a: [f32; 3], b: [f32; 3]) -> [f32; 3] {
    [a[0] - b[0], a[1] - b[1], a[2] - b[2]]
}

fn wardrobe_distance(half: [f32; 3], direction: [f32; 3], aspect: f32) -> f32 {
    let dot = |a: [f32; 3], b: [f32; 3]| a[0]*b[0]+a[1]*b[1]+a[2]*b[2];
    let right = normalize(cross([-direction[0], -direction[1], -direction[2]], [0.0,1.0,0.0]));
    let up = cross(right, [-direction[0], -direction[1], -direction[2]]);
    let tan = (35.0f32.to_radians()*0.5).tan();
    let mut distance = 0.1f32;
    for x in [-1.0,1.0] { for y in [-1.0,1.0] { for z in [-1.0,1.0] {
        let p = [half[0]*x,half[1]*y,half[2]*z];
        let depth = dot(p,direction);
        distance = distance.max(depth + (dot(p,up).abs()/tan).max(dot(p,right).abs()/(tan*aspect.max(0.1)))*1.12);
    } } }
    distance
}

/// Keep the authored view unless the outfit would be clipped in this preview's
/// viewport. Move along the view axis; do not recenter the hero or change FOV.
fn fit_wardrobe_eye(eye: [f32;3], forward: [f32;3], up: [f32;3], half: [f32;3], vfov: f32, aspect: f32) -> [f32;3] {
    let right = normalize(cross(forward,up));
    let up = cross(right,forward);
    let tan = (vfov*0.5).tan()*0.94;
    let mut retreat = 0.0f32;
    for x in [-1.0,1.0] { for y in [-1.0,1.0] { for z in [-1.0,1.0] {
        let p = sub([half[0]*x,half[1]*y,half[2]*z],eye);
        let depth = dot(p,forward);
        retreat = retreat.max((dot(p,up).abs()/tan).max(dot(p,right).abs()/(tan*aspect.max(0.1)))-depth);
    } } }
    std::array::from_fn(|i| eye[i]-forward[i]*retreat)
}

fn rolled_camera_up(forward: [f32;3], roll: f32) -> [f32;3] {
    let right = normalize(cross(forward,[0.0,1.0,0.0]));
    let up = cross(right,forward);
    let (sin,cos) = roll.sin_cos();
    std::array::from_fn(|i| up[i]*cos+right[i]*sin)
}

fn transform_direction(frame: &Mat4, v: [f32;3]) -> [f32;3] {
    std::array::from_fn(|i|frame[i]*v[0]+frame[4+i]*v[1]+frame[8+i]*v[2])
}

/// Orbit is implemented with a moving camera for particle billboards. Move the
/// portrait light rig through the same rotation so this remains equivalent to
/// turning the hero under the wardrobe's fixed studio lights.
fn orbit_light_frame(from: [f32;3], to: [f32;3], roll: f32, pivot: [f32;3]) -> Mat4 {
    let a=normalize(cross(from,rolled_camera_up(from,roll)));
    let b=cross(a,from);
    let x=normalize(cross(to,rolled_camera_up(to,roll)));
    let y=cross(x,to);
    let mut frame=IDENTITY;
    for c in 0..3 {for r in 0..3 {frame[c*4+r]=x[r]*a[c]+y[r]*b[c]+to[r]*from[c];}}
    let rotated=transform_direction(&frame,pivot);
    for i in 0..3 {frame[12+i]=pivot[i]-rotated[i];}
    frame
}

fn cross(a: [f32; 3], b: [f32; 3]) -> [f32; 3] {
    [
        a[1] * b[2] - a[2] * b[1],
        a[2] * b[0] - a[0] * b[2],
        a[0] * b[1] - a[1] * b[0],
    ]
}

fn dot(a: [f32; 3], b: [f32; 3]) -> f32 {
    a[0] * b[0] + a[1] * b[1] + a[2] * b[2]
}

fn perspective(fovy: f32, aspect: f32, near: f32, far: f32) -> Mat4 {
    let f = 1.0 / (fovy / 2.0).tan();
    let mut m = [0.0; 16];
    m[0] = f / aspect;
    m[5] = f;
    m[10] = (far + near) / (near - far);
    m[11] = -1.0;
    m[14] = 2.0 * far * near / (near - far);
    m
}

fn look_at(eye: [f32; 3], target: [f32; 3], up: [f32; 3]) -> Mat4 {
    let f = normalize(sub(target, eye));
    let s = normalize(cross(f, up));
    let u = cross(s, f);
    [
        s[0], u[0], -f[0], 0.0,
        s[1], u[1], -f[1], 0.0,
        s[2], u[2], -f[2], 0.0,
        -dot(s, eye), -dot(u, eye), dot(f, eye), 1.0,
    ]
}

// ---------------------------------------------------------------- GPU side

struct GpuPart {
    vao: glow::VertexArray,
    vbo: glow::Buffer,
    ebo: glow::Buffer,
    skin: Option<(s2model::SkinPalette, glow::Texture, glow::Buffer)>,
    count: i32,
    texture: glow::Texture,
    owns_texture: bool,
    normal_tex: Option<glow::Texture>,
    masks1_tex: Option<glow::Texture>,
    masks2_tex: Option<glow::Texture>,
    detail_tex: Option<glow::Texture>,
    detail2_tex: Option<glow::Texture>,
    specular_warp_tex: Option<glow::Texture>,
    diffuse_warp_tex: Option<glow::Texture>,
    fresnel_warp_tex: Option<glow::Texture>,
    env_map: Option<glow::Texture>,
    mat: HeroMaterialParams,
}

struct PostFx {
    w: i32,
    h: i32,
    hdr_fbo: glow::Framebuffer,
    hdr_tex: glow::Texture,
    bloom_src_tex: glow::Texture,
    normal_tex: glow::Texture,
    hdr_depth: glow::Renderbuffer,
    post_fbo: glow::Framebuffer,
    post_tex: glow::Texture,
    particle_depth: glow::Texture,
    ssao_fbo: [glow::Framebuffer; 2],
    ssao_tex: [glow::Texture; 2],
    ssao_w: i32,
    ssao_h: i32,
    bloom_fbo: [glow::Framebuffer; 2],
    bloom_tex: [glow::Texture; 2],
    bloom_w: i32,
    bloom_h: i32,
}

struct ShadowMap {
    fbo: glow::Framebuffer,
    depth: glow::Texture,
}

const SHADOW_SIZE: i32 = 1024;

/// Project the authored portrait light in the same normalized world as v_world.
/// The orbit frame must match the directional light used by the visible pass.
fn light_shadow_matrix(light: &crate::s2wardrobe::WardrobeLight, model: &Mat4, orbit: &Mat4) -> Option<Mat4> {
    let scale=dot([model[0],model[1],model[2]],[model[0],model[1],model[2]]).sqrt();
    let unit=0.0254*scale;
    let far=light.distance_s2*unit;
    if !far.is_finite() || far<=0.001 || !light.fov_degrees.is_finite()
        || !(0.0..180.0).contains(&light.fov_degrees) || light.fov_degrees==0.0 { return None; }
    // Portrait shadow near plane is 4.0 Source 2 inches (client.dll 0x181f7d0f0 / 0x18262f340).
    let near=(4.0*unit).min(far*0.25);
    let frame=crate::s2wardrobe::WardrobeCamera {
        position_s2:light.position_s2, angles_s2:light.angles_s2,
        fov_degrees:light.fov_degrees, far_s2:light.distance_s2,
    }.gltf_frame();
    let position=std::array::from_fn(|i| model[i]*frame.eye[0]+model[4+i]*frame.eye[1]+model[8+i]*frame.eye[2]+model[12+i]);
    let rotated=transform_direction(orbit,position);
    let eye=std::array::from_fn(|i|rotated[i]+orbit[12+i]);
    if !eye.iter().all(|v| v.is_finite()) { return None; }
    let forward=transform_direction(orbit,frame.forward);
    let target=std::array::from_fn(|i| eye[i]+forward[i]);
    let up=transform_direction(orbit,frame.up);
    Some(mul(&perspective(light.fov_degrees.to_radians(),1.0,near,far),&look_at(eye,target,up)))
}

struct HeroLocs {
    mvp: Option<glow::UniformLocation>,
    model: Option<glow::UniformLocation>,
    light: Option<glow::UniformLocation>,
    view: Option<glow::UniformLocation>,
    tex: Option<glow::UniformLocation>,
    norm: Option<glow::UniformLocation>,
    masks1: Option<glow::UniformLocation>,
    masks2: Option<glow::UniformLocation>,
    detail: Option<glow::UniformLocation>,
    diffuse_warp: Option<glow::UniformLocation>,
    fresnel_warp: Option<glow::UniformLocation>,
    env_map: Option<glow::UniformLocation>,
    specular_warp: Option<glow::UniformLocation>,
    detail2: Option<glow::UniformLocation>,
    has_shadow: Option<glow::UniformLocation>,
    shadow_map: Option<glow::UniformLocation>,
    shadow_matrix: Option<glow::UniformLocation>,
    time: Option<glow::UniformLocation>,
    hdr: Option<glow::UniformLocation>,
    light_rotation: Option<glow::UniformLocation>,
    s2_unit_scale: Option<glow::UniformLocation>,
    point_light_count: Option<glow::UniformLocation>,
    point_light_pos_rad: Option<glow::UniformLocation>,
    point_light_col_falloff: Option<glow::UniformLocation>,
    sun_color: Option<glow::UniformLocation>,
    ambient_direction: Option<glow::UniformLocation>,
    ambient_directional_color: Option<glow::UniformLocation>,
    ambient_directional_strength: Option<glow::UniformLocation>,
    ambient_top_color: Option<glow::UniformLocation>,
    ambient_bottom_color: Option<glow::UniformLocation>,
    ambient_strength: Option<glow::UniformLocation>,
    cloud_occlusion: Option<glow::UniformLocation>,
    camera_direction: Option<glow::UniformLocation>,
    global_rim_color: Option<glow::UniformLocation>,
    has_skin: Option<glow::UniformLocation>,
    bones: Option<glow::UniformLocation>,
    has_env_map: Option<glow::UniformLocation>,
    has_specular_warp: Option<glow::UniformLocation>,
    has_detail2: Option<glow::UniformLocation>,
    has_norm: Option<glow::UniformLocation>,
    has_masks1: Option<glow::UniformLocation>,
    has_masks2: Option<glow::UniformLocation>,
    has_detail: Option<glow::UniformLocation>,
    alpha_cutoff: Option<glow::UniformLocation>,
    self_illum_blend: Option<glow::UniformLocation>,
    bloom_scale: Option<glow::UniformLocation>,
    bloom_shift: Option<glow::UniformLocation>,
    bloom_color: Option<glow::UniformLocation>,
    spec_scale: Option<glow::UniformLocation>,
    spec_exp: Option<glow::UniformLocation>,
    spec_color: Option<glow::UniformLocation>,
    detail_scale: Option<glow::UniformLocation>,
    detail_scroll: Option<glow::UniformLocation>,
    detail_blend: Option<glow::UniformLocation>,
    detail_blend_to_full: Option<glow::UniformLocation>,
    detail_mode: Option<glow::UniformLocation>,
    metal_blend: Option<glow::UniformLocation>,
    tint_base_blend: Option<glow::UniformLocation>,
    tint_color: Option<glow::UniformLocation>,
    opacity_scale: Option<glow::UniformLocation>,
    shadow_bias: Option<glow::UniformLocation>,
    uv_scale: Option<glow::UniformLocation>,
    uv_offset: Option<glow::UniformLocation>,
    translucent: Option<glow::UniformLocation>,
    ambient_scale: Option<glow::UniformLocation>,
    has_diffuse_warp: Option<glow::UniformLocation>,
    has_fresnel_warp: Option<glow::UniformLocation>,
    extra: HashMap<String, glow::UniformLocation>,
}

impl HeroLocs {
    unsafe fn load(gl: &glow::Context, p: glow::Program) -> Self {
        let u = |name: &str| gl.get_uniform_location(p, name);
        let mut extra = HashMap::new();
        let active = gl.get_active_uniforms(p);
        for i in 0..active {
            if let Some(info) = gl.get_active_uniform(p, i) {
                if let Some(loc) = gl.get_uniform_location(p, &info.name) {
                    extra.insert(info.name, loc);
                }
            }
        }
        Self {
            mvp: u("u_mvp"),
            model: u("u_model"),
            light: u("u_light"),
            view: u("u_view"),
            tex: u("u_tex"),
            norm: u("u_norm"),
            masks1: u("u_masks1"),
            masks2: u("u_masks2"),
            detail: u("u_detail"),
            diffuse_warp: u("u_diffuse_warp"),
            fresnel_warp: u("u_fresnel_warp"),
            env_map: u("u_env_map"),
            specular_warp: u("u_specular_warp"),
            detail2: u("u_detail2"),
            has_shadow: u("u_has_shadow"),
            shadow_map: u("u_shadow_map"),
            shadow_matrix: u("u_shadow_matrix"),
            time: u("u_time"),
            hdr: u("u_hdr"),
            light_rotation: u("u_light_rotation"),
            s2_unit_scale: u("u_s2_unit_scale"),
            point_light_count: u("u_point_light_count"),
            point_light_pos_rad: u("u_point_light_pos_rad[0]"),
            point_light_col_falloff: u("u_point_light_col_falloff[0]"),
            sun_color: u("u_sun_color"),
            ambient_direction: u("u_ambient_direction"),
            ambient_directional_color: u("u_ambient_directional_color"),
            ambient_directional_strength: u("u_ambient_directional_strength"),
            ambient_top_color: u("u_ambient_top_color"),
            ambient_bottom_color: u("u_ambient_bottom_color"),
            ambient_strength: u("u_ambient_strength"),
            cloud_occlusion: u("u_cloud_occlusion"),
            camera_direction: u("u_camera_direction"),
            global_rim_color: u("u_global_rim_color"),
            has_skin: u("u_has_skin"),
            bones: u("u_bones"),
            has_env_map: u("u_has_env_map"),
            has_specular_warp: u("u_has_specular_warp"),
            has_detail2: u("u_has_detail2"),
            has_norm: u("u_has_norm"),
            has_masks1: u("u_has_masks1"),
            has_masks2: u("u_has_masks2"),
            has_detail: u("u_has_detail"),
            alpha_cutoff: u("u_alpha_cutoff"),
            self_illum_blend: u("u_self_illum_blend"),
            bloom_scale: u("u_bloom_scale"),
            bloom_shift: u("u_bloom_shift"),
            bloom_color: u("u_bloom_color"),
            spec_scale: u("u_spec_scale"),
            spec_exp: u("u_spec_exp"),
            spec_color: u("u_spec_color"),
            detail_scale: u("u_detail_scale"),
            detail_scroll: u("u_detail_scroll"),
            detail_blend: u("u_detail_blend"),
            detail_blend_to_full: u("u_detail_blend_to_full"),
            detail_mode: u("u_detail_mode"),
            metal_blend: u("u_metal_blend"),
            tint_base_blend: u("u_tint_base_blend"),
            tint_color: u("u_tint_color"),
            opacity_scale: u("u_opacity_scale"),
            shadow_bias: u("u_shadow_bias"),
            uv_scale: u("u_uv_scale"),
            uv_offset: u("u_uv_offset"),
            translucent: u("u_translucent"),
            ambient_scale: u("u_ambient_scale"),
            has_diffuse_warp: u("u_has_diffuse_warp"),
            has_fresnel_warp: u("u_has_fresnel_warp"),
            extra,
        }
    }
}

struct FxLocs {
    fx_model: Option<glow::UniformLocation>,
    fx_eye: Option<glow::UniformLocation>,
    depth_projection: Option<glow::UniformLocation>,
    scene_depth: Option<glow::UniformLocation>,
    has_scene_depth: Option<glow::UniformLocation>,
    mvp: Option<glow::UniformLocation>,
    tex: Option<glow::UniformLocation>,
    layer_tex: [Option<glow::UniformLocation>; 3],
    hdr: Option<glow::UniformLocation>,
    fx_bloom_gain: Option<glow::UniformLocation>,
    blend_ctrl: Option<glow::UniformLocation>,
    is_mod2x: Option<glow::UniformLocation>,
    rope_tile: Option<glow::UniformLocation>,
    rope_rect: Option<glow::UniformLocation>,
    gradient_count: Option<glow::UniformLocation>,
    gradient_lookup: Option<glow::UniformLocation>,
    gradient_axis: Option<glow::UniformLocation>,
    gradient_pos: Option<glow::UniformLocation>,
    gradient_color: Option<glow::UniformLocation>,
    base_mix: Option<glow::UniformLocation>,
    gradient_mix: Option<glow::UniformLocation>,
    gradient_first: Option<glow::UniformLocation>,
    depth_offset: Option<glow::UniformLocation>,
    feather: Option<glow::UniformLocation>,
    layer_count: Option<glow::UniformLocation>,
    layer_uv: [Option<glow::UniformLocation>; 3],
    layer_rotation: [Option<glow::UniformLocation>; 3],
    layer_mix: [Option<glow::UniformLocation>; 3],
    layer_order: [Option<glow::UniformLocation>; 3],
    layer_blend: [Option<glow::UniformLocation>; 3],
    layer_zoom: [Option<glow::UniformLocation>; 3],
    base_enabled: Option<glow::UniformLocation>,
    gradient_order: Option<glow::UniformLocation>,
}

impl FxLocs {
    unsafe fn load(gl: &glow::Context, p: glow::Program) -> Self {
        let u = |name: &str| gl.get_uniform_location(p, name);
        Self {
            fx_model: u("u_fx_model"),
            fx_eye: u("u_fx_eye"),
            depth_projection: u("u_depth_projection"),
            scene_depth: u("u_scene_depth"),
            has_scene_depth: u("u_has_scene_depth"),
            mvp: u("u_mvp"),
            tex: u("u_tex"),
            layer_tex: [u("u_layer_tex0"), u("u_layer_tex1"), u("u_layer_tex2")],
            hdr: u("u_hdr"),
            fx_bloom_gain: u("u_fx_bloom_gain"),
            blend_ctrl: u("u_blend_ctrl"),
            is_mod2x: u("u_is_mod2x"),
            rope_tile: u("u_rope_tile"),
            rope_rect: u("u_rope_rect"),
            gradient_count: u("u_gradient_count"),
            gradient_lookup: u("u_gradient_lookup"),
            gradient_axis: u("u_gradient_axis"),
            gradient_pos: u("u_gradient_pos[0]"),
            gradient_color: u("u_gradient_color[0]"),
            base_mix: u("u_base_mix"),
            gradient_mix: u("u_gradient_mix"),
            gradient_first: u("u_gradient_first"),
            depth_offset: u("u_depth_offset"),
            feather: u("u_feather"),
            layer_count: u("u_layer_count"),
            layer_uv: [u("u_layer_uv[0]"), u("u_layer_uv[1]"), u("u_layer_uv[2]")],
            layer_rotation: [u("u_layer_rotation[0]"), u("u_layer_rotation[1]"), u("u_layer_rotation[2]")],
            layer_mix: [u("u_layer_mix[0]"), u("u_layer_mix[1]"), u("u_layer_mix[2]")],
            layer_order: [u("u_layer_order[0]"), u("u_layer_order[1]"), u("u_layer_order[2]")],
            layer_blend: [u("u_layer_blend[0]"), u("u_layer_blend[1]"), u("u_layer_blend[2]")],
            layer_zoom: [u("u_layer_zoom[0]"), u("u_layer_zoom[1]"), u("u_layer_zoom[2]")],
            base_enabled: u("u_base_enabled"),
            gradient_order: u("u_gradient_order"),
        }
    }
}

struct ShadowLocs {
    mvp: Option<glow::UniformLocation>,
    tex: Option<glow::UniformLocation>,
    bones: Option<glow::UniformLocation>,
    has_skin: Option<glow::UniformLocation>,
    alpha_cutoff: Option<glow::UniformLocation>,
    uv_scale: Option<glow::UniformLocation>,
    uv_offset: Option<glow::UniformLocation>,
}

struct SsaoLocs {
    vp: Option<glow::UniformLocation>,
    inv_vp: Option<glow::UniformLocation>,
    depth_projection: Option<glow::UniformLocation>,
    s2_unit_scale: Option<glow::UniformLocation>,
    depth: Option<glow::UniformLocation>,
    normal: Option<glow::UniformLocation>,
    ssao: Option<glow::UniformLocation>,
    pass: Option<glow::UniformLocation>,
    texel: Option<glow::UniformLocation>,
}

struct BloomLocs {
    tex: Option<glow::UniformLocation>,
    pass: Option<glow::UniformLocation>,
    texel: Option<glow::UniformLocation>,
}

struct CompositeLocs {
    scene: Option<glow::UniformLocation>,
    bloom: Option<glow::UniformLocation>,
    ssao: Option<glow::UniformLocation>,
    normal: Option<glow::UniformLocation>,
    has_ssao: Option<glow::UniformLocation>,
}

struct GpuLocs {
    hero: HeroLocs,
    fx: FxLocs,
    shadow: ShadowLocs,
    ssao: SsaoLocs,
    bloom: BloomLocs,
    composite: CompositeLocs,
    present_post: Option<glow::UniformLocation>,
}

/// RAII cleanup guard that destroys any OpenGL objects created during initialization if an error occurs.
struct GlCleanup<'a> {
    gl: &'a glow::Context,
    programs: Vec<glow::Program>,
    shaders: Vec<glow::Shader>,
    vaos: Vec<glow::VertexArray>,
    buffers: Vec<glow::Buffer>,
    textures: Vec<glow::Texture>,
    fbos: Vec<glow::Framebuffer>,
    rbos: Vec<glow::Renderbuffer>,
    samplers: Vec<glow::Sampler>,
    committed: bool,
}

impl<'a> GlCleanup<'a> {
    fn new(gl: &'a glow::Context) -> Self {
        Self {
            gl,
            programs: Vec::new(),
            shaders: Vec::new(),
            vaos: Vec::new(),
            buffers: Vec::new(),
            textures: Vec::new(),
            fbos: Vec::new(),
            rbos: Vec::new(),
            samplers: Vec::new(),
            committed: false,
        }
    }
    fn program(&mut self, p: glow::Program) -> glow::Program { self.programs.push(p); p }
    fn shader(&mut self, s: glow::Shader) -> glow::Shader { self.shaders.push(s); s }
    fn vao(&mut self, v: glow::VertexArray) -> glow::VertexArray { self.vaos.push(v); v }
    fn buffer(&mut self, b: glow::Buffer) -> glow::Buffer { self.buffers.push(b); b }
    fn texture(&mut self, t: glow::Texture) -> glow::Texture { self.textures.push(t); t }
    fn fbo(&mut self, f: glow::Framebuffer) -> glow::Framebuffer { self.fbos.push(f); f }
    fn rbo(&mut self, r: glow::Renderbuffer) -> glow::Renderbuffer { self.rbos.push(r); r }
    fn sampler(&mut self, s: glow::Sampler) -> glow::Sampler { self.samplers.push(s); s }
    fn commit(mut self) { self.committed = true; }
}

impl Drop for GlCleanup<'_> {
    fn drop(&mut self) {
        if self.committed {
            return;
        }
        unsafe {
            self.gl.bind_framebuffer(glow::FRAMEBUFFER, None);
            self.gl.bind_renderbuffer(glow::RENDERBUFFER, None);
            self.gl.bind_vertex_array(None);
            for &s in &self.samplers { self.gl.delete_sampler(s); }
            for &f in &self.fbos { self.gl.delete_framebuffer(f); }
            for &r in &self.rbos { self.gl.delete_renderbuffer(r); }
            for &t in &self.textures { self.gl.delete_texture(t); }
            for &b in &self.buffers { self.gl.delete_buffer(b); }
            for &v in &self.vaos { self.gl.delete_vertex_array(v); }
            for &s in &self.shaders { self.gl.delete_shader(s); }
            for &p in &self.programs { self.gl.delete_program(p); }
        }
    }
}

struct Gpu {
    wardrobe: Option<crate::s2wardrobe::WardrobePreset>,
    light_frame: Mat4,
    program: glow::Program,
    shadow_program: glow::Program,
    shadow: Option<ShadowMap>,
    white: glow::Texture,
    black: glow::Texture,
    parts: Vec<GpuPart>,
    fx_program: glow::Program,
    fx_vao: glow::VertexArray,
    fx_repeat_sampler: glow::Sampler,
    fx_vbo: glow::Buffer,
    fx_ebo: glow::Buffer,
    fx_textures: Vec<glow::Texture>,
    bg_program: glow::Program,
    ssao_program: glow::Program,
    bloom_program: glow::Program,
    composite_program: glow::Program,
    present_program: glow::Program,
    empty_vao: glow::VertexArray,
    locs: GpuLocs,
    post: Option<PostFx>,
    post_failed: bool,
    destroyed: bool,
}

const QUAD_VS: &str = r#"#version 330 core
out vec2 v_uv;
void main() {
    vec2 p = vec2((gl_VertexID & 1) * 4 - 1, (gl_VertexID & 2) * 2 - 1);
    v_uv = p * 0.5 + 0.5;
    gl_Position = vec4(p, 0.0, 1.0);
}
"#;

const BG_FS: &str = r#"#version 330 core
in vec2 v_uv;
layout(location = 0) out vec4 o_color;
layout(location = 1) out vec4 o_bloom;
layout(location = 2) out vec4 o_normal;
void main() {
    vec3 top = vec3(0.007, 0.010, 0.019);
    vec3 bot = vec3(0.002, 0.003, 0.006);
    vec3 bg = mix(bot, top, smoothstep(0.0, 1.0, v_uv.y));
    vec2 d = (v_uv - vec2(0.5, 0.52)) * vec2(1.15, 1.0);
    float glow = exp(-dot(d, d) * 3.8);
    bg += vec3(0.014, 0.022, 0.044) * glow;
    float vig = 1.0 - smoothstep(0.45, 1.15, length(v_uv - 0.5) * 1.35);
    o_color = vec4(bg * (0.65 + 0.35 * vig), 1.0);
    o_bloom = vec4(0.0);
    o_normal = vec4(0.0);
}
"#;

// Native Dota 2 half-resolution 16-sample hemisphere SSAO + 5-tap separable bilateral blur
// (reconstructed from shaders/vfx/ssao_pc_50_ps.vcs: dota_ssao-2.asm & dota_ssao-3.asm,
// scheduled at half resolution per client.dll 0x18263f980).
const SSAO_FS: &str = r#"#version 330 core
in vec2 v_uv;
uniform sampler2D u_depth;
uniform sampler2D u_normal;
uniform sampler2D u_ssao;
uniform mat4 u_vp;
uniform mat4 u_inv_vp;
uniform vec2 u_depth_projection;
uniform float u_s2_unit_scale = 0.0254;
uniform vec2 u_texel;
uniform int u_pass;
out vec4 o_color;

float linear_depth(float d) {
    float denom = d * 2.0 - 1.0 + u_depth_projection.x;
    return (abs(denom) > 1e-6) ? (u_depth_projection.y / denom) : 1000.0;
}

vec3 world_pos_from_depth(vec2 uv, float d) {
    vec4 clip = vec4(uv * 2.0 - 1.0, d * 2.0 - 1.0, 1.0);
    vec4 w = u_inv_vp * clip;
    return w.xyz / max(abs(w.w), 1e-6) * sign(w.w);
}

void main() {
    if (u_pass == 0) {
        vec4 n_sample = texture(u_normal, v_uv);
        float d = texture(u_depth, v_uv).r;
        if (n_sample.a < 0.5 || d >= 0.99999) {
            o_color = vec4(0.0, 1000.0, 0.0, 1.0);
            return;
        }
        vec3 n = n_sample.xyz * 2.0 - 1.0;
        float nl2 = dot(n, n);
        n = (nl2 > 1e-6) ? n * inversesqrt(nl2) : vec3(0.0, 1.0, 0.0);
        float center_z = linear_depth(d);
        vec3 p = world_pos_from_depth(v_uv, d);

        // Exact 16 hemisphere offsets from ssao_pc_50_ps (dota_ssao-2.asm).
        const vec3 kernel[16] = vec3[16](
            vec3( 0.615195,  0.099185,  0.468574), vec3(-0.246664,  0.495551,  0.636662),
            vec3(-0.302699,  0.197356,  0.928992), vec3( 0.329761, -0.243882,  0.453554),
            vec3( 0.228839,  0.289674,  0.133150), vec3(-0.221339, -0.148409,  0.131756),
            vec3(-0.457569, -0.666197,  0.229464), vec3(-0.073882,  0.055014, -0.009701),
            vec3(-0.038274, -0.039986,  0.009818), vec3( 0.745164,  0.323719, -0.429083),
            vec3(-0.015386,  0.267425, -0.066036), vec3(-0.096176, -0.522937, -0.250845),
            vec3( 0.489685, -0.464403, -0.149240), vec3(-0.131151,  0.139137, -0.700880),
            vec3(-0.362332, -0.100502, -0.306237), vec3( 0.293372, -0.170633, -0.661786)
        );
        // 4x4 tiled unit random reflection vectors (matches ssao_pc_50_ps t1 pattern).
        const vec3 rand_lut[16] = vec3[16](
            vec3( 0.577350,  0.577350,  0.577350), vec3(-0.707107,  0.500000,  0.500000),
            vec3( 0.267261, -0.801784,  0.534522), vec3(-0.408248, -0.408248,  0.816497),
            vec3( 0.872872, -0.218218, -0.436436), vec3(-0.333333,  0.666667, -0.666667),
            vec3( 0.666667,  0.333333, -0.666667), vec3(-0.801784, -0.534522, -0.267261),
            vec3( 0.196116,  0.980581,  0.000000), vec3(-0.624695,  0.156174,  0.765252),
            vec3( 0.447214, -0.447214,  0.774597), vec3(-0.141421, -0.989949,  0.000000),
            vec3( 0.755929,  0.377964,  0.534522), vec3(-0.534522,  0.801784, -0.267261),
            vec3( 0.301511, -0.301511, -0.904534), vec3(-0.928477,  0.000000, -0.371391)
        );
        ivec2 px = ivec2(gl_FragCoord.xy) & 3;
        vec3 rv = rand_lut[px.y * 4 + px.x];

        // Portrait-scale sample radius (16 Source 2 inches) & normal bias (0.6 in).
        float radius = 16.0 * u_s2_unit_scale;
        float bias = 0.6 * u_s2_unit_scale;
        float inv_range = 1.0 / max(radius * 1.5, 1e-5);
        float min_diff = 0.0015 * radius;
        float occ = 0.0;
        for (int i = 0; i < 16; ++i) {
            vec3 v = reflect(kernel[i], rv);
            if (dot(v, n) < 0.0) {
                v = reflect(v, n);
            }
            vec3 sp = p + n * bias + v * radius;
            vec4 sc = u_vp * vec4(sp, 1.0);
            if (sc.w <= 1e-5) continue;
            vec2 suv = (sc.xy / sc.w) * 0.5 + 0.5;
            if (any(lessThan(suv, vec2(0.0))) || any(greaterThan(suv, vec2(1.0)))) continue;
            float sd = texture(u_depth, suv).r;
            if (sd >= 0.99999) continue;
            float occ_z = linear_depth(sd);
            float diff = sc.w - occ_z - min_diff;
            if (diff > 0.0) {
                occ += clamp(1.0 - diff * inv_range, 0.0, 1.0) * 0.0625;
            }
        }
        o_color = vec4(clamp(occ, 0.0, 1.0), center_z, 1.0, 1.0);
        return;
    }

    // Exact 5-tap separable bilateral depth + normal blur from ssao_pc_50_ps (dota_ssao-3.asm).
    vec4 center = texture(u_ssao, v_uv);
    if (center.b < 0.5) {
        o_color = vec4(0.0, center.g, 0.0, 1.0);
        return;
    }
    vec3 nc = texture(u_normal, v_uv).xyz * 2.0 - 1.0;
    float ncl2 = dot(nc, nc);
    nc = (ncl2 > 1e-6) ? nc * inversesqrt(ncl2) : vec3(0.0, 1.0, 0.0);
    vec2 dir = (u_pass == 1) ? vec2(u_texel.x, 0.0) : vec2(0.0, u_texel.y);
    float sum_ao = center.r;
    float sum_w = 1.0;
    for (int i = -2; i <= 2; ++i) {
        if (i == 0) continue;
        vec2 uv = clamp(v_uv + dir * float(i), vec2(0.0), vec2(1.0));
        vec4 tap = texture(u_ssao, uv);
        if (tap.b < 0.5) continue;
        float wz = 1.0 - clamp(abs(tap.g - center.g) / max(tap.g * 0.035, 1e-4), 0.0, 1.0);
        vec3 nt = texture(u_normal, uv).xyz * 2.0 - 1.0;
        float ntl2 = dot(nt, nt);
        nt = (ntl2 > 1e-6) ? nt * inversesqrt(ntl2) : nc;
        float wn = clamp((dot(nt, nc) - 0.7) * 3.333333, 0.0, 1.0);
        float w = wz * wn;
        sum_ao += tap.r * w;
        sum_w += w;
    }
    o_color = vec4(clamp(sum_ao / max(sum_w, 1e-5), 0.0, 1.0), center.g, 1.0, 1.0);
}
"#;

const BLOOM_FS: &str = r#"#version 330 core
in vec2 v_uv;
uniform sampler2D u_tex;
uniform int u_pass;
uniform vec2 u_texel;
out vec4 o_color;
vec3 finite_color(vec3 c) {
    return vec3((isnan(c.x)||isinf(c.x))?0.0:c.x,
                (isnan(c.y)||isinf(c.y))?0.0:c.y,
                (isnan(c.z)||isinf(c.z))?0.0:c.z);
}
void main() {
    if (u_pass == 0) {
        // Exact 13-tap diamond downsample from bloom_dota_pc_50_ps (bloom-sid2-d0.asm):
        // center * 1.0, axial +-1 * 0.75, diagonal +-1 and axial +-2 * 0.50, total * 0.125.
        vec2 t = u_texel;
        vec3 s = max(finite_color(texture(u_tex, v_uv).rgb), vec3(0.0));
        s += (max(finite_color(texture(u_tex, v_uv + vec2(-t.x, 0.0)).rgb), vec3(0.0))
            + max(finite_color(texture(u_tex, v_uv + vec2( t.x, 0.0)).rgb), vec3(0.0))
            + max(finite_color(texture(u_tex, v_uv + vec2(0.0, -t.y)).rgb), vec3(0.0))
            + max(finite_color(texture(u_tex, v_uv + vec2(0.0,  t.y)).rgb), vec3(0.0))) * 0.75;
        s += (max(finite_color(texture(u_tex, v_uv + vec2(-t.x, -t.y)).rgb), vec3(0.0))
            + max(finite_color(texture(u_tex, v_uv + vec2( t.x, -t.y)).rgb), vec3(0.0))
            + max(finite_color(texture(u_tex, v_uv + vec2(-t.x,  t.y)).rgb), vec3(0.0))
            + max(finite_color(texture(u_tex, v_uv + vec2( t.x,  t.y)).rgb), vec3(0.0))
            + max(finite_color(texture(u_tex, v_uv + vec2(-2.0 * t.x, 0.0)).rgb), vec3(0.0))
            + max(finite_color(texture(u_tex, v_uv + vec2( 2.0 * t.x, 0.0)).rgb), vec3(0.0))
            + max(finite_color(texture(u_tex, v_uv + vec2(0.0, -2.0 * t.y)).rgb), vec3(0.0))
            + max(finite_color(texture(u_tex, v_uv + vec2(0.0,  2.0 * t.y)).rgb), vec3(0.0))) * 0.50;
        o_color = vec4(s * 0.125, 1.0);
        return;
    }
    // Exact 5-tap bilinear separable Gaussian 2 kernel (blur_pc_50_ps/blur-sid2-d0.asm).
    vec2 dir = (u_pass == 1) ? vec2(u_texel.x, 0.0) : vec2(0.0, u_texel.y);
    vec3 sum = max(finite_color(texture(u_tex, v_uv).rgb), vec3(0.0)) * 0.319224;
    sum += (max(finite_color(texture(u_tex, v_uv + dir * 1.276878).rgb), vec3(0.0))
          + max(finite_color(texture(u_tex, v_uv - dir * 1.276878).rgb), vec3(0.0))) * 0.320561;
    sum += (max(finite_color(texture(u_tex, v_uv + dir * 3.096215).rgb), vec3(0.0))
          + max(finite_color(texture(u_tex, v_uv - dir * 3.096215).rgb), vec3(0.0))) * 0.019827;
    o_color = vec4(sum, 1.0);
}
"#;

const COMPOSITE_FS: &str = r#"#version 330 core
in vec2 v_uv;
uniform sampler2D u_scene;
uniform sampler2D u_bloom;
uniform sampler2D u_ssao;
uniform sampler2D u_normal;
uniform int u_has_ssao = 0;
out vec4 o_color;
vec3 finite_color(vec3 c) {
    return vec3((isnan(c.x)||isinf(c.x))?0.0:c.x,
                (isnan(c.y)||isinf(c.y))?0.0:c.y,
                (isnan(c.z)||isinf(c.z))?0.0:c.z);
}
vec3 dota_tonemap(vec3 c) {
    // Exact deferred_post_process_pc_50_ps (dpp-key-5-1-35.asm), r_dota_tonemap = 1.
    c = clamp(finite_color(c), vec3(0.0), vec3(65504.0));
    vec3 x = c * 0.6;
    return clamp((x * (9.48 * c + 2.12)) / (x * (0.72 * c + 5.92) + 1.90), 0.0, 1.0);
}
void main() {
    // client.dll 0x18263b080 + dpp-key-5-1-35.asm: modulate hero scene by blurred SSAO,
    // then add linear bloom before tonemapping into SRGB8_ALPHA8 outputColorIntermediate1.
    vec3 scene = max(finite_color(texture(u_scene, v_uv).rgb), vec3(0.0));
    if (u_has_ssao != 0) {
        float geom = clamp(texture(u_normal, v_uv).a, 0.0, 1.0);
        float ao = clamp(finite_color(vec3(texture(u_ssao, v_uv).r)).x, 0.0, 1.0);
        scene *= mix(1.0, 1.0 - ao * 0.45, geom);
    }
    vec3 hdr = scene * 1.14 + max(finite_color(texture(u_bloom, v_uv).rgb), vec3(0.0));
    o_color = vec4(dota_tonemap(hdr), 1.0);
}
"#;

const PRESENT_FS: &str = r#"#version 330 core
in vec2 v_uv;
uniform sampler2D u_post;
out vec4 o_color;
vec3 linear_to_srgb(vec3 c) {
    c = clamp(c, 0.0, 1.0);
    return mix(c * 12.92, 1.055 * pow(c, vec3(1.0 / 2.4)) - 0.055, greaterThan(c, vec3(0.0031308)));
}
void main() {
    // post_tex is SRGB8_ALPHA8 (hardware sRGB -> linear on sample); encode back to sRGB for egui.
    o_color = vec4(linear_to_srgb(texture(u_post, v_uv).rgb), 1.0);
}
"#;

const FX_VS: &str = r#"#version 330 core
layout(location = 0) in vec3 a_pos;
layout(location = 1) in vec2 a_uv;
layout(location = 2) in vec4 a_col;
layout(location = 3) in vec3 a_next_frame;
layout(location = 4) in vec2 a_local_uv;
uniform mat4 u_mvp;
uniform mat4 u_fx_model;
uniform vec3 u_depth_offset;
out vec2 v_uv;
out vec4 v_col;
out vec3 v_next_frame;
out vec2 v_local_uv;
out vec3 v_world_pos;
void main() {
    v_uv = a_uv;
    v_col = a_col;
    v_next_frame = a_next_frame;
    v_local_uv = a_local_uv;
    v_world_pos = (u_fx_model*vec4(a_pos,1.0)).xyz;
    gl_Position = u_mvp * vec4(a_pos, 1.0);
    // spritecard VS g_vecDepthControlAndRotationCenterData.x: project a
    // camera-forward offset for Z alone. Translate its reversed-Z max guard
    // to OpenGL's increasing [-1,1] depth range. Keep unbiased XY/W and world
    // position so size, perspective interpolation and feathering do not move.
    vec4 depth_pos = u_mvp * vec4(a_pos + u_depth_offset, 1.0);
    float safe_dw = abs(depth_pos.w) > 1e-5 ? depth_pos.w : (depth_pos.w < 0.0 ? -1e-5 : 1e-5);
    gl_Position.z = min(depth_pos.z/safe_dw*gl_Position.w,
        max(gl_Position.z,0.998*gl_Position.w));
}
"#;

const FX_FS: &str = r#"#version 330 core
in vec2 v_uv;
in vec4 v_col;
in vec3 v_next_frame;
in vec2 v_local_uv;
in vec3 v_world_pos;
uniform sampler2D u_tex;
uniform sampler2D u_scene_depth;
uniform int u_has_scene_depth;
uniform vec2 u_depth_projection;
uniform vec3 u_fx_eye;
uniform vec2 u_feather;
uniform sampler2D u_layer_tex0;
uniform sampler2D u_layer_tex1;
uniform sampler2D u_layer_tex2;
uniform int u_layer_count;
uniform vec4 u_layer_uv[3];
uniform vec2 u_layer_rotation[3];
uniform ivec2 u_layer_mix[3];
uniform float u_layer_blend[3];
uniform int u_layer_order[3] = int[3](1,2,3);
uniform int u_gradient_order = 1;
uniform int u_base_enabled = 1;
uniform vec2 u_layer_zoom[3];
uniform float u_blend_ctrl;
uniform vec4 u_rope_rect;
uniform int u_rope_tile;
uniform int u_gradient_count;
uniform int u_gradient_lookup;
uniform vec2 u_gradient_axis;
uniform float u_gradient_pos[16];
uniform vec4 u_gradient_color[16];
uniform ivec2 u_base_mix;
uniform ivec2 u_gradient_mix;
uniform int u_gradient_first;
uniform int u_is_mod2x;
uniform int u_hdr;
uniform float u_fx_bloom_gain;
out vec4 o_color;
vec3 linear_to_srgb(vec3 rgb) {
    rgb = max(rgb, vec3(0.0));
    return mix(1.055 * pow(rgb,vec3(1.0/2.4)) - 0.055, rgb*12.92, lessThanEqual(rgb,vec3(0.0031308)));
}
float sprite_luma(vec3 rgb) { return dot(rgb,vec3(0.299,0.587,0.114)); }
vec4 sprite_channels(vec4 previous, vec4 tex, int channels, int blend) {
    bool zero_neutral = (blend == 3 || blend == 4);
    vec3 neutral_rgb = zero_neutral ? vec3(0.0) : (blend == 0 ? vec3(1.0) : (blend == 1 ? vec3(0.5) : previous.rgb));
    float neutral_alpha = zero_neutral ? 0.0 : (blend == 0 ? 1.0 : (blend == 1 ? 0.5 : previous.a));
    if (channels == 0) tex.a = neutral_alpha;
    else if (channels == 2) tex.rgb = neutral_rgb;
    else if (channels == 3) tex.a *= previous.a;
    else if (channels == 4) tex = vec4(mix(previous.rgb,tex.rgb,tex.a),neutral_alpha);
    else if (channels == 5) tex = vec4(mix(previous.rgb,tex.rgb,sprite_luma(tex.rgb)),neutral_alpha);
    else if (channels == 6) tex.a = sprite_luma(tex.rgb);
    else if (channels == 7) tex = vec4(neutral_rgb,sprite_luma(tex.rgb));
    else if (channels == 8) tex = vec4(neutral_rgb,sprite_luma(tex.rgb)*previous.a);
    else if (channels >= 9 && channels <= 14) {
        int component = (channels-9)%3;
        float value = tex[component];
        vec3 rgb = zero_neutral ? vec3(0.0) : vec3(value);
        rgb[component] = value;
        tex = vec4(rgb, channels >= 12 ? value : neutral_alpha);
    }
    return tex;
}
vec4 sprite_layer(vec4 previous, vec4 tex, ivec2 mode) {
    tex = sprite_channels(previous,tex,mode.x,mode.y);
    vec4 result = tex;
    if (mode.y == 0) result = previous*tex;
    else if (mode.y == 1) result = previous*tex*2.0;
    else if (mode.y == 3) result = previous+tex;
    else if (mode.y == 4) result = previous-tex;
    else if (mode.y == 5) result = (previous+tex)*0.5;
    else if (mode.y == 6) result = vec4(previous.rgb*dot(tex.rgb,vec3(0.2125,0.7154,0.0721)),tex.a);
    return clamp(result,0.0,1.0);
}
vec4 sprite_gradient(float x) {
    vec4 ramp = u_gradient_color[0];
    for (int i=1; i<u_gradient_count; ++i) {
        float t = clamp((x-u_gradient_pos[i-1])/max(u_gradient_pos[i]-u_gradient_pos[i-1],0.00001),0.0,1.0);
        ramp = mix(ramp,u_gradient_color[i],t);
    }
    return ramp;
}
vec4 sprite_layer_texture(int i,vec2 uv) {
    if (i==0) return texture(u_layer_tex0,uv);
    if (i==1) return texture(u_layer_tex1,uv);
    return texture(u_layer_tex2,uv);
}
vec4 sprite_secondary_layers(vec4 tex,int first,int last) {
        for (int i=0;i<u_layer_count;++i) {
            if (u_layer_order[i] < first || u_layer_order[i] >= last) continue;
            vec2 uv = (v_local_uv-0.5)*u_layer_uv[i].xy;
            vec2 axis = u_layer_rotation[i];
            uv = vec2(dot(uv,vec2(axis.x,-axis.y)),dot(uv,axis.yx))+0.5+u_layer_uv[i].zw;
            vec4 mask;
            if (u_layer_zoom[i].x != 0.0) {
                // Native spritecard zoom crossfades two centered scales;
                // scaling UV by age alone collapses the noise to a solid spot.
                // ps-001-70cd144d.asm, zoom texture branch.
                float phase=fract(u_layer_zoom[i].y);
                float t=phase/(0.6+0.4*phase);
                vec2 centered=uv-0.5;
                mask=mix(sprite_layer_texture(i,centered*(4.0-3.0*t)+0.5),
                         sprite_layer_texture(i,centered*(1.0-0.9375*t)+0.5),t*t);
            } else mask=sprite_layer_texture(i,uv);
            tex=mix(tex,sprite_layer(tex,mask,u_layer_mix[i]),clamp(u_layer_blend[i],0.0,1.0));
        }
    return tex;
}
vec4 sprite_apply_gradient(vec4 tex,float gradient_uv) {
            vec3 lookup_rgb = tex.rgb*tex.a;
            int channels = u_gradient_mix.x;
            if (channels == 0 || channels == 4 || channels == 5) lookup_rgb = tex.rgb;
            else if (channels == 2 || channels == 7) lookup_rgb = vec3(tex.a);
            // The original spritecard PS evaluates lookup coordinates in gamma space.
            float x = u_gradient_lookup != 0 ? dot(linear_to_srgb(lookup_rgb),vec3(0.2125,0.7154,0.0721)) : gradient_uv;
            vec4 ramp = sprite_gradient(x);
            if (u_gradient_lookup != 0) ramp.a = (channels == 2 || channels == 7) ? sprite_luma(ramp.rgb) : tex.a;
            return sprite_layer(tex,ramp,u_gradient_mix);
}
void main() {
    vec2 tiled_uv = mix(u_rope_rect.xy, u_rope_rect.zw, vec2(v_uv.x, fract(v_uv.y)));
    vec4 tex = (u_rope_tile != 0) ? texture(u_tex, tiled_uv)
        : mix(texture(u_tex, v_uv), texture(u_tex, v_next_frame.xy), v_next_frame.z);
    float gradient_uv = dot(v_local_uv-0.5,u_gradient_axis)+0.5;
    if (u_gradient_count > 0 && u_gradient_first != 0) {
        vec4 previous = sprite_apply_gradient(vec4(1.0),gradient_uv);
        tex = u_base_enabled != 0 ? sprite_layer(previous,tex,u_base_mix) : previous;
        tex = sprite_secondary_layers(tex,0,16);
    } else {
        tex = u_base_enabled != 0 ? sprite_layer(vec4(1.0),tex,u_base_mix) : vec4(1.0);
        tex = sprite_secondary_layers(tex,0,u_gradient_count > 0 ? u_gradient_order : 16);
        if (u_gradient_count > 0) {
            tex = sprite_apply_gradient(tex,gradient_uv);
            tex = sprite_secondary_layers(tex,u_gradient_order+1,16);
        }
    }
    float a = tex.a * v_col.a;
    if (u_has_scene_depth != 0 && abs(u_feather.y-u_feather.x)>0.000001) {
        float depth = texelFetch(u_scene_depth,ivec2(gl_FragCoord.xy),0).r;
        float denom = depth*2.0-1.0+u_depth_projection.x;
        if (abs(denom) > 1e-6 && gl_FragCoord.w > 1e-6) {
            float scene_z = u_depth_projection.y/denom;
            float particle_z = 1.0/gl_FragCoord.w;
            // Native spritecard measures world-space separation along the pixel ray,
            // rather than subtracting nonlinear window-space depth values.
            float separation = abs(scene_z/particle_z-1.0)*length(v_world_pos-u_fx_eye);
            a *= clamp((separation-u_feather.x)/(u_feather.y-u_feather.x),0.0,1.0);
        }
    }
    if (a <= 0.0 && (u_blend_ctrl >= 0.0 || u_is_mod2x != 0)) discard;
    if (u_is_mod2x != 0) {
        // Exact Source 2 PARTICLE_OUTPUT_BLEND_MODE_MOD2X (spritecard_pc_50_ps)
        vec3 mod_rgb = mix(vec3(0.5), min(tex.rgb * v_col.rgb, vec3(4.0)), a);
        o_color = vec4(mod_rgb, a);
        return;
    }
    vec3 rgb = tex.rgb * v_col.rgb;
    if (u_fx_bloom_gain > 0.0 && u_fx_bloom_gain < 0.999) {
        rgb = max(rgb - vec3(0.18), vec3(0.0)) * u_fx_bloom_gain;
    }
    if (u_hdr == 0) {
        float peak = max(max(rgb.r, rgb.g), rgb.b);
        if (peak > 1.0) rgb *= (1.0 + log(peak) * 0.25) / peak;
        rgb = pow(clamp(rgb, 0.0, 1.0), vec3(1.0 / 2.2));
    }
    // Exact Source 2 spritecard_pc_50_ps premultiplied blend:
    //   neg_blend = clamp(-blend_ctrl, 0, 1)
    //   rgb_alpha = mix(a, 1.0, neg_blend)
    //   o_color   = vec4(rgb * rgb_alpha, a * abs(blend_ctrl))
    float neg_blend = clamp(-u_blend_ctrl, 0.0, 1.0);
    float rgb_alpha = mix(a, 1.0, neg_blend);
    o_color = vec4(rgb * rgb_alpha, a * abs(u_blend_ctrl));
}
"#;

const VS: &str = r#"#version 330 core
layout(location = 0) in vec3 a_pos;
layout(location = 1) in vec3 a_nrm;
layout(location = 2) in vec2 a_uv;
layout(location = 3) in vec4 a_tangent;
layout(location = 4) in vec4 a_joints;
layout(location = 5) in vec4 a_weights;
uniform sampler2D u_bones;
uniform int u_has_skin;
uniform mat4 u_mvp;
uniform mat4 u_model;
uniform vec2 u_uv_scale = vec2(1.0);
uniform vec2 u_uv_offset = vec2(0.0);
out vec3 v_world;
out vec3 v_nrm;
out vec2 v_uv;
out vec4 v_tangent;
mat4 bone_matrix(int index) {
    return mat4(texelFetch(u_bones,ivec2(0,index),0),texelFetch(u_bones,ivec2(1,index),0),
                texelFetch(u_bones,ivec2(2,index),0),texelFetch(u_bones,ivec2(3,index),0));
}
void main() {
    mat4 skin = mat4(1.0);
    if (u_has_skin != 0) {
        float total = dot(a_weights,vec4(1.0));
        if (total > 0.0001) {
            skin = mat4(0.0);
            for (int i=0;i<4;i++) {
                if (a_weights[i] > 0.0) skin += bone_matrix(int(a_joints[i])) * (a_weights[i]/total);
            }
        }
    }
    vec4 posed = skin * vec4(a_pos,1.0);
    vec4 w = u_model * posed;
    v_world = w.xyz;
    v_nrm = mat3(u_model) * mat3(skin) * a_nrm;
    v_uv = a_uv * u_uv_scale + u_uv_offset;
    v_tangent = vec4(mat3(u_model) * mat3(skin) * a_tangent.xyz, a_tangent.w);
    gl_Position = u_mvp * posed;
}
"#;

// Reuse the visible mesh's vertex shader, including its bone palette and UVs.
const SHADOW_FS: &str = r#"#version 330 core
in vec2 v_uv;
uniform sampler2D u_tex;
uniform float u_alpha_cutoff;
void main() {
    if (u_alpha_cutoff > 0.0 && texture(u_tex,v_uv).a < u_alpha_cutoff) discard;
}
"#;

/// Dota 2 `hero.vfx`-inspired fragment shader using native `g_tColor`,
/// `g_tNormal` (DXT5nm unpacked), `g_tMasks1` (detail, warp, metalness, self-illum),
/// `g_tMasks2` (spec intensity, rim mask, tint-by-base, spec exponent),
/// and animated `g_tDetail` / `g_tDetail2`.
const FS: &str = r#"#version 330 core
// Reconstructed from installed hero_pc_50_ps.vcs DXBC, not VRF renderer code.
// Core references: sid802-d0, sid4898-d0, sid8994-d0, sid13090-d0,
// sid17186-d0, sid33570-d0, sid66338-d0. See their per-combo mappings.
// The defaults below are preview lighting placeholders. The real wardrobe's
// DotaGlobalParams_t / interpolated global rim color must be bound by the scene.

in vec3 v_world;
in vec3 v_nrm;
in vec2 v_uv;
in vec4 v_tangent;

uniform sampler2D u_tex;
uniform sampler2D u_norm;
uniform sampler2D u_masks1;
uniform sampler2D u_masks2;
uniform sampler2D u_detail;
uniform sampler2D u_diffuse_warp;
uniform sampler2D u_fresnel_warp;
uniform sampler2D u_specular_warp;
uniform samplerCube u_env_map;
uniform sampler2D u_detail2;

uniform int u_has_norm;
uniform int u_has_masks1;
uniform int u_has_masks2;
uniform int u_has_detail;
uniform int u_has_diffuse_warp;
uniform int u_has_fresnel_warp;
uniform int u_has_specular_warp = 0;
uniform int u_has_env_map = 0;
uniform int u_has_detail2 = 0;

uniform float u_alpha_cutoff;
uniform float u_self_illum_blend;
uniform float u_bloom_scale = 0.0;
uniform float u_bloom_shift = 0.0;
uniform vec3 u_bloom_color = vec3(1.0);
uniform float u_spec_scale;
uniform float u_spec_exp;
uniform vec3 u_spec_color;
uniform float u_ambient_scale;
uniform vec2 u_detail_scale;
uniform vec2 u_detail_scroll;
uniform float u_detail_blend;
uniform float u_detail_blend_to_full;
uniform int u_detail_mode;
uniform float u_metal_blend;
uniform float u_tint_base_blend;
uniform vec3 u_tint_color;
uniform float u_opacity_scale = 1.0;
uniform float u_shadow_bias = 1.0;
uniform float u_s2_unit_scale = 0.0254;
uniform int u_translucent;
uniform float u_time;

// Actual hero material minimum-mask parameters (all max(), not lerp-to-one).
uniform float u_spec_blend_to_full = 0.0;
uniform float u_spec_exp_blend_to_full = 0.0;
uniform float u_env_blend_to_full = 0.0;
uniform float u_diffuse_warp_blend_to_full = 0.0;
uniform int u_diffuse_warp_mask_selects_row = 1;
uniform int u_diffuse_warp_shadows_after = 0;
uniform vec3 u_detail_tint = vec3(1.0);
uniform int u_tint_self_illum = 0;
uniform int u_tint_affects_lighting = 0;
uniform float u_illumination_scale = 1.0;
uniform float u_world_illumination_scale = 1.0;
uniform float u_fresnel_modulates_alpha = 0.0;
uniform float u_premultiplied_alpha = 0.0;
uniform int u_alpha_angle_enabled = 0;
uniform float u_alpha_angle_power = 1.0;
uniform float u_cube_map_scale = 1.0;
uniform float u_cube_mask_by_metalness = 0.0;

// F_DETAIL_2 is independent of F_DETAIL; enum 0=None, 1=Add, 2=Add Self Illum.
uniform int u_detail2_mode = 0;
uniform vec2 u_detail2_scale = vec2(1.0);
uniform vec2 u_detail2_scroll = vec2(0.0);
uniform float u_detail2_blend = 0.0;
uniform vec3 u_detail2_tint = vec3(1.0);

// Scene data: source2's up axis is converted to GLTF +Y by the importer.
uniform vec3 u_light;
uniform vec3 u_view;
uniform vec3 u_camera_direction;
uniform vec3 u_sun_color = vec3(1.48, 1.41, 1.32);
uniform float u_sun_shadow = 1.0;
uniform vec3 u_ambient_direction = vec3(0.0, 1.0, 0.0);
uniform vec3 u_ambient_directional_color = vec3(0.0);
uniform float u_ambient_directional_strength = 1.0;
uniform vec3 u_ambient_top_color = vec3(0.1);
uniform vec3 u_ambient_bottom_color = vec3(0.1);
uniform float u_ambient_strength = 1.0;
uniform mat3 u_light_rotation = mat3(1.0);
uniform float u_cloud_occlusion = 1.0;
uniform vec3 u_global_rim_color = vec3(0.16, 0.18, 0.22);
uniform int u_point_light_count = 0;
uniform vec4 u_point_light_pos_rad[16];
uniform vec4 u_point_light_col_falloff[16];
uniform int u_hdr;
layout(location = 0) out vec4 o_color;
layout(location = 1) out vec4 o_bloom;
layout(location = 2) out vec4 o_normal;

vec3 srgb_to_linear(vec3 c) {
    c = max(c, vec3(0.0));
    return mix(c / 12.92, pow((c + 0.055) / 1.055, vec3(2.4)), greaterThan(c, vec3(0.04045)));
}
vec3 linear_to_srgb(vec3 c) {
    c = max(c, vec3(0.0));
    return mix(c * 12.92, 1.055 * pow(c, vec3(1.0 / 2.4)) - 0.055, greaterThan(c, vec3(0.0031308)));
}

vec3 normalize_or(vec3 v,vec3 fallback) {
    float length2=dot(v,v);
    return (length2>1e-12 && !isinf(length2)) ? v*inversesqrt(length2) : fallback;
}

vec3 material_normal(vec3 n) {
    vec3 ts = texture(u_norm, v_uv).xyz * 2.0 - 1.0;
    // DXBC uses tangent * A - bitangent * G + normal * reconstructed Z.
    // CPU has already unpacked A/G into R/G; retaining the minus is essential.
    ts.y = -ts.y;
    ts.z = sqrt(max(1.0 - dot(ts.xy, ts.xy), 0.0));
    // Derivatives must be evaluated before the varying basis-validity branch.
    vec3 dp1 = dFdx(v_world), dp2 = dFdy(v_world);
    vec2 duv1 = dFdx(v_uv), duv2 = dFdy(v_uv);
    if (abs(v_tangent.w) > 0.5) {
        vec3 t = normalize_or(v_tangent.xyz,vec3(0.0));
        vec3 b = cross(n,t);
        if (dot(b,b)>1e-12) {
            b=normalize_or(b,vec3(0.0))*v_tangent.w;
            return normalize_or(t*ts.x+b*ts.y+n*ts.z,n);
        }
    }
    vec3 t = cross(dp2, n) * duv1.x + cross(n, dp1) * duv2.x;
    vec3 b = cross(dp2, n) * duv1.y + cross(n, dp1) * duv2.y;
    float k = inversesqrt(max(max(dot(t,t), dot(b,b)), 1e-12));
    return normalize_or(t * k * ts.x + b * k * ts.y + n * ts.z,n);
}

uniform sampler2DShadow u_shadow_map;
uniform mat4 u_shadow_matrix;
uniform int u_has_shadow;
uniform int u_high_quality_shadows = 1;

float sun_visibility(vec3 normal, vec3 light_dir) {
    if (u_has_shadow == 0) return 1.0;
    // hero_pc_50_ps/sid802-d0 offsets along geometric normal by g_flShadowBias (default 1.0 in),
    // plus cb2[0].xyz (-l, 1.0 in) in the 25-tap Poisson branch.
    vec3 shadow_pos = v_world + normal * (u_shadow_bias * u_s2_unit_scale)
        + ((u_high_quality_shadows != 0) ? (-light_dir * u_s2_unit_scale) : vec3(0.0));
    vec4 clip = u_shadow_matrix * vec4(shadow_pos, 1.0);
    if (clip.w <= 0.0) return 1.0;
    vec3 uvz = clip.xyz / clip.w * 0.5 + 0.5;
    if (any(lessThan(uvz,vec3(0.0))) || any(greaterThan(uvz,vec3(1.0)))) return 1.0;
    vec2 step_uv = 1.0 / vec2(textureSize(u_shadow_map,0));
    if (u_high_quality_shadows != 0) {
        // hero_pc_50_ps/sid802-d0: 25-point Poisson branch, five texel
        // radius, fixed comparison bias, and zero contribution outside the map.
        const vec2 poisson[25] = vec2[25](
            vec2(-0.978698,-0.088412),vec2(-0.841121,0.521165),
            vec2(-0.717460,-0.503220),vec2(-0.702933,0.903134),
            vec2(-0.663198,0.154820),vec2(-0.495102,-0.232887),
            vec2(-0.364238,-0.961791),vec2(-0.345866,-0.564379),
            vec2(-0.325663,0.640370),vec2(-0.182714,0.321329),
            vec2(-0.142613,-0.022736),vec2(-0.056429,-0.367290),
            vec2(-0.018586,0.918882),vec2(0.038179,-0.728996),
            vec2(0.165990,0.093112),vec2(0.253639,0.719535),
            vec2(0.369549,-0.655019),vec2(0.423627,0.429975),
            vec2(0.530747,-0.364971),vec2(0.566027,-0.940489),
            vec2(0.639332,0.028413),vec2(0.652089,0.669668),
            vec2(0.773797,0.345012),vec2(0.968871,0.840449),
            vec2(0.991882,-0.657338));
        float visibility = 0.0;
        for (int i=0;i<25;i++) {
            vec2 uv = uvz.xy+poisson[i]*step_uv*5.0;
            if (all(greaterThanEqual(uv,vec2(0.0))) && all(lessThanEqual(uv,vec2(1.0))))
                visibility += texture(u_shadow_map,vec3(uv,uvz.z-0.0007));
        }
        return clamp(visibility*0.04,0.0,1.0);
    }
    float visibility = 0.0;
    for (int y=-1;y<=1;y++) for (int x=-1;x<=1;x++) {
        float weight = (x==0 && y==0) ? 0.205993 : ((x==0 || y==0) ? 0.123596 : 0.074906);
        visibility += weight * texture(u_shadow_map,vec3(uvz.xy+vec2(x,y)*step_uv,uvz.z));
    }
    return clamp(visibility,0.0,1.0);
}

void main() {
    vec4 color = texture(u_tex, v_uv); // g_tColor is hardware-sRGB, alpha is linear.
    if (u_alpha_cutoff > 0.0 && color.a < u_alpha_cutoff) discard;
    if (u_translucent != 0 && color.a * u_opacity_scale < 0.001) discard;
    vec3 geometric_n=normalize_or(v_nrm,normalize_or(cross(dFdx(v_world),dFdy(v_world)),vec3(0.0,1.0,0.0)));
    vec3 n = geometric_n;
    // Original hero PS does not flip normals on gl_FrontFacing. F_RENDER_BACKFACES
    // controls raster state, not the normal map's handedness.
    if (u_has_norm != 0) n = material_normal(n);
    vec3 v = normalize_or(u_view - v_world,n);
    vec3 l = normalize_or(u_light,vec3(0.0,1.0,0.0));
    float ndv = clamp(dot(n, v), 0.0, 1.0);
    vec3 fresnel = (u_has_fresnel_warp != 0)
        ? textureLod(u_fresnel_warp, vec2(ndv, 0.5), 0.0).rgb
        : vec3(0.0, 0.0, 1.0);
    vec4 m1 = (u_has_masks1 != 0) ? texture(u_masks1, v_uv) : vec4(0.0);
    vec4 m2 = (u_has_masks2 != 0) ? texture(u_masks2, v_uv) : vec4(0.0);
    float detail_mask = max(m1.r, u_detail_blend_to_full);
    float diffuse_mask = max(m1.g, u_diffuse_warp_blend_to_full);
    float metal = max(m1.b, u_metal_blend);
    float self_illum = max(m1.a, u_self_illum_blend);
    float spec_mask = max(m2.r, u_spec_blend_to_full);
    float rim_mask = max(m2.g, u_env_blend_to_full);
    float tint_by_base = max(m2.b, u_tint_base_blend);
    float exponent_mask = max(m2.a, u_spec_exp_blend_to_full);

    vec3 base_original = color.rgb;
    vec3 base = base_original;
    // Verified feature enum: 0=None, 1=Add, 2=Add Self Illum, 3=Mod2X.
    if (u_has_detail != 0 && u_detail_mode != 0) {
        vec4 detail = texture(u_detail, v_uv * u_detail_scale + u_detail_scroll * u_time);
        detail.rgb *= srgb_to_linear(u_detail_tint);
        float weight = detail_mask * u_detail_blend;
        if (u_detail_mode == 3) base *= vec3(1.0) + weight * (detail.rgb * 2.0 - 1.0);
        else {
            base += detail.rgb * weight;
            if (u_detail_mode == 2) self_illum = clamp(self_illum + detail.a * weight, 0.0, 1.0);
        }
    }
    if (u_has_detail2 != 0 && u_detail2_mode != 0) {
        vec4 detail = texture(u_detail2, v_uv * u_detail2_scale + u_detail2_scroll * u_time);
        detail.rgb *= srgb_to_linear(u_detail2_tint);
        float weight = detail_mask * u_detail2_blend;
        base += detail.rgb * weight;
        if (u_detail2_mode == 2) self_illum = clamp(self_illum + detail.a * weight, 0.0, 1.0);
    }
    vec3 linear_tint = srgb_to_linear(u_tint_color);
    vec3 lit_albedo = (u_tint_affects_lighting != 0) ? base : base * linear_tint;

    float ndl = dot(n,l);
    float half_lambert = ndl * 0.5 + 0.5;
    float shadow = clamp(u_sun_shadow, 0.0, 1.0) * sun_visibility(geometric_n, l);
    vec3 sun_diffuse = vec3(half_lambert * shadow);
    if (u_has_diffuse_warp != 0) {
        float sample_shadow = (u_diffuse_warp_shadows_after != 0) ? 1.0 : shadow;
        float x = half_lambert * sample_shadow;
        vec3 warped = texture(u_diffuse_warp, vec2(x, diffuse_mask)).rgb;
        float blend = (u_diffuse_warp_mask_selects_row != 0) ? 1.0 : diffuse_mask;
        sun_diffuse = mix(vec3(x), warped, blend);
        if (u_diffuse_warp_shadows_after != 0) sun_diffuse *= shadow;
    }
    vec3 directional_ambient = clamp(dot(n, normalize_or(u_ambient_direction,vec3(0.0,1.0,0.0))), 0.0, 1.0)
        * u_ambient_directional_color * u_ambient_directional_strength;
    float hemisphere_normal = dot(n,u_light_rotation*vec3(0.0,1.0,0.0));
    vec3 hemisphere = mix(u_ambient_bottom_color, u_ambient_top_color, hemisphere_normal * 0.5 + 0.5)
        * u_ambient_strength * max(u_cloud_occlusion, 1.0 - shadow);
    // Native C_OP_RenderDeferredLight point lights (deferred_local_light_pc_50_ps / dota_local_light-0.asm).
    vec3 local_light = vec3(0.0);
    for (int i = 0; i < u_point_light_count && i < 16; ++i) {
        vec3 to_light = u_point_light_pos_rad[i].xyz - v_world;
        float radius = u_point_light_pos_rad[i].w;
        float dist2 = dot(to_light, to_light);
        if (dist2 < radius * radius && dist2 > 1e-10) {
            float dist = sqrt(dist2);
            float ndl_pt = dot(n, to_light / dist);
            if (ndl_pt > 0.0) {
                float norm_rem = (radius - dist) / radius;
                float t = clamp(norm_rem / max(u_point_light_col_falloff[i].w, 1e-4), 0.0, 1.0);
                float atten = t * t * (3.0 - 2.0 * t);
                local_light += u_point_light_col_falloff[i].rgb * (atten * ndl_pt);
            }
        }
    }
    vec3 illumination = sun_diffuse * u_sun_color + (directional_ambient + hemisphere) * u_ambient_scale + local_light;

    vec3 reflected = reflect(-v,n);
    float spec_angle = clamp(dot(l, reflected), 0.0, 1.0);
    vec3 specular_light;
    if (u_has_specular_warp != 0) specular_light = texture(u_specular_warp, vec2(spec_angle, exponent_mask)).rgb * u_sun_color;
    else specular_light = pow(max(spec_angle, 0.001), max(exponent_mask * u_spec_exp, 1e-4))
        * clamp(ndl, 0.0, 1.0) * u_sun_color;
    specular_light *= u_spec_scale;
    vec3 environment = vec3(0.0);
    if (u_has_env_map != 0) {
        // The game's cube is in Source 2 XYZ, while this model is in GLTF YZX.
        vec3 environment_direction = transpose(u_light_rotation)*reflected;
        environment = texture(u_env_map, environment_direction.zxy).rgb * u_cube_map_scale;
        specular_light += environment * (1.0 - u_cube_mask_by_metalness);
    }
    vec3 specular_tint = mix(base_original, srgb_to_linear(u_spec_color), tint_by_base);
    vec3 reflected_light = specular_light * spec_mask * specular_tint * max(metal, fresnel.b);
    vec3 result = lit_albedo * illumination + reflected_light;
    result = mix(result, reflected_light + environment * u_cube_mask_by_metalness, metal);
    result *= u_world_illumination_scale * u_illumination_scale;
    // The original VS combines material rim color/scale with the scene rim light.
    result += u_global_rim_color * rim_mask * max(hemisphere_normal, 0.0) * fresnel.r;
    vec3 self_illum_color = (u_tint_self_illum != 0) ? lit_albedo : base;
    result = mix(result, self_illum_color, clamp(self_illum,0.0,1.0));
    if (u_tint_affects_lighting != 0) result *= linear_tint;

    float alpha = color.a * u_opacity_scale;
    if (u_alpha_angle_enabled != 0) alpha *= pow(max(abs(dot(n, normalize_or(u_camera_direction,-v))), 1e-4), max(u_alpha_angle_power, 1e-4));
    alpha *= mix(1.0, fresnel.b, u_fresnel_modulates_alpha);
    result *= mix(1.0, alpha, u_premultiplied_alpha);
    // Hero GBuffer self-illum bloom (hero_pc_50_ps/ps-009-927072a2.asm + bloom_dota_pc_50_ps):
    // bloom_amt = max(self_illum, 0) * g_flBloomScale;
    // bloom_rgb = clamp(bloom_amt * bloom_amt, 0, 1) * mix(albedo, g_vBloomColor, bloom_amt * g_flBloomShift) * illum_scale.
    float bloom_amt = max(self_illum, 0.0) * u_bloom_scale;
    vec3 bloom_base = mix(self_illum_color, srgb_to_linear(u_bloom_color), clamp(bloom_amt * u_bloom_shift, 0.0, 1.0));
    bloom_base *= u_world_illumination_scale * u_illumination_scale;
    vec3 hero_bloom = clamp(bloom_amt * bloom_amt, 0.0, 1.0) * bloom_base;
    hero_bloom *= mix(1.0, alpha, u_premultiplied_alpha);
    if (u_hdr == 0) {
        vec3 c = max(result, vec3(0.0));
        vec3 x = c * 0.6;
        result = linear_to_srgb(clamp((x * (9.48 * c + 2.12)) / (x * (0.72 * c + 5.92) + 1.90), 0.0, 1.0));
    }
    float out_alpha = (u_translucent != 0) ? alpha : 1.0;
    o_color = vec4(result, out_alpha);
    o_bloom = vec4(max(hero_bloom, vec3(0.0)), out_alpha);
    o_normal = vec4(n * 0.5 + 0.5, 1.0);
}
"#;

unsafe fn compile_program(gl: &glow::Context, vs: &str, fs: &str) -> Result<glow::Program, String> {
    let mut guard = GlCleanup::new(gl);
    let program = guard.program(gl.create_program()?);
    let mut shaders = Vec::new();
    for (kind, src) in [(glow::VERTEX_SHADER, vs), (glow::FRAGMENT_SHADER, fs)] {
        let sh = guard.shader(gl.create_shader(kind)?);
        gl.shader_source(sh, src);
        gl.compile_shader(sh);
        if !gl.get_shader_compile_status(sh) {
            return Err(gl.get_shader_info_log(sh));
        }
        gl.attach_shader(program, sh);
        shaders.push(sh);
    }
    gl.link_program(program);
    if !gl.get_program_link_status(program) {
        return Err(gl.get_program_info_log(program));
    }
    for sh in shaders {
        gl.detach_shader(program, sh);
        gl.delete_shader(sh);
    }
    guard.commit();
    Ok(program)
}

impl ShadowMap {
    unsafe fn new(gl: &glow::Context) -> Result<Self,String> {
        let depth=gl.create_texture()?;
        let fbo=match gl.create_framebuffer() {
            Ok(fbo)=>fbo,
            Err(error)=>{gl.delete_texture(depth);return Err(error);}
        };
        let previous=std::num::NonZeroU32::new(gl.get_parameter_i32(glow::DRAW_FRAMEBUFFER_BINDING) as u32).map(glow::NativeFramebuffer);
        gl.bind_texture(glow::TEXTURE_2D,Some(depth));
        gl.tex_image_2d(glow::TEXTURE_2D,0,glow::DEPTH_COMPONENT24 as i32,SHADOW_SIZE,SHADOW_SIZE,0,glow::DEPTH_COMPONENT,glow::UNSIGNED_INT,None);
        for filter in [glow::TEXTURE_MIN_FILTER,glow::TEXTURE_MAG_FILTER] { gl.tex_parameter_i32(glow::TEXTURE_2D,filter,glow::LINEAR as i32); }
        for axis in [glow::TEXTURE_WRAP_S,glow::TEXTURE_WRAP_T] { gl.tex_parameter_i32(glow::TEXTURE_2D,axis,glow::CLAMP_TO_BORDER as i32); }
        gl.tex_parameter_f32_slice(glow::TEXTURE_2D,glow::TEXTURE_BORDER_COLOR,&[1.0;4]);
        gl.tex_parameter_i32(glow::TEXTURE_2D,glow::TEXTURE_COMPARE_MODE,glow::COMPARE_REF_TO_TEXTURE as i32);
        gl.tex_parameter_i32(glow::TEXTURE_2D,glow::TEXTURE_COMPARE_FUNC,glow::LEQUAL as i32);
        gl.bind_framebuffer(glow::FRAMEBUFFER,Some(fbo));
        gl.framebuffer_texture_2d(glow::FRAMEBUFFER,glow::DEPTH_ATTACHMENT,glow::TEXTURE_2D,Some(depth),0);
        gl.draw_buffer(glow::NONE);
        gl.read_buffer(glow::NONE);
        let complete=gl.check_framebuffer_status(glow::FRAMEBUFFER)==glow::FRAMEBUFFER_COMPLETE;
        gl.bind_framebuffer(glow::FRAMEBUFFER,previous);
        gl.bind_texture(glow::TEXTURE_2D,None);
        if !complete { gl.delete_texture(depth);gl.delete_framebuffer(fbo);return Err("Shadow framebuffer incomplete".into()); }
        Ok(Self{fbo,depth})
    }

    unsafe fn destroy(&self,gl: &glow::Context) {
        gl.delete_framebuffer(self.fbo);
        gl.delete_texture(self.depth);
    }
}

impl PostFx {
    unsafe fn new(gl: &glow::Context, w: i32, h: i32) -> Result<Self, String> {
        let w = w.max(4);
        let h = h.max(4);
        let mut guard = GlCleanup::new(gl);
        let hdr_fbo = guard.fbo(gl.create_framebuffer()?);
        let hdr_tex = guard.texture(create_hdr_tex(gl, w, h)?);
        let bloom_src_tex = guard.texture(create_hdr_tex(gl, w, h)?);
        let normal_tex = guard.texture(create_rgba8_rt_tex(gl, w, h)?);
        let hdr_depth = guard.rbo(gl.create_renderbuffer()?);
        gl.bind_renderbuffer(glow::RENDERBUFFER, Some(hdr_depth));
        gl.renderbuffer_storage(glow::RENDERBUFFER, glow::DEPTH_COMPONENT24, w, h);
        gl.bind_framebuffer(glow::FRAMEBUFFER, Some(hdr_fbo));
        gl.framebuffer_texture_2d(glow::FRAMEBUFFER, glow::COLOR_ATTACHMENT0, glow::TEXTURE_2D, Some(hdr_tex), 0);
        gl.framebuffer_texture_2d(glow::FRAMEBUFFER, glow::COLOR_ATTACHMENT1, glow::TEXTURE_2D, Some(bloom_src_tex), 0);
        gl.framebuffer_texture_2d(glow::FRAMEBUFFER, glow::COLOR_ATTACHMENT2, glow::TEXTURE_2D, Some(normal_tex), 0);
        gl.framebuffer_renderbuffer(glow::FRAMEBUFFER, glow::DEPTH_ATTACHMENT, glow::RENDERBUFFER, Some(hdr_depth));
        gl.draw_buffers(&[glow::COLOR_ATTACHMENT0, glow::COLOR_ATTACHMENT1, glow::COLOR_ATTACHMENT2]);
        if gl.check_framebuffer_status(glow::FRAMEBUFFER) != glow::FRAMEBUFFER_COMPLETE {
            return Err("HDR framebuffer incomplete".into());
        }

        let post_fbo = guard.fbo(gl.create_framebuffer()?);
        let post_tex = guard.texture(create_srgb_rt_tex(gl, w, h)?);
        gl.bind_framebuffer(glow::FRAMEBUFFER, Some(post_fbo));
        gl.framebuffer_texture_2d(glow::FRAMEBUFFER, glow::COLOR_ATTACHMENT0, glow::TEXTURE_2D, Some(post_tex), 0);
        gl.framebuffer_renderbuffer(glow::FRAMEBUFFER, glow::DEPTH_ATTACHMENT, glow::RENDERBUFFER, Some(hdr_depth));
        if gl.check_framebuffer_status(glow::FRAMEBUFFER) != glow::FRAMEBUFFER_COMPLETE {
            return Err("Post-process framebuffer incomplete".into());
        }

        let ssao_w = (w / 2).max(4);
        let ssao_h = (h / 2).max(4);
        let mut ssao_fbo = Vec::with_capacity(2);
        let mut ssao_tex = Vec::with_capacity(2);
        for _ in 0..2 {
            let f = guard.fbo(gl.create_framebuffer()?);
            let t = guard.texture(create_hdr_tex(gl, ssao_w, ssao_h)?);
            gl.bind_framebuffer(glow::FRAMEBUFFER, Some(f));
            gl.framebuffer_texture_2d(glow::FRAMEBUFFER, glow::COLOR_ATTACHMENT0, glow::TEXTURE_2D, Some(t), 0);
            if gl.check_framebuffer_status(glow::FRAMEBUFFER) != glow::FRAMEBUFFER_COMPLETE {
                return Err("SSAO framebuffer incomplete".into());
            }
            ssao_fbo.push(f);
            ssao_tex.push(t);
        }

        let bloom_w = (w / 4).max(4);
        let bloom_h = (h / 4).max(4);
        let mut bloom_fbo = Vec::with_capacity(2);
        let mut bloom_tex = Vec::with_capacity(2);
        for _ in 0..2 {
            let f = guard.fbo(gl.create_framebuffer()?);
            let t = guard.texture(create_hdr_tex(gl, bloom_w, bloom_h)?);
            gl.bind_framebuffer(glow::FRAMEBUFFER, Some(f));
            gl.framebuffer_texture_2d(glow::FRAMEBUFFER, glow::COLOR_ATTACHMENT0, glow::TEXTURE_2D, Some(t), 0);
            if gl.check_framebuffer_status(glow::FRAMEBUFFER) != glow::FRAMEBUFFER_COMPLETE {
                return Err("Bloom framebuffer incomplete".into());
            }
            bloom_fbo.push(f);
            bloom_tex.push(t);
        }
        gl.bind_framebuffer(glow::FRAMEBUFFER, None);
        gl.bind_renderbuffer(glow::RENDERBUFFER, None);
        let particle_depth = guard.texture(gl.create_texture()?);
        gl.bind_texture(glow::TEXTURE_2D,Some(particle_depth));
        gl.tex_image_2d(glow::TEXTURE_2D,0,glow::DEPTH_COMPONENT24 as i32,w,h,0,glow::DEPTH_COMPONENT,glow::UNSIGNED_INT,None);
        gl.tex_parameter_i32(glow::TEXTURE_2D,glow::TEXTURE_MIN_FILTER,glow::NEAREST as i32);
        gl.tex_parameter_i32(glow::TEXTURE_2D,glow::TEXTURE_MAG_FILTER,glow::NEAREST as i32);
        gl.tex_parameter_i32(glow::TEXTURE_2D,glow::TEXTURE_WRAP_S,glow::CLAMP_TO_EDGE as i32);
        gl.tex_parameter_i32(glow::TEXTURE_2D,glow::TEXTURE_WRAP_T,glow::CLAMP_TO_EDGE as i32);
        guard.commit();
        Ok(Self {
            w,
            h,
            hdr_fbo,
            hdr_tex,
            bloom_src_tex,
            normal_tex,
            hdr_depth,
            post_fbo,
            post_tex,
            particle_depth,
            ssao_fbo: [ssao_fbo[0], ssao_fbo[1]],
            ssao_tex: [ssao_tex[0], ssao_tex[1]],
            ssao_w,
            ssao_h,
            bloom_fbo: [bloom_fbo[0], bloom_fbo[1]],
            bloom_tex: [bloom_tex[0], bloom_tex[1]],
            bloom_w,
            bloom_h,
        })
    }

    unsafe fn destroy(&self, gl: &glow::Context) {
        gl.delete_framebuffer(self.hdr_fbo);
        gl.delete_texture(self.hdr_tex);
        gl.delete_texture(self.bloom_src_tex);
        gl.delete_texture(self.normal_tex);
        gl.delete_framebuffer(self.post_fbo);
        gl.delete_texture(self.post_tex);
        gl.delete_renderbuffer(self.hdr_depth);
        gl.delete_texture(self.particle_depth);
        for i in 0..2 {
            gl.delete_framebuffer(self.ssao_fbo[i]);
            gl.delete_texture(self.ssao_tex[i]);
            gl.delete_framebuffer(self.bloom_fbo[i]);
            gl.delete_texture(self.bloom_tex[i]);
        }
    }
}

unsafe fn create_rgba8_rt_tex(gl: &glow::Context, w: i32, h: i32) -> Result<glow::Texture, String> {
    let tex = gl.create_texture()?;
    gl.bind_texture(glow::TEXTURE_2D, Some(tex));
    gl.tex_image_2d(
        glow::TEXTURE_2D,
        0,
        glow::RGBA8 as i32,
        w,
        h,
        0,
        glow::RGBA,
        glow::UNSIGNED_BYTE,
        None,
    );
    gl.tex_parameter_i32(glow::TEXTURE_2D, glow::TEXTURE_MIN_FILTER, glow::LINEAR as i32);
    gl.tex_parameter_i32(glow::TEXTURE_2D, glow::TEXTURE_MAG_FILTER, glow::LINEAR as i32);
    gl.tex_parameter_i32(glow::TEXTURE_2D, glow::TEXTURE_WRAP_S, glow::CLAMP_TO_EDGE as i32);
    gl.tex_parameter_i32(glow::TEXTURE_2D, glow::TEXTURE_WRAP_T, glow::CLAMP_TO_EDGE as i32);
    gl.bind_texture(glow::TEXTURE_2D, None);
    Ok(tex)
}

unsafe fn create_srgb_rt_tex(gl: &glow::Context, w: i32, h: i32) -> Result<glow::Texture, String> {
    let tex = gl.create_texture()?;
    gl.bind_texture(glow::TEXTURE_2D, Some(tex));
    gl.tex_image_2d(
        glow::TEXTURE_2D,
        0,
        glow::SRGB8_ALPHA8 as i32,
        w,
        h,
        0,
        glow::RGBA,
        glow::UNSIGNED_BYTE,
        None,
    );
    gl.tex_parameter_i32(glow::TEXTURE_2D, glow::TEXTURE_MIN_FILTER, glow::LINEAR as i32);
    gl.tex_parameter_i32(glow::TEXTURE_2D, glow::TEXTURE_MAG_FILTER, glow::LINEAR as i32);
    gl.tex_parameter_i32(glow::TEXTURE_2D, glow::TEXTURE_WRAP_S, glow::CLAMP_TO_EDGE as i32);
    gl.tex_parameter_i32(glow::TEXTURE_2D, glow::TEXTURE_WRAP_T, glow::CLAMP_TO_EDGE as i32);
    gl.bind_texture(glow::TEXTURE_2D, None);
    Ok(tex)
}

unsafe fn create_hdr_tex(gl: &glow::Context, w: i32, h: i32) -> Result<glow::Texture, String> {
    let tex = gl.create_texture()?;
    gl.bind_texture(glow::TEXTURE_2D, Some(tex));
    gl.tex_image_2d(
        glow::TEXTURE_2D,
        0,
        glow::RGBA16F as i32,
        w,
        h,
        0,
        glow::RGBA,
        glow::HALF_FLOAT,
        None,
    );
    gl.tex_parameter_i32(glow::TEXTURE_2D, glow::TEXTURE_MIN_FILTER, glow::LINEAR as i32);
    gl.tex_parameter_i32(glow::TEXTURE_2D, glow::TEXTURE_MAG_FILTER, glow::LINEAR as i32);
    gl.tex_parameter_i32(glow::TEXTURE_2D, glow::TEXTURE_WRAP_S, glow::CLAMP_TO_EDGE as i32);
    gl.tex_parameter_i32(glow::TEXTURE_2D, glow::TEXTURE_WRAP_T, glow::CLAMP_TO_EDGE as i32);
    gl.bind_texture(glow::TEXTURE_2D, None);
    Ok(tex)
}

impl Gpu {
    unsafe fn new(gl: &glow::Context, model: &ModelData) -> Result<Self, String> {
        let mut guard = GlCleanup::new(gl);
        let program = guard.program(compile_program(gl, VS, FS)?);
        let shadow_program = guard.program(compile_program(gl, VS, SHADOW_FS)?);
        let fx_program = guard.program(compile_program(gl, FX_VS, FX_FS)?);
        let bg_program = guard.program(compile_program(gl, QUAD_VS, BG_FS)?);
        let ssao_program = guard.program(compile_program(gl, QUAD_VS, SSAO_FS)?);
        let bloom_program = guard.program(compile_program(gl, QUAD_VS, BLOOM_FS)?);
        let composite_program = guard.program(compile_program(gl, QUAD_VS, COMPOSITE_FS)?);
        let present_program = guard.program(compile_program(gl, QUAD_VS, PRESENT_FS)?);
        let empty_vao = guard.vao(gl.create_vertex_array()?);

        let white = guard.texture(upload_texture(gl, [1, 1], &[255, 255, 255, 255])?);
        let black = guard.texture(upload_texture(gl, [1, 1], &[0, 0, 0, 255])?);
        let mut parts = Vec::new();
        for p in &model.parts {
            let vao = guard.vao(gl.create_vertex_array()?);
            gl.bind_vertex_array(Some(vao));
            let vbo = guard.buffer(gl.create_buffer()?);
            gl.bind_buffer(glow::ARRAY_BUFFER, Some(vbo));
            let vertices = p.skin.as_ref().map(|s| &s.vertices).unwrap_or(&p.vertices);
            gl.buffer_data_u8_slice(glow::ARRAY_BUFFER, as_bytes(vertices), glow::STATIC_DRAW);
            let ebo = guard.buffer(gl.create_buffer()?);
            gl.bind_buffer(glow::ELEMENT_ARRAY_BUFFER, Some(ebo));
            gl.buffer_data_u8_slice(glow::ELEMENT_ARRAY_BUFFER, as_bytes(&p.indices), glow::STATIC_DRAW);
            let stride = (s2model::VERTEX_FLOATS * 4) as i32;
            gl.enable_vertex_attrib_array(0);
            gl.vertex_attrib_pointer_f32(0, 3, glow::FLOAT, false, stride, 0);
            gl.enable_vertex_attrib_array(1);
            gl.vertex_attrib_pointer_f32(1, 3, glow::FLOAT, false, stride, 12);
            gl.enable_vertex_attrib_array(2);
            gl.vertex_attrib_pointer_f32(2, 2, glow::FLOAT, false, stride, 24);
            gl.enable_vertex_attrib_array(3);
            gl.vertex_attrib_pointer_f32(3, 4, glow::FLOAT, false, stride, 32);
            let skin = if let Some(skin) = &p.skin {
                let weights = guard.buffer(gl.create_buffer()?);
                gl.bind_buffer(glow::ARRAY_BUFFER, Some(weights));
                gl.buffer_data_u8_slice(glow::ARRAY_BUFFER, as_bytes(&skin.influences), glow::STATIC_DRAW);
                gl.enable_vertex_attrib_array(4);
                gl.vertex_attrib_pointer_f32(4,4,glow::FLOAT,false,32,0);
                gl.enable_vertex_attrib_array(5);
                gl.vertex_attrib_pointer_f32(5,4,glow::FLOAT,false,32,16);
                let texture = guard.texture(gl.create_texture()?);
                gl.active_texture(glow::TEXTURE7);
                gl.bind_texture(glow::TEXTURE_2D,Some(texture));
                let matrices = skin.palette.matrices(&[]);
                gl.tex_image_2d(glow::TEXTURE_2D,0,glow::RGBA32F as i32,4,matrices.len() as i32,0,glow::RGBA,glow::FLOAT,Some(as_bytes(&matrices)));
                gl.tex_parameter_i32(glow::TEXTURE_2D,glow::TEXTURE_MIN_FILTER,glow::NEAREST as i32);
                gl.tex_parameter_i32(glow::TEXTURE_2D,glow::TEXTURE_MAG_FILTER,glow::NEAREST as i32);
                gl.tex_parameter_i32(glow::TEXTURE_2D,glow::TEXTURE_WRAP_S,glow::CLAMP_TO_EDGE as i32);
                gl.tex_parameter_i32(glow::TEXTURE_2D,glow::TEXTURE_WRAP_T,glow::CLAMP_TO_EDGE as i32);
                gl.active_texture(glow::TEXTURE0);
                Some((skin.palette.clone(),texture,weights))
            } else { None };
            gl.bind_vertex_array(None);

            let (texture, owns_texture) = match &p.color_tex {
                Some((size, px)) => (guard.texture(upload_srgb_texture(gl, *size, px)?), true),
                None => (white, false),
            };
            let normal_tex = match &p.normal_tex {
                Some((size, px)) => Some(guard.texture(upload_texture(gl, *size, px)?)),
                None => None,
            };
            let masks1_tex = match &p.masks1_tex {
                Some((size, px)) => Some(guard.texture(upload_texture(gl, *size, px)?)),
                None => None,
            };
            let masks2_tex = match &p.masks2_tex {
                Some((size, px)) => Some(guard.texture(upload_texture(gl, *size, px)?)),
                None => None,
            };
            let detail_tex = match &p.detail_tex {
                Some((size, px)) => Some(guard.texture(upload_srgb_texture(gl, *size, px)?)),
                None => None,
            };
            let detail2_tex = match &p.detail2_tex { Some((size,px)) => Some(guard.texture(upload_srgb_texture(gl,*size,px)?)), None => None };
            let specular_warp_tex = match &p.specular_warp_tex { Some((size,px)) => Some(guard.texture(upload_lookup_texture(gl,*size,px)?)), None => None };
            let diffuse_warp_tex = match &p.diffuse_warp_tex {
                Some((size, px)) => Some(guard.texture(upload_lookup_texture(gl, *size, px)?)), None => None,
            };
            let fresnel_warp_tex = match &p.fresnel_warp_tex {
                Some((size, px)) => Some(guard.texture(upload_lookup_texture(gl, *size, px)?)), None => None,
            };
            let env_map = match &p.env_map { Some(cube) => Some(guard.texture(upload_cubemap(gl,cube)?)), None => None };
            parts.push(GpuPart {
                vao,
                vbo,
                ebo,
                skin,
                count: p.indices.len() as i32,
                texture,
                owns_texture,
                normal_tex,
                masks1_tex,
                masks2_tex,
                detail_tex,
                detail2_tex,
                specular_warp_tex,
                diffuse_warp_tex,
                fresnel_warp_tex,
                env_map,
                mat: p.mat.clone(),
            });
        }

        let fx_vao = guard.vao(gl.create_vertex_array()?);
        let fx_vbo = guard.buffer(gl.create_buffer()?);
        let fx_ebo = guard.buffer(gl.create_buffer()?);
        gl.bind_vertex_array(Some(fx_vao));
        gl.bind_buffer(glow::ARRAY_BUFFER, Some(fx_vbo));
        gl.bind_buffer(glow::ELEMENT_ARRAY_BUFFER, Some(fx_ebo));
        let fx_stride = (preview_fx::FX_VERTEX_FLOATS * 4) as i32;
        gl.enable_vertex_attrib_array(0);
        gl.vertex_attrib_pointer_f32(0, 3, glow::FLOAT, false, fx_stride, 0);
        gl.enable_vertex_attrib_array(1);
        gl.vertex_attrib_pointer_f32(1, 2, glow::FLOAT, false, fx_stride, 12);
        gl.enable_vertex_attrib_array(2);
        gl.vertex_attrib_pointer_f32(2, 4, glow::FLOAT, false, fx_stride, 20);
        gl.enable_vertex_attrib_array(3);
        gl.vertex_attrib_pointer_f32(3, 3, glow::FLOAT, false, fx_stride, 36);
        gl.enable_vertex_attrib_array(4);
        gl.vertex_attrib_pointer_f32(4, 2, glow::FLOAT, false, fx_stride, 48);
        gl.bind_vertex_array(None);

        let fx_repeat_sampler = guard.sampler(gl.create_sampler()?);
        gl.sampler_parameter_i32(fx_repeat_sampler,glow::TEXTURE_WRAP_S,glow::REPEAT as i32);
        gl.sampler_parameter_i32(fx_repeat_sampler,glow::TEXTURE_WRAP_T,glow::REPEAT as i32);
        gl.sampler_parameter_i32(fx_repeat_sampler,glow::TEXTURE_MIN_FILTER,glow::LINEAR as i32);
        gl.sampler_parameter_i32(fx_repeat_sampler,glow::TEXTURE_MAG_FILTER,glow::LINEAR as i32);

        let mut fx_textures = Vec::with_capacity(model.fx.textures.len());
        for t in &model.fx.textures {
            fx_textures.push(guard.texture(upload_fx_texture(gl, t.size, &t.rgba, t.repeat_v, t.max_mip_level)?));
        }

        let shadow=if model.wardrobe.is_some() {
            match ShadowMap::new(gl) {
                Ok(shadow)=>Some(shadow),
                Err(error)=>{eprintln!("Preview shadows unavailable: {error}");None}
            }
        } else {None};

        let locs = GpuLocs {
            hero: HeroLocs::load(gl, program),
            fx: FxLocs::load(gl, fx_program),
            shadow: ShadowLocs {
                mvp: gl.get_uniform_location(shadow_program, "u_mvp"),
                tex: gl.get_uniform_location(shadow_program, "u_tex"),
                bones: gl.get_uniform_location(shadow_program, "u_bones"),
                has_skin: gl.get_uniform_location(shadow_program, "u_has_skin"),
                alpha_cutoff: gl.get_uniform_location(shadow_program, "u_alpha_cutoff"),
                uv_scale: gl.get_uniform_location(shadow_program, "u_uv_scale"),
                uv_offset: gl.get_uniform_location(shadow_program, "u_uv_offset"),
            },
            ssao: SsaoLocs {
                vp: gl.get_uniform_location(ssao_program, "u_vp"),
                inv_vp: gl.get_uniform_location(ssao_program, "u_inv_vp"),
                depth_projection: gl.get_uniform_location(ssao_program, "u_depth_projection"),
                s2_unit_scale: gl.get_uniform_location(ssao_program, "u_s2_unit_scale"),
                depth: gl.get_uniform_location(ssao_program, "u_depth"),
                normal: gl.get_uniform_location(ssao_program, "u_normal"),
                ssao: gl.get_uniform_location(ssao_program, "u_ssao"),
                pass: gl.get_uniform_location(ssao_program, "u_pass"),
                texel: gl.get_uniform_location(ssao_program, "u_texel"),
            },
            bloom: BloomLocs {
                tex: gl.get_uniform_location(bloom_program, "u_tex"),
                pass: gl.get_uniform_location(bloom_program, "u_pass"),
                texel: gl.get_uniform_location(bloom_program, "u_texel"),
            },
            composite: CompositeLocs {
                scene: gl.get_uniform_location(composite_program, "u_scene"),
                bloom: gl.get_uniform_location(composite_program, "u_bloom"),
                ssao: gl.get_uniform_location(composite_program, "u_ssao"),
                normal: gl.get_uniform_location(composite_program, "u_normal"),
                has_ssao: gl.get_uniform_location(composite_program, "u_has_ssao"),
            },
            present_post: gl.get_uniform_location(present_program, "u_post"),
        };

        guard.commit();
        Ok(Self {
            program,
            shadow_program,
            shadow,
            wardrobe: model.wardrobe.clone(),
            light_frame: IDENTITY,
            white,
            black,
            parts,
            fx_program,
            fx_vao,
            fx_repeat_sampler,
            fx_vbo,
            fx_ebo,
            fx_textures,
            bg_program,
            ssao_program,
            bloom_program,
            composite_program,
            present_program,
            empty_vao,
            locs,
            post: None,
            post_failed: false,
            destroyed: false,
        })
    }

    unsafe fn ensure_post(&mut self, gl: &glow::Context, w: i32, h: i32) -> bool {
        if self.post_failed || w < 4 || h < 4 {
            return false;
        }
        if let Some(p) = &self.post {
            if p.w == w && p.h == h {
                return true;
            }
        }
        if let Some(old) = self.post.take() {
            old.destroy(gl);
        }
        match PostFx::new(gl, w, h) {
            Ok(p) => {
                self.post = Some(p);
                true
            }
            Err(_) => {
                self.post_failed = true;
                false
            }
        }
    }

    #[allow(clippy::too_many_arguments)]
    unsafe fn draw_hero(
        &self,
        gl: &glow::Context,
        mvp: &Mat4,
        model: &Mat4,
        light: [f32; 3],
        view: [f32; 3],
        fx_lights: &[FxLight],
        time: f32,
        hdr: bool,
    ) {
        let hdr_i = if hdr { 1 } else { 0 };
        gl.enable(glow::DEPTH_TEST);
        gl.depth_func(glow::LESS);
        gl.depth_mask(true);
        gl.clear_depth_f32(1.0);
        gl.clear(glow::DEPTH_BUFFER_BIT);
        gl.disable(glow::CULL_FACE);
        gl.disable(glow::BLEND);

        gl.use_program(Some(self.program));
        let hl = &self.locs.hero;
        gl.uniform_matrix_4_f32_slice(hl.mvp.as_ref(), false, mvp);
        gl.uniform_matrix_4_f32_slice(hl.model.as_ref(), false, model);
        gl.uniform_3_f32(hl.light.as_ref(), light[0], light[1], light[2]);
        gl.uniform_3_f32(hl.view.as_ref(), view[0], view[1], view[2]);
        gl.uniform_1_i32(hl.tex.as_ref(), 0);
        gl.uniform_1_i32(hl.norm.as_ref(), 1);
        gl.uniform_1_i32(hl.masks1.as_ref(), 2);
        gl.uniform_1_i32(hl.masks2.as_ref(), 3);
        gl.uniform_1_i32(hl.detail.as_ref(), 4);
        gl.uniform_1_i32(hl.diffuse_warp.as_ref(), 5);
        gl.uniform_1_i32(hl.fresnel_warp.as_ref(), 6);
        gl.uniform_1_i32(hl.env_map.as_ref(), 8);
        gl.uniform_1_i32(hl.specular_warp.as_ref(), 9);
        gl.uniform_1_i32(hl.detail2.as_ref(), 10);
        let shadow_matrix = self.wardrobe.as_ref().and_then(|preset| light_shadow_matrix(&preset.light, model, &self.light_frame));
        gl.uniform_1_i32(hl.has_shadow.as_ref(), i32::from(self.shadow.is_some() && shadow_matrix.is_some()));
        gl.uniform_1_i32(hl.shadow_map.as_ref(), 11);
        if let Some(matrix) = shadow_matrix {
            gl.uniform_matrix_4_f32_slice(hl.shadow_matrix.as_ref(), false, &matrix);
        }
        gl.active_texture(glow::TEXTURE11);
        gl.bind_texture(glow::TEXTURE_2D, self.shadow.as_ref().map(|s| s.depth));
        gl.uniform_1_f32(hl.time.as_ref(), time);
        gl.uniform_1_i32(hl.hdr.as_ref(), hdr_i);
        let rotation = [
            self.light_frame[0], self.light_frame[1], self.light_frame[2],
            self.light_frame[4], self.light_frame[5], self.light_frame[6],
            self.light_frame[8], self.light_frame[9], self.light_frame[10],
        ];
        gl.uniform_matrix_3_f32_slice(hl.light_rotation.as_ref(), false, &rotation);
        let model_scale = dot([model[0], model[1], model[2]], [model[0], model[1], model[2]]).sqrt();
        let s2_unit_scale = 0.0254 * model_scale;
        gl.uniform_1_f32(hl.s2_unit_scale.as_ref(), s2_unit_scale);
        let light_count = fx_lights.len().min(MAX_FX_LIGHTS);
        gl.uniform_1_i32(hl.point_light_count.as_ref(), light_count as i32);
        if light_count > 0 {
            let mut pos_rad = [0.0f32; MAX_FX_LIGHTS * 4];
            let mut col_fall = [0.0f32; MAX_FX_LIGHTS * 4];
            for (i, fl) in fx_lights.iter().take(MAX_FX_LIGHTS).enumerate() {
                let wp = [
                    model[0] * fl.pos[0] + model[4] * fl.pos[1] + model[8] * fl.pos[2] + model[12],
                    model[1] * fl.pos[0] + model[5] * fl.pos[1] + model[9] * fl.pos[2] + model[13],
                    model[2] * fl.pos[0] + model[6] * fl.pos[1] + model[10] * fl.pos[2] + model[14],
                ];
                pos_rad[i * 4] = wp[0];
                pos_rad[i * 4 + 1] = wp[1];
                pos_rad[i * 4 + 2] = wp[2];
                pos_rad[i * 4 + 3] = (fl.radius * model_scale).max(1e-4);
                col_fall[i * 4] = fl.color[0];
                col_fall[i * 4 + 1] = fl.color[1];
                col_fall[i * 4 + 2] = fl.color[2];
                col_fall[i * 4 + 3] = fl.falloff_width.max(1e-4);
            }
            gl.uniform_4_f32_slice(hl.point_light_pos_rad.as_ref(), &pos_rad[..light_count * 4]);
            gl.uniform_4_f32_slice(hl.point_light_col_falloff.as_ref(), &col_fall[..light_count * 4]);
        }
        if let Some(preset) = &self.wardrobe {
            let sun = preset.light.color.map(|v| srgb_channel_to_linear(v) * preset.light.scale);
            let ambient = preset.ambient.color.map(srgb_channel_to_linear);
            let direction = transform_direction(&self.light_frame, crate::s2wardrobe::direction_to_gltf(preset.ambient.direction_s2));
            let shadow_fill = preset.shadow_color.map(srgb_channel_to_linear);
            gl.uniform_3_f32(hl.sun_color.as_ref(), sun[0], sun[1], sun[2]);
            gl.uniform_3_f32(hl.ambient_direction.as_ref(), direction[0], direction[1], direction[2]);
            gl.uniform_3_f32(hl.ambient_directional_color.as_ref(), ambient[0], ambient[1], ambient[2]);
            gl.uniform_1_f32(hl.ambient_directional_strength.as_ref(), preset.ambient.scale);
            gl.uniform_3_f32(hl.ambient_top_color.as_ref(), shadow_fill[0], shadow_fill[1], shadow_fill[2]);
            gl.uniform_3_f32(hl.ambient_bottom_color.as_ref(), shadow_fill[0], shadow_fill[1], shadow_fill[2]);
            gl.uniform_1_f32(hl.ambient_strength.as_ref(), preset.shadow_scale);
            gl.uniform_1_f32(hl.cloud_occlusion.as_ref(), 0.0);
        } else {
            let fh = crate::s2wardrobe::FALLBACK_HEMISPHERE;
            gl.uniform_3_f32(hl.ambient_top_color.as_ref(), fh[0], fh[1], fh[2]);
            gl.uniform_3_f32(hl.ambient_bottom_color.as_ref(), fh[0], fh[1], fh[2]);
            gl.uniform_1_f32(hl.ambient_strength.as_ref(), 1.0);
            gl.uniform_1_f32(hl.cloud_occlusion.as_ref(), 1.0);
        }

        let rim_scene = self.wardrobe.as_ref().map(|p| p.ambient.color.map(srgb_channel_to_linear)).unwrap_or([0.16, 0.18, 0.22]);
        for p in &self.parts {
            let m = &p.mat;
            if m.fully_cloaked { continue; }
            if m.render_backfaces { gl.disable(glow::CULL_FACE); }
            else { gl.enable(glow::CULL_FACE); gl.cull_face(glow::BACK); gl.front_face(glow::CCW); }
            let rim = std::array::from_fn::<_, 3, _>(|i| {
                let linear = srgb_channel_to_linear(m.rim_color[i]);
                linear * m.rim_scale * rim_scene[i]
            });
            gl.uniform_3_f32(hl.global_rim_color.as_ref(), rim[0], rim[1], rim[2]);
            gl.uniform_1_i32(hl.has_skin.as_ref(), i32::from(p.skin.is_some()));
            gl.uniform_1_i32(hl.bones.as_ref(), 7);
            gl.active_texture(glow::TEXTURE7);
            gl.bind_texture(glow::TEXTURE_2D, p.skin.as_ref().map(|s| s.1).or(Some(self.white)));
            if m.additive {
                if hdr { gl.draw_buffers(&[glow::COLOR_ATTACHMENT0, glow::COLOR_ATTACHMENT1]); }
                gl.enable(glow::BLEND);
                gl.blend_func(glow::SRC_ALPHA, glow::ONE);
                gl.depth_mask(false);
            } else if m.translucent {
                if hdr { gl.draw_buffers(&[glow::COLOR_ATTACHMENT0, glow::COLOR_ATTACHMENT1]); }
                gl.enable(glow::BLEND);
                gl.blend_func(glow::SRC_ALPHA, glow::ONE_MINUS_SRC_ALPHA);
                gl.depth_mask(false);
            } else {
                if hdr { gl.draw_buffers(&[glow::COLOR_ATTACHMENT0, glow::COLOR_ATTACHMENT1, glow::COLOR_ATTACHMENT2]); }
                gl.disable(glow::BLEND);
                gl.depth_mask(true);
            }

            gl.active_texture(glow::TEXTURE0);
            gl.bind_texture(glow::TEXTURE_2D, Some(p.texture));
            gl.active_texture(glow::TEXTURE1);
            gl.bind_texture(glow::TEXTURE_2D, Some(p.normal_tex.unwrap_or(self.white)));
            gl.active_texture(glow::TEXTURE2);
            gl.bind_texture(glow::TEXTURE_2D, Some(p.masks1_tex.unwrap_or(self.black)));
            gl.active_texture(glow::TEXTURE3);
            gl.bind_texture(glow::TEXTURE_2D, Some(p.masks2_tex.unwrap_or(self.white)));
            gl.active_texture(glow::TEXTURE4);
            gl.bind_texture(glow::TEXTURE_2D, Some(p.detail_tex.unwrap_or(self.black)));
            gl.active_texture(glow::TEXTURE5);
            gl.bind_texture(glow::TEXTURE_2D, Some(p.diffuse_warp_tex.unwrap_or(self.white)));
            gl.active_texture(glow::TEXTURE6);
            gl.bind_texture(glow::TEXTURE_2D, Some(p.fresnel_warp_tex.unwrap_or(self.white)));
            gl.active_texture(glow::TEXTURE8);
            gl.bind_texture(glow::TEXTURE_CUBE_MAP, p.env_map);
            gl.uniform_1_i32(hl.has_env_map.as_ref(), i32::from(p.env_map.is_some()));
            gl.active_texture(glow::TEXTURE9);
            gl.bind_texture(glow::TEXTURE_2D, Some(p.specular_warp_tex.unwrap_or(self.white)));
            gl.active_texture(glow::TEXTURE10);
            gl.bind_texture(glow::TEXTURE_2D, Some(p.detail2_tex.unwrap_or(self.black)));
            gl.uniform_1_i32(hl.has_specular_warp.as_ref(), i32::from(p.specular_warp_tex.is_some()));
            gl.uniform_1_i32(hl.has_detail2.as_ref(), i32::from(p.detail2_tex.is_some()));
            for &(name, value) in &m.shader_floats {
                if let Some(loc) = hl.extra.get(name) {
                    gl.uniform_1_f32(Some(loc), value);
                }
            }
            for &(name, value) in &m.shader_flags {
                if let Some(loc) = hl.extra.get(name) {
                    gl.uniform_1_i32(Some(loc), value);
                }
            }
            for &(name, value) in &m.shader_vectors {
                if let Some(loc) = hl.extra.get(name) {
                    if matches!(name, "u_detail2_scale" | "u_detail2_scroll") {
                        gl.uniform_2_f32(Some(loc), value[0], value[1]);
                    } else {
                        gl.uniform_3_f32(Some(loc), value[0], value[1], value[2]);
                    }
                }
            }

            gl.uniform_1_i32(hl.has_norm.as_ref(), i32::from(p.normal_tex.is_some()));
            gl.uniform_1_i32(hl.has_masks1.as_ref(), i32::from(p.masks1_tex.is_some()));
            gl.uniform_1_i32(hl.has_masks2.as_ref(), i32::from(p.masks2_tex.is_some()));
            gl.uniform_1_i32(hl.has_detail.as_ref(), i32::from(p.detail_tex.is_some()));
            gl.uniform_1_f32(hl.alpha_cutoff.as_ref(), m.alpha_cutoff);
            gl.uniform_1_f32(hl.self_illum_blend.as_ref(), m.self_illum_blend_to_full);
            gl.uniform_1_f32(hl.bloom_scale.as_ref(), m.bloom_scale);
            gl.uniform_1_f32(hl.bloom_shift.as_ref(), m.bloom_shift);
            gl.uniform_3_f32(hl.bloom_color.as_ref(), m.bloom_color[0], m.bloom_color[1], m.bloom_color[2]);
            gl.uniform_1_f32(hl.spec_scale.as_ref(), m.spec_scale);
            gl.uniform_1_f32(hl.spec_exp.as_ref(), m.spec_exp);
            gl.uniform_3_f32(hl.spec_color.as_ref(), m.spec_color[0], m.spec_color[1], m.spec_color[2]);
            gl.uniform_2_f32(hl.detail_scale.as_ref(), m.detail_scale[0], m.detail_scale[1]);
            gl.uniform_2_f32(hl.detail_scroll.as_ref(), m.detail_scroll[0], m.detail_scroll[1]);
            gl.uniform_1_f32(hl.detail_blend.as_ref(), m.detail_blend);
            gl.uniform_1_f32(hl.detail_blend_to_full.as_ref(), m.detail_blend_to_full);
            gl.uniform_1_i32(hl.detail_mode.as_ref(), m.detail_mode);
            gl.uniform_1_f32(hl.metal_blend.as_ref(), m.metal_blend_to_full);
            gl.uniform_1_f32(hl.tint_base_blend.as_ref(), m.tint_by_base_blend);
            gl.uniform_3_f32(hl.tint_color.as_ref(), m.tint_color[0], m.tint_color[1], m.tint_color[2]);
            gl.uniform_1_f32(hl.opacity_scale.as_ref(), m.opacity_scale);
            gl.uniform_1_f32(hl.shadow_bias.as_ref(), m.shadow_bias);
            gl.uniform_2_f32(hl.uv_scale.as_ref(), m.tex_coord_scale[0], m.tex_coord_scale[1]);
            gl.uniform_2_f32(hl.uv_offset.as_ref(), m.tex_coord_offset[0], m.tex_coord_offset[1]);
            gl.uniform_1_i32(hl.translucent.as_ref(), i32::from(m.translucent || m.additive));
            gl.uniform_1_f32(hl.ambient_scale.as_ref(), m.ambient_scale);
            gl.uniform_1_i32(hl.has_diffuse_warp.as_ref(), i32::from(p.diffuse_warp_tex.is_some()));
            gl.uniform_1_i32(hl.has_fresnel_warp.as_ref(), i32::from(p.fresnel_warp_tex.is_some()));

            gl.bind_vertex_array(Some(p.vao));
            gl.draw_elements(glow::TRIANGLES, p.count, glow::UNSIGNED_INT, 0);
        }

        gl.depth_mask(true);
        gl.disable(glow::BLEND);
        gl.active_texture(glow::TEXTURE0);
    }

    #[allow(clippy::too_many_arguments)]
    unsafe fn draw_fx(
        &self,
        gl: &glow::Context,
        mvp: &Mat4,
        model: &Mat4,
        view: [f32; 3],
        fx_batches: &[FxBatch],
        hdr: bool,
        depth_projection: [f32; 2],
        has_scene_depth: bool,
        bloom_only_pass: bool,
        additive_bloom_gain: f32,
    ) {
        if fx_batches.is_empty() || self.fx_textures.is_empty() {
            return;
        }
        if !fx_batches.iter().any(|b| b.bloom_only == bloom_only_pass) {
            return;
        }
        let hdr_i = if hdr { 1 } else { 0 };
        if has_scene_depth {
            if let Some(post) = &self.post {
                gl.active_texture(glow::TEXTURE4);
                gl.bind_texture(glow::TEXTURE_2D, Some(post.particle_depth));
            }
        }
        gl.active_texture(glow::TEXTURE0);
        gl.enable(glow::DEPTH_TEST);
        gl.depth_func(glow::LESS);
        gl.depth_mask(false);
        gl.enable(glow::BLEND);
        gl.disable(glow::CULL_FACE);
        gl.use_program(Some(self.fx_program));
        let fl = &self.locs.fx;
        gl.uniform_matrix_4_f32_slice(fl.fx_model.as_ref(), false, model);
        gl.uniform_3_f32(fl.fx_eye.as_ref(), view[0], view[1], view[2]);
        gl.uniform_2_f32(fl.depth_projection.as_ref(), depth_projection[0], depth_projection[1]);
        gl.uniform_1_i32(fl.scene_depth.as_ref(), 4);
        gl.uniform_1_i32(fl.has_scene_depth.as_ref(), i32::from(has_scene_depth));
        gl.uniform_matrix_4_f32_slice(fl.mvp.as_ref(), false, mvp);
        gl.uniform_1_i32(fl.tex.as_ref(), 0);
        for (i, loc) in fl.layer_tex.iter().enumerate() {
            gl.uniform_1_i32(loc.as_ref(), (i + 1) as i32);
        }
        gl.uniform_1_i32(fl.hdr.as_ref(), hdr_i);
        gl.uniform_1_f32(fl.fx_bloom_gain.as_ref(), if additive_bloom_gain > 0.0 { additive_bloom_gain } else { 1.0 });
        gl.bind_vertex_array(Some(self.fx_vao));
        gl.bind_buffer(glow::ARRAY_BUFFER, Some(self.fx_vbo));
        gl.bind_buffer(glow::ELEMENT_ARRAY_BUFFER, Some(self.fx_ebo));
        let scale = (model[0] * model[0] + model[1] * model[1] + model[2] * model[2]).sqrt();
        for b in fx_batches {
            if additive_bloom_gain > 0.0 {
                if b.bloom_only || b.blend != BlendMode::Add {
                    continue;
                }
            } else if b.bloom_only != bloom_only_pass {
                continue;
            }
            gl.uniform_3_f32(fl.depth_offset.as_ref(), b.depth_offset[0], b.depth_offset[1], b.depth_offset[2]);
            let [min, max] = b.depth_feather.unwrap_or([0.0; 2]);
            gl.uniform_2_f32(fl.feather.as_ref(), min * scale, max * scale);
            let layer_n = b.texture_layers.len().min(3);
            gl.uniform_1_i32(fl.layer_count.as_ref(), layer_n as i32);
            for (i, layer) in b.texture_layers.iter().take(3).enumerate() {
                gl.active_texture(glow::TEXTURE1 + i as u32);
                gl.bind_texture(glow::TEXTURE_2D, self.fx_textures.get(layer.texture_idx).copied());
                gl.bind_sampler(i as u32 + 1, Some(self.fx_repeat_sampler));
                gl.uniform_4_f32(fl.layer_uv[i].as_ref(), layer.scale[0], layer.scale[1], layer.offset[0], layer.offset[1]);
                gl.uniform_2_f32(fl.layer_rotation[i].as_ref(), layer.rotation.cos(), layer.rotation.sin());
                gl.uniform_2_i32(fl.layer_mix[i].as_ref(), layer.mix.channels, layer.mix.blend);
                gl.uniform_1_i32(fl.layer_order[i].as_ref(), layer.order as i32);
                gl.uniform_1_f32(fl.layer_blend[i].as_ref(), layer.blend);
                gl.uniform_2_f32(fl.layer_zoom[i].as_ref(), f32::from(layer.zoom.is_some()), layer.zoom.unwrap_or(0.0));
            }
            gl.active_texture(glow::TEXTURE0);
            gl.uniform_2_i32(fl.base_mix.as_ref(), b.base_mix.channels, b.base_mix.blend);
            gl.uniform_1_i32(fl.base_enabled.as_ref(), i32::from(b.base_enabled));
            gl.uniform_1_i32(fl.gradient_count.as_ref(), b.gradient.as_ref().map(|g| g.stops.len().min(16) as i32).unwrap_or(0));
            if let Some(gradient) = &b.gradient {
                gl.uniform_1_i32(fl.gradient_order.as_ref(), gradient.order as i32);
                gl.uniform_2_i32(fl.gradient_mix.as_ref(), gradient.mix.channels, gradient.mix.blend);
                gl.uniform_1_i32(fl.gradient_first.as_ref(), i32::from(gradient.first));
                gl.uniform_1_i32(fl.gradient_lookup.as_ref(), i32::from(gradient.lookup));
                gl.uniform_2_f32(fl.gradient_axis.as_ref(), gradient.rotation.cos(), gradient.rotation.sin());
                let count = gradient.stops.len().min(16);
                let mut positions = [0.0f32; 16];
                let mut colors = [0.0f32; 64];
                for (i, &(pos, col)) in gradient.stops.iter().take(count).enumerate() {
                    positions[i] = pos;
                    colors[i * 4..i * 4 + 4].copy_from_slice(&col);
                }
                gl.uniform_1_f32_slice(fl.gradient_pos.as_ref(), &positions[..count]);
                gl.uniform_4_f32_slice(fl.gradient_color.as_ref(), &colors[..count * 4]);
            }
            gl.uniform_1_i32(fl.rope_tile.as_ref(), i32::from(b.rope_rect.is_some()));
            if let Some([u0, v0, u1, v1]) = b.rope_rect {
                gl.uniform_4_f32(fl.rope_rect.as_ref(), u0, v0, u1, v1);
            }
            if b.blend == BlendMode::Mod2X {
                gl.blend_func(glow::DST_COLOR, glow::SRC_COLOR);
                gl.uniform_1_i32(fl.is_mod2x.as_ref(), 1);
                gl.uniform_1_f32(fl.blend_ctrl.as_ref(), 0.0);
            } else {
                gl.blend_func(glow::ONE, glow::ONE_MINUS_SRC_ALPHA);
                gl.uniform_1_i32(fl.is_mod2x.as_ref(), 0);
                gl.uniform_1_f32(fl.blend_ctrl.as_ref(), b.blend.blend_ctrl());
            }
            let tex = self.fx_textures.get(b.texture_idx).copied().unwrap_or(self.fx_textures[0]);
            gl.bind_texture(glow::TEXTURE_2D, Some(tex));
            gl.buffer_data_u8_slice(glow::ARRAY_BUFFER, as_bytes(&b.vertices), glow::STREAM_DRAW);
            gl.buffer_data_u8_slice(glow::ELEMENT_ARRAY_BUFFER, as_bytes(&b.indices), glow::STREAM_DRAW);
            gl.draw_elements(glow::TRIANGLES, b.indices.len() as i32, glow::UNSIGNED_INT, 0);
        }
        gl.depth_mask(true);
        for unit in 1..=3 { gl.bind_sampler(unit,None); }
        gl.blend_func(glow::SRC_ALPHA, glow::ONE_MINUS_SRC_ALPHA);
        gl.disable(glow::BLEND);
    }

    unsafe fn draw_shadow(&self, gl: &glow::Context, model: &Mat4) {
        let Some((shadow,matrix))=self.shadow.as_ref().zip(self.wardrobe.as_ref().and_then(|p|light_shadow_matrix(&p.light,model,&self.light_frame))) else {return};
        let offset_on=gl.is_enabled(glow::POLYGON_OFFSET_FILL);
        let offset_factor=gl.get_parameter_f32(glow::POLYGON_OFFSET_FACTOR);
        let offset_units=gl.get_parameter_f32(glow::POLYGON_OFFSET_UNITS);
        gl.bind_framebuffer(glow::FRAMEBUFFER,Some(shadow.fbo));
        gl.viewport(0,0,SHADOW_SIZE,SHADOW_SIZE);
        gl.disable(glow::SCISSOR_TEST);
        gl.enable(glow::DEPTH_TEST);
        gl.depth_func(glow::LESS);
        gl.depth_mask(true);
        gl.clear_depth_f32(1.0);
        gl.clear(glow::DEPTH_BUFFER_BIT);
        gl.disable(glow::BLEND);
        gl.enable(glow::POLYGON_OFFSET_FILL);
        gl.polygon_offset(1.0,1.0);
        gl.use_program(Some(self.shadow_program));
        let sl = &self.locs.shadow;
        gl.uniform_matrix_4_f32_slice(sl.mvp.as_ref(), false, &mul(&matrix, model));
        gl.uniform_1_i32(sl.tex.as_ref(), 0);
        gl.uniform_1_i32(sl.bones.as_ref(), 7);
        for part in &self.parts {
            if part.mat.fully_cloaked || part.mat.translucent || part.mat.additive { continue; }
            if part.mat.render_backfaces { gl.disable(glow::CULL_FACE); }
            else { gl.enable(glow::CULL_FACE); gl.cull_face(glow::BACK); gl.front_face(glow::CCW); }
            gl.uniform_1_i32(sl.has_skin.as_ref(), i32::from(part.skin.is_some()));
            gl.uniform_1_f32(sl.alpha_cutoff.as_ref(), part.mat.alpha_cutoff);
            gl.uniform_2_f32(sl.uv_scale.as_ref(), part.mat.tex_coord_scale[0], part.mat.tex_coord_scale[1]);
            gl.uniform_2_f32(sl.uv_offset.as_ref(), part.mat.tex_coord_offset[0], part.mat.tex_coord_offset[1]);
            gl.active_texture(glow::TEXTURE0);
            gl.bind_texture(glow::TEXTURE_2D,Some(part.texture));
            gl.active_texture(glow::TEXTURE7);
            gl.bind_texture(glow::TEXTURE_2D,part.skin.as_ref().map(|s|s.1).or(Some(self.white)));
            gl.bind_vertex_array(Some(part.vao));
            gl.draw_elements(glow::TRIANGLES,part.count,glow::UNSIGNED_INT,0);
        }
        gl.polygon_offset(offset_factor,offset_units);
        if !offset_on {gl.disable(glow::POLYGON_OFFSET_FILL);}
    }

    #[allow(clippy::too_many_arguments)]
    unsafe fn paint(
        &mut self,
        gl: &glow::Context,
        info: &egui::PaintCallbackInfo,
        mvp: &Mat4,
        vp_mat: &Mat4,
        inv_vp: &Mat4,
        model: &Mat4,
        light: [f32; 3],
        view: [f32; 3],
        fx_batches: &[FxBatch],
        fx_lights: &[FxLight],
        time: f32,
        worlds: &[Vec<Mat4>],
        camera_direction: [f32;3],
        depth_projection: [f32;2],
    ) {
        if self.destroyed {
            return;
        }
        let vp = info.viewport_in_pixels();
        let prev_fbo = std::num::NonZeroU32::new(gl.get_parameter_i32(glow::DRAW_FRAMEBUFFER_BINDING) as u32)
            .map(glow::NativeFramebuffer);
        let scissor_on = gl.is_enabled(glow::SCISSOR_TEST);
        let seamless_cubes = gl.is_enabled(glow::TEXTURE_CUBE_MAP_SEAMLESS);
        gl.enable(glow::TEXTURE_CUBE_MAP_SEAMLESS);
        gl.use_program(Some(self.program));
        gl.uniform_3_f32(self.locs.hero.camera_direction.as_ref(), camera_direction[0], camera_direction[1], camera_direction[2]);
        gl.active_texture(glow::TEXTURE7);
        for part in &self.parts {
            if let Some((palette,texture,_)) = &part.skin {
                let matrices = palette.matrices(worlds);
                if !matrices.is_empty() {
                    gl.bind_texture(glow::TEXTURE_2D,Some(*texture));
                    gl.tex_sub_image_2d(glow::TEXTURE_2D,0,0,0,4,matrices.len() as i32,glow::RGBA,glow::FLOAT,glow::PixelUnpackData::Slice(as_bytes(&matrices)));
                }
            }
        }

        // Bone palettes are uploaded once and shared by shadow/visible passes.
        self.draw_shadow(gl,model);
        gl.bind_framebuffer(glow::FRAMEBUFFER,prev_fbo);
        gl.viewport(vp.left_px,vp.from_bottom_px,vp.width_px,vp.height_px);
        if scissor_on {gl.enable(glow::SCISSOR_TEST);}

        if self.ensure_post(gl, vp.width_px, vp.height_px) {
            let post = self.post.as_ref().unwrap();
            let srgb_was_on = gl.is_enabled(glow::FRAMEBUFFER_SRGB);
            // 1. Render backdrop + Dota 2 hero model
            //    (MRT: rtOutputColorFP16 + hero self-illum bloom + world normals).
            gl.bind_framebuffer(glow::FRAMEBUFFER, Some(post.hdr_fbo));
            gl.draw_buffers(&[glow::COLOR_ATTACHMENT0, glow::COLOR_ATTACHMENT1, glow::COLOR_ATTACHMENT2]);
            gl.disable(glow::SCISSOR_TEST);
            gl.viewport(0, 0, post.w, post.h);
            gl.disable(glow::DEPTH_TEST);
            gl.disable(glow::BLEND);
            gl.use_program(Some(self.bg_program));
            gl.bind_vertex_array(Some(self.empty_vao));
            gl.draw_arrays(glow::TRIANGLES, 0, 3);

            self.draw_hero(gl, mvp, model, light, view, fx_lights, time, true);

            // Snapshot hero depth once for half-res SSAO and depth-feathered particle renderers.
            gl.active_texture(glow::TEXTURE4);
            gl.bind_texture(glow::TEXTURE_2D, Some(post.particle_depth));
            gl.copy_tex_sub_image_2d(glow::TEXTURE_2D, 0, 0, 0, 0, 0, post.w, post.h);
            gl.active_texture(glow::TEXTURE0);
            let has_scene_depth = fx_batches.iter().any(|b| b.depth_feather.is_some());

            // 2. EffectsBloom pass (m_bOnlyRenderInEffectsBloomPass + soft bloom from bright
            //    additive HDR particles like wing orbs, chest heart, and foot flames).
            let has_bloom_only = fx_batches.iter().any(|b| b.bloom_only);
            let has_add_fx = fx_batches.iter().any(|b| !b.bloom_only && b.blend == BlendMode::Add);
            if has_bloom_only || has_add_fx {
                gl.draw_buffers(&[glow::COLOR_ATTACHMENT1]);
                if has_bloom_only {
                    self.draw_fx(gl, mvp, model, view, fx_batches, true, depth_projection, has_scene_depth, true, 0.0);
                }
                if has_add_fx {
                    self.draw_fx(gl, mvp, model, view, fx_batches, true, depth_projection, has_scene_depth, false, 0.28);
                }
                gl.draw_buffers(&[glow::COLOR_ATTACHMENT0, glow::COLOR_ATTACHMENT1, glow::COLOR_ATTACHMENT2]);
            }

            // 2b. Half-resolution Dota 2 SSAO + 5-tap separable bilateral depth/normal blur (client.dll 0x18263f980).
            gl.disable(glow::DEPTH_TEST);
            gl.disable(glow::BLEND);
            gl.use_program(Some(self.ssao_program));
            let s2_unit_scale = 0.0254 * dot([model[0], model[1], model[2]], [model[0], model[1], model[2]]).sqrt();
            let ssaol = &self.locs.ssao;
            gl.uniform_matrix_4_f32_slice(ssaol.vp.as_ref(), false, vp_mat);
            gl.uniform_matrix_4_f32_slice(ssaol.inv_vp.as_ref(), false, inv_vp);
            gl.uniform_2_f32(ssaol.depth_projection.as_ref(), depth_projection[0], depth_projection[1]);
            gl.uniform_1_f32(ssaol.s2_unit_scale.as_ref(), s2_unit_scale);
            gl.uniform_1_i32(ssaol.depth.as_ref(), 0);
            gl.uniform_1_i32(ssaol.normal.as_ref(), 1);
            gl.uniform_1_i32(ssaol.ssao.as_ref(), 2);
            gl.active_texture(glow::TEXTURE0);
            gl.bind_texture(glow::TEXTURE_2D, Some(post.particle_depth));
            gl.active_texture(glow::TEXTURE1);
            gl.bind_texture(glow::TEXTURE_2D, Some(post.normal_tex));
            gl.bind_vertex_array(Some(self.empty_vao));
            gl.viewport(0, 0, post.ssao_w, post.ssao_h);
            let stx = 1.0 / post.ssao_w as f32;
            let sty = 1.0 / post.ssao_h as f32;
            gl.uniform_2_f32(ssaol.texel.as_ref(), stx, sty);

            gl.bind_framebuffer(glow::FRAMEBUFFER, Some(post.ssao_fbo[0]));
            gl.uniform_1_i32(ssaol.pass.as_ref(), 0);
            gl.draw_arrays(glow::TRIANGLES, 0, 3);

            gl.active_texture(glow::TEXTURE2);
            gl.bind_framebuffer(glow::FRAMEBUFFER, Some(post.ssao_fbo[1]));
            gl.bind_texture(glow::TEXTURE_2D, Some(post.ssao_tex[0]));
            gl.uniform_1_i32(ssaol.pass.as_ref(), 1);
            gl.draw_arrays(glow::TRIANGLES, 0, 3);

            gl.bind_framebuffer(glow::FRAMEBUFFER, Some(post.ssao_fbo[0]));
            gl.bind_texture(glow::TEXTURE_2D, Some(post.ssao_tex[1]));
            gl.uniform_1_i32(ssaol.pass.as_ref(), 2);
            gl.draw_arrays(glow::TRIANGLES, 0, 3);

            gl.disable(glow::DEPTH_TEST);
            gl.disable(glow::BLEND);
            gl.use_program(Some(self.bloom_program));
            let bl = &self.locs.bloom;
            gl.uniform_1_i32(bl.tex.as_ref(), 0);
            gl.bind_vertex_array(Some(self.empty_vao));
            gl.active_texture(glow::TEXTURE0);
            gl.viewport(0, 0, post.bloom_w, post.bloom_h);

            gl.bind_framebuffer(glow::FRAMEBUFFER, Some(post.bloom_fbo[0]));
            gl.bind_texture(glow::TEXTURE_2D, Some(post.bloom_src_tex));
            gl.uniform_1_i32(bl.pass.as_ref(), 0);
            gl.uniform_2_f32(bl.texel.as_ref(), 1.0 / post.w as f32, 1.0 / post.h as f32);
            gl.draw_arrays(glow::TRIANGLES, 0, 3);

            let tx = 1.0 / post.bloom_w as f32;
            let ty = 1.0 / post.bloom_h as f32;
            gl.bind_framebuffer(glow::FRAMEBUFFER, Some(post.bloom_fbo[1]));
            gl.bind_texture(glow::TEXTURE_2D, Some(post.bloom_tex[0]));
            gl.uniform_1_i32(bl.pass.as_ref(), 1);
            gl.uniform_2_f32(bl.texel.as_ref(), tx, ty);
            gl.draw_arrays(glow::TRIANGLES, 0, 3);

            gl.bind_framebuffer(glow::FRAMEBUFFER, Some(post.bloom_fbo[0]));
            gl.bind_texture(glow::TEXTURE_2D, Some(post.bloom_tex[1]));
            gl.uniform_1_i32(bl.pass.as_ref(), 2);
            gl.uniform_2_f32(bl.texel.as_ref(), tx, ty);
            gl.draw_arrays(glow::TRIANGLES, 0, 3);

            gl.bind_framebuffer(glow::FRAMEBUFFER, Some(post.post_fbo));
            gl.viewport(0, 0, post.w, post.h);
            gl.enable(glow::FRAMEBUFFER_SRGB);
            gl.disable(glow::DEPTH_TEST);
            gl.depth_mask(false);
            gl.disable(glow::BLEND);
            gl.use_program(Some(self.composite_program));
            let cl = &self.locs.composite;
            gl.active_texture(glow::TEXTURE0);
            gl.bind_texture(glow::TEXTURE_2D, Some(post.hdr_tex));
            gl.uniform_1_i32(cl.scene.as_ref(), 0);
            gl.active_texture(glow::TEXTURE1);
            gl.bind_texture(glow::TEXTURE_2D, Some(post.bloom_tex[0]));
            gl.uniform_1_i32(cl.bloom.as_ref(), 1);
            gl.active_texture(glow::TEXTURE2);
            gl.bind_texture(glow::TEXTURE_2D, Some(post.ssao_tex[0]));
            gl.uniform_1_i32(cl.ssao.as_ref(), 2);
            gl.active_texture(glow::TEXTURE3);
            gl.bind_texture(glow::TEXTURE_2D, Some(post.normal_tex));
            gl.uniform_1_i32(cl.normal.as_ref(), 3);
            gl.uniform_1_i32(cl.has_ssao.as_ref(), 1);
            gl.bind_vertex_array(Some(self.empty_vao));
            gl.draw_arrays(glow::TRIANGLES, 0, 3);

            self.draw_fx(gl, mvp, model, view, fx_batches, true, depth_projection, has_scene_depth, false, 0.0);
            if !srgb_was_on {
                gl.disable(glow::FRAMEBUFFER_SRGB);
            }

            gl.bind_framebuffer(glow::FRAMEBUFFER, prev_fbo);
            gl.viewport(vp.left_px, vp.from_bottom_px, vp.width_px, vp.height_px);
            if scissor_on {
                gl.enable(glow::SCISSOR_TEST);
            }
            gl.disable(glow::DEPTH_TEST);
            gl.disable(glow::BLEND);
            gl.use_program(Some(self.present_program));
            gl.active_texture(glow::TEXTURE0);
            gl.bind_texture(glow::TEXTURE_2D, Some(post.post_tex));
            gl.uniform_1_i32(self.locs.present_post.as_ref(), 0);
            gl.bind_vertex_array(Some(self.empty_vao));
            gl.draw_arrays(glow::TRIANGLES, 0, 3);
        } else {
            self.draw_hero(gl, mvp, model, light, view, fx_lights, time, false);
            self.draw_fx(gl, mvp, model, view, fx_batches, false, depth_projection, false, false, 0.0);
        }

        gl.bind_vertex_array(None);
        gl.disable(glow::DEPTH_TEST);
        gl.disable(glow::CULL_FACE);
        if !seamless_cubes { gl.disable(glow::TEXTURE_CUBE_MAP_SEAMLESS); }
    }

    unsafe fn destroy(&mut self, gl: &glow::Context) {
        if self.destroyed {
            return;
        }
        self.destroyed = true;
        if let Some(shadow) = self.shadow.take() { shadow.destroy(gl); }
        if let Some(p) = self.post.take() {
            p.destroy(gl);
        }
        for p in &self.parts {
            gl.delete_vertex_array(p.vao);
            gl.delete_buffer(p.vbo);
            gl.delete_buffer(p.ebo);
            if let Some((_,texture,weights)) = &p.skin { gl.delete_texture(*texture); gl.delete_buffer(*weights); }
            if p.owns_texture {
                gl.delete_texture(p.texture);
            }
            if let Some(t) = p.normal_tex {
                gl.delete_texture(t);
            }
            if let Some(t) = p.masks1_tex {
                gl.delete_texture(t);
            }
            if let Some(t) = p.masks2_tex {
                gl.delete_texture(t);
            }
            if let Some(t) = p.detail_tex {
                gl.delete_texture(t);
            }
            if let Some(t) = p.detail2_tex { gl.delete_texture(t); }
            if let Some(t) = p.specular_warp_tex { gl.delete_texture(t); }
            if let Some(t) = p.diffuse_warp_tex { gl.delete_texture(t); }
            if let Some(t) = p.fresnel_warp_tex { gl.delete_texture(t); }
            if let Some(t) = p.env_map { gl.delete_texture(t); }
        }
        for &t in &self.fx_textures {
            gl.delete_texture(t);
        }
        gl.delete_vertex_array(self.fx_vao);
        gl.delete_sampler(self.fx_repeat_sampler);
        gl.delete_buffer(self.fx_vbo);
        gl.delete_buffer(self.fx_ebo);
        gl.delete_vertex_array(self.empty_vao);
        gl.delete_program(self.fx_program);
        gl.delete_program(self.bg_program);
        gl.delete_program(self.ssao_program);
        gl.delete_program(self.bloom_program);
        gl.delete_program(self.composite_program);
        gl.delete_program(self.present_program);
        gl.delete_texture(self.white);
        gl.delete_texture(self.black);
        gl.delete_program(self.program);
        gl.delete_program(self.shadow_program);
    }
}

unsafe fn upload_fx_texture(
    gl: &glow::Context,
    size: [usize; 2],
    rgba: &[u8],
    repeat_v: bool,
    max_mip_level: Option<u32>,
) -> Result<glow::Texture, String> {
    let tex = gl.create_texture()?;
    gl.bind_texture(glow::TEXTURE_2D, Some(tex));
    gl.pixel_store_i32(glow::UNPACK_ALIGNMENT, 1);
    // Exact Source 2 `g_tBaseTexture` sampling: hardware sRGB -> Linear RGB decoding, linear Alpha.
    gl.tex_image_2d(
        glow::TEXTURE_2D,
        0,
        glow::SRGB8_ALPHA8 as i32,
        size[0] as i32,
        size[1] as i32,
        0,
        glow::RGBA,
        glow::UNSIGNED_BYTE,
        Some(rgba),
    );
    if let Some(level) = max_mip_level {
        gl.tex_parameter_i32(glow::TEXTURE_2D,glow::TEXTURE_MAX_LEVEL,level as i32);
    }
    if max_mip_level != Some(0) {
        gl.generate_mipmap(glow::TEXTURE_2D);
        gl.tex_parameter_i32(glow::TEXTURE_2D,glow::TEXTURE_MIN_FILTER,glow::LINEAR_MIPMAP_LINEAR as i32);
    } else {
        gl.tex_parameter_i32(glow::TEXTURE_2D,glow::TEXTURE_MIN_FILTER,glow::LINEAR as i32);
    }
    gl.tex_parameter_i32(glow::TEXTURE_2D, glow::TEXTURE_MAG_FILTER, glow::LINEAR as i32);
    gl.tex_parameter_i32(glow::TEXTURE_2D, glow::TEXTURE_WRAP_S, glow::CLAMP_TO_EDGE as i32);
    gl.tex_parameter_i32(
        glow::TEXTURE_2D,
        glow::TEXTURE_WRAP_T,
        if repeat_v { glow::REPEAT } else { glow::CLAMP_TO_EDGE } as i32,
    );
    gl.bind_texture(glow::TEXTURE_2D, None);
    Ok(tex)
}

unsafe fn upload_texture(gl: &glow::Context, size: [usize; 2], rgba: &[u8]) -> Result<glow::Texture, String> {
    upload_material_texture(gl, size, rgba, false)
}

unsafe fn upload_cubemap(gl: &glow::Context, cube: &s2res::NativeCubemap) -> Result<glow::Texture,String> {
    let texture=gl.create_texture()?;
    gl.active_texture(glow::TEXTURE8);
    gl.bind_texture(glow::TEXTURE_CUBE_MAP,Some(texture));
    gl.pixel_store_i32(glow::UNPACK_ALIGNMENT,1);
    for (level,mip) in cube.mips.iter().enumerate() {
        for (face,pixels) in mip.faces.iter().enumerate() {
            gl.tex_image_2d(glow::TEXTURE_CUBE_MAP_POSITIVE_X+face as u32,level as i32,
                glow::SRGB8_ALPHA8 as i32,mip.size as i32,mip.size as i32,0,
                glow::RGBA,glow::UNSIGNED_BYTE,Some(pixels));
        }
    }
    gl.tex_parameter_i32(glow::TEXTURE_CUBE_MAP,glow::TEXTURE_BASE_LEVEL,0);
    gl.tex_parameter_i32(glow::TEXTURE_CUBE_MAP,glow::TEXTURE_MAX_LEVEL,cube.mips.len() as i32-1);
    gl.tex_parameter_i32(glow::TEXTURE_CUBE_MAP,glow::TEXTURE_MIN_FILTER,glow::LINEAR_MIPMAP_LINEAR as i32);
    gl.tex_parameter_i32(glow::TEXTURE_CUBE_MAP,glow::TEXTURE_MAG_FILTER,glow::LINEAR as i32);
    for axis in [glow::TEXTURE_WRAP_S,glow::TEXTURE_WRAP_T,glow::TEXTURE_WRAP_R] {
        gl.tex_parameter_i32(glow::TEXTURE_CUBE_MAP,axis,glow::CLAMP_TO_EDGE as i32);
    }
    gl.bind_texture(glow::TEXTURE_CUBE_MAP,None);
    gl.active_texture(glow::TEXTURE0);
    Ok(texture)
}

unsafe fn upload_srgb_texture(gl: &glow::Context, size: [usize; 2], rgba: &[u8]) -> Result<glow::Texture, String> {
    upload_material_texture(gl, size, rgba, true)
}

unsafe fn upload_lookup_texture(gl: &glow::Context, size: [usize; 2], rgba: &[u8]) -> Result<glow::Texture, String> {
    let texture = upload_texture(gl, size, rgba)?;
    gl.bind_texture(glow::TEXTURE_2D, Some(texture));
    gl.tex_parameter_i32(glow::TEXTURE_2D, glow::TEXTURE_WRAP_S, glow::CLAMP_TO_EDGE as i32);
    gl.tex_parameter_i32(glow::TEXTURE_2D, glow::TEXTURE_WRAP_T, glow::CLAMP_TO_EDGE as i32);
    gl.tex_parameter_i32(glow::TEXTURE_2D, glow::TEXTURE_MIN_FILTER, glow::LINEAR as i32);
    gl.bind_texture(glow::TEXTURE_2D, None);
    Ok(texture)
}

unsafe fn upload_material_texture(gl: &glow::Context, size: [usize; 2], rgba: &[u8], srgb: bool) -> Result<glow::Texture, String> {
    let tex = gl.create_texture()?;
    gl.bind_texture(glow::TEXTURE_2D, Some(tex));
    gl.pixel_store_i32(glow::UNPACK_ALIGNMENT, 1);
    gl.tex_image_2d(
        glow::TEXTURE_2D,
        0,
        if srgb { glow::SRGB8_ALPHA8 } else { glow::RGBA8 } as i32,
        size[0] as i32,
        size[1] as i32,
        0,
        glow::RGBA,
        glow::UNSIGNED_BYTE,
        Some(rgba),
    );
    gl.generate_mipmap(glow::TEXTURE_2D);
    gl.tex_parameter_i32(glow::TEXTURE_2D, glow::TEXTURE_MIN_FILTER, glow::LINEAR_MIPMAP_LINEAR as i32);
    gl.tex_parameter_i32(glow::TEXTURE_2D, glow::TEXTURE_MAG_FILTER, glow::LINEAR as i32);
    gl.tex_parameter_i32(glow::TEXTURE_2D, glow::TEXTURE_WRAP_S, glow::REPEAT as i32);
    gl.tex_parameter_i32(glow::TEXTURE_2D, glow::TEXTURE_WRAP_T, glow::REPEAT as i32);
    gl.bind_texture(glow::TEXTURE_2D, None);
    Ok(tex)
}

/// Sealed marker for tightly-packed GPU scalar/matrix types with no padding bytes.
unsafe trait GlPod: Copy {}
unsafe impl GlPod for f32 {}
unsafe impl GlPod for u32 {}
unsafe impl GlPod for [f32; 16] {}

fn as_bytes<T: GlPod>(v: &[T]) -> &[u8] {
    // SAFETY: `GlPod` is only implemented for zero-padding primitive/array types (`f32`, `u32`, `[f32; 16]`).
    unsafe { std::slice::from_raw_parts(v.as_ptr() as *const u8, std::mem::size_of_val(v)) }
}

// ---------------------------------------------------------------- window

/// What a preview shows, so the launcher can rebuild it when the preset changes.
#[derive(Clone, PartialEq)]
pub enum Subject {
    /// A hero wearing the active preset; `forced` is shown in its slot regardless.
    Hero {
        hero: String,
        persona: bool,
        forced: Option<String>,
    },
    /// A lone item (general items, or no hero model data).
    Item,
}

pub struct Preview {
    pub title: String,
    pub subject: Subject,
    /// Model paths currently loaded (or loading).
    pub models: Vec<String>,
    /// Worn items + style/gem descriptors currently loaded (or loading) for effects.
    pub fx_items: Vec<PreviewFxItem>,
    pak: PathBuf,
    state: Arc<Mutex<Load>>,
    loading: bool,
    gpu: Option<Arc<Mutex<Gpu>>>,
    model: Option<(Mat4, f32, usize)>, // normalising transform, radius, triangles
    half: [f32; 3],
    fx: Option<FxScene>,
    animator: s2model::NativeAnimator,
    rig: preview_fx::ModelRig,
    wardrobe: Option<crate::s2wardrobe::WardrobePreset>,
    show_effects: bool,
    yaw: f32,
    pitch: f32,
    distance: f32,
    pan: [f32;3],
    auto_rotate: bool,
    elapsed: f32,
    last_frame: Instant,
    pub open: bool,
}

fn spawn_load(
    ctx: &egui::Context,
    pak: PathBuf,
    models: Vec<String>,
    fx_items: Vec<PreviewFxItem>,
    subject: Subject,
) -> Arc<Mutex<Load>> {
    let state = Arc::new(Mutex::new(Load::Working(crate::tr!("Чтение моделей из игры…", "Reading models from the game…"))));
    let worker_state = Arc::downgrade(&state);
    let ctx = ctx.clone();
    let spawn = std::thread::Builder::new()
        .name("model-preview".into())
        .spawn(move || {
            // Superseded pages/presets drop their state. Skip their queued
            // work before touching the VPK instead of delaying the current hero.
            static QUEUE: Mutex<()> = Mutex::new(());
            let _queue = QUEUE.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
            if worker_state.strong_count()==0 { return; }
            let step = |msg: &'static str| {
                if let Some(state)=worker_state.upgrade() {
                    if let Ok(mut s) = state.lock() { *s = Load::Working(msg); }
                    ctx.request_repaint();
                }
            };
            let hint = match &subject { Subject::Hero{hero,persona,..} => Some((hero.as_str(),*persona)), Subject::Item => None };
            let result = load(&pak, &models, &fx_items, hint.is_some(), hint, &step);
            if let Some(state)=worker_state.upgrade() {
                if let Ok(mut s) = state.lock() {
                    *s = match result { Ok(m) => Load::Ready(m), Err(e) => Load::Failed(e) };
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

impl Preview {
    pub fn new(
        ctx: &egui::Context,
        title: String,
        subject: Subject,
        pak: PathBuf,
        models: Vec<String>,
        fx_items: Vec<PreviewFxItem>,
    ) -> Self {
        let state = spawn_load(ctx, pak.clone(), models.clone(), fx_items.clone(), subject.clone());
        Self {
            title,
            subject,
            models,
            fx_items,
            pak,
            state,
            loading: true,
            gpu: None,
            model: None,
            half: [1.0; 3],
            fx: None,
            animator: s2model::NativeAnimator::default(),
            rig: preview_fx::ModelRig::default(),
            wardrobe: None,
            show_effects: true,
            yaw: 0.0,
            pitch: 0.0,
            distance: DEFAULT_DISTANCE,
            pan: [0.0;3],
            auto_rotate: false,
            elapsed: 0.0,
            last_frame: Instant::now(),
            open: true,
        }
    }

    /// Loads a different set of models/effects in place, keeping the camera.
    pub fn reload(
        &mut self,
        ctx: &egui::Context,
        _gl: Option<&Arc<glow::Context>>,
        models: Vec<String>,
        fx_items: Vec<PreviewFxItem>,
    ) {
        // Keep the current outfit visible until the replacement is GPU-ready.
        self.loading = true;
        self.state = spawn_load(ctx, self.pak.clone(), models.clone(), fx_items.clone(), self.subject.clone());
        self.models = models;
        self.fx_items = fx_items;
    }

    /// Frees GPU resources; call before dropping the preview.
    pub fn destroy(&mut self, gl: Option<&Arc<glow::Context>>) {
        self.destroy_context(gl.map(Arc::as_ref));
    }

    pub fn destroy_context(&mut self, gl: Option<&glow::Context>) {
        if let (Some(gpu), Some(gl)) = (self.gpu.take(), gl) {
            if let Ok(mut g) = gpu.lock() {
                unsafe { g.destroy(gl) };
            }
        }
    }

    fn prepare(&mut self, gl: Option<&Arc<glow::Context>>) -> f32 {
        // Upload once the worker is done (needs the GL context, i.e. the UI thread).
        if self.loading {
            let mut failed = false;
            let ready = match self.state.lock() {
                Ok(mut s) => match std::mem::replace(&mut *s, Load::Working(crate::tr!("Загрузка в видеокарту…", "Uploading to the GPU…"))) {
                    Load::Ready(m) => Some(m),
                    Load::Failed(e) => {
                        *s = Load::Failed(e);
                        failed = true;
                        None
                    }
                    other => {
                        *s = other;
                        None
                    }
                },
                Err(_) => {
                    failed = true;
                    None
                }
            };
            if failed {
                self.loading = false;
            }
            if let Some(m) = ready {
                match gl.map(|gl| unsafe { Gpu::new(gl, &m) }) {
                    Some(Ok(gpu)) => {
                        self.destroy(gl);
                        let s = 1.0 / m.radius;
                        let mut t = IDENTITY;
                        t[0] = s;
                        t[5] = s;
                        t[10] = s;
                        t[12] = -m.center[0] * s;
                        t[13] = -m.center[1] * s;
                        t[14] = -m.center[2] * s;
                        self.model = Some((t, m.radius, m.triangles));
                        self.half = m.half.map(|h| h * s);
                        self.fx = (!m.fx.is_empty()).then_some(m.fx);
                        self.animator = m.animator;
                        self.rig = m.rig;
                        self.wardrobe = m.wardrobe;
                        self.elapsed = 0.0;
                        self.gpu = Some(Arc::new(Mutex::new(gpu)));
                        self.loading = false;
                    }
                    Some(Err(e)) => {
                        if let Ok(mut s) = self.state.lock() {
                            *s = Load::Failed(format!("OpenGL: {e}"));
                        }
                        self.loading = false;
                    }
                    None => {
                        if let Ok(mut s) = self.state.lock() {
                            *s = Load::Failed(crate::tr!("нет OpenGL-контекста", "no OpenGL context").into());
                        }
                        self.loading = false;
                    }
                }
            }
        }

        let dt = self.last_frame.elapsed().as_secs_f32().min(0.1);
        self.last_frame = Instant::now();
        self.elapsed += dt;
        dt
    }

    pub fn show(&mut self, ctx: &egui::Context, gl: Option<&Arc<glow::Context>>) {
        let dt=self.prepare(gl);
        let mut open = self.open;
        egui::Window::new(egui::RichText::new(format!("3D – {}", self.title)).font(bold_font(13.5)))
            .id(egui::Id::new("model_preview"))
            .open(&mut open)
            .collapsible(false)
            .resizable(true)
            .default_size([560.0, 500.0])
            .min_size([320.0, 300.0])
            .show(ctx, |ui| {
                let w=ui.available_width().max(280.0);
                self.body(ui,dt,egui::vec2(w,(w*0.78).clamp(240.0,900.0)),false);
            });
        self.open = open;
    }

    pub fn show_inline(&mut self, ui: &mut egui::Ui, gl: Option<&Arc<glow::Context>>, size: egui::Vec2) {
        let dt=self.prepare(gl);
        // Reserve the toolbar before giving the remaining height to the model.
        // Its actual height includes the current style's interaction size/spacing.
        ui.allocate_ui_with_layout(size,egui::Layout::bottom_up(egui::Align::Min),|ui| {
            egui::Frame::none()
                .fill(theme::SURFACE)
                .stroke(Stroke::new(1.0_f32, theme::BORDER))
                .rounding(Rounding::same(theme::R_MD))
                .inner_margin(egui::Margin::symmetric(10.0, 6.0))
                .show(ui, |ui| {
                    ui.set_width(ui.available_width());
                    ui.spacing_mut().interact_size.y=ui.spacing().interact_size.y.max(theme::TOGGLE_HEIGHT);
                    ui.horizontal(|ui| {
                        ui.spacing_mut().item_spacing.x = 12.0;
                        theme::toggle(ui,&mut self.auto_rotate,crate::tr!("Автоповорот", "Auto-rotate"));
                        if self.fx.is_some() { theme::toggle(ui,&mut self.show_effects,crate::tr!("Эффекты", "Effects")); }
                        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                            ui.spacing_mut().item_spacing.x = 2.0;
                            let cam_moved = self.yaw.abs() > 0.01
                                || self.pitch.abs() > 0.01
                                || (self.distance - DEFAULT_DISTANCE).abs() > 0.01
                                || self.pan.iter().any(|p| p.abs() > 0.001);
                            if theme::icon_button_ex(
                                ui,
                                theme::Icon::Info,
                                24.0,
                                theme::TEXT_FAINT,
                                crate::tr!(
                                    "ЛКМ: вращать · ПКМ: сместить · Колесо: масштаб · Двойной клик: сброс",
                                    "LMB: rotate · RMB: pan · Wheel: zoom · Double-click: reset"
                                ),
                            )
                            .clicked()
                            {}
                            if cam_moved
                                && theme::icon_button_ex(
                                    ui,
                                    theme::Icon::Revert,
                                    24.0,
                                    theme::TEXT_DIM,
                                    crate::tr!("Сбросить камеру", "Reset camera"),
                                )
                                .clicked()
                            {
                                self.yaw = 0.0;
                                self.pitch = 0.0;
                                self.distance = DEFAULT_DISTANCE;
                                self.pan = [0.0; 3];
                                self.auto_rotate = false;
                            }
                        });
                    });
                });
            ui.add_space(8.0);
            let viewport=ui.available_size_before_wrap().max(egui::vec2(1.0,1.0));
            self.body(ui,dt,viewport,true);
        });
    }

    fn body(&mut self, ui: &mut egui::Ui, dt: f32, size: egui::Vec2, inline: bool) {
        let (rect, resp) = ui.allocate_exact_size(size, Sense::click_and_drag());
        let resp = if resp.dragged() {
            resp.on_hover_cursor(egui::CursorIcon::Grabbing)
        } else {
            resp.on_hover_cursor(egui::CursorIcon::Grab)
        };
        let r = Rounding::same(theme::R_LG);
        let p = ui.painter_at(rect);
        p.rect_filled(rect, r, theme::BG_DEEP);
        p.add(theme::vgradient(
            Rect::from_min_max(rect.min, Pos2::new(rect.max.x, rect.center().y)),
            theme::VIOLET.gamma_multiply(0.07),
            Color32::TRANSPARENT,
        ));
        p.add(theme::vgradient(
            Rect::from_min_max(Pos2::new(rect.min.x, rect.center().y), rect.max),
            Color32::TRANSPARENT,
            theme::ACCENT.gamma_multiply(0.05),
        ));
        p.rect_stroke(rect, r, Stroke::new(1.0_f32, theme::BORDER));

        if ui.is_rect_visible(rect) && !crate::tray::is_window_hidden() {
        match (self.gpu.clone(), self.model) {
            (Some(gpu), Some((normalise, _, _))) => {
                let pan_drag = resp.dragged_by(egui::PointerButton::Secondary)
                    || resp.dragged_by(egui::PointerButton::Middle)
                    || (resp.dragged_by(egui::PointerButton::Primary) && ui.input(|i|i.modifiers.shift));
                if resp.dragged_by(egui::PointerButton::Primary) && !pan_drag {
                    let d = resp.drag_delta();
                    self.yaw -= d.x * 0.01;
                    self.pitch = (self.pitch + d.y * 0.01).clamp(-1.45, 1.45);
                    self.auto_rotate = false;
                }
                let mut zoom_ratio = 1.0;
                if resp.hovered() {
                    let scroll = ui.input_mut(|i| {
                        let scroll=i.smooth_scroll_delta.y;
                        i.smooth_scroll_delta.y=0.0;
                        i.raw_scroll_delta.y=0.0;
                        scroll
                    });
                    if scroll != 0.0 {
                        let previous=self.distance;
                        self.distance = (previous * (-scroll * 0.0025).exp()).clamp(0.12, 10.0);
                        zoom_ratio=self.distance/previous;
                        self.auto_rotate=false;
                    }
                }
                if resp.double_clicked() {
                    self.yaw = 0.0;
                    self.pitch = 0.0;
                    self.distance = DEFAULT_DISTANCE;
                    self.pan = [0.0;3];
                    zoom_ratio = 1.0;
                    self.auto_rotate = false;
                }
                if self.auto_rotate {
                    self.yaw += dt * 0.5;
                    request_animation_frame(ui.ctx());
                }

                let aspect = if rect.height() > 1.0 && rect.width() > 1.0 {
                    (rect.width() / rect.height()).clamp(0.1, 10.0)
                } else {
                    1.0
                };
                let (mut eye,mut target,fov,far,roll) = if let Some(preset) = &self.wardrobe {
                    let frame = preset.camera.gltf_frame();
                    let eye = std::array::from_fn(|i| frame.eye[i]*normalise[0]+normalise[12+i]);
                    let distance = sub(eye,[0.0;3]).iter().map(|x| x*x).sum::<f32>().sqrt().max(1e-6);
                    let target = std::array::from_fn(|i| eye[i]+frame.forward[i]*distance);
                    // Portrait renderer mode-0 FOV policy (client.dll 0x1830fe230 / 0x183d258d0):
                    // PortraitFOV is horizontal for aspect >= 1.0 and vertical for aspect < 1.0.
                    let vfov = 2.0*((preset.camera.fov_degrees.to_radians()*0.5).tan()/aspect.max(1.0)).atan();
                    let eye = fit_wardrobe_eye(eye,frame.forward,frame.up,self.half,vfov,aspect);
                    let offset = sub(eye,target);
                    let distance = dot(offset,offset).sqrt().max(1e-6);
                    let yaw = offset[0].atan2(offset[2])+self.yaw;
                    let pitch = ((offset[1]/distance).clamp(-1.0,1.0).asin()+self.pitch).clamp(-1.45,1.45);
                    let scale = distance*self.distance/DEFAULT_DISTANCE;
                    let eye = [target[0]+pitch.cos()*yaw.sin()*scale,target[1]+pitch.sin()*scale,target[2]+pitch.cos()*yaw.cos()*scale];
                    let right = normalize(cross(frame.forward,[0.0,1.0,0.0]));
                    let up = cross(right,frame.forward);
                    let roll = dot(frame.up,right).atan2(dot(frame.up,up));
                    (eye,target,vfov,preset.camera.far_s2*0.0254*normalise[0],roll)
                } else {
                    let direction = [self.pitch.cos()*self.yaw.sin(), self.pitch.sin(), self.pitch.cos()*self.yaw.cos()];
                    let distance = wardrobe_distance(self.half,direction,aspect)*self.distance/DEFAULT_DISTANCE;
                    (direction.map(|v| v*distance),[0.0;3],35f32.to_radians(),50.0,0.0)
                };
                let cam_fwd = normalize(sub(target, eye));
                let cam_right = normalize(cross(cam_fwd, rolled_camera_up(cam_fwd,roll)));
                let cam_up = cross(cam_right, cam_fwd);
                let base_forward=self.wardrobe.as_ref().map(|p|p.camera.gltf_frame().forward).unwrap_or([0.0,0.0,-1.0]);
                let light_frame=if self.yaw==0.0 && self.pitch==0.0 {IDENTITY} else {orbit_light_frame(base_forward,cam_fwd,roll,target)};

                let offset=sub(eye,target);
                let camera_distance=dot(offset,offset).sqrt();
                let units_per_pixel=2.0*camera_distance*(fov*0.5).tan()/rect.height().max(1.0);
                if pan_drag {
                    let delta=resp.drag_delta();
                    for i in 0..3 {
                        self.pan[i]+=(-cam_right[i]*delta.x+cam_up[i]*delta.y)*units_per_pixel;
                    }
                    self.auto_rotate=false;
                }
                if zoom_ratio!=1.0 {
                    if let Some(pointer)=resp.hover_pos() {
                        let delta=pointer-rect.center();
                        // Anchor the point under the cursor on the orbit plane.
                        // Its projection stays fixed while eye distance changes.
                        for i in 0..3 {
                            self.pan[i]+=(cam_right[i]*delta.x-cam_up[i]*delta.y)
                                *units_per_pixel*(1.0/zoom_ratio-1.0);
                        }
                    }
                }
                for i in 0..3 {eye[i]+=self.pan[i];target[i]+=self.pan[i];}

                let worlds = self.animator.sample(self.elapsed,&mut self.rig);
                if self.animator.is_animated() { request_animation_frame(ui.ctx()); }

                let (fx_batches, fx_lights) = if self.show_effects {
                    if let Some(fx) = &mut self.fx {
                        fx.update_rig(&self.rig);
                        fx.step(dt);
                        request_animation_frame(ui.ctx());
                        let inv_s = 1.0 / normalise[0].max(1e-6);
                        let cam_pos = [
                            (eye[0] - normalise[12]) * inv_s,
                            (eye[1] - normalise[13]) * inv_s,
                            (eye[2] - normalise[14]) * inv_s,
                        ];
                        let tan_half_fov = (fov * 0.5).tan().max(0.05);
                        (fx.build_batches(cam_pos, cam_right, cam_up, cam_fwd, tan_half_fov), fx.build_lights())
                    } else {
                        (Vec::new(), Vec::new())
                    }
                } else {
                    (Vec::new(), Vec::new())
                };

                let view = look_at(eye, target, cam_up);
                let proj = perspective(fov, rect.aspect_ratio(), 0.01, far.max(1.0));
                let vp_mat = mul(&proj, &view);
                let inv_vp = invert_mat4(&vp_mat).unwrap_or(IDENTITY);
                let mvp = mul(&vp_mat, &normalise);
                let light = self.wardrobe.as_ref().map(|p| crate::s2wardrobe::forward_to_gltf(p.light.angles_s2).map(|v| -v)).unwrap_or_else(|| normalize([-0.5,0.9,0.8]));
                let light=transform_direction(&light_frame,light);
                let model = normalise;
                let elapsed = self.elapsed;
                let callback = egui::PaintCallback {
                    rect: rect.shrink(1.0),
                    callback: Arc::new(eframe::egui_glow::CallbackFn::new(move |info, painter| {
                        if let Ok(mut g) = gpu.lock() {
                            g.light_frame=light_frame;
                            unsafe { g.paint(painter.gl(), &info, &mvp, &vp_mat, &inv_vp, &model, light, eye, &fx_batches, &fx_lights, elapsed, &worlds, cam_fwd, [proj[10], proj[14]]) };
                        }
                    })),
                };
                ui.painter().add(callback);
            }
            _ => {
                let msg = match self.state.lock().ok().as_deref() {
                    Some(Load::Failed(e)) => Some(Err(e.clone())),
                    Some(Load::Working(m)) => Some(Ok(m.to_string())),
                    _ => None,
                };
                match msg {
                    Some(Err(e)) => {
                        p.text(rect.center(), egui::Align2::CENTER_CENTER, crate::tr!("Не удалось показать модель", "Could not show the model"), bold_font(14.0), theme::DANGER);
                        let g = theme::galley(ui, &e, egui::FontId::proportional(11.5), theme::TEXT_DIM, rect.width() - 30.0);
                        p.galley(Pos2::new(rect.center().x - g.size().x / 2.0, rect.center().y + 14.0), g, theme::TEXT_DIM);
                    }
                    Some(Ok(m)) => {
                        let t = ui.input(|i| i.time) as f32;
                        let c = rect.center() - egui::vec2(0.0, 14.0);
                        for k in 0..8 {
                            let a = t * 4.0 + k as f32 * std::f32::consts::TAU / 8.0;
                            let alpha = ((k as f32) / 8.0 * 200.0) as u8 + 40;
                            p.circle_filled(c + egui::vec2(a.cos(), a.sin()) * 14.0, 3.0, theme::ACCENT.gamma_multiply(alpha as f32 / 255.0));
                        }
                        p.text(rect.center() + egui::vec2(0.0, 20.0), egui::Align2::CENTER_CENTER, m, egui::FontId::proportional(12.5), theme::TEXT_DIM);
                        request_animation_frame(ui.ctx());
                    }
                    None => {}
                }
            }
        }
        }

        if self.gpu.is_some() && self.loading {
            let message=self.state.lock().ok().and_then(|state| match &*state {
                Load::Working(_) => Some((crate::tr!("Обновление облика…", "Updating outfit…").to_string(),theme::TEXT,true)),
                Load::Failed(_) => Some((crate::tr!("Не удалось обновить модель", "Could not update the model").to_string(),theme::DANGER,false)),
                Load::Ready(_) => None,
            });
            if let Some((text,color,working))=message {
                let g = theme::galley(ui, &text, egui::FontId::proportional(11.5), color, (rect.width() - 48.0).max(40.0));
                let lead = if working { 16.0 } else { 0.0 };
                let pill = Rect::from_min_size(
                    rect.left_top() + egui::vec2(10.0, 10.0),
                    egui::vec2(g.size().x + lead + 20.0, 24.0),
                );
                p.rect(
                    pill,
                    Rounding::same(12.0),
                    Color32::from_black_alpha(185),
                    Stroke::new(1.0_f32, Color32::from_white_alpha(26)),
                );
                if working {
                    let t = ui.input(|i| i.time) as f32;
                    let c = Pos2::new(pill.min.x + 13.0, pill.center().y);
                    for k in 0..6 {
                        let a = t * 5.0 + k as f32 * std::f32::consts::TAU / 6.0;
                        let alpha = 0.25 + 0.75 * (k as f32 / 5.0);
                        p.circle_filled(c + egui::vec2(a.cos(), a.sin()) * 4.5, 1.3, theme::ACCENT_HI.gamma_multiply(alpha));
                    }
                    request_animation_frame(ui.ctx());
                }
                p.galley(Pos2::new(pill.min.x + 10.0 + lead, pill.center().y - g.size().y / 2.0), g, color);
            }
        }

        if inline {
            return;
        }

        ui.horizontal(|ui| {
            ui.label(
                egui::RichText::new(crate::tr!("ЛКМ: вращать, колесо: масштаб, двойной клик: сброс", "LMB: rotate, wheel: zoom, double click: reset"))
                    .size(11.5)
                    .color(theme::TEXT_FAINT),
            );
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                theme::toggle(ui, &mut self.auto_rotate, crate::tr!("Автоповорот", "Auto-rotate"));
                if self.fx.is_some() {
                    theme::toggle(ui, &mut self.show_effects, crate::tr!("Эффекты", "Effects"));
                }
                if let Some((_, _, tris)) = self.model {
                    let text = if self.models.len() > 1 {
                        crate::trf!("моделей: {}, {tris} треуг.", "models: {}, {tris} tris", self.models.len())
                    } else {
                        crate::trf!("{tris} треуг.", "{tris} tris")
                    };
                    ui.label(egui::RichText::new(text).size(11.5).color(theme::TEXT_FAINT));
                }
            });
        });
    }
}

fn request_animation_frame(ctx: &egui::Context) {
    if ctx.input(|i| i.focused) {
        ctx.request_repaint_after(std::time::Duration::from_millis(16));
    }
}
