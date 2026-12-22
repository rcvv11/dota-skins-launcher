use super::*;

// ---------------------------------------------------------------- loading pipeline (native VPK)

/// One particle-driven mesh (`C_OP_RenderModels`) rigidly attached to a hero bone.
#[derive(Clone, Debug)]
pub struct ModelParticleSpec {
    pub model: String,
    pub bone_name: String,
    pub attach_pos_s2: [f32; 3],
    pub attach_rot_s2: [f32; 4],
    pub euler_s2: [f32; 3],
    pub scale: f32,
    pub color: [f32; 3],
}

/// Extracts `C_OP_RenderModels` attachments from resolved effects so the 3D preview can
/// skin and draw them with the hero's GPU animation palette and prismatic gem tint.
pub fn resolve_model_particles(
    pak: &Path,
    models: &[String],
    effects: &[EffectSpec],
) -> Vec<ModelParticleSpec> {
    if effects.is_empty() || models.is_empty() {
        return Vec::new();
    }
    let mut out = Vec::new();
    let _ = crate::s2res::with_cached_pak(pak, |p| {
        let mut attachments: Option<HashMap<String, HashMap<String, AttachmentDef>>> = None;
        for eff in effects {
            let key = norm_res(&eff.particle);
            let Some(blob) = p.read(&format!("{key}_c")) else {
                continue;
            };
            let Some(res) = crate::s2res::ResourceBlocks::parse(&blob) else {
                continue;
            };
            let Some(blk) = res.get(b"DATA") else {
                continue;
            };
            let Some(kv) = crate::s2res::parse_kv3_block(blk) else {
                continue;
            };
            let Some(renderers) = kv.get("m_Renderers").and_then(Kv3::as_arr) else {
                continue;
            };
            let mut model_path: Option<String> = None;
            let mut radius_scale = 1.0f32;
            for r in renderers {
                if r.get("m_bDisableOperator").and_then(Kv3::as_bool) == Some(true) {
                    continue;
                }
                if r.get("_class").and_then(Kv3::as_str) == Some("C_OP_RenderModels") {
                    if let Some(m) = r
                        .get("m_ModelList")
                        .and_then(Kv3::as_arr)
                        .and_then(|a| a.first())
                        .and_then(|e| e.get("m_model"))
                        .and_then(Kv3::as_str)
                    {
                        let norm = norm_res(m);
                        if norm.ends_with(".vmdl") {
                            model_path = Some(norm);
                            radius_scale = r
                                .get("m_flRadiusScale")
                                .and_then(Kv3::as_f32)
                                .unwrap_or(1.0);
                            break;
                        }
                    }
                }
            }
            let Some(model) = model_path else { continue };
            // Find CP 0 attachment driver.
            let mut att_name: Option<String> = None;
            if let Some(cfgs) = kv.get("m_controlPointConfigurations").and_then(Kv3::as_arr) {
                'cfg: for cfg in cfgs {
                    if let Some(drivers) = cfg.get("m_drivers").and_then(Kv3::as_arr) {
                        for d in drivers {
                            let cp = d.get("m_iControlPoint").and_then(Kv3::as_i32).unwrap_or(0);
                            if cp == 0 {
                                if let Some(an) = d.get("m_attachmentName").and_then(Kv3::as_str) {
                                    let trimmed = an.trim();
                                    if !trimmed.is_empty() {
                                        att_name = Some(trimmed.to_ascii_lowercase());
                                        break 'cfg;
                                    }
                                }
                            }
                        }
                    }
                }
            }
            let Some(att_name) = att_name else { continue };
            let att_map = attachments.get_or_insert_with(|| load_attachments_native(p, models));
            let hero_key = norm_res(&models[0]);
            let att = att_map
                .get(&hero_key)
                .and_then(|m| m.get(&att_name))
                .or_else(|| {
                    eff.item_model
                        .as_deref()
                        .and_then(|im| att_map.get(&norm_res(im)))
                        .and_then(|m| m.get(&att_name))
                })
                .or_else(|| att_map.values().find_map(|m| m.get(&att_name)));
            let Some(att) = att else { continue };
            let mut euler_s2 = [0.0f32; 3];
            if let Some(ops) = kv.get("m_Operators").and_then(Kv3::as_arr) {
                for op in ops {
                    if op.get("m_bDisableOperator").and_then(Kv3::as_bool) == Some(true) {
                        continue;
                    }
                    if op.get("_class").and_then(Kv3::as_str)
                        == Some("C_OP_RemapCPOrientationToRotations")
                    {
                        if let Some(v) = op.get("m_vecRotation").and_then(Kv3::as_vec3) {
                            euler_s2 = v;
                        }
                    }
                }
            }
            let mut has_radius_from_cp = false;
            let mut uses_gem_cp15 = false;
            if let Some(inits) = kv.get("m_Initializers").and_then(Kv3::as_arr) {
                for init in inits {
                    if init.get("m_bDisableOperator").and_then(Kv3::as_bool) == Some(true) {
                        continue;
                    }
                    match init.get("_class").and_then(Kv3::as_str).unwrap_or("") {
                        "C_INIT_RadiusFromCPObject" => has_radius_from_cp = true,
                        "C_INIT_RemapCPtoVector"
                            if init.get("m_nCPInput").and_then(Kv3::as_i32) == Some(15)
                                && init
                                    .get("m_nFieldOutput")
                                    .and_then(Kv3::as_i32)
                                    .unwrap_or(6)
                                    == 6 =>
                        {
                            uses_gem_cp15 = true;
                        }
                        _ => {}
                    }
                }
            }
            let scale =
                (if has_radius_from_cp { 0.5 } else { 1.0 }) * radius_scale.clamp(0.05, 4.0);
            let color = if uses_gem_cp15 {
                eff.gem_rgb
                    .map(|c| [c[0] / 255.0, c[1] / 255.0, c[2] / 255.0])
                    .unwrap_or_else(|| {
                        kv.get("m_ConstantColor")
                            .and_then(Kv3::as_color)
                            .map(|c| [c[0], c[1], c[2]])
                            .unwrap_or([1.0, 1.0, 1.0])
                    })
            } else {
                kv.get("m_ConstantColor")
                    .and_then(Kv3::as_color)
                    .map(|c| [c[0], c[1], c[2]])
                    .unwrap_or([1.0, 1.0, 1.0])
            };
            out.push(ModelParticleSpec {
                model,
                bone_name: att.bone.clone(),
                attach_pos_s2: att.offset,
                attach_rot_s2: att.rot,
                euler_s2,
                scale,
                color,
            });
        }
    });
    out
}

