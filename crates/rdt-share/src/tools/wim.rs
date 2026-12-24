//! Which images a WIM, SWM or ESD file holds, from the XML its header points to.

use std::io;
use std::path::Path;

/// The image indexes of the file, or why it is no usable image.
pub fn indexes(path: &Path) -> io::Result<Vec<u32>> {
    let text = crate::wim::description(path)?;
    let doc = roxmltree::Document::parse(&text).map_err(|_| {
        io::Error::new(
            io::ErrorKind::InvalidData,
            "the list of editions in the image is damaged",
        )
    })?;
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
