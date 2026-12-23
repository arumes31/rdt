//! Local cache of the public winget catalog.
//!
//! The winget community source publishes `source2.msix`, a zip whose
//! `Public/index.db` is an SQLite database (schema 2.x): one `packages` row per
//! package with `id`, `name`, `moniker` and `latest_version`, plus
//! `norm_publishers2(norm_publisher, package)`. The extracted database is cached
//! in `Control\Winget\index.db` together with its refresh metadata.

use std::fs;
use std::io::{self, Cursor, Read};
use std::ops::Range;
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use rusqlite::{params, Connection, OpenFlags};
use serde::{Deserialize, Serialize};

pub const SOURCE_URL: &str = "https://cdn.winget.microsoft.com/cache/source2.msix";
const INDEX: &str = "index.db";
const META: &str = "source.json";
const MAX_DOWNLOAD: u64 = 256 * 1024 * 1024;
const MAX_INDEX: u64 = 512 * 1024 * 1024;
pub const MAX_RESULTS: usize = 100;
const WINGET_HOSTS: &[&str] = &[".microsoft.com", ".azureedge.net", ".msedge.net"];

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

/// The command line that installs `version`: a winget command that pins one gets the new one, any
/// other stays as it is. `None` when the pinned version cannot be replaced.
pub(crate) fn repin(command: &str, version: &str) -> Option<String> {
    let parts = arguments(command);
    let text = |part: &Range<usize>| command[part.clone()].trim_matches('"').to_ascii_lowercase();
    if !parts
        .first()
        .is_some_and(|p| matches!(text(p).as_str(), "winget" | "winget.exe"))
    {
        return Some(command.to_string());
    }
    let Some(at) = parts
        .iter()
        .position(|p| matches!(text(p).as_str(), "--version" | "-v") || text(p).starts_with("--version="))
    else {
        return Some(command.to_string());
    };
    let option = &command[parts[at].clone()];
    let pin = match option.find('=') {
        // The quotes can stand around the whole argument.
        Some(equals) => {
            parts[at].start + equals + 1..parts[at].end - usize::from(option.starts_with('"') && option.ends_with('"'))
        }
        None => parts.get(at + 1)?.clone(),
    };
    valid_id(version).then(|| format!("{}{version}{}", &command[..pin.start], &command[pin.end..]))
}

/// Whether the command line starts winget.
pub(crate) fn is_command(command: &str) -> bool {
    let program = arguments(command).into_iter().next();
    program.is_some_and(|p| {
        matches!(
            command[p].trim_matches('"').to_ascii_lowercase().as_str(),
            "winget" | "winget.exe"
        )
    })
}

/// The value of an option: `--name value` or `--name=value`, without its quotes.
pub(crate) fn option(command: &str, names: &[&str]) -> Option<String> {
    let parts = arguments(command);
    parts.iter().enumerate().find_map(|(at, part)| {
        let text = command[part.clone()].trim_matches('"');
        let (name, value) = text.split_once('=').map_or((text, None), |(n, v)| (n, Some(v)));
        let wanted = names.iter().any(|n| n.eq_ignore_ascii_case(name));
        let value = value.or_else(|| parts.get(at + 1).map(|next| &command[next.clone()]));
        value.filter(|_| wanted).map(|v| v.trim_matches('"').to_string())
    })
}

/// Where each argument stands in the command line, its quotes included.
fn arguments(command: &str) -> Vec<Range<usize>> {
    let mut found = Vec::new();
    let (mut start, mut quoted) = (None, false);
    for (at, c) in command.char_indices() {
        quoted ^= c == '"';
        if c.is_whitespace() && !quoted {
            found.extend(start.take().map(|from| from..at));
        } else {
            start.get_or_insert(at);
        }
    }
    found.extend(start.map(|from| from..command.len()));
    found
}

