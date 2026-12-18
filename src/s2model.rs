//! Native read-only Source 2 model (`.vmdl_c`), material (`.vmat_c`), texture
//! (`.vtex_c`), and idle animation (`ANIM`/`AGRP`) importer directly over Dota 2's
//! `pak01_dir.vpk`.
//!
//! Replaces `Source2Viewer-CLI` + glTF export for the 3D preview: parses
//! embedded `MBUF` and `MVTX`/`MIDX` meshes (including `meshopt` v0/v1
//! compression), decompresses Source 2 normal/tangent frames, decodes Frame 0
//! of the hero's `idle` animation, bone-merges wearables, extracts full Dota 2
//! `hero.vfx` material maps (`g_tColor`, `g_tNormal`, `g_tMasks1`, `g_tMasks2`,
//! `g_tDetail`) and `m_materialGroups` style swaps, and populates `ModelRig` for
//! the native particle engine (`preview_fx`).

use std::collections::HashMap;
use std::path::Path;
use std::sync::Arc;

use crate::kv3::Kv3;
use crate::math::{
    mul as mul_mat4, normalize_or, transform_dir as mul_dir, transform_point as mul_point, trs_mat4, Mat4, IDENTITY,
    S2_TO_GLTF_ROT,
};
use crate::preview_fx::ModelRig;
use crate::s2res::{self, norm_res, rd_f32, rd_i32, rd_u16, rd_u32, rd_u64, read_cstr_at, PakIndex, ResourceBlocks};

/// Source 2 inches -> glTF meters.
const S2_SCALE: f32 = 0.0254;

/// Inverse (transpose) of `S2_TO_GLTF_ROT`: `v_s2 = (v_gltf.z, v_gltf.x, v_gltf.y)`.
const GLTF_TO_S2_ROT: Mat4 = [
    0.0, 1.0, 0.0, 0.0,
    0.0, 0.0, 1.0, 0.0,
    1.0, 0.0, 0.0, 0.0,
    0.0, 0.0, 0.0, 1.0,
];

// ---------------------------------------------------------------- Public scene & material types

/// Decoded RGBA8 image (`[width, height]`, row-major RGBA).
pub type TexImage = ([usize; 2], Vec<u8>);

/// OpenGL upload format for a pooled 2D texture.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum TextureKind {
    Srgb,
    Linear,
    Lookup,
}

/// One unique decoded 2D texture in a scene's [`TexturePool`].
pub struct PooledTexture {
    pub kind: TextureKind,
    pub image: TexImage,
}

/// Deduplicated pool of decoded 2D textures and cubemaps shared across all draw calls in a scene.
#[derive(Default)]
pub struct TexturePool {
    pub textures: Vec<PooledTexture>,
    pub cubemaps: Vec<Arc<s2res::NativeCubemap>>,
    tex_keys: Vec<Option<(String, TextureKind)>>,
    cube_keys: Vec<Option<String>>,
    tex_index: HashMap<(String, TextureKind), Option<usize>>,
    cube_index: HashMap<String, Option<usize>>,
}

impl TexturePool {
    /// Decodes a VPK `.vtex_c` texture once per `(normalized_path, is_normal, kind)` and returns its pool index.
    pub fn intern_texture(
        &mut self,
        pak: &mut PakIndex,
        tex_key: &str,
        kind: TextureKind,
        is_normal: bool,
    ) -> Option<usize> {
        let norm = norm_res(tex_key);
        if norm.is_empty() {
            return None;
        }
        let cache_name = if is_normal { format!("n:{norm}") } else { norm.clone() };
        let key = (cache_name, kind);
        if let Some(&cached) = self.tex_index.get(&key) {
            return cached;
        }
        let vtex_c = format!("{norm}_c");
        let mut decoded = pak.read(&vtex_c).and_then(|b| s2res::decode_vtex_rgba(&b));
        if is_normal {
            if let Some((_, ref mut rgba)) = decoded {
                unpack_dxt5nm_if_needed(rgba);
            }
        }
        let idx = decoded.map(|image| {
            let idx = self.textures.len();
            self.textures.push(PooledTexture { kind, image });
            self.tex_keys.push(Some(key.clone()));
            idx
        });
        self.tex_index.insert(key, idx);
        idx
    }

    /// Decodes a VPK `.vtex_c` cubemap once per normalized path and returns its pool index.
    pub fn intern_cubemap(&mut self, pak: &mut PakIndex, path: &str) -> Option<usize> {
        let norm = norm_res(path);
        if norm.is_empty() {
            return None;
        }
        if let Some(&cached) = self.cube_index.get(&norm) {
            return cached;
        }
        let vtex_c = format!("{norm}_c");
        let decoded = pak.read(&vtex_c).and_then(|blob| s2res::decode_vtex_cubemap(&blob)).map(Arc::new);
        let idx = decoded.map(|cube| {
            let idx = self.cubemaps.len();
            self.cubemaps.push(cube);
            self.cube_keys.push(Some(norm.clone()));
            idx
        });
        self.cube_index.insert(norm, idx);
        idx
    }

    /// Inserts a derived/mutated texture (e.g. prismatic tint or brightened particle mesh) as a new pool entry.
    pub fn push_unique_texture(&mut self, kind: TextureKind, image: TexImage) -> usize {
        let idx = self.textures.len();
        self.textures.push(PooledTexture { kind, image });
        self.tex_keys.push(None);
        idx
    }

    /// Merges `other` into `self`, deduplicating keyed textures/cubemaps and remapping indices on `parts`.
    pub fn merge_from(&mut self, other: TexturePool, parts: &mut [NativePart]) {
        let mut tex_remap = Vec::with_capacity(other.textures.len());
        for (tex, key_opt) in other.textures.into_iter().zip(other.tex_keys) {
            let dst = if let Some(key) = key_opt {
                if let Some(Some(existing)) = self.tex_index.get(&key).copied() {
                    existing
                } else {
                    let idx = self.textures.len();
                    self.textures.push(tex);
                    self.tex_keys.push(Some(key.clone()));
                    self.tex_index.insert(key, Some(idx));
                    idx
                }
            } else {
                let idx = self.textures.len();
                self.textures.push(tex);
                self.tex_keys.push(None);
                idx
            };
            tex_remap.push(dst);
        }

        let mut cube_remap = Vec::with_capacity(other.cubemaps.len());
        for (cube, key_opt) in other.cubemaps.into_iter().zip(other.cube_keys) {
            let dst = if let Some(key) = key_opt {
                if let Some(Some(existing)) = self.cube_index.get(&key).copied() {
                    existing
                } else {
                    let idx = self.cubemaps.len();
                    self.cubemaps.push(cube);
                    self.cube_keys.push(Some(key.clone()));
                    self.cube_index.insert(key, Some(idx));
                    idx
                }
            } else {
                let idx = self.cubemaps.len();
                self.cubemaps.push(cube);
                self.cube_keys.push(None);
                idx
            };
            cube_remap.push(dst);
        }

        let map_tex = |slot: &mut Option<usize>| {
            *slot = slot.and_then(|i| tex_remap.get(i).copied());
        };
        for p in parts {
            map_tex(&mut p.color_tex);
            map_tex(&mut p.normal_tex);
            map_tex(&mut p.masks1_tex);
            map_tex(&mut p.masks2_tex);
            map_tex(&mut p.detail_tex);
            map_tex(&mut p.detail2_tex);
            map_tex(&mut p.specular_warp_tex);
            map_tex(&mut p.diffuse_warp_tex);
            map_tex(&mut p.fresnel_warp_tex);
            p.env_map = p.env_map.and_then(|i| cube_remap.get(i).copied());
        }
    }

    /// Removes 2D textures no longer referenced by `parts` and remaps all part texture indices.
    pub fn compact_unused(&mut self, parts: &mut [NativePart]) {
        if self.textures.is_empty() {
            return;
        }
        let mut used = vec![false; self.textures.len()];
        let mark = |slot: Option<usize>, used: &mut [bool]| {
            if let Some(i) = slot {
                if let Some(u) = used.get_mut(i) {
                    *u = true;
                }
            }
        };
        for p in parts.iter() {
            mark(p.color_tex, &mut used);
            mark(p.normal_tex, &mut used);
            mark(p.masks1_tex, &mut used);
            mark(p.masks2_tex, &mut used);
            mark(p.detail_tex, &mut used);
            mark(p.detail2_tex, &mut used);
            mark(p.specular_warp_tex, &mut used);
            mark(p.diffuse_warp_tex, &mut used);
            mark(p.fresnel_warp_tex, &mut used);
        }
        if used.iter().all(|&u| u) {
            return;
        }
        let mut remap = vec![None; self.textures.len()];
        let mut new_textures = Vec::with_capacity(self.textures.len());
        let mut new_keys = Vec::with_capacity(self.tex_keys.len());
        let old_textures = std::mem::take(&mut self.textures);
        let old_keys = std::mem::take(&mut self.tex_keys);
        for ((idx, tex), key_opt) in old_textures.into_iter().enumerate().zip(old_keys) {
            if used[idx] {
                let dst = new_textures.len();
                remap[idx] = Some(dst);
                new_textures.push(tex);
                new_keys.push(key_opt);
            }
        }
        self.textures = new_textures;
        self.tex_keys = new_keys;
        self.tex_index.retain(|_, val| match val {
            None => true,
            Some(old_idx) => {
                if let Some(new_idx) = remap.get(*old_idx).copied().flatten() {
                    *old_idx = new_idx;
                    true
                } else {
                    false
                }
            }
        });
        let map_tex = |slot: &mut Option<usize>| {
            *slot = slot.and_then(|i| remap.get(i).copied().flatten());
        };
        for p in parts {
            map_tex(&mut p.color_tex);
            map_tex(&mut p.normal_tex);
            map_tex(&mut p.masks1_tex);
            map_tex(&mut p.masks2_tex);
            map_tex(&mut p.detail_tex);
            map_tex(&mut p.detail2_tex);
            map_tex(&mut p.specular_warp_tex);
            map_tex(&mut p.diffuse_warp_tex);
            map_tex(&mut p.fresnel_warp_tex);
        }
    }
}

pub const VERTEX_FLOATS: usize = 12;

