//! Every version of the control files that a change through the API replaced: who changed what and
//! when, the difference, and the way back.
//!
//! The versions hold passwords, so they live in a database outside the share, in a folder of the
//! server. What leaves the server is the difference with every password hidden. `undo` stays the
//! quick way back for the last change; this one survives a restart and reaches further.

use std::collections::HashSet;
use std::io;
use std::path::{Path as FsPath, PathBuf};
use std::sync::{Mutex, MutexGuard};
use std::time::Duration;

use axum::extract::{Path, Query, State};
use axum::http::StatusCode;
use axum::Json;
use rdt_agent::util::sha256;
use rdt_share::passwords::{emptied, outside_shares, private_dir_outside, MARKER};
use rusqlite::{params, Connection, OptionalExtension};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

use crate::audit::Role;
use crate::readable::Mask;
use crate::undo::Change;
use crate::{blocking, config, diff, share, shares, ApiError, AppState};

/// Versions kept of each file, and for how long.
const KEEP: usize = 100;
const DAYS: u64 = 365;
const MAX_BYTES: u64 = 512 * 1024 * 1024;
const PAGE: usize = 100;
/// Lines of one file in an answer. More is nothing to read in a browser.
const MAX_LINES: usize = 3000;
/// Role of an edit that did not come through RDT.
const OUTSIDE: &str = "outside";

/// A file before and after a change; `None` when it did not exist.
pub(crate) struct FileChange<'a> {
    pub path: &'a str,
    pub before: Option<&'a [u8]>,
    pub after: Option<&'a [u8]>,
}

pub(crate) struct Versions {
    db: Mutex<Connection>,
    keep: usize,
    days: u64,
}

#[derive(Debug, Serialize)]
struct Entry {
    id: i64,
    time: u64,
    role: String,
    action: String,
    files: Vec<FileEntry>,
}

#[derive(Debug, Serialize)]
struct FileEntry {
    path: String,
    kind: &'static str,
}

/// A stored file: its path and both contents.
struct Stored {
    path: String,
    before: Option<Vec<u8>>,
    after: Option<Vec<u8>>,
}

fn sql(error: rusqlite::Error) -> io::Error {
    io::Error::other(format!("version history: {error}"))
}

/// Where the versions are kept unless the operator says otherwise.
fn default_dir() -> PathBuf {
    if cfg!(windows) {
        let base = std::env::var_os("ProgramData").unwrap_or_else(|| r"C:\ProgramData".into());
        PathBuf::from(base).join("RDT").join("versions")
    } else {
        PathBuf::from("/var/lib/rdt/versions")
    }
}

/// Open the history of a share. A folder that the operator chose must work; without the default
/// one, for example in a container without a volume for it, the console says why there is none.
pub(crate) fn start(state: &mut AppState) -> Result<(), String> {
    let chosen = config::path("RDT_VERSIONS_DIR");
    let number = |key: &str, default: u64| match config::var(key).filter(|v| !v.trim().is_empty()) {
        Some(value) => match value.trim().parse::<u64>() {
            Ok(number) if number > 0 => Ok(number),
            _ => Err(format!("{key} must be a number above 0")),
        },
        None => Ok(default),
    };
    let keep = number("RDT_VERSIONS_KEEP", KEEP as u64)? as usize;
    let days = number("RDT_VERSIONS_DAYS", DAYS)?;
    let dir = chosen.clone().unwrap_or_else(default_dir);
    // Nor in another share of this server: its PCs could read them as well.
    let opened = outside_shares(&dir, &shares::folders(state))
        .and_then(|()| Versions::open(&dir, state.share.root(), keep, days));
    match opened {
        Ok(versions) => state.versions = Ok(versions.into()),
        Err(error) => {
            let message = format!("{}: {error}", dir.display());
            if chosen.is_some() {
                return Err(format!("RDT_VERSIONS_DIR {message}"));
            }
            eprintln!("WARN no version history: {message}. Set RDT_VERSIONS_DIR to a folder outside the share.");
            state.versions = Err("The server cannot write to its folder for versions. \
                Set RDT_VERSIONS_DIR to a folder outside the share and restart the server."
                .into());
        }
    }
    Ok(())
}

