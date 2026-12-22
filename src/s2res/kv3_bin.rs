use super::*;

/// Splits concatenated uncompressed binary blobs using `block_count` `u32` lengths
/// stored in `tail` (skipping optional `0xFFEEDD00` trailer / padding), decompressing
/// LZ4 frames if `lz4_src` is provided.
pub(super) fn extract_kv3_blocks(
    tail: &[u8],
    block_count: usize,
    block_total_uncomp: usize,
    comp: u32,
    frame_size: usize,
    raw_after_main: &[u8],
    zstd_blocks_uncomp: Option<&[u8]>,
) -> Vec<Vec<u8>> {
    const MAX_BLOCKS: usize = 65_536;
    const MAX_BLOCK_BYTES: usize = 128 * 1024 * 1024;
    if block_count == 0
        || block_total_uncomp == 0
        || block_count > MAX_BLOCKS
        || block_total_uncomp > MAX_BLOCK_BYTES
    {
        return Vec::new();
    }
    // Locate the `block_count` u32 block lengths in `tail`: scan aligned/unaligned start
    // (there may be 0..3 padding bytes and/or a 4-byte 0xFFEEDD00 marker before them).
    let mut lengths = Vec::new();
    let mut len_end = 0usize;
    let mut found = false;
    let Some(lens_bytes) = block_count.checked_mul(4) else {
        return Vec::new();
    };
    for skip in 0..=8usize {
        let start = skip;
        if start.checked_add(lens_bytes).is_none_or(|e| e > tail.len()) {
            break;
        }
        let mut sum = 0usize;
        let mut ok = true;
        lengths.clear();
        lengths.reserve(block_count);
        for i in 0..block_count {
            let Some(raw) = rd_u32(tail, start + i * 4) else {
                ok = false;
                break;
            };
            let l = raw as usize;
            if l > block_total_uncomp {
                ok = false;
                break;
            }
            sum = sum.saturating_add(l);
            lengths.push(l);
        }
        if ok && sum == block_total_uncomp {
            len_end = start + block_count * 4;
            found = true;
            break;
        }
    }
    if !found {
        return Vec::new();
    }

    let uncomp_owned: Vec<u8>;
    let uncomp: &[u8] = if let Some(zb) = zstd_blocks_uncomp {
        zb
    } else if comp == 0 {
        match raw_after_main.get(..block_total_uncomp) {
            Some(s) => s,
            None => return Vec::new(),
        }
    } else if comp == 2 {
        // Standalone Zstd frame for trailing blocks (KV3 v5).
        let src = if raw_after_main.len() >= 4
            && raw_after_main[raw_after_main.len() - 4..] == [0x00, 0xDD, 0xEE, 0xFF]
        {
            &raw_after_main[..raw_after_main.len() - 4]
        } else {
            raw_after_main
        };
        match zstd_decompress(src, block_total_uncomp) {
            Some(v) => {
                uncomp_owned = v;
                &uncomp_owned
            }
            None => return Vec::new(),
        }
    } else if comp == 1 {
        // Dependent LZ4 chunks: each chunk's compressed size is a u16 in `tail` after
        // `lengths` (+ 4-byte 0xFFEEDD00 trailer). Each block is split into chunks of up
        // to `frame_size` (default 16384), decompressed with rolling dictionary continuity.
        let fsz = if frame_size == 0 { 16384 } else { frame_size };
        let src = if raw_after_main.len() >= 4
            && raw_after_main[raw_after_main.len() - 4..] == [0x00, 0xDD, 0xEE, 0xFF]
        {
            &raw_after_main[..raw_after_main.len() - 4]
        } else {
            raw_after_main
        };
        // Count chunks before allocating `wants` so tiny untrusted `frame_size` values
        // cannot trigger multi-gigabyte allocations before the u16 chunk table is checked.
        let max_chunks = tail.len().saturating_sub(len_end) / 2;
        let per_block_count = lengths
            .iter()
            .try_fold(0usize, |acc, &bl| acc.checked_add(bl.div_ceil(fsz)))
            .filter(|&n| n <= max_chunks);
        let flat_count = Some(block_total_uncomp.div_ceil(fsz)).filter(|&n| n <= max_chunks);

        let mut chosen: Option<(Vec<usize>, Vec<usize>)> = None;
        'find_chunks: for (is_per_block, count_opt) in
            [(true, per_block_count), (false, flat_count)]
        {
            let Some(n) = count_opt else { continue };
            let Some(chunk_table_bytes) = n.checked_mul(2) else {
                continue;
            };
            for extra in [4usize, 0usize] {
                let foff = len_end + extra;
                if foff
                    .checked_add(chunk_table_bytes)
                    .is_some_and(|e| e <= tail.len())
                {
                    let mut sum = 0usize;
                    let mut csizes = Vec::with_capacity(n.min(4096));
                    for i in 0..n {
                        let s = rd_u16(tail, foff + i * 2).unwrap_or(0) as usize;
                        sum = sum.saturating_add(s);
                        csizes.push(s);
                    }
                    if sum == src.len() {
                        let mut wants = Vec::with_capacity(n);
                        if is_per_block {
                            for &bl in &lengths {
                                let mut rem = bl;
                                while rem > 0 {
                                    let take = rem.min(fsz);
                                    wants.push(take);
                                    rem -= take;
                                }
                            }
                        } else {
                            let mut rem = block_total_uncomp;
                            while rem > 0 {
                                let take = rem.min(fsz);
                                wants.push(take);
                                rem -= take;
                            }
                        }
                        chosen = Some((wants, csizes));
                        break 'find_chunks;
                    }
                }
            }
        }

        if let Some((wants, csizes)) = chosen {
            let mut out = Vec::with_capacity(block_total_uncomp.min(4 * 1024 * 1024));
            let mut pos = 0usize;
            for (want, csz) in wants.into_iter().zip(csizes) {
                let Some(end) = pos.checked_add(csz) else {
                    return Vec::new();
                };
                let Some(chunk) = src.get(pos..end) else {
                    return Vec::new();
                };
                pos = end;
                if !lz4_decompress_append(chunk, &mut out, want) {
                    return Vec::new();
                }
            }
            uncomp_owned = out;
            &uncomp_owned
        } else {
            return Vec::new();
        }
    } else {
        return Vec::new();
    };

    let mut out = Vec::with_capacity(block_count.min(4096));
    let mut off = 0usize;
    for l in lengths {
        if let Some(end) = off.checked_add(l) {
            if let Some(s) = uncomp.get(off..end) {
                out.push(s.to_vec());
            } else {
                out.push(Vec::new());
            }
            off = end;
        } else {
            out.push(Vec::new());
        }
    }
    out
}

