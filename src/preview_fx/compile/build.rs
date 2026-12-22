use super::init::parse_initializer;
use super::ops::parse_operator;
use super::*;

fn initial_sequence_range(kv: &Kv3) -> (i32, i32) {
    let mut seq = kv
        .get("m_nConstantSequenceNumber")
        .and_then(Kv3::as_i32)
        .unwrap_or(0);
    let mut seq_max = seq;
    if let Some(inits) = kv.get("m_Initializers").and_then(Kv3::as_arr) {
        for init in inits {
            if init.get("m_bDisableOperator").and_then(Kv3::as_bool) == Some(true) {
                continue;
            }
            if init.get("_class").and_then(Kv3::as_str) == Some("C_INIT_RandomSequence") {
                if let Some(min_s) = init.get("m_nSequenceMin").and_then(Kv3::as_i32) {
                    seq = min_s;
                    seq_max = init
                        .get("m_nSequenceMax")
                        .and_then(Kv3::as_i32)
                        .unwrap_or(seq)
                        .max(seq);
                }
            }
        }
    }
    (seq, seq_max)
}

fn parse_renderers(
    kv: &Kv3,
    cps: &CpBank,
    seq: i32,
    dummy_rng: &mut u64,
    pak: &mut Option<&mut crate::s2res::PakIndex>,
    textures: &mut Vec<FxTextureData>,
    tex_map: &mut HashMap<(String, i32), usize>,
) -> Vec<RendererDef> {
    let mut renderers = Vec::new();
    let mut rng_val = *dummy_rng;
    {
        let dummy_rng = &mut rng_val;
        if let Some(rends) = kv.get("m_Renderers").and_then(Kv3::as_arr) {
            for r in rends {
                if r.get("m_bDisableOperator").and_then(Kv3::as_bool) == Some(true)
                    || r.get("m_bRefract").and_then(Kv3::as_bool) == Some(true)
                    || r.get("m_flRefractAmount")
                        .and_then(Kv3::as_f32)
                        .is_some_and(|v| v.abs() > 1e-4)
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
                        let min_l = r
                            .get("m_flMinLength")
                            .and_then(Kv3::as_f32)
                            .unwrap_or(0.0)
                            .max(0.0)
                            * S2_SCALE;
                        let max_l = r
                            .get("m_flMaxLength")
                            .and_then(Kv3::as_f32)
                            .unwrap_or(2000.0)
                            .max(0.0)
                            * S2_SCALE;
                        let fade_in = r
                            .get("m_flLengthFadeInTime")
                            .and_then(Kv3::as_f32)
                            .unwrap_or(0.0)
                            .max(0.0);
                        let length_scale = r
                            .get("m_flLengthScale")
                            .and_then(Kv3::as_f32)
                            .unwrap_or(1.0)
                            .max(0.0);
                        let ignore_dt =
                            r.get("m_bIgnoreDT").and_then(Kv3::as_bool).unwrap_or(false);
                        let constrain_ratio = r
                            .get("m_flConstrainRadiusToLengthRatio")
                            .and_then(Kv3::as_f32)
                            .unwrap_or(1.0)
                            .max(0.0);
                        let head_alpha_scale = r
                            .get("m_flHeadAlphaScale")
                            .map(|v| eval_float(v, cps, dummy_rng, 1.0))
                            .unwrap_or(1.0)
                            .clamp(0.0, 2.0);
                        let tail_alpha_scale = r
                            .get("m_flTailAlphaScale")
                            .map(|v| eval_float(v, cps, dummy_rng, 1.0))
                            .unwrap_or(1.0)
                            .clamp(0.0, 2.0);
                        let head_radius_scale = r
                            .get("m_flHeadRadiusScale")
                            .map(|v| eval_float(v, cps, dummy_rng, 1.0))
                            .unwrap_or(1.0)
                            .clamp(0.0, 4.0);
                        let tail_radius_scale = r
                            .get("m_flTailRadiusScale")
                            .map(|v| eval_float(v, cps, dummy_rng, 1.0))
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
                            .map(|v| eval_float(v, cps, dummy_rng, 100.0))
                            .unwrap_or(100.0)
                            .abs()
                            .max(1.0);
                        let v_scroll = r
                            .get("m_flTextureVScrollRate")
                            .map(|v| eval_float(v, cps, dummy_rng, 0.0))
                            .unwrap_or(0.0);
                        let v_offset = r
                            .get("m_flTextureVOffset")
                            .map(|v| eval_float(v, cps, dummy_rng, 0.0))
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
                            .map(|v| eval_float(v, cps, dummy_rng, 0.0))
                            .unwrap_or(0.0)
                            .clamp(0.0, 0.99);
                        RendererKind::DeferredLight { start_falloff }
                    }
                    _ => continue,
                };
                let is_deferred_light = matches!(kind, RendererKind::DeferredLight { .. });
                let tex_path = if is_deferred_light {
                    None
                } else {
                    renderer_texture_path(r)
                };
                if tex_path.as_deref().is_some_and(|p| {
                    p.contains("_normal") || p.contains("warp_") || p.contains("refract")
                }) {
                    continue;
                }
                let blend_str = r
                    .get("m_nOutputBlendMode")
                    .and_then(Kv3::as_str)
                    .unwrap_or("");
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
                let base_input = r
                    .get("m_vecTexturesInput")
                    .and_then(Kv3::as_arr)
                    .and_then(|a| {
                        a.iter().enumerate().find(|(_, i)| {
                            is_color_texture_input(i)
                                && i.get("m_bReplaceTextureWithGradient")
                                    .and_then(Kv3::as_bool)
                                    != Some(true)
                        })
                    });
                if let Some(gradient) = &mut gradient {
                    gradient.first = base_input.is_none_or(|(index, _)| gradient.order < index);
                }
                let base_mix =
                    base_input
                        .map(|(_, input)| texture_mix(input))
                        .unwrap_or(FxTextureMix {
                            channels: 1,
                            blend: 0,
                        });
                let texture_layers = r
                    .get("m_vecTexturesInput")
                    .and_then(Kv3::as_arr)
                    .into_iter()
                    .flatten()
                    .enumerate()
                    .filter(|(index, input)| {
                        is_color_texture_input(input)
                            && Some(*index) != base_input.map(|(i, _)| i)
                            && input
                                .get("m_bReplaceTextureWithGradient")
                                .and_then(Kv3::as_bool)
                                != Some(true)
                    })
                    .map(|(order, input)| {
                        // Source 2 TextureGroup_t defaults an omitted m_hTexture to its built-in soft radial glow
                        // (textures[0]), commonly paired with SPRITECARD_TEXTURE_CHANNEL_MIX_A to mask tiling noise.
                        let texture_idx = match input
                            .get("m_hTexture")
                            .and_then(Kv3::as_str)
                            .filter(|s| !s.trim().is_empty())
                        {
                            Some(path) => {
                                load_texture(pak, &norm_res(path), seq, textures, tex_map)
                            }
                            None => 0,
                        };
                        let controls = input.get("m_TextureControls");
                        let ctrl = |name: &str, default: f32| {
                            controls
                                .and_then(|c| c.get(name))
                                .map(|v| CompiledFloatInput::from_kv(v, default))
                        };
                        let zoom = input.get("m_nTextureType").and_then(Kv3::as_str)
                            == Some("SPRITECARD_TEXTURE_ZOOM");
                        TextureLayerDef {
                            order,
                            texture_idx,
                            mix: texture_mix(input),
                            blend: input
                                .get("m_flTextureBlend")
                                .map(|v| CompiledFloatInput::from_kv(v, 1.0)),
                            scale_u: ctrl("m_flFinalTextureScaleU", 1.0),
                            scale_v: ctrl("m_flFinalTextureScaleV", 1.0),
                            offset_u: ctrl("m_flFinalTextureOffsetU", 0.0),
                            offset_v: ctrl("m_flFinalTextureOffsetV", 0.0),
                            rotation: ctrl("m_flFinalTextureUVRotation", 0.0),
                            zoom_scale: zoom.then(|| {
                                ctrl("m_flZoomScale", 1.0).unwrap_or(CompiledFloatInput {
                                    source: FloatInputSource::Literal(1.0),
                                    map: CompiledFloatMap::Identity,
                                })
                            }),
                        }
                    })
                    .take(3)
                    .collect();
                let add_self = r
                    .get("m_flAddSelfAmount")
                    .map(|v| eval_float(v, cps, dummy_rng, 0.0))
                    .unwrap_or(0.0);
                let overbright = r
                    .get("m_flOverbrightFactor")
                    .map(|v| eval_float(v, cps, dummy_rng, 1.0))
                    .unwrap_or(1.0);
                let anim_rate = r
                    .get("m_flAnimationRate")
                    .map(|v| eval_float(v, cps, dummy_rng, 1.0))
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
                    .map(|v| eval_float(v, cps, dummy_rng, 0.0))
                    .unwrap_or(0.0)
                    * S2_SCALE;
                let camera_bias = camera_bias.clamp(-0.85, 0.85);
                let radius_scale = r
                    .get("m_flRadiusScale")
                    .map(|v| eval_float(v, cps, dummy_rng, 1.0))
                    .unwrap_or(1.0)
                    .clamp(0.0, if is_deferred_light { 100.0 } else { 8.0 });
                let alpha_scale = r
                    .get("m_flAlphaScale")
                    .map(|v| eval_float(v, cps, dummy_rng, 1.0))
                    .unwrap_or(1.0)
                    .clamp(0.0, if is_deferred_light { 16.0 } else { 4.0 });
                // CBaseRendererSource2 defaults feathering min/max to 0/15 Source 2 units.
                // Preserve reversed authored intervals rather than sorting them.
                let depth_feather = r
                    .get("m_nFeatheringMode")
                    .and_then(Kv3::as_str)
                    .filter(|mode| mode.contains("_ON_"))
                    .map(|_| {
                        [
                            r.get("m_flFeatheringMinDist")
                                .map(|v| eval_float(v, cps, dummy_rng, 0.0))
                                .unwrap_or(0.0)
                                * S2_SCALE,
                            r.get("m_flFeatheringMaxDist")
                                .map(|v| eval_float(v, cps, dummy_rng, 15.0))
                                .unwrap_or(15.0)
                                * S2_SCALE,
                        ]
                    })
                    .filter(|[a, b]| a.is_finite() && b.is_finite() && (b - a).abs() > 1e-6);
                let min_size = r
                    .get("m_flMinSize")
                    .and_then(Kv3::as_f32)
                    .unwrap_or(0.0)
                    .max(0.0);
                // FUN_180289910 negates the authored bias; spritecard VS applies it
                // along camera-forward to depth only, leaving screen XY/W intact.
                let depth_bias = r
                    .get("m_flDepthBias")
                    .map(|v| eval_float(v, cps, dummy_rng, 0.0))
                    .unwrap_or(0.0)
                    * S2_SCALE;
                let depth_bias = if depth_bias.is_finite() {
                    depth_bias
                } else {
                    0.0
                };
                let max_size = r
                    .get("m_flMaxSize")
                    .and_then(Kv3::as_f32)
                    .unwrap_or(5000.0)
                    .max(0.0);
                let start_fade_size = r
                    .get("m_flStartFadeSize")
                    .and_then(Kv3::as_f32)
                    .unwrap_or(1e8);
                let end_fade_size = r
                    .get("m_flEndFadeSize")
                    .and_then(Kv3::as_f32)
                    .unwrap_or(2e8);
                let bloom_only = r
                    .get("m_bOnlyRenderInEffectsBloomPass")
                    .and_then(Kv3::as_bool)
                    .unwrap_or(false);
                let color_scale = parse_color_scale(r.get("m_vecColorScale"), cps);
                let color_blend_type = parse_color_blend_type(r.get("m_nColorBlendType"));
                // Skip map-walking ground decals (`ground_decay` Mod2X / `ground_ember`) in the
                // Hero Loadout preview while keeping the emitter alive as a parent spawn anchor
                // for child particle systems.
                let is_ground_walk_decal = tex_path
                    .as_deref()
                    .is_some_and(|p| p.contains("ground_decay") || p.contains("ground_ember"));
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
                    gamma_correct: r
                        .get("m_bGammaCorrectVertexColors")
                        .and_then(Kv3::as_bool)
                        .unwrap_or(true),
                    anim_rate,
                    fit_lifetime: r
                        .get("m_nAnimationType")
                        .and_then(Kv3::as_str)
                        .is_some_and(|s| s.contains("FIT_LIFETIME")),
                    animate_fps: r
                        .get("m_bAnimateInFPS")
                        .and_then(Kv3::as_bool)
                        .unwrap_or(false),
                    interpolate: r
                        .get("m_bInterpolate")
                        .and_then(Kv3::as_bool)
                        .unwrap_or(true),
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
    }
    *dummy_rng = rng_val;
    renderers
}