impl AppState {
    /// Keep the versions of this share in `dir`.
    pub fn with_versions(mut self, dir: &FsPath) -> Result<Self, String> {
        let versions = Versions::open(dir, self.share.root(), KEEP, DAYS).map_err(|e| e.to_string())?;
        self.versions = Ok(versions.into());
        Ok(self)
    }
}

/// Called with every change that went through. The change is made by then: a history that cannot be
/// written is a warning in the log, not an error for whoever saved.
pub(crate) async fn remember(state: &AppState, role: Role, action: String, changes: &[Change]) {
    let (state, changes) = (state.clone(), changes.to_vec());
    let written = tokio::task::spawn_blocking(move || keep(&state, role.as_str(), &action, &changes));
    if let Err(error) = written.await {
        eprintln!("WARN version history: {error}");
    }
}

/// [`remember`] for a thread that may block.
pub(crate) fn keep(state: &AppState, role: &str, action: &str, changes: &[Change]) {
    let Ok(versions) = &state.versions else { return };
    let path = |change: &Change| {
        let path = change.path.strip_prefix(state.share.root()).ok()?;
        Some(path.to_string_lossy().replace('\\', "/"))
    };
    let paths: Vec<Option<String>> = changes.iter().map(path).collect();
    let files: Vec<FileChange> = paths
        .iter()
        .zip(changes)
        .filter_map(|(path, change)| {
            Some(FileChange {
                path: path.as_deref()?,
                before: change.before.as_deref(),
                after: change.after.as_deref(),
            })
        })
        .collect();
    if let Err(error) = versions.record(role, action, rdt_agent::util::now(), &files) {
        eprintln!("WARN {error}");
    }
}

impl Versions {
    pub(crate) fn open(dir: &FsPath, share: &FsPath, keep: usize, days: u64) -> io::Result<Self> {
        private_dir_outside(dir, &[share.to_path_buf()])?;
        let share = std::fs::canonicalize(share)?;
        // One file per share: the name must not depend on how the share is called in RDT_SHARES.
        let id = &sha256(share.to_string_lossy().to_lowercase().as_bytes())[..16];
        let db = Connection::open(dir.join(format!("{id}.db"))).map_err(sql)?;
        db.busy_timeout(Duration::from_secs(10)).map_err(sql)?;
        // Set before the first table, or it does nothing. Removed versions leave no trace in the file.
        db.execute_batch(
            "PRAGMA auto_vacuum = FULL;
             PRAGMA secure_delete = ON;
             PRAGMA foreign_keys = ON;
             CREATE TABLE IF NOT EXISTS changes(
                 id INTEGER PRIMARY KEY AUTOINCREMENT, time INTEGER NOT NULL, role TEXT NOT NULL, action TEXT NOT NULL);
             CREATE TABLE IF NOT EXISTS files(
                 change INTEGER NOT NULL REFERENCES changes(id) ON DELETE CASCADE,
                 path TEXT NOT NULL, key TEXT NOT NULL, before TEXT, after TEXT);
             CREATE INDEX IF NOT EXISTS files_change ON files(change);
             CREATE INDEX IF NOT EXISTS files_key ON files(key, change);
             CREATE TABLE IF NOT EXISTS blobs(hash TEXT PRIMARY KEY, data BLOB NOT NULL);",
        )
        .map_err(sql)?;
        Ok(Versions {
            db: Mutex::new(db),
            keep,
            days,
        })
    }

