use super::*;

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
    step(crate::tr!(
        "Чтение моделей из игры…",
        "Reading models from the game…"
    ));

    s2res::with_cached_pak(pak_path, |pak| {
        load_native_scene_with_pak(
            pak,
            models,
            model_styles,
            hero,
            activity,
            activity_modifiers,
            step,
        )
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
            step(crate::tr!(
                "Сборка героя и стойки…",
                "Building hero and idle stance…"
            ));
        } else if n == 1 {
            step(crate::tr!(
                "Сборка предметов и материалов…",
                "Building items and materials…"
            ));
        }

        let style = model_styles.get(&key).copied();
        let start_parts = parts.len();
        let merge_ref = if n == 0 { None } else { hero_bones_s2.as_ref() };

        let Some(model_rig) = load_single_vmdl(
            pak,
            &blob,
            &VmdlLoadOpts {
                activity: hero.then_some(activity.unwrap_or("ACT_DOTA_LOADOUT")),
                activity_modifiers,
                style,
                parent_material_group: hero_material_group.as_deref(),
                merge_into: merge_ref,
            },
            &mut VmdlBuildSink {
                mat_cache: &mut mat_cache,
                textures: &mut textures,
                out_parts: &mut parts,
                min: &mut min,
                max: &mut max,
            },
        ) else {
            continue;
        };

        loaded += 1;
        for part in &mut parts[start_parts..] {
            if let Some(skin) = &mut part.skin {
                skin.palette.rig = animator.rigs.len();
            }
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
            rig.item_skin_mats
                .insert(key.clone(), model_rig.skin_mats_gltf);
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

pub(super) fn sample_native_points(parts: &[NativePart], max_points: usize) -> Vec<[f32; 3]> {
    let total_verts: usize = parts.iter().map(|p| p.vertices.len() / VERTEX_FLOATS).sum();
    if total_verts == 0 {
        return Vec::new();
    }
    let stride = (total_verts / max_points).max(1);
    let mut out = Vec::with_capacity(max_points.min(total_verts));
    let mut idx = 0usize;
    for p in parts {
        for v in p.vertices.as_chunks::<VERTEX_FLOATS>().0 {
            if idx.is_multiple_of(stride) {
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

pub(super) struct LoadedRig {
    bones_s2: HashMap<String, Mat4>,
    bones_gltf: HashMap<String, Mat4>,
    skin_mats_gltf: HashMap<String, Mat4>,
    skeleton: Skeleton,
    clip: Option<AnimationClip>,
    material_group: Option<String>,
}

pub(super) struct VmdlLoadOpts<'a> {
    pub(super) activity: Option<&'a str>,
    pub(super) activity_modifiers: &'a [String],
    pub(super) style: Option<u32>,
    pub(super) parent_material_group: Option<&'a str>,
    pub(super) merge_into: Option<&'a HashMap<String, Mat4>>,
}

pub(super) struct VmdlBuildSink<'a> {
    pub(super) mat_cache: &'a mut HashMap<String, ParsedMaterial>,
    pub(super) textures: &'a mut TexturePool,
    pub(super) out_parts: &'a mut Vec<NativePart>,
    pub(super) min: &'a mut [f32; 3],
    pub(super) max: &'a mut [f32; 3],
}

pub(super) fn load_single_vmdl(
    pak: &mut PakIndex,
    blob: &[u8],
    opts: &VmdlLoadOpts<'_>,
    sink: &mut VmdlBuildSink<'_>,
) -> Option<LoadedRig> {
    let VmdlLoadOpts {
        activity,
        activity_modifiers,
        style,
        parent_material_group,
        merge_into,
    } = *opts;
    let res = ResourceBlocks::parse(blob)?;
    let data_kv = s2res::parse_kv3_block(res.get(b"DATA")?)?;
    let ctrl_kv = res.get(b"CTRL").and_then(s2res::parse_kv3_block);

    // 1. Parse skeleton bind pose from DATA.m_modelSkeleton.
    let mut skel = parse_skeleton(&data_kv);

    // Wearables may have independent animated bones while shared bones still follow
    // the hero through the bone merge below.
    let clip = activity.and_then(|activity| {
        ctrl_kv
            .as_ref()
            .and_then(|ctrl| apply_idle_pose(&res, ctrl, &mut skel, activity, activity_modifiers))
    });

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
        bones_gltf.insert(
            name.clone(),
            mul_mat4(&S2_TO_GLTF_ROT, &scale_mat4_translation(&pw, S2_SCALE)),
        );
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
        .map(|a| {
            a.iter()
                .map(|v| v.as_i32().unwrap_or(0).max(0) as usize)
                .collect()
        })
        .unwrap_or_default();
    let data_remap_starts: Vec<usize> = data_kv
        .get("m_remappingTableStarts")
        .and_then(Kv3::as_arr)
        .map(|a| {
            a.iter()
                .map(|v| v.as_i32().unwrap_or(0).max(0) as usize)
                .collect()
        })
        .unwrap_or_default();

    // 4. Material group style remapping (`m_materialGroups[0]` -> `m_materialGroups[style]`).
    let groups = data_kv
        .get("m_materialGroups")
        .and_then(Kv3::as_arr)
        .unwrap_or(&[]);
    let style = select_material_group(groups, style, parent_material_group);
    let material_group = groups
        .get(style as usize)
        .and_then(|g| g.get("m_name"))
        .and_then(Kv3::as_str)
        .map(str::to_owned);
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
                &MeshExtractCtx {
                    mdat_kv: &mdat_kv,
                    buffers: &buffers,
                    posed_world_s2: &posed_world_s2,
                    skin_s2: &skin_s2,
                    skel_name_to_idx: &skel_name_to_idx,
                    data_remap: &data_remap,
                    mesh_remap_start,
                    mat_remap: &mat_remap,
                },
                sink,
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

pub(super) fn select_material_group(
    groups: &[Kv3],
    explicit: Option<u32>,
    parent: Option<&str>,
) -> u32 {
    // Explicit item groups (including group zero) win. Otherwise a wearable
    // can follow the body's named group; group indices need not match.
    explicit.unwrap_or_else(|| {
        parent
            .and_then(|name| {
                groups.iter().position(|g| {
                    g.get("m_name")
                        .and_then(Kv3::as_str)
                        .is_some_and(|n| n.eq_ignore_ascii_case(name))
                })
            })
            .map(|i| i as u32)
            .unwrap_or(0)
    })
}

pub(super) fn build_material_remap(data_kv: &Kv3, style: u32) -> HashMap<String, String> {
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
