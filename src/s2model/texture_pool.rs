use super::*;

/// Decoded RGBA8 image (`[width, height]`, row-major RGBA).
pub type TexImage = ([usize; 2], Vec<u8>);

/// OpenGL upload format for a pooled 2D texture.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum TextureKind {
    Srgb,
    Linear,
    Lookup,
}

/// One unique decoded 2D texture in a scene's [`TexturePool`].
pub struct PooledTexture {
    pub kind: TextureKind,
    pub image: TexImage,
}

/// Deduplicated pool of decoded 2D textures and cubemaps shared across all draw calls in a scene.
#[derive(Default)]
pub struct TexturePool {
    pub textures: Vec<PooledTexture>,
    pub cubemaps: Vec<Arc<s2res::NativeCubemap>>,
    pub(super) tex_keys: Vec<Option<(String, TextureKind)>>,
    pub(super) cube_keys: Vec<Option<String>>,
    pub(super) tex_index: HashMap<(String, TextureKind), Option<usize>>,
    pub(super) cube_index: HashMap<String, Option<usize>>,
}

impl TexturePool {
    /// Decodes a VPK `.vtex_c` texture once per `(normalized_path, is_normal, kind)` and returns its pool index.
    pub fn intern_texture(
        &mut self,
        pak: &mut PakIndex,
        tex_key: &str,
        kind: TextureKind,
        is_normal: bool,
    ) -> Option<usize> {
        let norm = norm_res(tex_key);
        if norm.is_empty() {
            return None;
        }
        let cache_name = if is_normal {
            format!("n:{norm}")
        } else {
            norm.clone()
        };
        let key = (cache_name, kind);
        if let Some(&cached) = self.tex_index.get(&key) {
            return cached;
        }
        let vtex_c = format!("{norm}_c");
        let mut decoded = pak.read(&vtex_c).and_then(|b| s2res::decode_vtex_rgba(&b));
        if is_normal {
            if let Some((_, ref mut rgba)) = decoded {
                unpack_dxt5nm_if_needed(rgba);
            }
        }
        let idx = decoded.map(|image| {
            let idx = self.textures.len();
            self.textures.push(PooledTexture { kind, image });
            self.tex_keys.push(Some(key.clone()));
            idx
        });
        self.tex_index.insert(key, idx);
        idx
    }

    /// Decodes a VPK `.vtex_c` cubemap once per normalized path and returns its pool index.
    pub fn intern_cubemap(&mut self, pak: &mut PakIndex, path: &str) -> Option<usize> {
        let norm = norm_res(path);
        if norm.is_empty() {
            return None;
        }
        if let Some(&cached) = self.cube_index.get(&norm) {
            return cached;
        }
        let vtex_c = format!("{norm}_c");
        let decoded = pak
            .read(&vtex_c)
            .and_then(|blob| s2res::decode_vtex_cubemap(&blob))
            .map(Arc::new);
        let idx = decoded.map(|cube| {
            let idx = self.cubemaps.len();
            self.cubemaps.push(cube);
            self.cube_keys.push(Some(norm.clone()));
            idx
        });
        self.cube_index.insert(norm, idx);
        idx
    }

    /// Inserts a derived/mutated texture (e.g. prismatic tint or brightened particle mesh) as a new pool entry.
    pub fn push_unique_texture(&mut self, kind: TextureKind, image: TexImage) -> usize {
        let idx = self.textures.len();
        self.textures.push(PooledTexture { kind, image });
        self.tex_keys.push(None);
        idx
    }

