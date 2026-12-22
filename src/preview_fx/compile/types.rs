use super::*;

#[derive(Clone, Copy)]
pub(in crate::preview_fx) struct TrailDef {
    pub(in crate::preview_fx) min_length: f32,
    pub(in crate::preview_fx) max_length: f32,
    pub(in crate::preview_fx) length_fade_in: f32,
    pub(in crate::preview_fx) length_scale: f32,
    pub(in crate::preview_fx) ignore_dt: bool,
    pub(in crate::preview_fx) constrain_ratio: f32,
    pub(in crate::preview_fx) head_alpha_scale: f32,
    pub(in crate::preview_fx) tail_alpha_scale: f32,
    pub(in crate::preview_fx) head_radius_scale: f32,
    pub(in crate::preview_fx) tail_radius_scale: f32,
    pub(in crate::preview_fx) head_color_scale: [f32; 3],
    pub(in crate::preview_fx) tail_color_scale: [f32; 3],
}

#[derive(Clone, Copy)]
pub(in crate::preview_fx) struct RopeDef {
    pub(in crate::preview_fx) tex_v_world_size: f32,
    pub(in crate::preview_fx) tex_v_scroll_rate: f32,
    pub(in crate::preview_fx) tex_v_offset: f32,
    pub(in crate::preview_fx) tesselation: usize,
}

#[derive(Clone, Copy)]
pub(in crate::preview_fx) enum RendererKind {
    Sprite,
    Trail(TrailDef),
    Rope(RopeDef),
    DeferredLight { start_falloff: f32 },
}

#[derive(Clone)]
pub(in crate::preview_fx) enum ColorScaleInput {
    Const([f32; 3]),
    Gradient {
        stops: Vec<(f32, [f32; 3])>,
        use_age_norm: bool,
    },
}

impl ColorScaleInput {
    pub(in crate::preview_fx) fn eval(&self, age_norm: f32, age: f32) -> [f32; 3] {
        match self {
            Self::Const(v) => *v,
            Self::Gradient {
                stops,
                use_age_norm,
            } => eval_color_gradient(stops, if *use_age_norm { age_norm } else { age }),
        }
    }
}

#[derive(Clone)]
pub(in crate::preview_fx) struct RendererDef {
    pub(in crate::preview_fx) kind: RendererKind,
    pub(in crate::preview_fx) texture_idx: usize,
    pub(in crate::preview_fx) gradient: Option<FxGradient>,
    pub(in crate::preview_fx) base_mix: FxTextureMix,
    pub(in crate::preview_fx) base_enabled: bool,
    pub(in crate::preview_fx) texture_layers: Vec<TextureLayerDef>,
    pub(in crate::preview_fx) depth_feather: Option<[f32; 2]>,
    pub(in crate::preview_fx) depth_bias: f32,
    pub(in crate::preview_fx) bloom_only: bool,
    pub(in crate::preview_fx) color_scale: ColorScaleInput,
    pub(in crate::preview_fx) color_blend_type: u8,
    pub(in crate::preview_fx) blend: BlendMode,
    pub(in crate::preview_fx) overbright: f32,
    pub(in crate::preview_fx) add_self: f32,
    pub(in crate::preview_fx) radius_scale: f32,
    pub(in crate::preview_fx) alpha_scale: f32,
    pub(in crate::preview_fx) gamma_correct: bool,
    pub(in crate::preview_fx) anim_rate: f32,
    pub(in crate::preview_fx) fit_lifetime: bool,
    pub(in crate::preview_fx) animate_fps: bool,
    pub(in crate::preview_fx) interpolate: bool,
    pub(in crate::preview_fx) flip_u: bool,
    pub(in crate::preview_fx) flip_v: bool,
    pub(in crate::preview_fx) align_to_normal: bool,
    pub(in crate::preview_fx) world_z_aligned: bool,
    pub(in crate::preview_fx) camera_bias: f32,
    pub(in crate::preview_fx) min_size: f32,
    pub(in crate::preview_fx) max_size: f32,
    pub(in crate::preview_fx) start_fade_size: f32,
    pub(in crate::preview_fx) end_fade_size: f32,
}

