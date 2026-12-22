use super::*;

#[derive(Clone, Debug)]
pub(super) struct AttrField {
    pub(super) semantic: String,
    pub(super) semantic_index: u32,
    pub(super) dxgi_format: u32,
    pub(super) offset: usize,
}

pub(super) struct VertexBuf {
    pub(super) count: usize,
    pub(super) stride: usize,
    pub(super) attrs: Vec<AttrField>,
    pub(super) data: Vec<u8>,
}

pub(super) struct IndexBuf {
    pub(super) count: usize,
    pub(super) stride: usize,
    pub(super) data: Vec<u8>,
}

pub(super) struct MeshBuffers {
    pub(super) vbs: Vec<VertexBuf>,
    pub(super) ibs: Vec<IndexBuf>,
}

pub(super) fn parse_mbuf(data: &[u8]) -> Option<MeshBuffers> {
    if data.len() < 16 {
        return None;
    }
    let vo = rd_u32(data, 0)? as usize;
    let vc = rd_u32(data, 4)? as usize;
    let io = rd_u32(data, 8)? as usize;
    let ic = rd_u32(data, 12)? as usize;
    if vc > data.len() / 24
        || ic > data.len() / 24
        || vo.checked_add(vc.checked_mul(24)?)? > data.len()
        || (8 + io).checked_add(ic.checked_mul(24)?)? > data.len()
    {
        return None;
    }

    let mut vbs = Vec::with_capacity(vc);
    for i in 0..vc {
        let e = vo.checked_add(i * 24)?;
        let cnt = rd_u32(data, e)? as usize;
        let packed_stride = rd_u32(data, e + 4)?;
        let stride = (packed_stride & 0x03ff_ffff) as usize;
        let attr_rel = rd_u32(data, e + 8)? as usize;
        let attr_cnt = rd_u32(data, e + 12)? as usize;
        let data_rel = rd_u32(data, e + 16)? as usize;
        let data_sz = rd_u32(data, e + 20)? as usize;

        let attr_base = (e + 8).checked_add(attr_rel)?;
        if attr_cnt > 64 || attr_base.checked_add(attr_cnt.checked_mul(56)?)? > data.len() {
            return None;
        }
        let mut attrs = Vec::with_capacity(attr_cnt);
        for a in 0..attr_cnt {
            let ae = attr_base.checked_add(a * 56)?;
            let name_bytes = data.get(ae..ae + 32)?;
            let nul = name_bytes.iter().position(|&b| b == 0).unwrap_or(32);
            let semantic = String::from_utf8_lossy(&name_bytes[..nul]).to_ascii_uppercase();
            let semantic_index = rd_u32(data, ae + 32)?;
            let dxgi_format = rd_u32(data, ae + 36)?;
            let offset = rd_u32(data, ae + 40)? as usize;
            attrs.push(AttrField {
                semantic,
                semantic_index,
                dxgi_format,
                offset,
            });
        }

        let dstart = (e + 16).checked_add(data_rel)?;
        let raw = data.get(dstart..dstart.checked_add(data_sz)?)?;
        let decoded = decode_mbuf_bytes(raw, cnt, packed_stride, true)?;
        vbs.push(VertexBuf {
            count: cnt,
            stride,
            attrs,
            data: decoded,
        });
    }

    let mut ibs = Vec::with_capacity(ic);
    for i in 0..ic {
        let e = (8 + io).checked_add(i * 24)?;
        let cnt = rd_u32(data, e)? as usize;
        let packed_stride = rd_u32(data, e + 4)?;
        let stride = (packed_stride & 0x03ff_ffff) as usize;
        let data_rel = rd_u32(data, e + 16)? as usize;
        let data_sz = rd_u32(data, e + 20)? as usize;
        let dstart = (e + 16).checked_add(data_rel)?;
        let raw = data.get(dstart..dstart.checked_add(data_sz)?)?;
        let decoded = decode_mbuf_bytes(raw, cnt, packed_stride, false)?;
        ibs.push(IndexBuf {
            count: cnt,
            stride,
            data: decoded,
        });
    }

    Some(MeshBuffers { vbs, ibs })
}

