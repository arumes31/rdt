//! The pages that look after the share: check, storage and cleanup, backup, import from MDT.
//!
//! A job runs on a thread of the server and goes on when the page is closed. Each kind of job runs
//! once at a time and keeps its last result until the server restarts. Admins only: findings name
//! scripts and paths of the server.

use std::collections::BTreeMap;
use std::io;
use std::path::{Path as FsPath, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use axum::extract::{Path, State};
use axum::http::StatusCode;
use axum::routing::{get, post};
use axum::{Json, Router};
use rdt_share::mutation::ShareLock;
use rdt_share::tools::{archive, backup, catalog::Catalog, doctor, mdt, mdt_copy, now, storage, walk, Progress, Watch};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

use crate::{blocking, config, jobs, share, ApiError, AppState};

/// A PC that has not reported for this long is not deploying any more.
const SILENT: u64 = 24 * 3600;
const KEEP_BACKUPS: usize = 10;

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub(crate) enum Kind {
    Doctor,
    Storage,
    Cleanup,
    Purge,
    Backup,
    MdtAnalysis,
    MdtImport,
}

struct Job {
    watch: Watch,
    started: u64,
    /// `None` while it runs.
    end: Mutex<Option<End>>,
}

struct End {
    at: u64,
    state: &'static str,
    result: Value,
    error: String,
}

/// The last job of each kind.
#[derive(Default)]
pub(crate) struct Jobs(Mutex<BTreeMap<Kind, Arc<Job>>>);

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct JobDto {
    /// `running`, `done`, `failed`, `cancelled`, or `none` before the first one.
    state: &'static str,
    progress: Progress,
    started: u64,
    finished: u64,
    error: String,
    result: Value,
}

impl Jobs {
    fn get(&self, kind: Kind) -> Option<Arc<Job>> {
        self.0
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .get(&kind)
            .cloned()
    }

    fn start(
        &self,
        kind: Kind,
        work: impl FnOnce(&Watch) -> io::Result<Value> + Send + 'static,
    ) -> Result<(), ApiError> {
        let mut jobs = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        if jobs.get(&kind).is_some_and(|job| job.is_running()) {
            return Err(ApiError::new(StatusCode::CONFLICT, "this job is running already"));
        }
        let job = Arc::new(Job {
            watch: Watch::default(),
            started: now(),
            end: Mutex::new(None),
        });
        jobs.insert(kind, job.clone());
        std::thread::spawn(move || {
            let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| work(&job.watch)));
            let (state, result, error) = match result {
                Ok(Ok(result)) => ("done", result, String::new()),
                Ok(Err(error)) if error.kind() == io::ErrorKind::Interrupted => {
                    ("cancelled", Value::Null, String::new())
                }
                Ok(Err(error)) => ("failed", Value::Null, error.to_string()),
                Err(_) => (
                    "failed",
                    Value::Null,
                    "the job stopped because of a fault in RDT; see the log of the server".into(),
                ),
            };
            *job.end.lock().unwrap_or_else(PoisonError::into_inner) = Some(End {
                at: now(),
                state,
                result,
                error,
            });
        });
        Ok(())
    }
}

impl Job {
    fn is_running(&self) -> bool {
        self.end.lock().unwrap_or_else(PoisonError::into_inner).is_none()
    }

    fn dto(&self) -> JobDto {
        let end = self.end.lock().unwrap_or_else(PoisonError::into_inner);
        JobDto {
            state: end.as_ref().map_or("running", |e| e.state),
            progress: self.watch.progress(),
            started: self.started,
            finished: end.as_ref().map_or(0, |e| e.at),
            error: end.as_ref().map_or(String::new(), |e| e.error.clone()),
            result: end.as_ref().map_or(Value::Null, |e| e.result.clone()),
        }
    }
}

pub(crate) fn routes() -> Router<AppState> {
    Router::new()
        .route("/jobs/{kind}", get(job).post(start).delete(cancel))
        .route("/backups", get(backups))
        .route("/archives", get(archives))
        .route("/archives/{id}/restore", post(restore_archive))
}

async fn job(State(state): State<AppState>, Path(kind): Path<Kind>) -> Json<Value> {
    // Without a job there is nothing wrong: nobody has started one.
    let job = state.tools.get(kind).map(|job| json!(job.dto()));
    Json(job.unwrap_or_else(|| json!({ "state": "none" })))
}

async fn cancel(State(state): State<AppState>, Path(kind): Path<Kind>) -> Result<StatusCode, ApiError> {
    match state.tools.get(kind).filter(|job| job.is_running()) {
        Some(job) => {
            job.watch.cancel();
            Ok(StatusCode::NO_CONTENT)
        }
        None => Err(ApiError::new(StatusCode::NOT_FOUND, "this job is not running")),
    }
}

#[derive(Debug, Default, Deserialize)]
#[serde(default, rename_all = "camelCase", deny_unknown_fields)]
pub(crate) struct Input {
    /// Check: the account whose rights count, and whether to leave the rights out.
    account: String,
    skip_rights: bool,
    /// Storage: compare files too.
    duplicates: bool,
    /// Cleanup: the chosen paths. Import: the chosen entries.
    items: Vec<String>,
    /// Purge: at least this many days in the archive.
    days: u64,
    /// Backup: applications, images and drivers too.
    content: bool,
    /// Import: folder of the MDT share on the server, or its address.
    source: String,
    address: String,
    replace: bool,
}

