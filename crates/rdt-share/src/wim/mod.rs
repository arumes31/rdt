//! Reads Windows image files (WIM) without DISM, elevation or a mount: which files an image has, how much
//! room each takes in the file, and the content of single files.
//!
//! For boot images, so only what a boot manager can start: LZX, XPRESS or no compression, one part. Never writes.

mod decode;

use std::collections::{HashMap, HashSet};
use std::fs::File;
use std::io::{self, Read, Seek, SeekFrom};
use std::path::Path;

use decode::{lzx, xpress, Container, CHUNK};

const HEADER: usize = 208;
const TABLE_ENTRY: usize = 50;
const DENTRY: usize = 102;
const STREAM: usize = 38;
/// Metadata of a boot image has a few megabytes, a boot loader three.
const MAX_READ: u64 = 512 * 1024 * 1024;
const MAX_DEPTH: usize = 64;
/// The list of files alone. An installation image with all editions stays far below.
const MAX_LIST: u64 = 128 * 1024 * 1024;

const COMPRESSED: u8 = 4;
const METADATA: u8 = 2;
const FOLDER: u32 = 0x10;

/// The XML a WIM, SWM or ESD file carries about its editions. Any other file is `InvalidData`.
pub fn description(path: &Path) -> io::Result<String> {
    const MAX_XML: u64 = 16 * 1024 * 1024;
    let bad = |what: &str| io::Error::new(io::ErrorKind::InvalidData, what.to_string());
    let mut file = File::open(path)?;
    let mut header = [0u8; 96];
    if file.read_exact(&mut header).is_err() || &header[..8] != b"MSWIM\0\0\0" {
        return Err(bad("not a WIM file"));
    }
    let number = |at: usize| u64::from_le_bytes(header[at..at + 8].try_into().expect("eight bytes"));
    // The top byte of the size holds flags.
    let (size, offset) = (number(72) & 0x00ff_ffff_ffff_ffff, number(80));
    if !(2..=MAX_XML).contains(&size) {
        return Err(bad("the image has no list of editions"));
    }
    file.seek(SeekFrom::Start(offset))?;
    let mut raw = vec![0u8; size as usize];
    file.read_exact(&mut raw)
        .map_err(|_| bad("the image file is incomplete"))?;
    let units: Vec<u16> = raw.as_chunks::<2>().0.iter().map(|p| u16::from_le_bytes(*p)).collect();
    let text = String::from_utf16_lossy(&units);
    Ok(text.trim_start_matches('\u{feff}').to_string())
}

type Hash = [u8; 20];

fn damaged(what: &str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, format!("not a readable WIM file: {what}"))
}

fn number<const N: usize>(data: &[u8], at: usize) -> io::Result<[u8; N]> {
    data.get(at..at + N)
        .and_then(|bytes| bytes.try_into().ok())
        .ok_or_else(|| damaged("cut off"))
}

fn u16_at(data: &[u8], at: usize) -> io::Result<u16> {
    number(data, at).map(u16::from_le_bytes)
}

fn u32_at(data: &[u8], at: usize) -> io::Result<u32> {
    number(data, at).map(u32::from_le_bytes)
}

fn u64_at(data: &[u8], at: usize) -> io::Result<u64> {
    number(data, at).map(u64::from_le_bytes)
}

#[derive(Debug, Clone, Copy)]
struct Resource {
    stored: u64,
    flags: u8,
    offset: u64,
    size: u64,
}

impl Resource {
    fn read(data: &[u8], at: usize) -> io::Result<Self> {
        let first = u64_at(data, at)?;
        Ok(Resource {
            stored: first & 0x00FF_FFFF_FFFF_FFFF,
            flags: (first >> 56) as u8,
            offset: u64_at(data, at + 8)?,
            size: u64_at(data, at + 16)?,
        })
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Compression {
    None,
    Xpress,
    Lzx,
}

impl Compression {
    pub fn name(self) -> &'static str {
        match self {
            Compression::None => "none",
            Compression::Xpress => "XPRESS (fast)",
            Compression::Lzx => "LZX (maximum)",
        }
    }
}

/// A file of an image.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Entry {
    /// `Windows/System32/ntdll.dll`
    pub path: String,
    pub size: u64,
    /// Bytes in the WIM file. The same content counts once, at the first file that has it.
    pub stored: u64,
    hash: Hash,
}

