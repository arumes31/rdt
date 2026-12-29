//! The index of the share: path, size, time and SHA-256 of every file agents may ask for.
//!
//! Hashing works on a share in use. Only the last look, which publishes the new generation, takes
//! the share's lock: catalogs and content of one generation belong together.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::fs::Metadata;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant, UNIX_EPOCH};

use rusqlite::{params, Connection, OptionalExtension, Transaction};

use super::content;
use super::views::SiteView;
use crate::protocol::{Area, FileEntry, ManifestPage, API, IMAGE_INFO};
use crate::util::{hash_file, key, sha256};

pub const PAGE: usize = 5000;
/// Hashes are saved this often, so that a restart does not begin again.
const SAVE_EVERY: Duration = Duration::from_secs(20);
/// Files up to this size may be hashed while the share is locked.
const SMALL: u64 = 64 * 1024 * 1024;

const SCHEMA: &str = "
CREATE TABLE IF NOT EXISTS files (
  area INTEGER NOT NULL, key TEXT NOT NULL, path TEXT NOT NULL, size INTEGER NOT NULL, hash TEXT NOT NULL,
  always INTEGER NOT NULL, source TEXT NOT NULL, mtime INTEGER NOT NULL, derived INTEGER NOT NULL,
  generation INTEGER NOT NULL, removed INTEGER NOT NULL, PRIMARY KEY (area, key)) WITHOUT ROWID;
CREATE INDEX IF NOT EXISTS files_hash ON files (hash);
CREATE INDEX IF NOT EXISTS files_generation ON files (generation);
CREATE TABLE IF NOT EXISTS hashes (
  area INTEGER NOT NULL, key TEXT NOT NULL, size INTEGER NOT NULL, mtime INTEGER NOT NULL, hash TEXT NOT NULL,
  derived BLOB, PRIMARY KEY (area, key)) WITHOUT ROWID;
CREATE TABLE IF NOT EXISTS meta (name TEXT PRIMARY KEY, value TEXT NOT NULL) WITHOUT ROWID;
";

pub fn open_database(path: &Path, schema: &str) -> io::Result<Connection> {
    let db = Connection::open(path).map_err(sql)?;
    db.busy_timeout(Duration::from_secs(30)).map_err(sql)?;
    db.pragma_update(None, "journal_mode", "WAL").map_err(sql)?;
    db.execute_batch(schema).map_err(sql)?;
    Ok(db)
}

pub fn sql(error: rusqlite::Error) -> io::Error {
    io::Error::other(error)
}

fn area_number(area: Area) -> i64 {
    match area {
        Area::Share => 0,
        Area::Boot => 1,
    }
}

fn area_of(number: i64) -> Area {
    if number == 0 {
        Area::Share
    } else {
        Area::Boot
    }
}

/// Where an object's bytes are.
pub enum Object {
    Bytes(Vec<u8>),
    File(PathBuf, u64),
    /// It is there, but not for this site.
    Withheld,
}

#[derive(Clone)]
struct Seen {
    path: String,
    size: u64,
    mtime: i64,
}

