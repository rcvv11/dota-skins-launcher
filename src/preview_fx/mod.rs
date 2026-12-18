//! Source 2 item ambient particle loader and CPU simulator for the 3D preview.
//!
//! Reads the hero/item `.vmdl_c` attachments (`MDAT`), `.vpcf_c` particle
//! definitions (`DATA`), `.vsnap_c` snapshots, and `.vtex_c` sprite textures
//! directly from Dota 2's `pak01_dir.vpk` in memory, then steps a lightweight real-time
//! particle simulation in glTF model space for the preview's OpenGL renderer.

use std::collections::{HashMap, HashSet};
use std::path::Path;
use crate::kv3::Kv3;
use crate::s2res::{SpriteSample, SpriteSheet};


mod compile;
mod cps;
mod loader;
mod math;
mod sim;

use compile::*;
use cps::*;
use loader::*;
use math::*;
pub use loader::{load_scene, resolve_model_particles};

pub const FX_VERTEX_FLOATS: usize = 14;

/// Source 2 inches -> glTF meters (same factor Source2Viewer-CLI uses).
const S2_SCALE: f32 = 0.0254;
const MAX_TOTAL_PARTICLES: usize = 16384;
const MAX_EMITTER_PARTICLES: usize = 4096;
/// Matches Source 2 `g_flToneMapScalarLinear` in `spritecard_pc_50_ps`.
const S2_TONEMAP_SCALAR: f32 = 0.85;

pub use crate::math::Mat4;
use crate::math::{S2_TO_GLTF_ROT, srgb_to_linear};

/// Lightweight item descriptor passed from the UI thread to the preview worker.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PreviewFxItem {
    pub name: String,
    pub slot: String,
    pub index: Option<u32>,
    pub style: u32,
    pub model: Option<String>,
    pub gem: Option<String>,
    /// Socketed kinetic gem IDs (`asset_modifiers` IDs) on this item (or hero fallback).
    pub kinetics: Vec<u32>,
    /// Socketed ethereal / unusual effect gem on this item (or hero fallback).
    pub ethereal: Option<crate::config::EtherealPick>,
}

/// Resolves worn items (with their styles and prismatic/kinetic/ethereal gems) into concrete
/// [`EffectSpec`]s using already-loaded [`GameData`].
pub fn resolve_effects(data: &crate::gamedata::GameData, items: &[PreviewFxItem], hero_npc: Option<&str>) -> Vec<EffectSpec> {
    if items.is_empty() {
        return Vec::new();
    }
    let table = &data.index;

    // Resolve any active prismatic gem on the previewed items -> RGB 0..255.
    let mut hero_gem_rgb: Option<[f32; 3]> = None;
    let mut item_gems: Vec<Option<[f32; 3]>> = vec![None; items.len()];
    let has_any_gem = items.iter().any(|i| i.gem.is_some());
    if has_any_gem {
        for (idx, it) in items.iter().enumerate() {
            if let Some(gname) = it.gem.as_deref() {
                if let Some(gc) = data.gem_palette.iter().find(|c| c.name.eq_ignore_ascii_case(gname.trim())) {
                    let rgb = [gc.rgb[0] as f32, gc.rgb[1] as f32, gc.rgb[2] as f32];
                    item_gems[idx] = Some(rgb);
                    if hero_gem_rgb.is_none() {
                        hero_gem_rgb = Some(rgb);
                    }
                }
            }
        }
    }

    // Collect modifiers for every worn item, plus cross-item `particle` swaps.
    let mut all_mods: Vec<Vec<crate::visuals::Modifier>> = Vec::with_capacity(items.len());
    let mut swaps: HashMap<String, String> = HashMap::new();
    for it in items {
        let iref = crate::visuals::ItemRef {
            name: it.name.clone(),
            index: it.index,
            style: it.style,
        };
        let mods = table.modifiers(&iref).unwrap_or_default();
        for m in &mods {
            if matches!(m.kind.as_str(), "particle" | "particle_clientside") {
                if let (Some(a), Some(b)) = (m.asset.as_deref(), m.modifier.as_deref()) {
                    let a_norm = norm_res(a);
                    let b_norm = norm_res(b);
                    if a_norm.ends_with(".vpcf") && b_norm.ends_with(".vpcf") && a_norm != b_norm {
                        swaps.insert(a_norm, b_norm);
                    }
                }
            }
        }
        // Kinetic gem particle swaps also apply to ambient/loadout particles.
        for &kid in &it.kinetics {
            if let Some(kgem) = data.kinetic_gems.iter().find(|k| k.id == kid) {
                for km in &kgem.modifiers {
                    if matches!(km.kind.as_str(), "particle" | "particle_clientside") {
                        let a_norm = norm_res(&km.asset);
                        let b_norm = norm_res(&km.modifier);
                        if a_norm.ends_with(".vpcf") && b_norm.ends_with(".vpcf") && a_norm != b_norm {
                            swaps.insert(a_norm, b_norm);
                        }
                    }
                }
            }
        }
        all_mods.push(mods);
    }

    let mut out = Vec::new();
    let mut seen: HashSet<(String, Option<String>, Option<String>)> = HashSet::new();

    for (idx, (it, mods)) in items.iter().zip(&all_mods).enumerate() {
        // Style/item `particle_control_point` overrides (e.g. PA Arcana style CP 26).
        let mut cp_overrides: Vec<(u32, [f32; 3])> = Vec::new();
        for m in mods {
            if m.kind == "particle_control_point" {
                if let (Some(cp), Some(pos_str)) = (m.control_point, m.cp_position.as_deref()) {
                    if let Some(v) = parse_cp_vec3(pos_str) {
                        if !cp_overrides.iter().any(|(c, _)| *c == cp) {
                            cp_overrides.push((cp, v));
                        }
                    }
                }
            }
        }

        // Every effect on a hero carrying a prismatic gem receives CP 15/16 (just like
        // Dota's C_DOTA_BaseNPC::ApplyGem); only particles that read CP 15/16 tint themselves.
        let gem_rgb = item_gems[idx].or(hero_gem_rgb);

        let portrait_model=mods.iter().find(|m| m.kind=="portrait_background_model")
            .and_then(|m| m.modifier.as_ref().or(m.asset.as_ref())).filter(|p| p.ends_with(".vmdl"));

        for m in mods {
            if m.kind == "particle_create" {
                if m.loadout == Some(2) {
                    continue;
                }
                let Some(raw) = m.modifier.as_deref() else { continue };
                let mut path = norm_res(raw);
                if !path.ends_with(".vpcf") || is_null_particle(&path) {
                    continue;
                }
                if let Some(swapped) = swaps.get(&path) {
                    path = swapped.clone();
                }
                if is_null_particle(&path) || !seen.insert((path.clone(), None, None)) {
                    continue;
                }
                out.push(EffectSpec {
                    particle: path,
                    item_model: if m.asset.as_deref()==Some("npc_dota_loadout_generic") { portrait_model.cloned() } else { it.model.clone() },
                    cp_overrides: cp_overrides.clone(),
                    gem_rgb,
                    anchor_slot: None,
                });
            }
        }

        // Also include swaps that replace a hero's own base ambient particle
        // (`particles/units/heroes/...ambient...`), while skipping cross-set refits
        // (`particles/econ/items/...`) for items that are not worn.
        for m in mods {
            if matches!(m.kind.as_str(), "particle" | "particle_clientside") {
                let (Some(a), Some(b)) = (m.asset.as_deref(), m.modifier.as_deref()) else {
                    continue;
                };
                let a_norm = norm_res(a);
                let b_norm = norm_res(b);
                if a_norm.starts_with("particles/units/heroes/")
                    && (a_norm.contains("ambient") || a_norm.contains("loadout"))
                    && b_norm.ends_with(".vpcf")
                    && !is_null_particle(&b_norm)
                    && seen.insert((b_norm.clone(), None, None))
                {
                    out.push(EffectSpec {
                        particle: b_norm,
                        item_model: it.model.clone(),
                        cp_overrides: cp_overrides.clone(),
                        gem_rgb,
                        anchor_slot: None,
                    });
                }
            }
        }
    }

    // Ethereal / Unusual Effect Gems (Frostbloom, Ethereal Flame, etc.) socketed on any wearable item, slot, or hero.
    let has_ethereal = items.iter().any(|it| it.ethereal.is_some());
    if has_ethereal {
        let palette = crate::gems::palette(table);
        let resolve_slot_vmdl = |slot: &str| -> Option<String> {
            if let Some(m) = items
                .iter()
                .find(|o| o.slot.eq_ignore_ascii_case(slot) && o.model.is_some())
                .and_then(|o| o.model.clone())
            {
                return Some(m);
            }
            let npc = hero_npc?;
            let def = table.default_def(npc, slot)?;
            table.player_model(&crate::visuals::ItemRef { index: Some(def), ..Default::default() })
        };
        for it in items {
            let Some(pick) = it.ethereal.as_ref() else { continue };
            let Some(eth) = data.ethereal_gems.iter().find(|e| e.id == pick.effect) else { continue };
            let path = norm_res(&eth.system);
            if !path.ends_with(".vpcf") || is_null_particle(&path) {
                continue;
            }
            let (item_model, anchor_slot): (Option<String>, Option<String>) = if !eth.seasonal {
                (None, None)
            } else {
                match &pick.target {
                    crate::config::EtherealTarget::Hero => (None, None),
                    crate::config::EtherealTarget::Item => {
                        let slot = if !it.slot.is_empty() { it.slot.clone() } else { "misc".to_string() };
                        let model = it.model.clone().or_else(|| resolve_slot_vmdl(&slot));
                        (model, Some(slot))
                    }
                    crate::config::EtherealTarget::Weapon => {
                        (resolve_slot_vmdl("weapon"), Some("weapon".to_string()))
                    }
                    crate::config::EtherealTarget::Slot(slot) => {
                        let s = if slot.trim().is_empty() { "weapon" } else { slot.trim() };
                        (resolve_slot_vmdl(s), Some(s.to_string()))
                    }
                }
            };
            let dedup_model = item_model.as_deref().map(norm_res);
            if !seen.insert((path.clone(), dedup_model, anchor_slot.clone())) {
                continue;
            }
            let rgb = crate::gems::ethereal_rgb(eth, pick.color.as_deref(), &palette)
                .map(|[r, g, b]| [r as f32, g as f32, b as f32]);
            out.push(EffectSpec {
                particle: path,
                item_model,
                cp_overrides: Vec::new(),
                gem_rgb: rgb,
                anchor_slot,
            });
        }
    }

    out
}