/// The way through the folders of an image. Lists of a damaged file can overlap, so that a few bytes describe
/// millions of files: what comes out is bounded by what the list has.
struct Walk {
    seen: HashSet<u64>,
    room: usize,
}

impl Walk {
    fn take(&mut self, bytes: usize) -> io::Result<()> {
        self.room = self
            .room
            .checked_sub(bytes)
            .ok_or_else(|| damaged("its folders are damaged"))?;
        Ok(())
    }
}

pub struct Wim {
    file: File,
    pub compression: Compression,
    table: HashMap<Hash, Resource>,
    images: Vec<Resource>,
}

impl Wim {
    pub fn open(path: &Path) -> io::Result<Self> {
        let named = |error: io::Error| io::Error::new(error.kind(), format!("{}: {error}", path.display()));
        Self::read_index(path).map_err(named)
    }

    fn read_index(path: &Path) -> io::Result<Self> {
        let mut file = File::open(path)?;
        let mut header = [0; HEADER];
        file.read_exact(&mut header).map_err(|_| damaged("cut off"))?;
        if &header[..8] != b"MSWIM\0\0\0" {
            return Err(damaged("its header is another one"));
        }
        let flags = u32_at(&header, 16)?;
        let compression = match (flags & 2 != 0, flags & 0x2_0000 != 0, flags & 0x4_0000 != 0) {
            (false, _, _) => Compression::None,
            (_, true, _) => Compression::Xpress,
            (_, _, true) => Compression::Lzx,
            _ => return Err(damaged("its compression is not one a PC can start from")),
        };
        if compression != Compression::None && u32_at(&header, 20)? as usize != CHUNK {
            return Err(damaged("its chunks have an unusual size"));
        }
        if u16_at(&header, 42)? != 1 {
            return Err(damaged("it is one part of a split image"));
        }
        let mut wim = Wim {
            file,
            compression,
            table: HashMap::new(),
            images: Vec::new(),
        };
        let table = wim.load(Resource::read(&header, 48)?)?;
        for entry in table.as_chunks::<TABLE_ENTRY>().0 {
            let resource = Resource::read(entry, 0)?;
            if resource.flags & METADATA != 0 {
                wim.images.push(resource);
            } else {
                wim.table.insert(number(entry, 30)?, resource);
            }
        }
        Ok(wim)
    }

    /// The content of a resource.
    fn load(&mut self, resource: Resource) -> io::Result<Vec<u8>> {
        if resource.size > MAX_READ || resource.stored > MAX_READ {
            return Err(damaged("a part of it is unusually large"));
        }
        if resource.offset.saturating_add(resource.stored) > self.file.metadata()?.len() {
            return Err(damaged("cut off"));
        }
        self.file.seek(SeekFrom::Start(resource.offset))?;
        let mut data = vec![0; resource.stored as usize];
        self.file.read_exact(&mut data)?;
        if resource.flags & COMPRESSED == 0 {
            return Ok(data);
        }
        let size = resource.size as usize;
        let chunks = size.div_ceil(CHUNK);
        // Where each chunk but the first begins, counted from the end of this list.
        let list = chunks.saturating_sub(1) * 4;
        let body = data.get(list..).ok_or_else(|| damaged("cut off"))?;
        let mut out = Vec::with_capacity(size);
        for chunk in 0..chunks {
            let start = match chunk {
                0 => 0,
                _ => u32_at(&data, (chunk - 1) * 4)? as usize,
            };
            let end = match chunk + 1 {
                next if next < chunks => u32_at(&data, chunk * 4)? as usize,
                _ => body.len(),
            };
            let packed = body.get(start..end).ok_or_else(|| damaged("chunk list"))?;
            let length = CHUNK.min(size - out.len());
            if packed.len() == length {
                out.extend_from_slice(packed);
                continue;
            }
            out.extend(match self.compression {
                Compression::Lzx => lzx(packed, length, Container::Wim)?,
                Compression::Xpress => xpress(packed, length)?,
                Compression::None => return Err(damaged("compressed data without a compression")),
            });
        }
        Ok(out)
    }

    pub fn images(&self) -> usize {
        self.images.len()
    }

