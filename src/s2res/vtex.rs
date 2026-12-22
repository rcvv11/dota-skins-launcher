use super::*;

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
    fn default() -> Self {
        Self {
            uv: [0.0, 0.0, 1.0, 1.0],
            next_uv: [0.0, 0.0, 1.0, 1.0],
            blend: 0.0,
        }
    }
}

impl SpriteSheet {
    pub fn new(frames: Vec<SpriteFrame>, clamp: bool) -> Self {
        let sum: f32 = frames
            .iter()
            .map(|f| {
                if f.duration.is_finite() && f.duration > 0.0 {
                    f.duration
                } else {
                    0.0
                }
            })
            .sum();
        let total_duration = if sum.is_finite() { sum } else { 0.0 };
        Self {
            frames,
            clamp,
            total_duration,
        }
    }

    /// Sample authored frame durations; keep UVs in the original full-resolution texture.
    pub fn sample(&self, phase: f32, interpolate: bool) -> SpriteSample {
        if self.frames.is_empty() {
            return SpriteSample::default();
        }
        let total = self.total_duration;
        if !total.is_finite() || total <= 0.0 || !phase.is_finite() {
            let uv = self.frames[0].uv;
            return SpriteSample {
                uv,
                next_uv: uv,
                blend: 0.0,
            };
        }
        let phase = if self.clamp {
            phase.clamp(0.0, 1.0)
        } else {
            phase.rem_euclid(1.0)
        };
        let mut time = phase * total;
        for (i, frame) in self.frames.iter().enumerate() {
            let dur = if frame.duration.is_finite() && frame.duration > 0.0 {
                frame.duration
            } else {
                0.0
            };
            if time < dur || i + 1 == self.frames.len() {
                let next = if i + 1 < self.frames.len() {
                    i + 1
                } else if self.clamp {
                    i
                } else {
                    0
                };
                return SpriteSample {
                    uv: frame.uv,
                    next_uv: self.frames[next].uv,
                    blend: if interpolate && dur > 0.0 {
                        (time / dur).clamp(0.0, 1.0)
                    } else {
                        0.0
                    },
                };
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
    pub faces: [Vec<u8>; 6],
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
    let res = ResourceBlocks::parse(blob)?;
    let data = res.get(b"DATA")?;
    if rd_u16(data, 2)? & 0x10 == 0 || rd_u16(data, 24)? != 1 {
        return None;
    }
    let size = rd_u16(data, 20)? as usize;
    if size == 0 || size > 1024 || !size.is_power_of_two() || rd_u16(data, 22)? as usize != size {
        return None;
    }
    let format = *data.get(26)?;
    if !matches!(format, FMT_DXT1 | FMT_DXT5 | FMT_RGBA8888) {
        return None;
    }
    let levels = *data.get(27)? as usize;
    if levels == 0 || levels > size.ilog2() as usize + 1 {
        return None;
    }
    let mut compressed = None;
    let table = 32usize.checked_add(rd_u32(data, 32)? as usize)?;
    let count = rd_u32(data, 36)? as usize;
    if count > 16 {
        return None;
    }
    for i in 0..count {
        let entry = table + i * 12;
        if rd_u32(data, entry)? != 4 {
            continue;
        }
        let start = (entry + 4).checked_add(rd_u32(data, entry + 4)? as usize)?;
        let end = start.checked_add(rd_u32(data, entry + 8)? as usize)?;
        let extra = data.get(start..end)?;
        let method = rd_u32(extra, 0)?;
        if method == 0 {
            continue;
        }
        if method > 2 {
            return None;
        }
        if rd_u32(extra, 8)? as usize != levels {
            return None;
        }
        let sizes_start = 4usize.checked_add(rd_u32(extra, 4)? as usize)?;
        let sizes = (0..levels)
            .map(|m| rd_u32(extra, sizes_start + m * 4).map(|v| v as usize))
            .collect::<Option<Vec<_>>>()?;
        compressed = Some((method, sizes));
    }
    let mut cursor = res.data_start;
    let mut mips = Vec::with_capacity(levels);
    // VTEX stores the smallest mip first, six consecutive faces per mip.
    for level in (0..levels).rev() {
        let dim = (size >> level).max(1);
        let face_bytes = match format {
            FMT_RGBA8888 => dim * dim * 4,
            FMT_DXT1 => dim.div_ceil(4) * dim.div_ceil(4) * 8,
            _ => dim.div_ceil(4) * dim.div_ceil(4) * 16,
        };
        let raw_len = face_bytes * 6;
        let stored = compressed
            .as_ref()
            .map(|(_, sizes)| sizes[level].min(raw_len))
            .unwrap_or(raw_len);
        if stored == 0 {
            return None;
        }
        let end = cursor.checked_add(stored)?;
        let bytes = blob.get(cursor..end)?;
        let decoded;
        let bytes = if stored < raw_len {
            decoded = decode_texture_mip(bytes, raw_len, compressed.as_ref()?.0)?;
            &decoded[..]
        } else {
            bytes
        };
        let mut faces = Vec::with_capacity(6);
        for face in bytes.chunks_exact(face_bytes) {
            faces.push(match format {
                FMT_RGBA8888 => face.to_vec(),
                FMT_DXT1 => crate::vpk::decode_bc(face, dim, dim, false),
                _ => crate::vpk::decode_bc(face, dim, dim, true),
            });
        }
        mips.push(NativeCubeMip {
            size: dim,
            faces: faces.try_into().ok()?,
        });
        cursor = end;
    }
    mips.reverse();
    Some(NativeCubemap { mips })
}

pub(super) fn decode_texture_mip(bytes: &[u8], raw_len: usize, method: u32) -> Option<Vec<u8>> {
    let result = match method {
        1 => lz4_decompress(bytes, raw_len)?,
        2 => zstd_decompress(bytes, raw_len)?,
        _ => return None,
    };
    (result.len() == raw_len).then_some(result)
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

pub(super) type VtexTopMip<'a> = (usize, usize, Vec<u8>, Option<&'a [u8]>);

pub(super) fn decode_vtex_top_mip(blob: &[u8]) -> Option<VtexTopMip<'_>> {
    let res = ResourceBlocks::parse(blob)?;
    let data = res.get(b"DATA")?;
    if data.len() < 40 {
        return None;
    }
    if rd_u16(data, 2)? & 0x10 != 0 || rd_u16(data, 24)? > 1 {
        return None;
    }
    let width = rd_u16(data, 20)? as usize;
    let height = rd_u16(data, 22)? as usize;
    let format = *data.get(26)?;
    let mips = (*data.get(27)?).max(1) as usize;
    let extra_off = rd_u32(data, 32)? as usize;
    let extra_cnt = rd_u32(data, 36)? as usize;

    // VTEX extra data: 2 = SHEET, 4 = COMPRESSED_MIP_SIZE, 5 = CUBEMAP_RADIANCE_SH.
    let mut sheet_bytes: Option<&[u8]> = None;
    let mut comp_mip_sizes: Option<(u32, Vec<usize>)> = None;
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
                let sizes_start = 4usize.checked_add(rd_u32(eb, 4)? as usize)?;
                if flag > 2 {
                    return None;
                }
                if flag != 0 && cnt == mips && sizes_start.checked_add(cnt * 4)? <= eb.len() {
                    let mut sizes = Vec::with_capacity(cnt);
                    for m in 0..cnt {
                        sizes.push(rd_u32(eb, sizes_start + m * 4)? as usize);
                    }
                    comp_mip_sizes = Some((flag, sizes));
                } else if flag != 0 {
                    return None;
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
            decode_embedded_image(&data[start..], image::ImageFormat::Png)?
        }
        FMT_JPEG_RGBA8888 | FMT_JPEG_DXT5 => {
            let data = blob.get(res.data_start..)?;
            let start = find_bytes(data, &[0xFF, 0xD8, 0xFF])?;
            decode_embedded_image(&data[start..], image::ImageFormat::Jpeg)?
        }
        FMT_DXT1 | FMT_DXT5 | FMT_RGBA8888 | FMT_BGRA8888 => {
            if width == 0 || height == 0 || width > 4096 || height > 4096 {
                return None;
            }
            if mips > width.max(height).ilog2() as usize + 1 {
                return None;
            }
            let size_of = |w: usize, h: usize| match format {
                FMT_RGBA8888 | FMT_BGRA8888 => w * h * 4,
                FMT_DXT1 => w.div_ceil(4) * h.div_ceil(4) * 8,
                _ => w.div_ceil(4) * h.div_ceil(4) * 16,
            };
            let top_uncomp_size = size_of(width, height);
            let top_bytes: Vec<u8> = if let Some((method, mut csizes)) = comp_mip_sizes {
                for (m, size) in csizes.iter_mut().enumerate() {
                    *size = (*size).min(size_of((width >> m).max(1), (height >> m).max(1)));
                    if *size == 0 {
                        return None;
                    }
                }
                let comp_top = *csizes.first()?;
                let total_comp: usize = csizes.iter().try_fold(0usize, |a, &b| a.checked_add(b))?;
                let payload_end = res.data_start.checked_add(total_comp)?;
                let payload = blob.get(res.data_start..payload_end)?;
                let raw_top = &payload[total_comp.checked_sub(comp_top)?..];
                if comp_top == top_uncomp_size {
                    raw_top.to_vec()
                } else {
                    decode_texture_mip(raw_top, top_uncomp_size, method)?
                }
            } else {
                let total: usize = (0..mips).try_fold(0usize, |a, m| {
                    a.checked_add(size_of((width >> m).max(1), (height >> m).max(1)))
                })?;
                let payload_end = res.data_start.checked_add(total)?;
                let payload = blob.get(res.data_start..payload_end)?;
                payload[total.checked_sub(top_uncomp_size)?..].to_vec()
            };

            let rgba = match format {
                FMT_RGBA8888 => top_bytes,
                FMT_BGRA8888 => {
                    let mut out = top_bytes;
                    for px in out.as_chunks_mut::<4>().0 {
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
pub(super) fn parse_sheet_sequences(sh: &[u8]) -> Option<Vec<(i32, SpriteSheet)>> {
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
        let clamp = *sh.get(base + 4)? != 0;
        let fstart = (base + 8).checked_add(foff)?;
        if fcnt > 16384 || fcnt > sh.len().saturating_sub(fstart) / 12 {
            return None;
        }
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
            if !duration.is_finite() || duration < 0.0 {
                return None;
            }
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

pub(super) fn select_sheet_sequence(
    sequences: &[(i32, SpriteSheet)],
    want_seq: i32,
) -> Option<&SpriteSheet> {
    sequences
        .iter()
        .find(|(id, _)| *id == want_seq)
        .or_else(|| sequences.iter().find(|(id, _)| *id == 0))
        .or_else(|| sequences.first())
        .map(|(_, sheet)| sheet)
}

fn decode_embedded_image(bytes: &[u8], fmt: image::ImageFormat) -> Option<(usize, usize, Vec<u8>)> {
    let mut reader = image::ImageReader::with_format(std::io::Cursor::new(bytes), fmt);
    let mut limits = image::Limits::default();
    limits.max_image_width = Some(4096);
    limits.max_image_height = Some(4096);
    reader.limits(limits);
    let img = reader.decode().ok()?.to_rgba8();
    let (iw, ih) = img.dimensions();
    if iw == 0 || ih == 0 || iw > 4096 || ih > 4096 {
        return None;
    }
    Some((iw as usize, ih as usize, img.into_raw()))
}

// ---------------------------------------------------------------- Binary & path helpers
