//! `.rdt-state\driver-use.json`: when a PC last needed each driver and driver pack, from the finish summaries.
//! The deployments themselves are forgotten after a while. This stays, so that what no PC needs any more stands out.

use std::collections::BTreeMap;
use std::path::Path;
use std::sync::{Mutex, PoisonError};

use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::share::guid_key;
use crate::{ops, AppState};

const FILE: &str = ".rdt-state/driver-use.json";
/// Two PCs can finish at the same time.
static WRITING: Mutex<()> = Mutex::new(());

#[derive(Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub(crate) struct DriverUse {
    /// By GUID, without braces.
    drivers: BTreeMap<String, u64>,
    /// By folder below `DriverPacks`, for example `lenovo\21cb`.
    packs: BTreeMap<String, u64>,
}

fn pack_key(make: &str, key: &str) -> String {
    format!("{make}\\{key}").to_lowercase()
}

impl DriverUse {
    /// A missing or broken file means that nothing is known.
    pub(crate) fn read(share: &Path) -> Self {
        std::fs::read(share.join(FILE))
            .ok()
            .and_then(|bytes| serde_json::from_slice(&bytes).ok())
            .unwrap_or_default()
    }

    pub(crate) fn driver(&self, guid: &str) -> Option<u64> {
        self.drivers.get(&guid_key(guid)).copied()
    }

    pub(crate) fn pack(&self, make: &str, key: &str) -> Option<u64> {
        self.packs.get(&pack_key(make, key)).copied()
    }

    /// Take over what a PC used. Returns whether it named anything.
    fn add(&mut self, time: u64, summary: &Value) -> bool {
        let mut any = false;
        let mut note = |map: &mut BTreeMap<String, u64>, key: String| {
            let last = map.entry(key).or_default();
            *last = time.max(*last);
            any = true;
        };
        for guid in summary
            .get("DriversUsed")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
        {
            if let Some(guid) = guid.as_str() {
                note(&mut self.drivers, guid_key(guid));
            }
        }
        if let Some(pack) = summary
            .get("DriverPackUsed")
            .and_then(Value::as_str)
            .filter(|p| !p.is_empty())
        {
            note(&mut self.packs, pack.replace('/', "\\").to_lowercase());
        }
        any
    }
}

/// Note what the PC of this summary used. Only what the share has is kept, so the file cannot grow without end.
pub(crate) fn record(state: &AppState, time: u64, summary: &Value) {
    if state.read_only {
        return;
    }
    let share = state.share.root();
    let _writing = WRITING.lock().unwrap_or_else(PoisonError::into_inner);
    let mut used = DriverUse::read(share);
    if !used.add(time, summary) {
        return;
    }
    // Without the catalog nothing is thrown away.
    if let Ok(drivers) = state.share.drivers() {
        let known: std::collections::BTreeSet<String> = drivers.iter().map(|d| guid_key(&d.guid)).collect();
        used.drivers.retain(|guid, _| known.contains(guid));
    }
    let packs = ops::scan_driver_packs(share);
    used.packs
        .retain(|name, _| packs.iter().any(|pack| *name == pack_key(&pack.make, &pack.key)));
    let written = serde_json::to_vec_pretty(&used)
        .map_err(std::io::Error::from)
        .and_then(|text| {
            rdt_share::mutation::ensure_plain(share, Path::new(FILE))?;
            std::fs::create_dir_all(share.join(".rdt-state"))?;
            crate::share::write_atomic(&share.join(FILE), &text)
        });
    if let Err(error) = written {
        eprintln!("WARN {FILE}: {error}");
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::history::tests::serve;
    use serde_json::json;

    #[test]
    fn the_last_use_is_kept_for_what_the_share_has() {
        let (share, folder) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
        let root = share.path();
        std::fs::create_dir_all(root.join("Control")).unwrap();
        std::fs::write(
            root.join("Control/Drivers.xml"),
            "<drivers><driver guid=\"{AB-1}\"><Name>Net</Name></driver><driver guid=\"{AB-2}\"><Name>Old</Name></driver></drivers>",
        )
        .unwrap();
        for pack in ["Lenovo/21CB", "Windows 11 x64/Lenovo/21ME"] {
            let path = root.join("DriverPacks").join(pack);
            std::fs::create_dir_all(&path).unwrap();
            std::fs::write(path.join("DriverPack.txt"), "Model=x").unwrap();
        }
        let state = serve(root, folder.path());

        record(&state, 5, &json!({ "Model": "from an older engine" }));
        assert!(!root.join(FILE).exists(), "nothing was named");
        record(
            &state,
            100,
            &json!({ "DriversUsed": ["{ab-1}", "{unknown}", 7], "DriverPackUsed": "Lenovo\\21CB" }),
        );
        // An upload that comes late does not turn the time back.
        record(
            &state,
            50,
            &json!({ "DriversUsed": ["{AB-1}"], "DriverPackUsed": "windows 11 x64\\lenovo\\21me" }),
        );
        record(&state, 60, &json!({ "DriverPackUsed": "..\\..\\Control" }));
        let used = DriverUse::read(root);
        assert_eq!((used.driver("{AB-1}"), used.driver("{AB-2}")), (Some(100), None));
        assert_eq!(used.pack("Lenovo", "21cb"), Some(100));
        assert_eq!(used.pack("Windows 11 x64\\Lenovo", "21ME"), Some(50));
        assert_eq!(
            (used.drivers.len(), used.packs.len()),
            (1, 2),
            "only what the share has"
        );

        std::fs::write(root.join(FILE), "broken").unwrap();
        assert_eq!(DriverUse::read(root), DriverUse::default());
    }
}
