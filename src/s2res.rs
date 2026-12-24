//! Native read-only Source 2 compiled resource reader (`.vpcf_c`, `.vmdl_c`,
//! `.vsnap_c`, `.vtex_c`) directly over Dota 2's `pak01_dir.vpk`.
//!
//! Replaces `Source2Viewer-CLI` for particle systems, snapshots, model
//! attachments, and sprite textures (including `SHEET` sequences) — zero
//! external processes, zero temporary PNG/text caches on disk, and instant
//! in-memory loading.

use std::collections::HashMap;
use std::fs::File;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, OnceLock};

use crate::kv3::Kv3;
use crate::vpk::{self, VpkEntry};
const MAX_ZSTD_OUT: usize = 128 * 1024 * 1024;
const MAX_KV3_ARRAY_LEN: usize = 4 * 1024 * 1024;

/// Reads parsed KV3 metadata blocks (`DATA`/`MDAT`/`ASEQ`) directly from `pak` in memory.
pub fn metadata_kv3<S: AsRef<str>>(
    pak: &Path,
    files: &[S],
    tag: &[u8; 4],
) -> Result<HashMap<String, Kv3>, String> {
    with_cached_pak(pak, |index| {
        let mut out = HashMap::new();
        for file in files {
            let key = norm_res(file.as_ref());
            let Some(blob) = index.read(&format!("{key}_c")) else {
                continue;
            };
            let Some(blocks) = ResourceBlocks::parse(&blob) else {
                continue;
            };
            let block = if tag == b"DATA" && key.ends_with(".vmdl") {
                blocks.get(tag).or_else(|| blocks.get(b"MDAT"))
            } else {
                blocks.get(tag)
            };
            let Some(mut value) = block.and_then(parse_kv3_block) else {
                continue;
            };
            if key.ends_with(".vsnap") {
                if let Some(snapshot) = parse_vsnap_native(&blob) {
                    let bones = Kv3::Arr(snapshot.bone_names.into_iter().map(Kv3::Str).collect());
                    match &mut value {
                        Kv3::Obj(entries) => entries.push(("string_list".to_string(), bones)),
                        _ => value = Kv3::Obj(vec![("string_list".to_string(), bones)]),
                    }
                }
            }
            out.insert(key, value);
        }
        out
    })
    .ok_or_else(|| format!("could not open {}", pak.display()))
}

// Binary KV3 magic values (u32 LE).
const KV3_MAGIC_V0: u32 = 0x0356_4B56; // "VKV\x03"
const KV3_MAGIC_V1: u32 = 0x4B56_3301; // "\x013VK"
const KV3_MAGIC_V2: u32 = 0x4B56_3302; // "\x023VK"
const KV3_MAGIC_V3: u32 = 0x4B56_3303; // "\x033VK"
const KV3_MAGIC_V4: u32 = 0x4B56_3304; // "\x043VK"
const KV3_MAGIC_V5: u32 = 0x4B56_3305; // "\x053VK"

// Legacy VKV3 encoding GUIDs.
const VKV3_ENC_BLOCK: [u8; 16] = [
    0x46, 0x1A, 0x79, 0x95, 0xBC, 0x95, 0x6C, 0x4F, 0xA7, 0x0B, 0x05, 0xBC, 0xA1, 0xB7, 0xDF, 0xD2,
];
const VKV3_ENC_LZ4: [u8; 16] = [
    0x8A, 0x34, 0x47, 0x68, 0xA1, 0x63, 0x5C, 0x4F, 0xA1, 0x97, 0x53, 0x80, 0x6F, 0xD9, 0xB1, 0x19,
];

// VTEX_FORMAT_* values used in Dota 2 particle textures.
const FMT_DXT1: u8 = 1;
const FMT_DXT5: u8 = 2;
const FMT_RGBA8888: u8 = 4;
const FMT_JPEG_RGBA8888: u8 = 15;
const FMT_PNG_RGBA8888: u8 = 16;
const FMT_JPEG_DXT5: u8 = 17;
const FMT_PNG_DXT5: u8 = 18;
const FMT_BGRA8888: u8 = 28;

