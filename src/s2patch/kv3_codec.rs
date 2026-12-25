//! Lossless typed Source 2 Binary KV3 reader (v0–v5) and uncompressed KV3 v4 writer.
//!
//! Unlike `crate::kv3::Kv3` (which collapses integer/float widths and strips type flags
//! for read-only 3D preview), `Kv3Doc` preserves:
//! - the 16-byte KV3 format GUID,
//! - exact value type tags (`i8/u8/i16/u16/i32/u32/f32/i64/u64/f64/bool/str/blob`),
//! - per-node type flags (`resource:` = 1, `deferred_resource:` = 2, etc.),
//! - typed-array element types and flags (`TypedArr`).

use std::collections::HashMap;

use crate::s2res::{
    lz4_decompress, rd_u16, rd_u32, rd_u64, read_cstr, valve_block_decompress, zstd_decompress,
};

const KV3_MAGIC_V0: u32 = 0x0356_4B56; // "VKV\x03"
const KV3_MAGIC_V1: u32 = 0x4B56_3301;
const KV3_MAGIC_V2: u32 = 0x4B56_3302;
const KV3_MAGIC_V3: u32 = 0x4B56_3303;
const KV3_MAGIC_V4: u32 = 0x4B56_3304;
const KV3_MAGIC_V5: u32 = 0x4B56_3305;

const VKV3_ENC_BLOCK: [u8; 16] = [
    0x46, 0x1A, 0x79, 0x95, 0xBC, 0x95, 0x6C, 0x4F, 0xA7, 0x0B, 0x05, 0xBC, 0xA1, 0xB7, 0xDF, 0xD2,
];
const VKV3_ENC_LZ4: [u8; 16] = [
    0x8A, 0x34, 0x47, 0x68, 0xA1, 0x63, 0x5C, 0x4F, 0xA1, 0x97, 0x53, 0x80, 0x6F, 0xD9, 0xB1, 0x19,
];

/// Generic KV3 format GUID (`7412167c-06e9-4698-aff2-e63eb59037e7`).
#[cfg(test)]
pub const GENERIC_FORMAT_GUID: [u8; 16] = [
    0x7C, 0x16, 0x12, 0x74, 0xE9, 0x06, 0x98, 0x46, 0xAF, 0xF2, 0xE6, 0x3E, 0xB5, 0x90, 0x37, 0xE7,
];

/// KV3 type flag for `resource:"..."` strings.
pub const FLAG_RESOURCE: u8 = 1;

/// KV3 binary type IDs.
pub const TY_NULL: u8 = 1;
pub const TY_BOOL: u8 = 2;
pub const TY_INT64: u8 = 3;
pub const TY_UINT64: u8 = 4;
pub const TY_FLOAT64: u8 = 5;
pub const TY_STRING: u8 = 6;
pub const TY_BINARY_BLOB: u8 = 7;
pub const TY_ARRAY: u8 = 8;
pub const TY_OBJECT: u8 = 9;
pub const TY_ARRAY_TYPED: u8 = 10;
pub const TY_INT32: u8 = 11;
pub const TY_UINT32: u8 = 12;
pub const TY_BOOL_TRUE: u8 = 13;
pub const TY_BOOL_FALSE: u8 = 14;
pub const TY_INT64_ZERO: u8 = 15;
pub const TY_INT64_ONE: u8 = 16;
pub const TY_FLOAT64_ZERO: u8 = 17;
pub const TY_FLOAT64_ONE: u8 = 18;
pub const TY_FLOAT32: u8 = 19;
pub const TY_INT16: u8 = 20;
pub const TY_UINT16: u8 = 21;
pub const TY_INT8: u8 = 22;
pub const TY_UINT8: u8 = 23;
pub const TY_ARRAY_TYPED_BYTE_LEN: u8 = 24;
pub const TY_ARRAY_TYPED_AUX: u8 = 25;
pub const TY_UINT32_ZERO: u8 = 26;
pub const TY_UINT32_ONE: u8 = 27;

const TRAILER: [u8; 4] = [0x00, 0xDD, 0xEE, 0xFF];
const MAX_ARRAY_LEN: usize = 4_000_000;
const MAX_NODES: usize = 4_000_000;

/// Full KV3 document preserving format GUID and root typed node.
#[derive(Clone, Debug, PartialEq)]
pub struct Kv3Doc {
    pub format_guid: [u8; 16],
    pub root: Kv3Node,
}

/// Typed KV3 node with preserved binary flag byte (`0` = none, `1` = `resource`, `2` = `resource_name`, ...).
#[derive(Clone, Debug, PartialEq)]
pub struct Kv3Node {
    pub flag: u8,
    pub val: Kv3Val,
}

#[derive(Clone, Debug, PartialEq)]
pub enum Kv3Val {
    Null,
    Bool(bool),
    Int8(i8),
    UInt8(u8),
    Int16(i16),
    UInt16(u16),
    Int32(i32),
    UInt32(u32),
    Int64(i64),
    UInt64(u64),
    Float32(f32),
    Float64(f64),
    Str(String),
    Blob(Vec<u8>),
    Arr(Vec<Kv3Node>),
    TypedArr {
        elem_ty: u8,
        elem_flag: u8,
        items: Vec<Kv3Node>,
    },
    Obj(Vec<(String, Kv3Node)>),
}

impl Kv3Node {
    pub fn plain(val: Kv3Val) -> Self {
        Self { flag: 0, val }
    }

    pub fn flagged(flag: u8, val: Kv3Val) -> Self {
        Self { flag, val }
    }

    pub fn str(s: impl Into<String>) -> Self {
        Self::plain(Kv3Val::Str(s.into()))
    }

    pub fn resource(s: impl Into<String>) -> Self {
        Self::flagged(FLAG_RESOURCE, Kv3Val::Str(s.into()))
    }

    pub fn i32(v: i32) -> Self {
        Self::plain(Kv3Val::Int32(v))
    }

    pub fn u32(v: u32) -> Self {
        Self::plain(Kv3Val::UInt32(v))
    }

    pub fn u64(v: u64) -> Self {
        Self::plain(Kv3Val::UInt64(v))
    }

    #[cfg(test)]
    pub fn f32(v: f32) -> Self {
        Self::plain(Kv3Val::Float32(v))
    }

    #[cfg(test)]
    pub fn bool(v: bool) -> Self {
        Self::plain(Kv3Val::Bool(v))
    }

    pub fn obj(entries: Vec<(String, Kv3Node)>) -> Self {
        Self::plain(Kv3Val::Obj(entries))
    }

    pub fn arr(items: Vec<Kv3Node>) -> Self {
        Self::plain(Kv3Val::Arr(items))
    }

    pub fn typed_arr(elem_ty: u8, elem_flag: u8, items: Vec<Kv3Node>) -> Self {
        Self::plain(Kv3Val::TypedArr {
            elem_ty,
            elem_flag,
            items,
        })
    }

