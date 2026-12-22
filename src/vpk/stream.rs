//! Single-file VPK writer. Sources can be slices of split archives or ordinary
//! files. A preset's data section is never materialized in memory.
use super::{DIR_ARCHIVE, MAX_VPK_TREE, SIGNATURE};
use std::fs::{File, Metadata};
use std::io::{self, Read, Seek, SeekFrom, Write};
use std::os::windows::fs::{MetadataExt, OpenOptionsExt};
use std::path::{Path, PathBuf};
use std::sync::Arc;

/// One version of a whole file, shared by every range indexed in that volume.
/// A range's length alone cannot detect a replaced volume or a file that grew.
pub(super) struct Input {
    path: PathBuf,
    pub(super) len: u64,
    created: u64,
    written: u64,
}

impl Input {
    pub(super) fn capture(path: &Path) -> Result<Arc<Self>, String> {
        let meta = path
            .metadata()
            .map_err(|e| format!("{}: {e}", path.display()))?;
        Self::from_metadata(path, &meta)
    }

    fn from_metadata(path: &Path, meta: &Metadata) -> Result<Arc<Self>, String> {
        if !meta.is_file() {
            return Err(format!("{}: expected a file", path.display()));
        }
        Ok(Arc::new(Self {
            path: path.into(),
            len: meta.len(),
            created: meta.creation_time(),
            written: meta.last_write_time(),
        }))
    }

    // Deny writes and replacement only while reading. The retained index
    // contains no file handles, even for an archive with many volumes.
    fn open_read(path: &Path) -> io::Result<File> {
        const FILE_SHARE_READ: u32 = 1;
        File::options()
            .read(true)
            .share_mode(FILE_SHARE_READ)
            .open(path)
            .map_err(|e| io::Error::new(e.kind(), format!("{}: {e}", path.display())))
    }

    pub(super) fn open_index(path: &Path) -> Result<(File, Arc<Self>), String> {
        let file = Self::open_read(path).map_err(|e| e.to_string())?;
        let meta = file
            .metadata()
            .map_err(|e| format!("{}: {e}", path.display()))?;
        Ok((file, Self::from_metadata(path, &meta)?))
    }

    fn open_checked(&self) -> io::Result<File> {
        let file = Self::open_read(&self.path)?;
        let meta = file.metadata()?;
        if !meta.is_file()
            || meta.len() != self.len
            || meta.creation_time() != self.created
            || meta.last_write_time() != self.written
        {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                crate::trf!(
                    "Исходный файл изменился: {}",
                    "Source file changed: {}",
                    self.path.display()
                ),
            ));
        }
        Ok(file)
    }
}

pub(crate) struct Source {
    pub(super) data: Arc<Input>,
    /// External slices depend on both the volume and the index which supplied
    /// their offset and preload. Inline and preload-only slices use the index as data.
    pub(super) index: Option<Arc<Input>>,
    pub(super) offset: u64,
    pub(super) length: u64,
    pub(super) preload: Vec<u8>,
}

impl Source {
    pub(crate) fn file(path: &Path) -> Result<Self, String> {
        let data = Input::capture(path)?;
        Ok(Self {
            length: data.len,
            data,
            index: None,
            offset: 0,
            preload: Vec::new(),
        })
    }

    pub(crate) fn metadata_cost(&self) -> usize {
        let cost = |input: &Input| std::mem::size_of::<Input>() + input.path.as_os_str().len();
        self.preload.len()
            + std::mem::size_of::<Self>()
            + cost(&self.data)
            + self.index.as_deref().map_or(0, cost)
    }
}

pub(crate) trait Payload {
    fn size(&self) -> Result<usize, String>;
    fn copy_to(&self, out: &mut dyn Write) -> io::Result<()>;
}

impl Payload for Vec<u8> {
    fn size(&self) -> Result<usize, String> {
        Ok(self.len())
    }
    fn copy_to(&self, out: &mut dyn Write) -> io::Result<()> {
        out.write_all(self)
    }
}