    /// The files of image `index`, counted from 1, sorted by path.
    pub fn files(&mut self, index: usize) -> io::Result<Vec<Entry>> {
        let image = index.checked_sub(1).and_then(|at| self.images.get(at)).copied();
        let image = image.ok_or_else(|| damaged(&format!("it has no image {index}")))?;
        if image.size > MAX_LIST {
            return Err(damaged("its list of files is unusually large"));
        }
        let data = self.load(image)?;
        // Before the tree come the access rights.
        let rights = u32_at(&data, 0)?.max(8) as usize;
        let mut found = Vec::new();
        let mut walk = Walk {
            seen: HashSet::new(),
            // A file takes about as much room in the list as its path does here.
            room: data.len() * 4,
        };
        let root = u64_at(&data, rights.next_multiple_of(8) + 16)?;
        self.folder(&data, root, "", 0, &mut walk, &mut found)?;
        found.sort_by(|a: &Entry, b| a.path.cmp(&b.path));
        let mut counted = HashSet::new();
        for entry in &mut found {
            if let Some(resource) = self.table.get(&entry.hash) {
                entry.size = resource.size;
                if counted.insert(entry.hash) {
                    entry.stored = resource.stored;
                }
            }
        }
        Ok(found)
    }

    fn folder(
        &self,
        data: &[u8],
        start: u64,
        parent: &str,
        depth: usize,
        walk: &mut Walk,
        found: &mut Vec<Entry>,
    ) -> io::Result<()> {
        if start == 0 {
            return Ok(());
        }
        // A damaged file must not lead around in circles.
        if depth > MAX_DEPTH || !walk.seen.insert(start) {
            return Err(damaged("its folders are damaged"));
        }
        let mut at = usize::try_from(start).map_err(|_| damaged("cut off"))?;
        loop {
            let length = u64_at(data, at)? as usize;
            if length <= 8 {
                return Ok(());
            }
            if length < DENTRY || length > data.len() {
                return Err(damaged("its folders are damaged"));
            }
            let name = {
                let bytes = usize::from(u16_at(data, at + 100)?);
                let raw = data
                    .get(at + DENTRY..at + DENTRY + bytes)
                    .ok_or_else(|| damaged("cut off"))?;
                let units: Vec<u16> = raw.as_chunks::<2>().0.iter().map(|c| u16::from_le_bytes(*c)).collect();
                String::from_utf16_lossy(&units)
            };
            let path = if parent.is_empty() {
                name
            } else {
                format!("{parent}/{name}")
            };
            walk.take(DENTRY + path.len())?;
            let folder = u32_at(data, at + 8)? & FOLDER != 0;
            let below = u64_at(data, at + 16)?;
            let mut hash: Hash = number(data, at + 64)?;
            let streams = u16_at(data, at + 96)?;
            at += length.next_multiple_of(8);
            for _ in 0..streams {
                walk.take(STREAM)?;
                let length = u64_at(data, at)? as usize;
                if length < STREAM || length > data.len() {
                    return Err(damaged("its streams are damaged"));
                }
                // The content itself has no name. Others are named streams of the file.
                if u16_at(data, at + 36)? == 0 && hash == [0; 20] {
                    hash = number(data, at + 16)?;
                }
                at += length.next_multiple_of(8);
            }
            if folder {
                self.folder(data, below, &path, depth + 1, walk, found)?;
            } else {
                found.push(Entry {
                    path,
                    size: 0,
                    stored: 0,
                    hash,
                });
            }
        }
    }

    /// The content of a file, checked against its SHA-1 in the image.
    pub fn read(&mut self, entry: &Entry) -> io::Result<Vec<u8>> {
        if entry.hash == [0; 20] {
            return Ok(Vec::new());
        }
        let resource = self.table.get(&entry.hash).copied();
        let data = self.load(resource.ok_or_else(|| damaged(&format!("{} has no content", entry.path)))?)?;
        let actual = ring::digest::digest(&ring::digest::SHA1_FOR_LEGACY_USE_ONLY, &data);
        if actual.as_ref() != entry.hash {
            return Err(damaged(&format!("{} is damaged", entry.path)));
        }
        Ok(data)
    }
}

/// Makes small images for tests.
#[cfg(test)]
pub(crate) mod test {
    use super::*;

    #[derive(Default)]
    struct Node {
        folders: std::collections::BTreeMap<String, Node>,
        files: Vec<(String, Hash)>,
    }

