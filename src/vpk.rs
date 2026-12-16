//! Minimal read-only VPK (v1/v2) reader for Dota 2 item icons.
//!
//! Panorama stores inventory icons as `panorama/images/<image_inventory>_png.vtex_c`.
//! Those resources embed a regular PNG file, so we index the directory once and
//! cut the PNG out of the resource on demand. Game files are never modified.

use std::collections::HashMap;
use std::fs::File;
use std::io::{Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};

const SIGNATURE: u32 = 0x55AA_1234;
pub(crate) const DIR_ARCHIVE: u16 = 0x7FFF;
const PNG_MAGIC: &[u8] = b"\x89PNG\r\n\x1a\n";
const ICON_PREFIX: &str = "panorama/images/";
const MAX_VPK_TREE: usize = 256 * 1024 * 1024;
const MAX_VPK_ENTRY: usize = 256 * 1024 * 1024;

#[derive(Clone)]
pub(crate) struct VpkEntry {
    pub(crate) archive: u16,
    pub(crate) offset: u32,
    pub(crate) length: u32,
    pub(crate) preload: Vec<u8>,
}

pub struct IconPak {
    dir_path: PathBuf,
    stem: String,
    data_offset: u64,
    entries: HashMap<String, VpkEntry>,
    handles: HashMap<u16, File>,
}

pub(crate) struct VpkHeader {
    pub(crate) header_size: usize,
    pub(crate) tree_size: usize,
}

pub(crate) fn parse_vpk_header(head: &[u8], path: &Path) -> Result<VpkHeader, String> {
    if u32(head, 0) != Some(SIGNATURE) {
        return Err(crate::trf!("{}: это не VPK", "{}: not a VPK", path.display()));
    }
    let header_size = match u32(head, 4) {
        Some(1) => 12,
        Some(2) => 28,
        v => {
            return Err(crate::trf!(
                "{}: неподдерживаемая версия VPK {v:?}",
                "{}: unsupported VPK version {v:?}",
                path.display()
            ));
        }
    };
    let tree_size = u32(head, 8)
        .ok_or_else(|| crate::tr!("VPK: обрезанный заголовок", "VPK: truncated header").to_string())?
        as usize;
    Ok(VpkHeader { header_size, tree_size })
}

pub(crate) struct RawVpkEntry<'a> {
    pub(crate) ext: &'a str,
    pub(crate) dir: &'a str,
    pub(crate) name: &'a str,
    pub(crate) archive: u16,
    pub(crate) offset: u32,
    pub(crate) length: u32,
    pub(crate) preload: &'a [u8],
}

pub(crate) fn open_vpk_tree(dir_path: &Path) -> Result<(File, VpkHeader, Vec<u8>), String> {
    let mut file = File::open(dir_path).map_err(|e| format!("{}: {e}", dir_path.display()))?;
    let mut head = [0u8; 12];
    file.read_exact(&mut head)
        .map_err(|e| format!("{}: {e}", dir_path.display()))?;
    let hdr = parse_vpk_header(&head, dir_path)?;
    let file_len = file.metadata().map(|m| m.len()).unwrap_or(0);
    if hdr.tree_size > MAX_VPK_TREE
        || (hdr.header_size as u64).saturating_add(hdr.tree_size as u64) > file_len
    {
        return Err(format!("{}: invalid VPK tree size ({})", dir_path.display(), hdr.tree_size));
    }
    let mut tree = vec![0u8; hdr.tree_size];
    file.seek(SeekFrom::Start(hdr.header_size as u64))
        .map_err(|e| e.to_string())?;
    file.read_exact(&mut tree)
        .map_err(|e| format!("{}: {e}", dir_path.display()))?;
    Ok((file, hdr, tree))
}

pub(crate) fn read_vpk_entry(
    dir_path: &Path,
    stem: &str,
    data_offset: u64,
    handles: &mut HashMap<u16, File>,
    entry: &VpkEntry,
) -> Option<Vec<u8>> {
    let mut blob = entry.preload.clone();
    if entry.length > 0 {
        let len = entry.length as usize;
        if len > MAX_VPK_ENTRY {
            return None;
        }
        let start = if entry.archive == DIR_ARCHIVE {
            data_offset + entry.offset as u64
        } else {
            entry.offset as u64
        };
        let file = match handles.entry(entry.archive) {
            std::collections::hash_map::Entry::Occupied(o) => o.into_mut(),
            std::collections::hash_map::Entry::Vacant(v) => {
                let p = if entry.archive == DIR_ARCHIVE {
                    dir_path.to_path_buf()
                } else {
                    dir_path.with_file_name(format!("{stem}_{:03}.vpk", entry.archive))
                };
                v.insert(File::open(p).ok()?)
            }
        };
        file.seek(SeekFrom::Start(start)).ok()?;
        let mut buf = vec![0u8; len];
        file.read_exact(&mut buf).ok()?;
        blob.extend_from_slice(&buf);
    }
    Some(blob)
}