fn is_null_particle(path: &str) -> bool {
    path.ends_with("/null.vpcf") || path.ends_with("_null.vpcf")
}

fn parse_cp_vec3(s: &str) -> Option<[f32; 3]> {
    let nums: Vec<f32> = s
        .split(|c: char| c.is_ascii_whitespace() || c == ',')
        .filter(|t| !t.is_empty())
        .filter_map(|t| t.parse::<f32>().ok())
        .collect();
    match nums.len() {
        1 => Some([nums[0], 0.0, 0.0]),
        2 => Some([nums[0], nums[1], 0.0]),
        3.. => Some([nums[0], nums[1], nums[2]]),
        _ => None,
    }
}

/// One item ambient particle to display in the 3D preview.
#[derive(Clone, Debug, PartialEq)]
pub struct EffectSpec {
    /// Root `.vpcf` path inside `pak01_dir.vpk` (without `_c`).
    pub particle: String,
    /// Owning item's `.vmdl` path (if any), used to prefer its attachments/mesh.
    pub item_model: Option<String>,
    /// Style/item `particle_control_point` overrides (e.g. CP 26 = `[100, 0, 0]`).
    pub cp_overrides: Vec<(u32, [f32; 3])>,
    /// Active prismatic gem color (`0..=255` RGB), if the item/hero uses one.
    pub gem_rgb: Option<[f32; 3]>,
    /// Target wearable slot when this effect is an item/slot-attached ethereal gem (anchors CP0 to the wearable).
    pub anchor_slot: Option<String>,
}

/// Bone & mesh geometry captured from the loaded glTF models so particles can
/// anchor to attachments, skinned snapshots, and model surfaces.
#[derive(Default)]
pub struct ModelRig {
    pub entity_scale: f32,
    /// Lowercased bone name -> world matrix on the hero body (model 0).
    pub hero_bones: HashMap<String, Mat4>,
    /// Lowercased `.vmdl` path -> its own lowercased bone world matrices.
    pub item_bones: HashMap<String, HashMap<String, Mat4>>,
    /// Lowercased bone name -> skinning matrix (`world * inverse_bind`) on the hero body.
    pub hero_skin_mats: HashMap<String, Mat4>,
    /// Lowercased `.vmdl` path -> its own lowercased bone skinning matrices (`world * inverse_bind`).
    pub item_skin_mats: HashMap<String, HashMap<String, Mat4>>,
    /// Sampled vertex positions (in glTF space) on the hero body.
    pub hero_points: Vec<[f32; 3]>,
    /// Lowercased `.vmdl` path -> sampled vertex positions of that model.
    pub item_points: HashMap<String, Vec<[f32; 3]>>,
    /// Scene bounding center & radius in glTF space (for sane fallbacks/clamps).
    pub center: [f32; 3],
    pub radius: f32,
}

#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub enum BlendMode {
    /// `PARTICLE_OUTPUT_BLEND_MODE_ALPHA` (`blend_ctrl = +1.0`, premul `ONE, ONE_MINUS_SRC_ALPHA`).
    Alpha,
    /// `PARTICLE_OUTPUT_BLEND_MODE_ADD` (`blend_ctrl = 0.0`, premul `ONE, ONE_MINUS_SRC_ALPHA`).
    Add,
    /// `PARTICLE_OUTPUT_BLEND_MODE_BLEND_ADD` (`blend_ctrl = -1.0`, premul `ONE, ONE_MINUS_SRC_ALPHA`).
    BlendAdd,
    /// `PARTICLE_OUTPUT_BLEND_MODE_HALF_BLEND_ADD` (`blend_ctrl = +0.5`, premul `ONE, ONE_MINUS_SRC_ALPHA`).
    HalfBlendAdd,
    /// `PARTICLE_OUTPUT_BLEND_MODE_NEG_HALF_BLEND_ADD` (`blend_ctrl = -0.5`, premul `ONE, ONE_MINUS_SRC_ALPHA`).
    NegHalfBlendAdd,
    /// `PARTICLE_OUTPUT_BLEND_MODE_MOD2X` (`DST_COLOR, SRC_COLOR`, `mix(0.5, rgb, a)`).
    Mod2X,
}

impl BlendMode {
    /// Exact `cb1[1].w` constant from `particles.dll` (`DAT_18048a350`).
    pub fn blend_ctrl(self) -> f32 {
        match self {
            BlendMode::Alpha => 1.0,
            BlendMode::Add => 0.0,
            BlendMode::BlendAdd => -1.0,
            BlendMode::HalfBlendAdd => 0.5,
            BlendMode::NegHalfBlendAdd => -0.5,
            BlendMode::Mod2X => 0.0,
        }
    }
}

/// Loaded sprite texture (or packed animated spritesheet atlas) ready for OpenGL upload.
pub struct FxTextureData {
    pub size: [usize; 2],
    pub rgba: Vec<u8>,
    pub sheet: Option<SpriteSheet>,
    pub sequences: Vec<(i32, SpriteSheet)>,
    /// True for single-frame textures so ropes with `m_flTextureVWorldSize` tile smoothly along V.
    pub repeat_v: bool,
    /// Packed atlases stop before mip levels can combine different frames.
    pub max_mip_level: Option<u32>,
}

impl FxTextureData {
    /// Generated whole-image mips would mix neighboring sprites in a packed
    /// sheet. A full-image sequence with half-texel insets is not a packed atlas.
    pub fn has_packed_frames(&self) -> bool {
        let full = self.size.map(|n| 1.0-1.0/n.max(1) as f32);
        self.sheet.iter().chain(self.sequences.iter().map(|(_,s)|s))
            .flat_map(|s|&s.frames)
            .any(|f| f.uv[2]-f.uv[0]+1e-6<full[0] || f.uv[3]-f.uv[1]+1e-6<full[1])
    }

