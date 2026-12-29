//! The page "Driver packs": what the share has, downloads in the background and the coverage report.

use std::path::{Path as FsPath, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Mutex;

use axum::extract::State;
use axum::http::{header, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use axum::{Json, Router};
use rdt_share::drivers::report::{coverage, csv, Catalogs, Row, Sighting, Source};
use rdt_share::drivers::{self, Machine, Options, SyncOutcome, Vendor};
use serde::Deserialize;
use serde_json::{json, Value};

use crate::jobs::{self, Kind, Outcome, Run, Setting};
use crate::model::MachineDto;
use crate::share::Share;
use crate::{blocking, config, finish, ops, ApiError, AppState};

pub(crate) const SYNC: &str = "drivers";
pub(crate) const CATALOGS: &str = "driver-catalogs";
/// One download at a time, over all shares: the packs have gigabytes.
pub(crate) const LANE: &str = "drivers";
pub(crate) const SETTINGS: &[Setting] = &[
    Setting {
        key: "os",
        label: "Windows",
        default: "win11",
        choices: &["win11", "win10"],
    },
    Setting {
        key: "release",
        label: "Newest release you deploy",
        default: "24H2",
        choices: &["26H2", "25H2", "24H2", "23H2", "22H2", "21H2"],
    },
];
/// The vendors' catalogs as last read, for the report.
const KEPT: &str = ".rdt-state/driver-catalogs";
/// Models in one request.
const MAX_MODELS: usize = 200;

pub(crate) fn routes() -> Router<AppState> {
    Router::new()
        .route("/", get(list))
        .route("/update", post(update))
        .route("/remove", post(remove))
        .route("/report", get(report_json))
        .route("/report.csv", get(report_csv))
}

fn kept(share: &FsPath) -> Result<PathBuf, String> {
    rdt_share::mutation::ensure_plain(share, FsPath::new(KEPT)).map_err(|e| e.to_string())?;
    Ok(share.join(KEPT))
}

fn options(state: &AppState) -> Result<Options, String> {
    let share = state.share.root();
    let setting = |key| state.jobs.setting(share, SYNC, key);
    Ok(Options {
        os: setting("os"),
        release: setting("release"),
        unpack: config::var("RDT_DRIVER_UNPACK").unwrap_or_default().parse()?,
        catalogs: Vec::new(),
        keep_catalogs: Some(kept(share)?),
    })
}

// ----- the jobs ------------------------------------------------------------

fn work_folder() -> Result<tempfile::TempDir, String> {
    tempfile::Builder::new()
        .prefix("rdt-work-")
        .tempdir()
        .map_err(|e| format!("cannot make a work folder: {e}"))
}

/// `Lenovo 21CB` as the queue and the runs write it.
pub(crate) fn model(text: &str) -> Option<(Vendor, String)> {
    let (make, key) = text.trim().split_once(' ')?;
    let key = key.trim().to_ascii_uppercase();
    Some((Vendor::of_make(make)?, key)).filter(|(_, key)| drivers::valid_model_key(key))
}

/// Update the models the run was started for, or all.
pub(crate) fn sync(run: &Run) -> Result<String, String> {
    let share = run.state.share.root();
    let options = options(&run.state)?;
    let models: Vec<(Vendor, String)> = if run.items.is_empty() {
        drivers::sync_models(share).map_err(|e| e.to_string())?
    } else {
        run.items.iter().filter_map(|item| model(item)).collect()
    };
    if models.is_empty() {
        return Ok("No models: queue the models you deploy first".into());
    }
    run.log(&format!(
        "{} for {} {}",
        if models.len() == 1 {
            "1 model".into()
        } else {
            format!("{} models", models.len())
        },
        options.os,
        options.release
    ));
    let work = work_folder()?;
    let finished = AtomicUsize::new(0);
    let current = Mutex::new(String::new());
    let text = || current.lock().unwrap_or_else(|e| e.into_inner()).clone();
    let say = |line: &str| {
        run.log(line);
        // The address belongs into the log. On the page it would hide the rest.
        let short = line.split(" https://").next().unwrap_or(line);
        let place = (finished.load(Ordering::Relaxed) + 1).min(models.len());
        let shown = format!("{short} ({place} of {})", models.len());
        run.progress(&shown, 0, 0);
        *current.lock().unwrap_or_else(|e| e.into_inner()) = shown;
    };
    let progress = |done: u64, total: Option<u64>| run.progress(&text(), done, total.unwrap_or(0));
    let cancelled = || run.cancelled();
    let host = Machine::new(&cancelled, &progress, &say);
    let (mut added, mut updated, mut current_ones, mut failed) = (0, 0, 0, 0);
    drivers::update(
        share,
        work.path(),
        &models,
        &options,
        &host,
        &mut |vendor, key, outcome| {
            finished.fetch_add(1, Ordering::Relaxed);
            let line = outcome.line(vendor, key);
            run.log(&line);
            // A model that a cancel left out has not failed.
            if run.cancelled() && matches!(outcome, SyncOutcome::Failed(_)) {
                return;
            }
            let ok = match &outcome {
                SyncOutcome::Added(_) => {
                    added += 1;
                    true
                }
                SyncOutcome::Updated(_) => {
                    updated += 1;
                    true
                }
                SyncOutcome::Unchanged => {
                    current_ones += 1;
                    true
                }
                SyncOutcome::Failed(_) => {
                    failed += 1;
                    false
                }
            };
            let name = format!("{} {key}", vendor.make());
            let text = line.strip_prefix(&format!("{name}: ")).unwrap_or(&line);
            run.result(&name, ok, text);
        },
    );
    run.check()?;
    let summary = format!("{added} added, {updated} updated, {current_ones} current, {failed} failed");
    if failed > 0 {
        Err(summary)
    } else {
        Ok(summary)
    }
}

/// Read the catalogs only.
pub(crate) fn catalogs(run: &Run) -> Result<String, String> {
    let options = options(&run.state)?;
    let work = work_folder()?;
    let say = |line: &str| run.log(line);
    let cancelled = || run.cancelled();
    let progress = |done: u64, total: Option<u64>| run.progress("Reading the catalogs", done, total.unwrap_or(0));
    let host = Machine::new(&cancelled, &progress, &say);
    let mut failed = Vec::new();
    for (vendor, result) in drivers::refresh_catalogs(&Vendor::ALL, work.path(), &options, &host) {
        match result {
            Ok(()) => run.log(&format!("{}: read", vendor.make())),
            Err(error) => {
                run.log(&format!("{}: {error}", vendor.make()));
                failed.push(format!("{}: {error}", vendor.make()));
            }
        }
    }
    run.check()?;
    if failed.is_empty() {
        Ok("Lenovo, Dell and HP read".into())
    } else {
        Err(failed.join("; "))
    }
}

// ----- the page --------------------------------------------------------------

async fn list(State(state): State<AppState>) -> Result<Json<Value>, ApiError> {
    blocking(move || {
        let share = state.share.root();
        let runs = state.jobs.runs(share, SYNC);
        let packs = ops::scan_driver_packs(share);
        let used = crate::driver_use::DriverUse::read(share);
        let queue = ops::read_model_queue(share, &packs)?;
        // The last word on a model, unless its pack was replaced since.
        let trouble = |name: &str, modified: u64| {
            let (run, item) = runs.iter().find_map(|(run, _)| {
                let item = run.results.iter().find(|item| item.name.eq_ignore_ascii_case(name))?;
                Some((run, item))
            })?;
            (!item.ok && run.finished > modified).then(|| json!({ "text": item.text, "time": run.finished }))
        };
        let shown: Vec<Value> = packs
            .iter()
            .map(|pack| {
                let folder = pack
                    .make
                    .split('\\')
                    .fold(share.join("DriverPacks"), |path, part| path.join(part));
                let name = format!("{} {}", pack.make, pack.key);
                json!({
                    "make": pack.make,
                    "key": pack.key,
                    "complete": pack.complete,
                    "modified": pack.modified,
                    "lastUsed": used.pack(&pack.make, &pack.key),
                    "managed": model(&name).is_some(),
                    "record": drivers::record(&folder.join(&pack.key)),
                    "error": trouble(&name, pack.modified),
                })
            })
            .collect();
        let queue: Vec<Value> = queue
            .iter()
            .map(|entry| {
                let name = format!("{} {}", entry.make, entry.key);
                json!({
                    "make": entry.make,
                    "key": entry.key,
                    "hasPack": entry.has_pack,
                    "managed": model(&name).is_some(),
                    "error": trouble(&name, 0),
                })
            })
            .collect();
        let active: Vec<Value> = runs
            .iter()
            .rev()
            .filter(|(run, _)| run.outcome == Outcome::Running)
            .map(jobs::run_json)
            .collect();
        let last = runs.iter().find(|(run, _)| run.outcome != Outcome::Running);
        Ok(Json(json!({
            "packs": shown,
            "queue": queue,
            "active": active,
            "last": last.map(jobs::run_json),
            "os": state.jobs.setting(share, SYNC, "os"),
            "release": state.jobs.setting(share, SYNC, "release"),
        })))
    })
    .await
}

#[derive(Deserialize)]
struct Models {
    /// `Lenovo 21CB`. Empty for every pack and the whole queue.
    models: Vec<String>,
}

async fn update(State(state): State<AppState>, Json(input): Json<Models>) -> Result<Json<Value>, ApiError> {
    let bad = |text: String| ApiError::new(StatusCode::BAD_REQUEST, text);
    if input.models.len() > MAX_MODELS {
        return Err(bad(format!("at most {MAX_MODELS} models at once")));
    }
    let mut items: Vec<String> = Vec::new();
    for text in &input.models {
        let (vendor, key) = model(text).ok_or_else(|| {
            bad(format!(
                "'{text}' is no model RDT can download: use Lenovo, Dell or HP and the four letters or digits of its key"
            ))
        })?;
        let item = format!("{} {key}", vendor.make());
        if !items.contains(&item) {
            items.push(item);
        }
    }
    items.sort();
    let kind = Kind::find(SYNC).expect("a registered job");
    blocking(move || Ok(Json(json!({ "run": jobs::start(&state, kind, items, false)? })))).await
}

/// Remove a downloaded pack and take the model out of the queue, or the next sync brings it back.
async fn remove(
    State(state): State<AppState>,
    Json(input): Json<ops::ModelQueueInput>,
) -> Result<Json<Value>, ApiError> {
    let name = format!("{} {}", input.make, input.key);
    let vendor = model(&name);
    let (make, key) = (input.make.clone(), input.key.clone());
    let queued = vendor.is_some();
    let lock = state.writable().await?;
    let own = state.clone();
    blocking(move || {
        let lock = lock;
        let share = own.share.root();
        let busy = own.jobs.runs(share, SYNC).iter().any(|(run, _)| {
            run.outcome == Outcome::Running
                && (run.items.is_empty() || run.items.iter().any(|item| item.eq_ignore_ascii_case(&name)))
        });
        if busy {
            return Err(ApiError::new(
                StatusCode::CONFLICT,
                "this pack is being updated: wait for it or cancel the run first",
            ));
        }
        let removed = match vendor {
            Some((vendor, key)) => drivers::remove(share, vendor, &key),
            // Only a folder that the page lists: the names come from outside.
            None => ops::scan_driver_packs(share)
                .iter()
                .find(|pack| pack.make == make && pack.key == key)
                .ok_or_else(|| std::io::Error::new(std::io::ErrorKind::NotFound, format!("there is no pack {name}")))
                .and_then(|pack| {
                    let base = pack
                        .make
                        .split('\\')
                        .fold(share.join("DriverPacks"), |path, part| path.join(part));
                    drivers::remove_folder(share, &base.join(&pack.key))
                }),
        };
        // Gone for everybody. Deleting its files takes a while and keeps nobody from working.
        let removed = removed.and_then(|aside| {
            drop(lock);
            drivers::clear_away(share, &aside)
        });
        removed.map_err(|error| {
            let status = match error.kind() {
                std::io::ErrorKind::NotFound => StatusCode::NOT_FOUND,
                std::io::ErrorKind::ResourceBusy => StatusCode::CONFLICT,
                _ => StatusCode::INTERNAL_SERVER_ERROR,
            };
            ApiError::new(status, error.to_string())
        })
    })
    .await?;
    if !queued {
        return Ok(Json(json!({ "changed": false })));
    }
    ops::update_models(state, input, false).await
}

// ----- coverage --------------------------------------------------------------

/// The PCs of the machine records and of the kept deployments.
fn sightings(share: &Share) -> Result<Vec<Sighting>, String> {
    let mut found: Vec<Sighting> = share
        .machines()
        .map_err(|e| e.to_string())?
        .iter()
        .map(from_record)
        .collect();
    found.extend(finish::summaries(share.root()).into_iter().map(|(received, summary)| {
        let text = |value: Option<&Value>| value.and_then(Value::as_str).unwrap_or("").to_string();
        let model = |name: &str| text(summary.get("DriverModel").and_then(|model| model.get(name)));
        Sighting {
            source: Source::History,
            pc: text(summary.get("ComputerName")),
            make: model("Make"),
            model: model("Model"),
            pack: model("Pack"),
            time: received,
        }
    }));
    Ok(found)
}

fn from_record(machine: &MachineDto) -> Sighting {
    let variable = |name: &str| {
        let found = machine
            .variables
            .iter()
            .find(|variable| variable.name.eq_ignore_ascii_case(name));
        found.map_or("", |variable| variable.value.trim()).to_string()
    };
    let make = variable("Make");
    let number = |vendor: &str, key: String| {
        let fits = make.to_ascii_lowercase().starts_with(vendor) && drivers::valid_model_key(&key);
        fits.then_some(key)
    };
    let pack = match variable("DriverPack").split_once('\\') {
        Some((make, key)) => format!("{make} {key}"),
        None => match (number("dell", variable("SystemSKU")), number("hp", variable("Product"))) {
            (Some(key), _) => format!("Dell {key}"),
            (_, Some(key)) => format!("HP {key}"),
            _ => String::new(),
        },
    };
    let name = variable("OSDComputerName");
    Sighting {
        source: Source::Record,
        pc: if name.is_empty() { machine.guid.clone() } else { name },
        make,
        model: variable("Model"),
        pack,
        time: 0,
    }
}

/// The report of `rdt drivers report` with the catalogs in the folder `kept`.
pub fn report(share: &FsPath, kept: &FsPath, options: &Options) -> Result<Vec<Row>, String> {
    let share = Share::new(share).map_err(|e| e.to_string())?;
    let seen = sightings(&share)?;
    coverage(share.root(), &seen, &Catalogs::kept(kept), options).map_err(|e| e.to_string())
}

fn rows(state: &AppState) -> Result<Vec<Row>, String> {
    let share = state.share.root();
    let mut seen = sightings(&state.share)?;
    // Also what runs now or has not sent a summary.
    seen.extend(state.monitor.list().into_iter().map(|d| Sighting {
        source: Source::History,
        pc: d.computer_name,
        make: String::new(),
        model: d.model,
        pack: String::new(),
        time: d.last_seen,
    }));
    coverage(share, &seen, &Catalogs::kept(&kept(share)?), &options(state)?).map_err(|e| e.to_string())
}

fn failed(error: String) -> ApiError {
    ApiError::new(StatusCode::INTERNAL_SERVER_ERROR, error)
}

async fn report_json(State(state): State<AppState>) -> Result<Json<Value>, ApiError> {
    blocking(move || {
        let share = state.share.root();
        let folder = kept(share).map_err(failed)?;
        let read = |vendor: Vendor| {
            let time = std::fs::metadata(folder.join(format!("{}.xml", vendor.make())))
                .and_then(|meta| meta.modified())
                .ok()
                .and_then(|time| time.duration_since(std::time::UNIX_EPOCH).ok());
            json!({ "make": vendor.make(), "read": time.map(|time| time.as_secs()) })
        };
        let active = [SYNC, CATALOGS]
            .iter()
            .flat_map(|kind| state.jobs.runs(share, kind))
            .any(|(run, _)| run.outcome == Outcome::Running);
        Ok(Json(json!({
            "rows": rows(&state).map_err(failed)?,
            "catalogs": Vendor::ALL.map(read),
            "active": active,
        })))
    })
    .await
}

async fn report_csv(State(state): State<AppState>) -> Result<Response, ApiError> {
    let text = blocking(move || rows(&state).map(|rows| csv(&rows)).map_err(failed)).await?;
    Ok((
        [
            (header::CONTENT_TYPE, "text/csv; charset=utf-8"),
            (
                header::CONTENT_DISPOSITION,
                "attachment; filename=\"rdt-driver-coverage.csv\"",
            ),
            (header::CACHE_CONTROL, "no-store"),
        ],
        text,
    )
        .into_response())
}
