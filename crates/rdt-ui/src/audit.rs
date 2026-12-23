//! Role-based access control (`RDT_TECH_TOKEN`) and persistent change audit log
//! (`Logs\audit.jsonl`).
//!
//! Middleware layered inside `Router::nest("/api", api)` observes paths with the
//! `/api` prefix stripped (e.g. `"/machines"`, `"/settings/customsettings"`).

use std::fs::{self, OpenOptions};
use std::io::{self, Write};
use std::path::Path as FsPath;
use std::time::{SystemTime, UNIX_EPOCH};

use axum::extract::{Request, State};
use axum::http::{Method, StatusCode};
use axum::middleware::Next;
use axum::response::Response;
use axum::Json;
use serde::{Deserialize, Serialize};

use crate::AppState;

const AUDIT_REL: &str = "Logs/audit.jsonl";
const AUDIT_PREV_REL: &str = "Logs/audit.jsonl.1";
const MAX_AUDIT_BYTES: u64 = 2 * 1024 * 1024;
const MAX_LIST: usize = 200;
/// Entries of site agents tell what they read. They are no changes to the share.
const AGENT: &str = "agent";

/// Authenticated API caller role.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Role {
    Admin,
    Technician,
}

/// Whose token it was, also while an admin looks at the console as a technician.
#[derive(Clone, Copy)]
pub(crate) struct Actor(pub Role);

impl Role {
    pub fn as_str(self) -> &'static str {
        match self {
            Role::Admin => "admin",
            Role::Technician => "technician",
        }
    }
}

/// One recorded state-changing API call (never includes headers, tokens, or bodies).
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct AuditEntry {
    pub time: u64,
    pub role: String,
    pub method: String,
    pub path: String,
    pub status: u16,
}

impl AuditEntry {
    /// Something a site agent did, which is no API call.
    pub(crate) fn agent(site: &str, action: &str) -> Self {
        AuditEntry {
            time: now(),
            role: AGENT.into(),
            method: site.into(),
            path: action.into(),
            status: 200,
        }
    }
}

/// Check whether a technician bearer token may invoke `(method, stripped_api_path)`.
pub fn technician_allowed(method: &Method, api_path: &str) -> bool {
    match *method {
        Method::GET | Method::HEAD => {
            api_path != "/audit"
                && api_path != "/server"
                && !api_path.starts_with("/jobs")
                && !api_path.starts_with("/server/")
                && api_path != "/boot"
                && !api_path.starts_with("/boot/")
                && !api_path.starts_with("/audit/")
                && api_path != "/passwords"
                && api_path != "/settings"
                && api_path != "/versions"
                && !api_path.starts_with("/versions/")
                && api_path != "/uploads"
                && !api_path.starts_with("/uploads/")
                && !api_path.starts_with("/settings/")
                && !api_path.starts_with("/tools/")
        }
        // Undo takes back a change of the same caller: its ID is only known to who made it.
        Method::POST => {
            matches!(
                api_path,
                "/machines" | "/machines/import" | "/ops/models" | "/ops/models/remove" | "/labels/print"
            ) || api_path.starts_with("/undo/")
        }
        Method::PUT => api_path.starts_with("/machines/"),
        Method::DELETE => api_path.starts_with("/machines/") || api_path.starts_with("/monitoring/"),
        _ => false,
    }
}

fn now() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |d| d.as_secs())
}

/// Append one audit record to `<share>/Logs/audit.jsonl`, rotating at 2 MiB.
pub fn append(share: &FsPath, entry: &AuditEntry) -> io::Result<()> {
    rdt_share::mutation::ensure_plain(share, FsPath::new(AUDIT_REL))?;
    rdt_share::mutation::ensure_plain(share, FsPath::new(AUDIT_PREV_REL))?;
    let path = share.join("Logs").join("audit.jsonl");
    let prev = share.join("Logs").join("audit.jsonl.1");
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)?;
    }
    if fs::metadata(&path).is_ok_and(|m| m.len() >= MAX_AUDIT_BYTES) {
        let _ = fs::rename(&path, &prev);
    }
    let mut line = serde_json::to_string(entry).map_err(io::Error::other)?;
    line.push('\n');
    let mut file = OpenOptions::new().create(true).append(true).open(&path)?;
    file.write_all(line.as_bytes())?;
    file.flush()
}