    fn db(&self) -> MutexGuard<'_, Connection> {
        self.db.lock().unwrap_or_else(|e| e.into_inner())
    }

    pub(crate) fn record(&self, role: &str, action: &str, now: u64, files: &[FileChange]) -> io::Result<()> {
        let changed: Vec<&FileChange> = files.iter().filter(|f| f.before != f.after).collect();
        if changed.is_empty() {
            return Ok(());
        }
        let mut db = self.db();
        let write = db.transaction().map_err(sql)?;
        // An edit in the Workbench or an editor shows when RDT finds other content than it left.
        let mut outside = Vec::new();
        for file in &changed {
            let last: Option<Option<String>> = write
                .query_row(
                    "SELECT after FROM files WHERE key = ?1 ORDER BY change DESC LIMIT 1",
                    [key(file.path)],
                    |row| row.get(0),
                )
                .optional()
                .map_err(sql)?;
            let found = file.before.map(sha256);
            if let Some(last) = last.filter(|last| *last != found) {
                outside.push((file.path, last, file.before));
            }
        }
        if !outside.is_empty() {
            let id = change(&write, now, OUTSIDE, "changed outside RDT")?;
            for (path, last, before) in outside {
                let before = blob(&write, before)?;
                file_row(&write, id, path, last, before)?;
            }
        }
        let id = change(&write, now, role, action)?;
        for file in changed {
            let (before, after) = (blob(&write, file.before)?, blob(&write, file.after)?);
            file_row(&write, id, file.path, before, after)?;
        }
        self.prune(&write, now)?;
        write.commit().map_err(sql)
    }

    fn prune(&self, db: &Connection, now: u64) -> io::Result<()> {
        let oldest = now.saturating_sub(self.days.saturating_mul(86400));
        db.execute("DELETE FROM changes WHERE time < ?1", [oldest as i64])
            .map_err(sql)?;
        // A change goes once every file in it has enough newer versions: a busy Machines.xml must not
        // push out the versions of the rules.
        db.execute(
            "DELETE FROM changes WHERE id NOT IN (SELECT change FROM
                 (SELECT change, ROW_NUMBER() OVER (PARTITION BY key ORDER BY change DESC) AS n FROM files) WHERE n <= ?1)",
            [self.keep as i64],
        )
        .map_err(sql)?;
        loop {
            db.execute(
                "DELETE FROM blobs WHERE hash NOT IN
                     (SELECT before FROM files WHERE before IS NOT NULL UNION SELECT after FROM files WHERE after IS NOT NULL)",
                [],
            )
            .map_err(sql)?;
            let bytes: i64 = db
                .query_row("SELECT COALESCE(SUM(LENGTH(data)), 0) FROM blobs", [], |row| row.get(0))
                .map_err(sql)?;
            // The newest change stays whatever its size.
            let gone = if bytes as u64 > MAX_BYTES {
                db.execute(
                    "DELETE FROM changes WHERE id IN (SELECT id FROM changes ORDER BY id LIMIT
                         (SELECT MIN(COUNT(*) - 1, COUNT(*) / 10 + 1) FROM changes))",
                    [],
                )
                .map_err(sql)?
            } else {
                0
            };
            if gone == 0 {
                return Ok(());
            }
        }
    }

    /// Newest first. `file` limits the list to one file or the files of one folder.
    fn list(&self, file: &str, below: i64, limit: usize) -> io::Result<Vec<Entry>> {
        let db = self.db();
        let file = key(file);
        let mut query = db
            .prepare(
                "SELECT id, time, role, action FROM changes WHERE id < ?1 AND (?2 = '' OR id IN
                     (SELECT change FROM files WHERE key = ?2 OR substr(key, 1, length(?2) + 1) = ?2 || '/'))
                 ORDER BY id DESC LIMIT ?3",
            )
            .map_err(sql)?;
        let mut entries: Vec<Entry> = query
            .query_map(params![below, file, limit as i64], |row| {
                Ok(Entry {
                    id: row.get(0)?,
                    time: row.get::<_, i64>(1)? as u64,
                    role: row.get(2)?,
                    action: row.get(3)?,
                    files: Vec::new(),
                })
            })
            .and_then(Iterator::collect)
            .map_err(sql)?;
        let mut names = db
            .prepare("SELECT path, before IS NULL, after IS NULL FROM files WHERE change = ?1 ORDER BY rowid")
            .map_err(sql)?;
        for entry in &mut entries {
            entry.files = names
                .query_map([entry.id], |row| {
                    Ok(FileEntry {
                        path: row.get(0)?,
                        kind: kind(row.get(1)?, row.get(2)?),
                    })
                })
                .and_then(Iterator::collect)
                .map_err(sql)?;
        }
        Ok(entries)
    }

    /// The files of a change in the order they were written, or nothing when the change is gone.
    fn files(&self, id: i64) -> io::Result<Vec<Stored>> {
        let db = self.db();
        let mut query = db
            .prepare(
                "SELECT path, (SELECT data FROM blobs WHERE hash = before), (SELECT data FROM blobs WHERE hash = after)
                 FROM files WHERE change = ?1 AND key <> ?2 ORDER BY rowid",
            )
            .map_err(sql)?;
        // An older history can hold the marker of a password store. It never comes back.
        let rows = query
            .query_map(params![id, key(MARKER)], |row| {
                Ok(Stored {
                    path: row.get(0)?,
                    before: row.get(1)?,
                    after: row.get(2)?,
                })
            })
            .and_then(Iterator::collect)
            .map_err(sql)?;
        Ok(rows)
    }
}

