//! Source 2 item ambient particle loader and CPU simulator for the 3D preview.
//!
//! Reads the hero/item `.vmdl_c` attachments (`MDAT`), `.vpcf_c` particle
//! definitions (`DATA`), `.vsnap_c` snapshots, and `.vtex_c` sprite textures
//! directly from Dota 2's `pak01_dir.vpk` in memory, then steps a lightweight real-time
//! particle simulation in glTF model space for the preview's OpenGL renderer.

use std::collections::{HashMap, HashSet};
use std::path::Path;
use crate::s2res::{SpriteSample, SpriteSheet};

pub const FX_VERTEX_FLOATS: usize = 14;

/// Source 2 inches -> glTF meters (same factor Source2Viewer-CLI uses).
const S2_SCALE: f32 = 0.0254;
const MAX_TOTAL_PARTICLES: usize = 16384;
const MAX_EMITTER_PARTICLES: usize = 4096;
/// Matches the 35° vertical FOV of the 3D preview camera (`tan(17.5°)`).
const PREVIEW_TAN_HALF_FOV: f32 = 0.315_298_8;
/// Matches Source 2 `g_flToneMapScalarLinear` in `spritecard_pc_50_ps`.
const S2_TONEMAP_SCALAR: f32 = 0.85;

pub type Mat4 = [f32; 16];

const IDENTITY: Mat4 = [
    1.0, 0.0, 0.0, 0.0,
    0.0, 1.0, 0.0, 0.0,
    0.0, 0.0, 1.0, 0.0,
    0.0, 0.0, 0.0, 1.0,
];

