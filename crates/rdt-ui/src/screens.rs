//! Look at the screen of a PC that is being deployed, and control it, until the deployment is over.
//!
//! PCs of the main share talk to this server, PCs at a site to their agent. Both only answer: the PC
//! asks whether somebody looks. The finished deployment ends it here, on the agent and on the PC.

use std::time::{Duration, Instant};

use axum::body::Body;
use axum::extract::{Path, Query, State};
use axum::http::{HeaderMap, Method, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::{Extension, Json};
use rdt_agent::master::screens::MAX_PICTURE;
use rdt_agent::protocol::{Input, ScreenWanted};
use rdt_agent::util::base64;
use serde::Deserialize;
use serde_json::{json, Value};

use crate::diagnostics::tokens;
use crate::{audit, blocking, monitor, sites, ApiError, AppState};

/// How long the question of a PC is held.
const HOLD: Duration = Duration::from_secs(20);
const MAX_INPUTS: usize = 64;

#[derive(Deserialize)]
pub(crate) struct Have {
    /// Number of the picture the browser shows.
    #[serde(default)]
    have: u64,
}

/// The deployment behind an ID of the page "Monitoring", if an admin may look at its PC.
fn find(state: &AppState, role: audit::Role, id: &str) -> Result<(monitor::Deployment, String), ApiError> {
    if role != audit::Role::Admin {
        return Err(ApiError::new(StatusCode::FORBIDDEN, "admin token required"));
    }
    let deployment = state
        .monitor
        .get(id)
        .ok_or_else(|| ApiError::new(StatusCode::NOT_FOUND, "this deployment is gone"))?;
    let unique = id
        .strip_prefix("verified:")
        .ok_or_else(|| ApiError::new(StatusCode::CONFLICT, "this PC reports without EventToken"))?
        .to_string();
    if deployment.status == "Success" || state.screens.is_closed(&deployment.site, &unique) {
        return Err(over());
    }
    Ok((deployment, unique))
}

fn over() -> ApiError {
    ApiError::new(
        StatusCode::GONE,
        "the deployment is finished, and with it the access to this PC",
    )
}

/// The current picture. Asking is what makes the PC send it, so the browser asks all the time.
pub(crate) async fn look(
    State(state): State<AppState>,
    Extension(role): Extension<audit::Role>,
    Path(id): Path<String>,
    Query(query): Query<Have>,
) -> Result<Json<Value>, ApiError> {
    let (deployment, unique) = find(&state, role, &id)?;
    blocking(move || {
        let online = sites::online(&state, &deployment.site)?;
        let look = state
            .screens
            .look(&deployment.site, &unique, query.have)
            .ok_or_else(over)?;
        if look.started {
            let action = format!("an administrator looks at the screen of {}", deployment.computer_name);
            sites::admin_note(&state, &deployment.site, &action);
        }
        Ok(Json(json!({
            "number": look.number,
            "picture": look.picture.map(|p| format!("data:image/jpeg;base64,{}", base64(&p))),
            "note": look.note,
            "age": look.age,
            "controllable": look.controllable,
            "controlled": look.controlled,
            "online": online,
        })))
    })
    .await
}

#[derive(Deserialize)]
pub(crate) struct Control {
    on: bool,
}

/// Begin or end the control of a PC somebody looks at. The audit trail has this call, not each key.
pub(crate) async fn control(
    State(state): State<AppState>,
    Extension(role): Extension<audit::Role>,
    Path(id): Path<String>,
    Json(input): Json<Control>,
) -> Result<StatusCode, ApiError> {
    let (deployment, unique) = find(&state, role, &id)?;
    if !state.screens.take(&deployment.site, &unique, input.on) {
        return Err(ApiError::new(
            StatusCode::CONFLICT,
            "this PC takes no mouse and keyboard",
        ));
    }
    if input.on {
        let action = format!("an administrator controls {}", deployment.computer_name);
        blocking(move || {
            sites::admin_note(&state, &deployment.site, &action);
            Ok(())
        })
        .await?;
    }
    Ok(StatusCode::NO_CONTENT)
}

/// Mouse and keyboard, in order.
pub(crate) async fn input(
    State(state): State<AppState>,
    Extension(role): Extension<audit::Role>,
    Path(id): Path<String>,
    Json(inputs): Json<Vec<Input>>,
) -> Result<StatusCode, ApiError> {
    let (deployment, unique) = find(&state, role, &id)?;
    if inputs.len() > MAX_INPUTS || !inputs.iter().all(Input::is_valid) {
        return Err(ApiError::new(StatusCode::BAD_REQUEST, "not a valid input"));
    }
    if !state.screens.control(&deployment.site, &unique, inputs) {
        return Err(ApiError::new(StatusCode::CONFLICT, "the PC does not answer"));
    }
    Ok(StatusCode::NO_CONTENT)
}

#[derive(Default, Deserialize)]
#[serde(default)]
pub(crate) struct Pc {
    deployment: String,
    note: String,
    control: u8,
}

/// A PC of the main share asks whether somebody looks (GET), or sends its picture (POST).
pub(crate) async fn pc(
    State(state): State<AppState>,
    method: Method,
    Query(query): Query<Pc>,
    headers: HeaderMap,
    body: Body,
) -> Response {
    if state.event_token.is_none() {
        return StatusCode::NOT_FOUND.into_response();
    }
    let given = tokens::bearer(&headers).unwrap_or_default();
    if query.deployment.is_empty() || !tokens::opens_screen(&state, &query.deployment, given) {
        return StatusCode::UNAUTHORIZED.into_response();
    }
    if method == Method::POST {
        let Ok(picture) = axum::body::to_bytes(body, MAX_PICTURE).await else {
            return StatusCode::PAYLOAD_TOO_LARGE.into_response();
        };
        let answer = state
            .screens
            .put("", &query.deployment, &picture, &query.note, query.control == 1);
        return Json(answer).into_response();
    }
    let started = Instant::now();
    loop {
        let answer = ScreenWanted {
            wanted: state.screens.wanted("").contains(&query.deployment),
            finished: state.screens.is_closed("", &query.deployment),
            inputs: Vec::new(),
        };
        if answer.wanted || answer.finished || started.elapsed() > HOLD || state.monitor.is_closing() {
            return Json(answer).into_response();
        }
        tokio::time::sleep(Duration::from_millis(250)).await;
    }
}

/// The last report of a deployment closes the way to its PC.
pub(crate) fn heard(state: &AppState, site: &str, event: &monitor::PostEvent) {
    if event.message_id.trim() == "41015" && !event.can_finish() {
        state.screens.close(site, event.unique_id.trim());
        if let Ok(history) = &state.history {
            history.closed(site, event.unique_id.trim());
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn a_server_that_stops_does_not_wait_for_the_question_of_a_pc() {
        let (_dir, state) = crate::diagnostics::tests::state();
        state.monitor.close();
        let mut headers = HeaderMap::new();
        let token = rdt_agent::util::screen_token("shared-event-token", "{1}");
        headers.insert("authorization", format!("Bearer {token}").parse().unwrap());
        let query = Pc {
            deployment: "{1}".into(),
            ..Pc::default()
        };
        let asked = pc(State(state), Method::GET, Query(query), headers, Body::empty());
        let answer = tokio::time::timeout(HOLD / 4, asked).await.expect("answered at once");
        assert_eq!(answer.status(), StatusCode::OK);
    }
}
