//! Source 2 item ambient particle loader and CPU simulator for the 3D preview.
//!
//! Reads the hero/item `.vmdl_c` attachments (`MDAT`), `.vpcf_c` particle
//! definitions (`DATA`), `.vsnap_c` snapshots, and `.vtex_c` sprite textures
//! directly from Dota 2's `pak01_dir.vpk` in memory, then steps a lightweight real-time
//! particle simulation in glTF model space for the preview's OpenGL renderer.

use crate::kv3::Kv3;
use std::collections::{HashMap, HashSet};
use std::path::Path;

mod atlas;
mod batches;
mod compile;
mod cps;
mod loader;
mod math;
mod resolve;
mod sim;
#[cfg(test)]
mod test_scene;

pub use atlas::FxTextureData;
use compile::*;
use cps::*;
use loader::*;
pub use loader::{load_scene, resolve_model_particles};
use math::*;
pub use resolve::{resolve_effects, EffectSpec, PreviewFxItem};

pub const FX_VERTEX_FLOATS: usize = 14;

/// Source 2 inches -> glTF meters (same factor Source2Viewer-CLI uses).
const S2_SCALE: f32 = 0.0254;
const MAX_TOTAL_PARTICLES: usize = 16384;
const MAX_EMITTER_PARTICLES: usize = 4096;

pub use crate::math::Mat4;
use crate::math::{srgb_to_linear, S2_TO_GLTF_ROT};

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

type RopeRawPoint = ([f32; 3], f32, [f32; 3], f32, f32, f32, Option<[f32; 3]>);
type RopeSamplePoint = (
    [f32; 3],
    f32,
    [f32; 3],
    f32,
    bool,
    f32,
    f32,
    Option<[f32; 3]>,
);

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

/// One billboard/trail/rope quad emitted by [`FxScene::build_batches_into`] in glTF model space.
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
    pub depth_feather: Option<[f32; 2]>,
    pub depth_offset: [f32; 3],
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
            opt.as_ref()
                .and_then(|v| v.eval_at(cps, time))
                .unwrap_or(default)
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
            if let SpawnShape::Snapshot {
                points,
                normals,
                binding: Some(binding),
                ..
            } = &mut emitter.spawn.spawn_shape
            {
                skin_snapshot_into(
                    &binding.source,
                    rig,
                    binding.item_key.as_deref(),
                    true,
                    ordered_skin_keys,
                    points,
                    normals,
                );
                if emitter.snapshot_follow {
                    for p in &mut emitter.particles {
                        if let Some(index) = p.snapshot_index {
                            if let Some(&point) = points.get(index) {
                                p.pos = point;
                            }
                            if emitter.snapshot_follow_normals {
                                p.normal = normals.get(index).copied();
                            }
                        }
                    }
                }
            }
            for (&cp, driver) in &mut emitter.cps.drivers {
                let Some(value) = emitter.cps.cps.get_mut(cp).and_then(Option::as_mut) else {
                    continue;
                };
                let current = if driver.root {
                    lookup_bone(&rig.hero_bones, "root")
                        .or_else(|| lookup_bone(&rig.hero_bones, "root_0"))
                } else {
                    resolve_attachment_ordered(
                        &driver.name,
                        driver.item.as_deref(),
                        driver.prefer_hero,
                        rig,
                        attachments,
                        ordered_models,
                    )
                };
                if let Some(current) = current {
                    let offset = *driver.offset.get_or_insert_with(|| {
                        mul(&inverse_attachment(driver.initial), &value.mat)
                    });
                    value.mat = mul(&current, &offset);
                }
            }
        }
    }
    pub fn is_empty(&self) -> bool {
        self.emitters.is_empty()
    }

    #[cfg(test)]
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
            self.parent_samples_scratch
                .resize_with(self.emitters.len(), Vec::new);
        }
        for (e, buf) in self
            .emitters
            .iter()
            .zip(self.parent_samples_scratch.iter_mut())
        {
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
            if emitter.has_child_from_parent {
                if let Some(buf) = self.parent_samples_scratch.get_mut(idx) {
                    buf.clear();
                    buf.extend(
                        emitter
                            .particles
                            .iter()
                            .filter(|p| p.alpha > 0.01)
                            .map(|p| (p.pos, p.alpha)),
                    );
                }
            }
        }
    }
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
        let mut sink = TextureAtlasSink {
            pak: None,
            textures: &mut textures,
            tex_map: &mut tex_map,
        };
        let mut st = build_emitter(&kv, &CpBank::default(), &eff, &rig, None, &mut sink).unwrap();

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
        assert!(
            (st.particles[0].radius - expected_r).abs() < 1e-4,
            "radius={} expected={}",
            st.particles[0].radius,
            expected_r
        );
    }

    #[test]
    fn parent_particles_instantaneous_child_spawns_on_first_frame_and_waits_for_parent() {
        let parent_kv = Kv3::parse(
            r#"{
                m_nMaxParticles = 4
                m_flConstantLifespan = 2.0
                m_flConstantRadius = 5.0
                m_Emitters = [
                    { _class = "C_OP_InstantaneousEmitter" m_nParticlesToEmit = 2 }
                ]
                m_Initializers = [
                    { _class = "C_INIT_CreateWithinBox" m_vecMin = [0.0, 0.0, 0.0] m_vecMax = [0.0, 0.0, 0.0] }
                ]
                m_Renderers = [ { _class = "C_OP_RenderSprites" } ]
            }"#,
        )
        .unwrap();
        let child_kv = Kv3::parse(
            r#"{
                m_nMaxParticles = 4
                m_flConstantLifespan = 2.0
                m_flConstantRadius = 5.0
                m_Emitters = [
                    { _class = "C_OP_InstantaneousEmitter" m_nParticlesToEmit = 2 }
                ]
                m_Initializers = [
                    { _class = "C_INIT_CreateFromParentParticles" }
                ]
                m_Renderers = [ { _class = "C_OP_RenderSprites" } ]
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
        let mut sink = TextureAtlasSink {
            pak: None,
            textures: &mut textures,
            tex_map: &mut tex_map,
        };
        let mut parent =
            build_emitter(&parent_kv, &CpBank::default(), &eff, &rig, None, &mut sink).unwrap();
        parent.has_child_from_parent = true;
        let child = build_emitter(
            &child_kv,
            &CpBank::default(),
            &eff,
            &rig,
            Some(0),
            &mut sink,
        )
        .unwrap();
        let mut lonely = build_emitter(
            &child_kv,
            &CpBank::default(),
            &eff,
            &rig,
            Some(0),
            &mut sink,
        )
        .unwrap();

        // Direct step without parent particles must NOT latch Instantaneous emitter.
        let mut rng = 7u64;
        lonely.step(0.1, 0.1, &[], 64, &mut rng);
        assert!(lonely.particles.is_empty());
        lonely.step(0.1, 0.2, &[([0.0, 0.0, 0.0], 1.0)], 64, &mut rng);
        assert_eq!(lonely.particles.len(), 2);

        // Full scene step must populate parent samples before stepping the child on frame 1.
        let mut scene = FxScene {
            emitters: vec![parent, child],
            textures,
            rng: 7,
            ..FxScene::default()
        };
        scene.step(0.1);
        assert_eq!(scene.emitters[0].particles.len(), 2);
        assert_eq!(scene.emitters[1].particles.len(), 2);
    }
}
