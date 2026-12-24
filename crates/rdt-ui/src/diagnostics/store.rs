//! Settings with secrets, and what must survive a restart: JSON files in a private folder of this
//! server. Never on the share, where every PC could read them.

use std::path::{Path, PathBuf};

use serde::de::DeserializeOwned;
use serde::Serialize;

use crate::{config, shares, AppState};

pub(crate) const FOLDER: &str = "RDT_STATE_DIR";

pub(crate) struct Store {
    folder: PathBuf,
    prefix: String,
    shares: Vec<PathBuf>,
}

/// A folder of this server, not of the share. The monitoring history is there as well.
pub(crate) fn folder() -> PathBuf {
    config::path(FOLDER).unwrap_or_else(|| {
        if cfg!(windows) {
            let base = std::env::var_os("ProgramData").unwrap_or_else(|| r"C:\ProgramData".into());
            PathBuf::from(base).join("RDT").join("server")
        } else {
            PathBuf::from("/var/lib/rdt/server")
        }
    })
}

/// `Deploy-1a2b3c4d`, the begin of every file of a share: servers of different shares do not mix.
pub(crate) fn prefix(root: &Path) -> String {
    let name: String = shares::short_name(&root.display().to_string())
        .chars()
        .filter(|c| c.is_ascii_alphanumeric())
        .take(32)
        .collect();
    let hash = rdt_agent::util::sha256(root.to_string_lossy().to_lowercase().as_bytes());
    format!("{name}-{}", &hash[..8])
}

impl Store {
    pub fn of(state: &AppState) -> Self {
        let listed = state.links.iter().map(|link| PathBuf::from(&link.path));
        Self::new(folder(), state.share.root(), listed.collect())
    }

    pub fn new(folder: PathBuf, root: &Path, mut shares: Vec<PathBuf>) -> Self {
        shares.push(root.to_path_buf());
        Store {
            folder,
            prefix: prefix(root),
            shares,
        }
    }

    fn path(&self, name: &str) -> PathBuf {
        self.folder.join(format!("{}-{name}.json", self.prefix))
    }

    /// `None` when nothing was saved yet.
    pub fn read<T: DeserializeOwned>(&self, name: &str) -> Result<Option<T>, String> {
        let path = self.path(name);
        let named = |error: &dyn std::fmt::Display| format!("cannot read {}: {error}", path.display());
        match std::fs::read(&path) {
            Ok(bytes) => serde_json::from_slice(&bytes).map(Some).map_err(|e| named(&e)),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(None),
            Err(error) => Err(named(&error)),
        }
    }

    /// The folder appears with the first save: a server that needs none leaves no trace.
    pub fn write<T: Serialize>(&self, name: &str, value: &T) -> Result<(), String> {
        let named = |error: &dyn std::fmt::Display| format!("{FOLDER} {}: {error}", self.folder.display());
        rdt_share::passwords::private_dir_outside(&self.folder, &self.shares).map_err(|e| named(&e))?;
        let bytes = serde_json::to_vec_pretty(value).map_err(|e| named(&e))?;
        rdt_share::mutation::write_atomic(&self.path(name), &bytes).map_err(|e| named(&e))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn values_come_back_and_never_land_on_a_share() {
        let (share, folder) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
        let store = Store::new(folder.path().join("state"), share.path(), Vec::new());
        assert_eq!(store.read::<Vec<u8>>("x").unwrap(), None);
        store.write("x", &vec![1u8, 2]).unwrap();
        assert_eq!(store.read::<Vec<u8>>("x").unwrap(), Some(vec![1, 2]));
        std::fs::write(store.path("x"), "{broken").unwrap();
        assert!(store.read::<Vec<u8>>("x").unwrap_err().contains("cannot read"));

        let inside = Store::new(share.path().join("state"), share.path(), Vec::new());
        assert!(inside.write("x", &1).unwrap_err().contains("inside a share"));
        assert!(!share.path().join("state").exists());
    }
}