struct Hashed {
    size: u64,
    mtime: i64,
    hash: String,
    derived: Option<Vec<u8>>,
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct Scan {
    pub generation: u64,
    pub files: usize,
    pub hashed: usize,
    /// Files that changed while they were read. Agents keep the version they know.
    pub unsettled: Vec<String>,
    /// Files that could not be read or checked. Agents do not get them.
    pub problems: Vec<String>,
    /// The same by key: they leave the list instead of staying in an old version.
    unreadable: BTreeMap<String, String>,
}

pub struct Index {
    db: Connection,
    share: PathBuf,
    boot: Option<PathBuf>,
}

fn mtime(metadata: &Metadata) -> i64 {
    metadata
        .modified()
        .ok()
        .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
        .map_or(0, |d| i64::try_from(d.as_nanos()).unwrap_or(i64::MAX))
}

fn walk(
    root: &Path,
    relative: &str,
    wanted: &dyn Fn(&str) -> bool,
    out: &mut Vec<Seen>,
    links: &mut Vec<String>,
) -> io::Result<()> {
    let folder = if relative.is_empty() {
        root.to_path_buf()
    } else {
        root.join(relative)
    };
    let entries = match std::fs::read_dir(&folder) {
        Ok(entries) => entries,
        // Removed while the share is read.
        Err(error) if error.kind() == io::ErrorKind::NotFound && !relative.is_empty() => return Ok(()),
        Err(error) => return Err(io::Error::new(error.kind(), format!("{}: {error}", folder.display()))),
    };
    for entry in entries {
        let entry = entry?;
        let Ok(name) = entry.file_name().into_string() else {
            continue;
        };
        let path = if relative.is_empty() {
            name
        } else {
            format!("{relative}/{name}")
        };
        // Names Windows cannot open would be unreachable for the PCs anyway.
        if crate::util::clean_path(&path).as_deref() != Some(path.as_str()) {
            continue;
        }
        let metadata = match entry.metadata() {
            Ok(metadata) => metadata,
            Err(error) if error.kind() == io::ErrorKind::NotFound => continue,
            Err(error) => return Err(error),
        };
        if rdt_share::mutation::is_link(&metadata) {
            if wanted(&path) || wanted(&format!("{path}/")) {
                links.push(path);
            }
            continue;
        }
        if metadata.is_dir() {
            // A folder is asked with a slash: its files decide only when it may hold any.
            if wanted(&format!("{path}/")) {
                walk(root, &path, wanted, out, links)?;
            }
        } else if wanted(&path) {
            out.push(Seen {
                size: metadata.len(),
                mtime: mtime(&metadata),
                path,
            });
        }
    }
    Ok(())
}

/// Whether a path, or a folder with a slash at its end, belongs into this scan.
fn wanted(path: &str, quick: bool) -> bool {
    let probe = path.strip_suffix('/').map(|folder| format!("{folder}/x"));
    let probe = probe.as_deref().unwrap_or(path);
    content::classify(probe).is_some() && (!quick || content::is_current(probe))
}

impl Index {
    pub fn open(database: &Path, share: &Path, boot: Option<&Path>) -> io::Result<Self> {
        Ok(Index {
            db: {
                let db = open_database(database, SCHEMA)?;
                db.execute(
                    "INSERT OR IGNORE INTO meta (name, value) VALUES ('index', ?1)",
                    [crate::util::random_hex(8)],
                )
                .map_err(sql)?;
                db
            },
            share: share.to_path_buf(),
            boot: boot.map(Path::to_path_buf),
        })
    }

    pub fn generation(&self) -> io::Result<u64> {
        let value: Option<String> = self
            .db
            .query_row("SELECT value FROM meta WHERE name = 'generation'", [], |row| row.get(0))
            .optional()
            .map_err(sql)?;
        Ok(value.and_then(|v| v.parse().ok()).unwrap_or(0))
    }

    fn root(&self, area: Area) -> Option<&Path> {
        match area {
            Area::Share => Some(&self.share),
            Area::Boot => self.boot.as_deref(),
        }
    }

    fn look(&self, area: Area, quick: bool, links: &mut Vec<String>) -> io::Result<Vec<Seen>> {
        let mut out = Vec::new();
        if let Some(root) = self.root(area) {
            match area {
                Area::Share => walk(root, "", &|path| wanted(path, quick), &mut out, links)?,
                Area::Boot => walk(
                    root,
                    "",
                    &|path| !path.split('/').any(|part| part.starts_with('.')),
                    &mut out,
                    links,
                )?,
            }
        }
        Ok(out)
    }

    fn known(&self, area: Area) -> io::Result<HashMap<String, Hashed>> {
        let mut statement = self
            .db
            .prepare("SELECT key, size, mtime, hash, derived FROM hashes WHERE area = ?1")
            .map_err(sql)?;
        let rows = statement
            .query_map([area_number(area)], |row| {
                Ok((
                    row.get::<_, String>(0)?,
                    Hashed {
                        size: row.get::<_, i64>(1)? as u64,
                        mtime: row.get(2)?,
                        hash: row.get(3)?,
                        derived: row.get(4)?,
                    },
                ))
            })
            .map_err(sql)?;
        rows.collect::<Result<_, _>>().map_err(sql)
    }

