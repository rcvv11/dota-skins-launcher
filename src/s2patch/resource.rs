//! Source 2 compiled resource container (`*_c`) reader, editor, and serializer.
//!
//! Preserves exact block indices (critical because `CTRL` references `MDAT`,
//! `MBUF`/`MVTX`/`MIDX`, `ANIM`, `ASEQ`, `AGRP`, `MRPH` by 0-based index),
//! 16-byte block alignment, trailing streaming payloads (if any), and `RERL`
//! external resource reference hashes (MurmurHash64B, seed `0xEDABCDEF`).

use std::collections::HashSet;

use crate::s2res::{rd_u16, rd_u32, rd_u64, read_cstr};

/// MurmurHash64B seed used by Source 2 for `RERL` resource IDs.
const RERL_HASH_SEED: u32 = 0xEDAB_CDEF;

/// Parsed, mutable Source 2 compiled resource (`*.vmdl_c`, `*.vpcf_c`, `*.vmat_c`, ...).
#[derive(Clone, Debug)]
pub struct S2Resource {
    pub header_version: u16,
    pub resource_version: u16,
    /// Ordered `(4-byte tag, raw block payload)` entries. Indices are preserved across edits.
    pub blocks: Vec<([u8; 4], Vec<u8>)>,
    /// Optional raw payload after `file_size` / `data_start` (used by streaming resources like `.vtex_c`).
    pub trailing: Vec<u8>,
}

impl S2Resource {
    /// Parses a compiled Source 2 resource blob.
    pub fn parse(blob: &[u8]) -> Option<Self> {
        if blob.len() < 16 {
            return None;
        }
        let data_start = rd_u32(blob, 0)? as usize;
        let header_version = rd_u16(blob, 4)?;
        let resource_version = rd_u16(blob, 6)?;
        let block_table = 8usize.checked_add(rd_u32(blob, 8)? as usize)?;
        let block_count = rd_u32(blob, 12)? as usize;
        if block_count > 1024 {
            return None;
        }
        let mut blocks = Vec::with_capacity(block_count);
        for i in 0..block_count {
            let e = block_table.checked_add(i * 12)?;
            if e.checked_add(12)? > blob.len() {
                return None;
            }
            let tag = [blob[e], blob[e + 1], blob[e + 2], blob[e + 3]];
            let rel = rd_u32(blob, e + 4)? as usize;
            let size = rd_u32(blob, e + 8)? as usize;
            let start = (e + 4).checked_add(rel)?;
            let end = start.checked_add(size)?;
            if end > blob.len() {
                return None;
            }
            blocks.push((tag, blob[start..end].to_vec()));
        }
        let trailing = if data_start < blob.len() {
            blob[data_start..].to_vec()
        } else {
            Vec::new()
        };
        Some(Self {
            header_version,
            resource_version,
            blocks,
            trailing,
        })
    }

    pub fn block(&self, tag: &[u8; 4]) -> Option<&[u8]> {
        self.blocks
            .iter()
            .find(|(t, _)| t == tag)
            .map(|(_, b)| b.as_slice())
    }

    pub fn block_index(&self, tag: &[u8; 4]) -> Option<usize> {
        self.blocks.iter().position(|(t, _)| t == tag)
    }

    pub fn set_block(&mut self, tag: &[u8; 4], data: Vec<u8>) -> usize {
        if let Some(idx) = self.block_index(tag) {
            self.blocks[idx].1 = data;
            idx
        } else {
            self.push_block(*tag, data)
        }
    }

    pub fn set_block_at(&mut self, index: usize, data: Vec<u8>) -> bool {
        if let Some(slot) = self.blocks.get_mut(index) {
            slot.1 = data;
            true
        } else {
            false
        }
    }

    /// Appends a new block at the end so all existing 0-based indices stay untouched.
    pub fn push_block(&mut self, tag: [u8; 4], data: Vec<u8>) -> usize {
        let idx = self.blocks.len();
        self.blocks.push((tag, data));
        idx
    }

    /// Parses existing `RERL` entries in order as `(resource_id, path)`.
    pub fn parse_rerl(&self) -> Vec<(u64, String)> {
        let Some(rerl) = self.block(b"RERL") else {
            return Vec::new();
        };
        let (Some(off), Some(cnt)) = (rd_u32(rerl, 0), rd_u32(rerl, 4)) else {
            return Vec::new();
        };
        let base = off as usize;
        let mut out = Vec::with_capacity((cnt as usize).min(4096));
        for i in 0..(cnt as usize).min(4096) {
            let e = base + i * 16;
            let (Some(id), Some(no)) = (rd_u64(rerl, e), rd_u32(rerl, e + 8)) else {
                break;
            };
            let mut p = e + 8 + no as usize;
            if let Some(s) = read_cstr(rerl, &mut p) {
                out.push((id, s));
            }
        }
        out
    }