    pub fn get(&self, key: &str) -> Option<&Kv3Node> {
        let Kv3Val::Obj(entries) = &self.val else {
            return None;
        };
        entries.iter().find(|(k, _)| k == key).map(|(_, v)| v)
    }

    pub fn get_mut(&mut self, key: &str) -> Option<&mut Kv3Node> {
        let Kv3Val::Obj(entries) = &mut self.val else {
            return None;
        };
        entries.iter_mut().find(|(k, _)| k == key).map(|(_, v)| v)
    }

    pub fn set_field(&mut self, key: impl Into<String>, value: Kv3Node) -> bool {
        let Kv3Val::Obj(entries) = &mut self.val else {
            return false;
        };
        let key = key.into();
        if let Some((_, existing)) = entries.iter_mut().find(|(k, _)| k == &key) {
            *existing = value;
        } else {
            entries.push((key, value));
        }
        true
    }

    pub fn as_str(&self) -> Option<&str> {
        match &self.val {
            Kv3Val::Str(s) => Some(s.as_str()),
            _ => None,
        }
    }

    pub fn as_i64(&self) -> Option<i64> {
        match self.val {
            Kv3Val::Int8(v) => Some(i64::from(v)),
            Kv3Val::UInt8(v) => Some(i64::from(v)),
            Kv3Val::Int16(v) => Some(i64::from(v)),
            Kv3Val::UInt16(v) => Some(i64::from(v)),
            Kv3Val::Int32(v) => Some(i64::from(v)),
            Kv3Val::UInt32(v) => Some(i64::from(v)),
            Kv3Val::Int64(v) => Some(v),
            Kv3Val::UInt64(v) => i64::try_from(v).ok(),
            _ => None,
        }
    }

    pub fn as_u64(&self) -> Option<u64> {
        match self.val {
            Kv3Val::UInt8(v) => Some(u64::from(v)),
            Kv3Val::UInt16(v) => Some(u64::from(v)),
            Kv3Val::UInt32(v) => Some(u64::from(v)),
            Kv3Val::UInt64(v) => Some(v),
            Kv3Val::Int8(v) => u64::try_from(v).ok(),
            Kv3Val::Int16(v) => u64::try_from(v).ok(),
            Kv3Val::Int32(v) => u64::try_from(v).ok(),
            Kv3Val::Int64(v) => u64::try_from(v).ok(),
            _ => None,
        }
    }

    /// Reads an integer bitmask, sign-extending negative signed values (e.g. `Int32(-1)` -> `u64::MAX`).
    pub fn as_u64_mask(&self) -> Option<u64> {
        match self.val {
            Kv3Val::UInt8(v) => Some(u64::from(v)),
            Kv3Val::UInt16(v) => Some(u64::from(v)),
            Kv3Val::UInt32(v) => Some(u64::from(v)),
            Kv3Val::UInt64(v) => Some(v),
            Kv3Val::Int8(v) => Some(i64::from(v) as u64),
            Kv3Val::Int16(v) => Some(i64::from(v) as u64),
            Kv3Val::Int32(v) => Some(i64::from(v) as u64),
            Kv3Val::Int64(v) => Some(v as u64),
            _ => None,
        }
    }

    pub fn as_f32(&self) -> Option<f32> {
        match self.val {
            Kv3Val::Float32(v) => Some(v),
            Kv3Val::Float64(v) => Some(v as f32),
            Kv3Val::Int32(v) => Some(v as f32),
            Kv3Val::UInt32(v) => Some(v as f32),
            Kv3Val::Int64(v) => Some(v as f32),
            Kv3Val::UInt64(v) => Some(v as f32),
            _ => None,
        }
    }

    pub fn as_items(&self) -> Option<&[Kv3Node]> {
        match &self.val {
            Kv3Val::Arr(a) | Kv3Val::TypedArr { items: a, .. } => Some(a.as_slice()),
            _ => None,
        }
    }

    pub fn as_items_mut(&mut self) -> Option<&mut Vec<Kv3Node>> {
        match &mut self.val {
            Kv3Val::Arr(a) | Kv3Val::TypedArr { items: a, .. } => Some(a),
            _ => None,
        }
    }

    /// Sets an unsigned bitmask/integer while preserving storage width when it fits without truncation.
    pub fn set_u64_preserving_type(&mut self, value: u64) {
        match &mut self.val {
            Kv3Val::UInt64(v) => *v = value,
            Kv3Val::Int64(v) => *v = value as i64,
            Kv3Val::UInt32(v) if value <= u64::from(u32::MAX) => *v = value as u32,
            Kv3Val::Int32(v) if value <= i32::MAX as u64 => *v = value as i32,
            Kv3Val::Int32(v) if value == u64::MAX => *v = -1,
            _ => self.val = Kv3Val::UInt64(value),
        }
    }

    /// Sets an integer value while preserving this node's existing integer storage width if possible.
    pub fn set_i32_preserving_type(&mut self, value: i32) {
        match &mut self.val {
            Kv3Val::Int32(v) => *v = value,
            Kv3Val::UInt32(v) => *v = value as u32,
            Kv3Val::Int16(v) => *v = value as i16,
            Kv3Val::UInt16(v) => *v = value as u16,
            Kv3Val::Int64(v) => *v = i64::from(value),
            Kv3Val::UInt64(v) => *v = value as u64,
            _ => self.val = Kv3Val::Int32(value),
        }
    }

    fn base_type_id(&self) -> u8 {
        match &self.val {
            Kv3Val::Null => TY_NULL,
            Kv3Val::Bool(_) => TY_BOOL,
            Kv3Val::Int8(_) => TY_INT8,
            Kv3Val::UInt8(_) => TY_UINT8,
            Kv3Val::Int16(_) => TY_INT16,
            Kv3Val::UInt16(_) => TY_UINT16,
            Kv3Val::Int32(_) => TY_INT32,
            Kv3Val::UInt32(_) => TY_UINT32,
            Kv3Val::Int64(_) => TY_INT64,
            Kv3Val::UInt64(_) => TY_UINT64,
            Kv3Val::Float32(_) => TY_FLOAT32,
            Kv3Val::Float64(_) => TY_FLOAT64,
            Kv3Val::Str(_) => TY_STRING,
            Kv3Val::Blob(_) => TY_BINARY_BLOB,
            Kv3Val::Arr(_) => TY_ARRAY,
            Kv3Val::TypedArr { items, .. } if items.is_empty() => TY_ARRAY,
            Kv3Val::TypedArr { .. } => TY_ARRAY_TYPED,
            Kv3Val::Obj(_) => TY_OBJECT,
        }
    }
}