    fn hash(&self, area: Area, seen: &Seen) -> io::Result<Hashed> {
        let path = self.root(area).expect("a file of this area was seen").join(&seen.path);
        let (hash, derived) = if area == Area::Share && content::is_filtered(&seen.path) {
            let (bytes, _) = content::filter(&seen.path, std::fs::read(&path)?)?;
            (sha256(&bytes), Some(bytes))
        } else {
            let (size, hash) = hash_file(&path)?;
            if size != seen.size {
                return Err(io::Error::new(io::ErrorKind::WouldBlock, "the file is changing"));
            }
            let derived = if area == Area::Share && content::is_image(&seen.path) {
                content::image_info(&path)?
            } else {
                None
            };
            (hash, derived)
        };
        let after = std::fs::metadata(&path)?;
        if after.len() != seen.size || mtime(&after) != seen.mtime {
            return Err(io::Error::new(io::ErrorKind::WouldBlock, "the file is changing"));
        }
        Ok(Hashed {
            size: seen.size,
            mtime: seen.mtime,
            hash,
            derived,
        })
    }

    fn save(&mut self, area: Area, fresh: &mut Vec<(String, Hashed)>) -> io::Result<()> {
        let transaction = self.db.transaction().map_err(sql)?;
        {
            let mut statement = transaction
                .prepare(
                    "INSERT OR REPLACE INTO hashes (area, key, size, mtime, hash, derived) VALUES (?1,?2,?3,?4,?5,?6)",
                )
                .map_err(sql)?;
            for (key, hashed) in fresh.drain(..) {
                statement
                    .execute(params![
                        area_number(area),
                        key,
                        hashed.size as i64,
                        hashed.mtime,
                        hashed.hash,
                        hashed.derived
                    ])
                    .map_err(sql)?;
            }
        }
        transaction.commit().map_err(sql)
    }

    /// Hash what is new. Returns how many files were read.
    fn hash_new(
        &mut self,
        area: Area,
        seen: &[Seen],
        largest: u64,
        gentle: bool,
        scan: &mut Scan,
        stop: &AtomicBool,
    ) -> io::Result<()> {
        let known = self.known(area)?;
        let mut fresh = Vec::new();
        let mut saved = Instant::now();
        for file in seen {
            if stop.load(Ordering::Relaxed) {
                return Err(io::Error::new(io::ErrorKind::Interrupted, "stopped"));
            }
            let key = key(&file.path);
            let current = known
                .get(&key)
                .is_some_and(|k| k.size == file.size && k.mtime == file.mtime);
            if current || file.size > largest {
                continue;
            }
            let started = Instant::now();
            // Another try, another result.
            scan.unreadable.remove(&key);
            match self.hash(area, file) {
                Ok(hashed) => {
                    fresh.push((key, hashed));
                    scan.hashed += 1;
                }
                Err(error) if matches!(error.kind(), io::ErrorKind::WouldBlock | io::ErrorKind::NotFound) => {}
                Err(error) if error.kind() == io::ErrorKind::Interrupted => return Err(error),
                // Another program has it open right now: that passes.
                Err(error) if cfg!(windows) && matches!(error.raw_os_error(), Some(32 | 33)) => {}
                Err(error) => {
                    scan.unreadable.insert(key, format!("{}: {error}", file.path));
                }
            }
            if gentle {
                // The first run reads the whole share: leave the disk to the deployments.
                std::thread::sleep((started.elapsed() / 4).min(Duration::from_secs(5)));
            }
            if saved.elapsed() > SAVE_EVERY {
                self.save(area, &mut fresh)?;
                saved = Instant::now();
            }
        }
        self.save(area, &mut fresh)
    }