pub(super) fn parse_kv3_v1_to_4(blob: &[u8], version: u8) -> Option<Kv3> {
    let (
        hdr_len,
        comp,
        frame_size,
        count_bytes,
        count_shorts,
        count_ints,
        count_doubles,
        uncomp_size,
        comp_size,
        block_count,
        block_total_uncomp,
    ) = if version == 1 {
        if blob.len() < 40 {
            return None;
        }
        let comp = rd_u32(blob, 20)?;
        let cb = rd_u32(blob, 24)? as usize;
        let ci = rd_u32(blob, 28)? as usize;
        let cd = rd_u32(blob, 32)? as usize;
        let usz = rd_u32(blob, 36)? as usize;
        (
            40usize,
            comp,
            0usize,
            cb,
            0usize,
            ci,
            cd,
            usz,
            blob.len() - 40,
            0usize,
            0usize,
        )
    } else {
        let hlen = if version >= 4 { 72usize } else { 64usize };
        if blob.len() < hlen {
            return None;
        }
        let comp = rd_u32(blob, 20)?;
        let fsz = rd_u16(blob, 26)? as usize;
        let cb = rd_u32(blob, 28)? as usize;
        let ci = rd_u32(blob, 32)? as usize;
        let cd = rd_u32(blob, 36)? as usize;
        let usz = rd_u32(blob, 48)? as usize;
        let csz = rd_u32(blob, 52)? as usize;
        let bc = rd_u32(blob, 56)? as usize;
        let bt = rd_u32(blob, 60)? as usize;
        let cs = if version >= 4 {
            rd_u32(blob, 64)? as usize
        } else {
            0
        };
        (hlen, comp, fsz, cb, cs, ci, cd, usz, csz, bc, bt)
    };

    let raw_end = hdr_len.checked_add(comp_size)?.min(blob.len());
    let raw_slice = blob.get(hdr_len..raw_end)?;
    let (dec_all, zstd_has_blocks): (Vec<u8>, bool) = match comp {
        0 => (
            blob.get(hdr_len..hdr_len.checked_add(uncomp_size)?)?
                .to_vec(),
            false,
        ),
        1 => (lz4_decompress(raw_slice, uncomp_size)?, false),
        2 => (
            zstd_decompress(raw_slice, uncomp_size.checked_add(block_total_uncomp)?)?,
            true,
        ),
        _ => return None,
    };
    let dec = dec_all.get(..uncomp_size)?;

    let mut off = 0usize;
    let bytes_end = off.checked_add(count_bytes)?;
    let bytes = dec.get(off..bytes_end)?;
    off = bytes_end;

    let shorts = if version >= 4 {
        off = align_up(off, 2)?;
        let len = count_shorts.checked_mul(2)?;
        let end = off.checked_add(len)?;
        let s = dec.get(off..end)?;
        off = end;
        s
    } else {
        &dec[0..0]
    };

    off = align_up(off, 4)?;
    let ints_end = off.checked_add(count_ints.checked_mul(4)?)?;
    let ints = dec.get(off..ints_end)?;
    off = ints_end;

    off = align_up(off, 8)?;
    let doubles_end = off.checked_add(count_doubles.checked_mul(8)?)?;
    let doubles = dec.get(off..doubles_end)?;
    off = doubles_end;

    let mut main = LaneReader {
        bytes,
        b_pos: 0,
        shorts,
        s_pos: 0,
        ints,
        i_pos: 0,
        doubles,
        d_pos: 0,
    };

    let string_count = main.i32()?;
    if string_count < 0 {
        return None;
    }
    let string_count = string_count as usize;
    if string_count > MAX_KV3_ARRAY_LEN || string_count > dec.len().saturating_sub(off) {
        return None;
    }
    let mut strings = Vec::with_capacity(string_count.min(65536));
    for _ in 0..string_count {
        strings.push(read_cstr(dec, &mut off)?);
    }

    let types = dec.get(off..)?;
    let mut reader = Kv3Reader {
        version,
        main,
        aux: None,
        obj_lens: &[],
        obj_pos: 0,
        types,
        t_pos: 0,
        strings,
        blocks: Vec::new(),
        block_idx: 0,
        nodes_left: MAX_KV3_NODES,
    };
    let mut root = reader.read_value(0)?;

    if version >= 2 && block_count > 0 && block_total_uncomp > 0 {
        let tail = off
            .checked_add(reader.t_pos)
            .and_then(|s| dec.get(s..))
            .unwrap_or(&[]);
        let raw_after = if comp == 0 {
            hdr_len
                .checked_add(uncomp_size)
                .and_then(|s| blob.get(s..))
                .unwrap_or(&[])
        } else {
            blob.get(raw_end..).unwrap_or(&[])
        };
        let zstd_blk = zstd_has_blocks
            .then(|| {
                // In v2–v4 Zstd, blocks start right after `uncomp_size` (or after a 4-byte 0xFFEEDD00 marker).
                let marker_end = uncomp_size.checked_add(4)?;
                if let Some(after_marker) = marker_end.checked_add(block_total_uncomp) {
                    if dec_all.len() >= after_marker
                        && dec_all.get(uncomp_size..marker_end) == Some(&[0x00, 0xDD, 0xEE, 0xFF])
                    {
                        return dec_all.get(marker_end..after_marker);
                    }
                }
                dec_all.get(uncomp_size..uncomp_size.checked_add(block_total_uncomp)?)
            })
            .flatten();
        let mut blobs = extract_kv3_blocks(
            tail,
            block_count,
            block_total_uncomp,
            comp,
            frame_size,
            raw_after,
            zstd_blk,
        );
        if !blobs.is_empty() {
            fill_kv3_blobs(&mut root, &mut blobs, &mut 0);
        }
    }

    Some(root)
}