impl Kv3Doc {
    /// Parses a binary KV3 block (v0–v5).
    pub fn parse(blob: &[u8]) -> Option<Self> {
        if blob.len() < 20 {
            return None;
        }
        let magic = rd_u32(blob, 0)?;
        match magic {
            KV3_MAGIC_V0 => parse_v0(blob),
            KV3_MAGIC_V1 => parse_v1_to_4(blob, 1),
            KV3_MAGIC_V2 => parse_v1_to_4(blob, 2),
            KV3_MAGIC_V3 => parse_v1_to_4(blob, 3),
            KV3_MAGIC_V4 => parse_v1_to_4(blob, 4),
            KV3_MAGIC_V5 => parse_v5(blob),
            _ => None,
        }
    }

    /// Serializes this document as an uncompressed binary KV3 v4 block (`\x043VK`).
    pub fn serialize_v4(&self) -> Vec<u8> {
        let mut w = V4Writer::default();
        // Reserve slot 0 in `ints` for `string_count` (patched once traversal finishes).
        w.ints.extend_from_slice(&0i32.to_le_bytes());
        w.write_node(&self.root);

        let string_count = w.strings.len() as i32;
        w.ints[0..4].copy_from_slice(&string_count.to_le_bytes());

        let count_bytes = w.bytes.len() as u32;
        let count_shorts = (w.shorts.len() / 2) as u32;
        let count_ints = (w.ints.len() / 4) as u32;
        let count_doubles = (w.doubles.len() / 8) as u32;

        // Build contiguous string table.
        let mut string_bytes = Vec::new();
        for s in &w.strings {
            string_bytes.extend_from_slice(s.as_bytes());
            string_bytes.push(0);
        }
        let strings_and_types_size = (string_bytes.len() + w.types.len()) as u32;

        // Assemble main uncompressed payload.
        let mut main = Vec::with_capacity(
            w.bytes.len()
                + w.shorts.len()
                + w.ints.len()
                + w.doubles.len()
                + string_bytes.len()
                + w.types.len()
                + w.blobs.len() * 4
                + 32,
        );
        main.extend_from_slice(&w.bytes);
        pad_to(&mut main, 2);
        main.extend_from_slice(&w.shorts);
        pad_to(&mut main, 4);
        main.extend_from_slice(&w.ints);
        pad_to(&mut main, 8);
        main.extend_from_slice(&w.doubles);
        main.extend_from_slice(&string_bytes);
        main.extend_from_slice(&w.types);

        let block_count = w.blobs.len() as u32;
        let mut block_total_uncomp = 0u32;
        if !w.blobs.is_empty() {
            for b in &w.blobs {
                let len = b.len() as u32;
                block_total_uncomp = block_total_uncomp.saturating_add(len);
                main.extend_from_slice(&len.to_le_bytes());
            }
        }
        main.extend_from_slice(&TRAILER);

        let uncomp_size = main.len() as u32;
        let comp_size = uncomp_size;
        let obj_count = w.num_objects.min(u16::MAX as usize) as u16;
        let arr_count = w.num_arrays.min(u16::MAX as usize) as u16;

        let mut out = Vec::with_capacity(
            72 + main.len()
                + if w.blobs.is_empty() {
                    0
                } else {
                    block_total_uncomp as usize + 4
                },
        );
        out.extend_from_slice(&KV3_MAGIC_V4.to_le_bytes());
        out.extend_from_slice(&self.format_guid);
        out.extend_from_slice(&0u32.to_le_bytes()); // compression_method = 0 (uncompressed)
        out.extend_from_slice(&0u16.to_le_bytes()); // dict_id
        out.extend_from_slice(&0u16.to_le_bytes()); // frame_size
        out.extend_from_slice(&count_bytes.to_le_bytes());
        out.extend_from_slice(&count_ints.to_le_bytes());
        out.extend_from_slice(&count_doubles.to_le_bytes());
        out.extend_from_slice(&strings_and_types_size.to_le_bytes());
        out.extend_from_slice(&obj_count.to_le_bytes());
        out.extend_from_slice(&arr_count.to_le_bytes());
        out.extend_from_slice(&uncomp_size.to_le_bytes());
        out.extend_from_slice(&comp_size.to_le_bytes());
        out.extend_from_slice(&block_count.to_le_bytes());
        out.extend_from_slice(&block_total_uncomp.to_le_bytes());
        out.extend_from_slice(&count_shorts.to_le_bytes());
        out.extend_from_slice(&0u32.to_le_bytes()); // compressed_block_size (0 for uncompressed)
        debug_assert_eq!(out.len(), 72);

        out.extend_from_slice(&main);
        if !w.blobs.is_empty() {
            for b in &w.blobs {
                out.extend_from_slice(b);
            }
            out.extend_from_slice(&TRAILER);
        }
        out
    }
}

fn pad_to(buf: &mut Vec<u8>, align: usize) {
    let rem = buf.len() % align;
    if rem != 0 {
        buf.resize(buf.len() + (align - rem), 0);
    }
}

// ---------------------------------------------------------------- Writer (KV3 v4)

#[derive(Default)]
struct V4Writer {
    bytes: Vec<u8>,
    shorts: Vec<u8>,
    ints: Vec<u8>,
    doubles: Vec<u8>,
    types: Vec<u8>,
    strings: Vec<String>,
    string_map: HashMap<String, i32>,
    blobs: Vec<Vec<u8>>,
    num_objects: usize,
    num_arrays: usize,
}

impl V4Writer {
    fn intern_string(&mut self, s: &str) -> i32 {
        if s.is_empty() {
            return -1;
        }
        if let Some(&idx) = self.string_map.get(s) {
            return idx;
        }
        let idx = self.strings.len() as i32;
        self.strings.push(s.to_string());
        self.string_map.insert(s.to_string(), idx);
        idx
    }

    fn emit_type(&mut self, ty: u8, flag: u8) {
        if flag != 0 {
            self.types.push(ty | 0x80);
            self.types.push(flag);
        } else {
            self.types.push(ty);
        }
    }

    fn write_node(&mut self, node: &Kv3Node) {
        // Normalize empty TypedArr to plain Array so Source 2 never sees a mismatched zero-len typed array.
        match &node.val {
            Kv3Val::TypedArr { items, .. } if items.is_empty() => {
                self.emit_type(TY_ARRAY, node.flag);
                self.num_arrays += 1;
                self.ints.extend_from_slice(&0u32.to_le_bytes());
                return;
            }
            _ => {}
        }
        let ty = node.base_type_id();
        self.emit_type(ty, node.flag);
        self.write_payload(ty, node);
    }

