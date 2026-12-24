//! What of the share an agent may see, and what it gets instead of the original file.

use std::fs::File;
use std::io::{self, Read, Seek, SeekFrom};
use std::path::Path;
use std::time::SystemTime;

/// Tops of the share every agent keeps current.
const ALWAYS: [&str; 7] = [
    "control",
    "scripts",
    "engine",
    "tools",
    "templates",
    "task sequences",
    "powershell",
];
/// Tops that never leave the master: logs, captures, hardware hashes, boot images with accounts in them, and images
/// that were replaced.
const PRIVATE: [&str; 6] = ["logs", "captures", "boot", "autopilot", "migration", "servicing"];
const DRIVERS: [&str; 2] = ["driverpacks", "out-of-box drivers"];
const MAX_XML: u64 = 16 * 1024 * 1024;

/// `None`: agents never see the file. `Some(true)`: every agent keeps it current.
pub fn classify(path: &str) -> Option<bool> {
    let key = path.to_lowercase();
    // The tools' own staging and state folders start with a dot.
    if key.split('/').any(|part| part.starts_with('.')) {
        return None;
    }
    let Some((top, rest)) = key.split_once('/') else {
        return Some(true);
    };
    if PRIVATE.contains(&top) {
        return None;
    }
    let name = rest.rsplit('/').next().unwrap_or(rest);
    // The driver selection reads these before a deployment asks for the drivers themselves.
    let metadata =
        DRIVERS.contains(&top) && (name.ends_with(".inf") || matches!(name, "driverpack.txt" | "models.txt"));
    Some(ALWAYS.contains(&top) || metadata)
}

/// Whether the whole top folder of `path` is kept current. Quick scans look only there.
pub fn is_current(path: &str) -> bool {
    let key = path.to_lowercase();
    match key.split_once('/') {
        Some((top, _)) => ALWAYS.contains(&top),
        None => !key.starts_with('.'),
    }
}

/// The upper folders of the content with their times. New applications, images and driver packs change them, so this
/// tells cheaply that a look at the whole share is worth it.
pub fn folders(share: &Path) -> Vec<(String, Option<SystemTime>)> {
    let mut found = Vec::new();
    let mut level = vec![String::new()];
    for _ in 0..3 {
        let mut next = Vec::new();
        for folder in level {
            for entry in std::fs::read_dir(share.join(&folder)).into_iter().flatten().flatten() {
                let path = format!("{folder}{}/", entry.file_name().to_string_lossy());
                if entry.file_type().is_ok_and(|kind| kind.is_dir()) && classify(&format!("{path}x")) == Some(false) {
                    // The listing of the parent can carry an older time on Windows.
                    let time = std::fs::metadata(entry.path()).and_then(|m| m.modified()).ok();
                    found.push((path.clone(), time));
                    next.push(path);
                }
            }
        }
        level = next;
    }
    found.sort();
    found
}

pub fn is_image(path: &str) -> bool {
    let key = path.to_lowercase();
    key.ends_with(".wim") || key.ends_with(".esd")
}

/// The metadata a WIM carries about its editions, as UTF-8. `None` when the file is no WIM.
pub fn image_info(path: &Path) -> io::Result<Option<Vec<u8>>> {
    let mut file = File::open(path)?;
    let mut header = [0u8; 96];
    if file.metadata()?.len() < 96 {
        return Ok(None);
    }
    file.read_exact(&mut header)?;
    if &header[..8] != b"MSWIM\0\0\0" {
        return Ok(None);
    }
    let number = |at: usize| u64::from_le_bytes(header[at..at + 8].try_into().expect("eight bytes"));
    // The top byte of the size holds flags.
    let (size, offset) = (number(72) & 0x00ff_ffff_ffff_ffff, number(80));
    if !(2..=MAX_XML).contains(&size) {
        return Ok(None);
    }
    file.seek(SeekFrom::Start(offset))?;
    let mut raw = vec![0u8; size as usize];
    if file.read_exact(&mut raw).is_err() {
        return Ok(None);
    }
    let units: Vec<u16> = raw
        .as_chunks::<2>()
        .0
        .iter()
        .map(|pair| u16::from_le_bytes(*pair))
        .collect();
    let text = String::from_utf16_lossy(&units);
    Ok(Some(text.trim_start_matches('\u{feff}').as_bytes().to_vec()))
}

pub use rdt_share::passwords::{filter, is_filtered, is_secret_name, ANSWER, BOOTSTRAP};

#[cfg(test)]
mod tests {
    use super::*;

    pub(crate) fn wim(xml: &str) -> Vec<u8> {
        let body: Vec<u8> = std::iter::once(0xfeffu16)
            .chain(xml.encode_utf16())
            .flat_map(u16::to_le_bytes)
            .collect();
        let mut out = vec![0u8; 208];
        out[..8].copy_from_slice(b"MSWIM\0\0\0");
        out[72..80].copy_from_slice(&(body.len() as u64 | 0x0200_0000_0000_0000).to_le_bytes());
        out[80..88].copy_from_slice(&208u64.to_le_bytes());
        out.extend(body);
        out
    }