#[derive(Clone, Copy)]
pub(in crate::preview_fx) struct RadiusInterp {
    pub(in crate::preview_fx) start_t: f32,
    pub(in crate::preview_fx) end_t: f32,
    pub(in crate::preview_fx) start_s: f32,
    pub(in crate::preview_fx) end_s: f32,
    pub(in crate::preview_fx) bias: f32,
    pub(in crate::preview_fx) ease_in_out: bool,
}

#[derive(Clone, Copy)]
pub(in crate::preview_fx) struct VectorNoiseOp {
    pub(in crate::preview_fx) min: [f32; 3],
    pub(in crate::preview_fx) max: [f32; 3],
    pub(in crate::preview_fx) scale: f32,
    pub(in crate::preview_fx) additive: bool,
}

#[derive(Clone, Copy)]
pub(in crate::preview_fx) struct ScalarNoiseOp {
    pub(in crate::preview_fx) field: i32,
    pub(in crate::preview_fx) out_min: f32,
    pub(in crate::preview_fx) out_max: f32,
    pub(in crate::preview_fx) scale: f32,
    pub(in crate::preview_fx) additive: bool,
}

#[derive(Clone, Copy)]
pub(in crate::preview_fx) struct OscScalarOp {
    pub(in crate::preview_fx) rate_min: f32,
    pub(in crate::preview_fx) rate_max: f32,
    pub(in crate::preview_fx) freq_min: f32,
    pub(in crate::preview_fx) freq_max: f32,
    pub(in crate::preview_fx) osc_mult: f32,
    pub(in crate::preview_fx) osc_add: f32,
}

#[derive(Clone)]
pub(in crate::preview_fx) struct SetFloatCurveOp {
    pub(in crate::preview_fx) field: i32,
    pub(in crate::preview_fx) knots: Vec<ScalarCurveKey>,
    pub(in crate::preview_fx) scale_mode: bool,
    pub(in crate::preview_fx) input: ScalarCurveInput,
}

pub(in crate::preview_fx) struct PositionLock {
    pub(in crate::preview_fx) cp: usize,
    pub(in crate::preview_fx) previous: Option<Mat4>,
    pub(in crate::preview_fx) rotation: bool,
    pub(in crate::preview_fx) start: f32,
    pub(in crate::preview_fx) end: f32,
    pub(in crate::preview_fx) previous_scale: f32,
    pub(in crate::preview_fx) jump: f32,
    pub(in crate::preview_fx) range: f32,
}

#[derive(Clone, Copy)]
pub(in crate::preview_fx) enum ScalarCurveInput {
    NormalizedAge,
    Age,
    Speed,
}

#[derive(Clone)]
pub(in crate::preview_fx) struct ScalarCurveKey {
    pub(in crate::preview_fx) x: f32,
    pub(in crate::preview_fx) y: f32,
    pub(in crate::preview_fx) incoming: Option<f32>,
    pub(in crate::preview_fx) outgoing: Option<f32>,
}

impl SetFloatCurveOp {
    pub(in crate::preview_fx) fn value(&self, particle: &Particle, fraction: f32) -> f32 {
        let x = match self.input {
            ScalarCurveInput::NormalizedAge => fraction,
            ScalarCurveInput::Age => particle.age,
            ScalarCurveInput::Speed => len3(particle.vel) / S2_SCALE,
        };
        sample_scalar_curve(&self.knots, x)
    }
}

pub(in crate::preview_fx) fn sample_scalar_curve(knots: &[ScalarCurveKey], x: f32) -> f32 {
    if knots.is_empty() {
        return 1.0;
    }
    if x <= knots[0].x {
        return knots[0].y;
    }
    for pair in knots.windows(2) {
        let (a, b) = (&pair[0], &pair[1]);
        if x <= b.x {
            let width = b.x - a.x;
            if width <= 1e-6 {
                return b.y;
            }
            let t = ((x - a.x) / width).clamp(0.0, 1.0);
            if let (Some(outgoing), Some(incoming)) = (a.outgoing, b.incoming) {
                let t2 = t * t;
                let t3 = t2 * t;
                return (2.0 * t3 - 3.0 * t2 + 1.0) * a.y
                    + (t3 - 2.0 * t2 + t) * width * outgoing
                    + (-2.0 * t3 + 3.0 * t2) * b.y
                    + (t3 - t2) * width * incoming;
            }
            return a.y + (b.y - a.y) * t;
        }
    }
    knots.last().map_or(0.0, |k| k.y)
}

