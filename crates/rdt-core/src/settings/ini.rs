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
    pub name: String,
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

    pub fn keys(&self) -> impl Iterator<Item = &str> {
        self.entries.iter().map(|(k, _)| k.as_str())
    }
}

/// A parsed INI document. Section/key lookup is case-insensitive; insertion
/// order of sections is preserved for deterministic iteration.
#[derive(Debug, Clone, Default)]
pub struct Ini {
    sections: BTreeMap<String, Section>,
    order: Vec<String>,
}

impl Ini {
    pub fn parse(text: &str) -> Self {
        let mut ini = Ini::default();
        let mut current = String::new();

        for raw in text.lines() {
            let line = raw.trim();
            if line.is_empty() || line.starts_with(';') || line.starts_with('#') {
                continue;
            }

            if line.starts_with('[') {
                if let Some(end) = line.find(']') {
                    let name = line[1..end].trim().to_string();
                    let key = name.to_lowercase();
                    if !ini.sections.contains_key(&key) {
                        ini.order.push(key.clone());
                    }
                    ini.sections.entry(key.clone()).or_insert_with(|| Section {
                        name: name.clone(),
                        entries: Vec::new(),
                    });
                    current = key;
                }
                continue;
            }

            if let Some((k, v)) = line.split_once('=') {
                let k = k.trim().to_string();
                let v = v.trim().to_string();
                if k.is_empty() {
                    continue;
                }
                // Keys before any section header land in an implicit "" section.
                let entry = ini.sections.entry(current.clone()).or_insert_with(|| Section {
                    name: current.clone(),
                    entries: Vec::new(),
                });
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

    pub fn section_names(&self) -> impl Iterator<Item = &str> {
        self.order.iter().map(|s| s.as_str())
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