    fn write_payload(&mut self, ty: u8, node: &Kv3Node) {
        match (ty, &node.val) {
            (TY_NULL, _) => {}
            (TY_BOOL, Kv3Val::Bool(b)) => self.bytes.push(u8::from(*b)),
            (TY_BOOL_TRUE | TY_BOOL_FALSE, _) => {}
            (TY_INT8, Kv3Val::Int8(v)) => self.bytes.push(*v as u8),
            (TY_UINT8, Kv3Val::UInt8(v)) => self.bytes.push(*v),
            (TY_INT16, Kv3Val::Int16(v)) => self.shorts.extend_from_slice(&v.to_le_bytes()),
            (TY_UINT16, Kv3Val::UInt16(v)) => self.shorts.extend_from_slice(&v.to_le_bytes()),
            (TY_INT32, Kv3Val::Int32(v)) => self.ints.extend_from_slice(&v.to_le_bytes()),
            (TY_UINT32, Kv3Val::UInt32(v)) => self.ints.extend_from_slice(&v.to_le_bytes()),
            (TY_UINT32_ZERO | TY_UINT32_ONE, _) => {}
            (TY_INT64, Kv3Val::Int64(v)) => self.doubles.extend_from_slice(&v.to_le_bytes()),
            (TY_INT64_ZERO | TY_INT64_ONE, _) => {}
            (TY_UINT64, Kv3Val::UInt64(v)) => self.doubles.extend_from_slice(&v.to_le_bytes()),
            (TY_FLOAT32, Kv3Val::Float32(v)) => self.ints.extend_from_slice(&v.to_le_bytes()),
            (TY_FLOAT64, Kv3Val::Float64(v)) => self.doubles.extend_from_slice(&v.to_le_bytes()),
            (TY_FLOAT64_ZERO | TY_FLOAT64_ONE, _) => {}
            (TY_STRING, Kv3Val::Str(s)) => {
                let idx = self.intern_string(s);
                self.ints.extend_from_slice(&idx.to_le_bytes());
            }
            (TY_BINARY_BLOB, Kv3Val::Blob(b)) => {
                self.blobs.push(b.clone());
            }
            (TY_ARRAY, Kv3Val::Arr(items)) => {
                self.num_arrays += 1;
                self.ints
                    .extend_from_slice(&(items.len() as u32).to_le_bytes());
                for item in items {
                    self.write_node(item);
                }
            }
            (
                TY_ARRAY_TYPED,
                Kv3Val::TypedArr {
                    elem_ty,
                    elem_flag,
                    items,
                },
            ) => {
                self.num_arrays += 1;
                self.ints
                    .extend_from_slice(&(items.len() as u32).to_le_bytes());
                // Convert compact zero-byte aliases (e.g. TY_BOOL_TRUE) to their canonical lane type
                // when writing heterogeneous values of the same primitive type.
                let canonical_et = canonical_elem_type(*elem_ty);
                self.emit_type(canonical_et, *elem_flag);
                for item in items {
                    self.write_coerced_payload(canonical_et, item);
                }
            }
            (TY_OBJECT, Kv3Val::Obj(entries)) => {
                self.num_objects += 1;
                self.ints
                    .extend_from_slice(&(entries.len() as u32).to_le_bytes());
                for (k, v) in entries {
                    let kidx = self.intern_string(k);
                    self.ints.extend_from_slice(&kidx.to_le_bytes());
                    self.write_node(v);
                }
            }
            _ => {
                self.write_coerced_payload(ty, node);
            }
        }
    }

    fn write_coerced_payload(&mut self, ty: u8, node: &Kv3Node) {
        match ty {
            TY_NULL => {}
            TY_BOOL => {
                let b = matches!(node.val, Kv3Val::Bool(true));
                self.bytes.push(u8::from(b));
            }
            TY_INT8 => {
                let v = node.as_i64().unwrap_or(0) as i8;
                self.bytes.push(v as u8);
            }
            TY_UINT8 => {
                let v = node.as_u64().unwrap_or(0) as u8;
                self.bytes.push(v);
            }
            TY_INT16 => {
                let v = node.as_i64().unwrap_or(0) as i16;
                self.shorts.extend_from_slice(&v.to_le_bytes());
            }
            TY_UINT16 => {
                let v = node.as_u64().unwrap_or(0) as u16;
                self.shorts.extend_from_slice(&v.to_le_bytes());
            }
            TY_INT32 => {
                let v = node.as_i64().unwrap_or(0) as i32;
                self.ints.extend_from_slice(&v.to_le_bytes());
            }
            TY_UINT32 => {
                let v = node.as_u64().unwrap_or(0) as u32;
                self.ints.extend_from_slice(&v.to_le_bytes());
            }
            TY_INT64 => {
                let v = node.as_i64().unwrap_or(0);
                self.doubles.extend_from_slice(&v.to_le_bytes());
            }
            TY_UINT64 => {
                let v = node.as_u64().unwrap_or(0);
                self.doubles.extend_from_slice(&v.to_le_bytes());
            }
            TY_FLOAT32 => {
                let v = node.as_f32().unwrap_or(0.0);
                self.ints.extend_from_slice(&v.to_le_bytes());
            }
            TY_FLOAT64 => {
                let v = match node.val {
                    Kv3Val::Float64(f) => f,
                    Kv3Val::Float32(f) => f64::from(f),
                    _ => node.as_f32().unwrap_or(0.0) as f64,
                };
                self.doubles.extend_from_slice(&v.to_le_bytes());
            }
            TY_STRING => {
                let s = node.as_str().unwrap_or("");
                let idx = self.intern_string(s);
                self.ints.extend_from_slice(&idx.to_le_bytes());
            }
            TY_BINARY_BLOB => {
                if let Kv3Val::Blob(b) = &node.val {
                    self.blobs.push(b.clone());
                } else {
                    self.blobs.push(Vec::new());
                }
            }
            TY_ARRAY => {
                if let Some(items) = node.as_items() {
                    self.num_arrays += 1;
                    self.ints
                        .extend_from_slice(&(items.len() as u32).to_le_bytes());
                    for item in items {
                        self.write_node(item);
                    }
                } else {
                    self.num_arrays += 1;
                    self.ints.extend_from_slice(&0u32.to_le_bytes());
                }
            }
            TY_ARRAY_TYPED => {
                if let Kv3Val::TypedArr {
                    elem_ty,
                    elem_flag,
                    items,
                } = &node.val
                {
                    let et = canonical_elem_type(*elem_ty);
                    self.num_arrays += 1;
                    self.ints
                        .extend_from_slice(&(items.len() as u32).to_le_bytes());
                    self.emit_type(et, *elem_flag);
                    for item in items {
                        self.write_coerced_payload(et, item);
                    }
                } else if let Kv3Val::Arr(items) = &node.val {
                    let (et, eflag) = items
                        .first()
                        .map(|first| (canonical_elem_type(first.base_type_id()), first.flag))
                        .unwrap_or((TY_NULL, 0));
                    self.num_arrays += 1;
                    self.ints
                        .extend_from_slice(&(items.len() as u32).to_le_bytes());
                    self.emit_type(et, eflag);
                    for item in items {
                        self.write_coerced_payload(et, item);
                    }
                } else {
                    self.num_arrays += 1;
                    self.ints.extend_from_slice(&0u32.to_le_bytes());
                    self.emit_type(TY_NULL, 0);
                }
            }
            TY_OBJECT => {
                if let Kv3Val::Obj(entries) = &node.val {
                    self.num_objects += 1;
                    self.ints
                        .extend_from_slice(&(entries.len() as u32).to_le_bytes());
                    for (k, v) in entries {
                        let kidx = self.intern_string(k);
                        self.ints.extend_from_slice(&kidx.to_le_bytes());
                        self.write_node(v);
                    }
                } else {
                    self.num_objects += 1;
                    self.ints.extend_from_slice(&0u32.to_le_bytes());
                }
            }
            _ => {}
        }
    }
}