// ---------------------------------------------------------------- VPK random-access index

/// Shared process-wide cached `PakIndex` so both 3D model loading (`preview.rs`)
/// and particle loading (`preview_fx.rs`) reuse a single VPK directory index.
pub fn with_cached_pak<R>(pak_path: &Path, f: impl FnOnce(&mut PakIndex) -> R) -> Option<R> {
    type FileVersion = (u64, Option<std::time::SystemTime>);
    type PakVersion = (FileVersion, Option<FileVersion>);
    static CACHE: OnceLock<Mutex<Option<(PathBuf, PakVersion, PakIndex)>>> = OnceLock::new();
    let metadata = std::fs::metadata(pak_path).ok()?;
    let core_version = core_pak_path(pak_path)
        .and_then(|p| std::fs::metadata(p).ok())
        .map(|m| (m.len(), m.modified().ok()));
    let version = ((metadata.len(), metadata.modified().ok()), core_version);
    let lock = CACHE.get_or_init(|| Mutex::new(None));
    let mut guard = lock.lock().ok()?;
    let needs_open = guard
        .as_ref()
        .is_none_or(|(p, v, _)| p != pak_path || *v != version);
    if needs_open {
        let idx = PakIndex::open(pak_path).ok()?;
        *guard = Some((pak_path.to_path_buf(), version, idx));
    }
    let (_, _, idx) = guard.as_mut()?;
    Some(f(idx))
}

fn core_pak_path(pak_path: &Path) -> Option<PathBuf> {
    let directory = pak_path.parent()?;
    if !directory.file_name()?.eq_ignore_ascii_case("dota") {
        return None;
    }
    Some(directory.parent()?.join("core").join(pak_path.file_name()?))
}
/// Fast indexed reader for `pak01_dir.vpk` (parses the directory tree once and
/// reads requested files on demand with cached archive handles).
pub struct PakIndex {
    dir_path: PathBuf,
    stem: String,
    data_offset: u64,
    entries: HashMap<String, VpkEntry>,
    handles: HashMap<u16, File>,
    core: Option<Box<PakIndex>>,
    core_checked: bool,
}

impl PakIndex {
    pub fn open(dir_path: &Path) -> Result<Self, String> {
        let (file, hdr, tree) = vpk::open_vpk_tree(dir_path)?;
        let data_offset = (hdr.header_size + hdr.tree_size) as u64;

        let stem = dir_path
            .file_name()
            .and_then(|n| n.to_str())
            .and_then(|n| n.strip_suffix("_dir.vpk"))
            .unwrap_or("pak01")
            .to_string();

        let mut entries = HashMap::with_capacity(65536);
        vpk::walk_vpk_tree(&tree, |e| {
            // Only index resource types we read for 3D preview & FX (saves RAM & parse time).
            if matches!(
                e.ext,
                "vpcf_c" | "vsnap_c" | "vmdl_c" | "vmat_c" | "vtex_c" | "txt"
            ) {
                let full = if e.dir == " " {
                    format!("{}.{}", e.name, e.ext)
                } else {
                    format!("{}/{}.{}", e.dir, e.name, e.ext)
                }
                .to_ascii_lowercase();
                entries.insert(
                    full,
                    VpkEntry {
                        archive: e.archive,
                        offset: e.offset,
                        length: e.length,
                        preload: e.preload.to_vec(),
                    },
                );
            }
            Ok(())
        })?;

        let mut handles = HashMap::new();
        handles.insert(vpk::DIR_ARCHIVE, file);
        Ok(Self {
            dir_path: dir_path.to_path_buf(),
            stem,
            data_offset,
            entries,
            handles,
            core: None,
            core_checked: false,
        })
    }

