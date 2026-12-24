//! Files for an application, uploaded in the browser.
//!
//! The files arrive in pieces in a staging folder beside the applications, so they get the rights of
//! their later place, and neither sites, media nor other shares see them. Only a complete upload is
//! moved into the folder of the application. The staging folder says how far it came: an upload goes
//! on after a lost connection and after a restart of the server.

use std::collections::{HashMap, HashSet};
use std::fs;
use std::io::{self, Write};
use std::path::{Path as FsPath, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{Duration, SystemTime};

use axum::body::Body;
use axum::extract::{Path, Query, State};
use axum::http::StatusCode;
use axum::Json;
use rdt_agent::util::{clean_path, disk_space, now};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use uuid::Uuid;

use crate::share::{Error, Result, Share};
use crate::{blocking, config, installers, ApiError, AppState};

const FOLDER: &str = "Applications";
/// A name that share sync, media and the site agents leave out.
const PREFIX: &str = ".rdt-copy-upload-";
const MANIFEST: &str = "upload.json";
/// What the browser sends at once. One piece is held in memory while it is written.
pub(crate) const CHUNK: usize = 8 * 1024 * 1024;
const MAX_FILES: usize = 20_000;
const MAX_NAME: usize = 200;
const DEFAULT_LIMIT_GB: u64 = 30;
/// Space that an upload leaves for everything else.
const RESERVE: u64 = 512 * 1024 * 1024;
/// An upload nobody continued is removed after this time.
const ABANDONED: Duration = Duration::from_secs(7 * 86400);

/// One lock for each upload: pieces, publication and removal must not meet.
#[derive(Default)]
pub(crate) struct Uploads(Mutex<HashMap<Uuid, Arc<Mutex<()>>>>);

impl Uploads {
    fn lock(&self, id: Uuid) -> Arc<Mutex<()>> {
        let mut locks = self.0.lock().unwrap_or_else(|e| e.into_inner());
        locks.entry(id).or_default().clone()
    }

    fn forget(&self, id: Uuid) {
        self.0.lock().unwrap_or_else(|e| e.into_inner()).remove(&id);
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct UploadFile {
    /// Relative to the folder of the application.
    path: String,
    size: u64,
    /// When the file was last changed on the computer it comes from: another one starts anew.
    #[serde(default)]
    modified: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct Manifest {
    application: String,
    started: u64,
    files: Vec<UploadFile>,
}

struct Session {
    id: Uuid,
    dir: PathBuf,
    manifest: Manifest,
}

impl Session {
    fn part(&self, number: usize) -> PathBuf {
        self.dir.join(number.to_string())
    }

    fn received(&self, number: usize) -> io::Result<u64> {
        match fs::metadata(self.part(number)) {
            Ok(meta) => Ok(meta.len()),
            Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(0),
            Err(error) => Err(error),
        }
    }

    /// Bytes that are still to come.
    fn missing(&self) -> io::Result<u64> {
        let mut missing = 0;
        for (number, file) in self.manifest.files.iter().enumerate() {
            missing += file.size.saturating_sub(self.received(number)?);
        }
        Ok(missing)
    }

    fn describe(&self) -> io::Result<Value> {
        let received: io::Result<Vec<u64>> = (0..self.manifest.files.len()).map(|n| self.received(n)).collect();
        Ok(json!({
            "id": self.id.to_string(),
            "application": self.manifest.application,
            "started": self.manifest.started,
            "chunk": CHUNK,
            "files": self.manifest.files,
            "received": received?,
        }))
    }
}

fn limit() -> u64 {
    let set = config::var("RDT_UPLOAD_LIMIT_GB").and_then(|v| v.trim().parse::<u64>().ok());
    set.filter(|gb| *gb > 0)
        .unwrap_or(DEFAULT_LIMIT_GB)
        .saturating_mul(1024 * 1024 * 1024)
}

/// A relative path that Windows can store and that means the same everywhere.
fn checked_name(raw: &str) -> Result<String> {
    let bad = |why: &str| Error::Invalid(format!("'{raw}' cannot be uploaded: {why}"));
    let path = clean_path(raw).ok_or_else(|| bad("it is not a path inside a folder"))?;
    if path.chars().count() > MAX_NAME {
        return Err(bad(
            "its path is longer than 200 characters, which many installers cannot read",
        ));
    }
    for part in path.split('/') {
        if part.chars().any(|c| c.is_control() || "<>:\"|?*".contains(c)) {
            return Err(bad("its name has a character that Windows does not allow"));
        }
        let stem = part.split('.').next().unwrap_or(part).trim_end().to_ascii_uppercase();
        let port = |name: &str| {
            stem.strip_prefix(name)
                .is_some_and(|n| n.len() == 1 && n != "0" && n.as_bytes()[0].is_ascii_digit())
        };
        if matches!(stem.as_str(), "CON" | "PRN" | "AUX" | "NUL") || port("COM") || port("LPT") {
            return Err(bad("its name is reserved by Windows"));
        }
        if part.to_ascii_lowercase().starts_with(".rdt-") {
            return Err(bad("RDT uses such names itself"));
        }
    }
    Ok(path)
}

fn checked_files(files: &[UploadFile], limit: u64) -> Result<Vec<UploadFile>> {
    if files.is_empty() {
        return Err(Error::Invalid("select at least one file".into()));
    }
    if files.len() > MAX_FILES {
        return Err(Error::Invalid(format!(
            "at most {MAX_FILES} files can be uploaded at once"
        )));
    }
    let mut names = HashSet::new();
    let mut folders = HashSet::new();
    let mut total: u64 = 0;
    let mut out = Vec::with_capacity(files.len());
    for file in files {
        let path = checked_name(&file.path)?;
        let key = path.to_lowercase();
        total = total.saturating_add(file.size);
        for (at, _) in key.match_indices('/') {
            folders.insert(key[..at].to_string());
        }
        if !names.insert(key) {
            return Err(Error::Invalid(format!(
                "'{path}' is there twice; Windows ignores upper and lower case"
            )));
        }
        out.push(UploadFile { path, ..file.clone() });
    }
    if let Some(both) = names.intersection(&folders).next() {
        return Err(Error::Invalid(format!("'{both}' is a file and a folder")));
    }
    if total > limit {
        return Err(Error::Invalid(format!(
            "this is more than {} GB, the limit of this server (RDT_UPLOAD_LIMIT_GB)",
            limit / 1024 / 1024 / 1024
        )));
    }
    Ok(out)
}

impl Share {
    fn upload_dir(&self, id: Uuid) -> PathBuf {
        self.root().join(FOLDER).join(format!("{PREFIX}{id}"))
    }

    fn upload_session(&self, id: Uuid) -> Result<Session> {
        let dir = self.upload_dir(id);
        let gone = || Error::NotFound("this upload is over; start it again".into());
        let text = match fs::read(dir.join(MANIFEST)) {
            Err(error) if error.kind() == io::ErrorKind::NotFound => return Err(gone()),
            text => text?,
        };
        let manifest = serde_json::from_slice(&text).map_err(|_| gone())?;
        Ok(Session { id, dir, manifest })
    }

    fn upload_sessions(&self) -> Result<Vec<Session>> {
        let entries = match fs::read_dir(self.root().join(FOLDER)) {
            Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(Vec::new()),
            entries => entries?,
        };
        let mut sessions = Vec::new();
        for entry in entries {
            let name = entry?.file_name();
            let id = name
                .to_str()
                .and_then(|name| name.strip_prefix(PREFIX))
                .and_then(|id| Uuid::parse_str(id).ok());
            // One that cannot be read is being removed, or was never complete.
            sessions.extend(id.and_then(|id| self.upload_session(id).ok()));
        }
        Ok(sessions)
    }

    /// Folder of the application as `<Source>` names it, relative to the share.
    fn upload_target(&self, guid: &str) -> Result<String> {
        let key = crate::share::guid_key(guid);
        let app = self
            .applications()?
            .into_iter()
            .find(|app| crate::share::guid_key(&app.guid) == key)
            .ok_or_else(|| Error::NotFound(format!("application {guid} not found")))?;
        let source = match app.source.trim() {
            "" => format!("{FOLDER}/{}", app.short_name),
            source => source.to_string(),
        };
        let clean = clean_path(&source).filter(|path| {
            let path = path.to_lowercase();
            path.strip_prefix("applications/").is_some_and(|rest| !rest.is_empty())
        });
        clean.ok_or_else(|| {
            Error::Conflict(format!(
                "the source of this application is '{source}'; only a folder below {FOLDER} can get files here"
            ))
        })
    }

    fn start_upload(&self, input: &NewUpload, limit: u64) -> Result<Session> {
        self.upload_target(&input.application)?;
        let files = checked_files(&input.files, limit)?;
        let mut waiting: u64 = 0;
        for session in self.upload_sessions()? {
            // The same files again: go on where the last try ended.
            if session.manifest.files == files && session.manifest.application == input.application {
                return Ok(session);
            }
            waiting = waiting.saturating_add(session.missing()?);
        }
        let apps = self.resolve(FOLDER)?;
        fs::create_dir_all(&apps)?;
        let needed = files.iter().map(|file| file.size).sum::<u64>();
        let (free, _) = disk_space(&apps)?;
        if needed.saturating_add(waiting).saturating_add(RESERVE) > free {
            return Err(Error::Conflict(format!(
                "not enough space on the volume of the share: {} MB are free, and this upload needs {} MB{}",
                free / 1024 / 1024,
                needed / 1024 / 1024,
                if waiting > 0 {
                    ", besides uploads that are not finished"
                } else {
                    ""
                }
            )));
        }
        let id = Uuid::new_v4();
        let dir = self.upload_dir(id);
        fs::create_dir(&dir)?;
        let manifest = Manifest {
            application: input.application.clone(),
            started: now(),
            files,
        };
        let text = serde_json::to_vec(&manifest).map_err(io::Error::other)?;
        crate::share::write_atomic(&dir.join(MANIFEST), &text)?;
        Ok(Session { id, dir, manifest })
    }

    fn remove_abandoned_uploads(&self, uploads: &Uploads) {
        let Ok(apps) = self.resolve(FOLDER) else { return };
        let before = SystemTime::now() - ABANDONED;
        for entry in fs::read_dir(&apps).into_iter().flatten().flatten() {
            let name = entry.file_name();
            let id = name.to_str().and_then(|name| name.strip_prefix(PREFIX));
            let Some(id) = id.and_then(|id| Uuid::parse_str(id).ok()) else {
                continue;
            };
            let lock = uploads.lock(id);
            let _lock = lock.lock().unwrap_or_else(|e| e.into_inner());
            // Also one whose list is gone, because its removal was cut off.
            if !rdt_share::leftovers::sweep(&apps, |other| name == other, before).is_empty() {
                uploads.forget(id);
            }
        }
    }

    /// Move a complete upload into the folder of its application: all files, or none.
    /// Also returns whether one of its installers had a recorded hash.
    fn publish_upload(&self, session: &Session, replace: bool) -> Result<(PathBuf, bool)> {
        for (number, file) in session.manifest.files.iter().enumerate() {
            let received = session.received(number)?;
            if received != file.size {
                return Err(Error::Conflict(format!(
                    "'{}' is not complete: {received} of {} bytes arrived",
                    file.path, file.size
                )));
            }
        }
        let target = self.upload_target(&session.manifest.application)?;
        let mut moves = Vec::new();
        let mut existing = Vec::new();
        let mut names = Names::default();
        for (number, file) in session.manifest.files.iter().enumerate() {
            let path = self.resolve(&names.existing(self.root(), &format!("{target}/{}", file.path)))?;
            let there = match fs::symlink_metadata(&path) {
                Ok(meta) if meta.is_file() => true,
                Ok(_) => return Err(Error::Conflict(format!("'{}' is a folder on the share", file.path))),
                Err(error) if matches!(error.kind(), io::ErrorKind::NotFound | io::ErrorKind::NotADirectory) => false,
                Err(error) => return Err(error.into()),
            };
            if there {
                existing.push(file.path.as_str());
            }
            // A piece never came for an empty file.
            if file.size == 0 {
                fs::File::create(session.part(number))?;
            }
            moves.push(Move {
                staged: session.part(number),
                old: there.then(|| session.dir.join(format!("old-{number}"))),
                path,
            });
        }
        if !existing.is_empty() && !replace {
            let shown = existing.iter().take(5).copied().collect::<Vec<_>>().join(", ");
            let more = existing.len().saturating_sub(5);
            return Err(Error::Conflict(format!(
                "these files are already there: {shown}{}",
                if more > 0 {
                    format!(" and {more} more")
                } else {
                    String::new()
                }
            )));
        }
        let folder = self.resolve(&target)?;
        let recorded = crate::apps::pins::any_recorded(self, &session.manifest.application)?;
        // The hash of a replaced file goes first: PCs would refuse the new one as damaged.
        let mut records: Vec<(PathBuf, PathBuf)> = Vec::new();
        let put_back = |records: &[(PathBuf, PathBuf)]| {
            for (aside, record) in records {
                let _ = fs::rename(aside, record);
            }
        };
        for (number, step) in moves.iter().enumerate().filter(|(_, step)| step.old.is_some()) {
            let record = crate::filehash::record_path(&step.path);
            let aside = session.dir.join(format!("record-{number}"));
            if record.exists() {
                fs::rename(&record, &aside).inspect_err(|_| put_back(&records))?;
                records.push((aside, record));
            }
        }
        for (done, step) in moves.iter().enumerate() {
            if let Err(error) = step.run() {
                let back = moves[..done]
                    .iter()
                    .rev()
                    .map(Move::undo)
                    .filter_map(io::Result::err)
                    .count();
                put_back(&records);
                return Err(Error::Io(io::Error::new(
                    error.kind(),
                    format!(
                        "{}: {error}. {}",
                        step.path.display(),
                        if back == 0 {
                            "Nothing was changed. Is an installer in use right now?".to_string()
                        } else {
                            format!(
                                "{back} files could not be put back; they are in {}",
                                session.dir.display()
                            )
                        }
                    ),
                )));
            }
        }
        // What was replaced goes with the staging folder. The new files are in place: when a virus scanner
        // still reads an old one, the folder goes later. Without its list it is no upload any more.
        let _ = fs::remove_file(session.dir.join(MANIFEST));
        let _ = fs::remove_dir_all(&session.dir);
        Ok((folder, recorded))
    }
}

/// The names in the folders of the share, by their lower case. A server that tells upper from lower
/// case must not get a second `Setup.exe` that a PC cannot tell from the first.
#[derive(Default)]
struct Names(HashMap<PathBuf, HashMap<String, String>>);

impl Names {
    fn existing(&mut self, root: &FsPath, path: &str) -> String {
        let mut folder = root.to_path_buf();
        let mut out = Vec::new();
        for part in path.split('/') {
            let known = self.0.entry(folder.clone()).or_insert_with(|| {
                let entries = fs::read_dir(&folder).into_iter().flatten().flatten();
                let names = entries.filter_map(|entry| entry.file_name().into_string().ok());
                names.map(|name| (name.to_lowercase(), name)).collect()
            });
            let name = known
                .get(&part.to_lowercase())
                .cloned()
                .unwrap_or_else(|| part.to_string());
            folder.push(&name);
            out.push(name);
        }
        out.join("/")
    }
}

struct Move {
    staged: PathBuf,
    /// Where the file that is replaced waits until all are moved.
    old: Option<PathBuf>,
    path: PathBuf,
}

impl Move {
    fn run(&self) -> io::Result<()> {
        if let Some(parent) = self.path.parent() {
            fs::create_dir_all(parent)?;
        }
        if let Some(old) = &self.old {
            fs::rename(&self.path, old)?;
        }
        fs::rename(&self.staged, &self.path).inspect_err(|_| {
            if let Some(old) = &self.old {
                let _ = fs::rename(old, &self.path);
            }
        })
    }

    fn undo(&self) -> io::Result<()> {
        fs::rename(&self.path, &self.staged)?;
        match &self.old {
            Some(old) => fs::rename(old, &self.path),
            None => Ok(()),
        }
    }
}

// ----- API --------------------------------------------------------------------

fn upload_id(text: &str) -> Result<Uuid> {
    Uuid::parse_str(text).map_err(|_| Error::NotFound("this is not the ID of an upload".into()))
}

#[derive(Deserialize)]
pub(crate) struct NewUpload {
    application: String,
    files: Vec<UploadFile>,
}

pub(crate) async fn list(State(state): State<AppState>) -> std::result::Result<Json<Vec<Value>>, ApiError> {
    blocking(move || {
        let sessions = state.share.upload_sessions()?;
        let list = sessions.iter().map(|session| {
            let received: io::Result<u64> = (0..session.manifest.files.len()).map(|n| session.received(n)).sum();
            Ok(json!({
                "id": session.id.to_string(),
                "application": session.manifest.application,
                "started": session.manifest.started,
                "files": session.manifest.files.len(),
                "size": session.manifest.files.iter().map(|f| f.size).sum::<u64>(),
                "received": received?,
            }))
        });
        let list: io::Result<Vec<Value>> = list.collect();
        Ok(Json(list.map_err(Error::from)?))
    })
    .await
}

pub(crate) async fn start(
    State(state): State<AppState>,
    Json(input): Json<NewUpload>,
) -> std::result::Result<Json<Value>, ApiError> {
    // Under the write lock: two uploads must not both take the last free space.
    let lock = state.writable().await?;
    blocking(move || {
        let _lock = lock;
        state.share.remove_abandoned_uploads(&state.uploads);
        let session = state.share.start_upload(&input, limit())?;
        Ok(Json(session.describe().map_err(Error::from)?))
    })
    .await
}

pub(crate) async fn show(
    State(state): State<AppState>,
    Path(id): Path<String>,
) -> std::result::Result<Json<Value>, ApiError> {
    blocking(move || {
        let id = upload_id(&id)?;
        let session = state.share.upload_session(id)?;
        Ok(Json(session.describe().map_err(Error::from)?))
    })
    .await
}

#[derive(Deserialize)]
pub(crate) struct At {
    offset: u64,
}

/// One piece of a file. It is written only when it came completely, so a broken connection leaves
/// nothing half done.
pub(crate) async fn piece(
    State(state): State<AppState>,
    Path((id, number)): Path<(String, usize)>,
    Query(at): Query<At>,
    body: Body,
) -> std::result::Result<Json<Value>, ApiError> {
    state.check_writable()?;
    let data = axum::body::to_bytes(body, CHUNK).await.map_err(|_| {
        ApiError::new(
            StatusCode::BAD_REQUEST,
            "this piece is too large, or the connection broke",
        )
    })?;
    blocking(move || {
        let id = upload_id(&id)?;
        let lock = state.uploads.lock(id);
        let _lock = lock.lock().unwrap_or_else(|e| e.into_inner());
        let session = state.share.upload_session(id)?;
        let file = session
            .manifest
            .files
            .get(number)
            .ok_or_else(|| Error::NotFound("this file is not part of the upload".into()))?;
        let received = session.received(number).map_err(Error::from)?;
        if at.offset != received {
            // The answer to the last piece got lost, or two windows send the same upload.
            return Err(Error::Conflict(format!("{received} bytes of this file arrived; go on from there")).into());
        }
        if received + data.len() as u64 > file.size {
            return Err(Error::Invalid(format!("'{}' is larger than announced", file.path)).into());
        }
        append(&session.part(number), &data, received + data.len() as u64 == file.size).map_err(Error::from)?;
        Ok(Json(json!({ "received": received + data.len() as u64 })))
    })
    .await
}

fn append(path: &FsPath, data: &[u8], last: bool) -> io::Result<()> {
    let mut file = fs::OpenOptions::new().create(true).append(true).open(path)?;
    let before = file.metadata()?.len();
    if let Err(error) = file.write_all(data) {
        // A full disk: the next try must find the length that was confirmed.
        let _ = file.set_len(before);
        return Err(error);
    }
    if last {
        file.sync_all()?;
    }
    Ok(())
}

#[derive(Deserialize)]
pub(crate) struct Publish {
    #[serde(default)]
    replace: bool,
}

/// Record the hashes of the new files in the background, for an application that has some.
fn record_hashes(state: &AppState, application: &str) {
    let Some(kind) = crate::jobs::Kind::find(crate::apps::pins::CHECK) else {
        return;
    };
    if let Err(error) = crate::jobs::start(state, kind, vec![application.to_string()], false) {
        eprintln!(
            "WARN the installer hashes of an upload were not recorded: {}",
            error.message
        );
    }
}

pub(crate) async fn publish(
    State(state): State<AppState>,
    Path(id): Path<String>,
    Json(input): Json<Publish>,
) -> std::result::Result<Json<Value>, ApiError> {
    let lock = state.writable().await?;
    blocking(move || {
        let id = upload_id(&id)?;
        let _lock = lock;
        let own = state.uploads.lock(id);
        let _own = own.lock().unwrap_or_else(|e| e.into_inner());
        let session = state.share.upload_session(id)?;
        let (folder, recorded) = state.share.publish_upload(&session, input.replace)?;
        state.uploads.forget(id);
        // The files are in place: a folder that cannot be read again only costs the suggestion.
        let found = installers::scan(&folder).unwrap_or_default();
        if recorded {
            record_hashes(&state, &session.manifest.application);
        }
        Ok(Json(
            json!({ "files": session.manifest.files.len(), "installers": found }),
        ))
    })
    .await
}

pub(crate) async fn cancel(
    State(state): State<AppState>,
    Path(id): Path<String>,
) -> std::result::Result<StatusCode, ApiError> {
    state.check_writable()?;
    blocking(move || {
        let id = upload_id(&id)?;
        let own = state.uploads.lock(id);
        let _own = own.lock().unwrap_or_else(|e| e.into_inner());
        let session = state.share.upload_session(id)?;
        fs::remove_dir_all(&session.dir).map_err(Error::from)?;
        state.uploads.forget(id);
        Ok(StatusCode::NO_CONTENT)
    })
    .await
}

/// Installers in the folder of an application, with the command line that probably runs them silently.
pub(crate) async fn suggestions(
    State(state): State<AppState>,
    Path(guid): Path<String>,
) -> std::result::Result<Json<Value>, ApiError> {
    blocking(move || {
        let target = state.share.upload_target(&guid)?;
        let folder = state.share.resolve(&target)?;
        let found = match installers::scan(&folder) {
            Err(error) if error.kind() == io::ErrorKind::NotFound => Vec::new(),
            found => found.map_err(Error::from)?,
        };
        Ok(Json(
            json!({ "folder": format!(".\\{}", target.replace('/', "\\")), "installers": found }),
        ))
    })
    .await
}

#[cfg(test)]
mod tests {
    use super::*;

    fn file(path: &str, size: u64) -> UploadFile {
        UploadFile {
            path: path.into(),
            size,
            modified: 1,
        }
    }

    #[test]
    fn names_that_windows_or_rdt_cannot_have_are_refused() {
        assert_eq!(checked_name(r"Setup\Data 1\a.cab").unwrap(), "Setup/Data 1/a.cab");
        assert!(checked_name("COM0.txt").is_ok() && checked_name("console.exe").is_ok());
        for bad in [
            "",
            "/x",
            r"..\x",
            "a/../b",
            r"C:\x",
            "a:b",
            "nul",
            "Com1.txt",
            "x/aux.dat",
            "a?b",
            "a|b",
            "a\u{7}",
            "name.",
            "a ./b",
            ".rdt-copy-upload-x/y",
            "x/.RDT-atomic-1",
        ] {
            assert!(checked_name(bad).is_err(), "{bad:?}");
        }
        assert!(checked_name("a/".repeat(100).trim_end_matches('/')).is_ok());
        assert!(checked_name(&"a".repeat(201)).is_err());
    }

    #[test]
    fn a_list_with_doubles_or_beyond_the_limit_is_refused() {
        assert!(checked_files(&[file("a", 5), file("b/a", 5)], 10).is_ok());
        for bad in [
            vec![],
            vec![file("a", 1), file("A", 1)],
            vec![file("a", 1), file("a/b", 1)],
            vec![file("a", 11)],
        ] {
            assert!(checked_files(&bad, 10).is_err(), "{bad:?}");
        }
        assert!(checked_files(&[file("a", u64::MAX), file("b", u64::MAX)], 10).is_err());
    }

    #[test]
    fn a_move_that_fails_puts_everything_back() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        fs::create_dir_all(root.join("Applications/App")).unwrap();
        fs::create_dir_all(root.join("Control")).unwrap();
        fs::write(root.join("Applications/App/a.txt"), "old").unwrap();
        fs::write(
            root.join("Control/Applications.xml"),
            r#"<applications><application guid="{1}"><Name>App</Name><ShortName>App</ShortName><Source>.\Applications\App</Source></application></applications>"#,
        )
        .unwrap();
        let share = Share::new(root).unwrap();
        let input = NewUpload {
            application: "{1}".into(),
            files: vec![file("a.txt", 3), file("b.txt", 3)],
        };
        let session = share.start_upload(&input, 100).unwrap();
        fs::write(session.part(0), "new").unwrap();
        fs::write(session.part(1), "two").unwrap();
        let refused = share.publish_upload(&session, false).unwrap_err().to_string();
        assert!(refused.contains("already there: a.txt"), "{refused}");
        // The second file finds a folder in its way only when it is moved.
        let moves = [
            Move {
                staged: session.part(0),
                old: Some(session.dir.join("old-0")),
                path: root.join("Applications/App/a.txt"),
            },
            Move {
                staged: session.part(7),
                old: None,
                path: root.join("Applications/App/b.txt"),
            },
        ];
        moves[0].run().unwrap();
        assert_eq!(fs::read_to_string(root.join("Applications/App/a.txt")).unwrap(), "new");
        assert!(moves[1].run().is_err());
        moves[0].undo().unwrap();
        assert_eq!(fs::read_to_string(root.join("Applications/App/a.txt")).unwrap(), "old");
        // A file is where the second one needs a folder: the first one and its record are as before.
        let record = root.join("Applications/App/a.txt.hash.json");
        fs::write(&record, "old").unwrap();
        fs::write(root.join("Applications/App/sub"), "a file").unwrap();
        let input = NewUpload {
            application: "{1}".into(),
            files: vec![file("a.txt", 3), file("sub/c.txt", 3)],
        };
        let other = share.start_upload(&input, 100).unwrap();
        fs::write(other.part(0), "new").unwrap();
        fs::write(other.part(1), "two").unwrap();
        assert!(share.publish_upload(&other, true).is_err());
        assert_eq!(fs::read_to_string(root.join("Applications/App/a.txt")).unwrap(), "old");
        assert_eq!(fs::read_to_string(&record).unwrap(), "old");
        share.publish_upload(&session, true).unwrap();
        assert!(!record.exists());
        assert_eq!(fs::read_to_string(root.join("Applications/App/a.txt")).unwrap(), "new");
        assert_eq!(fs::read_to_string(root.join("Applications/App/b.txt")).unwrap(), "two");
        assert!(!session.dir.exists());
    }

    /// As a virus scanner does it with a file that was just replaced.
    #[cfg(windows)]
    #[test]
    fn a_file_that_is_open_does_not_turn_a_finished_upload_into_a_failure() {
        use std::os::windows::fs::OpenOptionsExt;
        let dir = tempfile::tempdir().unwrap();
        fs::create_dir_all(dir.path().join("Control")).unwrap();
        fs::write(
            dir.path().join("Control/Applications.xml"),
            r#"<applications><application guid="{1}"><Name>App</Name><ShortName>App</ShortName></application></applications>"#,
        )
        .unwrap();
        let share = Share::new(dir.path()).unwrap();
        let input = NewUpload {
            application: "{1}".into(),
            files: vec![file("a.txt", 3)],
        };
        let session = share.start_upload(&input, 100).unwrap();
        fs::write(session.part(0), "new").unwrap();
        fs::write(session.dir.join("busy"), "x").unwrap();
        let busy = fs::File::options()
            .read(true)
            .share_mode(1)
            .open(session.dir.join("busy"))
            .unwrap();
        share.publish_upload(&session, false).unwrap();
        assert!(session.dir.exists(), "the open file kept it");
        assert!(
            share.upload_sessions().unwrap().is_empty(),
            "but it is no upload any more"
        );
        drop(busy);
        assert_eq!(
            fs::read_to_string(dir.path().join("Applications/App/a.txt")).unwrap(),
            "new"
        );
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn an_upload_renews_the_hashes_of_an_application_that_has_some() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        fs::create_dir_all(root.join("Control")).unwrap();
        fs::write(
            root.join("Control/Applications.xml"),
            r#"<applications><application guid="{1}"><Name>App</Name><ShortName>App</ShortName><Source>.\Applications\App</Source><CommandLine>setup.exe /S</CommandLine></application></applications>"#,
        )
        .unwrap();
        let state = AppState::new(Share::new(root).unwrap(), None, false);
        crate::jobs::serve(&state);
        let file_path = root.join("Applications/App/setup.exe");
        let record = root.join("Applications/App/setup.exe.hash.json");
        let upload = |content: &'static str| {
            let input = NewUpload {
                application: "{1}".into(),
                files: vec![file("setup.exe", 5)],
            };
            let session = state.share.start_upload(&input, 100).unwrap();
            fs::write(session.part(0), content).unwrap();
            session
        };
        let publish = |session: Session| {
            publish(
                State(state.clone()),
                Path(session.id.to_string()),
                Json(Publish { replace: true }),
            )
        };
        assert!(publish(upload("first")).await.is_ok());
        let kind = crate::apps::pins::CHECK;
        assert!(
            state.jobs.runs(root, kind).is_empty() && !record.exists(),
            "nobody asked for hashes"
        );

        crate::filehash::ensure(&file_path, &|| false, || Ok(())).unwrap();
        // The record of the old file is gone together with it, also when the job has to wait or never runs.
        let (_, recorded) = state.share.publish_upload(&upload("other"), true).unwrap();
        assert!(recorded && !record.exists());
        crate::filehash::ensure(&file_path, &|| false, || Ok(())).unwrap();
        assert!(publish(upload("third")).await.is_ok());
        let wanted = rdt_agent::util::sha256(b"third");
        let started = std::time::Instant::now();
        while !fs::read_to_string(&record).is_ok_and(|text| text.contains(&wanted)) {
            assert!(started.elapsed().as_secs() < 30, "{:?}", fs::read_to_string(&record));
            tokio::time::sleep(std::time::Duration::from_millis(50)).await;
        }
    }
}