/// Return up to `limit` (clamped `<= 200`) newest audit entries, newest first.
pub fn recent(share: &FsPath, limit: usize) -> Vec<AuditEntry> {
    let cap = limit.min(MAX_LIST);
    if cap == 0 {
        return Vec::new();
    }
    let mut entries = Vec::new();
    for rel in [AUDIT_REL, AUDIT_PREV_REL] {
        if entries.len() >= cap {
            break;
        }
        let Ok(text) = fs::read_to_string(share.join(rel)) else {
            continue;
        };
        for line in text.lines().rev() {
            if entries.len() >= cap {
                break;
            }
            if let Ok(entry) = serde_json::from_str::<AuditEntry>(line) {
                entries.push(entry);
            }
        }
    }
    entries
}

/// The newest change that went through, from the end of the log only.
pub(crate) fn last_change(share: &FsPath) -> Option<AuditEntry> {
    use io::{Read, Seek, SeekFrom};
    const TAIL: u64 = 8 * 1024;
    let mut file = fs::File::open(share.join(AUDIT_REL)).ok()?;
    let start = file.metadata().ok()?.len().saturating_sub(TAIL);
    file.seek(SeekFrom::Start(start)).ok()?;
    let mut bytes = Vec::new();
    file.take(TAIL).read_to_end(&mut bytes).ok()?;
    String::from_utf8_lossy(&bytes)
        .lines()
        .rev()
        .filter_map(|line| serde_json::from_str::<AuditEntry>(line).ok())
        .find(|entry| entry.status < 400 && entry.role != AGENT)
}

pub(crate) async fn middleware(State(state): State<AppState>, request: Request, next: Next) -> Response {
    let method = request.method().clone();
    let api_path = request.uri().path().to_string();
    let role = request.extensions().get::<Actor>().map_or(Role::Admin, |actor| actor.0);
    let response = next.run(request).await;
    // Mouse and keyboard of a remote session: its start is recorded.
    let input = api_path.starts_with("/monitoring/") && api_path.ends_with("/input");
    // Pieces of an upload: its start and its publication are recorded.
    let piece = api_path.starts_with("/uploads/") && api_path.contains("/files/");
    let should_log = !input
        && !piece
        && !matches!(api_path.as_str(), "/settings/simulate" | "/labels/preview")
        && response.status() != StatusCode::UNAUTHORIZED;
    if should_log {
        record(&state, role, &method, &api_path, response.status()).await;
    }
    response
}

/// Append one call. `require_token` uses it too, for changes it refuses a technician.
pub(crate) async fn record(state: &AppState, role: Role, method: &Method, api_path: &str, status: StatusCode) {
    if state.read_only || !matches!(*method, Method::POST | Method::PUT | Method::DELETE) {
        return;
    }
    let entry = AuditEntry {
        time: now(),
        role: role.as_str().to_string(),
        method: method.to_string(),
        path: format!("/api{api_path}"),
        status: status.as_u16(),
    };
    let lock = state.audit_lock.clone().lock_owned().await;
    let share = state.share.root().to_path_buf();
    let _ = tokio::task::spawn_blocking(move || {
        let _lock = lock;
        let _ = append(&share, &entry);
    })
    .await;
}