impl Payload for Source {
    fn size(&self) -> Result<usize, String> {
        usize::try_from(self.length)
            .ok()
            .and_then(|n| n.checked_add(self.preload.len()))
            .ok_or_else(|| "VPK: payload too large".into())
    }

    fn copy_to(&self, out: &mut dyn Write) -> io::Result<()> {
        let _index = self.index.as_deref().map(Input::open_checked).transpose()?;
        let mut file = self.data.open_checked()?;
        out.write_all(&self.preload)?;
        if self.length == 0 {
            return Ok(());
        }
        file.seek(SeekFrom::Start(self.offset))?;
        let n = io::copy(&mut file.take(self.length), out)?;
        if n != self.length {
            return Err(io::Error::new(
                io::ErrorKind::UnexpectedEof,
                format!("{}: truncated input", self.data.path.display()),
            ));
        }
        Ok(())
    }
}

struct CrcWriter<'a> {
    inner: &'a mut dyn Write,
    crc: u32,
}

impl Write for CrcWriter<'_> {
    fn write(&mut self, data: &[u8]) -> io::Result<usize> {
        let n = self.inner.write(data)?;
        self.crc = update_crc(self.crc, &data[..n]);
        Ok(n)
    }

    fn flush(&mut self) -> io::Result<()> {
        self.inner.flush()
    }
}

pub(super) fn data_span(offset: u32, length: usize) -> Result<(u32, u32), String> {
    let too_large = || {
        crate::tr!(
            "Данные не помещаются в один VPK (максимум 4 ГиБ минус 1 байт)",
            "Data exceeds the single VPK limit (4 GiB minus 1 byte)"
        )
        .to_owned()
    };
    let length = u32::try_from(length).map_err(|_| too_large())?;
    let end = offset.checked_add(length).ok_or_else(too_large)?;
    Ok((length, end))
}