fn bad(message: &str) -> ApiError {
    ApiError::new(StatusCode::BAD_REQUEST, message)
}

fn value(result: &impl Serialize) -> io::Result<Value> {
    serde_json::to_value(result).map_err(io::Error::other)
}

/// Content that a running deployment reads must stay where it is.
fn nobody_deploys(state: &AppState) -> Result<(), ApiError> {
    let running = state
        .monitor
        .list()
        .iter()
        .filter(|d| d.status == "Running" && now().saturating_sub(d.last_seen) < SILENT)
        .count();
    if running == 0 {
        return Ok(());
    }
    Err(ApiError::new(
        StatusCode::CONFLICT,
        format!("{running} PC(s) are deploying. Wait until they are done, or dismiss them in Monitoring when they are not deploying any more"),
    ))
}

fn mdt_source(input: &Input) -> Result<PathBuf, ApiError> {
    let source = PathBuf::from(input.source.trim());
    if !source.is_absolute() {
        return Err(bad(
            r"enter the full path of the MDT share on the server, or its address such as \\old01\DeploymentShare$",
        ));
    }
    Ok(source)
}

async fn start(
    State(state): State<AppState>,
    Path(kind): Path<Kind>,
    Json(input): Json<Input>,
) -> Result<(StatusCode, Json<Value>), ApiError> {
    let root = state.share.root().to_path_buf();
    if matches!(kind, Kind::Cleanup | Kind::Purge | Kind::MdtImport) {
        state.check_writable()?;
    }
    match kind {
        Kind::Doctor => {
            let options = doctor::Options {
                account: input.account,
                skip_rights: input.skip_rights,
            };
            state
                .tools
                .start(kind, move |watch| value(&doctor::examine(&root, &options, watch)?))?;
        }
        Kind::Storage => state.tools.start(kind, move |watch| {
            watch.begin("Reading the folders", 0);
            let inventory = walk::walk(&root, watch, None)?;
            let report = storage::report(&root, &Catalog::load(&root)?, &inventory, input.duplicates, watch)?;
            // The same list with what must wait, and why.
            let plan = archive::sort_out(&root, &report, archive::IDLE_HOURS);
            Ok(json!({ "report": report, "plan": plan }))
        })?,
        Kind::Cleanup => {
            nobody_deploys(&state)?;
            if input.items.is_empty() {
                return Err(bad("select what to move to the archive"));
            }
            state.tools.start(kind, move |watch| {
                let lock = ShareLock::acquire_within(&root, rdt_share::mutation::BUSY_TIMEOUT)?;
                value(&archive::archive(
                    &root,
                    &lock,
                    archive::IDLE_HOURS,
                    Some(&input.items),
                    watch,
                )?)
            })?;
        }
        Kind::Purge => {
            if input.days == 0 {
                return Err(bad("choose an age of at least 1 day"));
            }
            state.tools.start(kind, move |watch| {
                let lock = ShareLock::acquire_within(&root, rdt_share::mutation::BUSY_TIMEOUT)?;
                value(&archive::purge(&root, &lock, input.days, watch)?)
            })?;
        }
        Kind::Backup => {
            let folder = backup_folder(&state);
            let options = backup::Options {
                content: input.content,
                keep: Some(backups_to_keep()),
                passwords: Some(state.share.password_folder().to_path_buf()),
            };
            state.tools.start(kind, move |watch| {
                watch.begin("Waiting for another backup", 0);
                let _turn = jobs::turn(BACKUP, || watch.check())?;
                open_backup_folder(&root, &folder)?;
                value(&backup::make(&root, &folder, &options, watch)?)
            })?;
        }
        Kind::MdtAnalysis => {
            let source = mdt_source(&input)?;
            state.tools.start(kind, move |watch| {
                value(&mdt::analyze(&source, &root, &input.address, watch)?)
            })?;
        }
        Kind::MdtImport => {
            let source = mdt_source(&input)?;
            if input.items.is_empty() {
                return Err(bad("select what to import"));
            }
            let selection = mdt_copy::Selection {
                kinds: Vec::new(),
                items: input.items,
                replace: input.replace,
                address: input.address,
                passwords: Some(state.share.password_folder().to_path_buf()),
            };
            let own = state.clone();
            state.tools.start(kind, move |watch| {
                value(&crate::undo::recording(&own, "job mdt-import", || {
                    mdt_copy::import_with(&source, &root, &selection, watch, crate::passwords::apply)
                })?)
            })?;
        }
    }
    Ok((StatusCode::ACCEPTED, Json(json!({ "state": "running" }))))
}

pub(crate) const BACKUP: &str = "backup";
pub(crate) const BACKUP_SETTINGS: &[crate::jobs::Setting] = &[crate::jobs::Setting {
    key: "content",
    label: "Applications, images and drivers too",
    default: "no",
    choices: &["no", "yes"],
}];

