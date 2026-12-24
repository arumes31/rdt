//! What stays in the cache and what goes.
//!
//! Nothing is removed that a running deployment uses. The list of idle content is made once, and each
//! item is looked at again right before it goes: a PC may have asked for it meanwhile.

use std::collections::{BTreeMap, HashSet};
use std::io;
use std::path::Path;

use rusqlite::{params, OptionalExtension};

use super::store::{below, group, oldest, remove_file, Store, IN_USE, KEEP};
use crate::master::index::sql;
use crate::protocol::{CacheItem, LOCAL_DIR};
use crate::util::key;

struct Stored {
    hash: String,
    size: u64,
    base: u64,
}

impl Store {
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

    /// Remove an object unless a running deployment asked for it since the list was made.
    pub fn drop_idle(&self, hash: &str, now: u64) -> io::Result<bool> {
        self.drop_unless(hash, Some(now))
    }

    pub fn drop_object(&self, hash: &str) -> io::Result<()> {
        self.drop_unless(hash, None).map(drop)
    }

    fn drop_unless(&self, hash: &str, used_at: Option<u64>) -> io::Result<bool> {
        // One lock from the question to the deletion.
        let mut db = self.db();
        if let Some(now) = used_at {
            let used = db
                .query_row(
                    &format!("SELECT 1 WHERE ?2 IN ({IN_USE})"),
                    params![oldest(now), hash],
                    |_| Ok(()),
                )
                .optional()
                .map_err(sql)?;
            if used.is_some() {
                return Ok(false);
            }
        }
        let paths: Vec<String> = {
            let mut statement = db.prepare("SELECT path FROM links WHERE hash = ?1").map_err(sql)?;
            let rows = statement.query_map([hash], |row| row.get(0)).map_err(sql)?;
            rows.collect::<Result<_, _>>().map_err(sql)?
        };
        for path in paths {
            remove_file(&self.share(), &path)?;
        }
        // The file first: a file without an entry would only cost space.
        match std::fs::remove_file(self.object(hash)) {
            Err(error) if error.kind() != io::ErrorKind::NotFound => return Err(error),
            _ => {}
        }
        let transaction = db.transaction().map_err(sql)?;
        for table in ["links", "objects"] {
            transaction
                .execute(&format!("DELETE FROM {table} WHERE hash = ?1"), [hash])
                .map_err(sql)?;
        }
        transaction.commit().map_err(sql)?;
        self.set_changed();
        Ok(true)
    }

    /// Remove what expired. Call it only with a clock that was compared with the master.
    pub fn expire(&self, pins: &[String], now: u64) -> io::Result<u64> {
        let mut freed = 0;
        for object in self.idle(pins, now)? {
            // Sorted by age: the first one that may stay ends it.
            if object.base + KEEP > now {
                break;
            }
            if self.drop_idle(&object.hash, now)? {
                freed += object.size;
            }
        }
        Ok(freed)
    }

    /// Remove versions the master no longer lists, and forget deployments that ended.
    pub fn tidy(&self, now: u64) -> io::Result<()> {
        self.unlink_replaced(now)?;
        self.drop_catalogs(now)?;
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
                    "SELECT hash FROM objects WHERE hash NOT IN (SELECT hash FROM manifest) AND hash NOT IN ({IN_USE})
                     AND hash NOT IN (SELECT l.hash FROM links l
                                      JOIN manifest m ON m.area = 0 AND m.key = l.key AND m.always = 1)"
                ))
                .map_err(sql)?;
            let rows = statement.query_map([oldest(now)], |row| row.get(0)).map_err(sql)?;
            rows.collect::<Result<_, _>>().map_err(sql)?
        };
        // An empty list means that nothing was synchronized yet, not that everything is gone.
        if self.generation()? > 0 {
            for hash in replaced {
                self.drop_idle(&hash, now)?;
            }
        }
        Ok(())
    }

    /// Unfinished downloads that nobody waits for any more. They only take space.
    pub fn drop_partials(&self, wanted: impl Fn(&str) -> bool) -> io::Result<u64> {
        let mut freed = 0;
        for entry in std::fs::read_dir(self.root().join("partial"))? {
            let entry = entry?;
            if !wanted(&entry.file_name().to_string_lossy()) {
                freed += entry.metadata()?.len();
                std::fs::remove_file(entry.path())?;
            }
        }
        Ok(freed)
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
            if self.drop_idle(&object.hash, now)? {
                freed += object.size;
            }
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

    /// Hashes that running deployments use.
    pub fn in_use(&self, now: u64) -> io::Result<HashSet<String>> {
        let db = self.db();
        let mut statement = db.prepare(IN_USE).map_err(sql)?;
        let rows = statement.query_map([oldest(now)], |row| row.get(0)).map_err(sql)?;
        rows.collect::<Result<_, _>>().map_err(sql)
    }

    /// The cached content as the "Sites" page shows it.
    pub fn cache(&self, pins: &[String], now: u64) -> io::Result<Vec<CacheItem>> {
        let pins: Vec<String> = pins.iter().map(|p| key(p)).collect();
        let used = self.in_use(now)?;
        let db = self.db();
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

    /// After a crash: forget objects whose file is gone, and remove files that nothing knows.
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
        for folder in std::fs::read_dir(self.root().join("objects"))? {
            for entry in std::fs::read_dir(folder?.path())? {
                let entry = entry?;
                let name = entry.file_name().to_string_lossy().into_owned();
                // A spent boot image must not be here either: its original holds the main account.
                let known = self
                    .db()
                    .query_row("SELECT 1 FROM objects WHERE hash = ?1 AND spent = 0", [&name], |_| {
                        Ok(())
                    })
                    .optional()
                    .map_err(sql)?;
                if known.is_none() {
                    std::fs::remove_file(entry.path())?;
                }
            }
        }
        let linked: HashSet<String> = {
            let db = self.db();
            let mut statement = db.prepare("SELECT path FROM links").map_err(sql)?;
            let rows = statement.query_map([], |row| row.get(0)).map_err(sql)?;
            rows.collect::<Result<_, _>>().map_err(sql)?
        };
        self.drop_strays(&self.share(), "", &linked)?;
        for entry in std::fs::read_dir(self.root().join("partial"))? {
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

    /// Files in the share without an entry: their space would never be freed.
    fn drop_strays(&self, folder: &Path, relative: &str, linked: &HashSet<String>) -> io::Result<()> {
        for entry in std::fs::read_dir(folder)? {
            let entry = entry?;
            let name = entry.file_name().to_string_lossy().into_owned();
            if relative.is_empty() && name == LOCAL_DIR {
                continue;
            }
            let path = if relative.is_empty() {
                name
            } else {
                format!("{relative}/{name}")
            };
            if entry.file_type()?.is_dir() {
                self.drop_strays(&entry.path(), &path, linked)?;
                // Fails while something is in it, which is right.
                let _ = std::fs::remove_dir(entry.path());
            } else if !linked.contains(&path) {
                remove_file(&self.share(), &path)?;
            }
        }
        Ok(())
    }
}
