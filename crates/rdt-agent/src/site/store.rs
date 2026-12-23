//! The agent's files: content stored once by its hash, and linked to where the share shows it.
//!
//! A file appears in the share only when its content is complete and verified. Expiry follows new
//! deployments alone: 30 days after the download, or after the last new deployment that used it.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::io;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, MutexGuard, PoisonError};

use rusqlite::{params, Connection, OptionalExtension};

use super::rewrite::Rewriter;
use crate::master::index::{open_database, sql};
use crate::protocol::{Area, CacheItem, FileEntry, LOCAL_DIR};
use crate::util::{key, private_dir, under};

/// Keys, the database and the boot image with the account of the share.
pub const PRIVATE: &str = "private";
pub const DAY: u64 = 24 * 60 * 60;
pub const KEEP: u64 = 30 * DAY;
/// A deployment that was silent this long is taken for dead.
pub const SILENT: u64 = DAY;

const SCHEMA: &str = "
CREATE TABLE IF NOT EXISTS manifest (
  area INTEGER NOT NULL, key TEXT NOT NULL, path TEXT NOT NULL, size INTEGER NOT NULL, hash TEXT NOT NULL,
  always INTEGER NOT NULL, PRIMARY KEY (area, key)) WITHOUT ROWID;
CREATE INDEX IF NOT EXISTS manifest_hash ON manifest (hash);
CREATE TABLE IF NOT EXISTS objects (
  hash TEXT PRIMARY KEY, size INTEGER NOT NULL, downloaded INTEGER NOT NULL, deployed INTEGER NOT NULL,
  spent INTEGER NOT NULL DEFAULT 0) WITHOUT ROWID;
CREATE TABLE IF NOT EXISTS links (
  key TEXT PRIMARY KEY, path TEXT NOT NULL, hash TEXT NOT NULL, rewrite TEXT NOT NULL) WITHOUT ROWID;
CREATE INDEX IF NOT EXISTS links_hash ON links (hash);
CREATE TABLE IF NOT EXISTS deployments (
  id TEXT PRIMARY KEY, computer TEXT NOT NULL, started INTEGER NOT NULL, alive INTEGER NOT NULL,
  finished INTEGER NOT NULL) WITHOUT ROWID;
CREATE TABLE IF NOT EXISTS uses (
  deployment TEXT NOT NULL, hash TEXT NOT NULL, at INTEGER NOT NULL, PRIMARY KEY (deployment, hash)) WITHOUT ROWID;
CREATE INDEX IF NOT EXISTS uses_hash ON uses (hash);
CREATE TABLE IF NOT EXISTS preloaded (path TEXT PRIMARY KEY) WITHOUT ROWID;
CREATE TABLE IF NOT EXISTS reports (id INTEGER PRIMARY KEY AUTOINCREMENT, body TEXT NOT NULL);
CREATE TABLE IF NOT EXISTS meta (name TEXT PRIMARY KEY, value TEXT NOT NULL) WITHOUT ROWID;
";
/// `?1` is the oldest sign of life that still counts.
const IN_USE: &str =
    "SELECT u.hash FROM uses u JOIN deployments d ON d.id = u.deployment WHERE d.finished = 0 AND d.alive >= ?1";
const MAX_REPORTS: i64 = 5000;

pub struct Store {
    db: Mutex<Connection>,
    rewriter: Mutex<Rewriter>,
    root: PathBuf,
}

/// A file of the share that a request needs.
#[derive(Debug, Clone, PartialEq)]
pub struct Needed {
    pub path: String,
    pub size: u64,
    pub hash: String,
    pub present: bool,
}

struct Stored {
    hash: String,
    size: u64,
    base: u64,
}

fn number(area: Area) -> i64 {
    i64::from(area == Area::Boot)
}

/// The folder a cached file is shown under: one application, one image or one driver pack.
pub fn group(path: &str) -> String {
    let depth = if key(path).starts_with("driverpacks/") { 3 } else { 2 };
    let parts: Vec<&str> = path.split('/').collect();
    let folders = parts.len().saturating_sub(1).clamp(1, depth);
    parts[..folders].join("/")
}

/// Whether `path` is `prefix` or below it, both as keys.
fn below(path: &str, prefix: &str) -> bool {
    path.strip_prefix(prefix)
        .is_some_and(|rest| rest.is_empty() || rest.starts_with('/'))
}

impl Store {
    pub fn open(root: &Path) -> io::Result<Self> {
        // The account of the share must pass the root to reach the share, and nothing beside it.
        std::fs::create_dir_all(root)?;
        private_dir(&root.join(PRIVATE))?;
        private_dir(&root.join("partial"))?;
        for folder in ["objects", "share"] {
            std::fs::create_dir_all(root.join(folder))?;
        }
        Ok(Store {
            db: Mutex::new(open_database(&root.join(PRIVATE).join("agent.db"), SCHEMA)?),
            rewriter: Mutex::default(),
            root: root.to_path_buf(),
        })
    }