    /// Give every authored frame its own aligned, edge-padded cell. Mip
    /// generation then filters each frame independently, including its alpha.
    /// Sampling and animation still use the original pixel coordinates/durations.
    fn prepare_mipmapped_atlas(&mut self, secondary_texture: bool, remaining_bytes: &mut usize) {
        if !self.has_packed_frames() { return; }
        self.max_mip_level = Some(0);
        // Secondary layers address the original image with independent UVs.
        if secondary_texture { return; }
        let [w, h] = self.size;
        if w == 0 || h == 0 || self.rgba.len() != w*h*4 { return; }
        let mut frames = Vec::new();
        let mut indices = HashMap::new();
        for frame in self.sheet.iter().chain(self.sequences.iter().map(|(_,s)|s)).flat_map(|s|&s.frames) {
            let key = frame.uv.map(f32::to_bits);
            if indices.contains_key(&key) { continue; }
            let [u0,v0,u1,v1] = frame.uv;
            if !frame.uv.iter().all(|v| v.is_finite() && (0.0..=1.0).contains(v)) { return; }
            let rect = [(u0*w as f32).floor() as usize, (v0*h as f32).floor() as usize,
                (u1*w as f32).ceil() as usize, (v1*h as f32).ceil() as usize];
            if rect[2] <= rect[0] || rect[3] <= rect[1] { return; }
            indices.insert(key, frames.len());
            frames.push(rect);
        }
        if frames.is_empty() { return; }
        let cw = (frames.iter().map(|r| r[2]-r[0]).max().unwrap().next_power_of_two()*2).max(4);
        let ch = (frames.iter().map(|r| r[3]-r[1]).max().unwrap().next_power_of_two()*2).max(4);
        let columns = ((frames.len() as f32).sqrt().ceil() as usize).next_power_of_two();
        let rows = frames.len().div_ceil(columns).next_power_of_two();
        let size = [cw*columns, ch*rows];
        // Leave unusually large/sparse sheets on the existing safe base-level
        // path instead of expanding a small source into an enormous allocation.
        if size.iter().any(|n| *n>4096) || size[0]*size[1] > w*h*8 { return; }
        let extra_bytes = (size[0]*size[1]).saturating_sub(w*h)*4;
        if extra_bytes > *remaining_bytes { return; }
        let mut rgba = vec![0; size[0]*size[1]*4];
        let mut origins = Vec::with_capacity(frames.len());
        for (i, &[x0,y0,x1,y1]) in frames.iter().enumerate() {
            let cell = [(i%columns)*cw, (i/columns)*ch];
            let pad = [(cw-(x1-x0))/2, (ch-(y1-y0))/2];
            origins.push([cell[0]+pad[0], cell[1]+pad[1]]);
            for y in 0..ch {
                let sy = y0+y.saturating_sub(pad[1]).min(y1-y0-1);
                for x in 0..cw {
                    let sx = x0+x.saturating_sub(pad[0]).min(x1-x0-1);
                    let src = (sy*w+sx)*4;
                    let dst = ((cell[1]+y)*size[0]+cell[0]+x)*4;
                    rgba[dst..dst+4].copy_from_slice(&self.rgba[src..src+4]);
                }
            }
        }
        for sheet in self.sheet.iter_mut().chain(self.sequences.iter_mut().map(|(_,s)|s)) {
            for frame in &mut sheet.frames {
                let i = indices[&frame.uv.map(f32::to_bits)];
                let [x0,y0,_,_] = frames[i];
                let [x,y] = origins[i];
                frame.uv = [(x as f32+frame.uv[0]*w as f32-x0 as f32)/size[0] as f32,
                    (y as f32+frame.uv[1]*h as f32-y0 as f32)/size[1] as f32,
                    (x as f32+frame.uv[2]*w as f32-x0 as f32)/size[0] as f32,
                    (y as f32+frame.uv[3]*h as f32-y0 as f32)/size[1] as f32];
            }
        }
        self.size = size;
        self.rgba = rgba;
        *remaining_bytes -= extra_bytes;
        // At the last permitted level every cell still spans at least 2x2
        // texels. Its padded quarter-cell margins contain the bilinear footprint.
        self.max_mip_level = Some(cw.min(ch).ilog2().saturating_sub(1));
    }
}

type RopeRawPoint = ([f32; 3], f32, [f32; 3], f32, f32, f32, Option<[f32; 3]>);
type RopeSamplePoint = ([f32; 3], f32, [f32; 3], f32, bool, f32, f32, Option<[f32; 3]>);

/// Ready-to-simulate particle scene produced on the preview worker thread.
pub struct FxScene {
    pub textures: Vec<FxTextureData>,
    emitters: Vec<EmitterState>,
    rng: u64,
    time: f32,
    attachments: HashMap<String, HashMap<String, AttachmentDef>>,
    ordered_attachment_models: Vec<String>,
    ordered_item_skin_keys: Vec<String>,
    parent_samples_scratch: Vec<Vec<([f32; 3], f32)>>,
    rope_raw_scratch: Vec<RopeRawPoint>,
    rope_samples_scratch: Vec<RopeSamplePoint>,
    quad_sort_scratch: Vec<(f32, [u32; 6])>,
}

impl Default for FxScene {
    fn default() -> Self {
        Self {
            textures: Vec::new(),
            emitters: Vec::new(),
            rng: 0x9e37_79b9_7f4a_7c15,
            time: 0.0,
            attachments: HashMap::new(),
            ordered_attachment_models: Vec::new(),
            ordered_item_skin_keys: Vec::new(),
            parent_samples_scratch: Vec::new(),
            rope_raw_scratch: Vec::new(),
            rope_samples_scratch: Vec::new(),
            quad_sort_scratch: Vec::new(),
        }
    }
}

/// One billboard/trail/rope quad emitted by [`FxScene::build_batches`] in glTF model space.
/// Position (3), atlas UV (2), linear color (4), next-frame UV (2),
/// frame blend (1), and independent local UV for additional texture layers (2).
pub struct FxBatch {
    pub texture_idx: usize,
    pub blend: BlendMode,
    pub rope_rect: Option<[f32; 4]>,
    pub gradient: Option<FxGradient>,
    pub base_mix: FxTextureMix,
    pub base_enabled: bool,
    pub texture_layers: Vec<FxTextureLayer>,
    pub depth_feather: Option<[f32;2]>,
    pub depth_offset: [f32;3],
    pub bloom_only: bool,
    pub vertices: Vec<f32>,
    pub indices: Vec<u32>,
}

/// Maximum dynamic particle point lights forwarded to the hero fragment shader.
pub const MAX_FX_LIGHTS: usize = 16;

/// Dynamic point light emitted by `C_OP_RenderDeferredLight` in glTF model space.
#[derive(Clone, Copy, Debug)]
pub struct FxLight {
    pub pos: [f32; 3],
    pub radius: f32,
    /// Linear RGB color already premultiplied by intensity (`alpha * m_flAlphaScale`).
    pub color: [f32; 3],
    /// `1.0 - m_flStartFalloff` (`deferred_local_light_pc_50_ps` `cb0[2].z`).
    pub falloff_width: f32,
}

#[derive(Clone)]
pub struct FxTextureLayer {
    pub order: usize,
    pub texture_idx: usize,
    pub mix: FxTextureMix,
    pub blend: f32,
    pub scale: [f32; 2],
    pub offset: [f32; 2],
    pub rotation: f32,
    pub zoom: Option<f32>,
}

#[derive(Clone)]
struct TextureLayerDef {
    order: usize,
    texture_idx: usize,
    mix: FxTextureMix,
    blend: Option<CompiledFloatInput>,
    scale_u: Option<CompiledFloatInput>,
    scale_v: Option<CompiledFloatInput>,
    offset_u: Option<CompiledFloatInput>,
    offset_v: Option<CompiledFloatInput>,
    rotation: Option<CompiledFloatInput>,
    zoom_scale: Option<CompiledFloatInput>,
}

impl TextureLayerDef {
    fn at_time(&self, cps: &CpBank, time: f32) -> FxTextureLayer {
        let eval = |opt: &Option<CompiledFloatInput>, default: f32| {
            opt.as_ref().and_then(|v| v.eval_at(cps, time)).unwrap_or(default)
        };
        FxTextureLayer {
            order: self.order,
            texture_idx: self.texture_idx,
            mix: self.mix,
            blend: eval(&self.blend, 1.0),
            scale: [eval(&self.scale_u, 1.0), eval(&self.scale_v, 1.0)],
            offset: [eval(&self.offset_u, 0.0), eval(&self.offset_v, 0.0)],
            rotation: eval(&self.rotation, 0.0).to_radians(),
            zoom: self.zoom_scale.as_ref().and_then(|v| v.eval_at(cps, time)),
        }
    }
}