    /// Merges `other` into `self`, deduplicating keyed textures/cubemaps and remapping indices on `parts`.
    pub fn merge_from(&mut self, other: TexturePool, parts: &mut [NativePart]) {
        let mut tex_remap = Vec::with_capacity(other.textures.len());
        for (tex, key_opt) in other.textures.into_iter().zip(other.tex_keys) {
            let dst = if let Some(key) = key_opt {
                if let Some(Some(existing)) = self.tex_index.get(&key).copied() {
                    existing
                } else {
                    let idx = self.textures.len();
                    self.textures.push(tex);
                    self.tex_keys.push(Some(key.clone()));
                    self.tex_index.insert(key, Some(idx));
                    idx
                }
            } else {
                let idx = self.textures.len();
                self.textures.push(tex);
                self.tex_keys.push(None);
                idx
            };
            tex_remap.push(dst);
        }

        let mut cube_remap = Vec::with_capacity(other.cubemaps.len());
        for (cube, key_opt) in other.cubemaps.into_iter().zip(other.cube_keys) {
            let dst = if let Some(key) = key_opt {
                if let Some(Some(existing)) = self.cube_index.get(&key).copied() {
                    existing
                } else {
                    let idx = self.cubemaps.len();
                    self.cubemaps.push(cube);
                    self.cube_keys.push(Some(key.clone()));
                    self.cube_index.insert(key, Some(idx));
                    idx
                }
            } else {
                let idx = self.cubemaps.len();
                self.cubemaps.push(cube);
                self.cube_keys.push(None);
                idx
            };
            cube_remap.push(dst);
        }

        let map_tex = |slot: &mut Option<usize>| {
            *slot = slot.and_then(|i| tex_remap.get(i).copied());
        };
        for p in parts {
            map_tex(&mut p.color_tex);
            map_tex(&mut p.normal_tex);
            map_tex(&mut p.masks1_tex);
            map_tex(&mut p.masks2_tex);
            map_tex(&mut p.detail_tex);
            map_tex(&mut p.detail2_tex);
            map_tex(&mut p.specular_warp_tex);
            map_tex(&mut p.diffuse_warp_tex);
            map_tex(&mut p.fresnel_warp_tex);
            p.env_map = p.env_map.and_then(|i| cube_remap.get(i).copied());
        }
    }

    /// Removes 2D textures no longer referenced by `parts` and remaps all part texture indices.
    pub fn compact_unused(&mut self, parts: &mut [NativePart]) {
        if self.textures.is_empty() {
            return;
        }
        let mut used = vec![false; self.textures.len()];
        let mark = |slot: Option<usize>, used: &mut [bool]| {
            if let Some(i) = slot {
                if let Some(u) = used.get_mut(i) {
                    *u = true;
                }
            }
        };
        for p in parts.iter() {
            mark(p.color_tex, &mut used);
            mark(p.normal_tex, &mut used);
            mark(p.masks1_tex, &mut used);
            mark(p.masks2_tex, &mut used);
            mark(p.detail_tex, &mut used);
            mark(p.detail2_tex, &mut used);
            mark(p.specular_warp_tex, &mut used);
            mark(p.diffuse_warp_tex, &mut used);
            mark(p.fresnel_warp_tex, &mut used);
        }
        if used.iter().all(|&u| u) {
            return;
        }
        let mut remap = vec![None; self.textures.len()];
        let mut new_textures = Vec::with_capacity(self.textures.len());
        let mut new_keys = Vec::with_capacity(self.tex_keys.len());
        let old_textures = std::mem::take(&mut self.textures);
        let old_keys = std::mem::take(&mut self.tex_keys);
        for ((idx, tex), key_opt) in old_textures.into_iter().enumerate().zip(old_keys) {
            if used[idx] {
                let dst = new_textures.len();
                remap[idx] = Some(dst);
                new_textures.push(tex);
                new_keys.push(key_opt);
            }
        }
        self.textures = new_textures;
        self.tex_keys = new_keys;
        self.tex_index.retain(|_, val| match val {
            None => true,
            Some(old_idx) => {
                if let Some(new_idx) = remap.get(*old_idx).copied().flatten() {
                    *old_idx = new_idx;
                    true
                } else {
                    false
                }
            }
        });
        let map_tex = |slot: &mut Option<usize>| {
            *slot = slot.and_then(|i| remap.get(i).copied().flatten());
        };
        for p in parts {
            map_tex(&mut p.color_tex);
            map_tex(&mut p.normal_tex);
            map_tex(&mut p.masks1_tex);
            map_tex(&mut p.masks2_tex);
            map_tex(&mut p.detail_tex);
            map_tex(&mut p.detail2_tex);
            map_tex(&mut p.specular_warp_tex);
            map_tex(&mut p.diffuse_warp_tex);
            map_tex(&mut p.fresnel_warp_tex);
        }
    }
}
