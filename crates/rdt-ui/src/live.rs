//! The monitoring list for open pages: whole, or as a stream of server-sent events that names only what
//! changed. A browser without the stream asks for the whole list every few seconds, as before.

use std::collections::HashSet;
use std::time::Duration;

use axum::extract::State;
use axum::http::{HeaderMap, HeaderName, StatusCode};
use axum::response::sse::{Event, KeepAlive, Sse};
use axum::response::IntoResponse;
use axum::{Extension, Json};
use serde::Serialize;
use tokio::sync::{watch, OwnedSemaphorePermit};
use tokio::time::Instant;

use crate::monitor::Deployment;
use crate::statistics::Usual;
use crate::users::caller::{session_cookie, still_allowed, Caller};
use crate::{ApiError, AppState};

/// Open pages at the same time, for each share. More of them ask every few seconds.
pub(crate) const MAX_STREAMS: usize = 64;
/// Changes within this time are one message.
const PAUSE: Duration = Duration::from_secs(1);
/// A sign of life for the browser and for proxies that close quiet connections.
const ALIVE: Duration = Duration::from_secs(15);
/// Somebody whose sessions were ended sees nothing more after this time.
const RECHECK: Duration = Duration::from_secs(30);

/// A deployment, and how long its running step usually takes.
#[derive(Serialize)]
pub(crate) struct Shown {
    #[serde(flatten)]
    deployment: Deployment,
    usual: Option<Usual>,
}

fn shown(state: &AppState, list: Vec<Deployment>) -> Vec<Shown> {
    let usuals = state.history.as_ref().ok().map(|history| history.usuals());
    list.into_iter()
        .map(|deployment| Shown {
            usual: usuals.as_ref().and_then(|usuals| usuals.of(&deployment)),
            deployment,
        })
        .collect()
}

pub(crate) async fn list(State(state): State<AppState>) -> Json<Vec<Shown>> {
    let list = state.monitor.list();
    Json(shown(&state, list))
}

#[derive(Serialize)]
struct Message {
    /// The whole list, not only what changed.
    full: bool,
    deployments: Vec<Shown>,
    removed: Vec<String>,
    /// Grows when a finish summary arrives.
    summaries: u64,
}

/// One open page.
struct Viewer {
    state: AppState,
    changes: watch::Receiver<u64>,
    revision: u64,
    known: HashSet<String>,
    sent: Option<Instant>,
    /// Who looks, and with which session: it can end while the page is open.
    caller: Caller,
    cookie: Option<String>,
    _place: OwnedSemaphorePermit,
}

impl Viewer {
    /// Waits for the next message. `None` ends the stream: the server stops.
    async fn next(&mut self) -> Option<Message> {
        if let Some(sent) = self.sent {
            loop {
                match tokio::time::timeout(RECHECK, self.changes.changed()).await {
                    Ok(changed) => break changed.ok()?,
                    Err(_) if still_allowed(&self.state, &self.caller, self.cookie.as_deref()) => {}
                    Err(_) => return None,
                }
            }
            tokio::time::sleep_until(sent + PAUSE).await;
        }
        if !still_allowed(&self.state, &self.caller, self.cookie.as_deref()) {
            return None;
        }
        if self.state.monitor.is_closing() {
            return None;
        }
        // Marked before the list is read: a change in between is another message, never a lost one.
        self.changes.borrow_and_update();
        let changes = self.state.monitor.changes(self.revision, &mut self.known);
        self.revision = changes.revision;
        let full = self.sent.replace(Instant::now()).is_none();
        Some(Message {
            full,
            deployments: shown(&self.state, changes.deployments),
            removed: changes.removed,
            summaries: changes.summaries,
        })
    }
}

