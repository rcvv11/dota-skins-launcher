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
pub fn metadata_kv3<S: AsRef<str>>(pak: &Path, files: &[S], tag: &[u8; 4]) -> Result<HashMap<String, Kv3>, String> {
    with_cached_pak(pak, |index| {
        let mut out = HashMap::new();
        for file in files {
            let key = file.as_ref().replace('\\', "/").trim_end_matches("_c").to_ascii_lowercase();
            let Some(blob) = index.read(&format!("{key}_c")) else { continue };
            let Some(blocks) = ResourceBlocks::parse(&blob) else { continue };
            let block = if tag == b"DATA" && key.ends_with(".vmdl") {
                blocks.get(tag).or_else(|| blocks.get(b"MDAT"))
            } else {
                blocks.get(tag)
            };
            let Some(mut value) = block.and_then(parse_kv3_block) else { continue };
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
    let needs_open = guard.as_ref().is_none_or(|(p, v, _)| p != pak_path || *v != version);
    if needs_open {
        let idx = PakIndex::open(pak_path).ok()?;
        *guard = Some((pak_path.to_path_buf(), version, idx));
    }
    let (_, _, idx) = guard.as_mut()?;
    Some(f(idx))
}

fn core_pak_path(pak_path: &Path) -> Option<PathBuf> {
    let directory=pak_path.parent()?;
    if !directory.file_name()?.eq_ignore_ascii_case("dota") {return None;}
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
            if matches!(e.ext, "vpcf_c" | "vsnap_c" | "vmdl_c" | "vmat_c" | "vtex_c" | "txt") {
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
        let key = in_pak.trim().trim_start_matches('/').replace('\\', "/").to_ascii_lowercase();
        if !self.entries.contains_key(&key) {
            if !self.core_checked {
                self.core_checked = true;
                self.core = core_pak_path(&self.dir_path).and_then(|path| Self::open(&path).ok()).map(Box::new);
            }
            return self.core.as_mut()?.read(&key);
        }
        let entry = self.entries.get(&key)?.clone();
        vpk::read_vpk_entry(&self.dir_path, &self.stem, self.data_offset, &mut self.handles, &entry)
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
                out.insert(id, s.trim().trim_start_matches('/').replace('\\', "/").to_ascii_lowercase());
            }
        }
        out
    }
}

/// Standard Zstd frame decompressor supporting single- and multi-frame streams
/// (used by KV3 v2–v5 `ANIM` and large data blocks).
pub fn zstd_decompress(mut src: &[u8], max_out: usize) -> Option<Vec<u8>> {
    let cap = max_out.min(MAX_ZSTD_OUT);
    let hard_limit = cap.saturating_add(4 * 1024 * 1024).min(MAX_ZSTD_OUT);
    let mut out = Vec::with_capacity(cap.min(4 * 1024 * 1024));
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
fn lz4_decompress_append(src: &[u8], out: &mut Vec<u8>, add_len: usize) -> bool {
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

fn parse_kv3_v0(blob: &[u8]) -> Option<Kv3> {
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
    let mut strings = Vec::with_capacity(string_count.min(65536));
    for _ in 0..string_count {
        let s = read_cstr(&payload, &mut pos)?;
        strings.push(s);
    }
    let mut nodes_left = MAX_KV3_NODES;
    read_v0_value(&payload, &mut pos, &strings, 0, &mut nodes_left)
}

fn read_v0_value(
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

fn read_v0_payload(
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
                arr.push(read_v0_payload(buf, pos, strings, et, depth + 1, nodes_left)?);
            }
            Some(Kv3::Arr(arr))
        }
        _ => None,
    }
}

struct LaneReader<'a> {
    bytes: &'a [u8],
    b_pos: usize,
    shorts: &'a [u8],
    s_pos: usize,
    ints: &'a [u8],
    i_pos: usize,
    doubles: &'a [u8],
    d_pos: usize,
}

impl<'a> LaneReader<'a> {
    fn byte(&mut self) -> Option<u8> {
        let v = *self.bytes.get(self.b_pos)?;
        self.b_pos += 1;
        Some(v)
    }
    fn i16(&mut self) -> Option<i16> {
        let v = rd_i16(self.shorts, self.s_pos)?;
        self.s_pos += 2;
        Some(v)
    }
    fn u16(&mut self) -> Option<u16> {
        let v = rd_u16(self.shorts, self.s_pos)?;
        self.s_pos += 2;
        Some(v)
    }
    fn i32(&mut self) -> Option<i32> {
        let v = rd_i32(self.ints, self.i_pos)?;
        self.i_pos += 4;
        Some(v)
    }
    fn u32(&mut self) -> Option<u32> {
        let v = rd_u32(self.ints, self.i_pos)?;
        self.i_pos += 4;
        Some(v)
    }
    fn f32(&mut self) -> Option<f32> {
        let v = rd_f32(self.ints, self.i_pos)?;
        self.i_pos += 4;
        Some(v)
    }
    fn i64(&mut self) -> Option<i64> {
        let v = rd_i64(self.doubles, self.d_pos)?;
        self.d_pos += 8;
        Some(v)
    }
    fn u64(&mut self) -> Option<u64> {
        let v = rd_u64(self.doubles, self.d_pos)?;
        self.d_pos += 8;
        Some(v)
    }
    fn f64(&mut self) -> Option<f64> {
        let v = rd_f64(self.doubles, self.d_pos)?;
        self.d_pos += 8;
        Some(v)
    }
}

