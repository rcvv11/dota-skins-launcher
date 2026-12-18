use super::*;

// ---------------------------------------------------------------- emitter compilation & simulation

#[derive(Clone, Copy)]
pub(super) struct TrailDef {
    pub(super) min_length: f32,
    pub(super) max_length: f32,
    pub(super) length_fade_in: f32,
    pub(super) length_scale: f32,
    pub(super) ignore_dt: bool,
    pub(super) constrain_ratio: f32,
    pub(super) head_alpha_scale: f32,
    pub(super) tail_alpha_scale: f32,
    pub(super) head_radius_scale: f32,
    pub(super) tail_radius_scale: f32,
    pub(super) head_color_scale: [f32; 3],
    pub(super) tail_color_scale: [f32; 3],
}

#[derive(Clone, Copy)]
pub(super) struct RopeDef {
    pub(super) tex_v_world_size: f32,
    pub(super) tex_v_scroll_rate: f32,
    pub(super) tex_v_offset: f32,
    pub(super) tesselation: usize,
}

#[derive(Clone, Copy)]
pub(super) enum RendererKind {
    Sprite,
    Trail(TrailDef),
    Rope(RopeDef),
    DeferredLight { start_falloff: f32 },
}

#[derive(Clone)]
pub(super) enum ColorScaleInput {
    Const([f32; 3]),
    Gradient { stops: Vec<(f32, [f32; 3])>, use_age_norm: bool },
}

impl ColorScaleInput {
    pub(super) fn eval(&self, age_norm: f32, age: f32) -> [f32; 3] {
        match self {
            Self::Const(v) => *v,
            Self::Gradient { stops, use_age_norm } => {
                eval_color_gradient(stops, if *use_age_norm { age_norm } else { age })
            }
        }
    }
}

#[derive(Clone)]
pub(super) struct RendererDef {
    pub(super) kind: RendererKind,
    pub(super) texture_idx: usize,
    pub(super) gradient: Option<FxGradient>,
    pub(super) base_mix: FxTextureMix,
    pub(super) base_enabled: bool,
    pub(super) texture_layers: Vec<TextureLayerDef>,
    pub(super) depth_feather: Option<[f32;2]>,
    pub(super) depth_bias: f32,
    pub(super) bloom_only: bool,
    pub(super) color_scale: ColorScaleInput,
    pub(super) color_blend_type: u8,
    pub(super) blend: BlendMode,
    pub(super) overbright: f32,
    pub(super) add_self: f32,
    pub(super) radius_scale: f32,
    pub(super) alpha_scale: f32,
    pub(super) gamma_correct: bool,
    pub(super) anim_rate: f32,
    pub(super) fit_lifetime: bool,
    pub(super) animate_fps: bool,
    pub(super) interpolate: bool,
    pub(super) flip_u: bool,
    pub(super) flip_v: bool,
    pub(super) align_to_normal: bool,
    pub(super) world_z_aligned: bool,
    pub(super) camera_bias: f32,
    pub(super) min_size: f32,
    pub(super) max_size: f32,
    pub(super) start_fade_size: f32,
    pub(super) end_fade_size: f32,
}

#[derive(Clone, Copy)]
pub(super) struct RadiusInterp {
    pub(super) start_t: f32,
    pub(super) end_t: f32,
    pub(super) start_s: f32,
    pub(super) end_s: f32,
    pub(super) bias: f32,
    pub(super) ease_in_out: bool,
}

#[derive(Clone, Copy)]
pub(super) struct VectorNoiseOp {
    pub(super) min: [f32; 3],
    pub(super) max: [f32; 3],
    pub(super) scale: f32,
    pub(super) additive: bool,
}

#[derive(Clone, Copy)]
pub(super) struct ScalarNoiseOp {
    pub(super) field: i32,
    pub(super) out_min: f32,
    pub(super) out_max: f32,
    pub(super) scale: f32,
    pub(super) additive: bool,
}

