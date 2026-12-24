use super::*;

pub(super) struct LaneReader<'a> {
    pub(super) bytes: &'a [u8],
    pub(super) b_pos: usize,
    pub(super) shorts: &'a [u8],
    pub(super) s_pos: usize,
    pub(super) ints: &'a [u8],
    pub(super) i_pos: usize,
    pub(super) doubles: &'a [u8],
    pub(super) d_pos: usize,
}

impl<'a> LaneReader<'a> {
    pub(super) fn byte(&mut self) -> Option<u8> {
        let v = *self.bytes.get(self.b_pos)?;
        self.b_pos += 1;
        Some(v)
    }
    pub(super) fn i16(&mut self) -> Option<i16> {
        let v = rd_i16(self.shorts, self.s_pos)?;
        self.s_pos += 2;
        Some(v)
    }
    pub(super) fn u16(&mut self) -> Option<u16> {
        let v = rd_u16(self.shorts, self.s_pos)?;
        self.s_pos += 2;
        Some(v)
    }
    pub(super) fn i32(&mut self) -> Option<i32> {
        let v = rd_i32(self.ints, self.i_pos)?;
        self.i_pos += 4;
        Some(v)
    }
    pub(super) fn u32(&mut self) -> Option<u32> {
        let v = rd_u32(self.ints, self.i_pos)?;
        self.i_pos += 4;
        Some(v)
    }
    pub(super) fn f32(&mut self) -> Option<f32> {
        let v = rd_f32(self.ints, self.i_pos)?;
        self.i_pos += 4;
        Some(v)
    }
    pub(super) fn i64(&mut self) -> Option<i64> {
        let v = rd_i64(self.doubles, self.d_pos)?;
        self.d_pos += 8;
        Some(v)
    }
    pub(super) fn u64(&mut self) -> Option<u64> {
        let v = rd_u64(self.doubles, self.d_pos)?;
        self.d_pos += 8;
        Some(v)
    }
    pub(super) fn f64(&mut self) -> Option<f64> {
        let v = rd_f64(self.doubles, self.d_pos)?;
        self.d_pos += 8;
        Some(v)
    }
}

pub(super) const MAX_KV3_NODES: usize = 4_000_000;

pub(super) struct Kv3Reader<'a> {
    pub(super) version: u8,
    pub(super) main: LaneReader<'a>,
    pub(super) aux: Option<LaneReader<'a>>,
    pub(super) obj_lens: &'a [u8],
    pub(super) obj_pos: usize,
    pub(super) types: &'a [u8],
    pub(super) t_pos: usize,
    pub(super) strings: Vec<String>,
    pub(super) blocks: Vec<Vec<u8>>,
    pub(super) block_idx: usize,
    pub(super) nodes_left: usize,
}

impl<'a> Kv3Reader<'a> {
    pub(super) fn next_type(&mut self) -> Option<u8> {
        let raw = *self.types.get(self.t_pos)?;
        self.t_pos += 1;
        let ty = raw & 0x7F;
        if (raw & 0x80) != 0 {
            // Skip type flag byte (e.g. `resource:` = 1, `deferred_resource:` = 2).
            self.t_pos = self.t_pos.checked_add(1)?;
        }
        Some(ty)
    }

    pub(super) fn read_string(&mut self, use_aux: bool) -> Option<String> {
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

    pub(super) fn read_value(&mut self, depth: u32) -> Option<Kv3> {
        if depth > 64 {
            return None;
        }
        let ty = self.next_type()?;
        self.read_typed(ty, false, depth)
    }

    pub(super) fn read_typed(&mut self, ty: u8, use_aux: bool, depth: u32) -> Option<Kv3> {
        if depth > 64 || self.nodes_left == 0 {
            return None;
        }
        self.nodes_left -= 1;
        match ty {
            1 => Some(Kv3::Null),
            2 => {
                let b = if use_aux {
                    self.aux.as_mut()?.byte()?
                } else {
                    self.main.byte()?
                };
                Some(Kv3::Bool(b != 0))
            }
            3 => {
                let v = if use_aux {
                    self.aux.as_mut()?.i64()?
                } else {
                    self.main.i64()?
                };
                Some(Kv3::Int(v))
            }
            4 => {
                let v = if use_aux {
                    self.aux.as_mut()?.u64()?
                } else {
                    self.main.u64()?
                };
                Some(Kv3::UInt(v))
            }
            5 => {
                let v = if use_aux {
                    self.aux.as_mut()?.f64()?
                } else {
                    self.main.f64()?
                };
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
                    let data = self
                        .blocks
                        .get_mut(idx)
                        .map(std::mem::take)
                        .unwrap_or_default();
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
                let v = if use_aux {
                    self.aux.as_mut()?.i32()?
                } else {
                    self.main.i32()?
                };
                Some(Kv3::Num(v as f64))
            }
            12 => {
                let v = if use_aux {
                    self.aux.as_mut()?.u32()?
                } else {
                    self.main.u32()?
                };
                Some(Kv3::Num(v as f64))
            }
            13 => Some(Kv3::Bool(true)),
            14 => Some(Kv3::Bool(false)),
            15 => Some(Kv3::Num(0.0)),
            16 => Some(Kv3::Num(1.0)),
            17 => Some(Kv3::Num(0.0)),
            18 => Some(Kv3::Num(1.0)),
            19 => {
                let v = if use_aux {
                    self.aux.as_mut()?.f32()?
                } else {
                    self.main.f32()?
                };
                Some(Kv3::Num(v as f64))
            }
            20 => {
                let v = if use_aux {
                    self.aux.as_mut()?.i16()?
                } else {
                    self.main.i16()?
                };
                Some(Kv3::Num(v as f64))
            }
            21 => {
                let v = if use_aux {
                    self.aux.as_mut()?.u16()?
                } else {
                    self.main.u16()?
                };
                Some(Kv3::Num(v as f64))
            }
            22 => {
                let v = if use_aux {
                    self.aux.as_mut()?.byte()? as i8
                } else {
                    self.main.byte()? as i8
                };
                Some(Kv3::Num(v as f64))
            }
            23 => {
                let v = if use_aux {
                    self.aux.as_mut()?.byte()?
                } else {
                    self.main.byte()?
                };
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

pub(super) fn fill_kv3_blobs(v: &mut Kv3, blobs: &mut Vec<Vec<u8>>, idx: &mut usize) {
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