/// Dota 2 `hero.vfx` material parameters parsed directly from `.vmat_c`.
#[derive(Clone, Debug)]
pub struct HeroMaterialParams {
    pub render_backfaces: bool,
    /// Fully cloaked source geometry still supplies bones and particle surfaces.
    pub fully_cloaked: bool,
    /// Native hero shader declarations that are independent of texture presence.
    pub shader_floats: Vec<(&'static str, f32)>,
    pub shader_vectors: Vec<(&'static str, [f32; 3])>,
    pub shader_flags: Vec<(&'static str, i32)>,
    pub alpha_cutoff: f32,
    pub self_illum_blend_to_full: f32,
    pub bloom_scale: f32,
    pub bloom_shift: f32,
    pub bloom_color: [f32; 3],
    pub spec_scale: f32,
    pub spec_exp: f32,
    pub spec_color: [f32; 3],
    pub rim_scale: f32,
    pub rim_color: [f32; 3],
    pub ambient_scale: f32,
    pub detail_scale: [f32; 2],
    pub detail_scroll: [f32; 2],
    pub detail_blend: f32,
    pub detail_blend_to_full: f32,
    pub detail_mode: i32,
    pub metal_blend_to_full: f32,
    pub tint_by_base_blend: f32,
    pub tint_color: [f32; 3],
    pub opacity_scale: f32,
    pub shadow_bias: f32,
    pub tex_coord_scale: [f32; 2],
    pub tex_coord_offset: [f32; 2],
    pub additive: bool,
    pub translucent: bool,
    pub color_warp: bool,
}

pub const DEFAULT_SHADER_FLOATS: [(&str, f32); 12] = [
    ("u_spec_blend_to_full", 0.0),
    ("u_spec_exp_blend_to_full", 0.0),
    ("u_env_blend_to_full", 0.0),
    ("u_diffuse_warp_blend_to_full", 0.0),
    ("u_illumination_scale", 1.0),
    ("u_world_illumination_scale", 1.0),
    ("u_fresnel_modulates_alpha", 0.0),
    ("u_premultiplied_alpha", 0.0),
    ("u_alpha_angle_power", 1.0),
    ("u_cube_map_scale", 1.0),
    ("u_cube_mask_by_metalness", 0.0),
    ("u_detail2_blend", 0.0),
];

pub const DEFAULT_SHADER_VECTORS: [(&str, [f32; 3]); 4] = [
    ("u_detail_tint", [1.0, 1.0, 1.0]),
    ("u_detail2_scale", [1.0, 1.0, 0.0]),
    ("u_detail2_scroll", [0.0, 0.0, 0.0]),
    ("u_detail2_tint", [1.0, 1.0, 1.0]),
];

pub const DEFAULT_SHADER_FLAGS: [(&str, i32); 6] = [
    ("u_diffuse_warp_mask_selects_row", 1),
    ("u_diffuse_warp_shadows_after", 0),
    ("u_tint_self_illum", 0),
    ("u_tint_affects_lighting", 0),
    ("u_alpha_angle_enabled", 0),
    ("u_detail2_mode", 0),
];

impl Default for HeroMaterialParams {
    fn default() -> Self {
        Self {
            render_backfaces: false,
            fully_cloaked: false,
            shader_floats: DEFAULT_SHADER_FLOATS.to_vec(),
            shader_vectors: DEFAULT_SHADER_VECTORS.to_vec(),
            shader_flags: DEFAULT_SHADER_FLAGS.to_vec(),
            alpha_cutoff: 0.0,
            self_illum_blend_to_full: 0.0,
            bloom_scale: 0.0,
            bloom_shift: 0.0,
            bloom_color: [1.0, 1.0, 1.0],
            spec_scale: 1.0,
            spec_exp: 32.0,
            spec_color: [1.0, 1.0, 1.0],
            rim_scale: 1.0,
            rim_color: [1.0, 1.0, 1.0],
            ambient_scale: 1.0,
            detail_scale: [1.0, 1.0],
            detail_scroll: [0.0, 0.0],
            detail_blend: 0.0,
            detail_blend_to_full: 0.0,
            detail_mode: 0,
            metal_blend_to_full: 0.0,
            tint_by_base_blend: 0.0,
            tint_color: [1.0, 1.0, 1.0],
            opacity_scale: 1.0,
            shadow_bias: 1.0,
            tex_coord_scale: [1.0, 1.0],
            tex_coord_offset: [0.0, 0.0],
            additive: false,
            translucent: false,
            color_warp: false,
        }
    }
}

/// One skinned mesh draw call ready for OpenGL upload.
pub struct NativePart {
    /// Interleaved position (3), normal (3), uv (2), tangent/sign (4).
    pub vertices: Vec<f32>,
    /// Unposed vertices and influences for GPU animation; `vertices` retains the
    /// initial posed geometry for bounds and particle surface sampling.
    pub skin: Option<NativeSkin>,
    pub indices: Vec<u32>,
    pub color_tex: Option<usize>,
    pub normal_tex: Option<usize>,
    pub masks1_tex: Option<usize>,
    pub masks2_tex: Option<usize>,
    pub detail_tex: Option<usize>,
    pub detail2_tex: Option<usize>,
    pub specular_warp_tex: Option<usize>,
    pub diffuse_warp_tex: Option<usize>,
    pub fresnel_warp_tex: Option<usize>,
    pub env_map: Option<usize>,
    pub mat: HeroMaterialParams,
}

/// Complete assembled hero + wearables scene loaded natively from `pak01_dir.vpk`.
pub struct NativeScene {
    pub parts: Vec<NativePart>,
    pub textures: TexturePool,
    pub min: [f32; 3],
    pub max: [f32; 3],
    pub rig: ModelRig,
    pub animator: NativeAnimator,
}

impl NativeScene {
    pub fn set_entity_scale(&mut self, scale: f32) {
        if !scale.is_finite() || scale<=0.0 { return; }
        let factor=scale/self.animator.entity_scale.max(0.0001);
        self.animator.entity_scale=scale;
        self.rig.entity_scale=scale;
        for part in &mut self.parts {
            for v in part.vertices.chunks_exact_mut(VERTEX_FLOATS) { for x in &mut v[..3] { *x*=factor; } }
            if let Some(skin)=&mut part.skin { skin.palette.entity_scale=scale; }
        }
        for k in 0..3 { self.min[k]*=factor; self.max[k]*=factor; }
        for map in [&mut self.rig.hero_bones,&mut self.rig.hero_skin_mats] {
            for m in map.values_mut() { *m=scale_entity_matrix(*m,factor); }
        }
        for maps in [&mut self.rig.item_bones,&mut self.rig.item_skin_mats] {
            for map in maps.values_mut() { for m in map.values_mut() { *m=scale_entity_matrix(*m,factor); } }
        }
        for p in &mut self.rig.hero_points { for x in p { *x*=factor; } }
        for points in self.rig.item_points.values_mut() { for p in points { for x in p { *x*=factor; } } }
    }

    /// Apply `PortraitHeroRotation` (Source 2 QAngle `[pitch, yaw, roll]` in degrees)
    /// to hero and wearable geometry, bounds, skinning palettes, and rig anchors
    /// without rotating the world-space pedestal or portrait camera/lights.
    pub fn set_hero_rotation(&mut self, angles_s2: [f32; 3]) {
        if angles_s2.iter().any(|a| !a.is_finite()) {
            return;
        }
        let r_s2 = if angles_s2.iter().all(|a| a.abs() < 1e-6) {
            IDENTITY
        } else {
            qangle_matrix_s2(angles_s2)
        };
        let prev = self.animator.hero_rot_s2;
        // Orthogonal transpose = inverse of previous rotation, making repeated calls idempotent.
        let prev_inv = [
            prev[0], prev[4], prev[8], 0.0,
            prev[1], prev[5], prev[9], 0.0,
            prev[2], prev[6], prev[10], 0.0,
            0.0, 0.0, 0.0, 1.0,
        ];
        let delta_s2 = mul_mat4(&r_s2, &prev_inv);
        if (delta_s2[0] - 1.0).abs() < 1e-6
            && (delta_s2[5] - 1.0).abs() < 1e-6
            && (delta_s2[10] - 1.0).abs() < 1e-6
        {
            return;
        }
        let r_gltf = mul_mat4(&mul_mat4(&S2_TO_GLTF_ROT, &delta_s2), &GLTF_TO_S2_ROT);
        self.animator.hero_rot_s2 = r_s2;
        let (prev_min, prev_max) = (self.min, self.max);
        self.min = [f32::MAX; 3];
        self.max = [f32::MIN; 3];
        for part in &mut self.parts {
            for v in part.vertices.chunks_exact_mut(VERTEX_FLOATS) {
                let p = mul_point(&r_gltf, [v[0], v[1], v[2]]);
                let n = normalize_or(mul_dir(&r_gltf, [v[3], v[4], v[5]]), [0.0, 1.0, 0.0]);
                let t = mul_dir(&r_gltf, [v[8], v[9], v[10]]);
                v[0..3].copy_from_slice(&p);
                v[3..6].copy_from_slice(&n);
                v[8..11].copy_from_slice(&t);
                for k in 0..3 {
                    if p[k].is_finite() {
                        self.min[k] = self.min[k].min(p[k]);
                        self.max[k] = self.max[k].max(p[k]);
                    }
                }
            }
            if let Some(skin) = &mut part.skin {
                skin.palette.hero_rot_s2 = r_s2;
            }
        }
        if self.min[0] > self.max[0] {
            self.min = prev_min;
            self.max = prev_max;
        }
        for map in [&mut self.rig.hero_bones, &mut self.rig.hero_skin_mats] {
            for m in map.values_mut() {
                *m = mul_mat4(&r_gltf, m);
            }
        }
        for maps in [&mut self.rig.item_bones, &mut self.rig.item_skin_mats] {
            for map in maps.values_mut() {
                for m in map.values_mut() {
                    *m = mul_mat4(&r_gltf, m);
                }
            }
        }
        for p in &mut self.rig.hero_points {
            *p = mul_point(&r_gltf, *p);
        }
        for points in self.rig.item_points.values_mut() {
            for p in points {
                *p = mul_point(&r_gltf, *p);
            }
        }
    }
}

fn qangle_matrix_s2(angles: [f32; 3]) -> Mat4 {
    let (sp, cp) = angles[0].to_radians().sin_cos();
    let (sy, cy) = angles[1].to_radians().sin_cos();
    let (sr, cr) = angles[2].to_radians().sin_cos();
    let fwd = [cp * cy, cp * sy, -sp];
    let left = [sr * sp * cy - cr * sy, sr * sp * sy + cr * cy, sr * cp];
    let up = [cr * sp * cy + sr * sy, cr * sp * sy - sr * cy, cr * cp];
    [
        fwd[0], fwd[1], fwd[2], 0.0,
        left[0], left[1], left[2], 0.0,
        up[0], up[1], up[2], 0.0,
        0.0, 0.0, 0.0, 1.0,
    ]
}

fn scale_entity_matrix(mut matrix: Mat4, scale: f32) -> Mat4 {
    for column in 0..4 { for row in 0..3 { matrix[column*4+row]*=scale; } }
    matrix
}

pub struct NativeSkin {
    pub vertices: Vec<f32>,
    /// Four palette indices followed by four normalized weights per vertex.
    pub influences: Vec<f32>,
    pub palette: SkinPalette,
}

#[derive(Clone)]
pub struct SkinPalette {
    pub rig: usize,
    entity_scale: f32,
    hero_rot_s2: Mat4,
    bones: Vec<(Option<usize>, Mat4)>,
}

impl SkinPalette {
    pub fn matrices(&self, worlds: &[Vec<Mat4>]) -> Vec<Mat4> {
        let mut out = Vec::with_capacity(self.bones.len());
        self.fill_matrices(worlds, &mut out);
        out
    }

    pub fn fill_matrices(&self, worlds: &[Vec<Mat4>], out: &mut Vec<Mat4>) {
        out.clear();
        out.reserve(self.bones.len());
        let rig_worlds = worlds.get(self.rig);
        for (index, inverse_bind) in &self.bones {
            let skin = index
                .and_then(|i| rig_worlds?.get(i))
                .map(|world| mul_mat4(world, inverse_bind))
                .unwrap_or(IDENTITY);
            let skin = mul_mat4(&self.hero_rot_s2, &skin);
            out.push(scale_entity_matrix(
                mul_mat4(&mul_mat4(&S2_TO_GLTF_ROT, &scale_mat4_translation(&skin, S2_SCALE)), &GLTF_TO_S2_ROT),
                self.entity_scale,
            ));
        }
    }
}

pub struct NativeAnimator {
    rigs: Vec<AnimatedRig>,
    rate: f32,
    cycle: f32,
    entity_scale: f32,
    hero_rot_s2: Mat4,
}

impl Default for NativeAnimator {
    fn default() -> Self { Self { rigs:Vec::new(),rate:1.0,cycle:0.0,entity_scale:1.0,hero_rot_s2:IDENTITY } }
}

struct AnimatedRig {
    model: Option<String>,
    skeleton: Skeleton,
    clip: Option<AnimationClip>,
    /// Precomputed wearable-bone -> hero-bone index mapping for bone merging without per-frame string lookups.
    hero_merge: Vec<Option<usize>>,
    posed_world: Vec<Mat4>,
    posed_done: Vec<bool>,
    skin_mats: Vec<Mat4>,
}

struct AnimationFrame {
    positions: Vec<[f32; 3]>,
    rotations: Vec<[f32; 4]>,
}

struct AnimationClip {
    fps: f32,
    frames: Vec<AnimationFrame>,
    matched_activity: bool,
}

impl NativeAnimator {
    pub fn set_playback(&mut self, rate: f32, cycle: f32) {
        self.rate = if rate.is_finite() { rate.clamp(0.0,16.0) } else { 1.0 };
        self.cycle = if cycle.is_finite() { cycle.rem_euclid(1.0) } else { 0.0 };
    }
    pub fn is_animated(&self) -> bool {
        self.rate != 0.0 && self.rigs.iter().any(|r| r.clip.as_ref().is_some_and(|c| c.frames.len() > 1))
    }

    /// Loads a `C_OP_RenderModels` particle mesh and skins it rigidly to `bone_name` on the hero rig.
    #[allow(clippy::too_many_arguments)]
    pub fn build_particle_model(
        &self,
        pak: &Path,
        model_path: &str,
        bone_name: &str,
        attach_pos_s2: [f32; 3],
        attach_rot_s2: [f32; 4],
        euler_s2: [f32; 3],
        scale: f32,
        color: [f32; 3],
    ) -> (Vec<NativePart>, TexturePool) {
        let Some(hero_rig) = self.rigs.first() else {
            return (Vec::new(), TexturePool::default());
        };
        let bone_key = bone_name.to_ascii_lowercase();
        let Some(bone_idx) = hero_rig.skeleton.names.iter().position(|n| n == &bone_key) else {
            return (Vec::new(), TexturePool::default());
        };
        let Ok(mut loaded) = load_native_scene(
            pak,
            &[model_path.to_string()],
            &HashMap::new(),
            false,
            None,
            &[],
            &|_| {},
        ) else {
            return (Vec::new(), TexturePool::default());
        };
        let att_mat = trs_mat4(attach_pos_s2, attach_rot_s2);
        let rot_mat = qangle_matrix_s2(euler_s2);
        let scale_mat: Mat4 = [
            scale, 0.0, 0.0, 0.0,
            0.0, scale, 0.0, 0.0,
            0.0, 0.0, scale, 0.0,
            0.0, 0.0, 0.0, 1.0,
        ];
        let local_s2 = mul_mat4(&mul_mat4(&att_mat, &rot_mat), &scale_mat);
        let palette = SkinPalette {
            rig: 0,
            entity_scale: self.entity_scale,
            hero_rot_s2: self.hero_rot_s2,
            bones: vec![(Some(bone_idx), local_s2)],
        };
        let mut brightened: HashMap<usize, usize> = HashMap::new();
        let mut out = Vec::with_capacity(loaded.parts.len());
        for mut part in loaded.parts {
            let raw_verts = part
                .skin
                .take()
                .map(|s| s.vertices)
                .unwrap_or_else(|| part.vertices.clone());
            let vcount = raw_verts.len() / VERTEX_FLOATS;
            let mut influences = vec![0.0f32; vcount * 8];
            for i in 0..vcount {
                influences[i * 8 + 4] = 1.0;
            }
            part.skin = Some(NativeSkin {
                vertices: raw_verts,
                influences,
                palette: palette.clone(),
            });
            part.mat.additive = true;
            part.mat.render_backfaces = true;
            part.mat.self_illum_blend_to_full = 1.0;
            part.mat.tint_color = color;
            part.mat.bloom_scale = part.mat.bloom_scale.max(1.8);
            part.mat.bloom_color = color;
            if let Some(orig_idx) = part.color_tex {
                let bright_idx = *brightened.entry(orig_idx).or_insert_with(|| {
                    let mut image = loaded.textures.textures[orig_idx].image.clone();
                    for px in image.1.chunks_exact_mut(4) {
                        px[0] = ((px[0] as f32 * 2.1).min(255.0)) as u8;
                        px[1] = ((px[1] as f32 * 2.1).min(255.0)) as u8;
                        px[2] = ((px[2] as f32 * 2.1).min(255.0)) as u8;
                    }
                    loaded.textures.push_unique_texture(TextureKind::Srgb, image)
                });
                part.color_tex = Some(bright_idx);
            }
            if let Some((_, val)) = part.mat.shader_floats.iter_mut().find(|(k, _)| *k == "u_illumination_scale") {
                *val = val.max(2.2);
            } else {
                part.mat.shader_floats.push(("u_illumination_scale", 2.2));
            }
            if let Some((_, flag)) = part.mat.shader_flags.iter_mut().find(|(k, _)| *k == "u_tint_self_illum") {
                *flag = 1;
            } else {
                part.mat.shader_flags.push(("u_tint_self_illum", 1));
            }
            out.push(part);
        }
        if !brightened.is_empty() {
            loaded.textures.compact_unused(&mut out);
        }
        (out, loaded.textures)
    }

    /// Evaluate only bones on the CPU. The mesh remains on the GPU, including
    /// wearable bone merges, so animation does not reupload all hero vertices.
    pub fn sample(&mut self, time: f32, rig: &mut ModelRig) -> Vec<Vec<Mat4>> {
        let mut hero_cycle: Option<f32> = None;
        let mut worlds: Vec<Vec<Mat4>> = Vec::with_capacity(self.rigs.len());
        for (rig_idx, r) in self.rigs.iter_mut().enumerate() {
            if let Some(clip) = &r.clip {
                let dur = clip.duration();
                if r.model.is_none() {
                    if clip.frames.len() > 1 && dur > 1e-6 {
                        let t = if time.is_finite() { time.max(0.0) * self.rate } else { 0.0 };
                        let phase = (t / dur + self.cycle).rem_euclid(1.0);
                        hero_cycle = Some(phase);
                        clip.sample_phase(phase, &mut r.skeleton);
                    } else {
                        clip.sample(0.0, &mut r.skeleton);
                    }
                } else if clip.matched_activity && clip.frames.len() > 1 {
                    if let Some(phase) = hero_cycle {
                        // Sync wearable loop cycle to hero's normalized m_flCycle when both match the activity.
                        clip.sample_phase(phase, &mut r.skeleton);
                    } else {
                        clip.sample(time * self.rate + dur * self.cycle, &mut r.skeleton);
                    }
                } else {
                    clip.sample(time * self.rate + dur * self.cycle, &mut r.skeleton);
                }
            }
            let hero_world = (rig_idx > 0).then(|| worlds[0].as_slice());
            compute_skeleton_matrices_indexed(
                &r.skeleton,
                hero_world,
                &r.hero_merge,
                &mut r.posed_world,
                &mut r.posed_done,
                &mut r.skin_mats,
            );
            let (bones_map, skin_map) = if let Some(key) = &r.model {
                let bones = match rig.item_bones.get_mut(key) {
                    Some(m) => m,
                    None => rig.item_bones.entry(key.clone()).or_insert_with(|| HashMap::with_capacity(r.skeleton.names.len())),
                };
                let skins = match rig.item_skin_mats.get_mut(key) {
                    Some(m) => m,
                    None => rig.item_skin_mats.entry(key.clone()).or_insert_with(|| HashMap::with_capacity(r.skeleton.names.len())),
                };
                (bones, skins)
            } else {
                (&mut rig.hero_bones, &mut rig.hero_skin_mats)
            };
            for (i, name) in r.skeleton.names.iter().enumerate() {
                let posed_rot = mul_mat4(&self.hero_rot_s2, &r.posed_world[i]);
                let skin_rot = mul_mat4(&self.hero_rot_s2, &r.skin_mats[i]);
                let bone_m = scale_entity_matrix(
                    mul_mat4(&S2_TO_GLTF_ROT, &scale_mat4_translation(&posed_rot, S2_SCALE)),
                    self.entity_scale,
                );
                let skin_m = scale_entity_matrix(
                    mul_mat4(&mul_mat4(&S2_TO_GLTF_ROT, &scale_mat4_translation(&skin_rot, S2_SCALE)), &GLTF_TO_S2_ROT),
                    self.entity_scale,
                );
                if let Some(slot) = bones_map.get_mut(name) {
                    *slot = bone_m;
                } else {
                    bones_map.insert(name.clone(), bone_m);
                }
                if let Some(slot) = skin_map.get_mut(name) {
                    *slot = skin_m;
                } else {
                    skin_map.insert(name.clone(), skin_m);
                }
            }
            worlds.push(r.posed_world.clone());
        }
        worlds
    }
}

impl AnimationClip {
    fn duration(&self) -> f32 {
        if self.frames.len() <= 1 || self.fps <= 0.0 {
            0.0
        } else {
            self.frames.len().saturating_sub(1) as f32 / self.fps
        }
    }

    fn sample_phase(&self, phase: f32, skeleton: &mut Skeleton) {
        if self.frames.is_empty() { return; }
        let cycle = self.frames.len().saturating_sub(1).max(1) as f32;
        let frame = if phase.is_finite() { phase.rem_euclid(1.0) * cycle } else { 0.0 };
        let first = (frame.floor() as usize).min(self.frames.len() - 1);
        let second = (first + 1).min(self.frames.len() - 1);
        let t = frame.fract();
        for i in 0..skeleton.names.len() {
            let a = &self.frames[first];
            let b = &self.frames[second];
            skeleton.pose_pos[i] = std::array::from_fn(|k| a.positions[i][k] + (b.positions[i][k]-a.positions[i][k])*t);
            skeleton.pose_rot[i] = slerp_quat(a.rotations[i], b.rotations[i], t);
        }
    }

    fn sample(&self, time: f32, skeleton: &mut Skeleton) {
        if self.frames.is_empty() { return; }
        // Source clips duplicate their first key at the last frame of a loop.
        let cycle = self.frames.len().saturating_sub(1).max(1);
        let frame = if time.is_finite() { (time.max(0.0)*self.fps).rem_euclid(cycle as f32) } else { 0.0 };
        let first = (frame.floor() as usize).min(self.frames.len() - 1);
        let second = (first+1).min(self.frames.len()-1);
        let t = frame.fract();
        for i in 0..skeleton.names.len() {
            let a = &self.frames[first];
            let b = &self.frames[second];
            skeleton.pose_pos[i] = std::array::from_fn(|k| a.positions[i][k] + (b.positions[i][k]-a.positions[i][k])*t);
            skeleton.pose_rot[i] = slerp_quat(a.rotations[i], b.rotations[i], t);
        }
    }
}

fn slerp_quat(a: [f32; 4], mut b: [f32; 4], t: f32) -> [f32; 4] {
    let mut dot: f32 = a.iter().zip(b).map(|(x,y)| x*y).sum();
    if dot < 0.0 { b = b.map(|x| -x); dot = -dot; }
    if dot > 0.9995 { return norm_quat(std::array::from_fn(|i| a[i]+(b[i]-a[i])*t)); }
    let theta = dot.clamp(-1.0,1.0).acos();
    let inv = 1.0/theta.sin();
    let wa = ((1.0-t)*theta).sin()*inv;
    let wb = (t*theta).sin()*inv;
    norm_quat(std::array::from_fn(|i| a[i]*wa+b[i]*wb))
}

/// Loads all models natively from `pak01_dir.vpk` (posing the hero body with
/// Frame 0 of its `idle` animation when `hero` is true, bone-merging wearables,
/// applying item style material groups, and decoding `hero.vfx` materials/textures).
pub fn load_native_scene(
    pak_path: &Path,
    models: &[String],
    model_styles: &HashMap<String, u32>,
    hero: bool,
    activity: Option<&str>,
    activity_modifiers: &[String],
    step: &dyn Fn(&'static str),
) -> Result<NativeScene, String> {
    if models.is_empty() {
        return Err(crate::tr!("нет моделей для загрузки", "no models to load").into());
    }
    step(crate::tr!("Чтение моделей из игры…", "Reading models from the game…"));

    s2res::with_cached_pak(pak_path, |pak| {
        load_native_scene_with_pak(pak, models, model_styles, hero, activity, activity_modifiers, step)
    })
    .ok_or_else(|| {
        crate::trf!(
            "не удалось открыть {}",
            "could not open {}",
            pak_path.display()
        )
    })?
}

pub fn load_native_scene_with_pak(
    pak: &mut PakIndex,
    models: &[String],
    model_styles: &HashMap<String, u32>,
    hero: bool,
    activity: Option<&str>,
    activity_modifiers: &[String],
    step: &dyn Fn(&'static str),
) -> Result<NativeScene, String> {
    let mut parts: Vec<NativePart> = Vec::new();
    let mut textures = TexturePool::default();
    let mut min = [f32::MAX; 3];
    let mut max = [f32::MIN; 3];
    let mut rig = ModelRig::default();
    let mut animator = NativeAnimator::default();

    let mut hero_bones_s2: Option<HashMap<String, Mat4>> = None;
    let mut hero_bone_indices: HashMap<String, usize> = HashMap::new();
    let mut mat_cache: HashMap<String, ParsedMaterial> = HashMap::new();
    let mut loaded = 0usize;
    let mut hero_material_group = None;

    for (n, raw_path) in models.iter().enumerate() {
        let key = norm_res(raw_path);
        let vmdl_path = format!("{key}_c");
        let Some(blob) = pak.read(&vmdl_path) else {
            continue;
        };
        if n == 0 && hero {
            step(crate::tr!("Сборка героя и стойки…", "Building hero and idle stance…"));
        } else if n == 1 {
            step(crate::tr!("Сборка предметов и материалов…", "Building items and materials…"));
        }

        let style = model_styles.get(&key).copied();
        let start_parts = parts.len();
        let merge_ref = if n == 0 { None } else { hero_bones_s2.as_ref() };

        let Some(model_rig) = load_single_vmdl(
            pak,
            &blob,
            hero.then_some(activity.unwrap_or("ACT_DOTA_LOADOUT")),
            activity_modifiers,
            style,
            hero_material_group.as_deref(),
            merge_ref,
            &mut mat_cache,
            &mut textures,
            &mut parts,
            &mut min,
            &mut max,
        ) else {
            continue;
        };

        loaded += 1;
        for part in &mut parts[start_parts..] {
            if let Some(skin) = &mut part.skin { skin.palette.rig = animator.rigs.len(); }
        }
        let hero_merge: Vec<Option<usize>> = if n == 0 {
            for (bi, name) in model_rig.skeleton.names.iter().enumerate() {
                hero_bone_indices.insert(name.clone(), bi);
            }
            Vec::new()
        } else {
            model_rig
                .skeleton
                .names
                .iter()
                .map(|name| hero_bone(&hero_bone_indices, name).copied())
                .collect()
        };
        let bone_count = model_rig.skeleton.names.len();
        animator.rigs.push(AnimatedRig {
            model: (n != 0).then(|| key.clone()),
            skeleton: model_rig.skeleton,
            clip: model_rig.clip,
            hero_merge,
            posed_world: Vec::with_capacity(bone_count),
            posed_done: Vec::with_capacity(bone_count),
            skin_mats: Vec::with_capacity(bone_count),
        });
        if n == 0 && hero {
            hero_material_group = model_rig.material_group;
        }
        let pts = sample_native_points(&parts[start_parts..], 320);
        if n == 0 {
            rig.hero_bones = model_rig.bones_gltf;
            rig.hero_skin_mats = model_rig.skin_mats_gltf;
            rig.hero_points = pts;
            hero_bones_s2 = Some(model_rig.bones_s2);
        } else {
            rig.item_bones.insert(key.clone(), model_rig.bones_gltf);
            rig.item_skin_mats.insert(key.clone(), model_rig.skin_mats_gltf);
            rig.item_points.insert(key, pts);
        }
    }

    if loaded == 0 || parts.is_empty() {
        return Err(crate::trf!(
            "модель не найдена или пуста ({})",
            "model not found or empty ({})",
            models.first().map(String::as_str).unwrap_or("")
        ));
    }

    Ok(NativeScene {
        parts,
        textures,
        min,
        max,
        rig,
        animator,
    })
}

fn sample_native_points(parts: &[NativePart], max_points: usize) -> Vec<[f32; 3]> {
    let total_verts: usize = parts.iter().map(|p| p.vertices.len() / VERTEX_FLOATS).sum();
    if total_verts == 0 {
        return Vec::new();
    }
    let stride = (total_verts / max_points).max(1);
    let mut out = Vec::with_capacity(max_points.min(total_verts));
    let mut idx = 0usize;
    for p in parts {
        for v in p.vertices.chunks_exact(VERTEX_FLOATS) {
            if idx % stride == 0 {
                out.push([v[0], v[1], v[2]]);
                if out.len() >= max_points {
                    return out;
                }
            }
            idx += 1;
        }
    }
    out
}

// ---------------------------------------------------------------- Single .vmdl_c loader

struct LoadedRig {
    bones_s2: HashMap<String, Mat4>,
    bones_gltf: HashMap<String, Mat4>,
    skin_mats_gltf: HashMap<String, Mat4>,
    skeleton: Skeleton,
    clip: Option<AnimationClip>,
    material_group: Option<String>,
}

#[allow(clippy::too_many_arguments)]
fn load_single_vmdl(
    pak: &mut PakIndex,
    blob: &[u8],
    activity: Option<&str>,
    activity_modifiers: &[String],
    style: Option<u32>,
    parent_material_group: Option<&str>,
    merge_into: Option<&HashMap<String, Mat4>>,
    mat_cache: &mut HashMap<String, ParsedMaterial>,
    textures: &mut TexturePool,
    out_parts: &mut Vec<NativePart>,
    min: &mut [f32; 3],
    max: &mut [f32; 3],
) -> Option<LoadedRig> {
    let res = ResourceBlocks::parse(blob)?;
    let data_kv = s2res::parse_kv3_block(res.get(b"DATA")?)?;
    let ctrl_kv = res.get(b"CTRL").and_then(s2res::parse_kv3_block);

    // 1. Parse skeleton bind pose from DATA.m_modelSkeleton.
    let mut skel = parse_skeleton(&data_kv);

    // Wearables may have independent animated bones (e.g. Io's companion cube).
    // Shared bones still follow the hero through the bone merge below.
    let clip = activity.and_then(|activity| ctrl_kv.as_ref()
        .and_then(|ctrl| apply_idle_pose(&res, ctrl, &mut skel, activity, activity_modifiers)));

    // 3. Compute posed world matrices (with optional wearable bone merge) & skinning matrices.
    let (posed_world_s2, skin_s2) = compute_skeleton_matrices(&skel, merge_into);

    let mut bones_s2 = HashMap::with_capacity(skel.names.len());
    let mut bones_gltf = HashMap::with_capacity(skel.names.len());
    let mut skin_mats_gltf = HashMap::with_capacity(skel.names.len());
    let mut skel_name_to_idx: HashMap<String, usize> = HashMap::with_capacity(skel.names.len());
    for (i, name) in skel.names.iter().enumerate() {
        let pw = posed_world_s2[i];
        let sk = skin_s2[i];
        skel_name_to_idx.insert(name.clone(), i);
        bones_s2.insert(name.clone(), pw);
        bones_gltf.insert(name.clone(), mul_mat4(&S2_TO_GLTF_ROT, &scale_mat4_translation(&pw, S2_SCALE)));
        skin_mats_gltf.insert(
            name.clone(),
            mul_mat4(
                &mul_mat4(&S2_TO_GLTF_ROT, &scale_mat4_translation(&sk, S2_SCALE)),
                &GLTF_TO_S2_ROT,
            ),
        );
    }

    // Read DATA-level bone remapping tables (maps per-mesh BLENDINDICES -> DATA.m_modelSkeleton).
    let data_remap: Vec<usize> = data_kv
        .get("m_remappingTable")
        .and_then(Kv3::as_arr)
        .map(|a| a.iter().map(|v| v.as_i32().unwrap_or(0).max(0) as usize).collect())
        .unwrap_or_default();
    let data_remap_starts: Vec<usize> = data_kv
        .get("m_remappingTableStarts")
        .and_then(Kv3::as_arr)
        .map(|a| a.iter().map(|v| v.as_i32().unwrap_or(0).max(0) as usize).collect())
        .unwrap_or_default();

    // 4. Material group style remapping (`m_materialGroups[0]` -> `m_materialGroups[style]`).
    let groups = data_kv.get("m_materialGroups").and_then(Kv3::as_arr).unwrap_or(&[]);
    let style = select_material_group(groups, style, parent_material_group);
    let material_group = groups.get(style as usize).and_then(|g|g.get("m_name"))
        .and_then(Kv3::as_str).map(str::to_owned);
    let mat_remap = build_material_remap(&data_kv, style);

    // 5. Determine which embedded meshes belong to LOD 0 and default mesh group.
    let lod_masks: Vec<u64> = data_kv
        .get("m_refLODGroupMasks")
        .and_then(Kv3::as_arr)
        .map(|a| a.iter().map(|v| v.as_u64().unwrap_or(1)).collect())
        .unwrap_or_default();
    let mesh_group_masks: Vec<u64> = data_kv
        .get("m_refMeshGroupMasks")
        .and_then(Kv3::as_arr)
        .map(|a| a.iter().map(|v| v.as_u64().unwrap_or(0)).collect())
        .unwrap_or_default();
    let default_mesh_group = data_kv
        .get("m_nDefaultMeshGroupMask")
        .and_then(Kv3::as_u64)
        .unwrap_or(0);

    // 6. Decode all selected embedded meshes from CTRL.embedded_meshes.
    let embedded = ctrl_kv
        .as_ref()
        .and_then(|c| c.get("embedded_meshes"))
        .and_then(Kv3::as_arr);

    if let Some(meshes) = embedded {
        for (mi, em) in meshes.iter().enumerate() {
            let mesh_index = em
                .get("mesh_index")
                .or_else(|| em.get("m_nMeshIndex"))
                .and_then(Kv3::as_i32)
                .unwrap_or(mi as i32)
                .max(0) as usize;

            // Keep only LOD 0 (bit 0). If no LOD mask exists for this mesh, keep it.
            if let Some(&lmask) = lod_masks.get(mesh_index) {
                if lmask != 0 && (lmask & 1) == 0 {
                    continue;
                }
            }
            // Respect default mesh group mask when present.
            if default_mesh_group != 0 {
                if let Some(&gmask) = mesh_group_masks.get(mesh_index) {
                    if gmask != 0 && (gmask & default_mesh_group) == 0 {
                        continue;
                    }
                }
            }

            let data_block = em
                .get("data_block")
                .or_else(|| em.get("m_nDataBlock"))
                .and_then(Kv3::as_i32)
                .unwrap_or(-1);
            if data_block < 0 {
                continue;
            }
            let Some((_, mdat_raw)) = res.blocks.get(data_block as usize) else {
                continue;
            };
            let Some(mdat_kv) = s2res::parse_kv3_block(mdat_raw) else {
                continue;
            };

            let vbib_block = em
                .get("vbib_block")
                .or_else(|| em.get("m_nVBIBBlock"))
                .and_then(Kv3::as_i32)
                .unwrap_or(-1);

            let buffers = if vbib_block >= 0 {
                let Some((_, mbuf_raw)) = res.blocks.get(vbib_block as usize) else {
                    continue;
                };
                parse_mbuf(mbuf_raw)
            } else {
                parse_mvtx_midx(&res, em)
            };

            let Some(buffers) = buffers else {
                continue;
            };

            let mesh_remap_start = data_remap_starts.get(mesh_index).copied().unwrap_or(0);
            extract_mesh_drawcalls(
                pak,
                &mdat_kv,
                &buffers,
                &posed_world_s2,
                &skin_s2,
                &skel_name_to_idx,
                &data_remap,
                mesh_remap_start,
                &mat_remap,
                mat_cache,
                textures,
                out_parts,
                min,
                max,
            );
        }
    }

    Some(LoadedRig {
        bones_s2,
        bones_gltf,
        skin_mats_gltf,
        skeleton: skel,
        clip,
        material_group,
    })
}

fn select_material_group(groups: &[Kv3], explicit: Option<u32>, parent: Option<&str>) -> u32 {
    // Explicit item groups (including group zero) win. Otherwise a wearable
    // can follow the body's named group; group indices need not match.
    explicit.unwrap_or_else(|| parent.and_then(|name|groups.iter().position(|g|
        g.get("m_name").and_then(Kv3::as_str).is_some_and(|n|n.eq_ignore_ascii_case(name))))
        .map(|i|i as u32).unwrap_or(0))
}

fn build_material_remap(data_kv: &Kv3, style: u32) -> HashMap<String, String> {
    let mut remap = HashMap::new();
    if style == 0 {
        return remap;
    }
    let Some(groups) = data_kv.get("m_materialGroups").and_then(Kv3::as_arr) else {
        return remap;
    };
    let (Some(base), Some(target)) = (groups.first(), groups.get(style as usize)) else {
        return remap;
    };
    let (Some(bmats), Some(tmats)) = (
        base.get("m_materials").and_then(Kv3::as_arr),
        target.get("m_materials").and_then(Kv3::as_arr),
    ) else {
        return remap;
    };
    for (b, t) in bmats.iter().zip(tmats.iter()) {
        if let (Some(bs), Some(ts)) = (b.as_str(), t.as_str()) {
            let bn = norm_res(bs);
            let tn = norm_res(ts);
            if !bn.is_empty() && !tn.is_empty() && bn != tn {
                remap.insert(bn, tn);
            }
        }
    }
    remap
}

// ---------------------------------------------------------------- Skeleton & ANIM Frame-0 Idle Pose

struct Skeleton {
    names: Vec<String>,
    parents: Vec<i32>,
    bind_pos: Vec<[f32; 3]>,
    bind_rot: Vec<[f32; 4]>,
    /// Precomputed inverse bind-pose world matrices (constant for the lifetime of the skeleton).
    inv_bind: Vec<Mat4>,
    pose_pos: Vec<[f32; 3]>,
    pose_rot: Vec<[f32; 4]>,
}

fn compute_inv_bind_matrices(parents: &[i32], bind_pos: &[[f32; 3]], bind_rot: &[[f32; 4]]) -> Vec<Mat4> {
    let n = parents.len();
    if n == 0 {
        return Vec::new();
    }
    let mut bind_world = vec![IDENTITY; n];
    let mut bind_done = vec![false; n];
    fn resolve_bind(
        i: usize,
        parents: &[i32],
        bind_pos: &[[f32; 3]],
        bind_rot: &[[f32; 4]],
        world: &mut [Mat4],
        done: &mut [bool],
    ) {
        if done[i] {
            return;
        }
        done[i] = true;
        let local = trs_mat4(bind_pos[i], bind_rot[i]);
        let p = parents[i];
        if p >= 0 && (p as usize) < parents.len() && (p as usize) != i {
            resolve_bind(p as usize, parents, bind_pos, bind_rot, world, done);
            world[i] = mul_mat4(&world[p as usize], &local);
        } else {
            world[i] = local;
        }
    }
    for i in 0..n {
        resolve_bind(i, parents, bind_pos, bind_rot, &mut bind_world, &mut bind_done);
    }
    bind_world.iter().map(invert_rigid).collect()
}

fn parse_skeleton(data_kv: &Kv3) -> Skeleton {
    let Some(sk) = data_kv.get("m_modelSkeleton") else {
        return Skeleton {
            names: Vec::new(),
            parents: Vec::new(),
            bind_pos: Vec::new(),
            bind_rot: Vec::new(),
            inv_bind: Vec::new(),
            pose_pos: Vec::new(),
            pose_rot: Vec::new(),
        };
    };
    let mut names: Vec<String> = sk
        .get("m_boneName")
        .and_then(Kv3::as_arr)
        .map(|a| a.iter().take(4096).map(|v| v.as_str().unwrap_or("").trim().to_ascii_lowercase()).collect())
        .unwrap_or_default();
    let n = names.len();
    let mut parents: Vec<i32> = sk
        .get("m_nParent")
        .and_then(Kv3::as_arr)
        .map(|a| a.iter().take(n).map(|v| v.as_i32().unwrap_or(-1)).collect())
        .unwrap_or_default();
    parents.resize(n, -1);
    let mut bind_pos: Vec<[f32; 3]> = sk
        .get("m_bonePosParent")
        .and_then(Kv3::as_arr)
        .map(|a| {
            a.iter()
                .take(n)
                .map(|v| v.as_vec3().unwrap_or([0.0, 0.0, 0.0]))
                .collect()
        })
        .unwrap_or_default();
    bind_pos.resize(n, [0.0, 0.0, 0.0]);
    let mut bind_rot: Vec<[f32; 4]> = sk
        .get("m_boneRotParent")
        .and_then(Kv3::as_arr)
        .map(|a| {
            a.iter()
                .take(n)
                .map(|v| {
                    v.as_arr()
                        .filter(|q| q.len() >= 4)
                        .map(|q| {
                            norm_quat([
                                q[0].as_f32().unwrap_or(0.0),
                                q[1].as_f32().unwrap_or(0.0),
                                q[2].as_f32().unwrap_or(0.0),
                                q[3].as_f32().unwrap_or(1.0),
                            ])
                        })
                        .unwrap_or([0.0, 0.0, 0.0, 1.0])
                })
                .collect()
        })
        .unwrap_or_default();
    bind_rot.resize(n, [0.0, 0.0, 0.0, 1.0]);
    names.truncate(n);

    let inv_bind = compute_inv_bind_matrices(&parents, &bind_pos, &bind_rot);
    let pose_pos = bind_pos.clone();
    let pose_rot = bind_rot.clone();
    Skeleton {
        names,
        parents,
        bind_pos,
        bind_rot,
        inv_bind,
        pose_pos,
        pose_rot,
    }
}

/// Prefer the wardrobe's loadout loop; use a normal idle only when none exists.
pub fn pick_idle(names: &[String]) -> Option<usize> {
    let loadout = names.iter().enumerate().filter(|(_, n)| {
        let n = n.to_ascii_lowercase();
        n.contains("loadout") && !["spawn", "taunt", "alt", "death", "rare"].iter().any(|s| n.contains(s))
    }).min_by_key(|(_, n)| (!n.contains("idle"), n.len())).map(|(i, _)| i);
    if loadout.is_some() { return loadout; }
    const SKIP: &[&str] = &[
        "injured", "rare", "debug", "effigy", "loadout", "alt", "turn", "override", "copy",
        "portrait", "taunt", "victory", "stomp", "look",
    ];
    names
        .iter()
        .enumerate()
        .filter(|(_, n)| {
            let l = n.to_ascii_lowercase();
            l.contains("idle") && !SKIP.iter().any(|s| l.contains(s))
        })
        .min_by_key(|(_, n)| n.len())
        .map(|(i, _)| i)
}

pub(crate) fn pick_activity(animations: &[Kv3], activity: &str, modifiers: &[String]) -> Option<usize> {
    animations.iter().enumerate().filter_map(|(i, anim)| {
        let activities = anim.get("m_activityArray")?.as_arr()?;
        let matches = activities.iter().any(|a| a.get("m_name").and_then(Kv3::as_str)
            .is_some_and(|name| name.eq_ignore_ascii_case(activity))
            && a.get("m_nWeight").and_then(Kv3::as_f32).unwrap_or(1.0) > 0.0);
        if !matches {
            return None;
        }
        let mut seen: Vec<&str> = Vec::new();
        let mut matched = 0usize;
        let mut unmatched = 0usize;
        for entry in activities {
            let Some(name) = entry.get("m_name").and_then(Kv3::as_str) else { continue };
            if name.eq_ignore_ascii_case(activity) || seen.iter().any(|s| s.eq_ignore_ascii_case(name)) {
                continue;
            }
            seen.push(name);
            if modifiers.iter().any(|m| m.eq_ignore_ascii_case(name)) {
                matched += 1;
            } else {
                unmatched += 1;
            }
        }
        // Prefer fewest unmatched qualifiers (never trigger unequipped modifiers),
        // then most matched active cosmetic modifiers, then original animation order.
        Some((i, unmatched, std::cmp::Reverse(matched)))
    }).min_by_key(|&(i, unmatched, matched)| (unmatched, matched, i)).map(|(i, ..)| i)
}

fn apply_idle_pose(res: &ResourceBlocks<'_>, ctrl_kv: &Kv3, skel: &mut Skeleton, activity: &str, modifiers: &[String]) -> Option<AnimationClip> {
    if skel.names.is_empty() {
        return None;
    }
    let emb_anim = ctrl_kv.get("embedded_animation");
    let agrp_raw = emb_anim
        .and_then(|e| e.get("group_data_block").and_then(Kv3::as_i32))
        .and_then(|i| (i >= 0).then(|| res.blocks.get(i as usize).map(|b| b.1)).flatten())
        .or_else(|| res.get(b"AGRP"));
    let anim_raw = emb_anim
        .and_then(|e| e.get("anim_data_block").and_then(Kv3::as_i32))
        .and_then(|i| (i >= 0).then(|| res.blocks.get(i as usize).map(|b| b.1)).flatten())
        .or_else(|| res.get(b"ANIM"));

    let (Some(agrp_raw), Some(anim_raw)) = (agrp_raw, anim_raw) else {
        return None;
    };
    let (Some(agrp_kv), Some(anim_kv)) = (
        s2res::parse_kv3_block(agrp_raw),
        s2res::parse_kv3_block(anim_raw),
    ) else {
        return None;
    };

    let Some(anim_arr) = anim_kv.get("m_animArray").and_then(Kv3::as_arr) else {
        return None;
    };
    let anim_names: Vec<String> = anim_arr
        .iter()
        .map(|a| a.get("m_name").and_then(Kv3::as_str).unwrap_or("").to_string())
        .collect();
    let by_activity = pick_activity(anim_arr, activity, modifiers);
    let matched_activity = by_activity.is_some();
    let Some(idle_idx) = by_activity.or_else(|| pick_idle(&anim_names)) else {
        return None;
    };
    let idle_anim = &anim_arr[idle_idx];

    // Map AGRP bone indices -> model skeleton bone indices by lowercase name.
    let skel_by_name: HashMap<&str, usize> = skel
        .names
        .iter()
        .enumerate()
        .map(|(i, n)| (n.as_str(), i))
        .collect();

    let Some(decode_key) = agrp_kv.get("m_decodeKey") else {
        return None;
    };
    let agrp_bones: Vec<Option<usize>> = decode_key
        .get("m_boneArray")
        .and_then(Kv3::as_arr)
        .map(|arr| {
            arr.iter()
                .map(|b| {
                    let bname = b.get("m_name").and_then(Kv3::as_str).unwrap_or("").trim().to_ascii_lowercase();
                    skel_by_name.get(bname.as_str()).copied()
                })
                .collect()
        })
        .unwrap_or_default();

    struct DataChannel {
        kind: u8, // 1 = Position, 2 = Angle
        elem_to_skel: Vec<Option<usize>>,
    }
    let channels: Vec<DataChannel> = decode_key
        .get("m_dataChannelArray")
        .and_then(Kv3::as_arr)
        .map(|arr| {
            arr.iter()
                .map(|ch| {
                    let var = ch.get("m_szVariableName").and_then(Kv3::as_str).unwrap_or("");
                    let kind = if var.eq_ignore_ascii_case("Position") {
                        1
                    } else if var.eq_ignore_ascii_case("Angle") {
                        2
                    } else {
                        0
                    };
                    // `m_nElementIndexArray` maps bone index -> local channel element index (or -1).
                    // Invert it into `elem_to_skel[local_elem] = Some(skel_bone_idx)`.
                    let idx_arr = ch.get("m_nElementIndexArray").and_then(Kv3::as_arr);
                    const MAX_ANIM_ELEMS: usize = 65536;
                    let mut max_elem = 0usize;
                    if let Some(ia) = idx_arr {
                        for v in ia {
                            let e = v.as_i32().unwrap_or(-1);
                            if e >= 0 && (e as usize) < MAX_ANIM_ELEMS {
                                max_elem = max_elem.max(e as usize + 1);
                            }
                        }
                    }
                    let mut elem_to_skel = vec![None; max_elem];
                    if let Some(ia) = idx_arr {
                        for (bi, v) in ia.iter().enumerate() {
                            let e = v.as_i32().unwrap_or(-1);
                            if e >= 0 && (e as usize) < elem_to_skel.len() {
                                if let Some(&sk_idx) = agrp_bones.get(bi) {
                                    elem_to_skel[e as usize] = sk_idx;
                                }
                            }
                        }
                    }
                    DataChannel { kind, elem_to_skel }
                })
                .collect()
        })
        .unwrap_or_default();

    let decoders: Vec<&str> = anim_kv
        .get("m_decoderArray")
        .and_then(Kv3::as_arr)
        .map(|a| {
            a.iter()
                .map(|d| d.get("m_szName").and_then(Kv3::as_str).unwrap_or(""))
                .collect()
        })
        .unwrap_or_default();

    let Some(segments) = anim_kv.get("m_segmentArray").and_then(Kv3::as_arr) else {
        return None;
    };

    let data = idle_anim.get("m_pData")?;
    let data = data.as_arr().and_then(|a| a.first()).unwrap_or(data);
    let blocks = data.get("m_frameblockArray")?.as_arr()?;
    let count = data.get("m_nFrames").and_then(Kv3::as_i32).unwrap_or(1).max(1) as usize;
    // Keep malformed metadata from allocating gigabytes on the preview thread.
    const MAX_ANIM_POSE_SLOTS: usize = 2_000_000;
    if count > 12000 || count.checked_mul(skel.names.len())? > MAX_ANIM_POSE_SLOTS {
        return None;
    }
    let valid_blocks = select_valid_frameblocks(blocks, count, skel.names.len())?;
    let fps = idle_anim.get("fps").or_else(|| idle_anim.get("m_fps")).and_then(Kv3::as_f32)
        .filter(|v| v.is_finite() && *v>0.0 && *v<=240.0).unwrap_or(30.0);
    struct PreparedBlock<'a> {
        start: usize,
        end: usize,
        static_pos: Vec<[f32; 3]>,
        static_rot: Vec<[f32; 4]>,
        dynamic_segments: Vec<(&'a [u8], usize)>,
    }
    let prepared_blocks: Vec<PreparedBlock<'_>> = valid_blocks
        .into_iter()
        .map(|(start, end, block)| {
            skel.pose_pos.clone_from(&skel.bind_pos);
            skel.pose_rot.clone_from(&skel.bind_rot);
            let mut dynamic_segments = Vec::new();
            if let Some(indices) = block
                .get("m_segmentIndexArray")
                .or_else(|| block.get("m_nSegmentIndexArray"))
                .and_then(Kv3::as_arr)
            {
                for index in indices {
                    let Some(segment) = index.as_i32().filter(|i| *i >= 0).and_then(|i| segments.get(i as usize)) else {
                        continue;
                    };
                    let Some(ch_idx) = segment
                        .get("m_nLocalChannel")
                        .and_then(Kv3::as_i32)
                        .filter(|i| *i >= 0)
                        .map(|i| i as usize)
                        .filter(|&i| i < channels.len())
                    else {
                        continue;
                    };
                    let channel = &channels[ch_idx];
                    if channel.kind == 0 {
                        continue;
                    }
                    let Some(container) = segment.get("m_container").and_then(Kv3::as_blob) else {
                        continue;
                    };
                    if is_static_anim_segment(container, &decoders) {
                        decode_anim_segment(container, &decoders, channel.kind, &channel.elem_to_skel, 0, skel);
                    } else {
                        dynamic_segments.push((container, ch_idx));
                    }
                }
            }
            PreparedBlock {
                start,
                end,
                static_pos: skel.pose_pos.clone(),
                static_rot: skel.pose_rot.clone(),
                dynamic_segments,
            }
        })
        .collect();

    let mut frames = Vec::with_capacity(count);
    for frame in 0..count {
        if let Some(block) = prepared_blocks.iter().find(|b| frame >= b.start && frame <= b.end) {
            skel.pose_pos.clone_from(&block.static_pos);
            skel.pose_rot.clone_from(&block.static_rot);
            let local_frame = frame.saturating_sub(block.start);
            for &(container, ch_idx) in &block.dynamic_segments {
                let channel = &channels[ch_idx];
                decode_anim_segment(container, &decoders, channel.kind, &channel.elem_to_skel, local_frame, skel);
            }
        } else {
            skel.pose_pos.clone_from(&skel.bind_pos);
            skel.pose_rot.clone_from(&skel.bind_rot);
        }
        frames.push(AnimationFrame { positions: skel.pose_pos.clone(), rotations: skel.pose_rot.clone() });
    }
    let clip = AnimationClip { fps, frames, matched_activity };
    clip.sample(0.0, skel);
    Some(clip)
}

fn select_valid_frameblocks<'a>(
    blocks: &'a [Kv3],
    count: usize,
    bone_count: usize,
) -> Option<Vec<(usize, usize, &'a Kv3)>> {
    const MAX_FRAME_BLOCKS: usize = 2048;
    const MAX_ANIM_POSE_SLOTS: usize = 2_000_000;
    let mut valid = Vec::new();
    for block in blocks {
        let start = block.get("m_nStartFrame").and_then(Kv3::as_i32).unwrap_or(0).max(0) as usize;
        let end = block.get("m_nEndFrame").and_then(Kv3::as_i32).unwrap_or(start as i32).max(0) as usize;
        if start >= count || end < start {
            continue;
        }
        let next_len = valid.len() + 1;
        if next_len > MAX_FRAME_BLOCKS || next_len.checked_mul(bone_count)? > MAX_ANIM_POSE_SLOTS {
            return None;
        }
        valid.push((start, end.min(count - 1), block));
    }
    Some(valid)
}

fn is_static_anim_segment(buf: &[u8], decoders: &[&str]) -> bool {
    let Some(decoder_idx) = rd_u16(buf, 0).map(usize::from) else {
        return false;
    };
    decoders.get(decoder_idx).is_some_and(|name| name.contains("Static"))
}

/// Decodes one frame from a single Source 2 `ANIM` segment `m_container` blob.
fn decode_anim_segment(
    buf: &[u8],
    decoders: &[&str],
    kind: u8,
    elem_to_skel: &[Option<usize>],
    frame: usize,
    skel: &mut Skeleton,
) {
    if buf.len() < 8 {
        return;
    }
    let decoder_idx = rd_u16(buf, 0).unwrap_or(u16::MAX) as usize;
    let cardinality = rd_u16(buf, 2).unwrap_or(0) as usize;
    let num_elements = rd_u16(buf, 4).unwrap_or(0) as usize;
    let _total_len = rd_u16(buf, 6).unwrap_or(0) as usize;
    if num_elements == 0 || cardinality == 0 {
        return;
    }
    let dec_name = decoders.get(decoder_idx).copied().unwrap_or("");
    let frame = if dec_name.contains("Static") { 0 } else { frame };
    let elems_off = 8usize;
    let data_off = elems_off + num_elements * 2;
    if data_off > buf.len() {
        return;
    }
    let data = &buf[data_off..];

    let read_elem = |i: usize| -> Option<usize> {
        let e = rd_u16(buf, elems_off + i * 2)? as usize;
        elem_to_skel.get(e).copied().flatten()
    };

    if kind == 1 {
        // Position channel
        match dec_name {
            "CCompressedStaticFullVector3" | "CCompressedFullVector3" => {
                for i in 0..num_elements {
                    let Some(o) = frame
                        .checked_mul(num_elements)
                        .and_then(|v| v.checked_add(i))
                        .and_then(|v| v.checked_mul(12))
                    else {
                        break;
                    };
                    let (Some(o4), Some(o8)) = (o.checked_add(4), o.checked_add(8)) else { break };
                    let (Some(x), Some(y), Some(z)) = (rd_f32(data, o), rd_f32(data, o4), rd_f32(data, o8)) else {
                        break;
                    };
                    if let Some(bi) = read_elem(i) {
                        if x.is_finite() && y.is_finite() && z.is_finite() {
                            skel.pose_pos[bi] = [x, y, z];
                        }
                    }
                }
            }
            "CCompressedStaticVector3" | "CCompressedAnimVector3" => {
                for i in 0..num_elements {
                    let Some(o) = frame
                        .checked_mul(num_elements)
                        .and_then(|v| v.checked_add(i))
                        .and_then(|v| v.checked_mul(6))
                    else {
                        break;
                    };
                    let (Some(o2), Some(o4)) = (o.checked_add(2), o.checked_add(4)) else { break };
                    let (Some(x), Some(y), Some(z)) = (rd_u16(data, o), rd_u16(data, o2), rd_u16(data, o4)) else {
                        break;
                    };
                    let v = [f16_to_f32(x), f16_to_f32(y), f16_to_f32(z)];
                    if let Some(bi) = read_elem(i) {
                        if v.iter().all(|c| c.is_finite()) {
                            skel.pose_pos[bi] = v;
                        }
                    }
                }
            }
            "CCompressedDeltaVector3" => {
                // Every frame, including frame zero, adds a half-float delta to
                // the shared full-precision base vector.
                let Some(delta_base) = num_elements.checked_mul(12) else { return };
                for i in 0..num_elements {
                    let Some(o) = i.checked_mul(12) else { break };
                    let (Some(o4), Some(o8)) = (o.checked_add(4), o.checked_add(8)) else { break };
                    let (Some(x), Some(y), Some(z)) = (rd_f32(data, o), rd_f32(data, o4), rd_f32(data, o8)) else {
                        break;
                    };
                    if let Some(bi) = read_elem(i) {
                        if x.is_finite() && y.is_finite() && z.is_finite() {
                            let Some(delta) = frame
                                .checked_mul(num_elements)
                                .and_then(|v| v.checked_add(i))
                                .and_then(|v| v.checked_mul(6))
                                .and_then(|v| delta_base.checked_add(v))
                            else {
                                break;
                            };
                            let dv: [f32; 3] = std::array::from_fn(|k| {
                                delta
                                    .checked_add(k * 2)
                                    .and_then(|off| rd_u16(data, off))
                                    .map(f16_to_f32)
                                    .unwrap_or(0.0)
                            });
                            let value: [f32; 3] = std::array::from_fn(|k| [x, y, z][k] + dv[k]);
                            if value.iter().all(|v| v.is_finite()) {
                                skel.pose_pos[bi] = value;
                            }
                        }
                    }
                }
            }
            _ => {}
        }
    } else if kind == 2 {
        // Angle (quaternion) channel
        match dec_name {
            "CCompressedStaticQuaternion" | "CCompressedAnimQuaternion" => {
                for i in 0..num_elements {
                    let Some(o) = frame
                        .checked_mul(num_elements)
                        .and_then(|v| v.checked_add(i))
                        .and_then(|v| v.checked_mul(6))
                    else {
                        break;
                    };
                    let Some(end) = o.checked_add(6) else { break };
                    let Some(s) = data.get(o..end) else {
                        break;
                    };
                    let q = decode_quat48([s[0], s[1], s[2], s[3], s[4], s[5]]);
                    if let Some(bi) = read_elem(i) {
                        if q.iter().all(|c| c.is_finite()) {
                            skel.pose_rot[bi] = q;
                        }
                    }
                }
            }
            "CCompressedFullQuaternion" => {
                for i in 0..num_elements {
                    let Some(o) = frame
                        .checked_mul(num_elements)
                        .and_then(|v| v.checked_add(i))
                        .and_then(|v| v.checked_mul(16))
                    else {
                        break;
                    };
                    let (Some(o4), Some(o8), Some(o12)) = (o.checked_add(4), o.checked_add(8), o.checked_add(12)) else {
                        break;
                    };
                    let (Some(x), Some(y), Some(z), Some(w)) = (
                        rd_f32(data, o),
                        rd_f32(data, o4),
                        rd_f32(data, o8),
                        rd_f32(data, o12),
                    ) else {
                        break;
                    };
                    if let Some(bi) = read_elem(i) {
                        if x.is_finite() && y.is_finite() && z.is_finite() && w.is_finite() {
                            skel.pose_rot[bi] = norm_quat([x, y, z, w]);
                        }
                    }
                }
            }
            _ => {}
        }
    }
}

/// Decodes a Source 2 48-bit compressed quaternion (`CCompressedAnimQuaternion` /
/// `CCompressedStaticQuaternion`, matching ValveResourceFormat `SegmentDecoders`).
#[inline]
fn decode_quat48(b: [u8; 6]) -> [f32; 4] {
    // Source 2 Quaternion48: three 15-bit components + 2-bit largest-index + 1-bit sign.
    let i1 = (b[0] as i32) + (((b[1] as i32) & 127) << 8) - 16384;
    let i2 = (b[2] as i32) + (((b[3] as i32) & 127) << 8) - 16384;
    let i3 = (b[4] as i32) + (((b[5] as i32) & 127) << 8) - 16384;

    const SCALE: f32 = std::f32::consts::FRAC_1_SQRT_2 / 16384.0;
    let c1 = i1 as f32 * SCALE;
    let c2 = i2 as f32 * SCALE;
    let c3 = i3 as f32 * SCALE;

    let rem = (1.0 - c1 * c1 - c2 * c2 - c3 * c3).max(0.0).sqrt();
    let c4 = if (b[5] & 128) != 0 { -rem } else { rem };

    let largest = (((b[1] & 128) >> 6) | ((b[3] & 128) >> 7)) as usize;
    let q = match largest {
        0 => [c1, c2, c3, c4], // W dropped
        1 => [c4, c1, c2, c3], // X dropped
        2 => [c3, c4, c1, c2], // Y dropped
        _ => [c2, c3, c4, c1], // Z dropped
    };
    norm_quat(q)
}

fn compute_skeleton_matrices(
    skel: &Skeleton,
    merge_into: Option<&HashMap<String, Mat4>>,
) -> (Vec<Mat4>, Vec<Mat4>) {
    let n = skel.names.len();
    if n == 0 {
        return (Vec::new(), Vec::new());
    }

    // Posed world matrices (or merged from hero skeleton by bone name).
    let mut posed_world = vec![IDENTITY; n];
    let mut posed_done = vec![false; n];
    fn resolve_posed(
        i: usize,
        skel: &Skeleton,
        merge: Option<&HashMap<String, Mat4>>,
        world: &mut [Mat4],
        done: &mut [bool],
    ) {
        if done[i] {
            return;
        }
        done[i] = true;
        if let Some(hw) = merge.and_then(|m| hero_bone(m, &skel.names[i])) {
            world[i] = *hw;
            return;
        }
        let local = trs_mat4(skel.pose_pos[i], skel.pose_rot[i]);
        let p = skel.parents[i];
        if p >= 0 && (p as usize) < skel.names.len() && (p as usize) != i {
            resolve_posed(p as usize, skel, merge, world, done);
            world[i] = mul_mat4(&world[p as usize], &local);
        } else {
            world[i] = local;
        }
    }
    for i in 0..n {
        resolve_posed(i, skel, merge_into, &mut posed_world, &mut posed_done);
    }

    let mut skin_mats = Vec::with_capacity(n);
    for i in 0..n {
        skin_mats.push(mul_mat4(&posed_world[i], &skel.inv_bind[i]));
    }

    (posed_world, skin_mats)
}

/// Fast per-frame skeleton evaluation using precomputed `inv_bind` and `hero_merge` indices
/// into reusable scratch vectors.
fn compute_skeleton_matrices_indexed(
    skel: &Skeleton,
    hero_world: Option<&[Mat4]>,
    hero_merge: &[Option<usize>],
    posed_world: &mut Vec<Mat4>,
    posed_done: &mut Vec<bool>,
    skin_mats: &mut Vec<Mat4>,
) {
    let n = skel.names.len();
    posed_world.clear();
    posed_done.clear();
    skin_mats.clear();
    if n == 0 {
        return;
    }
    posed_world.resize(n, IDENTITY);
    posed_done.resize(n, false);
    skin_mats.reserve(n);

    fn resolve_posed(
        i: usize,
        skel: &Skeleton,
        hero_world: Option<&[Mat4]>,
        hero_merge: &[Option<usize>],
        world: &mut [Mat4],
        done: &mut [bool],
    ) {
        if done[i] {
            return;
        }
        done[i] = true;
        if let Some(hw) = hero_world
            .and_then(|w| hero_merge.get(i).copied().flatten().and_then(|hi| w.get(hi)))
        {
            world[i] = *hw;
            return;
        }
        let local = trs_mat4(skel.pose_pos[i], skel.pose_rot[i]);
        let p = skel.parents[i];
        if p >= 0 && (p as usize) < skel.names.len() && (p as usize) != i {
            resolve_posed(p as usize, skel, hero_world, hero_merge, world, done);
            world[i] = mul_mat4(&world[p as usize], &local);
        } else {
            world[i] = local;
        }
    }
    for i in 0..n {
        resolve_posed(i, skel, hero_world, hero_merge, posed_world, posed_done);
    }
    for i in 0..n {
        skin_mats.push(mul_mat4(&posed_world[i], &skel.inv_bind[i]));
    }
}

/// Bone lookup matching Source 2's bone-merge behavior (case-insensitive,
/// ignoring namespace prefixes, `_duplicate` suffixes, and parent-path prefixes
/// like `spine_0_spine_1_clavicle_r` -> `clavicle_r`).
pub fn hero_bone<'a, T>(bones: &'a HashMap<String, T>, name: &str) -> Option<&'a T> {
    let lower = name.to_ascii_lowercase();
    let lower = lower.rsplit_once(':').map(|(_, r)| r).unwrap_or(&lower);
    let lower = lower.strip_suffix("_duplicate").unwrap_or(lower);
    if let Some(m) = bones.get(lower) {
        return Some(m);
    }
    lower
        .char_indices()
        .filter(|(_, c)| *c == '_')
        .find_map(|(i, _)| {
            let tail = &lower[i + 1..];
            bones.get(tail).filter(|_| tail.contains('_') || tail.len() > 3)
        })
}

// ---------------------------------------------------------------- Embedded MBUF / MVTX / MIDX

#[derive(Clone, Debug)]
struct AttrField {
    semantic: String,
    semantic_index: u32,
    dxgi_format: u32,
    offset: usize,
}

struct VertexBuf {
    count: usize,
    stride: usize,
    attrs: Vec<AttrField>,
    data: Vec<u8>,
}

struct IndexBuf {
    count: usize,
    stride: usize,
    data: Vec<u8>,
}

struct MeshBuffers {
    vbs: Vec<VertexBuf>,
    ibs: Vec<IndexBuf>,
}

fn parse_mbuf(data: &[u8]) -> Option<MeshBuffers> {
    if data.len() < 16 {
        return None;
    }
    let vo = rd_u32(data, 0)? as usize;
    let vc = rd_u32(data, 4)? as usize;
    let io = rd_u32(data, 8)? as usize;
    let ic = rd_u32(data, 12)? as usize;
    if vc > data.len() / 24 || ic > data.len() / 24
        || vo.checked_add(vc.checked_mul(24)?)? > data.len()
        || (8 + io).checked_add(ic.checked_mul(24)?)? > data.len() { return None; }

    let mut vbs = Vec::with_capacity(vc);
    for i in 0..vc {
        let e = vo.checked_add(i * 24)?;
        let cnt = rd_u32(data, e)? as usize;
        let packed_stride = rd_u32(data, e + 4)?;
        let stride = (packed_stride & 0x03ff_ffff) as usize;
        let attr_rel = rd_u32(data, e + 8)? as usize;
        let attr_cnt = rd_u32(data, e + 12)? as usize;
        let data_rel = rd_u32(data, e + 16)? as usize;
        let data_sz = rd_u32(data, e + 20)? as usize;

        let attr_base = (e + 8).checked_add(attr_rel)?;
        if attr_cnt > 64 || attr_base.checked_add(attr_cnt.checked_mul(56)?)? > data.len() { return None; }
        let mut attrs = Vec::with_capacity(attr_cnt);
        for a in 0..attr_cnt {
            let ae = attr_base.checked_add(a * 56)?;
            let name_bytes = data.get(ae..ae + 32)?;
            let nul = name_bytes.iter().position(|&b| b == 0).unwrap_or(32);
            let semantic = String::from_utf8_lossy(&name_bytes[..nul]).to_ascii_uppercase();
            let semantic_index = rd_u32(data, ae + 32)?;
            let dxgi_format = rd_u32(data, ae + 36)?;
            let offset = rd_u32(data, ae + 40)? as usize;
            attrs.push(AttrField {
                semantic,
                semantic_index,
                dxgi_format,
                offset,
            });
        }

        let dstart = (e + 16).checked_add(data_rel)?;
        let raw = data.get(dstart..dstart.checked_add(data_sz)?)?;
        let decoded = decode_mbuf_bytes(raw, cnt, packed_stride, true)?;
        vbs.push(VertexBuf {
            count: cnt,
            stride,
            attrs,
            data: decoded,
        });
    }

    let mut ibs = Vec::with_capacity(ic);
    for i in 0..ic {
        let e = (8 + io).checked_add(i * 24)?;
        let cnt = rd_u32(data, e)? as usize;
        let packed_stride = rd_u32(data, e + 4)?;
        let stride = (packed_stride & 0x03ff_ffff) as usize;
        let data_rel = rd_u32(data, e + 16)? as usize;
        let data_sz = rd_u32(data, e + 20)? as usize;
        let dstart = (e + 16).checked_add(data_rel)?;
        let raw = data.get(dstart..dstart.checked_add(data_sz)?)?;
        let decoded = decode_mbuf_bytes(raw, cnt, packed_stride, false)?;
        ibs.push(IndexBuf {
            count: cnt,
            stride,
            data: decoded,
        });
    }

    Some(MeshBuffers { vbs, ibs })
}

fn parse_mvtx_midx(res: &ResourceBlocks<'_>, em: &Kv3) -> Option<MeshBuffers> {
    let mut vbs = Vec::new();
    if let Some(vb_arr) = em.get("m_vertexBuffers").and_then(Kv3::as_arr) {
        for vb in vb_arr {
            let bidx = vb.get("m_nBlockIndex").and_then(Kv3::as_i32).unwrap_or(-1);
            let cnt = vb.get("m_nElementCount").and_then(Kv3::as_i32).unwrap_or(0).max(0) as usize;
            let stride = vb.get("m_nElementSizeInBytes").and_then(Kv3::as_i32).unwrap_or(0).max(0) as usize;
            let comp = vb.get("m_bMeshoptCompressed").and_then(Kv3::as_bool).unwrap_or(false);
            let raw = (bidx >= 0)
                .then(|| res.blocks.get(bidx as usize).map(|b| b.1))
                .flatten()
                .unwrap_or(&[]);

            let mut attrs = Vec::new();
            if let Some(fields) = vb.get("m_inputLayoutFields").and_then(Kv3::as_arr) {
                for f in fields {
                    let semantic = f
                        .get("m_pSemanticName")
                        .and_then(Kv3::as_str)
                        .unwrap_or("")
                        .to_ascii_uppercase();
                    let semantic_index = f.get("m_nSemanticIndex").and_then(Kv3::as_i32).unwrap_or(0).max(0) as u32;
                    let dxgi_format = f.get("m_Format").and_then(Kv3::as_i32).unwrap_or(0).max(0) as u32;
                    let offset = f.get("m_nOffset").and_then(Kv3::as_i32).unwrap_or(0).max(0) as usize;
                    attrs.push(AttrField {
                        semantic,
                        semantic_index,
                        dxgi_format,
                        offset,
                    });
                }
            }

            let is_comp = comp || raw.len() < cnt.saturating_mul(stride);
            // Keep slot indices stable even if one buffer fails to decode so `m_hBuffer` never shifts.
            match decode_vertex_bytes(raw, cnt, stride, is_comp) {
                Some(decoded) => vbs.push(VertexBuf {
                    count: cnt,
                    stride,
                    attrs,
                    data: decoded,
                }),
                None => vbs.push(VertexBuf {
                    count: 0,
                    stride,
                    attrs,
                    data: Vec::new(),
                }),
            }
        }
    }

    let mut ibs = Vec::new();
    if let Some(ib_arr) = em.get("m_indexBuffers").and_then(Kv3::as_arr) {
        for ib in ib_arr {
            let bidx = ib.get("m_nBlockIndex").and_then(Kv3::as_i32).unwrap_or(-1);
            let cnt = ib.get("m_nElementCount").and_then(Kv3::as_i32).unwrap_or(0).max(0) as usize;
            let stride = ib.get("m_nElementSizeInBytes").and_then(Kv3::as_i32).unwrap_or(2).max(2) as usize;
            let comp = ib.get("m_bMeshoptCompressed").and_then(Kv3::as_bool).unwrap_or(false);
            let raw = (bidx >= 0)
                .then(|| res.blocks.get(bidx as usize).map(|b| b.1))
                .flatten()
                .unwrap_or(&[]);

            let is_comp = comp || raw.len() < cnt.saturating_mul(stride);
            match decode_index_bytes(raw, cnt, stride, is_comp) {
                Some(decoded) => ibs.push(IndexBuf {
                    count: cnt,
                    stride,
                    data: decoded,
                }),
                None => ibs.push(IndexBuf {
                    count: 0,
                    stride,
                    data: Vec::new(),
                }),
            }
        }
    }

    Some(MeshBuffers { vbs, ibs })
}

/// MBUF stores creation/compression flags above the low 26 stride bits.
/// See ValveResourceFormat/Resource/Blocks/VBIB.cs, ReadOnDiskBufferData.
fn decode_mbuf_bytes(raw: &[u8], count: usize, packed_stride: u32, vertex: bool) -> Option<Vec<u8>> {
    let stride = (packed_stride & 0x03ff_ffff) as usize;
    let want = count.checked_mul(stride)?;
    if want > 128 * 1024 * 1024 || stride > 256 {
        return None;
    }
    if want == 0 {
        return Some(Vec::new());
    }
    let zstd = (packed_stride & 0x0800_0000) != 0;
    let no_meshopt = (packed_stride & 0x0400_0000) != 0;
    if zstd {
        let max_out = if no_meshopt { want } else { want.saturating_add(65536) };
        let unzipped = s2res::zstd_decompress(raw, max_out)?;
        if no_meshopt {
            return (unzipped.len() == want).then_some(unzipped);
        }
        return if vertex {
            decode_vertex_bytes(&unzipped, count, stride, true)
        } else {
            decode_index_bytes(&unzipped, count, stride, true)
        };
    }
    if no_meshopt || raw.len() == want {
        return raw.get(..want).map(<[u8]>::to_vec);
    }
    let decoded = if vertex {
        decode_vertex_bytes(raw, count, stride, true)
    } else {
        decode_index_bytes(raw, count, stride, true)
    };
    if decoded.is_some() {
        return decoded;
    }
    if raw.len() > want {
        return raw.get(..want).map(<[u8]>::to_vec);
    }
    None
}

fn decode_vertex_bytes(raw: &[u8], count: usize, stride: usize, compressed: bool) -> Option<Vec<u8>> {
    let want = count.checked_mul(stride)?;
    if want > 128 * 1024 * 1024 || stride > 256 || stride % 4 != 0 { return None; }
    if want == 0 {
        return Some(Vec::new());
    }
    if !compressed {
        return raw.get(..want).map(|s| s.to_vec());
    }
    let mut dst = vec![0u8; want];
    meshoptimizer::decode_vertex_buffer(&mut dst, count, stride, raw, raw.len()).ok()?;
    Some(dst)
}

fn decode_index_bytes(raw: &[u8], count: usize, stride: usize, compressed: bool) -> Option<Vec<u8>> {
    let want = count.checked_mul(stride)?;
    if want > 128 * 1024 * 1024 || !matches!(stride, 2 | 4) { return None; }
    if want == 0 {
        return Some(Vec::new());
    }
    if !compressed {
        return raw.get(..want).map(|s| s.to_vec());
    }
    if stride == 2 {
        let mut idx = vec![0u16; count];
        meshoptimizer::decode_index_buffer(&mut idx, count, raw, raw.len()).ok()?;
        let mut bytes = Vec::with_capacity(want);
        for v in idx {
            bytes.extend_from_slice(&v.to_le_bytes());
        }
        Some(bytes)
    } else if stride == 4 {
        let mut idx = vec![0u32; count];
        meshoptimizer::decode_index_buffer(&mut idx, count, raw, raw.len()).ok()?;
        let mut bytes = Vec::with_capacity(want);
        for v in idx {
            bytes.extend_from_slice(&v.to_le_bytes());
        }
        Some(bytes)
    } else {
        None
    }
}

// ---------------------------------------------------------------- Mesh drawcall unpacking & skinning

#[allow(clippy::too_many_arguments)]
fn extract_mesh_drawcalls(
    pak: &mut PakIndex,
    mdat_kv: &Kv3,
    buffers: &MeshBuffers,
    posed_world_s2: &[Mat4],
    skin_s2: &[Mat4],
    skel_name_to_idx: &HashMap<String, usize>,
    data_remap: &[usize],
    mesh_remap_start: usize,
    mat_remap: &HashMap<String, String>,
    mat_cache: &mut HashMap<String, ParsedMaterial>,
    textures: &mut TexturePool,
    out_parts: &mut Vec<NativePart>,
    min: &mut [f32; 3],
    max: &mut [f32; 3],
) {
    // Build per-mesh skinning matrices and GPU palette entries matching `BLENDINDICES` order in one pass:
    // Priority 1: `MDAT.m_skeleton.m_bones[]` (explicit `m_boneName` + `m_invBindPose`).
    // Priority 2: `DATA.m_remappingTable[mesh_remap_start + i]` -> `skin_s2[skel_idx]`.
    // Priority 3: direct `skin_s2[i]`.
    let (mesh_skin_s2, palette_bones): (Vec<Mat4>, Vec<(Option<usize>, Mat4)>) = if let Some(mbones) = mdat_kv
        .get("m_skeleton")
        .and_then(|s| s.get("m_bones"))
        .and_then(Kv3::as_arr)
        .filter(|a| !a.is_empty())
    {
        mbones
            .iter()
            .enumerate()
            .map(|(mi, b)| {
                let bname = b
                    .get("m_boneName")
                    .and_then(Kv3::as_str)
                    .unwrap_or("")
                    .trim()
                    .to_ascii_lowercase();
                let sk_idx = skel_name_to_idx
                    .get(&bname)
                    .copied()
                    .or_else(|| data_remap.get(mesh_remap_start + mi).copied());
                let Some(si) = sk_idx else {
                    return (IDENTITY, (None, IDENTITY));
                };
                let bone = (si < posed_world_s2.len()).then_some(si);
                if let Some(ibp) = b.get("m_invBindPose").and_then(Kv3::as_arr).filter(|a| a.len() >= 12) {
                    let inv_bind = mat3x4_row_to_mat4(ibp);
                    if let Some(pw) = posed_world_s2.get(si) {
                        return (mul_mat4(pw, &inv_bind), (bone, inv_bind));
                    }
                }
                let skin = skin_s2.get(si).copied().unwrap_or(IDENTITY);
                let inv_bind = bone
                    .map(|bi| mul_mat4(&invert_rigid(&posed_world_s2[bi]), &skin))
                    .unwrap_or(IDENTITY);
                (skin, (bone, inv_bind))
            })
            .unzip()
    } else if !data_remap.is_empty() && mesh_remap_start < data_remap.len() {
        data_remap[mesh_remap_start..]
            .iter()
            .map(|&si| {
                let skin = skin_s2.get(si).copied().unwrap_or(IDENTITY);
                let bone = (si < posed_world_s2.len()).then_some(si);
                let inv_bind = bone
                    .map(|bi| mul_mat4(&invert_rigid(&posed_world_s2[bi]), &skin))
                    .unwrap_or(IDENTITY);
                (skin, (bone, inv_bind))
            })
            .unzip()
    } else {
        skin_s2
            .iter()
            .enumerate()
            .map(|(si, &skin)| {
                let bone = (si < posed_world_s2.len()).then_some(si);
                let inv_bind = bone
                    .map(|bi| mul_mat4(&invert_rigid(&posed_world_s2[bi]), &skin))
                    .unwrap_or(IDENTITY);
                (skin, (bone, inv_bind))
            })
            .unzip()
    };
    let palette = SkinPalette { rig: 0, entity_scale: 1.0, hero_rot_s2: IDENTITY, bones: palette_bones };

    let Some(scene_objs) = mdat_kv.get("m_sceneObjects").and_then(Kv3::as_arr) else {
        return;
    };

    for so in scene_objs {
        let Some(draw_calls) = so.get("m_drawCalls").and_then(Kv3::as_arr) else {
            continue;
        };
        for dc in draw_calls {

            let prim_type = dc.get("m_nPrimitiveType").and_then(Kv3::as_str).unwrap_or("");
            if !prim_type.is_empty() && !prim_type.contains("TRIANGLES") {
                continue;
            }

            let start_idx = dc.get("m_nStartIndex").and_then(Kv3::as_i32).unwrap_or(0).max(0) as usize;
            let idx_cnt = dc.get("m_nIndexCount").and_then(Kv3::as_i32).unwrap_or(0).max(0) as usize;
            let base_vert = dc.get("m_nBaseVertex").and_then(Kv3::as_i32).unwrap_or(0).max(0) as usize;
            let vert_cnt = dc.get("m_nVertexCount").and_then(Kv3::as_i32).unwrap_or(0).max(0) as usize;
            if idx_cnt < 3 {
                continue;
            }

            let ib_h = dc
                .get("m_indexBuffer")
                .and_then(|ib| ib.get("m_hBuffer"))
                .and_then(Kv3::as_i32)
                .unwrap_or(0)
                .max(0) as usize;
            let Some(ib) = buffers.ibs.get(ib_h) else {
                continue;
            };

            // Collect bound vertex buffers for this drawcall (handles single- and multi-stream MVTX!).
            let bound_vbs: Vec<(&VertexBuf, usize)> = dc
                .get("m_vertexBuffers")
                .and_then(Kv3::as_arr)
                .map(|arr| {
                    arr.iter()
                        .filter_map(|vb_ref| {
                            let h = vb_ref.get("m_hBuffer").and_then(Kv3::as_i32).unwrap_or(0).max(0) as usize;
                            let off = vb_ref
                                .get("m_nBindOffsetBytes")
                                .and_then(Kv3::as_i32)
                                .unwrap_or(0)
                                .max(0) as usize;
                            buffers.vbs.get(h).map(|vb| (vb, off))
                        })
                        .collect()
                })
                .unwrap_or_default();
            if bound_vbs.is_empty() {
                continue;
            }

            // Locate semantics across bound vertex streams.
            let find_attr = |sem: &str, sem_idx: u32| -> Option<(&VertexBuf, usize, &AttrField)> {
                for &(vb, bind_off) in &bound_vbs {
                    if let Some(a) = vb
                        .attrs
                        .iter()
                        .find(|a| a.semantic == sem && a.semantic_index == sem_idx)
                    {
                        return Some((vb, bind_off, a));
                    }
                }
                None
            };

            let Some(pos_attr) = find_attr("POSITION", 0) else {
                continue;
            };
            let nrm_attr = find_attr("NORMAL", 0);
            let tan_attr = find_attr("TANGENT", 0);
            let uv_attr = find_attr("TEXCOORD", 0);
            let bi_attr = find_attr("BLENDINDICES", 0);
            let bw_attr = find_attr("BLENDWEIGHT", 0);

            // Read raw triangle indices (clamped to index buffer length) and drop entire bad triangles.
            let avail = ib.count.saturating_sub(start_idx).min(idx_cnt);
            let tri_count = avail / 3;
            let mut raw_indices = Vec::with_capacity(tri_count * 3);
            let mut min_v = usize::MAX;
            let mut max_v = 0usize;
            let read_idx = |ii: usize| -> usize {
                let raw = if ib.stride == 2 {
                    rd_u16(&ib.data, ii * 2).unwrap_or(0) as usize
                } else {
                    rd_u32(&ib.data, ii * 4).unwrap_or(0) as usize
                };
                raw.saturating_add(base_vert)
            };
            for t in 0..tri_count {
                let base = start_idx + t * 3;
                let (v0, v1, v2) = (read_idx(base), read_idx(base + 1), read_idx(base + 2));
                if v0 < pos_attr.0.count && v1 < pos_attr.0.count && v2 < pos_attr.0.count {
                    min_v = min_v.min(v0).min(v1).min(v2);
                    max_v = max_v.max(v0).max(v1).max(v2);
                    raw_indices.extend_from_slice(&[v0, v1, v2]);
                }
            }
            if raw_indices.len() < 3 || min_v > max_v {
                continue;
            }
            let local_v_count = (max_v - min_v + 1).max(vert_cnt.min(pos_attr.0.count.saturating_sub(min_v)));
            let indices: Vec<u32> = raw_indices.into_iter().map(|vi| (vi - min_v) as u32).collect();

            let compressed_nrm = dc
                .get("m_bUseCompressedNormalTangent")
                .and_then(Kv3::as_bool)
                .unwrap_or(true);

            // Unpack, skin in Source 2 space, and convert to glTF meters.
            let mut vertices = Vec::with_capacity(local_v_count * VERTEX_FLOATS);
            let animate = bi_attr.is_some() && !palette.bones.is_empty();
            let mut bind_vertices = Vec::new();
            let mut influences = Vec::new();
            for li in 0..local_v_count {
                let vi = min_v + li;

                let mut pos_s2 = read_pos(pos_attr.0, pos_attr.1, pos_attr.2, vi).unwrap_or([0.0; 3]);
                let mut nrm_s2 = nrm_attr
                    .and_then(|(vb, bo, a)| read_normal(vb, bo, a, vi, compressed_nrm))
                    .unwrap_or([0.0, 0.0, 1.0]);
                let tangent = tan_attr.and_then(|(vb, bo, a)| read_tangent(vb, bo, a, vi, false))
                    .or_else(|| nrm_attr.and_then(|(vb, bo, a)| read_tangent(vb, bo, a, vi, compressed_nrm)));
                let mut tan_s2 = tangent.map(|t| [t[0], t[1], t[2]]).unwrap_or([0.0; 3]);
                let tan_sign = tangent.map(|t| t[3]).unwrap_or(0.0);
                let uv = uv_attr
                    .and_then(|(vb, bo, a)| read_uv(vb, bo, a, vi))
                    .unwrap_or([0.0, 0.0]);

                let raw_bi = if animate || !mesh_skin_s2.is_empty() {
                    bi_attr.and_then(|(vb, bo, a)| read_u8x4(vb, bo, a, vi))
                } else {
                    None
                };
                let raw_bw = if animate || raw_bi.is_some() {
                    bw_attr
                        .and_then(|(vb, bo, a)| read_u8x4(vb, bo, a, vi))
                        .map(|w| w.map(|v| v as f32 / 255.0))
                        .unwrap_or([1.0, 0.0, 0.0, 0.0])
                } else {
                    [1.0, 0.0, 0.0, 0.0]
                };

                if animate {
                    bind_vertices.extend_from_slice(&[
                        pos_s2[1] * S2_SCALE, pos_s2[2] * S2_SCALE, pos_s2[0] * S2_SCALE,
                        nrm_s2[1], nrm_s2[2], nrm_s2[0], uv[0], uv[1],
                        tan_s2[1], tan_s2[2], tan_s2[0], tan_sign,
                    ]);
                    let joints = raw_bi.unwrap_or([0; 4]);
                    let mut weights = raw_bw;
                    for j in 0..4 {
                        if joints[j] as usize >= palette.bones.len() {
                            weights[j] = 0.0;
                        }
                    }
                    influences.extend(joints.map(|i| i as f32));
                    influences.extend(weights);
                }

                // Apply CPU skinning if skeleton & BLENDINDICES exist.
                if !mesh_skin_s2.is_empty() {
                    if let Some(raw_bi) = raw_bi {
                        let mut wsum = 0.0f32;
                        let mut sp = [0.0f32; 3];
                        let mut sn = [0.0f32; 3];
                        let mut st = [0.0f32; 3];
                        for j in 0..4 {
                            let w = raw_bw[j];
                            if w <= 1e-5 {
                                continue;
                            }
                            let local_b = raw_bi[j] as usize;
                            let Some(m) = mesh_skin_s2.get(local_b) else {
                                continue;
                            };
                            let tp = mul_point(m, pos_s2);
                            let tn = mul_dir(m, nrm_s2);
                            let tt = mul_dir(m, tan_s2);
                            sp[0] += tp[0] * w;
                            sp[1] += tp[1] * w;
                            sp[2] += tp[2] * w;
                            sn[0] += tn[0] * w;
                            sn[1] += tn[1] * w;
                            sn[2] += tn[2] * w;
                            for k in 0..3 { st[k] += tt[k] * w; }
                            wsum += w;
                        }
                        if wsum > 1e-4 {
                            let inv = 1.0 / wsum;
                            pos_s2 = [sp[0] * inv, sp[1] * inv, sp[2] * inv];
                            nrm_s2 = normalize_or([sn[0], sn[1], sn[2]], [0.0, 1.0, 0.0]);
                            tan_s2 = normalize_or(st, [0.0, 1.0, 0.0]);
                        }
                    }
                }

                // Convert Source 2 inches -> glTF meters: (y, z, x) * 0.0254.
                let pos_g = [pos_s2[1] * S2_SCALE, pos_s2[2] * S2_SCALE, pos_s2[0] * S2_SCALE];
                let nrm_g = normalize_or([nrm_s2[1], nrm_s2[2], nrm_s2[0]], [0.0, 1.0, 0.0]);
                let tan_g = [tan_s2[1], tan_s2[2], tan_s2[0]];
                for k in 0..3 {
                    if pos_g[k].is_finite() {
                        min[k] = min[k].min(pos_g[k]);
                        max[k] = max[k].max(pos_g[k]);
                    }
                }
                vertices.extend_from_slice(&[
                    pos_g[0], pos_g[1], pos_g[2], nrm_g[0], nrm_g[1], nrm_g[2], uv[0], uv[1],
                    tan_g[0], tan_g[1], tan_g[2], tan_sign,
                ]);
            }

            // Resolve material (applying style group remap) and load textures from VPK.
            let raw_mat = dc.get("m_material").and_then(Kv3::as_str).unwrap_or("");
            let mat_norm = norm_res(raw_mat);
            let mat_key = mat_remap.get(&mat_norm).cloned().unwrap_or(mat_norm);
            let parsed_mat = load_material_cached(pak, &mat_key, mat_cache);

            let mut mat = parsed_mat.params.clone();
            if let Some(tint) = dc.get("m_vTintColor").and_then(Kv3::as_vec3) {
                if tint.iter().all(|c| c.is_finite() && *c >= 0.0) {
                    for k in 0..3 { mat.tint_color[k] *= tint[k]; }
                }
            }

            let color_tex = parsed_mat
                .color_path
                .as_deref()
                .and_then(|p| textures.intern_texture(pak, p, TextureKind::Srgb, false));
            let normal_tex = parsed_mat
                .normal_path
                .as_deref()
                .and_then(|p| textures.intern_texture(pak, p, TextureKind::Linear, true));
            let masks1_tex = parsed_mat
                .masks1_path
                .as_deref()
                .and_then(|p| textures.intern_texture(pak, p, TextureKind::Linear, false));
            let masks2_tex = parsed_mat
                .masks2_path
                .as_deref()
                .and_then(|p| textures.intern_texture(pak, p, TextureKind::Linear, false));
            let detail_tex = parsed_mat
                .detail_path
                .as_deref()
                .and_then(|p| textures.intern_texture(pak, p, TextureKind::Srgb, false));
            let detail2_tex = parsed_mat
                .detail2_path
                .as_deref()
                .and_then(|p| textures.intern_texture(pak, p, TextureKind::Srgb, false));
            let specular_warp_tex = parsed_mat
                .specular_warp_path
                .as_deref()
                .and_then(|p| textures.intern_texture(pak, p, TextureKind::Lookup, false));
            let diffuse_warp_tex = parsed_mat
                .diffuse_warp_path
                .as_deref()
                .and_then(|p| textures.intern_texture(pak, p, TextureKind::Lookup, false));
            let fresnel_warp_tex = parsed_mat
                .fresnel_warp_path
                .as_deref()
                .and_then(|p| textures.intern_texture(pak, p, TextureKind::Lookup, false));
            let env_map = parsed_mat
                .env_map_path
                .as_deref()
                .and_then(|p| textures.intern_cubemap(pak, p));

            if detail_tex.is_none() {
                mat.detail_mode = 0;
                mat.detail_blend = 0.0;
            }

            out_parts.push(NativePart {
                vertices,
                skin: animate.then(|| NativeSkin { vertices: bind_vertices, influences, palette: palette.clone() }),
                indices,
                color_tex,
                normal_tex,
                masks1_tex,
                masks2_tex,
                detail_tex,
                detail2_tex,
                specular_warp_tex,
                diffuse_warp_tex,
                fresnel_warp_tex,
                env_map,
                mat,
            });
        }
    }
}

#[inline]
fn attr_offset(bind_off: usize, vi: usize, stride: usize, attr_off: usize) -> Option<usize> {
    vi.checked_mul(stride)?.checked_add(bind_off)?.checked_add(attr_off)
}

#[inline]
fn read_pos(vb: &VertexBuf, bind_off: usize, a: &AttrField, vi: usize) -> Option<[f32; 3]> {
    let o = attr_offset(bind_off, vi, vb.stride, a.offset)?;
    match a.dxgi_format {
        6 => Some([
            rd_f32(&vb.data, o)?,
            rd_f32(&vb.data, o.checked_add(4)?)?,
            rd_f32(&vb.data, o.checked_add(8)?)?,
        ]),
        _ => None,
    }
}

#[inline]
fn read_uv(vb: &VertexBuf, bind_off: usize, a: &AttrField, vi: usize) -> Option<[f32; 2]> {
    let o = attr_offset(bind_off, vi, vb.stride, a.offset)?;
    match a.dxgi_format {
        16 => Some([rd_f32(&vb.data, o)?, rd_f32(&vb.data, o.checked_add(4)?)?]),
        34 => Some([
            f16_to_f32(rd_u16(&vb.data, o)?),
            f16_to_f32(rd_u16(&vb.data, o.checked_add(2)?)?),
        ]),
        35 => Some([
            rd_u16(&vb.data, o)? as f32 / 65535.0,
            rd_u16(&vb.data, o.checked_add(2)?)? as f32 / 65535.0,
        ]),
        37 => Some([
            (rd_u16(&vb.data, o)? as i16 as f32 / 32767.0).max(-1.0),
            (rd_u16(&vb.data, o.checked_add(2)?)? as i16 as f32 / 32767.0).max(-1.0),
        ]),
        _ => None,
    }
}

#[inline]
fn read_u8x4(vb: &VertexBuf, bind_off: usize, a: &AttrField, vi: usize) -> Option<[u8; 4]> {
    let o = attr_offset(bind_off, vi, vb.stride, a.offset)?;
    let s = vb.data.get(o..o.checked_add(4)?)?;
    Some([s[0], s[1], s[2], s[3]])
}

#[inline]
fn read_normal(
    vb: &VertexBuf,
    bind_off: usize,
    a: &AttrField,
    vi: usize,
    compressed: bool,
) -> Option<[f32; 3]> {
    let o = attr_offset(bind_off, vi, vb.stride, a.offset)?;
    match a.dxgi_format {
        2 | 6 => Some(normalize_or(
            [
                rd_f32(&vb.data, o)?,
                rd_f32(&vb.data, o.checked_add(4)?)?,
                rd_f32(&vb.data, o.checked_add(8)?)?,
            ],
            [0.0, 1.0, 0.0],
        )),
        28 => {
            let s = vb.data.get(o..o.checked_add(4)?)?;
            if compressed {
                Some(decompress_normal_rgba8([s[0], s[1], s[2], s[3]]))
            } else {
                Some(normalize_or(
                    [
                        s[0] as f32 / 127.5 - 1.0,
                        s[1] as f32 / 127.5 - 1.0,
                        s[2] as f32 / 127.5 - 1.0,
                    ],
                    [0.0, 1.0, 0.0],
                ))
            }
        }
        42 => {
            let packed = rd_u32(&vb.data, o)?;
            Some(decompress_normal_r32u(packed))
        }
        _ => None,
    }
}

/// Source 2 `R8G8B8A8_UNORM` compressed normal/tangent frame (`DecompressNormal` in VRF).
#[inline]
fn decompress_normal_rgba8(b: [u8; 4]) -> [f32; 3] {
    decode_signed_oct_pair(b[0], b[1])
}

// The byte frame uses nested sign bits and an L1 projection, not sqrt(1-x²-y²).
// Reference: ValveResourceFormat Renderer/Shaders/common/compression.slang.
fn decode_signed_oct_pair(x: u8, y: u8) -> [f32; 3] {
    let component = |b: u8| {
        let outer = if b < 128 { 1.0 } else { 0.0 };
        let a = (b as f32 - 128.0).abs() - outer;
        let inner = if a < 64.0 { 1.0 } else { 0.0 };
        (((a - 64.0).abs() - inner) / 63.0, 1.0 - 2.0 * inner, 1.0 - 2.0 * outer)
    };
    let (ax, sx, sz) = component(x);
    let (ay, sy, _) = component(y);
    normalize_or([ax * sx, ay * sy, (1.0 - ax - ay) * sz], [0.0, 1.0, 0.0])
}

fn read_tangent(vb: &VertexBuf, bind_off: usize, a: &AttrField, vi: usize, compressed: bool) -> Option<[f32; 4]> {
    let o = attr_offset(bind_off, vi, vb.stride, a.offset)?;
    match (a.dxgi_format, compressed) {
        (2, false) => Some([
            rd_f32(&vb.data, o)?,
            rd_f32(&vb.data, o.checked_add(4)?)?,
            rd_f32(&vb.data, o.checked_add(8)?)?,
            rd_f32(&vb.data, o.checked_add(12)?)?,
        ]),
        (28, true) => {
            let b = vb.data.get(o..o.checked_add(4)?)?;
            let t = decode_signed_oct_pair(b[2], b[3]);
            Some([t[0], t[1], t[2], if b[3] < 128 { -1.0 } else { 1.0 }])
        }
        (42, _) => {
            let packed = rd_u32(&vb.data, o)?;
            let n = decompress_normal_r32u(packed);
            let sign = if n[2] >= 0.0 { 1.0 } else { -1.0 };
            let k = 1.0 / (sign + n[2]);
            let t = [1.0 - sign * n[0] * n[0] * k, -sign * n[0] * n[1] * k, -sign * n[0]];
            let b = [n[1] * t[2] - n[2] * t[1], n[2] * t[0] - n[0] * t[2], n[0] * t[1] - n[1] * t[0]];
            let angle = ((packed >> 1) & 0x7ff) as f32 / 2047.0 * std::f32::consts::TAU;
            let (s, c) = angle.sin_cos();
            Some([t[0] * c + b[0] * s, t[1] * c + b[1] * s, t[2] * c + b[2] * s, if packed & 1 == 0 { -1.0 } else { 1.0 }])
        }
        _ => None,
    }
}

/// Source 2 `R32_UINT` compressed tangent frame:
/// bits 0 = binormal sign, bits 1..12 = 11-bit tangent angle,
/// bits 12..22 = 10-bit octahedral normal X, bits 22..32 = 10-bit octahedral normal Y.
#[inline]
fn decompress_normal_r32u(packed: u32) -> [f32; 3] {
    let ox = (((packed >> 12) & 0x3FF) as f32 / 1023.0) * 2.0 - 1.0;
    let oy = (((packed >> 22) & 0x3FF) as f32 / 1023.0) * 2.0 - 1.0;
    let mut nz = 1.0 - ox.abs() - oy.abs();
    let (nx, ny) = if nz < 0.0 {
        let sx = if ox >= 0.0 { 1.0 } else { -1.0 };
        let sy = if oy >= 0.0 { 1.0 } else { -1.0 };
        ((1.0 - oy.abs()) * sx, (1.0 - ox.abs()) * sy)
    } else {
        (ox, oy)
    };
    if !nz.is_finite() {
        nz = 1.0;
    }
    normalize_or([nx, ny, nz], [0.0, 1.0, 0.0])
}

// ---------------------------------------------------------------- Native .vmat_c parser (KV3 + NTRO)

#[derive(Clone, Default)]
struct ParsedMaterial {
    params: HeroMaterialParams,
    color_path: Option<String>,
    normal_path: Option<String>,
    masks1_path: Option<String>,
    masks2_path: Option<String>,
    detail_path: Option<String>,
    detail2_path: Option<String>,
    specular_warp_path: Option<String>,
    diffuse_warp_path: Option<String>,
    fresnel_warp_path: Option<String>,
    env_map_path: Option<String>,
}

fn load_material_cached(
    pak: &mut PakIndex,
    mat_key: &str,
    cache: &mut HashMap<String, ParsedMaterial>,
) -> ParsedMaterial {
    if let Some(m) = cache.get(mat_key) {
        return m.clone();
    }
    let parsed = if !mat_key.is_empty() {
        let vmat_c = format!("{mat_key}_c");
        pak.read(&vmat_c)
            .and_then(|b| parse_vmat_native(&b))
            .unwrap_or_default()
    } else {
        ParsedMaterial::default()
    };
    cache.insert(mat_key.to_string(), parsed.clone());
    parsed
}

/// Source 2 hero normal maps are stored as DXT5nm (`AG` swizzled: R≈0, B≈0, A=X, G=Y).
/// Detects AG-encoded normal maps and unpacks them into standard RGB tangent-space normals
/// so OpenGL mipmapping and `perturb_normal` work cleanly.
fn unpack_dxt5nm_if_needed(rgba: &mut [u8]) {
    let mut max_rb = 0u8;
    for px in rgba.chunks_exact(4).step_by(7) {
        max_rb = max_rb.max(px[0]).max(px[2]);
        if max_rb > 12 {
            return;
        }
    }
    for px in rgba.chunks_exact_mut(4) {
        let nx = (px[3] as f32 / 127.5) - 1.0;
        let ny = (px[1] as f32 / 127.5) - 1.0;
        let nz = (1.0 - nx * nx - ny * ny).max(0.0).sqrt();
        px[0] = px[3];
        px[2] = ((nz * 0.5 + 0.5).clamp(0.0, 1.0) * 255.0).round() as u8;
        px[3] = 255;
    }
}

fn parse_vmat_native(blob: &[u8]) -> Option<ParsedMaterial> {
    let res = ResourceBlocks::parse(blob)?;
    let data = res.get(b"DATA")?;

    let mut ints: HashMap<String, i32> = HashMap::new();
    let mut floats: HashMap<String, f32> = HashMap::new();
    let mut vecs: HashMap<String, [f32; 4]> = HashMap::new();
    let mut texs: HashMap<String, String> = HashMap::new();

    if let Some(kv) = s2res::parse_kv3_block(data) {
        if let Some(arr) = kv.get("m_intParams").and_then(Kv3::as_arr) {
            for e in arr {
                if let (Some(k), Some(v)) = (e.get("m_name").and_then(Kv3::as_str), e.get("m_nValue").and_then(Kv3::as_i32)) {
                    ints.insert(k.to_ascii_lowercase(), v);
                }
            }
        }
        if let Some(arr) = kv.get("m_floatParams").and_then(Kv3::as_arr) {
            for e in arr {
                if let (Some(k), Some(v)) = (e.get("m_name").and_then(Kv3::as_str), e.get("m_flValue").and_then(Kv3::as_f32)) {
                    floats.insert(k.to_ascii_lowercase(), v);
                }
            }
        }
        if let Some(arr) = kv.get("m_vectorParams").and_then(Kv3::as_arr) {
            for e in arr {
                if let (Some(k), Some(v)) = (e.get("m_name").and_then(Kv3::as_str), e.get("m_value").and_then(Kv3::as_arr)) {
                    vecs.insert(
                        k.to_ascii_lowercase(),
                        [
                            v.first().and_then(Kv3::as_f32).unwrap_or(0.0),
                            v.get(1).and_then(Kv3::as_f32).unwrap_or(0.0),
                            v.get(2).and_then(Kv3::as_f32).unwrap_or(0.0),
                            v.get(3).and_then(Kv3::as_f32).unwrap_or(1.0),
                        ],
                    );
                }
            }
        }
        if let Some(arr) = kv.get("m_textureParams").and_then(Kv3::as_arr) {
            for e in arr {
                if let (Some(k), Some(v)) = (e.get("m_name").and_then(Kv3::as_str), e.get("m_pValue").and_then(Kv3::as_str)) {
                    texs.insert(k.to_ascii_lowercase(), norm_res(v));
                }
            }
        }
    } else if data.len() >= 40 {
        // Legacy NTRO `MaterialResourceData_t` struct (header 104 bytes = 0x68).
        let rerl = res.rerl_map();

        let int_off = rd_u32(data, 8)? as usize;
        let int_cnt = (rd_u32(data, 12)? as usize).min(256);
        let int_base = 8usize.checked_add(int_off)?;
        for i in 0..int_cnt {
            let e = int_base + i * 8;
            if let (Some(nr), Some(val)) = (rd_u32(data, e), rd_i32(data, e + 4)) {
                if let Some(k) = read_cstr_at(data, e + nr as usize) {
                    ints.insert(k.to_ascii_lowercase(), val);
                }
            }
        }

        let flt_off = rd_u32(data, 16)? as usize;
        let flt_cnt = (rd_u32(data, 20)? as usize).min(256);
        let flt_base = 16usize.checked_add(flt_off)?;
        for i in 0..flt_cnt {
            let e = flt_base + i * 8;
            if let (Some(nr), Some(val)) = (rd_u32(data, e), rd_f32(data, e + 4)) {
                if let Some(k) = read_cstr_at(data, e + nr as usize) {
                    floats.insert(k.to_ascii_lowercase(), val);
                }
            }
        }

        let vec_off = rd_u32(data, 24)? as usize;
        let vec_cnt = (rd_u32(data, 28)? as usize).min(256);
        let vec_base = 24usize.checked_add(vec_off)?;
        for i in 0..vec_cnt {
            let e = vec_base + i * 20;
            if let (Some(nr), Some(x), Some(y), Some(z), Some(w)) = (
                rd_u32(data, e),
                rd_f32(data, e + 4),
                rd_f32(data, e + 8),
                rd_f32(data, e + 12),
                rd_f32(data, e + 16),
            ) {
                if let Some(k) = read_cstr_at(data, e + nr as usize) {
                    vecs.insert(k.to_ascii_lowercase(), [x, y, z, w]);
                }
            }
        }

        let tex_off = rd_u32(data, 32)? as usize;
        let tex_cnt = (rd_u32(data, 36)? as usize).min(256);
        let tex_base = 32usize.checked_add(tex_off)?;
        for i in 0..tex_cnt {
            let e = tex_base + i * 16;
            if let (Some(nr), Some(rid)) = (rd_u32(data, e), rd_u64(data, e + 8)) {
                if let (Some(k), Some(path)) = (read_cstr_at(data, e + nr as usize), rerl.get(&rid)) {
                    texs.insert(k.to_ascii_lowercase(), norm_res(path));
                }
            }
        }
    } else {
        return None;
    }

    let get_tex = |keys: &[&str]| -> Option<String> {
        for k in keys {
            if let Some(p) = texs.get(*k) {
                if !p.is_empty() {
                    return Some(p.clone());
                }
            }
        }
        None
    };

    let color_path = get_tex(&["g_tcolor", "g_tbasetexture", "g_tdiffuse", "g_tcolor0"]);
    let normal_path = get_tex(&["g_tnormal", "g_tnormalmap"]);
    let masks1_path = (ints.get("f_masks_1").copied() != Some(0)).then(|| get_tex(&["g_tmasks1"])).flatten();
    let masks2_path = (ints.get("f_masks_2").copied() != Some(0)).then(|| get_tex(&["g_tmasks2"])).flatten();
    let diffuse_warp_path = get_tex(&["g_tdiffusewarp"]);
    let fresnel_warp_path = get_tex(&["g_tfresnelwarp"]);
    let env_map_path = (ints.get("f_specular_cube_map").copied().unwrap_or(0)!=0)
        .then(|| get_tex(&["g_tcubemap"])).flatten();

    let detail_path = get_tex(&["g_tdetail", "g_tdetail1"]);
    let detail2_path = get_tex(&["g_tdetail2"]);
    let specular_warp_path = get_tex(&["g_tspecularwarp"]);

    let mut p = HeroMaterialParams::default();
    p.render_backfaces=ints.get("f_render_backfaces").copied().unwrap_or(0)!=0;
    // Io's base sphere is a fully cloaked hero material, not its visible body.
    // Preserve its rig/surfaces, but omit it from color and shadow passes.
    p.fully_cloaked = ints.get("f_enable_cloak").copied().unwrap_or(0) != 0
        && floats.get("g_flmaterialcloakfactor").copied().unwrap_or(0.0) >= 1.0;

    let alpha_test = ints.get("f_alpha_test").copied().unwrap_or(0) != 0;
    let translucent = ints.get("f_translucent").copied().unwrap_or(0) != 0;
    p.additive = ints.get("f_additive_blend").copied().unwrap_or(0) != 0
        || ints.get("f_additive").copied().unwrap_or(0) != 0;
    p.translucent = translucent;
    if alpha_test {
        p.alpha_cutoff = floats.get("g_flalphatestreference").copied().unwrap_or(0.5).clamp(0.05, 0.95);
    }

    p.self_illum_blend_to_full = floats
        .get("g_flselfillumblendtofull")
        .copied()
        .unwrap_or(0.0)
        .clamp(0.0, 1.0);
    p.bloom_scale = floats
        .get("g_flbloomscale")
        .copied()
        .unwrap_or(0.0)
        .max(0.0);
    p.bloom_shift = floats
        .get("g_flbloomshift")
        .copied()
        .unwrap_or(0.0)
        .clamp(0.0, 1.0);
    if let Some(v) = vecs.get("g_vbloomcolor") {
        p.bloom_color = [v[0], v[1], v[2]];
    }
    p.spec_scale = floats.get("g_flspecularscale").copied().unwrap_or(1.0).max(0.0);
    p.spec_exp = floats.get("g_flspecularexponent").copied().unwrap_or(32.0).clamp(1.0, 1024.0);
    if let Some(v) = vecs.get("g_vspecularcolor") {
        p.spec_color = [v[0], v[1], v[2]];
    }
    p.rim_scale = floats.get("g_flrimlightscale").copied().unwrap_or(1.0).max(0.0);
    p.ambient_scale = floats.get("g_flambientscale").copied().unwrap_or(1.0).max(0.0);
    if let Some(v) = vecs.get("g_vrimlightcolor") {
        p.rim_color = [v[0], v[1], v[2]];
    }
    p.metal_blend_to_full = floats.get("g_flmetalnessblendtofull").copied().unwrap_or(0.0).clamp(0.0, 1.0);
    p.tint_by_base_blend = floats
        .get("g_flreflectionstintbybaseblendtonone")
        .or_else(|| floats.get("g_flspecularcolorblendtofull"))
        .copied()
        .unwrap_or(0.0)
        .clamp(0.0, 1.0);
    if let Some(v) = vecs.get("g_vcolortint") {
        p.tint_color = [v[0], v[1], v[2]];
    }
    p.opacity_scale = floats.get("g_flopacityscale").copied().unwrap_or(1.0).max(0.0);
    p.color_warp = ints.get("f_color_warp").copied().unwrap_or(0) != 0;
    p.shadow_bias = floats.get("g_flshadowbias").copied().unwrap_or(1.0).clamp(0.0, 10.0);
    if let Some(v) = vecs.get("g_vtexcoordscale") {
        if v[0].is_finite() && v[1].is_finite() && v[0].abs() > 1e-5 && v[1].abs() > 1e-5 {
            p.tex_coord_scale = [v[0], v[1]];
        }
    }
    if let Some(v) = vecs.get("g_vtexcoordoffset") {
        if v[0].is_finite() && v[1].is_finite() {
            p.tex_coord_offset = [v[0], v[1]];
        }
    }

    // Detail texture (animated fire/runes/energy on Arcanas and Immortals!).
    if detail_path.is_some() {
        let f_detail = ints
            .get("f_detail")
            .or_else(|| ints.get("f_detail_blend_mode"))
            .copied()
            .unwrap_or(0);
        p.detail_mode = f_detail;
        p.detail_blend = floats
            .get("g_fldetailblendfactor")
            .or_else(|| floats.get("g_fldetail1blendfactor"))
            .copied()
            .unwrap_or(1.0)
            .clamp(0.0, 4.0);
        p.detail_blend_to_full = floats
            .get("g_fldetailblendtofull")
            .copied()
            .unwrap_or(0.0)
            .clamp(0.0, 1.0);

        if let Some(sc) = vecs
            .get("g_vdetailtexcoordscale")
            .or_else(|| vecs.get("g_vdetail1texcoordscale"))
        {
            if sc[0].abs() > 1e-4 && sc[1].abs() > 1e-4 {
                p.detail_scale = [sc[0], sc[1]];
            }
        } else if let Some(&s) = floats.get("g_fldetailtexcoordscale") {
            if s.abs() > 1e-4 {
                p.detail_scale = [s, s];
            }
        }

        if let Some(scr) = vecs
            .get("g_vdetailtexcoordscroll")
            .or_else(|| vecs.get("g_vdetail1texcoordscroll"))
            .or_else(|| vecs.get("g_vdetail1scroll"))
        {
            p.detail_scroll = [scr[0], scr[1]];
        } else {
            let sx = floats
                .get("g_fldetail1scrollx")
                .or_else(|| floats.get("g_fldetailscrollx"))
                .copied()
                .unwrap_or(0.0);
            let sy = floats
                .get("g_fldetail1scrolly")
                .or_else(|| floats.get("g_fldetailscrolly"))
                .copied()
                .unwrap_or(0.0);
            p.detail_scroll = [sx, sy];
        }
    }


    p.shader_floats = vec![
        ("u_spec_blend_to_full",ints.get("g_flspecularblendtofull").map(|v| *v as f32).or_else(|| floats.get("g_flspecularblendtofull").copied()).unwrap_or(0.0)),
        ("u_spec_exp_blend_to_full",ints.get("g_flspecularexponentblendtofull").map(|v| *v as f32).or_else(|| floats.get("g_flspecularexponentblendtofull").copied()).unwrap_or(0.0)),
        ("u_env_blend_to_full",ints.get("g_flenvmapblendtofull").map(|v| *v as f32).or_else(|| floats.get("g_flenvmapblendtofull").copied()).unwrap_or(0.0)),
        ("u_diffuse_warp_blend_to_full",ints.get("g_fldiffusewarpblendtofull").map(|v| *v as f32).or_else(|| floats.get("g_fldiffusewarpblendtofull").copied()).unwrap_or(0.0)),
        ("u_illumination_scale",ints.get("g_flilluminationscale").map(|v| *v as f32).or_else(|| floats.get("g_flilluminationscale").copied()).unwrap_or(1.0)),
        ("u_world_illumination_scale",ints.get("g_flworldilluminationscale").map(|v| *v as f32).or_else(|| floats.get("g_flworldilluminationscale").copied()).unwrap_or(1.0)),
        ("u_fresnel_modulates_alpha",ints.get("g_flfresnelmodulatesalpha").map(|v| *v as f32).or_else(|| floats.get("g_flfresnelmodulatesalpha").copied()).unwrap_or(0.0)),
        ("u_premultiplied_alpha",ints.get("g_flpremultipliedalpha").map(|v| *v as f32).or_else(|| floats.get("g_flpremultipliedalpha").copied()).unwrap_or(0.0)),
        ("u_alpha_angle_power",ints.get("g_flalphaanglepower").map(|v| *v as f32).or_else(|| floats.get("g_flalphaanglepower").copied()).unwrap_or(1.0)),
        ("u_cube_map_scale",ints.get("g_flcubemapscalar").map(|v| *v as f32).or_else(|| floats.get("g_flcubemapscalar").copied()).unwrap_or(1.0)),
        ("u_cube_mask_by_metalness",ints.get("f_mask_cube_map_by_metalness").map(|v| *v as f32).or_else(|| floats.get("f_mask_cube_map_by_metalness").copied()).unwrap_or(0.0)),
        ("u_detail2_blend",ints.get("g_fldetail2blendfactor").map(|v| *v as f32).or_else(|| floats.get("g_fldetail2blendfactor").copied()).unwrap_or(0.0)),
    ];
    p.shader_vectors = vec![
        ("u_detail_tint",vecs.get("g_vdetail1colortint").map(|v| [v[0],v[1],v[2]]).unwrap_or([1.0,1.0,1.0])),
        ("u_detail2_scale",vecs.get("g_vdetail2texcoordscale").map(|v| [v[0],v[1],v[2]]).unwrap_or([1.0,1.0,0.0])),
        ("u_detail2_scroll",vecs.get("g_vdetail2texcoordscroll").map(|v| [v[0],v[1],v[2]]).unwrap_or([0.0,0.0,0.0])),
        ("u_detail2_tint",vecs.get("g_vdetail2colortint").map(|v| [v[0],v[1],v[2]]).unwrap_or([1.0,1.0,1.0])),
    ];
    p.shader_flags = vec![
        ("u_diffuse_warp_mask_selects_row",(ints.get("g_bdiffusewarpmaskselectswarptoporbottom").map(|v| *v as f32).or_else(|| floats.get("g_bdiffusewarpmaskselectswarptoporbottom").copied()).unwrap_or(1.0)) as i32),
        ("u_diffuse_warp_shadows_after",(ints.get("g_bdiffusewarpapplyshadowsafterwarp").map(|v| *v as f32).or_else(|| floats.get("g_bdiffusewarpapplyshadowsafterwarp").copied()).unwrap_or(0.0)) as i32),
        ("u_tint_self_illum",(ints.get("f_tint_self_ilum").map(|v| *v as f32).or_else(|| floats.get("f_tint_self_ilum").copied()).unwrap_or(0.0)) as i32),
        ("u_tint_affects_lighting",(ints.get("f_color_tint_affects_lighting").map(|v| *v as f32).or_else(|| floats.get("f_color_tint_affects_lighting").copied()).unwrap_or(0.0)) as i32),
        ("u_alpha_angle_enabled",(ints.get("f_alpha_angle_power").map(|v| *v as f32).or_else(|| floats.get("f_alpha_angle_power").copied()).unwrap_or(0.0)) as i32),
        ("u_detail2_mode",(ints.get("f_detail_2").map(|v| *v as f32).or_else(|| floats.get("f_detail_2").copied()).unwrap_or(0.0)) as i32),
    ];

    Some(ParsedMaterial {
        params: p,
        color_path,
        normal_path,
        masks1_path,
        masks2_path,
        detail_path,
        detail2_path,
        specular_warp_path,
        diffuse_warp_path,
        fresnel_warp_path,
        env_map_path,
    })
}

// ---------------------------------------------------------------- Math helpers

/// IEEE-754 binary16 (half-float) -> f32.
#[inline]
fn f16_to_f32(h: u16) -> f32 {
    let sign = ((h >> 15) as u32) << 31;
    let exp = ((h >> 10) & 0x1F) as u32;
    let frac = (h & 0x03FF) as u32;
    let bits = if exp == 0 {
        if frac == 0 {
            sign
        } else {
            let mut f = frac;
            let mut e = 127 - 14;
            while (f & 0x0400) == 0 {
                f <<= 1;
                e -= 1;
            }
            sign | (e << 23) | ((f & 0x03FF) << 13)
        }
    } else if exp == 31 {
        sign | 0x7F80_0000 | (frac << 13)
    } else {
        sign | ((exp + (127 - 15)) << 23) | (frac << 13)
    };
    f32::from_bits(bits)
}

#[inline]
fn norm_quat(q: [f32; 4]) -> [f32; 4] {
    let l = (q[0] * q[0] + q[1] * q[1] + q[2] * q[2] + q[3] * q[3]).sqrt();
    if l > 1e-8 {
        [q[0] / l, q[1] / l, q[2] / l, q[3] / l]
    } else {
        [0.0, 0.0, 0.0, 1.0]
    }
}

/// Converts a Source 2 row-major 3x4 `matrix3x4a_t` (12 floats) into column-major `Mat4`.
fn mat3x4_row_to_mat4(a: &[Kv3]) -> Mat4 {
    let f = |i: usize| a.get(i).and_then(Kv3::as_f32).unwrap_or(0.0);
    [
        f(0), f(4), f(8),  0.0,
        f(1), f(5), f(9),  0.0,
        f(2), f(6), f(10), 0.0,
        f(3), f(7), f(11), 1.0,
    ]
}

/// Inverts an orthonormal rigid-body 4x4 matrix (rotation + translation).
fn invert_rigid(m: &Mat4) -> Mat4 {
    let r00 = m[0]; let r01 = m[4]; let r02 = m[8];
    let r10 = m[1]; let r11 = m[5]; let r12 = m[9];
    let r20 = m[2]; let r21 = m[6]; let r22 = m[10];
    let tx = m[12]; let ty = m[13]; let tz = m[14];
    let itx = -(r00 * tx + r10 * ty + r20 * tz);
    let ity = -(r01 * tx + r11 * ty + r21 * tz);
    let itz = -(r02 * tx + r12 * ty + r22 * tz);
    [
        r00, r01, r02, 0.0,
        r10, r11, r12, 0.0,
        r20, r21, r22, 0.0,
        itx, ity, itz, 1.0,
    ]
}

fn scale_mat4_translation(m: &Mat4, s: f32) -> Mat4 {
    let mut out = *m;
    out[12] *= s;
    out[13] *= s;
    out[14] *= s;
    out
}

// ---------------------------------------------------------------- Tests

#[cfg(test)]
mod tests {
    use super::decode_mbuf_bytes;

    #[test]
    fn decode_mbuf_decompresses_zstd_even_when_compressed_exceeds_want() {
        // Minimal valid Zstd frame containing a 4-byte raw block [0xDE, 0xAD, 0xBE, 0xEF].
        // Frame length is 13 bytes (> want = 4), so compression flags must be checked before raw.len() >= want.
        let zstd_4b = [
            0x28, 0xB5, 0x2F, 0xFD, // Zstd magic
            0x20, 0x04, // FHD: single-segment, 1-byte FCS = 4
            0x21, 0x00, 0x00, // final raw block of length 4: (4 << 3) | 1 = 0x21
            0xDE, 0xAD, 0xBE, 0xEF,
        ];
        let packed_stride = 0x0800_0000 | 0x0400_0000 | 4u32;
        assert_eq!(
            decode_mbuf_bytes(&zstd_4b, 1, packed_stride, true),
            Some(vec![0xDE, 0xAD, 0xBE, 0xEF])
        );
    }

    #[test]
    fn texture_pool_merge_deduplicates_keyed_and_preserves_unique() {
        use super::*;
        let mut main_pool = TexturePool::default();
        let k = ("materials/shared.vtex".to_string(), TextureKind::Srgb);
        main_pool.textures.push(PooledTexture { kind: TextureKind::Srgb, image: ([1, 1], vec![1, 2, 3, 255]) });
        main_pool.tex_keys.push(Some(k.clone()));
        main_pool.tex_index.insert(k.clone(), Some(0));

        let mut other = TexturePool::default();
        other.textures.push(PooledTexture { kind: TextureKind::Srgb, image: ([1, 1], vec![1, 2, 3, 255]) });
        other.tex_keys.push(Some(k.clone()));
        other.tex_index.insert(k, Some(0));
        let unique_idx = other.push_unique_texture(TextureKind::Linear, ([1, 1], vec![9, 8, 7, 255]));
        assert_eq!(unique_idx, 1);

        let mut parts = vec![NativePart {
            vertices: Vec::new(),
            skin: None,
            indices: Vec::new(),
            color_tex: Some(0),
            normal_tex: Some(1),
            masks1_tex: None,
            masks2_tex: None,
            detail_tex: None,
            detail2_tex: None,
            specular_warp_tex: None,
            diffuse_warp_tex: None,
            fresnel_warp_tex: None,
            env_map: None,
            mat: HeroMaterialParams::default(),
        }];
        main_pool.merge_from(other, &mut parts);
        assert_eq!(main_pool.textures.len(), 2);
        assert_eq!(parts[0].color_tex, Some(0));
        assert_eq!(parts[0].normal_tex, Some(1));
    }

    #[test]
    fn indexed_skeleton_matches_hashmap_merge() {
        use super::*;
        let hero_skel = {
            let parents = vec![-1, 0];
            let bind_pos = vec![[0.0, 0.0, 0.0], [10.0, 0.0, 0.0]];
            let bind_rot = vec![[0.0, 0.0, 0.0, 1.0]; 2];
            let inv_bind = compute_inv_bind_matrices(&parents, &bind_pos, &bind_rot);
            Skeleton {
                names: vec!["root".into(), "hand_r".into()],
                parents,
                bind_pos: bind_pos.clone(),
                bind_rot: bind_rot.clone(),
                inv_bind,
                pose_pos: vec![[1.0, 2.0, 3.0], [10.0, 5.0, 0.0]],
                pose_rot: bind_rot,
            }
        };
        let (hero_world, _) = compute_skeleton_matrices(&hero_skel, None);
        let hero_map: HashMap<String, Mat4> = hero_skel
            .names
            .iter()
            .enumerate()
            .map(|(i, n)| (n.clone(), hero_world[i]))
            .collect();
        let hero_idx_map: HashMap<String, usize> = hero_skel
            .names
            .iter()
            .enumerate()
            .map(|(i, n)| (n.clone(), i))
            .collect();

        let item_skel = {
            let parents = vec![-1, 0];
            let bind_pos = vec![[0.0, 0.0, 0.0], [0.0, 4.0, 0.0]];
            let bind_rot = vec![[0.0, 0.0, 0.0, 1.0]; 2];
            let inv_bind = compute_inv_bind_matrices(&parents, &bind_pos, &bind_rot);
            Skeleton {
                names: vec!["hand_r_duplicate".into(), "tip".into()],
                parents,
                bind_pos: bind_pos.clone(),
                bind_rot: bind_rot.clone(),
                inv_bind,
                pose_pos: bind_pos,
                pose_rot: bind_rot,
            }
        };
        let (ref_world, ref_skins) = compute_skeleton_matrices(&item_skel, Some(&hero_map));
        let merge_idx: Vec<Option<usize>> = item_skel
            .names
            .iter()
            .map(|n| hero_bone(&hero_idx_map, n).copied())
            .collect();
        assert_eq!(merge_idx, vec![Some(1), None]);
        let (mut pw, mut pd, mut sm) = (Vec::new(), Vec::new(), Vec::new());
        compute_skeleton_matrices_indexed(&item_skel, Some(&hero_world), &merge_idx, &mut pw, &mut pd, &mut sm);
        assert_eq!(pw, ref_world);
        assert_eq!(sm, ref_skins);
    }

    #[test]
    fn detects_static_anim_segment_decoders() {
        use super::is_static_anim_segment;
        let decoders = ["CCompressedStaticQuaternion", "CCompressedAnimQuaternion"];
        let static_hdr = [0u8, 0, 1, 0, 1, 0, 8, 0];
        let dyn_hdr = [1u8, 0, 1, 0, 1, 0, 8, 0];
        assert!(is_static_anim_segment(&static_hdr, &decoders));
        assert!(!is_static_anim_segment(&dyn_hdr, &decoders));
    }

    #[test]
    fn texture_pool_merge_clears_oob_and_compacts_unused() {
        use super::*;
        let mut main_pool = TexturePool::default();
        let a = main_pool.push_unique_texture(TextureKind::Srgb, ([1, 1], vec![1, 2, 3, 255]));
        let b = main_pool.push_unique_texture(TextureKind::Srgb, ([1, 1], vec![4, 5, 6, 255]));
        assert_eq!((a, b), (0, 1));

        let other = TexturePool::default();
        let mut parts = vec![NativePart {
            vertices: Vec::new(),
            skin: None,
            indices: Vec::new(),
            color_tex: Some(0), // OOB for empty `other`; must not alias `main_pool.textures[0]`
            normal_tex: None,
            masks1_tex: None,
            masks2_tex: None,
            detail_tex: None,
            detail2_tex: None,
            specular_warp_tex: None,
            diffuse_warp_tex: None,
            fresnel_warp_tex: None,
            env_map: Some(0), // OOB cubemap
            mat: HeroMaterialParams::default(),
        }];
        main_pool.merge_from(other, &mut parts);
        assert_eq!(parts[0].color_tex, None);
        assert_eq!(parts[0].env_map, None);

        // Now reference only texture 1 and compact; texture 0 should be dropped and index 1 -> 0.
        parts[0].color_tex = Some(1);
        main_pool.compact_unused(&mut parts);
        assert_eq!(main_pool.textures.len(), 1);
        assert_eq!(main_pool.textures[0].image.1, vec![4, 5, 6, 255]);
        assert_eq!(parts[0].color_tex, Some(0));
    }

    #[test]
    fn select_valid_frameblocks_filters_and_caps() {
        use super::*;
        let mk_block = |start: i64, end: i64| {
            Kv3::Obj(vec![
                ("m_nStartFrame".into(), Kv3::Int(start)),
                ("m_nEndFrame".into(), Kv3::Int(end)),
            ])
        };
        let blocks = vec![
            mk_block(10, 12), // out of range for count=5
            mk_block(3, 1),   // inverted range
            mk_block(0, 99),  // valid, clamped to 4
        ];
        let valid = select_valid_frameblocks(&blocks, 5, 100).unwrap();
        assert_eq!(valid.len(), 1);
        assert_eq!((valid[0].0, valid[0].1), (0, 4));

        // Thousands of blocks on a 1-frame clip must be rejected instead of allocating unbounded pose arrays.
        let flood = vec![mk_block(0, 0); 3000];
        assert!(select_valid_frameblocks(&flood, 1, 200).is_none());
    }
}
