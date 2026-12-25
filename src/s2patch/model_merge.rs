//! Merges wearable `.vmdl_c` meshes, skeletons, bone remapping tables, materials,
//! and embedded ambient particles into a host (hero body) `.vmdl_c`.
//!
//! Enables empty wearable slots (where the hero has no default model file to swap)
//! and `additional_wearable` items to render in pure file mode without `items_game.txt`
//! or DLL hooks.

use std::collections::HashMap;

use super::kv3_codec::{
    Kv3Doc, Kv3Node, Kv3Val, TY_FLOAT32, TY_FLOAT64, TY_INT16, TY_INT32, TY_INT64, TY_OBJECT,
    TY_STRING, TY_UINT16, TY_UINT32, TY_UINT64,
};
use super::model_particles::{extract_particle_cfg_paths, inject_ambient_particles};
use super::resource::{normalize_rerl_path, S2Resource};

/// Merges `wearable` into `host` (typically a hero body `.vmdl_c`).
/// Returns `true` if at least one embedded mesh was merged.
pub fn merge_wearable(host: &mut S2Resource, wearable: &S2Resource) -> bool {
    let (Some(host_data_raw), Some(host_ctrl_raw)) = (host.block(b"DATA"), host.block(b"CTRL"))
    else {
        return false;
    };
    let (Some(w_data_raw), Some(w_ctrl_raw)) = (wearable.block(b"DATA"), wearable.block(b"CTRL"))
    else {
        return false;
    };
    let (Some(mut host_data), Some(mut host_ctrl)) =
        (Kv3Doc::parse(host_data_raw), Kv3Doc::parse(host_ctrl_raw))
    else {
        return false;
    };
    let (Some(w_data), Some(w_ctrl)) = (Kv3Doc::parse(w_data_raw), Kv3Doc::parse(w_ctrl_raw))
    else {
        return false;
    };

    let Some(w_meshes) = w_ctrl
        .root
        .get("embedded_meshes")
        .and_then(Kv3Node::as_items)
        .filter(|a| !a.is_empty())
    else {
        return false;
    };

    // 1. Merge wearable skeleton bones into host skeleton and build wearable->host bone map.
    let (wearable_to_host, host_bone_map) = merge_skeletons(&mut host_data.root, &w_data.root);

    // 2. Select LOD 0 + active mesh-group embedded meshes from wearable.
    let w_lod_masks = read_u64_array(w_data.root.get("m_refLODGroupMasks"));
    let w_group_masks = read_u64_array(w_data.root.get("m_refMeshGroupMasks"));
    let w_default_group = w_data
        .root
        .get("m_nDefaultMeshGroupMask")
        .and_then(Kv3Node::as_u64_mask)
        .unwrap_or(0);
    let w_remap = read_usize_array(w_data.root.get("m_remappingTable"));
    let w_remap_starts = read_usize_array(w_data.root.get("m_remappingTableStarts"));
    let w_ref_meshes: Vec<String> = w_data
        .root
        .get("m_refMeshes")
        .and_then(Kv3Node::as_items)
        .map(|a| {
            a.iter()
                .map(|n| n.as_str().unwrap_or("").to_string())
                .collect()
        })
        .unwrap_or_default();

    let has_any_lod0 = w_meshes.iter().enumerate().any(|(i, em)| {
        let mi = read_mesh_index(em, i);
        w_lod_masks
            .get(mi)
            .copied()
            .is_none_or(|m| m == 0 || (m & 1) != 0)
    });

    // Determine host mesh indexing, naming convention, LOD union mask, and visible group mask.
    let existing_host_meshes = host_ctrl
        .root
        .get("embedded_meshes")
        .and_then(Kv3Node::as_items)
        .map(<[Kv3Node]>::len)
        .unwrap_or(0);
    let host_mesh_count_from_data = host_data
        .root
        .get("m_refMeshGroupMasks")
        .and_then(Kv3Node::as_items)
        .map(<[Kv3Node]>::len)
        .unwrap_or(0);
    let mut next_mesh_index = existing_host_meshes.max(host_mesh_count_from_data);

    let host_uses_modern_ctrl = host_ctrl
        .root
        .get("embedded_meshes")
        .and_then(Kv3Node::as_items)
        .and_then(|a| a.first())
        .is_some_and(|em| em.get("m_nDataBlock").is_some() || em.get("m_Name").is_some());

    let host_all_lods_mask: u64 = read_u64_array(host_data.root.get("m_refLODGroupMasks"))
        .into_iter()
        .fold(0u64, |acc, m| acc | m)
        .max(1);
    let host_visible_group_mask: u64 = host_data
        .root
        .get("m_nDefaultMeshGroupMask")
        .and_then(Kv3Node::as_u64_mask)
        .filter(|&m| m != 0)
        .unwrap_or(1);

    let mut new_ctrl_entries = Vec::new();
    let mut rerl_paths = Vec::new();
    let mut merged_count = 0usize;

    for (mi_pos, w_em) in w_meshes.iter().enumerate() {
        let w_mesh_index = read_mesh_index(w_em, mi_pos);
        if has_any_lod0 {
            if let Some(&lmask) = w_lod_masks.get(w_mesh_index) {
                if lmask != 0 && (lmask & 1) == 0 {
                    continue;
                }
            }
        }
        if w_default_group != 0 {
            if let Some(&gmask) = w_group_masks.get(w_mesh_index) {
                if gmask != 0 && (gmask & w_default_group) == 0 {
                    continue;
                }
            }
        }

        let Some(w_data_block_idx) = read_block_idx(w_em, "m_nDataBlock", "data_block") else {
            continue;
        };
        let Some((mdat_tag, mdat_bytes)) = wearable.blocks.get(w_data_block_idx) else {
            continue;
        };

        // Check vertex/index buffer compatibility BEFORE pushing any blocks onto host.
        // Legacy `CTRL` (`name`/`vbib_block`) hosts cannot mount modern `MVTX`/`MIDX`
        // buffer arrays cleanly without creating an invalid hybrid CTRL entry.
        let w_vbib_idx = read_block_idx(w_em, "m_nVBIBBlock", "vbib_block");
        if w_vbib_idx.is_none() && !host_uses_modern_ctrl {
            continue;
        }
        if let Some(vbib_idx) = w_vbib_idx {
            if wearable.blocks.get(vbib_idx).is_none() {
                continue;
            }
        } else if !buffer_array_valid(wearable, w_em.get("m_vertexBuffers"))
            || !buffer_array_valid(wearable, w_em.get("m_indexBuffers"))
        {
            continue;
        }

        // Collect materials from wearable MDAT for host RERL and fallback bone names.
        let mdat_parsed = Kv3Doc::parse(mdat_bytes);
        if let Some(doc) = &mdat_parsed {
            collect_mdat_materials(&doc.root, &mut rerl_paths);
        }

        let new_data_block = host.push_block(*mdat_tag, mdat_bytes.clone());

        // Copy VBIB/MBUF or MVTX/MIDX buffers.
        let mut new_vbib_block: i32 = -1;
        let mut new_vbs: Option<Kv3Node> = None;
        let mut new_ibs: Option<Kv3Node> = None;

        if let Some(vbib_idx) = w_vbib_idx {
            let (tag, bytes) = &wearable.blocks[vbib_idx];
            new_vbib_block = host.push_block(*tag, bytes.clone()) as i32;
        } else {
            let Some(vbs) = copy_buffer_array(host, wearable, w_em.get("m_vertexBuffers")) else {
                continue;
            };
            let Some(ibs) = copy_buffer_array(host, wearable, w_em.get("m_indexBuffers")) else {
                continue;
            };
            new_vbs = Some(vbs);
            new_ibs = Some(ibs);
        }

        // Copy optional morph block (`MRPH`).
        let new_morph_block = read_block_idx(w_em, "m_nMorphBlock", "morph_block")
            .and_then(|idx| wearable.blocks.get(idx))
            .map(|(tag, bytes)| host.push_block(*tag, bytes.clone()) as i32)
            .unwrap_or(-1);

        let mesh_name = w_em
            .get("m_Name")
            .or_else(|| w_em.get("name"))
            .and_then(Kv3Node::as_str)
            .unwrap_or("merged_wearable");
        let morph_tex = w_em
            .get("morph_texture")
            .and_then(Kv3Node::as_str)
            .unwrap_or("");
        if !morph_tex.is_empty() {
            rerl_paths.push(normalize_rerl_path(morph_tex));
        }

        let entry = build_ctrl_mesh_entry(
            host_uses_modern_ctrl,
            mesh_name,
            next_mesh_index,
            new_data_block,
            new_vbib_block,
            new_morph_block,
            morph_tex,
            new_vbs,
            new_ibs,
        );
        new_ctrl_entries.push(entry);

        // Append per-mesh bone remapping slice into host's DATA.
        let remap_slice = build_mesh_remap_slice(
            w_mesh_index,
            &w_remap,
            &w_remap_starts,
            &wearable_to_host,
            &host_bone_map,
            mdat_parsed.as_ref().map(|d| &d.root),
        );
        append_host_mesh_metadata(
            &mut host_data.root,
            &remap_slice,
            host_visible_group_mask,
            host_all_lods_mask,
            w_ref_meshes.get(w_mesh_index).map(String::as_str),
        );

        next_mesh_index += 1;
        merged_count += 1;
    }

    if merged_count == 0 {
        return false;
    }

    // Append new embedded_meshes entries into host CTRL.
    if let Some(arr) = host_ctrl
        .root
        .get_mut("embedded_meshes")
        .and_then(Kv3Node::as_items_mut)
    {
        arr.extend(new_ctrl_entries);
    } else {
        host_ctrl.root.set_field(
            "embedded_meshes",
            Kv3Node::typed_arr(TY_OBJECT, 0, new_ctrl_entries),
        );
    }

    host.set_block(b"DATA", host_data.serialize_v4());
    host.set_block(b"CTRL", host_ctrl.serialize_v4());

    // Merge wearable RERL material/morph/particle references into host RERL.
    for (_, path) in wearable.parse_rerl() {
        let norm = normalize_rerl_path(&path);
        if norm.ends_with(".vmat")
            || norm.ends_with(".vmorf")
            || norm.ends_with(".vpcf")
            || norm.ends_with(".vtex")
        {
            rerl_paths.push(norm);
        }
    }
    host.ensure_rerl_paths(&rerl_paths);

    // Carry over any ambient particles baked into the wearable's m_keyValueText.
    if let Some(w_kv_text) = w_data
        .root
        .get("m_modelInfo")
        .and_then(|mi| mi.get("m_keyValueText"))
        .and_then(Kv3Node::as_str)
    {
        let w_particles = extract_particle_cfg_paths(w_kv_text);
        if !w_particles.is_empty() {
            inject_ambient_particles(host, &w_particles);
        }
    }

    true
}

