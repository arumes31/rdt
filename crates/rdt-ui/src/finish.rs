//! Deployment finish summaries. At the end of a deployment the client posts its summary and log to
//! `POST /events/summary` with the event token. The server keeps them under
//! `Logs\Deployments\<id>` for at most [`MAX_RETENTION_DAYS`] days and answers with a viewer URL
//! `/finish/<id>?k=<key>`. The key works without the editor token; the server stores only its
//! SHA-256, so the URL is the only way in besides the token-protected `/api/finish` routes.

use std::path::{Path as FsPath, PathBuf};
use std::time::UNIX_EPOCH;

use axum::body::Body;
use axum::extract::{Path, Query, State};
use axum::http::{header, HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::Json;
use rdt_agent::util::{same_secret, sha256};
use serde::{Deserialize, Serialize};
use serde_json::{json, Map, Value};

use crate::monitor::now;
use crate::{ApiError, AppState};

pub const MAX_RETENTION_DAYS: u64 = 14;
/// The request carries the log as JSON text, which escaping can grow.
pub const UPLOAD_LIMIT: usize = 8 * 1024 * 1024;
const MAX_LOG: usize = 2 * 1024 * 1024;
const MAX_SUMMARY: usize = 256 * 1024;
/// At most this many kept summaries; a full store refuses uploads (507) instead of dropping one inside retention.
const MAX_STORED: usize = 5000;
/// `/api/finish` lists the newest this many, by folder time, so a refresh never reads every summary.
const LIST_MAX: usize = 500;
/// Links of repeated uploads of one run that stay valid, besides the first.
const MAX_KEYS: usize = 20;
const SUMMARY: &str = "summary.json";
const LOG: &str = "deployment.log";

/// `RDT_FINISH_RETENTION_DAYS` may shorten the retention, never lengthen it.
pub fn retention_days(setting: Option<&str>) -> u64 {
    setting
        .and_then(|value| value.trim().parse::<u64>().ok())
        .map_or(MAX_RETENTION_DAYS, |days| days.clamp(1, MAX_RETENTION_DAYS))
}

#[derive(Deserialize)]
pub struct Upload {
    summary: Map<String, Value>,
    #[serde(default)]
    log: String,
}

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct Stored {
    pub received: u64,
    key_hash: String,
    /// Of the links in the answers to repeated uploads. The first link stays valid.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    more_keys: Vec<String>,
    pub summary: Value,
}

impl Stored {
    fn opens(&self, key: &str) -> bool {
        let given = sha256(key.as_bytes());
        [&self.key_hash]
            .into_iter()
            .chain(&self.more_keys)
            .any(|hash| same_secret(hash, &given))
    }
}

#[derive(Deserialize)]
pub struct KeyQuery {
    #[serde(default)]
    k: String,
}

fn root(share: &FsPath) -> PathBuf {
    share.join("Logs").join("Deployments")
}

/// Only server-made ids name folders: 32 lowercase hex digits.
pub(crate) fn valid_id(id: &str) -> bool {
    id.len() == 32 && id.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
}

/// The ID for the run of a PC that sends the same `SubmissionId` with every try. A hash: nobody can choose
/// an ID, and a site or another deployment cannot reach the summary of this one. The field itself is taken
/// out, because every PC can read the summaries.
fn own_id(site: &str, summary: &mut Map<String, Value>) -> Option<String> {
    let submission = summary.remove("SubmissionId")?;
    let submission = submission.as_str().filter(|text| valid_id(text))?;
    let deployment = summary.get("UniqueId").and_then(Value::as_str).unwrap_or_default();
    let mut id = sha256(json!([site, deployment.trim(), submission]).to_string().as_bytes());
    id.truncate(32);
    Some(id)
}

/// The last `max` bytes of the log, cut at a character boundary.
fn tail(log: &str, max: usize) -> &str {
    if log.len() <= max {
        return log;
    }
    let mut start = log.len() - max;
    while !log.is_char_boundary(start) {
        start += 1;
    }
    &log[start..]
}

fn expired(received: u64, now: u64, days: u64) -> bool {
    now.saturating_sub(received) > days * 86_400
}

/// Our summary folders with their modified time.
fn folders(share: &FsPath) -> Vec<(String, std::fs::DirEntry)> {
    std::fs::read_dir(root(share))
        .into_iter()
        .flatten()
        .flatten()
        .filter_map(|entry| {
            let name = entry.file_name().to_string_lossy().into_owned();
            (valid_id(&name) && entry.file_type().is_ok_and(|t| t.is_dir())).then_some((name, entry))
        })
        .collect()
}

fn modified(entry: &std::fs::DirEntry) -> Option<u64> {
    let modified = entry.metadata().ok()?.modified().ok()?;
    Some(modified.duration_since(UNIX_EPOCH).ok()?.as_secs())
}

/// Store one upload; returns its id and viewer key, and whether it is new. One that is there already
/// (`own`, see [`own_id`]) stays as it is and gets another key. A store holding `cap` summaries refuses: only
/// the hourly purge deletes, so an upload never pays for a purge and never drops a summary inside retention.
fn store(
    share: &FsPath,
    own: Option<String>,
    upload: Upload,
    received: u64,
    cap: usize,
) -> std::io::Result<(String, String, bool)> {
    let id = own.unwrap_or_else(|| uuid::Uuid::new_v4().simple().to_string());
    let key = format!("{}{}", uuid::Uuid::new_v4().simple(), uuid::Uuid::new_v4().simple());
    let dir = root(share).join(&id);
    let known = read(share, &id);
    let new = known.is_none();
    let stored = match known {
        Some(mut stored) => {
            stored.more_keys.push(sha256(key.as_bytes()));
            let extra = stored.more_keys.len().saturating_sub(MAX_KEYS);
            stored.more_keys.drain(..extra);
            stored
        }
        None if folders(share).len() >= cap => {
            let text = format!("{cap} summaries are kept; the hourly purge makes room");
            return Err(std::io::Error::new(std::io::ErrorKind::StorageFull, text));
        }
        None => {
            crate::share::write_atomic(&dir.join(LOG), tail(&upload.log, MAX_LOG).as_bytes())?;
            Stored {
                received,
                key_hash: sha256(key.as_bytes()),
                more_keys: Vec::new(),
                summary: Value::Object(upload.summary),
            }
        }
    };
    crate::share::write_atomic(&dir.join(SUMMARY), &serde_json::to_vec_pretty(&stored)?)?;
    Ok((id, key, new))
}

fn too_large(summary: &Map<String, Value>) -> bool {
    serde_json::to_vec(summary).map_or(true, |s| s.len() > MAX_SUMMARY)
}

/// Keep an upload and tell everybody who waits for it. Returns the answer for the PC. Blocks.
fn keep(state: &AppState, site: &str, mut upload: Upload) -> std::io::Result<Value> {
    let own = own_id(site, &mut upload.summary);
    let summary = Value::Object(upload.summary.clone());
    let (id, key, new) = {
        let _lock = state.finish_lock.blocking_lock();
        store(state.share.root(), own, upload, now(), MAX_STORED)?
    };
    crate::driver_use::record(state, now(), &summary);
    if new {
        crate::history::finished(state, site, &id, now(), &summary);
        crate::labels::finished(state, &id);
    }
    Ok(json!({ "id": id, "url": format!("/finish/{id}?k={key}"), "days": state.finish_days }))
}

fn read(share: &FsPath, id: &str) -> Option<Stored> {
    if !valid_id(id) {
        return None;
    }
    serde_json::from_slice(&std::fs::read(root(share).join(id).join(SUMMARY)).ok()?).ok()
}

/// ID, time and summary of every kept run, for statistics that begin later than the runs.
pub(crate) fn kept(share: &FsPath) -> Vec<(String, u64, Value)> {
    folders(share)
        .into_iter()
        .filter_map(|(id, _)| read(share, &id).map(|stored| (id, stored.received.min(now()), stored.summary)))
        .collect()
}

/// Delete every stored summary older than `days`; returns how many went. Runs under the write lock.
pub fn purge(share: &FsPath, now: u64, days: u64) -> usize {
    let mut removed = 0;
    for (name, entry) in folders(share) {
        let mut summary = read(share, &name);
        // Received in the future (the clock went back): its age counts from now on.
        if let Some(stored) = summary.as_mut().filter(|s| s.received > now) {
            stored.received = now;
            if let Ok(bytes) = serde_json::to_vec_pretty(&stored) {
                let _ = crate::share::write_atomic(&entry.path().join(SUMMARY), &bytes);
            }
            continue;
        }
        // A folder without a readable summary ages by its own time.
        let received = summary.map(|s| s.received).or_else(|| modified(&entry));
        if received.is_some_and(|r| expired(r, now, days)) && std::fs::remove_dir_all(entry.path()).is_ok() {
            removed += 1;
        }
    }
    removed
}

/// Purge `Logs\Deployments\` under the finish-store lock (never blocking control-file writes).
pub(crate) async fn purge_locked(state: &AppState) {
    if state.read_only {
        return;
    }
    let lock = state.finish_lock.clone().lock_owned().await;
    let share = state.share.root().to_path_buf();
    let days = state.finish_days;
    let _ = tokio::task::spawn_blocking(move || {
        let _lock = lock;
        purge(&share, now(), days)
    })
    .await;
}

pub(crate) fn spawn_retention(state: AppState) {
    tokio::spawn(async move {
        // The first tick fires at once: start-up purges too.
        let mut tick = tokio::time::interval(std::time::Duration::from_secs(3600));
        loop {
            tick.tick().await;
            purge_locked(&state).await;
            crate::odj::purge(&state).await;
        }
    });
}

pub(crate) async fn upload(State(state): State<AppState>, headers: HeaderMap, body: Body) -> Response {
    // Authorize and check read-only mode before reading up to 8 MiB.
    let reporter = match crate::diagnostics::tokens::authorize(&state, &headers) {
        Ok(reporter) => reporter,
        Err(status) => return status.into_response(),
    };
    if let Err(error) = state.check_writable() {
        return error.into_response();
    }
    let Ok(bytes) = axum::body::to_bytes(body, UPLOAD_LIMIT).await else {
        return ApiError::new(StatusCode::PAYLOAD_TOO_LARGE, "upload too large").into_response();
    };
    let mut upload: Upload = match serde_json::from_slice(&bytes) {
        Ok(upload) => upload,
        Err(error) => return ApiError::new(StatusCode::BAD_REQUEST, error.to_string()).into_response(),
    };
    // Only this server says which site a run belongs to.
    upload.summary.remove("Site");
    if too_large(&upload.summary) {
        return ApiError::new(StatusCode::PAYLOAD_TOO_LARGE, "summary too large").into_response();
    }
    let text = |name: &str| upload.summary.get(name).and_then(Value::as_str).unwrap_or_default();
    let (deployment, result) = (text("UniqueId").to_owned(), text("Result").to_owned());
    let goes_on = upload.summary.get("CanFinish") == Some(&Value::Bool(true));
    if let Err(status) = reporter.may_report(&state, &deployment) {
        return status.into_response();
    }
    let server = state.clone();
    match tokio::task::spawn_blocking(move || keep(&server, "", upload)).await {
        Ok(Ok(answer)) => {
            if !goes_on {
                crate::diagnostics::tokens::finished(&state, &deployment, &result);
            }
            (StatusCode::CREATED, Json(answer)).into_response()
        }
        Ok(Err(error)) if error.kind() == std::io::ErrorKind::StorageFull => {
            ApiError::new(StatusCode::INSUFFICIENT_STORAGE, error.to_string()).into_response()
        }
        Ok(Err(error)) => ApiError::new(StatusCode::INTERNAL_SERVER_ERROR, error.to_string()).into_response(),
        Err(error) => ApiError::new(StatusCode::INTERNAL_SERVER_ERROR, error.to_string()).into_response(),
    }
}

/// A summary that came by way of a site agent. Blocks: not for the async runtime.
pub(crate) fn take(state: &AppState, site: &str, body: Value) -> Result<Value, (u16, String)> {
    if state.read_only {
        // It passes: the agent keeps the summary and sends it again.
        return Err((503, "the share is read-only".into()));
    }
    let mut upload: Upload = serde_json::from_value(body).map_err(|e| (400, e.to_string()))?;
    upload.summary.insert("Site".into(), site.into());
    if too_large(&upload.summary) {
        return Err((413, "summary too large".into()));
    }
    keep(state, site, upload).map_err(|error| match error.kind() {
        // The agent repeats what fails with 500 and more before everything behind it. A full store can stay
        // full for days, and must not hold up the reports of the site.
        std::io::ErrorKind::StorageFull => (413, error.to_string()),
        _ => (500, error.to_string()),
    })
}

/// Every kept run with its ID, newest first. Blocks.
pub(crate) fn newest(state: &AppState) -> Vec<(String, Stored)> {
    let (share, time) = (state.share.root(), now());
    let mut runs: Vec<(String, Stored)> = folders(share)
        .into_iter()
        .filter_map(|(id, _)| read(share, &id).map(|stored| (id, stored)))
        .filter(|(_, stored)| !expired(stored.received, time, state.finish_days))
        .collect();
    runs.sort_by_key(|(_, stored)| std::cmp::Reverse(stored.received));
    runs
}

/// A kept summary and its log; with `key`, only when the key matches, checked before the log is read.
pub(crate) async fn load(state: &AppState, id: String, key: Option<String>) -> Option<(Stored, String)> {
    let share = state.share.root().to_path_buf();
    let days = state.finish_days;
    tokio::task::spawn_blocking(move || {
        let stored = read(&share, &id).filter(|s| !expired(s.received, now(), days))?;
        if key.is_some_and(|key| !stored.opens(&key)) {
            return None;
        }
        let log = std::fs::read(root(&share).join(&id).join(LOG)).unwrap_or_default();
        Some((stored, String::from_utf8_lossy(&log).into_owned()))
    })
    .await
    .ok()
    .flatten()
}

fn page(state: &AppState, stored: &Stored, log: &str) -> Response {
    (
        [
            (header::CONTENT_TYPE, "text/html; charset=utf-8"),
            (header::CACHE_CONTROL, "no-store"),
        ],
        crate::finish_page::render(&stored.summary, log, state.finish_days, &state.link),
    )
        .into_response()
}

/// The client's finish screen. Unknown id and wrong key look the same.
pub(crate) async fn view(State(state): State<AppState>, Path(id): Path<String>, Query(q): Query<KeyQuery>) -> Response {
    match load(&state, id, Some(q.k)).await {
        Some((stored, log)) => page(&state, &stored, &log),
        _ => (
            StatusCode::NOT_FOUND,
            [(header::CACHE_CONTROL, "no-store")],
            "not found",
        )
            .into_response(),
    }
}

/// One kept summary with the time it came.
pub(crate) fn summary(share: &FsPath, id: &str) -> Option<(u64, Value)> {
    read(share, id).map(|stored| (stored.received, stored.summary))
}

/// Time and ID of the newest [`LIST_MAX`] summary folders.
fn newest_folders(share: &FsPath) -> Vec<(u64, String)> {
    let mut newest: Vec<(u64, String)> = folders(share)
        .into_iter()
        .map(|(id, entry)| (modified(&entry).unwrap_or(0), id))
        .collect();
    newest.sort_unstable_by_key(|a| std::cmp::Reverse(a.0));
    newest.truncate(LIST_MAX);
    newest
}

/// The newest kept summaries with the time they came, for reports over all deployments.
pub(crate) fn summaries(share: &FsPath) -> Vec<(u64, Value)> {
    let read = |(_, id): (u64, String)| read(share, &id).map(|stored| (stored.received, stored.summary));
    newest_folders(share).into_iter().filter_map(read).collect()
}

/// Behind the editor token: the same page for the monitoring view.
pub(crate) async fn admin_view(State(state): State<AppState>, Path(id): Path<String>) -> Response {
    match load(&state, id, None).await {
        Some((stored, log)) => page(&state, &stored, &log),
        None => ApiError::new(StatusCode::NOT_FOUND, "summary not found").into_response(),
    }
}

/// Summary and log as data, for scripts and the MCP server.
pub(crate) async fn data(State(state): State<AppState>, Path(id): Path<String>) -> Result<Json<Value>, ApiError> {
    let (stored, log) = load(&state, id, None)
        .await
        .ok_or_else(|| ApiError::new(StatusCode::NOT_FOUND, "summary not found"))?;
    Ok(Json(
        json!({ "received": stored.received, "summary": stored.summary, "log": log }),
    ))
}

/// A deployment that a technician finished later sends one summary for each part. It stays one row, the newest
/// part, which names the others in `earlier`.
fn join_continued(newest_first: impl Iterator<Item = Value>) -> Vec<Value> {
    let mut rows: Vec<Value> = Vec::new();
    let mut known = std::collections::HashMap::new();
    for part in newest_first {
        let key = ["site", "uniqueId", "started"].map(|name| part[name].as_str().unwrap_or_default().to_owned());
        if key[1].is_empty() || key[2].is_empty() {
            rows.push(part);
        } else if let Some(&at) = known.get(&key) {
            let row: &mut Value = &mut rows[at];
            match row["earlier"].as_array_mut() {
                Some(earlier) => earlier.push(part["id"].clone()),
                None => row["earlier"] = json!([part["id"]]),
            }
        } else {
            known.insert(key, rows.len());
            rows.push(part);
        }
    }
    rows
}

/// Stored summaries, newest first (at most [`LIST_MAX`]), for the monitoring view.
pub(crate) async fn list(State(state): State<AppState>) -> Json<Vec<Value>> {
    let share = state.share.root().to_path_buf();
    let days = state.finish_days;
    let cache = state.finish_cache.clone();
    let list = tokio::task::spawn_blocking(move || {
        let time = now();
        let newest = newest_folders(&share);
        let live: std::collections::HashSet<&str> = newest.iter().map(|(_, id)| id.as_str()).collect();
        let mut guard = cache.lock().unwrap_or_else(|e| e.into_inner());
        guard.retain(|id, _| live.contains(id.as_str()));
        let mut list: Vec<(u64, Value)> = newest
            .into_iter()
            .filter_map(|(mtime, id)| {
                let (received, value) = match guard.get(&id) {
                    Some((cached_mtime, entry)) if *cached_mtime == mtime => entry.clone()?,
                    _ => {
                        let entry = read(&share, &id).map(|s| {
                            let field =
                                |name: &str| s.summary.get(name).and_then(Value::as_str).unwrap_or("").to_owned();
                            let num = |name: &str| {
                                s.summary.get(name).and_then(|v| {
                                    v.as_u64()
                                        .or_else(|| v.as_str().and_then(|t| t.trim().parse::<u64>().ok()))
                                })
                            };
                            let steps = s.summary.get("Steps").and_then(Value::as_array);
                            let step_sum: u64 = steps
                                .into_iter()
                                .flatten()
                                .filter_map(|st| st.get("Seconds").and_then(Value::as_u64))
                                .sum();
                            let active_seconds = num("ActiveSeconds").filter(|&n| n > 0).unwrap_or(step_sum);
                            let top_step = steps
                                .into_iter()
                                .flatten()
                                .filter_map(|st| {
                                    let sec = st.get("Seconds").and_then(Value::as_u64).filter(|&n| n > 0)?;
                                    let name = st.get("Name").and_then(Value::as_str).unwrap_or("");
                                    Some((sec, name.to_owned()))
                                })
                                .max_by_key(|(sec, _)| *sec)
                                .map(|(seconds, name)| json!({ "name": name, "seconds": seconds }));
                            // How long each application took, for the estimates in the catalog.
                            let installs: Vec<Value> = steps
                                .into_iter()
                                .flatten()
                                .filter_map(|st| {
                                    let name = st.get("Name").and_then(Value::as_str)?.strip_prefix("Install ")?;
                                    let sec = st.get("Seconds").and_then(Value::as_u64).filter(|&n| n > 0)?;
                                    Some(json!({ "name": name, "seconds": sec }))
                                })
                                .collect();
                            (
                                s.received,
                                json!({
                                    "id": id,
                                    "received": s.received,
                                    "uniqueId": field("UniqueId"),
                                    "computerName": field("ComputerName"),
                                    "site": field("Site"),
                                    "taskSequence": field("TaskSequence"),
                                    "operatingSystem": field("OperatingSystem"),
                                    "result": field("Result"),
                                    "started": field("Started"),
                                    "canFinish": s.summary.get("CanFinish") == Some(&Value::Bool(true)),
                                    "activeSeconds": active_seconds,
                                    "timingBreakdown": field("TimingBreakdown"),
                                    "warnings": num("Warnings").unwrap_or(0),
                                    "errors": num("Errors").unwrap_or(0),
                                    "topStep": top_step,
                                    "installs": installs,
                                    "failure": crate::finish_page::failure(&s.summary),
                                }),
                            )
                        });
                        guard.insert(id, (mtime, entry.clone()));
                        entry?
                    }
                };
                (!expired(received, time, days)).then_some((received, value))
            })
            .collect();
        list.sort_by_key(|a| std::cmp::Reverse(a.0));
        join_continued(list.into_iter().map(|(_, v)| v))
    })
    .await
    .unwrap_or_default();
    Json(list)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::share::Share;
    use axum::body::Body;
    use axum::extract::Request;
    use tower::ServiceExt;

    fn state(dir: &FsPath) -> AppState {
        let mut state = AppState::new(Share::new(dir).unwrap(), Some("editor".into()), false);
        state.event_token = Some("reporter".into());
        state
    }

    fn post(token: &str, body: &Value) -> Request {
        raw(Some(token), body.to_string().into_bytes())
    }

    fn raw(token: Option<&str>, body: Vec<u8>) -> Request {
        let request = Request::post("/events/summary").header("Content-Type", "application/json");
        let request = match token {
            Some(token) => request.header("Authorization", format!("Bearer {token}")),
            None => request,
        };
        request.body(Body::from(body)).unwrap()
    }

    async fn answer(app: &axum::Router, request: Request) -> (StatusCode, String) {
        let response = app.clone().oneshot(request).await.unwrap();
        (response.status(), text(response).await)
    }

    async fn text(response: Response) -> String {
        let bytes = axum::body::to_bytes(response.into_body(), usize::MAX).await.unwrap();
        String::from_utf8(bytes.to_vec()).unwrap()
    }

    fn hostile() -> Value {
        json!({
            "summary": { "UniqueId": "{0F}", "ComputerName": "<script>alert(1)</script>", "Result": "Success",
                "TaskSequence": "Win11 \"x\" & y", "Steps": [{ "Name": "<img src=x onerror=alert(1)>", "Status": "done", "Seconds": 75 }],
                "Applications": [{ "Name": "App<b>", "Status": "failed" }] },
            "log": "2026-12-18 10:00:00 [INFO] start\n2026-12-18 10:00:01 [ERROR] </pre><script>bad()</script>\n"
        })
    }

    #[test]
    fn a_deployment_finished_later_stays_one_row() {
        let part = |id: &str, unique: &str, started: &str| json!({ "id": id, "site": "", "uniqueId": unique, "started": started });
        let rows = join_continued(
            [
                part("d", "{1}", "t"),
                part("c", "{2}", "t"),
                part("b", "{1}", "t"),
                part("a", "{1}", "t"),
                part("x", "{1}", "before"),
                part("y", "", ""),
                part("z", "", ""),
            ]
            .into_iter(),
        );
        let ids: Vec<&str> = rows.iter().map(|r| r["id"].as_str().unwrap()).collect();
        assert_eq!(ids, ["d", "c", "x", "y", "z"]);
        assert_eq!(rows[0]["earlier"], json!(["b", "a"]));
    }

    #[tokio::test]
    async fn upload_needs_the_event_token_and_the_key_opens_only_its_page() {
        let dir = tempfile::tempdir().unwrap();
        let app = crate::router(state(dir.path()));
        for token in ["editor", "wrong"] {
            let status = app.clone().oneshot(post(token, &hostile())).await.unwrap().status();
            assert_eq!(status, StatusCode::UNAUTHORIZED, "{token}");
        }
        let mut no_token = state(dir.path());
        no_token.event_token = None;
        let status = crate::router(no_token)
            .oneshot(post("reporter", &hostile()))
            .await
            .unwrap()
            .status();
        assert_eq!(
            status,
            StatusCode::NOT_FOUND,
            "no event token configured: no upload route"
        );

        let response = app.clone().oneshot(post("reporter", &hostile())).await.unwrap();
        assert_eq!(response.status(), StatusCode::CREATED);
        let created: Value = serde_json::from_str(&text(response).await).unwrap();
        let url = created["url"].as_str().unwrap().to_owned();
        let id = created["id"].as_str().unwrap();
        assert!(url.starts_with(&format!("/finish/{id}?k=")) && url.len() == "/finish/?k=".len() + 32 + 64);
        let saved = std::fs::read_to_string(dir.path().join("Logs/Deployments").join(id).join(SUMMARY)).unwrap();
        assert!(
            !saved.contains(url.split("k=").nth(1).unwrap()),
            "only the key hash is stored"
        );

        let response = app
            .clone()
            .oneshot(Request::get(&url).body(Body::empty()).unwrap())
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::OK);
        assert_eq!(response.headers()[header::CACHE_CONTROL], "no-store");
        let html = text(response).await;
        assert!(html.contains("&lt;script&gt;alert(1)&lt;/script&gt;") && !html.contains("<script"));
        assert!(
            !html.contains("<img src=x") && html.contains("App&lt;b&gt;") && html.contains("&quot;x&quot; &amp; y")
        );
        assert!(html.contains("&lt;/pre&gt;&lt;script&gt;bad()") && html.contains("1:15"));

        let last = if url.ends_with('0') { '1' } else { '0' };
        let wrong = format!("{}{last}", &url[..url.len() - 1]);
        for path in [
            wrong.as_str(),
            &url[..url.find('?').unwrap()],
            "/finish/00000000000000000000000000000000?k=x",
            "/finish/..?k=x",
        ] {
            let response = app
                .clone()
                .oneshot(Request::get(path).body(Body::empty()).unwrap())
                .await
                .unwrap();
            assert_eq!(response.status(), StatusCode::NOT_FOUND, "{path}");
        }

        let admin = |path: String, token: &str| {
            Request::get(path)
                .header("Authorization", format!("Bearer {token}"))
                .body(Body::empty())
                .unwrap()
        };
        let list = text(
            app.clone()
                .oneshot(admin("/api/finish".into(), "editor"))
                .await
                .unwrap(),
        )
        .await;
        assert!(list.contains(id) && list.contains("\"uniqueId\":\"{0F}\"") && !list.contains("keyHash"));
        let parsed: Vec<Value> = serde_json::from_str(&list).unwrap();
        assert_eq!(parsed[0]["activeSeconds"], 75);
        assert_eq!(parsed[0]["topStep"]["seconds"], 75);
        assert_eq!(parsed[0]["warnings"], 0);
        assert_eq!(parsed[0]["errors"], 0);
        let status = app
            .clone()
            .oneshot(admin(format!("/api/finish/{id}"), "reporter"))
            .await
            .unwrap()
            .status();
        assert_eq!(status, StatusCode::UNAUTHORIZED, "the event token is no editor token");
        let response = app.oneshot(admin(format!("/api/finish/{id}"), "editor")).await.unwrap();
        assert_eq!(response.status(), StatusCode::OK);
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn a_run_that_is_sent_twice_is_kept_once_and_both_links_work() {
        let (share, folder) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
        let server = crate::history::tests::serve(share.path(), folder.path());
        let app = crate::router(server.clone());
        let submission = "0123456789abcdef".repeat(2);
        let body = |unique: &str, submission: &str| json!({ "summary": { "UniqueId": unique, "SubmissionId": submission, "Site": "Branch", "Result": "Success" }, "log": "x" });
        let open = |link: &str| {
            let request = Request::get(link).body(Body::empty()).unwrap();
            let app = app.clone();
            async move { app.oneshot(request).await.unwrap().status() }
        };
        let mut links = Vec::new();
        for (unique, submission) in [
            ("{1}", submission.as_str()),
            ("{1}", &submission),
            // Another deployment cannot reach that run, and what is no such ID counts as none.
            ("{2}", &submission),
            ("{3}", "../../x"),
            ("{3}", "../../x"),
        ] {
            let (status, answer) = answer(&app, post("reporter", &body(unique, submission))).await;
            assert_eq!(status, StatusCode::CREATED);
            let answer: Value = serde_json::from_str(&answer).unwrap();
            links.push(answer["url"].as_str().unwrap().to_owned());
        }
        assert!(links[0] != links[1] && links[0][..40] == links[1][..40]);
        for link in &links {
            assert_eq!(open(link).await, StatusCode::OK, "{link}");
        }
        // The same through a site is a run of that site, and once as well.
        let (first, second) = tokio::task::spawn_blocking({
            let (server, body) = (server.clone(), body("{1}", &submission));
            move || {
                let send = || take(&server, "Lab", body.clone()).unwrap();
                (send(), send())
            }
        })
        .await
        .unwrap();
        assert!(first["id"] == second["id"] && !links[0].contains(first["id"].as_str().unwrap()));
        assert_eq!(folders(share.path()).len(), 5);
        crate::history::stop(&server);
        let runs = server.history.as_ref().unwrap().runs(0).unwrap();
        assert_eq!(
            runs.iter().filter(|run| run.deployment == "{1}").count(),
            2,
            "one of each site"
        );
        for (_, summary) in summaries(share.path()) {
            assert!(summary.get("SubmissionId").is_none(), "every PC can read the summaries");
            let site = summary.get("Site").and_then(Value::as_str).unwrap_or_default();
            assert!(matches!(site, "" | "Lab"), "a PC cannot name a site: {site}");
        }
    }

    #[test]
    fn a_full_store_does_not_hold_up_the_reports_of_a_site() {
        let dir = tempfile::tempdir().unwrap();
        let state = state(dir.path());
        for _ in 0..MAX_STORED {
            std::fs::create_dir_all(root(dir.path()).join(uuid::Uuid::new_v4().simple().to_string())).unwrap();
        }
        let (status, text) = take(&state, "Lab", json!({ "summary": {} })).unwrap_err();
        // An agent drops what is refused with less than 500, and goes on with the next report.
        assert!(status == 413 && text.contains("5000 summaries"), "{status} {text}");
    }

    #[tokio::test]
    async fn the_log_is_capped_and_a_read_only_share_refuses_uploads() {
        let dir = tempfile::tempdir().unwrap();
        let mut body = hostile();
        body["log"] = Value::String(format!("{}{}", "\u{e9}".repeat(MAX_LOG), "last line"));
        let response = crate::router(state(dir.path()))
            .oneshot(post("reporter", &body))
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::CREATED);
        let created: Value = serde_json::from_str(&text(response).await).unwrap();
        let log = std::fs::read(root(dir.path()).join(created["id"].as_str().unwrap()).join(LOG)).unwrap();
        assert!(log.len() <= MAX_LOG && std::str::from_utf8(&log).unwrap().ends_with("last line"));

        let mut locked = state(dir.path());
        locked.read_only = true;
        assert_eq!(take(&locked, "Branch", hostile()).unwrap_err().0, 503);
        let status = crate::router(locked)
            .oneshot(post("reporter", &hostile()))
            .await
            .unwrap()
            .status();
        assert_eq!(status, StatusCode::FORBIDDEN);
    }

    #[test]
    fn retention_removes_entries_past_the_limit_and_never_exceeds_fourteen_days() {
        let dir = tempfile::tempdir().unwrap();
        let upload = || Upload {
            summary: Map::new(),
            log: String::new(),
        };
        let day = 86_400;
        let t = 100 * day;
        let (old, ..) = store(dir.path(), None, upload(), t - 15 * day, MAX_STORED).unwrap();
        let (recent, ..) = store(dir.path(), None, upload(), t - 13 * day, MAX_STORED).unwrap();
        std::fs::create_dir_all(root(dir.path()).join("not-ours")).unwrap();
        assert_eq!(purge(dir.path(), t, MAX_RETENTION_DAYS), 1);
        assert!(!root(dir.path()).join(old).exists() && root(dir.path()).join(&recent).exists());
        assert!(
            root(dir.path()).join("not-ours").exists(),
            "only summary folders are purged"
        );
        assert_eq!(purge(dir.path(), t, 7), 1);
        assert_eq!(retention_days(None), 14);
        assert_eq!(retention_days(Some("30")), 14);
        assert_eq!(retention_days(Some("3")), 3);
        assert_eq!(retention_days(Some("0")), 1);
        assert_eq!(tail("ab\u{e9}cd", 3), "cd");
    }

    fn empty() -> Upload {
        Upload {
            summary: Map::new(),
            log: String::new(),
        }
    }

    #[tokio::test]
    async fn without_the_token_the_body_is_never_read() {
        let dir = tempfile::tempdir().unwrap();
        let app = crate::router(state(dir.path()));
        let malformed = b"{not json".to_vec();
        let oversized = vec![b'x'; UPLOAD_LIMIT + 1];
        for token in [None, Some("wrong")] {
            let unauthorized = answer(&app, post(token.unwrap_or("wrong"), &hostile())).await;
            assert_eq!(unauthorized.0, StatusCode::UNAUTHORIZED);
            for body in [malformed.clone(), oversized.clone()] {
                assert_eq!(answer(&app, raw(token, body)).await, unauthorized, "{token:?}");
            }
        }
        let mut no_token = state(dir.path());
        no_token.event_token = None;
        let app = crate::router(no_token);
        let missing = answer(&app, post("reporter", &hostile())).await;
        assert_eq!(missing.0, StatusCode::NOT_FOUND);
        assert_eq!(answer(&app, raw(Some("reporter"), malformed)).await, missing);
        assert_eq!(answer(&app, raw(Some("reporter"), oversized)).await, missing);
    }

    #[tokio::test]
    async fn an_authorized_upload_is_checked_for_size_and_json() {
        let dir = tempfile::tempdir().unwrap();
        let app = crate::router(state(dir.path()));
        let status = |r: (StatusCode, String)| r.0;
        assert_eq!(
            status(answer(&app, raw(Some("reporter"), b"{not json".to_vec())).await),
            StatusCode::BAD_REQUEST
        );
        let too_big = vec![b' '; UPLOAD_LIMIT + 1];
        assert_eq!(
            status(answer(&app, raw(Some("reporter"), too_big)).await),
            StatusCode::PAYLOAD_TOO_LARGE
        );
        let mut body = hostile();
        body["summary"]["Message"] = Value::String("m".repeat(MAX_SUMMARY));
        assert_eq!(
            status(answer(&app, post("reporter", &body)).await),
            StatusCode::PAYLOAD_TOO_LARGE
        );
        assert!(folders(dir.path()).is_empty(), "nothing refused is stored");
    }

    #[tokio::test]
    async fn an_expired_summary_is_gone_before_it_is_purged() {
        let dir = tempfile::tempdir().unwrap();
        let app = crate::router(state(dir.path()));
        let (id, key, _) = store(dir.path(), None, empty(), now() - 15 * 86_400, MAX_STORED).unwrap();
        let get = |path: String| {
            Request::get(path)
                .header("Authorization", "Bearer editor")
                .body(Body::empty())
                .unwrap()
        };
        assert_eq!(
            answer(&app, get(format!("/finish/{id}?k={key}"))).await.0,
            StatusCode::NOT_FOUND
        );
        assert_eq!(
            answer(&app, get(format!("/api/finish/{id}"))).await.0,
            StatusCode::NOT_FOUND
        );
        assert!(!answer(&app, get("/api/finish".into())).await.1.contains(&id));
        assert!(
            root(dir.path()).join(&id).exists(),
            "the hourly purge removes it, not the read"
        );
    }

    #[test]
    fn a_full_store_refuses_and_never_drops_a_kept_summary() {
        let dir = tempfile::tempdir().unwrap();
        let t = 100 * 86_400;
        let (old, ..) = store(dir.path(), None, empty(), t - 15 * 86_400, 2).unwrap();
        let (kept, ..) = store(dir.path(), None, empty(), t, 2).unwrap();
        let full = store(dir.path(), None, empty(), t, 2).unwrap_err();
        assert_eq!(full.kind(), std::io::ErrorKind::StorageFull);
        assert!(root(dir.path()).join(&old).exists() && root(dir.path()).join(&kept).exists());
        assert_eq!(purge(dir.path(), t, 14), 1, "the hourly purge makes room");
        store(dir.path(), None, empty(), t, 2).expect("room after the purge");
        assert!(root(dir.path()).join(kept).exists());
    }

    #[test]
    fn purge_ages_broken_folders_by_their_time_and_future_summaries_from_now() {
        let dir = tempfile::tempdir().unwrap();
        let day = 86_400;
        for (id, summary) in [("a".repeat(32), None), ("b".repeat(32), Some("{broken"))] {
            let folder = root(dir.path()).join(id);
            std::fs::create_dir_all(&folder).unwrap();
            if let Some(text) = summary {
                std::fs::write(folder.join(SUMMARY), text).unwrap();
            }
        }
        assert_eq!(purge(dir.path(), now(), 14), 0);
        assert_eq!(
            purge(dir.path(), now() + 15 * day, 14),
            2,
            "no readable summary: the folder time counts"
        );

        let t = 100 * day;
        let (future, ..) = store(dir.path(), None, empty(), t + 30 * day, MAX_STORED).unwrap();
        assert_eq!(purge(dir.path(), t, 14), 0);
        assert_eq!(
            read(dir.path(), &future).unwrap().received,
            t,
            "a future time becomes now"
        );
        assert_eq!(purge(dir.path(), t + 15 * day, 14), 1);
    }
}