fn kind(no_before: bool, no_after: bool) -> &'static str {
    match (no_before, no_after) {
        (true, _) => "added",
        (_, true) => "removed",
        _ => "changed",
    }
}

/// Windows ignores case in names, and callers may write either slash.
fn key(path: &str) -> String {
    path.replace('\\', "/").trim_matches('/').to_lowercase()
}

fn change(db: &Connection, now: u64, role: &str, action: &str) -> io::Result<i64> {
    db.execute(
        "INSERT INTO changes(time, role, action) VALUES (?1, ?2, ?3)",
        params![now as i64, role, action],
    )
    .map_err(sql)?;
    Ok(db.last_insert_rowid())
}

/// Equal contents are kept once: the version after one change is the one before the next.
fn blob(db: &Connection, data: Option<&[u8]>) -> io::Result<Option<String>> {
    let Some(data) = data else { return Ok(None) };
    let hash = sha256(data);
    db.execute(
        "INSERT OR IGNORE INTO blobs(hash, data) VALUES (?1, ?2)",
        params![hash, data],
    )
    .map_err(sql)?;
    Ok(Some(hash))
}

fn file_row(db: &Connection, id: i64, path: &str, before: Option<String>, after: Option<String>) -> io::Result<()> {
    db.execute(
        "INSERT INTO files(change, path, key, before, after) VALUES (?1, ?2, ?3, ?4, ?5)",
        params![id, path, key(path), before, after],
    )
    .map_err(sql)?;
    Ok(())
}

// ----- the difference -----------------------------------------------------

#[derive(Serialize)]
struct DiffLine {
    kind: diff::Kind,
    /// Line numbers, counted from 1.
    #[serde(skip_serializing_if = "Option::is_none")]
    old: Option<usize>,
    #[serde(skip_serializing_if = "Option::is_none")]
    new: Option<usize>,
    text: String,
    /// The old and the new line look the same because what changed is a password.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    hidden: bool,
}

#[derive(Serialize)]
struct FileDiff {
    path: String,
    kind: &'static str,
    /// Empty, or why there are no lines: `layout`, `binary` or `same`.
    note: &'static str,
    truncated: bool,
    hunks: Vec<Vec<DiffLine>>,
}

fn compare(files: &[Stored]) -> Vec<FileDiff> {
    // Learned from all files first: a password can stand unlabelled in another one.
    let mut mask = Mask::default();
    for file in files {
        for bytes in [&file.before, &file.after].into_iter().flatten() {
            mask.learn(&file.path, bytes);
        }
    }
    files.iter().map(|file| compare_file(file, &mask)).collect()
}