    fn dentry(name: &str, folder: bool, below: u64, hash: &Hash, stream: bool) -> Vec<u8> {
        let name: Vec<u8> = name.encode_utf16().flat_map(u16::to_le_bytes).collect();
        let mut out = vec![0u8; DENTRY];
        out[8..12].copy_from_slice(&(if folder { FOLDER } else { 0x20 }).to_le_bytes());
        out[16..24].copy_from_slice(&below.to_le_bytes());
        if !stream {
            out[64..84].copy_from_slice(hash);
        }
        out[96..98].copy_from_slice(&u16::from(stream).to_le_bytes());
        out[100..102].copy_from_slice(&(name.len() as u16).to_le_bytes());
        out.extend_from_slice(&name);
        if !name.is_empty() {
            out.extend_from_slice(&[0, 0]);
        }
        let length = out.len() as u64;
        out[..8].copy_from_slice(&length.to_le_bytes());
        out.resize(out.len().next_multiple_of(8), 0);
        if stream {
            let mut extra = vec![0u8; 40];
            extra[..8].copy_from_slice(&38u64.to_le_bytes());
            extra[16..36].copy_from_slice(hash);
            out.extend_from_slice(&extra);
        }
        out
    }

    fn write(node: &Node, out: &mut Vec<u8>) -> u64 {
        let below: Vec<(&String, u64)> = node
            .folders
            .iter()
            .map(|(name, node)| (name, write(node, out)))
            .collect();
        let start = out.len() as u64;
        for (name, below) in below {
            out.extend(dentry(name, true, below, &[0; 20], false));
        }
        for (i, (name, hash)) in node.files.iter().enumerate() {
            out.extend(dentry(name, false, 0, hash, i % 2 == 1));
        }
        out.extend_from_slice(&[0; 8]);
        start
    }

    /// One image with `files`, stored without compression.
    pub(crate) fn wim(files: &[(&str, &[u8])]) -> Vec<u8> {
        let mut out = vec![0u8; HEADER];
        let mut table = Vec::new();
        let mut root = Node::default();
        let mut have = HashSet::new();
        let mut add = |out: &mut Vec<u8>, data: &[u8], flags: u8, hash: &Hash| {
            table.extend_from_slice(&(data.len() as u64 | u64::from(flags) << 56).to_le_bytes());
            table.extend_from_slice(&(out.len() as u64).to_le_bytes());
            table.extend_from_slice(&(data.len() as u64).to_le_bytes());
            table.extend_from_slice(&[1, 0, 1, 0, 0, 0]);
            table.extend_from_slice(hash);
            out.extend_from_slice(data);
        };
        for (path, data) in files {
            let mut hash = [0; 20];
            if !data.is_empty() {
                let digest = ring::digest::digest(&ring::digest::SHA1_FOR_LEGACY_USE_ONLY, data);
                hash.copy_from_slice(digest.as_ref());
                if have.insert(hash) {
                    add(&mut out, data, 0, &hash);
                }
            }
            let mut parts: Vec<&str> = path.split('/').collect();
            let name = parts.pop().unwrap();
            let mut node = &mut root;
            for part in parts {
                node = node.folders.entry(part.into()).or_default();
            }
            node.files.push((name.into(), hash));
        }
        // Access rights of 8 bytes, then the root folder and its end, then everything below it.
        let mut metadata = vec![0u8; 8 + 104 + 8];
        metadata[..8].copy_from_slice(&[8, 0, 0, 0, 0, 0, 0, 0]);
        let below = write(&root, &mut metadata);
        let first = dentry("", true, below, &[0; 20], false);
        metadata[8..8 + first.len()].copy_from_slice(&first);
        add(&mut out, &metadata, METADATA, &[9; 20]);
        let start = out.len() as u64;
        out.extend_from_slice(&table);
        out[..8].copy_from_slice(b"MSWIM\0\0\0");
        out[42..44].copy_from_slice(&1u16.to_le_bytes());
        out[44..48].copy_from_slice(&1u32.to_le_bytes());
        out[48..56].copy_from_slice(&(table.len() as u64).to_le_bytes());
        out[56..64].copy_from_slice(&start.to_le_bytes());
        out[64..72].copy_from_slice(&(table.len() as u64).to_le_bytes());
        out
    }

