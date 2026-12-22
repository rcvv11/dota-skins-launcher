use super::*;

/// Standard Zstd frame decompressor supporting single- and multi-frame streams
/// (used by KV3 v2–v5 `ANIM` and large data blocks).
pub fn zstd_decompress(mut src: &[u8], max_out: usize) -> Option<Vec<u8>> {
    if max_out > MAX_ZSTD_OUT {
        return None;
    }
    let hard_limit = max_out.saturating_add(4 * 1024 * 1024).min(MAX_ZSTD_OUT);
    let mut out = Vec::with_capacity(max_out.min(4 * 1024 * 1024));
    let mut fd = ruzstd::FrameDecoder::new();
    let mut buf = [0u8; 16384];
    let mut saw_frame = false;
    while src.len() >= 4 && src[..4] == [0x28, 0xB5, 0x2F, 0xFD] {
        saw_frame = true;
        fd.reset(&mut src).ok()?;
        while !fd.is_finished() || fd.can_collect() > 0 {
            if !fd.is_finished() {
                fd.decode_blocks(&mut src, ruzstd::BlockDecodingStrategy::UptoBytes(16384))
                    .ok()?;
            }
            while fd.can_collect() > 0 {
                let n = fd.read(&mut buf).ok()?;
                if n == 0 {
                    break;
                }
                out.extend_from_slice(&buf[..n]);
                if out.len() > hard_limit {
                    return None;
                }
            }
        }
    }
    saw_frame.then_some(out)
}

// ---------------------------------------------------------------- Decompressors (LZ4 & Valve Block)

/// Standard LZ4 raw block decompressor (used by KV3 v0–v5 and compressed VTEX mips).
pub fn lz4_decompress(src: &[u8], out_len: usize) -> Option<Vec<u8>> {
    if out_len > 128 * 1024 * 1024 {
        return None;
    }
    let mut out = Vec::with_capacity(out_len);
    lz4_decompress_append(src, &mut out, out_len).then_some(out)
}

/// Appends `add_len` LZ4-decompressed bytes to `out`, allowing match offsets
/// to reference earlier bytes already in `out` (dependent LZ4 blocks / `LZ4_decompress_safe_continue`).
pub(super) fn lz4_decompress_append(src: &[u8], out: &mut Vec<u8>, add_len: usize) -> bool {
    let target_len = match out.len().checked_add(add_len) {
        Some(t) if t <= 128 * 1024 * 1024 => t,
        _ => return false,
    };
    let mut i = 0usize;
    let n = src.len();
    while i < n && out.len() < target_len {
        let tok = src[i];
        i += 1;
        let mut lit = (tok >> 4) as usize;
        if lit == 15 {
            loop {
                let Some(&b) = src.get(i) else {
                    return false;
                };
                i += 1;
                let Some(nl) = lit.checked_add(b as usize) else {
                    return false;
                };
                lit = nl;
                if b != 255 {
                    break;
                }
            }
        }
        if lit > n.saturating_sub(i) || lit > target_len.saturating_sub(out.len()) {
            return false;
        }
        out.extend_from_slice(&src[i..i + lit]);
        i += lit;
        if out.len() >= target_len || i >= n {
            break;
        }
        if 2 > n.saturating_sub(i) {
            return false;
        }
        let off = (src[i] as usize) | ((src[i + 1] as usize) << 8);
        i += 2;
        if off == 0 || off > out.len() {
            return false;
        }
        let mut mlen = (tok & 0x0F) as usize + 4;
        if (tok & 0x0F) == 15 {
            loop {
                let Some(&b) = src.get(i) else {
                    return false;
                };
                i += 1;
                let Some(nm) = mlen.checked_add(b as usize) else {
                    return false;
                };
                mlen = nm;
                if b != 255 {
                    break;
                }
            }
        }
        if mlen > target_len.saturating_sub(out.len()) {
            return false;
        }
        let start = out.len() - off;
        for k in 0..mlen {
            let b = out[start + k];
            out.push(b);
        }
    }
    out.len() == target_len
}

/// Valve `CBlockCompressor` (LZSS) decompressor used by `.vsnap_c` `SNAP` and legacy `VKV\x03`.
pub fn valve_block_decompress(src: &[u8], out_len: usize) -> Option<Vec<u8>> {
    if out_len > 64 * 1024 * 1024 {
        return None;
    }
    let mut out = Vec::with_capacity(out_len);
    let mut i = 0usize;
    let n = src.len();
    let mut flags = 0u16;
    let mut fbits = 0u8;
    while out.len() < out_len && i < n {
        if fbits == 0 {
            if i + 2 > n {
                return None;
            }
            flags = u16::from_le_bytes([src[i], src[i + 1]]);
            i += 2;
            fbits = 16;
        }
        if (flags & 1) == 0 {
            out.push(*src.get(i)?);
            i += 1;
        } else {
            if i + 2 > n {
                return None;
            }
            let b0 = src[i];
            let b1 = src[i + 1];
            i += 2;
            let cnt = (b0 & 0x0F) as usize + 3;
            let off = ((b0 >> 4) as usize) | ((b1 as usize) << 4);
            if off + 1 > out.len() {
                return None;
            }
            let start = out.len() - off - 1;
            for k in 0..cnt {
                let b = out[start + k];
                out.push(b);
                if out.len() >= out_len {
                    break;
                }
            }
        }
        flags >>= 1;
        fbits -= 1;
    }
    (out.len() == out_len).then_some(out)
}

// ---------------------------------------------------------------- Binary KV3 parser (v0..v5)