#[derive(Clone)]
pub(in crate::preview_fx) struct ColorGradientOp {
    pub(in crate::preview_fx) stops: Vec<(f32, [f32; 3])>,
    pub(in crate::preview_fx) use_age_norm: bool,
}

#[derive(Clone, Copy)]
pub(in crate::preview_fx) struct RampScalarOp {
    pub(in crate::preview_fx) field: i32,
    pub(in crate::preview_fx) rate_min: f32,
    pub(in crate::preview_fx) rate_max: f32,
    pub(in crate::preview_fx) start_t: f32,
    pub(in crate::preview_fx) end_t: f32,
    pub(in crate::preview_fx) proportional: bool,
}

#[derive(Clone, Copy)]
pub(in crate::preview_fx) struct LerpScalarOp {
    pub(in crate::preview_fx) field: i32,
    pub(in crate::preview_fx) output: f32,
    pub(in crate::preview_fx) start_t: f32,
    pub(in crate::preview_fx) end_t: f32,
}

#[derive(Clone, Copy)]
pub(in crate::preview_fx) struct InitDistOp {
    pub(in crate::preview_fx) cp: usize,
    pub(in crate::preview_fx) in_min: f32,
    pub(in crate::preview_fx) in_max: f32,
    pub(in crate::preview_fx) out_min: f32,
    pub(in crate::preview_fx) out_max: f32,
    pub(in crate::preview_fx) field: i32,
    pub(in crate::preview_fx) scale_mode: bool,
}

#[derive(Clone, Copy)]
pub(in crate::preview_fx) struct InitRemapVecOp {
    pub(in crate::preview_fx) field_in: i32,
    pub(in crate::preview_fx) field_out: i32,
    pub(in crate::preview_fx) in_min: f32,
    pub(in crate::preview_fx) in_max: f32,
    pub(in crate::preview_fx) out_min: [f32; 3],
    pub(in crate::preview_fx) out_max: [f32; 3],
    pub(in crate::preview_fx) scale_mode: bool,
}

#[derive(Clone, Copy)]
pub(in crate::preview_fx) struct InitCountOp {
    pub(in crate::preview_fx) field: i32,
    pub(in crate::preview_fx) in_min: usize,
    pub(in crate::preview_fx) in_max: usize,
    pub(in crate::preview_fx) out_min: f32,
    pub(in crate::preview_fx) out_max: f32,
    pub(in crate::preview_fx) scale_mode: bool,
}

#[derive(Clone)]
pub(in crate::preview_fx) struct Particle {
    pub(in crate::preview_fx) snapshot_index: Option<usize>,
    pub(in crate::preview_fx) sequence: i32,
    pub(in crate::preview_fx) pos: [f32; 3],
    pub(in crate::preview_fx) prev_pos: [f32; 3],
    pub(in crate::preview_fx) normal: Option<[f32; 3]>,
    pub(in crate::preview_fx) trail_vec: [f32; 3],
    pub(in crate::preview_fx) local_offset: [f32; 3],
    pub(in crate::preview_fx) vel: [f32; 3],
    pub(in crate::preview_fx) age: f32,
    pub(in crate::preview_fx) lifetime: f32,
    pub(in crate::preview_fx) base_radius: f32,
    pub(in crate::preview_fx) radius: f32,
    pub(in crate::preview_fx) base_color: [f32; 3],
    pub(in crate::preview_fx) color: [f32; 3],
    pub(in crate::preview_fx) base_alpha: f32,
    pub(in crate::preview_fx) osc_alpha: f32,
    pub(in crate::preview_fx) alpha: f32,
    pub(in crate::preview_fx) base_roll: f32,
    pub(in crate::preview_fx) roll: f32,
    pub(in crate::preview_fx) roll_speed: f32,
    pub(in crate::preview_fx) trail_len: f32,
    pub(in crate::preview_fx) seed: f32,
}

pub(in crate::preview_fx) enum EmitMode {
    Continuous {
        rate: f32,
        start: f32,
        duration: f32,
        acc: f32,
    },
    Instantaneous {
        count: usize,
        start: f32,
        emitted: bool,
    },
    Maintain {
        target: usize,
        start: f32,
    },
}