    /// Reads a resource with Dota's base search order: dota, then core. The core
    /// index is opened lazily once; it never falls back to dota or to itself.
    pub fn read(&mut self, in_pak: &str) -> Option<Vec<u8>> {
        let key = in_pak
            .trim()
            .trim_start_matches('/')
            .replace('\\', "/")
            .to_ascii_lowercase();
        if !self.entries.contains_key(&key) {
            if !self.core_checked {
                self.core_checked = true;
                self.core = core_pak_path(&self.dir_path)
                    .and_then(|path| Self::open(&path).ok())
                    .map(Box::new);
            }
            return self.core.as_mut()?.read(&key);
        }
        let entry = self.entries.get(&key)?.clone();
        vpk::read_vpk_entry(
            &self.dir_path,
            &self.stem,
            self.data_offset,
            &mut self.handles,
            &entry,
        )
    }
}

// ---------------------------------------------------------------- Valve Resource blocks

pub struct ResourceBlocks<'a> {
    pub data_start: usize,
    pub blocks: Vec<([u8; 4], &'a [u8])>,
}

impl<'a> ResourceBlocks<'a> {
    pub fn parse(blob: &'a [u8]) -> Option<Self> {
        if blob.len() < 16 {
            return None;
        }
        let data_start = rd_u32(blob, 0)? as usize;
        let block_table = 8usize.checked_add(rd_u32(blob, 8)? as usize)?;
        let block_count = (rd_u32(blob, 12)? as usize).min(64);
        let mut blocks = Vec::with_capacity(block_count);
        for i in 0..block_count {
            let e = block_table.checked_add(i * 12)?;
            if e + 12 > blob.len() {
                break;
            }
            let tag = [blob[e], blob[e + 1], blob[e + 2], blob[e + 3]];
            let rel = rd_u32(blob, e + 4)? as usize;
            let size = rd_u32(blob, e + 8)? as usize;
            let start = (e + 4).checked_add(rel)?;
            let end = start.checked_add(size)?;
            if end <= blob.len() {
                blocks.push((tag, &blob[start..end]));
            }
        }
        Some(Self { data_start, blocks })
    }

    pub fn get(&self, tag: &[u8; 4]) -> Option<&'a [u8]> {
        self.blocks.iter().find(|(t, _)| t == tag).map(|(_, b)| *b)
    }

    /// Parses the `RERL` block (Resource External Reference List) into `id -> lowercased path`.
    pub fn rerl_map(&self) -> HashMap<u64, String> {
        let mut out = HashMap::new();
        let Some(rerl) = self.get(b"RERL") else {
            return out;
        };
        let (Some(off), Some(cnt)) = (rd_u32(rerl, 0), rd_u32(rerl, 4)) else {
            return out;
        };
        let base = off as usize;
        for i in 0..(cnt as usize).min(4096) {
            let e = base + i * 16;
            let (Some(id), Some(no)) = (rd_u64(rerl, e), rd_u32(rerl, e + 8)) else {
                break;
            };
            let mut p = e + 8 + no as usize;
            if let Some(s) = read_cstr(rerl, &mut p) {
                out.insert(
                    id,
                    s.trim()
                        .trim_start_matches('/')
                        .replace('\\', "/")
                        .to_ascii_lowercase(),
                );
            }
        }
        out
    }
}

mod compress;
use compress::*;
pub use compress::{lz4_decompress, valve_block_decompress, zstd_decompress};
mod kv3_v0;
pub use kv3_v0::parse_kv3_block;
#[cfg(test)]
use kv3_v0::read_v0_value;
mod kv3_reader;
use kv3_reader::*;
mod kv3_bin;
pub(crate) use kv3_bin::extract_kv3_blocks as extract_kv3_blocks_pub;
use kv3_bin::*;
mod snapshot;
pub use snapshot::parse_vsnap_native;
mod vtex;
#[cfg(test)]
use vtex::SpriteFrame;
pub use vtex::{
    decode_vtex_cubemap, decode_vtex_fx_native, decode_vtex_rgba, NativeCubemap, SpriteSample,
    SpriteSheet,
};

/// Normalizes a Source 2 resource path to lowercase forward slashes without `_c`.
pub(crate) fn norm_res(path: &str) -> String {
    let lower = path.trim().replace('\\', "/").to_ascii_lowercase();
    lower
        .trim_start_matches('/')
        .trim_end_matches("_c")
        .to_string()
}

#[inline]
fn align_up(v: usize, a: usize) -> Option<usize> {
    Some(v.checked_add(a - 1)? & !(a - 1))
}