fn read_mesh_index(em: &Kv3Node, fallback: usize) -> usize {
    em.get("m_nMeshIndex")
        .or_else(|| em.get("mesh_index"))
        .and_then(Kv3Node::as_i64)
        .filter(|&v| v >= 0)
        .map(|v| v as usize)
        .unwrap_or(fallback)
}

fn read_block_idx(em: &Kv3Node, modern: &str, legacy: &str) -> Option<usize> {
    em.get(modern)
        .or_else(|| em.get(legacy))
        .and_then(Kv3Node::as_i64)
        .filter(|&v| v >= 0)
        .map(|v| v as usize)
}

fn read_u64_array(node: Option<&Kv3Node>) -> Vec<u64> {
    node.and_then(Kv3Node::as_items)
        .map(|a| a.iter().map(|n| n.as_u64_mask().unwrap_or(0)).collect())
        .unwrap_or_default()
}

fn read_usize_array(node: Option<&Kv3Node>) -> Vec<usize> {
    node.and_then(Kv3Node::as_items)
        .map(|a| {
            a.iter()
                .map(|n| n.as_i64().unwrap_or(0).max(0) as usize)
                .collect()
        })
        .unwrap_or_default()
}

fn buffer_array_valid(wearable: &S2Resource, node: Option<&Kv3Node>) -> bool {
    let Some(items) = node.and_then(Kv3Node::as_items) else {
        return false;
    };
    items.iter().all(|entry| {
        match entry
            .get("m_nBlockIndex")
            .and_then(Kv3Node::as_i64)
            .filter(|&v| v >= 0)
        {
            Some(idx) => wearable.blocks.get(idx as usize).is_some(),
            None => true,
        }
    })
}