/// Loads all requested item ambient particles directly from `pak01_dir.vpk`
/// via our native Source 2 reader (`s2res`), compiles the particle hierarchy
/// against `rig`, and pre-warms the simulation.
pub fn load_scene(
    pak: &Path,
    models: &[String],
    effects: &[EffectSpec],
    rig: &ModelRig,
    step: &dyn Fn(&'static str),
) -> FxScene {
    if effects.is_empty() || !pak.is_file() {
        return FxScene::default();
    }

    step(crate::tr!(
        "Загрузка эффектов предметов…",
        "Loading item effects…"
    ));

    let Some((textures, mut emitters, attachments)) =
        crate::s2res::with_cached_pak(pak, |pak_idx| {
            // 1. Attachments from hero + item models (native `.vmdl_c` `MDAT` binary KV3).
            let attachments = load_attachments_native(pak_idx, models);

            // 2. Recursively parse `.vpcf_c` DATA blocks directly from VPK binary KV3.
            let root_paths: Vec<String> = effects.iter().map(|e| norm_res(&e.particle)).collect();
            let parsed_vpcf = load_vpcf_tree_native(pak_idx, &root_paths);

            // Collect referenced `.vsnap` snapshots.
            let mut needed_snaps: HashSet<String> = HashSet::new();
            let mut _needed_texs: HashSet<String> = HashSet::new();
            for kv in parsed_vpcf.values() {
                collect_refs(kv, &mut needed_snaps, &mut _needed_texs);
            }

            // 3. Load snapshots directly from `.vsnap_c` `DATA` + `SNAP` (preserves full skinning & normals).
            let snapshots = load_snapshots_native(pak_idx, &needed_snaps);

            // 4. Texture pool: index 0 is always a smooth procedural radial glow fallback.
            let mut textures = vec![make_soft_glow_texture()];
            let mut tex_map: HashMap<(String, i32), usize> = HashMap::new();

            // 5. Instantiate emitters for every root EffectSpec and its child hierarchy.
            let mut emitters = Vec::new();
            for eff in effects {
                let root_key = norm_res(&eff.particle);
                let Some(root_kv) = parsed_vpcf.get(&root_key) else {
                    continue;
                };
                let Some(mut cps) = build_root_cps(root_kv, eff, rig, &attachments) else {
                    continue;
                };
                if let Some(snap_path) = root_kv
                    .get("m_hSnapshot")
                    .and_then(Kv3::as_str)
                    .map(norm_res)
                {
                    let snap_cp = root_kv
                        .get("m_nSnapshotControlPoint")
                        .and_then(Kv3::as_i32)
                        .unwrap_or(6)
                        .clamp(0, 63) as usize;
                    if let Some(s) = snapshots.get(&snap_path) {
                        cps.snapshots.insert(snap_cp, s.clone());
                    }
                }
                apply_pre_emission(root_kv, &mut cps, rig.entity_scale);
                let compile_ctx = CompileContext {
                    all_vpcf: &parsed_vpcf,
                    snapshots: &snapshots,
                    eff,
                    rig,
                };
                let mut sink = TextureAtlasSink {
                    pak: Some(pak_idx),
                    textures: &mut textures,
                    tex_map: &mut tex_map,
                };
                instantiate_system(
                    &root_key,
                    root_kv,
                    &compile_ctx,
                    &cps,
                    SystemCursor {
                        parent_idx: None,
                        depth: 0,
                    },
                    &mut sink,
                    &mut emitters,
                );
            }
            (textures, emitters, attachments)
        })
    else {
        return FxScene::default();
    };

    // Mark parents that have children using `C_INIT_CreateFromParentParticles`.
    let from_parent: Vec<usize> = emitters
        .iter()
        .filter(|e| e.create_from_parent)
        .filter_map(|e| e.parent_idx)
        .collect();
    for pi in from_parent {
        if let Some(p) = emitters.get_mut(pi) {
            p.has_child_from_parent = true;
        }
    }

    let ordered_attachment_models = ordered_attachment_models(&attachments, rig);
    let mut ordered_item_skin_keys: Vec<String> = rig.item_skin_mats.keys().cloned().collect();
    ordered_item_skin_keys.sort();
    let mut scene = FxScene {
        textures,
        emitters,
        rng: 0x243f_6a88_85a3_08d3,
        time: 0.0,
        attachments,
        ordered_attachment_models,
        ordered_item_skin_keys,
        parent_samples_scratch: Vec::new(),
        rope_raw_scratch: Vec::new(),
        rope_samples_scratch: Vec::new(),
        quad_sort_scratch: Vec::new(),
    };

    let secondary: HashSet<_> = scene
        .emitters
        .iter()
        .flat_map(|e| &e.renderers)
        .flat_map(|r| r.texture_layers.iter().map(|l| l.texture_idx))
        .collect();
    let mut atlas_budget = 64 * 1024 * 1024;
    for (i, texture) in scene.textures.iter_mut().enumerate() {
        texture.prepare_mipmapped_atlas(secondary.contains(&i), &mut atlas_budget);
    }

    // Pre-warm ~2.2 seconds so ambient flames/auras/sparks are already visible on frame 1.
    for _ in 0..44 {
        scene.step(0.05);
    }
    scene
}

pub(super) use crate::s2res::norm_res;

pub(super) fn collect_refs(kv: &Kv3, snaps: &mut HashSet<String>, texs: &mut HashSet<String>) {
    if let Some(s) = kv.get("m_hSnapshot").and_then(Kv3::as_str) {
        let p = norm_res(s);
        if p.ends_with(".vsnap") {
            snaps.insert(p);
        }
    }
    if let Some(renderers) = kv.get("m_Renderers").and_then(Kv3::as_arr) {
        for r in renderers {
            let class = r.get("_class").and_then(Kv3::as_str).unwrap_or("");
            if !matches!(
                class,
                "C_OP_RenderSprites"
                    | "C_OP_RenderTrails"
                    | "C_OP_RenderRopes"
                    | "C_OP_RenderCables"
            ) {
                continue;
            }
            if let Some(t) = renderer_texture_path(r) {
                texs.insert(t);
            }
        }
    }
}

pub(super) fn renderer_flip_u(r: &Kv3) -> bool {
    if let Some(arr) = r.get("m_vecTexturesInput").and_then(Kv3::as_arr) {
        for item in arr {
            if !is_color_texture_input(item) {
                continue;
            }
            if let Some(tc) = item.get("m_TextureControls") {
                if let Some(su) = tc.get("m_flFinalTextureScaleU") {
                    let v = su
                        .as_f32()
                        .or_else(|| su.get("m_flLiteralValue").and_then(Kv3::as_f32))
                        .unwrap_or(1.0);
                    if v < 0.0 {
                        return true;
                    }
                }
            }
        }
    }
    false
}

pub(super) fn renderer_flip_v(r: &Kv3) -> bool {
    if let Some(arr) = r.get("m_vecTexturesInput").and_then(Kv3::as_arr) {
        for item in arr {
            if !is_color_texture_input(item) {
                continue;
            }
            if let Some(tc) = item.get("m_TextureControls") {
                if let Some(sv) = tc.get("m_flFinalTextureScaleV") {
                    let v = sv
                        .as_f32()
                        .or_else(|| sv.get("m_flLiteralValue").and_then(Kv3::as_f32))
                        .unwrap_or(1.0);
                    if v < 0.0 {
                        return true;
                    }
                }
            }
        }
    }
    false
}

pub(super) fn renderer_texture_path(r: &Kv3) -> Option<String> {
    if let Some(arr) = r.get("m_vecTexturesInput").and_then(Kv3::as_arr) {
        for item in arr {
            if !is_color_texture_input(item) {
                continue;
            }
            if let Some(t) = item.get("m_hTexture").and_then(Kv3::as_str) {
                let p = norm_res(t);
                if p.ends_with(".vtex") {
                    return Some(p);
                }
            }
        }
    }
    r.get("m_hTexture")
        .and_then(Kv3::as_str)
        .map(norm_res)
        .filter(|p| p.ends_with(".vtex"))
}

pub(super) fn is_color_texture_input(input: &Kv3) -> bool {
    input
        .get("m_nTextureType")
        .and_then(Kv3::as_str)
        .is_none_or(|kind| {
            matches!(
                kind,
                "SPRITECARD_TEXTURE_DIFFUSE" | "SPRITECARD_TEXTURE_ZOOM"
            )
        })
}

pub(super) fn renderer_gradient(r: &Kv3) -> Option<FxGradient> {
    let (index, input) = r
        .get("m_vecTexturesInput")?
        .as_arr()?
        .iter()
        .enumerate()
        .find(|(_, t)| {
            t.get("m_bReplaceTextureWithGradient")
                .and_then(Kv3::as_bool)
                == Some(true)
                && !t
                    .get("m_nTextureType")
                    .and_then(Kv3::as_str)
                    .is_some_and(|s| s.contains("UVDISTORTION"))
        })?;
    let mut stops: Vec<_> = input
        .get("m_Gradient")?
        .get("m_Stops")?
        .as_arr()?
        .iter()
        .filter_map(|s| {
            let position = s.get("m_flPosition")?.as_f32()?;
            let mut color = s.get("m_Color")?.as_color()?;
            if !position.is_finite() {
                return None;
            }
            for c in &mut color[..3] {
                *c = srgb_to_linear(*c);
            }
            Some((position, color))
        })
        .collect();
    stops.sort_by(|a, b| a.0.total_cmp(&b.0));
    if stops.is_empty() || stops.len() > 16 {
        return None;
    }
    let rotation = input
        .get("m_TextureControls")
        .and_then(|t| t.get("m_flFinalTextureUVRotation"))
        .and_then(|v| {
            v.as_f32()
                .or_else(|| v.get("m_flLiteralValue").and_then(Kv3::as_f32))
        })
        .unwrap_or(0.0)
        .to_radians();
    Some(FxGradient {
        stops,
        rotation,
        first: index == 0,
        order: index,
        mix: texture_mix(input),
        lookup: input
            .get("m_nTextureType")
            .and_then(Kv3::as_str)
            .is_some_and(|s| s.contains("COLOR_LOOKUP")),
    })
}

pub(super) fn texture_mix(input: &Kv3) -> FxTextureMix {
    let channels = match input
        .get("m_nTextureChannels")
        .and_then(Kv3::as_str)
        .unwrap_or("")
    {
        "SPRITECARD_TEXTURE_CHANNEL_MIX_RGB" => 0,
        "SPRITECARD_TEXTURE_CHANNEL_MIX_RGBA" => 1,
        "SPRITECARD_TEXTURE_CHANNEL_MIX_A" => 2,
        "SPRITECARD_TEXTURE_CHANNEL_MIX_RGB_A" => 3,
        "SPRITECARD_TEXTURE_CHANNEL_MIX_RGB_ALPHAMASK" => 4,
        "SPRITECARD_TEXTURE_CHANNEL_MIX_RGB_RGBMASK" => 5,
        "SPRITECARD_TEXTURE_CHANNEL_MIX_RGBA_RGBALPHA" => 6,
        "SPRITECARD_TEXTURE_CHANNEL_MIX_A_RGBALPHA" => 7,
        "SPRITECARD_TEXTURE_CHANNEL_MIX_RGB_A_RGBALPHA" => 8,
        "SPRITECARD_TEXTURE_CHANNEL_MIX_R" => 9,
        "SPRITECARD_TEXTURE_CHANNEL_MIX_G" => 10,
        "SPRITECARD_TEXTURE_CHANNEL_MIX_B" => 11,
        "SPRITECARD_TEXTURE_CHANNEL_MIX_RALPHA" => 12,
        "SPRITECARD_TEXTURE_CHANNEL_MIX_GALPHA" => 13,
        "SPRITECARD_TEXTURE_CHANNEL_MIX_BALPHA" => 14,
        _ => 1, // TextureGroup_t defaults to SPRITECARD_TEXTURE_CHANNEL_MIX_RGBA for every layer.
    };
    let blend = match input
        .get("m_nTextureBlendMode")
        .and_then(Kv3::as_str)
        .unwrap_or("")
    {
        "SPRITECARD_TEXTURE_BLEND_MOD2X" => 1,
        "SPRITECARD_TEXTURE_BLEND_REPLACE" | "SPRITECARD_TEXTURE_BLEND_ALPHA" => 2,
        "SPRITECARD_TEXTURE_BLEND_ADD" => 3,
        "SPRITECARD_TEXTURE_BLEND_SUBTRACT" => 4,
        "SPRITECARD_TEXTURE_BLEND_AVERAGE" => 5,
        "SPRITECARD_TEXTURE_BLEND_LUMINANCE" => 6,
        _ => 0,
    };
    FxTextureMix { channels, blend }
}

// ---------------------------------------------------------------- native VPK asset loaders

#[derive(Clone, Debug)]
pub(super) struct AttachmentDef {
    pub(super) bone: String,
    pub(super) offset: [f32; 3],
    pub(super) rot: [f32; 4],
}

pub(super) fn load_attachments_native(
    pak: &mut crate::s2res::PakIndex,
    models: &[String],
) -> HashMap<String, HashMap<String, AttachmentDef>> {
    let mut out = HashMap::new();
    let mut seen = HashSet::new();
    for m in models {
        let key = norm_res(m);
        if !key.ends_with(".vmdl") || !seen.insert(key.clone()) {
            continue;
        }
        let mut map = HashMap::new();
        if let Some(blob) = pak.read(&format!("{key}_c")) {
            if let Some(res) = crate::s2res::ResourceBlocks::parse(&blob) {
                if let Some(blk) = res.get(b"MDAT").or_else(|| res.get(b"DATA")) {
                    if let Some(kv) = crate::s2res::parse_kv3_block(blk) {
                        if let Some(arr) = kv.get("m_attachments").and_then(Kv3::as_arr) {
                            map = extract_attachments_from_arr(arr);
                        }
                    }
                }
            }
        }
        out.insert(key, map);
    }
    out
}

pub(super) fn extract_attachments_from_arr(entries: &[Kv3]) -> HashMap<String, AttachmentDef> {
    let mut out = HashMap::new();
    for entry in entries {
        let val = entry.get("value").unwrap_or(entry);
        let name = val
            .get("m_name")
            .and_then(Kv3::as_str)
            .or_else(|| entry.get("key").and_then(Kv3::as_str))
            .unwrap_or("")
            .trim()
            .to_ascii_lowercase();
        if name.is_empty() {
            continue;
        }
        let bone = val
            .get("m_influenceNames")
            .and_then(Kv3::as_arr)
            .and_then(|a| a.first())
            .and_then(Kv3::as_str)
            .unwrap_or("")
            .trim()
            .to_ascii_lowercase();
        let offset = val
            .get("m_vInfluenceOffsets")
            .and_then(Kv3::as_arr)
            .and_then(|a| a.first())
            .and_then(Kv3::as_vec3)
            .unwrap_or([0.0; 3]);
        let rot = val
            .get("m_vInfluenceRotations")
            .and_then(Kv3::as_arr)
            .and_then(|a| a.first())
            .and_then(Kv3::as_vec4)
            .unwrap_or([0.0, 0.0, 0.0, 1.0]);
        out.entry(name)
            .or_insert(AttachmentDef { bone, offset, rot });
    }
    out
}

pub(super) fn load_vpcf_tree_native(
    pak: &mut crate::s2res::PakIndex,
    roots: &[String],
) -> HashMap<String, Kv3> {
    let mut parsed: HashMap<String, Kv3> = HashMap::new();
    let mut visited: HashSet<String> = HashSet::new();
    let mut frontier: Vec<String> = roots.to_vec();

    for _depth in 0..6 {
        frontier.sort();
        frontier.dedup();
        frontier.retain(|p| p.ends_with(".vpcf") && visited.insert(p.clone()));
        if frontier.is_empty() {
            break;
        }
        let mut next = Vec::new();
        for p in &frontier {
            let Some(blob) = pak.read(&format!("{p}_c")) else {
                continue;
            };
            let Some(res) = crate::s2res::ResourceBlocks::parse(&blob) else {
                continue;
            };
            let Some(data) = res.get(b"DATA") else {
                continue;
            };
            let Some(kv) = crate::s2res::parse_kv3_block(data) else {
                continue;
            };
            if let Some(kids) = kv.get("m_Children").and_then(Kv3::as_arr) {
                for k in kids {
                    if k.get("m_bEndCap").and_then(Kv3::as_bool) == Some(true)
                        || k.get("m_bDisableChild").and_then(Kv3::as_bool) == Some(true)
                    {
                        continue;
                    }
                    if let Some(r) = k.get("m_ChildRef").and_then(Kv3::as_str) {
                        let child = norm_res(r);
                        if child.ends_with(".vpcf") && !visited.contains(&child) {
                            next.push(child);
                        }
                    }
                }
            }
            parsed.insert(p.clone(), kv);
        }
        frontier = next;
    }
    parsed
}

// ---------------------------------------------------------------- snapshots & textures

#[derive(Clone)]
pub(super) struct SnapshotData {
    pub(super) positions: Vec<[f32; 3]>,
    pub(super) normals: Vec<[f32; 3]>,
    pub(super) radii: Vec<f32>,
    pub(super) skinning: Vec<Vec<(String, f32)>>,
    pub(super) hitbox_offsets: Vec<[f32; 3]>,
    pub(super) hitboxes: Vec<String>,
    pub(super) bone_names: Vec<String>,
    pub(super) bone_indices: Vec<usize>,
}

pub(super) fn load_snapshots_native(
    pak: &mut crate::s2res::PakIndex,
    needed_snaps: &HashSet<String>,
) -> HashMap<String, SnapshotData> {
    let mut out = HashMap::new();
    for snap in needed_snaps {
        if let Some(blob) = pak.read(&format!("{snap}_c")) {
            if let Some(ns) = crate::s2res::parse_vsnap_native(&blob) {
                out.insert(
                    snap.clone(),
                    SnapshotData {
                        positions: ns.positions,
                        normals: ns.normals,
                        radii: ns.radii,
                        skinning: ns.skinning,
                        hitbox_offsets: ns.hitbox_offsets,
                        hitboxes: ns.hitboxes,
                        bone_names: ns.bone_names,
                        bone_indices: ns.bone_indices,
                    },
                );
            }
        }
    }
    out
}

pub(super) fn load_texture(
    pak: &mut Option<&mut crate::s2res::PakIndex>,
    vtex_path: &str,
    seq: i32,
    textures: &mut Vec<FxTextureData>,
    cache: &mut HashMap<(String, i32), usize>,
) -> usize {
    let key = (vtex_path.to_string(), seq);
    if let Some(&idx) = cache.get(&key) {
        return idx;
    }
    if let Some(pak_idx) = pak.as_deref_mut() {
        if let Some(blob) = pak_idx.read(&format!("{vtex_path}_c")) {
            if let Some(nt) = crate::s2res::decode_vtex_fx_native(&blob, seq) {
                let idx = textures.len();
                textures.push(FxTextureData {
                    size: nt.size,
                    rgba: nt.rgba,
                    sheet: nt.sheet,
                    sequences: nt.sequences,
                    repeat_v: nt.repeat_v,
                    max_mip_level: None,
                });
                cache.insert(key, idx);
                return idx;
            }
        }
    }
    eprintln!("Preview particle texture unavailable: {vtex_path} (sequence {seq})");
    cache.insert(key, 0);
    0
}

pub(super) fn make_soft_glow_texture() -> FxTextureData {
    let n = 64usize;
    let mut rgba = Vec::with_capacity(n * n * 4);
    for y in 0..n {
        for x in 0..n {
            let fx = (x as f32 + 0.5) / n as f32 * 2.0 - 1.0;
            let fy = (y as f32 + 0.5) / n as f32 * 2.0 - 1.0;
            let r2 = fx * fx + fy * fy;
            let a = if r2 >= 1.0 {
                0.0
            } else {
                let fall = 1.0 - r2;
                (fall * fall * (-2.2 * r2).exp()).clamp(0.0, 1.0)
            };
            let v = (a * 255.0).round() as u8;
            rgba.extend_from_slice(&[255, 255, 255, v]);
        }
    }
    FxTextureData {
        size: [n, n],
        rgba,
        sheet: None,
        sequences: Vec::new(),
        repeat_v: false,
        max_mip_level: None,
    }
}