const MAX_KV3_NODES: usize = 4_000_000;

struct Kv3Reader<'a> {
    version: u8,
    main: LaneReader<'a>,
    aux: Option<LaneReader<'a>>,
    obj_lens: &'a [u8],
    obj_pos: usize,
    types: &'a [u8],
    t_pos: usize,
    strings: Vec<String>,
    blocks: Vec<Vec<u8>>,
    block_idx: usize,
    nodes_left: usize,
}

impl<'a> Kv3Reader<'a> {
    fn next_type(&mut self) -> Option<u8> {
        let raw = *self.types.get(self.t_pos)?;
        self.t_pos += 1;
        let ty = raw & 0x7F;
        if (raw & 0x80) != 0 {
            // Skip type flag byte (e.g. `resource:` = 1, `deferred_resource:` = 2).
            self.t_pos = self.t_pos.checked_add(1)?;
        }
        Some(ty)
    }

    fn read_string(&mut self, use_aux: bool) -> Option<String> {
        let idx = if use_aux {
            self.aux.as_mut()?.i32()?
        } else {
            self.main.i32()?
        };
        if idx < 0 {
            Some(String::new())
        } else {
            Some(self.strings.get(idx as usize).cloned().unwrap_or_default())
        }
    }

    fn read_value(&mut self, depth: u32) -> Option<Kv3> {
        if depth > 64 {
            return None;
        }
        let ty = self.next_type()?;
        self.read_typed(ty, false, depth)
    }

