//! Recorded hashes of installers. The SHA-256 of an installer file stands beside it as
//! `<file>.hash.json` ([`filehash`]). A PC compares it right before it runs the application
//! (`InstallerHash.ps1`), so a file that was changed or damaged since is not run.

use std::path::{Path as FsPath, PathBuf};

use axum::extract::{Path, State};
use axum::http::StatusCode;
use axum::Json;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

use crate::filehash::{self, Record};
use crate::jobs::Run;
use crate::model::ApplicationDto;
use crate::share::{guid_key, Share};
use crate::{blocking, ApiError, AppState};

pub(crate) const CHECK: &str = "installers";
/// Files that install or start something. Data beside them is not read: it can have many thousand files.
const INSTALLERS: [&str; 17] = [
    "exe",
    "msi",
    "msp",
    "msu",
    "mst",
    "cab",
    "msix",
    "msixbundle",
    "appx",
    "appxbundle",
    "ps1",
    "cmd",
    "bat",
    "vbs",
    "wsf",
    "js",
    "reg",
];
const RECORD: &str = ".hash.json";
/// A folder nobody should put below `Applications` must not stop the page.
const MAX_ENTRIES: usize = 50_000;
const MAX_DEPTH: usize = 8;

/// An installer file or the record of one that is gone.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct Installer {
    /// Relative to the folder of the application, with backslashes.
    pub path: String,
    pub size: u64,
    /// `recorded`, `outdated` (the file changed since), `none` or `missing`.
    pub state: &'static str,
    pub sha256: String,
    #[serde(skip)]
    pub file: PathBuf,
}

fn is_installer(name: &str) -> bool {
    let extension = name
        .rsplit_once('.')
        .map(|(_, extension)| extension.to_ascii_lowercase());
    extension.is_some_and(|extension| INSTALLERS.contains(&extension.as_str()))
}

/// The folder of an application, when it is in the share and there.
pub(crate) fn folder(share: &Share, app: &ApplicationDto) -> Option<PathBuf> {
    let own = [&app.source, &app.working_directory]
        .into_iter()
        .find(|path| !path.trim().is_empty())?;
    share.resolve(own).ok().filter(|path| path.is_dir())
}

fn walk(folder: &FsPath, prefix: &str, depth: usize, left: &mut usize, out: &mut Vec<(String, PathBuf)>) {
    let Ok(entries) = std::fs::read_dir(folder) else {
        return;
    };
    for entry in entries.flatten() {
        if *left == 0 {
            return;
        }
        *left -= 1;
        let name = entry.file_name().to_string_lossy().into_owned();
        let Ok(meta) = entry.metadata() else { continue };
        if name.starts_with('.') || rdt_share::mutation::is_link(&meta) {
            continue;
        }
        let path = format!("{prefix}{name}");
        if meta.is_dir() {
            if depth < MAX_DEPTH {
                walk(&entry.path(), &format!("{path}\\"), depth + 1, left, out);
            }
        } else {
            out.push((path, entry.path()));
        }
    }
}

/// The installer files of an application and the records without a file, by path.
pub(crate) fn installers(share: &Share, app: &ApplicationDto) -> Vec<Installer> {
    let Some(folder) = folder(share, app) else {
        return Vec::new();
    };
    let mut files = Vec::new();
    let mut left = MAX_ENTRIES;
    walk(&folder, "", 0, &mut left, &mut files);
    let mut out: Vec<Installer> = files
        .into_iter()
        .filter_map(|(path, file)| {
            if let Some(of) = path.strip_suffix(RECORD) {
                let of_file = file.with_file_name(of.rsplit('\\').next().unwrap_or(of));
                let gone = !of_file.exists();
                return gone.then(|| Installer {
                    path: of.into(),
                    size: 0,
                    state: "missing",
                    sha256: filehash::recorded(&of_file).map(|r| r.sha256).unwrap_or_default(),
                    file: of_file,
                });
            }
            let record = filehash::recorded(&file);
            // Somebody may have recorded another kind of file by hand: the PC checks it too.
            (is_installer(&path) || record.is_some()).then(|| Installer {
                size: std::fs::metadata(&file).map_or(0, |meta| meta.len()),
                state: filehash::state(&file),
                sha256: record.map(|r| r.sha256).unwrap_or_default(),
                path,
                file,
            })
        })
        .collect();
    out.sort_by_key(|installer| installer.path.to_lowercase());
    out
}

/// Whether the hash of an installer of this application is recorded.
pub(crate) fn any_recorded(share: &Share, guid: &str) -> crate::share::Result<bool> {
    let apps = share.applications()?;
    let app = apps.iter().find(|app| guid_key(&app.guid) == guid_key(guid));
    Ok(app.is_some_and(|app| installers(share, app).iter().any(|file| file.state != "none")))
}

