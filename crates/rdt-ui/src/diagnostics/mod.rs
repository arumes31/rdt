//! What tells an admin how deployments go: alerts, the log of a run, its hardware, the support bundle
//! and the AI summary. Also the tokens that prove which PC reports.

mod ai;
pub(crate) mod alerts;
mod bundle;
mod hardware;
mod logview;
mod redact;
pub(crate) mod store;
pub(crate) mod tokens;

use axum::http::StatusCode;
use axum::routing::{get, post};
use axum::Router;

use self::store::Store;
use crate::{audit, config, ApiError, AppState};

/// `1` refuses reports with the shared `EventToken`: every PC must have a token of its own.
pub(crate) const REQUIRE: &str = "RDT_REQUIRE_PC_TOKEN";

#[derive(Default)]
pub(crate) struct Diagnostics {
    pub alerts: alerts::Alerts,
    pub tokens: tokens::Tokens,
    ai: ai::Ai,
    /// Only a running server has one (`rdt serve`), not `rdt mcp`.
    store: Option<Store>,
}

impl Diagnostics {
    /// Read what the server knew before its restart.
    pub fn start(state: &AppState) -> Self {
        let store = Store::of(state);
        Diagnostics {
            alerts: alerts::Alerts::new(alerts::load(&store)),
            tokens: tokens::Tokens::load(&store, config::flag(REQUIRE)),
            ai: ai::Ai::load(&store),
            store: Some(store),
        }
    }

    fn store(&self) -> Result<&Store, ApiError> {
        self.store.as_ref().ok_or_else(|| {
            ApiError::new(
                StatusCode::CONFLICT,
                "only a running server keeps these settings (rdt serve)",
            )
        })
    }
}

pub(crate) fn routes() -> Router<AppState> {
    Router::new()
        .route("/server/alerts", get(alerts::get).put(alerts::put))
        .route("/server/alerts/{id}/test", post(alerts::test))
        .route("/server/ai", get(ai::get).put(ai::put))
        .route("/hardware", get(hardware::list))
        .route("/finish/{id}/details", get(logview::details))
        .route("/finish/{id}/bundle", get(bundle::download))
        .route("/finish/{id}/ai", get(ai::preview).post(ai::ask))
}

/// For what holds rules or leaves the server. Paths below `/finish` are open to technicians otherwise.
fn admin_only(role: audit::Role) -> Result<(), ApiError> {
    if role == audit::Role::Admin {
        Ok(())
    } else {
        Err(ApiError::new(StatusCode::FORBIDDEN, "admin token required"))
    }
}

/// Every secret this server knows of, to take it out of what leaves it.
fn known_secrets(state: &AppState) -> Vec<String> {
    let tokens = [&state.token, &state.tech_token, &state.event_token, &state.webhook];
    let mut list: Vec<String> = tokens.into_iter().flatten().cloned().collect();
    list.extend(state.diagnostics.alerts.config().secrets());
    list.extend(state.diagnostics.ai.secret());
    list
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use crate::share::Share;
    use axum::body::{to_bytes, Body};
    use axum::http::Request;
    use serde_json::Value;
    use std::sync::Arc;
    use tower::ServiceExt;

    /// A server on an empty share, with an admin and a technician token and an event token.
    pub(crate) fn state() -> (tempfile::TempDir, AppState) {
        let dir = tempfile::tempdir().unwrap();
        let share = dir.path().join("share");
        std::fs::create_dir_all(share.join("Control")).unwrap();
        let mut state = AppState::new(Share::new(&share).unwrap(), Some("admin".into()), false)
            .with_tech_token(Some("tech".into()));
        state.event_token = Some("shared-event-token".into());
        state.diagnostics = Arc::new(Diagnostics {
            store: Some(Store::new(dir.path().join("server"), state.share.root(), Vec::new())),
            ..Default::default()
        });
        (dir, state)
    }

    pub(crate) async fn send(state: &AppState, method: &str, path: &str, token: &str, body: &Value) -> (u16, Vec<u8>) {
        let request = Request::builder()
            .method(method)
            .uri(path)
            .header("content-type", "application/json")
            .header("authorization", format!("Bearer {token}"))
            .body(Body::from(body.to_string()))
            .unwrap();
        let response = crate::router(state.clone()).oneshot(request).await.unwrap();
        let status = response.status().as_u16();
        (
            status,
            to_bytes(response.into_body(), usize::MAX).await.unwrap().to_vec(),
        )
    }

    pub(crate) async fn call(state: &AppState, method: &str, path: &str, token: &str, body: &Value) -> (u16, Value) {
        let (status, bytes) = send(state, method, path, token, body).await;
        (status, serde_json::from_slice(&bytes).unwrap_or(Value::Null))
    }

    /// Store a finished run and return its ID.
    pub(crate) async fn upload(state: &AppState, summary: Value, log: &str) -> String {
        let body = serde_json::json!({ "summary": summary, "log": log });
        let (status, made) = call(state, "POST", "/events/summary", "shared-event-token", &body).await;
        assert_eq!(status, 201, "{made}");
        made["id"].as_str().unwrap().to_string()
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn alerts_are_set_by_an_admin_and_keep_their_secrets() {
        let (_dir, state) = state();
        let body = serde_json::json!({
            "revision": 0,
            "mail": { "host": "smtp.example.com", "port": 465, "security": "tls", "user": "rdt",
                "password": "Example-1", "from": "rdt@example.com" },
            "targets": [{ "name": "Chat", "enabled": false, "kind": "webhook", "events": ["failed", "offline"],
                "maxPerHour": 5, "url": "http://127.0.0.1:1/secret-path" }],
        });
        for path in ["/api/server/alerts", "/api/server/ai"] {
            assert_eq!(send(&state, "GET", path, "tech", &Value::Null).await.0, 403, "{path}");
        }
        assert_eq!(send(&state, "PUT", "/api/server/alerts", "tech", &body).await.0, 403);
        let (status, saved) = call(&state, "PUT", "/api/server/alerts", "admin", &body).await;
        assert_eq!(status, 200, "{saved}");
        let text = saved.to_string();
        assert!(!text.contains("Example-1") && !text.contains("secret-path"), "{text}");
        assert_eq!(saved["targets"][0]["host"], "127.0.0.1");
        assert_eq!(saved["mail"]["passwordSet"], true);
        assert_eq!(send(&state, "PUT", "/api/server/alerts", "admin", &body).await.0, 409);

        let id = saved["targets"][0]["id"].as_str().unwrap();
        let path = format!("/api/server/alerts/{id}/test");
        let (status, error) = call(&state, "POST", &path, "admin", &Value::Null).await;
        assert_eq!(status, 502);
        assert!(!error.to_string().contains("secret-path"));
        let (_, shown) = call(&state, "GET", "/api/server/alerts", "admin", &Value::Null).await;
        assert!(shown["targets"][0]["report"]["error"]
            .as_str()
            .unwrap()
            .contains("cannot reach"));
        // The next server reads what this one saved.
        let next = alerts::load(state.diagnostics.store().unwrap());
        assert_eq!(next.secrets(), ["http://127.0.0.1:1/secret-path", "Example-1"]);
    }
}
