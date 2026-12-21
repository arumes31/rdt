//! Local cache of the public winget catalog.
//!
//! The winget community source publishes `source2.msix`, a zip whose
//! `Public/index.db` is an SQLite database (schema 2.x): one `packages` row per
//! package with `id`, `name`, `moniker` and `latest_version`, plus
//! `norm_publishers2(norm_publisher, package)`. The extracted database is cached
//! in `Control\Winget\index.db` together with its refresh metadata.

use std::fs;
use std::io::{self, Cursor, Read};
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use rusqlite::{params, Connection, OpenFlags};
use serde::{Deserialize, Serialize};

pub const SOURCE_URL: &str = "https://cdn.winget.microsoft.com/cache/source2.msix";
const INDEX: &str = "index.db";
const META: &str = "source.json";
const MAX_DOWNLOAD: u64 = 256 * 1024 * 1024;
pub const MAX_RESULTS: usize = 100;

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Package {
    pub id: String,
    pub name: String,
    pub publisher: String,
    pub version: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CatalogInfo {
    pub source_url: String,
    /// Unix seconds of the last download.
    pub downloaded: u64,
    pub packages: u64,
}

pub fn dir(share_root: &Path) -> PathBuf {
    share_root.join("Control").join("Winget")
}

/// Winget ids are `Publisher.Name`-style. Anything else is rejected so an id can
/// never inject into the generated command line.
pub fn valid_id(id: &str) -> bool {
    !id.is_empty()
        && id.len() <= 128
        && !id.starts_with(['-', '.'])
        && id.bytes().all(|b| b.is_ascii_alphanumeric() || b"._-+".contains(&b))
}

pub fn command_line(id: &str) -> String {
    format!(
        "winget install --id {id} --exact --source winget --silent --scope machine \
         --accept-package-agreements --accept-source-agreements --disable-interactivity"
    )
}

pub(crate) fn download() -> Result<Vec<u8>, String> {
    let mut response = ureq::get(SOURCE_URL)
        .config()
        .timeout_global(Some(std::time::Duration::from_secs(300)))
        .build()
        .call()
        .map_err(|e| format!("download {SOURCE_URL}: {e}"))?;
    let mut bytes = Vec::new();
    response
        .body_mut()
        .with_config()
        .limit(MAX_DOWNLOAD)
        .reader()
        .read_to_end(&mut bytes)
        .map_err(|e| format!("download {SOURCE_URL}: {e}"))?;
    Ok(bytes)
}

/// Extract `Public/index.db` from msix bytes into the cache.
pub fn install(share_root: &Path, msix: &[u8], source_url: &str) -> Result<CatalogInfo, String> {
    let dir = dir(share_root);
    fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
    let mut archive = zip::ZipArchive::new(Cursor::new(msix)).map_err(|e| format!("source package: {e}"))?;
    let mut entry = archive
        .by_name("Public/index.db")
        .map_err(|e| format!("source package has no Public/index.db: {e}"))?;
    let tmp = dir.join(format!("index-{}.tmp", uuid::Uuid::new_v4()));
    let result = (|| {
        let mut out = fs::File::create(&tmp).map_err(|e| e.to_string())?;
        io::copy(&mut entry, &mut out).map_err(|e| e.to_string())?;
        drop(out);
        let packages = count(&tmp)?;
        let info = CatalogInfo {
            source_url: source_url.to_string(),
            downloaded: SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .map(|d| d.as_secs())
                .unwrap_or(0),
            packages,
        };
        let json = serde_json::to_string(&info).map_err(|e| e.to_string())?;
        record_info(&tmp, &json).map_err(|e| format!("winget metadata: {e}"))?;
        let _publish = INDEX_LOCK.write().unwrap_or_else(|e| e.into_inner());
        fs::rename(&tmp, dir.join(INDEX)).map_err(|e| e.to_string())?;
        Ok(info)
    })();
    if result.is_err() {
        let _ = fs::remove_file(tmp);
    }
    result
}

// Commit the metadata in the staged DB so one rename publishes the entire cache.
fn record_info(path: &Path, json: &str) -> rusqlite::Result<()> {
    let db = Connection::open_with_flags(path, OpenFlags::SQLITE_OPEN_READ_WRITE)?;
    db.pragma_update(None, "trusted_schema", false)?;
    db.query_row("PRAGMA journal_mode=DELETE", [], |_| Ok(()))?;
    db.execute("CREATE TABLE rdt_catalog_info(metadata TEXT NOT NULL)", [])?;
    db.execute("INSERT INTO rdt_catalog_info VALUES (?1)", [json])?;
    db.close().map_err(|(_, e)| e)
}

static INDEX_LOCK: std::sync::RwLock<()> = std::sync::RwLock::new(());

pub fn info(share_root: &Path) -> Option<CatalogInfo> {
    let _reader = INDEX_LOCK.read().unwrap_or_else(|e| e.into_inner());
    let db = index(share_root).ok()?;
    if db.table_exists(None, "rdt_catalog_info").ok()? {
        let json: String = db
            .query_row("SELECT metadata FROM rdt_catalog_info", [], |row| row.get(0))
            .ok()?;
        return serde_json::from_str(&json).ok();
    }
    // Older downloads stored the info in a separate JSON file.
    let bytes = fs::read(dir(share_root).join(META)).ok()?;
    serde_json::from_slice(&bytes).ok()
}

fn open(path: &Path) -> Result<Connection, String> {
    Connection::open_with_flags(path, OpenFlags::SQLITE_OPEN_READ_ONLY).map_err(|e| format!("winget catalog: {e}"))
}

fn count(path: &Path) -> Result<u64, String> {
    open(path)?
        .query_row("SELECT count(*) FROM packages", [], |r| r.get::<_, i64>(0))
        .map(|n| n as u64)
        .map_err(|e| format!("winget catalog is not a schema 2 index: {e}"))
}

fn index(share_root: &Path) -> Result<Connection, String> {
    let path = dir(share_root).join(INDEX);
    if !path.is_file() {
        return Err("the winget catalog has not been downloaded yet; refresh it first".into());
    }
    open(&path)
}

const SELECT: &str = "SELECT p.id, p.name, p.latest_version FROM packages p";

fn row(r: &rusqlite::Row<'_>) -> rusqlite::Result<Package> {
    let id: String = r.get(0)?;
    // The index only keeps a normalized publisher; the id prefix is the readable one.
    let publisher = id.split('.').next().unwrap_or_default().to_string();
    Ok(Package {
        id,
        name: r.get(1)?,
        version: r.get(2)?,
        publisher,
    })
}

/// Case-insensitive substring search over id, name, moniker and publisher.
pub fn search(share_root: &Path, query: &str, limit: usize) -> Result<Vec<Package>, String> {
    let query = query.trim();
    if query.is_empty() {
        return Ok(Vec::new());
    }
    let escaped: String = query
        .chars()
        .flat_map(|c| match c {
            '%' | '_' | '\\' => vec!['\\', c],
            c => vec![c],
        })
        .collect();
    let pattern = format!("%{escaped}%");
    let _reader = INDEX_LOCK.read().unwrap_or_else(|e| e.into_inner());
    let conn = index(share_root)?;
    // The catalog indexes publisher first. Collect matching row IDs once instead
    // of rescanning every publisher for each package.
    let sql = format!(
        "{SELECT} WHERE p.id LIKE ?1 ESCAPE '\\' OR p.name LIKE ?1 ESCAPE '\\' \
         OR p.moniker LIKE ?1 ESCAPE '\\' \
         OR p.rowid IN (SELECT n.package FROM norm_publishers2 n WHERE n.norm_publisher LIKE ?1 ESCAPE '\\') \
         ORDER BY lower(p.id) <> lower(?2), lower(p.moniker) IS NOT lower(?2), lower(p.id) LIMIT ?3"
    );
    let mut stmt = conn.prepare(&sql).map_err(|e| e.to_string())?;
    let rows = stmt
        .query_map(params![pattern, query, limit.min(MAX_RESULTS) as i64], row)
        .map_err(|e| e.to_string())?;
    rows.collect::<rusqlite::Result<_>>().map_err(|e| e.to_string())
}

/// Exact, case-insensitive id lookup.
pub fn find(share_root: &Path, id: &str) -> Result<Option<Package>, String> {
    let _reader = INDEX_LOCK.read().unwrap_or_else(|e| e.into_inner());
    let conn = index(share_root)?;
    let mut stmt = conn
        .prepare(&format!("{SELECT} WHERE p.id = ?1 COLLATE NOCASE LIMIT 1"))
        .map_err(|e| e.to_string())?;
    let mut rows = stmt.query_map([id], row).map_err(|e| e.to_string())?;
    rows.next().transpose().map_err(|e| e.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ids_are_validated() {
        assert!(valid_id("Mozilla.Firefox"));
        assert!(valid_id("Notepad++.Notepad++"));
        assert!(valid_id("Example.Runtime.2015+.x64"));
        for bad in ["", "a b", "x&calc", "x\"y", "-x", "a|b", "a;b", "Allen&Heath.X"] {
            assert!(!valid_id(bad), "{bad}");
        }
    }
}
