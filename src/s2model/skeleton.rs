use super::*;

pub(super) struct Skeleton {
    pub(super) names: Vec<String>,
    pub(super) parents: Vec<i32>,
    pub(super) bind_pos: Vec<[f32; 3]>,
    pub(super) bind_rot: Vec<[f32; 4]>,
    /// Precomputed inverse bind-pose world matrices (constant for the lifetime of the skeleton).
    pub(super) inv_bind: Vec<Mat4>,
    pub(super) pose_pos: Vec<[f32; 3]>,
    pub(super) pose_rot: Vec<[f32; 4]>,
}

pub(super) fn compute_inv_bind_matrices(
    parents: &[i32],
    bind_pos: &[[f32; 3]],
    bind_rot: &[[f32; 4]],
) -> Vec<Mat4> {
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
        resolve_bind(
            i,
            parents,
            bind_pos,
            bind_rot,
            &mut bind_world,
            &mut bind_done,
        );
    }
    bind_world.iter().map(invert_rigid).collect()
}

pub(super) fn parse_skeleton(data_kv: &Kv3) -> Skeleton {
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
        .map(|a| {
            a.iter()
                .take(4096)
                .map(|v| v.as_str().unwrap_or("").trim().to_ascii_lowercase())
                .collect()
        })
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
    let loadout = names
        .iter()
        .enumerate()
        .filter(|(_, n)| {
            let n = n.to_ascii_lowercase();
            n.contains("loadout")
                && !["spawn", "taunt", "alt", "death", "rare"]
                    .iter()
                    .any(|s| n.contains(s))
        })
        .min_by_key(|(_, n)| (!n.to_ascii_lowercase().contains("idle"), n.len()))
        .map(|(i, _)| i);
    if loadout.is_some() {
        return loadout;
    }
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

pub(crate) fn pick_activity(
    animations: &[Kv3],
    activity: &str,
    modifiers: &[String],
) -> Option<usize> {
    animations
        .iter()
        .enumerate()
        .filter_map(|(i, anim)| {
            let activities = anim.get("m_activityArray")?.as_arr()?;
            let matches = activities.iter().any(|a| {
                a.get("m_name")
                    .and_then(Kv3::as_str)
                    .is_some_and(|name| name.eq_ignore_ascii_case(activity))
                    && a.get("m_nWeight").and_then(Kv3::as_f32).unwrap_or(1.0) > 0.0
            });
            if !matches {
                return None;
            }
            let mut seen: Vec<&str> = Vec::new();
            let mut matched = 0usize;
            let mut unmatched = 0usize;
            for entry in activities {
                let Some(name) = entry.get("m_name").and_then(Kv3::as_str) else {
                    continue;
                };
                if name.eq_ignore_ascii_case(activity)
                    || seen.iter().any(|s| s.eq_ignore_ascii_case(name))
                {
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
        })
        .min_by_key(|&(i, unmatched, matched)| (unmatched, matched, i))
        .map(|(i, ..)| i)
}

pub(super) fn apply_idle_pose(
    res: &ResourceBlocks<'_>,
    ctrl_kv: &Kv3,
    skel: &mut Skeleton,
    activity: &str,
    modifiers: &[String],
) -> Option<AnimationClip> {
    if skel.names.is_empty() {
        return None;
    }
    let emb_anim = ctrl_kv.get("embedded_animation");
    let agrp_raw = emb_anim
        .and_then(|e| e.get("group_data_block").and_then(Kv3::as_i32))
        .and_then(|i| {
            (i >= 0)
                .then(|| res.blocks.get(i as usize).map(|b| b.1))
                .flatten()
        })
        .or_else(|| res.get(b"AGRP"));
    let anim_raw = emb_anim
        .and_then(|e| e.get("anim_data_block").and_then(Kv3::as_i32))
        .and_then(|i| {
            (i >= 0)
                .then(|| res.blocks.get(i as usize).map(|b| b.1))
                .flatten()
        })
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

    let anim_arr = anim_kv.get("m_animArray").and_then(Kv3::as_arr)?;
    let anim_names: Vec<String> = anim_arr
        .iter()
        .map(|a| {
            a.get("m_name")
                .and_then(Kv3::as_str)
                .unwrap_or("")
                .to_string()
        })
        .collect();
    let by_activity = pick_activity(anim_arr, activity, modifiers);
    let matched_activity = by_activity.is_some();
    let idle_idx = by_activity.or_else(|| pick_idle(&anim_names))?;
    let idle_anim = &anim_arr[idle_idx];

    // Map AGRP bone indices -> model skeleton bone indices by lowercase name.
    let skel_by_name: HashMap<&str, usize> = skel
        .names
        .iter()
        .enumerate()
        .map(|(i, n)| (n.as_str(), i))
        .collect();

    let decode_key = agrp_kv.get("m_decodeKey")?;
    let agrp_bones: Vec<Option<usize>> = decode_key
        .get("m_boneArray")
        .and_then(Kv3::as_arr)
        .map(|arr| {
            arr.iter()
                .map(|b| {
                    let bname = b
                        .get("m_name")
                        .and_then(Kv3::as_str)
                        .unwrap_or("")
                        .trim()
                        .to_ascii_lowercase();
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
                    let var = ch
                        .get("m_szVariableName")
                        .and_then(Kv3::as_str)
                        .unwrap_or("");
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

    let segments = anim_kv.get("m_segmentArray").and_then(Kv3::as_arr)?;

    let data = idle_anim.get("m_pData")?;
    let data = data.as_arr().and_then(|a| a.first()).unwrap_or(data);
    let blocks = data.get("m_frameblockArray")?.as_arr()?;
    let count = data
        .get("m_nFrames")
        .and_then(Kv3::as_i32)
        .unwrap_or(1)
        .max(1) as usize;
    // Keep malformed metadata from allocating gigabytes on the preview thread.
    const MAX_ANIM_POSE_SLOTS: usize = 2_000_000;
    if count > 12000 || count.checked_mul(skel.names.len())? > MAX_ANIM_POSE_SLOTS {
        return None;
    }
    let valid_blocks = select_valid_frameblocks(blocks, count, skel.names.len())?;
    let fps = idle_anim
        .get("fps")
        .or_else(|| idle_anim.get("m_fps"))
        .and_then(Kv3::as_f32)
        .filter(|v| v.is_finite() && *v > 0.0 && *v <= 240.0)
        .unwrap_or(30.0);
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
                    let Some(segment) = index
                        .as_i32()
                        .filter(|i| *i >= 0)
                        .and_then(|i| segments.get(i as usize))
                    else {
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
                        decode_anim_segment(
                            container,
                            &decoders,
                            channel.kind,
                            &channel.elem_to_skel,
                            0,
                            skel,
                        );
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
        if let Some(block) = prepared_blocks
            .iter()
            .find(|b| frame >= b.start && frame <= b.end)
        {
            skel.pose_pos.clone_from(&block.static_pos);
            skel.pose_rot.clone_from(&block.static_rot);
            let local_frame = frame.saturating_sub(block.start);
            for &(container, ch_idx) in &block.dynamic_segments {
                let channel = &channels[ch_idx];
                decode_anim_segment(
                    container,
                    &decoders,
                    channel.kind,
                    &channel.elem_to_skel,
                    local_frame,
                    skel,
                );
            }
        } else {
            skel.pose_pos.clone_from(&skel.bind_pos);
            skel.pose_rot.clone_from(&skel.bind_rot);
        }
        frames.push(AnimationFrame {
            positions: skel.pose_pos.clone(),
            rotations: skel.pose_rot.clone(),
        });
    }
    let clip = AnimationClip {
        fps,
        frames,
        matched_activity,
    };
    clip.sample(0.0, skel);
    Some(clip)
}

pub(super) fn select_valid_frameblocks(
    blocks: &[Kv3],
    count: usize,
    bone_count: usize,
) -> Option<Vec<(usize, usize, &Kv3)>> {
    const MAX_FRAME_BLOCKS: usize = 2048;
    const MAX_ANIM_POSE_SLOTS: usize = 2_000_000;
    let mut valid = Vec::new();
    for block in blocks {
        let start = block
            .get("m_nStartFrame")
            .and_then(Kv3::as_i32)
            .unwrap_or(0)
            .max(0) as usize;
        let end = block
            .get("m_nEndFrame")
            .and_then(Kv3::as_i32)
            .unwrap_or(start as i32)
            .max(0) as usize;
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

pub(super) fn is_static_anim_segment(buf: &[u8], decoders: &[&str]) -> bool {
    let Some(decoder_idx) = rd_u16(buf, 0).map(usize::from) else {
        return false;
    };
    decoders
        .get(decoder_idx)
        .is_some_and(|name| name.contains("Static"))
}

/// Decodes one frame from a single Source 2 `ANIM` segment `m_container` blob.
pub(super) fn decode_anim_segment(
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
    let frame = if dec_name.contains("Static") {
        0
    } else {
        frame
    };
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
                    let (Some(o4), Some(o8)) = (o.checked_add(4), o.checked_add(8)) else {
                        break;
                    };
                    let (Some(x), Some(y), Some(z)) =
                        (rd_f32(data, o), rd_f32(data, o4), rd_f32(data, o8))
                    else {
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
                    let (Some(o2), Some(o4)) = (o.checked_add(2), o.checked_add(4)) else {
                        break;
                    };
                    let (Some(x), Some(y), Some(z)) =
                        (rd_u16(data, o), rd_u16(data, o2), rd_u16(data, o4))
                    else {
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
                let Some(delta_base) = num_elements.checked_mul(12) else {
                    return;
                };
                for i in 0..num_elements {
                    let Some(o) = i.checked_mul(12) else { break };
                    let (Some(o4), Some(o8)) = (o.checked_add(4), o.checked_add(8)) else {
                        break;
                    };
                    let (Some(x), Some(y), Some(z)) =
                        (rd_f32(data, o), rd_f32(data, o4), rd_f32(data, o8))
                    else {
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
                    let (Some(o4), Some(o8), Some(o12)) =
                        (o.checked_add(4), o.checked_add(8), o.checked_add(12))
                    else {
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
pub(super) fn decode_quat48(b: [u8; 6]) -> [f32; 4] {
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

pub(super) fn compute_skeleton_matrices(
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
pub(super) fn compute_skeleton_matrices_indexed(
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
        if let Some(hw) = hero_world.and_then(|w| {
            hero_merge
                .get(i)
                .copied()
                .flatten()
                .and_then(|hi| w.get(hi))
        }) {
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
            bones
                .get(tail)
                .filter(|_| tail.contains('_') || tail.len() > 3)
        })
}

// ---------------------------------------------------------------- Embedded MBUF / MVTX / MIDX
