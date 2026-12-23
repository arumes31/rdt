//! The page "Jobs". Admins only: logs name files and models, and a job can load the server for hours.

use std::collections::BTreeMap;

use axum::extract::{Path, State};
use axum::http::StatusCode;
use axum::routing::{get, post, put};
use axum::{Json, Router};
use serde::Deserialize;
use serde_json::{json, Value};

use super::schedule::{clock, Here, Schedule};
use super::{kinds, now, read_log, start, Kind, Outcome};
use crate::{blocking, ApiError, AppState};

pub(crate) fn routes() -> Router<AppState> {
    Router::new()
        .route("/", get(list))
        .route("/{id}", put(change))
        .route("/{id}/run", post(run))
        .route("/{id}/runs", get(runs))
        .route("/{id}/runs/{run}", get(log))
        .route("/{id}/runs/{run}/cancel", post(cancel))
}

fn kind(id: &str) -> Result<&'static Kind, ApiError> {
    Kind::find(id).ok_or_else(|| ApiError::new(StatusCode::NOT_FOUND, "there is no such job"))
}

/// A run as the pages show it: `progress` only while it runs or waits.
pub(crate) fn run_json((record, progress): &(super::Record, Option<super::Progress>)) -> Value {
    let mut value = json!(record);
    value["progress"] = json!(progress);
    value
}

fn describe(state: &AppState, kind: &'static Kind) -> Value {
    let share = state.share.root();
    let runs = state.jobs.runs(share, kind.id);
    let (schedule, next, waiting) = {
        let inner = state.jobs.inner(share);
        let plan = inner.saved.plans.get(kind.id).cloned().unwrap_or_default();
        (plan.schedule, plan.next, inner.waiting.get(kind.id).cloned())
    };
    let settings: Vec<Value> = kind
        .settings
        .iter()
        .map(|setting| {
            json!({
                "key": setting.key,
                "label": setting.label,
                "choices": setting.choices,
                "value": state.jobs.setting(share, kind.id, setting.key),
            })
        })
        .collect();
    let (active, ended): (Vec<_>, Vec<_>) = runs.iter().partition(|(run, _)| run.outcome == Outcome::Running);
    json!({
        "id": kind.id,
        "name": kind.name,
        "about": kind.about,
        "problem": (kind.problem)(state),
        "settings": settings,
        "schedule": schedule,
        "next": next,
        "waiting": waiting,
        "active": active.into_iter().map(run_json).collect::<Vec<_>>(),
        "last": ended.first().map(|run| run_json(run)),
    })
}

async fn list(State(state): State<AppState>) -> Result<Json<Value>, ApiError> {
    blocking(move || {
        let jobs: Vec<Value> = kinds::KINDS.iter().map(|kind| describe(&state, kind)).collect();
        Ok(Json(json!({ "now": now(), "clock": clock(now()), "jobs": jobs })))
    })
    .await
}

#[derive(Deserialize)]
struct Change {
    schedule: Schedule,
    #[serde(default)]
    settings: BTreeMap<String, String>,
}

async fn change(
    State(state): State<AppState>,
    Path(id): Path<String>,
    Json(change): Json<Change>,
) -> Result<Json<Value>, ApiError> {
    state.check_writable()?;
    let kind = kind(&id)?;
    let bad = |text: String| ApiError::new(StatusCode::BAD_REQUEST, text);
    change.schedule.check().map_err(bad)?;
    for (key, value) in &change.settings {
        let fits = kind
            .settings
            .iter()
            .any(|setting| setting.key == key && setting.choices.contains(&value.as_str()));
        if !fits {
            return Err(bad(format!("'{value}' is no choice for {key}")));
        }
    }
    blocking(move || {
        let share = state.share.root();
        if !state.jobs.serving.load(std::sync::atomic::Ordering::Acquire) {
            return Err(ApiError::new(
                StatusCode::CONFLICT,
                "jobs are set in the web server only (rdt serve)",
            ));
        }
        {
            let mut inner = state.jobs.inner(share);
            inner.waiting.remove(kind.id);
            let plan = inner.saved.plans.entry(kind.id.into()).or_default();
            plan.next = change.schedule.next(now(), &Here);
            plan.schedule = Some(change.schedule);
            plan.settings.extend(change.settings);
            state
                .jobs
                .save(share, &mut inner.saved)
                .map_err(|error| ApiError::new(StatusCode::INTERNAL_SERVER_ERROR, error))?;
        }
        Ok(Json(describe(&state, kind)))
    })
    .await
}

async fn run(State(state): State<AppState>, Path(id): Path<String>) -> Result<Json<Value>, ApiError> {
    let kind = kind(&id)?;
    blocking(move || Ok(Json(json!({ "run": start(&state, kind, Vec::new(), false)? })))).await
}

async fn runs(State(state): State<AppState>, Path(id): Path<String>) -> Result<Json<Value>, ApiError> {
    let kind = kind(&id)?;
    blocking(move || {
        let runs = state.jobs.runs(state.share.root(), kind.id);
        Ok(Json(runs.iter().map(run_json).collect()))
    })
    .await
}

async fn log(State(state): State<AppState>, Path((id, run)): Path<(String, String)>) -> Result<Json<Value>, ApiError> {
    let kind = kind(&id)?;
    blocking(move || {
        let share = state.share.root();
        let runs = state.jobs.runs(share, kind.id);
        // Only a run on the list: the ID becomes a file name.
        let found = runs.iter().find(|(record, _)| record.id == run).ok_or_else(gone)?;
        let mut value = run_json(found);
        value["log"] = json!(read_log(share, &run).unwrap_or_default());
        Ok(Json(value))
    })
    .await
}

fn gone() -> ApiError {
    ApiError::new(StatusCode::NOT_FOUND, "this run is no longer kept")
}

async fn cancel(
    State(state): State<AppState>,
    Path((id, run)): Path<(String, String)>,
) -> Result<StatusCode, ApiError> {
    let kind = kind(&id)?;
    blocking(move || {
        let share = state.share.root();
        let known = state
            .jobs
            .runs(share, kind.id)
            .iter()
            .any(|(record, _)| record.id == run);
        if known && state.jobs.cancel(&run) {
            return Ok(StatusCode::NO_CONTENT);
        }
        Err(match known {
            true => ApiError::new(StatusCode::CONFLICT, "this run is finished already"),
            false => gone(),
        })
    })
    .await
}