    /// How scripts and rules change on their way into the share.
    pub fn set_rewriter(&self, rewriter: Rewriter) {
        *self.rewriter.lock().unwrap_or_else(PoisonError::into_inner) = rewriter;
    }

    fn db(&self) -> MutexGuard<'_, Connection> {
        self.db.lock().unwrap_or_else(PoisonError::into_inner)
    }

    pub fn root(&self) -> &Path {
        &self.root
    }

    pub fn share(&self) -> PathBuf {
        self.root.join("share")
    }

    pub fn partial(&self, hash: &str) -> PathBuf {
        self.root.join("partial").join(hash)
    }

    pub fn object(&self, hash: &str) -> PathBuf {
        self.root.join("objects").join(&hash[..2]).join(hash)
    }

    pub fn meta(&self, name: &str) -> io::Result<Option<String>> {
        self.db()
            .query_row("SELECT value FROM meta WHERE name = ?1", [name], |row| row.get(0))
            .optional()
            .map_err(sql)
    }

    pub fn set_meta(&self, name: &str, value: &str) -> io::Result<()> {
        self.db()
            .execute(
                "INSERT OR REPLACE INTO meta (name, value) VALUES (?1, ?2)",
                [name, value],
            )
            .map(drop)
            .map_err(sql)
    }

    pub fn generation(&self) -> io::Result<u64> {
        Ok(self.meta("generation")?.and_then(|v| v.parse().ok()).unwrap_or(0))
    }

    /// Take over a new generation of the master's list. `full` replaces the whole list.
    pub fn apply(
        &self,
        generation: u64,
        files: &[FileEntry],
        removed: &[(Area, String)],
        full: bool,
    ) -> io::Result<()> {
        let mut db = self.db();
        let transaction = db.transaction().map_err(sql)?;
        if full {
            transaction.execute("DELETE FROM manifest", []).map_err(sql)?;
        }
        {
            let mut delete = transaction
                .prepare("DELETE FROM manifest WHERE area = ?1 AND key = ?2")
                .map_err(sql)?;
            for (area, path) in removed {
                delete.execute(params![number(*area), key(path)]).map_err(sql)?;
            }
            let mut insert = transaction
                .prepare(
                    "INSERT OR REPLACE INTO manifest (area, key, path, size, hash, always) VALUES (?1,?2,?3,?4,?5,?6)",
                )
                .map_err(sql)?;
            for file in files {
                // The master is trusted with content, not with places outside the share.
                let clean = crate::util::clean_path(&file.path).filter(|p| *p == file.path);
                let own = key(&file.path).starts_with(LOCAL_DIR);
                if clean.is_none() || own || !crate::util::is_hash(&file.hash) {
                    return Err(io::Error::new(
                        io::ErrorKind::InvalidData,
                        format!("the master lists an impossible file '{}'", file.path),
                    ));
                }
                insert
                    .execute(params![
                        number(file.area),
                        key(&file.path),
                        file.path,
                        file.size as i64,
                        file.hash,
                        file.always
                    ])
                    .map_err(sql)?;
            }
            transaction
                .execute(
                    "INSERT OR REPLACE INTO meta (name, value) VALUES ('generation', ?1)",
                    [generation.to_string()],
                )
                .map_err(sql)?;
        }
        transaction.commit().map_err(sql)
    }

    fn needed(&self, filter: &str, values: impl rusqlite::Params) -> io::Result<Vec<Needed>> {
        let db = self.db();
        let mut statement = db
            .prepare(&format!(
                "SELECT m.path, m.size, m.hash, o.hash IS NOT NULL FROM manifest m
                 LEFT JOIN objects o ON o.hash = m.hash WHERE {filter} ORDER BY m.key"
            ))
            .map_err(sql)?;
        let rows = statement
            .query_map(values, |row| {
                Ok(Needed {
                    path: row.get(0)?,
                    size: row.get::<_, i64>(1)? as u64,
                    hash: row.get(2)?,
                    present: row.get(3)?,
                })
            })
            .map_err(sql)?;
        rows.collect::<Result<_, _>>().map_err(sql)
    }

    /// Everything of `area` that must always be here.
    pub fn always(&self, area: Area) -> io::Result<Vec<Needed>> {
        self.needed("m.area = ?1 AND m.always = 1", [number(area)])
    }

    /// The files at or below a path of the share. Empty when the master has no such path.
    pub fn below(&self, path: &str) -> io::Result<Vec<Needed>> {
        let Some(clean) = crate::util::clean_path(path) else {
            return Ok(Vec::new());
        };
        let key = key(&clean);
        // '0' follows '/': the range holds exactly the paths below the folder.
        self.needed(
            "m.area = 0 AND (m.key = ?1 OR (m.key > ?1 || '/' AND m.key < ?1 || '0'))",
            [key],
        )
    }

    /// Take a complete, verified download into the store.
    pub fn commit(&self, hash: &str, size: u64, now: u64) -> io::Result<()> {
        let target = self.object(hash);
        std::fs::create_dir_all(target.parent().expect("objects have a folder"))?;
        std::fs::rename(self.partial(hash), &target)?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(&target, std::fs::Permissions::from_mode(0o644))?;
        }
        self.db()
            .execute(
                "INSERT OR REPLACE INTO objects (hash, size, downloaded, deployed)
                 VALUES (?1, ?2, ?3, COALESCE((SELECT MAX(at) FROM uses WHERE hash = ?1), 0))",
                params![hash, size as i64, now as i64],
            )
            .map(drop)
            .map_err(sql)
    }

    /// Delete the content of a boot image that is in use in its own form: the original holds the account
    /// of the main share. It counts as present, so that it is not fetched again.
    pub fn spend(&self, hash: &str) -> io::Result<()> {
        self.db()
            .execute("UPDATE objects SET spent = 1 WHERE hash = ?1", [hash])
            .map_err(sql)?;
        match std::fs::remove_file(self.object(hash)) {
            Err(error) if error.kind() != io::ErrorKind::NotFound => Err(error),
            _ => Ok(()),
        }
    }

    pub fn has(&self, hash: &str) -> io::Result<bool> {
        self.db()
            .query_row("SELECT 1 FROM objects WHERE hash = ?1", [hash], |_| Ok(()))
            .optional()
            .map(|found| found.is_some())
            .map_err(sql)
    }

    /// Show these files in the share. All of them must be present.
    pub fn link(&self, files: &[Needed]) -> io::Result<()> {
        let db = self.db();
        let share = self.share();
        let rewriter = self.rewriter.lock().unwrap_or_else(PoisonError::into_inner).clone();
        let mut linked: HashMap<String, (String, String, String)> = HashMap::new();
        let mut statement = db
            .prepare("SELECT path, hash, rewrite FROM links WHERE key = ?1")
            .map_err(sql)?;
        for file in files {
            let entry = key(&file.path);
            let version = rewriter.version(&file.path, file.size);
            let old: Option<(String, String, String)> = statement
                .query_row([&entry], |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)))
                .optional()
                .map_err(sql)?;
            let target = under(&share, &file.path)?;
            if old
                .as_ref()
                .is_some_and(|(p, h, v)| *p == file.path && *h == file.hash && v == version)
                && target.is_file()
            {
                continue;
            }
            if let Some((path, ..)) = old.filter(|(p, ..)| *p != file.path) {
                remove_file(&share, &path)?;
            }
            let object = self.object(&file.hash);
            let changed = if version.is_empty() {
                None
            } else {
                rewriter.apply(&object)?
            };
            match changed {
                Some(bytes) => write_copy(&target, &bytes)?,
                None => link_file(&object, &target)?,
            }
            linked.insert(entry, (file.path.clone(), file.hash.clone(), version.to_string()));
        }
        drop(statement);
        db.execute_batch("BEGIN").map_err(sql)?;
        for (entry, (path, hash, version)) in &linked {
            db.execute(
                "INSERT OR REPLACE INTO links (key, path, hash, rewrite) VALUES (?1, ?2, ?3, ?4)",
                [entry, path, hash, version],
            )
            .map_err(sql)?;
        }
        db.execute_batch("COMMIT").map_err(sql)
    }

    /// Switch rules, scripts and metadata to the current list, once all of it is here.
    /// Returns whether the share is current.
    pub fn switch_current(&self, now: u64) -> io::Result<bool> {
        let always = self.always(Area::Share)?;
        if self.generation()? == 0 || always.iter().any(|f| !f.present) {
            return Ok(false);
        }
        self.link(&always)?;
        self.unlink_replaced(now)?;
        Ok(true)
    }

    /// Take files out of the share that the master replaced or removed, unless a deployment uses them.
    fn unlink_replaced(&self, now: u64) -> io::Result<()> {
        let db = self.db();
        let gone: Vec<(String, String)> = {
            let mut statement = db
                .prepare(&format!(
                    "SELECT l.key, l.path FROM links l LEFT JOIN manifest m ON m.area = 0 AND m.key = l.key
                     WHERE (m.hash IS NULL OR m.hash <> l.hash) AND l.hash NOT IN ({IN_USE})"
                ))
                .map_err(sql)?;
            let rows = statement
                .query_map([oldest(now)], |row| Ok((row.get(0)?, row.get(1)?)))
                .map_err(sql)?;
            rows.collect::<Result<_, _>>().map_err(sql)?
        };
        for (entry, path) in gone {
            remove_file(&self.share(), &path)?;
            db.execute("DELETE FROM links WHERE key = ?1", [entry]).map_err(sql)?;
        }
        Ok(())
    }

    /// Note that a deployment uses these files. Only a deployment that did not use a file before
    /// starts its 30 days again.
    pub fn use_files(&self, deployment: &str, computer: &str, files: &[Needed], now: u64) -> io::Result<()> {
        let mut db = self.db();
        let transaction = db.transaction().map_err(sql)?;
        transaction
            .execute(
                "INSERT INTO deployments (id, computer, started, alive, finished) VALUES (?1, ?2, ?3, ?3, 0)
                 ON CONFLICT (id) DO UPDATE SET alive = ?3, finished = 0,
                   computer = CASE ?2 WHEN '' THEN computer ELSE ?2 END",
                params![deployment, computer, now as i64],
            )
            .map_err(sql)?;
        for file in files {
            let fresh = transaction
                .execute(
                    "INSERT OR IGNORE INTO uses (deployment, hash, at) VALUES (?1, ?2, ?3)",
                    params![deployment, file.hash, now as i64],
                )
                .map_err(sql)?;
            if fresh > 0 {
                transaction
                    .execute(
                        "UPDATE objects SET deployed = MAX(deployed, ?2) WHERE hash = ?1",
                        params![file.hash, now as i64],
                    )
                    .map_err(sql)?;
            }
        }
        transaction.commit().map_err(sql)
    }

    /// A sign of life, or the end, of a deployment. Unknown ones are ignored.
    pub fn alive(&self, deployment: &str, finished: bool, now: u64) -> io::Result<()> {
        self.db()
            .execute(
                "UPDATE deployments SET alive = MAX(alive, ?2), finished = CASE WHEN ?3 THEN ?2 ELSE finished END WHERE id = ?1",
                params![deployment, now as i64, finished],
            )
            .map(drop)
            .map_err(sql)
    }

    pub fn is_finished(&self, deployment: &str) -> io::Result<bool> {
        self.db()
            .query_row(
                "SELECT finished > 0 FROM deployments WHERE id = ?1",
                [deployment],
                |row| row.get(0),
            )
            .optional()
            .map(|found| found.unwrap_or(false))
            .map_err(sql)
    }

    /// Names of the PCs that are being deployed.
    pub fn running(&self, now: u64) -> io::Result<Vec<String>> {
        let db = self.db();
        let mut statement = db
            .prepare("SELECT CASE computer WHEN '' THEN id ELSE computer END FROM deployments WHERE finished = 0 AND alive >= ?1 ORDER BY started")
            .map_err(sql)?;
        let rows = statement.query_map([oldest(now)], |row| row.get(0)).map_err(sql)?;
        rows.collect::<Result<_, _>>().map_err(sql)
    }

    /// Content that may go, the longest unused first.
    fn idle(&self, pins: &[String], now: u64) -> io::Result<Vec<Stored>> {
        let pins: Vec<String> = pins.iter().map(|p| key(p)).collect();
        let db = self.db();
        let pinned: HashSet<String> = if pins.is_empty() {
            HashSet::new()
        } else {
            let mut statement = db
                .prepare("SELECT m.key, m.hash FROM manifest m JOIN objects o ON o.hash = m.hash WHERE m.area = 0")
                .map_err(sql)?;
            let rows = statement
                .query_map([], |row| Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?)))
                .map_err(sql)?;
            let mut found = HashSet::new();
            for row in rows {
                let (path, hash) = row.map_err(sql)?;
                if pins.iter().any(|pin| below(&path, pin)) {
                    found.insert(hash);
                }
            }
            found
        };
        let mut statement = db
            .prepare(&format!(
                "SELECT hash, size, MAX(downloaded, deployed) AS base FROM objects
                 WHERE hash NOT IN (SELECT hash FROM manifest WHERE always = 1) AND hash NOT IN ({IN_USE}) ORDER BY base, hash"
            ))
            .map_err(sql)?;
        let rows = statement
            .query_map([oldest(now)], |row| {
                Ok(Stored {
                    hash: row.get(0)?,
                    size: row.get::<_, i64>(1)? as u64,
                    base: row.get::<_, i64>(2)? as u64,
                })
            })
            .map_err(sql)?;
        let all: Vec<Stored> = rows.collect::<Result<_, _>>().map_err(sql)?;
        Ok(all.into_iter().filter(|o| !pinned.contains(&o.hash)).collect())
    }

    pub fn drop_object(&self, hash: &str) -> io::Result<()> {
        let db = self.db();
        let paths: Vec<String> = {
            let mut statement = db.prepare("SELECT path FROM links WHERE hash = ?1").map_err(sql)?;
            let rows = statement.query_map([hash], |row| row.get(0)).map_err(sql)?;
            rows.collect::<Result<_, _>>().map_err(sql)?
        };
        for path in paths {
            remove_file(&self.share(), &path)?;
        }
        db.execute("DELETE FROM links WHERE hash = ?1", [hash]).map_err(sql)?;
        db.execute("DELETE FROM objects WHERE hash = ?1", [hash]).map_err(sql)?;
        match std::fs::remove_file(self.object(hash)) {
            Err(error) if error.kind() != io::ErrorKind::NotFound => Err(error),
            _ => Ok(()),
        }
    }

    /// Remove what expired. Call it only with a clock that was compared with the master.
    pub fn expire(&self, pins: &[String], now: u64) -> io::Result<u64> {
        let mut freed = 0;
        for object in self.idle(pins, now)? {
            // Sorted by age: the first one that may stay ends it.
            if object.base + KEEP > now {
                break;
            }
            self.drop_object(&object.hash)?;
            freed += object.size;
        }
        Ok(freed)
    }

    /// Remove versions the master no longer lists, and forget deployments that ended.
    pub fn tidy(&self, now: u64) -> io::Result<()> {
        self.unlink_replaced(now)?;
        let replaced: Vec<String> = {
            let db = self.db();
            db.execute(
                "DELETE FROM uses WHERE deployment IN (SELECT id FROM deployments WHERE finished > 0 OR alive < ?1)",
                [oldest(now)],
            )
            .map_err(sql)?;
            // The row stays for a while: a deployment that comes back is no new one.
            db.execute(
                "DELETE FROM deployments WHERE alive < ?1",
                [now.saturating_sub(KEEP) as i64],
            )
            .map_err(sql)?;
            let mut statement = db
                .prepare(&format!(
                    "SELECT hash FROM objects WHERE hash NOT IN (SELECT hash FROM manifest) AND hash NOT IN ({IN_USE})"
                ))
                .map_err(sql)?;
            let rows = statement.query_map([oldest(now)], |row| row.get(0)).map_err(sql)?;
            rows.collect::<Result<_, _>>().map_err(sql)?
        };
        // An empty list means that nothing was synchronized yet, not that everything is gone.
        if self.generation()? > 0 {
            for hash in replaced {
                self.drop_object(&hash)?;
            }
        }
        Ok(())
    }

    /// Free `bytes` by removing idle content, the longest unused first. Returns what was freed.
    pub fn make_room(&self, bytes: u64, pins: &[String], keep: &HashSet<String>, now: u64) -> io::Result<u64> {
        let idle: Vec<Stored> = self
            .idle(pins, now)?
            .into_iter()
            .filter(|o| !keep.contains(&o.hash))
            .collect();
        // Nothing is removed when it would not be enough: the content may still be useful.
        if idle.iter().map(|o| o.size).sum::<u64>() < bytes {
            return Ok(0);
        }
        let mut freed = 0;
        for object in idle {
            if freed >= bytes {
                break;
            }
            self.drop_object(&object.hash)?;
            freed += object.size;
        }
        Ok(freed)
    }

    pub fn cached_bytes(&self) -> io::Result<u64> {
        self.db()
            .query_row(
                "SELECT COALESCE(SUM(size), 0) FROM objects WHERE spent = 0",
                [],
                |row| row.get::<_, i64>(0),
            )
            .map(|n| n as u64)
            .map_err(sql)
    }

    /// The cached content as the "Sites" page shows it.
    pub fn cache(&self, pins: &[String], now: u64) -> io::Result<Vec<CacheItem>> {
        let pins: Vec<String> = pins.iter().map(|p| key(p)).collect();
        let db = self.db();
        let used: HashSet<String> = {
            let mut statement = db.prepare(IN_USE).map_err(sql)?;
            let rows = statement.query_map([oldest(now)], |row| row.get(0)).map_err(sql)?;
            rows.collect::<Result<_, _>>().map_err(sql)?
        };
        let mut statement = db
            .prepare(
                "SELECT m.path, m.hash, o.size, o.downloaded, o.deployed FROM manifest m
                 JOIN objects o ON o.hash = m.hash WHERE m.area = 0 AND m.always = 0",
            )
            .map_err(sql)?;
        let mut rows = statement.query([]).map_err(sql)?;
        let mut items: BTreeMap<String, CacheItem> = BTreeMap::new();
        while let Some(row) = rows.next().map_err(sql)? {
            let get = || -> rusqlite::Result<(String, String, i64, i64, i64)> {
                Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?, row.get(4)?))
            };
            let (path, hash, size, downloaded, deployed) = get().map_err(sql)?;
            let name = group(&path);
            let item = items.entry(name.clone()).or_insert_with(|| CacheItem {
                pinned: pins.iter().any(|pin| below(&key(&name), pin)),
                name,
                ..CacheItem::default()
            });
            item.files += 1;
            item.bytes += size as u64;
            item.last_deployment = item.last_deployment.max(deployed as u64);
            item.expires = item.expires.max(downloaded.max(deployed) as u64 + KEEP);
            item.in_use |= used.contains(&hash);
        }
        Ok(items.into_values().collect())
    }

    /// Paths of a preload list that were not fetched yet. Paths that left the list are forgotten.
    pub fn open_preloads(&self, list: &[String]) -> io::Result<Vec<String>> {
        let db = self.db();
        let done: Vec<String> = {
            let mut statement = db.prepare("SELECT path FROM preloaded").map_err(sql)?;
            let rows = statement.query_map([], |row| row.get(0)).map_err(sql)?;
            rows.collect::<Result<_, _>>().map_err(sql)?
        };
        for path in done.iter().filter(|p| !list.contains(p)) {
            db.execute("DELETE FROM preloaded WHERE path = ?1", [path])
                .map_err(sql)?;
        }
        Ok(list.iter().filter(|p| !done.contains(p)).cloned().collect())
    }

    pub fn preload_done(&self, path: &str) -> io::Result<()> {
        self.db()
            .execute("INSERT OR IGNORE INTO preloaded (path) VALUES (?1)", [path])
            .map(drop)
            .map_err(sql)
    }

    /// Keep a report for the master until it answers.
    pub fn queue_report(&self, body: &str) -> io::Result<()> {
        let db = self.db();
        db.execute("INSERT INTO reports (body) VALUES (?1)", [body])
            .map_err(sql)?;
        db.execute(
            "DELETE FROM reports WHERE id <= (SELECT MAX(id) FROM reports) - ?1",
            [MAX_REPORTS],
        )
        .map(drop)
        .map_err(sql)
    }

    pub fn next_report(&self) -> io::Result<Option<(i64, String)>> {
        self.db()
            .query_row("SELECT id, body FROM reports ORDER BY id LIMIT 1", [], |row| {
                Ok((row.get(0)?, row.get(1)?))
            })
            .optional()
            .map_err(sql)
    }

    pub fn report_done(&self, id: i64) -> io::Result<()> {
        self.db()
            .execute("DELETE FROM reports WHERE id = ?1", [id])
            .map(drop)
            .map_err(sql)
    }

    /// After a crash: forget objects whose file is gone, and unfinished downloads nobody lists.
    pub fn check(&self) -> io::Result<()> {
        let objects: Vec<(String, i64)> = {
            let db = self.db();
            let mut statement = db
                .prepare("SELECT hash, size FROM objects WHERE spent = 0")
                .map_err(sql)?;
            let rows = statement
                .query_map([], |row| Ok((row.get(0)?, row.get(1)?)))
                .map_err(sql)?;
            rows.collect::<Result<_, _>>().map_err(sql)?
        };
        for (hash, size) in objects {
            let intact = std::fs::metadata(self.object(&hash)).is_ok_and(|m| m.len() == size as u64);
            if !intact {
                self.drop_object(&hash)?;
            }
        }
        for entry in std::fs::read_dir(self.root.join("partial"))? {
            let entry = entry?;
            let name = entry.file_name().to_string_lossy().into_owned();
            let listed = self
                .db()
                .query_row("SELECT 1 FROM manifest WHERE hash = ?1", [&name], |_| Ok(()))
                .optional()
                .map_err(sql)?;
            if listed.is_none() {
                std::fs::remove_file(entry.path())?;
            }
        }
        Ok(())
    }
}

