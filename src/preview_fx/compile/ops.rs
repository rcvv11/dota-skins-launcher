use super::*;

pub(super) fn parse_operator(op: &Kv3, cps: &CpBank, st: &mut EmitterState) {
    let class = op.get("_class").and_then(Kv3::as_str).unwrap_or("");
    parse_op_lifecycle(class, op, cps, st);
    parse_op_scalars(class, op, cps, st);
    parse_op_forces(class, op, cps, st);
    parse_op_osc_and_attach(class, op, cps, st);
}

fn parse_op_lifecycle(class: &str, op: &Kv3, cps: &CpBank, st: &mut EmitterState) {
    match class {
        "C_OP_SnapshotRigidSkinToBones" => {
            st.snapshot_follow = true;
            st.snapshot_follow_normals = op
                .get("m_bTransformNormals")
                .and_then(Kv3::as_bool)
                .unwrap_or(false);
        }
        "C_OP_PositionLock" => {
            let cp = transform_cp(op, "m_nControlPointNumber");
            let start = op
                .get("m_flStartTime_min")
                .and_then(Kv3::as_f32)
                .unwrap_or(1.0);
            let end = op
                .get("m_flEndTime_min")
                .and_then(Kv3::as_f32)
                .unwrap_or(1.0);
            let range = op
                .get("m_flRange")
                .and_then(Kv3::as_f32)
                .unwrap_or(0.0)
                .max(0.0)
                * S2_SCALE;
            st.position_locks.push(PositionLock {
                cp,
                previous: None,
                rotation: op.get("m_bLockRot").and_then(Kv3::as_bool).unwrap_or(false),
                start,
                end,
                previous_scale: op
                    .get("m_flPrevPosScale")
                    .and_then(Kv3::as_f32)
                    .unwrap_or(1.0),
                jump: op
                    .get("m_flJumpThreshold")
                    .and_then(Kv3::as_f32)
                    .unwrap_or(512.0)
                    * S2_SCALE,
                range,
            });
        }
        "C_OP_Decay" => {
            st.motion.decay = true;
        }
        "C_OP_AlphaDecay" => {
            let min_a = op.get("m_flMinAlpha").and_then(Kv3::as_f32).unwrap_or(0.01);
            st.visual.alpha_decay_min = Some(min_a.clamp(0.005, 0.5));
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
                st.visual
                    .distance_alphas
                    .push((cp, in_min, in_max, out_min, out_max, scale));
            }
        }
        "C_OP_BasicMovement" => {
            st.motion.has_basic_movement = true;
            if let Some(g) = op.get("m_Gravity").and_then(Kv3::as_vec3) {
                let gv = s2_world_to_gltf(g);
                st.motion.gravity[0] += gv[0];
                st.motion.gravity[1] += gv[1];
                st.motion.gravity[2] += gv[2];
            }
            if let Some(d) = op.get("m_fDrag").and_then(Kv3::as_f32) {
                st.motion.drag = st.motion.drag.max(d.clamp(0.0, 0.999));
            }
        }
        "C_OP_FadeInSimple" | "C_OP_FadeIn" => {
            let t = op
                .get("m_flFadeInTime")
                .or_else(|| op.get("m_flFadeInTimeMax"))
                .and_then(Kv3::as_f32)
                .unwrap_or(0.25)
                .clamp(0.01, 1.0);
            st.visual.fade_in_end = st.visual.fade_in_end.max(t);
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
            st.visual.fade_out_start = st.visual.fade_out_start.min(start);
        }
        "C_OP_FadeAndKill" => {
            st.motion.decay = true;
            let fi = op
                .get("m_flEndFadeInTime")
                .and_then(Kv3::as_f32)
                .unwrap_or(0.5)
                .clamp(0.0, 1.0);
            let fo = op
                .get("m_flStartFadeOutTime")
                .and_then(Kv3::as_f32)
                .unwrap_or(0.5)
                .clamp(0.0, 1.0);
            st.visual.fade_in_end = st.visual.fade_in_end.max(fi);
            st.visual.fade_out_start = st.visual.fade_out_start.min(fo);
        }
        _ => {}
    }
}