pub(super) fn parse_mvtx_midx(res: &ResourceBlocks<'_>, em: &Kv3) -> Option<MeshBuffers> {
    let mut vbs = Vec::new();
    if let Some(vb_arr) = em.get("m_vertexBuffers").and_then(Kv3::as_arr) {
        for vb in vb_arr {
            let bidx = vb.get("m_nBlockIndex").and_then(Kv3::as_i32).unwrap_or(-1);
            let cnt = vb
                .get("m_nElementCount")
                .and_then(Kv3::as_i32)
                .unwrap_or(0)
                .max(0) as usize;
            let stride = vb
                .get("m_nElementSizeInBytes")
                .and_then(Kv3::as_i32)
                .unwrap_or(0)
                .max(0) as usize;
            let comp = vb
                .get("m_bMeshoptCompressed")
                .and_then(Kv3::as_bool)
                .unwrap_or(false);
            let raw = (bidx >= 0)
                .then(|| res.blocks.get(bidx as usize).map(|b| b.1))
                .flatten()
                .unwrap_or(&[]);

            let mut attrs = Vec::new();
            if let Some(fields) = vb.get("m_inputLayoutFields").and_then(Kv3::as_arr) {
                for f in fields {
                    let semantic = f
                        .get("m_pSemanticName")
                        .and_then(Kv3::as_str)
                        .unwrap_or("")
                        .to_ascii_uppercase();
                    let semantic_index = f
                        .get("m_nSemanticIndex")
                        .and_then(Kv3::as_i32)
                        .unwrap_or(0)
                        .max(0) as u32;
                    let dxgi_format =
                        f.get("m_Format").and_then(Kv3::as_i32).unwrap_or(0).max(0) as u32;
                    let offset =
                        f.get("m_nOffset").and_then(Kv3::as_i32).unwrap_or(0).max(0) as usize;
                    attrs.push(AttrField {
                        semantic,
                        semantic_index,
                        dxgi_format,
                        offset,
                    });
                }
            }

            let is_comp = comp || raw.len() < cnt.saturating_mul(stride);
            // Keep slot indices stable even if one buffer fails to decode so `m_hBuffer` never shifts.
            match decode_vertex_bytes(raw, cnt, stride, is_comp) {
                Some(decoded) => vbs.push(VertexBuf {
                    count: cnt,
                    stride,
                    attrs,
                    data: decoded,
                }),
                None => vbs.push(VertexBuf {
                    count: 0,
                    stride,
                    attrs,
                    data: Vec::new(),
                }),
            }
        }
    }

    let mut ibs = Vec::new();
    if let Some(ib_arr) = em.get("m_indexBuffers").and_then(Kv3::as_arr) {
        for ib in ib_arr {
            let bidx = ib.get("m_nBlockIndex").and_then(Kv3::as_i32).unwrap_or(-1);
            let cnt = ib
                .get("m_nElementCount")
                .and_then(Kv3::as_i32)
                .unwrap_or(0)
                .max(0) as usize;
            let stride = ib
                .get("m_nElementSizeInBytes")
                .and_then(Kv3::as_i32)
                .unwrap_or(2)
                .max(2) as usize;
            let comp = ib
                .get("m_bMeshoptCompressed")
                .and_then(Kv3::as_bool)
                .unwrap_or(false);
            let raw = (bidx >= 0)
                .then(|| res.blocks.get(bidx as usize).map(|b| b.1))
                .flatten()
                .unwrap_or(&[]);

            let is_comp = comp || raw.len() < cnt.saturating_mul(stride);
            match decode_index_bytes(raw, cnt, stride, is_comp) {
                Some(decoded) => ibs.push(IndexBuf {
                    count: cnt,
                    stride,
                    data: decoded,
                }),
                None => ibs.push(IndexBuf {
                    count: 0,
                    stride,
                    data: Vec::new(),
                }),
            }
        }
    }

    Some(MeshBuffers { vbs, ibs })
}

/// MBUF stores creation/compression flags above the low 26 stride bits.
/// See ValveResourceFormat/Resource/Blocks/VBIB.cs, ReadOnDiskBufferData.
pub(super) fn decode_mbuf_bytes(
    raw: &[u8],
    count: usize,
    packed_stride: u32,
    vertex: bool,
) -> Option<Vec<u8>> {
    let stride = (packed_stride & 0x03ff_ffff) as usize;
    if (count > 0 && stride == 0)
        || stride > 256
        || (!vertex && count > 0 && !matches!(stride, 2 | 4))
    {
        return None;
    }
    let want = count.checked_mul(stride)?;
    if want > 128 * 1024 * 1024 {
        return None;
    }
    if want == 0 {
        return Some(Vec::new());
    }
    let zstd = (packed_stride & 0x0800_0000) != 0;
    let no_meshopt = (packed_stride & 0x0400_0000) != 0;
    if zstd {
        let max_out = if no_meshopt {
            want
        } else {
            want.saturating_add(65536).min(128 * 1024 * 1024)
        };
        let unzipped = s2res::zstd_decompress(raw, max_out)?;
        if no_meshopt {
            return (unzipped.len() == want).then_some(unzipped);
        }
        return if vertex {
            decode_vertex_bytes(&unzipped, count, stride, true)
        } else {
            decode_index_bytes(&unzipped, count, stride, true)
        };
    }
    if no_meshopt || raw.len() == want {
        return raw.get(..want).map(<[u8]>::to_vec);
    }
    let decoded = if vertex {
        decode_vertex_bytes(raw, count, stride, true)
    } else {
        decode_index_bytes(raw, count, stride, true)
    };
    if decoded.is_some() {
        return decoded;
    }
    if raw.len() > want {
        return raw.get(..want).map(<[u8]>::to_vec);
    }
    None
}

pub(super) fn decode_vertex_bytes(
    raw: &[u8],
    count: usize,
    stride: usize,
    compressed: bool,
) -> Option<Vec<u8>> {
    if (count > 0 && stride == 0) || stride > 256 || !stride.is_multiple_of(4) {
        return None;
    }
    let want = count.checked_mul(stride)?;
    if want > 128 * 1024 * 1024 {
        return None;
    }
    if want == 0 {
        return Some(Vec::new());
    }
    if !compressed {
        return raw.get(..want).map(|s| s.to_vec());
    }
    let mut dst = vec![0u8; want];
    meshoptimizer::decode_vertex_buffer(&mut dst, count, stride, raw, raw.len()).ok()?;
    Some(dst)
}