pub(in crate::preview_fx) struct ParticleDefaults {
    pub(in crate::preview_fx) const_radius: f32,
    pub(in crate::preview_fx) const_life: f32,
    pub(in crate::preview_fx) const_color: [f32; 3],
    pub(in crate::preview_fx) const_alpha: f32,
}

pub(in crate::preview_fx) struct SpawnConfig {
    pub(in crate::preview_fx) spawn_shape: SpawnShape,
    pub(in crate::preview_fx) pos_offset_min: [f32; 3],
    pub(in crate::preview_fx) pos_offset_max: [f32; 3],
    pub(in crate::preview_fx) pos_offset_local: bool,
    pub(in crate::preview_fx) pos_offset_cp: usize,
    pub(in crate::preview_fx) pos_warp: Option<(usize, [f32; 3], [f32; 3])>, // cp, warp_min, warp_max
    pub(in crate::preview_fx) place_on_ground: Option<(f32, bool)>,
    pub(in crate::preview_fx) normal_align_cp: Option<usize>,
    pub(in crate::preview_fx) vel_min: [f32; 3],
    pub(in crate::preview_fx) vel_max: [f32; 3],
    pub(in crate::preview_fx) trail_vec_min: [f32; 3],
    pub(in crate::preview_fx) trail_vec_max: [f32; 3],
    pub(in crate::preview_fx) life_range: Option<(f32, f32)>,
    pub(in crate::preview_fx) radius_range: Option<(f32, f32)>,
    pub(in crate::preview_fx) creation_noise_radius: Option<(f32, f32, f32)>,
    pub(in crate::preview_fx) radius_scale_init: f32,
    pub(in crate::preview_fx) snapshot_radius_cp: Option<(usize, bool)>,
    pub(in crate::preview_fx) emit_norm_count: usize,
    pub(in crate::preview_fx) alpha_range: Option<(f32, f32)>,
    pub(in crate::preview_fx) alpha_scale_init: f32,
    pub(in crate::preview_fx) roll_range: (f32, f32),
    pub(in crate::preview_fx) roll_speed_range: (f32, f32),
    pub(in crate::preview_fx) trail_len_range: (f32, f32),
    pub(in crate::preview_fx) trail_len_scale_init: f32,
    pub(in crate::preview_fx) color_ranges: Vec<([f32; 3], [f32; 3])>,
    pub(in crate::preview_fx) gem_tint: Option<[f32; 3]>,
    pub(in crate::preview_fx) init_dist_ops: Vec<InitDistOp>,
    pub(in crate::preview_fx) init_remap_vec_ops: Vec<InitRemapVecOp>,
    pub(in crate::preview_fx) init_count_ops: Vec<InitCountOp>,
    pub(in crate::preview_fx) init_float_inputs: Vec<(i32, bool, CompiledFloatInput)>,
}

pub(in crate::preview_fx) struct MotionOps {
    pub(in crate::preview_fx) decay: bool,
    pub(in crate::preview_fx) has_basic_movement: bool,
    pub(in crate::preview_fx) gravity: [f32; 3],
    pub(in crate::preview_fx) drag: f32,
    pub(in crate::preview_fx) spin_rate: f32,
    pub(in crate::preview_fx) max_velocity: Option<f32>,
    pub(in crate::preview_fx) distance_culls: Vec<(usize, f32, bool)>, // cp, max_dist_gltf, cull_inside
    pub(in crate::preview_fx) constrain_dists: Vec<(usize, f32, f32)>, // cp, min_dist, max_dist
    pub(in crate::preview_fx) twist_axes: Vec<(usize, [f32; 3], f32)>, // cp, axis, force
    pub(in crate::preview_fx) local_accel: [f32; 3],
    pub(in crate::preview_fx) random_forces: Vec<([f32; 3], [f32; 3])>,
    pub(in crate::preview_fx) vector_noises: Vec<VectorNoiseOp>,
    pub(in crate::preview_fx) osc_vecs: Vec<([f32; 3], f32)>, // amp gltf, freq
    pub(in crate::preview_fx) rotate_arounds: Vec<(usize, [f32; 3], f32)>, // cp, axis, rate rad/s
    pub(in crate::preview_fx) attract_cps: Vec<(usize, f32, f32)>, // cp, force_gltf, falloff_power
    pub(in crate::preview_fx) rigid_attach_cp: Option<usize>,
    pub(in crate::preview_fx) rigid_lock_pos: bool,
    pub(in crate::preview_fx) set_to_cp_offset: [f32; 3],
    pub(in crate::preview_fx) set_to_cp_local: bool,
}