fn canonical_elem_type(ty: u8) -> u8 {
    match ty {
        TY_BOOL_TRUE | TY_BOOL_FALSE => TY_BOOL,
        TY_INT64_ZERO | TY_INT64_ONE => TY_INT64,
        TY_FLOAT64_ZERO | TY_FLOAT64_ONE => TY_FLOAT64,
        TY_UINT32_ZERO | TY_UINT32_ONE => TY_UINT32,
        TY_ARRAY_TYPED_BYTE_LEN | TY_ARRAY_TYPED_AUX => TY_ARRAY_TYPED,
        other => other,
    }
}

// ---------------------------------------------------------------- Reader (v0–v5)

#[inline]
fn align_up(v: usize, a: usize) -> Option<usize> {
    Some(v.checked_add(a - 1)? & !(a - 1))
}

#[inline]
fn rd_i16(b: &[u8], p: usize) -> Option<i16> {
    let s = b.get(p..p.checked_add(2)?)?;
    Some(i16::from_le_bytes([s[0], s[1]]))
}

#[inline]
fn rd_i32(b: &[u8], p: usize) -> Option<i32> {
    let s = b.get(p..p.checked_add(4)?)?;
    Some(i32::from_le_bytes([s[0], s[1], s[2], s[3]]))
}

#[inline]
fn rd_f32(b: &[u8], p: usize) -> Option<f32> {
    let s = b.get(p..p.checked_add(4)?)?;
    Some(f32::from_le_bytes([s[0], s[1], s[2], s[3]]))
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

struct TypedReader<'a> {
    version: u8,
    main: LaneReader<'a>,
    aux: Option<LaneReader<'a>>,
    obj_lens: &'a [u8],
    obj_pos: usize,
    types: &'a [u8],
    t_pos: usize,
    strings: Vec<String>,
    nodes_left: usize,
}

