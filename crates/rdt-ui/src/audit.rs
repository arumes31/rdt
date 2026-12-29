//! Role-based access control (`RDT_TECH_TOKEN`) and persistent change audit log
//! (`Logs\audit.jsonl`).
//!
//! Middleware layered inside `Router::nest("/api", api)` observes paths with the
//! `/api` prefix stripped (e.g. `"/machines"`, `"/settings/customsettings"`).

use std::fs::{self, OpenOptions};
use std::io::{self, Write};
use std::path::Path as FsPath;

use axum::extract::{Request, State};
use axum::http::{Method, StatusCode};
use axum::middleware::Next;
use axum::response::Response;
use axum::Json;
use serde::{Deserialize, Serialize};

use crate::monitor::now;
use crate::AppState;

/// The log and the one before it, for what people do.
const PEOPLE: [&str; 2] = ["Logs/audit.jsonl", "Logs/audit.jsonl.1"];
/// The same for PCs and site agents: a hundred PCs that fetch their passwords must not push out who
/// changed the share.
const PCS: [&str; 2] = ["Logs/audit-pcs.jsonl", "Logs/audit-pcs.jsonl.1"];
const MAX_AUDIT_BYTES: u64 = 2 * 1024 * 1024;
/// Entries of each of the two kinds in an answer.
const MAX_LIST: usize = 200;
/// Role of PCs and site agents.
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
    /// Something that is no API call. `role`: `None` for a PC or a site agent.
    pub(crate) fn note(role: Option<Role>, site: &str, action: &str) -> Self {
        AuditEntry {
            time: now(),
            role: role.map_or(AGENT, Role::as_str).into(),
            method: site.into(),
            path: action.into(),
            status: 200,
        }
    }

    /// Names a change without telling what it was. Open pages learn from it that somebody else changed something.
    pub(crate) fn mark(&self) -> String {
        rdt_agent::util::sha256(format!("{} {} {}", self.time, self.method, self.path).as_bytes())[..12].to_string()
    }
}

/// The mark of a change, for the page that made it. The status has the one of the newest change.
pub(crate) const CHANGE_HEADER: &str = "x-rdt-change";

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