    /// Ensures every resource path in `paths` is present in the `RERL` block.
    /// Paths are normalized to lowercase `/` without trailing `_c`.
    pub fn ensure_rerl_paths<S: AsRef<str>>(&mut self, paths: &[S]) -> bool {
        if paths.is_empty() {
            return false;
        }
        let mut entries = self.parse_rerl();
        let mut seen: HashSet<String> = entries
            .iter()
            .map(|(_, p)| normalize_rerl_path(p))
            .collect();
        let mut added = false;
        for raw in paths {
            let norm = normalize_rerl_path(raw.as_ref());
            if norm.is_empty() || !seen.insert(norm.clone()) {
                continue;
            }
            let id = rerl_hash(&norm);
            entries.push((id, norm));
            added = true;
        }
        if !added {
            return false;
        }
        let encoded = encode_rerl(&entries);
        self.set_block(b"RERL", encoded);
        true
    }

    /// Serializes the resource back into a valid compiled Source 2 binary.
    pub fn serialize(&self) -> Vec<u8> {
        let block_count = self.blocks.len();
        let dir_start = 16usize;
        let dir_end = dir_start + block_count * 12;

        // Precompute aligned offsets for every block.
        let mut cursor = align16(dir_end);
        let mut offsets = Vec::with_capacity(block_count);
        for (i, (_, data)) in self.blocks.iter().enumerate() {
            offsets.push(cursor);
            cursor += data.len();
            if i + 1 < block_count {
                cursor = align16(cursor);
            }
        }
        let data_start = if self.trailing.is_empty() {
            cursor
        } else {
            align16(cursor)
        };
        let total_len = data_start + self.trailing.len();

        let mut out = Vec::with_capacity(total_len);
        // 16-byte Resource header
        out.extend_from_slice(&(data_start as u32).to_le_bytes());
        out.extend_from_slice(&self.header_version.to_le_bytes());
        out.extend_from_slice(&self.resource_version.to_le_bytes());
        out.extend_from_slice(&8u32.to_le_bytes()); // block_table offset relative to byte 8
        out.extend_from_slice(&(block_count as u32).to_le_bytes());

        // Block directory entries: [tag: 4][rel_offset_from_entry+4: u32][size: u32]
        for (i, (tag, data)) in self.blocks.iter().enumerate() {
            let entry_pos = dir_start + i * 12;
            let rel = offsets[i] - (entry_pos + 4);
            out.extend_from_slice(tag);
            out.extend_from_slice(&(rel as u32).to_le_bytes());
            out.extend_from_slice(&(data.len() as u32).to_le_bytes());
        }

        // Block payloads with 16-byte alignment between blocks
        for (i, (_, data)) in self.blocks.iter().enumerate() {
            let pad = offsets[i] - out.len();
            out.resize(out.len() + pad, 0);
            out.extend_from_slice(data);
        }

        if !self.trailing.is_empty() {
            let pad = data_start - out.len();
            out.resize(out.len() + pad, 0);
            out.extend_from_slice(&self.trailing);
        }

        out
    }
}

#[inline]
fn align16(v: usize) -> usize {
    (v + 15) & !15
}

pub fn normalize_rerl_path(path: &str) -> String {
    let lower = path.trim().replace('\\', "/").to_ascii_lowercase();
    let trimmed = lower.trim_start_matches('/');
    trimmed.strip_suffix("_c").unwrap_or(trimmed).to_string()
}