#[inline]
pub(crate) fn rd_u16(b: &[u8], p: usize) -> Option<u16> {
    let s = b.get(p..p.checked_add(2)?)?;
    Some(u16::from_le_bytes([s[0], s[1]]))
}

#[inline]
fn rd_i16(b: &[u8], p: usize) -> Option<i16> {
    let s = b.get(p..p.checked_add(2)?)?;
    Some(i16::from_le_bytes([s[0], s[1]]))
}

#[inline]
pub(crate) fn rd_u32(b: &[u8], p: usize) -> Option<u32> {
    let s = b.get(p..p.checked_add(4)?)?;
    Some(u32::from_le_bytes([s[0], s[1], s[2], s[3]]))
}

#[inline]
pub(crate) fn rd_i32(b: &[u8], p: usize) -> Option<i32> {
    let s = b.get(p..p.checked_add(4)?)?;
    Some(i32::from_le_bytes([s[0], s[1], s[2], s[3]]))
}

#[inline]
pub(crate) fn rd_f32(b: &[u8], p: usize) -> Option<f32> {
    let s = b.get(p..p.checked_add(4)?)?;
    Some(f32::from_le_bytes([s[0], s[1], s[2], s[3]]))
}

#[inline]
pub(crate) fn rd_u64(b: &[u8], p: usize) -> Option<u64> {
    let s = b.get(p..p.checked_add(8)?)?;
    Some(u64::from_le_bytes([
        s[0], s[1], s[2], s[3], s[4], s[5], s[6], s[7],
    ]))
}

#[inline]
fn rd_i64(b: &[u8], p: usize) -> Option<i64> {
    let s = b.get(p..p.checked_add(8)?)?;
    Some(i64::from_le_bytes([
        s[0], s[1], s[2], s[3], s[4], s[5], s[6], s[7],
    ]))
}

#[inline]
fn rd_f64(b: &[u8], p: usize) -> Option<f64> {
    let s = b.get(p..p.checked_add(8)?)?;
    Some(f64::from_le_bytes([
        s[0], s[1], s[2], s[3], s[4], s[5], s[6], s[7],
    ]))
}

pub(crate) fn read_cstr(buf: &[u8], pos: &mut usize) -> Option<String> {
    let rest = buf.get(*pos..)?;
    let len = rest.iter().position(|&b| b == 0)?;
    let s = String::from_utf8_lossy(&rest[..len]).into_owned();
    *pos += len + 1;
    Some(s)
}

pub(crate) fn read_cstr_at(buf: &[u8], mut pos: usize) -> Option<String> {
    read_cstr(buf, &mut pos)
}

pub(crate) fn find_bytes(hay: &[u8], needle: &[u8]) -> Option<usize> {
    if needle.is_empty() {
        return Some(0);
    }
    hay.windows(needle.len()).position(|w| w == needle)
}

#[cfg(test)]
mod tests {
    use super::{lz4_decompress, zstd_decompress};
    use crate::kv3::Kv3;

    #[test]
    fn lz4_rejects_oversized_and_truncated_inputs() {
        assert!(lz4_decompress(&[0xF0, 0xFF, 0xFF], 256 * 1024 * 1024).is_none());
        // Literal length larger than input or target buffer must fail cleanly, never panic.
        assert!(lz4_decompress(&[0xF0, 0xFF, 0x10, b'a', b'b'], 4).is_none());
        // Valid simple literal block ("hello").
        assert_eq!(
            lz4_decompress(&[0x50, b'h', b'e', b'l', b'l', b'o'], 5),
            Some(b"hello".to_vec())
        );
        // Match length overflowing target_len must be rejected (token 0x15 -> 1 literal 'a', match len 5+4=9 > remaining 2).
        assert!(lz4_decompress(&[0x15, b'a', 0x01, 0x00], 3).is_none());
    }

