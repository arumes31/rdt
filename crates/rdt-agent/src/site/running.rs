//! The catalogs of the deployments that run here, as they were when each began. The master can take an
//! application back meanwhile: the PC still finds it, and nobody else does.

use std::collections::HashSet;
use std::io;
use std::path::PathBuf;

use rusqlite::OptionalExtension;

use super::store::{oldest, Store};
use crate::master::index::sql;
use crate::protocol::LOCAL_DIR;
use crate::util::sha256;

/// Those the engine reads again while it deploys. `Get-RdtCatalogFile` knows the same names.
const CATALOGS: [&str; 2] = ["Applications.xml", "OperatingSystems.xml"];

/// The ID of a deployment comes from a PC: it must not lead out of the folder.
fn name(deployment: &str) -> String {
    sha256(deployment.as_bytes())[..32].to_string()
}

impl Store {
    fn running_folder(&self) -> PathBuf {
        self.share().join(LOCAL_DIR).join("running")
    }

    /// Only the first call for a deployment does something.
    pub fn keep_catalogs(&self, deployment: &str) -> io::Result<()> {
        let folder = self.running_folder().join(name(deployment));
        if folder.is_dir() {
            return Ok(());
        }
        std::fs::create_dir_all(&folder)?;
        for catalog in CATALOGS {
            let shown: Option<String> = self
                .db()
                .query_row(
                    "SELECT path FROM links WHERE key = ?1",
                    [format!("control/{}", catalog.to_lowercase())],
                    |row| row.get(0),
                )
                .optional()
                .map_err(sql)?;
            let Some(shown) = shown else { continue };
            super::store::write_copy(&folder.join(catalog), &std::fs::read(self.share().join(shown))?)?;
        }
        Ok(())
    }

    /// Remove those of deployments that ended.
    pub(super) fn drop_catalogs(&self, now: u64) -> io::Result<()> {
        let running: HashSet<String> = {
            let db = self.db();
            let mut statement = db
                .prepare("SELECT id FROM deployments WHERE finished = 0 AND alive >= ?1")
                .map_err(sql)?;
            let rows = statement
                .query_map([oldest(now)], |row| row.get::<_, String>(0))
                .map_err(sql)?;
            rows.map(|id| id.map(|id| name(&id)))
                .collect::<Result<_, _>>()
                .map_err(sql)?
        };
        let entries = match std::fs::read_dir(self.running_folder()) {
            Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(()),
            entries => entries?,
        };
        for entry in entries {
            let entry = entry?;
            if !running.contains(entry.file_name().to_string_lossy().as_ref()) {
                std::fs::remove_dir_all(entry.path())?;
            }
        }
        Ok(())
    }
}