fn parse_emitters(kv: &Kv3, cps: &CpBank, max_p: i32, dummy_rng: &mut u64) -> Vec<EmitMode> {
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
            let start = e
                .get("m_flStartTime")
                .map(|v| eval_float(v, cps, dummy_rng, 0.0))
                .unwrap_or(0.0)
                .max(0.0);
            match class {
                "C_OP_ContinuousEmitter" => {
                    let rate = e
                        .get("m_flEmitRate")
                        .map(|v| eval_float(v, cps, dummy_rng, 100.0))
                        .unwrap_or(100.0)
                        .clamp(0.0, 160.0);
                    let duration = e
                        .get("m_flEmissionDuration")
                        .map(|v| eval_float(v, cps, dummy_rng, 0.0))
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
                        .map(|v| eval_float(v, cps, dummy_rng, max_p as f32).round() as usize);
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
                        .map(|v| eval_float(v, cps, dummy_rng, max_p as f32).round() as usize)
                        .unwrap_or(max_p as usize)
                        .clamp(1, MAX_EMITTER_PARTICLES);
                    emit_modes.push(EmitMode::Maintain { target, start });
                }
                _ => {}
            }
        }
    }
    emit_modes
}

pub(in crate::preview_fx) struct TextureAtlasSink<'a, 'p> {
    pub(in crate::preview_fx) pak: Option<&'p mut crate::s2res::PakIndex>,
    pub(in crate::preview_fx) textures: &'a mut Vec<FxTextureData>,
    pub(in crate::preview_fx) tex_map: &'a mut HashMap<(String, i32), usize>,
}