/// Source 2 world basis (+X forward, +Y left, +Z up) -> glTF basis (+X right, +Y up, +Z forward),
/// matching Source2Viewer-CLI's root bone rotation `(-0.5, -0.5, -0.5, 0.5)`:
/// `gltf = (s2.y, s2.z, s2.x)`.
const S2_TO_GLTF_ROT: Mat4 = [
    0.0, 0.0, 1.0, 0.0,
    1.0, 0.0, 0.0, 0.0,
    0.0, 1.0, 0.0, 0.0,
    0.0, 0.0, 0.0, 1.0,
];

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
/// [`EffectSpec`]s using the game's `items_game.txt` (via `gamedata::load`).
pub fn resolve_effects(game_dir: &Path, items: &[PreviewFxItem], hero_npc: Option<&str>) -> Vec<EffectSpec> {
    if items.is_empty() {
        return Vec::new();
    }
    let Ok(data) = crate::gamedata::load(game_dir) else {
        return Vec::new();
    };
    let table = &data.index;

    // Resolve any active prismatic gem on the previewed items -> RGB 0..255.
    let mut hero_gem_rgb: Option<[f32; 3]> = None;
    let mut item_gems: Vec<Option<[f32; 3]>> = vec![None; items.len()];
    let has_any_gem = items.iter().any(|i| i.gem.is_some());
    if has_any_gem {
        let colors = table.colors();
        for (idx, it) in items.iter().enumerate() {
            if let Some(gname) = it.gem.as_deref() {
                if let Some((_, _, hex)) = colors.iter().find(|(_, n, _)| n.eq_ignore_ascii_case(gname.trim())) {
                    if let Some(rgb) = parse_hex_rgb(hex) {
                        item_gems[idx] = Some(rgb);
                        if hero_gem_rgb.is_none() {
                            hero_gem_rgb = Some(rgb);
                        }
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

fn parse_hex_rgb(hex: &str) -> Option<[f32; 3]> {
    let h = hex.trim().trim_start_matches('#');
    if h.len() != 6 {
        return None;
    }
    let r = u8::from_str_radix(&h[0..2], 16).ok()? as f32;
    let g = u8::from_str_radix(&h[2..4], 16).ok()? as f32;
    let b = u8::from_str_radix(&h[4..6], 16).ok()? as f32;
    Some([r, g, b])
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

/// Ready-to-simulate particle scene produced on the preview worker thread.
pub struct FxScene {
    pub textures: Vec<FxTextureData>,
    emitters: Vec<EmitterState>,
    rng: u64,
    time: f32,
    attachments: HashMap<String, HashMap<String, AttachmentDef>>,
}

impl Default for FxScene {
    fn default() -> Self {
        Self {
            textures: Vec::new(),
            emitters: Vec::new(),
            rng: 0x9e37_79b9_7f4a_7c15,
            time: 0.0,
            attachments: HashMap::new(),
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
    blend: Option<Kv3>,
    controls: Option<Kv3>,
    zoom: bool,
}

impl TextureLayerDef {
    fn at_time(&self, cps: &CpBank, time: f32) -> FxTextureLayer {
        let value = |name: &str, default| self.controls.as_ref().and_then(|c| c.get(name))
            .map(|v| eval_float_at(v, cps, &mut 1, default, time)).unwrap_or(default);
        FxTextureLayer {
            order: self.order,
            texture_idx: self.texture_idx, mix: self.mix,
            blend: self.blend.as_ref().map(|v| eval_float_at(v,cps,&mut 1,1.0,time)).unwrap_or(1.0),
            scale: [value("m_flFinalTextureScaleU",1.0), value("m_flFinalTextureScaleV",1.0)],
            offset: [value("m_flFinalTextureOffsetU",0.0), value("m_flFinalTextureOffsetV",0.0)],
            rotation: value("m_flFinalTextureUVRotation",0.0).to_radians(),
            zoom: self.zoom.then(|| value("m_flZoomScale",1.0)),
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
        for emitter in &mut self.emitters {
            if let SpawnShape::Snapshot { points, normals, binding: Some(binding), .. } = &mut emitter.spawn_shape {
                (*points,*normals) = skin_snapshot(&binding.source,rig,binding.item_key.as_deref(),true);
                if emitter.snapshot_follow {
                    for p in &mut emitter.particles {
                        if let Some(index) = p.snapshot_index {
                            if let Some(&point) = points.get(index) { p.pos=point; }
                            if emitter.snapshot_follow_normals { p.normal=normals.get(index).copied(); }
                        }
                    }
                }
            }
            for (&cp, driver) in &mut emitter.cps.drivers {
                let Some(value) = emitter.cps.cps.get_mut(&cp) else { continue };
                let current = if driver.root {
                    lookup_bone(&rig.hero_bones,"root").or_else(|| lookup_bone(&rig.hero_bones,"root_0"))
                } else {
                    resolve_attachment(&driver.name,driver.item.as_deref(),driver.prefer_hero,rig,&self.attachments)
                };
                if let Some(current) = current {
                    let offset = *driver.offset.get_or_insert_with(|| mul(&inverse_attachment(driver.initial),&value.mat));
                    value.mat = mul(&current,&offset);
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
        // and `C_INIT_InheritFromParentParticles`.
        let parent_samples: Vec<Vec<([f32; 3], f32)>> = self
            .emitters
            .iter()
            .map(|e| {
                if e.has_child_from_parent {
                    e.particles
                        .iter()
                        .filter(|p| p.alpha > 0.01)
                        .map(|p| (p.pos, p.alpha))
                        .collect()
                } else {
                    Vec::new()
                }
            })
            .collect();

        for idx in 0..self.emitters.len() {
            let parent_idx = self.emitters[idx].parent_idx;
            let parent_pts: &[([f32; 3], f32)] = parent_idx
                .and_then(|pi| parent_samples.get(pi))
                .map(Vec::as_slice)
                .unwrap_or(&[]);
            let emitter = &mut self.emitters[idx];
            let prev_len = emitter.particles.len();
            let budget = MAX_TOTAL_PARTICLES.saturating_sub(total);
            emitter.step(dt, self.time, parent_pts, budget, &mut self.rng);
            total = total.saturating_sub(prev_len) + emitter.particles.len();
        }
    }

    /// Builds camera-aligned billboard, trail, and rope geometry grouped by `(texture, blend)`.
    /// `cam_pos`, `cam_right`, `cam_up`, `cam_fwd` are in glTF model space.
    pub fn build_batches(
        &self,
        cam_pos: [f32; 3],
        cam_right: [f32; 3],
        cam_up: [f32; 3],
        cam_fwd: [f32; 3],
    ) -> Vec<FxBatch> {
        // Keep authored renderer passes separate. Merging unrelated alpha systems by
        // texture loses their draw order and made the same outfit change between runs.
        let mut groups = Vec::new();

        for emitter in &self.emitters {
            if emitter.particles.is_empty() || emitter.renderers.is_empty() {
                continue;
            }
            let last_dt = emitter.last_dt.max(1e-3);
            for r in &emitter.renderers {
                if matches!(r.kind, RendererKind::DeferredLight { .. }) {
                    continue;
                }
                let tex_meta = self.textures.get(r.texture_idx);
                let rope_rect = if matches!(r.kind, RendererKind::Rope(_)) {
                    tex_meta.and_then(|t| t.sheet.as_ref()).and_then(|s| s.frames.first()).map(|f| f.uv)
                } else { None };
                let collection_age=(emitter.elapsed-emitter.start_delay).max(0.0);
                let layers = r.texture_layers.iter().map(|l| l.at_time(&emitter.cps,collection_age)).collect();
                groups.push(FxBatch {texture_idx:r.texture_idx,blend:r.blend,rope_rect,gradient:r.gradient.clone(),
                    base_mix:r.base_mix,base_enabled:r.base_enabled,texture_layers:layers,depth_feather:r.depth_feather,
                    depth_offset:cam_fwd.map(|v| -r.depth_bias*v),
                    bloom_only:r.bloom_only,
                    vertices:Vec::new(),indices:Vec::new()});
                let group=groups.last_mut().unwrap();
                let entry = &mut (&mut group.vertices,&mut group.indices);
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
                        let mut raw_pts: Vec<([f32; 3], f32, [f32; 3], f32, f32, f32, Option<[f32; 3]>)> = Vec::with_capacity(n);
                        for p in &emitter.particles {
                            let pos = apply_camera_bias(p.pos, cam_fwd, r.camera_bias);
                            let rad = (p.radius * r.radius_scale).clamp(0.001, emitter.max_radius);
                            let alpha = (p.alpha * r.alpha_scale).clamp(0.0, 1.0);
                            let age_norm = (p.age / p.lifetime.max(1e-6)).clamp(0.0, 1.0);
                            raw_pts.push((pos, rad, p.color, alpha, age_norm, p.age, p.normal));
                        }
                        let tess = rp.tesselation.clamp(1, 6);
                        let max_seg_jump = emitter.max_radius * 4.5;
                        let mut samples: Vec<([f32; 3], f32, [f32; 3], f32, bool, f32, f32, Option<[f32; 3]>)> =
                            Vec::with_capacity((n - 1) * tess + 1);
                        for k in 0..(n - 1) {
                            let jump = len3(sub(raw_pts[k + 1].0, raw_pts[k].0)) > max_seg_jump;
                            let p0 = raw_pts[k.saturating_sub(1)];
                            let p1 = raw_pts[k];
                            let p2 = raw_pts[k + 1];
                            let p3 = raw_pts[(k + 2).min(n - 1)];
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
                                samples.push((pos, rad, rgb, alpha, jump && s == 0, age_norm, age, nrm));
                            }
                        }
                        let last = raw_pts[n - 1];
                        samples.push((last.0, last.1, last.2, last.3, false, last.4, last.5, last.6));

                        let m = samples.len();
                        let inv_m = 1.0 / (m - 1).max(1) as f32;
                        let inv_v_world = 1.0 / rp.tex_v_world_size.max(1.0);
                        let (u_l, u_r) = if r.flip_u { (1.0f32, 0.0f32) } else { (0.0f32, 1.0f32) };
                        let base = (entry.0.len() / FX_VERTEX_FLOATS) as u32;
                        let mut cum_dist_s2 = 0.0f32;
                        let mut prev_side: Option<[f32; 3]> = None;
                        let span = tess.max(2);
                        for k in 0..m {
                            let (pos, mut rad, rgb, mut alpha, _, age_norm, age, nrm) = samples[k];
                            if k > 0 {
                                let step_d = len3(sub(pos, samples[k - 1].0));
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
                            while k0 > 0 && k - k0 < span && !samples[k0 - 1].4 {
                                k0 -= 1;
                            }
                            let mut k1 = k;
                            while k1 + 1 < m && k1 - k < span && !samples[k1].4 {
                                k1 += 1;
                            }
                            let tang = sub(samples[k1].0, samples[k0].0);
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
                            let mut v = (rp.tex_v_scroll_rate * self.time + rp.tex_v_offset + cum_dist_s2) * inv_v_world;
                            if r.flip_v {
                                v = 1.0 - v;
                            }
                            let mut lp = [pos[0] - side[0] * rad, pos[1] - side[1] * rad, pos[2] - side[2] * rad];
                            let mut rp_pt = [pos[0] + side[0] * rad, pos[1] + side[1] * rad, pos[2] + side[2] * rad];
                            // Prevent inner-edge foldover (bowtie caustics) when a wide ribbon bends
                            // tighter than its half-width.
                            if k > 0 && !samples[k - 1].4 {
                                let pbase = entry.0.len() - 2 * FX_VERTEX_FLOATS;
                                let pl = [entry.0[pbase], entry.0[pbase + 1], entry.0[pbase + 2]];
                                let pr = [
                                    entry.0[pbase + FX_VERTEX_FLOATS],
                                    entry.0[pbase + FX_VERTEX_FLOATS + 1],
                                    entry.0[pbase + FX_VERTEX_FLOATS + 2],
                                ];
                                let step_dir = sub(pos, samples[k - 1].0);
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
                            if samples[k].4 {
                                continue;
                            }
                            let d = len3(sub(samples[k + 1].0, samples[k].0));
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
        let mut out: Vec<FxBatch> = groups
            .into_iter()
            .filter(|b| !b.vertices.is_empty())
            .map(|mut batch| {
                if batch.blend != BlendMode::Add && batch.blend != BlendMode::Mod2X {
                    sort_transparent_quads(&batch.vertices, &mut batch.indices, cam_fwd);
                }
                batch
            })
            .collect();
        out.sort_by_key(|b| match b.blend {
            BlendMode::Mod2X => 0,
            BlendMode::Alpha => 1,
            BlendMode::HalfBlendAdd => 2,
            BlendMode::NegHalfBlendAdd => 3,
            BlendMode::BlendAdd => 4,
            BlendMode::Add => 5,
        });
        out
    }

    /// Collect active `C_OP_RenderDeferredLight` point lights in glTF model space
    /// (`deferred_local_light_pc_50_ps` / `dota_local_light-0.asm`).
    pub fn build_lights(&self) -> Vec<FxLight> {
        let mut lights = Vec::new();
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
        lights
    }
}

fn sort_transparent_quads(vertices: &[f32], indices: &mut [u32], forward: [f32; 3]) {
    let mut quads: Vec<(f32, [u32; 6])> = indices.chunks_exact(6).map(|q| {
        let mut depth = 0.0;
        for &index in q {
            let offset = index as usize * FX_VERTEX_FLOATS;
            if let Some(p) = vertices.get(offset..offset+3) {
                depth += p[0]*forward[0]+p[1]*forward[1]+p[2]*forward[2];
            }
        }
        (depth, [q[0],q[1],q[2],q[3],q[4],q[5]])
    }).collect();
    quads.sort_by(|a,b| b.0.total_cmp(&a.0));
    for (out, (_, q)) in indices.chunks_exact_mut(6).zip(quads) { out.copy_from_slice(&q); }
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
    r: &RendererDef,
    max_radius: f32,
    rad: &mut f32,
    alpha: &mut f32,
    col_fade: &mut f32,
) {
    let dist = len3(sub(cam_pos, pos)).max(0.05);
    let screen_scale = dist * PREVIEW_TAN_HALF_FOV;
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

/// Exact sRGB -> Linear conversion from `spritecard_pc_50_vs` (`vs_camsprite_min.asm` L1158-1168).
fn srgb_to_linear(c: f32) -> f32 {
    let c = c.clamp(0.0, 1.0);
    if c <= 0.04045 {
        c / 12.92
    } else {
        ((c + 0.055) / 1.055).powf(2.4)
    }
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

// ---------------------------------------------------------------- loading pipeline (native VPK)

/// One particle-driven mesh (`C_OP_RenderModels`) rigidly attached to a hero bone
/// (e.g. Terrorblade's default glowing blade planes `terrorblade_weapon_planes.vmdl`).
#[derive(Clone, Debug)]
pub struct ModelParticleSpec {
    pub model: String,
    pub bone_name: String,
    pub attach_pos_s2: [f32; 3],
    pub attach_rot_s2: [f32; 4],
    pub euler_s2: [f32; 3],
    pub scale: f32,
    pub color: [f32; 3],
}

/// Extracts `C_OP_RenderModels` attachments from resolved effects so `preview.rs` can
/// skin and draw them with the hero's GPU animation palette and prismatic gem tint.
pub fn resolve_model_particles(
    pak: &Path,
    models: &[String],
    effects: &[EffectSpec],
) -> Vec<ModelParticleSpec> {
    if effects.is_empty() || models.is_empty() {
        return Vec::new();
    }
    let mut out = Vec::new();
    let _ = crate::s2res::with_cached_pak(pak, |p| {
        let mut attachments: Option<HashMap<String, HashMap<String, AttachmentDef>>> = None;
        for eff in effects {
            let key = norm_res(&eff.particle);
            let Some(blob) = p.read(&format!("{key}_c")) else { continue };
            let Some(res) = crate::s2res::ResourceBlocks::parse(&blob) else { continue };
            let Some(blk) = res.get(b"DATA") else { continue };
            let Some(kv) = crate::s2res::parse_kv3_block(blk) else { continue };
            let Some(renderers) = kv.get("m_Renderers").and_then(Kv3::as_arr) else { continue };
            let mut model_path: Option<String> = None;
            let mut radius_scale = 1.0f32;
            for r in renderers {
                if r.get("m_bDisableOperator").and_then(Kv3::as_bool) == Some(true) {
                    continue;
                }
                if r.get("_class").and_then(Kv3::as_str) == Some("C_OP_RenderModels") {
                    if let Some(m) = r
                        .get("m_ModelList")
                        .and_then(Kv3::as_arr)
                        .and_then(|a| a.first())
                        .and_then(|e| e.get("m_model"))
                        .and_then(Kv3::as_str)
                    {
                        let norm = norm_res(m);
                        if norm.ends_with(".vmdl") {
                            model_path = Some(norm);
                            radius_scale = r.get("m_flRadiusScale").and_then(Kv3::as_f32).unwrap_or(1.0);
                            break;
                        }
                    }
                }
            }
            let Some(model) = model_path else { continue };
            // Find CP 0 attachment driver.
            let mut att_name: Option<String> = None;
            if let Some(cfgs) = kv.get("m_controlPointConfigurations").and_then(Kv3::as_arr) {
                'cfg: for cfg in cfgs {
                    if let Some(drivers) = cfg.get("m_drivers").and_then(Kv3::as_arr) {
                        for d in drivers {
                            let cp = d.get("m_iControlPoint").and_then(Kv3::as_i32).unwrap_or(0);
                            if cp == 0 {
                                if let Some(an) = d.get("m_attachmentName").and_then(Kv3::as_str) {
                                    let trimmed = an.trim();
                                    if !trimmed.is_empty() {
                                        att_name = Some(trimmed.to_ascii_lowercase());
                                        break 'cfg;
                                    }
                                }
                            }
                        }
                    }
                }
            }
            let Some(att_name) = att_name else { continue };
            let att_map = attachments.get_or_insert_with(|| load_attachments_native(p, models));
            let hero_key = norm_res(&models[0]);
            let att = att_map
                .get(&hero_key)
                .and_then(|m| m.get(&att_name))
                .or_else(|| {
                    eff.item_model
                        .as_deref()
                        .and_then(|im| att_map.get(&norm_res(im)))
                        .and_then(|m| m.get(&att_name))
                })
                .or_else(|| att_map.values().find_map(|m| m.get(&att_name)));
            let Some(att) = att else { continue };
            let mut euler_s2 = [0.0f32; 3];
            if let Some(ops) = kv.get("m_Operators").and_then(Kv3::as_arr) {
                for op in ops {
                    if op.get("m_bDisableOperator").and_then(Kv3::as_bool) == Some(true) {
                        continue;
                    }
                    if op.get("_class").and_then(Kv3::as_str) == Some("C_OP_RemapCPOrientationToRotations") {
                        if let Some(v) = op.get("m_vecRotation").and_then(Kv3::as_vec3) {
                            euler_s2 = v;
                        }
                    }
                }
            }
            let mut has_radius_from_cp = false;
            let mut uses_gem_cp15 = false;
            if let Some(inits) = kv.get("m_Initializers").and_then(Kv3::as_arr) {
                for init in inits {
                    if init.get("m_bDisableOperator").and_then(Kv3::as_bool) == Some(true) {
                        continue;
                    }
                    match init.get("_class").and_then(Kv3::as_str).unwrap_or("") {
                        "C_INIT_RadiusFromCPObject" => has_radius_from_cp = true,
                        "C_INIT_RemapCPtoVector" => {
                            if init.get("m_nCPInput").and_then(Kv3::as_i32) == Some(15)
                                && init.get("m_nFieldOutput").and_then(Kv3::as_i32).unwrap_or(6) == 6
                            {
                                uses_gem_cp15 = true;
                            }
                        }
                        _ => {}
                    }
                }
            }
            let scale = (if has_radius_from_cp { 0.5 } else { 1.0 }) * radius_scale.clamp(0.05, 4.0);
            let color = if uses_gem_cp15 {
                eff.gem_rgb
                    .map(|c| [c[0] / 255.0, c[1] / 255.0, c[2] / 255.0])
                    .unwrap_or_else(|| {
                        kv.get("m_ConstantColor")
                            .and_then(Kv3::as_color)
                            .map(|c| [c[0], c[1], c[2]])
                            .unwrap_or([1.0, 1.0, 1.0])
                    })
            } else {
                kv.get("m_ConstantColor")
                    .and_then(Kv3::as_color)
                    .map(|c| [c[0], c[1], c[2]])
                    .unwrap_or([1.0, 1.0, 1.0])
            };
            out.push(ModelParticleSpec {
                model,
                bone_name: att.bone.clone(),
                attach_pos_s2: att.offset,
                attach_rot_s2: att.rot,
                euler_s2,
                scale,
                color,
            });
        }
    });
    out
}

/// Loads all requested item ambient particles directly from `pak01_dir.vpk`
/// via our native Source 2 reader (`s2res`), compiles the particle hierarchy
/// against `rig`, and pre-warms the simulation.
pub fn load_scene(
    pak: &Path,
    models: &[String],
    effects: &[EffectSpec],
    rig: &ModelRig,
    step: &dyn Fn(&'static str),
) -> FxScene {
    if effects.is_empty() || !pak.is_file() {
        return FxScene::default();
    }

    step(crate::tr!("Загрузка эффектов предметов…", "Loading item effects…"));

    let Some((textures, mut emitters, attachments)) = crate::s2res::with_cached_pak(pak, |pak_idx| {
        // 1. Attachments from hero + item models (native `.vmdl_c` `MDAT` binary KV3).
        let attachments = load_attachments_native(pak_idx, models);

        // 2. Recursively parse `.vpcf_c` DATA blocks directly from VPK binary KV3.
        let root_paths: Vec<String> = effects.iter().map(|e| norm_res(&e.particle)).collect();
        let parsed_vpcf = load_vpcf_tree_native(pak_idx, &root_paths);

        // Collect referenced `.vsnap` snapshots.
        let mut needed_snaps: HashSet<String> = HashSet::new();
        let mut _needed_texs: HashSet<String> = HashSet::new();
        for kv in parsed_vpcf.values() {
            collect_refs(kv, &mut needed_snaps, &mut _needed_texs);
        }

        // 3. Load snapshots directly from `.vsnap_c` `DATA` + `SNAP` (preserves full skinning & normals).
        let snapshots = load_snapshots_native(pak_idx, &needed_snaps);

        // 4. Texture pool: index 0 is always a smooth procedural radial glow fallback.
        let mut textures = vec![make_soft_glow_texture()];
        let mut tex_map: HashMap<(String, i32), usize> = HashMap::new();

        // 5. Instantiate emitters for every root EffectSpec and its child hierarchy.
        let mut emitters = Vec::new();
        for eff in effects {
            let root_key = norm_res(&eff.particle);
            let Some(root_kv) = parsed_vpcf.get(&root_key) else {
                continue;
            };
            let Some(mut cps) = build_root_cps(root_kv, eff, rig, &attachments) else {
                continue;
            };
            if let Some(snap_path) = root_kv.get("m_hSnapshot").and_then(Kv3::as_str).map(norm_res) {
                let snap_cp = root_kv
                    .get("m_nSnapshotControlPoint")
                    .and_then(Kv3::as_i32)
                    .unwrap_or(6)
                    .clamp(0, 63) as usize;
                if let Some(s) = snapshots.get(&snap_path) {
                    cps.snapshots.insert(snap_cp, s.clone());
                }
            }
            apply_pre_emission(root_kv, &mut cps);
            instantiate_system(
                &root_key,
                root_kv,
                &parsed_vpcf,
                &snapshots,
                &cps,
                eff,
                rig,
                None,
                0,
                Some(pak_idx),
                &mut textures,
                &mut tex_map,
                &mut emitters,
            );
        }
        (textures, emitters, attachments)
    }) else {
        return FxScene::default();
    };

    // Mark parents that have children using `C_INIT_CreateFromParentParticles`.
    let from_parent: Vec<usize> = emitters
        .iter()
        .filter(|e| e.create_from_parent)
        .filter_map(|e| e.parent_idx)
        .collect();
    for pi in from_parent {
        if let Some(p) = emitters.get_mut(pi) {
            p.has_child_from_parent = true;
        }
    }

    let mut scene = FxScene {
        textures,
        emitters,
        rng: 0x243f_6a88_85a3_08d3,
        time: 0.0,
        attachments,
    };

    let secondary: HashSet<_> = scene.emitters.iter().flat_map(|e|&e.renderers)
        .flat_map(|r|r.texture_layers.iter().map(|l|l.texture_idx)).collect();
    let mut atlas_budget = 64*1024*1024;
    for (i, texture) in scene.textures.iter_mut().enumerate() {
        texture.prepare_mipmapped_atlas(secondary.contains(&i), &mut atlas_budget);
    }

    // Pre-warm ~2.2 seconds so ambient flames/auras/sparks are already visible on frame 1.
    for _ in 0..44 {
        scene.step(0.05);
    }
    scene
}

fn norm_res(path: &str) -> String {
    path.trim()
        .trim_start_matches('/')
        .replace('\\', "/")
        .trim_end_matches("_c")
        .to_ascii_lowercase()
}

fn collect_refs(kv: &Kv3, snaps: &mut HashSet<String>, texs: &mut HashSet<String>) {
    if let Some(s) = kv.get("m_hSnapshot").and_then(Kv3::as_str) {
        let p = norm_res(s);
        if p.ends_with(".vsnap") {
            snaps.insert(p);
        }
    }
    if let Some(renderers) = kv.get("m_Renderers").and_then(Kv3::as_arr) {
        for r in renderers {
            let class = r.get("_class").and_then(Kv3::as_str).unwrap_or("");
            if !matches!(
                class,
                "C_OP_RenderSprites" | "C_OP_RenderTrails" | "C_OP_RenderRopes" | "C_OP_RenderCables"
            ) {
                continue;
            }
            if let Some(t) = renderer_texture_path(r) {
                texs.insert(t);
            }
        }
    }
}

fn renderer_flip_u(r: &Kv3) -> bool {
    if let Some(arr) = r.get("m_vecTexturesInput").and_then(Kv3::as_arr) {
        for item in arr {
            if !is_color_texture_input(item) { continue; }
            if let Some(tc) = item.get("m_TextureControls") {
                if let Some(su) = tc.get("m_flFinalTextureScaleU") {
                    let v = su
                        .as_f32()
                        .or_else(|| su.get("m_flLiteralValue").and_then(Kv3::as_f32))
                        .unwrap_or(1.0);
                    if v < 0.0 {
                        return true;
                    }
                }
            }
        }
    }
    false
}

fn renderer_flip_v(r: &Kv3) -> bool {
    if let Some(arr) = r.get("m_vecTexturesInput").and_then(Kv3::as_arr) {
        for item in arr {
            if !is_color_texture_input(item) { continue; }
            if let Some(tc) = item.get("m_TextureControls") {
                if let Some(sv) = tc.get("m_flFinalTextureScaleV") {
                    let v = sv
                        .as_f32()
                        .or_else(|| sv.get("m_flLiteralValue").and_then(Kv3::as_f32))
                        .unwrap_or(1.0);
                    if v < 0.0 {
                        return true;
                    }
                }
            }
        }
    }
    false
}

fn renderer_texture_path(r: &Kv3) -> Option<String> {
    if let Some(arr) = r.get("m_vecTexturesInput").and_then(Kv3::as_arr) {
        for item in arr {
            if !is_color_texture_input(item) { continue; }
            if let Some(t) = item.get("m_hTexture").and_then(Kv3::as_str) {
                let p = norm_res(t);
                if p.ends_with(".vtex") {
                    return Some(p);
                }
            }
        }
    }
    r.get("m_hTexture")
        .and_then(Kv3::as_str)
        .map(norm_res)
        .filter(|p| p.ends_with(".vtex"))
}

fn is_color_texture_input(input: &Kv3) -> bool {
    input.get("m_nTextureType").and_then(Kv3::as_str)
        .is_none_or(|kind| matches!(kind, "SPRITECARD_TEXTURE_DIFFUSE" | "SPRITECARD_TEXTURE_ZOOM"))
}

fn renderer_gradient(r: &Kv3) -> Option<FxGradient> {
    let (index, input) = r.get("m_vecTexturesInput")?.as_arr()?.iter().enumerate().find(|(_,t)|
        t.get("m_bReplaceTextureWithGradient").and_then(Kv3::as_bool) == Some(true)
        && !t.get("m_nTextureType").and_then(Kv3::as_str).is_some_and(|s| s.contains("UVDISTORTION")))?;
    let mut stops: Vec<_> = input.get("m_Gradient")?.get("m_Stops")?.as_arr()?.iter().filter_map(|s| {
        let position = s.get("m_flPosition")?.as_f32()?;
        let mut color = s.get("m_Color")?.as_color()?;
        if !position.is_finite() { return None; }
        for c in &mut color[..3] { *c = srgb_to_linear(*c); }
        Some((position, color))
    }).collect();
    stops.sort_by(|a,b| a.0.total_cmp(&b.0));
    if stops.is_empty() || stops.len() > 16 { return None; }
    let rotation = input.get("m_TextureControls").and_then(|t| t.get("m_flFinalTextureUVRotation"))
        .and_then(|v| v.as_f32().or_else(|| v.get("m_flLiteralValue").and_then(Kv3::as_f32))).unwrap_or(0.0).to_radians();
    Some(FxGradient { stops, rotation, first: index == 0, order:index, mix: texture_mix(input),
        lookup: input.get("m_nTextureType").and_then(Kv3::as_str).is_some_and(|s| s.contains("COLOR_LOOKUP")) })
}

fn texture_mix(input: &Kv3) -> FxTextureMix {
    let channels = match input.get("m_nTextureChannels").and_then(Kv3::as_str).unwrap_or("") {
        "SPRITECARD_TEXTURE_CHANNEL_MIX_RGB" => 0,
        "SPRITECARD_TEXTURE_CHANNEL_MIX_RGBA" => 1,
        "SPRITECARD_TEXTURE_CHANNEL_MIX_A" => 2,
        "SPRITECARD_TEXTURE_CHANNEL_MIX_RGB_A" => 3,
        "SPRITECARD_TEXTURE_CHANNEL_MIX_RGB_ALPHAMASK" => 4,
        "SPRITECARD_TEXTURE_CHANNEL_MIX_RGB_RGBMASK" => 5,
        "SPRITECARD_TEXTURE_CHANNEL_MIX_RGBA_RGBALPHA" => 6,
        "SPRITECARD_TEXTURE_CHANNEL_MIX_A_RGBALPHA" => 7,
        "SPRITECARD_TEXTURE_CHANNEL_MIX_RGB_A_RGBALPHA" => 8,
        "SPRITECARD_TEXTURE_CHANNEL_MIX_R" => 9,
        "SPRITECARD_TEXTURE_CHANNEL_MIX_G" => 10,
        "SPRITECARD_TEXTURE_CHANNEL_MIX_B" => 11,
        "SPRITECARD_TEXTURE_CHANNEL_MIX_RALPHA" => 12,
        "SPRITECARD_TEXTURE_CHANNEL_MIX_GALPHA" => 13,
        "SPRITECARD_TEXTURE_CHANNEL_MIX_BALPHA" => 14,
        _ => 1, // TextureGroup_t defaults to SPRITECARD_TEXTURE_CHANNEL_MIX_RGBA for every layer.
    };
    let blend = match input.get("m_nTextureBlendMode").and_then(Kv3::as_str).unwrap_or("") {
        "SPRITECARD_TEXTURE_BLEND_MOD2X" => 1,
        "SPRITECARD_TEXTURE_BLEND_REPLACE" | "SPRITECARD_TEXTURE_BLEND_ALPHA" => 2,
        "SPRITECARD_TEXTURE_BLEND_ADD" => 3,
        "SPRITECARD_TEXTURE_BLEND_SUBTRACT" => 4,
        "SPRITECARD_TEXTURE_BLEND_AVERAGE" => 5,
        "SPRITECARD_TEXTURE_BLEND_LUMINANCE" => 6,
        _ => 0,
    };
    FxTextureMix { channels, blend }
}

// ---------------------------------------------------------------- native VPK asset loaders

#[derive(Clone, Debug)]
struct AttachmentDef {
    bone: String,
    offset: [f32; 3],
    rot: [f32; 4],
}

fn load_attachments_native(
    pak: &mut crate::s2res::PakIndex,
    models: &[String],
) -> HashMap<String, HashMap<String, AttachmentDef>> {
    let mut out = HashMap::new();
    let mut seen = HashSet::new();
    for m in models {
        let key = norm_res(m);
        if !key.ends_with(".vmdl") || !seen.insert(key.clone()) {
            continue;
        }
        let mut map = HashMap::new();
        if let Some(blob) = pak.read(&format!("{key}_c")) {
            if let Some(res) = crate::s2res::ResourceBlocks::parse(&blob) {
                if let Some(blk) = res.get(b"MDAT").or_else(|| res.get(b"DATA")) {
                    if let Some(kv) = crate::s2res::parse_kv3_block(blk) {
                        if let Some(arr) = kv.get("m_attachments").and_then(Kv3::as_arr) {
                            map = extract_attachments_from_arr(arr);
                        }
                    }
                }
            }
        }
        out.insert(key, map);
    }
    out
}

fn extract_attachments_from_arr(entries: &[Kv3]) -> HashMap<String, AttachmentDef> {
    let mut out = HashMap::new();
    for entry in entries {
        let val = entry.get("value").unwrap_or(entry);
        let name = val
            .get("m_name")
            .and_then(Kv3::as_str)
            .or_else(|| entry.get("key").and_then(Kv3::as_str))
            .unwrap_or("")
            .trim()
            .to_ascii_lowercase();
        if name.is_empty() {
            continue;
        }
        let bone = val
            .get("m_influenceNames")
            .and_then(Kv3::as_arr)
            .and_then(|a| a.first())
            .and_then(Kv3::as_str)
            .unwrap_or("")
            .trim()
            .to_ascii_lowercase();
        let offset = val
            .get("m_vInfluenceOffsets")
            .and_then(Kv3::as_arr)
            .and_then(|a| a.first())
            .and_then(Kv3::as_vec3)
            .unwrap_or([0.0; 3]);
        let rot = val
            .get("m_vInfluenceRotations")
            .and_then(Kv3::as_arr)
            .and_then(|a| a.first())
            .and_then(Kv3::as_vec4)
            .unwrap_or([0.0, 0.0, 0.0, 1.0]);
        out.entry(name).or_insert(AttachmentDef { bone, offset, rot });
    }
    out
}


fn load_vpcf_tree_native(pak: &mut crate::s2res::PakIndex, roots: &[String]) -> HashMap<String, Kv3> {
    let mut parsed: HashMap<String, Kv3> = HashMap::new();
    let mut visited: HashSet<String> = HashSet::new();
    let mut frontier: Vec<String> = roots.to_vec();

    for _depth in 0..6 {
        frontier.sort();
        frontier.dedup();
        frontier.retain(|p| p.ends_with(".vpcf") && visited.insert(p.clone()));
        if frontier.is_empty() {
            break;
        }
        let mut next = Vec::new();
        for p in &frontier {
            let Some(blob) = pak.read(&format!("{p}_c")) else {
                continue;
            };
            let Some(res) = crate::s2res::ResourceBlocks::parse(&blob) else {
                continue;
            };
            let Some(data) = res.get(b"DATA") else {
                continue;
            };
            let Some(kv) = crate::s2res::parse_kv3_block(data) else {
                continue;
            };
            if let Some(kids) = kv.get("m_Children").and_then(Kv3::as_arr) {
                for k in kids {
                    if k.get("m_bEndCap").and_then(Kv3::as_bool) == Some(true)
                        || k.get("m_bDisableChild").and_then(Kv3::as_bool) == Some(true)
                    {
                        continue;
                    }
                    if let Some(r) = k.get("m_ChildRef").and_then(Kv3::as_str) {
                        let child = norm_res(r);
                        if child.ends_with(".vpcf") && !visited.contains(&child) {
                            next.push(child);
                        }
                    }
                }
            }
            parsed.insert(p.clone(), kv);
        }
        frontier = next;
    }
    parsed
}

// ---------------------------------------------------------------- snapshots & textures

#[derive(Clone)]
struct SnapshotData {
    positions: Vec<[f32; 3]>,
    normals: Vec<[f32; 3]>,
    radii: Vec<f32>,
    skinning: Vec<Vec<(String, f32)>>,
    hitbox_offsets: Vec<[f32; 3]>,
    hitboxes: Vec<String>,
    bone_names: Vec<String>,
    bone_indices: Vec<usize>,
}

fn load_snapshots_native(
    pak: &mut crate::s2res::PakIndex,
    needed_snaps: &HashSet<String>,
) -> HashMap<String, SnapshotData> {
    let mut out = HashMap::new();
    for snap in needed_snaps {
        if let Some(blob) = pak.read(&format!("{snap}_c")) {
            if let Some(ns) = crate::s2res::parse_vsnap_native(&blob) {
                out.insert(
                    snap.clone(),
                    SnapshotData {
                        positions: ns.positions,
                        normals: ns.normals,
                        radii: ns.radii,
                        skinning: ns.skinning,
                        hitbox_offsets: ns.hitbox_offsets,
                        hitboxes: ns.hitboxes,
                        bone_names: ns.bone_names,
                        bone_indices: ns.bone_indices,
                    },
                );
            }
        }
    }
    out
}





fn load_texture(
    pak: &mut Option<&mut crate::s2res::PakIndex>,
    vtex_path: &str,
    seq: i32,
    textures: &mut Vec<FxTextureData>,
    cache: &mut HashMap<(String, i32), usize>,
) -> usize {
    let key = (vtex_path.to_string(), seq);
    if let Some(&idx) = cache.get(&key) {
        return idx;
    }
    if let Some(pak_idx) = pak.as_deref_mut() {
        if let Some(blob) = pak_idx.read(&format!("{vtex_path}_c")) {
            if let Some(nt) = crate::s2res::decode_vtex_fx_native(&blob, seq) {
                let idx = textures.len();
                textures.push(FxTextureData {
                    size: nt.size,
                    rgba: nt.rgba,
                    sheet: nt.sheet,
                    sequences: nt.sequences,
                    repeat_v: nt.repeat_v,
                    max_mip_level: None,
                });
                cache.insert(key, idx);
                return idx;
            }
        }
    }
    eprintln!("Preview particle texture unavailable: {vtex_path} (sequence {seq})");
    cache.insert(key, 0);
    0
}

fn make_soft_glow_texture() -> FxTextureData {
    let n = 64usize;
    let mut rgba = Vec::with_capacity(n * n * 4);
    for y in 0..n {
        for x in 0..n {
            let fx = (x as f32 + 0.5) / n as f32 * 2.0 - 1.0;
            let fy = (y as f32 + 0.5) / n as f32 * 2.0 - 1.0;
            let r2 = fx * fx + fy * fy;
            let a = if r2 >= 1.0 {
                0.0
            } else {
                let fall = 1.0 - r2;
                (fall * fall * (-2.2 * r2).exp()).clamp(0.0, 1.0)
            };
            let v = (a * 255.0).round() as u8;
            rgba.extend_from_slice(&[255, 255, 255, v]);
        }
    }
    FxTextureData {
        size: [n, n],
        rgba,
        sheet: None,
        sequences: Vec::new(),
        repeat_v: false,
        max_mip_level: None,
    }
}

// ---------------------------------------------------------------- control points

#[derive(Clone)]
struct CpValue {
    /// Orthonormal rotation + glTF world position (for attached/spatial CPs).
    mat: Mat4,
    /// Raw Source 2 numeric value (for scalar/color/value CPs like CP 10/15/26).
    raw: [f32; 3],
    /// Whether this CP is anchored to an entity/attachment (as opposed to a pure scalar value).
    spatial: bool,
}

impl Default for CpValue {
    fn default() -> Self {
        Self {
            mat: S2_TO_GLTF_ROT,
            raw: [0.0; 3],
            spatial: false,
        }
    }
}

#[derive(Clone, Default)]
struct CpBank {
    cps: HashMap<usize, CpValue>,
    snapshots: HashMap<usize, SnapshotData>,
    drivers: HashMap<usize, AttachmentDriver>,
}

#[derive(Clone)]
struct AttachmentDriver {
    name: String,
    item: Option<String>,
    prefer_hero: bool,
    root: bool,
    initial: Mat4,
    offset: Option<Mat4>,
}

fn inverse_attachment(m: Mat4) -> Mat4 {
    let a=[m[0],m[1],m[2]]; let b=[m[4],m[5],m[6]]; let c=[m[8],m[9],m[10]];
    let rows=[cross(b,c),cross(c,a),cross(a,b)];
    let determinant=dot(a,rows[0]);
    if !determinant.is_finite() || determinant.abs()<1e-8 { return quat_to_mat4([0.0,0.0,0.0,1.0]); }
    let mut inverse = [0.0;16];
    for c in 0..3 { for r in 0..3 { inverse[c*4+r]=rows[r][c]/determinant; } }
    for r in 0..3 { inverse[12+r]=-(0..3).map(|k| inverse[k*4+r]*m[12+k]).sum::<f32>(); }
    inverse[15]=1.0;
    inverse
}

impl CpBank {
    fn pos(&self, cp: usize) -> [f32; 3] {
        self.cps
            .get(&cp)
            .map(|c| [c.mat[12], c.mat[13], c.mat[14]])
            .unwrap_or([0.0; 3])
    }

    fn mat(&self, cp: usize) -> Mat4 {
        self.cps.get(&cp).map(|c| c.mat).unwrap_or(S2_TO_GLTF_ROT)
    }

    fn raw(&self, cp: usize) -> [f32; 3] {
        self.cps.get(&cp).map(|c| c.raw).unwrap_or([0.0; 3])
    }
}

fn build_root_cps(
    kv: &Kv3,
    eff: &EffectSpec,
    rig: &ModelRig,
    attachments: &HashMap<String, HashMap<String, AttachmentDef>>,
) -> Option<CpBank> {
    let mut bank = CpBank::default();
    let item_key = eff.item_model.as_deref().map(norm_res);
    let mut named_att_total = 0usize;
    let mut named_att_resolved = 0usize;

    // Default CP 0 at the entity's origin (or wearable centroid / attachment for item-targeted ethereals).
    let mut origin_mat = S2_TO_GLTF_ROT;
    let scale=item_key.as_ref().and_then(|key| rig.item_bones.get(key))
        .and_then(|bones| bones.get("root").or_else(|| bones.get("root_0")).or_else(|| bones.values().next()))
        .map(|m| len3([m[0],m[1],m[2]])).filter(|s| s.is_finite() && *s>0.0)
        .unwrap_or_else(|| if rig.entity_scale>0.0 { rig.entity_scale } else { 1.0 });
    for c in 0..3 { for r in 0..3 { origin_mat[c*4+r]*=scale; } }
    let mut item_cp0_att: Option<String> = None;
    let anchored_to_item = eff.anchor_slot.is_some();
    if let Some(ref slot) = eff.anchor_slot {
        let slot_low = slot.trim().to_ascii_lowercase();
        let preferred_att: Option<&str> = match slot_low.as_str() {
            "weapon" | "weapon_persona_1" => Some("attach_attack1"),
            "offhand_weapon" | "offhand_weapon_persona_1" => Some("attach_attack2"),
            "head" | "head_persona_1" | "neck" => Some("attach_head"),
            _ => None,
        };
        let mut placed = false;
        if let Some(att) = preferred_att {
            if let Some(m) = resolve_attachment(att, item_key.as_deref(), false, rig, attachments) {
                origin_mat = m;
                item_cp0_att = Some(att.to_string());
                placed = true;
            }
        }
        // For arbitrary wearables (shoulders, back, armor, arms, belt, legs, mount, etc.),
        // center CP 0 right on the wearable's own mesh vertices.
        if !placed {
            if let Some(pts) = item_key.as_deref().and_then(|k| rig.item_points.get(k)).filter(|p| !p.is_empty()) {
                let inv = 1.0 / pts.len() as f32;
                let mut c = [0.0f32; 3];
                for p in pts {
                    c[0] += p[0] * inv;
                    c[1] += p[1] * inv;
                    c[2] += p[2] * inv;
                }
                origin_mat[12] = c[0];
                origin_mat[13] = c[1];
                origin_mat[14] = c[2];
                placed = true;
            }
        }
        if !placed {
            let fb = crate::gems::slot_attachment_point(&slot_low);
            if let Some(m) = resolve_attachment(fb, item_key.as_deref(), false, rig, attachments) {
                origin_mat = m;
                item_cp0_att = Some(fb.to_string());
            }
        }
    }
    bank.cps.insert(
        0,
        CpValue {
            mat: origin_mat,
            raw: [0.0; 3],
            spatial: true,
        },
    );
    if let Some(att) = item_cp0_att.clone() {
        bank.drivers.insert(0, AttachmentDriver {
            name: att,
            item: item_key.clone(),
            prefer_hero: false,
            root: false,
            initial: origin_mat,
            offset: None,
        });
    }

    if let Some(configs) = kv.get("m_controlPointConfigurations").and_then(Kv3::as_arr) {
        if let Some(drivers) = configs
            .first()
            .and_then(|c| c.get("m_drivers"))
            .and_then(Kv3::as_arr)
        {
            for d in drivers {
                let cp = d.get("m_iControlPoint").and_then(Kv3::as_i32).unwrap_or(0).clamp(0, 63) as usize;
                let attach_type = d
                    .get("m_iAttachType")
                    .and_then(Kv3::as_str)
                    .unwrap_or("PATTACH_ABSORIGIN_FOLLOW");
                let entity = d.get("m_entityName").and_then(Kv3::as_str).unwrap_or("self");
                let att_name = d
                    .get("m_attachmentName")
                    .and_then(Kv3::as_str)
                    .unwrap_or("")
                    .trim()
                    .to_ascii_lowercase();

                if attach_type == "PATTACH_WORLDORIGIN" {
                    let off = d.get("m_vecOffset").and_then(Kv3::as_vec3).unwrap_or([0.0; 3]);
                    // CP 0 at world origin in preview configs is still placed on the hero/item.
                    if cp == 0 {
                        bank.cps.insert(
                            0,
                            CpValue {
                                mat: origin_mat,
                                raw: off,
                                spatial: true,
                            },
                        );
                    } else {
                        let mut m = S2_TO_GLTF_ROT;
                        let p = s2_world_to_gltf(off);
                        m[12] = p[0];
                        m[13] = p[1];
                        m[14] = p[2];
                        bank.cps.insert(
                            cp,
                            CpValue {
                                mat: m,
                                raw: off,
                                spatial: false,
                            },
                        );
                    }
                    continue;
                }

                let att_name = if anchored_to_item && att_name.contains("attach_eye") {
                    item_cp0_att.clone().unwrap_or_default()
                } else {
                    att_name
                };
                let prefer_hero = entity.eq_ignore_ascii_case("parent") && !anchored_to_item;
                let mat = if !att_name.is_empty() {
                    named_att_total += 1;
                    if let Some(m) = resolve_attachment(&att_name, item_key.as_deref(), prefer_hero, rig, attachments) {
                        named_att_resolved += 1;
                        m
                    } else {
                        origin_mat
                    }
                } else if attach_type == "PATTACH_ROOTBONE_FOLLOW" && !anchored_to_item {
                    rig.hero_bones
                        .get("root")
                        .or_else(|| rig.hero_bones.get("root_0"))
                        .copied()
                        .unwrap_or(origin_mat)
                } else {
                    origin_mat
                };
                if !att_name.is_empty() || (attach_type == "PATTACH_ROOTBONE_FOLLOW" && !anchored_to_item) {
                    bank.drivers.insert(cp,AttachmentDriver {
                        name: att_name, item: item_key.clone(), prefer_hero,
                        root: attach_type == "PATTACH_ROOTBONE_FOLLOW" && !anchored_to_item, initial: mat, offset: None,
                    });
                } else if cp == 0 && item_cp0_att.is_some() {
                    // Keep the animated wearable attachment driver on CP 0.
                }
                bank.cps.insert(
                    cp,
                    CpValue {
                        mat,
                        raw: [0.0; 3],
                        spatial: true,
                    },
                );
            }
        }
    }

    // If a root effect requires named model attachments (e.g. a swapped weapon ambient
    // expecting crossbow attachments) and none exist on any loaded model, skip it rather
    // than collapsing all its control points to the hero's feet at (0, 0, 0).
    if named_att_total > 0 && named_att_resolved == 0 {
        return None;
    }

    // Apply style/item `particle_control_point` overrides (e.g. PA Arcana style CP 26).
    for &(cp, val) in &eff.cp_overrides {
        bank.drivers.remove(&(cp as usize));
        let mut m = S2_TO_GLTF_ROT;
        let p = s2_world_to_gltf(val);
        m[12] = p[0];
        m[13] = p[1];
        m[14] = p[2];
        bank.cps.insert(
            cp as usize,
            CpValue {
                mat: m,
                raw: val,
                spatial: false,
            },
        );
    }

    // Apply prismatic gem color on CP 15 (RGB 0..255) & CP 16 (enable = 1).
    if let Some(rgb) = eff.gem_rgb {
        bank.cps.insert(
            15,
            CpValue {
                mat: S2_TO_GLTF_ROT,
                raw: rgb,
                spatial: false,
            },
        );
        bank.cps.insert(
            16,
            CpValue {
                mat: S2_TO_GLTF_ROT,
                raw: [1.0, 0.0, 0.0],
                spatial: false,
            },
        );
    }

    Some(bank)
}

fn resolve_attachment(
    att_name: &str,
    item_model: Option<&str>,
    prefer_hero: bool,
    rig: &ModelRig,
    attachments: &HashMap<String, HashMap<String, AttachmentDef>>,
) -> Option<Mat4> {
    let try_model = |model_key: &str, bones: &HashMap<String, Mat4>| -> Option<Mat4> {
        let a = attachments.get(model_key)?.get(att_name)?;
        Some(attachment_matrix(a, bones, &rig.hero_bones))
    };

    if !prefer_hero {
        if let Some(im) = item_model {
            let bones = rig.item_bones.get(im).unwrap_or(&rig.hero_bones);
            if let Some(m) = try_model(im, bones) {
                return Some(m);
            }
        }
    }
    // Search all loaded models' attachments (hero body first if known, then any matching item).
    for (mkey, amap) in attachments {
        if let Some(a) = amap.get(att_name) {
            let bones = rig.item_bones.get(mkey).unwrap_or(&rig.hero_bones);
            return Some(attachment_matrix(a, bones, &rig.hero_bones));
        }
    }
    // Fallback: strip `attach_` and look for a similarly named bone on item/hero.
    let stripped = att_name.strip_prefix("attach_").unwrap_or(att_name);
    if let Some(m) = lookup_bone(&rig.hero_bones, stripped) {
        return Some(m);
    }
    // Common Dota attachment aliases (head, hitloc, hand_r/l, eye_r/l, weapon).
    let alias: &[&str] = if stripped.contains("head") || stripped.contains("eye") || stripped.contains("face") {
        &["head", "neck1", "neck"]
    } else if stripped.contains("hitloc") || stripped.contains("chest") || stripped.contains("body") {
        &["spine2", "spine1", "spine_1", "root"]
    } else if stripped.contains("attack1") || stripped.contains("weapon_r") || stripped.contains("hand_r") {
        &["weapon0_0", "weapon_r", "wrist_r", "hand_r"]
    } else if stripped.contains("attack2") || stripped.contains("weapon_l") || stripped.contains("hand_l") {
        &["weapon_l", "wrist_l", "hand_l"]
    } else if stripped.contains("leg_r") || stripped.contains("foot_r") {
        &["ankle_r", "foot_r", "knee_r"]
    } else if stripped.contains("leg_l") || stripped.contains("foot_l") {
        &["ankle_l", "foot_l", "knee_l"]
    } else {
        &[]
    };
    for cand in alias {
        if let Some(m) = lookup_bone(&rig.hero_bones, cand) {
            return Some(m);
        }
    }
    None
}

fn lookup_bone(bones: &HashMap<String, Mat4>, name: &str) -> Option<Mat4> {
    if name.is_empty() {
        return None;
    }
    if let Some(&m) = bones.get(name) {
        return Some(m);
    }
    let clean = name.strip_suffix("_duplicate").unwrap_or(name);
    if let Some(&m) = bones.get(clean) {
        return Some(m);
    }
    bones
        .iter()
        .find(|(k, _)| k.ends_with(&format!("_{clean}")) || k.as_str() == clean)
        .map(|(_, &m)| m)
}

fn attachment_matrix(a: &AttachmentDef, primary_bones: &HashMap<String, Mat4>, hero_bones: &HashMap<String, Mat4>) -> Mat4 {
    let bone_mat = lookup_bone(primary_bones, &a.bone)
        .or_else(|| lookup_bone(hero_bones, &a.bone))
        .unwrap_or(S2_TO_GLTF_ROT);
    let mut local = quat_to_mat4(a.rot);
    local[12] = a.offset[0] * S2_SCALE;
    local[13] = a.offset[1] * S2_SCALE;
    local[14] = a.offset[2] * S2_SCALE;
    mul(&bone_mat, &local)
}

fn apply_pre_emission(kv: &Kv3, bank: &mut CpBank) {
    let Some(ops) = kv.get("m_PreEmissionOperators").and_then(Kv3::as_arr) else {
        return;
    };
    for op in ops {
        if op.get("m_bDisableOperator").and_then(Kv3::as_bool) == Some(true) {
            continue;
        }
        let strength = eval_op_strength(op, bank);
        if strength <= 0.01 {
            continue;
        }
        let class = op.get("_class").and_then(Kv3::as_str).unwrap_or("");
        match class {
            "C_OP_SetControlPointFromObjectScale" => {
                let cp = op.get("m_nCPOutput").and_then(Kv3::as_i32).unwrap_or(0).clamp(0, 63) as usize;
                bank.cps.insert(
                    cp,
                    CpValue {
                        mat: S2_TO_GLTF_ROT,
                        raw: [1.0, 1.0, 1.0],
                        spatial: false,
                    },
                );
            }
            "C_OP_SetSingleControlPointPosition" => {
                let cp = op.get("m_nCP1").and_then(Kv3::as_i32).unwrap_or(1).clamp(0, 63) as usize;
                let pos = op.get("m_vecCP1Pos").and_then(Kv3::as_vec3).unwrap_or([0.0; 3]);
                let world = op.get("m_bUseWorldLocation").and_then(Kv3::as_bool).unwrap_or(false);
                let head_cp = op.get("m_nHeadLocation").and_then(Kv3::as_i32).unwrap_or(0).clamp(0, 63) as usize;
                set_cp_offset(bank, cp, pos, world, head_cp);
            }
            "C_OP_SetControlPointPositions" => {
                let world = op.get("m_bUseWorldLocation").and_then(Kv3::as_bool).unwrap_or(false);
                let head_cp = op.get("m_nHeadLocation").and_then(Kv3::as_i32).unwrap_or(0).clamp(0, 63) as usize;
                for (cp_k, pos_k, def_cp) in [
                    ("m_nCP1", "m_vecCP1Pos", 1i32),
                    ("m_nCP2", "m_vecCP2Pos", 2),
                    ("m_nCP3", "m_vecCP3Pos", 3),
                    ("m_nCP4", "m_vecCP4Pos", 4),
                ] {
                    if let Some(pos) = op.get(pos_k).and_then(Kv3::as_vec3) {
                        let cp = op.get(cp_k).and_then(Kv3::as_i32).unwrap_or(def_cp);
                        if (0..64).contains(&cp) {
                            set_cp_offset(bank, cp as usize, pos, world, head_cp);
                        }
                    }
                }
            }
            "C_OP_RemapCPtoCP" => {
                let in_cp = op.get("m_nInputControlPoint").and_then(Kv3::as_i32).unwrap_or(0).clamp(0, 63) as usize;
                let out_cp = op.get("m_nOutputControlPoint").and_then(Kv3::as_i32).unwrap_or(1).clamp(0, 63) as usize;
                let in_field = op.get("m_nInputField").and_then(Kv3::as_i32).unwrap_or(0).clamp(0, 2) as usize;
                let out_field = op.get("m_nOutputField").and_then(Kv3::as_i32).unwrap_or(0).clamp(0, 2) as usize;
                let in_min = op.get("m_flInputMin").and_then(Kv3::as_f32).unwrap_or(0.0);
                let in_max = op.get("m_flInputMax").and_then(Kv3::as_f32).unwrap_or(1.0);
                let out_min = op.get("m_flOutputMin").and_then(Kv3::as_f32).unwrap_or(0.0);
                let out_max = op.get("m_flOutputMax").and_then(Kv3::as_f32).unwrap_or(1.0);
                let val = bank.raw(in_cp)[in_field];
                let t = if (in_max - in_min).abs() < 1e-6 {
                    if val >= in_min { 1.0 } else { 0.0 }
                } else {
                    ((val - in_min) / (in_max - in_min)).clamp(0.0, 1.0)
                };
                let mapped = out_min + (out_max - out_min) * t;
                let entry = bank.cps.entry(out_cp).or_default();
                entry.raw[out_field] = mapped;
            }
            "C_OP_RemapSpeedtoCP" => {
                let out_cp = op
                    .get("m_nOutControlPointNumber")
                    .or_else(|| op.get("m_nOutputControlPoint"))
                    .and_then(Kv3::as_i32)
                    .unwrap_or(1)
                    .clamp(0, 63) as usize;
                let out_field = op
                    .get("m_nField")
                    .or_else(|| op.get("m_nFieldOutput"))
                    .and_then(Kv3::as_i32)
                    .unwrap_or(0)
                    .clamp(0, 2) as usize;
                let in_min = op.get("m_flInputMin").and_then(Kv3::as_f32).unwrap_or(0.0);
                let in_max = op.get("m_flInputMax").and_then(Kv3::as_f32).unwrap_or(1.0);
                let out_min = op.get("m_flOutputMin").and_then(Kv3::as_f32).unwrap_or(0.0);
                let out_max = op.get("m_flOutputMax").and_then(Kv3::as_f32).unwrap_or(1.0);
                let t = if (in_max - in_min).abs() < 1e-6 {
                    if 0.0 >= in_min { 1.0 } else { 0.0 }
                } else {
                    ((0.0 - in_min) / (in_max - in_min)).clamp(0.0, 1.0)
                };
                let mapped = out_min + (out_max - out_min) * t;
                let entry = bank.cps.entry(out_cp).or_default();
                entry.raw[out_field] = mapped;
            }
            _ => {}
        }
    }
}

fn set_cp_offset(bank: &mut CpBank, cp: usize, pos: [f32; 3], world: bool, head_cp: usize) {
    if world { bank.drivers.remove(&cp); }
    else if let Some(driver) = bank.drivers.get(&head_cp).cloned() { bank.drivers.insert(cp,driver); }
    let mut mat = if world { S2_TO_GLTF_ROT } else { bank.mat(head_cp) };
    let world_p = if world {
        s2_world_to_gltf(pos)
    } else {
        transform_point(&mat, [pos[0] * S2_SCALE, pos[1] * S2_SCALE, pos[2] * S2_SCALE])
    };
    mat[12] = world_p[0];
    mat[13] = world_p[1];
    mat[14] = world_p[2];
    bank.cps.insert(
        cp,
        CpValue {
            mat,
            raw: pos,
            spatial: !world,
        },
    );
}

fn transform_cp(node: &Kv3, fallback_key: &str) -> usize {
    node.get("m_TransformInput")
        .or_else(|| node.get("m_TransformStart"))
        .and_then(|t| t.get("m_nControlPoint"))
        .and_then(Kv3::as_i32)
        .or_else(|| node.get(fallback_key).and_then(Kv3::as_i32))
        .unwrap_or(0)
        .clamp(0, 63) as usize
}

fn remap_child_cps(kv: &Kv3, parent_bank: &CpBank, child_index: usize) -> CpBank {
    let mut child = parent_bank.clone();
    if let Some(ops) = kv.get("m_PreEmissionOperators").and_then(Kv3::as_arr) {
        for op in ops {
            if op.get("m_bDisableOperator").and_then(Kv3::as_bool) == Some(true) {
                continue;
            }
            if op.get("_class").and_then(Kv3::as_str) == Some("C_OP_SetParentControlPointsToChildCP") {
                let num_cps = op.get("m_nNumControlPoints").and_then(Kv3::as_i32).unwrap_or(1).max(1) as usize;
                if child_index < num_cps {
                    let child_cp = op.get("m_nChildControlPoint").and_then(Kv3::as_i32).unwrap_or(0).clamp(0, 63) as usize;
                    let first_src = op.get("m_nFirstSourcePoint").and_then(Kv3::as_i32).unwrap_or(0).clamp(0, 63) as usize;
                    let src_cp = (first_src + child_index).min(63);
                    if let Some(v) = parent_bank.cps.get(&src_cp) {
                        child.cps.insert(child_cp, v.clone());
                        if let Some(driver) = parent_bank.drivers.get(&src_cp) { child.drivers.insert(child_cp,driver.clone()); }
                    }
                }
            }
        }
    }
    // `C_OP_SetChildControlPoints` (e.g. PA Arcana hand/leg controllers) routes the parent
    // particle's anchor CP into the child's `m_nFirstControlPoint` (often CP 4).
    if let Some(ops) = kv.get("m_Operators").and_then(Kv3::as_arr) {
        for op in ops {
            if op.get("m_bDisableOperator").and_then(Kv3::as_bool) == Some(true) {
                continue;
            }
            if op.get("_class").and_then(Kv3::as_str) == Some("C_OP_SetChildControlPoints") {
                let dst_cp = op
                    .get("m_nFirstControlPoint")
                    .and_then(Kv3::as_i32)
                    .unwrap_or(0)
                    .clamp(0, 63) as usize;
                let src_cp = parent_anchor_cp(kv);
                if let Some(v) = parent_bank.cps.get(&src_cp) {
                    child.cps.insert(dst_cp, v.clone());
                    if let Some(driver) = parent_bank.drivers.get(&src_cp) { child.drivers.insert(dst_cp,driver.clone()); }
                }
            }
        }
    }
    child
}

fn parent_anchor_cp(kv: &Kv3) -> usize {
    if let Some(inits) = kv.get("m_Initializers").and_then(Kv3::as_arr) {
        for init in inits {
            if init.get("m_bDisableOperator").and_then(Kv3::as_bool) == Some(true) {
                continue;
            }
            if matches!(
                init.get("_class").and_then(Kv3::as_str),
                Some("C_INIT_CreateWithinSphere" | "C_INIT_CreateWithinSphereTransform" | "C_INIT_CreateWithinBox" | "C_INIT_RingWave")
            ) {
                return transform_cp(init, "m_nControlPointNumber");
            }
        }
    }
    if let Some(ops) = kv.get("m_Operators").and_then(Kv3::as_arr) {
        for op in ops {
            if op.get("_class").and_then(Kv3::as_str) == Some("C_OP_PositionLock") {
                return transform_cp(op, "m_nControlPointNumber");
            }
        }
    }
    0
}

fn eval_op_strength(op: &Kv3, bank: &CpBank) -> f32 {
    let Some(s) = op.get("m_flOpStrength") else {
        return 1.0;
    };
    let mut dummy_rng = 1u64;
    eval_float(s, bank, &mut dummy_rng, 1.0)
}

// ---------------------------------------------------------------- emitter compilation & simulation

#[derive(Clone, Copy)]
struct TrailDef {
    min_length: f32,
    max_length: f32,
    length_fade_in: f32,
    length_scale: f32,
    ignore_dt: bool,
    constrain_ratio: f32,
    head_alpha_scale: f32,
    tail_alpha_scale: f32,
    head_radius_scale: f32,
    tail_radius_scale: f32,
    head_color_scale: [f32; 3],
    tail_color_scale: [f32; 3],
}

#[derive(Clone, Copy)]
struct RopeDef {
    tex_v_world_size: f32,
    tex_v_scroll_rate: f32,
    tex_v_offset: f32,
    tesselation: usize,
}

#[derive(Clone, Copy)]
enum RendererKind {
    Sprite,
    Trail(TrailDef),
    Rope(RopeDef),
    DeferredLight { start_falloff: f32 },
}

#[derive(Clone)]
enum ColorScaleInput {
    Const([f32; 3]),
    Gradient { stops: Vec<(f32, [f32; 3])>, use_age_norm: bool },
}

impl ColorScaleInput {
    fn eval(&self, age_norm: f32, age: f32) -> [f32; 3] {
        match self {
            Self::Const(v) => *v,
            Self::Gradient { stops, use_age_norm } => {
                eval_color_gradient(stops, if *use_age_norm { age_norm } else { age })
            }
        }
    }
}

#[derive(Clone)]
struct RendererDef {
    kind: RendererKind,
    texture_idx: usize,
    gradient: Option<FxGradient>,
    base_mix: FxTextureMix,
    base_enabled: bool,
    texture_layers: Vec<TextureLayerDef>,
    depth_feather: Option<[f32;2]>,
    depth_bias: f32,
    bloom_only: bool,
    color_scale: ColorScaleInput,
    color_blend_type: u8,
    blend: BlendMode,
    overbright: f32,
    add_self: f32,
    radius_scale: f32,
    alpha_scale: f32,
    gamma_correct: bool,
    anim_rate: f32,
    fit_lifetime: bool,
    animate_fps: bool,
    interpolate: bool,
    flip_u: bool,
    flip_v: bool,
    align_to_normal: bool,
    world_z_aligned: bool,
    camera_bias: f32,
    min_size: f32,
    max_size: f32,
    start_fade_size: f32,
    end_fade_size: f32,
}

#[derive(Clone, Copy)]
struct RadiusInterp {
    start_t: f32,
    end_t: f32,
    start_s: f32,
    end_s: f32,
    bias: f32,
    ease_in_out: bool,
}

#[derive(Clone, Copy)]
struct VectorNoiseOp {
    min: [f32; 3],
    max: [f32; 3],
    scale: f32,
    additive: bool,
}

#[derive(Clone, Copy)]
struct ScalarNoiseOp {
    field: i32,
    out_min: f32,
    out_max: f32,
    scale: f32,
    additive: bool,
}

#[derive(Clone, Copy)]
struct OscScalarOp {
    rate_min: f32,
    rate_max: f32,
    freq_min: f32,
    freq_max: f32,
    osc_mult: f32,
    osc_add: f32,
}

#[derive(Clone)]
struct SetFloatCurveOp {
    field: i32,
    knots: Vec<ScalarCurveKey>,
    scale_mode: bool,
    input: ScalarCurveInput,
}

struct PositionLock {
    cp: usize,
    previous: Option<Mat4>,
    rotation: bool,
    start: f32,
    end: f32,
    previous_scale: f32,
    jump: f32,
    range: f32,
}

#[derive(Clone,Copy)]
enum ScalarCurveInput { NormalizedAge, Age, Speed }

#[derive(Clone)]
struct ScalarCurveKey { x: f32, y: f32, incoming: Option<f32>, outgoing: Option<f32> }

impl SetFloatCurveOp {
    fn value(&self, particle: &Particle, fraction: f32) -> f32 {
        let x = match self.input { ScalarCurveInput::NormalizedAge => fraction, ScalarCurveInput::Age => particle.age, ScalarCurveInput::Speed => len3(particle.vel)/S2_SCALE };
        sample_scalar_curve(&self.knots,x)
    }
}

fn sample_scalar_curve(knots: &[ScalarCurveKey], x: f32) -> f32 {
        if knots.is_empty() { return 1.0; }
        if x<=knots[0].x { return knots[0].y; }
        for pair in knots.windows(2) {
            let (a,b)=(&pair[0],&pair[1]);
            if x<=b.x {
                let width=b.x-a.x;
                if width<=1e-6 { return b.y; }
                let t=((x-a.x)/width).clamp(0.0,1.0);
                if let (Some(outgoing),Some(incoming))=(a.outgoing,b.incoming) {
                    let t2=t*t; let t3=t2*t;
                    return (2.0*t3-3.0*t2+1.0)*a.y+(t3-2.0*t2+t)*width*outgoing+(-2.0*t3+3.0*t2)*b.y+(t3-t2)*width*incoming;
                }
                return a.y+(b.y-a.y)*t;
            }
        }
        knots.last().unwrap().y
}

#[derive(Clone)]
struct ColorGradientOp {
    stops: Vec<(f32, [f32; 3])>,
    use_age_norm: bool,
}

#[derive(Clone, Copy)]
struct RampScalarOp {
    field: i32,
    rate_min: f32,
    rate_max: f32,
    start_t: f32,
    end_t: f32,
    proportional: bool,
}

#[derive(Clone, Copy)]
struct LerpScalarOp {
    field: i32,
    output: f32,
    start_t: f32,
    end_t: f32,
}

#[derive(Clone, Copy)]
struct InitDistOp {
    cp: usize,
    in_min: f32,
    in_max: f32,
    out_min: f32,
    out_max: f32,
    field: i32,
    scale_mode: bool,
}

#[derive(Clone, Copy)]
struct InitRemapVecOp {
    field_in: i32,
    field_out: i32,
    in_min: f32,
    in_max: f32,
    out_min: [f32; 3],
    out_max: [f32; 3],
    scale_mode: bool,
}

#[derive(Clone, Copy)]
struct InitCountOp {
    field: i32,
    in_min: usize,
    in_max: usize,
    out_min: f32,
    out_max: f32,
    scale_mode: bool,
}

#[derive(Clone)]
struct Particle {
    snapshot_index: Option<usize>,
    sequence: i32,
    pos: [f32; 3],
    prev_pos: [f32; 3],
    normal: Option<[f32; 3]>,
    trail_vec: [f32; 3],
    local_offset: [f32; 3],
    vel: [f32; 3],
    age: f32,
    lifetime: f32,
    base_radius: f32,
    radius: f32,
    base_color: [f32; 3],
    color: [f32; 3],
    base_alpha: f32,
    osc_alpha: f32,
    alpha: f32,
    roll: f32,
    roll_speed: f32,
    trail_len: f32,
    seed: f32,
}

enum EmitMode {
    Continuous { rate: f32, start: f32, duration: f32, acc: f32 },
    Instantaneous { count: usize, start: f32, emitted: bool },
    Maintain { target: usize, start: f32 },
}

struct EmitterState {
    snapshot_follow: bool,
    snapshot_follow_normals: bool,
    sequence_range: (i32, i32),
    parent_idx: Option<usize>,
    has_child_from_parent: bool,
    create_from_parent: bool,
    inherit_parent_alpha: bool,
    max_particles: usize,
    max_radius: f32,
    start_delay: f32,
    elapsed: f32,
    last_dt: f32,
    cps: CpBank,
    position_locks: Vec<PositionLock>,
    emitters: Vec<EmitMode>,
    renderers: Vec<RendererDef>,
    // Defaults from root CParticleSystemDefinition
    const_radius: f32,
    const_life: f32,
    const_color: [f32; 3],
    const_alpha: f32,
    // Spawn behaviour
    spawn_shape: SpawnShape,
    pos_offset_min: [f32; 3],
    pos_offset_max: [f32; 3],
    pos_offset_local: bool,
    pos_offset_cp: usize,
    pos_warp: Option<(usize, [f32; 3], [f32; 3])>, // cp, warp_min, warp_max
    place_on_ground: Option<(f32, bool)>,
    normal_align_cp: Option<usize>,
    vel_min: [f32; 3],
    vel_max: [f32; 3],
    trail_vec_min: [f32; 3],
    trail_vec_max: [f32; 3],
    life_range: Option<(f32, f32)>,
    radius_range: Option<(f32, f32)>,
    creation_noise_radius: Option<(f32, f32, f32)>,
    radius_scale_init: f32,
    snapshot_radius_cp: Option<(usize, bool)>,
    emit_norm_count: usize,
    alpha_range: Option<(f32, f32)>,
    alpha_scale_init: f32,
    roll_range: (f32, f32),
    roll_speed_range: (f32, f32),
    trail_len_range: (f32, f32),
    trail_len_scale_init: f32,
    color_ranges: Vec<([f32; 3], [f32; 3])>,
    gem_tint: Option<[f32; 3]>,
    init_dist_ops: Vec<InitDistOp>,
    init_remap_vec_ops: Vec<InitRemapVecOp>,
    init_count_ops: Vec<InitCountOp>,
    // Operators
    decay: bool,
    alpha_decay_min: Option<f32>,
    distance_alpha: Option<(usize, f32, f32, f32, f32, bool)>, // cp, in_min, in_max, out_min, out_max, scale
    has_basic_movement: bool,
    gravity: [f32; 3],
    drag: f32,
    fade_in_end: f32,
    fade_out_start: f32,
    radius_interps: Vec<RadiusInterp>,
    clamp_radius: Option<(f32, f32)>,
    clamp_alpha: Option<(f32, f32)>,
    color_fade: Option<([f32; 3], f32, f32)>, // target rgb, start_t, end_t
    color_gradient: Option<ColorGradientOp>,
    vector_noises: Vec<VectorNoiseOp>,
    scalar_noises: Vec<ScalarNoiseOp>,
    set_float_curves: Vec<SetFloatCurveOp>,
    init_float_inputs: Vec<(i32, bool, Kv3)>,
    ramp_scalars: Vec<RampScalarOp>,
    lerp_scalars: Vec<LerpScalarOp>,
    spin_rate: f32,
    max_velocity: Option<f32>,
    distance_cull: Option<(usize, f32, bool)>, // cp, max_dist_gltf, cull_inside
    constrain_dist: Option<(usize, f32, f32)>, // cp, min_dist, max_dist
    twist_axis: Option<(usize, [f32; 3], f32)>, // cp, axis, force
    local_accel: [f32; 3],
    random_force: Option<([f32; 3], [f32; 3])>,
    osc_radius: Option<(f32, f32)>, // amp, freq
    osc_alpha: Option<OscScalarOp>,
    osc_vec: Option<([f32; 3], f32)>, // amp gltf, freq
    preserve_order: bool,
    rotate_around: Option<(usize, [f32; 3], f32)>, // cp, axis, rate rad/s
    attract_cp: Option<(usize, f32, f32)>, // cp, force_gltf, falloff_power
    rigid_attach_cp: Option<usize>,
    rigid_lock_pos: bool,
    set_to_cp_offset: [f32; 3],
    set_to_cp_local: bool,
    // Model sample points for C_INIT_CreateOnModel
    model_points: Vec<[f32; 3]>,
    particles: Vec<Particle>,
    snap_cursor: usize,
    spawn_count: usize,
}

#[derive(Clone)]
struct SnapshotBinding {
    source: SnapshotData,
    item_key: Option<String>,
}

#[derive(Clone)]
enum SpawnShape {
    Point(usize),
    Sphere {
        cp: usize,
        r_min: f32,
        r_max: f32,
        speed_min: f32,
        speed_max: f32,
        local_vel_min: [f32; 3],
        local_vel_max: [f32; 3],
        dist_bias: [f32; 3],
    },
    RingWave {
        cp: usize,
        r_min: f32,
        r_max: f32,
        speed_min: f32,
        speed_max: f32,
        particles_per_orbit: f32,
        even_dist: bool,
    },
    Box { cp: usize, min: [f32; 3], max: [f32; 3] },
    Snapshot { local_cp: usize, skinned: bool, random: bool, points: Vec<[f32; 3]>, normals: Vec<[f32; 3]>, binding: Option<SnapshotBinding> },
    ModelSurface,
    SequentialPath { start_cp: usize, end_cp: usize, count: usize },
    ParentParticles,
}

#[allow(clippy::too_many_arguments)]
fn instantiate_system(
    path: &str,
    kv: &Kv3,
    all_vpcf: &HashMap<String, Kv3>,
    snapshots: &HashMap<String, SnapshotData>,
    parent_cps: &CpBank,
    eff: &EffectSpec,
    rig: &ModelRig,
    parent_idx: Option<usize>,
    depth: u32,
    mut pak: Option<&mut crate::s2res::PakIndex>,
    textures: &mut Vec<FxTextureData>,
    tex_map: &mut HashMap<(String, i32), usize>,
    out: &mut Vec<EmitterState>,
) {
    if depth > 5 {
        return;
    }
    let mut cps = parent_cps.clone();
    if let Some(snap_path) = kv.get("m_hSnapshot").and_then(Kv3::as_str).map(norm_res) {
        let snap_cp = kv
            .get("m_nSnapshotControlPoint")
            .and_then(Kv3::as_i32)
            .unwrap_or(6)
            .clamp(0, 63) as usize;
        if let Some(s) = snapshots.get(&snap_path) {
            cps.snapshots.insert(snap_cp, s.clone());
        }
    }
    if depth > 0 {
        apply_pre_emission(kv, &mut cps);
    }

    let my_idx = build_emitter(kv, &cps, eff, rig, parent_idx, &mut pak, textures, tex_map)
        .map(|e| {
            let idx = out.len();
            out.push(e);
            idx
        });
    let child_parent = my_idx.or(parent_idx);

    if let Some(kids) = kv.get("m_Children").and_then(Kv3::as_arr) {
        for (ci, k) in kids.iter().enumerate() {
            if k.get("m_bEndCap").and_then(Kv3::as_bool) == Some(true)
                || k.get("m_bDisableChild").and_then(Kv3::as_bool) == Some(true)
            {
                continue;
            }
            let Some(child_ref) = k.get("m_ChildRef").and_then(Kv3::as_str) else {
                continue;
            };
            let child_key = norm_res(child_ref);
            if child_key == path {
                continue;
            }
            let Some(child_kv) = all_vpcf.get(&child_key) else {
                continue;
            };
            let child_cps = remap_child_cps(kv, &cps, ci);
            let before = out.len();
            instantiate_system(
                &child_key,
                child_kv,
                all_vpcf,
                snapshots,
                &child_cps,
                eff,
                rig,
                child_parent,
                depth + 1,
                pak.as_deref_mut(),
                textures,
                tex_map,
                out,
            );
            if let Some(delay) = k.get("m_flDelay").and_then(Kv3::as_f32) {
                if delay > 0.0 {
                    for e in &mut out[before..] {
                        e.start_delay += delay;
                    }
                }
            }
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn build_emitter(
    kv: &Kv3,
    cps: &CpBank,
    eff: &EffectSpec,
    rig: &ModelRig,
    parent_idx: Option<usize>,
    pak: &mut Option<&mut crate::s2res::PakIndex>,
    textures: &mut Vec<FxTextureData>,
    tex_map: &mut HashMap<(String, i32), usize>,
) -> Option<EmitterState> {
    let max_p = kv.get("m_nMaxParticles").and_then(Kv3::as_i32).unwrap_or(100);
    if max_p <= 0 {
        return None;
    }

    // Determine preferred sequence number (for spritesheets like sparks_seq8.png).
    let mut seq = kv.get("m_nConstantSequenceNumber").and_then(Kv3::as_i32).unwrap_or(0);
    let mut seq_max = seq;
    if let Some(inits) = kv.get("m_Initializers").and_then(Kv3::as_arr) {
        for init in inits {
            if init.get("_class").and_then(Kv3::as_str) == Some("C_INIT_RandomSequence") {
                if let Some(min_s) = init.get("m_nSequenceMin").and_then(Kv3::as_i32) {
                    seq = min_s;
                    seq_max = init.get("m_nSequenceMax").and_then(Kv3::as_i32).unwrap_or(seq).max(seq);
                }
            }
        }
    }

    // Parse supported renderers.
    let mut renderers = Vec::new();
    let mut dummy_rng = 42u64;
    if let Some(rends) = kv.get("m_Renderers").and_then(Kv3::as_arr) {
        for r in rends {
            if r.get("m_bDisableOperator").and_then(Kv3::as_bool) == Some(true)
                || r.get("m_bRefract").and_then(Kv3::as_bool) == Some(true)
                || r.get("m_flRefractAmount").and_then(Kv3::as_f32).is_some_and(|v| v.abs() > 1e-4)
            {
                continue;
            }
            if eval_op_strength(r, cps) <= 0.01 {
                continue;
            }
            let class = r.get("_class").and_then(Kv3::as_str).unwrap_or("");
            let kind = match class {
                "C_OP_RenderSprites" => RendererKind::Sprite,
                "C_OP_RenderTrails" => {
                    let min_l = r.get("m_flMinLength").and_then(Kv3::as_f32).unwrap_or(0.0).max(0.0) * S2_SCALE;
                    let max_l = r.get("m_flMaxLength").and_then(Kv3::as_f32).unwrap_or(2000.0).max(0.0) * S2_SCALE;
                    let fade_in = r.get("m_flLengthFadeInTime").and_then(Kv3::as_f32).unwrap_or(0.0).max(0.0);
                    let length_scale = r.get("m_flLengthScale").and_then(Kv3::as_f32).unwrap_or(1.0).max(0.0);
                    let ignore_dt = r.get("m_bIgnoreDT").and_then(Kv3::as_bool).unwrap_or(false);
                    let constrain_ratio = r
                        .get("m_flConstrainRadiusToLengthRatio")
                        .and_then(Kv3::as_f32)
                        .unwrap_or(1.0)
                        .max(0.0);
                    let head_alpha_scale = r
                        .get("m_flHeadAlphaScale")
                        .map(|v| eval_float(v, cps, &mut dummy_rng, 1.0))
                        .unwrap_or(1.0)
                        .clamp(0.0, 2.0);
                    let tail_alpha_scale = r
                        .get("m_flTailAlphaScale")
                        .map(|v| eval_float(v, cps, &mut dummy_rng, 1.0))
                        .unwrap_or(1.0)
                        .clamp(0.0, 2.0);
                    let head_radius_scale = r
                        .get("m_flHeadRadiusScale")
                        .map(|v| eval_float(v, cps, &mut dummy_rng, 1.0))
                        .unwrap_or(1.0)
                        .clamp(0.0, 4.0);
                    let tail_radius_scale = r
                        .get("m_flTailRadiusScale")
                        .map(|v| eval_float(v, cps, &mut dummy_rng, 1.0))
                        .unwrap_or(1.0)
                        .clamp(0.0, 4.0);
                    let head_color_scale = r
                        .get("m_vecHeadColorScale")
                        .map(|v| eval_vec3(v, [1.0, 1.0, 1.0]))
                        .unwrap_or([1.0, 1.0, 1.0]);
                    let tail_color_scale = r
                        .get("m_vecTailColorScale")
                        .map(|v| eval_vec3(v, [1.0, 1.0, 1.0]))
                        .unwrap_or([1.0, 1.0, 1.0]);
                    RendererKind::Trail(TrailDef {
                        min_length: min_l,
                        max_length: max_l.max(min_l),
                        length_fade_in: fade_in,
                        length_scale,
                        ignore_dt,
                        constrain_ratio,
                        head_alpha_scale,
                        tail_alpha_scale,
                        head_radius_scale,
                        tail_radius_scale,
                        head_color_scale,
                        tail_color_scale,
                    })
                }
                "C_OP_RenderRopes" | "C_OP_RenderCables" => {
                    let v_world = r
                        .get("m_flTextureVWorldSize")
                        .map(|v| eval_float(v, cps, &mut dummy_rng, 100.0))
                        .unwrap_or(100.0)
                        .abs()
                        .max(1.0);
                    let v_scroll = r
                        .get("m_flTextureVScrollRate")
                        .map(|v| eval_float(v, cps, &mut dummy_rng, 0.0))
                        .unwrap_or(0.0);
                    let v_offset = r
                        .get("m_flTextureVOffset")
                        .map(|v| eval_float(v, cps, &mut dummy_rng, 0.0))
                        .unwrap_or(0.0);
                    let tess = r
                        .get("m_nMaxTesselation")
                        .or_else(|| r.get("m_nMinTesselation"))
                        .and_then(Kv3::as_i32)
                        .unwrap_or(2)
                        .clamp(1, 6) as usize;
                    RendererKind::Rope(RopeDef {
                        tex_v_world_size: v_world,
                        tex_v_scroll_rate: v_scroll,
                        tex_v_offset: v_offset,
                        tesselation: tess,
                    })
                }
                "C_OP_RenderDeferredLight" => {
                    let start_falloff = r
                        .get("m_flStartFalloff")
                        .map(|v| eval_float(v, cps, &mut dummy_rng, 0.0))
                        .unwrap_or(0.0)
                        .clamp(0.0, 0.99);
                    RendererKind::DeferredLight { start_falloff }
                }
                _ => continue,
            };
            let is_deferred_light = matches!(kind, RendererKind::DeferredLight { .. });
            let tex_path = if is_deferred_light { None } else { renderer_texture_path(r) };
            if tex_path
                .as_deref()
                .is_some_and(|p| p.contains("_normal") || p.contains("warp_") || p.contains("refract"))
            {
                continue;
            }
            let blend_str = r.get("m_nOutputBlendMode").and_then(Kv3::as_str).unwrap_or("");
            let blend = if blend_str.contains("MOD2X")
                || r.get("m_bMod2X").and_then(Kv3::as_bool) == Some(true)
            {
                BlendMode::Mod2X
            } else if blend_str.contains("NEG_HALF_BLEND_ADD") {
                BlendMode::NegHalfBlendAdd
            } else if blend_str.contains("HALF_BLEND_ADD") {
                BlendMode::HalfBlendAdd
            } else if blend_str.contains("BLEND_ADD") {
                BlendMode::BlendAdd
            } else if blend_str.contains("ADD")
                || r.get("m_bAdditive").and_then(Kv3::as_bool) == Some(true)
            {
                BlendMode::Add
            } else {
                BlendMode::Alpha
            };
            let tex_idx = tex_path
                .as_deref()
                .map(|p| load_texture(pak, p, seq, textures, tex_map))
                .unwrap_or(0);
            let mut gradient = renderer_gradient(r);
            let base_enabled = tex_path.is_some() || gradient.is_none();
            let base_input = r.get("m_vecTexturesInput").and_then(Kv3::as_arr).and_then(|a| a.iter().enumerate()
                .find(|(_,i)| is_color_texture_input(i) && i.get("m_bReplaceTextureWithGradient").and_then(Kv3::as_bool) != Some(true)));
            if let Some(gradient) = &mut gradient {
                gradient.first = base_input.is_none_or(|(index,_)| gradient.order<index);
            }
            let base_mix = base_input.map(|(_,input)| texture_mix(input))
                .unwrap_or(FxTextureMix { channels: 1, blend: 0 });
            let texture_layers = r.get("m_vecTexturesInput").and_then(Kv3::as_arr).into_iter().flatten()
                .enumerate().filter(|(index,input)| is_color_texture_input(input)
                    && Some(*index) != base_input.map(|(i,_)| i)
                    && input.get("m_bReplaceTextureWithGradient").and_then(Kv3::as_bool) != Some(true))
                .map(|(order,input)| {
                    // Source 2 TextureGroup_t defaults an omitted m_hTexture to its built-in soft radial glow
                    // (textures[0]), commonly paired with SPRITECARD_TEXTURE_CHANNEL_MIX_A to mask tiling noise.
                    let texture_idx = match input.get("m_hTexture").and_then(Kv3::as_str).filter(|s| !s.trim().is_empty()) {
                        Some(path) => load_texture(pak,path,seq,textures,tex_map),
                        None => 0,
                    };
                    TextureLayerDef {
                        order,
                        texture_idx,
                        mix: texture_mix(input), blend: input.get("m_flTextureBlend").cloned(),
                        controls: input.get("m_TextureControls").cloned(),
                        zoom: input.get("m_nTextureType").and_then(Kv3::as_str)==Some("SPRITECARD_TEXTURE_ZOOM"),
                    }
                }).take(3).collect();
            let add_self = r
                .get("m_flAddSelfAmount")
                .map(|v| eval_float(v, cps, &mut dummy_rng, 0.0))
                .unwrap_or(0.0);
            let overbright = r
                .get("m_flOverbrightFactor")
                .map(|v| eval_float(v, cps, &mut dummy_rng, 1.0))
                .unwrap_or(1.0);
            let anim_rate = r
                .get("m_flAnimationRate")
                .map(|v| eval_float(v, cps, &mut dummy_rng, 1.0))
                .unwrap_or(0.1)
                .abs();
            let flip_u = renderer_flip_u(r);
            let flip_v = renderer_flip_v(r);
            let align_to_normal = r
                .get("m_nOrientationType")
                .and_then(Kv3::as_str)
                .is_some_and(|s| s.contains("ALIGN_TO_PARTICLE_NORMAL"));
            let world_z_aligned = r
                .get("m_nOrientationType")
                .and_then(Kv3::as_str)
                .is_some_and(|s| s.contains("WORLD_Z_ALIGNED"));
            let camera_bias = r
                .get("VisibilityInputs")
                .and_then(|v| v.get("m_flCameraBias"))
                .map(|v| eval_float(v, cps, &mut dummy_rng, 0.0))
                .unwrap_or(0.0)
                * S2_SCALE;
            let camera_bias = camera_bias.clamp(-0.85, 0.85);
            let radius_scale = r
                .get("m_flRadiusScale")
                .map(|v| eval_float(v, cps, &mut dummy_rng, 1.0))
                .unwrap_or(1.0)
                .clamp(0.0, if is_deferred_light { 100.0 } else { 8.0 });
            let alpha_scale = r
                .get("m_flAlphaScale")
                .map(|v| eval_float(v, cps, &mut dummy_rng, 1.0))
                .unwrap_or(1.0)
                .clamp(0.0, if is_deferred_light { 16.0 } else { 4.0 });
            // CBaseRendererSource2 ctor FUN_18027ef50 initializes the float
            // inputs at +0x24f8/+0x2670 to 0/15 Source 2 units. Preserve reversed
            // authored intervals (QoP [10,0]) rather than sorting them.
            let depth_feather = r.get("m_nFeatheringMode").and_then(Kv3::as_str)
                .filter(|mode| mode.contains("_ON_"))
                .map(|_| [r.get("m_flFeatheringMinDist").map(|v| eval_float(v,cps,&mut dummy_rng,0.0)).unwrap_or(0.0)*S2_SCALE,
                    r.get("m_flFeatheringMaxDist").map(|v|eval_float(v,cps,&mut dummy_rng,15.0)).unwrap_or(15.0)*S2_SCALE])
                .filter(|[a,b]| a.is_finite() && b.is_finite() && (b-a).abs()>1e-6);
            let min_size = r.get("m_flMinSize").and_then(Kv3::as_f32).unwrap_or(0.0).max(0.0);
            // FUN_180289910 negates the authored bias; spritecard VS applies it
            // along camera-forward to depth only, leaving screen XY/W intact.
            let depth_bias = r.get("m_flDepthBias")
                .map(|v| eval_float(v,cps,&mut dummy_rng,0.0)).unwrap_or(0.0)*S2_SCALE;
            let depth_bias = if depth_bias.is_finite() { depth_bias } else { 0.0 };
            let max_size = r.get("m_flMaxSize").and_then(Kv3::as_f32).unwrap_or(5000.0).max(0.0);
            let start_fade_size = r.get("m_flStartFadeSize").and_then(Kv3::as_f32).unwrap_or(1e8);
            let end_fade_size = r.get("m_flEndFadeSize").and_then(Kv3::as_f32).unwrap_or(2e8);
            let bloom_only = r.get("m_bOnlyRenderInEffectsBloomPass").and_then(Kv3::as_bool).unwrap_or(false);
            let color_scale = parse_color_scale(r.get("m_vecColorScale"), cps);
            let color_blend_type = parse_color_blend_type(r.get("m_nColorBlendType"));
            // Skip map-walking ground decals (`ground_decay` Mod2X / `ground_ember`) in the
            // Hero Loadout preview while keeping the emitter alive as a parent spawn anchor
            // for rising foot flames (`terrorblade_feet_effects_d`).
            let is_ground_walk_decal = tex_path.as_deref().is_some_and(|p| {
                p.contains("ground_decay") || p.contains("ground_ember")
            });
            if is_ground_walk_decal {
                continue;
            }
            renderers.push(RendererDef {
                kind,
                texture_idx: tex_idx,
                gradient,
                base_mix,
                base_enabled,
                texture_layers,
                depth_feather,
                depth_bias,
                bloom_only,
                color_scale,
                color_blend_type,
                blend,
                overbright,
                add_self,
                radius_scale,
                alpha_scale,
                gamma_correct: r.get("m_bGammaCorrectVertexColors").and_then(Kv3::as_bool).unwrap_or(true),
                anim_rate,
                fit_lifetime: r.get("m_nAnimationType").and_then(Kv3::as_str).is_some_and(|s| s.contains("FIT_LIFETIME")),
                animate_fps: r.get("m_bAnimateInFPS").and_then(Kv3::as_bool).unwrap_or(false),
                interpolate: r.get("m_bInterpolate").and_then(Kv3::as_bool).unwrap_or(true),
                flip_u,
                flip_v,
                align_to_normal,
                world_z_aligned,
                camera_bias,
                min_size,
                max_size,
                start_fade_size,
                end_fade_size,
            });
        }
    }
    let has_renderers = !renderers.is_empty();
    let has_children = kv.get("m_Children").and_then(Kv3::as_arr).is_some_and(|a| !a.is_empty());
    if !has_renderers && !has_children {
        return None;
    }

    // Parse emitters.
    let mut emit_modes = Vec::new();
    if let Some(ems) = kv.get("m_Emitters").and_then(Kv3::as_arr) {
        for e in ems {
            if e.get("m_bDisableOperator").and_then(Kv3::as_bool) == Some(true) {
                continue;
            }
            if eval_op_strength(e, cps) <= 0.01 {
                continue;
            }
            let class = e.get("_class").and_then(Kv3::as_str).unwrap_or("");
            let start=e.get("m_flStartTime").map(|v| eval_float(v,cps,&mut dummy_rng,0.0)).unwrap_or(0.0).max(0.0);
            match class {
                "C_OP_ContinuousEmitter" => {
                    let rate = e
                        .get("m_flEmitRate")
                        .map(|v| eval_float(v, cps, &mut dummy_rng, 100.0))
                        .unwrap_or(100.0)
                        .clamp(0.0, 160.0);
                    let duration = e
                        .get("m_flEmissionDuration")
                        .map(|v| eval_float(v, cps, &mut dummy_rng, 0.0))
                        .unwrap_or(0.0);
                    emit_modes.push(EmitMode::Continuous {
                        rate,
                        start,
                        duration,
                        acc: 0.0,
                    });
                }
                "C_OP_InstantaneousEmitter" => {
                    let explicit_count = e
                        .get("m_nParticlesToEmit")
                        .map(|v| eval_float(v, cps, &mut dummy_rng, max_p as f32).round() as usize);
                    let mut count = explicit_count.unwrap_or(max_p as usize);
                    if let Some(scp) = e.get("m_nSnapshotControlPoint").and_then(Kv3::as_i32) {
                        if scp >= 0 {
                            if let Some(s) = cps.snapshots.get(&(scp.clamp(0, 63) as usize)) {
                                // In Source 2, a snapshot CP overrides placeholder `m_nParticlesToEmit = 1`.
                                if explicit_count.is_none_or(|c| c <= 1) {
                                    count = s.positions.len().min(max_p as usize).max(1);
                                } else {
                                    count = count.min(s.positions.len()).max(1);
                                }
                            }
                        }
                    }
                    emit_modes.push(EmitMode::Instantaneous {
                        count: count.min(MAX_EMITTER_PARTICLES),
                        start,
                        emitted: false,
                    });
                }
                "C_OP_NoiseEmitter" => {
                    let out_max = e.get("m_flOutputMax").and_then(Kv3::as_f32).unwrap_or(15.0);
                    if out_max > 1.0 {
                        emit_modes.push(EmitMode::Continuous {
                            start,
                            rate: (out_max * 0.45).clamp(1.0, 60.0),
                            duration: 0.0,
                            acc: 0.0,
                        });
                    }
                }
                "C_OP_MaintainEmitter" => {
                    let target = e
                        .get("m_nParticlesToMaintain")
                        .map(|v| eval_float(v, cps, &mut dummy_rng, max_p as f32).round() as usize)
                        .unwrap_or(max_p as usize)
                        .clamp(1, MAX_EMITTER_PARTICLES);
                    emit_modes.push(EmitMode::Maintain { target, start });
                }
                _ => {}
            }
        }
    }
    if emit_modes.is_empty() {
        return None;
    }

    let cc = kv.get("m_ConstantColor").and_then(Kv3::as_color).unwrap_or([1.0, 1.0, 1.0, 1.0]);
    let const_radius = kv.get("m_flConstantRadius").and_then(Kv3::as_f32).unwrap_or(10.0) * S2_SCALE;
    let const_life = kv.get("m_flConstantLifespan").and_then(Kv3::as_f32).unwrap_or(1.0).max(0.05);

    let item_key = eff.item_model.as_deref().map(norm_res);
    let model_points = item_key
        .as_deref()
        .and_then(|k| rig.item_points.get(k))
        .filter(|p| !p.is_empty())
        .cloned()
        .unwrap_or_else(|| rig.hero_points.clone());

    let clamped_max = (max_p as usize).clamp(1, MAX_EMITTER_PARTICLES);
    let preserve_order = renderers.iter().any(|r| matches!(r.kind, RendererKind::Rope(_)));

    let emit_norm_count = emit_modes
        .iter()
        .find_map(|m| match *m {
            EmitMode::Instantaneous { count, .. } if count > 1 => Some(count),
            _ => None,
        })
        .unwrap_or(clamped_max);
    let mut st = EmitterState {
        snapshot_follow: false,
        snapshot_follow_normals: false,
        sequence_range: (seq, seq_max),
        parent_idx,
        has_child_from_parent: false,
        create_from_parent: false,
        inherit_parent_alpha: false,
        max_particles: clamped_max,
        max_radius: (rig.radius * 0.85).max(0.55),
        start_delay: 0.0,
        elapsed: 0.0,
        last_dt: 1.0 / 60.0,
        cps: cps.clone(),
        position_locks: Vec::new(),
        emitters: emit_modes,
        renderers,
        const_radius,
        const_life,
        const_color: [cc[0], cc[1], cc[2]],
        const_alpha: cc[3],
        spawn_shape: SpawnShape::Point(0),
        pos_offset_min: [0.0; 3],
        pos_offset_max: [0.0; 3],
        pos_offset_local: false,
        pos_offset_cp: 0,
        pos_warp: None,
        place_on_ground: None,
        normal_align_cp: None,
        vel_min: [0.0; 3],
        vel_max: [0.0; 3],
        trail_vec_min: [0.0; 3],
        trail_vec_max: [0.0; 3],
        life_range: None,
        radius_range: None,
        creation_noise_radius: None,
        radius_scale_init: 1.0,
        snapshot_radius_cp: None,
        emit_norm_count,
        alpha_range: None,
        alpha_scale_init: 1.0,
        roll_range: (0.0, std::f32::consts::TAU),
        roll_speed_range: (0.0, 0.0),
        trail_len_range: (0.1, 0.1),
        trail_len_scale_init: 1.0,
        color_ranges: Vec::new(),
        // Populated only when an initializer or operator actually reads prismatic CP 15
        // (with CP 16 active), so non-gem particles keep their native colours.
        gem_tint: None,
        init_dist_ops: Vec::new(),
        init_remap_vec_ops: Vec::new(),
        init_count_ops: Vec::new(),
        decay: false,
        alpha_decay_min: None,
        distance_alpha: None,
        has_basic_movement: false,
        gravity: [0.0; 3],
        drag: 0.0,
        fade_in_end: 0.0,
        fade_out_start: 1.0,
        radius_interps: Vec::new(),
        clamp_radius: None,
        clamp_alpha: None,
        color_fade: None,
        color_gradient: None,
        vector_noises: Vec::new(),
        scalar_noises: Vec::new(),
        set_float_curves: Vec::new(),
        init_float_inputs: Vec::new(),
        ramp_scalars: Vec::new(),
        lerp_scalars: Vec::new(),
        spin_rate: 0.0,
        max_velocity: None,
        distance_cull: None,
        constrain_dist: None,
        twist_axis: None,
        local_accel: [0.0; 3],
        random_force: None,
        osc_radius: None,
        osc_alpha: None,
        osc_vec: None,
        preserve_order,
        rotate_around: None,
        attract_cp: None,
        rigid_attach_cp: None,
        rigid_lock_pos: false,
        set_to_cp_offset: [0.0; 3],
        set_to_cp_local: false,
        model_points,
        particles: Vec::new(),
        snap_cursor: 0,
        spawn_count: 0,
    };

    // Parse initializers (honoring Source 2 `m_nFirstMultipleOverride_BackwardCompat`
    // where earlier duplicate REPLACE initializers on the same field do not overwrite).
    let first_multi = kv
        .get("m_nFirstMultipleOverride_BackwardCompat")
        .and_then(Kv3::as_i32)
        .unwrap_or(0)
        .max(0) as usize;
    if let Some(inits) = kv.get("m_Initializers").and_then(Kv3::as_arr) {
        for (idx, init) in inits.iter().enumerate() {
            if init.get("m_bDisableOperator").and_then(Kv3::as_bool) == Some(true) {
                continue;
            }
            if eval_op_strength(init, cps) <= 0.01 {
                continue;
            }
            parse_initializer(init, idx < first_multi, cps, rig, item_key.as_deref(), &mut st);
        }
    }

    // Parse operators, force generators, and constraints.
    for list_key in ["m_Operators", "m_ForceGenerators", "m_Constraints"] {
        if let Some(ops) = kv.get(list_key).and_then(Kv3::as_arr) {
            for op in ops {
                if op.get("m_bDisableOperator").and_then(Kv3::as_bool) == Some(true) {
                    continue;
                }
                if eval_op_strength(op, cps) <= 0.01 {
                    continue;
                }
                // End-cap operators only run when a particle system is destroyed.
                if op
                    .get("m_nOpEndCapState")
                    .and_then(Kv3::as_str)
                    .is_some_and(|s| s.contains("ENDCAP_ON"))
                {
                    continue;
                }
                parse_operator(op, cps, &mut st);
            }
        }
    }

    // Continuous emitters without explicit decay would fill up and freeze forever;
    // give them decay so they stay animated and alive.
    let has_continuous = st.emitters.iter().any(|e| matches!(e, EmitMode::Continuous { .. }));
    if has_continuous && !st.decay {
        st.decay = true;
    }

    Some(st)
}


fn skin_snapshot(snap: &SnapshotData, rig: &ModelRig, item_key: Option<&str>, skinned: bool) -> (Vec<[f32;3]>,Vec<[f32;3]>) {
    let mut pts = Vec::with_capacity(snap.positions.len());
    let mut norms = Vec::new();
    let has_normals = snap.normals.len() == snap.positions.len();
    let bones = item_key
        .and_then(|k| rig.item_bones.get(k))
        .unwrap_or(&rig.hero_bones);
    let primary_skin = item_key.and_then(|k| rig.item_skin_mats.get(k));
    let lookup_skin_mat = |bname: &str| -> Option<Mat4> {
        if let Some(m) = primary_skin.and_then(|sm| lookup_bone(sm, bname)) {
            return Some(m);
        }
        if let Some(m) = lookup_bone(&rig.hero_skin_mats, bname) {
            return Some(m);
        }
        for sm in rig.item_skin_mats.values() {
            if let Some(m) = lookup_bone(sm, bname) {
                return Some(m);
            }
        }
        None
    };
    for (i, &p) in snap.positions.iter().enumerate() {
        if skinned {
            // 1. Standard Source 2 `skinning` stream (`bone_index_and_weight`):
            // `p` is in bind-pose Source 2 inches, so `s2_world_to_gltf(p)` matches glTF
            // bind-pose vertex space and deforms via `world * inverse_bind`.
            if let Some(influences) = snap.skinning.get(i).filter(|v| !v.is_empty()) {
                let p_bind = s2_world_to_gltf(p);
                let mut acc = [0.0f32; 3];
                let mut n_acc = [0.0f32; 3];
                let mut total_w = 0.0f32;
                let n_bind = has_normals.then(|| s2_world_to_gltf(snap.normals[i]));
                for (bname, w) in influences {
                    if let Some(sm) = lookup_skin_mat(bname) {
                        let tp = transform_point(&sm, p_bind);
                        acc[0] += tp[0] * *w;
                        acc[1] += tp[1] * *w;
                        acc[2] += tp[2] * *w;
                        if let Some(nb) = n_bind {
                            let tn = transform_dir(&sm, nb);
                            n_acc[0] += tn[0] * *w;
                            n_acc[1] += tn[1] * *w;
                            n_acc[2] += tn[2] * *w;
                        }
                        total_w += *w;
                    }
                }
                if total_w > 1e-5 {
                    pts.push([acc[0] / total_w, acc[1] / total_w, acc[2] / total_w]);
                    if has_normals {
                        norms.push(normalize(n_acc));
                    }
                    continue;
                }
            }
            // 2. Hitbox + hitbox_offset (bone-local offset).
            if let (Some(hb), Some(&off)) = (snap.hitboxes.get(i), snap.hitbox_offsets.get(i)) {
                if let Some(bm) = lookup_bone(bones, hb).or_else(|| lookup_bone(&rig.hero_bones, hb)) {
                    let loc = [off[0] * S2_SCALE, off[1] * S2_SCALE, off[2] * S2_SCALE];
                    pts.push(transform_point(&bm, loc));
                    if has_normals {
                        norms.push(normalize(transform_dir(&bm, snap.normals[i])));
                    }
                    continue;
                }
            }
            // 3. Legacy `bone_index` + `string_list`.
            if let Some(&bi) = snap.bone_indices.get(i) {
                if let Some(bname) = snap.bone_names.get(bi) {
                    if let Some(bm) = lookup_bone(bones, bname).or_else(|| lookup_bone(&rig.hero_bones, bname)) {
                        let loc = [p[0] * S2_SCALE, p[1] * S2_SCALE, p[2] * S2_SCALE];
                        pts.push(transform_point(&bm, loc));
                        if has_normals {
                            norms.push(normalize(transform_dir(&bm, snap.normals[i])));
                        }
                        continue;
                    }
                }
            }
            pts.push(s2_world_to_gltf(p));
            if has_normals {
                norms.push(normalize(s2_world_to_gltf(snap.normals[i])));
            }
        } else {
            pts.push([p[0] * S2_SCALE, p[1] * S2_SCALE, p[2] * S2_SCALE]);
            if has_normals {
                norms.push(normalize(snap.normals[i]));
            }
        }
    }
    (pts,norms)
}

fn parse_initializer(
    init: &Kv3,
    first_wins: bool,
    cps: &CpBank,
    rig: &ModelRig,
    item_key: Option<&str>,
    st: &mut EmitterState,
) {
    let mut rng = 12345u64;
    let class = init.get("_class").and_then(Kv3::as_str).unwrap_or("");
    match class {
        "C_INIT_InitFromCPSnapshot" | "C_INIT_InitSkinnedPositionFromCPSnapshot" => {
            let attr = init.get("m_nAttributeToRead").and_then(Kv3::as_i32).unwrap_or(0);
            let cp = init
                .get("m_nSnapshotControlPointNumber")
                .or_else(|| init.get("m_nControlPointNumber"))
                .and_then(Kv3::as_i32)
                .unwrap_or(6)
                .clamp(0, 63) as usize;
            if attr == 3 {
                let write_attr = init.get("m_nAttributeToWrite").and_then(Kv3::as_i32).unwrap_or(3);
                if write_attr == 3 && cps.snapshots.get(&cp).is_some_and(|s| !s.radii.is_empty()) {
                    let scale_mode = init
                        .get("m_nSetMethod")
                        .and_then(Kv3::as_str)
                        .is_some_and(|s| s.contains("SCALE"));
                    st.snapshot_radius_cp = Some((cp, scale_mode));
                }
                return;
            }
            if attr != 0 {
                return;
            }
            let local_cp = init.get("m_nLocalSpaceCP").and_then(Kv3::as_i32).unwrap_or(0).clamp(0, 63) as usize;
            let skinned = class == "C_INIT_InitSkinnedPositionFromCPSnapshot";
            // Source 2's skinned snapshot defaults factory (FUN_180173560,
            // deserialize FUN_180172e00) initializes m_bRandom at +0x1f0 to 0.
            // Rigid glow/rope snapshots must visit each authored point once.
            let random = init.get("m_bRandom").and_then(Kv3::as_bool).unwrap_or(false);
            if let Some(snap) = cps.snapshots.get(&cp) {
                let (pts,norms) = skin_snapshot(snap,rig,item_key,skinned);
                st.spawn_shape = SpawnShape::Snapshot {
                    binding: skinned.then(|| SnapshotBinding { source:snap.clone(),item_key:item_key.map(str::to_owned) }),
                    local_cp,
                    skinned,
                    random,
                    points: pts,
                    normals: norms,
                };
            }
        }
        "C_INIT_CreateWithinSphere" | "C_INIT_CreateWithinSphereTransform" => {
            let cp = transform_cp(init, "m_nControlPointNumber");
            let r_min = init
                .get("m_fRadiusMin")
                .map(|v| eval_float(v, cps, &mut rng, 0.0))
                .unwrap_or(0.0)
                * S2_SCALE;
            let r_max = init
                .get("m_fRadiusMax")
                .map(|v| eval_float(v, cps, &mut rng, 0.0))
                .unwrap_or(0.0)
                * S2_SCALE;
            let s_min = init
                .get("m_fSpeedMin")
                .map(|v| eval_float(v, cps, &mut rng, 0.0))
                .unwrap_or(0.0)
                * S2_SCALE;
            let s_max = init
                .get("m_fSpeedMax")
                .map(|v| eval_float(v, cps, &mut rng, 0.0))
                .unwrap_or(0.0)
                * S2_SCALE;
            let lmin_s2 = init
                .get("m_LocalCoordinateSystemSpeedMin")
                .and_then(Kv3::as_vec3)
                .unwrap_or([0.0; 3]);
            let lmax_s2 = init
                .get("m_LocalCoordinateSystemSpeedMax")
                .and_then(Kv3::as_vec3)
                .unwrap_or(lmin_s2);
            let local_vel_min = [lmin_s2[0] * S2_SCALE, lmin_s2[1] * S2_SCALE, lmin_s2[2] * S2_SCALE];
            let local_vel_max = [lmax_s2[0] * S2_SCALE, lmax_s2[1] * S2_SCALE, lmax_s2[2] * S2_SCALE];
            let dist_bias = init
                .get("m_vecDistanceBias")
                .and_then(Kv3::as_vec3)
                .unwrap_or([1.0, 1.0, 1.0]);
            st.spawn_shape = SpawnShape::Sphere {
                cp,
                r_min: r_min.min(r_max),
                r_max: r_max.max(r_min),
                speed_min: s_min,
                speed_max: s_max,
                local_vel_min,
                local_vel_max,
                dist_bias,
            };
        }
        "C_INIT_RingWave" => {
            let cp = transform_cp(init, "m_nControlPointNumber");
            let r_init = init
                .get("m_flInitialRadius")
                .map(|v| eval_float(v, cps, &mut rng, 10.0))
                .unwrap_or(10.0)
                * S2_SCALE;
            let thick = init
                .get("m_flThickness")
                .map(|v| eval_float(v, cps, &mut rng, 0.0))
                .unwrap_or(0.0)
                .abs()
                * S2_SCALE;
            let s_min = init
                .get("m_flInitialSpeedMin")
                .map(|v| eval_float(v, cps, &mut rng, 0.0))
                .unwrap_or(0.0)
                * S2_SCALE;
            let s_max = init
                .get("m_flInitialSpeedMax")
                .map(|v| eval_float(v, cps, &mut rng, 0.0))
                .unwrap_or(0.0)
                * S2_SCALE;
            let ppo = init
                .get("m_flParticlesPerOrbit")
                .map(|v| eval_float(v, cps, &mut rng, 16.0))
                .unwrap_or(16.0)
                .max(3.0);
            let even_dist = init.get("m_bEvenDistribution").and_then(Kv3::as_bool).unwrap_or(false);
            st.spawn_shape = SpawnShape::RingWave {
                cp,
                r_min: (r_init - thick * 0.5).max(0.0),
                r_max: (r_init + thick * 0.5).max(0.0),
                speed_min: s_min,
                speed_max: s_max,
                particles_per_orbit: ppo,
                even_dist,
            };
        }
        "C_INIT_CreateWithinBox" => {
            let cp = init.get("m_nControlPointNumber").and_then(Kv3::as_i32).unwrap_or(0).clamp(0, 63) as usize;
            let min = init.get("m_vecMin").and_then(Kv3::as_vec3).unwrap_or([-10.0; 3]);
            let max = init.get("m_vecMax").and_then(Kv3::as_vec3).unwrap_or([10.0; 3]);
            st.spawn_shape = SpawnShape::Box {
                cp,
                min: [min[0] * S2_SCALE, min[1] * S2_SCALE, min[2] * S2_SCALE],
                max: [max[0] * S2_SCALE, max[1] * S2_SCALE, max[2] * S2_SCALE],
            };
        }
        "C_INIT_CreateOnModel" | "C_INIT_CreateOnModelAtHeight" => {
            // If hitbox set names a body part like "hands" or "head", narrow sample points around those bones.
            let set = init
                .get("m_HitboxSetName")
                .and_then(Kv3::as_str)
                .unwrap_or("")
                .to_ascii_lowercase();
            if !set.is_empty() && set != "default" {
                let mut filtered = Vec::new();
                for (bname, mat) in &rig.hero_bones {
                    let hit = (set.contains("hand") && (bname.contains("wrist") || bname.contains("hand") || bname.contains("thumb") || bname.contains("weapon")))
                        || (set.contains("head") && (bname.contains("head") || bname.contains("neck")))
                        || (set.contains("feet") && (bname.contains("ankle") || bname.contains("toe") || bname.contains("foot") || bname.contains("leg3") || bname.contains("leg2")));
                    if hit {
                        filtered.push([mat[12], mat[13], mat[14]]);
                    }
                }
                if filtered.is_empty() && set.contains("feet") {
                    let min_y = rig.hero_bones.values().map(|m| m[13]).fold(f32::MAX, f32::min);
                    if min_y.is_finite() {
                        for mat in rig.hero_bones.values() {
                            if mat[13] <= min_y + 0.35 {
                                filtered.push([mat[12], mat[13], mat[14]]);
                            }
                        }
                    }
                }
                if !filtered.is_empty() {
                    st.model_points = filtered;
                }
            }
            st.spawn_shape = SpawnShape::ModelSurface;
        }
        "C_INIT_CreateFromParentParticles" => {
            st.create_from_parent = true;
            st.spawn_shape = SpawnShape::ParentParticles;
        }
        "C_INIT_CreateSequentialPath" | "C_INIT_CreateSequentialPathV2" => {
            let start_cp = init
                .get("m_PathParams")
                .and_then(|p| p.get("m_nStartControlPointNumber"))
                .and_then(Kv3::as_i32)
                .unwrap_or(0)
                .clamp(0, 63) as usize;
            let end_cp = init
                .get("m_PathParams")
                .and_then(|p| p.get("m_nEndControlPointNumber"))
                .and_then(Kv3::as_i32)
                .unwrap_or(1)
                .clamp(0, 63) as usize;
            let count = init
                .get("m_flNumToAssign")
                .map(|v| eval_float(v, cps, &mut rng, st.max_particles as f32).round() as usize)
                .unwrap_or(st.max_particles)
                .clamp(2, MAX_EMITTER_PARTICLES);
            st.spawn_shape = SpawnShape::SequentialPath {
                start_cp,
                end_cp,
                count,
            };
        }
        "C_INIT_PositionOffset" => {
            let min = init.get("m_OffsetMin").and_then(Kv3::as_vec3).unwrap_or([0.0; 3]);
            let max = init.get("m_OffsetMax").and_then(Kv3::as_vec3).unwrap_or(min);
            st.pos_offset_min = min;
            st.pos_offset_max = max;
            st.pos_offset_local = init.get("m_bLocalCoords").and_then(Kv3::as_bool).unwrap_or(false);
            st.pos_offset_cp = transform_cp(init, "m_nControlPointNumber");
        }
        "C_INIT_PositionWarp" => {
            let cp = init.get("m_nControlPointNumber").and_then(Kv3::as_i32).unwrap_or(0).clamp(0, 63) as usize;
            let wmin = init.get("m_vecWarpMin").and_then(Kv3::as_vec3).unwrap_or([1.0, 1.0, 1.0]);
            let wmax = init.get("m_vecWarpMax").and_then(Kv3::as_vec3).unwrap_or([1.0, 1.0, 1.0]);
            if wmin != [1.0, 1.0, 1.0] || wmax != [1.0, 1.0, 1.0] {
                st.pos_warp = Some((cp, wmin, wmax));
            }
        }
        "C_INIT_PositionPlaceOnGround" => {
            let offset_y = init.get("m_flOffset").and_then(Kv3::as_f32).unwrap_or(0.0) * S2_SCALE;
            let set_normal = init.get("m_bSetNormal").and_then(Kv3::as_bool).unwrap_or(false);
            st.place_on_ground = Some((offset_y, set_normal));
        }
        "C_INIT_NormalAlignToCP" => {
            st.normal_align_cp = Some(transform_cp(init, "m_nControlPointNumber"));
        }
        "C_INIT_InitialVelocityNoise" | "C_INIT_RandomVelocity" | "C_INIT_VelocityRandom" => {
            let min = init
                .get("m_vecOutputMin")
                .or_else(|| init.get("m_LocalCoordinateSystemSpeedMin"))
                .and_then(Kv3::as_vec3)
                .unwrap_or([0.0; 3]);
            let max = init
                .get("m_vecOutputMax")
                .or_else(|| init.get("m_LocalCoordinateSystemSpeedMax"))
                .and_then(Kv3::as_vec3)
                .unwrap_or(min);
            st.vel_min = s2_world_to_gltf(min);
            st.vel_max = s2_world_to_gltf(max);
            for k in 0..3 {
                if st.vel_min[k] > st.vel_max[k] {
                    std::mem::swap(&mut st.vel_min[k], &mut st.vel_max[k]);
                }
            }
        }
        "C_INIT_RandomColor" => {
            let cmin = init.get("m_ColorMin").and_then(Kv3::as_color);
            let cmax = init.get("m_ColorMax").and_then(Kv3::as_color);
            let a = cmin.unwrap_or([st.const_color[0], st.const_color[1], st.const_color[2], st.const_alpha]);
            let b = cmax.unwrap_or(a);
            // In Source 2, C_INIT_RandomColor writes RGB (field 6) only, never alpha (field 7).
            st.color_ranges.push(([a[0], a[1], a[2]], [b[0], b[1], b[2]]));
        }
        "C_INIT_CreationNoise" => {
            let field = init.get("m_nFieldOutput").and_then(Kv3::as_i32).unwrap_or(3);
            if field == 3 {
                let lo = init.get("m_flOutputMin").and_then(Kv3::as_f32).unwrap_or(8.0) * S2_SCALE;
                let hi = init.get("m_flOutputMax").and_then(Kv3::as_f32).unwrap_or(14.0) * S2_SCALE;
                let scale = init.get("m_flNoiseScale").and_then(Kv3::as_f32).unwrap_or(0.5).abs().max(1e-3);
                st.creation_noise_radius = Some((lo.min(hi), lo.max(hi), scale));
            }
        }
        "C_INIT_InitVec" => {
            let field = init.get("m_nOutputField").and_then(Kv3::as_i32).unwrap_or(6);
            if field == 6 {
                if let Some(value) = init.get("m_InputValue") {
                    let (lo,hi) = match value.get("m_nType").and_then(Kv3::as_str).unwrap_or("") {
                        "PVEC_TYPE_CP_VALUE" => {
                            let cp=value.get("m_nControlPoint").and_then(Kv3::as_i32).unwrap_or(0).clamp(0,63) as usize;
                            let scale=value.get("m_vCPValueScale").and_then(Kv3::as_vec3).unwrap_or([1.0;3]);
                            let rgb=std::array::from_fn(|i| cps.raw(cp)[i]*scale[i]);
                            (rgb,rgb)
                        }
                        "PVEC_TYPE_RANDOM_UNIFORM" | "PVEC_TYPE_RANDOM_UNIFORM_OFFSET" => {
                            let lo=value.get("m_vRandomMin").and_then(Kv3::as_vec3).unwrap_or([0.0;3]);
                            let hi=value.get("m_vRandomMax").and_then(Kv3::as_vec3).unwrap_or(lo);
                            (lo,hi)
                        }
                        _ => { let rgb=eval_vec3(value,[1.0;3]); (rgb,rgb) }
                    };
                    st.color_ranges.push((lo,hi));
                }
            } else if field == 2 {
                if let Some(val) = init.get("m_InputValue") {
                    let lo = val
                        .get("m_vRandomMin")
                        .or_else(|| val.get("m_vLiteralValue"))
                        .and_then(Kv3::as_vec3)
                        .unwrap_or([0.0; 3]);
                    let hi = val
                        .get("m_vRandomMax")
                        .and_then(Kv3::as_vec3)
                        .unwrap_or(lo);
                    st.trail_vec_min = s2_world_to_gltf(lo);
                    st.trail_vec_max = s2_world_to_gltf(hi);
                    for k in 0..3 {
                        if st.trail_vec_min[k] > st.trail_vec_max[k] {
                            std::mem::swap(&mut st.trail_vec_min[k], &mut st.trail_vec_max[k]);
                        }
                    }
                }
            }
        }
        "C_INIT_RandomLifeTime" => {
            let lo = init.get("m_fLifetimeMin").and_then(Kv3::as_f32).unwrap_or(st.const_life);
            let hi = init.get("m_fLifetimeMax").and_then(Kv3::as_f32).unwrap_or(lo);
            st.life_range = Some((lo.max(0.08), hi.max(lo).max(0.08)));
        }
        "C_INIT_RandomRadius" => {
            let lo = init.get("m_flRadiusMin").and_then(Kv3::as_f32).unwrap_or(10.0) * S2_SCALE;
            let hi = init.get("m_flRadiusMax").and_then(Kv3::as_f32).unwrap_or(lo / S2_SCALE) * S2_SCALE;
            st.radius_range = Some((lo.min(hi), lo.max(hi)));
        }
        "C_INIT_RandomAlpha" => {
            let lo = init.get("m_nAlphaMin").and_then(Kv3::as_f32).unwrap_or(255.0) / 255.0;
            let hi = init.get("m_nAlphaMax").and_then(Kv3::as_f32).unwrap_or(255.0) / 255.0;
            st.alpha_range = Some((lo.min(hi), lo.max(hi)));
        }
        "C_INIT_RandomRotation" => {
            let lo = init.get("m_flDegreesMin").and_then(Kv3::as_f32).unwrap_or(0.0).to_radians();
            let hi = init.get("m_flDegreesMax").and_then(Kv3::as_f32).unwrap_or(360.0).to_radians();
            st.roll_range = (lo.min(hi), lo.max(hi));
        }
        "C_INIT_RandomRotationSpeed" => {
            let lo = init.get("m_flDegreesMin").and_then(Kv3::as_f32).unwrap_or(-90.0).to_radians();
            let hi = init.get("m_flDegreesMax").and_then(Kv3::as_f32).unwrap_or(90.0).to_radians();
            st.roll_speed_range = (lo.min(hi), lo.max(hi));
        }
        "C_INIT_InitFloat" => {
            let field = init.get("m_nOutputField").and_then(Kv3::as_i32).unwrap_or(3);
            let scale_mode = init
                .get("m_nSetMethod")
                .and_then(Kv3::as_str)
                .is_some_and(|s| s.contains("SCALE"));
            let Some(val) = init.get("m_InputValue") else {
                return;
            };
            if matches!(val.get("m_nType").and_then(Kv3::as_str),
                Some("PF_TYPE_PARTICLE_NUMBER" | "PF_TYPE_PARTICLE_NUMBER_NORMALIZED" | "PF_TYPE_COLLECTION_AGE" | "PF_TYPE_PARTICLE_FLOAT")) {
                if !first_wins || !st.init_float_inputs.iter().any(|(f,_,_)| *f==field) {
                    st.init_float_inputs.push((field,scale_mode,val.clone()));
                }
                return;
            }
            let allow_sign_flip = matches!(field, 4 | 5);
            let (lo, hi) = float_range(val, cps, allow_sign_flip);
            match field {
                1 => {
                    if !scale_mode && (!first_wins || st.life_range.is_none()) {
                        st.life_range = Some((lo.max(0.08), hi.max(lo).max(0.08)));
                    }
                }
                3 => {
                    if scale_mode {
                        st.radius_scale_init *= 0.5 * (lo + hi);
                    } else if !first_wins || st.radius_range.is_none() {
                        st.radius_range = Some((lo * S2_SCALE, hi * S2_SCALE));
                    }
                }
                4 => {
                    if !scale_mode {
                        st.roll_range = (lo.to_radians(), hi.to_radians());
                    }
                }
                5 => {
                    if !scale_mode {
                        st.roll_speed_range = (lo.to_radians(), hi.to_radians());
                    }
                }
                7 => {
                    if scale_mode {
                        st.alpha_scale_init *= 0.5 * (lo + hi);
                    } else if !first_wins || st.alpha_range.is_none() {
                        st.alpha_range = Some((lo.clamp(0.0, 1.0), hi.clamp(0.0, 1.0)));
                    }
                }
                10 => {
                    if scale_mode {
                        st.trail_len_scale_init *= 0.5 * (lo + hi);
                    } else {
                        st.trail_len_range = (lo.clamp(0.01, 10.0), hi.max(lo).clamp(0.01, 10.0));
                    }
                }
                _ => {}
            }
        }
        "C_INIT_InheritFromParentParticles" => {
            let field = init.get("m_nFieldOutput").and_then(Kv3::as_i32).unwrap_or(0);
            if field == 7 {
                st.inherit_parent_alpha = true;
            }
        }
        "C_INIT_DistanceToCPInit" => {
            let cp = init.get("m_nStartCP").and_then(Kv3::as_i32).unwrap_or(0).clamp(0, 63) as usize;
            let field = init.get("m_nFieldOutput").and_then(Kv3::as_i32).unwrap_or(3);
            let in_min = init
                .get("m_flInputMin")
                .map(|v| eval_float(v, cps, &mut rng, 0.0))
                .unwrap_or(0.0)
                * S2_SCALE;
            let in_max = init
                .get("m_flInputMax")
                .map(|v| eval_float(v, cps, &mut rng, 128.0))
                .unwrap_or(128.0)
                * S2_SCALE;
            let out_min = init
                .get("m_flOutputMin")
                .map(|v| eval_float(v, cps, &mut rng, 0.0))
                .unwrap_or(0.0);
            let out_max = init
                .get("m_flOutputMax")
                .map(|v| eval_float(v, cps, &mut rng, 1.0))
                .unwrap_or(1.0);
            let scale_mode = init
                .get("m_nSetMethod")
                .and_then(Kv3::as_str)
                .is_some_and(|s| s.contains("SCALE"));
            st.init_dist_ops.push(InitDistOp {
                cp,
                in_min,
                in_max,
                out_min,
                out_max,
                field,
                scale_mode,
            });
        }
        "C_INIT_RemapScalarToVector" => {
            let field_in = init.get("m_nFieldInput").and_then(Kv3::as_i32).unwrap_or(18);
            let field_out = init.get("m_nFieldOutput").and_then(Kv3::as_i32).unwrap_or(6);
            let in_min = init.get("m_flInputMin").and_then(Kv3::as_f32).unwrap_or(0.0);
            let in_max = init.get("m_flInputMax").and_then(Kv3::as_f32).unwrap_or(1.0);
            let out_min = init.get("m_vecOutputMin").and_then(Kv3::as_vec3).unwrap_or([0.0; 3]);
            let out_max = init.get("m_vecOutputMax").and_then(Kv3::as_vec3).unwrap_or([1.0; 3]);
            let scale_mode = init
                .get("m_nSetMethod")
                .and_then(Kv3::as_str)
                .is_some_and(|s| s.contains("SCALE"));
            if field_out == 6 {
                st.init_remap_vec_ops.push(InitRemapVecOp {
                    field_in,
                    field_out,
                    in_min,
                    in_max,
                    out_min,
                    out_max,
                    scale_mode,
                });
            }
        }
        "C_INIT_RemapCPtoVector" => {
            let cp = init.get("m_nCPInput").and_then(Kv3::as_i32).unwrap_or(0).clamp(0, 63) as usize;
            let field_out = init.get("m_nFieldOutput").and_then(Kv3::as_i32).unwrap_or(6);
            if field_out == 6 {
                let raw = cps.raw(cp);
                // Prismatic gem CP 15 only applies when CP 16.x is enabled (1.0), matching Dota's
                // m_flOpStrength predicate so default white [255,255,255] does not wash out items.
                let gem_enabled = cp != 15 || (cps.raw(16)[0] > 0.5 && (raw[0] + raw[1] + raw[2]) > 0.5);
                if gem_enabled {
                    let in_min = init.get("m_vInputMin").and_then(Kv3::as_vec3).unwrap_or([0.0; 3]);
                    let in_max = init.get("m_vInputMax").and_then(Kv3::as_vec3).unwrap_or([1.0; 3]);
                    let out_min = init.get("m_vOutputMin").and_then(Kv3::as_vec3).unwrap_or([0.0; 3]);
                    let out_max = init.get("m_vOutputMax").and_then(Kv3::as_vec3).unwrap_or([1.0; 3]);
                    let mut col = [0.0f32; 3];
                    for k in 0..3 {
                        let t = if (in_max[k] - in_min[k]).abs() < 1e-6 {
                            if raw[k] >= in_min[k] { 1.0 } else { 0.0 }
                        } else {
                            ((raw[k] - in_min[k]) / (in_max[k] - in_min[k])).clamp(0.0, 1.0)
                        };
                        col[k] = (out_min[k] + (out_max[k] - out_min[k]) * t).clamp(0.0, 1.0);
                    }
                    if col[0] + col[1] + col[2] > 0.01 {
                        if cp == 15 {
                            st.gem_tint = Some(col);
                        } else {
                            st.color_ranges.push((col, col));
                        }
                    }
                }
            }
        }
        "C_INIT_RemapParticleCountToScalar" => {
            let field = init.get("m_nFieldOutput").and_then(Kv3::as_i32).unwrap_or(3);
            let in_min = init.get("m_nInputMin").and_then(Kv3::as_i32).unwrap_or(0).max(0) as usize;
            let in_max = init.get("m_nInputMax").and_then(Kv3::as_i32).unwrap_or(10).max(0) as usize;
            let out_min = init.get("m_flOutputMin").and_then(Kv3::as_f32).unwrap_or(0.0);
            let out_max = init.get("m_flOutputMax").and_then(Kv3::as_f32).unwrap_or(1.0);
            let scale_mode = init
                .get("m_nSetMethod")
                .and_then(Kv3::as_str)
                .is_some_and(|s| s.contains("SCALE"));
            if field == 3 || field == 7 {
                st.init_count_ops.push(InitCountOp {
                    field,
                    in_min,
                    in_max,
                    out_min,
                    out_max,
                    scale_mode,
                });
            }
        }
        _ => {}
    }
}

fn parse_operator(op: &Kv3, cps: &CpBank, st: &mut EmitterState) {
    let class = op.get("_class").and_then(Kv3::as_str).unwrap_or("");
    match class {
        "C_OP_SnapshotRigidSkinToBones" => {
            st.snapshot_follow=true;
            st.snapshot_follow_normals=op.get("m_bTransformNormals").and_then(Kv3::as_bool).unwrap_or(false);
        }
        "C_OP_PositionLock" => {
            let cp=transform_cp(op,"m_nControlPointNumber");
            let start=op.get("m_flStartTime_min").and_then(Kv3::as_f32).unwrap_or(1.0);
            let end=op.get("m_flEndTime_min").and_then(Kv3::as_f32).unwrap_or(1.0);
            let range=op.get("m_flRange").and_then(Kv3::as_f32).unwrap_or(0.0).max(0.0)*S2_SCALE;
            st.position_locks.push(PositionLock {
                cp, previous:None, rotation:op.get("m_bLockRot").and_then(Kv3::as_bool).unwrap_or(false),
                start,end,
                previous_scale:op.get("m_flPrevPosScale").and_then(Kv3::as_f32).unwrap_or(1.0),
                jump:op.get("m_flJumpThreshold").and_then(Kv3::as_f32).unwrap_or(512.0)*S2_SCALE,
                range,
            });
        }
        "C_OP_Decay" => {
            st.decay = true;
        }
        "C_OP_AlphaDecay" => {
            let min_a = op.get("m_flMinAlpha").and_then(Kv3::as_f32).unwrap_or(0.01);
            st.alpha_decay_min = Some(min_a.clamp(0.005, 0.5));
        }
        "C_OP_DistanceToCP" | "C_OP_DistanceToTransform" => {
            let field = op.get("m_nFieldOutput").and_then(Kv3::as_i32).unwrap_or(3);
            if field == 7 || field == 16 {
                let cp = transform_cp(op, "m_nStartCP");
                let mut rng = 1u64;
                let in_min = op
                    .get("m_flInputMin")
                    .map(|v| eval_float(v, cps, &mut rng, 0.0))
                    .unwrap_or(0.0)
                    * S2_SCALE;
                let in_max = op
                    .get("m_flInputMax")
                    .map(|v| eval_float(v, cps, &mut rng, 128.0))
                    .unwrap_or(128.0)
                    * S2_SCALE;
                let out_min = op
                    .get("m_flOutputMin")
                    .map(|v| eval_float(v, cps, &mut rng, 0.0))
                    .unwrap_or(0.0);
                let out_max = op
                    .get("m_flOutputMax")
                    .map(|v| eval_float(v, cps, &mut rng, 1.0))
                    .unwrap_or(1.0);
                let scale = op
                    .get("m_nSetMethod")
                    .and_then(Kv3::as_str)
                    .is_some_and(|s| s.contains("SCALE"));
                st.distance_alpha = Some((cp, in_min, in_max, out_min, out_max, scale));
            }
        }
        "C_OP_BasicMovement" => {
            st.has_basic_movement = true;
            if let Some(g) = op.get("m_Gravity").and_then(Kv3::as_vec3) {
                let gv = s2_world_to_gltf(g);
                st.gravity[0] += gv[0];
                st.gravity[1] += gv[1];
                st.gravity[2] += gv[2];
            }
            if let Some(d) = op.get("m_fDrag").and_then(Kv3::as_f32) {
                st.drag = st.drag.max(d.clamp(0.0, 0.999));
            }
        }
        "C_OP_FadeInSimple" | "C_OP_FadeIn" => {
            let t = op
                .get("m_flFadeInTime")
                .or_else(|| op.get("m_flFadeInTimeMax"))
                .and_then(Kv3::as_f32)
                .unwrap_or(0.25)
                .clamp(0.01, 1.0);
            st.fade_in_end = st.fade_in_end.max(t);
        }
        "C_OP_FadeOutSimple" | "C_OP_FadeOut" => {
            let t = op
                .get("m_flFadeOutTime")
                .or_else(|| op.get("m_flFadeOutTimeMin"))
                .and_then(Kv3::as_f32)
                .unwrap_or(0.25)
                .clamp(0.05, 0.95);
            // In Source 2: FadeOutSimple uses `m_flFadeOutTime` as fraction from end (default 0.25 -> starts at 0.75);
            // FadeOut uses `m_flFadeOutTimeMin` as fraction from end.
            let start = if class == "C_OP_FadeOut" && t > 0.5 { t } else { (1.0 - t).clamp(0.05, 0.95) };
            st.fade_out_start = st.fade_out_start.min(start);
        }
        "C_OP_FadeAndKill" => {
            st.decay = true;
            let fi = op.get("m_flEndFadeInTime").and_then(Kv3::as_f32).unwrap_or(0.5).clamp(0.0, 1.0);
            let fo = op.get("m_flStartFadeOutTime").and_then(Kv3::as_f32).unwrap_or(0.5).clamp(0.0, 1.0);
            st.fade_in_end = st.fade_in_end.max(fi);
            st.fade_out_start = st.fade_out_start.min(fo);
        }
        "C_OP_InterpolateRadius" => {
            let start_t = op.get("m_flStartTime").and_then(Kv3::as_f32).unwrap_or(0.0).clamp(0.0, 1.0);
            let end_t = op.get("m_flEndTime").and_then(Kv3::as_f32).unwrap_or(1.0).clamp(start_t + 1e-4, 1.0);
            let start_s = op.get("m_flStartScale").and_then(Kv3::as_f32).unwrap_or(1.0).clamp(0.0, 32.0);
            let end_s = op.get("m_flEndScale").and_then(Kv3::as_f32).unwrap_or(1.0).clamp(0.0, 32.0);
            let bias = op.get("m_flBias").and_then(Kv3::as_f32).unwrap_or(0.5).clamp(0.005, 0.995);
            let ease_in_out = op.get("m_bEaseInAndOut").and_then(Kv3::as_bool).unwrap_or(false);
            st.radius_interps.push(RadiusInterp {
                start_t,
                end_t,
                start_s,
                end_s,
                bias,
                ease_in_out,
            });
        }
        "C_OP_ClampScalar" => {
            let field = op.get("m_nFieldOutput").and_then(Kv3::as_i32).unwrap_or(3);
            let mut rng = 7u64;
            let lo = op.get("m_flOutputMin").map(|v| eval_float(v, cps, &mut rng, 0.0)).unwrap_or(0.0);
            let hi = op.get("m_flOutputMax").map(|v| eval_float(v, cps, &mut rng, 1.0)).unwrap_or(1.0);
            if field == 3 {
                st.clamp_radius = Some((lo.min(hi) * S2_SCALE, lo.max(hi) * S2_SCALE));
            } else if field == 7 {
                // Keep negative lower bounds (e.g. `[-5.0, 0.85]` on AM God Eater electric flicker)
                // so `C_OP_OscillateScalar` spends most of its cycle below 0 before visible clamping.
                st.clamp_alpha = Some((lo.min(hi).clamp(-20.0, 1.0), lo.max(hi).clamp(-20.0, 2.0)));
            }
        }
        "C_OP_Noise" => {
            let field = op.get("m_nFieldOutput").and_then(Kv3::as_i32).unwrap_or(3);
            if matches!(field, 3 | 4 | 7 | 16) {
                let mut rng = 9u64;
                let lo = op.get("m_flOutputMin").map(|v| eval_float(v, cps, &mut rng, 0.0)).unwrap_or(0.0);
                let hi = op.get("m_flOutputMax").map(|v| eval_float(v, cps, &mut rng, 1.0)).unwrap_or(1.0);
                let scale = op.get("m_fl4NoiseScale").and_then(Kv3::as_f32).unwrap_or(0.1).abs().max(1e-4);
                let additive = op.get("m_bAdditive").and_then(Kv3::as_bool).unwrap_or(false);
                let (out_min, out_max) = match field {
                    3 => (lo * S2_SCALE, hi * S2_SCALE),
                    4 => (lo.to_radians(), hi.to_radians()),
                    _ => (lo, hi),
                };
                st.scalar_noises.push(ScalarNoiseOp {
                    field,
                    out_min,
                    out_max,
                    scale,
                    additive,
                });
            }
        }
        "C_OP_SetFloat" => {
            let field = op.get("m_nOutputField").and_then(Kv3::as_i32).unwrap_or(3);
            if matches!(field, 3 | 4 | 7 | 16) {
                if let Some(iv) = op.get("m_InputValue") {
                    let kind = iv.get("m_nType").and_then(Kv3::as_str).unwrap_or("");
                    let map = iv.get("m_nMapType").and_then(Kv3::as_str).unwrap_or("");
                    let scale_mode = op
                        .get("m_nSetMethod")
                        .and_then(Kv3::as_str)
                        .is_some_and(|s| s.contains("SCALE"));
                    if matches!(kind, "PF_TYPE_PARTICLE_AGE_NORMALIZED" | "PF_TYPE_PARTICLE_AGE" | "PF_TYPE_PARTICLE_SPEED") {
                        let input = match kind { "PF_TYPE_PARTICLE_AGE" => ScalarCurveInput::Age, "PF_TYPE_PARTICLE_SPEED" => ScalarCurveInput::Speed, _ => ScalarCurveInput::NormalizedAge };
                        if map == "PF_MAP_TYPE_CURVE" {
                            if let Some(spline) = iv
                                .get("m_Curve")
                                .and_then(|c| c.get("m_spline"))
                                .and_then(Kv3::as_arr)
                            {
                                let mut knots: Vec<ScalarCurveKey> = spline
                                    .iter()
                                    .filter_map(|k| Some(ScalarCurveKey {
                                        x:k.get("x")?.as_f32()?, y:k.get("y")?.as_f32()?,
                                        incoming:k.get("m_flSlopeIncoming").and_then(Kv3::as_f32),
                                        outgoing:k.get("m_flSlopeOutgoing").and_then(Kv3::as_f32),
                                    }))
                                    .filter(|k| k.x.is_finite() && k.y.is_finite())
                                    .collect();
                                if !knots.is_empty() {
                                    knots.sort_by(|a, b| a.x.total_cmp(&b.x));
                                    st.set_float_curves.push(SetFloatCurveOp {
                                        field,
                                        knots,
                                        scale_mode,
                                        input,
                                    });
                                }
                            }
                        } else if map.contains("REMAP") {
                            let i0 = iv.get("m_flInput0").and_then(Kv3::as_f32).unwrap_or(0.0);
                            let i1 = iv.get("m_flInput1").and_then(Kv3::as_f32).unwrap_or(1.0);
                            let o0 = iv.get("m_flOutput0").and_then(Kv3::as_f32).unwrap_or(0.0);
                            let o1 = iv.get("m_flOutput1").and_then(Kv3::as_f32).unwrap_or(1.0);
                            let mut knots = vec![ScalarCurveKey{x:i0,y:o0,incoming:None,outgoing:None},ScalarCurveKey{x:i1,y:o1,incoming:None,outgoing:None}];
                            knots.sort_by(|a, b| a.x.total_cmp(&b.x));
                            st.set_float_curves.push(SetFloatCurveOp {
                                field,
                                knots,
                                scale_mode,
                                input,
                            });
                        }
                    } else if kind == "PF_TYPE_PARTICLE_NOISE" {
                        let lo = iv.get("m_flNoiseOutputMin").and_then(Kv3::as_f32).unwrap_or(0.0);
                        let hi = iv.get("m_flNoiseOutputMax").and_then(Kv3::as_f32).unwrap_or(1.0);
                        let scale = iv.get("m_flNoiseScale").and_then(Kv3::as_f32).unwrap_or(0.1).abs().max(1e-4);
                        let (out_min, out_max) = match field {
                            3 => (lo * S2_SCALE, hi * S2_SCALE),
                            4 => (lo.to_radians(), hi.to_radians()),
                            _ => (lo, hi),
                        };
                        st.scalar_noises.push(ScalarNoiseOp {
                            field,
                            out_min,
                            out_max,
                            scale,
                            additive: false,
                        });
                    }
                }
            }
        }
        "C_OP_RampScalarLinearSimple" | "C_OP_RampScalarLinear" | "C_OP_RampScalarSpline" => {
            let field = op.get("m_nField").and_then(Kv3::as_i32).unwrap_or(3);
            if matches!(field, 3 | 4 | 5 | 7 | 16) {
                let (rmin, rmax) = if class == "C_OP_RampScalarLinearSimple" {
                    let r = op.get("m_Rate").and_then(Kv3::as_f32).unwrap_or(0.0);
                    (r, r)
                } else {
                    let a = op.get("m_RateMin").and_then(Kv3::as_f32).unwrap_or(0.0);
                    let b = op.get("m_RateMax").and_then(Kv3::as_f32).unwrap_or(a);
                    (a.min(b), a.max(b))
                };
                if rmin.abs() > 1e-5 || rmax.abs() > 1e-5 {
                    let start_t = op
                        .get("m_flStartTime")
                        .or_else(|| op.get("m_flStartTime_min"))
                        .and_then(Kv3::as_f32)
                        .unwrap_or(0.0)
                        .max(0.0);
                    let end_t = op
                        .get("m_flEndTime")
                        .or_else(|| op.get("m_flEndTime_max"))
                        .and_then(Kv3::as_f32)
                        .unwrap_or(1.0)
                        .max(start_t);
                    let proportional = op
                        .get("m_bProportionalOp")
                        .and_then(Kv3::as_bool)
                        .unwrap_or(true);
                    let (rate_min, rate_max) = match field {
                        3 => (rmin * S2_SCALE, rmax * S2_SCALE),
                        4 | 5 => (rmin.to_radians(), rmax.to_radians()),
                        _ => (rmin, rmax),
                    };
                    st.ramp_scalars.push(RampScalarOp {
                        field,
                        rate_min,
                        rate_max,
                        start_t,
                        end_t,
                        proportional,
                    });
                }
            }
        }
        "C_OP_LerpScalar" => {
            let field = op.get("m_nFieldOutput").and_then(Kv3::as_i32).unwrap_or(3);
            if matches!(field, 3 | 4 | 7 | 16) {
                let mut rng = 5u64;
                let raw_out = op
                    .get("m_flOutput")
                    .map(|v| eval_float(v, cps, &mut rng, 1.0))
                    .unwrap_or(1.0);
                let output = match field {
                    3 => raw_out * S2_SCALE,
                    4 => raw_out.to_radians(),
                    _ => raw_out,
                };
                let start_t = op.get("m_flStartTime").and_then(Kv3::as_f32).unwrap_or(0.0).clamp(0.0, 1.0);
                let end_t = op.get("m_flEndTime").and_then(Kv3::as_f32).unwrap_or(1.0).clamp(start_t + 1e-4, 1.0);
                st.lerp_scalars.push(LerpScalarOp {
                    field,
                    output,
                    start_t,
                    end_t,
                });
            }
        }
        "C_OP_Spin" => {
            let deg = op.get("m_nSpinRateDegrees").and_then(Kv3::as_f32).unwrap_or(0.0);
            st.spin_rate += deg.to_radians();
        }
        "C_OP_MaxVelocity" => {
            let max_v = op.get("m_flMaxVelocity").and_then(Kv3::as_f32).unwrap_or(0.0) * S2_SCALE;
            if max_v > 1e-4 {
                st.max_velocity = Some(st.max_velocity.map_or(max_v, |cur| cur.min(max_v)));
            }
        }
        "C_OP_DistanceCull" => {
            let cp = op.get("m_nControlPoint").and_then(Kv3::as_i32).unwrap_or(0).clamp(0, 63) as usize;
            let dist = op.get("m_flDistance").and_then(Kv3::as_f32).unwrap_or(0.0) * S2_SCALE;
            let inside = op.get("m_bCullInside").and_then(Kv3::as_bool).unwrap_or(false);
            if dist > 1e-4 {
                st.distance_cull = Some((cp, dist, inside));
            }
        }
        "C_OP_ConstrainDistance" => {
            let cp = op.get("m_nControlPointNumber").and_then(Kv3::as_i32).unwrap_or(0).clamp(0, 63) as usize;
            let dmin = op.get("m_fMinDistance").and_then(Kv3::as_f32).unwrap_or(0.0).max(0.0) * S2_SCALE;
            let dmax = op.get("m_fMaxDistance").and_then(Kv3::as_f32).unwrap_or(100.0).max(dmin / S2_SCALE) * S2_SCALE;
            st.constrain_dist = Some((cp, dmin, dmax));
        }
        "C_OP_TwistAroundAxis" => {
            let cp = op.get("m_nControlPointNumber").and_then(Kv3::as_i32).unwrap_or(0).clamp(0, 63) as usize;
            let axis = op
                .get("m_TwistAxis")
                .and_then(Kv3::as_vec3)
                .map(s2_world_to_gltf)
                .map(normalize)
                .unwrap_or([0.0, 1.0, 0.0]);
            let force = op.get("m_fForceAmount").and_then(Kv3::as_f32).unwrap_or(0.0) * S2_SCALE;
            if force.abs() > 1e-4 {
                st.twist_axis = Some((cp, axis, force.clamp(-40.0, 40.0)));
            }
        }
        "C_OP_LocalAccelerationForce" => {
            let cp = op.get("m_nCP").and_then(Kv3::as_i32).unwrap_or(0).clamp(0, 63) as usize;
            let accel = op.get("m_vecAccel").and_then(Kv3::as_vec3).unwrap_or([0.0; 3]);
            let w = transform_dir(&cps.mat(cp), [accel[0] * S2_SCALE, accel[1] * S2_SCALE, accel[2] * S2_SCALE]);
            st.local_accel[0] += w[0];
            st.local_accel[1] += w[1];
            st.local_accel[2] += w[2];
        }
        "C_OP_RandomForce" => {
            let fmin = op.get("m_MinForce").and_then(Kv3::as_vec3).map(s2_world_to_gltf).unwrap_or([0.0; 3]);
            let fmax = op.get("m_MaxForce").and_then(Kv3::as_vec3).map(s2_world_to_gltf).unwrap_or(fmin);
            st.random_force = Some((fmin, fmax));
        }
        "C_OP_SetVec" => {
            let field = op.get("m_nOutputField").and_then(Kv3::as_i32).unwrap_or(6);
            if field == 6 {
                if let Some(iv) = op.get("m_InputValue") {
                    let kind = iv.get("m_nType").and_then(Kv3::as_str).unwrap_or("");
                    if kind == "PVEC_TYPE_FLOAT_INTERP_GRADIENT" {
                        if let Some(stops_arr) = iv
                            .get("m_Gradient")
                            .and_then(|g| g.get("m_Stops"))
                            .and_then(Kv3::as_arr)
                        {
                            let mut stops: Vec<(f32, [f32; 3])> = stops_arr
                                .iter()
                                .filter_map(|s| {
                                    let pos = s.get("m_flPosition")?.as_f32()?;
                                    let c = s.get("m_Color")?.as_color()?;
                                    Some((pos, [c[0], c[1], c[2]]))
                                })
                                .collect();
                            if !stops.is_empty() {
                                stops.sort_by(|a, b| a.0.total_cmp(&b.0));
                                let use_age_norm = iv
                                    .get("m_FloatInterp")
                                    .and_then(|f| f.get("m_nType"))
                                    .and_then(Kv3::as_str)
                                    == Some("PF_TYPE_PARTICLE_AGE_NORMALIZED");
                                st.color_gradient = Some(ColorGradientOp { stops, use_age_norm });
                            }
                        }
                    } else if kind == "PVEC_TYPE_LITERAL_COLOR" {
                        if let Some(c) = iv.get("m_LiteralColor").and_then(Kv3::as_color) {
                            let rgb = [c[0], c[1], c[2]];
                            st.color_ranges.push((rgb, rgb));
                        }
                    }
                }
            }
        }
        "C_OP_ColorInterpolate" | "C_OP_ColorInterpolateRandom" => {
            let c = op
                .get("m_ColorFade")
                .or_else(|| op.get("m_ColorFadeMin"))
                .and_then(Kv3::as_color);
            if let Some(c) = c {
                let st_t = op.get("m_flFadeStartTime").and_then(Kv3::as_f32).unwrap_or(0.0).clamp(0.0, 1.0);
                let en_t = op.get("m_flFadeEndTime").and_then(Kv3::as_f32).unwrap_or(1.0).clamp(0.0, 1.0);
                st.color_fade = Some(([c[0], c[1], c[2]], st_t, en_t));
            }
        }
        "C_OP_VectorNoise" => {
            // Exact Source 2 `C_OP_VectorNoise` (`0x18019b970`): ONLY perturb position when
            // `m_nFieldOutput == 0` (XYZ); ignore normal (21), color (6), etc.
            let field = op.get("m_nFieldOutput").and_then(Kv3::as_i32).unwrap_or(0);
            if field == 0 {
                let vmin = op.get("m_vecOutputMin").and_then(Kv3::as_vec3).unwrap_or([0.0; 3]);
                let vmax = op.get("m_vecOutputMax").and_then(Kv3::as_vec3).unwrap_or([0.0; 3]);
                let mut g_min = s2_world_to_gltf(vmin);
                let mut g_max = s2_world_to_gltf(vmax);
                for k in 0..3 {
                    if g_min[k] > g_max[k] {
                        std::mem::swap(&mut g_min[k], &mut g_max[k]);
                    }
                }
                let scale = op.get("m_fl4NoiseScale").and_then(Kv3::as_f32).unwrap_or(0.05).abs().max(1e-4);
                let additive = op.get("m_bAdditive").and_then(Kv3::as_bool).unwrap_or(false);
                if additive {
                    st.vector_noises.push(VectorNoiseOp {
                        min: g_min,
                        max: g_max,
                        scale,
                        additive,
                    });
                }
            }
        }
        "C_OP_CurlNoiseForce" => {
            let amp = op
                .get("m_vecNoiseStrength")
                .or_else(|| op.get("m_vecOutputMax"))
                .and_then(Kv3::as_vec3)
                .map(s2_world_to_gltf)
                .unwrap_or([0.12, 0.12, 0.12]);
            let mag = [amp[0].abs().min(0.5), amp[1].abs().min(0.5), amp[2].abs().min(0.5)];
            let scale = op.get("m_fl4NoiseScale").and_then(Kv3::as_f32).unwrap_or(0.05).abs().max(1e-4);
            st.vector_noises.push(VectorNoiseOp {
                min: [-mag[0], -mag[1], -mag[2]],
                max: mag,
                scale,
                additive: true,
            });
        }
        "C_OP_OscillateScalar" => {
            // In Source 2 `C_OP_OscillateScalar`, `m_nField` defaults to 7 (PARTICLE_ATTRIBUTE_ALPHA).
            let field = op.get("m_nField").and_then(Kv3::as_i32).unwrap_or(7);
            let rate_min = op.get("m_RateMin").and_then(Kv3::as_f32).unwrap_or(0.0);
            let rate_max = op.get("m_RateMax").and_then(Kv3::as_f32).unwrap_or(rate_min);
            let freq_min = op.get("m_FrequencyMin").and_then(Kv3::as_f32).unwrap_or(1.0).abs().max(0.1);
            let freq_max = op.get("m_FrequencyMax").and_then(Kv3::as_f32).unwrap_or(freq_min).abs().max(0.1);
            if field == 3 {
                let rate = rate_min.abs().max(rate_max.abs());
                let freq = freq_min.max(freq_max).clamp(0.5, 8.0);
                let amp = (rate * S2_SCALE).min(0.25);
                st.osc_radius = Some((amp, freq));
            } else if field == 7 || field == 16 {
                let osc_mult = op.get("m_flOscMult").and_then(Kv3::as_f32).unwrap_or(2.0);
                let osc_add = op.get("m_flOscAdd").and_then(Kv3::as_f32).unwrap_or(0.5);
                st.osc_alpha = Some(OscScalarOp {
                    rate_min: rate_min.min(rate_max),
                    rate_max: rate_min.max(rate_max),
                    freq_min: freq_min.min(freq_max),
                    freq_max: freq_min.max(freq_max),
                    osc_mult,
                    osc_add,
                });
            }
        }
        "C_OP_MovementRotateParticleAroundAxis" => {
            let cp = op.get("m_nCP").and_then(Kv3::as_i32).unwrap_or(0).clamp(0, 63) as usize;
            let axis = op
                .get("m_vecRotAxis")
                .and_then(Kv3::as_vec3)
                .map(s2_world_to_gltf)
                .map(normalize)
                .unwrap_or([0.0, 1.0, 0.0]);
            let mut rng = 7u64;
            let rate = op
                .get("m_flRotRate")
                .map(|v| eval_float(v, cps, &mut rng, 90.0))
                .unwrap_or(90.0)
                .to_radians();
            st.rotate_around = Some((cp, axis, rate));
        }
        "C_OP_AttractToControlPoint" => {
            let cp = op.get("m_nControlPointNumber").and_then(Kv3::as_i32).unwrap_or(0).clamp(0, 63) as usize;
            let mut rng = 7u64;
            let force = op
                .get("m_fForceAmount")
                .map(|v| eval_float(v, cps, &mut rng, 80.0))
                .unwrap_or(80.0)
                * S2_SCALE;
            let falloff = op.get("m_fFalloffPower").and_then(Kv3::as_f32).unwrap_or(0.0).clamp(0.0, 4.0);
            st.attract_cp = Some((cp, force.clamp(-60.0, 60.0), falloff));
        }
        "C_OP_OscillateVector" => {
            let amp = op
                .get("m_RateMax")
                .and_then(Kv3::as_vec3)
                .map(|v| [v[1].abs() * S2_SCALE, v[2].abs() * S2_SCALE, v[0].abs() * S2_SCALE])
                .unwrap_or([0.08, 0.04, 0.08]);
            let freq = op
                .get("m_FrequencyMax")
                .and_then(Kv3::as_vec3)
                .map(|v| v[0].abs().max(v[1].abs()).max(v[2].abs()))
                .unwrap_or(2.0)
                .clamp(0.5, 6.0);
            st.osc_vec = Some(([amp[0].min(0.25), amp[1].min(0.25), amp[2].min(0.25)], freq));
        }
        "C_OP_MovementRigidAttachToCP" | "C_OP_SetToCP" => {
            let cp = op.get("m_nControlPointNumber").and_then(Kv3::as_i32).unwrap_or(0).clamp(0, 63) as usize;
            st.rigid_attach_cp = Some(cp);
            st.rigid_lock_pos = true;
            if class == "C_OP_SetToCP" {
                if let Some(off) = op.get("m_vecOffset").and_then(Kv3::as_vec3) {
                    st.set_to_cp_offset = off;
                    st.set_to_cp_local = op.get("m_bOffsetLocal").and_then(Kv3::as_bool).unwrap_or(false);
                }
            }
        }
        "C_OP_RemapCPtoVector" => {
            if op.get("m_nCPInput").and_then(Kv3::as_i32) == Some(15) && op.get("m_nFieldOutput").and_then(Kv3::as_i32) == Some(6) {
                let raw = cps.raw(15);
                if cps.raw(16)[0] > 0.5 && raw[0] + raw[1] + raw[2] > 1.0 {
                    st.gem_tint = Some([raw[0] / 255.0, raw[1] / 255.0, raw[2] / 255.0]);
                }
            }
        }
        _ => {}
    }
}

impl EmitterState {
    fn step(
        &mut self,
        dt: f32,
        time: f32,
        parent_pts: &[([f32; 3], f32)],
        budget: usize,
        rng: &mut u64,
    ) {
        self.elapsed += dt;
        self.last_dt = dt.max(1e-4);
        if self.elapsed < self.start_delay {
            return;
        }
        let lock_deltas: Vec<_> = self.position_locks.iter_mut().map(|lock| {
            let current=self.cps.mat(lock.cp);
            let previous=lock.previous.replace(current).unwrap_or(current);
            let cp_pos=[current[12],current[13],current[14]];
            let translation=sub(cp_pos,[previous[12],previous[13],previous[14]]);
            (mul(&current,&inverse_attachment(previous)),translation,cp_pos,lock.rotation,lock.start,lock.end,lock.previous_scale,
                lock.jump>0.0 && len3(translation)>lock.jump,lock.range)
        }).collect();

        // 1. Emit new particles.
        let mut to_spawn = 0usize;
        for em in &mut self.emitters {
            match em {
                EmitMode::Continuous { rate, start, duration, acc } => {
                    let age=self.elapsed-self.start_delay;
                    let end=if *duration>0.0 { *start+*duration } else { f32::INFINITY };
                    let active_dt=(age.min(end)-(age-dt).max(*start)).max(0.0);
                    if active_dt>0.0 {
                        *acc += *rate * active_dt;
                        let n = acc.floor() as usize;
                        *acc -= n as f32;
                        to_spawn += n;
                    }
                }
                EmitMode::Instantaneous { count, start, emitted } => {
                    if !*emitted && self.elapsed-self.start_delay>=*start {
                        *emitted = true;
                        to_spawn += *count;
                    }
                }
                EmitMode::Maintain { target, start } => {
                    if self.elapsed-self.start_delay>=*start { to_spawn += target.saturating_sub(self.particles.len()); }
                }
            }
        }
        let room = self.max_particles.saturating_sub(self.particles.len()).min(budget);
        for _ in 0..to_spawn.min(room) {
            if let Some(p) = self.spawn_one(parent_pts, rng) {
                self.particles.push(p);
            }
        }

        // 2. Integrate & update particles.
        // Exact Source 2 `C_OP_BasicMovement` 30 Hz Verlet drag (`decompile_2701.c` L133-147):
        //   drag_factor = exp((ln(1 - drag) / (1/30)) * dt) = (1 - drag)^(30 * dt)
        let drag_factor = (1.0 - self.drag.clamp(0.0, 0.999_999)).powf(30.0 * dt);
        let mut i = 0;
        while i < self.particles.len() {
            let p = &mut self.particles[i];
            p.age += dt;
            if self.decay && p.age >= p.lifetime {
                if self.preserve_order {
                    self.particles.remove(i);
                } else {
                    self.particles.swap_remove(i);
                }
                continue;
            }
            let frac = (p.age / p.lifetime).clamp(0.0, 1.0);
            p.prev_pos = p.pos;
            for &(delta,translation,cp_pos,rotation,start,end,previous_scale,jump,range) in &lock_deltas {
                if range > 0.0 && !jump && len3(sub(p.pos, cp_pos)) > range {
                    continue;
                }
                let weight=if jump || start>=1.0 { 1.0 } else { 1.0-((frac-start)/(end-start).max(0.00001)).clamp(0.0,1.0) };
                let moved=if rotation { sub(transform_point(&delta,p.pos),p.pos) } else { translation };
                for k in 0..3 { p.pos[k]+=moved[k]*weight; p.prev_pos[k]+=moved[k]*weight*previous_scale; }
            }

            if self.rigid_lock_pos {
                if let Some(cp) = self.rigid_attach_cp {
                    let mat = self.cps.mat(cp);
                    let mut pos = transform_point(&mat, p.local_offset);
                    if self.set_to_cp_offset != [0.0; 3] {
                        let off = if self.set_to_cp_local {
                            transform_dir(
                                &mat,
                                [
                                    self.set_to_cp_offset[0] * S2_SCALE,
                                    self.set_to_cp_offset[1] * S2_SCALE,
                                    self.set_to_cp_offset[2] * S2_SCALE,
                                ],
                            )
                        } else {
                            s2_world_to_gltf(self.set_to_cp_offset)
                        };
                        pos[0] += off[0];
                        pos[1] += off[1];
                        pos[2] += off[2];
                    }
                    p.pos = pos;
                }
            } else {
                if self.has_basic_movement {
                    p.vel[0] = (p.vel[0] + (self.gravity[0] + self.local_accel[0]) * dt) * drag_factor;
                    p.vel[1] = (p.vel[1] + (self.gravity[1] + self.local_accel[1]) * dt) * drag_factor;
                    p.vel[2] = (p.vel[2] + (self.gravity[2] + self.local_accel[2]) * dt) * drag_factor;

                    if let Some((fmin, fmax)) = self.random_force {
                        p.vel[0] += rand_range(rng, fmin[0], fmax[0]) * dt;
                        p.vel[1] += rand_range(rng, fmin[1], fmax[1]) * dt;
                        p.vel[2] += rand_range(rng, fmin[2], fmax[2]) * dt;
                    }

                    if let Some((cp, axis, force)) = self.twist_axis {
                        let rel = sub(p.pos, self.cps.pos(cp));
                        let tang = cross(axis, rel);
                        let tlen = len3(tang);
                        if tlen > 1e-4 {
                            let f = force * dt / tlen;
                            p.vel[0] += tang[0] * f;
                            p.vel[1] += tang[1] * f;
                            p.vel[2] += tang[2] * f;
                        }
                    }

                    if let Some((cp, force, falloff)) = self.attract_cp {
                        let target = self.cps.pos(cp);
                        let to = sub(target, p.pos);
                        let dist = len3(to);
                        if dist > 1e-4 {
                            let accel = if falloff <= 0.01 {
                                force * dt
                            } else {
                                force * dt / (1.0 + dist.powf(falloff))
                            };
                            p.vel[0] += to[0] / dist * accel;
                            p.vel[1] += to[1] / dist * accel;
                            p.vel[2] += to[2] / dist * accel;
                            if force > 0.0 && dist < 0.08 {
                                p.vel[0] *= 0.65;
                                p.vel[1] *= 0.65;
                                p.vel[2] *= 0.65;
                            }
                        }
                    }

                    if let Some(max_v) = self.max_velocity {
                        let vlen = len3(p.vel);
                        if vlen > max_v {
                            let s = max_v / vlen;
                            p.vel[0] *= s;
                            p.vel[1] *= s;
                            p.vel[2] *= s;
                        }
                    }

                    p.pos[0] += p.vel[0] * dt;
                    p.pos[1] += p.vel[1] * dt;
                    p.pos[2] += p.vel[2] * dt;
                }

                // Exact Source 2 `C_OP_VectorNoise` (`0x18019b970`): coherent 4D noise field in S2 coords.
                if !self.vector_noises.is_empty() {
                    let pos_s2 = [p.pos[2] / S2_SCALE, p.pos[0] / S2_SCALE, p.pos[1] / S2_SCALE];
                    for vn in &self.vector_noises {
                        if !vn.additive {
                            continue;
                        }
                        let n = coherent_noise3(pos_s2, time, vn.scale);
                        for k in 0..3 {
                            let mid = 0.5 * (vn.min[k] + vn.max[k]);
                            let half = 0.5 * (vn.max[k] - vn.min[k]);
                            p.pos[k] += (mid + half * n[k]) * dt;
                        }
                    }
                }

                if let Some((amp, freq)) = self.osc_vec {
                    let ph = time * freq * std::f32::consts::TAU + p.seed * 6.28;
                    p.pos[0] += ph.sin() * amp[0] * dt * 2.0;
                    p.pos[1] += (ph * 0.8 + 1.1).cos() * amp[1] * dt * 2.0;
                    p.pos[2] += (ph * 1.2 + 2.3).sin() * amp[2] * dt * 2.0;
                }

                if let Some((cp, axis, rate)) = self.rotate_around {
                    let center = self.cps.pos(cp);
                    let rel = sub(p.pos, center);
                    let rot = rotate_around_axis(rel, axis, rate * dt);
                    p.pos = [center[0] + rot[0], center[1] + rot[1], center[2] + rot[2]];
                }

                if let Some((cp, dmin, dmax)) = self.constrain_dist {
                    let center = self.cps.pos(cp);
                    let rel = sub(p.pos, center);
                    let d = len3(rel);
                    if d > dmax && d > 1e-5 {
                        let s = dmax / d;
                        p.pos = [center[0] + rel[0] * s, center[1] + rel[1] * s, center[2] + rel[2] * s];
                    } else if d < dmin && d > 1e-5 {
                        let s = dmin / d;
                        p.pos = [center[0] + rel[0] * s, center[1] + rel[1] * s, center[2] + rel[2] * s];
                    }
                }
            }

            if let Some((cp, max_d, cull_inside)) = self.distance_cull {
                let d = len3(sub(p.pos, self.cps.pos(cp)));
                if (cull_inside && d < max_d) || (!cull_inside && d > max_d) {
                    if self.preserve_order {
                        self.particles.remove(i);
                    } else {
                        self.particles.swap_remove(i);
                    }
                    continue;
                }
            }

            p.roll += (p.roll_speed + self.spin_rate) * dt;

            // Exact Source 2 `C_OP_InterpolateRadius` (`decompile_2699.c` L101-235):
            // evaluates each active operator in order against `p.base_radius` using Schlick bias.
            let mut r = p.base_radius;
            for ri in &self.radius_interps {
                if frac >= ri.start_t {
                    let u = ((frac - ri.start_t) / (ri.end_t - ri.start_t).max(1e-5)).clamp(0.0, 1.0);
                    let shaped = if ri.ease_in_out {
                        u * u * (3.0 - 2.0 * u)
                    } else if (ri.bias - 0.5).abs() > 1e-4 {
                        schlick_bias(u, ri.bias)
                    } else {
                        u
                    };
                    let scale = ri.start_s + (ri.end_s - ri.start_s) * shaped;
                    r = p.base_radius * scale;
                }
            }
            for sfc in &self.set_float_curves {
                if sfc.field == 3 {
                    let v = sfc.value(p,frac);
                    if sfc.scale_mode {
                        r = p.base_radius * v.max(0.0);
                    } else {
                        r = (v * S2_SCALE).max(0.0005);
                    }
                } else if sfc.field == 4 {
                    p.roll = sfc.value(p,frac).to_radians();
                }
            }
            for rs in &self.ramp_scalars {
                let t_cur = if rs.proportional { frac } else { p.age };
                if t_cur >= rs.start_t && t_cur <= rs.end_t {
                    let h = (p.seed * 37.719 + rs.field as f32).sin().fract().abs();
                    let rate = rs.rate_min + (rs.rate_max - rs.rate_min) * h;
                    match rs.field {
                        3 => {
                            let elapsed_t = (t_cur - rs.start_t).max(0.0) * if rs.proportional { p.lifetime } else { 1.0 };
                            r = (r + rate * elapsed_t).max(0.0005);
                        }
                        4 => p.roll += rate * dt,
                        5 => p.roll_speed += rate * dt,
                        _ => {}
                    }
                }
            }
            for ls in &self.lerp_scalars {
                if frac >= ls.start_t {
                    let u = ((frac - ls.start_t) / (ls.end_t - ls.start_t).max(1e-5)).clamp(0.0, 1.0);
                    if ls.field == 3 {
                        r = r + (ls.output - r) * u;
                    } else if ls.field == 4 {
                        p.roll = p.roll + (ls.output - p.roll) * u;
                    }
                }
            }
            if let Some((amp, freq)) = self.osc_radius {
                r *= 1.0 + amp * (time * freq * std::f32::consts::TAU + p.seed * 6.28).sin();
            }

            // `C_OP_Noise` scalar modulation (field 3=radius, 4=rotation, 7=alpha, 16=alpha_alt).
            let mut noise_alpha: Option<f32> = None;
            let mut alpha_alt = 1.0f32;
            if !self.scalar_noises.is_empty() {
                let pos_s2 = [p.pos[2] / S2_SCALE, p.pos[0] / S2_SCALE, p.pos[1] / S2_SCALE];
                for (ni, sn) in self.scalar_noises.iter().enumerate() {
                    let pt = time * (sn.scale * 12.0).clamp(0.4, 3.0) + p.seed * 17.3;
                    let n = value_noise4(
                        pos_s2[0] * sn.scale + p.seed * 7.1,
                        pos_s2[1] * sn.scale,
                        pos_s2[2] * sn.scale,
                        pt,
                        101 + ni as u32,
                    );
                    let n01 = (n * 0.75 + 0.5).clamp(0.0, 1.0);
                    let val = sn.out_min + (sn.out_max - sn.out_min) * n01;
                    match sn.field {
                        3 => {
                            if sn.additive {
                                r += val * dt;
                            } else {
                                r = val;
                            }
                        }
                        4 => {
                            if sn.additive {
                                p.roll += val * dt;
                            } else {
                                p.roll = val;
                            }
                        }
                        7 => {
                            if sn.additive {
                                noise_alpha = Some(noise_alpha.unwrap_or(p.base_alpha) + val * dt);
                            } else {
                                noise_alpha = Some(val);
                            }
                        }
                        16 => {
                            alpha_alt *= val.clamp(0.0, 1.0);
                        }
                        _ => {}
                    }
                }
            }

            if let Some((lo, hi)) = self.clamp_radius {
                r = r.clamp(lo, hi);
            }
            p.radius = r.max(0.0005);

            // Alpha: `C_OP_OscillateScalar` (with negative-capable clamp), `C_OP_SetFloat` curves,
            // fade in/out, distance-from-CP, and `alpha_alt` (field 16).
            let mut a = if let Some(oa) = self.osc_alpha {
                let h1 = (p.seed * 12.9898).sin().fract().abs();
                let h2 = (p.seed * 78.233).sin().fract().abs();
                let rate = oa.rate_min + (oa.rate_max - oa.rate_min) * h1;
                let freq = oa.freq_min + (oa.freq_max - oa.freq_min) * h2;
                let phase = p.seed * std::f32::consts::TAU;
                let wave = ((time * freq * oa.osc_mult + oa.osc_add) * std::f32::consts::PI + phase).sin();
                p.osc_alpha += rate * wave * dt;
                if let Some((lo, hi)) = self.clamp_alpha {
                    p.osc_alpha = p.osc_alpha.clamp(lo, hi);
                } else {
                    p.osc_alpha = p.osc_alpha.clamp(-5.0, 1.0);
                }
                p.osc_alpha.clamp(0.0, 1.0)
            } else {
                noise_alpha.unwrap_or(p.base_alpha)
            };
            for sfc in &self.set_float_curves {
                if sfc.field == 7 {
                    let v = sfc.value(p,frac);
                    if sfc.scale_mode {
                        a = p.base_alpha * v;
                    } else {
                        a = v;
                    }
                } else if sfc.field == 16 {
                    alpha_alt *= sfc.value(p,frac).clamp(0.0, 1.0);
                }
            }
            for rs in &self.ramp_scalars {
                let t_cur = if rs.proportional { frac } else { p.age };
                if t_cur >= rs.start_t && t_cur <= rs.end_t && (rs.field == 7 || rs.field == 16) {
                    let h = (p.seed * 37.719 + rs.field as f32).sin().fract().abs();
                    let rate = rs.rate_min + (rs.rate_max - rs.rate_min) * h;
                    let elapsed_t = (t_cur - rs.start_t).max(0.0) * if rs.proportional { p.lifetime } else { 1.0 };
                    if rs.field == 7 {
                        a = (a + rate * elapsed_t).clamp(0.0, 1.0);
                    } else {
                        alpha_alt = (alpha_alt + rate * elapsed_t).clamp(0.0, 1.0);
                    }
                }
            }
            for ls in &self.lerp_scalars {
                if frac >= ls.start_t && (ls.field == 7 || ls.field == 16) {
                    let u = ((frac - ls.start_t) / (ls.end_t - ls.start_t).max(1e-5)).clamp(0.0, 1.0);
                    if ls.field == 7 {
                        a = a + (ls.output - a) * u;
                    } else {
                        alpha_alt = alpha_alt + (ls.output - alpha_alt) * u;
                    }
                }
            }
            if self.fade_in_end > 0.0 && frac < self.fade_in_end {
                a *= (frac / self.fade_in_end).clamp(0.0, 1.0);
            }
            if self.fade_out_start < 1.0 && frac > self.fade_out_start {
                a *= (1.0 - (frac - self.fade_out_start) / (1.0 - self.fade_out_start)).clamp(0.0, 1.0);
            }
            if let Some((cp, in_min, in_max, out_min, out_max, scale)) = self.distance_alpha {
                let d = len3(sub(p.pos, self.cps.pos(cp)));
                let t = if (in_max - in_min).abs() < 1e-5 {
                    if d >= in_min { 1.0 } else { 0.0 }
                } else {
                    ((d - in_min) / (in_max - in_min)).clamp(0.0, 1.0)
                };
                let mapped = (out_min + (out_max - out_min) * t).clamp(0.0, 1.0);
                if scale {
                    a *= mapped;
                } else {
                    a = a.min(mapped);
                }
            }
            if self.osc_alpha.is_none() {
                if let Some((lo, hi)) = self.clamp_alpha {
                    a = a.clamp(lo, hi);
                }
            }
            p.alpha = (a * alpha_alt).clamp(0.0, 1.0);
            if let Some(min_a) = self.alpha_decay_min {
                if p.age > 0.08 && p.alpha < min_a {
                    if self.preserve_order {
                        self.particles.remove(i);
                    } else {
                        self.particles.swap_remove(i);
                    }
                    continue;
                }
            }

            // Color interpolation (supports `C_OP_SetVec` gradient and `C_OP_ColorInterpolate`).
            if let Some(cg) = &self.color_gradient {
                let t_grad = if cg.use_age_norm {
                    frac
                } else {
                    1.0 - (2.0 * (time * 0.5).fract() - 1.0).abs()
                };
                let mut col = eval_color_gradient(&cg.stops, t_grad);
                if let Some(gem) = self.gem_tint {
                    let lum = (0.299 * col[0] + 0.587 * col[1] + 0.114 * col[2]).clamp(0.0, 1.0);
                    let w = 0.72 + 0.28 * lum;
                    col = [gem[0] * w, gem[1] * w, gem[2] * w];
                }
                p.color = col;
            } else if let Some((target, st_t, en_t)) = self.color_fade {
                let denom = en_t - st_t;
                let u = if denom.abs() < 1e-5 {
                    if frac >= st_t { 1.0 } else { 0.0 }
                } else {
                    ((frac - st_t) / denom).clamp(0.0, 1.0)
                };
                if let Some(gem) = self.gem_tint {
                    // Preserve fade-to-black tails while keeping full prismatic intensity on coloured fades.
                    let t_peak = target[0].max(target[1]).max(target[2]);
                    let end_scale = if t_peak < 0.08 { 0.0 } else { 1.0 };
                    let s = 1.0 + (end_scale - 1.0) * u;
                    p.color = [gem[0] * s, gem[1] * s, gem[2] * s];
                } else {
                    for k in 0..3 {
                        p.color[k] = (p.base_color[k] + (target[k] - p.base_color[k]) * u).clamp(0.0, 1.0);
                    }
                }
            }
            i += 1;
        }
    }

    fn spawn_one(&mut self, parent_pts: &[([f32; 3], f32)], rng: &mut u64) -> Option<Particle> {
        let mut vel = [
            rand_range(rng, self.vel_min[0], self.vel_max[0]),
            rand_range(rng, self.vel_min[1], self.vel_max[1]),
            rand_range(rng, self.vel_min[2], self.vel_max[2]),
        ];
        let mut local_offset = [0.0; 3];
        let mut normal: Option<[f32; 3]> = None;
        let mut snapshot_index = None;
        let mut inherited_alpha: Option<f32> = None;
        let pos = match &self.spawn_shape {
            SpawnShape::Point(cp) => self.cps.pos(*cp),
            SpawnShape::Sphere {
                cp,
                r_min,
                r_max,
                speed_min,
                speed_max,
                local_vel_min,
                local_vel_max,
                dist_bias,
            } => {
                let mat = self.cps.mat(*cp);
                let c = [mat[12], mat[13], mat[14]];
                let raw_dir = rand_unit_vec3(rng);
                // Apply `m_vecDistanceBias` in Source 2 local coordinates (x=fwd, y=left, z=up)
                // before mapping back to glTF `(s2.y, s2.z, s2.x)`.
                let biased_s2 = [
                    raw_dir[2] * dist_bias[0],
                    raw_dir[0] * dist_bias[1],
                    raw_dir[1] * dist_bias[2],
                ];
                let blen = len3(biased_s2);
                let dir = if blen > 1e-5 {
                    [biased_s2[1] / blen, biased_s2[2] / blen, biased_s2[0] / blen]
                } else {
                    raw_dir
                };
                let r = rand_range(rng, *r_min, *r_max);
                let spd = rand_range(rng, *speed_min, *speed_max);
                vel[0] += dir[0] * spd;
                vel[1] += dir[1] * spd;
                vel[2] += dir[2] * spd;
                if *local_vel_min != [0.0; 3] || *local_vel_max != [0.0; 3] {
                    let lv = [
                        rand_range(rng, local_vel_min[0], local_vel_max[0]),
                        rand_range(rng, local_vel_min[1], local_vel_max[1]),
                        rand_range(rng, local_vel_min[2], local_vel_max[2]),
                    ];
                    let wv = transform_dir(&mat, lv);
                    vel[0] += wv[0];
                    vel[1] += wv[1];
                    vel[2] += wv[2];
                }
                [c[0] + dir[0] * r, c[1] + dir[1] * r, c[2] + dir[2] * r]
            }
            SpawnShape::RingWave {
                cp,
                r_min,
                r_max,
                speed_min,
                speed_max,
                particles_per_orbit,
                even_dist,
            } => {
                let mat = self.cps.mat(*cp);
                let ang = if *even_dist {
                    let idx = self.snap_cursor as f32;
                    self.snap_cursor = self.snap_cursor.wrapping_add(1);
                    idx * std::f32::consts::TAU / particles_per_orbit.max(1.0)
                } else {
                    rand_range(rng, 0.0, std::f32::consts::TAU)
                };
                let r = rand_range(rng, *r_min, *r_max);
                let local_dir = [ang.cos(), ang.sin(), 0.0];
                let wdir = normalize(transform_dir(&mat, local_dir));
                let spd = rand_range(rng, *speed_min, *speed_max);
                vel[0] += wdir[0] * spd;
                vel[1] += wdir[1] * spd;
                vel[2] += wdir[2] * spd;
                transform_point(&mat, [local_dir[0] * r, local_dir[1] * r, 0.0])
            }
            SpawnShape::Box { cp, min, max } => {
                let c = self.cps.pos(*cp);
                let off = [
                    rand_range(rng, min[0], max[0]),
                    rand_range(rng, min[1], max[1]),
                    rand_range(rng, min[2], max[2]),
                ];
                [c[0] + off[0], c[1] + off[1], c[2] + off[2]]
            }
            SpawnShape::Snapshot { local_cp, skinned, random, points, normals, .. } => {
                if points.is_empty() {
                    return None;
                }
                let idx = if *random {
                    (next_u64(rng) as usize) % points.len()
                } else {
                    let i = self.snap_cursor % points.len();
                    self.snap_cursor = self.snap_cursor.wrapping_add(1);
                    i
                };
                let pt = points[idx];
                snapshot_index = Some(idx);
                if *skinned {
                    if let Some(&n) = normals.get(idx) {
                        normal = Some(n);
                    }
                    pt
                } else {
                    local_offset = pt;
                    let mat_cp = self.rigid_attach_cp.unwrap_or(if self.cps.cps.get(local_cp).is_some_and(|c| c.spatial) {
                        *local_cp
                    } else {
                        0
                    });
                    let mat = self.cps.mat(mat_cp);
                    if let Some(&n) = normals.get(idx) {
                        normal = Some(normalize(transform_dir(&mat, n)));
                    }
                    transform_point(&mat, pt)
                }
            }
            SpawnShape::ModelSurface => {
                if self.model_points.is_empty() {
                    self.cps.pos(0)
                } else {
                    let i = (next_u64(rng) as usize) % self.model_points.len();
                    self.model_points[i]
                }
            }
            SpawnShape::SequentialPath { start_cp, end_cp, count } => {
                let a = self.cps.pos(*start_cp);
                let b = self.cps.pos(*end_cp);
                let t = (self.snap_cursor % (*count).max(2)) as f32 / ((*count).saturating_sub(1).max(1)) as f32;
                self.snap_cursor = self.snap_cursor.wrapping_add(1);
                [
                    a[0] + (b[0] - a[0]) * t,
                    a[1] + (b[1] - a[1]) * t,
                    a[2] + (b[2] - a[2]) * t,
                ]
            }
            SpawnShape::ParentParticles => {
                if parent_pts.is_empty() {
                    return None;
                }
                let i = (next_u64(rng) as usize) % parent_pts.len();
                let (ppos, pa) = parent_pts[i];
                if self.inherit_parent_alpha {
                    inherited_alpha = Some(pa);
                }
                ppos
            }
        };

        // Optional C_INIT_PositionOffset
        let off_s2 = [
            rand_range(rng, self.pos_offset_min[0], self.pos_offset_max[0]),
            rand_range(rng, self.pos_offset_min[1], self.pos_offset_max[1]),
            rand_range(rng, self.pos_offset_min[2], self.pos_offset_max[2]),
        ];
        let pos = if off_s2 != [0.0; 3] {
            let d = if self.pos_offset_local {
                transform_dir(
                    &self.cps.mat(self.pos_offset_cp),
                    [off_s2[0] * S2_SCALE, off_s2[1] * S2_SCALE, off_s2[2] * S2_SCALE],
                )
            } else {
                s2_world_to_gltf(off_s2)
            };
            [pos[0] + d[0], pos[1] + d[1], pos[2] + d[2]]
        } else {
            pos
        };

        // Optional C_INIT_PositionWarp
        let pos = if let Some((wcp, wmin, wmax)) = self.pos_warp {
            let c = self.cps.pos(wcp);
            let rel = sub(pos, c);
            let s_s2 = [
                rand_range(rng, wmin[0], wmax[0]),
                rand_range(rng, wmin[1], wmax[1]),
                rand_range(rng, wmin[2], wmax[2]),
            ];
            [c[0] + rel[0] * s_s2[1], c[1] + rel[1] * s_s2[2], c[2] + rel[2] * s_s2[0]]
        } else {
            pos
        };

        // Optional C_INIT_PositionPlaceOnGround (snaps particle to hero ground plane)
        let pos = if let Some((offset_y, set_normal)) = self.place_on_ground {
            if set_normal {
                normal = Some([0.0, 1.0, 0.0]);
            }
            [pos[0], self.cps.pos(0)[1] + offset_y, pos[2]]
        } else {
            pos
        };

        // Optional C_INIT_NormalAlignToCP
        if normal.is_none() {
            if let Some(ncp) = self.normal_align_cp {
                let mat = self.cps.mat(ncp);
                normal = Some(normalize(transform_dir(&mat, [0.0, 0.0, 1.0])));
            }
        }

        let spawn_idx = self.spawn_count;
        self.spawn_count = self.spawn_count.wrapping_add(1);

        let mut lifetime = self
            .life_range
            .map(|(a, b)| rand_range(rng, a, b))
            .unwrap_or(self.const_life)
            .max(0.05);
        let mut base_radius = (self
            .creation_noise_radius
            .map(|(a, b, sc)| {
                let n = 0.5 + 0.5 * value_noise4(self.elapsed * sc, 0.0, 0.0, 0.0, 17);
                a + (b - a) * n.clamp(0.0, 1.0)
            })
            .or_else(|| self.radius_range.map(|(a, b)| rand_range(rng, a, b)))
            .unwrap_or(self.const_radius)
            * self.radius_scale_init)
            .max(0.001);
        let mut base_alpha = inherited_alpha.unwrap_or_else(|| {
            self.alpha_range
                .map(|(a, b)| rand_range(rng, a, b))
                .unwrap_or(self.const_alpha)
        }) * self.alpha_scale_init;

        if let Some((cp, scale_mode)) = self.snapshot_radius_cp {
            if let Some(snap) = self.cps.snapshots.get(&cp) {
                if !snap.radii.is_empty() {
                    let idx = snapshot_index.unwrap_or(spawn_idx) % snap.radii.len();
                    let sr = snap.radii[idx];
                    if sr.is_finite() {
                        base_radius = if scale_mode {
                            (base_radius * sr).max(0.001)
                        } else {
                            (sr * S2_SCALE).max(0.001)
                        };
                    }
                }
            }
        }

        let mut trail_len_override: Option<f32> = None;
        // These initializers sample the particle's creation index or an earlier
        // particle attribute (e.g. snapshot radius), not the inactive literal field.
        for (field, scale_mode, input) in &self.init_float_inputs {
            let raw = match input.get("m_nType").and_then(Kv3::as_str) {
                Some("PF_TYPE_PARTICLE_NUMBER_NORMALIZED") => {
                    (spawn_idx as f32 / self.emit_norm_count.saturating_sub(1).max(1) as f32).clamp(0.0, 1.0)
                }
                Some("PF_TYPE_PARTICLE_NUMBER") => spawn_idx as f32,
                Some("PF_TYPE_PARTICLE_FLOAT") => {
                    match input.get("m_nScalarAttribute").and_then(Kv3::as_i32).unwrap_or(3) {
                        1 => lifetime,
                        3 => base_radius / S2_SCALE,
                        7 => base_alpha,
                        10 => trail_len_override.unwrap_or(self.trail_len_range.0),
                        _ => 1.0,
                    }
                }
                _ => (self.elapsed - self.start_delay).max(0.0),
            };
            let value = map_float_input(input, raw);
            match field {
                1 => lifetime = if *scale_mode { lifetime * value } else { value }.max(0.05),
                3 => base_radius = if *scale_mode { base_radius * value } else { value * S2_SCALE }.max(0.001),
                7 => base_alpha = if *scale_mode { base_alpha * value } else { value },
                10 => {
                    let cur = trail_len_override.unwrap_or(self.trail_len_range.0);
                    trail_len_override = Some(if *scale_mode { cur * value } else { value }.clamp(0.01, 10.0));
                }
                _ => {}
            }
        }

        let mut base_color = if let Some((c0, c1)) = self.color_ranges.last() {
            let t = rand01(rng);
            [
                c0[0] + (c1[0] - c0[0]) * t,
                c0[1] + (c1[1] - c0[1]) * t,
                c0[2] + (c1[2] - c0[2]) * t,
            ]
        } else {
            self.const_color
        };

        // `C_INIT_DistanceToCPInit` (writes temp scalar field 18, alpha field 7, or radius field 3).
        let mut field18 = 0.0f32;
        for op in &self.init_dist_ops {
            let d = len3(sub(pos, self.cps.pos(op.cp)));
            let t = if (op.in_max - op.in_min).abs() < 1e-5 {
                if d >= op.in_min { 1.0 } else { 0.0 }
            } else {
                ((d - op.in_min) / (op.in_max - op.in_min)).clamp(0.0, 1.0)
            };
            let val = op.out_min + (op.out_max - op.out_min) * t;
            match op.field {
                18 => field18 = if op.scale_mode { field18 * val } else { val },
                7 => base_alpha = if op.scale_mode { base_alpha * val } else { val },
                3 => base_radius = if op.scale_mode { base_radius * val } else { val * S2_SCALE },
                _ => {}
            }
        }

        // `C_INIT_RemapScalarToVector` (e.g. PA Arcana blade gradient field 18 -> RGB field 6).
        for op in &self.init_remap_vec_ops {
            if op.field_out == 6 {
                let src = match op.field_in {
                    18 => field18,
                    7 => base_alpha,
                    3 => base_radius / S2_SCALE,
                    _ => field18,
                };
                let t = if (op.in_max - op.in_min).abs() < 1e-5 {
                    if src >= op.in_min { 1.0 } else { 0.0 }
                } else {
                    ((src - op.in_min) / (op.in_max - op.in_min)).clamp(0.0, 1.0)
                };
                for k in 0..3 {
                    let mapped = op.out_min[k] + (op.out_max[k] - op.out_min[k]) * t;
                    base_color[k] = if op.scale_mode {
                        base_color[k] * mapped
                    } else {
                        mapped
                    };
                }
            }
        }

        // `C_INIT_RemapParticleCountToScalar` (e.g. `pa_arcana_elder_rope_fume` ramp).
        for op in &self.init_count_ops {
            let t = if op.in_max <= op.in_min {
                if spawn_idx >= op.in_min { 1.0 } else { 0.0 }
            } else {
                ((spawn_idx.saturating_sub(op.in_min)) as f32 / (op.in_max - op.in_min) as f32).clamp(0.0, 1.0)
            };
            let val = op.out_min + (op.out_max - op.out_min) * t;
            match op.field {
                3 => base_radius = if op.scale_mode { base_radius * val } else { val * S2_SCALE },
                7 => base_alpha = if op.scale_mode { base_alpha * val } else { val },
                _ => {}
            }
        }

        // Source 2 packs vertex RGBA into RGBA8 UNORM (`decompile_2726.c` & `decompile_2652.c`),
        // clamping color channels to `[0.0, 1.0]` before sRGB -> Linear in the vertex shader.
        base_color = [
            base_color[0].clamp(0.0, 1.0),
            base_color[1].clamp(0.0, 1.0),
            base_color[2].clamp(0.0, 1.0),
        ];
        base_alpha = base_alpha.clamp(0.0, 1.0);
        base_radius = base_radius.max(0.001);

        if let Some(gem) = self.gem_tint {
            // Source 2 C_INIT/C_OP_RemapCPtoVector(CP 15 -> field 6) replaces particle RGB
            // directly with the prismatic gem colour at full intensity.
            base_color = gem;
        }

        let roll = rand_range(rng, self.roll_range.0, self.roll_range.1);
        let roll_speed = rand_range(rng, self.roll_speed_range.0, self.roll_speed_range.1);
        let trail_len = trail_len_override.unwrap_or_else(|| {
            rand_range(rng, self.trail_len_range.0, self.trail_len_range.1) * self.trail_len_scale_init
        });
        let trail_vec = [
            rand_range(rng, self.trail_vec_min[0], self.trail_vec_max[0]),
            rand_range(rng, self.trail_vec_min[1], self.trail_vec_max[1]),
            rand_range(rng, self.trail_vec_min[2], self.trail_vec_max[2]),
        ];

        let sequence = if self.sequence_range.1 > self.sequence_range.0 {
            self.sequence_range.0 + (rand01(rng) * (self.sequence_range.1.saturating_sub(self.sequence_range.0).saturating_add(1)) as f32).floor() as i32
        } else { self.sequence_range.0 };
        Some(Particle {
            snapshot_index,
            sequence,
            pos,
            prev_pos: pos,
            normal,
            trail_vec,
            local_offset,
            vel,
            age: 0.0,
            lifetime,
            base_radius,
            radius: base_radius,
            base_color,
            color: base_color,
            base_alpha,
            osc_alpha: base_alpha,
            alpha: base_alpha,
            roll,
            roll_speed,
            trail_len,
            seed: rand01(rng),
        })
    }
}

fn parse_color_blend_type(v: Option<&Kv3>) -> u8 {
    let Some(v) = v else { return 0 };
    if let Some(n) = v.as_i32() {
        return n.clamp(0, 12) as u8;
    }
    match v.as_str().unwrap_or("") {
        "PARTICLE_COLOR_BLEND_MULTIPLY" => 0,
        "PARTICLE_COLOR_BLEND_MULTIPLY2X" => 1,
        "PARTICLE_COLOR_BLEND_DIVIDE" => 2,
        "PARTICLE_COLOR_BLEND_ADD" => 3,
        "PARTICLE_COLOR_BLEND_SUBTRACT" => 4,
        "PARTICLE_COLOR_BLEND_MOD2X" => 5,
        "PARTICLE_COLOR_BLEND_SCREEN" => 6,
        "PARTICLE_COLOR_BLEND_MAX" => 7,
        "PARTICLE_COLOR_BLEND_MIN" => 8,
        "PARTICLE_COLOR_BLEND_REPLACE" => 9,
        "PARTICLE_COLOR_BLEND_AVERAGE" => 10,
        "PARTICLE_COLOR_BLEND_NEGATE" => 11,
        "PARTICLE_COLOR_BLEND_LUMINANCE" => 12,
        _ => 0,
    }
}

fn parse_color_scale(v: Option<&Kv3>, cps: &CpBank) -> ColorScaleInput {
    let Some(v) = v else { return ColorScaleInput::Const([1.0, 1.0, 1.0]) };
    if let Some(arr) = v.as_vec3() {
        return ColorScaleInput::Const(arr);
    }
    match v.get("m_nType").and_then(Kv3::as_str).unwrap_or("") {
        "PVEC_TYPE_LITERAL_COLOR" => {
            if let Some(c) = v.get("m_LiteralColor").and_then(Kv3::as_color) {
                return ColorScaleInput::Const([c[0], c[1], c[2]]);
            }
            ColorScaleInput::Const([1.0, 1.0, 1.0])
        }
        "PVEC_TYPE_LITERAL" => {
            ColorScaleInput::Const(v.get("m_vLiteralValue").and_then(Kv3::as_vec3).unwrap_or([1.0, 1.0, 1.0]))
        }
        "PVEC_TYPE_CP_VALUE" => {
            let cp = v.get("m_nControlPoint").and_then(Kv3::as_i32).unwrap_or(0).clamp(0, 63) as usize;
            let scale = v.get("m_vCPValueScale").and_then(Kv3::as_vec3).unwrap_or([1.0, 1.0, 1.0]);
            let mut rgb = std::array::from_fn(|i| cps.raw(cp)[i] * scale[i]);
            if rgb.iter().any(|&c| c > 1.5) {
                rgb = rgb.map(|c| c / 255.0);
            }
            ColorScaleInput::Const(rgb)
        }
        "PVEC_TYPE_FLOAT_INTERP_GRADIENT" => {
            if let Some(stops_arr) = v.get("m_Gradient").and_then(|g| g.get("m_Stops")).and_then(Kv3::as_arr) {
                let mut stops: Vec<(f32, [f32; 3])> = stops_arr
                    .iter()
                    .filter_map(|s| {
                        let pos = s.get("m_flPosition")?.as_f32()?;
                        let c = s.get("m_Color")?.as_color()?;
                        Some((pos, [c[0], c[1], c[2]]))
                    })
                    .collect();
                if !stops.is_empty() {
                    stops.sort_by(|a, b| a.0.total_cmp(&b.0));
                    let use_age_norm = v
                        .get("m_FloatInterp")
                        .and_then(|f| f.get("m_nType"))
                        .and_then(Kv3::as_str)
                        == Some("PF_TYPE_PARTICLE_AGE_NORMALIZED");
                    return ColorScaleInput::Gradient { stops, use_age_norm };
                }
            }
            if let Some(c) = v.get("m_LiteralColor").and_then(Kv3::as_color) {
                return ColorScaleInput::Const([c[0], c[1], c[2]]);
            }
            ColorScaleInput::Const([1.0, 1.0, 1.0])
        }
        _ => ColorScaleInput::Const(eval_vec3(v, [1.0, 1.0, 1.0])),
    }
}

fn eval_vec3(v: &Kv3, default: [f32; 3]) -> [f32; 3] {
    if let Some(arr) = v.as_vec3() {
        return arr;
    }
    if v.get("m_nType").and_then(Kv3::as_str) == Some("PVEC_TYPE_LITERAL_COLOR") {
        if let Some(c) = v.get("m_LiteralColor").and_then(Kv3::as_color) {
            return [c[0], c[1], c[2]];
        }
    }
    v.get("m_vLiteralValue")
        .or_else(|| v.get("m_vRandomMin"))
        .and_then(Kv3::as_vec3)
        .unwrap_or(default)
}

fn eval_color_gradient(stops: &[(f32, [f32; 3])], t: f32) -> [f32; 3] {
    if stops.is_empty() {
        return [1.0, 1.0, 1.0];
    }
    if t <= stops[0].0 {
        return stops[0].1;
    }
    for w in stops.windows(2) {
        let (t0, c0) = w[0];
        let (t1, c1) = w[1];
        if t <= t1 {
            let u = if (t1 - t0).abs() < 1e-6 {
                0.0
            } else {
                ((t - t0) / (t1 - t0)).clamp(0.0, 1.0)
            };
            return [
                (c0[0] + (c1[0] - c0[0]) * u).clamp(0.0, 1.0),
                (c0[1] + (c1[1] - c0[1]) * u).clamp(0.0, 1.0),
                (c0[2] + (c1[2] - c0[2]) * u).clamp(0.0, 1.0),
            ];
        }
    }
    stops[stops.len() - 1].1
}

// ---------------------------------------------------------------- Source 2 float input evaluation

fn float_range(v: &Kv3, cps: &CpBank, allow_sign_flip: bool) -> (f32, f32) {
    if let Some(n) = v.as_f32() {
        return (n, n);
    }
    let kind = v.get("m_nType").and_then(Kv3::as_str).unwrap_or("");
    let sign_flip = allow_sign_flip && v.get("m_bHasRandomSignFlip").and_then(Kv3::as_bool).unwrap_or(false);
    let (mut lo, hi) = match kind {
        "PF_TYPE_LITERAL" => {
            let x = v.get("m_flLiteralValue").and_then(Kv3::as_f32).unwrap_or(0.0);
            (x, x)
        }
        "PF_TYPE_RANDOM_UNIFORM" | "PF_TYPE_RANDOM_BIASED" => {
            let a = v.get("m_flRandomMin").and_then(Kv3::as_f32).unwrap_or(0.0);
            let b = v.get("m_flRandomMax").and_then(Kv3::as_f32).unwrap_or(a);
            (a.min(b), a.max(b))
        }
        "PF_TYPE_CONTROL_POINT_COMPONENT" => {
            let mut rng = 1u64;
            let x = eval_float(v, cps, &mut rng, 0.0);
            (x, x)
        }
        _ => {
            let x = v.get("m_flLiteralValue").and_then(Kv3::as_f32).unwrap_or(1.0);
            (x, x)
        }
    };
    if sign_flip && lo >= 0.0 {
        lo = -hi;
    }
    (lo, hi)
}

fn eval_float(v: &Kv3, cps: &CpBank, rng: &mut u64, default: f32) -> f32 {
    eval_float_at(v,cps,rng,default,0.0)
}

fn eval_float_at(v: &Kv3, cps: &CpBank, rng: &mut u64, default: f32, collection_age: f32) -> f32 {
    if let Some(n) = v.as_f32() {
        return n;
    }
    let kind = v.get("m_nType").and_then(Kv3::as_str).unwrap_or("");
    let raw = match kind {
        // Literal inputs retain inactive map settings in compiled resources.
        "PF_TYPE_LITERAL" => return v.get("m_flLiteralValue").and_then(Kv3::as_f32).unwrap_or(default),
        "PF_TYPE_RANDOM_UNIFORM" | "PF_TYPE_RANDOM_BIASED" => {
            let a = v.get("m_flRandomMin").and_then(Kv3::as_f32).unwrap_or(default);
            let b = v.get("m_flRandomMax").and_then(Kv3::as_f32).unwrap_or(a);
            let mut val = rand_range(rng, a.min(b), a.max(b));
            if v.get("m_bHasRandomSignFlip").and_then(Kv3::as_bool) == Some(true) && rand01(rng) < 0.5 {
                val = -val;
            }
            return val;
        }
        "PF_TYPE_CONTROL_POINT_COMPONENT" => {
            let cp = v.get("m_nControlPoint").and_then(Kv3::as_i32).unwrap_or(0).clamp(0, 63) as usize;
            let comp = v.get("m_nVectorComponent").and_then(Kv3::as_i32).unwrap_or(0).clamp(0, 2) as usize;
            cps.raw(cp)[comp]
        }
        "PF_TYPE_COLLECTION_AGE" => collection_age,
        _ => return v.get("m_flLiteralValue").and_then(Kv3::as_f32).unwrap_or(default),
    };
    map_float_input(v,raw)
}

fn map_float_input(v: &Kv3, raw: f32) -> f32 {
    match v.get("m_nMapType").and_then(Kv3::as_str).unwrap_or("") {
        "PF_MAP_TYPE_MULT" => raw*v.get("m_flMultFactor").and_then(Kv3::as_f32).unwrap_or(1.0),
        "PF_MAP_TYPE_REMAP" => {
                let i0 = v.get("m_flInput0").and_then(Kv3::as_f32).unwrap_or(0.0);
                let i1 = v.get("m_flInput1").and_then(Kv3::as_f32).unwrap_or(1.0);
                let o0 = v.get("m_flOutput0").and_then(Kv3::as_f32).unwrap_or(0.0);
                let o1 = v.get("m_flOutput1").and_then(Kv3::as_f32).unwrap_or(1.0);
                let t = if (i1 - i0).abs() < 1e-6 {
                    if raw >= i0 { 1.0 } else { 0.0 }
                } else {
                    ((raw - i0) / (i1 - i0)).clamp(0.0, 1.0)
                };
                o0 + (o1 - o0) * t
        }
        "PF_MAP_TYPE_CURVE" => {
            let mut knots: Vec<_> = v.get("m_Curve").and_then(|c| c.get("m_spline"))
                .and_then(Kv3::as_arr).into_iter().flatten().filter_map(|k| Some(ScalarCurveKey {
                    x:k.get("x")?.as_f32()?,y:k.get("y")?.as_f32()?,
                    incoming:k.get("m_flSlopeIncoming").and_then(Kv3::as_f32),
                    outgoing:k.get("m_flSlopeOutgoing").and_then(Kv3::as_f32),
                })).filter(|k| k.x.is_finite() && k.y.is_finite()).collect();
            knots.sort_by(|a,b| a.x.total_cmp(&b.x));
            sample_scalar_curve(&knots,raw)
        }
        _ => raw,
    }
}

// ---------------------------------------------------------------- KV3 parser

#[derive(Debug, Clone)]
pub enum Kv3 {
    Obj(Vec<(String, Kv3)>),
    Arr(Vec<Kv3>),
    Str(String),
    Num(f64),
    Bool(bool),
    Blob(Vec<u8>),
    Null,
}

impl Kv3 {
    pub fn parse(src: &str) -> Option<Self> {
        let mut p = Parser { b: src.as_bytes(), i: 0 };
        p.skip();
        p.value()
    }

    pub fn get(&self, key: &str) -> Option<&Kv3> {
        let Kv3::Obj(entries) = self else { return None };
        entries.iter().find(|(k, _)| k == key).map(|(_, v)| v)
    }

    pub fn as_str(&self) -> Option<&str> {
        match self {
            Kv3::Str(s) => Some(s.as_str()),
            _ => None,
        }
    }

    pub fn as_f32(&self) -> Option<f32> {
        match self {
            Kv3::Num(n) => Some(*n as f32),
            _ => None,
        }
    }

    pub fn as_i32(&self) -> Option<i32> {
        match self {
            Kv3::Num(n) => Some(*n as i32),
            _ => None,
        }
    }

    pub fn as_bool(&self) -> Option<bool> {
        match self {
            Kv3::Bool(b) => Some(*b),
            _ => None,
        }
    }

    pub fn as_arr(&self) -> Option<&[Kv3]> {
        match self {
            Kv3::Arr(a) => Some(a.as_slice()),
            _ => None,
        }
    }

    pub fn as_blob(&self) -> Option<&[u8]> {
        match self {
            Kv3::Blob(b) => Some(b.as_slice()),
            _ => None,
        }
    }

    pub fn as_vec3(&self) -> Option<[f32; 3]> {
        if let Some(a) = self.as_arr() {
            if a.len() < 3 {
                return None;
            }
            return Some([a[0].as_f32()?, a[1].as_f32()?, a[2].as_f32()?]);
        }
        // Source 2 BehaviorVersion 12 CParticleCollectionVecInput literal objects.
        if matches!(self.get("m_nType").and_then(Kv3::as_str), None | Some("PVEC_TYPE_LITERAL")) {
            let a = self.get("m_vLiteralValue")?.as_arr()?;
            if a.len() >= 3 {
                return Some([a[0].as_f32()?, a[1].as_f32()?, a[2].as_f32()?]);
            }
        }
        None
    }

    pub fn as_vec4(&self) -> Option<[f32; 4]> {
        let a = self.as_arr()?;
        if a.len() < 4 {
            return None;
        }
        Some([a[0].as_f32()?, a[1].as_f32()?, a[2].as_f32()?, a[3].as_f32()?])
    }

    pub fn as_color(&self) -> Option<[f32; 4]> {
        let a = self.as_arr()?;
        if a.len() < 3 {
            return None;
        }
        let r = a[0].as_f32()? / 255.0;
        let g = a[1].as_f32()? / 255.0;
        let b = a[2].as_f32()? / 255.0;
        let al = a.get(3).and_then(Kv3::as_f32).unwrap_or(255.0) / 255.0;
        Some([r.clamp(0.0, 1.0), g.clamp(0.0, 1.0), b.clamp(0.0, 1.0), al.clamp(0.0, 1.0)])
    }
}

struct Parser<'a> {
    b: &'a [u8],
    i: usize,
}

impl<'a> Parser<'a> {
    fn peek(&self) -> Option<u8> {
        self.b.get(self.i).copied()
    }

    fn skip(&mut self) {
        while self.i < self.b.len() {
            let c = self.b[self.i];
            if c.is_ascii_whitespace() || c == b',' {
                self.i += 1;
            } else if self.b[self.i..].starts_with(b"<!--") {
                if let Some(end) = find_bytes(&self.b[self.i..], b"-->") {
                    self.i += end + 3;
                } else {
                    self.i = self.b.len();
                }
            } else if self.b[self.i..].starts_with(b"//") {
                while self.i < self.b.len() && self.b[self.i] != b'\n' {
                    self.i += 1;
                }
            } else if self.b[self.i..].starts_with(b"/*") {
                if let Some(end) = find_bytes(&self.b[self.i + 2..], b"*/") {
                    self.i += 2 + end + 2;
                } else {
                    self.i = self.b.len();
                }
            } else {
                break;
            }
        }
    }

    fn value(&mut self) -> Option<Kv3> {
        self.skip();
        match self.peek()? {
            b'{' => self.object(),
            b'[' => self.array(),
            b'"' => Some(Kv3::Str(self.quoted()?)),
            b'#' if self.b[self.i..].starts_with(b"#[") => {
                // Binary blob `#[ ... ]` — skip cleanly.
                if let Some(end) = find_bytes(&self.b[self.i..], b"]") {
                    self.i += end + 1;
                } else {
                    self.i = self.b.len();
                }
                Some(Kv3::Null)
            }
            _ => {
                let tok = self.bare_token();
                if tok.is_empty() {
                    return None;
                }
                // Typed prefix like `resource:"path"` or `subclass:{ ... }`
                if self.peek() == Some(b':') {
                    self.i += 1;
                    return self.value();
                }
                match tok.as_str() {
                    "true" => Some(Kv3::Bool(true)),
                    "false" => Some(Kv3::Bool(false)),
                    "null" => Some(Kv3::Null),
                    _ => {
                        if let Ok(n) = tok.parse::<f64>() {
                            Some(Kv3::Num(n))
                        } else {
                            Some(Kv3::Str(tok))
                        }
                    }
                }
            }
        }
    }

    fn object(&mut self) -> Option<Kv3> {
        self.i += 1; // '{'
        let mut entries = Vec::new();
        loop {
            self.skip();
            match self.peek() {
                None | Some(b'}') => {
                    if self.peek() == Some(b'}') {
                        self.i += 1;
                    }
                    break;
                }
                _ => {}
            }
            let key = if self.peek() == Some(b'"') {
                self.quoted()?
            } else {
                self.bare_token()
            };
            if key.is_empty() {
                break;
            }
            self.skip();
            if self.peek() == Some(b'=') {
                self.i += 1;
            }
            let val = self.value()?;
            entries.push((key, val));
        }
        Some(Kv3::Obj(entries))
    }

    fn array(&mut self) -> Option<Kv3> {
        self.i += 1; // '['
        let mut items = Vec::new();
        loop {
            self.skip();
            match self.peek() {
                None | Some(b']') => {
                    if self.peek() == Some(b']') {
                        self.i += 1;
                    }
                    break;
                }
                _ => {}
            }
            let val = self.value()?;
            items.push(val);
        }
        Some(Kv3::Arr(items))
    }

    fn quoted(&mut self) -> Option<String> {
        // Handle triple-quoted multiline strings `"""..."""`.
        if self.b[self.i..].starts_with(b"\"\"\"") {
            self.i += 3;
            let start = self.i;
            if let Some(end) = find_bytes(&self.b[self.i..], b"\"\"\"") {
                let s = String::from_utf8_lossy(&self.b[start..start + end]).into_owned();
                self.i += end + 3;
                return Some(s);
            }
            self.i = self.b.len();
            return Some(String::new());
        }
        self.i += 1; // '"'
        let mut out = String::new();
        while self.i < self.b.len() {
            let c = self.b[self.i];
            self.i += 1;
            if c == b'"' {
                return Some(out);
            }
            if c == b'\\' && self.i < self.b.len() {
                let next = self.b[self.i];
                self.i += 1;
                match next {
                    b'n' => out.push('\n'),
                    b't' => out.push('\t'),
                    other => out.push(other as char),
                }
            } else {
                out.push(c as char);
            }
        }
        Some(out)
    }

    fn bare_token(&mut self) -> String {
        let start = self.i;
        while self.i < self.b.len() {
            let c = self.b[self.i];
            if c.is_ascii_whitespace() || matches!(c, b'=' | b'{' | b'}' | b'[' | b']' | b',' | b':' | b'"') {
                break;
            }
            self.i += 1;
        }
        String::from_utf8_lossy(&self.b[start..self.i]).into_owned()
    }
}

fn find_bytes(haystack: &[u8], needle: &[u8]) -> Option<usize> {
    haystack.windows(needle.len()).position(|w| w == needle)
}

// ---------------------------------------------------------------- math & rng

fn s2_world_to_gltf(v: [f32; 3]) -> [f32; 3] {
    [v[1] * S2_SCALE, v[2] * S2_SCALE, v[0] * S2_SCALE]
}

fn mul(a: &Mat4, b: &Mat4) -> Mat4 {
    let mut out = [0.0; 16];
    for c in 0..4 {
        for r in 0..4 {
            out[c * 4 + r] = (0..4).map(|k| a[k * 4 + r] * b[c * 4 + k]).sum();
        }
    }
    out
}

fn quat_to_mat4(q: [f32; 4]) -> Mat4 {
    let len = (q[0] * q[0] + q[1] * q[1] + q[2] * q[2] + q[3] * q[3]).sqrt();
    if len < 1e-6 {
        return IDENTITY;
    }
    let (x, y, z, w) = (q[0] / len, q[1] / len, q[2] / len, q[3] / len);
    [
        1.0 - 2.0 * (y * y + z * z), 2.0 * (x * y + w * z),       2.0 * (x * z - w * y),       0.0,
        2.0 * (x * y - w * z),       1.0 - 2.0 * (x * x + z * z), 2.0 * (y * z + w * x),       0.0,
        2.0 * (x * z + w * y),       2.0 * (y * z - w * x),       1.0 - 2.0 * (x * x + y * y), 0.0,
        0.0,                         0.0,                         0.0,                         1.0,
    ]
}

fn transform_point(m: &Mat4, p: [f32; 3]) -> [f32; 3] {
    [
        m[0] * p[0] + m[4] * p[1] + m[8] * p[2] + m[12],
        m[1] * p[0] + m[5] * p[1] + m[9] * p[2] + m[13],
        m[2] * p[0] + m[6] * p[1] + m[10] * p[2] + m[14],
    ]
}

fn transform_dir(m: &Mat4, d: [f32; 3]) -> [f32; 3] {
    [
        m[0] * d[0] + m[4] * d[1] + m[8] * d[2],
        m[1] * d[0] + m[5] * d[1] + m[9] * d[2],
        m[2] * d[0] + m[6] * d[1] + m[10] * d[2],
    ]
}

fn sub(a: [f32; 3], b: [f32; 3]) -> [f32; 3] {
    [a[0] - b[0], a[1] - b[1], a[2] - b[2]]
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

fn len3(v: [f32; 3]) -> f32 {
    (v[0] * v[0] + v[1] * v[1] + v[2] * v[2]).sqrt()
}

fn normalize(v: [f32; 3]) -> [f32; 3] {
    let l = len3(v).max(1e-6);
    [v[0] / l, v[1] / l, v[2] / l]
}

fn rotate_around_axis(v: [f32; 3], axis: [f32; 3], angle: f32) -> [f32; 3] {
    let (c, s) = (angle.cos(), angle.sin());
    let kxv = cross(axis, v);
    let kdv = dot(axis, v);
    [
        v[0] * c + kxv[0] * s + axis[0] * kdv * (1.0 - c),
        v[1] * c + kxv[1] * s + axis[1] * kdv * (1.0 - c),
        v[2] * c + kxv[2] * s + axis[2] * kdv * (1.0 - c),
    ]
}

fn next_u64(state: &mut u64) -> u64 {
    let mut x = *state;
    x ^= x >> 12;
    x ^= x << 25;
    x ^= x >> 27;
    *state = x;
    x.wrapping_mul(0x2545_f491_4f6c_dd1d)
}

fn rand01(state: &mut u64) -> f32 {
    ((next_u64(state) >> 40) as f32) / ((1u32 << 24) as f32)
}

fn rand_range(state: &mut u64, lo: f32, hi: f32) -> f32 {
    if (hi - lo).abs() < 1e-6 {
        lo
    } else {
        lo + (hi - lo) * rand01(state)
    }
}

/// Exact Schlick bias used by Source 2 `C_OP_InterpolateRadius` (`decompile_2699.c` L206).
fn schlick_bias(u: f32, bias: f32) -> f32 {
    let b = bias.clamp(0.001, 0.999);
    let k = 1.0 / b - 2.0;
    let denom = k * (1.0 - u) + 1.0;
    if denom.abs() < 1e-6 {
        u
    } else {
        (u / denom).clamp(0.0, 1.0)
    }
}

/// Catmull-Rom spline interpolation matching Source 2 `C_OP_RenderRopes` (`decompile_2653.c`).
fn catmull_rom_f32(p0: f32, p1: f32, p2: f32, p3: f32, t: f32) -> f32 {
    let t2 = t * t;
    let t3 = t2 * t;
    0.5 * ((2.0 * p1)
        + (-p0 + p2) * t
        + (2.0 * p0 - 5.0 * p1 + 4.0 * p2 - p3) * t2
        + (-p0 + 3.0 * p1 - 3.0 * p2 + p3) * t3)
}

fn catmull_rom_vec3(p0: [f32; 3], p1: [f32; 3], p2: [f32; 3], p3: [f32; 3], t: f32) -> [f32; 3] {
    [
        catmull_rom_f32(p0[0], p1[0], p2[0], p3[0], t),
        catmull_rom_f32(p0[1], p1[1], p2[1], p3[1], t),
        catmull_rom_f32(p0[2], p1[2], p2[2], p3[2], t),
    ]
}

fn lattice_hash(x: i32, y: i32, z: i32, w: i32, salt: u32) -> f32 {
    let mut h = (x as u32).wrapping_mul(0x27d4_eb2d)
        ^ (y as u32).wrapping_mul(0x1656_67b1)
        ^ (z as u32).wrapping_mul(0x9e37_79b9)
        ^ (w as u32).wrapping_mul(0x85eb_ca6b)
        ^ salt.wrapping_mul(0xc2b2_ae35);
    h ^= h >> 15;
    h = h.wrapping_mul(0x2c1b_3c6d);
    h ^= h >> 12;
    h = h.wrapping_mul(0x297a_2d39);
    h ^= h >> 15;
    ((h >> 8) as f32) / ((1u32 << 24) as f32) * 2.0 - 1.0
}

fn value_noise4(x: f32, y: f32, z: f32, w: f32, salt: u32) -> f32 {
    let xi = x.floor() as i32;
    let yi = y.floor() as i32;
    let zi = z.floor() as i32;
    let wi = w.floor() as i32;
    let fx = x - xi as f32;
    let fy = y - yi as f32;
    let fz = z - zi as f32;
    let fw = w - wi as f32;
    let sx = fx * fx * (3.0 - 2.0 * fx);
    let sy = fy * fy * (3.0 - 2.0 * fy);
    let sz = fz * fz * (3.0 - 2.0 * fz);
    let sw = fw * fw * (3.0 - 2.0 * fw);

    let mut acc = 0.0f32;
    for dw in 0..=1 {
        let ww = if dw == 0 { 1.0 - sw } else { sw };
        for dz in 0..=1 {
            let wz = ww * if dz == 0 { 1.0 - sz } else { sz };
            for dy in 0..=1 {
                let wy = wz * if dy == 0 { 1.0 - sy } else { sy };
                let n0 = lattice_hash(xi, yi + dy, zi + dz, wi + dw, salt);
                let n1 = lattice_hash(xi + 1, yi + dy, zi + dz, wi + dw, salt);
                acc += wy * (n0 + (n1 - n0) * sx);
            }
        }
    }
    acc
}

/// Coherent 4D vector noise field for `C_OP_VectorNoise` (`0x18019b970`), returning `[-1, 1]^3`.
fn coherent_noise3(pos_s2: [f32; 3], time: f32, scale: f32) -> [f32; 3] {
    let px = pos_s2[0] * scale;
    let py = pos_s2[1] * scale;
    let pz = pos_s2[2] * scale;
    let pt = time * (scale * 12.0).clamp(0.25, 2.5);
    [
        value_noise4(px, py, pz, pt, 1),
        value_noise4(px + 31.7, py - 19.3, pz + 11.1, pt, 2),
        value_noise4(px - 13.4, py + 47.2, pz - 29.8, pt, 3),
    ]
}

fn rand_unit_vec3(state: &mut u64) -> [f32; 3] {
    let z = rand_range(state, -1.0, 1.0);
    let a = rand_range(state, 0.0, std::f32::consts::TAU);
    let r = (1.0 - z * z).max(0.0).sqrt();
    [r * a.cos(), z, r * a.sin()]
}