pub(crate) fn download() -> Result<Vec<u8>, String> {
    let mut response = crate::update_catalog::get_https(SOURCE_URL, WINGET_HOSTS, None, 300, 60)?;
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

fn lock_file(share_root: &Path, exclusive: bool) -> Result<fs::File, String> {
    let dir = dir(share_root);
    rdt_share::mutation::ensure_plain(share_root, Path::new("Control/Winget")).map_err(|e| e.to_string())?;
    if exclusive {
        fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
    }
    rdt_share::mutation::ensure_plain(share_root, Path::new("Control/Winget/index.lock")).map_err(|e| e.to_string())?;
    let path = dir.join("index.lock");
    let file = fs::File::options()
        .read(true)
        .write(true)
        .create(exclusive)
        .truncate(false)
        .open(&path)
        .map_err(|e| e.to_string())?;
    let locked = if exclusive { file.lock() } else { file.lock_shared() };
    locked.map_err(|e| e.to_string())?;
    Ok(file)
}

/// Extract `Public/index.db` from msix bytes into the cache.
pub fn install(share_root: &Path, msix: &[u8], source_url: &str) -> Result<CatalogInfo, String> {
    let dir = dir(share_root);
    rdt_share::mutation::ensure_plain(share_root, Path::new("Control/Winget")).map_err(|e| e.to_string())?;
    fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
    rdt_share::mutation::ensure_plain(share_root, Path::new("Control/Winget/index.db")).map_err(|e| e.to_string())?;
    let mut archive = zip::ZipArchive::new(Cursor::new(msix)).map_err(|e| format!("source package: {e}"))?;
    let entry = archive
        .by_name("Public/index.db")
        .map_err(|e| format!("source package has no Public/index.db: {e}"))?;
    let tmp = dir.join(format!("index-{}.tmp", uuid::Uuid::new_v4()));
    let result = (|| {
        let mut out = fs::File::create(&tmp).map_err(|e| e.to_string())?;
        let copied = io::copy(&mut entry.take(MAX_INDEX + 1), &mut out).map_err(|e| e.to_string())?;
        if copied > MAX_INDEX {
            return Err("winget index.db exceeds 512 MiB limit".into());
        }
        out.sync_all().map_err(|e| e.to_string())?;
        drop(out);
        let now = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_secs())
            .unwrap_or(0);
        let info = write_info_and_count(&tmp, source_url, now)?;
        fs::File::options()
            .write(true)
            .open(&tmp)
            .and_then(|f| f.sync_all())
            .map_err(|e| e.to_string())?;
        for sidecar in ["-wal", "-shm", "-journal"] {
            let _ = fs::remove_file(format!("{}{sidecar}", tmp.display()));
        }
        let _publish = INDEX_LOCK.write().unwrap_or_else(|e| e.into_inner());
        let _file_lock = lock_file(share_root, true)?;
        rdt_share::mutation::ensure_plain(share_root, Path::new("Control/Winget/index.db"))
            .map_err(|e| e.to_string())?;
        let dest = dir.join(INDEX);
        rdt_share::share::make_writable(&dest).map_err(|e| e.to_string())?;
        fs::rename(&tmp, &dest).map_err(|e| e.to_string())?;
        Ok(info)
    })();
    if result.is_err() {
        let _ = fs::remove_file(&tmp);
        for sidecar in ["-wal", "-shm", "-journal"] {
            let _ = fs::remove_file(format!("{}{sidecar}", tmp.display()));
        }
    }
    result
}

// Validate, count packages, and commit metadata in one RW connection before publishing.
fn write_info_and_count(path: &Path, source_url: &str, downloaded: u64) -> Result<CatalogInfo, String> {
    let db = Connection::open_with_flags(path, OpenFlags::SQLITE_OPEN_READ_WRITE)
        .map_err(|e| format!("winget catalog: {e}"))?;
    db.pragma_update(None, "trusted_schema", false)
        .map_err(|e| format!("winget metadata: {e}"))?;
    db.query_row("PRAGMA journal_mode=DELETE", [], |_| Ok(()))
        .map_err(|e| format!("winget metadata: {e}"))?;
    let packages = db
        .query_row("SELECT count(*) FROM packages", [], |r| r.get::<_, i64>(0))
        .map(|n| n as u64)
        .map_err(|e| format!("winget catalog is not a schema 2 index: {e}"))?;
    let info = CatalogInfo {
        source_url: source_url.to_string(),
        downloaded,
        packages,
    };
    let json = serde_json::to_string(&info).map_err(|e| e.to_string())?;
    db.execute(
        "CREATE TABLE IF NOT EXISTS rdt_catalog_info(metadata TEXT NOT NULL)",
        [],
    )
    .map_err(|e| format!("winget metadata: {e}"))?;
    db.execute("DELETE FROM rdt_catalog_info", [])
        .map_err(|e| format!("winget metadata: {e}"))?;
    db.execute("INSERT INTO rdt_catalog_info VALUES (?1)", [json])
        .map_err(|e| format!("winget metadata: {e}"))?;
    db.close().map_err(|(_, e)| format!("winget metadata: {e}"))?;
    Ok(info)
}