/// Writes a single-file VPK v2 (`<name>_dir.vpk` with all data inline).
/// `files` are (path inside the pak, bytes); paths use '/' and are lower-cased.
/// Source 2 mounts the v2 layout (28-byte header); v1 also loads, but v2 is
/// what the engine itself writes, so stick to it.
pub(crate) fn pack<T: Payload>(path: &Path, files: &[(String, T)]) -> Result<(), String> {
    use std::collections::BTreeMap;

    // ext -> dir -> [(name, file index)]
    let mut tree: BTreeMap<String, BTreeMap<String, Vec<(String, usize)>>> = BTreeMap::new();
    for (i, (p, _)) in files.iter().enumerate() {
        if p.contains('\0') {
            return Err(format!("bad path in pak: {p}"));
        }
        let norm = p.replace('\\', "/").trim_start_matches('/').to_lowercase();
        let (dir, file) = match norm.rsplit_once('/') {
            Some((d, f)) => (d.to_string(), f.to_string()),
            None => (" ".to_string(), norm.clone()),
        };
        let (name, ext) = match file.rsplit_once('.') {
            Some((n, e)) => (n.to_string(), e.to_string()),
            None => (file.clone(), " ".to_string()),
        };
        if name.is_empty() || ext.is_empty() || dir.is_empty() {
            return Err(format!("bad path in pak: {p}"));
        }
        tree.entry(ext)
            .or_default()
            .entry(dir)
            .or_default()
            .push((name, i));
    }

    let mut dir_bytes: Vec<u8> = Vec::new();
    let mut data_size = 0u32;
    let mut fields = Vec::with_capacity(files.len());
    let put_str = |buf: &mut Vec<u8>, s: &str| {
        buf.extend_from_slice(s.as_bytes());
        buf.push(0);
    };
    for (ext, dirs) in &tree {
        put_str(&mut dir_bytes, ext);
        for (dir, entries) in dirs {
            put_str(&mut dir_bytes, dir);
            for (name, idx) in entries {
                let payload = &files[*idx].1;
                let (length, end) = data_span(data_size, payload.size()?)?;
                put_str(&mut dir_bytes, name);
                fields.push((dir_bytes.len(), *idx));
                dir_bytes.extend_from_slice(&0u32.to_le_bytes());
                dir_bytes.extend_from_slice(&0u16.to_le_bytes()); // preload bytes
                dir_bytes.extend_from_slice(&DIR_ARCHIVE.to_le_bytes());
                dir_bytes.extend_from_slice(&data_size.to_le_bytes());
                dir_bytes.extend_from_slice(&length.to_le_bytes());
                dir_bytes.extend_from_slice(&0xFFFFu16.to_le_bytes());
                data_size = end;
            }
            dir_bytes.push(0);
        }
        dir_bytes.push(0);
    }
    dir_bytes.push(0);

    let tree_size = u32::try_from(dir_bytes.len())
        .ok()
        .filter(|_| dir_bytes.len() <= MAX_VPK_TREE)
        .ok_or("VPK: directory tree exceeds size limit")?;
    drop(tree);
    // Reserve the directory, then fill its CRC fields while streaming each
    // payload exactly once. Publish only after patching the directory.
    crate::config::atomic_write_with(path, |file| {
        let mut out = std::io::BufWriter::new(file);
        for field in [SIGNATURE, 2, tree_size, data_size, 0, 0, 0] {
            out.write_all(&field.to_le_bytes())?;
        }
        out.seek(SeekFrom::Current(i64::from(tree_size)))?;
        for (pos, idx) in fields {
            let mut sink = CrcWriter {
                inner: &mut out,
                crc: u32::MAX,
            };
            files[idx].1.copy_to(&mut sink)?;
            dir_bytes[pos..pos + 4].copy_from_slice(&(!sink.crc).to_le_bytes());
        }
        out.seek(SeekFrom::Start(28))?;
        out.write_all(&dir_bytes)?;
        out.flush()
    })
    .map_err(|e| format!("cannot write {}: {e}", path.display()))
}

const fn make_crc32_table() -> [u32; 256] {
    let mut table = [0u32; 256];
    let mut i = 0usize;
    while i < 256 {
        let mut crc = i as u32;
        let mut b = 0;
        while b < 8 {
            crc = if crc & 1 != 0 {
                (crc >> 1) ^ 0xEDB8_8320
            } else {
                crc >> 1
            };
            b += 1;
        }
        table[i] = crc;
        i += 1;
    }
    table
}

const CRC32_TABLE: [u32; 256] = make_crc32_table();

pub fn crc32(bytes: &[u8]) -> u32 {
    !update_crc(u32::MAX, bytes)
}

fn update_crc(mut crc: u32, bytes: &[u8]) -> u32 {
    for &b in bytes {
        crc = CRC32_TABLE[((crc ^ b as u32) & 0xFF) as usize] ^ (crc >> 8);
    }
    crc
}