pub(in crate::preview_fx) fn build_emitter(
    kv: &Kv3,
    cps: &CpBank,
    eff: &EffectSpec,
    rig: &ModelRig,
    parent_idx: Option<usize>,
    sink: &mut TextureAtlasSink<'_, '_>,
) -> Option<EmitterState> {
    let max_p = kv
        .get("m_nMaxParticles")
        .and_then(Kv3::as_i32)
        .unwrap_or(100);
    if max_p <= 0 {
        return None;
    }
    let (seq, seq_max) = initial_sequence_range(kv);
    let mut dummy_rng = 42u64;
    let renderers = parse_renderers(
        kv,
        cps,
        seq,
        &mut dummy_rng,
        &mut sink.pak,
        sink.textures,
        sink.tex_map,
    );
    let has_children = kv
        .get("m_Children")
        .and_then(Kv3::as_arr)
        .is_some_and(|a| !a.is_empty());
    if renderers.is_empty() && !has_children {
        return None;
    }
    let emit_modes = parse_emitters(kv, cps, max_p, &mut dummy_rng);
    if emit_modes.is_empty() {
        return None;
    }
    let cc = kv
        .get("m_ConstantColor")
        .and_then(Kv3::as_color)
        .unwrap_or([1.0, 1.0, 1.0, 1.0]);
    let const_radius = kv
        .get("m_flConstantRadius")
        .and_then(Kv3::as_f32)
        .unwrap_or(10.0)
        * S2_SCALE;
    let const_life = kv
        .get("m_flConstantLifespan")
        .and_then(Kv3::as_f32)
        .unwrap_or(1.0)
        .max(0.05);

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
        model_points,
        particles: Vec::new(),
        snap_cursor: 0,
        spawn_count: 0,
        defaults: ParticleDefaults {
            const_radius,
            const_life,
            const_color: [cc[0], cc[1], cc[2]],
            const_alpha: cc[3],
        },
        spawn: SpawnConfig {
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
            gem_tint: None,
            init_dist_ops: Vec::new(),
            init_remap_vec_ops: Vec::new(),
            init_count_ops: Vec::new(),
            init_float_inputs: Vec::new(),
        },
        motion: MotionOps {
            decay: false,
            has_basic_movement: false,
            gravity: [0.0; 3],
            drag: 0.0,
            spin_rate: 0.0,
            max_velocity: None,
            distance_culls: Vec::new(),
            constrain_dists: Vec::new(),
            twist_axes: Vec::new(),
            local_accel: [0.0; 3],
            random_forces: Vec::new(),
            vector_noises: Vec::new(),
            osc_vecs: Vec::new(),
            rotate_arounds: Vec::new(),
            attract_cps: Vec::new(),
            rigid_attach_cp: None,
            rigid_lock_pos: false,
            set_to_cp_offset: [0.0; 3],
            set_to_cp_local: false,
        },
        visual: VisualOps {
            alpha_decay_min: None,
            distance_alphas: Vec::new(),
            fade_in_end: 0.0,
            fade_out_start: 1.0,
            radius_interps: Vec::new(),
            clamp_radius: None,
            clamp_alpha: None,
            color_fades: Vec::new(),
            color_gradient: None,
            scalar_noises: Vec::new(),
            set_float_curves: Vec::new(),
            ramp_scalars: Vec::new(),
            lerp_scalars: Vec::new(),
            osc_radii: Vec::new(),
            osc_alpha: None,
        },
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
            parse_initializer(
                init,
                idx < first_multi,
                cps,
                rig,
                item_key.as_deref(),
                &mut st,
            );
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
    let has_continuous = st
        .emitters
        .iter()
        .any(|e| matches!(e, EmitMode::Continuous { .. }));
    if has_continuous && !st.motion.decay {
        st.motion.decay = true;
    }

    Some(st)
}