fn copy_buffer_array(
    host: &mut S2Resource,
    wearable: &S2Resource,
    node: Option<&Kv3Node>,
) -> Option<Kv3Node> {
    let orig = node?;
    let mut cloned = orig.clone();
    let items = cloned.as_items_mut()?;
    for entry in items.iter_mut() {
        let Some(bidx) = entry
            .get("m_nBlockIndex")
            .and_then(Kv3Node::as_i64)
            .filter(|&v| v >= 0)
            .map(|v| v as usize)
        else {
            continue;
        };
        let (tag, bytes) = wearable.blocks.get(bidx)?;
        let new_idx = host.push_block(*tag, bytes.clone()) as i32;
        if let Some(field) = entry.get_mut("m_nBlockIndex") {
            field.set_i32_preserving_type(new_idx);
        }
    }
    Some(cloned)
}

#[allow(clippy::too_many_arguments)]
fn build_ctrl_mesh_entry(
    modern: bool,
    name: &str,
    mesh_index: usize,
    data_block: usize,
    vbib_block: i32,
    morph_block: i32,
    morph_texture: &str,
    vbs: Option<Kv3Node>,
    ibs: Option<Kv3Node>,
) -> Kv3Node {
    if modern {
        let mut fields = vec![
            ("m_Name".into(), Kv3Node::str(name)),
            (
                "m_nMeshIndex".into(),
                Kv3Node::plain(Kv3Val::Int64(mesh_index as i64)),
            ),
            ("m_nDataBlock".into(), Kv3Node::i32(data_block as i32)),
            ("m_nMorphBlock".into(), Kv3Node::i32(morph_block)),
            (
                "m_vertexBuffers".into(),
                vbs.unwrap_or_else(|| Kv3Node::arr(Vec::new())),
            ),
            (
                "m_indexBuffers".into(),
                ibs.unwrap_or_else(|| Kv3Node::arr(Vec::new())),
            ),
            ("m_toolsBuffers".into(), Kv3Node::arr(Vec::new())),
            ("m_dnaRigs".into(), Kv3Node::arr(Vec::new())),
            ("m_nVBIBBlock".into(), Kv3Node::i32(vbib_block)),
            ("m_nToolsVBBlock".into(), Kv3Node::i32(-1)),
        ];
        if !morph_texture.is_empty() || morph_block >= 0 {
            fields.push(("morph_texture".into(), Kv3Node::resource(morph_texture)));
        }
        Kv3Node::obj(fields)
    } else {
        Kv3Node::obj(vec![
            ("name".into(), Kv3Node::str(name)),
            (
                "mesh_index".into(),
                Kv3Node::plain(Kv3Val::Int64(mesh_index as i64)),
            ),
            (
                "data_block".into(),
                Kv3Node::plain(Kv3Val::Int64(data_block as i64)),
            ),
            (
                "vbib_block".into(),
                Kv3Node::plain(Kv3Val::Int64(i64::from(vbib_block))),
            ),
            ("morph_block".into(), Kv3Node::i32(morph_block)),
            ("morph_texture".into(), Kv3Node::resource(morph_texture)),
        ])
    }
}

