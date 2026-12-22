//! Particle color blending and tone mapping.

use super::{srgb_to_linear, BlendMode, RendererDef};

/// Matches Source 2 `g_flToneMapScalarLinear` in `spritecard_pc_50_ps`.
const S2_TONEMAP_SCALAR: f32 = 0.85;

/// Exact Source 2 `m_vecColorScale` + `m_nColorBlendType` evaluation
/// (`particles.dll` `0x18028ad90` + `FUN_18008ab70` + `0x18008ac60`),
/// applied in `[0, 1]` space before `srgb_to_linear` and overbright.
pub(super) fn apply_color_scale(c: [f32; 3], s: [f32; 3], blend_type: u8) -> [f32; 3] {
    let out = match blend_type {
        0 => [c[0] * s[0], c[1] * s[1], c[2] * s[2]], // PARTICLE_COLOR_BLEND_MULTIPLY
        1 | 5 => [
            c[0] * (2.0 * s[0]),
            c[1] * (2.0 * s[1]),
            c[2] * (2.0 * s[2]),
        ], // MULTIPLY2X / MOD2X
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
        9 => s,                                       // PARTICLE_COLOR_BLEND_REPLACE
        10 => [
            (c[0] + s[0]) * 0.5,
            (c[1] + s[1]) * 0.5,
            (c[2] + s[2]) * 0.5,
        ], // PARTICLE_COLOR_BLEND_AVERAGE
        11 => [1.0 - c[0] * s[0], 1.0 - c[1] * s[1], 1.0 - c[2] * s[2]], // PARTICLE_COLOR_BLEND_NEGATE
        12 => {
            let lum = s[0] * 0.2125 + s[1] * 0.7154 + s[2] * 0.0721;
            [c[0] * lum, c[1] * lum, c[2] * lum]
        } // PARTICLE_COLOR_BLEND_LUMINANCE
        _ => [c[0] * s[0], c[1] * s[1], c[2] * s[2]],
    };
    [
        if out[0].is_finite() {
            out[0].clamp(0.0, 1.0)
        } else {
            0.0
        },
        if out[1].is_finite() {
            out[1].clamp(0.0, 1.0)
        } else {
            0.0
        },
        if out[2].is_finite() {
            out[2].clamp(0.0, 1.0)
        } else {
            0.0
        },
    ]
}

/// Exact Source 2 vertex color shading (`spritecard_pc_50_vs` + `spritecard_pc_50_ps` `cb1[1].z`, `cb1[4].xyz`).
pub(super) fn shade_color(
    rgb: [f32; 3],
    alpha: f32,
    col_fade: f32,
    age_norm: f32,
    age: f32,
    r: &RendererDef,
) -> [f32; 4] {
    let rgb = apply_color_scale(rgb, r.color_scale.eval(age_norm, age), r.color_blend_type);
    // spritecard VS selects between the authored color and sRGB conversion.
    // CBaseRendererSource2 +0x17f8 defaults to true, but effects may disable it.
    let lin = if r.gamma_correct {
        rgb.map(srgb_to_linear)
    } else {
        rgb
    };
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
            let mul =
                r.overbright.max(0.0) * (1.0 + r.add_self.max(0.0)) * S2_TONEMAP_SCALAR * col_fade;
            [
                (lin[0] * mul).min(24.0),
                (lin[1] * mul).min(24.0),
                (lin[2] * mul).min(24.0),
                alpha.clamp(0.0, 1.0),
            ]
        }
    }
}