pub(crate) fn write_vpk(path: &Path, files: &[(String, Vec<u8>)]) -> Result<(), String> {
    pack(path, files)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::file_tests::Fixture;
    use std::fs;
    use std::time::{Duration, UNIX_EPOCH};

    fn rewrite_same_size(path: &Path, bytes: &[u8]) {
        assert_eq!(path.metadata().unwrap().len(), bytes.len() as u64);
        fs::write(path, bytes).unwrap();
        // Avoid relying on the filesystem's timestamp resolution.
        File::options()
            .write(true)
            .open(path)
            .unwrap()
            .set_modified(UNIX_EPOCH + Duration::from_secs(1_300_000_000))
            .unwrap();
    }

    #[test]
    fn changed_regular_sources_never_replace_the_previous_pack() {
        let f = Fixture::new();
        let input = f.root.join("data");
        let out = f.root.join("out.vpk");
        fs::write(&out, b"old pack").unwrap();
        for original in [b"".as_slice(), b"old"] {
            fs::write(&input, original).unwrap();
            let source = Source::file(&input).unwrap();
            fs::write(&input, b"new longer data").unwrap();
            assert!(pack(&out, &[("file.bin".into(), source)]).is_err());
            assert_eq!(fs::read(&out).unwrap(), b"old pack");
        }
        fs::write(&input, b"old").unwrap();
        let source = Source::file(&input).unwrap();
        rewrite_same_size(&input, b"new");
        assert!(pack(&out, &[("file.bin".into(), source)]).is_err());
        assert_eq!(fs::read(&out).unwrap(), b"old pack");
    }

    /// Two ranges share a numbered file. The last two use only the index,
    /// including a preload-only entry that names an absent volume.
    fn split_archive(root: &Path) -> Vec<Source> {
        let index = root.join("in_dir.vpk");
        let mut tree = b"bin\0models\0".to_vec();
        for (name, volume, offset, length, preload) in [
            ("a", 9, 0u32, 2u32, "pre"),
            ("b", 9, 2, 2, ""),
            ("c", DIR_ARCHIVE, 0, 2, ""),
            ("d", 12, 0, 0, "only"),
        ] {
            tree.extend_from_slice(name.as_bytes());
            tree.push(0);
            tree.extend(0u32.to_le_bytes());
            tree.extend((preload.len() as u16).to_le_bytes());
            tree.extend(volume.to_le_bytes());
            tree.extend(offset.to_le_bytes());
            tree.extend(length.to_le_bytes());
            tree.extend(0xffffu16.to_le_bytes());
            tree.extend_from_slice(preload.as_bytes());
        }
        tree.extend([0; 3]);
        let mut bytes = SIGNATURE.to_le_bytes().to_vec();
        bytes.extend(1u32.to_le_bytes());
        bytes.extend((tree.len() as u32).to_le_bytes());
        bytes.extend(tree);
        bytes.extend(b"xy");
        fs::write(&index, bytes).unwrap();
        fs::write(root.join("in_009.vpk"), b"abcd").unwrap();
        let mut sources = Vec::new();
        crate::vpk::visit_attachment(&index, |_, source| {
            sources.push(source);
            Ok(())
        })
        .unwrap();
        assert_eq!(sources.len(), 4);
        sources
    }

    #[test]
    fn split_ranges_share_a_version_and_reject_a_changed_volume_before_preload() {
        let f = Fixture::new();
        let sources = split_archive(&f.root);
        assert!(Arc::ptr_eq(&sources[0].data, &sources[1].data));
        assert!(Arc::ptr_eq(
            sources[0].index.as_ref().unwrap(),
            &sources[2].data
        ));
        for (source, expected) in sources
            .iter()
            .zip([b"preab".as_slice(), b"cd", b"xy", b"only"])
        {
            let mut out = Vec::new();
            source.copy_to(&mut out).unwrap();
            assert_eq!(out, expected);
        }
        rewrite_same_size(&f.root.join("in_009.vpk"), b"ABCD");
        for source in &sources[..2] {
            let mut out = Vec::new();
            assert!(source.copy_to(&mut out).is_err());
            assert!(out.is_empty());
        }
        sources[2].copy_to(&mut io::sink()).unwrap();
    }

    #[test]
    fn index_changes_invalidate_external_inline_and_preload_only_entries() {
        let f = Fixture::new();
        let sources = split_archive(&f.root);
        let index = f.root.join("in_dir.vpk");
        let mut bytes = fs::read(&index).unwrap();
        let preload = bytes.windows(3).position(|s| s == b"pre").unwrap();
        bytes[preload] = b'P';
        rewrite_same_size(&index, &bytes);
        for source in &sources {
            let mut out = Vec::new();
            assert!(source.copy_to(&mut out).is_err());
            assert!(out.is_empty());
        }
    }
}