fn collect_mdat_materials(mdat_root: &Kv3Node, out: &mut Vec<String>) {
    let Some(scene_objs) = mdat_root.get("m_sceneObjects").and_then(Kv3Node::as_items) else {
        return;
    };
    for obj in scene_objs {
        let Some(dcs) = obj.get("m_drawCalls").and_then(Kv3Node::as_items) else {
            continue;
        };
        for dc in dcs {
            if let Some(mat) = dc.get("m_material").and_then(Kv3Node::as_str) {
                let norm = normalize_rerl_path(mat);
                if !norm.is_empty() {
                    out.push(norm);
                }
            }
        }
    }
}

/// Merges `w_data.m_modelSkeleton` into `host_data.m_modelSkeleton` by case-insensitive bone name.
/// Returns `(wearable_bone_idx -> host_bone_idx, host_lower_name -> host_bone_idx)`.
fn merge_skeletons(
    host_data: &mut Kv3Node,
    w_data: &Kv3Node,
) -> (Vec<usize>, HashMap<String, usize>) {
    let mut host_map: HashMap<String, usize> = HashMap::new();
    if let Some(names) = host_data
        .get("m_modelSkeleton")
        .and_then(|s| s.get("m_boneName"))
        .and_then(Kv3Node::as_items)
    {
        for (i, n) in names.iter().enumerate() {
            if let Some(s) = n.as_str() {
                host_map.entry(s.trim().to_ascii_lowercase()).or_insert(i);
            }
        }
    }

    let Some(w_skel) = w_data.get("m_modelSkeleton") else {
        return (Vec::new(), host_map);
    };
    let Some(w_names) = w_skel.get("m_boneName").and_then(Kv3Node::as_items) else {
        return (Vec::new(), host_map);
    };
    let w_parents = w_skel.get("m_nParent").and_then(Kv3Node::as_items);
    let w_spheres = w_skel.get("m_boneSphere").and_then(Kv3Node::as_items);
    let w_flags = w_skel.get("m_nFlag").and_then(Kv3Node::as_items);
    let w_pos = w_skel.get("m_bonePosParent").and_then(Kv3Node::as_items);
    let w_rot = w_skel.get("m_boneRotParent").and_then(Kv3Node::as_items);
    let w_scale = w_skel.get("m_boneScaleParent").and_then(Kv3Node::as_items);

    let mut next_bone_idx = host_data
        .get("m_modelSkeleton")
        .and_then(|s| s.get("m_boneName"))
        .and_then(Kv3Node::as_items)
        .map(<[Kv3Node]>::len)
        .unwrap_or(0);

    // Pass 1: determine final host bone index for every wearable bone.
    let mut w_to_host = Vec::with_capacity(w_names.len());
    let mut added_indices = Vec::new();
    for (wi, name_node) in w_names.iter().enumerate() {
        let key = name_node.as_str().unwrap_or("").trim().to_ascii_lowercase();
        if let Some(&existing) = host_map.get(&key) {
            w_to_host.push(existing);
        } else {
            let idx = next_bone_idx;
            next_bone_idx += 1;
            host_map.insert(key, idx);
            w_to_host.push(idx);
            added_indices.push(wi);
        }
    }

    if added_indices.is_empty() {
        return (w_to_host, host_map);
    }

    // Pass 2: append every new bone to all parallel skeleton arrays on host.
    let Some(h_skel) = host_data.get_mut("m_modelSkeleton") else {
        return (w_to_host, host_map);
    };

    for &wi in &added_indices {
        let name_node = w_names[wi].clone();
        push_to_array(h_skel, "m_boneName", name_node, TY_STRING);

        let w_parent = w_parents
            .and_then(|a| a.get(wi))
            .and_then(Kv3Node::as_i64)
            .unwrap_or(-1);
        let mapped_parent: i64 = if w_parent >= 0 && (w_parent as usize) < w_to_host.len() {
            w_to_host[w_parent as usize] as i64
        } else {
            -1
        };
        push_int_to_array(h_skel, "m_nParent", mapped_parent, TY_INT16);

        // Keep every parallel `ModelSkeletonData_t` array synchronized with `m_boneName.len()`
        // even when older wearables omit optional fields such as `m_boneScaleParent`.
        if h_skel
            .get("m_boneSphere")
            .and_then(Kv3Node::as_items)
            .is_some_and(|a| !a.is_empty())
        {
            let sphere = w_spheres
                .and_then(|a| a.get(wi))
                .cloned()
                .unwrap_or_else(|| default_scalar_elem(h_skel.get("m_boneSphere"), 0.0));
            push_node_preserving_array(h_skel, "m_boneSphere", sphere);
        }
        if h_skel
            .get("m_nFlag")
            .and_then(Kv3Node::as_items)
            .is_some_and(|a| !a.is_empty())
        {
            let flag_val = w_flags
                .and_then(|a| a.get(wi))
                .and_then(Kv3Node::as_i64)
                .unwrap_or(0);
            push_int_to_array(h_skel, "m_nFlag", flag_val, TY_INT32);
        }
        if h_skel
            .get("m_bonePosParent")
            .and_then(Kv3Node::as_items)
            .is_some_and(|a| !a.is_empty())
        {
            let pos = w_pos.and_then(|a| a.get(wi)).cloned().unwrap_or_else(|| {
                default_vec_elem(h_skel.get("m_bonePosParent"), &[0.0, 0.0, 0.0])
            });
            push_node_preserving_array(h_skel, "m_bonePosParent", pos);
        }
        if h_skel
            .get("m_boneRotParent")
            .and_then(Kv3Node::as_items)
            .is_some_and(|a| !a.is_empty())
        {
            let rot = w_rot.and_then(|a| a.get(wi)).cloned().unwrap_or_else(|| {
                default_vec_elem(h_skel.get("m_boneRotParent"), &[0.0, 0.0, 0.0, 1.0])
            });
            push_node_preserving_array(h_skel, "m_boneRotParent", rot);
        }
        if h_skel
            .get("m_boneScaleParent")
            .and_then(Kv3Node::as_items)
            .is_some_and(|a| !a.is_empty())
        {
            let scale = w_scale
                .and_then(|a| a.get(wi))
                .cloned()
                .unwrap_or_else(|| default_scalar_elem(h_skel.get("m_boneScaleParent"), 1.0));
            push_node_preserving_array(h_skel, "m_boneScaleParent", scale);
        }
    }

    (w_to_host, host_map)
}