    #[test]
    fn files_are_sorted_by_where_they_are() {
        for path in [
            "Control/TaskSequences.xml",
            "Scripts/a.ps1",
            "Tools/x64/x.exe",
            "Media.tag",
            "DriverPacks/Lenovo/21AB/net/e1.INF",
            "DriverPacks/Lenovo/21AB/DriverPack.txt",
        ] {
            assert_eq!(classify(path), Some(true), "{path}");
        }
        for path in [
            "Operating Systems/W11/install.wim",
            "Applications/7-Zip/x.inf",
            "DriverPacks/Lenovo/21AB/net/e1.sys",
        ] {
            assert_eq!(classify(path), Some(false), "{path}");
        }
        for path in [
            ".rdt-state/write.lock",
            "Logs/audit.jsonl",
            "Boot/LiteTouchPE_x64.wim",
            "Captures/a.wim",
            "DriverPacks/.rdt-x/a.inf",
            "Control/.rdt-atomic-1",
            "Autopilot/a.csv",
            "Servicing/Previous/Operating Systems/W11/install.wim",
        ] {
            assert_eq!(classify(path), None, "{path}");
        }
    }

    #[test]
    fn new_content_shows_in_the_upper_folders() {
        let dir = tempfile::tempdir().unwrap();
        let add = |path: &str| std::fs::create_dir_all(dir.path().join(path)).unwrap();
        for path in [
            "Control/W",
            "Applications/A",
            "DriverPacks/Lenovo/21AB/net",
            "Logs/x",
            "Applications/.rdt-x",
        ] {
            add(path);
        }
        let first = folders(dir.path());
        let names: Vec<_> = first.iter().map(|(path, _)| path.as_str()).collect();
        assert_eq!(
            names,
            [
                "Applications/",
                "Applications/A/",
                "DriverPacks/",
                "DriverPacks/Lenovo/",
                "DriverPacks/Lenovo/21AB/"
            ]
        );
        add("Control/New");
        assert_eq!(folders(dir.path()), first);
        add("DriverPacks/Lenovo/21CD");
        assert_ne!(folders(dir.path()), first);
    }

    #[test]
    fn a_windows_image_tells_its_editions() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("install.wim");
        std::fs::write(&path, wim("<WIM><IMAGE INDEX=\"1\"/></WIM>")).unwrap();
        assert_eq!(image_info(&path).unwrap().unwrap(), b"<WIM><IMAGE INDEX=\"1\"/></WIM>");
        std::fs::write(&path, b"short").unwrap();
        assert_eq!(image_info(&path).unwrap(), None);
        std::fs::write(&path, vec![0u8; 300]).unwrap();
        assert_eq!(image_info(&path).unwrap(), None);
    }

    #[test]
    fn rules_lose_their_passwords_and_nothing_else() {
        let ini = "[Default]\r\nAdminPassword=Example-1\r\nSkipAdminPassword=YES\r\n;DomainAdminPassword=old\r\nTimeZoneName=x=y\r\n[PC 1]\r\nBDEPin = 1234\r\nEventToken=\r\n";
        let (out, secrets) = filter("Control/CustomSettings.ini", ini.as_bytes().to_vec()).unwrap();
        assert_eq!(
            String::from_utf8(out).unwrap(),
            "[Default]\r\nAdminPassword=\r\nSkipAdminPassword=YES\r\n;DomainAdminPassword=\r\nTimeZoneName=x=y\r\n[PC 1]\r\nBDEPin =\r\nEventToken=\r\n"
        );
        let found: Vec<_> = secrets
            .iter()
            .map(|s| (s.section.as_str(), s.name.as_str(), s.value.as_str()))
            .collect();
        assert_eq!(
            found,
            [("Default", "AdminPassword", "Example-1"), ("PC 1", "BDEPin", "1234")]
        );
    }

    #[test]
    fn the_last_of_two_equal_rules_counts() {
        let values = |ini: &str| {
            let (_, secrets) = filter("Control/CustomSettings.ini", ini.as_bytes().to_vec()).unwrap();
            secrets.into_iter().map(|s| s.value).collect::<Vec<_>>()
        };
        assert_eq!(values("[Default]\nAdminPassword=old\nadminpassword=new\n"), ["new"]);
        assert!(values("[Default]\nAdminPassword=old\nAdminPassword=\n").is_empty());
        assert_eq!(values("[A]\nAdminPassword=a\n[B]\nAdminPassword=b\n"), ["a", "b"]);
    }

    #[test]
    fn answer_files_and_machine_records_lose_their_passwords() {
        let xml = "<unattend xmlns=\"urn:x\"><AutoLogon><Password><Value>one</Value><PlainText>true</PlainText></Password></AutoLogon><AdministratorPassword><Value></Value></AdministratorPassword><Credentials><Password>two</Password></Credentials><Value>keep</Value></unattend>";
        let (out, secrets) = filter("Control/W11/Unattend.xml", xml.as_bytes().to_vec()).unwrap();
        // Every password goes back to its place: the empty one in between counts.
        let found: Vec<_> = secrets.iter().map(|s| (s.name.as_str(), s.value.as_str())).collect();
        assert_eq!(found, [("0/3", "one"), ("2/3", "two")]);
        assert_eq!(secrets[0].section, "answer:Control/W11/Unattend.xml");
        let out = String::from_utf8(out).unwrap();
        assert!(!out.contains("one") && !out.contains("two") && out.contains("keep") && out.contains("PlainText>true"));

        let xml = "<machines><machine guid=\"{1}\"><variables><variable name=\"AdminPassword\">a&amp;b</variable><variable name=\"JoinDomain\">x</variable></variables></machine></machines>";
        let (out, secrets) = filter("Control/Machines.xml", xml.as_bytes().to_vec()).unwrap();
        assert!(String::from_utf8(out)
            .unwrap()
            .contains("<variable name=\"AdminPassword\"></variable><variable name=\"JoinDomain\">x<"));
        assert_eq!(
            (secrets[0].section.as_str(), secrets[0].value.as_str()),
            ("machine:{1}", "a&b")
        );
        assert!(filter("Control/Machines.xml", b"<broken".to_vec()).is_err());
    }
}