#[derive(Clone, Copy)]
pub(super) struct OscScalarOp {
    pub(super) rate_min: f32,
    pub(super) rate_max: f32,
    pub(super) freq_min: f32,
    pub(super) freq_max: f32,
    pub(super) osc_mult: f32,
    pub(super) osc_add: f32,
}

#[derive(Clone)]
pub(super) struct SetFloatCurveOp {
    pub(super) field: i32,
    pub(super) knots: Vec<ScalarCurveKey>,
    pub(super) scale_mode: bool,
    pub(super) input: ScalarCurveInput,
}

pub(super) struct PositionLock {
    pub(super) cp: usize,
    pub(super) previous: Option<Mat4>,
    pub(super) rotation: bool,
    pub(super) start: f32,
    pub(super) end: f32,
    pub(super) previous_scale: f32,
    pub(super) jump: f32,
    pub(super) range: f32,
}

#[derive(Clone,Copy)]
pub(super) enum ScalarCurveInput { NormalizedAge, Age, Speed }

#[derive(Clone)]
pub(super) struct ScalarCurveKey { pub(super) x: f32, pub(super) y: f32, pub(super) incoming: Option<f32>, pub(super) outgoing: Option<f32> }

impl SetFloatCurveOp {
    pub(super) fn value(&self, particle: &Particle, fraction: f32) -> f32 {
        let x = match self.input { ScalarCurveInput::NormalizedAge => fraction, ScalarCurveInput::Age => particle.age, ScalarCurveInput::Speed => len3(particle.vel)/S2_SCALE };
        sample_scalar_curve(&self.knots,x)
    }
}