pub(super) fn decode_index_bytes(
    raw: &[u8],
    count: usize,
    stride: usize,
    compressed: bool,
) -> Option<Vec<u8>> {
    let want = count.checked_mul(stride)?;
    if want > 128 * 1024 * 1024 || !matches!(stride, 2 | 4) {
        return None;
    }
    if want == 0 {
        return Some(Vec::new());
    }
    if !compressed {
        return raw.get(..want).map(|s| s.to_vec());
    }
    if stride == 2 {
        let mut idx = vec![0u16; count];
        meshoptimizer::decode_index_buffer(&mut idx, count, raw, raw.len()).ok()?;
        let mut bytes = Vec::with_capacity(want);
        for v in idx {
            bytes.extend_from_slice(&v.to_le_bytes());
        }
        Some(bytes)
    } else if stride == 4 {
        let mut idx = vec![0u32; count];
        meshoptimizer::decode_index_buffer(&mut idx, count, raw, raw.len()).ok()?;
        let mut bytes = Vec::with_capacity(want);
        for v in idx {
            bytes.extend_from_slice(&v.to_le_bytes());
        }
        Some(bytes)
    } else {
        None
    }
}

// ---------------------------------------------------------------- Mesh drawcall unpacking & skinning

fn build_mesh_skin_palette(
    mdat_kv: &Kv3,
    posed_world_s2: &[Mat4],
    skin_s2: &[Mat4],
    skel_name_to_idx: &HashMap<String, usize>,
    data_remap: &[usize],
    mesh_remap_start: usize,
) -> (Vec<Mat4>, SkinPalette) {
    // Build per-mesh skinning matrices and GPU palette entries matching `BLENDINDICES` order in one pass:
    // Priority 1: `MDAT.m_skeleton.m_bones[]` (explicit `m_boneName` + `m_invBindPose`).
    // Priority 2: `DATA.m_remappingTable[mesh_remap_start + i]` -> `skin_s2[skel_idx]`.
    // Priority 3: direct `skin_s2[i]`.
    let (mesh_skin_s2, palette_bones): (Vec<Mat4>, Vec<(Option<usize>, Mat4)>) =
        if let Some(mbones) = mdat_kv
            .get("m_skeleton")
            .and_then(|s| s.get("m_bones"))
            .and_then(Kv3::as_arr)
            .filter(|a| !a.is_empty())
        {
            mbones
                .iter()
                .enumerate()
                .map(|(mi, b)| {
                    let bname = b
                        .get("m_boneName")
                        .and_then(Kv3::as_str)
                        .unwrap_or("")
                        .trim()
                        .to_ascii_lowercase();
                    let sk_idx = skel_name_to_idx
                        .get(&bname)
                        .copied()
                        .or_else(|| data_remap.get(mesh_remap_start + mi).copied());
                    let Some(si) = sk_idx else {
                        return (IDENTITY, (None, IDENTITY));
                    };
                    let bone = (si < posed_world_s2.len()).then_some(si);
                    if let Some(ibp) = b
                        .get("m_invBindPose")
                        .and_then(Kv3::as_arr)
                        .filter(|a| a.len() >= 12)
                    {
                        let inv_bind = mat3x4_row_to_mat4(ibp);
                        if let Some(pw) = posed_world_s2.get(si) {
                            return (mul_mat4(pw, &inv_bind), (bone, inv_bind));
                        }
                    }
                    let skin = skin_s2.get(si).copied().unwrap_or(IDENTITY);
                    let inv_bind = bone
                        .map(|bi| mul_mat4(&invert_rigid(&posed_world_s2[bi]), &skin))
                        .unwrap_or(IDENTITY);
                    (skin, (bone, inv_bind))
                })
                .unzip()
        } else if !data_remap.is_empty() && mesh_remap_start < data_remap.len() {
            data_remap[mesh_remap_start..]
                .iter()
                .map(|&si| {
                    let skin = skin_s2.get(si).copied().unwrap_or(IDENTITY);
                    let bone = (si < posed_world_s2.len()).then_some(si);
                    let inv_bind = bone
                        .map(|bi| mul_mat4(&invert_rigid(&posed_world_s2[bi]), &skin))
                        .unwrap_or(IDENTITY);
                    (skin, (bone, inv_bind))
                })
                .unzip()
        } else {
            skin_s2
                .iter()
                .enumerate()
                .map(|(si, &skin)| {
                    let bone = (si < posed_world_s2.len()).then_some(si);
                    let inv_bind = bone
                        .map(|bi| mul_mat4(&invert_rigid(&posed_world_s2[bi]), &skin))
                        .unwrap_or(IDENTITY);
                    (skin, (bone, inv_bind))
                })
                .unzip()
        };
    let palette = SkinPalette {
        rig: 0,
        entity_scale: 1.0,
        hero_rot_s2: IDENTITY,
        bones: palette_bones,
    };
    (mesh_skin_s2, palette)
}