/// The backup of the page Jobs: the same folder and number of backups as the page Backups.
pub(crate) fn scheduled_backup(run: &crate::jobs::Run) -> Result<String, String> {
    let folder = backup_folder(&run.state);
    let root = run.state.share.root();
    open_backup_folder(root, &folder).map_err(|e| e.to_string())?;
    let options = backup::Options {
        content: run.state.jobs.setting(root, BACKUP, "content") == "yes",
        keep: Some(backups_to_keep()),
        passwords: Some(run.state.share.password_folder().to_path_buf()),
    };
    let (watch, ended) = (Watch::default(), AtomicBool::new(false));
    let made = std::thread::scope(|scope| {
        scope.spawn(|| {
            while !ended.load(Ordering::Acquire) {
                if run.cancelled() {
                    watch.cancel();
                }
                let progress = watch.progress();
                run.progress(&progress.step, progress.done, progress.total);
                std::thread::sleep(Duration::from_millis(200));
            }
        });
        let made = backup::make(root, &folder, &options, &watch);
        ended.store(true, Ordering::Release);
        made
    })
    .map_err(|e| e.to_string())?;
    run.log(&format!("{} ({} files, {} bytes)", made.path, made.files, made.bytes));
    for old in &made.removed {
        run.log(&format!("removed the old backup {old}"));
    }
    for problem in &made.problems {
        run.log(problem);
    }
    for left_out in &made.skipped {
        run.log(&format!("not in the backup: {left_out}"));
    }
    Ok(format!("{} files", made.files))
}

/// Only the server and administrators open the folder. Its place is checked before its permissions
/// change: a folder of the share would be closed for the PCs.
fn open_backup_folder(root: &FsPath, folder: &FsPath) -> io::Result<()> {
    backup::check_folder(root, folder)
        .and_then(|()| rdt_agent::util::private_dir(folder))
        .map_err(|error| {
            io::Error::new(
                error.kind(),
                format!(
                    "cannot use {} for backups: {error}. Set RDT_BACKUP_DIR to another folder the server can write",
                    folder.display()
                ),
            )
        })
}

/// `RDT_BACKUP_DIR`, else a folder of the server beside the state of the site agents. Never in the
/// share: PCs could read the passwords. Further shares of this server get a folder of their own.
fn backup_folder(state: &AppState) -> PathBuf {
    let base = config::path("RDT_BACKUP_DIR").unwrap_or_else(|| {
        let state = rdt_agent::master::default_state();
        state.parent().unwrap_or(&state).join("backups")
    });
    if state.link.is_empty() {
        base
    } else {
        base.join(&state.link)
    }
}

fn backups_to_keep() -> usize {
    config::var("RDT_BACKUP_KEEP")
        .and_then(|v| v.trim().parse().ok())
        .filter(|n| *n > 0)
        .unwrap_or(KEEP_BACKUPS)
}

async fn backups(State(state): State<AppState>) -> Result<Json<Value>, ApiError> {
    let folder = backup_folder(&state);
    let shown = share::display_path(&folder);
    let found = blocking(move || Ok(backup::list(&folder).map_err(share::Error::from)?)).await?;
    Ok(Json(
        json!({ "folder": shown, "keep": backups_to_keep(), "backups": found }),
    ))
}

async fn archives(State(state): State<AppState>) -> Result<Json<Vec<archive::Archive>>, ApiError> {
    let share = state.share.clone();
    Ok(Json(
        blocking(move || Ok(archive::list(share.root()).map_err(share::Error::from)?)).await?,
    ))
}

async fn restore_archive(
    State(state): State<AppState>,
    Path(id): Path<String>,
) -> Result<Json<archive::Outcome>, ApiError> {
    let lock = state.writable().await?;
    let share = state.share.clone();
    Ok(Json(
        blocking(move || {
            archive::restore(share.root(), &lock.1, &id, &Watch::default()).map_err(|error| {
                let status = match error.kind() {
                    io::ErrorKind::NotFound => StatusCode::NOT_FOUND,
                    _ => StatusCode::INTERNAL_SERVER_ERROR,
                };
                ApiError::new(status, error.to_string())
            })
        })
        .await?,
    ))
}

// ----- linting on the page of a task sequence ---------------------------

pub(crate) async fn lint(State(state): State<AppState>, Path(id): Path<String>) -> Result<Json<Value>, ApiError> {
    let share = state.share.clone();
    Ok(Json(blocking(move || Ok(json!(share.lint_sequence(&id)?))).await?))
}

#[derive(Deserialize)]
pub(crate) struct Ignore {
    ignore: Vec<String>,
}

pub(crate) async fn ignore_lint(
    State(state): State<AppState>,
    Path(id): Path<String>,
    Json(input): Json<Ignore>,
) -> Result<Json<Value>, ApiError> {
    let lock = state.writable().await?;
    let share = state.share.clone();
    Ok(Json(
        blocking(move || {
            let _lock = lock;
            Ok(json!(share.ignore_lint(&id, &input.ignore)?))
        })
        .await?,
    ))
}