static INDEX_LOCK: std::sync::RwLock<()> = std::sync::RwLock::new(());

pub fn info(share_root: &Path) -> Option<CatalogInfo> {
    let _reader = INDEX_LOCK.read().unwrap_or_else(|e| e.into_inner());
    let _file_lock = lock_file(share_root, false).ok();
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
    let db = Connection::open_with_flags(path, OpenFlags::SQLITE_OPEN_READ_ONLY)
        .map_err(|e| format!("winget catalog: {e}"))?;
    db.pragma_update(None, "trusted_schema", false)
        .map_err(|e| format!("winget catalog: {e}"))?;
    db.pragma_update(None, "query_only", true)
        .map_err(|e| format!("winget catalog: {e}"))?;
    Ok(db)
}

fn index(share_root: &Path) -> Result<Connection, String> {
    rdt_share::mutation::ensure_plain(share_root, Path::new("Control/Winget/index.db")).map_err(|e| e.to_string())?;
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
    let _file_lock = lock_file(share_root, false).ok();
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
    Ok(find_many(share_root, &[id.to_string()])?.into_iter().next().flatten())
}

/// Exact, case-insensitive lookup of multiple ids on one connection.
pub fn find_many(share_root: &Path, ids: &[String]) -> Result<Vec<Option<Package>>, String> {
    let _reader = INDEX_LOCK.read().unwrap_or_else(|e| e.into_inner());
    let _file_lock = lock_file(share_root, false).ok();
    let conn = index(share_root)?;
    let mut stmt = conn
        .prepare(&format!("{SELECT} WHERE p.id = ?1 COLLATE NOCASE LIMIT 1"))
        .map_err(|e| e.to_string())?;
    let mut out = Vec::with_capacity(ids.len());
    for id in ids {
        let mut rows = stmt.query_map([id.as_str()], row).map_err(|e| e.to_string())?;
        out.push(rows.next().transpose().map_err(|e| e.to_string())?);
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_a_pinned_winget_command_follows_the_version() {
        assert_eq!(
            repin("winget install --id A.B --version 1.0 --silent", "2.1").as_deref(),
            Some("winget install --id A.B --version 2.1 --silent")
        );
        for (command, expected) in [
            (
                "winget.exe install --id A.B  --version 1.0 --override \"DIR=C:\\My  Tools -v 3\"",
                "winget.exe install --id A.B  --version 2.1 --override \"DIR=C:\\My  Tools -v 3\"",
            ),
            (
                "winget install A.B --version=1.0 -h",
                "winget install A.B --version=2.1 -h",
            ),
            ("winget install A.B -v \"1.0\"", "winget install A.B -v 2.1"),
            (
                "winget install A.B \"--version=1.0\" -h",
                "winget install A.B \"--version=2.1\" -h",
            ),
        ] {
            assert_eq!(repin(command, "2.1").as_deref(), Some(expected));
        }
        for unpinned in [command_line("A.B").as_str(), "setup.exe --version 1", ""] {
            assert_eq!(repin(unpinned, "2.1").as_deref(), Some(unpinned));
        }
        assert_eq!(repin("winget install --id A.B --version 1.0", "2 & calc"), None);
        assert_eq!(repin("winget install --id A.B --version", "2.1"), None);
    }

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