pub(super) fn parse_kv3_v5(blob: &[u8]) -> Option<Kv3> {
    if blob.len() < 120 {
        return None;
    }
    let comp = rd_u32(blob, 20)?;
    let frame_size = rd_u16(blob, 26)? as usize;
    let count_bytes0 = rd_u32(blob, 28)? as usize;
    let count_ints0 = rd_u32(blob, 32)? as usize;
    let count_doubles0 = rd_u32(blob, 36)? as usize;
    let types_len = rd_u32(blob, 40)? as usize;
    let block_count = rd_u32(blob, 56)? as usize;
    let block_total_uncomp = rd_u32(blob, 60)? as usize;
    let count_shorts0 = rd_u32(blob, 64)? as usize;

    let uncomp0 = rd_u32(blob, 72)? as usize;
    let comp0 = rd_u32(blob, 76)? as usize;
    let uncomp1 = rd_u32(blob, 80)? as usize;
    let comp1 = rd_u32(blob, 84)? as usize;

    let count_bytes1 = rd_u32(blob, 88)? as usize;
    let count_shorts1 = rd_u32(blob, 92)? as usize;
    let count_ints1 = rd_u32(blob, 96)? as usize;
    let count_doubles1 = rd_u32(blob, 100)? as usize;
    let num_objects = rd_u32(blob, 108)? as usize;

    let (dec0, dec1, after_main_off) = match comp {
        0 => {
            let end0 = 120usize.checked_add(uncomp0)?;
            let end1 = end0.checked_add(uncomp1)?;
            let s0 = blob.get(120..end0)?.to_vec();
            let s1 = blob.get(end0..end1)?.to_vec();
            (s0, s1, end1)
        }
        1 => {
            let end0 = 120usize.checked_add(comp0)?;
            let end1 = end0.checked_add(comp1)?;
            let c0 = blob.get(120..end0)?;
            let c1 = blob.get(end0..end1)?;
            (
                lz4_decompress(c0, uncomp0)?,
                lz4_decompress(c1, uncomp1)?,
                end1,
            )
        }
        2 => {
            let end0 = 120usize.checked_add(comp0)?;
            let end1 = end0.checked_add(comp1)?;
            let c0 = blob.get(120..end0)?;
            let c1 = blob.get(end0..end1)?;
            (
                zstd_decompress(c0, uncomp0)?,
                zstd_decompress(c1, uncomp1)?,
                end1,
            )
        }
        _ => return None,
    };

    // Unpack Buffer 0 (auxiliary: strings + bytes0, shorts0, ints0, doubles0).
    let mut off0 = 0usize;
    let bytes0_end = off0.checked_add(count_bytes0)?;
    let raw_bytes0 = dec0.get(off0..bytes0_end)?;
    off0 = bytes0_end;
    let shorts0 = if count_shorts0 > 0 {
        off0 = align_up(off0, 2)?;
        let end = off0.checked_add(count_shorts0.checked_mul(2)?)?;
        let s = dec0.get(off0..end)?;
        off0 = end;
        s
    } else {
        &dec0[0..0]
    };
    let ints0 = if count_ints0 > 0 {
        off0 = align_up(off0, 4)?;
        let end = off0.checked_add(count_ints0.checked_mul(4)?)?;
        let s = dec0.get(off0..end)?;
        off0 = end;
        s
    } else {
        &dec0[0..0]
    };
    let doubles0 = if count_doubles0 > 0 {
        off0 = align_up(off0, 8)?;
        let end = off0.checked_add(count_doubles0.checked_mul(8)?)?;
        dec0.get(off0..end)?
    } else {
        &dec0[0..0]
    };

    let mut aux = LaneReader {
        bytes: raw_bytes0,
        b_pos: 0,
        shorts: shorts0,
        s_pos: 0,
        ints: ints0,
        i_pos: 0,
        doubles: doubles0,
        d_pos: 0,
    };
    let string_count = aux.i32()?;
    if string_count < 0 {
        return None;
    }
    let string_count = string_count as usize;
    if string_count > MAX_KV3_ARRAY_LEN || string_count > raw_bytes0.len() {
        return None;
    }
    let mut strings = Vec::with_capacity(string_count.min(65536));
    let mut str_pos = 0usize;
    for _ in 0..string_count {
        strings.push(read_cstr(raw_bytes0, &mut str_pos)?);
    }
    aux.b_pos = str_pos;

    // Unpack Buffer 1 (main: obj_lens, bytes1, shorts1, ints1, doubles1, types, block_lengths).
    let mut off1 = 0usize;
    let obj_end = off1.checked_add(num_objects.checked_mul(4)?)?;
    let obj_lens = dec1.get(off1..obj_end)?;
    off1 = obj_end;
    let bytes1_end = off1.checked_add(count_bytes1)?;
    let bytes1 = dec1.get(off1..bytes1_end)?;
    off1 = bytes1_end;
    let shorts1 = if count_shorts1 > 0 {
        off1 = align_up(off1, 2)?;
        let end = off1.checked_add(count_shorts1.checked_mul(2)?)?;
        let s = dec1.get(off1..end)?;
        off1 = end;
        s
    } else {
        &dec1[0..0]
    };
    let ints1 = if count_ints1 > 0 {
        off1 = align_up(off1, 4)?;
        let end = off1.checked_add(count_ints1.checked_mul(4)?)?;
        let s = dec1.get(off1..end)?;
        off1 = end;
        s
    } else {
        &dec1[0..0]
    };
    let doubles1 = if count_doubles1 > 0 {
        off1 = align_up(off1, 8)?;
        let end = off1.checked_add(count_doubles1.checked_mul(8)?)?;
        let s = dec1.get(off1..end)?;
        off1 = end;
        s
    } else {
        &dec1[0..0]
    };
    let types_end = off1.checked_add(types_len.min(dec1.len().saturating_sub(off1)))?;
    let types = dec1.get(off1..types_end)?;

    let main = LaneReader {
        bytes: bytes1,
        b_pos: 0,
        shorts: shorts1,
        s_pos: 0,
        ints: ints1,
        i_pos: 0,
        doubles: doubles1,
        d_pos: 0,
    };

    let mut reader = Kv3Reader {
        version: 5,
        main,
        aux: Some(aux),
        obj_lens,
        obj_pos: 0,
        types,
        t_pos: 0,
        strings,
        blocks: Vec::new(),
        block_idx: 0,
        nodes_left: MAX_KV3_NODES,
    };
    let mut root = reader.read_value(0)?;

    if block_count > 0 && block_total_uncomp > 0 {
        let tail = off1
            .checked_add(reader.t_pos)
            .and_then(|s| dec1.get(s..))
            .unwrap_or(&[]);
        let raw_after = blob.get(after_main_off..).unwrap_or(&[]);
        let mut blobs = extract_kv3_blocks(
            tail,
            block_count,
            block_total_uncomp,
            comp,
            frame_size,
            raw_after,
            None,
        );
        if !blobs.is_empty() {
            fill_kv3_blobs(&mut root, &mut blobs, &mut 0);
        }
    }

    Some(root)
}

// ---------------------------------------------------------------- Native .vsnap_c decoder
