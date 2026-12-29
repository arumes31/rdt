//! What the status bar shows: lock, journal, running deployments and the last change.

use axum::extract::State;
use axum::{Extension, Json};
use serde_json::{json, Value};

use crate::audit::{self, Role};
use crate::{blocking, share, ApiError, AppState};

/// Polled by every open browser, so it reads neither a catalog nor the whole audit log.
pub(crate) async fn status(
    State(state): State<AppState>,
    Extension(role): Extension<Role>,
) -> Result<Json<Value>, ApiError> {
    let running = state.monitor.count("Running");
    let failed = state.monitor.count("Failed");
    let share = state.share.clone();
    let (lock, last) = blocking(move || {
        let lock = rdt_share::mutation::lock_state(share.root()).map_err(share::Error::from)?;
        Ok((lock, audit::last_change(share.root())))
    })
    .await?;
    // Every open page hears that something changed. Only an admin may read the audit trail itself.
    let mark = last.as_ref().map(|last| {
        rdt_agent::util::sha256(format!("{} {} {}", last.time, last.method, last.path).as_bytes())[..12].to_string()
    });
    let last = last.filter(|_| role == Role::Admin);
    Ok(Json(json!({
        "readOnly": state.read_only,
        "locked": lock.held,
        "journalPending": lock.journal_pending,
        "running": running,
        "failed": failed,
        "lastChange": last,
        "changeMark": mark,
    })))
}