pub(crate) async fn list(State(state): State<AppState>) -> Json<Vec<AuditEntry>> {
    let share = state.share.root().to_path_buf();
    let entries = tokio::task::spawn_blocking(move || recent(&share, MAX_LIST))
        .await
        .unwrap_or_default();
    Json(entries)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn technician_rbac_matrix() {
        assert!(technician_allowed(&Method::GET, "/state"));
        assert!(technician_allowed(&Method::GET, "/machines"));
        assert!(technician_allowed(&Method::GET, "/machines/export.csv"));
        assert!(technician_allowed(&Method::GET, "/ops/status"));
        assert!(technician_allowed(&Method::GET, "/autopilot/all.csv"));
        assert!(technician_allowed(&Method::GET, "/finish"));
        assert!(technician_allowed(&Method::GET, "/status"));
        assert!(technician_allowed(&Method::POST, "/undo/some-id"));
        assert!(!technician_allowed(&Method::GET, "/server"));
        assert!(!technician_allowed(&Method::GET, "/server/alerts"));
        assert!(!technician_allowed(&Method::PUT, "/server"));
        assert!(!technician_allowed(&Method::POST, "/server/webhook-test"));
        assert!(!technician_allowed(&Method::POST, "/applications/remove"));
        assert!(!technician_allowed(&Method::POST, "/applications/sequences"));
        assert!(technician_allowed(&Method::GET, "/driver-packs/report"));
        assert!(!technician_allowed(&Method::POST, "/driver-packs/update"));
        assert!(!technician_allowed(&Method::POST, "/driver-packs/remove"));
        assert!(technician_allowed(&Method::POST, "/labels/print"));
        assert!(!technician_allowed(&Method::PUT, "/labels"));
        assert!(!technician_allowed(&Method::POST, "/applications/pins"));
        assert!(!technician_allowed(&Method::POST, "/winget/cache"));
        assert!(!technician_allowed(&Method::GET, "/jobs"));
        assert!(!technician_allowed(&Method::PUT, "/jobs/drivers"));
        assert!(!technician_allowed(&Method::GET, "/audit"));
        assert!(!technician_allowed(&Method::GET, "/audit/recent"));
        assert!(!technician_allowed(&Method::GET, "/tools/jobs/doctor"));
        assert!(!technician_allowed(&Method::POST, "/tools/jobs/backup"));
        assert!(technician_allowed(&Method::GET, "/task-sequences/WIN11/lint"));
        assert!(!technician_allowed(&Method::PUT, "/task-sequences/WIN11/lint"));
        assert!(!technician_allowed(&Method::GET, "/versions"));
        assert!(!technician_allowed(&Method::GET, "/versions/1"));
        assert!(!technician_allowed(&Method::GET, "/uploads"));
        assert!(!technician_allowed(&Method::PUT, "/uploads/1/files/0"));
        assert!(!technician_allowed(&Method::POST, "/versions/1/restore"));
        assert!(!technician_allowed(&Method::GET, "/settings"));
        assert!(!technician_allowed(&Method::GET, "/settings/customsettings"));
        assert!(!technician_allowed(&Method::GET, "/settings/bootstrap"));
        assert!(!technician_allowed(&Method::GET, "/passwords"));
        assert!(!technician_allowed(&Method::PUT, "/passwords"));

        assert!(technician_allowed(&Method::POST, "/machines"));
        assert!(technician_allowed(&Method::POST, "/machines/import"));
        assert!(technician_allowed(&Method::POST, "/ops/models"));
        assert!(technician_allowed(&Method::POST, "/ops/models/remove"));
        assert!(!technician_allowed(&Method::POST, "/settings/simulate"));
        assert!(!technician_allowed(&Method::POST, "/task-sequences"));
        assert!(!technician_allowed(&Method::POST, "/applications"));
        assert!(!technician_allowed(&Method::POST, "/os-import"));

        assert!(technician_allowed(&Method::PUT, "/machines/{abc}"));
        assert!(!technician_allowed(&Method::PUT, "/settings/customsettings"));
        assert!(!technician_allowed(&Method::PUT, "/task-sequences/WIN11"));

        assert!(technician_allowed(&Method::DELETE, "/machines/{abc}"));
        assert!(technician_allowed(&Method::DELETE, "/monitoring/id1"));
        assert!(!technician_allowed(&Method::DELETE, "/task-sequences/WIN11"));
        assert!(!technician_allowed(&Method::DELETE, "/applications/{abc}"));
    }

    #[test]
    fn append_rotates_and_recent_returns_newest_first() {
        let dir = tempfile::tempdir().unwrap();
        let make = |i: u64| AuditEntry {
            time: i,
            role: "technician".into(),
            method: "POST".into(),
            path: format!("/api/machines/{i}"),
            status: 200,
        };
        append(dir.path(), &make(1)).unwrap();
        append(dir.path(), &make(2)).unwrap();
        let mut refused = make(3);
        refused.status = 403;
        append(dir.path(), &refused).unwrap();
        assert_eq!(
            last_change(dir.path()).unwrap().time,
            2,
            "a refused call changed nothing"
        );
        fs::write(dir.path().join(AUDIT_REL), "").unwrap();
        append(dir.path(), &make(1)).unwrap();
        append(dir.path(), &make(2)).unwrap();
        let got = recent(dir.path(), 10);
        assert_eq!(got.len(), 2);
        assert_eq!(got[0].time, 2);
        assert_eq!(got[1].time, 1);

        // Force rotation by pre-filling audit.jsonl past MAX_AUDIT_BYTES.
        fs::write(dir.path().join(AUDIT_REL), vec![b' '; MAX_AUDIT_BYTES as usize]).unwrap();
        append(dir.path(), &make(3)).unwrap();
        assert!(dir.path().join(AUDIT_PREV_REL).is_file());
        let after = recent(dir.path(), 5);
        assert_eq!(after.len(), 1);
        assert_eq!(after[0].time, 3);
    }
}