fn compare_file(file: &Stored, mask: &Mask) -> FileDiff {
    let mut out = FileDiff {
        path: file.path.clone(),
        kind: kind(file.before.is_none(), file.after.is_none()),
        note: "",
        truncated: false,
        hunks: Vec::new(),
    };
    if file.before == file.after {
        out.note = "same";
        return out;
    }
    let read = |bytes: &Option<Vec<u8>>| match bytes {
        Some(bytes) => mask.lines(&file.path, bytes),
        None => Some(Vec::new()),
    };
    let (Some(old), Some(new)) = (read(&file.before), read(&file.after)) else {
        out.note = "binary";
        return out;
    };
    let plain: Vec<Vec<&str>> = [&old, &new]
        .iter()
        .map(|lines| lines.iter().map(|line| line.plain.as_str()).collect())
        .collect();
    let hunks = diff::hunks(&plain[0], &plain[1]);
    if hunks.is_empty() {
        out.note = "layout";
    }
    let mut left = MAX_LINES;
    for hunk in hunks {
        if left == 0 {
            out.truncated = true;
            break;
        }
        out.truncated |= hunk.len() > left;
        let side = |kind: diff::Kind| -> HashSet<&str> {
            let lines = hunk.iter().filter(|line| line.kind == kind);
            let shown = lines.map(|line| match kind {
                diff::Kind::Added => new[line.new].shown.as_str(),
                _ => old[line.old].shown.as_str(),
            });
            shown.collect()
        };
        let (removed, added) = (side(diff::Kind::Removed), side(diff::Kind::Added));
        let hidden = |line: &diff::Line| match line.kind {
            diff::Kind::Same => false,
            diff::Kind::Removed => added.contains(old[line.old].shown.as_str()),
            diff::Kind::Added => removed.contains(new[line.new].shown.as_str()),
        };
        let shown: Vec<DiffLine> = hunk
            .iter()
            .take(left)
            .map(|line| DiffLine {
                kind: line.kind,
                old: (line.kind != diff::Kind::Added).then_some(line.old + 1),
                new: (line.kind != diff::Kind::Removed).then_some(line.new + 1),
                text: match line.kind {
                    diff::Kind::Added => new[line.new].shown.clone(),
                    _ => old[line.old].shown.clone(),
                },
                hidden: hidden(line),
            })
            .collect();
        left -= shown.len();
        out.hunks.push(shown);
    }
    out
}

// ----- API ------------------------------------------------------------------

fn history(state: &AppState) -> Result<std::sync::Arc<Versions>, ApiError> {
    state
        .versions
        .clone()
        .map_err(|reason| ApiError::new(StatusCode::CONFLICT, reason))
}

fn gone() -> ApiError {
    ApiError::new(StatusCode::NOT_FOUND, "this version is no longer kept")
}

#[derive(Deserialize)]
pub(crate) struct ListQuery {
    #[serde(default)]
    file: String,
    /// Continue below this change.
    #[serde(default)]
    below: Option<i64>,
}

pub(crate) async fn list(
    State(state): State<AppState>,
    Query(query): Query<ListQuery>,
) -> Result<Json<Value>, ApiError> {
    let versions = match history(&state) {
        Ok(versions) => versions,
        // The page explains it: that is no error of the request.
        Err(off) => return Ok(Json(json!({ "off": off.message, "changes": [], "more": false }))),
    };
    blocking(move || {
        let mut changes = versions
            .list(&query.file, query.below.unwrap_or(i64::MAX), PAGE + 1)
            .map_err(share::Error::from)?;
        let more = changes.len() > PAGE;
        changes.truncate(PAGE);
        Ok(Json(
            json!({ "changes": changes, "more": more, "keep": versions.keep, "days": versions.days }),
        ))
    })
    .await
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "lowercase")]
pub(crate) enum Side {
    Before,
    After,
}

#[derive(Deserialize)]
pub(crate) struct DiffQuery {
    /// Compare the files as they are now with this side of the change: what a restore would do.
    restore: Option<Side>,
}