// ----- the page ------------------------------------------------------------

/// How many installer files each application has, and how many of them are recorded.
pub(super) async fn list(State(state): State<AppState>) -> Result<Json<Vec<Value>>, ApiError> {
    let share = state.share.clone();
    blocking(move || {
        let count = |app: &ApplicationDto| {
            let files = installers(&share, app);
            let of = |state: &str| files.iter().filter(|file| file.state == state).count();
            json!({
                "guid": app.guid,
                "files": files.len(),
                "recorded": of("recorded"),
                "changed": of("outdated") + of("missing"),
            })
        };
        Ok(Json(share.applications()?.iter().map(count).collect()))
    })
    .await
}

pub(super) async fn files(State(state): State<AppState>, Path(guid): Path<String>) -> Result<Json<Value>, ApiError> {
    let share = state.share.clone();
    blocking(move || {
        let app = find(&share, &guid)
            .map_err(|e| ApiError::new(StatusCode::INTERNAL_SERVER_ERROR, e))?
            .ok_or_else(|| ApiError::new(StatusCode::NOT_FOUND, format!("application {guid} not found")))?;
        Ok(Json(json!({
            "folder": if app.source.is_empty() { &app.working_directory } else { &app.source },
            "files": installers(&share, &app),
        })))
    })
    .await
}

#[derive(Deserialize)]
pub(super) struct Change {
    guids: Vec<String>,
    /// `false` removes the records, so that nothing is checked any more.
    #[serde(default = "yes")]
    pin: bool,
}

fn yes() -> bool {
    true
}

pub(super) async fn change(State(state): State<AppState>, Json(input): Json<Change>) -> Result<Json<Value>, ApiError> {
    if input.pin {
        // Reading takes minutes for large installers: a job does it, with progress and cancel.
        return blocking(move || {
            let guids = super::known(&state, &input.guids)?;
            Ok(Json(super::start(&state, CHECK, guids)?))
        })
        .await;
    }
    let lock = state.writable().await?;
    blocking(move || {
        let _lock = lock;
        let mut removed = 0;
        for guid in super::known(&state, &input.guids)? {
            let app = find(&state.share, &guid)
                .ok()
                .flatten()
                .ok_or_else(|| ApiError::new(StatusCode::NOT_FOUND, format!("application {guid} not found")))?;
            for file in installers(&state.share, &app).iter().filter(|f| f.state != "none") {
                std::fs::remove_file(filehash::record_path(&file.file)).map_err(crate::share::Error::from)?;
                removed += 1;
            }
        }
        Ok(Json(json!({ "removed": removed })))
    })
    .await
}

fn find(share: &Share, guid: &str) -> Result<Option<ApplicationDto>, String> {
    let apps = share.applications().map_err(|e| e.to_string())?;
    Ok(apps.into_iter().find(|app| guid_key(&app.guid) == guid_key(guid)))
}

// ----- the job ---------------------------------------------------------------

/// Started for some applications it records their installers as they are now. Without a choice, by
/// schedule for example, it compares every recorded file with its record and changes nothing.
pub(crate) fn run(run: &Run) -> Result<String, String> {
    let share = &run.state.share;
    let apps = share.applications().map_err(|e| e.to_string())?;
    if run.items.is_empty() {
        return check(run, share, &apps);
    }
    let wanted: Vec<String> = run.items.iter().map(|guid| guid_key(guid)).collect();
    let chosen = apps.iter().filter(|app| wanted.contains(&guid_key(&app.guid)));
    let (mut recorded, mut failed) = (0, 0);
    for app in chosen {
        let files = installers(share, app);
        let mut own = 0;
        for file in &files {
            run.check()?;
            let name = format!("{}: {}", app.name, file.path);
            if file.state == "missing" {
                let _ = std::fs::remove_file(filehash::record_path(&file.file));
                run.log(&format!("{name}: the file is gone, record removed"));
                continue;
            }
            run.progress(&name, 0, 0);
            let lock = || {
                rdt_share::mutation::ShareLock::acquire_within(share.root(), rdt_share::mutation::BUSY_TIMEOUT)
                    .map_err(|e| e.to_string())
            };
            match filehash::ensure(&file.file, &|| run.cancelled(), lock) {
                Ok((record, read)) => {
                    let how = if read { "recorded" } else { "unchanged" };
                    run.log(&format!("{name}: {how} {}", record.sha256));
                    own += 1;
                }
                Err(error) => {
                    run.check()?;
                    failed += 1;
                    run.log(&format!("{name}: {error}"));
                    run.result(&app.name, false, &format!("{}: {error}", file.path));
                }
            }
        }
        if files.is_empty() {
            run.log(&format!("{}: no installer file on the share", app.name));
        }
        recorded += own;
    }
    let text = format!("{recorded} installer files recorded, {failed} failed");
    if failed > 0 {
        Err(text)
    } else {
        Ok(text)
    }
}