    fn read_typed(&mut self, ty: u8, use_aux: bool, depth: u32) -> Option<Kv3> {
        if depth > 64 || self.nodes_left == 0 {
            return None;
        }
        self.nodes_left -= 1;
        match ty {
            1 => Some(Kv3::Null),
            2 => {
                let b = if use_aux { self.aux.as_mut()?.byte()? } else { self.main.byte()? };
                Some(Kv3::Bool(b != 0))
            }
            3 => {
                let v = if use_aux { self.aux.as_mut()?.i64()? } else { self.main.i64()? };
                Some(Kv3::Int(v))
            }
            4 => {
                let v = if use_aux { self.aux.as_mut()?.u64()? } else { self.main.u64()? };
                Some(Kv3::UInt(v))
            }
            5 => {
                let v = if use_aux { self.aux.as_mut()?.f64()? } else { self.main.f64()? };
                Some(Kv3::Num(v))
            }
            6 => Some(Kv3::Str(self.read_string(use_aux)?)),
            7 => {
                // Binary blob: v1 stores length in `ints` + payload in `bytes`;
                // v2–v5 store blobs in trailing compressed blocks.
                if self.version == 1 {
                    let len = self.main.i32()?.max(0) as usize;
                    let start = self.main.b_pos;
                    let end = start.checked_add(len)?;
                    let data = self.main.bytes.get(start..end)?.to_vec();
                    self.main.b_pos = end;
                    Some(Kv3::Blob(data))
                } else {
                    let idx = self.block_idx;
                    self.block_idx += 1;
                    let data = self.blocks.get_mut(idx).map(std::mem::take).unwrap_or_default();
                    Some(Kv3::Blob(data))
                }
            }
            8 => {
                let len = self.main.u32()? as usize;
                if len > MAX_KV3_ARRAY_LEN || len > self.nodes_left {
                    return None;
                }
                let mut arr = Vec::with_capacity(len.min(4096));
                for _ in 0..len {
                    arr.push(self.read_value(depth + 1)?);
                }
                Some(Kv3::Arr(arr))
            }
            9 => {
                let len = if self.version >= 5 {
                    let v = rd_u32(self.obj_lens, self.obj_pos)? as usize;
                    self.obj_pos += 4;
                    v
                } else {
                    self.main.u32()? as usize
                };
                if len > MAX_KV3_ARRAY_LEN || len > self.nodes_left {
                    return None;
                }
                let mut entries = Vec::with_capacity(len.min(4096));
                for _ in 0..len {
                    let key = self.read_string(false)?;
                    let val = self.read_value(depth + 1)?;
                    entries.push((key, val));
                }
                Some(Kv3::Obj(entries))
            }
            10 => {
                let len = self.main.u32()? as usize;
                if len > MAX_KV3_ARRAY_LEN || len > self.nodes_left {
                    return None;
                }
                let et = self.next_type()?;
                let zero_byte_et = matches!(et, 1 | 13..=18 | 26 | 27);
                if zero_byte_et && len > 65536 {
                    return None;
                }
                let mut arr = Vec::with_capacity(len.min(4096));
                for _ in 0..len {
                    arr.push(self.read_typed(et, use_aux, depth + 1)?);
                }
                Some(Kv3::Arr(arr))
            }
            11 => {
                let v = if use_aux { self.aux.as_mut()?.i32()? } else { self.main.i32()? };
                Some(Kv3::Num(v as f64))
            }
            12 => {
                let v = if use_aux { self.aux.as_mut()?.u32()? } else { self.main.u32()? };
                Some(Kv3::Num(v as f64))
            }
            13 => Some(Kv3::Bool(true)),
            14 => Some(Kv3::Bool(false)),
            15 => Some(Kv3::Num(0.0)),
            16 => Some(Kv3::Num(1.0)),
            17 => Some(Kv3::Num(0.0)),
            18 => Some(Kv3::Num(1.0)),
            19 => {
                let v = if use_aux { self.aux.as_mut()?.f32()? } else { self.main.f32()? };
                Some(Kv3::Num(v as f64))
            }
            20 => {
                let v = if use_aux { self.aux.as_mut()?.i16()? } else { self.main.i16()? };
                Some(Kv3::Num(v as f64))
            }
            21 => {
                let v = if use_aux { self.aux.as_mut()?.u16()? } else { self.main.u16()? };
                Some(Kv3::Num(v as f64))
            }
            23 => {
                let v = if use_aux { self.aux.as_mut()?.byte()? } else { self.main.byte()? };
                Some(Kv3::Num(v as f64))
            }
            24 => {
                let len = self.main.byte()? as usize;
                let et = self.next_type()?;
                if len > self.nodes_left {
                    return None;
                }
                let mut arr = Vec::with_capacity(len);
                for _ in 0..len {
                    arr.push(self.read_typed(et, use_aux, depth + 1)?);
                }
                Some(Kv3::Arr(arr))
            }
            25 => {
                // v5 `ARRAY_TYPE_AUXILIARY_BUFFER`: length from main.bytes, elements from aux!
                let len = self.main.byte()? as usize;
                let et = self.next_type()?;
                if len > self.nodes_left {
                    return None;
                }
                let mut arr = Vec::with_capacity(len);
                for _ in 0..len {
                    arr.push(self.read_typed(et, true, depth + 1)?);
                }
                Some(Kv3::Arr(arr))
            }
            26 => Some(Kv3::Num(0.0)), // UINT32_ZERO / INT32_ZERO
            27 => Some(Kv3::Num(1.0)), // UINT32_ONE / INT32_ONE
            _ => None,
        }
    }
}

fn fill_kv3_blobs(v: &mut Kv3, blobs: &mut Vec<Vec<u8>>, idx: &mut usize) {
    match v {
        Kv3::Blob(b) => {
            if b.is_empty() {
                if let Some(slot) = blobs.get_mut(*idx) {
                    *b = std::mem::take(slot);
                }
                *idx += 1;
            }
        }
        Kv3::Arr(a) => {
            for item in a {
                fill_kv3_blobs(item, blobs, idx);
            }
        }
        Kv3::Obj(entries) => {
            for (_, val) in entries {
                fill_kv3_blobs(val, blobs, idx);
            }
        }
        _ => {}
    }
}