pub(crate) fn walk_vpk_tree<'a>(
    tree: &'a [u8],
    mut visit: impl FnMut(RawVpkEntry<'_>) -> Result<(), String>,
) -> Result<(), String> {
    let read_str = |pos: &mut usize| -> Option<std::borrow::Cow<'a, str>> {
        let rest = tree.get(*pos..)?;
        let len = rest.iter().position(|&b| b == 0)?;
        let s = String::from_utf8_lossy(&rest[..len]);
        *pos += len + 1;
        Some(s)
    };
    let mut pos = 0usize;
    'ext: while let Some(ext) = read_str(&mut pos) {
        if ext.is_empty() {
            break;
        }
        while let Some(dir) = read_str(&mut pos) {
            if dir.is_empty() {
                continue 'ext;
            }
            while let Some(name) = read_str(&mut pos) {
                if name.is_empty() {
                    break;
                }
                let preload_len = u16(tree, pos + 4)
                    .ok_or_else(|| crate::tr!("VPK: обрезанная запись", "VPK: truncated entry").to_string())?
                    as usize;
                let archive = u16(tree, pos + 6)
                    .ok_or_else(|| crate::tr!("VPK: обрезанная запись", "VPK: truncated entry").to_string())?;
                let offset = u32(tree, pos + 8)
                    .ok_or_else(|| crate::tr!("VPK: обрезанная запись", "VPK: truncated entry").to_string())?;
                let length = u32(tree, pos + 12)
                    .ok_or_else(|| crate::tr!("VPK: обрезанная запись", "VPK: truncated entry").to_string())?;
                pos += 18;
                let preload = tree
                    .get(pos..pos + preload_len)
                    .ok_or_else(|| crate::tr!("VPK: обрезанные данные", "VPK: truncated data").to_string())?;
                pos += preload_len;
                visit(RawVpkEntry {
                    ext: ext.as_ref(),
                    dir: dir.as_ref(),
                    name: name.as_ref(),
                    archive,
                    offset,
                    length,
                    preload,
                })?;
            }
        }
        break;
    }
    Ok(())
}