type BoundAttr<'a> = (&'a VertexBuf, usize, &'a AttrField);

struct DrawcallAttrs<'a> {
    pos: BoundAttr<'a>,
    nrm: Option<BoundAttr<'a>>,
    tan: Option<BoundAttr<'a>>,
    uv: Option<BoundAttr<'a>>,
    bi: Option<BoundAttr<'a>>,
    bw: Option<BoundAttr<'a>>,
    compressed_nrm: bool,
}

fn resolve_drawcall_attrs<'a>(dc: &Kv3, buffers: &'a MeshBuffers) -> Option<DrawcallAttrs<'a>> {
    // Collect bound vertex buffers for this drawcall (handles single- and multi-stream MVTX!).
    let bound_vbs: Vec<(&VertexBuf, usize)> = dc
        .get("m_vertexBuffers")
        .and_then(Kv3::as_arr)
        .map(|arr| {
            arr.iter()
                .filter_map(|vb_ref| {
                    let h = vb_ref
                        .get("m_hBuffer")
                        .and_then(Kv3::as_i32)
                        .unwrap_or(0)
                        .max(0) as usize;
                    let off = vb_ref
                        .get("m_nBindOffsetBytes")
                        .and_then(Kv3::as_i32)
                        .unwrap_or(0)
                        .max(0) as usize;
                    buffers.vbs.get(h).map(|vb| (vb, off))
                })
                .collect()
        })
        .unwrap_or_default();
    if bound_vbs.is_empty() {
        return None;
    }

    // Locate semantics across bound vertex streams.
    let find_attr = |sem: &str, sem_idx: u32| -> Option<(&VertexBuf, usize, &AttrField)> {
        for &(vb, bind_off) in &bound_vbs {
            if let Some(a) = vb
                .attrs
                .iter()
                .find(|a| a.semantic == sem && a.semantic_index == sem_idx)
            {
                return Some((vb, bind_off, a));
            }
        }
        None
    };

    let pos_attr = find_attr("POSITION", 0)?;
    let nrm_attr = find_attr("NORMAL", 0);
    let tan_attr = find_attr("TANGENT", 0);
    let uv_attr = find_attr("TEXCOORD", 0);
    let bi_attr = find_attr("BLENDINDICES", 0);
    let bw_attr = find_attr("BLENDWEIGHT", 0);
    let pos = pos_attr;
    let compressed_nrm = dc
        .get("m_bUseCompressedNormalTangent")
        .and_then(Kv3::as_bool)
        .unwrap_or(true);
    Some(DrawcallAttrs {
        pos,
        nrm: nrm_attr,
        tan: tan_attr,
        uv: uv_attr,
        bi: bi_attr,
        bw: bw_attr,
        compressed_nrm,
    })
}

fn read_drawcall_indices(
    ib: &IndexBuf,
    start_idx: usize,
    idx_cnt: usize,
    base_vert: usize,
    vert_cnt: usize,
    pos_count: usize,
) -> Option<(usize, usize, Vec<u32>)> {
    if !matches!(ib.stride, 2 | 4) {
        return None;
    }
    let real_count = ib.count.min(ib.data.len() / ib.stride);
    let avail = real_count.saturating_sub(start_idx).min(idx_cnt);
    let tri_count = avail / 3;
    let mut raw_indices = Vec::with_capacity(tri_count * 3);
    let mut min_v = usize::MAX;
    let mut max_v = 0usize;
    let read_idx = |ii: usize| -> usize {
        let raw = if ib.stride == 2 {
            rd_u16(&ib.data, ii * 2).unwrap_or(0) as usize
        } else {
            rd_u32(&ib.data, ii * 4).unwrap_or(0) as usize
        };
        raw.saturating_add(base_vert)
    };
    for t in 0..tri_count {
        let base = start_idx + t * 3;
        let (v0, v1, v2) = (read_idx(base), read_idx(base + 1), read_idx(base + 2));
        if v0 < pos_count && v1 < pos_count && v2 < pos_count {
            min_v = min_v.min(v0).min(v1).min(v2);
            max_v = max_v.max(v0).max(v1).max(v2);
            raw_indices.extend_from_slice(&[v0, v1, v2]);
        }
    }
    if raw_indices.len() < 3 || min_v > max_v {
        return None;
    }
    let local_v_count = (max_v - min_v + 1).max(vert_cnt.min(pos_count.saturating_sub(min_v)));
    let indices = raw_indices
        .into_iter()
        .map(|vi| (vi - min_v) as u32)
        .collect();
    Some((min_v, local_v_count, indices))
}

struct UnpackedGeometry {
    vertices: Vec<f32>,
    skin: Option<NativeSkin>,
    indices: Vec<u32>,
}

