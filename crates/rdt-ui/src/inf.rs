//! Hardware IDs of driver INFs, written as `<PNPID>` entries on import so the
//! engine can pick drivers by device (the DriverInjectionMode=Auto).

use std::collections::{BTreeSet, HashMap};
use std::path::Path;

/// Device IDs listed in the models sections that `[Manufacturer]` names,
/// including decorated ones (`Models.NTamd64.10.0`). `%token%` IDs resolve
/// through `[Strings]` (and `[Strings.0409]`/`[Strings.*]`). Sorted, de-duplicated case-insensitively.
pub fn hardware_ids(text: &str) -> Vec<String> {
    let text = text.strip_prefix('\u{feff}').unwrap_or(text);
    let mut sections: HashMap<String, Vec<String>> = HashMap::new();
    let mut current: Option<String> = None;
    let mut continued = String::new();
    for raw in text.lines() {
        let stripped = strip_comment(raw).trim();
        let line = if let Some(rest) = stripped.strip_suffix('\\') {
            continued.push_str(rest);
            continue;
        } else if !continued.is_empty() {
            continued.push_str(stripped);
            std::mem::take(&mut continued)
        } else {
            stripped.to_string()
        };
        let line = line.trim();
        if line.is_empty() {
            continue;
        }
        if line.starts_with('[') && line.ends_with(']') {
            let name = line[1..line.len() - 1].trim().to_ascii_lowercase();
            sections.entry(name.clone()).or_default();
            current = Some(name);
        } else if let Some(name) = &current {
            sections.get_mut(name).unwrap().push(line.to_string());
        }
    }
    fn value(line: &str) -> Option<(&str, &str)> {
        line.split_once('=').map(|(k, v)| (k.trim(), v.trim()))
    }
    let unquote = |s: &str| s.trim().trim_matches('"').to_string();
    let mut strings: HashMap<String, String> = HashMap::new();
    let mut string_sections: Vec<&String> = sections
        .keys()
        .filter(|k| *k == "strings" || k.starts_with("strings."))
        .collect();
    string_sections.sort_by_key(|k| match k.as_str() {
        "strings" => (0, k.as_str()),
        "strings.0409" => (1, k.as_str()),
        _ => (2, k.as_str()),
    });
    for name in string_sections {
        for (k, v) in sections[name].iter().filter_map(|l| value(l)) {
            strings.entry(k.to_ascii_lowercase()).or_insert_with(|| unquote(v));
        }
    }
    let mut model_sections: BTreeSet<String> = BTreeSet::new();
    for (_, v) in sections
        .get("manufacturer")
        .into_iter()
        .flatten()
        .filter_map(|l| value(l))
    {
        let mut parts = v.split(',').map(unquote).filter(|p| !p.is_empty());
        let Some(base) = parts.next().map(|s| s.to_ascii_lowercase()) else {
            continue;
        };
        model_sections.insert(base.clone());
        for dec in parts {
            model_sections.insert(format!("{base}.{}", dec.to_ascii_lowercase()));
        }
    }

    let mut seen = BTreeSet::new();
    let mut ids = Vec::new();
    for (name, lines) in &sections {
        if !model_sections.contains(name) {
            continue;
        }
        for (_, rest) in lines.iter().filter_map(|l| value(l)) {
            for id in rest.split(',').skip(1) {
                let mut id = unquote(id);
                if id.len() > 2 && id.starts_with('%') && id.ends_with('%') {
                    let Some(s) = strings.get(&id[1..id.len() - 1].to_ascii_lowercase()) else {
                        continue;
                    };
                    id = s.clone();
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

/// Strip an INF `;` comment only outside double-quoted strings.
fn strip_comment(line: &str) -> &str {
    let mut in_quotes = false;
    for (idx, ch) in line.char_indices() {
        match ch {
            '"' => in_quotes = !in_quotes,
            ';' if !in_quotes => return &line[..idx],
            _ => {}
        }
    }
    line
}

const MAX_INF_BYTES: u64 = 8 << 20;

/// INF text, UTF-16LE/BE (with BOM) or UTF-8/ANSI, capped at 8 MiB.
fn read_inf(path: &Path) -> Option<String> {
    let meta = std::fs::symlink_metadata(path).ok()?;
    if !meta.is_file() || meta.len() > MAX_INF_BYTES {
        return None;
    }
    let bytes = std::fs::read(path).ok()?;
    if let Some(rest) = bytes.strip_prefix(&[0xFF, 0xFE]) {
        let units: Vec<u16> = rest
            .as_chunks::<2>()
            .0
            .iter()
            .map(|c| u16::from_le_bytes([c[0], c[1]]))
            .collect();
        Some(String::from_utf16_lossy(&units))
    } else if let Some(rest) = bytes.strip_prefix(&[0xFE, 0xFF]) {
        let units: Vec<u16> = rest
            .as_chunks::<2>()
            .0
            .iter()
            .map(|c| u16::from_be_bytes([c[0], c[1]]))
            .collect();
        Some(String::from_utf16_lossy(&units))
    } else {
        Some(String::from_utf8_lossy(&bytes).into_owned())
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
                let Some(text) = read_inf(&path) else { continue };
                for id in hardware_ids(&text) {
                    if seen.insert(id.to_ascii_uppercase()) {
                        ids.push(id);
                    }
                }
            }
        }
    }
    ids.sort_by_key(|id| id.to_ascii_uppercase());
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
    fn ignores_non_model_sections_handles_continuations_quotes_and_strings() {
        let inf = "\u{feff}[Manufacturer]\n%M%=Models, NTamd64\n[Models.NTamd64]\n\
            \"A;B\" = Inst, \\\n\"PCI\\VEN_10EC&DEV_8168;REV_01\", %Missing%\n\
            [Models.Services]\nX=Y, PCI\\BAD_SERVICE\n[Models.AddReg]\nX=Y, PCI\\BAD_REG\n\
            [Strings.0409]\nM=\"Realtek\"\n";
        assert_eq!(hardware_ids(inf), vec!["PCI\\VEN_10EC&DEV_8168;REV_01"]);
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
