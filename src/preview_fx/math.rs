use super::*;

pub(super) fn parse_color_blend_type(v: Option<&Kv3>) -> u8 {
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

/// Converts 0..255-scaled RGB control-point values into normalized 0..1 range.
pub(super) fn normalize_cp_rgb(mut rgb: [f32; 3]) -> [f32; 3] {
    if rgb.iter().any(|&c| c > 1.5) {
        rgb = rgb.map(|c| c / 255.0);
    }
    rgb
}

pub(super) fn parse_color_scale(v: Option<&Kv3>, cps: &CpBank) -> ColorScaleInput {
    let Some(v) = v else {
        return ColorScaleInput::Const([1.0, 1.0, 1.0]);
    };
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
        "PVEC_TYPE_LITERAL" => ColorScaleInput::Const(
            v.get("m_vLiteralValue")
                .and_then(Kv3::as_vec3)
                .unwrap_or([1.0, 1.0, 1.0]),
        ),
        "PVEC_TYPE_CP_VALUE" => {
            let cp = v
                .get("m_nControlPoint")
                .and_then(Kv3::as_i32)
                .unwrap_or(0)
                .clamp(0, 63) as usize;
            let scale = v
                .get("m_vCPValueScale")
                .and_then(Kv3::as_vec3)
                .unwrap_or([1.0, 1.0, 1.0]);
            let rgb = normalize_cp_rgb(std::array::from_fn(|i| cps.raw(cp)[i] * scale[i]));
            ColorScaleInput::Const(rgb)
        }
        "PVEC_TYPE_FLOAT_INTERP_GRADIENT" => {
            if let Some(stops_arr) = v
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
                    let use_age_norm = v
                        .get("m_FloatInterp")
                        .and_then(|f| f.get("m_nType"))
                        .and_then(Kv3::as_str)
                        == Some("PF_TYPE_PARTICLE_AGE_NORMALIZED");
                    return ColorScaleInput::Gradient {
                        stops,
                        use_age_norm,
                    };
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

pub(super) fn eval_vec3(v: &Kv3, default: [f32; 3]) -> [f32; 3] {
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

pub(super) fn eval_color_gradient(stops: &[(f32, [f32; 3])], t: f32) -> [f32; 3] {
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

pub(super) fn float_range(v: &Kv3, cps: &CpBank, allow_sign_flip: bool) -> (f32, f32) {
    if let Some(n) = v.as_f32() {
        return (n, n);
    }
    let kind = v.get("m_nType").and_then(Kv3::as_str).unwrap_or("");
    let sign_flip = allow_sign_flip
        && v.get("m_bHasRandomSignFlip")
            .and_then(Kv3::as_bool)
            .unwrap_or(false);
    let (mut lo, hi) = match kind {
        "PF_TYPE_LITERAL" => {
            let x = v
                .get("m_flLiteralValue")
                .and_then(Kv3::as_f32)
                .unwrap_or(0.0);
            (x, x)
        }
        "PF_TYPE_RANDOM_UNIFORM" | "PF_TYPE_RANDOM_BIASED" => {
            let a = v.get("m_flRandomMin").and_then(Kv3::as_f32).unwrap_or(0.0);
            let b = v.get("m_flRandomMax").and_then(Kv3::as_f32).unwrap_or(a);
            let (r0, r1) = (a.min(b), a.max(b));
            let map = CompiledFloatMap::from_kv(v);
            let m0 = map.apply(r0);
            let m1 = map.apply(r1);
            let (mut lo, mut hi) = (m0.min(m1), m0.max(m1));
            if let CompiledFloatMap::Curve(knots) = &map {
                for k in knots {
                    if k.x > r0 && k.x < r1 {
                        lo = lo.min(k.y);
                        hi = hi.max(k.y);
                    }
                }
            }
            (lo, hi)
        }
        "PF_TYPE_CONTROL_POINT_COMPONENT" => {
            let mut rng = 1u64;
            let x = eval_float(v, cps, &mut rng, 0.0);
            (x, x)
        }
        _ => {
            let x = v
                .get("m_flLiteralValue")
                .and_then(Kv3::as_f32)
                .unwrap_or(1.0);
            (x, x)
        }
    };
    if sign_flip && lo >= 0.0 {
        lo = -hi;
    }
    (lo, hi)
}

pub(super) fn eval_float(v: &Kv3, cps: &CpBank, rng: &mut u64, default: f32) -> f32 {
    eval_float_at(v, cps, rng, default, 0.0)
}

pub(super) fn eval_float_at(
    v: &Kv3,
    cps: &CpBank,
    rng: &mut u64,
    default: f32,
    collection_age: f32,
) -> f32 {
    if let Some(n) = v.as_f32() {
        return n;
    }
    let kind = v.get("m_nType").and_then(Kv3::as_str).unwrap_or("");
    let mut sign_flip = false;
    let raw = match kind {
        // Literal inputs retain inactive map settings in compiled resources.
        "PF_TYPE_LITERAL" => {
            return v
                .get("m_flLiteralValue")
                .and_then(Kv3::as_f32)
                .unwrap_or(default)
        }
        "PF_TYPE_RANDOM_UNIFORM" | "PF_TYPE_RANDOM_BIASED" => {
            let a = v
                .get("m_flRandomMin")
                .and_then(Kv3::as_f32)
                .unwrap_or(default);
            let b = v.get("m_flRandomMax").and_then(Kv3::as_f32).unwrap_or(a);
            sign_flip = v.get("m_bHasRandomSignFlip").and_then(Kv3::as_bool) == Some(true);
            rand_range(rng, a.min(b), a.max(b))
        }
        "PF_TYPE_CONTROL_POINT_COMPONENT" => {
            let cp = v
                .get("m_nControlPoint")
                .and_then(Kv3::as_i32)
                .unwrap_or(0)
                .clamp(0, 63) as usize;
            let comp = v
                .get("m_nVectorComponent")
                .and_then(Kv3::as_i32)
                .unwrap_or(0)
                .clamp(0, 2) as usize;
            cps.raw(cp)[comp]
        }
        "PF_TYPE_COLLECTION_AGE" => collection_age,
        _ => {
            return v
                .get("m_flLiteralValue")
                .and_then(Kv3::as_f32)
                .unwrap_or(default)
        }
    };
    let mut mapped = map_float_input(v, raw);
    if sign_flip && rand01(rng) < 0.5 {
        mapped = -mapped;
    }
    mapped
}

#[derive(Clone)]
pub(super) enum CompiledFloatMap {
    Identity,
    Mult(f32),
    Remap { i0: f32, i1: f32, o0: f32, o1: f32 },
    Curve(Vec<ScalarCurveKey>),
}

impl CompiledFloatMap {
    pub(super) fn from_kv(v: &Kv3) -> Self {
        match v.get("m_nMapType").and_then(Kv3::as_str).unwrap_or("") {
            "PF_MAP_TYPE_MULT" => {
                Self::Mult(v.get("m_flMultFactor").and_then(Kv3::as_f32).unwrap_or(1.0))
            }
            "PF_MAP_TYPE_REMAP" => Self::Remap {
                i0: v.get("m_flInput0").and_then(Kv3::as_f32).unwrap_or(0.0),
                i1: v.get("m_flInput1").and_then(Kv3::as_f32).unwrap_or(1.0),
                o0: v.get("m_flOutput0").and_then(Kv3::as_f32).unwrap_or(0.0),
                o1: v.get("m_flOutput1").and_then(Kv3::as_f32).unwrap_or(1.0),
            },
            "PF_MAP_TYPE_CURVE" => {
                let mut knots: Vec<_> = v
                    .get("m_Curve")
                    .and_then(|c| c.get("m_spline"))
                    .and_then(Kv3::as_arr)
                    .into_iter()
                    .flatten()
                    .filter_map(|k| {
                        Some(ScalarCurveKey {
                            x: k.get("x")?.as_f32()?,
                            y: k.get("y")?.as_f32()?,
                            incoming: k.get("m_flSlopeIncoming").and_then(Kv3::as_f32),
                            outgoing: k.get("m_flSlopeOutgoing").and_then(Kv3::as_f32),
                        })
                    })
                    .filter(|k| k.x.is_finite() && k.y.is_finite())
                    .collect();
                knots.sort_by(|a, b| a.x.total_cmp(&b.x));
                Self::Curve(knots)
            }
            _ => Self::Identity,
        }
    }

    #[inline]
    pub(super) fn apply(&self, raw: f32) -> f32 {
        match self {
            Self::Identity => raw,
            Self::Mult(m) => raw * m,
            Self::Remap { i0, i1, o0, o1 } => {
                let t = if (i1 - i0).abs() < 1e-6 {
                    if raw >= *i0 {
                        1.0
                    } else {
                        0.0
                    }
                } else {
                    ((raw - i0) / (i1 - i0)).clamp(0.0, 1.0)
                };
                o0 + (o1 - o0) * t
            }
            Self::Curve(knots) => sample_scalar_curve(knots, raw),
        }
    }
}

#[derive(Clone)]
pub(super) enum FloatInputSource {
    Literal(f32),
    CpComp { cp: usize, comp: usize },
    CollectionAge,
    ParticleNumber,
    ParticleNumberNormalized,
    ParticleFloat(i32),
}

#[derive(Clone)]
pub(super) struct CompiledFloatInput {
    pub(super) source: FloatInputSource,
    pub(super) map: CompiledFloatMap,
}

impl CompiledFloatInput {
    pub(super) fn from_kv(v: &Kv3, default: f32) -> Self {
        if let Some(x) = v.as_f32() {
            return Self {
                source: FloatInputSource::Literal(x),
                map: CompiledFloatMap::Identity,
            };
        }
        let source = match v.get("m_nType").and_then(Kv3::as_str).unwrap_or("") {
            "PF_TYPE_CONTROL_POINT_COMPONENT" => FloatInputSource::CpComp {
                cp: v
                    .get("m_nControlPoint")
                    .and_then(Kv3::as_i32)
                    .unwrap_or(0)
                    .clamp(0, 63) as usize,
                comp: v
                    .get("m_nVectorComponent")
                    .and_then(Kv3::as_i32)
                    .unwrap_or(0)
                    .clamp(0, 2) as usize,
            },
            "PF_TYPE_COLLECTION_AGE" => FloatInputSource::CollectionAge,
            "PF_TYPE_PARTICLE_NUMBER" => FloatInputSource::ParticleNumber,
            "PF_TYPE_PARTICLE_NUMBER_NORMALIZED" => FloatInputSource::ParticleNumberNormalized,
            "PF_TYPE_PARTICLE_FLOAT" => FloatInputSource::ParticleFloat(
                v.get("m_nScalarAttribute")
                    .and_then(Kv3::as_i32)
                    .unwrap_or(3),
            ),
            _ => {
                let lit = v
                    .get("m_flLiteralValue")
                    .and_then(Kv3::as_f32)
                    .unwrap_or(default);
                return Self {
                    source: FloatInputSource::Literal(lit),
                    map: CompiledFloatMap::Identity,
                };
            }
        };
        Self {
            source,
            map: CompiledFloatMap::from_kv(v),
        }
    }

    /// Evaluates collection-level float inputs; returns `None` for per-particle sources.
    #[inline]
    pub(super) fn eval_at(&self, cps: &CpBank, collection_age: f32) -> Option<f32> {
        match self.source {
            FloatInputSource::Literal(x) => Some(x),
            FloatInputSource::CpComp { cp, comp } => Some(self.map.apply(cps.raw(cp)[comp])),
            FloatInputSource::CollectionAge => Some(self.map.apply(collection_age)),
            FloatInputSource::ParticleNumber
            | FloatInputSource::ParticleNumberNormalized
            | FloatInputSource::ParticleFloat(_) => None,
        }
    }
}

pub(super) fn map_float_input(v: &Kv3, raw: f32) -> f32 {
    CompiledFloatMap::from_kv(v).apply(raw)
}

// ---------------------------------------------------------------- math & rng

pub(super) fn s2_world_to_gltf(v: [f32; 3]) -> [f32; 3] {
    [v[1] * S2_SCALE, v[2] * S2_SCALE, v[0] * S2_SCALE]
}

pub(super) use crate::math::{
    cross, dot, len3, mul, normalize, quat_to_mat4, sub, transform_dir, transform_point,
};

pub(super) fn rotate_around_axis(v: [f32; 3], axis: [f32; 3], angle: f32) -> [f32; 3] {
    let (c, s) = (angle.cos(), angle.sin());
    let kxv = cross(axis, v);
    let kdv = dot(axis, v);
    [
        v[0] * c + kxv[0] * s + axis[0] * kdv * (1.0 - c),
        v[1] * c + kxv[1] * s + axis[1] * kdv * (1.0 - c),
        v[2] * c + kxv[2] * s + axis[2] * kdv * (1.0 - c),
    ]
}

pub(super) fn next_u64(state: &mut u64) -> u64 {
    let mut x = *state;
    x ^= x >> 12;
    x ^= x << 25;
    x ^= x >> 27;
    *state = x;
    x.wrapping_mul(0x2545_f491_4f6c_dd1d)
}

pub(super) fn rand01(state: &mut u64) -> f32 {
    ((next_u64(state) >> 40) as f32) / ((1u32 << 24) as f32)
}

pub(super) fn rand_range(state: &mut u64, lo: f32, hi: f32) -> f32 {
    if (hi - lo).abs() < 1e-6 {
        lo
    } else {
        lo + (hi - lo) * rand01(state)
    }
}

/// Exact Schlick bias used by Source 2 `C_OP_InterpolateRadius` (`decompile_2699.c` L206).
pub(super) fn schlick_bias(u: f32, bias: f32) -> f32 {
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
pub(super) fn catmull_rom_f32(p0: f32, p1: f32, p2: f32, p3: f32, t: f32) -> f32 {
    let t2 = t * t;
    let t3 = t2 * t;
    0.5 * ((2.0 * p1)
        + (-p0 + p2) * t
        + (2.0 * p0 - 5.0 * p1 + 4.0 * p2 - p3) * t2
        + (-p0 + 3.0 * p1 - 3.0 * p2 + p3) * t3)
}

pub(super) fn catmull_rom_vec3(
    p0: [f32; 3],
    p1: [f32; 3],
    p2: [f32; 3],
    p3: [f32; 3],
    t: f32,
) -> [f32; 3] {
    [
        catmull_rom_f32(p0[0], p1[0], p2[0], p3[0], t),
        catmull_rom_f32(p0[1], p1[1], p2[1], p3[1], t),
        catmull_rom_f32(p0[2], p1[2], p2[2], p3[2], t),
    ]
}

pub(super) fn lattice_hash(x: i32, y: i32, z: i32, w: i32, salt: u32) -> f32 {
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

pub(super) fn value_noise4(x: f32, y: f32, z: f32, w: f32, salt: u32) -> f32 {
    if !x.is_finite() || !y.is_finite() || !z.is_finite() || !w.is_finite() {
        return 0.0;
    }
    let split = |v: f32| -> (i32, f32) {
        let fl = v.floor();
        let f = (v - fl).clamp(0.0, 1.0);
        let i = (fl.rem_euclid(65536.0) as i32) & 0xFFFF;
        (i, f)
    };
    let (xi, fx) = split(x);
    let (yi, fy) = split(y);
    let (zi, fz) = split(z);
    let (wi, fw) = split(w);
    let sx = fx * fx * (3.0 - 2.0 * fx);
    let sy = fy * fy * (3.0 - 2.0 * fy);
    let sz = fz * fz * (3.0 - 2.0 * fz);
    let sw = fw * fw * (3.0 - 2.0 * fw);

    let mut acc = 0.0f32;
    for dw in 0..=1 {
        let ww = if dw == 0 { 1.0 - sw } else { sw };
        let w1 = wi.wrapping_add(dw) & 0xFFFF;
        for dz in 0..=1 {
            let wz = ww * if dz == 0 { 1.0 - sz } else { sz };
            let z1 = zi.wrapping_add(dz) & 0xFFFF;
            for dy in 0..=1 {
                let wy = wz * if dy == 0 { 1.0 - sy } else { sy };
                let y1 = yi.wrapping_add(dy) & 0xFFFF;
                let n0 = lattice_hash(xi, y1, z1, w1, salt);
                let n1 = lattice_hash(xi.wrapping_add(1) & 0xFFFF, y1, z1, w1, salt);
                acc += wy * (n0 + (n1 - n0) * sx);
            }
        }
    }
    acc
}

/// Coherent 4D vector noise field for `C_OP_VectorNoise` (`0x18019b970`), returning `[-1, 1]^3`.
pub(super) fn coherent_noise3(pos_s2: [f32; 3], time: f32, scale: f32) -> [f32; 3] {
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

pub(super) fn rand_unit_vec3(state: &mut u64) -> [f32; 3] {
    let z = rand_range(state, -1.0, 1.0);
    let a = rand_range(state, 0.0, std::f32::consts::TAU);
    let r = (1.0 - z * z).max(0.0).sqrt();
    [r * a.cos(), z, r * a.sin()]
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn eval_float_at_applies_map_to_random_inputs() {
        let kv = Kv3::parse(
            r#"{ m_nType = "PF_TYPE_RANDOM_UNIFORM" m_flRandomMin = 2.0 m_flRandomMax = 2.0 m_nMapType = "PF_MAP_TYPE_MULT" m_flMultFactor = 3.5 }"#,
        )
        .unwrap();
        let mut rng = 1u64;
        let val = eval_float_at(&kv, &CpBank::default(), &mut rng, 0.0, 0.0);
        assert!((val - 7.0).abs() < 1e-5);

        // Sign flip applies after REMAP so [0, 1] -> [10, 20] flips to [-20, -10] U [10, 20].
        let remap_kv = Kv3::parse(
            r#"{ m_nType = "PF_TYPE_RANDOM_UNIFORM" m_flRandomMin = 1.0 m_flRandomMax = 1.0 m_bHasRandomSignFlip = true m_nMapType = "PF_MAP_TYPE_REMAP" m_flInput0 = 0.0 m_flInput1 = 1.0 m_flOutput0 = 10.0 m_flOutput1 = 20.0 }"#,
        )
        .unwrap();
        let mut saw_neg = false;
        let mut saw_pos = false;
        let mut seed = 123u64;
        for _ in 0..64 {
            let v = eval_float_at(&remap_kv, &CpBank::default(), &mut seed, 0.0, 0.0);
            assert!((v.abs() - 20.0).abs() < 1e-5);
            saw_neg |= v < 0.0;
            saw_pos |= v > 0.0;
        }
        assert!(saw_neg && saw_pos);

        // float_range applies map_float_input before expanding sign flip.
        let range_kv = Kv3::parse(
            r#"{ m_nType = "PF_TYPE_RANDOM_UNIFORM" m_flRandomMin = 0.0 m_flRandomMax = 1.0 m_bHasRandomSignFlip = true m_nMapType = "PF_MAP_TYPE_REMAP" m_flInput0 = 0.0 m_flInput1 = 1.0 m_flOutput0 = 10.0 m_flOutput1 = 20.0 }"#,
        )
        .unwrap();
        let (lo, hi) = float_range(&range_kv, &CpBank::default(), true);
        assert!((lo - (-20.0)).abs() < 1e-5 && (hi - 20.0).abs() < 1e-5);
    }

    #[test]
    fn compiled_float_input_eval_at_returns_none_for_per_particle_sources() {
        let cps = CpBank::default();
        let per_particle = CompiledFloatInput {
            source: FloatInputSource::ParticleNumber,
            map: CompiledFloatMap::Identity,
        };
        assert_eq!(per_particle.eval_at(&cps, 12.0), None);
        let age = CompiledFloatInput {
            source: FloatInputSource::CollectionAge,
            map: CompiledFloatMap::Mult(2.0),
        };
        assert_eq!(age.eval_at(&cps, 3.0), Some(6.0));
    }

    #[test]
    fn normalize_cp_rgb_scales_only_byte_range() {
        let scaled = normalize_cp_rgb([255.0, 127.5, 0.0]);
        assert!((scaled[0] - 1.0).abs() < 1e-5);
        assert!((scaled[1] - 0.5).abs() < 1e-5);
        assert_eq!(scaled[2], 0.0);
        assert_eq!(normalize_cp_rgb([0.8, 1.2, 0.1]), [0.8, 1.2, 0.1]);
    }

    #[test]
    fn value_noise4_handles_extreme_and_non_finite_coords() {
        assert_eq!(value_noise4(f32::NAN, 0.0, 0.0, 0.0, 1), 0.0);
        assert_eq!(value_noise4(0.0, f32::INFINITY, 0.0, 0.0, 1), 0.0);
        assert_eq!(value_noise4(0.0, 0.0, f32::NEG_INFINITY, 0.0, 1), 0.0);
        let v = value_noise4(1e12, -1e12, 65535.999, -1e-10, 7);
        assert!(v.is_finite() && (-1.0..=1.0).contains(&v));
        // Negative coordinates retain full sub-cell precision and stay continuous across 0.
        let at_zero = value_noise4(0.0, 0.5, 0.25, 0.1, 3);
        let below_zero = value_noise4(-1e-4, 0.5, 0.25, 0.1, 3);
        let farther_neg = value_noise4(-0.002, 0.5, 0.25, 0.1, 3);
        assert!((at_zero - below_zero).abs() < 1e-3);
        assert!((below_zero - farther_neg).abs() > 1e-7);
    }
}
