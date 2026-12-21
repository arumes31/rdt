//! Hardware IDs of driver INFs, written as `<PNPID>` entries on import so the
//! engine can pick drivers by device (the DriverInjectionMode=Auto).

use std::collections::{BTreeSet, HashMap};
use std::path::Path;

/// Device IDs listed in the models sections that `[Manufacturer]` names,
/// including decorated ones (`Models.NTamd64.10.0`). `%token%` IDs resolve
/// through `[Strings]`. Sorted, de-duplicated case-insensitively.
pub fn hardware_ids(text: &str) -> Vec<String> {
    let mut sections: HashMap<String, Vec<&str>> = HashMap::new();
    let mut current: Option<String> = None;
    for raw in text.lines() {
        let line = raw.split(';').next().unwrap_or("").trim();
        if line.is_empty() {
            continue;
        }
        if line.starts_with('[') && line.ends_with(']') {
            let name = line[1..line.len() - 1].trim().to_ascii_lowercase();
            sections.entry(name.clone()).or_default();
            current = Some(name);
        } else if let Some(name) = &current {
            sections.get_mut(name).unwrap().push(line);
        }
    }
    fn value(line: &str) -> Option<(&str, &str)> {
        line.split_once('=').map(|(k, v)| (k.trim(), v.trim()))
    }
    let unquote = |s: &str| s.trim().trim_matches('"').to_string();
    let strings: HashMap<String, String> = sections
        .get("strings")
        .into_iter()
        .flatten()
        .filter_map(|l| value(l))
        .map(|(k, v)| (k.to_ascii_lowercase(), unquote(v)))
        .collect();
    let models: Vec<String> = sections
        .get("manufacturer")
        .into_iter()
        .flatten()
        .filter_map(|l| value(l))
        .map(|(_, v)| unquote(v.split(',').next().unwrap_or("")).to_ascii_lowercase())
        .filter(|m| !m.is_empty())
        .collect();

    let mut seen = BTreeSet::new();
    let mut ids = Vec::new();
    for (name, lines) in &sections {
        if !models.iter().any(|m| name == m || name.starts_with(&format!("{m}."))) {
            continue;
        }
        for (_, rest) in lines.iter().filter_map(|l| value(l)) {
            for id in rest.split(',').skip(1) {
                let mut id = unquote(id);
                if id.len() > 2 && id.starts_with('%') && id.ends_with('%') {
                    if let Some(s) = strings.get(&id[1..id.len() - 1].to_ascii_lowercase()) {
                        id = s.clone();
                    }
                }
                if !id.is_empty() && seen.insert(id.to_ascii_uppercase()) {
                    ids.push(id);
                }
            }
        }
    }
    ids.sort_by_key(|id| id.to_ascii_uppercase());
    ids
}

/// INF text, UTF-16 (with BOM) or UTF-8/ANSI.
fn read_inf(path: &Path) -> String {
    let bytes = std::fs::read(path).unwrap_or_default();
    if bytes.starts_with(&[0xFF, 0xFE]) {
        let units: Vec<u16> = bytes[2..]
            .as_chunks::<2>()
            .0
            .iter()
            .map(|c| u16::from_le_bytes([c[0], c[1]]))
            .collect();
        String::from_utf16_lossy(&units)
    } else {
        String::from_utf8_lossy(&bytes).into_owned()
    }
}

/// Hardware IDs of every INF below `dir`.
pub fn folder_hardware_ids(dir: &Path) -> Vec<String> {
    let mut seen = BTreeSet::new();
    let mut ids = Vec::new();
    let mut stack = vec![dir.to_path_buf()];
    while let Some(dir) = stack.pop() {
        if !std::fs::symlink_metadata(&dir).is_ok_and(|m| m.is_dir() && !rdt_share::mutation::is_link(&m)) {
            continue;
        }
        let Ok(entries) = std::fs::read_dir(&dir) else { continue };
        for entry in entries.flatten() {
            let path = entry.path();
            let Ok(meta) = std::fs::symlink_metadata(&path) else {
                continue;
            };
            if rdt_share::mutation::is_link(&meta) {
                continue;
            }
            if meta.is_dir() {
                stack.push(path);
            } else if meta.is_file() && path.extension().is_some_and(|e| e.eq_ignore_ascii_case("inf")) {
                for id in hardware_ids(&read_inf(&path)) {
                    if seen.insert(id.to_ascii_uppercase()) {
                        ids.push(id);
                    }
                }
            }
        }
    }
    ids
}

#[cfg(test)]
mod tests {
    use super::*;

    const INF: &str = r#"
[Version]
Signature = "$WINDOWS NT$"

[Manufacturer]
%Mfg% = Contoso, NTamd64.10.0, NTx86 ; decorations

[Contoso.NTamd64.10.0]
%Desc%   = Install, PCI\VEN_8086&DEV_15F3 , PCI\VEN_8086&DEV_15F3&SUBSYS_00001234
%Desc2%  = Install, %WifiId%

[Contoso.NTx86]
%Desc% = Install, "PCI\VEN_8086&DEV_15F3"

[Install]
CopyFiles = Files, PCI\NOT_AN_ID

[Strings]
Mfg = "Contoso"
WifiId = "USB\VID_1234&PID_5678"
"#;

    #[test]
    fn decorated_models_tokens_and_lists() {
        assert_eq!(
            hardware_ids(INF),
            vec![
                "PCI\\VEN_8086&DEV_15F3",
                "PCI\\VEN_8086&DEV_15F3&SUBSYS_00001234",
                "USB\\VID_1234&PID_5678",
            ]
        );
    }

    #[test]
    fn undecorated_models_section() {
        let inf = "[Manufacturer]\nAcme=Acme\n[Acme]\nDev = Inst, ACPI\\ACME0001\n";
        assert_eq!(hardware_ids(inf), vec!["ACPI\\ACME0001"]);
    }

    #[test]
    fn no_manufacturer_no_ids() {
        assert!(hardware_ids("[Version]\nClass=Net\n").is_empty());
    }

    #[test]
    fn folder_reads_utf16_infs() {
        let dir = tempfile::tempdir().unwrap();
        let sub = dir.path().join("x64");
        std::fs::create_dir(&sub).unwrap();
        let mut bytes = vec![0xFF, 0xFE];
        for unit in "[Manufacturer]\r\nA=M\r\n[M]\r\nD=I,HDAUDIO\\FUNC_01\r\n".encode_utf16() {
            bytes.extend_from_slice(&unit.to_le_bytes());
        }
        std::fs::write(sub.join("audio.INF"), bytes).unwrap();
        assert_eq!(folder_hardware_ids(dir.path()), vec!["HDAUDIO\\FUNC_01"]);
    }
}