fn unpack_drawcall_vertices(
    attrs: &DrawcallAttrs<'_>,
    min_v: usize,
    local_v_count: usize,
    mesh_skin_s2: &[Mat4],
    palette: &SkinPalette,
    bounds: (&mut [f32; 3], &mut [f32; 3]),
) -> (Vec<f32>, Option<NativeSkin>) {
    let (pos_attr, nrm_attr, tan_attr, uv_attr, bi_attr, bw_attr, compressed_nrm) = (
        attrs.pos,
        attrs.nrm,
        attrs.tan,
        attrs.uv,
        attrs.bi,
        attrs.bw,
        attrs.compressed_nrm,
    );
    let (min, max) = bounds;
    // Unpack, skin in Source 2 space, and convert to glTF meters.
    let mut vertices = Vec::with_capacity(local_v_count * VERTEX_FLOATS);
    let animate = bi_attr.is_some() && !palette.bones.is_empty();
    let mut bind_vertices = Vec::new();
    let mut influences = Vec::new();
    for li in 0..local_v_count {
        let vi = min_v + li;

        let mut pos_s2 = read_pos(pos_attr.0, pos_attr.1, pos_attr.2, vi).unwrap_or([0.0; 3]);
        let mut nrm_s2 = nrm_attr
            .and_then(|(vb, bo, a)| read_normal(vb, bo, a, vi, compressed_nrm))
            .unwrap_or([0.0, 0.0, 1.0]);
        let tangent = tan_attr
            .and_then(|(vb, bo, a)| read_tangent(vb, bo, a, vi, false))
            .or_else(|| {
                nrm_attr.and_then(|(vb, bo, a)| read_tangent(vb, bo, a, vi, compressed_nrm))
            });
        let mut tan_s2 = tangent.map(|t| [t[0], t[1], t[2]]).unwrap_or([0.0; 3]);
        let tan_sign = tangent.map(|t| t[3]).unwrap_or(0.0);
        let uv = uv_attr
            .and_then(|(vb, bo, a)| read_uv(vb, bo, a, vi))
            .unwrap_or([0.0, 0.0]);

        let raw_bi = if animate || !mesh_skin_s2.is_empty() {
            bi_attr.and_then(|(vb, bo, a)| read_u8x4(vb, bo, a, vi))
        } else {
            None
        };
        let raw_bw = if animate || raw_bi.is_some() {
            bw_attr
                .and_then(|(vb, bo, a)| read_u8x4(vb, bo, a, vi))
                .map(|w| w.map(|v| v as f32 / 255.0))
                .unwrap_or([1.0, 0.0, 0.0, 0.0])
        } else {
            [1.0, 0.0, 0.0, 0.0]
        };

        if animate {
            bind_vertices.extend_from_slice(&[
                pos_s2[1] * S2_SCALE,
                pos_s2[2] * S2_SCALE,
                pos_s2[0] * S2_SCALE,
                nrm_s2[1],
                nrm_s2[2],
                nrm_s2[0],
                uv[0],
                uv[1],
                tan_s2[1],
                tan_s2[2],
                tan_s2[0],
                tan_sign,
            ]);
            let joints = raw_bi.unwrap_or([0; 4]);
            let mut weights = raw_bw;
            for j in 0..4 {
                if joints[j] as usize >= palette.bones.len() {
                    weights[j] = 0.0;
                }
            }
            influences.extend(joints.map(|i| i as f32));
            influences.extend(weights);
        }

        // Apply CPU skinning if skeleton & BLENDINDICES exist.
        if !mesh_skin_s2.is_empty() {
            if let Some(raw_bi) = raw_bi {
                let mut wsum = 0.0f32;
                let mut sp = [0.0f32; 3];
                let mut sn = [0.0f32; 3];
                let mut st = [0.0f32; 3];
                for j in 0..4 {
                    let w = raw_bw[j];
                    if w <= 1e-5 {
                        continue;
                    }
                    let local_b = raw_bi[j] as usize;
                    let Some(m) = mesh_skin_s2.get(local_b) else {
                        continue;
                    };
                    let tp = mul_point(m, pos_s2);
                    let tn = mul_dir(m, nrm_s2);
                    let tt = mul_dir(m, tan_s2);
                    sp[0] += tp[0] * w;
                    sp[1] += tp[1] * w;
                    sp[2] += tp[2] * w;
                    sn[0] += tn[0] * w;
                    sn[1] += tn[1] * w;
                    sn[2] += tn[2] * w;
                    for k in 0..3 {
                        st[k] += tt[k] * w;
                    }
                    wsum += w;
                }
                if wsum > 1e-4 {
                    let inv = 1.0 / wsum;
                    pos_s2 = [sp[0] * inv, sp[1] * inv, sp[2] * inv];
                    nrm_s2 = normalize_or([sn[0], sn[1], sn[2]], [0.0, 1.0, 0.0]);
                    tan_s2 = normalize_or(st, [0.0, 1.0, 0.0]);
                }
            }
        }

        // Convert Source 2 inches -> glTF meters: (y, z, x) * 0.0254.
        let pos_g = [
            pos_s2[1] * S2_SCALE,
            pos_s2[2] * S2_SCALE,
            pos_s2[0] * S2_SCALE,
        ];
        let nrm_g = normalize_or([nrm_s2[1], nrm_s2[2], nrm_s2[0]], [0.0, 1.0, 0.0]);
        let tan_g = [tan_s2[1], tan_s2[2], tan_s2[0]];
        for k in 0..3 {
            if pos_g[k].is_finite() {
                min[k] = min[k].min(pos_g[k]);
                max[k] = max[k].max(pos_g[k]);
            }
        }
        vertices.extend_from_slice(&[
            pos_g[0], pos_g[1], pos_g[2], nrm_g[0], nrm_g[1], nrm_g[2], uv[0], uv[1], tan_g[0],
            tan_g[1], tan_g[2], tan_sign,
        ]);
    }
    let skin = animate.then(|| NativeSkin {
        vertices: bind_vertices,
        influences,
        palette: palette.clone(),
    });
    (vertices, skin)
}

