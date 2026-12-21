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

    pub fn remove(&mut self, key: &str) -> Option<String> {
        self.map.remove(&key.to_lowercase())
    }

    pub fn contains(&self, key: &str) -> bool {
        self.map.contains_key(&key.to_lowercase())
    }

    /// Numbered slots take precedence over a direct comma-separated list.
    pub fn list_items(&self, key: &str) -> Vec<String> {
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

    /// Append an item to a comma-separated list if not already present
    /// (case-insensitive). Returns true when the item was added.
    pub fn add_list_item(&mut self, key: &str, item: &str) -> bool {
        let item = item.trim();
        if item.is_empty() {
            return false;
        }
        let mut items = self.list_items(key);
        if items.iter().any(|i| i.eq_ignore_ascii_case(item)) {
            return false;
        }
        for i in 1..=999 {
            let slot = format!("{key}{i:03}");
            if self.get(&slot).is_none_or(str::is_empty) && self.get(&format!("{key}{i}")).is_none_or(str::is_empty) {
                if i == 1 {
                    break;
                }
                self.set(&slot, item);
                return true;
            }
            if i == 999 {
                return false;
            }
        }
        items.push(item.to_string());
        self.set(key, items.join(","));
        true
    }

    pub fn len(&self) -> usize {
        self.map.len()
    }

    pub fn is_empty(&self) -> bool {
        self.map.is_empty()
    }

    pub fn iter(&self) -> impl Iterator<Item = (&String, &String)> {
        self.map.iter()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn numbered_append() {
        let mut store = VariableStore::new();
        store.set("Apps1", "A");
        assert!(store.add_list_item("Apps", "B"));
        assert!(!store.add_list_item("Apps", "b"));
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
    fn list_items_round_trip() {
        let mut v = VariableStore::new();
        assert!(v.add_list_item("Apps", "AppOne"));
        assert!(v.add_list_item("Apps", "AppTwo"));
        assert!(!v.add_list_item("Apps", "appone")); // duplicate, case-insensitive
        assert_eq!(v.list_items("Apps"), vec!["AppOne".to_string(), "AppTwo".to_string()]);
        assert_eq!(v.get("Apps"), Some("AppOne,AppTwo"));
    }

    #[test]
    fn empty_list_items() {
        let v = VariableStore::new();
        assert!(v.list_items("Nope").is_empty());
    }
}