/// Computes the 64-bit Source 2 `RERL` resource ID (MurmurHash64B, seed `0xEDABCDEF`).
pub fn rerl_hash(path: &str) -> u64 {
    let data = path.as_bytes();
    const M: u32 = 0x5BD1_E995;
    const R: u32 = 24;

    let mut len = data.len();
    let mut h1: u32 = RERL_HASH_SEED ^ (len as u32);
    let mut h2: u32 = 0;
    let mut idx = 0usize;

    while len >= 8 {
        let mut k1 = u32::from_le_bytes([data[idx], data[idx + 1], data[idx + 2], data[idx + 3]]);
        k1 = k1.wrapping_mul(M);
        k1 ^= k1 >> R;
        k1 = k1.wrapping_mul(M);
        h1 = h1.wrapping_mul(M) ^ k1;

        let mut k2 =
            u32::from_le_bytes([data[idx + 4], data[idx + 5], data[idx + 6], data[idx + 7]]);
        k2 = k2.wrapping_mul(M);
        k2 ^= k2 >> R;
        k2 = k2.wrapping_mul(M);
        h2 = h2.wrapping_mul(M) ^ k2;

        idx += 8;
        len -= 8;
    }

    if len >= 4 {
        let mut k1 = u32::from_le_bytes([data[idx], data[idx + 1], data[idx + 2], data[idx + 3]]);
        k1 = k1.wrapping_mul(M);
        k1 ^= k1 >> R;
        k1 = k1.wrapping_mul(M);
        h1 = h1.wrapping_mul(M) ^ k1;
        idx += 4;
        len -= 4;
    }

    if len == 3 {
        h2 ^= (data[idx + 2] as u32) << 16;
    }
    if len >= 2 {
        h2 ^= (data[idx + 1] as u32) << 8;
    }
    if len >= 1 {
        h2 ^= data[idx] as u32;
        h2 = h2.wrapping_mul(M);
    }

    h1 ^= h2 >> 18;
    h1 = h1.wrapping_mul(M);
    h2 ^= h1 >> 22;
    h2 = h2.wrapping_mul(M);
    h1 ^= h2 >> 17;
    h1 = h1.wrapping_mul(M);
    h2 ^= h1 >> 19;
    h2 = h2.wrapping_mul(M);

    ((h1 as u64) << 32) | (h2 as u64)
}

fn encode_rerl(entries: &[(u64, String)]) -> Vec<u8> {
    let header_len = 8usize;
    let table_len = entries.len() * 16;
    let mut strings = Vec::new();
    let mut string_offsets = Vec::with_capacity(entries.len());
    for (_, path) in entries {
        string_offsets.push(strings.len());
        strings.extend_from_slice(path.as_bytes());
        strings.push(0);
    }

    let mut out = Vec::with_capacity(header_len + table_len + strings.len());
    out.extend_from_slice(&(header_len as u32).to_le_bytes());
    out.extend_from_slice(&(entries.len() as u32).to_le_bytes());

    let strings_start = header_len + table_len;
    for (i, (id, _)) in entries.iter().enumerate() {
        let entry_pos = header_len + i * 16;
        let name_field_pos = entry_pos + 8;
        let rel = (strings_start + string_offsets[i]) - name_field_pos;
        out.extend_from_slice(&id.to_le_bytes());
        out.extend_from_slice(&(rel as u32).to_le_bytes());
        out.extend_from_slice(&0u32.to_le_bytes());
    }
    out.extend_from_slice(&strings);
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::s2res::ResourceBlocks;

    #[test]
    fn rerl_hash_matches_valve_resource_id() {
        // Verified against Valve's `models/heroes/terrorblade/armor.vmdl_c` RERL block.
        assert_eq!(
            rerl_hash("materials/models/heroes/terrorblade/armor_color.vmat"),
            0xe1bf_fc3b_6e57_fb13
        );
    }

    #[test]
    fn resource_roundtrip_preserves_blocks_alignment_and_rerl() {
        let mut res = S2Resource {
            header_version: 12,
            resource_version: 1,
            blocks: vec![
                (*b"MDAT", b"mesh-data-0".to_vec()),
                (*b"DATA", b"model-data".to_vec()),
            ],
            trailing: Vec::new(),
        };
        assert!(res.ensure_rerl_paths(&[
            "materials/test/a.vmat_c",
            "particles/econ/items/axe/fx.vpcf",
        ]));
        // Duplicate add is a no-op.
        assert!(!res.ensure_rerl_paths(&["materials/test/a.vmat"]));

        let blob = res.serialize();
        let parsed = ResourceBlocks::parse(&blob).expect("ResourceBlocks must parse output");
        assert_eq!(parsed.get(b"MDAT"), Some(b"mesh-data-0".as_slice()));
        assert_eq!(parsed.get(b"DATA"), Some(b"model-data".as_slice()));
        let rerl = parsed.rerl_map();
        assert_eq!(
            rerl.get(&rerl_hash("materials/test/a.vmat"))
                .map(String::as_str),
            Some("materials/test/a.vmat")
        );
        assert_eq!(
            rerl.get(&rerl_hash("particles/econ/items/axe/fx.vpcf"))
                .map(String::as_str),
            Some("particles/econ/items/axe/fx.vpcf")
        );

        let reparsed = S2Resource::parse(&blob).unwrap();
        assert_eq!(reparsed.blocks.len(), 3);
        assert_eq!(reparsed.parse_rerl().len(), 2);
    }
}