/// The token is checked like that of every API call, so the browser reads this with `fetch`.
pub(crate) async fn stream(
    State(state): State<AppState>,
    Extension(caller): Extension<Caller>,
    headers: HeaderMap,
) -> Result<impl IntoResponse, ApiError> {
    let place = state.streams.clone().try_acquire_owned().map_err(|_| {
        ApiError::new(
            StatusCode::SERVICE_UNAVAILABLE,
            "too many pages follow the deployments live; this one asks every few seconds",
        )
    })?;
    let viewer = Viewer {
        changes: state.monitor.watch(),
        state,
        revision: 0,
        known: HashSet::new(),
        sent: None,
        caller,
        cookie: session_cookie(&headers),
        _place: place,
    };
    let messages = futures_util::stream::unfold(viewer, |mut viewer| async {
        let message = viewer.next().await?;
        Some((Event::default().json_data(message), viewer))
    });
    Ok((
        // nginx would collect the messages otherwise.
        [(HeaderName::from_static("x-accel-buffering"), "no")],
        Sse::new(messages).keep_alive(KeepAlive::new().interval(ALIVE)),
    ))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::history::{self, tests::report, tests::serve};
    use crate::router;
    use axum::body::{Body, BodyDataStream};
    use axum::http::{header, Request};
    use futures_util::StreamExt;
    use serde_json::{json, Value};
    use tower::ServiceExt;

    async fn open(app: &axum::Router, token: &str) -> axum::response::Response {
        let request = Request::get("/api/monitoring/stream")
            .header("authorization", format!("Bearer {token}"))
            .body(Body::empty())
            .unwrap();
        app.clone().oneshot(request).await.unwrap()
    }

    /// The next message, `None` at the end of the stream.
    async fn next(body: &mut BodyDataStream) -> Option<Value> {
        let chunk = tokio::time::timeout(Duration::from_secs(10), body.next())
            .await
            .unwrap()?;
        let text = String::from_utf8(chunk.unwrap().to_vec()).unwrap();
        let data = text
            .strip_prefix("data: ")
            .and_then(|t| t.strip_suffix("\n\n"))
            .unwrap();
        Some(serde_json::from_str(data).unwrap())
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn a_stream_sends_the_list_and_then_only_what_changed() {
        let (share, folder) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
        let state = serve(share.path(), folder.path());
        let app = router(state.clone());
        assert_eq!(open(&app, "reporter").await.status(), StatusCode::UNAUTHORIZED);
        report(&state, "", "1", "41001", "Apply");
        report(&state, "", "2", "41001", "Apply");
        let response = open(&app, "admin").await;
        assert_eq!(response.headers()[header::CONTENT_TYPE], "text/event-stream");
        assert_eq!(response.headers()["x-accel-buffering"], "no");
        let mut body = response.into_body().into_data_stream();
        let first = next(&mut body).await.unwrap();
        assert_eq!(
            (&first["full"], first["deployments"].as_array().unwrap().len()),
            (&json!(true), 2)
        );

        report(&state, "", "2", "41001", "Drivers");
        report(&state, "", "2", "41014", "Drivers");
        let change = next(&mut body).await.unwrap();
        assert_eq!(change["full"], false);
        assert_eq!(change["deployments"].as_array().unwrap().len(), 1);
        let shown = &change["deployments"][0];
        assert_eq!((&shown["stepName"], &shown["usual"]), (&json!("Drivers"), &Value::Null));
        state.monitor.remove("verified:1");
        assert_eq!(next(&mut body).await.unwrap()["removed"], json!(["verified:1"]));
        history::finished(&state, "", "aa", 1, &json!({}));
        assert_eq!(next(&mut body).await.unwrap()["summaries"], 1);

        // The server can stop although a page is open.
        state.monitor.close();
        assert!(next(&mut body).await.is_none());
        history::stop(&state);
    }

    #[tokio::test]
    async fn open_streams_are_limited_and_a_closed_page_makes_room() {
        let share = tempfile::tempdir().unwrap();
        let state = AppState::new(
            crate::share::Share::new(share.path()).unwrap(),
            Some("admin".into()),
            true,
        );
        let app = router(state);
        let mut pages = Vec::new();
        for _ in 0..MAX_STREAMS {
            pages.push(open(&app, "admin").await);
        }
        assert_eq!(open(&app, "admin").await.status(), StatusCode::SERVICE_UNAVAILABLE);
        pages.pop();
        assert_eq!(open(&app, "admin").await.status(), StatusCode::OK);
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn the_list_and_the_page_statistics_use_what_the_server_learned() {
        let (share, folder) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
        let state = serve(share.path(), folder.path()).with_tech_token(Some("tech".into()));
        let app = router(state.clone());
        for id in ["1", "2", "3", "4", "5"] {
            report(&state, "", id, "41014", "Drivers");
            let steps = json!([{"Name": "Apply", "Status": "done", "Seconds": 600}, {"Name": "Drivers", "Status": "failed", "Seconds": 9}]);
            let body = json!({"summary": {"UniqueId": id, "ComputerName": "<b>PC</b>", "TaskSequence": "Windows 11", "Result": "Failed", "ExitCode": 5, "Steps": steps}, "log": "x"});
            let request = Request::post("/events/summary")
                .header("authorization", "Bearer reporter")
                .body(Body::from(body.to_string()))
                .unwrap();
            assert_eq!(
                app.clone().oneshot(request).await.unwrap().status(),
                StatusCode::CREATED
            );
        }
        history::tests::stop_and_learn(&state);
        report(&state, "", "6", "41001", "Apply");
        let get = |path: &'static str, token: &'static str| {
            let app = app.clone();
            async move {
                let request = Request::get(path)
                    .header("authorization", format!("Bearer {token}"))
                    .body(Body::empty())
                    .unwrap();
                let response = app.oneshot(request).await.unwrap();
                let status = response.status().as_u16();
                let bytes = axum::body::to_bytes(response.into_body(), usize::MAX).await.unwrap();
                (status, String::from_utf8(bytes.to_vec()).unwrap())
            }
        };
        let json = |text: String| serde_json::from_str::<Value>(&text).unwrap();
        let list = json(get("/api/monitoring", "tech").await.1);
        let running = list
            .as_array()
            .unwrap()
            .iter()
            .find(|d| d["id"] == "verified:6")
            .unwrap();
        assert_eq!(running["usual"], json!({"seconds": 600, "limit": 1200, "runs": 5}));
        let page = json(get("/api/statistics?days=9999", "tech").await.1);
        assert_eq!(
            (&page["runs"], &page["failed"], &page["days"]),
            (&json!(5), &json!(5), &json!(730))
        );
        let hints = json(get("/api/statistics/repeated", "tech").await.1);
        assert_eq!(
            (hints.as_array().unwrap().len(), &hints[0]["name"]),
            (1, &json!("Drivers"))
        );
        assert_eq!(hints[0]["examples"][0]["summary"].as_str().unwrap().len(), 32);
        assert_eq!(get("/api/statistics/runs.csv", "tech").await.1.lines().count(), 6);
        assert_eq!(
            get("/api/statistics/durations.csv?days=7", "admin")
                .await
                .1
                .lines()
                .count(),
            11
        );
        assert_eq!(get("/api/statistics/other.csv", "admin").await.0, 404);
        assert_eq!(get("/api/statistics", "reporter").await.0, 401);

        let off = AppState::new(crate::share::Share::new(share.path()).unwrap(), None, false);
        let request = |path: &str| Request::get(path).body(Body::empty()).unwrap();
        let answer = router(off.clone()).oneshot(request("/api/statistics")).await.unwrap();
        let bytes = axum::body::to_bytes(answer.into_body(), usize::MAX).await.unwrap();
        assert_eq!(serde_json::from_slice::<Value>(&bytes).unwrap()["enabled"], false);
        let answer = router(off).oneshot(request("/api/statistics/runs.csv")).await.unwrap();
        assert_eq!(answer.status(), StatusCode::CONFLICT);
    }
}