    /// Look for changes and publish them as a new generation. `quick` looks only at what agents
    /// always keep current.
    pub fn scan(&mut self, quick: bool, stop: &AtomicBool) -> io::Result<Scan> {
        // Agents must not see a catalog without the content it names.
        let quick = quick && self.generation()? > 0;
        let mut scan = Scan::default();
        let mut links = Vec::new();
        let content = self.look(Area::Share, quick, &mut links)?;
        let boot = self.look(Area::Boot, quick, &mut links)?;
        self.hash_new(Area::Share, &content, u64::MAX, !quick, &mut scan, stop)?;
        self.hash_new(Area::Boot, &boot, u64::MAX, !quick, &mut scan, stop)?;
        // Rules and catalogs have to fit together, so they are read again under the lock. Nothing else is: the list of a
        // large share takes minutes to write, and nobody could save anything meanwhile. Content that changed since is
        // found by its time when somebody asks for it.
        let rules = {
            let _lock = rdt_share::mutation::ShareLock::acquire_source(&self.share)?;
            let rules = self.look(Area::Share, true, &mut Vec::new())?;
            self.hash_new(Area::Share, &rules, SMALL, false, &mut scan, stop)?;
            rules
        };
        let mut seen: Vec<Seen> = content.into_iter().filter(|f| !content::is_current(&f.path)).collect();
        seen.extend(rules);
        let mut current = Vec::new();
        for (area, seen) in [
            (Area::Share, seen),
            (Area::Boot, self.look(Area::Boot, quick, &mut Vec::new())?),
        ] {
            // What could not be read a moment ago gets another chance here, too.
            self.hash_new(area, &seen, SMALL, false, &mut scan, stop)?;
            current.push((area, seen));
        }
        let skipped = links
            .iter()
            .map(|path| format!("{path}: links and deduplicated files are not sent"));
        scan.problems = scan.unreadable.values().cloned().chain(skipped).collect();
        scan.generation = self.publish(current, quick, &mut scan)?;
        Ok(scan)
    }

    fn publish(&mut self, current: Vec<(Area, Vec<Seen>)>, quick: bool, scan: &mut Scan) -> io::Result<u64> {
        let next = self.generation()? + 1;
        let mut changed = false;
        let mut listings = Vec::new();
        for (area, seen) in current {
            listings.push((area, seen, self.known(area)?));
        }
        let transaction = self.db.transaction().map_err(sql)?;
        for (area, seen, known) in &listings {
            changed |= publish_area(&transaction, *area, seen, known, next, quick, scan)?;
            if !quick {
                // Hashes of files that are gone would stay for ever.
                let there: HashSet<String> = seen.iter().map(|file| key(&file.path)).collect();
                for gone in known.keys().filter(|entry| !there.contains(*entry)) {
                    transaction
                        .execute(
                            "DELETE FROM hashes WHERE area = ?1 AND key = ?2",
                            params![area_number(*area), gone],
                        )
                        .map_err(sql)?;
                }
            }
        }
        if changed || next == 1 {
            transaction
                .execute(
                    "INSERT OR REPLACE INTO meta (name, value) VALUES ('generation', ?1)",
                    [next.to_string()],
                )
                .map_err(sql)?;
        }
        transaction.commit().map_err(sql)?;
        Ok(if changed || next == 1 { next } else { next - 1 })
    }

    fn name(&self) -> io::Result<String> {
        self.db
            .query_row("SELECT value FROM meta WHERE name = 'index'", [], |row| row.get(0))
            .map_err(sql)
    }

    /// The answer before the first look at the share has ended.
    pub fn unfinished(&self) -> io::Result<ManifestPage> {
        Ok(ManifestPage {
            api: API,
            index: self.name()?,
            ..ManifestPage::default()
        })
    }

    /// Every file of the share with its size.
    pub fn files(&self) -> io::Result<Vec<(String, u64)>> {
        let mut statement = self
            .db
            .prepare("SELECT path, size FROM files WHERE area = 0 AND removed = 0")
            .map_err(sql)?;
        let rows = statement
            .query_map([], |row| Ok((row.get(0)?, row.get::<_, i64>(1)? as u64)))
            .map_err(sql)?;
        rows.collect::<Result<_, _>>().map_err(sql)
    }