fn build_drawcall_part(
    dc: &Kv3,
    geom: UnpackedGeometry,
    pak: &mut PakIndex,
    mat_remap: &HashMap<String, String>,
    mat_cache: &mut HashMap<String, ParsedMaterial>,
    textures: &mut TexturePool,
) -> NativePart {
    // Resolve material (applying style group remap) and load textures from VPK.
    let raw_mat = dc.get("m_material").and_then(Kv3::as_str).unwrap_or("");
    let mat_norm = norm_res(raw_mat);
    let mat_key = mat_remap.get(&mat_norm).cloned().unwrap_or(mat_norm);
    let parsed_mat = load_material_cached(pak, &mat_key, mat_cache);

    let mut mat = parsed_mat.params.clone();
    if let Some(tint) = dc.get("m_vTintColor").and_then(Kv3::as_vec3) {
        if tint.iter().all(|c| c.is_finite() && *c >= 0.0) {
            for k in 0..3 {
                mat.tint_color[k] *= tint[k];
            }
        }
    }

    let color_tex = parsed_mat
        .color_path
        .as_deref()
        .and_then(|p| textures.intern_texture(pak, p, TextureKind::Srgb, false));
    let normal_tex = parsed_mat
        .normal_path
        .as_deref()
        .and_then(|p| textures.intern_texture(pak, p, TextureKind::Linear, true));
    let masks1_tex = parsed_mat
        .masks1_path
        .as_deref()
        .and_then(|p| textures.intern_texture(pak, p, TextureKind::Linear, false));
    let masks2_tex = parsed_mat
        .masks2_path
        .as_deref()
        .and_then(|p| textures.intern_texture(pak, p, TextureKind::Linear, false));
    let detail_tex = parsed_mat
        .detail_path
        .as_deref()
        .and_then(|p| textures.intern_texture(pak, p, TextureKind::Srgb, false));
    let detail2_tex = parsed_mat
        .detail2_path
        .as_deref()
        .and_then(|p| textures.intern_texture(pak, p, TextureKind::Srgb, false));
    let specular_warp_tex = parsed_mat
        .specular_warp_path
        .as_deref()
        .and_then(|p| textures.intern_texture(pak, p, TextureKind::Lookup, false));
    let diffuse_warp_tex = parsed_mat
        .diffuse_warp_path
        .as_deref()
        .and_then(|p| textures.intern_texture(pak, p, TextureKind::Lookup, false));
    let fresnel_warp_tex = parsed_mat
        .fresnel_warp_path
        .as_deref()
        .and_then(|p| textures.intern_texture(pak, p, TextureKind::Lookup, false));
    let env_map = parsed_mat
        .env_map_path
        .as_deref()
        .and_then(|p| textures.intern_cubemap(pak, p));

    if detail_tex.is_none() {
        mat.detail_mode = 0;
        mat.detail_blend = 0.0;
    }
    NativePart {
        vertices: geom.vertices,
        skin: geom.skin,
        indices: geom.indices,
        color_tex,
        normal_tex,
        masks1_tex,
        masks2_tex,
        detail_tex,
        detail2_tex,
        specular_warp_tex,
        diffuse_warp_tex,
        fresnel_warp_tex,
        env_map,
        mat,
    }
}

pub(super) struct MeshExtractCtx<'a> {
    pub(super) mdat_kv: &'a Kv3,
    pub(super) buffers: &'a MeshBuffers,
    pub(super) posed_world_s2: &'a [Mat4],
    pub(super) skin_s2: &'a [Mat4],
    pub(super) skel_name_to_idx: &'a HashMap<String, usize>,
    pub(super) data_remap: &'a [usize],
    pub(super) mesh_remap_start: usize,
    pub(super) mat_remap: &'a HashMap<String, String>,
}