pub(super) fn sample_scalar_curve(knots: &[ScalarCurveKey], x: f32) -> f32 {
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
pub(super) struct ColorGradientOp {
    pub(super) stops: Vec<(f32, [f32; 3])>,
    pub(super) use_age_norm: bool,
}

#[derive(Clone, Copy)]
pub(super) struct RampScalarOp {
    pub(super) field: i32,
    pub(super) rate_min: f32,
    pub(super) rate_max: f32,
    pub(super) start_t: f32,
    pub(super) end_t: f32,
    pub(super) proportional: bool,
}

#[derive(Clone, Copy)]
pub(super) struct LerpScalarOp {
    pub(super) field: i32,
    pub(super) output: f32,
    pub(super) start_t: f32,
    pub(super) end_t: f32,
}

#[derive(Clone, Copy)]
pub(super) struct InitDistOp {
    pub(super) cp: usize,
    pub(super) in_min: f32,
    pub(super) in_max: f32,
    pub(super) out_min: f32,
    pub(super) out_max: f32,
    pub(super) field: i32,
    pub(super) scale_mode: bool,
}

#[derive(Clone, Copy)]
pub(super) struct InitRemapVecOp {
    pub(super) field_in: i32,
    pub(super) field_out: i32,
    pub(super) in_min: f32,
    pub(super) in_max: f32,
    pub(super) out_min: [f32; 3],
    pub(super) out_max: [f32; 3],
    pub(super) scale_mode: bool,
}

#[derive(Clone, Copy)]
pub(super) struct InitCountOp {
    pub(super) field: i32,
    pub(super) in_min: usize,
    pub(super) in_max: usize,
    pub(super) out_min: f32,
    pub(super) out_max: f32,
    pub(super) scale_mode: bool,
}

#[derive(Clone)]
pub(super) struct Particle {
    pub(super) snapshot_index: Option<usize>,
    pub(super) sequence: i32,
    pub(super) pos: [f32; 3],
    pub(super) prev_pos: [f32; 3],
    pub(super) normal: Option<[f32; 3]>,
    pub(super) trail_vec: [f32; 3],
    pub(super) local_offset: [f32; 3],
    pub(super) vel: [f32; 3],
    pub(super) age: f32,
    pub(super) lifetime: f32,
    pub(super) base_radius: f32,
    pub(super) radius: f32,
    pub(super) base_color: [f32; 3],
    pub(super) color: [f32; 3],
    pub(super) base_alpha: f32,
    pub(super) osc_alpha: f32,
    pub(super) alpha: f32,
    pub(super) base_roll: f32,
    pub(super) roll: f32,
    pub(super) roll_speed: f32,
    pub(super) trail_len: f32,
    pub(super) seed: f32,
}

pub(super) enum EmitMode {
    Continuous { rate: f32, start: f32, duration: f32, acc: f32 },
    Instantaneous { count: usize, start: f32, emitted: bool },
    Maintain { target: usize, start: f32 },
}

pub(super) struct EmitterState {
    pub(super) snapshot_follow: bool,
    pub(super) snapshot_follow_normals: bool,
    pub(super) sequence_range: (i32, i32),
    pub(super) parent_idx: Option<usize>,
    pub(super) has_child_from_parent: bool,
    pub(super) create_from_parent: bool,
    pub(super) inherit_parent_alpha: bool,
    pub(super) max_particles: usize,
    pub(super) max_radius: f32,
    pub(super) start_delay: f32,
    pub(super) elapsed: f32,
    pub(super) last_dt: f32,
    pub(super) cps: CpBank,
    pub(super) position_locks: Vec<PositionLock>,
    pub(super) emitters: Vec<EmitMode>,
    pub(super) renderers: Vec<RendererDef>,
    // Defaults from root CParticleSystemDefinition
    pub(super) const_radius: f32,
    pub(super) const_life: f32,
    pub(super) const_color: [f32; 3],
    pub(super) const_alpha: f32,
    // Spawn behaviour
    pub(super) spawn_shape: SpawnShape,
    pub(super) pos_offset_min: [f32; 3],
    pub(super) pos_offset_max: [f32; 3],
    pub(super) pos_offset_local: bool,
    pub(super) pos_offset_cp: usize,
    pub(super) pos_warp: Option<(usize, [f32; 3], [f32; 3])>, // cp, warp_min, warp_max
    pub(super) place_on_ground: Option<(f32, bool)>,
    pub(super) normal_align_cp: Option<usize>,
    pub(super) vel_min: [f32; 3],
    pub(super) vel_max: [f32; 3],
    pub(super) trail_vec_min: [f32; 3],
    pub(super) trail_vec_max: [f32; 3],
    pub(super) life_range: Option<(f32, f32)>,
    pub(super) radius_range: Option<(f32, f32)>,
    pub(super) creation_noise_radius: Option<(f32, f32, f32)>,
    pub(super) radius_scale_init: f32,
    pub(super) snapshot_radius_cp: Option<(usize, bool)>,
    pub(super) emit_norm_count: usize,
    pub(super) alpha_range: Option<(f32, f32)>,
    pub(super) alpha_scale_init: f32,
    pub(super) roll_range: (f32, f32),
    pub(super) roll_speed_range: (f32, f32),
    pub(super) trail_len_range: (f32, f32),
    pub(super) trail_len_scale_init: f32,
    pub(super) color_ranges: Vec<([f32; 3], [f32; 3])>,
    pub(super) gem_tint: Option<[f32; 3]>,
    pub(super) init_dist_ops: Vec<InitDistOp>,
    pub(super) init_remap_vec_ops: Vec<InitRemapVecOp>,
    pub(super) init_count_ops: Vec<InitCountOp>,
    // Operators
    pub(super) decay: bool,
    pub(super) alpha_decay_min: Option<f32>,
    pub(super) distance_alphas: Vec<(usize, f32, f32, f32, f32, bool)>, // cp, in_min, in_max, out_min, out_max, scale
    pub(super) has_basic_movement: bool,
    pub(super) gravity: [f32; 3],
    pub(super) drag: f32,
    pub(super) fade_in_end: f32,
    pub(super) fade_out_start: f32,
    pub(super) radius_interps: Vec<RadiusInterp>,
    pub(super) clamp_radius: Option<(f32, f32)>,
    pub(super) clamp_alpha: Option<(f32, f32)>,
    pub(super) color_fades: Vec<([f32; 3], f32, f32)>, // target rgb, start_t, end_t
    pub(super) color_gradient: Option<ColorGradientOp>,
    pub(super) vector_noises: Vec<VectorNoiseOp>,
    pub(super) scalar_noises: Vec<ScalarNoiseOp>,
    pub(super) set_float_curves: Vec<SetFloatCurveOp>,
    pub(super) init_float_inputs: Vec<(i32, bool, CompiledFloatInput)>,
    pub(super) ramp_scalars: Vec<RampScalarOp>,
    pub(super) lerp_scalars: Vec<LerpScalarOp>,
    pub(super) spin_rate: f32,
    pub(super) max_velocity: Option<f32>,
    pub(super) distance_culls: Vec<(usize, f32, bool)>, // cp, max_dist_gltf, cull_inside
    pub(super) constrain_dists: Vec<(usize, f32, f32)>, // cp, min_dist, max_dist
    pub(super) twist_axes: Vec<(usize, [f32; 3], f32)>, // cp, axis, force
    pub(super) local_accel: [f32; 3],
    pub(super) random_forces: Vec<([f32; 3], [f32; 3])>,
    pub(super) osc_radii: Vec<(f32, f32)>, // amp, freq
    pub(super) osc_alpha: Option<OscScalarOp>,
    pub(super) osc_vecs: Vec<([f32; 3], f32)>, // amp gltf, freq
    pub(super) rotate_arounds: Vec<(usize, [f32; 3], f32)>, // cp, axis, rate rad/s
    pub(super) attract_cps: Vec<(usize, f32, f32)>, // cp, force_gltf, falloff_power
    pub(super) rigid_attach_cp: Option<usize>,
    pub(super) rigid_lock_pos: bool,
    pub(super) set_to_cp_offset: [f32; 3],
    pub(super) set_to_cp_local: bool,
    // Model sample points for C_INIT_CreateOnModel
    pub(super) model_points: Vec<[f32; 3]>,
    pub(super) particles: Vec<Particle>,
    pub(super) snap_cursor: usize,
    pub(super) spawn_count: usize,
}

#[derive(Clone)]
pub(super) struct SnapshotBinding {
    pub(super) source: SnapshotData,
    pub(super) item_key: Option<String>,
}

#[derive(Clone)]
pub(super) enum SpawnShape {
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
pub(super) fn instantiate_system(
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
        apply_pre_emission(kv, &mut cps, rig.entity_scale);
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
pub(super) fn build_emitter(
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
            if init.get("m_bDisableOperator").and_then(Kv3::as_bool) == Some(true) {
                continue;
            }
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
                        Some(path) => load_texture(pak, &norm_res(path), seq, textures, tex_map),
                        None => 0,
                    };
                    let controls = input.get("m_TextureControls");
                    let ctrl = |name: &str, default: f32| {
                        controls
                            .and_then(|c| c.get(name))
                            .map(|v| CompiledFloatInput::from_kv(v, default))
                    };
                    let zoom = input.get("m_nTextureType").and_then(Kv3::as_str) == Some("SPRITECARD_TEXTURE_ZOOM");
                    TextureLayerDef {
                        order,
                        texture_idx,
                        mix: texture_mix(input),
                        blend: input.get("m_flTextureBlend").map(|v| CompiledFloatInput::from_kv(v, 1.0)),
                        scale_u: ctrl("m_flFinalTextureScaleU", 1.0),
                        scale_v: ctrl("m_flFinalTextureScaleV", 1.0),
                        offset_u: ctrl("m_flFinalTextureOffsetU", 0.0),
                        offset_v: ctrl("m_flFinalTextureOffsetV", 0.0),
                        rotation: ctrl("m_flFinalTextureUVRotation", 0.0),
                        zoom_scale: zoom.then(|| ctrl("m_flZoomScale", 1.0).unwrap_or(CompiledFloatInput {
                            source: FloatInputSource::Literal(1.0),
                            map: CompiledFloatMap::Identity,
                        })),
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
        distance_alphas: Vec::new(),
        has_basic_movement: false,
        gravity: [0.0; 3],
        drag: 0.0,
        fade_in_end: 0.0,
        fade_out_start: 1.0,
        radius_interps: Vec::new(),
        clamp_radius: None,
        clamp_alpha: None,
        color_fades: Vec::new(),
        color_gradient: None,
        vector_noises: Vec::new(),
        scalar_noises: Vec::new(),
        set_float_curves: Vec::new(),
        init_float_inputs: Vec::new(),
        ramp_scalars: Vec::new(),
        lerp_scalars: Vec::new(),
        spin_rate: 0.0,
        max_velocity: None,
        distance_culls: Vec::new(),
        constrain_dists: Vec::new(),
        twist_axes: Vec::new(),
        local_accel: [0.0; 3],
        random_forces: Vec::new(),
        osc_radii: Vec::new(),
        osc_alpha: None,
        osc_vecs: Vec::new(),
        rotate_arounds: Vec::new(),
        attract_cps: Vec::new(),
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


pub(super) fn skin_snapshot<'a>(
    snap: &'a SnapshotData,
    rig: &ModelRig,
    item_key: Option<&str>,
    skinned: bool,
) -> (Vec<[f32; 3]>, Vec<[f32; 3]>) {
    let mut item_skin_keys: Vec<String> = rig.item_skin_mats.keys().cloned().collect();
    item_skin_keys.sort();
    let mut pts = Vec::with_capacity(snap.positions.len());
    let mut norms = Vec::new();
    skin_snapshot_into(snap, rig, item_key, skinned, &item_skin_keys, &mut pts, &mut norms);
    (pts, norms)
}

pub(super) fn skin_snapshot_into<'a>(
    snap: &'a SnapshotData,
    rig: &ModelRig,
    item_key: Option<&str>,
    skinned: bool,
    item_skin_keys: &[String],
    pts: &mut Vec<[f32; 3]>,
    norms: &mut Vec<[f32; 3]>,
) {
    pts.clear();
    pts.reserve(snap.positions.len());
    let has_normals = snap.normals.len() == snap.positions.len();
    norms.clear();
    if has_normals {
        norms.reserve(snap.normals.len());
    }
    let bones = item_key
        .and_then(|k| rig.item_bones.get(k))
        .unwrap_or(&rig.hero_bones);
    let primary_skin = item_key.and_then(|k| rig.item_skin_mats.get(k));
    let mut skin_cache: HashMap<&'a str, Option<Mat4>> = HashMap::new();
    let mut bone_cache: HashMap<&'a str, Option<Mat4>> = HashMap::new();
    let mut lookup_skin_mat = |bname: &'a str| -> Option<Mat4> {
        if let Some(&cached) = skin_cache.get(bname) {
            return cached;
        }
        let found = primary_skin
            .and_then(|sm| lookup_bone(sm, bname))
            .or_else(|| lookup_bone(&rig.hero_skin_mats, bname))
            .or_else(|| {
                for k in item_skin_keys {
                    if let Some(m) = rig.item_skin_mats.get(k).and_then(|sm| lookup_bone(sm, bname)) {
                        return Some(m);
                    }
                }
                None
            });
        skin_cache.insert(bname, found);
        found
    };
    let mut lookup_rigid_bone = |bname: &'a str| -> Option<Mat4> {
        if let Some(&cached) = bone_cache.get(bname) {
            return cached;
        }
        let found = lookup_bone(bones, bname).or_else(|| lookup_bone(&rig.hero_bones, bname));
        bone_cache.insert(bname, found);
        found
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
                    if let Some(sm) = lookup_skin_mat(bname.as_str()) {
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
                if let Some(bm) = lookup_rigid_bone(hb.as_str()) {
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
                    if let Some(bm) = lookup_rigid_bone(bname.as_str()) {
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
}

pub(super) fn parse_initializer(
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
            let a = s2_world_to_gltf(min);
            let b = s2_world_to_gltf(max);
            st.spawn_shape = SpawnShape::Box {
                cp,
                min: [a[0].min(b[0]), a[1].min(b[1]), a[2].min(b[2])],
                max: [a[0].max(b[0]), a[1].max(b[1]), a[2].max(b[2])],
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
                            let cp = value.get("m_nControlPoint").and_then(Kv3::as_i32).unwrap_or(0).clamp(0, 63) as usize;
                            let scale = value.get("m_vCPValueScale").and_then(Kv3::as_vec3).unwrap_or([1.0; 3]);
                            let rgb = normalize_cp_rgb(std::array::from_fn(|i| cps.raw(cp)[i] * scale[i]));
                            (rgb, rgb)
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
                    st.init_float_inputs.push((field, scale_mode, CompiledFloatInput::from_kv(val, 1.0)));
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

pub(super) fn parse_operator(op: &Kv3, cps: &CpBank, st: &mut EmitterState) {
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
                st.distance_alphas.push((cp, in_min, in_max, out_min, out_max, scale));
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
            // In Source 2 both FadeOutSimple (`m_flFadeOutTime`) and FadeOut (`m_flFadeOutTimeMin`)
            // measure duration from the end of lifetime, so fade-out starts at `1.0 - t`.
            let start = (1.0 - t).clamp(0.05, 0.95);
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
            let (start_t, end_t) = clamp_time_range(op);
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
            if !lo.is_finite() || !hi.is_finite() {
                return;
            }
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
                let (start_t, end_t) = clamp_time_range(op);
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
                st.distance_culls.push((cp, dist, inside));
            }
        }
        "C_OP_ConstrainDistance" => {
            let cp = op.get("m_nControlPointNumber").and_then(Kv3::as_i32).unwrap_or(0).clamp(0, 63) as usize;
            let dmin = op.get("m_fMinDistance").and_then(Kv3::as_f32).unwrap_or(0.0).max(0.0) * S2_SCALE;
            let dmax = op.get("m_fMaxDistance").and_then(Kv3::as_f32).unwrap_or(100.0).max(dmin / S2_SCALE) * S2_SCALE;
            st.constrain_dists.push((cp, dmin, dmax));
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
                st.twist_axes.push((cp, axis, force.clamp(-40.0, 40.0)));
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
            st.random_forces.push((fmin, fmax));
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
                st.color_fades.push(([c[0], c[1], c[2]], st_t, en_t));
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
                st.osc_radii.push((amp, freq));
            } else if field == 7 || (field == 16 && st.osc_alpha.is_none()) {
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
            st.rotate_arounds.push((cp, axis, rate));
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
            st.attract_cps.push((cp, force.clamp(-60.0, 60.0), falloff));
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
            st.osc_vecs.push(([amp[0].min(0.25), amp[1].min(0.25), amp[2].min(0.25)], freq));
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

fn clamp_time_range(op: &Kv3) -> (f32, f32) {
    let start_t = op
        .get("m_flStartTime")
        .and_then(Kv3::as_f32)
        .filter(|v| v.is_finite())
        .unwrap_or(0.0)
        .clamp(0.0, 1.0);
    let min_end = (start_t + 1e-4).min(1.0);
    let end_t = op
        .get("m_flEndTime")
        .and_then(Kv3::as_f32)
        .filter(|v| v.is_finite())
        .unwrap_or(1.0)
        .clamp(min_end, 1.0);
    (start_t, end_t)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn clamp_time_range_handles_boundary_and_nan() {
        let kv = Kv3::parse(r#"{ m_flStartTime = 1.0 m_flEndTime = 1.0 }"#).unwrap();
        let (s, e) = clamp_time_range(&kv);
        assert_eq!((s, e), (1.0, 1.0));

        let kv_hi = Kv3::parse(r#"{ m_flStartTime = 0.99999 m_flEndTime = 0.5 }"#).unwrap();
        let (s, e) = clamp_time_range(&kv_hi);
        assert!(s <= e && e == 1.0);

        let kv_nan = Kv3::parse(r#"{ m_flStartTime = nan m_flEndTime = inf }"#).unwrap();
        let (s, e) = clamp_time_range(&kv_nan);
        assert_eq!((s, e), (0.0, 1.0));
    }
}

