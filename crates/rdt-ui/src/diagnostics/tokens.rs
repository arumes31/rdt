//! A token for each deployment. All PCs know the shared `EventToken`, so it cannot prove which of
//! them reports. At its first report a PC exchanges it for a token that works for its own deployment
//! only, for a limited time and until the deployment is finished.
//!
//! The server keeps hashes. Once a deployment has its own token, the shared one no longer speaks for it.

use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Mutex, MutexGuard, PoisonError};

use axum::body::Body;
use axum::extract::State;
use axum::http::{header, HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::Json;
use rdt_agent::util::{is_hash, random_hex, same_secret, screen_token, sha256};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

use super::store::Store;
use crate::monitor::{now, PostEvent};
use crate::{ApiError, AppState};

const FILE: &str = "report-tokens";
/// Longer than any deployment. A PC that was off for longer exchanges the shared token again.
const LIFETIME: u64 = 48 * 3600;
/// The summary follows the last report after the cleanup.
const AFTER_FINISH: u64 = 3600;
/// A PC whose answer to the summary got lost sends it again.
const AFTER_SUMMARY: u64 = 600;
const MAX_RECORDS: usize = 5000;
const MAX_NAME: usize = 512;

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct Record {
    /// Of a secret the PC made up: with it the PC can ask again when the answer got lost.
    proof: String,
    token: String,
    screen: String,
    issued: u64,
    /// No other PC can take over the deployment before this time.
    until: u64,
    /// The token works before this time.
    expires: u64,
}

type Records = HashMap<String, Record>;

#[derive(Default)]
pub(crate) struct Tokens {
    records: Mutex<Records>,
    /// One writer at a time, so that an older state never replaces a newer one.
    saving: Mutex<()>,
    /// A save is on its way that has not read the records yet: it also takes what changes now.
    waiting: AtomicBool,
    required: bool,
}

/// Who sends a report.
#[derive(Debug, PartialEq, Eq)]
pub(crate) enum Reporter {
    /// Somebody with the shared token.
    Shared,
    /// The PC of this deployment.
    Own(String),
}

/// The token a caller sends.
pub(crate) fn bearer(headers: &HeaderMap) -> Option<&str> {
    let value = headers.get(header::AUTHORIZATION)?.to_str().ok()?;
    value.strip_prefix("Bearer ").map(str::trim)
}

impl Tokens {
    pub fn load(store: &Store, required: bool) -> Self {
        let records = store.read::<Records>(FILE).unwrap_or_else(|error| {
            // PCs notice and exchange the shared token again.
            eprintln!("WARN report tokens: {error}");
            None
        });
        Tokens {
            records: Mutex::new(records.unwrap_or_default()),
            required,
            ..Default::default()
        }
    }

    fn records(&self) -> MutexGuard<'_, Records> {
        self.records.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// `None` when another PC has the token of this deployment.
    fn issue(&self, deployment: &str, proof: &str, time: u64) -> Option<(String, u64)> {
        let mut records = self.records();
        records.retain(|_, record| record.until > time);
        let proof = sha256(proof.as_bytes());
        if records
            .get(deployment)
            .is_some_and(|known| known.proof != proof || known.expires <= time)
        {
            return None;
        }
        while records.len() >= MAX_RECORDS {
            let oldest = records.iter().min_by_key(|(_, r)| r.issued).map(|(id, _)| id.clone());
            records.remove(&oldest?);
        }
        let token = random_hex(32);
        let expires = time + LIFETIME;
        records.insert(
            deployment.to_string(),
            Record {
                proof,
                token: sha256(token.as_bytes()),
                screen: sha256(screen_token(&token, deployment).as_bytes()),
                issued: time,
                until: expires,
                expires,
            },
        );
        Some((token, expires))
    }

    fn owner(&self, token: &str, time: u64) -> Option<String> {
        let hash = sha256(token.as_bytes());
        let records = self.records();
        let found = records.iter().find(|(_, r)| r.token == hash && r.expires > time);
        found.map(|(deployment, _)| deployment.clone())
    }

    /// Whether `given` is the token of this deployment. `None` while no PC has one for it.
    pub fn speaks_for(&self, deployment: &str, given: &str) -> Option<bool> {
        let (hash, time) = (sha256(given.as_bytes()), now());
        let records = self.records();
        let record = records.get(deployment).filter(|record| record.until > time)?;
        Some(record.expires > time && same_secret(&hash, &record.token))
    }

    /// Shorten the life of a token. Returns whether there was one.
    fn end(&self, deployment: &str, at: u64) -> bool {
        match self.records().get_mut(deployment) {
            Some(record) if record.expires > at => {
                record.expires = at;
                true
            }
            _ => false,
        }
    }

    fn save(&self, store: &Store) {
        let _saving = self.saving.lock().unwrap_or_else(PoisonError::into_inner);
        self.waiting.store(false, Ordering::SeqCst);
        let records = self.records().clone();
        if let Err(error) = store.write(FILE, &records) {
            eprintln!("WARN report tokens: {error}. After a restart PCs exchange the shared token again");
        }
    }
}

impl Reporter {
    /// Whether this reporter may speak for `deployment`.
    pub fn may_report(&self, state: &AppState, deployment: &str) -> Result<(), StatusCode> {
        let deployment = deployment.trim();
        let allowed = match self {
            Reporter::Own(own) => own == deployment,
            Reporter::Shared => {
                let records = state.diagnostics.tokens.records();
                records.get(deployment).is_none_or(|record| record.until <= now())
            }
        };
        allowed.then_some(()).ok_or(StatusCode::FORBIDDEN)
    }
}

/// Like `event_authorized`, and also for the token of one deployment.
pub(crate) fn authorize(state: &AppState, headers: &HeaderMap) -> Result<Reporter, StatusCode> {
    match crate::event_authorized(state, headers) {
        Ok(()) if state.diagnostics.tokens.required => Err(StatusCode::FORBIDDEN),
        Ok(()) => Ok(Reporter::Shared),
        Err(StatusCode::UNAUTHORIZED) => bearer(headers)
            .and_then(|token| state.diagnostics.tokens.owner(token, now()))
            .map(Reporter::Own)
            .ok_or(StatusCode::UNAUTHORIZED),
        Err(status) => Err(status),
    }
}

/// Whether `given` opens the way for pictures of this deployment.
pub(crate) fn opens_screen(state: &AppState, deployment: &str, given: &str) -> bool {
    let tokens = &state.diagnostics.tokens;
    // Not `expires`: the PC asks once more after the end, to hear that it is over.
    if let Some(record) = tokens.records().get(deployment).filter(|r| r.until > now()) {
        return same_secret(&sha256(given.as_bytes()), &record.screen);
    }
    let shared = state.event_token.as_deref().filter(|_| !tokens.required);
    shared.is_some_and(|key| same_secret(given, &screen_token(key, deployment)))
}

/// Write the file without holding up the report.
fn save_soon(state: &AppState) {
    if state.read_only || state.diagnostics.store.is_none() {
        return;
    }
    // A hundred PCs that start together need one file, not a hundred.
    if state.diagnostics.tokens.waiting.swap(true, Ordering::SeqCst) {
        return;
    }
    let diagnostics = state.diagnostics.clone();
    tokio::task::spawn_blocking(move || {
        if let Some(store) = &diagnostics.store {
            diagnostics.tokens.save(store);
        }
    });
}

/// The last report of a deployment: its token is good for the summary and then no more. One that can be
/// finished later keeps it for the rest of its time.
pub(crate) fn heard(state: &AppState, event: &PostEvent) {
    if event.message_id.trim() == "41015"
        && !event.can_finish()
        && state
            .diagnostics
            .tokens
            .end(event.unique_id.trim(), now() + AFTER_FINISH)
    {
        save_soon(state);
    }
}

/// The summary of a finished deployment arrived. A failed one can go on, so its token stays.
pub(crate) fn finished(state: &AppState, deployment: &str, result: &str) {
    if result == "Success" && state.diagnostics.tokens.end(deployment.trim(), now() + AFTER_SUMMARY) {
        save_soon(state);
    }
}

#[derive(Default, Deserialize)]
#[serde(default)]
struct Exchange {
    #[serde(rename = "uniqueID")]
    unique_id: String,
    proof: String,
}

/// `POST /events/token` with the shared token.
pub(crate) async fn exchange(State(state): State<AppState>, headers: HeaderMap, body: Body) -> Response {
    if let Err(status) = crate::event_authorized(&state, &headers) {
        return status.into_response();
    }
    let Ok(bytes) = axum::body::to_bytes(body, 4096).await else {
        return StatusCode::PAYLOAD_TOO_LARGE.into_response();
    };
    let input: Exchange = serde_json::from_slice(&bytes).unwrap_or_default();
    let deployment = input.unique_id.trim();
    if deployment.is_empty() || deployment.len() > MAX_NAME || !is_hash(&input.proof) {
        return StatusCode::BAD_REQUEST.into_response();
    }
    let Some((token, expires)) = state.diagnostics.tokens.issue(deployment, &input.proof, now()) else {
        return ApiError::new(StatusCode::CONFLICT, "this deployment has its token already").into_response();
    };
    save_soon(&state);
    let answer: Value = json!({ "token": token, "expires": expires });
    ([(header::CACHE_CONTROL, "no-store")], Json(answer)).into_response()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::diagnostics::tests::{call, send, state};
    use crate::diagnostics::Diagnostics;
    use std::sync::Arc;

    const SHARED: &str = "shared-event-token";

    fn event(id: &str, message: &str) -> Value {
        json!({ "uniqueID": id, "computerName": "PC-1", "messageID": message })
    }

    async fn own_token(state: &AppState, id: &str, proof: char) -> (u16, String) {
        let body = json!({ "uniqueID": id, "proof": proof.to_string().repeat(64) });
        let (status, answer) = call(state, "POST", "/events/token", SHARED, &body).await;
        (status, answer["token"].as_str().unwrap_or_default().to_string())
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn a_token_speaks_for_one_deployment_until_it_is_finished() {
        let (_dir, state) = state();
        let report = |token: String, id: &'static str, message: &'static str| {
            let state = state.clone();
            async move { send(&state, "POST", "/events", &token, &event(id, message)).await.0 }
        };
        assert_eq!(report(SHARED.into(), "{1}", "41001").await, 204, "old engines go on");
        let (status, token) = own_token(&state, "{1}", 'a').await;
        assert_eq!((status, token.len()), (200, 64));
        assert_eq!(report(token.clone(), "{1}", "41001").await, 204);
        assert_eq!(report(token.clone(), "{2}", "41001").await, 403, "not for another PC");
        assert_eq!(
            report(SHARED.into(), "{1}", "41014").await,
            403,
            "nobody else speaks for it"
        );
        assert_eq!(report("wrong".into(), "{1}", "41001").await, 401);
        // Another PC cannot take it over, the same one can ask again.
        assert_eq!(own_token(&state, "{1}", 'b').await.0, 409);
        let (_, again) = own_token(&state, "{1}", 'a').await;
        assert_eq!(report(token, "{1}", "41001").await, 401, "the first one is replaced");
        for bad in [
            json!({ "uniqueID": "", "proof": "a".repeat(64) }),
            json!({ "uniqueID": "x" }),
            json!(1),
        ] {
            assert_eq!(
                send(&state, "POST", "/events/token", SHARED, &bad).await.0,
                400,
                "{bad}"
            );
        }
        assert_eq!(
            send(&state, "POST", "/events/token", &again, &event("{1}", "")).await.0,
            401
        );

        // The screen opens with what is derived from the own token only.
        let screen = |key: &str| {
            let given = screen_token(key, "{1}");
            let state = state.clone();
            async move {
                send(
                    &state,
                    "POST",
                    "/events/screen?deployment=%7B1%7D",
                    &given,
                    &Value::Null,
                )
                .await
                .0
            }
        };
        assert_eq!((screen(&again).await, screen(SHARED).await), (200, 401));

        // A failure can go on. After the summary of a success it is over.
        let summary = |id: &str, result: &str| json!({ "summary": { "UniqueId": id, "Result": result }, "log": "" });
        let upload = |body: Value, token: String| {
            let state = state.clone();
            async move { send(&state, "POST", "/events/summary", &token, &body).await.0 }
        };
        assert_eq!(upload(summary("{2}", "Success"), again.clone()).await, 403);
        assert_eq!(upload(summary("{1}", "Failed"), again.clone()).await, 201);
        // Neither is a success with failed steps the end: a technician can finish it later.
        let open = json!({ "uniqueID": "{1}", "messageID": "41015", "canFinish": "YES" });
        assert_eq!(send(&state, "POST", "/events", &again, &open).await.0, 204);
        let open = json!({ "summary": { "UniqueId": "{1}", "Result": "Success", "CanFinish": true }, "log": "" });
        assert_eq!(upload(open, again.clone()).await, 201);
        assert!(state.diagnostics.tokens.records()["{1}"].expires - now() > AFTER_FINISH);
        assert!(!state.screens.is_closed("", "{1}"));
        assert_eq!(report(again.clone(), "{1}", "41015").await, 204);
        assert_eq!(upload(summary("{1}", "Success"), again.clone()).await, 201);
        // The answer can get lost: for a while the PC may send it again.
        assert_eq!(upload(summary("{1}", "Success"), again.clone()).await, 201);
        let left = state.diagnostics.tokens.records()["{1}"].expires - now();
        assert!((AFTER_SUMMARY - 60..=AFTER_SUMMARY).contains(&left), "{left}");
        state.diagnostics.tokens.end("{1}", now());
        assert_eq!(report(again.clone(), "{1}", "41001").await, 401);
        assert_eq!(own_token(&state, "{1}", 'a').await.0, 409);
        assert_eq!(report(SHARED.into(), "{1}", "41001").await, 403);
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn an_admin_can_require_it_and_a_restart_forgets_nothing() {
        let (dir, mut state) = state();
        let (_, token) = own_token(&state, "{1}", 'a').await;
        let path = dir.path().join("server");
        let store = Store::new(path, state.share.root(), Vec::new());
        for _ in 0..100 {
            if matches!(store.read::<Records>(FILE), Ok(Some(_))) {
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(50)).await;
        }
        let saved = std::fs::read_dir(dir.path().join("server")).unwrap().flatten();
        for file in saved {
            let text = std::fs::read_to_string(file.path()).unwrap();
            assert!(!text.contains(&token), "only hashes are kept");
        }
        state.diagnostics = Arc::new(Diagnostics {
            tokens: Tokens::load(&store, true),
            store: Some(store),
            ..Default::default()
        });
        assert_eq!(
            send(&state, "POST", "/events", &token, &event("{1}", "41001")).await.0,
            204
        );
        assert_eq!(
            send(&state, "POST", "/events", SHARED, &event("{9}", "41001")).await.0,
            403
        );
        let body = json!({ "summary": { "UniqueId": "{9}" }, "log": "" });
        assert_eq!(send(&state, "POST", "/events/summary", SHARED, &body).await.0, 403);
        assert_eq!(
            own_token(&state, "{9}", 'c').await.0,
            200,
            "the exchange still takes it"
        );
        assert!(!opens_screen(&state, "{8}", &screen_token(SHARED, "{8}")));
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn many_exchanges_at_once_are_saved_together_and_completely() {
        let (_dir, state) = state();
        let tokens = &state.diagnostics.tokens;
        let store = state.diagnostics.store.as_ref().unwrap();
        let saving = tokens.saving.lock().unwrap();
        for i in 0..50 {
            tokens.issue(&format!("n{i}"), "x", now()).unwrap();
            save_soon(&state);
        }
        assert!(tokens.waiting.load(Ordering::SeqCst));
        drop(saving);
        for _ in 0..200 {
            if matches!(store.read::<Records>(FILE), Ok(Some(saved)) if saved.len() == 50) {
                return;
            }
            std::thread::sleep(std::time::Duration::from_millis(50));
        }
        panic!("the file does not have every token");
    }

    #[test]
    fn tokens_end_by_themselves() {
        let tokens = Tokens::default();
        let (token, expires) = tokens.issue("a", "x", 1000).unwrap();
        assert_eq!(expires, 1000 + LIFETIME);
        assert_eq!(tokens.owner(&token, expires - 1).as_deref(), Some("a"));
        assert_eq!(tokens.owner(&token, expires), None);
        // Then the deployment is free again, for a PC that was off for long.
        assert!(tokens.issue("a", "y", expires - 1).is_none());
        assert!(tokens.issue("a", "y", expires).is_some());
        for i in 0..=MAX_RECORDS {
            tokens.issue(&format!("n{i}"), "x", expires + 1);
        }
        assert_eq!(tokens.records().len(), MAX_RECORDS);
    }
}