/// Append one audit record to the log of its kind, rotating at 2 MiB.
pub fn append(share: &FsPath, entry: &AuditEntry) -> io::Result<()> {
    let files = if entry.role == AGENT { PCS } else { PEOPLE };
    for file in files {
        rdt_share::mutation::ensure_plain(share, FsPath::new(file))?;
    }
    let [path, prev] = files.map(|file| share.join(file));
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

/// The newest entries, newest first: up to `limit` (clamped `<= 200`) of people, and as many of PCs and
/// site agents.
pub fn recent(share: &FsPath, limit: usize) -> Vec<AuditEntry> {
    let limit = limit.min(MAX_LIST);
    let newest = |files: &[&str], agent: bool| -> Vec<AuditEntry> {
        files
            .iter()
            .filter_map(|file| fs::read_to_string(share.join(file)).ok())
            .flat_map(|text| {
                let entries = text.lines().rev().filter_map(|line| serde_json::from_str(line).ok());
                let entries = entries.filter(|entry: &AuditEntry| (entry.role == AGENT) == agent);
                entries.take(limit).collect::<Vec<_>>()
            })
            .take(limit)
            .collect()
    };
    let mut entries = newest(&PEOPLE, false);
    // Before they had a log of their own, PCs wrote into that of people.
    entries.extend(newest(&[PCS, PEOPLE].concat(), true));
    entries.sort_by_key(|entry| std::cmp::Reverse(entry.time));
    entries
}

/// The newest change that went through, from the end of the log only.
pub(crate) fn last_change(share: &FsPath) -> Option<AuditEntry> {
    use io::{Read, Seek, SeekFrom};
    const TAIL: u64 = 8 * 1024;
    let mut file = fs::File::open(share.join(PEOPLE[0])).ok()?;
    let start = file.metadata().ok()?.len().saturating_sub(TAIL);
    file.seek(SeekFrom::Start(start)).ok()?;
    let mut bytes = Vec::new();
    file.take(TAIL).read_to_end(&mut bytes).ok()?;
    String::from_utf8_lossy(&bytes)
        .lines()
        .rev()
        .filter_map(|line| serde_json::from_str::<AuditEntry>(line).ok())
        // Notes, such as a look at a screen, are no changes and have no address of the API.
        .find(|entry| entry.status < 400 && entry.path.starts_with("/api/"))
}

pub(crate) async fn middleware(State(state): State<AppState>, request: Request, next: Next) -> Response {
    let method = request.method().clone();
    let api_path = request.uri().path().to_string();
    let role = request.extensions().get::<Actor>().map_or(Role::Admin, |actor| actor.0);
    let mut response = next.run(request).await;
    // Mouse and keyboard of a remote session: its start is recorded.
    let input = api_path.starts_with("/monitoring/") && api_path.ends_with("/input");
    // Pieces of an upload: its start and its publication are recorded.
    let piece = api_path.starts_with("/uploads/") && api_path.contains("/files/");
    let should_log = !input
        && !piece
        && !matches!(api_path.as_str(), "/settings/simulate" | "/labels/preview")
        && response.status() != StatusCode::UNAUTHORIZED;
    if should_log {
        let mark = record(&state, role, &method, &api_path, response.status()).await;
        if let Some(mark) = mark.and_then(|mark| axum::http::HeaderValue::from_str(&mark).ok()) {
            response.headers_mut().insert(CHANGE_HEADER, mark);
        }
    }
    response
}

/// Append one call. `require_token` uses it too, for changes it refuses a technician. Returns the mark of a change that
/// went through.
pub(crate) async fn record(
    state: &AppState,
    role: Role,
    method: &Method,
    api_path: &str,
    status: StatusCode,
) -> Option<String> {
    if state.read_only || !matches!(*method, Method::POST | Method::PUT | Method::DELETE) {
        return None;
    }
    let entry = AuditEntry {
        time: now(),
        role: role.as_str().to_string(),
        method: method.to_string(),
        path: format!("/api{api_path}"),
        status: status.as_u16(),
    };
    let mark = (entry.status < 400).then(|| entry.mark());
    let lock = state.audit_lock.clone().lock_owned().await;
    let share = state.share.root().to_path_buf();
    let _ = tokio::task::spawn_blocking(move || {
        let _lock = lock;
        let _ = append(&share, &entry);
    })
    .await;
    mark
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
        fs::write(dir.path().join(PEOPLE[0]), "").unwrap();
        append(dir.path(), &make(1)).unwrap();
        append(dir.path(), &make(2)).unwrap();
        let got = recent(dir.path(), 10);
        assert_eq!(got.len(), 2);
        assert_eq!(got[0].time, 2);
        assert_eq!(got[1].time, 1);

        // Force rotation by pre-filling audit.jsonl past MAX_AUDIT_BYTES.
        fs::write(dir.path().join(PEOPLE[0]), vec![b' '; MAX_AUDIT_BYTES as usize]).unwrap();
        append(dir.path(), &make(3)).unwrap();
        assert!(dir.path().join(PEOPLE[1]).is_file());
        let after = recent(dir.path(), 5);
        assert_eq!(after.len(), 1);
        assert_eq!(after[0].time, 3);
    }

    #[test]
    fn many_pcs_do_not_hide_who_changed_the_share() {
        let dir = tempfile::tempdir().unwrap();
        let entry = |role: Option<Role>, time: u64, path: &str| AuditEntry {
            time,
            ..AuditEntry::note(role, "server", path)
        };
        // An older version wrote both kinds into one file.
        let old = serde_json::to_string(&entry(None, 1, "old")).unwrap();
        fs::create_dir_all(dir.path().join("Logs")).unwrap();
        fs::write(dir.path().join(PEOPLE[0]), old + "\n").unwrap();
        append(dir.path(), &entry(Some(Role::Admin), 2, "/api/machines")).unwrap();
        append(dir.path(), &entry(Some(Role::Admin), 3, "looks at the screen of PC-1")).unwrap();
        append(dir.path(), &entry(None, 4, "PC-1")).unwrap();
        let times = |limit| recent(dir.path(), limit).iter().map(|e| e.time).collect::<Vec<_>>();
        assert_eq!(times(10), [4, 3, 2, 1]);
        for time in 5..305 {
            append(dir.path(), &entry(None, time, "a PC read the passwords of the rules")).unwrap();
        }
        assert_eq!(times(1), [304, 3]);
        assert_eq!(times(1000).len(), MAX_LIST + 2);
        assert_eq!(last_change(dir.path()).unwrap().time, 2);
    }
}