#[derive(Clone)]
pub struct FxGradient {
    pub order: usize,
    pub stops: Vec<(f32, [f32; 4])>,
    pub lookup: bool,
    pub rotation: f32,
    pub first: bool,
    pub mix: FxTextureMix,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct FxTextureMix {
    pub channels: i32,
    pub blend: i32,
}

impl FxScene {
    /// Refresh entity-follow control points before emission. Existing world
    /// particles keep their history; position-locked particles follow the bone.
    pub fn update_rig(&mut self, rig: &ModelRig) {
        let attachments = &self.attachments;
        let ordered_models = &self.ordered_attachment_models;
        let ordered_skin_keys = &self.ordered_item_skin_keys;
        for emitter in &mut self.emitters {
            if let SpawnShape::Snapshot { points, normals, binding: Some(binding), .. } = &mut emitter.spawn_shape {
                skin_snapshot_into(&binding.source, rig, binding.item_key.as_deref(), true, ordered_skin_keys, points, normals);
                if emitter.snapshot_follow {
                    for p in &mut emitter.particles {
                        if let Some(index) = p.snapshot_index {
                            if let Some(&point) = points.get(index) { p.pos = point; }
                            if emitter.snapshot_follow_normals { p.normal = normals.get(index).copied(); }
                        }
                    }
                }
            }
            for (&cp, driver) in &mut emitter.cps.drivers {
                let Some(value) = emitter.cps.cps.get_mut(cp).and_then(Option::as_mut) else { continue };
                let current = if driver.root {
                    lookup_bone(&rig.hero_bones, "root").or_else(|| lookup_bone(&rig.hero_bones, "root_0"))
                } else {
                    resolve_attachment_ordered(&driver.name, driver.item.as_deref(), driver.prefer_hero, rig, attachments, ordered_models)
                };
                if let Some(current) = current {
                    let offset = *driver.offset.get_or_insert_with(|| mul(&inverse_attachment(driver.initial), &value.mat));
                    value.mat = mul(&current, &offset);
                }
            }
        }
    }
    pub fn is_empty(&self) -> bool {
        self.emitters.is_empty()
    }

    #[allow(dead_code)]
    pub fn particle_count(&self) -> usize {
        self.emitters.iter().map(|e| e.particles.len()).sum()
    }

    /// Advances all emitters by `dt` seconds.
    pub fn step(&mut self, dt: f32) {
        if self.emitters.is_empty() || dt <= 0.0 {
            return;
        }
        let dt = dt.min(0.05);
        self.time += dt;
        let mut total: usize = self.emitters.iter().map(|e| e.particles.len()).sum();

        // Snapshot visible parent live `(pos, alpha)` for `C_INIT_CreateFromParentParticles`
        // and `C_INIT_InheritFromParentParticles` into reusable per-emitter buffers.
        if self.parent_samples_scratch.len() < self.emitters.len() {
            self.parent_samples_scratch.resize_with(self.emitters.len(), Vec::new);
        }
        for (e, buf) in self.emitters.iter().zip(self.parent_samples_scratch.iter_mut()) {
            buf.clear();
            if e.has_child_from_parent {
                buf.extend(
                    e.particles
                        .iter()
                        .filter(|p| p.alpha > 0.01)
                        .map(|p| (p.pos, p.alpha)),
                );
            }
        }

        for idx in 0..self.emitters.len() {
            let parent_idx = self.emitters[idx].parent_idx;
            let parent_pts: &[([f32; 3], f32)] = parent_idx
                .and_then(|pi| self.parent_samples_scratch.get(pi))
                .map(Vec::as_slice)
                .unwrap_or(&[]);
            let emitter = &mut self.emitters[idx];
            let prev_len = emitter.particles.len();
            let budget = MAX_TOTAL_PARTICLES.saturating_sub(total);
            emitter.step(dt, self.time, parent_pts, budget, &mut self.rng);
            total = total.saturating_sub(prev_len) + emitter.particles.len();
        }
    }