pub(super) fn extract_mesh_drawcalls(
    pak: &mut PakIndex,
    ctx: &MeshExtractCtx<'_>,
    sink: &mut VmdlBuildSink<'_>,
) {
    let MeshExtractCtx {
        mdat_kv,
        buffers,
        posed_world_s2,
        skin_s2,
        skel_name_to_idx,
        data_remap,
        mesh_remap_start,
        mat_remap,
    } = *ctx;
    let mat_cache = &mut *sink.mat_cache;
    let textures = &mut *sink.textures;
    let out_parts = &mut *sink.out_parts;
    let min = &mut *sink.min;
    let max = &mut *sink.max;
    let (mesh_skin_s2, palette) = build_mesh_skin_palette(
        mdat_kv,
        posed_world_s2,
        skin_s2,
        skel_name_to_idx,
        data_remap,
        mesh_remap_start,
    );
    let Some(scene_objs) = mdat_kv.get("m_sceneObjects").and_then(Kv3::as_arr) else {
        return;
    };
    for so in scene_objs {
        let Some(draw_calls) = so.get("m_drawCalls").and_then(Kv3::as_arr) else {
            continue;
        };
        for dc in draw_calls {
            let prim_type = dc
                .get("m_nPrimitiveType")
                .and_then(Kv3::as_str)
                .unwrap_or("");
            if !prim_type.is_empty() && !prim_type.contains("TRIANGLES") {
                continue;
            }
            let get_usize = |k: &str| dc.get(k).and_then(Kv3::as_i32).unwrap_or(0).max(0) as usize;
            let (start_idx, idx_cnt, base_vert, vert_cnt) = (
                get_usize("m_nStartIndex"),
                get_usize("m_nIndexCount"),
                get_usize("m_nBaseVertex"),
                get_usize("m_nVertexCount"),
            );
            if idx_cnt < 3 {
                continue;
            }
            let ib_h = dc
                .get("m_indexBuffer")
                .and_then(|ib| ib.get("m_hBuffer"))
                .and_then(Kv3::as_i32)
                .unwrap_or(0)
                .max(0) as usize;
            let Some(ib) = buffers.ibs.get(ib_h) else {
                continue;
            };
            let Some(attrs) = resolve_drawcall_attrs(dc, buffers) else {
                continue;
            };
            let pos_stride = attrs.pos.0.stride;
            if pos_stride == 0 {
                continue;
            }
            let pos_count = attrs.pos.0.count.min(attrs.pos.0.data.len() / pos_stride);
            let Some((min_v, local_v_count, indices)) =
                read_drawcall_indices(ib, start_idx, idx_cnt, base_vert, vert_cnt, pos_count)
            else {
                continue;
            };
            let (vertices, skin) = unpack_drawcall_vertices(
                &attrs,
                min_v,
                local_v_count,
                &mesh_skin_s2,
                &palette,
                (min, max),
            );
            out_parts.push(build_drawcall_part(
                dc,
                UnpackedGeometry {
                    vertices,
                    skin,
                    indices,
                },
                pak,
                mat_remap,
                mat_cache,
                textures,
            ));
        }
    }
}

#[inline]
pub(super) fn attr_offset(
    bind_off: usize,
    vi: usize,
    stride: usize,
    attr_off: usize,
) -> Option<usize> {
    vi.checked_mul(stride)?
        .checked_add(bind_off)?
        .checked_add(attr_off)
}

#[inline]
pub(super) fn read_pos(
    vb: &VertexBuf,
    bind_off: usize,
    a: &AttrField,
    vi: usize,
) -> Option<[f32; 3]> {
    let o = attr_offset(bind_off, vi, vb.stride, a.offset)?;
    match a.dxgi_format {
        6 => Some([
            rd_f32(&vb.data, o)?,
            rd_f32(&vb.data, o.checked_add(4)?)?,
            rd_f32(&vb.data, o.checked_add(8)?)?,
        ]),
        _ => None,
    }
}

#[inline]
pub(super) fn read_uv(
    vb: &VertexBuf,
    bind_off: usize,
    a: &AttrField,
    vi: usize,
) -> Option<[f32; 2]> {
    let o = attr_offset(bind_off, vi, vb.stride, a.offset)?;
    match a.dxgi_format {
        16 => Some([rd_f32(&vb.data, o)?, rd_f32(&vb.data, o.checked_add(4)?)?]),
        34 => Some([
            f16_to_f32(rd_u16(&vb.data, o)?),
            f16_to_f32(rd_u16(&vb.data, o.checked_add(2)?)?),
        ]),
        35 => Some([
            rd_u16(&vb.data, o)? as f32 / 65535.0,
            rd_u16(&vb.data, o.checked_add(2)?)? as f32 / 65535.0,
        ]),
        37 => Some([
            (rd_u16(&vb.data, o)? as i16 as f32 / 32767.0).max(-1.0),
            (rd_u16(&vb.data, o.checked_add(2)?)? as i16 as f32 / 32767.0).max(-1.0),
        ]),
        _ => None,
    }
}

#[inline]
pub(super) fn read_u8x4(
    vb: &VertexBuf,
    bind_off: usize,
    a: &AttrField,
    vi: usize,
) -> Option<[u8; 4]> {
    let o = attr_offset(bind_off, vi, vb.stride, a.offset)?;
    let s = vb.data.get(o..o.checked_add(4)?)?;
    Some([s[0], s[1], s[2], s[3]])
}