fn default_scalar_elem(arr: Option<&Kv3Node>, val: f32) -> Kv3Node {
    let is_f64 = arr.is_some_and(|n| match &n.val {
        Kv3Val::TypedArr { elem_ty, .. } => *elem_ty == TY_FLOAT64,
        Kv3Val::Arr(items) => matches!(items.first().map(|x| &x.val), Some(Kv3Val::Float64(_))),
        _ => false,
    });
    if is_f64 {
        Kv3Node::plain(Kv3Val::Float64(f64::from(val)))
    } else {
        Kv3Node::plain(Kv3Val::Float32(val))
    }
}

fn default_vec_elem(arr: Option<&Kv3Node>, vals: &[f32]) -> Kv3Node {
    let sample = arr.and_then(Kv3Node::as_items).and_then(|a| a.first());
    let (use_typed, elem_ty, elem_flag) = match sample.map(|s| &s.val) {
        Some(Kv3Val::TypedArr {
            elem_ty, elem_flag, ..
        }) => (true, *elem_ty, *elem_flag),
        Some(Kv3Val::Arr(items)) => {
            let et = match items.first().map(|x| &x.val) {
                Some(Kv3Val::Float64(_)) => TY_FLOAT64,
                _ => TY_FLOAT32,
            };
            (false, et, 0)
        }
        _ => (true, TY_FLOAT32, 0),
    };
    let nodes: Vec<Kv3Node> = vals
        .iter()
        .map(|&v| {
            if elem_ty == TY_FLOAT64 {
                Kv3Node::plain(Kv3Val::Float64(f64::from(v)))
            } else {
                Kv3Node::plain(Kv3Val::Float32(v))
            }
        })
        .collect();
    if use_typed {
        Kv3Node::typed_arr(elem_ty, elem_flag, nodes)
    } else {
        Kv3Node::arr(nodes)
    }
}

fn build_mesh_remap_slice(
    w_mesh_index: usize,
    w_remap: &[usize],
    w_remap_starts: &[usize],
    w_to_host: &[usize],
    host_bone_map: &HashMap<String, usize>,
    mdat_root: Option<&Kv3Node>,
) -> Vec<usize> {
    if !w_remap.is_empty() && w_mesh_index < w_remap_starts.len() {
        let start = w_remap_starts[w_mesh_index].min(w_remap.len());
        let end = w_remap_starts
            .iter()
            .copied()
            .filter(|&s| s > start)
            .min()
            .unwrap_or(w_remap.len())
            .min(w_remap.len());
        if end > start {
            return w_remap[start..end]
                .iter()
                .map(|&bi| w_to_host.get(bi).copied().unwrap_or(0))
                .collect();
        }
    }
    if let Some(mbones) = mdat_root
        .and_then(|r| r.get("m_skeleton"))
        .and_then(|s| s.get("m_bones"))
        .and_then(Kv3Node::as_items)
        .filter(|a| !a.is_empty())
    {
        return mbones
            .iter()
            .map(|b| {
                let name = b
                    .get("m_boneName")
                    .and_then(Kv3Node::as_str)
                    .unwrap_or("")
                    .trim()
                    .to_ascii_lowercase();
                host_bone_map.get(&name).copied().unwrap_or(0)
            })
            .collect();
    }
    w_to_host.to_vec()
}