    #[test]
    fn lists_and_reads_the_files_of_an_image() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("boot.wim");
        let files: [(&str, &[u8]); 5] = [
            ("Windows/System32/a.dll", b"library"),
            ("Windows/WinSxS/x/a.dll", b"library"),
            ("Windows/empty.txt", b""),
            ("Windows/Boot/EFI_EX/bootmgfw_EX.efi", b"loader"),
            ("Deploy/Scripts/Bootstrap.ini", b"[Settings]"),
        ];
        std::fs::write(&path, wim(&files)).unwrap();
        let mut wim = Wim::open(&path).unwrap();
        assert_eq!((wim.images(), wim.compression), (1, Compression::None));
        let list = wim.files(1).unwrap();
        let mut names: Vec<&str> = files.iter().map(|(name, _)| *name).collect();
        names.sort_unstable();
        assert_eq!(list.iter().map(|e| e.path.as_str()).collect::<Vec<_>>(), names);
        for entry in &list {
            let content = files.iter().find(|(name, _)| *name == entry.path).unwrap().1;
            assert_eq!(wim.read(entry).unwrap(), content, "{}", entry.path);
            assert_eq!(entry.size, content.len() as u64);
        }
        let stored: Vec<u64> = list
            .iter()
            .filter(|e| e.path.ends_with("a.dll"))
            .map(|e| e.stored)
            .collect();
        assert_eq!(stored, [7, 0], "the same content is in the file once");
        assert!(wim.files(2).is_err());
    }

    #[test]
    fn damaged_files_are_errors_and_not_more() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("boot.wim");
        let good = wim(&[("Windows/a", b"one"), ("Windows/b/c", b"two")]);
        let open = |bytes: &[u8]| {
            std::fs::write(&path, bytes).unwrap();
            Wim::open(&path).and_then(|mut wim| {
                for entry in wim.files(1)? {
                    wim.read(&entry)?;
                }
                Ok(())
            })
        };
        open(&good).unwrap();
        assert!(open(b"MZ").is_err());
        assert!(open(&good[..good.len() - 10]).is_err());
        let mut split = good.clone();
        split[42] = 2;
        assert!(open(&split).unwrap_err().to_string().contains("split"));
        // Any single damaged byte: an error or another name, never a panic or an endless loop.
        for at in 0..good.len() {
            let mut bytes = good.clone();
            bytes[at] ^= 0xFF;
            let _ = open(&bytes);
        }
    }

    #[test]
    fn overlapping_lists_end_instead_of_filling_the_memory() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("boot.wim");
        // Folders whose lists begin one entry further each in the same long list of files.
        const FOLDERS: usize = 50;
        const FILES: usize = 2000;
        let folder = |below: usize| dentry("x", true, below as u64, &[0; 20], false);
        let start = 8 + dentry("", true, 0, &[0; 20], false).len();
        let entry = folder(0).len();
        let files = start + FOLDERS * entry + 8;
        let mut metadata = vec![8, 0, 0, 0, 0, 0, 0, 0];
        metadata.extend(dentry("", true, start as u64, &[0; 20], false));
        (0..FOLDERS).for_each(|i| metadata.extend(folder(files + i * entry)));
        metadata.extend_from_slice(&[0; 8]);
        (0..FILES).for_each(|_| metadata.extend(dentry("x", false, 0, &[0; 20], false)));
        metadata.extend_from_slice(&[0; 8]);
        let mut wim = {
            std::fs::write(&path, self::wim(&[])).unwrap();
            Wim::open(&path).unwrap()
        };
        std::fs::write(&path, &metadata).unwrap();
        wim.file = File::open(&path).unwrap();
        wim.images[0] = Resource {
            stored: metadata.len() as u64,
            flags: METADATA,
            offset: 0,
            size: metadata.len() as u64,
        };
        let error = wim.files(1).unwrap_err();
        assert!(error.to_string().contains("folders are damaged"), "{error}");
    }

    #[test]
    fn chunks_come_from_their_list() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("a.wim");
        std::fs::write(&path, wim(&[])).unwrap();
        let mut wim = Wim::open(&path).unwrap();
        // Two chunks that did not get smaller are stored as they are.
        let data: Vec<u8> = (0..CHUNK + 10).map(|i| i as u8).collect();
        let mut stored = (CHUNK as u32).to_le_bytes().to_vec();
        stored.extend_from_slice(&data);
        std::fs::write(&path, &stored).unwrap();
        wim.file = File::open(&path).unwrap();
        let resource = Resource {
            stored: stored.len() as u64,
            flags: COMPRESSED,
            offset: 0,
            size: data.len() as u64,
        };
        assert_eq!(wim.load(resource).unwrap(), data);
    }
}