#[inline]
pub(super) fn read_normal(
    vb: &VertexBuf,
    bind_off: usize,
    a: &AttrField,
    vi: usize,
    compressed: bool,
) -> Option<[f32; 3]> {
    let o = attr_offset(bind_off, vi, vb.stride, a.offset)?;
    match a.dxgi_format {
        2 | 6 => Some(normalize_or(
            [
                rd_f32(&vb.data, o)?,
                rd_f32(&vb.data, o.checked_add(4)?)?,
                rd_f32(&vb.data, o.checked_add(8)?)?,
            ],
            [0.0, 1.0, 0.0],
        )),
        28 => {
            let s = vb.data.get(o..o.checked_add(4)?)?;
            if compressed {
                Some(decompress_normal_rgba8([s[0], s[1], s[2], s[3]]))
            } else {
                Some(normalize_or(
                    [
                        s[0] as f32 / 127.5 - 1.0,
                        s[1] as f32 / 127.5 - 1.0,
                        s[2] as f32 / 127.5 - 1.0,
                    ],
                    [0.0, 1.0, 0.0],
                ))
            }
        }
        42 => {
            let packed = rd_u32(&vb.data, o)?;
            Some(decompress_normal_r32u(packed))
        }
        _ => None,
    }
}

/// Source 2 `R8G8B8A8_UNORM` compressed normal/tangent frame (`DecompressNormal` in VRF).
#[inline]
pub(super) fn decompress_normal_rgba8(b: [u8; 4]) -> [f32; 3] {
    decode_signed_oct_pair(b[0], b[1])
}

// The byte frame uses nested sign bits and an L1 projection, not sqrt(1-x²-y²).
// Reference: ValveResourceFormat Renderer/Shaders/common/compression.slang.
pub(super) fn decode_signed_oct_pair(x: u8, y: u8) -> [f32; 3] {
    let component = |b: u8| {
        let outer = if b < 128 { 1.0 } else { 0.0 };
        let a = (b as f32 - 128.0).abs() - outer;
        let inner = if a < 64.0 { 1.0 } else { 0.0 };
        (
            ((a - 64.0).abs() - inner) / 63.0,
            1.0 - 2.0 * inner,
            1.0 - 2.0 * outer,
        )
    };
    let (ax, sx, sz) = component(x);
    let (ay, sy, _) = component(y);
    normalize_or([ax * sx, ay * sy, (1.0 - ax - ay) * sz], [0.0, 1.0, 0.0])
}

pub(super) fn read_tangent(
    vb: &VertexBuf,
    bind_off: usize,
    a: &AttrField,
    vi: usize,
    compressed: bool,
) -> Option<[f32; 4]> {
    let o = attr_offset(bind_off, vi, vb.stride, a.offset)?;
    match (a.dxgi_format, compressed) {
        (2, false) => Some([
            rd_f32(&vb.data, o)?,
            rd_f32(&vb.data, o.checked_add(4)?)?,
            rd_f32(&vb.data, o.checked_add(8)?)?,
            rd_f32(&vb.data, o.checked_add(12)?)?,
        ]),
        (28, true) => {
            let b = vb.data.get(o..o.checked_add(4)?)?;
            let t = decode_signed_oct_pair(b[2], b[3]);
            Some([t[0], t[1], t[2], if b[3] < 128 { -1.0 } else { 1.0 }])
        }
        (42, _) => {
            let packed = rd_u32(&vb.data, o)?;
            let n = decompress_normal_r32u(packed);
            let sign = if n[2] >= 0.0 { 1.0 } else { -1.0 };
            let k = 1.0 / (sign + n[2]);
            let t = [
                1.0 - sign * n[0] * n[0] * k,
                -sign * n[0] * n[1] * k,
                -sign * n[0],
            ];
            let b = [
                n[1] * t[2] - n[2] * t[1],
                n[2] * t[0] - n[0] * t[2],
                n[0] * t[1] - n[1] * t[0],
            ];
            let angle = ((packed >> 1) & 0x7ff) as f32 / 2047.0 * std::f32::consts::TAU;
            let (s, c) = angle.sin_cos();
            Some([
                t[0] * c + b[0] * s,
                t[1] * c + b[1] * s,
                t[2] * c + b[2] * s,
                if packed & 1 == 0 { -1.0 } else { 1.0 },
            ])
        }
        _ => None,
    }
}

/// Source 2 `R32_UINT` compressed tangent frame:
/// bits 0 = binormal sign, bits 1..12 = 11-bit tangent angle,
/// bits 12..22 = 10-bit octahedral normal X, bits 22..32 = 10-bit octahedral normal Y.
#[inline]
pub(super) fn decompress_normal_r32u(packed: u32) -> [f32; 3] {
    let ox = (((packed >> 12) & 0x3FF) as f32 / 1023.0) * 2.0 - 1.0;
    let oy = (((packed >> 22) & 0x3FF) as f32 / 1023.0) * 2.0 - 1.0;
    let mut nz = 1.0 - ox.abs() - oy.abs();
    let (nx, ny) = if nz < 0.0 {
        let sx = if ox >= 0.0 { 1.0 } else { -1.0 };
        let sy = if oy >= 0.0 { 1.0 } else { -1.0 };
        ((1.0 - oy.abs()) * sx, (1.0 - ox.abs()) * sy)
    } else {
        (ox, oy)
    };
    if !nz.is_finite() {
        nz = 1.0;
    }
    normalize_or([nx, ny, nz], [0.0, 1.0, 0.0])
}

// ---------------------------------------------------------------- Native .vmat_c parser (KV3 + NTRO)