/// The files of a change with the current content as `before` and the wanted one as `after`.
fn wanted(state: &AppState, files: Vec<Stored>, side: Side) -> Result<Vec<Stored>, ApiError> {
    files
        .into_iter()
        .map(|file| {
            let path = state.share.resolve(&file.path)?;
            Ok(Stored {
                path: file.path,
                before: crate::undo::read(&path).map_err(share::Error::from)?,
                after: match side {
                    Side::Before => file.before,
                    Side::After => file.after,
                },
            })
        })
        .collect()
}

pub(crate) async fn show(
    State(state): State<AppState>,
    Path(id): Path<i64>,
    Query(query): Query<DiffQuery>,
) -> Result<Json<Value>, ApiError> {
    let versions = history(&state)?;
    blocking(move || {
        let mut files = versions.files(id).map_err(share::Error::from)?;
        if files.is_empty() {
            return Err(gone());
        }
        if let Some(side) = query.restore {
            files = wanted(&state, files, side)?;
        }
        Ok(Json(json!({ "id": id, "files": compare(&files) })))
    })
    .await
}

#[derive(Deserialize)]
pub(crate) struct Restore {
    state: Side,
    /// Only these files of the change; all of them when left out.
    #[serde(default)]
    files: Option<Vec<String>>,
}

pub(crate) async fn restore(
    State(state): State<AppState>,
    Path(id): Path<i64>,
    Json(input): Json<Restore>,
) -> Result<Json<Value>, ApiError> {
    let versions = history(&state)?;
    let lock = state.writable().await?;
    blocking(move || {
        let _lock = lock;
        let mut files = versions.files(id).map_err(share::Error::from)?;
        if let Some(only) = &input.files {
            let only: Vec<String> = only.iter().map(|path| key(path)).collect();
            files.retain(|file| only.contains(&key(&file.path)));
        }
        if files.is_empty() {
            return Err(gone());
        }
        let mut files = wanted(&state, files, input.state)?;
        files.retain(|file| file.before != file.after);
        if files.is_empty() {
            return Err(ApiError::new(
                StatusCode::CONFLICT,
                "the files already have this content",
            ));
        }
        // Catalogs are written last. Going back, they go first, as an undo does it.
        if input.state == Side::Before {
            files.reverse();
        }
        let paths = files
            .iter()
            .map(|file| state.share.resolve(&file.path))
            .collect::<share::Result<Vec<_>>>()?;
        let back: Vec<_> = paths
            .iter()
            .zip(&files)
            .map(|(path, file)| (path.as_path(), file.after.as_deref()))
            .collect();
        state.share.put_back(&back)?;
        // A password that was only on the server went with its place, and no version has it.
        let store = state.share.store()?;
        let mut empty = Vec::new();
        for file in &files {
            let Some(after) = &file.after else { continue };
            let labels = emptied(&file.path, file.before.as_deref(), after, store.as_ref());
            for place in labels.map_err(share::Error::from)? {
                empty.push(json!({ "file": file.path, "place": place }));
            }
        }
        Ok(Json(json!({ "empty": empty })))
    })
    .await
}

#[cfg(test)]
mod tests {
    use super::*;

    fn open(dir: &tempfile::TempDir, keep: usize, days: u64) -> Versions {
        let share = dir.path().join("share");
        std::fs::create_dir_all(&share).unwrap();
        Versions::open(&dir.path().join("versions"), &share, keep, days).unwrap()
    }