impl<'a> TypedReader<'a> {
    fn next_type_and_flag(&mut self) -> Option<(u8, u8)> {
        let raw = *self.types.get(self.t_pos)?;
        self.t_pos += 1;
        let ty = raw & 0x7F;
        let flag = if (raw & 0x80) != 0 {
            let f = *self.types.get(self.t_pos)?;
            self.t_pos += 1;
            f
        } else {
            0
        };
        Some((ty, flag))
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

    fn read_node(&mut self, depth: u32) -> Option<Kv3Node> {
        if depth > 64 {
            return None;
        }
        let (ty, flag) = self.next_type_and_flag()?;
        self.read_typed(ty, flag, false, depth)
    }

    fn read_typed(&mut self, ty: u8, flag: u8, use_aux: bool, depth: u32) -> Option<Kv3Node> {
        if depth > 64 || self.nodes_left == 0 {
            return None;
        }
        self.nodes_left -= 1;
        let val = match ty {
            TY_NULL => Kv3Val::Null,
            TY_BOOL => {
                let b = if use_aux {
                    self.aux.as_mut()?.byte()?
                } else {
                    self.main.byte()?
                };
                Kv3Val::Bool(b != 0)
            }
            TY_INT64 => {
                let v = if use_aux {
                    self.aux.as_mut()?.i64()?
                } else {
                    self.main.i64()?
                };
                Kv3Val::Int64(v)
            }
            TY_UINT64 => {
                let v = if use_aux {
                    self.aux.as_mut()?.u64()?
                } else {
                    self.main.u64()?
                };
                Kv3Val::UInt64(v)
            }
            TY_FLOAT64 => {
                let v = if use_aux {
                    self.aux.as_mut()?.f64()?
                } else {
                    self.main.f64()?
                };
                Kv3Val::Float64(v)
            }
            TY_STRING => Kv3Val::Str(self.read_string(use_aux)?),
            TY_BINARY_BLOB => {
                if self.version == 1 {
                    let len = self.main.i32()?.max(0) as usize;
                    let start = self.main.b_pos;
                    let end = start.checked_add(len)?;
                    let data = self.main.bytes.get(start..end)?.to_vec();
                    self.main.b_pos = end;
                    Kv3Val::Blob(data)
                } else {
                    // Populated in post-pass from trailing blocks.
                    Kv3Val::Blob(Vec::new())
                }
            }
            TY_ARRAY => {
                let len = self.main.u32()? as usize;
                if len > MAX_ARRAY_LEN || len > self.nodes_left {
                    return None;
                }
                let mut arr = Vec::with_capacity(len.min(4096));
                for _ in 0..len {
                    arr.push(self.read_node(depth + 1)?);
                }
                Kv3Val::Arr(arr)
            }
            TY_OBJECT => {
                let len = if self.version >= 5 {
                    let v = rd_u32(self.obj_lens, self.obj_pos)? as usize;
                    self.obj_pos += 4;
                    v
                } else {
                    self.main.u32()? as usize
                };
                if len > MAX_ARRAY_LEN || len > self.nodes_left {
                    return None;
                }
                let mut entries = Vec::with_capacity(len.min(4096));
                for _ in 0..len {
                    let key = self.read_string(false)?;
                    let val = self.read_node(depth + 1)?;
                    entries.push((key, val));
                }
                Kv3Val::Obj(entries)
            }
            TY_ARRAY_TYPED => {
                let len = self.main.u32()? as usize;
                if len > MAX_ARRAY_LEN || len > self.nodes_left {
                    return None;
                }
                let (et, eflag) = self.next_type_and_flag()?;
                let zero_byte = matches!(et, 1 | 13..=18 | 26 | 27);
                if zero_byte && len > 65536 {
                    return None;
                }
                let mut items = Vec::with_capacity(len.min(4096));
                for _ in 0..len {
                    items.push(self.read_typed(et, eflag, use_aux, depth + 1)?);
                }
                Kv3Val::TypedArr {
                    elem_ty: canonical_elem_type(et),
                    elem_flag: eflag,
                    items,
                }
            }
            TY_INT32 => {
                let v = if use_aux {
                    self.aux.as_mut()?.i32()?
                } else {
                    self.main.i32()?
                };
                Kv3Val::Int32(v)
            }
            TY_UINT32 => {
                let v = if use_aux {
                    self.aux.as_mut()?.u32()?
                } else {
                    self.main.u32()?
                };
                Kv3Val::UInt32(v)
            }
            TY_BOOL_TRUE => Kv3Val::Bool(true),
            TY_BOOL_FALSE => Kv3Val::Bool(false),
            TY_INT64_ZERO => Kv3Val::Int64(0),
            TY_INT64_ONE => Kv3Val::Int64(1),
            TY_FLOAT64_ZERO => Kv3Val::Float64(0.0),
            TY_FLOAT64_ONE => Kv3Val::Float64(1.0),
            TY_FLOAT32 => {
                let v = if use_aux {
                    self.aux.as_mut()?.f32()?
                } else {
                    self.main.f32()?
                };
                Kv3Val::Float32(v)
            }
            TY_INT16 => {
                let v = if use_aux {
                    self.aux.as_mut()?.i16()?
                } else {
                    self.main.i16()?
                };
                Kv3Val::Int16(v)
            }
            TY_UINT16 => {
                let v = if use_aux {
                    self.aux.as_mut()?.u16()?
                } else {
                    self.main.u16()?
                };
                Kv3Val::UInt16(v)
            }
            TY_INT8 => {
                let v = if use_aux {
                    self.aux.as_mut()?.byte()? as i8
                } else {
                    self.main.byte()? as i8
                };
                Kv3Val::Int8(v)
            }
            TY_UINT8 => {
                let v = if use_aux {
                    self.aux.as_mut()?.byte()?
                } else {
                    self.main.byte()?
                };
                Kv3Val::UInt8(v)
            }
            TY_ARRAY_TYPED_BYTE_LEN => {
                let len = self.main.byte()? as usize;
                let (et, eflag) = self.next_type_and_flag()?;
                if len > self.nodes_left {
                    return None;
                }
                let mut items = Vec::with_capacity(len);
                for _ in 0..len {
                    items.push(self.read_typed(et, eflag, use_aux, depth + 1)?);
                }
                Kv3Val::TypedArr {
                    elem_ty: canonical_elem_type(et),
                    elem_flag: eflag,
                    items,
                }
            }
            TY_ARRAY_TYPED_AUX => {
                let len = self.main.byte()? as usize;
                let (et, eflag) = self.next_type_and_flag()?;
                if len > self.nodes_left {
                    return None;
                }
                let mut items = Vec::with_capacity(len);
                for _ in 0..len {
                    items.push(self.read_typed(et, eflag, true, depth + 1)?);
                }
                Kv3Val::TypedArr {
                    elem_ty: canonical_elem_type(et),
                    elem_flag: eflag,
                    items,
                }
            }
            TY_UINT32_ZERO => Kv3Val::UInt32(0),
            TY_UINT32_ONE => Kv3Val::UInt32(1),
            _ => return None,
        };
        Some(Kv3Node { flag, val })
    }
}

fn fill_blobs(node: &mut Kv3Node, blobs: &mut [Vec<u8>], idx: &mut usize) {
    match &mut node.val {
        Kv3Val::Blob(b) => {
            if b.is_empty() {
                if let Some(slot) = blobs.get_mut(*idx) {
                    *b = std::mem::take(slot);
                }
                *idx += 1;
            }
        }
        Kv3Val::Arr(items) | Kv3Val::TypedArr { items, .. } => {
            for item in items {
                fill_blobs(item, blobs, idx);
            }
        }
        Kv3Val::Obj(entries) => {
            for (_, v) in entries {
                fill_blobs(v, blobs, idx);
            }
        }
        _ => {}
    }
}

fn parse_v0(blob: &[u8]) -> Option<Kv3Doc> {
    if blob.len() < 36 {
        return None;
    }
    let enc = &blob[4..20];
    let mut format_guid = [0u8; 16];
    format_guid.copy_from_slice(&blob[20..36]);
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
    if string_count > MAX_ARRAY_LEN || string_count > payload.len().saturating_sub(pos) {
        return None;
    }
    let mut strings = Vec::with_capacity(string_count.min(65536));
    for _ in 0..string_count {
        strings.push(read_cstr(&payload, &mut pos)?);
    }
    let mut budget = MAX_NODES;
    let root = read_v0_node(&payload, &mut pos, &strings, 0, &mut budget)?;
    Some(Kv3Doc { format_guid, root })
}

fn read_v0_node(
    buf: &[u8],
    pos: &mut usize,
    strings: &[String],
    depth: u32,
    budget: &mut usize,
) -> Option<Kv3Node> {
    if depth > 64 {
        return None;
    }
    let raw = *buf.get(*pos)?;
    *pos += 1;
    let ty = raw & 0x7F;
    let flag = if (raw & 0x80) != 0 {
        let f = *buf.get(*pos)?;
        *pos += 1;
        f
    } else {
        0
    };
    read_v0_payload(buf, pos, strings, ty, flag, depth, budget)
}

fn read_v0_payload(
    buf: &[u8],
    pos: &mut usize,
    strings: &[String],
    ty: u8,
    flag: u8,
    depth: u32,
    budget: &mut usize,
) -> Option<Kv3Node> {
    if depth > 64 || *budget == 0 {
        return None;
    }
    *budget -= 1;
    let val = match ty {
        TY_NULL => Kv3Val::Null,
        TY_BOOL => {
            let b = *buf.get(*pos)?;
            *pos += 1;
            Kv3Val::Bool(b != 0)
        }
        TY_INT64 => {
            let v = rd_i64(buf, *pos)?;
            *pos += 8;
            Kv3Val::Int64(v)
        }
        TY_UINT64 => {
            let v = rd_u64(buf, *pos)?;
            *pos += 8;
            Kv3Val::UInt64(v)
        }
        TY_FLOAT64 => {
            let v = rd_f64(buf, *pos)?;
            *pos += 8;
            Kv3Val::Float64(v)
        }
        TY_STRING => {
            let idx = rd_i32(buf, *pos)?;
            *pos += 4;
            let s = if idx < 0 {
                String::new()
            } else {
                strings.get(idx as usize).cloned().unwrap_or_default()
            };
            Kv3Val::Str(s)
        }
        TY_BINARY_BLOB => {
            let len = rd_u32(buf, *pos)? as usize;
            let start = pos.checked_add(4)?;
            let end = start.checked_add(len)?;
            let data = buf.get(start..end)?.to_vec();
            *pos = end;
            Kv3Val::Blob(data)
        }
        TY_ARRAY => {
            let len = rd_u32(buf, *pos)? as usize;
            if len > MAX_ARRAY_LEN || len > *budget {
                return None;
            }
            *pos += 4;
            let mut items = Vec::with_capacity(len.min(4096));
            for _ in 0..len {
                items.push(read_v0_node(buf, pos, strings, depth + 1, budget)?);
            }
            Kv3Val::Arr(items)
        }
        TY_OBJECT => {
            let len = rd_u32(buf, *pos)? as usize;
            if len > MAX_ARRAY_LEN || len > *budget {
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
                let val = read_v0_node(buf, pos, strings, depth + 1, budget)?;
                entries.push((key, val));
            }
            Kv3Val::Obj(entries)
        }
        TY_ARRAY_TYPED => {
            let len = rd_u32(buf, *pos)? as usize;
            if len > MAX_ARRAY_LEN || len > *budget {
                return None;
            }
            *pos += 4;
            let raw_et = *buf.get(*pos)?;
            *pos += 1;
            let et = raw_et & 0x7F;
            let eflag = if (raw_et & 0x80) != 0 {
                let f = *buf.get(*pos)?;
                *pos += 1;
                f
            } else {
                0
            };
            if et == TY_NULL && len > 65536 {
                return None;
            }
            let mut items = Vec::with_capacity(len.min(4096));
            for _ in 0..len {
                items.push(read_v0_payload(
                    buf,
                    pos,
                    strings,
                    et,
                    eflag,
                    depth + 1,
                    budget,
                )?);
            }
            Kv3Val::TypedArr {
                elem_ty: canonical_elem_type(et),
                elem_flag: eflag,
                items,
            }
        }
        _ => return None,
    };
    Some(Kv3Node { flag, val })
}

fn parse_v1_to_4(blob: &[u8], version: u8) -> Option<Kv3Doc> {
    let mut format_guid = [0u8; 16];
    format_guid.copy_from_slice(blob.get(4..20)?);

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
        (
            40usize,
            rd_u32(blob, 20)?,
            0usize,
            rd_u32(blob, 24)? as usize,
            0usize,
            rd_u32(blob, 28)? as usize,
            rd_u32(blob, 32)? as usize,
            rd_u32(blob, 36)? as usize,
            blob.len() - 40,
            0usize,
            0usize,
        )
    } else {
        let hlen = if version >= 4 { 72usize } else { 64usize };
        if blob.len() < hlen {
            return None;
        }
        (
            hlen,
            rd_u32(blob, 20)?,
            rd_u16(blob, 26)? as usize,
            rd_u32(blob, 28)? as usize,
            if version >= 4 {
                rd_u32(blob, 64)? as usize
            } else {
                0
            },
            rd_u32(blob, 32)? as usize,
            rd_u32(blob, 36)? as usize,
            rd_u32(blob, 48)? as usize,
            rd_u32(blob, 52)? as usize,
            rd_u32(blob, 56)? as usize,
            rd_u32(blob, 60)? as usize,
        )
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
    let bytes = dec.get(off..off.checked_add(count_bytes)?)?;
    off += count_bytes;
    let shorts = if version >= 4 {
        off = align_up(off, 2)?;
        let end = off.checked_add(count_shorts.checked_mul(2)?)?;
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
    if string_count > MAX_ARRAY_LEN || string_count > dec.len().saturating_sub(off) {
        return None;
    }
    let mut strings = Vec::with_capacity(string_count.min(65536));
    for _ in 0..string_count {
        strings.push(read_cstr(dec, &mut off)?);
    }

    let types = dec.get(off..)?;
    let mut reader = TypedReader {
        version,
        main,
        aux: None,
        obj_lens: &[],
        obj_pos: 0,
        types,
        t_pos: 0,
        strings,
        nodes_left: MAX_NODES,
    };
    let mut root = reader.read_node(0)?;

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
                let marker_end = uncomp_size.checked_add(4)?;
                if let Some(after_marker) = marker_end.checked_add(block_total_uncomp) {
                    if dec_all.len() >= after_marker
                        && dec_all.get(uncomp_size..marker_end) == Some(&TRAILER)
                    {
                        return dec_all.get(marker_end..after_marker);
                    }
                }
                dec_all.get(uncomp_size..uncomp_size.checked_add(block_total_uncomp)?)
            })
            .flatten();
        let mut blobs = crate::s2res::extract_kv3_blocks_pub(
            tail,
            block_count,
            block_total_uncomp,
            comp,
            frame_size,
            raw_after,
            zstd_blk,
        );
        if blobs.len() != block_count {
            return None;
        }
        let mut filled = 0usize;
        fill_blobs(&mut root, &mut blobs, &mut filled);
        if filled != block_count {
            return None;
        }
    }

    Some(Kv3Doc { format_guid, root })
}

