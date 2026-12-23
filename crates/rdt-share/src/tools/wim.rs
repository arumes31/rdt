//! Which images a WIM, SWM or ESD file holds, from the XML its header points to.

use std::fs::File;
use std::io::{self, Read, Seek, SeekFrom};
use std::path::Path;

const MAX_XML: u64 = 16 * 1024 * 1024;

/// The image indexes of the file, or why it is no usable image.
pub fn indexes(path: &Path) -> io::Result<Vec<u32>> {
    let bad = |what: &str| io::Error::new(io::ErrorKind::InvalidData, what.to_string());
    let mut file = File::open(path)?;
    let mut header = [0u8; 96];
    if file.read_exact(&mut header).is_err() || &header[..8] != b"MSWIM\0\0\0" {
        return Err(bad("the file is not a Windows image"));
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
    let doc = roxmltree::Document::parse(text.trim_start_matches('\u{feff}'))
        .map_err(|_| bad("the list of editions in the image is damaged"))?;
    Ok(doc
        .descendants()
        .filter(|n| n.tag_name().name().eq_ignore_ascii_case("IMAGE"))
        .filter_map(|n| n.attribute("INDEX")?.parse().ok())
        .collect())
}

/// A file that looks like an image with these editions.
#[cfg(test)]
pub fn sample(indexes: &[u32]) -> Vec<u8> {
    let images: String = indexes.iter().map(|i| format!("<IMAGE INDEX=\"{i}\"/>")).collect();
    let xml: Vec<u8> = format!("\u{feff}<WIM>{images}</WIM>")
        .encode_utf16()
        .flat_map(u16::to_le_bytes)
        .collect();
    let mut file = vec![0u8; 208];
    file[..8].copy_from_slice(b"MSWIM\0\0\0");
    file[72..80].copy_from_slice(&(xml.len() as u64 | 2 << 56).to_le_bytes());
    file[80..88].copy_from_slice(&208u64.to_le_bytes());
    file.extend(xml);
    file
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_the_editions_and_refuses_other_files() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("a.wim");
        std::fs::write(&path, sample(&[1, 6])).unwrap();
        assert_eq!(indexes(&path).unwrap(), [1, 6]);
        std::fs::write(&path, "short").unwrap();
        assert!(indexes(&path).is_err());
        let mut cut = sample(&[1]);
        cut.truncate(220);
        std::fs::write(&path, cut).unwrap();
        assert!(indexes(&path).unwrap_err().to_string().contains("incomplete"));
    }
}