    /// The list for one site, without what it may not have.
    pub fn manifest(&self, since: u64, after: Option<&str>, view: &SiteView) -> io::Result<ManifestPage> {
        let mut page = ManifestPage {
            api: API,
            index: format!("{}-{}", self.name()?, view.name),
            generation: self.generation()?,
            ..ManifestPage::default()
        };
        let (area, key) = after
            .and_then(|a| a.split_once(':'))
            .and_then(|(area, key)| Some((area.parse::<i64>().ok()?, key)))
            .unwrap_or((-1, ""));
        let mut statement = self
            .db
            .prepare(
                // Each catalog a site gets can change with another one: a sequence brings its image along.
                "SELECT area, key, path, size, hash, always, removed FROM files
                 WHERE (generation > ?1 OR (area = 0 AND removed = 0 AND key IN (
                     'control/applications.xml', 'control/applicationgroups.xml', 'control/operatingsystems.xml',
                     'control/operatingsystemgroups.xml', 'control/tasksequences.xml', 'control/tasksequencegroups.xml')))
                   AND (area, key) > (?2, ?3) AND (removed = 0 OR ?1 > 0)
                 ORDER BY area, key LIMIT ?4",
            )
            .map_err(sql)?;
        let mut rows = statement
            .query(params![since as i64, area, key, PAGE as i64])
            .map_err(sql)?;
        let mut count = 0;
        let mut last = String::new();
        while let Some(row) = rows.next().map_err(sql)? {
            let get = || -> rusqlite::Result<_> {
                let area = row.get::<_, i64>(0)?;
                Ok((
                    format!("{area}:{}", row.get::<_, String>(1)?),
                    FileEntry {
                        area: area_of(area),
                        path: row.get(2)?,
                        size: row.get::<_, i64>(3)? as u64,
                        hash: row.get(4)?,
                        always: row.get(5)?,
                    },
                    row.get::<_, bool>(6)?,
                ))
            };
            let (cursor, mut entry, removed) = get().map_err(sql)?;
            count += 1;
            last = cursor;
            if entry.area == Area::Share {
                if !view.shows(&entry.path) {
                    continue;
                }
                if let Some((hash, size)) = view.catalog(&entry.path) {
                    (entry.hash, entry.size) = (hash.to_string(), size);
                }
            }
            if removed {
                page.removed.push((entry.area, entry.path));
            } else {
                page.files.push(entry);
            }
        }
        page.next = (count == PAGE).then_some(last);
        Ok(page)
    }

    /// Where the content with this hash is, if it is still what the index says and this site may have it. The
    /// same content in a file the site has is enough.
    pub fn object(&self, hash: &str, view: &SiteView) -> io::Result<Option<Object>> {
        if let Some(bytes) = view.catalog_bytes(hash) {
            return Ok(Some(Object::Bytes(bytes.to_vec())));
        }
        let mut withheld = false;
        let mut statement = self
            .db
            .prepare("SELECT area, source, size, mtime, derived FROM files WHERE hash = ?1 AND removed = 0")
            .map_err(sql)?;
        let rows = statement
            .query_map([hash], |row| {
                Ok((
                    area_of(row.get(0)?),
                    row.get::<_, String>(1)?,
                    row.get::<_, i64>(2)? as u64,
                    row.get::<_, i64>(3)?,
                    row.get::<_, bool>(4)?,
                ))
            })
            .map_err(sql)?;
        for row in rows {
            let (area, source, size, time, derived) = row.map_err(sql)?;
            // The catalogs themselves name everything the site may not have.
            if area == Area::Share && (!view.shows(&source) || view.catalog(&source).is_some()) {
                withheld = true;
                continue;
            }
            if derived {
                let bytes: Option<Option<Vec<u8>>> = self
                    .db
                    .query_row(
                        "SELECT derived FROM hashes WHERE area = ?1 AND key = ?2",
                        params![area_number(area), key(&source)],
                        |row| row.get(0),
                    )
                    .optional()
                    .map_err(sql)?;
                match bytes.flatten() {
                    Some(bytes) if sha256(&bytes) == hash => return Ok(Some(Object::Bytes(bytes))),
                    _ => continue,
                }
            }
            let Some(root) = self.root(area) else { continue };
            let path = crate::util::under(root, &source)?;
            rdt_share::mutation::ensure_plain(root, Path::new(&source))?;
            if std::fs::metadata(&path).is_ok_and(|m| m.len() == size && mtime(&m) == time) {
                return Ok(Some(Object::File(path, size)));
            }
        }
        Ok(withheld.then_some(Object::Withheld))
    }

    /// Read a file again at the next scan: it is not what the index says.
    pub fn forget(&self, hash: &str) -> io::Result<()> {
        self.db
            .execute("DELETE FROM hashes WHERE hash = ?1", [hash])
            .map(drop)
            .map_err(sql)
    }