    /// Builds camera-aligned billboard, trail, and rope geometry grouped by `(texture, blend)`,
    /// reusing existing batch and scratch `Vec` capacities in `out`.
    pub fn build_batches_into(
        &mut self,
        cam_pos: [f32; 3],
        cam_right: [f32; 3],
        cam_up: [f32; 3],
        cam_fwd: [f32; 3],
        tan_half_fov: f32,
        out: &mut Vec<FxBatch>,
    ) {
        // Recycle previous frame's vertex/index buffers so steady-state frames avoid reallocating.
        let mut recycled: Vec<(Vec<f32>, Vec<u32>, Vec<FxTextureLayer>)> = out
            .drain(..)
            .map(|mut b| {
                b.vertices.clear();
                b.indices.clear();
                b.texture_layers.clear();
                (b.vertices, b.indices, b.texture_layers)
            })
            .collect();
        let textures = &self.textures;
        let scene_time = self.time;
        let rope_raw = &mut self.rope_raw_scratch;
        let rope_samples = &mut self.rope_samples_scratch;

        for emitter in &self.emitters {
            if emitter.particles.is_empty() || emitter.renderers.is_empty() {
                continue;
            }
            let last_dt = emitter.last_dt.max(1e-3);
            for r in &emitter.renderers {
                if matches!(r.kind, RendererKind::DeferredLight { .. }) {
                    continue;
                }
                let tex_meta = textures.get(r.texture_idx);
                let rope_rect = if matches!(r.kind, RendererKind::Rope(_)) {
                    tex_meta.and_then(|t| t.sheet.as_ref()).and_then(|s| s.frames.first()).map(|f| f.uv)
                } else { None };
                let collection_age=(emitter.elapsed-emitter.start_delay).max(0.0);
                let est_verts = emitter.particles.len().saturating_mul(4 * FX_VERTEX_FLOATS);
                let est_idxs = emitter.particles.len().saturating_mul(6);
                let (mut vertices, mut indices, mut layers) = recycled
                    .pop()
                    .unwrap_or_else(|| (Vec::with_capacity(est_verts), Vec::with_capacity(est_idxs), Vec::with_capacity(r.texture_layers.len())));
                vertices.reserve(est_verts);
                indices.reserve(est_idxs);
                layers.extend(r.texture_layers.iter().map(|l| l.at_time(&emitter.cps, collection_age)));
                out.push(FxBatch {
                    texture_idx: r.texture_idx,
                    blend: r.blend,
                    rope_rect,
                    gradient: r.gradient.clone(),
                    base_mix: r.base_mix,
                    base_enabled: r.base_enabled,
                    texture_layers: layers,
                    depth_feather: r.depth_feather,
                    depth_offset: cam_fwd.map(|v| -r.depth_bias * v),
                    bloom_only: r.bloom_only,
                    vertices,
                    indices,
                });
                let group = out.last_mut().unwrap();
                let entry = &mut (&mut group.vertices, &mut group.indices);
                let uv_for = |p: &Particle| -> SpriteSample {
                    let mut sample = tex_meta.and_then(|t| t.sequences.iter().find(|(id,_)| *id == p.sequence)
                        .map(|(_,sheet)| sheet).or(t.sheet.as_ref())).map(|sheet| {
                        let age = if r.fit_lifetime { p.age / p.lifetime.max(1e-6) } else { p.age };
                        let phase = age * r.anim_rate / if r.animate_fps { sheet.frames.len().max(1) as f32 } else { 1.0 };
                        sheet.sample(phase, r.interpolate)
                    }).unwrap_or_default();
                    for uv in [&mut sample.uv, &mut sample.next_uv] {
                        if r.flip_u { uv.swap(0, 2); }
                        if r.flip_v { uv.swap(1, 3); }
                    }
                    sample
                };
                match r.kind {
                    RendererKind::Sprite => {
                        for p in &emitter.particles {
                            let pos = apply_camera_bias(p.pos, cam_fwd, r.camera_bias);
                            let mut rad = p.radius * r.radius_scale;
                            let mut alpha = (p.alpha * r.alpha_scale).clamp(0.0, 1.0);
                            let mut col_fade = 1.0f32;
                            apply_screen_size_controls(
                                pos,
                                cam_pos,
                                tan_half_fov,
                                r,
                                emitter.max_radius,
                                &mut rad,
                                &mut alpha,
                                &mut col_fade,
                            );
                            if rad < 0.001 || alpha < 0.004 {
                                continue;
                            }
                            let (basis_x, basis_y) = if r.world_z_aligned {
                                ([1.0, 0.0, 0.0], [0.0, 0.0, 1.0])
                            } else if r.align_to_normal {
                                if let Some(n) = p.normal {
                                    let up_ref = if n[1].abs() < 0.9 { [0.0, 1.0, 0.0] } else { [1.0, 0.0, 0.0] };
                                    let tx = normalize(cross(up_ref, n));
                                    let ty = normalize(cross(n, tx));
                                    (tx, ty)
                                } else {
                                    (cam_right, cam_up)
                                }
                            } else {
                                (cam_right, cam_up)
                            };
                            let (c, s) = (p.roll.cos(), p.roll.sin());
                            let rx = [
                                (basis_x[0] * c + basis_y[0] * s) * rad,
                                (basis_x[1] * c + basis_y[1] * s) * rad,
                                (basis_x[2] * c + basis_y[2] * s) * rad,
                            ];
                            let ry = [
                                (-basis_x[0] * s + basis_y[0] * c) * rad,
                                (-basis_x[1] * s + basis_y[1] * c) * rad,
                                (-basis_x[2] * s + basis_y[2] * c) * rad,
                            ];
                            let age_norm = (p.age / p.lifetime.max(1e-6)).clamp(0.0, 1.0);
                            let col = shade_color(p.color, alpha, col_fade, age_norm, p.age, r);
                            push_quad(entry, pos, rx, ry, uv_for(p), col);
                        }
                    }
                    RendererKind::Trail(tr) => {
                        for p in &emitter.particles {
                            let mut alpha = (p.alpha * r.alpha_scale).clamp(0.0, 1.0);
                            if alpha < 0.004 {
                                continue;
                            }
                            // Exact Source 2 C_OP_RenderTrails length math (`decompile_2622.c` + `decompile_2690.c`):
                            //   fade = min(1.0, age / length_fade_in)
                            //   len  = clamp(rate_mul * length_scale * field10 * |delta| * fade, min_len, max_len)
                            let fade = if tr.length_fade_in > 1e-6 {
                                (p.age / tr.length_fade_in).min(1.0)
                            } else {
                                1.0
                            };
                            let base_pos = apply_camera_bias(p.pos, cam_fwd, r.camera_bias);
                            let tv_len = len3(p.trail_vec);
                            let (head, tail, axis, len) = if tv_len > 1e-5 {
                                // `C_INIT_InitVec` field 2 (`PREV_XYZ`) sets `prev_pos = pos + trail_vec`.
                                // Thus head = `pos` (v=0 before flip_v, v=1 with flip_v = flame base on blade)
                                // and tail = `pos + normalize(trail_vec) * len` (rising flame tip).
                                let rate_mul = if tr.ignore_dt { 1.0 } else { 1.0 / last_dt };
                                let l = (tv_len * rate_mul * tr.length_scale * p.trail_len * fade)
                                    .clamp(tr.min_length, tr.max_length)
                                    .min(emitter.max_radius * 3.0);
                                if l < 1e-4 {
                                    continue;
                                }
                                let ax = [p.trail_vec[0] / tv_len, p.trail_vec[1] / tv_len, p.trail_vec[2] / tv_len];
                                let tpos = [
                                    base_pos[0] + ax[0] * l,
                                    base_pos[1] + ax[1] * l,
                                    base_pos[2] + ax[2] * l,
                                ];
                                (base_pos, tpos, ax, l)
                            } else {
                                let delta = sub(p.pos, p.prev_pos);
                                let dlen = len3(delta);
                                let (dir, speed_or_dist) = if dlen > 1e-6 {
                                    let mag = if tr.ignore_dt { dlen } else { dlen / last_dt };
                                    (delta, mag)
                                } else {
                                    // Verlet initial velocity without `C_OP_BasicMovement`
                                    // (e.g. PA eye streaks `pa_arcana_elder_eyes_glow_b`):
                                    // `|pos - prev_pos| / dt == |vel|`.
                                    let vlen = len3(p.vel);
                                    let mag = if tr.ignore_dt { vlen * last_dt } else { vlen };
                                    (p.vel, mag)
                                };
                                let dir_len = len3(dir);
                                if dir_len < 1e-6 {
                                    continue;
                                }
                                let l = (speed_or_dist * tr.length_scale * p.trail_len * fade)
                                    .clamp(tr.min_length, tr.max_length)
                                    .min(emitter.max_radius * 3.0);
                                if l < 1e-4 {
                                    continue;
                                }
                                let ax = [dir[0] / dir_len, dir[1] / dir_len, dir[2] / dir_len];
                                let tpos = [
                                    base_pos[0] - ax[0] * l,
                                    base_pos[1] - ax[1] * l,
                                    base_pos[2] - ax[2] * l,
                                ];
                                (base_pos, tpos, ax, l)
                            };
                            // `decompile_2690.c` L741: `radius = min(radius, constrain_ratio * len)`.
                            let mut rad = p.radius * r.radius_scale;
                            if tr.constrain_ratio > 0.0 {
                                rad = rad.min(tr.constrain_ratio * len);
                            }
                            let mut col_fade = 1.0f32;
                            apply_screen_size_controls(
                                base_pos,
                                cam_pos,
                                tan_half_fov,
                                r,
                                emitter.max_radius,
                                &mut rad,
                                &mut alpha,
                                &mut col_fade,
                            );
                            if rad < 0.001 || alpha < 0.004 {
                                continue;
                            }
                            let mut side = cross(axis, cam_fwd);
                            let slen = len3(side);
                            if slen < 1e-4 {
                                side = cam_right;
                            } else {
                                side = [side[0] / slen, side[1] / slen, side[2] / slen];
                            }
                            let head_w = rad * tr.head_radius_scale;
                            let tail_w = rad * tr.tail_radius_scale;
                            let head_hw = [side[0] * head_w, side[1] * head_w, side[2] * head_w];
                            let tail_hw = [side[0] * tail_w, side[1] * tail_w, side[2] * tail_w];
                            let head_rgb = [
                                (p.color[0] * tr.head_color_scale[0]).clamp(0.0, 1.0),
                                (p.color[1] * tr.head_color_scale[1]).clamp(0.0, 1.0),
                                (p.color[2] * tr.head_color_scale[2]).clamp(0.0, 1.0),
                            ];
                            let tail_rgb = [
                                (p.color[0] * tr.tail_color_scale[0]).clamp(0.0, 1.0),
                                (p.color[1] * tr.tail_color_scale[1]).clamp(0.0, 1.0),
                                (p.color[2] * tr.tail_color_scale[2]).clamp(0.0, 1.0),
                            ];
                            let age_norm = (p.age / p.lifetime.max(1e-6)).clamp(0.0, 1.0);
                            let head_col = shade_color(head_rgb, (alpha * tr.head_alpha_scale).clamp(0.0, 1.0), col_fade, age_norm, p.age, r);
                            let tail_col = shade_color(tail_rgb, (alpha * tr.tail_alpha_scale).clamp(0.0, 1.0), col_fade, age_norm, p.age, r);
                            push_trail_quad(entry, head, tail, head_hw, tail_hw, uv_for(p), head_col, tail_col);
                        }
                    }
                    RendererKind::Rope(rp) => {
                        let n = emitter.particles.len();
                        if n < 2 {
                            continue;
                        }
                        // Exact Source 2 `C_OP_RenderRopes` (`decompile_2653.c`):
                        // 4-CP Catmull-Rom spline tessellation + cumulative world-space V tiling.
                        rope_raw.clear();
                        rope_raw.reserve(n);
                        for p in &emitter.particles {
                            let pos = apply_camera_bias(p.pos, cam_fwd, r.camera_bias);
                            let rad = (p.radius * r.radius_scale).clamp(0.001, emitter.max_radius);
                            let alpha = (p.alpha * r.alpha_scale).clamp(0.0, 1.0);
                            let age_norm = (p.age / p.lifetime.max(1e-6)).clamp(0.0, 1.0);
                            rope_raw.push((pos, rad, p.color, alpha, age_norm, p.age, p.normal));
                        }
                        let tess = rp.tesselation.clamp(1, 6);
                        let max_seg_jump = emitter.max_radius * 4.5;
                        rope_samples.clear();
                        rope_samples.reserve((n - 1) * tess + 1);
                        for k in 0..(n - 1) {
                            let jump = len3(sub(rope_raw[k + 1].0, rope_raw[k].0)) > max_seg_jump;
                            let p0 = rope_raw[k.saturating_sub(1)];
                            let p1 = rope_raw[k];
                            let p2 = rope_raw[k + 1];
                            let p3 = rope_raw[(k + 2).min(n - 1)];
                            let steps = if jump { 1 } else { tess };
                            for s in 0..steps {
                                let t = s as f32 / steps as f32;
                                let pos = catmull_rom_vec3(p0.0, p1.0, p2.0, p3.0, t);
                                let rad = catmull_rom_f32(p0.1, p1.1, p2.1, p3.1, t).max(0.001);
                                let rgb = [
                                    (p1.2[0] + (p2.2[0] - p1.2[0]) * t).clamp(0.0, 1.0),
                                    (p1.2[1] + (p2.2[1] - p1.2[1]) * t).clamp(0.0, 1.0),
                                    (p1.2[2] + (p2.2[2] - p1.2[2]) * t).clamp(0.0, 1.0),
                                ];
                                let alpha = (p1.3 + (p2.3 - p1.3) * t).clamp(0.0, 1.0);
                                let age_norm = (p1.4 + (p2.4 - p1.4) * t).clamp(0.0, 1.0);
                                let age = p1.5 + (p2.5 - p1.5) * t;
                                let nrm = match (p1.6, p2.6) {
                                    (Some(a), Some(b)) => Some(normalize([
                                        a[0] + (b[0] - a[0]) * t,
                                        a[1] + (b[1] - a[1]) * t,
                                        a[2] + (b[2] - a[2]) * t,
                                    ])),
                                    (Some(a), None) => Some(a),
                                    (None, Some(b)) => Some(b),
                                    (None, None) => None,
                                };
                                rope_samples.push((pos, rad, rgb, alpha, jump && s == 0, age_norm, age, nrm));
                            }
                        }
                        let last = rope_raw[n - 1];
                        rope_samples.push((last.0, last.1, last.2, last.3, false, last.4, last.5, last.6));

                        let m = rope_samples.len();
                        let inv_m = 1.0 / (m - 1).max(1) as f32;
                        let inv_v_world = 1.0 / rp.tex_v_world_size.max(1.0);
                        let (u_l, u_r) = if r.flip_u { (1.0f32, 0.0f32) } else { (0.0f32, 1.0f32) };
                        let base = (entry.0.len() / FX_VERTEX_FLOATS) as u32;
                        let mut cum_dist_s2 = 0.0f32;
                        let mut prev_side: Option<[f32; 3]> = None;
                        let span = tess.max(2);
                        for k in 0..m {
                            let (pos, mut rad, rgb, mut alpha, _, age_norm, age, nrm) = rope_samples[k];
                            if k > 0 {
                                let step_d = len3(sub(pos, rope_samples[k - 1].0));
                                if step_d <= max_seg_jump {
                                    cum_dist_s2 += step_d / S2_SCALE;
                                } else {
                                    prev_side = None;
                                }
                            }
                            let mut col_fade = 1.0f32;
                            apply_screen_size_controls(
                                pos,
                                cam_pos,
                                tan_half_fov,
                                r,
                                emitter.max_radius,
                                &mut rad,
                                &mut alpha,
                                &mut col_fade,
                            );
                            let t_end = k as f32 * inv_m;
                            let end_fade = (t_end * 12.0).min((1.0 - t_end) * 12.0).clamp(0.0, 1.0);
                            alpha *= end_fade;
                            let col = shade_color(rgb, alpha, col_fade, age_norm, age, r);

                            // Smooth tangent across the local control-point neighborhood without
                            // crossing jump breaks so spawn jitter doesn't twist wide ribbons.
                            let mut k0 = k;
                            while k0 > 0 && k - k0 < span && !rope_samples[k0 - 1].4 {
                                k0 -= 1;
                            }
                            let mut k1 = k;
                            while k1 + 1 < m && k1 - k < span && !rope_samples[k1].4 {
                                k1 += 1;
                            }
                            let tang = sub(rope_samples[k1].0, rope_samples[k0].0);
                            let tlen = len3(tang);
                            let axis = if tlen > 1e-5 {
                                [tang[0] / tlen, tang[1] / tlen, tang[2] / tlen]
                            } else {
                                [0.0, 1.0, 0.0]
                            };
                            let mut side = if r.align_to_normal {
                                let s = nrm.map(|n| cross(axis, n)).unwrap_or([0.0; 3]);
                                if len3(s) > 1e-4 { s } else { cross(axis, cam_fwd) }
                            } else {
                                cross(axis, cam_fwd)
                            };
                            let slen = len3(side);
                            if slen < 1e-4 {
                                side = prev_side.unwrap_or(cam_right);
                            } else {
                                side = [side[0] / slen, side[1] / slen, side[2] / slen];
                            }
                            if let Some(ps) = prev_side {
                                if dot(side, ps) < 0.0 {
                                    side = [-side[0], -side[1], -side[2]];
                                }
                            }
                            prev_side = Some(side);
                            let mut v = (rp.tex_v_scroll_rate * scene_time + rp.tex_v_offset + cum_dist_s2) * inv_v_world;
                            if r.flip_v {
                                v = 1.0 - v;
                            }
                            let mut lp = [pos[0] - side[0] * rad, pos[1] - side[1] * rad, pos[2] - side[2] * rad];
                            let mut rp_pt = [pos[0] + side[0] * rad, pos[1] + side[1] * rad, pos[2] + side[2] * rad];
                            // Prevent inner-edge foldover (bowtie caustics) when a wide ribbon bends
                            // tighter than its half-width.
                            if k > 0 && !rope_samples[k - 1].4 {
                                let pbase = entry.0.len() - 2 * FX_VERTEX_FLOATS;
                                let pl = [entry.0[pbase], entry.0[pbase + 1], entry.0[pbase + 2]];
                                let pr = [
                                    entry.0[pbase + FX_VERTEX_FLOATS],
                                    entry.0[pbase + FX_VERTEX_FLOATS + 1],
                                    entry.0[pbase + FX_VERTEX_FLOATS + 2],
                                ];
                                let step_dir = sub(pos, rope_samples[k - 1].0);
                                let step_len = len3(step_dir);
                                if step_len > 1e-5 && step_len <= max_seg_jump {
                                    let sd = [step_dir[0] / step_len, step_dir[1] / step_len, step_dir[2] / step_len];
                                    let dl = dot(sub(lp, pl), sd);
                                    if dl < 0.0 {
                                        for c in 0..3 {
                                            lp[c] -= sd[c] * dl;
                                        }
                                    }
                                    let dr = dot(sub(rp_pt, pr), sd);
                                    if dr < 0.0 {
                                        for c in 0..3 {
                                            rp_pt[c] -= sd[c] * dr;
                                        }
                                    }
                                }
                            }
                            let [lx, ly, lz] = lp;
                            let [rx, ry, rz] = rp_pt;
                            entry.0.extend_from_slice(&[lx, ly, lz, u_l, v, col[0], col[1], col[2], col[3], u_l, v, 0.0, 0.0, v]);
                            entry.0.extend_from_slice(&[rx, ry, rz, u_r, v, col[0], col[1], col[2], col[3], u_r, v, 0.0, 1.0, v]);
                        }
                        for k in 0..(m - 1) {
                            if rope_samples[k].4 {
                                continue;
                            }
                            let d = len3(sub(rope_samples[k + 1].0, rope_samples[k].0));
                            if d > max_seg_jump {
                                continue;
                            }
                            let i0 = base + (k as u32) * 2;
                            entry.1.extend_from_slice(&[i0, i0 + 1, i0 + 3, i0, i0 + 3, i0 + 2]);
                        }
                    }
                    RendererKind::DeferredLight { .. } => {}
                }
            }
        }

        // Draw MOD2X modulation passes first, then alpha/blend-add layers, then pure additive glows on top.
        out.retain(|b| !b.vertices.is_empty());
        for batch in out.iter_mut() {
            if batch.blend != BlendMode::Add && batch.blend != BlendMode::Mod2X {
                sort_transparent_quads(&batch.vertices, &mut batch.indices, cam_fwd, &mut self.quad_sort_scratch);
            }
        }
        out.sort_by_key(|b| match b.blend {
            BlendMode::Mod2X => 0,
            BlendMode::Alpha => 1,
            BlendMode::HalfBlendAdd => 2,
            BlendMode::NegHalfBlendAdd => 3,
            BlendMode::BlendAdd => 4,
            BlendMode::Add => 5,
        });
    }

