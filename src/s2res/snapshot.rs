use super::*;

pub struct NativeSnapshot {
    pub positions: Vec<[f32; 3]>,
    pub normals: Vec<[f32; 3]>,
    pub radii: Vec<f32>,
    pub skinning: Vec<Vec<(String, f32)>>,
    pub hitbox_offsets: Vec<[f32; 3]>,
    pub hitboxes: Vec<String>,
    pub bone_names: Vec<String>,
    pub bone_indices: Vec<usize>,
}

/// Decodes a compiled `.vsnap_c` resource directly from VPK bytes.
pub fn parse_vsnap_native(blob: &[u8]) -> Option<NativeSnapshot> {
    let res = ResourceBlocks::parse(blob)?;
    let data_kv = parse_kv3_block(res.get(b"DATA")?)?;
    let snap_raw = res.get(b"SNAP")?;
    if snap_raw.len() < 4 {
        return None;
    }
    let hdr = rd_u32(snap_raw, 0)?;
    let usize_bytes = (hdr & 0x7FFF_FFFF) as usize;
    let snap_buf: Vec<u8> = if (hdr & 0x8000_0000) != 0 {
        snap_raw.get(4..4 + usize_bytes)?.to_vec()
    } else {
        valve_block_decompress(&snap_raw[4..], usize_bytes)?
    };

    let num_particles = data_kv.get("num_particles").and_then(Kv3::as_i32)?.max(0) as usize;
    if num_particles > snap_buf.len() || num_particles > 1_000_000 {
        return None;
    }
    let attrs = data_kv.get("attributes").and_then(Kv3::as_arr)?;
    let string_list: Vec<String> = data_kv
        .get("string_list")
        .and_then(Kv3::as_arr)
        .map(|a| {
            a.iter()
                .map(|s| s.as_str().unwrap_or("").trim().to_ascii_lowercase())
                .collect()
        })
        .unwrap_or_default();

    let mut positions = Vec::new();
    let mut normals = Vec::new();
    let mut radii = Vec::new();
    let mut skinning = Vec::new();
    let mut hitbox_offsets = Vec::new();
    let mut hitboxes = Vec::new();
    let mut bone_indices = Vec::new();

    for attr in attrs {
        let name = attr.get("name").and_then(Kv3::as_str).unwrap_or("");
        let off = attr
            .get("data_offset")
            .and_then(Kv3::as_i32)
            .unwrap_or(0)
            .max(0) as usize;
        let sz = attr
            .get("data_size")
            .and_then(Kv3::as_i32)
            .unwrap_or(0)
            .max(0) as usize;
        let Some(slice) = snap_buf.get(off..off + sz) else {
            continue;
        };
        let stride = sz.checked_div(num_particles).unwrap_or(0);
        match name {
            "position" if stride >= 12 => {
                positions.reserve(num_particles);
                for i in 0..num_particles {
                    let o = i * stride;
                    positions.push([
                        rd_f32(slice, o)?,
                        rd_f32(slice, o + 4)?,
                        rd_f32(slice, o + 8)?,
                    ]);
                }
            }
            "normal" if stride >= 12 => {
                normals.reserve(num_particles);
                for i in 0..num_particles {
                    let o = i * stride;
                    normals.push([
                        rd_f32(slice, o)?,
                        rd_f32(slice, o + 4)?,
                        rd_f32(slice, o + 8)?,
                    ]);
                }
            }
            "radius" if stride >= 4 => {
                radii.reserve(num_particles);
                for i in 0..num_particles {
                    radii.push(rd_f32(slice, i * stride)?);
                }
            }
            "hitbox_offset" if stride >= 12 => {
                hitbox_offsets.reserve(num_particles);
                for i in 0..num_particles {
                    let o = i * stride;
                    hitbox_offsets.push([
                        rd_f32(slice, o)?,
                        rd_f32(slice, o + 4)?,
                        rd_f32(slice, o + 8)?,
                    ]);
                }
            }
            "hitbox" if stride >= 4 => {
                hitboxes.reserve(num_particles);
                for i in 0..num_particles {
                    let idx = rd_u32(slice, i * stride)? as usize;
                    hitboxes.push(string_list.get(idx).cloned().unwrap_or_default());
                }
            }
            "skinning" if stride >= 24 => {
                skinning.reserve(num_particles);
                for i in 0..num_particles {
                    let o = i * stride;
                    let mut inf = Vec::with_capacity(4);
                    for j in 0..4 {
                        let bidx = rd_u16(slice, o + j * 2)? as usize;
                        let w = rd_f32(slice, o + 8 + j * 4)?;
                        if w > 0.0 {
                            if let Some(bname) = string_list.get(bidx).filter(|s| !s.is_empty()) {
                                inf.push((bname.clone(), w));
                            }
                        }
                    }
                    skinning.push(inf);
                }
            }
            "bone_index" if stride >= 2 => {
                bone_indices.reserve(num_particles);
                for i in 0..num_particles {
                    let o = i * stride;
                    let bi = if stride >= 4 {
                        rd_u32(slice, o)? as usize
                    } else {
                        rd_u16(slice, o)? as usize
                    };
                    bone_indices.push(bi);
                }
            }
            _ => {}
        }
    }

    (!positions.is_empty()).then_some(NativeSnapshot {
        positions,
        normals,
        radii,
        skinning,
        hitbox_offsets,
        hitboxes,
        bone_names: string_list,
        bone_indices,
    })
}

// ---------------------------------------------------------------- Native .vtex_c + SHEET decoder
