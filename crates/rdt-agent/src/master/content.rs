//! What of the share an agent may see, and what it gets instead of the original file.

use std::fs::File;
use std::io::{self, Read, Seek, SeekFrom};
use std::path::Path;

use crate::protocol::Secret;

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
/// Tops that never leave the master: logs, captures, hardware hashes, and boot images with accounts in them.
const PRIVATE: [&str; 5] = ["logs", "captures", "boot", "autopilot", "migration"];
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

/// Names of rules whose value is a secret.
pub fn is_secret_name(name: &str) -> bool {
    let name = name.trim().to_ascii_lowercase();
    if name.starts_with("skip") || name == "osdbitlockercreaterecoverypassword" {
        return false;
    }
    [
        "password",
        "secret",
        "token",
        "productkey",
        "userdatakey",
        "api_key",
        "private_key",
    ]
    .iter()
    .any(|part| name.contains(part))
        || name.ends_with("pin")
}

fn has_secrets(path: &str) -> Option<Kind> {
    let key = path.to_lowercase();
    let rest = key
        .strip_prefix("control/")
        .or_else(|| key.strip_prefix("task sequences/"))?;
    match rest.rsplit('/').next()? {
        // Only the rule files the engine gets the passwords back into. Others stay as they are.
        "customsettings.ini" | "bootstrap.ini" if key.matches('/').count() == 1 => Some(Kind::Rules),
        "machines.xml" if key.matches('/').count() == 1 => Some(Kind::Machines),
        name if name.starts_with("unattend") && name.ends_with(".xml") => Some(Kind::Unattend),
        _ => None,
    }
}

#[derive(Clone, Copy, PartialEq)]
enum Kind {
    Rules,
    Machines,
    Unattend,
}

/// Whether agents get a changed copy of this file.
pub fn is_filtered(path: &str) -> bool {
    has_secrets(path).is_some()
}

/// The file without its passwords, and what was taken out.
pub fn filter(path: &str, bytes: Vec<u8>) -> io::Result<(Vec<u8>, Vec<Secret>)> {
    let Some(kind) = has_secrets(path) else {
        return Ok((bytes, Vec::new()));
    };
    let text = rdt_share::settings::decode_text(bytes)?;
    let (text, secrets) = match kind {
        Kind::Rules => filter_rules(&text),
        Kind::Machines => filter_machines(&text)?,
        Kind::Unattend => filter_unattend(&text, path)?,
    };
    Ok((text.into_bytes(), secrets))
}

fn filter_rules(text: &str) -> (String, Vec<Secret>) {
    let mut section = String::new();
    let mut secrets: Vec<Secret> = Vec::new();
    let mut out = String::with_capacity(text.len());
    for line in text.split_inclusive('\n') {
        let trimmed = line.trim();
        if let Some(name) = trimmed.strip_prefix('[').and_then(|l| l.strip_suffix(']')) {
            section = name.trim().to_string();
        }
        // A password somebody commented out is still a password.
        let bare = trimmed.trim_start_matches([';', '#', ' ', '\t']);
        match bare.split_once('=') {
            Some((name, value)) if is_secret_name(name) => {
                if bare.len() == trimmed.len() {
                    // The last of two equal names wins in the engine, also when it is empty.
                    secrets.retain(|s| {
                        !(s.section.eq_ignore_ascii_case(&section) && s.name.eq_ignore_ascii_case(name.trim()))
                    });
                }
                if bare.len() == trimmed.len() && !value.trim().is_empty() {
                    secrets.push(Secret {
                        section: section.clone(),
                        name: name.trim().to_string(),
                        value: value.trim().to_string(),
                    });
                }
                out.push_str(&line[..line.find('=').map_or(0, |at| at + 1)]);
                out.push_str(&line[line.trim_end_matches(['\r', '\n']).len()..]);
            }
            _ => out.push_str(line),
        }
    }
    (out, secrets)
}

/// Replace the text between the tags of `nodes` by nothing.
fn blank(text: &str, mut ranges: Vec<std::ops::Range<usize>>) -> String {
    ranges.sort_by_key(|range| std::cmp::Reverse(range.start));
    let mut out = text.to_string();
    for range in ranges {
        out.replace_range(range, "");
    }
    out
}

fn inner(node: roxmltree::Node<'_, '_>) -> Option<std::ops::Range<usize>> {
    let (first, last) = (node.first_child()?, node.last_child()?);
    Some(first.range().start..last.range().end)
}

fn parse(text: &str) -> io::Result<roxmltree::Document<'_>> {
    // A document that cannot be checked for passwords is not sent.
    roxmltree::Document::parse(text).map_err(|error| io::Error::new(io::ErrorKind::InvalidData, error.to_string()))
}

fn filter_machines(text: &str) -> io::Result<(String, Vec<Secret>)> {
    let document = parse(text)?;
    let mut secrets = Vec::new();
    let mut ranges = Vec::new();
    for machine in document.descendants().filter(|n| n.has_tag_name("machine")) {
        for variable in machine.descendants().filter(|n| n.has_tag_name("variable")) {
            let name = variable.attribute("name").unwrap_or_default();
            let value: String = variable
                .descendants()
                .filter_map(|n| n.is_text().then(|| n.text()).flatten())
                .collect();
            if let (true, false, Some(range)) = (is_secret_name(name), value.trim().is_empty(), inner(variable)) {
                ranges.push(range);
                secrets.push(Secret {
                    section: format!("machine:{}", machine.attribute("guid").unwrap_or_default()),
                    name: name.to_string(),
                    value,
                });
            }
        }
    }
    Ok((blank(text, ranges), secrets))
}

/// Section of a password from an answer file: this, and the path of the file.
pub const ANSWER: &str = "answer:";
/// Section of a password from `Bootstrap.ini`: this, and the section there.
pub const BOOTSTRAP: &str = "bootstrap:";

/// The engine puts the passwords back into its copy on the PC. It finds them by their number among
/// all places for a password, in the order of the document, empty ones included: `2/5` is the third
/// of five. Another count tells the engine that its copy is of another version.
fn filter_unattend(text: &str, path: &str) -> io::Result<(String, Vec<Secret>)> {
    let document = parse(text)?;
    let places: Vec<_> = document
        .descendants()
        .filter(|n| n.is_element())
        .filter(|n| {
            let name = n.tag_name().name();
            let password = |name: &str| name.to_ascii_lowercase().ends_with("password");
            (name == "Value" && n.parent_element().is_some_and(|p| password(p.tag_name().name())))
                || (password(name) && !n.children().any(|c| c.is_element()))
        })
        .collect();
    let total = places.len();
    let (mut ranges, mut secrets) = (Vec::new(), Vec::new());
    for (number, node) in places.into_iter().enumerate() {
        let value: String = node
            .children()
            .filter_map(|n| n.is_text().then(|| n.text()).flatten())
            .collect();
        if let (false, Some(range)) = (value.trim().is_empty(), inner(node)) {
            ranges.push(range);
            secrets.push(Secret {
                section: format!("{ANSWER}{path}"),
                name: format!("{number}/{total}"),
                value,
            });
        }
    }
    Ok((blank(text, ranges), secrets))
}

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
        ] {
            assert_eq!(classify(path), None, "{path}");
        }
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