    /// Collect active `C_OP_RenderDeferredLight` point lights in glTF model space into `lights`.
    pub fn build_lights_into(&self, lights: &mut Vec<FxLight>) {
        lights.clear();
        for emitter in &self.emitters {
            if emitter.particles.is_empty() || emitter.renderers.is_empty() {
                continue;
            }
            for r in &emitter.renderers {
                let RendererKind::DeferredLight { start_falloff } = r.kind else { continue };
                let falloff_width = (1.0 - start_falloff).clamp(1e-4, 1.0);
                for p in &emitter.particles {
                    let radius = (p.radius * r.radius_scale).clamp(0.0, 20.0);
                    let intensity = (p.alpha * r.alpha_scale).clamp(0.0, 16.0);
                    if radius < 0.02 || intensity < 0.01 {
                        continue;
                    }
                    let age_norm = (p.age / p.lifetime.max(1e-6)).clamp(0.0, 1.0);
                    let rgb = apply_color_scale(p.color, r.color_scale.eval(age_norm, p.age), r.color_blend_type);
                    let lin = if r.gamma_correct { rgb.map(srgb_to_linear) } else { rgb };
                    let color = [lin[0] * intensity, lin[1] * intensity, lin[2] * intensity];
                    if color.iter().all(|&c| c.is_finite()) && p.pos.iter().all(|&v| v.is_finite()) {
                        lights.push(FxLight { pos: p.pos, radius, color, falloff_width });
                    }
                }
            }
        }
        if lights.len() > MAX_FX_LIGHTS {
            lights.sort_by(|a, b| {
                let sa = (a.color[0] + a.color[1] + a.color[2]) * a.radius;
                let sb = (b.color[0] + b.color[1] + b.color[2]) * b.radius;
                sb.total_cmp(&sa)
            });
            lights.truncate(MAX_FX_LIGHTS);
        }
    }
}

fn sort_transparent_quads(vertices: &[f32], indices: &mut [u32], forward: [f32; 3], quads: &mut Vec<(f32, [u32; 6])>) {
    quads.clear();
    quads.reserve(indices.len() / 6);
    for q in indices.chunks_exact(6) {
        let mut depth = 0.0;
        for &index in q {
            let offset = index as usize * FX_VERTEX_FLOATS;
            if let Some(p) = vertices.get(offset..offset + 3) {
                depth += p[0] * forward[0] + p[1] * forward[1] + p[2] * forward[2];
            }
        }
        quads.push((depth, [q[0], q[1], q[2], q[3], q[4], q[5]]));
    }
    quads.sort_by(|a, b| b.0.total_cmp(&a.0));
    for (out, &(_, q)) in indices.chunks_exact_mut(6).zip(quads.iter()) {
        out.copy_from_slice(&q);
    }
}

fn apply_camera_bias(pos: [f32; 3], cam_fwd: [f32; 3], bias: f32) -> [f32; 3] {
    if bias.abs() < 1e-5 {
        return pos;
    }
    // Positive Source 2 camera bias moves toward the camera (-cam_fwd);
    // negative camera bias (e.g. -24 on blade backing glows) moves behind geometry (+cam_fwd).
    [
        pos[0] - cam_fwd[0] * bias,
        pos[1] - cam_fwd[1] * bias,
        pos[2] - cam_fwd[2] * bias,
    ]
}

/// Exact screen-space size fade & clamp from `spritecard_pc_50_vs` (`vs_camsprite_min.asm` L1197-1217).
fn apply_screen_size_controls(
    pos: [f32; 3],
    cam_pos: [f32; 3],
    tan_half_fov: f32,
    r: &RendererDef,
    max_radius: f32,
    rad: &mut f32,
    alpha: &mut f32,
    col_fade: &mut f32,
) {
    let dist = len3(sub(cam_pos, pos)).max(0.05);
    let screen_scale = dist * tan_half_fov.max(0.05);
    if r.start_fade_size < r.end_fade_size && r.end_fade_size < 100.0 {
        let start_r = screen_scale * r.start_fade_size;
        let end_r = screen_scale * r.end_fade_size;
        if *rad > start_r {
            let fade = (1.0 - (*rad - start_r) / (end_r - start_r).max(1e-5)).clamp(0.0, 1.0);
            *alpha *= fade;
            *col_fade *= fade;
        }
    }
    if r.min_size > 0.0 {
        *rad = rad.max(screen_scale * r.min_size);
    }
    if r.max_size > 0.0 && r.max_size < 100.0 {
        *rad = rad.min(screen_scale * r.max_size);
    }
    *rad = rad.clamp(0.0, max_radius);
}

/// Exact Source 2 `m_vecColorScale` + `m_nColorBlendType` evaluation
/// (`particles.dll` `0x18028ad90` + `FUN_18008ab70` + `0x18008ac60`),
/// applied in `[0, 1]` space before `srgb_to_linear` and overbright.
pub(crate) fn apply_color_scale(c: [f32; 3], s: [f32; 3], blend_type: u8) -> [f32; 3] {
    let out = match blend_type {
        0 => [c[0] * s[0], c[1] * s[1], c[2] * s[2]], // PARTICLE_COLOR_BLEND_MULTIPLY
        1 | 5 => [c[0] * (2.0 * s[0]), c[1] * (2.0 * s[1]), c[2] * (2.0 * s[2])], // MULTIPLY2X / MOD2X
        2 => [
            if s[0].abs() > 1e-6 { c[0] / s[0] } else { c[0] },
            if s[1].abs() > 1e-6 { c[1] / s[1] } else { c[1] },
            if s[2].abs() > 1e-6 { c[2] / s[2] } else { c[2] },
        ], // PARTICLE_COLOR_BLEND_DIVIDE
        3 => [c[0] + s[0], c[1] + s[1], c[2] + s[2]], // PARTICLE_COLOR_BLEND_ADD
        4 => [c[0] - s[0], c[1] - s[1], c[2] - s[2]], // PARTICLE_COLOR_BLEND_SUBTRACT
        6 => [
            1.0 - (1.0 - c[0]) * (1.0 - s[0]),
            1.0 - (1.0 - c[1]) * (1.0 - s[1]),
            1.0 - (1.0 - c[2]) * (1.0 - s[2]),
        ], // PARTICLE_COLOR_BLEND_SCREEN
        7 => [c[0].max(s[0]), c[1].max(s[1]), c[2].max(s[2])], // PARTICLE_COLOR_BLEND_MAX
        8 => [c[0].min(s[0]), c[1].min(s[1]), c[2].min(s[2])], // PARTICLE_COLOR_BLEND_MIN
        9 => s, // PARTICLE_COLOR_BLEND_REPLACE
        10 => [(c[0] + s[0]) * 0.5, (c[1] + s[1]) * 0.5, (c[2] + s[2]) * 0.5], // PARTICLE_COLOR_BLEND_AVERAGE
        11 => [1.0 - c[0] * s[0], 1.0 - c[1] * s[1], 1.0 - c[2] * s[2]], // PARTICLE_COLOR_BLEND_NEGATE
        12 => {
            let lum = s[0] * 0.2125 + s[1] * 0.7154 + s[2] * 0.0721;
            [c[0] * lum, c[1] * lum, c[2] * lum]
        } // PARTICLE_COLOR_BLEND_LUMINANCE
        _ => [c[0] * s[0], c[1] * s[1], c[2] * s[2]],
    };
    [
        if out[0].is_finite() { out[0].clamp(0.0, 1.0) } else { 0.0 },
        if out[1].is_finite() { out[1].clamp(0.0, 1.0) } else { 0.0 },
        if out[2].is_finite() { out[2].clamp(0.0, 1.0) } else { 0.0 },
    ]
}

/// Exact Source 2 vertex color shading (`spritecard_pc_50_vs` + `spritecard_pc_50_ps` `cb1[1].z`, `cb1[4].xyz`).
fn shade_color(rgb: [f32; 3], alpha: f32, col_fade: f32, age_norm: f32, age: f32, r: &RendererDef) -> [f32; 4] {
    let rgb = apply_color_scale(rgb, r.color_scale.eval(age_norm, age), r.color_blend_type);
    // spritecard VS selects between the authored color and sRGB conversion.
    // CBaseRendererSource2 +0x17f8 defaults to true, but effects may disable it.
    let lin = if r.gamma_correct { rgb.map(srgb_to_linear) } else { rgb };
    match r.blend {
        BlendMode::Mod2X => {
            let mul = r.overbright.clamp(0.1, 8.0) * col_fade;
            [
                (lin[0] * mul).min(4.0),
                (lin[1] * mul).min(4.0),
                (lin[2] * mul).min(4.0),
                alpha.clamp(0.0, 1.0),
            ]
        }
        _ => {
            // `ps_med1_i110.asm` L414 & L602-607:
            //   hdr_rgb = tex_lin * v_col_lin * overbright * (1 + add_self) * g_flToneMapScalarLinear
            let mul = r.overbright.max(0.0) * (1.0 + r.add_self.max(0.0)) * S2_TONEMAP_SCALAR * col_fade;
            [
                (lin[0] * mul).min(24.0),
                (lin[1] * mul).min(24.0),
                (lin[2] * mul).min(24.0),
                alpha.clamp(0.0, 1.0),
            ]
        }
    }
}

fn push_quad(
    dst: &mut (&mut Vec<f32>, &mut Vec<u32>),
    center: [f32; 3],
    rx: [f32; 3],
    ry: [f32; 3],
    uv: SpriteSample,
    col: [f32; 4],
) {
    let base = (dst.0.len() / FX_VERTEX_FLOATS) as u32;
    let [u0, v0, u1, v1] = uv.uv;
    let [nu0, nv0, nu1, nv1] = uv.next_uv;
    let corners = [
        ([-1.0f32, -1.0f32], [u0, v1], [nu0, nv1]),
        ([1.0, -1.0], [u1, v1], [nu1, nv1]),
        ([1.0, 1.0], [u1, v0], [nu1, nv0]),
        ([-1.0, 1.0], [u0, v0], [nu0, nv0]),
    ];
    for ([sx, sy], [u, v], [nu, nv]) in corners {
        dst.0.extend_from_slice(&[
            center[0] + rx[0] * sx + ry[0] * sy,
            center[1] + rx[1] * sx + ry[1] * sy,
            center[2] + rx[2] * sx + ry[2] * sy,
            u,
            v,
            col[0],
            col[1],
            col[2],
            col[3],
            nu, nv, uv.blend,
            (sx+1.0)*0.5, (1.0-sy)*0.5,
        ]);
    }
    dst.1.extend_from_slice(&[base, base + 1, base + 2, base, base + 2, base + 3]);
}

#[allow(clippy::too_many_arguments)]
fn push_trail_quad(
    dst: &mut (&mut Vec<f32>, &mut Vec<u32>),
    head: [f32; 3],
    tail: [f32; 3],
    head_hw: [f32; 3],
    tail_hw: [f32; 3],
    uv: SpriteSample,
    head_col: [f32; 4],
    tail_col: [f32; 4],
) {
    let base = (dst.0.len() / FX_VERTEX_FLOATS) as u32;
    let [u0, v0, u1, v1] = uv.uv;
    let [nu0, nv0, nu1, nv1] = uv.next_uv;
    let verts = [
        ([head[0] - head_hw[0], head[1] - head_hw[1], head[2] - head_hw[2]], [u0, v0], head_col),
        ([head[0] + head_hw[0], head[1] + head_hw[1], head[2] + head_hw[2]], [u1, v0], head_col),
        ([tail[0] + tail_hw[0], tail[1] + tail_hw[1], tail[2] + tail_hw[2]], [u1, v1], tail_col),
        ([tail[0] - tail_hw[0], tail[1] - tail_hw[1], tail[2] - tail_hw[2]], [u0, v1], tail_col),
    ];
    let next = [[nu0, nv0], [nu1, nv0], [nu1, nv1], [nu0, nv1]];
    let local = [[0.0,0.0],[1.0,0.0],[1.0,1.0],[0.0,1.0]];
    for (((p, [u, v], col), [nu, nv]), [lu,lv]) in verts.into_iter().zip(next).zip(local) {
        dst.0.extend_from_slice(&[p[0], p[1], p[2], u, v, col[0], col[1], col[2], col[3], nu, nv, uv.blend, lu, lv]);
    }
    dst.1.extend_from_slice(&[base, base + 1, base + 2, base, base + 2, base + 3]);
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::math::IDENTITY;

    #[test]
    fn lookup_bone_matches_suffix_deterministically() {
        let mut bones = HashMap::new();
        let mut m1 = IDENTITY;
        m1[12] = 1.0;
        let mut m2 = IDENTITY;
        m2[12] = 2.0;
        bones.insert("z_head".into(), m2);
        bones.insert("a_head".into(), m1);
        bones.insert("nothead".into(), m2);
        let found = lookup_bone(&bones, "head").unwrap();
        assert_eq!(found[12], 1.0);
        assert!(lookup_bone(&bones, "missing").is_none());
    }

    #[test]
    fn pre_emission_uses_entity_scale() {
        let kv = Kv3::parse(
            r#"{
                m_PreEmissionOperators = [
                    { _class = "C_OP_SetControlPointFromObjectScale" m_nCPOutput = 5 }
                ]
            }"#,
        )
        .unwrap();
        let mut bank = CpBank::default();
        apply_pre_emission(&kv, &mut bank, 1.35);
        let cp = bank.get(5).unwrap();
        assert!((cp.raw[0] - 1.35).abs() < 1e-5);
    }