fn append_host_mesh_metadata(
    host_data: &mut Kv3Node,
    remap_slice: &[usize],
    group_mask: u64,
    lod_mask: u64,
    ref_mesh: Option<&str>,
) {
    let remap_start = host_data
        .get("m_remappingTable")
        .and_then(Kv3Node::as_items)
        .map(<[Kv3Node]>::len)
        .unwrap_or(0);
    push_int_to_array(
        host_data,
        "m_remappingTableStarts",
        remap_start as i64,
        TY_UINT32,
    );
    for &bone_idx in remap_slice {
        push_int_to_array(host_data, "m_remappingTable", bone_idx as i64, TY_INT32);
    }
    push_int_to_array(
        host_data,
        "m_refMeshGroupMasks",
        group_mask as i64,
        TY_UINT64,
    );
    push_int_to_array(host_data, "m_refLODGroupMasks", lod_mask as i64, TY_UINT32);

    if host_data
        .get("m_refMeshes")
        .and_then(Kv3Node::as_items)
        .is_some_and(|a| !a.is_empty())
    {
        let mesh_res = Kv3Node::resource(ref_mesh.unwrap_or(""));
        push_node_preserving_array(host_data, "m_refMeshes", mesh_res);
    }
    if host_data
        .get("m_refPhysGroupMasks")
        .and_then(Kv3Node::as_items)
        .is_some_and(|a| !a.is_empty())
    {
        push_int_to_array(host_data, "m_refPhysGroupMasks", 0, TY_UINT64);
    }
}

fn push_to_array(obj: &mut Kv3Node, key: &str, node: Kv3Node, default_elem_ty: u8) {
    if let Some(existing) = obj.get_mut(key) {
        match &mut existing.val {
            Kv3Val::Arr(items) | Kv3Val::TypedArr { items, .. } => items.push(node),
            _ => {}
        }
    } else {
        obj.set_field(key, Kv3Node::typed_arr(default_elem_ty, 0, vec![node]));
    }
}

fn push_node_preserving_array(obj: &mut Kv3Node, key: &str, node: Kv3Node) {
    if let Some(existing) = obj.get_mut(key) {
        match &mut existing.val {
            Kv3Val::Arr(items) => items.push(node),
            Kv3Val::TypedArr {
                elem_flag, items, ..
            } => {
                let mut n = node;
                if *elem_flag != 0 && n.flag == 0 {
                    n.flag = *elem_flag;
                }
                items.push(n);
            }
            _ => {}
        }
    }
}

fn push_int_to_array(obj: &mut Kv3Node, key: &str, val: i64, default_elem_ty: u8) {
    if let Some(existing) = obj.get_mut(key) {
        let elem_ty = match &existing.val {
            Kv3Val::TypedArr { elem_ty, .. } => *elem_ty,
            Kv3Val::Arr(items) => items
                .first()
                .map(|n| match n.val {
                    Kv3Val::Int16(_) => TY_INT16,
                    Kv3Val::UInt16(_) => TY_UINT16,
                    Kv3Val::Int32(_) => TY_INT32,
                    Kv3Val::UInt32(_) => TY_UINT32,
                    Kv3Val::Int64(_) => TY_INT64,
                    Kv3Val::UInt64(_) => TY_UINT64,
                    _ => default_elem_ty,
                })
                .unwrap_or(default_elem_ty),
            _ => default_elem_ty,
        };
        let coerced = make_int_node(elem_ty, val);
        if let Some(items) = existing.as_items_mut() {
            items.push(coerced);
        }
    } else {
        obj.set_field(
            key,
            Kv3Node::typed_arr(
                default_elem_ty,
                0,
                vec![make_int_node(default_elem_ty, val)],
            ),
        );
    }
}

