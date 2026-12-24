//! Minimal INI parser matching legacy `CustomSettings.ini` conventions.
//!
//! Conventions honoured here (from the `ZTIUtility.vbs` reader):
//! * Sections are `[Name]`; keys are `Key=Value`.
//! * Section and key lookups are case-insensitive (legacy uses `vbTextCompare`).
//! * `;` and `#` start comments; blank lines are ignored.
//! * Duplicate keys: last one wins (legacy re-reads the section each time).
//! * Values are stored verbatim (no quote stripping) — substitution happens
//!   later in the rules engine.

use std::collections::BTreeMap;

/// One `[Section]` with ordered entries.
#[derive(Debug, Clone, Default)]
pub struct Section {
    pub entries: Vec<(String, String)>,
}

impl Section {
    /// Case-insensitive lookup; last entry wins.
    pub fn get(&self, key: &str) -> Option<&str> {
        self.entries
            .iter()
            .rev()
            .find(|(k, _)| k.eq_ignore_ascii_case(key))
            .map(|(_, v)| v.as_str())
    }
}

/// A parsed INI document. Section/key lookup is case-insensitive.
#[derive(Debug, Clone, Default)]
pub struct Ini {
    sections: BTreeMap<String, Section>,
}

impl Ini {
    pub fn parse(text: &str) -> Self {
        let mut ini = Ini::default();
        let mut current = String::new();
        let text = text.strip_prefix('\u{feff}').unwrap_or(text);

        for raw in text.lines() {
            let line = raw.trim();
            if line.is_empty() || line.starts_with(';') || line.starts_with('#') {
                continue;
            }

            // As on the PC, `[Default] ; comment` starts no section.
            let name = line.strip_prefix('[').and_then(|l| l.strip_suffix(']'));
            if let Some(name) = name.filter(|name| !name.is_empty()) {
                current = name.trim().to_lowercase();
                ini.sections.entry(current.clone()).or_default();
                continue;
            }

            if current.is_empty() {
                continue;
            }
            if let Some((k, v)) = line.split_once('=') {
                let k = k.trim().to_string();
                let v = v.trim().to_string();
                if k.is_empty() {
                    continue;
                }
                let entry = ini.sections.entry(current.clone()).or_default();
                // Last-write-wins: replace existing key, else push.
                if let Some(slot) = entry.entries.iter_mut().find(|(ek, _)| ek.eq_ignore_ascii_case(&k)) {
                    slot.1 = v;
                } else {
                    entry.entries.push((k, v));
                }
            }
        }

        ini
    }

    pub fn section(&self, name: &str) -> Option<&Section> {
        self.sections.get(&name.to_lowercase())
    }

    pub fn get(&self, section: &str, key: &str) -> Option<&str> {
        self.section(section).and_then(|s| s.get(key))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_sections_and_keys() {
        let ini = Ini::parse("[Settings]\r\nPriority=Default\n[Default]\nOSInstall=Y\n");
        assert_eq!(ini.get("Settings", "Priority"), Some("Default"));
        assert_eq!(ini.get("default", "osinstall"), Some("Y"));
        assert_eq!(ini.get("Default", "OSINSTALL"), Some("Y"));
    }

    #[test]
    fn strips_utf8_bom_and_ignores_pre_section_keys() {
        let ini = Ini::parse("\u{feff}Stray=1\n[Settings]\nPriority=Default\n");
        assert_eq!(ini.get("", "Stray"), None);
        assert_eq!(ini.get("Settings", "Priority"), Some("Default"));
    }

    #[test]
    fn comments_and_blank_lines_ignored() {
        let ini = Ini::parse("; comment\n# hash\n\n[Default]\nKey=Value\n");
        assert_eq!(ini.get("Default", "Key"), Some("Value"));
    }

    #[test]
    fn duplicate_key_last_wins() {
        let ini = Ini::parse("[A]\nX=1\nX=2\n");
        assert_eq!(ini.get("A", "X"), Some("2"));
    }

    #[test]
    fn value_with_equals_sign() {
        let ini = Ini::parse("[A]\nUrl=http://x/?a=1&b=2\n");
        assert_eq!(ini.get("A", "Url"), Some("http://x/?a=1&b=2"));
    }
}