    pub fn boot_image(&self) -> io::Result<String> {
        self.db
            .query_row(
                "SELECT hash FROM files WHERE area = 1 AND removed = 0 AND key LIKE '%.wim' ORDER BY key LIMIT 1",
                [],
                |row| row.get(0),
            )
            .optional()
            .map(Option::unwrap_or_default)
            .map_err(sql)
    }

    /// Bytes and files agents can ask for: always current, and on demand.
    pub fn totals(&self) -> io::Result<[(u64, u64); 2]> {
        let mut totals = [(0, 0); 2];
        let mut statement = self
            .db
            .prepare("SELECT always, COUNT(*), COALESCE(SUM(size), 0) FROM files WHERE removed = 0 GROUP BY always")
            .map_err(sql)?;
        let rows = statement
            .query_map([], |row| {
                Ok((row.get::<_, bool>(0)?, row.get::<_, i64>(1)?, row.get::<_, i64>(2)?))
            })
            .map_err(sql)?;
        for row in rows {
            let (always, count, bytes) = row.map_err(sql)?;
            totals[usize::from(!always)] = (count as u64, bytes as u64);
        }
        Ok(totals)
    }
}

fn publish_area(
    transaction: &Transaction<'_>,
    area: Area,
    seen: &[Seen],
    known: &HashMap<String, Hashed>,
    next: u64,
    quick: bool,
    scan: &mut Scan,
) -> io::Result<bool> {
    let mut changed = false;
    let number = area_number(area);
    let mut listed: HashMap<String, (String, i64, bool, String)> = {
        let mut statement = transaction
            .prepare("SELECT key, hash, mtime, always, path FROM files WHERE area = ?1 AND removed = 0")
            .map_err(sql)?;
        let rows = statement
            .query_map([number], |row| {
                Ok((row.get(0)?, (row.get(1)?, row.get(2)?, row.get(3)?, row.get(4)?)))
            })
            .map_err(sql)?;
        rows.collect::<Result<_, _>>().map_err(sql)?
    };
    let mut insert = transaction
        .prepare(
            "INSERT OR REPLACE INTO files (area, key, path, size, hash, always, source, mtime, derived, generation, removed)
             VALUES (?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,0)",
        )
        .map_err(sql)?;
    let mut put = |path: &str, source: &Seen, hash: &str, size: u64, always: bool, derived: bool| -> io::Result<()> {
        let entry = key(path);
        let old = listed.remove(&entry);
        scan.files += 1;
        if old
            .as_ref()
            .is_some_and(|(h, t, a, p)| h == hash && *t == source.mtime && *a == always && p == path)
        {
            return Ok(());
        }
        // Only a new time: agents need not hear of it, but the object must be found.
        // A new spelling counts as a change: Linux keeps `7-Zip` and `7-zip` apart.
        let same = old.is_some_and(|(h, _, a, p)| h == hash && a == always && p == path);
        let generation = if same {
            transaction
                .query_row(
                    "SELECT generation FROM files WHERE area = ?1 AND key = ?2",
                    params![number, entry],
                    |row| row.get::<_, i64>(0),
                )
                .map_err(sql)?
        } else {
            changed = true;
            next as i64
        };
        insert
            .execute(params![
                number,
                entry,
                path,
                size as i64,
                hash,
                always,
                source.path,
                source.mtime,
                derived,
                generation
            ])
            .map_err(sql)?;
        Ok(())
    };
    let mut keep = Vec::new();
    for file in seen {
        let entry = key(&file.path);
        let side = format!("{}{IMAGE_INFO}", file.path);
        let current = known
            .get(&entry)
            .filter(|k| k.size == file.size && k.mtime == file.mtime);
        let Some(hashed) = current else {
            if scan.unreadable.contains_key(&entry) {
                continue;
            }
            scan.unsettled.push(file.path.clone());
            keep.extend([entry, key(&side)]);
            continue;
        };
        let always = area == Area::Boot || content::classify(&file.path) == Some(true);
        let filtered = area == Area::Share && content::is_filtered(&file.path);
        let size = match (&hashed.derived, filtered) {
            (Some(bytes), true) => bytes.len() as u64,
            _ => hashed.size,
        };
        put(&file.path, file, &hashed.hash, size, always, filtered)?;
        if let (Some(info), false) = (&hashed.derived, filtered) {
            put(&side, file, &sha256(info), info.len() as u64, true, true)?;
        }
    }
    drop(insert);
    for entry in keep {
        listed.remove(&entry);
    }
    for entry in listed.into_keys() {
        // A quick scan did not look at the content: it cannot tell what is gone.
        if quick && area == Area::Share && !content::is_current(&entry) {
            continue;
        }
        transaction
            .execute(
                "UPDATE files SET removed = 1, generation = ?3 WHERE area = ?1 AND key = ?2",
                params![number, entry, next as i64],
            )
            .map_err(sql)?;
        changed = true;
    }
    Ok(changed)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn write(root: &Path, path: &str, bytes: &[u8]) {
        let path = root.join(path);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, bytes).unwrap();
    }