pub(in crate::preview_fx) struct VisualOps {
    pub(in crate::preview_fx) alpha_decay_min: Option<f32>,
    pub(in crate::preview_fx) distance_alphas: Vec<(usize, f32, f32, f32, f32, bool)>, // cp, in_min, in_max, out_min, out_max, scale
    pub(in crate::preview_fx) fade_in_end: f32,
    pub(in crate::preview_fx) fade_out_start: f32,
    pub(in crate::preview_fx) radius_interps: Vec<RadiusInterp>,
    pub(in crate::preview_fx) clamp_radius: Option<(f32, f32)>,
    pub(in crate::preview_fx) clamp_alpha: Option<(f32, f32)>,
    pub(in crate::preview_fx) color_fades: Vec<([f32; 3], f32, f32)>, // target rgb, start_t, end_t
    pub(in crate::preview_fx) color_gradient: Option<ColorGradientOp>,
    pub(in crate::preview_fx) scalar_noises: Vec<ScalarNoiseOp>,
    pub(in crate::preview_fx) set_float_curves: Vec<SetFloatCurveOp>,
    pub(in crate::preview_fx) ramp_scalars: Vec<RampScalarOp>,
    pub(in crate::preview_fx) lerp_scalars: Vec<LerpScalarOp>,
    pub(in crate::preview_fx) osc_radii: Vec<(f32, f32)>, // amp, freq
    pub(in crate::preview_fx) osc_alpha: Option<OscScalarOp>,
}

pub(in crate::preview_fx) struct EmitterState {
    pub(in crate::preview_fx) snapshot_follow: bool,
    pub(in crate::preview_fx) snapshot_follow_normals: bool,
    pub(in crate::preview_fx) sequence_range: (i32, i32),
    pub(in crate::preview_fx) parent_idx: Option<usize>,
    pub(in crate::preview_fx) has_child_from_parent: bool,
    pub(in crate::preview_fx) create_from_parent: bool,
    pub(in crate::preview_fx) inherit_parent_alpha: bool,
    pub(in crate::preview_fx) max_particles: usize,
    pub(in crate::preview_fx) max_radius: f32,
    pub(in crate::preview_fx) start_delay: f32,
    pub(in crate::preview_fx) elapsed: f32,
    pub(in crate::preview_fx) last_dt: f32,
    pub(in crate::preview_fx) cps: CpBank,
    pub(in crate::preview_fx) position_locks: Vec<PositionLock>,
    pub(in crate::preview_fx) emitters: Vec<EmitMode>,
    pub(in crate::preview_fx) renderers: Vec<RendererDef>,
    pub(in crate::preview_fx) model_points: Vec<[f32; 3]>,
    pub(in crate::preview_fx) particles: Vec<Particle>,
    pub(in crate::preview_fx) snap_cursor: usize,
    pub(in crate::preview_fx) spawn_count: usize,
    pub(in crate::preview_fx) defaults: ParticleDefaults,
    pub(in crate::preview_fx) spawn: SpawnConfig,
    pub(in crate::preview_fx) motion: MotionOps,
    pub(in crate::preview_fx) visual: VisualOps,
}

#[derive(Clone)]
pub(in crate::preview_fx) struct SnapshotBinding {
    pub(in crate::preview_fx) source: SnapshotData,
    pub(in crate::preview_fx) item_key: Option<String>,
}

#[derive(Clone)]
pub(in crate::preview_fx) enum SpawnShape {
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
    Box {
        cp: usize,
        min: [f32; 3],
        max: [f32; 3],
    },
    Snapshot {
        local_cp: usize,
        skinned: bool,
        random: bool,
        points: Vec<[f32; 3]>,
        normals: Vec<[f32; 3]>,
        binding: Option<Box<SnapshotBinding>>,
    },
    ModelSurface,
    SequentialPath {
        start_cp: usize,
        end_cp: usize,
        count: usize,
    },
    ParentParticles,
}
