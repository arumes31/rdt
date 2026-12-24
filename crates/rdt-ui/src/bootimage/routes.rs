//! The API of the page "Boot images". Admins only: a build needs administrator rights, and its log names paths.

use std::path::Path;

use axum::extract::State;
use axum::http::StatusCode;
use axum::routing::{get, post, put};
use axum::{Json, Router};
use rdt_share::boot_publish;
use rdt_share::pxe_loader::{has_2023, Choice};
use rdt_share::pxe_tuning::{recent, Rules};
use serde::Deserialize;
use serde_json::{json, Value};

use super::{driver_folders, facts, plan, settings, Files, Settings, JOB, NEW_BASE, SETTINGS};
use crate::jobs::{self, Kind, Outcome};
use crate::{blocking, ApiError, AppState};

const TRANSFERS: usize = 100;
/// Exceptions for more PCs than a site has.
const MAX_TEXT: usize = 256 * 1024;

pub(crate) fn routes() -> Router<AppState> {
    Router::new()
        .route("/", get(show).put(save))
        .route("/build", post(build))
        .route("/restore", post(restore))
        .route("/loader", put(loader))
        .route("/tuning", put(tuning))
}

fn bad(text: impl Into<String>) -> ApiError {
    ApiError::new(StatusCode::BAD_REQUEST, text)
}

fn failed(error: std::io::Error) -> ApiError {
    let status = match error.kind() {
        std::io::ErrorKind::NotFound => StatusCode::NOT_FOUND,
        std::io::ErrorKind::ResourceBusy | std::io::ErrorKind::InvalidInput => StatusCode::CONFLICT,
        _ => StatusCode::INTERNAL_SERVER_ERROR,
    };
    ApiError::new(status, error.to_string())
}

fn age(file: &Path) -> Option<Value> {
    let meta = std::fs::metadata(file).ok()?;
    let time = meta.modified().ok()?.duration_since(std::time::UNIX_EPOCH).ok()?;
    Some(json!({ "path": file.display().to_string(), "bytes": meta.len(), "time": time.as_secs() }))
}

async fn show(State(state): State<AppState>) -> Result<Json<Value>, ApiError> {
    blocking(move || {
        let share = state.share.root();
        let (settings, files) = (settings(share), Files::of(&state));
        let facts = facts(&state, &settings, &files);
        let (steps, missing) = match plan::steps(&facts, &settings, false) {
            Ok(steps) => (steps.iter().map(|step| step.text()).collect(), Vec::new()),
            Err(missing) => (Vec::new(), missing),
        };
        let runs = state.jobs.runs(share, JOB);
        let (active, ended): (Vec<_>, Vec<_>) = runs.iter().partition(|(run, _)| run.outcome == Outcome::Running);
        // An image that rdt pxe serve staged has no record. Its size is still worth knowing.
        let published = files.publish.clone().map(|root| {
            let choice = Choice::load(&root);
            let rules = Rules::load(&root);
            let problems: Vec<String> = [choice.as_ref().err(), rules.as_ref().err()]
                .into_iter()
                .flatten()
                .map(ToString::to_string)
                .collect();
            let (choice, rules) = (choice.unwrap_or_default(), rules.unwrap_or_default());
            json!({
                "folder": root.display().to_string(),
                "image": age(&boot_publish::image(&root)),
                "current": boot_publish::current(&root),
                "previous": boot_publish::previous(&root),
                "has2023": has_2023(&root),
                "defaultCa": choice.default.year(),
                "macs": choice.macs.iter().map(|(mac, ca)| json!([mac, ca.year()])).collect::<Vec<_>>(),
                "tuning": rules.text(),
                "problems": problems,
                "transfers": recent(&root, TRANSFERS),
            })
        });
        Ok(Json(json!({
            "settings": settings,
            "scratchChoices": plan::SCRATCH,
            "driverFolders": driver_folders(share),
            "steps": steps,
            "missing": missing,
            "folder": files.folder.display().to_string(),
            "base": age(&files.base()),
            "image": age(&files.image()),
            "iso": age(&files.iso()),
            "published": published,
            "publishVariable": files.variable,
            "active": active.into_iter().map(jobs::run_json).collect::<Vec<_>>(),
            "last": ended.first().map(|run| jobs::run_json(run)),
        })))
    })
    .await
}