fn parse_op_scalars(class: &str, op: &Kv3, cps: &CpBank, st: &mut EmitterState) {
    match class {
        "C_OP_InterpolateRadius" => {
            let (start_t, end_t) = clamp_time_range(op);
            let start_s = op
                .get("m_flStartScale")
                .and_then(Kv3::as_f32)
                .unwrap_or(1.0)
                .clamp(0.0, 32.0);
            let end_s = op
                .get("m_flEndScale")
                .and_then(Kv3::as_f32)
                .unwrap_or(1.0)
                .clamp(0.0, 32.0);
            let bias = op
                .get("m_flBias")
                .and_then(Kv3::as_f32)
                .unwrap_or(0.5)
                .clamp(0.005, 0.995);
            let ease_in_out = op
                .get("m_bEaseInAndOut")
                .and_then(Kv3::as_bool)
                .unwrap_or(false);
            st.visual.radius_interps.push(RadiusInterp {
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
            let lo = op
                .get("m_flOutputMin")
                .map(|v| eval_float(v, cps, &mut rng, 0.0))
                .unwrap_or(0.0);
            let hi = op
                .get("m_flOutputMax")
                .map(|v| eval_float(v, cps, &mut rng, 1.0))
                .unwrap_or(1.0);
            if !lo.is_finite() || !hi.is_finite() {
                return;
            }
            if field == 3 {
                st.visual.clamp_radius = Some((lo.min(hi) * S2_SCALE, lo.max(hi) * S2_SCALE));
            } else if field == 7 {
                // Keep negative lower bounds so `C_OP_OscillateScalar` can spend part of its
                // cycle below 0 before visible clamping.
                st.visual.clamp_alpha =
                    Some((lo.min(hi).clamp(-20.0, 1.0), lo.max(hi).clamp(-20.0, 2.0)));
            }
        }
        "C_OP_Noise" => {
            let field = op.get("m_nFieldOutput").and_then(Kv3::as_i32).unwrap_or(3);
            if matches!(field, 3 | 4 | 7 | 16) {
                let mut rng = 9u64;
                let lo = op
                    .get("m_flOutputMin")
                    .map(|v| eval_float(v, cps, &mut rng, 0.0))
                    .unwrap_or(0.0);
                let hi = op
                    .get("m_flOutputMax")
                    .map(|v| eval_float(v, cps, &mut rng, 1.0))
                    .unwrap_or(1.0);
                let scale = op
                    .get("m_fl4NoiseScale")
                    .and_then(Kv3::as_f32)
                    .unwrap_or(0.1)
                    .abs()
                    .max(1e-4);
                let additive = op
                    .get("m_bAdditive")
                    .and_then(Kv3::as_bool)
                    .unwrap_or(false);
                let (out_min, out_max) = match field {
                    3 => (lo * S2_SCALE, hi * S2_SCALE),
                    4 => (lo.to_radians(), hi.to_radians()),
                    _ => (lo, hi),
                };
                st.visual.scalar_noises.push(ScalarNoiseOp {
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
                    if matches!(
                        kind,
                        "PF_TYPE_PARTICLE_AGE_NORMALIZED"
                            | "PF_TYPE_PARTICLE_AGE"
                            | "PF_TYPE_PARTICLE_SPEED"
                    ) {
                        let input = match kind {
                            "PF_TYPE_PARTICLE_AGE" => ScalarCurveInput::Age,
                            "PF_TYPE_PARTICLE_SPEED" => ScalarCurveInput::Speed,
                            _ => ScalarCurveInput::NormalizedAge,
                        };
                        if map == "PF_MAP_TYPE_CURVE" {
                            if let Some(spline) = iv
                                .get("m_Curve")
                                .and_then(|c| c.get("m_spline"))
                                .and_then(Kv3::as_arr)
                            {
                                let mut knots: Vec<ScalarCurveKey> = spline
                                    .iter()
                                    .filter_map(|k| {
                                        Some(ScalarCurveKey {
                                            x: k.get("x")?.as_f32()?,
                                            y: k.get("y")?.as_f32()?,
                                            incoming: k
                                                .get("m_flSlopeIncoming")
                                                .and_then(Kv3::as_f32),
                                            outgoing: k
                                                .get("m_flSlopeOutgoing")
                                                .and_then(Kv3::as_f32),
                                        })
                                    })
                                    .filter(|k| k.x.is_finite() && k.y.is_finite())
                                    .collect();
                                if !knots.is_empty() {
                                    knots.sort_by(|a, b| a.x.total_cmp(&b.x));
                                    st.visual.set_float_curves.push(SetFloatCurveOp {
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
                            let mut knots = vec![
                                ScalarCurveKey {
                                    x: i0,
                                    y: o0,
                                    incoming: None,
                                    outgoing: None,
                                },
                                ScalarCurveKey {
                                    x: i1,
                                    y: o1,
                                    incoming: None,
                                    outgoing: None,
                                },
                            ];
                            knots.sort_by(|a, b| a.x.total_cmp(&b.x));
                            st.visual.set_float_curves.push(SetFloatCurveOp {
                                field,
                                knots,
                                scale_mode,
                                input,
                            });
                        }
                    } else if kind == "PF_TYPE_PARTICLE_NOISE" {
                        let lo = iv
                            .get("m_flNoiseOutputMin")
                            .and_then(Kv3::as_f32)
                            .unwrap_or(0.0);
                        let hi = iv
                            .get("m_flNoiseOutputMax")
                            .and_then(Kv3::as_f32)
                            .unwrap_or(1.0);
                        let scale = iv
                            .get("m_flNoiseScale")
                            .and_then(Kv3::as_f32)
                            .unwrap_or(0.1)
                            .abs()
                            .max(1e-4);
                        let (out_min, out_max) = match field {
                            3 => (lo * S2_SCALE, hi * S2_SCALE),
                            4 => (lo.to_radians(), hi.to_radians()),
                            _ => (lo, hi),
                        };
                        st.visual.scalar_noises.push(ScalarNoiseOp {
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
                    st.visual.ramp_scalars.push(RampScalarOp {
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
                st.visual.lerp_scalars.push(LerpScalarOp {
                    field,
                    output,
                    start_t,
                    end_t,
                });
            }
        }
        _ => {}
    }
}

fn parse_op_forces(class: &str, op: &Kv3, cps: &CpBank, st: &mut EmitterState) {
    match class {
        "C_OP_Spin" => {
            let deg = op
                .get("m_nSpinRateDegrees")
                .and_then(Kv3::as_f32)
                .unwrap_or(0.0);
            st.motion.spin_rate += deg.to_radians();
        }
        "C_OP_MaxVelocity" => {
            let max_v = op
                .get("m_flMaxVelocity")
                .and_then(Kv3::as_f32)
                .unwrap_or(0.0)
                * S2_SCALE;
            if max_v > 1e-4 {
                st.motion.max_velocity =
                    Some(st.motion.max_velocity.map_or(max_v, |cur| cur.min(max_v)));
            }
        }
        "C_OP_DistanceCull" => {
            let cp = op
                .get("m_nControlPoint")
                .and_then(Kv3::as_i32)
                .unwrap_or(0)
                .clamp(0, 63) as usize;
            let dist = op.get("m_flDistance").and_then(Kv3::as_f32).unwrap_or(0.0) * S2_SCALE;
            let inside = op
                .get("m_bCullInside")
                .and_then(Kv3::as_bool)
                .unwrap_or(false);
            if dist > 1e-4 {
                st.motion.distance_culls.push((cp, dist, inside));
            }
        }
        "C_OP_ConstrainDistance" => {
            let cp = op
                .get("m_nControlPointNumber")
                .and_then(Kv3::as_i32)
                .unwrap_or(0)
                .clamp(0, 63) as usize;
            let dmin = op
                .get("m_fMinDistance")
                .and_then(Kv3::as_f32)
                .unwrap_or(0.0)
                .max(0.0)
                * S2_SCALE;
            let dmax = op
                .get("m_fMaxDistance")
                .and_then(Kv3::as_f32)
                .unwrap_or(100.0)
                .max(dmin / S2_SCALE)
                * S2_SCALE;
            st.motion.constrain_dists.push((cp, dmin, dmax));
        }
        "C_OP_TwistAroundAxis" => {
            let cp = op
                .get("m_nControlPointNumber")
                .and_then(Kv3::as_i32)
                .unwrap_or(0)
                .clamp(0, 63) as usize;
            let axis = op
                .get("m_TwistAxis")
                .and_then(Kv3::as_vec3)
                .map(s2_world_to_gltf)
                .map(normalize)
                .unwrap_or([0.0, 1.0, 0.0]);
            let force = op
                .get("m_fForceAmount")
                .and_then(Kv3::as_f32)
                .unwrap_or(0.0)
                * S2_SCALE;
            if force.abs() > 1e-4 {
                st.motion
                    .twist_axes
                    .push((cp, axis, force.clamp(-40.0, 40.0)));
            }
        }
        "C_OP_LocalAccelerationForce" => {
            let cp = op
                .get("m_nCP")
                .and_then(Kv3::as_i32)
                .unwrap_or(0)
                .clamp(0, 63) as usize;
            let accel = op
                .get("m_vecAccel")
                .and_then(Kv3::as_vec3)
                .unwrap_or([0.0; 3]);
            let w = transform_dir(
                &cps.mat(cp),
                [
                    accel[0] * S2_SCALE,
                    accel[1] * S2_SCALE,
                    accel[2] * S2_SCALE,
                ],
            );
            st.motion.local_accel[0] += w[0];
            st.motion.local_accel[1] += w[1];
            st.motion.local_accel[2] += w[2];
        }
        "C_OP_RandomForce" => {
            let fmin = op
                .get("m_MinForce")
                .and_then(Kv3::as_vec3)
                .map(s2_world_to_gltf)
                .unwrap_or([0.0; 3]);
            let fmax = op
                .get("m_MaxForce")
                .and_then(Kv3::as_vec3)
                .map(s2_world_to_gltf)
                .unwrap_or(fmin);
            st.motion.random_forces.push((fmin, fmax));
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
                                st.visual.color_gradient = Some(ColorGradientOp {
                                    stops,
                                    use_age_norm,
                                });
                            }
                        }
                    } else if kind == "PVEC_TYPE_LITERAL_COLOR" {
                        if let Some(c) = iv.get("m_LiteralColor").and_then(Kv3::as_color) {
                            let rgb = [c[0], c[1], c[2]];
                            st.spawn.color_ranges.push((rgb, rgb));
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
                let st_t = op
                    .get("m_flFadeStartTime")
                    .and_then(Kv3::as_f32)
                    .unwrap_or(0.0)
                    .clamp(0.0, 1.0);
                let en_t = op
                    .get("m_flFadeEndTime")
                    .and_then(Kv3::as_f32)
                    .unwrap_or(1.0)
                    .clamp(0.0, 1.0);
                st.visual.color_fades.push(([c[0], c[1], c[2]], st_t, en_t));
            }
        }
        "C_OP_VectorNoise" => {
            // Exact Source 2 `C_OP_VectorNoise` (`0x18019b970`): ONLY perturb position when
            // `m_nFieldOutput == 0` (XYZ); ignore normal (21), color (6), etc.
            let field = op.get("m_nFieldOutput").and_then(Kv3::as_i32).unwrap_or(0);
            if field == 0 {
                let vmin = op
                    .get("m_vecOutputMin")
                    .and_then(Kv3::as_vec3)
                    .unwrap_or([0.0; 3]);
                let vmax = op
                    .get("m_vecOutputMax")
                    .and_then(Kv3::as_vec3)
                    .unwrap_or([0.0; 3]);
                let mut g_min = s2_world_to_gltf(vmin);
                let mut g_max = s2_world_to_gltf(vmax);
                for k in 0..3 {
                    if g_min[k] > g_max[k] {
                        std::mem::swap(&mut g_min[k], &mut g_max[k]);
                    }
                }
                let scale = op
                    .get("m_fl4NoiseScale")
                    .and_then(Kv3::as_f32)
                    .unwrap_or(0.05)
                    .abs()
                    .max(1e-4);
                let additive = op
                    .get("m_bAdditive")
                    .and_then(Kv3::as_bool)
                    .unwrap_or(false);
                if additive {
                    st.motion.vector_noises.push(VectorNoiseOp {
                        min: g_min,
                        max: g_max,
                        scale,
                        additive,
                    });
                }
            }
        }
        _ => {}
    }
}

fn parse_op_osc_and_attach(class: &str, op: &Kv3, cps: &CpBank, st: &mut EmitterState) {
    match class {
        "C_OP_CurlNoiseForce" => {
            let amp = op
                .get("m_vecNoiseStrength")
                .or_else(|| op.get("m_vecOutputMax"))
                .and_then(Kv3::as_vec3)
                .map(s2_world_to_gltf)
                .unwrap_or([0.12, 0.12, 0.12]);
            let mag = [
                amp[0].abs().min(0.5),
                amp[1].abs().min(0.5),
                amp[2].abs().min(0.5),
            ];
            let scale = op
                .get("m_fl4NoiseScale")
                .and_then(Kv3::as_f32)
                .unwrap_or(0.05)
                .abs()
                .max(1e-4);
            st.motion.vector_noises.push(VectorNoiseOp {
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
            let rate_max = op
                .get("m_RateMax")
                .and_then(Kv3::as_f32)
                .unwrap_or(rate_min);
            let freq_min = op
                .get("m_FrequencyMin")
                .and_then(Kv3::as_f32)
                .unwrap_or(1.0)
                .abs()
                .max(0.1);
            let freq_max = op
                .get("m_FrequencyMax")
                .and_then(Kv3::as_f32)
                .unwrap_or(freq_min)
                .abs()
                .max(0.1);
            if field == 3 {
                let rate = rate_min.abs().max(rate_max.abs());
                let freq = freq_min.max(freq_max).clamp(0.5, 8.0);
                let amp = (rate * S2_SCALE).min(0.25);
                st.visual.osc_radii.push((amp, freq));
            } else if field == 7 || (field == 16 && st.visual.osc_alpha.is_none()) {
                let osc_mult = op.get("m_flOscMult").and_then(Kv3::as_f32).unwrap_or(2.0);
                let osc_add = op.get("m_flOscAdd").and_then(Kv3::as_f32).unwrap_or(0.5);
                st.visual.osc_alpha = Some(OscScalarOp {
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
            let cp = op
                .get("m_nCP")
                .and_then(Kv3::as_i32)
                .unwrap_or(0)
                .clamp(0, 63) as usize;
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
            st.motion.rotate_arounds.push((cp, axis, rate));
        }
        "C_OP_AttractToControlPoint" => {
            let cp = op
                .get("m_nControlPointNumber")
                .and_then(Kv3::as_i32)
                .unwrap_or(0)
                .clamp(0, 63) as usize;
            let mut rng = 7u64;
            let force = op
                .get("m_fForceAmount")
                .map(|v| eval_float(v, cps, &mut rng, 80.0))
                .unwrap_or(80.0)
                * S2_SCALE;
            let falloff = op
                .get("m_fFalloffPower")
                .and_then(Kv3::as_f32)
                .unwrap_or(0.0)
                .clamp(0.0, 4.0);
            st.motion
                .attract_cps
                .push((cp, force.clamp(-60.0, 60.0), falloff));
        }
        "C_OP_OscillateVector" => {
            let amp = op
                .get("m_RateMax")
                .and_then(Kv3::as_vec3)
                .map(|v| {
                    [
                        v[1].abs() * S2_SCALE,
                        v[2].abs() * S2_SCALE,
                        v[0].abs() * S2_SCALE,
                    ]
                })
                .unwrap_or([0.08, 0.04, 0.08]);
            let freq = op
                .get("m_FrequencyMax")
                .and_then(Kv3::as_vec3)
                .map(|v| v[0].abs().max(v[1].abs()).max(v[2].abs()))
                .unwrap_or(2.0)
                .clamp(0.5, 6.0);
            st.motion
                .osc_vecs
                .push(([amp[0].min(0.25), amp[1].min(0.25), amp[2].min(0.25)], freq));
        }
        "C_OP_MovementRigidAttachToCP" | "C_OP_SetToCP" => {
            let cp = op
                .get("m_nControlPointNumber")
                .and_then(Kv3::as_i32)
                .unwrap_or(0)
                .clamp(0, 63) as usize;
            st.motion.rigid_attach_cp = Some(cp);
            st.motion.rigid_lock_pos = true;
            if class == "C_OP_SetToCP" {
                if let Some(off) = op.get("m_vecOffset").and_then(Kv3::as_vec3) {
                    st.motion.set_to_cp_offset = off;
                    st.motion.set_to_cp_local = op
                        .get("m_bOffsetLocal")
                        .and_then(Kv3::as_bool)
                        .unwrap_or(false);
                }
            }
        }
        "C_OP_RemapCPtoVector"
            if op.get("m_nCPInput").and_then(Kv3::as_i32) == Some(15)
                && op.get("m_nFieldOutput").and_then(Kv3::as_i32) == Some(6) =>
        {
            let raw = cps.raw(15);
            if cps.raw(16)[0] > 0.5 && raw[0] + raw[1] + raw[2] > 1.0 {
                st.spawn.gem_tint = Some([raw[0] / 255.0, raw[1] / 255.0, raw[2] / 255.0]);
            }
        }
        _ => {}
    }
}
