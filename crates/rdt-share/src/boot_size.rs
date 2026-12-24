//! What takes the room in a boot image, by part. Reads the image itself, without DISM.

use std::collections::BTreeMap;
use std::io;
use std::path::Path;

use serde::{Deserialize, Serialize};

use crate::wim::{Entry, Wim};

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Part {
    pub name: String,
    pub files: u64,
    /// Unpacked, as WinPE has it in memory.
    pub size: u64,
    /// In the file that goes over the network.
    pub stored: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Report {
    pub bytes: u64,
    pub compression: String,
    /// Largest first.
    pub parts: Vec<Part>,
}

/// The first match counts. Content that several files share counts at the first of them, so the component store,
/// which is linked to the system folders, comes last.
const PARTS: [(&str, &str); 14] = [
    ("deploy/powershell/", "PowerShell 7"),
    ("deploy/engine/", "RDT engine"),
    ("deploy/tools/", "Tools of the share"),
    ("deploy/", "Scripts and rules of the share"),
    ("windows/system32/driverstore/", "Drivers"),
    ("windows/system32/drivers/", "Drivers"),
    ("windows/inf/", "Drivers"),
    ("windows/microsoft.net/", ".NET Framework"),
    ("windows/assembly/", ".NET Framework"),
    ("windows/system32/windowspowershell/", "Windows PowerShell"),
    ("windows/fonts/", "Fonts"),
    ("windows/boot/", "Boot files"),
    ("windows/winsxs/", "Component store"),
    ("windows/", "Windows PE"),
];

fn part_of(path: &str) -> &'static str {
    let path = path.to_ascii_lowercase();
    let found = PARTS.iter().find(|(start, _)| path.starts_with(start));
    found.map_or("Other files", |(_, name)| name)
}

fn parts(entries: &[Entry]) -> Vec<Part> {
    let mut found: BTreeMap<&str, Part> = BTreeMap::new();
    for entry in entries {
        let name = part_of(&entry.path);
        let part = found.entry(name).or_insert_with(|| Part {
            name: name.into(),
            files: 0,
            size: 0,
            stored: 0,
        });
        part.files += 1;
        part.size += entry.size;
        part.stored += entry.stored;
    }
    let mut parts: Vec<Part> = found.into_values().collect();
    parts.sort_by_key(|part| std::cmp::Reverse(part.stored));
    parts
}

pub fn report(image: &Path) -> io::Result<Report> {
    let mut wim = Wim::open(image)?;
    // Sorted by path, `Windows/WinSxS` follows `Windows/System32`: it counts only what is there alone.
    let entries = wim.files(1)?;
    Ok(Report {
        bytes: std::fs::metadata(image)?.len(),
        compression: wim.compression.name().into(),
        parts: parts(&entries),
    })
}

/// The report as lines for a terminal or a log.
pub fn lines(report: &Report) -> Vec<String> {
    let mb = |bytes: u64| bytes as f64 / 1_048_576.0;
    let mut lines = vec![format!(
        "{:.1} MB, compression {}",
        mb(report.bytes),
        report.compression
    )];
    lines.extend(report.parts.iter().map(|part| {
        format!(
            "{:>8.1} MB  {:<32} {} files, {:.1} MB unpacked",
            mb(part.stored),
            part.name,
            part.files,
            mb(part.size)
        )
    }));
    lines
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn shared_content_counts_once_and_the_largest_part_comes_first() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("boot.wim");
        let image = crate::wim::test::wim(&[
            ("Windows/System32/a.dll", &[1; 100]),
            ("Windows/WinSxS/x/a.dll", &[1; 100]),
            ("Windows/System32/DriverStore/n.sys", &[2; 30]),
            ("Deploy/PowerShell/pwsh.dll", &[3; 500]),
            ("Unattend.xml", &[4; 5]),
        ]);
        std::fs::write(&path, &image).unwrap();
        let report = report(&path).unwrap();
        assert_eq!(report.bytes, image.len() as u64);
        let list: Vec<(&str, u64, u64)> = report
            .parts
            .iter()
            .map(|p| (p.name.as_str(), p.stored, p.size))
            .collect();
        assert_eq!(
            list,
            [
                ("PowerShell 7", 500, 500),
                ("Windows PE", 100, 100),
                ("Drivers", 30, 30),
                ("Other files", 5, 5),
                ("Component store", 0, 100),
            ]
        );
        assert!(lines(&report)[1].contains("PowerShell 7"));
    }
}
