//! legacy deployment-environment variable store.
//!
//! Mirrors the role of `ZTIUtility.vbs`'s `Environment` object backed by
//! `VARIABLES.DAT` / the task-sequence environment (`ZTIGather.wsf` syncs the
//! two via `GetOSDV4`/`SetOSDV4` and `GetDAT`/`SetDAT`).
//!
//! Variables are case-insensitive (legacy treats them so). List values are stored
//! as a single comma-separated string, matching how legacy persists list
//! properties (e.g. `OSDApplications`), and exposed through `list_items`.

use std::collections::BTreeMap;

#[derive(Debug, Clone, Default)]
pub struct VariableStore {
    map: BTreeMap<String, String>,
}

impl VariableStore {
    pub fn new() -> Self {
        Self::default()
    }

    /// Case-insensitive get.
    pub fn get(&self, key: &str) -> Option<&str> {
        self.map.get(&key.to_lowercase()).map(|s| s.as_str())
    }

    /// Case-insensitive set (stores under the lower-cased key).
    pub fn set(&mut self, key: &str, value: impl Into<String>) {
        self.map.insert(key.to_lowercase(), value.into());
    }

    /// Numbered slots (`Key001`..`Key999` / `Key1`..`Key999`) up to the first gap.
    pub fn numbered_items(&self, key: &str) -> Vec<String> {
        let mut slots = Vec::new();
        for i in 1..=999 {
            let Some(v) = self
                .get(&format!("{key}{i:03}"))
                .filter(|v| !v.is_empty())
                .or_else(|| self.get(&format!("{key}{i}")))
                .filter(|v| !v.is_empty())
            else {
                break;
            };
            if !slots.iter().any(|item| item == v) {
                slots.push(v.to_string());
            }
        }
        slots
    }

    /// Numbered slots take precedence over a direct comma-separated list.
    pub fn list_items(&self, key: &str) -> Vec<String> {
        let slots = self.numbered_items(key);
        if !slots.is_empty() {
            return slots;
        }
        match self.get(key) {
            Some(v) if !v.trim().is_empty() => v
                .split(',')
                .map(|s| s.trim().to_string())
                .filter(|s| !s.is_empty())
                .collect(),
            _ => Vec::new(),
        }
    }

    pub fn iter(&self) -> impl Iterator<Item = (&String, &String)> {
        self.map.iter()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn numbered_precedence_and_gap() {
        let mut store = VariableStore::new();
        store.set("Apps001", "A");
        store.set("Apps1", "Ignored");
        store.set("Apps2", "B");
        store.set("Apps004", "AfterGap");
        assert_eq!(store.list_items("Apps"), ["A", "B"]);
    }

    #[test]
    fn case_insensitive_access() {
        let mut v = VariableStore::new();
        v.set("OSDComputerName", "PC01");
        assert_eq!(v.get("osdcomputername"), Some("PC01"));
        assert_eq!(v.get("OSDComputerName"), Some("PC01"));
        assert_eq!(v.get("OsDcOMpUtErNaMe"), Some("PC01"));
    }

    #[test]
    fn list_items_splits_scalar() {
        let mut v = VariableStore::new();
        v.set("Apps", "AppOne, AppTwo");
        assert_eq!(v.list_items("Apps"), vec!["AppOne".to_string(), "AppTwo".to_string()]);
    }

    #[test]
    fn empty_list_items() {
        let v = VariableStore::new();
        assert!(v.list_items("Nope").is_empty());
    }
}