    fn edit<'a>(path: &'a str, before: &'a str, after: &'a str) -> FileChange<'a> {
        let some = |text: &'a str| (!text.is_empty()).then_some(text.as_bytes());
        FileChange {
            path,
            before: some(before),
            after: some(after),
        }
    }

    #[test]
    fn keeps_a_number_of_versions_per_file_and_not_beyond_their_age() {
        let dir = tempfile::tempdir().unwrap();
        let versions = open(&dir, 3, 10);
        let day = 86400;
        versions
            .record("admin", "rules", 100 * day, &[edit("Control/A.ini", "", "0")])
            .unwrap();
        for i in 0..6 {
            let (before, after) = (format!("m{i}"), format!("m{}", i + 1));
            let files = [edit("Control/Machines.xml", if i == 0 { "" } else { &before }, &after)];
            versions.record("technician", "machine", 101 * day, &files).unwrap();
        }
        let all = versions.list("", i64::MAX, 50).unwrap();
        assert_eq!(all.len(), 4, "three machine versions and the rules: {all:?}");
        assert_eq!((all[3].role.as_str(), all[3].files[0].kind), ("admin", "added"));
        let blobs: i64 = versions
            .db()
            .query_row("SELECT COUNT(*) FROM blobs", [], |r| r.get(0))
            .unwrap();
        assert_eq!(blobs, 5, "m3 to m6 and the rules");
        versions
            .record("admin", "rules", 112 * day, &[edit("Control/A.ini", "0", "1")])
            .unwrap();
        assert_eq!(versions.list("", i64::MAX, 50).unwrap().len(), 1);
        versions
            .record("admin", "same", 112 * day, &[edit("Control/A.ini", "1", "1")])
            .unwrap();
        assert_eq!(versions.list("", i64::MAX, 50).unwrap().len(), 1, "nothing changed");
    }

    #[test]
    fn an_edit_outside_rdt_becomes_a_version_of_its_own() {
        let dir = tempfile::tempdir().unwrap();
        let versions = open(&dir, 10, 10);
        versions
            .record("admin", "one", 1000, &[edit("Control/A.ini", "a", "b")])
            .unwrap();
        versions
            .record("admin", "two", 1001, &[edit(r"control\a.INI", "x", "c")])
            .unwrap();
        let all = versions.list("Control/a.ini", i64::MAX, 50).unwrap();
        let roles: Vec<&str> = all.iter().map(|e| e.role.as_str()).collect();
        assert_eq!(roles, ["admin", "outside", "admin"]);
        let files = versions.files(all[1].id).unwrap();
        assert_eq!(
            (files[0].before.as_deref(), files[0].after.as_deref()),
            (Some(&b"b"[..]), Some(&b"x"[..]))
        );
        assert!(
            versions.list("Control/A", i64::MAX, 50).unwrap().is_empty(),
            "no prefix of a name"
        );
        assert_eq!(versions.list("Control", all[0].id, 50).unwrap().len(), 2);
    }

    #[test]
    fn a_folder_inside_the_share_is_refused() {
        let dir = tempfile::tempdir().unwrap();
        let error = Versions::open(&dir.path().join("Control").join("v"), dir.path(), 1, 1)
            .err()
            .unwrap();
        assert!(error.to_string().contains("must not be inside a share"));
        assert!(
            !dir.path().join("Control").exists(),
            "refused before anything was created"
        );
    }

    #[test]
    fn the_difference_shows_that_a_password_changed_and_never_which() {
        let stored = |before: &str, after: &str| Stored {
            path: "Control/CustomSettings.ini".into(),
            before: Some(before.as_bytes().to_vec()),
            after: Some(after.as_bytes().to_vec()),
        };
        let files = [stored(
            "[Default]\r\nAdminPassword=example-1\r\nOSInstall=YES\r\n",
            "[Default]\r\nAdminPassword=example-2\r\nOSInstall=NO\r\n",
        )];
        let json = serde_json::to_value(compare(&files)).unwrap();
        assert!(!json.to_string().contains("example-"), "{json}");
        let lines = json[0]["hunks"][0].as_array().unwrap();
        assert_eq!(lines.iter().filter(|l| l["hidden"] == true).count(), 2);
        assert!(lines
            .iter()
            .any(|l| l["kind"] == "added" && l["text"] == "OSInstall=NO"));
        let layout = compare(&[stored("a=1\n", "a=1\r\n")]);
        assert_eq!((layout[0].note, layout[0].hunks.len()), ("layout", 0));
    }
}