    #[test]
    fn create_within_box_swizzles_source2_axes_and_ramp_clamps_after_end() {
        let kv = Kv3::parse(
            r#"{
                m_nMaxParticles = 4
                m_flConstantLifespan = 2.0
                m_flConstantRadius = 10.0
                m_Emitters = [
                    { _class = "C_OP_InstantaneousEmitter" m_nParticlesToEmit = 1 }
                ]
                m_Initializers = [
                    { _class = "C_INIT_CreateWithinBox" m_vecMin = [100.0, 200.0, 300.0] m_vecMax = [100.0, 200.0, 300.0] }
                ]
                m_Operators = [
                    { _class = "C_OP_RampScalarLinearSimple" m_nField = 3 m_Rate = 20.0 m_flStartTime = 0.0 m_flEndTime = 0.5 }
                ]
                m_Renderers = [
                    { _class = "C_OP_RenderSprites" }
                ]
            }"#,
        )
        .unwrap();
        let eff = EffectSpec {
            particle: "particles/test.vpcf".into(),
            item_model: None,
            cp_overrides: Vec::new(),
            gem_rgb: None,
            anchor_slot: None,
        };
        let rig = ModelRig::default();
        let mut textures = vec![FxTextureData {
            rgba: vec![255; 4],
            size: [1, 1],
            sheet: None,
            sequences: Vec::new(),
            repeat_v: false,
            max_mip_level: None,
        }];
        let mut tex_map = HashMap::new();
        let mut st = build_emitter(&kv, &CpBank::default(), &eff, &rig, None, &mut None, &mut textures, &mut tex_map).unwrap();

        let mut rng = 1u64;
        st.step(0.1, 0.1, &[], 64, &mut rng);
        assert_eq!(st.particles.len(), 1);
        // S2 (100, 200, 300) inches -> glTF (200, 300, 100) * 0.0254 meters.
        let p = &st.particles[0];
        assert!((p.pos[0] - 200.0 * S2_SCALE).abs() < 1e-4);
        assert!((p.pos[1] - 300.0 * S2_SCALE).abs() < 1e-4);
        assert!((p.pos[2] - 100.0 * S2_SCALE).abs() < 1e-4);

        // Advance past end_t (frac = 0.5 -> age = 1.0s) to age = 1.5s (frac = 0.75):
        // radius must stay clamped at ramped value (10 + 20 * 1.0) * S2_SCALE, NOT snap back to 10 * S2_SCALE.
        st.step(1.4, 1.5, &[], 64, &mut rng);
        let expected_r = (10.0 + 20.0 * 1.0) * S2_SCALE;
        assert!((st.particles[0].radius - expected_r).abs() < 1e-4, "radius={} expected={}", st.particles[0].radius, expected_r);
    }
}