async fn save(State(state): State<AppState>, Json(input): Json<Settings>) -> Result<StatusCode, ApiError> {
    if !matches!(input.media_ca.as_str(), "2011" | "2023") {
        return Err(bad("the CA is 2011 or 2023"));
    }
    if !plan::SCRATCH.contains(&input.scratch) {
        return Err(bad("choose one of the offered scratch sizes"));
    }
    let lock = state.writable().await?;
    blocking(move || {
        let _lock = lock;
        let share = state.share.root();
        // Paths come from this server's own list only.
        let known = driver_folders(share);
        if let Some(folder) = input.drivers.iter().find(|folder| !known.contains(folder)) {
            return Err(bad(format!("'{folder}' is no driver folder of this share")));
        }
        rdt_share::mutation::ensure_plain(share, Path::new(SETTINGS)).map_err(failed)?;
        let path = share.join(SETTINGS);
        std::fs::create_dir_all(path.parent().expect("a file has a folder")).map_err(failed)?;
        let text = serde_json::to_vec_pretty(&input).map_err(|e| failed(e.into()))?;
        rdt_share::mutation::write_atomic(&path, &text).map_err(failed)?;
        Ok(StatusCode::NO_CONTENT)
    })
    .await
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct BuildInput {
    #[serde(default)]
    new_base: bool,
}

async fn build(State(state): State<AppState>, Json(input): Json<BuildInput>) -> Result<Json<Value>, ApiError> {
    let kind = Kind::find(JOB).expect("a registered job");
    blocking(move || {
        let items = if input.new_base {
            vec![NEW_BASE.to_string()]
        } else {
            Vec::new()
        };
        let share = state.share.root();
        let settings = settings(share);
        let facts = facts(&state, &settings, &Files::of(&state));
        plan::steps(&facts, &settings, input.new_base)
            .map_err(|missing| ApiError::new(StatusCode::CONFLICT, missing.join(" ")))?;
        Ok(Json(json!({ "run": jobs::start(&state, kind, items, false)? })))
    })
    .await
}

fn root(state: &AppState) -> Result<std::path::PathBuf, ApiError> {
    state.check_writable()?;
    Files::of(state)
        .publish
        .filter(|root| root.is_dir())
        .ok_or_else(|| ApiError::new(StatusCode::CONFLICT, "nothing is published yet"))
}

async fn restore(State(state): State<AppState>) -> Result<Json<Value>, ApiError> {
    let root = root(&state)?;
    blocking(move || Ok(Json(json!(boot_publish::restore(&root).map_err(failed)?)))).await
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct LoaderInput {
    default_ca: String,
    /// Lines with `<MAC address>=<2011|2023>`.
    exceptions: String,
}

async fn loader(State(state): State<AppState>, Json(input): Json<LoaderInput>) -> Result<StatusCode, ApiError> {
    let root = root(&state)?;
    if input.exceptions.len() > MAX_TEXT {
        return Err(bad("too many exceptions"));
    }
    let mut choice = Choice::parse(&input.exceptions).map_err(bad)?;
    choice.default = input.default_ca.parse().map_err(bad)?;
    blocking(move || {
        let wants_new = choice.default.year() == "2023" || choice.macs.values().any(|ca| ca.year() == "2023");
        if wants_new && !has_2023(&root) {
            return Err(ApiError::new(
                StatusCode::CONFLICT,
                "the published boot files have no boot manager signed by Windows UEFI CA 2023. Build and publish them with a newer ADK first",
            ));
        }
        choice.save(&root).map_err(failed)?;
        Ok(StatusCode::NO_CONTENT)
    })
    .await
}

#[derive(Deserialize)]
struct TuningInput {
    /// The content of `tftp.conf`.
    text: String,
}

async fn tuning(State(state): State<AppState>, Json(input): Json<TuningInput>) -> Result<StatusCode, ApiError> {
    let root = root(&state)?;
    if input.text.len() > MAX_TEXT {
        return Err(bad("too many rules"));
    }
    let rules = Rules::parse(&input.text).map_err(bad)?;
    blocking(move || {
        rules.save(&root).map_err(failed)?;
        Ok(StatusCode::NO_CONTENT)
    })
    .await
}