impl IconPak {
    /// `game_dir` is `<Dota>/game/dota` (the folder holding `pak01_dir.vpk`).
    pub fn open(game_dir: &Path) -> Result<Self, String> {
        let dir_path = game_dir.join("pak01_dir.vpk");
        let (file, hdr, tree) = open_vpk_tree(&dir_path)?;
        let mut entries = HashMap::new();
        walk_vpk_tree(&tree, |e| {
            let wanted_dir = e.ext == "vtex_c"
                && (e.dir.starts_with("panorama/images/econ")
                    || e.dir.starts_with("panorama/images/spellicons")
                    || e.dir.starts_with("panorama/images/teamfancontent"));
            if wanted_dir && e.name.ends_with("_png") {
                entries.insert(
                    format!("{}/{}", e.dir, e.name),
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

        if entries.is_empty() {
            return Err("no econ icons found in pak01_dir.vpk".into());
        }

        let mut handles = HashMap::new();
        handles.insert(DIR_ARCHIVE, file);
        Ok(Self {
            dir_path,
            stem: "pak01".into(),
            data_offset: (hdr.header_size + hdr.tree_size) as u64,
            entries,
            handles,
        })
    }

    pub fn len(&self) -> usize {
        self.entries.len()
    }

    pub fn contains_icon(&self, image_inventory: &str) -> bool {
        self.entries.contains_key(&format!("{ICON_PREFIX}{}_png",image_inventory.trim().trim_start_matches('/').to_lowercase()))
    }


    /// Icon picture for an `image_inventory` path, whatever way the resource stores it.
    pub fn icon_image(&mut self, image_inventory: &str) -> Option<IconImage> {
        decode_vtex(&self.icon_blob(image_inventory)?)
    }

    fn icon_blob(&mut self, image_inventory: &str) -> Option<Vec<u8>> {
        let key = format!(
            "{ICON_PREFIX}{}_png",
            image_inventory.trim().trim_start_matches('/').to_lowercase()
        );
        let entry = self.entries.get(&key)?.clone();
        read_vpk_entry(&self.dir_path, &self.stem, self.data_offset, &mut self.handles, &entry)
    }
}

/// Reads one file from `<game_dir>/pak01_dir.vpk` by its in-pak path, e.g.
/// `models/items/axe/x/x.vmdl_c`. Loads only the directory tree into memory
/// (a few MB), never the multi-GB data section. `Ok(None)` = no such file.
pub fn read_file(game_dir: &Path, in_pak: &str) -> Result<Option<Vec<u8>>, String> {
    let want = in_pak.trim().trim_start_matches('/').to_lowercase();
    let mut found = read_matching(game_dir, |p| p == want)?;
    Ok(found.remove(&want))
}

/// Every file of the game's `pak01_dir.vpk` whose lower-cased path passes
/// `wanted`, read in one pass over the directory tree (the tree is large, so
/// reading many files one `read_file` at a time is slow). Keys are lower-cased.
pub fn read_matching(
    game_dir: &Path,
    wanted: impl Fn(&str) -> bool,
) -> Result<HashMap<String, Vec<u8>>, String> {
    let dir_path = game_dir.join("pak01_dir.vpk");
    let mut file = File::open(&dir_path).map_err(|e| format!("{}: {e}", dir_path.display()))?;
    let mut head = [0u8; 12];
    file.read_exact(&mut head)
        .map_err(|e| format!("{}: {e}", dir_path.display()))?;
    let hdr = parse_vpk_header(&head, &dir_path)?;
    let file_len = file.metadata().map(|m| m.len()).unwrap_or(0);
    if hdr.tree_size > MAX_VPK_TREE || (hdr.header_size as u64).saturating_add(hdr.tree_size as u64) > file_len {
        return Err(format!("{}: invalid VPK tree size ({})", dir_path.display(), hdr.tree_size));
    }
    let data_offset = (hdr.header_size + hdr.tree_size) as u64;

    let mut tree = vec![0u8; hdr.tree_size];
    file.seek(SeekFrom::Start(hdr.header_size as u64)).map_err(|e| e.to_string())?;
    file.read_exact(&mut tree).map_err(|e| format!("{}: {e}", dir_path.display()))?;

    let mut out = HashMap::new();
    let mut archives: HashMap<u16, File> = HashMap::new();
    walk_vpk_tree(&tree, |e| {
        let dir_part = if e.dir == " " { String::new() } else { format!("{}/", e.dir) };
        let full = format!("{dir_part}{}.{}", e.name, e.ext).to_lowercase();
        if !wanted(&full) {
            return Ok(());
        }
        let mut bytes = e.preload.to_vec();
        if e.length > 0 {
            let len = e.length as usize;
            if len > MAX_VPK_ENTRY {
                return Err(format!("{}: entry {full} exceeds size limit ({len})", dir_path.display()));
            }
            let mut buf = vec![0u8; len];
            if e.archive == DIR_ARCHIVE {
                file.seek(SeekFrom::Start(data_offset + e.offset as u64))
                    .map_err(|err| err.to_string())?;
                file.read_exact(&mut buf).map_err(|err| err.to_string())?;
            } else {
                let af = match archives.entry(e.archive) {
                    std::collections::hash_map::Entry::Occupied(o) => o.into_mut(),
                    std::collections::hash_map::Entry::Vacant(v) => {
                        let stem = dir_path
                            .file_name()
                            .and_then(|n| n.to_str())
                            .and_then(|n| n.strip_suffix("_dir.vpk"))
                            .ok_or(crate::tr!("VPK ссылается на архив, а файл не *_dir.vpk", "VPK refers to an archive, but the file is not *_dir.vpk"))?;
                        let ap = dir_path.with_file_name(format!("{stem}_{:03}.vpk", e.archive));
                        v.insert(File::open(&ap).map_err(|err| format!("{}: {err}", ap.display()))?)
                    }
                };
                af.seek(SeekFrom::Start(e.offset as u64)).map_err(|err| err.to_string())?;
                af.read_exact(&mut buf).map_err(|err| err.to_string())?;
            }
            bytes.extend_from_slice(&buf);
        }
        out.insert(full, bytes);
        Ok(())
    })?;
    Ok(out)
}

fn u16(buf: &[u8], p: usize) -> Option<u16> {
    let b = buf.get(p..p + 2)?;
    Some(u16::from_le_bytes([b[0], b[1]]))
}

fn u32(buf: &[u8], p: usize) -> Option<u32> {
    let b = buf.get(p..p + 4)?;
    Some(u32::from_le_bytes([b[0], b[1], b[2], b[3]]))
}

/// Every file inside a VPK (single-file or `*_dir.vpk` with numbered archives).
/// Rejects path traversal entries (VPK Slip).
pub fn read_all(path: &Path) -> Result<Vec<(String, Vec<u8>)>, String> {
    let data = std::fs::read(path).map_err(|e| format!("{}: {e}", path.display()))?;
    let hdr = parse_vpk_header(&data, path)?;
    let tree_end = (hdr.header_size + hdr.tree_size).min(data.len());
    let data_offset = hdr.header_size + hdr.tree_size;
    let tree = data.get(hdr.header_size..tree_end).ok_or("VPK: truncated tree")?;

    let file_name = path.file_name().and_then(|n| n.to_str()).unwrap_or("");
    let stem = file_name.strip_suffix("_dir.vpk").map(str::to_string);
    let archive_path = |i: u16| -> Option<PathBuf> {
        let stem = stem.as_ref()?;
        Some(path.with_file_name(format!("{stem}_{i:03}.vpk")))
    };

    let mut out = Vec::new();
    let mut handles: HashMap<u16, File> = HashMap::new();
    walk_vpk_tree(tree, |e| {
        let dir_part = if e.dir.trim().is_empty() { String::new() } else { format!("{}/", e.dir) };
        let ext_part = if e.ext.trim().is_empty() { String::new() } else { format!(".{}", e.ext) };
        let rel = format!("{dir_part}{}{ext_part}", e.name);
        let safe = crate::apply::sanitize_rel_path(&rel)?;
        let safe_str = safe.to_string_lossy().replace('\\', "/");

        let mut bytes = e.preload.to_vec();
        if e.length > 0 {
            let length = e.length as usize;
            let offset = e.offset as usize;
            if e.archive == DIR_ARCHIVE {
                let start = data_offset.checked_add(offset).ok_or("VPK: offset overflow")?;
                let end = start.checked_add(length).ok_or("VPK: length overflow")?;
                bytes.extend_from_slice(
                    data.get(start..end)
                        .ok_or(crate::tr!("VPK: данные за концом файла", "VPK: data past the end of the file"))?,
                );
            } else {
                let ap = archive_path(e.archive).ok_or(crate::tr!(
                    "VPK ссылается на архив, а файл не *_dir.vpk",
                    "VPK refers to an archive, but the file is not *_dir.vpk"
                ))?;
                let file = match handles.entry(e.archive) {
                    std::collections::hash_map::Entry::Occupied(o) => o.into_mut(),
                    std::collections::hash_map::Entry::Vacant(v) => {
                        v.insert(File::open(&ap).map_err(|err| format!("{}: {err}", ap.display()))?)
                    }
                };
                if length > MAX_VPK_ENTRY {
                    return Err(format!("{}: entry {safe_str} exceeds size limit ({length})", ap.display()));
                }
                file.seek(SeekFrom::Start(e.offset as u64)).map_err(|err| err.to_string())?;
                let mut buf = vec![0u8; length];
                file.read_exact(&mut buf).map_err(|err| err.to_string())?;
                bytes.extend_from_slice(&buf);
            }
        }
        out.push((safe_str, bytes));
        Ok(())
    })?;
    Ok(out)
}

/// A decoded or still-encoded icon.
pub enum IconImage {
    /// PNG/JPEG file bytes, decode with the `image` crate.
    Encoded(Vec<u8>),
    /// Straight RGBA8 pixels.
    Rgba { width: usize, height: usize, pixels: Vec<u8> },
}

// Source 2 texture formats we can read (VTEX_FORMAT_*).
const FMT_DXT1: u8 = 1;
const FMT_DXT5: u8 = 2;
const FMT_RGBA8888: u8 = 4;
const FMT_BGRA8888: u8 = 28;
const FMT_JPEG_RGBA8888: u8 = 15;
const FMT_PNG_RGBA8888: u8 = 16;
const FMT_JPEG_DXT5: u8 = 17;
const FMT_PNG_DXT5: u8 = 18;

/// Reads a compiled `.vtex_c`: embedded PNG/JPEG, or raw DXT1/DXT5/RGBA8888 pixels
/// (largest mip). Returns None for formats we do not decode (BC7, HDR, ...).
fn decode_vtex(blob: &[u8]) -> Option<IconImage> {
    let u16_at = |p: usize| blob.get(p..p.checked_add(2)?).map(|b| u16::from_le_bytes([b[0], b[1]]));
    let u32_at = |p: usize| blob.get(p..p.checked_add(4)?).map(|b| u32::from_le_bytes([b[0], b[1], b[2], b[3]]));

    // Resource header: file size, header version, version, block offset, block count.
    let data_start = u32_at(0)? as usize;
    let block_table = 8usize.checked_add(u32_at(8)? as usize)?;
    let block_count = u32_at(12)? as usize;
    let data_block = (0..block_count.min(32)).find_map(|i| {
        let entry = block_table.checked_add(i * 12)?;
        (blob.get(entry..entry.checked_add(4)?)? == b"DATA")
            .then(|| entry.checked_add(4)?.checked_add(u32_at(entry + 4)? as usize))
            .flatten()
    })?;

    let width = u16_at(data_block.checked_add(20)?)? as usize;
    let height = u16_at(data_block.checked_add(22)?)? as usize;
    let format = *blob.get(data_block.checked_add(26)?)?;
    let mips = (*blob.get(data_block.checked_add(27)?)?).clamp(1, 16) as usize;

    match format {
        FMT_PNG_RGBA8888 | FMT_PNG_DXT5 => extract_png(blob).map(IconImage::Encoded),
        FMT_JPEG_RGBA8888 | FMT_JPEG_DXT5 => extract_jpeg(blob).map(IconImage::Encoded),
        FMT_DXT1 | FMT_DXT5 | FMT_RGBA8888 | FMT_BGRA8888 => {
            if width == 0 || height == 0 || width > 4096 || height > 4096 {
                return None;
            }
            let size_of = |w: usize, h: usize| match format {
                FMT_RGBA8888 | FMT_BGRA8888 => w * h * 4,
                FMT_DXT1 => w.div_ceil(4) * h.div_ceil(4) * 8,
                _ => w.div_ceil(4) * h.div_ceil(4) * 16,
            };
            // Mips are stored smallest first, so the full-size image comes last.
            let total: usize = (0..mips)
                .map(|m| size_of((width >> m).max(1), (height >> m).max(1)))
                .sum();
            let pixels = blob.get(data_start..data_start + total)?;
            let top = &pixels[total - size_of(width, height)..];
            let mut rgba = match format {
                FMT_RGBA8888 | FMT_BGRA8888 => top.to_vec(),
                FMT_DXT1 => decode_bc(top, width, height, false),
                _ => decode_bc(top, width, height, true),
            };
            if format==FMT_BGRA8888 {
                for pixel in rgba.chunks_exact_mut(4) { pixel.swap(0,2); }
            }
            // Icons are padded to a power of two: prefer the stored display size,
            // else drop transparent rows (checked before YCoCg makes alpha opaque).
            let shown = display_height(blob, data_block).filter(|&h| h > 0 && h <= height);
            let shown = shown.unwrap_or_else(|| visible_height(&rgba, width, height));
            // Many UI icons are "YCoCg DXT5"; the texture compiler notes it in the header.
            if format == FMT_DXT5 && find(&blob[..data_start.min(blob.len())], b"YCoCg").is_some() {
                ycocg_to_rgb(&mut rgba);
            }
            let height = shown;
            Some(IconImage::Rgba {
                width,
                height,
                pixels: rgba[..width * height * 4].to_vec(),
            })
        }
        _ => None,
    }
}

/// Visible height from the texture's extra data (type 3: u16 width at +2, height at +4).
fn display_height(blob: &[u8], data_block: usize) -> Option<usize> {
    let u16_at = |p: usize| blob.get(p..p + 2).map(|b| u16::from_le_bytes([b[0], b[1]]));
    let u32_at = |p: usize| blob.get(p..p + 4).map(|b| u32::from_le_bytes([b[0], b[1], b[2], b[3]]));
    let field = data_block + 32;
    let table = field + u32_at(field)? as usize;
    let count = u32_at(field + 4)? as usize;
    (0..count.min(16)).find_map(|i| {
        let e = table + i * 12;
        if u32_at(e)? != 3 {
            return None;
        }
        let start = e + 4 + u32_at(e + 4)? as usize;
        u16_at(start + 4).map(|h| h as usize)
    })
}

/// Scaled YCoCg stored as R = Co, G = Cg, B = scale, A = Y (J.M.P. van Waveren, 2007).
/// The result is opaque.
fn ycocg_to_rgb(rgba: &mut [u8]) {
    for p in rgba.chunks_exact_mut(4) {
        let scale = p[2] as f32 / 8.0 + 1.0;
        let co = (p[0] as f32 - 128.0) / 255.0 / scale;
        let cg = (p[1] as f32 - 128.0) / 255.0 / scale;
        let y = p[3] as f32 / 255.0;
        let to_u8 = |v: f32| (v.clamp(0.0, 1.0) * 255.0).round() as u8;
        p[0] = to_u8(y + co - cg);
        p[1] = to_u8(y + cg);
        p[2] = to_u8(y - co - cg);
        p[3] = 255;
    }
}

/// Icons are padded to a power of two; drop fully transparent rows at the bottom.
fn visible_height(rgba: &[u8], width: usize, height: usize) -> usize {
    (1..=height)
        .rev()
        .find(|&y| rgba[(y - 1) * width * 4..y * width * 4].chunks_exact(4).any(|p| p[3] > 8))
        .unwrap_or(height)
}

fn extract_jpeg(blob: &[u8]) -> Option<Vec<u8>> {
    let start = find(blob, &[0xFF, 0xD8, 0xFF])?;
    let tail = &blob[start..];
    let end = tail.windows(2).rposition(|w| w == [0xFF, 0xD9]).map(|i| i + 2).unwrap_or(tail.len());
    Some(tail[..end].to_vec())
}

/// RGB565 -> RGB888
fn rgb565(c: u16) -> [u8; 3] {
    let r = ((c >> 11) & 31) as u32;
    let g = ((c >> 5) & 63) as u32;
    let b = (c & 31) as u32;
    [(r * 255 / 31) as u8, (g * 255 / 63) as u8, (b * 255 / 31) as u8]
}

/// Decodes DXT1 (BC1) or DXT5 (BC3) blocks into RGBA8.
pub(crate) fn decode_bc(data: &[u8], width: usize, height: usize, dxt5: bool) -> Vec<u8> {
    if width == 0 || height == 0 {
        return Vec::new();
    }
    let mut out = vec![0u8; width.saturating_mul(height).saturating_mul(4)];
    let block_size = if dxt5 { 16 } else { 8 };
    let bw = width.div_ceil(4);
    for (bi, block) in data.chunks_exact(block_size).enumerate() {
        let (bx, by) = (bi % bw * 4, bi / bw * 4);
        if by >= height {
            break;
        }
        let (alpha, color) = if dxt5 { block.split_at(8) } else { (&block[..0], block) };

        // alpha palette (BC3)
        let mut alphas = [255u8; 16];
        if dxt5 {
            let (a0, a1) = (alpha[0] as u32, alpha[1] as u32);
            let mut pal = [0u32; 8];
            pal[0] = a0;
            pal[1] = a1;
            if a0 > a1 {
                for i in 1..7 {
                    pal[i + 1] = ((7 - i as u32) * a0 + i as u32 * a1) / 7;
                }
            } else {
                for i in 1..5 {
                    pal[i + 1] = ((5 - i as u32) * a0 + i as u32 * a1) / 5;
                }
                pal[6] = 0;
                pal[7] = 255;
            }
            let bits = alpha[2..8].iter().rev().fold(0u64, |acc, &b| (acc << 8) | b as u64);
            for (i, a) in alphas.iter_mut().enumerate() {
                *a = pal[((bits >> (3 * i)) & 7) as usize] as u8;
            }
        }

        // colour palette (BC1)
        let c0 = u16::from_le_bytes([color[0], color[1]]);
        let c1 = u16::from_le_bytes([color[2], color[3]]);
        let (p0, p1) = (rgb565(c0), rgb565(c1));
        let mix = |a: u8, b: u8, wa: u32, wb: u32| ((a as u32 * wa + b as u32 * wb) / (wa + wb)) as u8;
        let mut pal = [[0u8; 4]; 4];
        pal[0] = [p0[0], p0[1], p0[2], 255];
        pal[1] = [p1[0], p1[1], p1[2], 255];
        if c0 > c1 || dxt5 {
            pal[2] = [mix(p0[0], p1[0], 2, 1), mix(p0[1], p1[1], 2, 1), mix(p0[2], p1[2], 2, 1), 255];
            pal[3] = [mix(p0[0], p1[0], 1, 2), mix(p0[1], p1[1], 1, 2), mix(p0[2], p1[2], 1, 2), 255];
        } else {
            pal[2] = [mix(p0[0], p1[0], 1, 1), mix(p0[1], p1[1], 1, 1), mix(p0[2], p1[2], 1, 1), 255];
            pal[3] = [0, 0, 0, 0];
        }
        let idx = u32::from_le_bytes([color[4], color[5], color[6], color[7]]);

        for py in 0..4 {
            for px in 0..4 {
                let (x, y) = (bx + px, by + py);
                if x >= width || y >= height {
                    continue;
                }
                let i = py * 4 + px;
                let mut p = pal[((idx >> (2 * i)) & 3) as usize];
                if dxt5 {
                    p[3] = alphas[i];
                }
                let o = (y * width + x) * 4;
                out[o..o + 4].copy_from_slice(&p);
            }
        }
    }
    out
}

/// Cuts the embedded PNG (signature .. IEND chunk) out of a resource blob by walking PNG chunks.
fn extract_png(blob: &[u8]) -> Option<Vec<u8>> {
    let start = find(blob, PNG_MAGIC)?;
    let tail = &blob[start..];
    let mut pos = PNG_MAGIC.len();
    while pos + 12 <= tail.len() {
        let len = u32::from_be_bytes([tail[pos], tail[pos + 1], tail[pos + 2], tail[pos + 3]]) as usize;
        let kind = &tail[pos + 4..pos + 8];
        let next = pos.checked_add(12)?.checked_add(len)?;
        if next > tail.len() {
            break;
        }
        pos = next;
        if kind == b"IEND" {
            return Some(tail[..pos].to_vec());
        }
    }
    let end = find(tail, b"IEND").map(|i| i + 8).unwrap_or(tail.len());
    Some(tail[..end.min(tail.len())].to_vec())
}

fn find(hay: &[u8], needle: &[u8]) -> Option<usize> {
    hay.windows(needle.len()).position(|w| w == needle)
}

/// `<Dota>/game/dota` derived from the configured `dota2.exe` path.
pub fn game_dir_from_exe(dota_exe: &str) -> Option<PathBuf> {
    let exe = Path::new(dota_exe);
    // dota2.exe lives in <Dota>/game/bin/win64
    let game = exe.parent()?.parent()?.parent()?;
    let dir = game.join("dota");
    dir.join("pak01_dir.vpk").is_file().then_some(dir)
}


// ---------------------------------------------------------------- writer

/// Writes a single-file VPK v2 (`<name>_dir.vpk` with all data inline).
/// `files` are (path inside the pak, bytes); paths use '/' and are lower-cased.
/// Source 2 mounts the v2 layout (28-byte header); v1 also loads, but v2 is
/// what the engine itself writes, so stick to it.
pub fn write_vpk(path: &Path, files: &[(String, Vec<u8>)]) -> Result<(), String> {
    use std::collections::BTreeMap;

    // ext -> dir -> [(name, file index)]
    let mut tree: BTreeMap<String, BTreeMap<String, Vec<(String, usize)>>> = BTreeMap::new();
    for (i, (p, _)) in files.iter().enumerate() {
        let norm = p.replace('\\', "/").trim_start_matches('/').to_lowercase();
        let (dir, file) = match norm.rsplit_once('/') {
            Some((d, f)) => (d.to_string(), f.to_string()),
            None => (" ".to_string(), norm.clone()),
        };
        let (name, ext) = match file.rsplit_once('.') {
            Some((n, e)) => (n.to_string(), e.to_string()),
            None => (file.clone(), " ".to_string()),
        };
        if name.is_empty() {
            return Err(format!("bad path in pak: {p}"));
        }
        tree.entry(ext).or_default().entry(dir).or_default().push((name, i));
    }

    let mut dir_bytes: Vec<u8> = Vec::new();
    let mut data: Vec<u8> = Vec::new();
    let put_str = |buf: &mut Vec<u8>, s: &str| {
        buf.extend_from_slice(s.as_bytes());
        buf.push(0);
    };
    for (ext, dirs) in &tree {
        put_str(&mut dir_bytes, ext);
        for (dir, entries) in dirs {
            put_str(&mut dir_bytes, dir);
            for (name, idx) in entries {
                let bytes = &files[*idx].1;
                put_str(&mut dir_bytes, name);
                dir_bytes.extend_from_slice(&crc32(bytes).to_le_bytes());
                dir_bytes.extend_from_slice(&0u16.to_le_bytes()); // preload bytes
                dir_bytes.extend_from_slice(&DIR_ARCHIVE.to_le_bytes());
                dir_bytes.extend_from_slice(&(data.len() as u32).to_le_bytes());
                dir_bytes.extend_from_slice(&(bytes.len() as u32).to_le_bytes());
                dir_bytes.extend_from_slice(&0xFFFFu16.to_le_bytes());
                data.extend_from_slice(bytes);
            }
            dir_bytes.push(0);
        }
        dir_bytes.push(0);
    }
    dir_bytes.push(0);

    let mut out = Vec::with_capacity(28 + dir_bytes.len() + data.len());
    out.extend_from_slice(&SIGNATURE.to_le_bytes());
    out.extend_from_slice(&2u32.to_le_bytes()); // version 2
    out.extend_from_slice(&(dir_bytes.len() as u32).to_le_bytes());
    out.extend_from_slice(&(data.len() as u32).to_le_bytes()); // file data section size
    out.extend_from_slice(&0u32.to_le_bytes()); // archive MD5 section (absent)
    out.extend_from_slice(&0u32.to_le_bytes()); // other MD5 section (absent)
    out.extend_from_slice(&0u32.to_le_bytes()); // signature section (absent)
    out.extend_from_slice(&dir_bytes);
    out.extend_from_slice(&data);
    std::fs::write(path, out).map_err(|e| format!("cannot write {}: {e}", path.display()))
}

const fn make_crc32_table() -> [u32; 256] {
    let mut table = [0u32; 256];
    let mut i = 0usize;
    while i < 256 {
        let mut crc = i as u32;
        let mut b = 0;
        while b < 8 {
            crc = if crc & 1 != 0 { (crc >> 1) ^ 0xEDB8_8320 } else { crc >> 1 };
            b += 1;
        }
        table[i] = crc;
        i += 1;
    }
    table
}

const CRC32_TABLE: [u32; 256] = make_crc32_table();

pub fn crc32(bytes: &[u8]) -> u32 {
    let mut crc = 0xFFFF_FFFFu32;
    for &b in bytes {
        crc = CRC32_TABLE[((crc ^ b as u32) & 0xFF) as usize] ^ (crc >> 8);
    }
    !crc
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn vpk_roundtrip_and_slip_rejection() {
        let dir = std::env::temp_dir().join(format!("dsl-vpk-test-{}", std::process::id()));
        let _ = std::fs::create_dir_all(&dir);
        let good = dir.join("good_dir.vpk");
        write_vpk(
            &good,
            &[("models/items/axe/test.vmdl_c".into(), b"hello-vpk".to_vec())],
        )
        .unwrap();
        let read = read_all(&good).unwrap();
        assert_eq!(read.len(), 1);
        assert_eq!(read[0].0, "models/items/axe/test.vmdl_c");
        assert_eq!(read[0].1, b"hello-vpk");

        let evil = dir.join("evil_dir.vpk");
        write_vpk(&evil, &[("../../evil.dll".into(), b"MZ".to_vec())]).unwrap();
        assert!(read_all(&evil).is_err());
        let _ = std::fs::remove_dir_all(&dir);
        assert_eq!(crc32(b"123456789"), 0xCBF4_3926);
    }

    #[test]
    fn decode_bc_and_png_chunk_walker_handle_edge_cases() {
        // Zero-dimension BC texture returns empty instead of dividing/panicking.
        assert!(decode_bc(&[0u8; 16], 0, 4, true).is_empty());
        assert!(decode_bc(&[0u8; 16], 4, 0, false).is_empty());

        // PNG containing literal "IEND" inside IDAT payload must extract full PNG up to real IEND chunk.
        let mut png = Vec::new();
        png.extend_from_slice(b"\x89PNG\r\n\x1a\n");
        let idat_payload = b"xxIENDyyyy";
        png.extend_from_slice(&(idat_payload.len() as u32).to_be_bytes());
        png.extend_from_slice(b"IDAT");
        png.extend_from_slice(idat_payload);
        png.extend_from_slice(&[0u8; 4]); // CRC placeholder
        png.extend_from_slice(&0u32.to_be_bytes());
        png.extend_from_slice(b"IEND");
        png.extend_from_slice(&[0xAE, 0x42, 0x60, 0x82]);

        let mut wrapper = b"prefix".to_vec();
        wrapper.extend_from_slice(&png);
        wrapper.extend_from_slice(b"trailing");
        assert_eq!(extract_png(&wrapper), Some(png));
    }
}