/// Splits concatenated uncompressed binary blobs using `block_count` `u32` lengths
/// stored in `tail` (skipping optional `0xFFEEDD00` trailer / padding), decompressing
/// LZ4 frames if `lz4_src` is provided.
fn extract_kv3_blocks(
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
    if block_count == 0 || block_total_uncomp == 0 || block_count > MAX_BLOCKS || block_total_uncomp > MAX_BLOCK_BYTES {
        return Vec::new();
    }
    // Locate the `block_count` u32 block lengths in `tail`: scan aligned/unaligned start
    // (there may be 0..3 padding bytes and/or a 4-byte 0xFFEEDD00 marker before them).
    let mut lengths = Vec::with_capacity(block_count.min(4096));
    let mut len_end = 0usize;
    let Some(lens_bytes) = block_count.checked_mul(4) else {
        return Vec::new();
    };
    'find_lens: for skip in 0..=8usize {
        let start = skip;
        if start.checked_add(lens_bytes).is_none_or(|e| e > tail.len()) {
            break;
        }
        let mut sum = 0usize;
        let mut ok = true;
        for i in 0..block_count {
            let l = rd_u32(tail, start + i * 4).unwrap_or(u32::MAX) as usize;
            if l > block_total_uncomp {
                ok = false;
                break;
            }
            sum = sum.saturating_add(l);
        }
        if ok && sum == block_total_uncomp {
            for i in 0..block_count {
                lengths.push(rd_u32(tail, start + i * 4).unwrap() as usize);
            }
            len_end = start + block_count * 4;
            break 'find_lens;
        }
    }
    if lengths.len() != block_count {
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
            && &raw_after_main[raw_after_main.len() - 4..] == &[0x00, 0xDD, 0xEE, 0xFF]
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
            && &raw_after_main[raw_after_main.len() - 4..] == &[0x00, 0xDD, 0xEE, 0xFF]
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
        'find_chunks: for (is_per_block, count_opt) in [(true, per_block_count), (false, flat_count)] {
            let Some(n) = count_opt else { continue };
            let Some(chunk_table_bytes) = n.checked_mul(2) else { continue };
            for extra in [4usize, 0usize] {
                let foff = len_end + extra;
                if foff.checked_add(chunk_table_bytes).is_some_and(|e| e <= tail.len()) {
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

fn parse_kv3_v1_to_4(blob: &[u8], version: u8) -> Option<Kv3> {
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
        (40usize, comp, 0usize, cb, 0usize, ci, cd, usz, blob.len() - 40, 0usize, 0usize)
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
        let cs = if version >= 4 { rd_u32(blob, 64)? as usize } else { 0 };
        (hlen, comp, fsz, cb, cs, ci, cd, usz, csz, bc, bt)
    };

    let raw_end = hdr_len.checked_add(comp_size)?.min(blob.len());
    let raw_slice = blob.get(hdr_len..raw_end)?;
    let (dec_all, zstd_has_blocks): (Vec<u8>, bool) = match comp {
        0 => (blob.get(hdr_len..hdr_len.checked_add(uncomp_size)?)?.to_vec(), false),
        1 => (lz4_decompress(raw_slice, uncomp_size)?, false),
        2 => (zstd_decompress(raw_slice, uncomp_size.checked_add(block_total_uncomp)?)?, true),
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

    let string_count = main.i32()?.max(0) as usize;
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
        let tail = off.checked_add(reader.t_pos).and_then(|s| dec.get(s..)).unwrap_or(&[]);
        let raw_after = if comp == 0 {
            hdr_len.checked_add(uncomp_size).and_then(|s| blob.get(s..)).unwrap_or(&[])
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

fn parse_kv3_v5(blob: &[u8]) -> Option<Kv3> {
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
            (lz4_decompress(c0, uncomp0)?, lz4_decompress(c1, uncomp1)?, end1)
        }
        2 => {
            let end0 = 120usize.checked_add(comp0)?;
            let end1 = end0.checked_add(comp1)?;
            let c0 = blob.get(120..end0)?;
            let c1 = blob.get(end0..end1)?;
            (zstd_decompress(c0, uncomp0)?, zstd_decompress(c1, uncomp1)?, end1)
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
    let string_count = aux.i32()?.max(0) as usize;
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
        let tail = off1.checked_add(reader.t_pos).and_then(|s| dec1.get(s..)).unwrap_or(&[]);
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
    if num_particles > snap_buf.len() || num_particles > 1_000_000 { return None; }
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
        let off = attr.get("data_offset").and_then(Kv3::as_i32).unwrap_or(0).max(0) as usize;
        let sz = attr.get("data_size").and_then(Kv3::as_i32).unwrap_or(0).max(0) as usize;
        let Some(slice) = snap_buf.get(off..off + sz) else {
            continue;
        };
        let stride = if num_particles > 0 { sz / num_particles } else { 0 };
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

pub struct NativeTexture {
    pub size: [usize; 2],
    pub rgba: Vec<u8>,
    pub sheet: Option<SpriteSheet>,
    pub sequences: Vec<(i32, SpriteSheet)>,
    pub repeat_v: bool,
}

#[derive(Clone, Debug)]
pub struct SpriteFrame {
    pub uv: [f32; 4],
    pub duration: f32,
}

#[derive(Clone, Debug)]
pub struct SpriteSheet {
    pub frames: Vec<SpriteFrame>,
    pub clamp: bool,
    pub total_duration: f32,
}

#[derive(Clone, Copy, Debug)]
pub struct SpriteSample {
    pub uv: [f32; 4],
    pub next_uv: [f32; 4],
    pub blend: f32,
}

impl Default for SpriteSample {
    fn default() -> Self { Self { uv: [0.0, 0.0, 1.0, 1.0], next_uv: [0.0, 0.0, 1.0, 1.0], blend: 0.0 } }
}

impl SpriteSheet {
    pub fn new(frames: Vec<SpriteFrame>, clamp: bool) -> Self {
        let sum: f32 = frames
            .iter()
            .map(|f| if f.duration.is_finite() && f.duration > 0.0 { f.duration } else { 0.0 })
            .sum();
        let total_duration = if sum.is_finite() { sum } else { 0.0 };
        Self { frames, clamp, total_duration }
    }

    /// Sample authored frame durations; keep UVs in the original full-resolution texture.
    pub fn sample(&self, phase: f32, interpolate: bool) -> SpriteSample {
        if self.frames.is_empty() { return SpriteSample::default(); }
        let total = self.total_duration;
        if !total.is_finite() || total <= 0.0 || !phase.is_finite() {
            let uv = self.frames[0].uv;
            return SpriteSample { uv, next_uv: uv, blend: 0.0 };
        }
        let phase = if self.clamp { phase.clamp(0.0, 1.0) } else { phase.rem_euclid(1.0) };
        let mut time = phase * total;
        for (i, frame) in self.frames.iter().enumerate() {
            let dur = if frame.duration.is_finite() && frame.duration > 0.0 { frame.duration } else { 0.0 };
            if time < dur || i + 1 == self.frames.len() {
                let next = if i + 1 < self.frames.len() { i + 1 } else if self.clamp { i } else { 0 };
                return SpriteSample { uv: frame.uv, next_uv: self.frames[next].uv,
                    blend: if interpolate && dur > 0.0 { (time / dur).clamp(0.0, 1.0) } else { 0.0 } };
            }
            time -= dur;
        }
        SpriteSample::default()
    }
}

/// Decodes a compiled `.vtex_c` model texture directly into top-mip RGBA8
/// (DXT1, DXT5, RGBA8888, PNG, JPEG, including optional LZ4 compressed mips).
pub fn decode_vtex_rgba(blob: &[u8]) -> Option<([usize; 2], Vec<u8>)> {
    let (w, h, rgba, _) = decode_vtex_top_mip(blob)?;
    Some(([w, h], rgba))
}

#[derive(Clone)]
pub struct NativeCubeMip {
    pub size: usize,
    /// Source 2 / DX face order: +X, -X, +Y, -Y, +Z, -Z.
    pub faces: [Vec<u8>;6],
}

#[derive(Clone)]
pub struct NativeCubemap {
    /// Largest mip first, including the authored smaller mips.
    pub mips: Vec<NativeCubeMip>,
}

/// Native single-cube VTEX. Cube arrays, HDR and unsupported codecs remain
/// unsupported rather than being silently interpreted as 2D color textures.
/// Layout reference: ValveResourceFormat ResourceTypes/Texture.cs.
pub fn decode_vtex_cubemap(blob: &[u8]) -> Option<NativeCubemap> {
    let res=ResourceBlocks::parse(blob)?;
    let data=res.get(b"DATA")?;
    if rd_u16(data,2)? & 0x10 == 0 || rd_u16(data,24)? != 1 { return None; }
    let size=rd_u16(data,20)? as usize;
    if size==0 || size>1024 || !size.is_power_of_two() || rd_u16(data,22)? as usize!=size { return None; }
    let format=*data.get(26)?;
    if !matches!(format,FMT_DXT1|FMT_DXT5|FMT_RGBA8888) { return None; }
    let levels=*data.get(27)? as usize;
    if levels==0 || levels>size.ilog2() as usize+1 { return None; }
    let mut compressed=None;
    let table=32usize.checked_add(rd_u32(data,32)? as usize)?;
    let count=rd_u32(data,36)? as usize;
    if count>16 { return None; }
    for i in 0..count {
        let entry=table+i*12;
        if rd_u32(data,entry)?!=4 { continue; }
        let start=(entry+4).checked_add(rd_u32(data,entry+4)? as usize)?;
        let end=start.checked_add(rd_u32(data,entry+8)? as usize)?;
        let extra=data.get(start..end)?;
        let method=rd_u32(extra,0)?;
        if method==0 { continue; }
        if method>2 { return None; }
        if rd_u32(extra,8)? as usize!=levels { return None; }
        let sizes_start=4usize.checked_add(rd_u32(extra,4)? as usize)?;
        let sizes=(0..levels).map(|m| rd_u32(extra,sizes_start+m*4).map(|v| v as usize)).collect::<Option<Vec<_>>>()?;
        compressed=Some((method,sizes));
    }
    let mut cursor=res.data_start;
    let mut mips=Vec::with_capacity(levels);
    // VTEX stores the smallest mip first, six consecutive faces per mip.
    for level in (0..levels).rev() {
        let dim=(size>>level).max(1);
        let face_bytes=match format {
            FMT_RGBA8888 => dim*dim*4,
            FMT_DXT1 => dim.div_ceil(4)*dim.div_ceil(4)*8,
            _ => dim.div_ceil(4)*dim.div_ceil(4)*16,
        };
        let raw_len=face_bytes*6;
        let stored=compressed.as_ref().map(|(_,sizes)| sizes[level].min(raw_len)).unwrap_or(raw_len);
        if stored==0 { return None; }
        let end=cursor.checked_add(stored)?;
        let bytes=blob.get(cursor..end)?;
        let decoded;
        let bytes=if stored<raw_len {
            decoded=decode_texture_mip(bytes,raw_len,compressed.as_ref()?.0)?; &decoded[..]
        } else { bytes };
        let mut faces=Vec::with_capacity(6);
        for face in bytes.chunks_exact(face_bytes) {
            faces.push(match format {
                FMT_RGBA8888 => face.to_vec(),
                FMT_DXT1 => crate::vpk::decode_bc(face,dim,dim,false),
                _ => crate::vpk::decode_bc(face,dim,dim,true),
            });
        }
        mips.push(NativeCubeMip {size:dim,faces:faces.try_into().ok()?});
        cursor=end;
    }
    mips.reverse();
    Some(NativeCubemap {mips})
}

fn decode_texture_mip(bytes: &[u8], raw_len: usize, method: u32) -> Option<Vec<u8>> {
    let result=match method {
        1 => lz4_decompress(bytes,raw_len)?,
        2 => zstd_decompress(bytes,raw_len)?,
        _ => return None,
    };
    (result.len()==raw_len).then_some(result)
}

/// Decodes a compiled `.vtex_c` particle texture (including `SHEET` sequence
/// extraction and optional LZ4 compressed mips) directly into RGBA8.
pub fn decode_vtex_fx_native(blob: &[u8], seq: i32) -> Option<NativeTexture> {
    let (img_w, img_h, rgba, sheet_bytes) = decode_vtex_top_mip(blob)?;

    // Invalid animation metadata must not turn an atlas into one giant sprite.
    let sequences = match sheet_bytes {
        Some(sheet) => parse_sheet_sequences(sheet)?,
        None => Vec::new(),
    };
    let sheet = select_sheet_sequence(&sequences, seq).cloned();
    let repeat_v = sheet.is_none();

    Some(NativeTexture {
        size: [img_w, img_h],
        rgba,
        sheet,
        sequences,
        repeat_v,
    })
}

fn decode_vtex_top_mip<'a>(blob: &'a [u8]) -> Option<(usize, usize, Vec<u8>, Option<&'a [u8]>)> {
    let res = ResourceBlocks::parse(blob)?;
    let data = res.get(b"DATA")?;
    if data.len() < 40 {
        return None;
    }
    if rd_u16(data,2)? & 0x10 != 0 || rd_u16(data,24)? > 1 { return None; }
    let width = rd_u16(data, 20)? as usize;
    let height = rd_u16(data, 22)? as usize;
    let format = *data.get(26)?;
    let mips = (*data.get(27)?).max(1) as usize;
    let extra_off = rd_u32(data, 32)? as usize;
    let extra_cnt = rd_u32(data, 36)? as usize;

    // VTEX extra data: 2 = SHEET, 4 = COMPRESSED_MIP_SIZE, 5 = CUBEMAP_RADIANCE_SH.
    let mut sheet_bytes: Option<&'a [u8]> = None;
    let mut comp_mip_sizes: Option<(u32,Vec<usize>)> = None;
    let extra_table = 32usize.checked_add(extra_off)?;
    for i in 0..extra_cnt.min(16) {
        let e = extra_table.checked_add(i * 12)?;
        if e + 12 > data.len() {
            break;
        }
        let etype = rd_u32(data, e)?;
        let eoff = rd_u32(data, e + 4)? as usize;
        let esize = rd_u32(data, e + 8)? as usize;
        let start = (e + 4).checked_add(eoff)?;
        let Some(end) = start.checked_add(esize) else {
            continue;
        };
        let Some(eb) = data.get(start..end) else {
            continue;
        };
        match etype {
            2 => sheet_bytes = Some(eb),
            4 if eb.len() >= 12 => {
                let flag = rd_u32(eb, 0).unwrap_or(0);
                let cnt = rd_u32(eb, 8).unwrap_or(0) as usize;
                let sizes_start=4usize.checked_add(rd_u32(eb,4)? as usize)?;
                if flag>2 { return None; }
                if flag != 0 && cnt == mips && sizes_start.checked_add(cnt*4)? <= eb.len() {
                    let mut sizes = Vec::with_capacity(cnt);
                    for m in 0..cnt {
                        sizes.push(rd_u32(eb, sizes_start + m * 4)? as usize);
                    }
                    comp_mip_sizes = Some((flag,sizes));
                } else if flag!=0 { return None;
                }
            }
            _ => {}
        }
    }

    // Decode top mip into full-image RGBA8.
    let (img_w, img_h, rgba) = match format {
        FMT_PNG_RGBA8888 | FMT_PNG_DXT5 => {
            let data = blob.get(res.data_start..)?;
            let start = find_bytes(data, b"\x89PNG\r\n\x1a\n")?;
            let img = image::load_from_memory(&data[start..]).ok()?.to_rgba8();
            let (w, h) = img.dimensions();
            (w as usize, h as usize, img.into_raw())
        }
        FMT_JPEG_RGBA8888 | FMT_JPEG_DXT5 => {
            let data = blob.get(res.data_start..)?;
            let start = find_bytes(data, &[0xFF, 0xD8, 0xFF])?;
            let img = image::load_from_memory(&data[start..]).ok()?.to_rgba8();
            let (w, h) = img.dimensions();
            (w as usize, h as usize, img.into_raw())
        }
        FMT_DXT1 | FMT_DXT5 | FMT_RGBA8888 | FMT_BGRA8888 => {
            if width == 0 || height == 0 || width > 4096 || height > 4096 {
                return None;
            }
            if mips>width.max(height).ilog2() as usize+1 { return None; }
            let size_of = |w: usize, h: usize| match format {
                FMT_RGBA8888 | FMT_BGRA8888 => w * h * 4,
                FMT_DXT1 => w.div_ceil(4) * h.div_ceil(4) * 8,
                _ => w.div_ceil(4) * h.div_ceil(4) * 16,
            };
            let top_uncomp_size = size_of(width, height);
            let top_bytes: Vec<u8> = if let Some((method,mut csizes)) = comp_mip_sizes {
                for (m,size) in csizes.iter_mut().enumerate() {
                    *size=(*size).min(size_of((width>>m).max(1),(height>>m).max(1)));
                    if *size==0 { return None; }
                }
                let comp_top = *csizes.first()?;
                let total_comp: usize = csizes.iter().try_fold(0usize, |a, &b| a.checked_add(b))?;
                let payload_end = res.data_start.checked_add(total_comp)?;
                let payload = blob.get(res.data_start..payload_end)?;
                let raw_top = &payload[total_comp.checked_sub(comp_top)?..];
                if comp_top == top_uncomp_size {
                    raw_top.to_vec()
                } else {
                    decode_texture_mip(raw_top, top_uncomp_size,method)?
                }
            } else {
                let total: usize = (0..mips)
                    .try_fold(0usize, |a, m| a.checked_add(size_of((width >> m).max(1), (height >> m).max(1))))?;
                let payload_end = res.data_start.checked_add(total)?;
                let payload = blob.get(res.data_start..payload_end)?;
                payload[total.checked_sub(top_uncomp_size)?..].to_vec()
            };

            let rgba = match format {
                FMT_RGBA8888 => top_bytes,
                FMT_BGRA8888 => {
                    let mut out = top_bytes;
                    for px in out.chunks_exact_mut(4) {
                        px.swap(0, 2);
                    }
                    out
                }
                FMT_DXT1 => crate::vpk::decode_bc(&top_bytes, width, height, false),
                _ => crate::vpk::decode_bc(&top_bytes, width, height, true),
            };
            (width, height, rgba)
        }
        _ => return None,
    };

    Some((img_w, img_h, rgba, sheet_bytes))
}

/// Parses the self-relative sequence/frame/image tables in VTEX `SHEET` data.
fn parse_sheet_sequences(sh: &[u8]) -> Option<Vec<(i32, SpriteSheet)>> {
    if sh.len() < 8 {
        return None;
    }
    let sequences_start = rd_u32(sh, 0)? as usize;
    let nseq = rd_u32(sh, 4)? as usize;
    if nseq > 256 {
        return None;
    }

    let mut sequences: Vec<(i32, SpriteSheet)> = Vec::with_capacity(nseq);
    for s in 0..nseq {
        let base = sequences_start.checked_add(s * 32)?;
        if base + 32 > sh.len() {
            return None;
        }
        let sid = rd_u32(sh, base)? as i32;
        let foff = rd_u32(sh, base + 8)? as usize;
        let fcnt = rd_u32(sh, base + 12)? as usize;
        if fcnt > 16384 { return None; }
        let clamp = *sh.get(base + 4)? != 0;
        let fstart = (base + 8).checked_add(foff)?;
        let mut frames = Vec::with_capacity(fcnt);
        for f in 0..fcnt {
            let fpos = fstart.checked_add(f * 12)?;
            if fpos + 12 > sh.len() {
                return None;
            }
            let ioff = rd_u32(sh, fpos + 4)? as usize;
            let duration = rd_f32(sh, fpos)?;
            // A zero-duration terminal frame is an interpolation endpoint, not
            // corrupt metadata (e.g. Drow's flame_ethereal: 47 intervals + endpoint).
            if !duration.is_finite() || duration < 0.0 { return None; }
            let icnt = rd_u32(sh, fpos + 8)? as usize;
            if icnt == 0 {
                continue;
            }
            let ipos = (fpos + 4).checked_add(ioff)?;
            if ipos + 32 > sh.len() {
                return None;
            }
            // Image entry: 4 floats `uv_cropped` (at +0..+16) + 4 floats `uv_uncropped` (at +16..+32)
            // (in VRF Sheet.cs, the tighter cropped bounds sit at +0..+16 or +16..+32; take the
            // outer valid rect so no glow edge is clipped).
            let a = [
                rd_f32(sh, ipos)?,
                rd_f32(sh, ipos + 4)?,
                rd_f32(sh, ipos + 8)?,
                rd_f32(sh, ipos + 12)?,
            ];
            let b = [
                rd_f32(sh, ipos + 16)?,
                rd_f32(sh, ipos + 20)?,
                rd_f32(sh, ipos + 24)?,
                rd_f32(sh, ipos + 28)?,
            ];
            let valid = |r: [f32; 4]| {
                r.iter().all(|v| v.is_finite()) && r[2] > r[0] + 1e-4 && r[3] > r[1] + 1e-4
            };
            let rect = if valid(b) {
                b
            } else if valid(a) {
                a
            } else {
                continue;
            };
            let uv = [
                rect[0].clamp(0.0, 1.0),
                rect[1].clamp(0.0, 1.0),
                rect[2].clamp(0.0, 1.0),
                rect[3].clamp(0.0, 1.0),
            ];
            frames.push(SpriteFrame { uv, duration });
        }
        if !frames.is_empty() {
            sequences.push((sid, SpriteSheet::new(frames, clamp)));
        }
    }

    Some(sequences)
}

fn select_sheet_sequence(sequences: &[(i32, SpriteSheet)], want_seq: i32) -> Option<&SpriteSheet> {
    sequences
        .iter()
        .find(|(id, _)| *id == want_seq)
        .or_else(|| sequences.iter().find(|(id, _)| *id == 0))
        .or_else(|| sequences.first())
        .map(|(_, sheet)| sheet)
}

// ---------------------------------------------------------------- Binary & path helpers

/// Normalizes a Source 2 resource path to lowercase forward slashes without `_c`.
pub(crate) fn norm_res(path: &str) -> String {
    path.trim()
        .replace('\\', "/")
        .trim_start_matches('/')
        .trim_end_matches("_c")
        .to_ascii_lowercase()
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
    Some(u64::from_le_bytes([s[0], s[1], s[2], s[3], s[4], s[5], s[6], s[7]]))
}

#[inline]
fn rd_i64(b: &[u8], p: usize) -> Option<i64> {
    let s = b.get(p..p.checked_add(8)?)?;
    Some(i64::from_le_bytes([s[0], s[1], s[2], s[3], s[4], s[5], s[6], s[7]]))
}

#[inline]
fn rd_f64(b: &[u8], p: usize) -> Option<f64> {
    let s = b.get(p..p.checked_add(8)?)?;
    Some(f64::from_le_bytes([s[0], s[1], s[2], s[3], s[4], s[5], s[6], s[7]]))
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
        assert_eq!(lz4_decompress(&[0x50, b'h', b'e', b'l', b'l', b'o'], 5), Some(b"hello".to_vec()));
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
                super::SpriteFrame { uv: [0.0, 0.0, 0.5, 1.0], duration: 0.25 },
                super::SpriteFrame { uv: [0.5, 0.0, 1.0, 1.0], duration: 0.75 },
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
                super::SpriteFrame { uv: [0.0, 0.0, 0.5, 1.0], duration: f32::MAX },
                super::SpriteFrame { uv: [0.5, 0.0, 1.0, 1.0], duration: f32::MAX },
            ],
            false,
        );
        assert_eq!(overflow.total_duration, 0.0);
        let s1 = overflow.sample(0.5, true);
        assert_eq!(s1.uv, [0.0, 0.0, 0.5, 1.0]);
        assert_eq!(s1.blend, 0.0);

        let direct_nan = super::SpriteSheet {
            frames: vec![super::SpriteFrame { uv: [0.1, 0.2, 0.3, 0.4], duration: f32::NAN }],
            clamp: false,
            total_duration: f32::NAN,
        };
        let s2 = direct_nan.sample(0.5, true);
        assert_eq!(s2.uv, [0.1, 0.2, 0.3, 0.4]);
        assert_eq!(s2.blend, 0.0);

        let normal = super::SpriteSheet::new(
            vec![super::SpriteFrame { uv: [0.2, 0.2, 0.8, 0.8], duration: 1.0 }],
            false,
        );
        assert_eq!(normal.sample(f32::NAN, true).blend, 0.0);
        assert_eq!(normal.sample(f32::INFINITY, true).blend, 0.0);
    }
}