/// What is wrong with a recorded file, reading all of it.
fn problem(file: &FsPath, record: &Record, stop: &dyn Fn() -> bool) -> Option<String> {
    match filehash::compute(file, stop) {
        Ok(now) if now.sha256.eq_ignore_ascii_case(&record.sha256) => None,
        Ok(_) => Some("is not the file whose hash was recorded, or it is damaged".into()),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Some("is gone".into()),
        Err(error) => Some(error.to_string()),
    }
}

fn check(run: &Run, share: &Share, apps: &[ApplicationDto]) -> Result<String, String> {
    let (mut good, mut bad) = (0, 0);
    for app in apps {
        for file in installers(share, app) {
            run.check()?;
            let Some(record) = filehash::recorded(&file.file) else {
                continue;
            };
            let name = format!("{}: {}", app.name, file.path);
            run.progress(&name, 0, 0);
            match problem(&file.file, &record, &|| run.cancelled()) {
                None => good += 1,
                Some(text) => {
                    run.check()?;
                    bad += 1;
                    run.log(&format!("{name}: {text}"));
                    run.result(&app.name, false, &format!("{} {text}", file.path));
                }
            }
        }
    }
    match (good, bad) {
        (0, 0) => Ok("No installer is recorded yet: choose Record hashes on the page Applications".into()),
        (_, 0) => Ok(format!("{good} installer files are as recorded")),
        _ => Err(format!("{bad} of {} installer files are not as recorded", good + bad)),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn share_with(source: &str) -> (tempfile::TempDir, Share, ApplicationDto) {
        let dir = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(dir.path().join("Control")).unwrap();
        let folder = dir.path().join("Applications/Tool");
        std::fs::create_dir_all(folder.join("sub")).unwrap();
        std::fs::write(folder.join("setup.exe"), b"one").unwrap();
        std::fs::write(folder.join("sub/data.CAB"), b"two").unwrap();
        std::fs::write(folder.join("readme.txt"), b"text").unwrap();
        std::fs::write(
            dir.path().join("Control/Applications.xml"),
            format!("<applications><application guid=\"{{1}}\"><Name>Tool</Name><ShortName>Tool</ShortName><Source>{source}</Source></application></applications>"),
        )
        .unwrap();
        let share = Share::new(dir.path()).unwrap();
        let app = share.applications().unwrap().remove(0);
        (dir, share, app)
    }

    #[test]
    fn only_installers_are_listed_with_the_state_of_their_record() {
        let (dir, share, app) = share_with(".\\Applications\\Tool");
        let states = |share: &Share| {
            installers(share, &app)
                .into_iter()
                .map(|f| (f.path, f.state))
                .collect::<Vec<_>>()
        };
        assert_eq!(
            states(&share),
            [("setup.exe".into(), "none"), ("sub\\data.CAB".into(), "none")]
        );
        let setup = dir.path().join("Applications/Tool/setup.exe");
        filehash::ensure(&setup, &|| false, || Ok(())).unwrap();
        assert_eq!(states(&share)[0].1, "recorded");
        std::fs::write(&setup, b"other").unwrap();
        assert_eq!(states(&share)[0].1, "outdated");
        std::fs::remove_file(&setup).unwrap();
        assert_eq!(states(&share)[0], ("setup.exe".into(), "missing"));
    }

    #[test]
    fn a_folder_outside_the_share_is_never_read() {
        for source in ["..\\Other", "C:\\Windows", "\\\\server\\share", ""] {
            let (_dir, share, app) = share_with(source);
            assert!(installers(&share, &app).is_empty(), "{source}");
        }
    }

    #[test]
    fn damage_is_found_although_size_and_time_are_the_same() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("setup.exe");
        std::fs::write(&file, b"good").unwrap();
        let record = filehash::compute(&file, &|| false).unwrap();
        assert_eq!(problem(&file, &record, &|| false), None);
        std::fs::write(&file, b"evil").unwrap();
        assert!(problem(&file, &record, &|| false).unwrap().contains("not the file"));
        std::fs::remove_file(&file).unwrap();
        assert!(problem(&file, &record, &|| false).unwrap().contains("gone"));
    }
}
