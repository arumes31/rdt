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
    let deployments = state.monitor.list();
    let running = deployments.iter().filter(|d| d.status == "Running").count();
    let failed = deployments.iter().filter(|d| d.status == "Failed").count();
    let share = state.share.clone();
    let (lock, last) = blocking(move || {
        let lock = rdt_share::mutation::lock_state(share.root()).map_err(share::Error::from)?;
        // Only an admin may read the audit trail.
        let last = (role == Role::Admin)
            .then(|| audit::last_change(share.root()))
            .flatten();
        Ok((lock, last))
    })
    .await?;
    Ok(Json(json!({
        "readOnly": state.read_only,
        "locked": lock.held,
        "journalPending": lock.journal_pending,
        "running": running,
        "failed": failed,
        "lastChange": last,
    })))
}
