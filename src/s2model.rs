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
    mul as mul_mat4, normalize_or, transform_dir as mul_dir, transform_point as mul_point,
    trs_mat4, Mat4, IDENTITY, S2_TO_GLTF_ROT,
};
use crate::preview_fx::ModelRig;
use crate::s2res::{
    self, norm_res, rd_f32, rd_i32, rd_u16, rd_u32, rd_u64, read_cstr_at, PakIndex, ResourceBlocks,
};

/// Source 2 inches -> glTF meters.
const S2_SCALE: f32 = 0.0254;

/// Inverse (transpose) of `S2_TO_GLTF_ROT`: `v_s2 = (v_gltf.z, v_gltf.x, v_gltf.y)`.
const GLTF_TO_S2_ROT: Mat4 = [
    0.0, 1.0, 0.0, 0.0, 0.0, 0.0, 1.0, 0.0, 1.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 1.0,
];

// ---------------------------------------------------------------- Public scene & material types

mod texture_pool;
#[cfg(test)]
use texture_pool::PooledTexture;
pub use texture_pool::{TextureKind, TexturePool};
mod anim;
use anim::*;
pub use anim::{NativeAnimator, ParticleModelSpec};
mod skeleton;
pub use skeleton::hero_bone;
use skeleton::*;
mod mesh;
use mesh::*;
mod loader;
mod material;
pub use loader::load_native_scene;
use loader::VmdlBuildSink;
use material::*;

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
        if !scale.is_finite() || scale <= 0.0 {
            return;
        }
        let factor = scale / self.animator.entity_scale.max(0.0001);
        self.animator.entity_scale = scale;
        self.rig.entity_scale = scale;
        for part in &mut self.parts {
            for v in part.vertices.as_chunks_mut::<VERTEX_FLOATS>().0 {
                for x in &mut v[..3] {
                    *x *= factor;
                }
            }
            if let Some(skin) = &mut part.skin {
                skin.palette.entity_scale = scale;
            }
        }
        for k in 0..3 {
            self.min[k] *= factor;
            self.max[k] *= factor;
        }
        for map in [&mut self.rig.hero_bones, &mut self.rig.hero_skin_mats] {
            for m in map.values_mut() {
                *m = scale_entity_matrix(*m, factor);
            }
        }
        for maps in [&mut self.rig.item_bones, &mut self.rig.item_skin_mats] {
            for map in maps.values_mut() {
                for m in map.values_mut() {
                    *m = scale_entity_matrix(*m, factor);
                }
            }
        }
        for p in &mut self.rig.hero_points {
            for x in p {
                *x *= factor;
            }
        }
        for points in self.rig.item_points.values_mut() {
            for p in points {
                for x in p {
                    *x *= factor;
                }
            }
        }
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
            prev[0], prev[4], prev[8], 0.0, prev[1], prev[5], prev[9], 0.0, prev[2], prev[6],
            prev[10], 0.0, 0.0, 0.0, 0.0, 1.0,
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
            for v in part.vertices.as_chunks_mut::<VERTEX_FLOATS>().0 {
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
        fwd[0], fwd[1], fwd[2], 0.0, left[0], left[1], left[2], 0.0, up[0], up[1], up[2], 0.0, 0.0,
        0.0, 0.0, 1.0,
    ]
}

fn scale_entity_matrix(mut matrix: Mat4, scale: f32) -> Mat4 {
    for column in 0..4 {
        for row in 0..3 {
            matrix[column * 4 + row] *= scale;
        }
    }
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
                mul_mat4(
                    &mul_mat4(&S2_TO_GLTF_ROT, &scale_mat4_translation(&skin, S2_SCALE)),
                    &GLTF_TO_S2_ROT,
                ),
                self.entity_scale,
            ));
        }
    }
}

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
        f(0),
        f(4),
        f(8),
        0.0,
        f(1),
        f(5),
        f(9),
        0.0,
        f(2),
        f(6),
        f(10),
        0.0,
        f(3),
        f(7),
        f(11),
        1.0,
    ]
}

/// Inverts an orthonormal rigid-body 4x4 matrix (rotation + translation).
fn invert_rigid(m: &Mat4) -> Mat4 {
    let r00 = m[0];
    let r01 = m[4];
    let r02 = m[8];
    let r10 = m[1];
    let r11 = m[5];
    let r12 = m[9];
    let r20 = m[2];
    let r21 = m[6];
    let r22 = m[10];
    let tx = m[12];
    let ty = m[13];
    let tz = m[14];
    let itx = -(r00 * tx + r10 * ty + r20 * tz);
    let ity = -(r01 * tx + r11 * ty + r21 * tz);
    let itz = -(r02 * tx + r12 * ty + r22 * tz);
    [
        r00, r01, r02, 0.0, r10, r11, r12, 0.0, r20, r21, r22, 0.0, itx, ity, itz, 1.0,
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
        main_pool.textures.push(PooledTexture {
            kind: TextureKind::Srgb,
            image: ([1, 1], vec![1, 2, 3, 255]),
        });
        main_pool.tex_keys.push(Some(k.clone()));
        main_pool.tex_index.insert(k.clone(), Some(0));

        let mut other = TexturePool::default();
        other.textures.push(PooledTexture {
            kind: TextureKind::Srgb,
            image: ([1, 1], vec![1, 2, 3, 255]),
        });
        other.tex_keys.push(Some(k.clone()));
        other.tex_index.insert(k, Some(0));
        let unique_idx =
            other.push_unique_texture(TextureKind::Linear, ([1, 1], vec![9, 8, 7, 255]));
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
                bind_pos,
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
        compute_skeleton_matrices_indexed(
            &item_skel,
            Some(&hero_world),
            &merge_idx,
            &mut pw,
            &mut pd,
            &mut sm,
        );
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

    #[test]
    fn decode_mbuf_and_vertex_reject_zero_and_invalid_strides() {
        use super::mesh::{decode_mbuf_bytes, decode_vertex_bytes};
        assert!(decode_mbuf_bytes(&[], 1_000_000, 0, true).is_none());
        assert!(decode_mbuf_bytes(&[], 1_000_000, 0, false).is_none());
        assert!(decode_mbuf_bytes(&[0u8; 30], 10, 0x0400_0000 | 3, false).is_none());
        assert!(decode_vertex_bytes(&[], 1_000_000, 0, false).is_none());
        assert_eq!(decode_mbuf_bytes(&[], 0, 0, true), Some(Vec::new()));
    }
}