fn parse_v5(blob: &[u8]) -> Option<Kv3Doc> {
    if blob.len() < 120 {
        return None;
    }
    let mut format_guid = [0u8; 16];
    format_guid.copy_from_slice(&blob[4..20]);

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
            (
                blob.get(120..end0)?.to_vec(),
                blob.get(end0..end1)?.to_vec(),
                end1,
            )
        }
        1 => {
            let end0 = 120usize.checked_add(comp0)?;
            let end1 = end0.checked_add(comp1)?;
            (
                lz4_decompress(blob.get(120..end0)?, uncomp0)?,
                lz4_decompress(blob.get(end0..end1)?, uncomp1)?,
                end1,
            )
        }
        2 => {
            let end0 = 120usize.checked_add(comp0)?;
            let end1 = end0.checked_add(comp1)?;
            (
                zstd_decompress(blob.get(120..end0)?, uncomp0)?,
                zstd_decompress(blob.get(end0..end1)?, uncomp1)?,
                end1,
            )
        }
        _ => return None,
    };

    let mut off0 = 0usize;
    let raw_bytes0 = dec0.get(off0..off0.checked_add(count_bytes0)?)?;
    off0 += count_bytes0;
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
    if string_count > MAX_ARRAY_LEN || string_count > raw_bytes0.len() {
        return None;
    }
    let mut strings = Vec::with_capacity(string_count.min(65536));
    let mut str_pos = 0usize;
    for _ in 0..string_count {
        strings.push(read_cstr(raw_bytes0, &mut str_pos)?);
    }
    aux.b_pos = str_pos;

    let mut off1 = 0usize;
    let obj_end = off1.checked_add(num_objects.checked_mul(4)?)?;
    let obj_lens = dec1.get(off1..obj_end)?;
    off1 = obj_end;
    let bytes1 = dec1.get(off1..off1.checked_add(count_bytes1)?)?;
    off1 += count_bytes1;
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

    let mut reader = TypedReader {
        version: 5,
        main,
        aux: Some(aux),
        obj_lens,
        obj_pos: 0,
        types,
        t_pos: 0,
        strings,
        nodes_left: MAX_NODES,
    };
    let mut root = reader.read_node(0)?;

    if block_count > 0 && block_total_uncomp > 0 {
        let tail = off1
            .checked_add(reader.t_pos)
            .and_then(|s| dec1.get(s..))
            .unwrap_or(&[]);
        let raw_after = blob.get(after_main_off..).unwrap_or(&[]);
        let mut blobs = crate::s2res::extract_kv3_blocks_pub(
            tail,
            block_count,
            block_total_uncomp,
            comp,
            frame_size,
            raw_after,
            None,
        );
        if blobs.len() != block_count {
            return None;
        }
        let mut filled = 0usize;
        fill_blobs(&mut root, &mut blobs, &mut filled);
        if filled != block_count {
            return None;
        }
    }

    Some(Kv3Doc { format_guid, root })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn kv3_v4_roundtrip_preserves_all_types_flags_and_blobs() {
        let doc = Kv3Doc {
            format_guid: [1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12, 13, 14, 15, 16],
            root: Kv3Node::obj(vec![
                ("null".into(), Kv3Node::plain(Kv3Val::Null)),
                ("bool_t".into(), Kv3Node::bool(true)),
                ("bool_f".into(), Kv3Node::bool(false)),
                ("i8".into(), Kv3Node::plain(Kv3Val::Int8(-42))),
                ("u8".into(), Kv3Node::plain(Kv3Val::UInt8(200))),
                ("i16".into(), Kv3Node::plain(Kv3Val::Int16(-1234))),
                ("u16".into(), Kv3Node::plain(Kv3Val::UInt16(54321))),
                ("i32".into(), Kv3Node::i32(-987_654)),
                ("u32".into(), Kv3Node::u32(3_000_000_000)),
                (
                    "i64".into(),
                    Kv3Node::plain(Kv3Val::Int64(-123_456_789_012)),
                ),
                ("u64".into(), Kv3Node::u64((1u64 << 63) | 7)),
                ("f32".into(), Kv3Node::f32(1.5)),
                ("f64".into(), Kv3Node::plain(Kv3Val::Float64(3.125))),
                ("str".into(), Kv3Node::str("hello")),
                ("empty_str".into(), Kv3Node::str("")),
                ("res".into(), Kv3Node::resource("materials/a.vmat")),
                (
                    "blob1".into(),
                    Kv3Node::plain(Kv3Val::Blob(vec![1, 2, 3, 4])),
                ),
                ("blob2".into(), Kv3Node::plain(Kv3Val::Blob(vec![0xAA; 17]))),
                (
                    "typed_res".into(),
                    Kv3Node::typed_arr(
                        TY_STRING,
                        FLAG_RESOURCE,
                        vec![
                            Kv3Node::resource("materials/a.vmat"),
                            Kv3Node::resource("materials/b.vmat"),
                        ],
                    ),
                ),
                (
                    "typed_i16".into(),
                    Kv3Node::typed_arr(
                        TY_INT16,
                        0,
                        vec![
                            Kv3Node::plain(Kv3Val::Int16(-1)),
                            Kv3Node::plain(Kv3Val::Int16(0)),
                            Kv3Node::plain(Kv3Val::Int16(1)),
                        ],
                    ),
                ),
                (
                    "empty_typed".into(),
                    Kv3Node::typed_arr(TY_STRING, FLAG_RESOURCE, Vec::new()),
                ),
            ]),
        };

        let encoded = doc.serialize_v4();
        let decoded = Kv3Doc::parse(&encoded).expect("Kv3Doc must parse its own v4 output");
        assert_eq!(decoded.format_guid, doc.format_guid);
        assert_eq!(decoded.root.get("res").unwrap().flag, FLAG_RESOURCE);
        assert_eq!(
            decoded.root.get("res").unwrap().as_str(),
            Some("materials/a.vmat")
        );
        assert_eq!(
            decoded.root.get("u64").unwrap().as_u64(),
            Some((1u64 << 63) | 7)
        );
        assert_eq!(
            decoded.root.get("blob1").unwrap().val,
            Kv3Val::Blob(vec![1, 2, 3, 4])
        );
        assert_eq!(
            decoded.root.get("blob2").unwrap().val,
            Kv3Val::Blob(vec![0xAA; 17])
        );
        // Also verify compatibility with existing `s2res::parse_kv3_block`!
        let legacy = crate::s2res::parse_kv3_block(&encoded).expect("legacy reader must parse v4");
        assert_eq!(
            legacy.get("res").and_then(|v| v.as_str()),
            Some("materials/a.vmat")
        );
        assert_eq!(
            legacy.get("blob1").and_then(|v| v.as_blob()),
            Some([1u8, 2, 3, 4].as_slice())
        );
    }

    #[test]
    fn kv3_v4_roundtrips_real_dota_vmdl_blocks_if_installed() {
        let Some(exe) = crate::config::detect_dota() else {
            return;
        };
        let Some(game_dir) = crate::vpk::game_dir_from_exe(&exe.to_string_lossy()) else {
            return;
        };
        let pak_path = game_dir.join("pak01_dir.vpk");
        let Some(mut pak) = crate::s2res::PakIndex::open(&pak_path).ok() else {
            return;
        };
        for model in [
            "models/heroes/axe/axe.vmdl_c",
            "models/heroes/terrorblade/terrorblade_arcana.vmdl_c",
            "models/heroes/terrorblade/armor.vmdl_c",
            "maps/crownfall_assets/banners/banner_dire_crownfall.vmdl_c",
        ] {
            let Some(blob) = pak.read(model) else {
                continue;
            };
            let res = crate::s2patch::resource::S2Resource::parse(&blob)
                .unwrap_or_else(|| panic!("failed to parse S2Resource for {model}"));
            for (tag, data) in &res.blocks {
                if !matches!(
                    tag,
                    b"DATA" | b"CTRL" | b"MDAT" | b"ASEQ" | b"ANIM" | b"AGRP"
                ) {
                    continue;
                }
                let doc = Kv3Doc::parse(data).unwrap_or_else(|| {
                    panic!("failed to parse {:?} in {model}", std::str::from_utf8(tag))
                });
                let reencoded = doc.serialize_v4();
                let reparsed = Kv3Doc::parse(&reencoded).unwrap_or_else(|| {
                    panic!(
                        "failed to reparse v4 {:?} in {model}",
                        std::str::from_utf8(tag)
                    )
                });
                assert_eq!(
                    doc.format_guid,
                    reparsed.format_guid,
                    "guid mismatch in {model} {:?}",
                    std::str::from_utf8(tag)
                );
                assert_eq!(
                    doc.root,
                    reparsed.root,
                    "roundtrip AST mismatch in {model} {:?}",
                    std::str::from_utf8(tag)
                );
            }
        }
    }
}