    fn image(xml: &str) -> Vec<u8> {
        let body: Vec<u8> = xml.encode_utf16().flat_map(u16::to_le_bytes).collect();
        let mut out = vec![0u8; 96];
        out[..8].copy_from_slice(b"MSWIM\0\0\0");
        out[72..80].copy_from_slice(&(body.len() as u64).to_le_bytes());
        out[80..88].copy_from_slice(&96u64.to_le_bytes());
        out.extend(body);
        out
    }

    /// A site that gets what these shares have.
    fn everything() -> SiteView {
        let dir = tempfile::tempdir().unwrap();
        for (path, text) in [
            (
                "Applications.xml",
                r"<a><application guid='1'><Source>.\Applications\App</Source><Sites>all</Sites></application></a>",
            ),
            (
                "OperatingSystems.xml",
                r"<o><os guid='2'><ImageFile>.\Operating Systems\W11\install.wim</ImageFile></os></o>",
            ),
            (
                "TaskSequences.xml",
                "<t><ts guid='3'><ID>W</ID><Sites>all</Sites></ts></t>",
            ),
            ("W/TS.xml", "<sequence><step type='BDD_InstallOS'/></sequence>"),
        ] {
            write(&dir.path().join("Control"), path, text.as_bytes());
        }
        let catalog = rdt_share::tools::catalog::Catalog::load(dir.path()).unwrap();
        SiteView::new(dir.path(), &catalog, "site", &[]).unwrap()
    }

    fn paths(page: &ManifestPage) -> Vec<&str> {
        page.files.iter().map(|f| f.path.as_str()).collect()
    }

    fn read(index: &Index, hash: &str) -> Vec<u8> {
        match index.object(hash, &everything()).unwrap().unwrap() {
            Object::Withheld => panic!("everything is released"),
            Object::Bytes(bytes) => bytes,
            Object::File(path, _) => std::fs::read(path).unwrap(),
        }
    }