fn oldest(now: u64) -> i64 {
    now.saturating_sub(SILENT) as i64
}

/// A changed copy instead of a link: the stored content must stay as it is.
fn write_copy(target: &Path, bytes: &[u8]) -> io::Result<()> {
    std::fs::create_dir_all(target.parent().expect("a file has a folder"))?;
    // A new file takes the place of the link. Writing into it would change the stored content.
    rdt_share::mutation::write_atomic(target, bytes)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(target, std::fs::Permissions::from_mode(0o644))?;
    }
    Ok(())
}

/// Hard-link `object` to `target`, replacing what is there without a gap.
pub fn link_file(object: &Path, target: &Path) -> io::Result<()> {
    let folder = target.parent().expect("a file has a folder");
    std::fs::create_dir_all(folder)?;
    let fresh = folder.join(format!(".rdt-link-{}", crate::util::random_hex(6)));
    std::fs::hard_link(object, &fresh)?;
    let result = std::fs::rename(&fresh, target);
    // Renaming a link over another link of the same file leaves both.
    match std::fs::remove_file(&fresh) {
        Err(error) if error.kind() != io::ErrorKind::NotFound && result.is_ok() => Err(error),
        _ => result,
    }
}

/// Remove a file and the folders that become empty with it.
fn remove_file(root: &Path, path: &str) -> io::Result<()> {
    let target = under(root, path)?;
    match std::fs::remove_file(&target) {
        Err(error) if error.kind() != io::ErrorKind::NotFound => return Err(error),
        _ => {}
    }
    let mut folder = target.parent();
    while let Some(current) = folder.filter(|f| *f != root) {
        if std::fs::remove_dir(current).is_err() {
            break;
        }
        folder = current.parent();
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::util::sha256;

    const T: u64 = 1_700_000_000;

    fn entry(path: &str, content: &str, always: bool) -> FileEntry {
        FileEntry {
            area: Area::Share,
            path: path.into(),
            size: content.len() as u64,
            hash: sha256(content.as_bytes()),
            always,
        }
    }

    fn fetch(store: &Store, content: &str, now: u64) {
        let hash = sha256(content.as_bytes());
        std::fs::write(store.partial(&hash), content).unwrap();
        store.commit(&hash, content.len() as u64, now).unwrap();
    }

    fn deploy(store: &Store, id: &str, path: &str, now: u64) {
        let files = store.below(path).unwrap();
        store.use_files(id, "PC", &files, now).unwrap();
        store
            .link(&files.into_iter().filter(|f| f.present).collect::<Vec<_>>())
            .unwrap();
    }

    fn shown(store: &Store, path: &str) -> Option<String> {
        std::fs::read_to_string(store.share().join(path)).ok()
    }

    fn setup() -> (tempfile::TempDir, Store) {
        let dir = tempfile::tempdir().unwrap();
        let store = Store::open(&dir.path().join("agent")).unwrap();
        store
            .apply(
                1,
                &[
                    entry("Control/a.xml", "rules 1", true),
                    entry("Applications/A/setup.exe", "app a", false),
                    entry("Applications/A B/setup.exe", "app b", false),
                    entry("Operating Systems/W/install.wim", "image 1", false),
                ],
                &[],
                true,
            )
            .unwrap();
        (dir, store)
    }

    #[test]
    fn only_a_new_deployment_starts_the_thirty_days_again() {
        let (_dir, store) = setup();
        fetch(&store, "app a", T);
        deploy(&store, "one", "Applications/A", T + 10 * DAY);
        assert_eq!(shown(&store, "Applications/A/setup.exe").as_deref(), Some("app a"));
        // The same deployment after a restart, and a sync that finds the file present, change nothing.
        deploy(&store, "one", "Applications/A", T + 11 * DAY);
        assert!(!store.is_finished("one").unwrap() && !store.is_finished("unknown").unwrap());
        store.alive("one", true, T + 11 * DAY).unwrap();
        assert!(store.is_finished("one").unwrap());
        store.tidy(T + 11 * DAY).unwrap();
        assert_eq!(store.expire(&[], T + 40 * DAY - 1).unwrap(), 0);
        assert_eq!(store.cache(&[], T + 12 * DAY).unwrap()[0].expires, T + 40 * DAY);
        assert_eq!(store.expire(&[], T + 40 * DAY).unwrap(), 5);
        assert_eq!(shown(&store, "Applications/A/setup.exe"), None);
        assert!(!store.share().join("Applications").exists());

        // Another deployment does start them again.
        fetch(&store, "app a", T);
        deploy(&store, "one", "Applications/A", T);
        store.alive("one", true, T).unwrap();
        deploy(&store, "two", "Applications/A", T + 20 * DAY);
        store.alive("two", true, T + 20 * DAY).unwrap();
        assert_eq!(store.expire(&[], T + 49 * DAY).unwrap(), 0);
        assert_eq!(store.expire(&[], T + 50 * DAY).unwrap(), 5);
    }

    #[test]
    fn running_pinned_and_current_files_stay() {
        let (_dir, store) = setup();
        for content in ["rules 1", "app a", "app b", "image 1"] {
            fetch(&store, content, T);
        }
        assert!(store.switch_current(T).unwrap());
        let later = T + 100 * DAY;
        deploy(&store, "one", "Operating Systems/W/install.wim", later);
        // 'Applications/A' does not pin its neighbour 'Applications/A B'.
        assert_eq!(store.expire(&["applications/a".into()], later).unwrap(), 5);
        assert!(shown(&store, "Applications/A B/setup.exe").is_none());
        assert!(store.has(&sha256(b"app a")).unwrap() && store.has(&sha256(b"rules 1")).unwrap());
        assert!(store.cache(&["Applications/A".into()], later).unwrap()[0].pinned);
        // Silent for a day: the lock ends, the 30 days since the start do not.
        let much_later = later + 31 * DAY;
        assert_eq!(store.expire(&["Applications/A".into()], much_later).unwrap(), 7);
        assert_eq!(shown(&store, "Control/a.xml").as_deref(), Some("rules 1"));
    }

    #[test]
    fn a_replaced_version_stays_while_a_deployment_uses_it() {
        let (_dir, store) = setup();
        for content in ["rules 1", "image 1"] {
            fetch(&store, content, T);
        }
        store.switch_current(T).unwrap();
        deploy(&store, "one", "Operating Systems", T);
        let new = [
            entry("Operating Systems/W/install.wim", "image 2", false),
            entry("Control/a.xml", "rules 2", true),
        ];
        store
            .apply(2, &new, &[(Area::Share, "Applications/A/setup.exe".into())], false)
            .unwrap();
        // The new rules are not here yet: the share keeps the old ones.
        assert!(!store.switch_current(T).unwrap());
        assert_eq!(shown(&store, "Control/a.xml").as_deref(), Some("rules 1"));
        fetch(&store, "rules 2", T);
        assert!(store.switch_current(T).unwrap());
        store.tidy(T).unwrap();
        assert_eq!(shown(&store, "Control/a.xml").as_deref(), Some("rules 2"));
        assert_eq!(
            shown(&store, "Operating Systems/W/install.wim").as_deref(),
            Some("image 1")
        );
        assert!(store.has(&sha256(b"image 1")).unwrap() && !store.has(&sha256(b"rules 1")).unwrap());
        assert!(store.below("Applications/A").unwrap().is_empty());

        store.alive("one", true, T + 5).unwrap();
        store.tidy(T + 5).unwrap();
        assert_eq!(shown(&store, "Operating Systems/W/install.wim"), None);
        assert!(!store.has(&sha256(b"image 1")).unwrap());
    }

    #[test]
    fn scripts_name_the_share_they_are_in() {
        let (_dir, store) = setup();
        let script = r"run \\srv\Deploy$\Applications\A\setup.exe";
        store
            .apply(2, &[entry("Scripts/a.cmd", script, true)], &[], false)
            .unwrap();
        for content in ["rules 1", script] {
            fetch(&store, content, T);
        }
        let roots = [r"\\srv\Deploy$".to_string()];
        store.set_rewriter(Rewriter::new(&roots, [10, 20, 0, 2].into()));
        store.switch_current(T).unwrap();
        let expected = r"run \\10.20.0.2\Deploy$\Applications\A\setup.exe";
        assert_eq!(shown(&store, "Scripts/a.cmd").as_deref(), Some(expected));
        // A new address of the agent reaches the script, and the stored content was never touched.
        store.set_rewriter(Rewriter::new(&roots, [10, 20, 0, 3].into()));
        store.switch_current(T).unwrap();
        assert_eq!(
            shown(&store, "Scripts/a.cmd"),
            Some(expected.replace("20.0.2", "20.0.3"))
        );
        let object = store.object(&sha256(script.as_bytes()));
        assert_eq!(std::fs::read_to_string(object).unwrap(), script);
        assert_eq!(shown(&store, "Control/a.xml").as_deref(), Some("rules 1"));
    }

    #[test]
    fn low_space_removes_the_longest_unused_first() {
        let (_dir, store) = setup();
        for (content, at) in [("app a", T), ("app b", T + 1), ("image 1", T + 2)] {
            fetch(&store, content, at);
        }
        deploy(&store, "one", "Applications/A", T + 9);
        store.alive("one", true, T + 9).unwrap();
        let none = HashSet::new();
        // More than there is: nothing goes.
        assert_eq!(store.make_room(1000, &[], &none, T + 10).unwrap(), 0);
        assert_eq!(store.make_room(3, &[], &none, T + 10).unwrap(), 5);
        assert!(!store.has(&sha256(b"app b")).unwrap() && store.has(&sha256(b"app a")).unwrap());
        let keep = HashSet::from([sha256(b"image 1")]);
        assert_eq!(store.make_room(1, &[], &keep, T + 10).unwrap(), 5);
        assert!(store.has(&sha256(b"image 1")).unwrap());
    }

    #[test]
    fn a_path_of_the_master_cannot_leave_the_share() {
        let (_dir, store) = setup();
        for path in ["../x", "/etc/x", "C:/x", "a\\b", ".rdt-agent/client.json"] {
            assert!(store.apply(2, &[entry(path, "x", true)], &[], false).is_err(), "{path}");
        }
        assert_eq!(store.generation().unwrap(), 1);
        assert_eq!(store.below("applications/a").unwrap().len(), 1);
        assert_eq!(store.below("Applications").unwrap().len(), 2);
        assert!(store.below("../Applications").unwrap().is_empty());
    }

    #[test]
    fn preloads_run_once_and_reports_wait_in_order() {
        let (_dir, store) = setup();
        let list = vec!["Applications/A".to_string()];
        assert_eq!(store.open_preloads(&list).unwrap(), list);
        store.preload_done("Applications/A").unwrap();
        assert!(store.open_preloads(&list).unwrap().is_empty());
        assert!(store.open_preloads(&[]).unwrap().is_empty());
        assert_eq!(store.open_preloads(&list).unwrap(), list);

        for body in ["1", "2"] {
            store.queue_report(body).unwrap();
        }
        let (id, body) = store.next_report().unwrap().unwrap();
        assert_eq!(body, "1");
        store.report_done(id).unwrap();
        assert_eq!(store.next_report().unwrap().unwrap().1, "2");
    }

    #[test]
    fn a_crash_leaves_no_wrong_entries() {
        let (_dir, store) = setup();
        fetch(&store, "app a", T);
        deploy(&store, "one", "Applications/A", T);
        std::fs::write(store.partial(&sha256(b"unknown")), b"x").unwrap();
        std::fs::write(store.partial(&sha256(b"app b")), b"ap").unwrap();
        fetch(&store, "image 1", T);
        store.spend(&sha256(b"image 1")).unwrap();
        std::fs::remove_file(store.object(&sha256(b"app a"))).unwrap();
        store.check().unwrap();
        assert!(!store.has(&sha256(b"app a")).unwrap());
        // A spent boot image is gone on purpose.
        assert!(store.has(&sha256(b"image 1")).unwrap() && !store.object(&sha256(b"image 1")).exists());
        assert!(!store.partial(&sha256(b"unknown")).exists() && store.partial(&sha256(b"app b")).exists());
        assert_eq!(shown(&store, "Applications/A/setup.exe"), None);
    }
}