    #[test]
    fn zstd_rejects_oversized_and_accepts_empty_frame() {
        // Rejects declared output above MAX_ZSTD_OUT.
        assert!(zstd_decompress(&[], 256 * 1024 * 1024).is_none());
        // Valid empty Zstd frame (magic + FHD single-segment 0 + raw empty final block).
        let empty_frame = [0x28, 0xB5, 0x2F, 0xFD, 0x20, 0x00, 0x01, 0x00, 0x00];
        assert_eq!(zstd_decompress(&empty_frame, 0), Some(Vec::new()));
    }

    #[test]
    fn kv3_preserves_64bit_masks() {
        let mask: u64 = (1u64 << 63) | (1u64 << 37) | 1u64;
        assert_eq!(Kv3::UInt(mask).as_u64(), Some(mask));
        assert_eq!(Kv3::Int(0x1_0000_0001i64).as_u64(), Some(0x1_0000_0001u64));
    }

    #[test]
    fn kv3_typed_array_respects_node_budget() {
        // ty=24 (byte-length typed array) of len=200 of zero-byte ty=13 (true), with budget 50 -> None.
        let mut reader = super::Kv3Reader {
            version: 5,
            main: super::LaneReader {
                bytes: &[200],
                b_pos: 0,
                shorts: &[],
                s_pos: 0,
                ints: &[],
                i_pos: 0,
                doubles: &[],
                d_pos: 0,
            },
            aux: None,
            obj_lens: &[],
            obj_pos: 0,
            types: &[24, 13],
            t_pos: 0,
            strings: Vec::new(),
            blocks: Vec::new(),
            block_idx: 0,
            nodes_left: 50,
        };
        assert!(reader.read_value(0).is_none());
    }

    #[test]
    fn kv3_v0_respects_node_budget() {
        // ty=10 (typed array), len=100, et=1 (Null) with budget 50 -> None.
        let mut buf = vec![10u8];
        buf.extend_from_slice(&100u32.to_le_bytes());
        buf.push(1u8);
        let mut pos = 0;
        let mut budget = 50;
        assert!(super::read_v0_value(&buf, &mut pos, &[], 0, &mut budget).is_none());
    }

    #[test]
    fn sprite_sheet_precomputes_total_duration() {
        let sheet = super::SpriteSheet::new(
            vec![
                super::SpriteFrame {
                    uv: [0.0, 0.0, 0.5, 1.0],
                    duration: 0.25,
                },
                super::SpriteFrame {
                    uv: [0.5, 0.0, 1.0, 1.0],
                    duration: 0.75,
                },
            ],
            true,
        );
        assert!((sheet.total_duration - 1.0).abs() < 1e-6);
        let s = sheet.sample(0.5, true);
        assert_eq!(s.uv, [0.5, 0.0, 1.0, 1.0]);
    }

    #[test]
    fn sprite_sheet_handles_nan_and_inf() {
        let overflow = super::SpriteSheet::new(
            vec![
                super::SpriteFrame {
                    uv: [0.0, 0.0, 0.5, 1.0],
                    duration: f32::MAX,
                },
                super::SpriteFrame {
                    uv: [0.5, 0.0, 1.0, 1.0],
                    duration: f32::MAX,
                },
            ],
            false,
        );
        assert_eq!(overflow.total_duration, 0.0);
        let s1 = overflow.sample(0.5, true);
        assert_eq!(s1.uv, [0.0, 0.0, 0.5, 1.0]);
        assert_eq!(s1.blend, 0.0);

        let direct_nan = super::SpriteSheet {
            frames: vec![super::SpriteFrame {
                uv: [0.1, 0.2, 0.3, 0.4],
                duration: f32::NAN,
            }],
            clamp: false,
            total_duration: f32::NAN,
        };
        let s2 = direct_nan.sample(0.5, true);
        assert_eq!(s2.uv, [0.1, 0.2, 0.3, 0.4]);
        assert_eq!(s2.blend, 0.0);

        let normal = super::SpriteSheet::new(
            vec![super::SpriteFrame {
                uv: [0.2, 0.2, 0.8, 0.8],
                duration: 1.0,
            }],
            false,
        );
        assert_eq!(normal.sample(f32::NAN, true).blend, 0.0);
        assert_eq!(normal.sample(f32::INFINITY, true).blend, 0.0);
    }
}
