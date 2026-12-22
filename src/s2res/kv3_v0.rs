use super::*;

/// Parses a compiled Source 2 KV3 block (`VKV\x03`, `KV3\x01`..`KV3\x05`, or plain text KV3).
pub fn parse_kv3_block(blob: &[u8]) -> Option<Kv3> {
    if blob.len() < 4 {
        return None;
    }
    let magic = rd_u32(blob, 0)?;
    match magic {
        KV3_MAGIC_V0 => parse_kv3_v0(blob),
        KV3_MAGIC_V1 => parse_kv3_v1_to_4(blob, 1),
        KV3_MAGIC_V2 => parse_kv3_v1_to_4(blob, 2),
        KV3_MAGIC_V3 => parse_kv3_v1_to_4(blob, 3),
        KV3_MAGIC_V4 => parse_kv3_v1_to_4(blob, 4),
        KV3_MAGIC_V5 => parse_kv3_v5(blob),
        _ => {
            // Plain text KV3 fallback
            let text = std::str::from_utf8(blob).ok()?;
            Kv3::parse(text)
        }
    }
}

pub(super) fn parse_kv3_v0(blob: &[u8]) -> Option<Kv3> {
    if blob.len() < 36 {
        return None;
    }
    let enc = &blob[4..20];
    let payload: Vec<u8> = if enc == VKV3_ENC_LZ4 {
        let out_len = rd_u32(blob, 36)? as usize;
        lz4_decompress(&blob[40..], out_len)?
    } else if enc == VKV3_ENC_BLOCK {
        let out_len = rd_u32(blob, 36)? as usize;
        valve_block_decompress(&blob[40..], out_len)?
    } else {
        blob[36..].to_vec()
    };

    let mut pos = 0usize;
    let string_count = rd_u32(&payload, pos)? as usize;
    pos += 4;
    if string_count > MAX_KV3_ARRAY_LEN || string_count > payload.len().saturating_sub(pos) {
        return None;
    }
    let mut strings = Vec::with_capacity(string_count.min(65536));
    for _ in 0..string_count {
        let s = read_cstr(&payload, &mut pos)?;
        strings.push(s);
    }
    let mut nodes_left = MAX_KV3_NODES;
    read_v0_value(&payload, &mut pos, &strings, 0, &mut nodes_left)
}

pub(super) fn read_v0_value(
    buf: &[u8],
    pos: &mut usize,
    strings: &[String],
    depth: u32,
    nodes_left: &mut usize,
) -> Option<Kv3> {
    if depth > 64 {
        return None;
    }
    let raw_t = *buf.get(*pos)?;
    *pos += 1;
    let ty = raw_t & 0x7F;
    if (raw_t & 0x80) != 0 {
        *pos = pos.checked_add(1)?; // flag byte
    }
    read_v0_payload(buf, pos, strings, ty, depth, nodes_left)
}

pub(super) fn read_v0_payload(
    buf: &[u8],
    pos: &mut usize,
    strings: &[String],
    ty: u8,
    depth: u32,
    nodes_left: &mut usize,
) -> Option<Kv3> {
    if depth > 64 || *nodes_left == 0 {
        return None;
    }
    *nodes_left -= 1;
    match ty {
        1 => Some(Kv3::Null),
        2 => {
            let b = *buf.get(*pos)?;
            *pos += 1;
            Some(Kv3::Bool(b != 0))
        }
        3 => {
            let v = rd_i64(buf, *pos)?;
            *pos += 8;
            Some(Kv3::Int(v))
        }
        4 => {
            let v = rd_u64(buf, *pos)?;
            *pos += 8;
            Some(Kv3::UInt(v))
        }
        5 => {
            let v = rd_f64(buf, *pos)?;
            *pos += 8;
            Some(Kv3::Num(v))
        }
        6 => {
            let idx = rd_i32(buf, *pos)?;
            *pos += 4;
            let s = if idx < 0 {
                String::new()
            } else {
                strings.get(idx as usize).cloned().unwrap_or_default()
            };
            Some(Kv3::Str(s))
        }
        7 => {
            let len = rd_u32(buf, *pos)? as usize;
            let start = pos.checked_add(4)?;
            let end = start.checked_add(len)?;
            let data = buf.get(start..end)?.to_vec();
            *pos = end;
            Some(Kv3::Blob(data))
        }
        8 => {
            let len = rd_u32(buf, *pos)? as usize;
            if len > MAX_KV3_ARRAY_LEN || len > *nodes_left {
                return None;
            }
            *pos += 4;
            let mut arr = Vec::with_capacity(len.min(4096));
            for _ in 0..len {
                arr.push(read_v0_value(buf, pos, strings, depth + 1, nodes_left)?);
            }
            Some(Kv3::Arr(arr))
        }
        9 => {
            let len = rd_u32(buf, *pos)? as usize;
            if len > MAX_KV3_ARRAY_LEN || len > *nodes_left {
                return None;
            }
            *pos += 4;
            let mut entries = Vec::with_capacity(len.min(4096));
            for _ in 0..len {
                let kidx = rd_i32(buf, *pos)?;
                *pos += 4;
                let key = if kidx < 0 {
                    String::new()
                } else {
                    strings.get(kidx as usize).cloned().unwrap_or_default()
                };
                let val = read_v0_value(buf, pos, strings, depth + 1, nodes_left)?;
                entries.push((key, val));
            }
            Some(Kv3::Obj(entries))
        }
        10 => {
            let len = rd_u32(buf, *pos)? as usize;
            if len > MAX_KV3_ARRAY_LEN || len > *nodes_left {
                return None;
            }
            *pos += 4;
            let raw_et = *buf.get(*pos)?;
            *pos += 1;
            let et = raw_et & 0x7F;
            if (raw_et & 0x80) != 0 {
                *pos = pos.checked_add(1)?;
            }
            if et == 1 && len > 65536 {
                return None;
            }
            let mut arr = Vec::with_capacity(len.min(4096));
            for _ in 0..len {
                arr.push(read_v0_payload(
                    buf,
                    pos,
                    strings,
                    et,
                    depth + 1,
                    nodes_left,
                )?);
            }
            Some(Kv3::Arr(arr))
        }
        _ => None,
    }
}