fn make_int_node(ty: u8, val: i64) -> Kv3Node {
    match ty {
        TY_INT16 => Kv3Node::plain(Kv3Val::Int16(val as i16)),
        TY_UINT16 => Kv3Node::plain(Kv3Val::UInt16(val as u16)),
        TY_INT32 => Kv3Node::i32(val as i32),
        TY_UINT32 => Kv3Node::u32(val as u32),
        TY_INT64 => Kv3Node::plain(Kv3Val::Int64(val)),
        TY_UINT64 => Kv3Node::u64(val as u64),
        _ => Kv3Node::i32(val as i32),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::s2patch::kv3_codec::GENERIC_FORMAT_GUID;

    #[test]
    fn merges_real_dota_wearable_into_hero_body_if_installed() {
        let Some(exe) = crate::config::detect_dota() else {
            return;
        };
        let Some(game_dir) = crate::vpk::game_dir_from_exe(&exe.to_string_lossy()) else {
            return;
        };
        let pak_path = game_dir.join("pak01_dir.vpk");
        let Ok(mut pak) = crate::s2res::PakIndex::open(&pak_path) else {
            return;
        };
        let (Some(hero_blob), Some(wear_blob)) = (
            pak.read("models/heroes/axe/axe.vmdl_c"),
            pak.read("models/items/axe/axe_antler.vmdl_c"),
        ) else {
            return;
        };

        let mut host = S2Resource::parse(&hero_blob).unwrap();
        let wear = S2Resource::parse(&wear_blob).unwrap();
        let orig_meshes = Kv3Doc::parse(host.block(b"CTRL").unwrap())
            .unwrap()
            .root
            .get("embedded_meshes")
            .unwrap()
            .as_items()
            .unwrap()
            .len();

        assert!(merge_wearable(&mut host, &wear));

        let serialized = host.serialize();
        let reparsed = S2Resource::parse(&serialized).unwrap();
        let ctrl = Kv3Doc::parse(reparsed.block(b"CTRL").unwrap()).unwrap();
        let new_meshes = ctrl
            .root
            .get("embedded_meshes")
            .unwrap()
            .as_items()
            .unwrap();
        assert!(new_meshes.len() > orig_meshes);

        // Verify the merged resource still loads cleanly through our native 3D preview parser!
        let blocks = crate::s2res::ResourceBlocks::parse(&serialized).unwrap();
        let data_kv = crate::s2res::parse_kv3_block(blocks.get(b"DATA").unwrap()).unwrap();
        assert!(data_kv
            .get("m_remappingTableStarts")
            .and_then(|v| v.as_arr())
            .is_some_and(|a| a.len() == new_meshes.len()));
    }

    #[test]
    fn merges_synthetic_wearable_and_remaps_bones() {
        let make_model = |bone_names: &[&str], parents: &[i16], mat: &str, vbib_payload: &[u8]| {
            let mdat = Kv3Doc {
                format_guid: GENERIC_FORMAT_GUID,
                root: Kv3Node::obj(vec![(
                    "m_sceneObjects".into(),
                    Kv3Node::typed_arr(
                        TY_OBJECT,
                        0,
                        vec![Kv3Node::obj(vec![(
                            "m_drawCalls".into(),
                            Kv3Node::typed_arr(
                                TY_OBJECT,
                                0,
                                vec![Kv3Node::obj(vec![(
                                    "m_material".into(),
                                    Kv3Node::resource(mat),
                                )])],
                            ),
                        )])],
                    ),
                )]),
            };
            let ctrl = Kv3Doc {
                format_guid: GENERIC_FORMAT_GUID,
                root: Kv3Node::obj(vec![(
                    "embedded_meshes".into(),
                    Kv3Node::typed_arr(
                        TY_OBJECT,
                        0,
                        vec![Kv3Node::obj(vec![
                            ("m_Name".into(), Kv3Node::str("mesh0")),
                            ("m_nMeshIndex".into(), Kv3Node::plain(Kv3Val::Int64(0))),
                            ("m_nDataBlock".into(), Kv3Node::i32(0)),
                            ("m_nVBIBBlock".into(), Kv3Node::i32(1)),
                            ("m_nMorphBlock".into(), Kv3Node::i32(-1)),
                            ("m_vertexBuffers".into(), Kv3Node::arr(Vec::new())),
                            ("m_indexBuffers".into(), Kv3Node::arr(Vec::new())),
                        ])],
                    ),
                )]),
            };
            let data = Kv3Doc {
                format_guid: GENERIC_FORMAT_GUID,
                root: Kv3Node::obj(vec![
                    ("m_nDefaultMeshGroupMask".into(), Kv3Node::u64(1)),
                    (
                        "m_refMeshGroupMasks".into(),
                        Kv3Node::typed_arr(TY_UINT64, 0, vec![Kv3Node::u64(1)]),
                    ),
                    (
                        "m_refLODGroupMasks".into(),
                        Kv3Node::typed_arr(TY_UINT32, 0, vec![Kv3Node::u32(1)]),
                    ),
                    (
                        "m_remappingTable".into(),
                        Kv3Node::typed_arr(
                            TY_INT32,
                            0,
                            (0..bone_names.len() as i32).map(Kv3Node::i32).collect(),
                        ),
                    ),
                    (
                        "m_remappingTableStarts".into(),
                        Kv3Node::typed_arr(TY_UINT32, 0, vec![Kv3Node::u32(0)]),
                    ),
                    (
                        "m_modelSkeleton".into(),
                        Kv3Node::obj(vec![
                            (
                                "m_boneName".into(),
                                Kv3Node::typed_arr(
                                    TY_STRING,
                                    0,
                                    bone_names.iter().map(|s| Kv3Node::str(*s)).collect(),
                                ),
                            ),
                            (
                                "m_nParent".into(),
                                Kv3Node::typed_arr(
                                    TY_INT16,
                                    0,
                                    parents
                                        .iter()
                                        .map(|p| Kv3Node::plain(Kv3Val::Int16(*p)))
                                        .collect(),
                                ),
                            ),
                        ]),
                    ),
                ]),
            };
            S2Resource {
                header_version: 12,
                resource_version: 1,
                blocks: vec![
                    (*b"MDAT", mdat.serialize_v4()),
                    (*b"MBUF", vbib_payload.to_vec()),
                    (*b"CTRL", ctrl.serialize_v4()),
                    (*b"DATA", data.serialize_v4()),
                ],
                trailing: Vec::new(),
            }
        };

        let mut host = make_model(
            &["root", "head"],
            &[-1, 0],
            "materials/hero.vmat",
            b"hero-vb",
        );
        let wear = make_model(
            &["head", "antler_tip"],
            &[-1, 0],
            "materials/antler.vmat",
            b"wear-vb",
        );

        assert!(merge_wearable(&mut host, &wear));

        let data = Kv3Doc::parse(host.block(b"DATA").unwrap()).unwrap();
        let skel = data.root.get("m_modelSkeleton").unwrap();
        let names: Vec<&str> = skel
            .get("m_boneName")
            .unwrap()
            .as_items()
            .unwrap()
            .iter()
            .map(|n| n.as_str().unwrap())
            .collect();
        assert_eq!(names, vec!["root", "head", "antler_tip"]);
        let parents: Vec<i64> = skel
            .get("m_nParent")
            .unwrap()
            .as_items()
            .unwrap()
            .iter()
            .map(|n| n.as_i64().unwrap())
            .collect();
        // `antler_tip` had wearable parent 0 ("head"), which maps to host bone 1!
        assert_eq!(parents, vec![-1, 0, 1]);

        let remap: Vec<i64> = data
            .root
            .get("m_remappingTable")
            .unwrap()
            .as_items()
            .unwrap()
            .iter()
            .map(|n| n.as_i64().unwrap())
            .collect();
        // Hero [0, 1] + Wearable [head->1, antler_tip->2]
        assert_eq!(remap, vec![0, 1, 1, 2]);
        assert!(host
            .parse_rerl()
            .iter()
            .any(|(_, p)| p == "materials/antler.vmat"));
    }

    #[test]
    fn merge_skeletons_pads_missing_parallel_arrays_with_valid_defaults() {
        use crate::s2patch::kv3_codec::GENERIC_FORMAT_GUID;

        let mut host_data = Kv3Node::obj(vec![(
            "m_modelSkeleton".into(),
            Kv3Node::obj(vec![
                (
                    "m_boneName".into(),
                    Kv3Node::typed_arr(TY_STRING, 0, vec![Kv3Node::str("root")]),
                ),
                (
                    "m_nParent".into(),
                    Kv3Node::typed_arr(TY_INT16, 0, vec![Kv3Node::plain(Kv3Val::Int16(-1))]),
                ),
                (
                    "m_boneSphere".into(),
                    Kv3Node::typed_arr(TY_FLOAT32, 0, vec![Kv3Node::f32(5.0)]),
                ),
                (
                    "m_nFlag".into(),
                    Kv3Node::typed_arr(TY_INT32, 0, vec![Kv3Node::i32(1)]),
                ),
                (
                    "m_bonePosParent".into(),
                    Kv3Node::arr(vec![Kv3Node::typed_arr(
                        TY_FLOAT32,
                        0,
                        vec![Kv3Node::f32(0.0), Kv3Node::f32(0.0), Kv3Node::f32(0.0)],
                    )]),
                ),
                (
                    "m_boneRotParent".into(),
                    Kv3Node::arr(vec![Kv3Node::typed_arr(
                        TY_FLOAT32,
                        0,
                        vec![
                            Kv3Node::f32(0.0),
                            Kv3Node::f32(0.0),
                            Kv3Node::f32(0.0),
                            Kv3Node::f32(1.0),
                        ],
                    )]),
                ),
                (
                    "m_boneScaleParent".into(),
                    Kv3Node::typed_arr(TY_FLOAT32, 0, vec![Kv3Node::f32(1.0)]),
                ),
            ]),
        )]);

        // Older wearable omits m_boneScaleParent, m_boneSphere, m_nFlag, pos/rot.
        let wear_data = Kv3Node::obj(vec![(
            "m_modelSkeleton".into(),
            Kv3Node::obj(vec![
                (
                    "m_boneName".into(),
                    Kv3Node::typed_arr(
                        TY_STRING,
                        0,
                        vec![Kv3Node::str("root"), Kv3Node::str("extra_bone")],
                    ),
                ),
                (
                    "m_nParent".into(),
                    Kv3Node::typed_arr(
                        TY_INT16,
                        0,
                        vec![
                            Kv3Node::plain(Kv3Val::Int16(-1)),
                            Kv3Node::plain(Kv3Val::Int16(0)),
                        ],
                    ),
                ),
            ]),
        )]);

        let _ = merge_skeletons(&mut host_data, &wear_data);
        // Serialize & re-parse via KV3 v4 to verify exact type consistency of pushed defaults!
        let doc = Kv3Doc {
            format_guid: GENERIC_FORMAT_GUID,
            root: host_data,
        };
        let reparsed = Kv3Doc::parse(&doc.serialize_v4()).unwrap();
        let skel = reparsed.root.get("m_modelSkeleton").unwrap();
        for field in [
            "m_boneName",
            "m_nParent",
            "m_boneSphere",
            "m_nFlag",
            "m_bonePosParent",
            "m_boneRotParent",
            "m_boneScaleParent",
        ] {
            let len = skel.get(field).unwrap().as_items().unwrap().len();
            assert_eq!(len, 2, "parallel array {field} length mismatch");
        }
        assert_eq!(
            skel.get("m_boneScaleParent").unwrap().as_items().unwrap()[1].as_f32(),
            Some(1.0)
        );
    }
}