    #[test]
    fn a_generation_tells_what_changed_and_what_is_gone() {
        let dir = tempfile::tempdir().unwrap();
        let (share, boot) = (dir.path().join("share"), dir.path().join("boot"));
        write(
            &share,
            "Control/CustomSettings.ini",
            b"[Default]\nAdminPassword=Example-1\n",
        );
        write(&share, "Operating Systems/W11/install.wim", &image("<WIM/>"));
        write(&share, "Applications/App/setup.exe", b"setup");
        write(&share, "Logs/x.log", b"private");
        write(&boot, "sources/boot.wim", b"boot 1");
        let stop = AtomicBool::new(false);
        let mut index = Index::open(&dir.path().join("index.db"), &share, Some(&boot)).unwrap();
        assert_eq!(index.unfinished().unwrap().generation, 0);
        let all = everything();

        let scan = index.scan(false, &stop).unwrap();
        assert_eq!((scan.generation, scan.hashed, scan.files), (1, 4, 5));
        assert!(scan.problems.is_empty() && scan.unsettled.is_empty(), "{scan:?}");
        let first = index.manifest(0, None, &all).unwrap();
        assert_eq!(
            paths(&first),
            [
                "Applications/App/setup.exe",
                "Control/CustomSettings.ini",
                "Operating Systems/W11/install.wim",
                "Operating Systems/W11/install.wim.rdt-image.xml",
                "sources/boot.wim"
            ]
        );
        assert_eq!(
            first.files.iter().map(|f| f.always).collect::<Vec<_>>(),
            [false, true, false, true, true]
        );
        for file in &first.files {
            let bytes = read(&index, &file.hash);
            assert_eq!((bytes.len() as u64, sha256(&bytes)), (file.size, file.hash.clone()));
        }
        assert_eq!(read(&index, &first.files[1].hash), b"[Default]\nAdminPassword=\n");
        assert_eq!(read(&index, &first.files[3].hash), b"<WIM/>");

        // Nothing changed: the same generation, and nothing is read again.
        let again = index.scan(false, &stop).unwrap();
        assert_eq!((again.generation, again.hashed), (1, 0));

        write(&boot, "sources/boot.wim", b"boot two");
        std::fs::remove_file(share.join("Applications/App/setup.exe")).unwrap();
        // A quick look sees the boot image, and does not take the application for removed or present.
        assert_eq!(index.scan(true, &stop).unwrap().generation, 2);
        let second = index.manifest(1, None, &all).unwrap();
        assert_eq!((paths(&second), second.removed.len()), (vec!["sources/boot.wim"], 0));
        assert_eq!(index.scan(false, &stop).unwrap().generation, 3);
        let third = index.manifest(2, None, &all).unwrap();
        assert_eq!(third.removed, [(Area::Share, "Applications/App/setup.exe".to_string())]);
        assert!(index.manifest(0, None, &all).unwrap().removed.is_empty());
        assert!(index.object(&sha256(b"setup"), &everything()).unwrap().is_none());
        let hashes = index.known(Area::Share).unwrap();
        assert!(hashes.len() == 2 && !hashes.contains_key("applications/app/setup.exe"));
    }

    #[test]
    fn a_problem_names_the_file_it_belongs_to_once() {
        let dir = tempfile::tempdir().unwrap();
        let share = dir.path().join("share");
        write(&share, "Control/Machines.xml", b"<broken");
        write(&share, "Applications/App/setup.exe", b"setup");
        let stop = AtomicBool::new(false);
        let mut index = Index::open(&dir.path().join("index.db"), &share, None).unwrap();
        let scan = index.scan(false, &stop).unwrap();
        assert_eq!(scan.problems.len(), 1, "{:?}", scan.problems);
        assert!(scan.problems[0].starts_with("Control/Machines.xml: "));
        write(&share, "Control/Machines.xml", b"<machines/>");
        assert!(index.scan(true, &stop).unwrap().problems.is_empty());
    }

    #[test]
    fn a_changed_file_is_not_sent_under_its_old_hash() {
        let dir = tempfile::tempdir().unwrap();
        let share = dir.path().join("share");
        write(&share, "Applications/App/setup.exe", b"one");
        let stop = AtomicBool::new(false);
        let mut index = Index::open(&dir.path().join("index.db"), &share, None).unwrap();
        index.scan(false, &stop).unwrap();
        write(&share, "Applications/App/setup.exe", b"three");
        assert!(index.object(&sha256(b"one"), &everything()).unwrap().is_none());
        index.scan(false, &stop).unwrap();
        assert_eq!(read(&index, &sha256(b"three")), b"three");
    }

    #[test]
    fn many_files_come_in_pages() {
        let dir = tempfile::tempdir().unwrap();
        let share = dir.path().join("share");
        std::fs::create_dir_all(&share).unwrap();
        let index = Index::open(&dir.path().join("index.db"), &share, None).unwrap();
        index
            .db
            .execute_batch(
                "INSERT INTO files SELECT value % 2, printf('f%05d', value), 'F', 1, 'h', 0, 's', 0, 0, 1, 0
                 FROM (WITH RECURSIVE n(value) AS (SELECT 1 UNION ALL SELECT value + 1 FROM n WHERE value < 12000) SELECT value FROM n)",
            )
            .unwrap();
        let (mut after, mut count, mut pages) = (None, 0, 0);
        loop {
            let page = index.manifest(0, after.as_deref(), &everything()).unwrap();
            count += page.files.len();
            pages += 1;
            after = page.next;
            if after.is_none() {
                break;
            }
        }
        assert_eq!((count, pages), (12000, 3));
    }
}
