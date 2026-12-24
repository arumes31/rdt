//! What an application brings besides its catalog entry: recorded installer hashes, the installers of
//! winget applications kept on the share, and the hashes PCs need to fetch content from each other.

pub(crate) mod content;
mod manifest;
pub(crate) mod pins;
pub(crate) mod winget_cache;
mod yaml;

use axum::extract::{Path, State};
use axum::http::StatusCode;
use axum::routing::{get, post};
use axum::{Json, Router};
use serde::Deserialize;
use serde_json::{json, Value};

use crate::jobs::{self, Kind};
use crate::share::{guid_key, Replaced};
use crate::{blocking, ApiError, AppState};

/// Applications in one request.
const MAX_APPLICATIONS: usize = 500;

pub(crate) fn routes() -> Router<AppState> {
    Router::new()
        .route("/applications/pins", get(pins::list).post(pins::change))
        .route("/applications/{guid}/files", get(pins::files))
        .route("/applications/{guid}/replace", post(replace))
        .route("/winget/cache", get(winget_cache::list).post(winget_cache::change))
}

/// The GUIDs of a request as the catalog writes them, once each. Unknown ones are an error.
fn known(state: &AppState, guids: &[String]) -> Result<Vec<String>, ApiError> {
    if guids.is_empty() || guids.len() > MAX_APPLICATIONS {
        return Err(ApiError::new(
            StatusCode::BAD_REQUEST,
            format!("select 1 to {MAX_APPLICATIONS} applications"),
        ));
    }
    let apps = state.share.applications()?;
    let mut out: Vec<String> = Vec::new();
    for guid in guids {
        let app = apps
            .iter()
            .find(|app| guid_key(&app.guid) == guid_key(guid))
            .ok_or_else(|| ApiError::new(StatusCode::NOT_FOUND, format!("application {guid} not found")))?;
        if !out.contains(&app.guid) {
            out.push(app.guid.clone());
        }
    }
    out.sort();
    Ok(out)
}

/// Start a job for some applications and answer with its run.
fn start(state: &AppState, kind: &str, items: Vec<String>) -> Result<Value, ApiError> {
    let kind = Kind::find(kind).expect("a registered job");
    Ok(json!({ "job": kind.id, "run": jobs::start(state, kind, items, false)? }))
}

#[derive(Deserialize)]
struct ReplaceInput {
    /// The application that takes its place. Empty takes the mark back.
    #[serde(default)]
    by: String,
    /// Change every sequence, profile, machine record and rule that names the old one.
    #[serde(default)]
    references: bool,
    /// Remove the old version from a PC before the new one is installed.
    #[serde(default)]
    uninstall: bool,
}

async fn replace(
    State(state): State<AppState>,
    Path(guid): Path<String>,
    Json(input): Json<ReplaceInput>,
) -> Result<Json<Replaced>, ApiError> {
    let lock = state.writable().await?;
    let share = state.share.clone();
    Ok(Json(
        blocking(move || {
            let _lock = lock;
            Ok(share.replace_application(&guid, &input.by, input.references, input.uninstall)?)
        })
        .await?,
    ))
}
