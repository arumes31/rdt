//! One-step undo for control-file edits made through the API. A changing request that succeeds
//! answers with `X-RDT-Undo: <id>`; `POST /api/undo/<id>` puts the previous files back as long as
//! nobody edited them since.
//!
//! shortcut: kept in memory (last [`MAX_ENTRIES`] changes for [`KEEP`]), so a restart forgets them;
//! persist them if undo must survive one.

use std::collections::VecDeque;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use axum::extract::{Path as UrlPath, Request, State};
use axum::http::{HeaderValue, Method, StatusCode};
use axum::middleware::Next;
use axum::response::Response;
use axum::Extension;

use crate::audit::Role;
use crate::{blocking, share, ApiError, AppState};

pub(crate) const HEADER: &str = "x-rdt-undo";
const MAX_ENTRIES: usize = 20;
const MAX_BYTES: usize = 32 * 1024 * 1024;
const KEEP: Duration = Duration::from_secs(600);

pub(crate) struct Change {
    path: PathBuf,
    before: Option<Vec<u8>>,
    after: Option<Vec<u8>>,
}

/// `None` once a file could not be read back: a partial undo would be worse than none.
pub(crate) type Recorder = Arc<Mutex<Option<Vec<Change>>>>;

tokio::task_local! {
    static RECORDER: Recorder;
}

/// The recorder of the current request, to carry into its blocking worker.
pub(crate) fn current() -> Option<Recorder> {
    RECORDER.try_with(Clone::clone).ok()
}

pub(crate) fn within<T>(recorder: Option<Recorder>, work: impl FnOnce() -> T) -> T {
    match recorder {
        Some(recorder) => RECORDER.sync_scope(recorder, work),
        None => work(),
    }
}

fn read(path: &Path) -> io::Result<Option<Vec<u8>>> {
    match std::fs::read(path) {
        Ok(bytes) => Ok(Some(bytes)),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(error) => Err(error),
    }
}

/// Run `write` and remember what `changes` replace.
pub(crate) fn recorded(changes: &[(&Path, Option<&[u8]>)], write: impl FnOnce() -> io::Result<()>) -> io::Result<()> {
    let Some(recorder) = current() else {
        return write();
    };
    let before: io::Result<Vec<_>> = changes.iter().map(|(path, _)| read(path)).collect();
    write()?;
    let mut slot = recorder.lock().unwrap_or_else(|e| e.into_inner());
    let Ok(before) = before else {
        *slot = None;
        return Ok(());
    };
    let Some(list) = slot.as_mut() else { return Ok(()) };
    for ((path, after), before) in changes.iter().zip(before) {
        let after = after.map(<[u8]>::to_vec);
        // A request may save a file more than once (CSV import): keep its first and last state.
        match list.iter_mut().find(|c| c.path == *path) {
            Some(change) => change.after = after,
            None => list.push(Change {
                path: path.to_path_buf(),
                before,
                after,
            }),
        }
    }
    Ok(())
}

/// The current request changed more than files can show: it cannot be undone.
pub(crate) fn skip() {
    if let Some(recorder) = current() {
        *recorder.lock().unwrap_or_else(|e| e.into_inner()) = None;
    }
}

struct Entry {
    id: String,
    role: Role,
    at: Instant,
    changes: Arc<Vec<Change>>,
}

impl Entry {
    fn bytes(&self) -> usize {
        let len = |data: &Option<Vec<u8>>| data.as_ref().map_or(0, Vec::len);
        self.changes.iter().map(|c| len(&c.before) + len(&c.after)).sum()
    }
}

#[derive(Default)]
pub(crate) struct Undo(Mutex<VecDeque<Entry>>);

impl Undo {
    /// `None` when the change is too large to keep.
    fn push(&self, role: Role, changes: Vec<Change>) -> Option<String> {
        let id = uuid::Uuid::new_v4().to_string();
        let mut entries = self.0.lock().unwrap_or_else(|e| e.into_inner());
        entries.push_back(Entry {
            id: id.clone(),
            role,
            at: Instant::now(),
            changes: Arc::new(changes),
        });
        while entries.front().is_some_and(|e| e.at.elapsed() > KEEP)
            || entries.len() > MAX_ENTRIES
            || entries.iter().map(Entry::bytes).sum::<usize>() > MAX_BYTES
        {
            entries.pop_front();
        }
        (!entries.is_empty()).then_some(id)
    }

    /// A technician only takes back technician changes.
    fn find(&self, id: &str, role: Role) -> Option<Arc<Vec<Change>>> {
        let entries = self.0.lock().unwrap_or_else(|e| e.into_inner());
        let entry = entries
            .iter()
            .find(|e| e.id == id && e.at.elapsed() <= KEEP && (role == Role::Admin || e.role == Role::Technician))?;
        Some(entry.changes.clone())
    }

    fn forget(&self, id: &str) {
        self.0.lock().unwrap_or_else(|e| e.into_inner()).retain(|e| e.id != id);
    }
}

pub(crate) async fn middleware(State(state): State<AppState>, request: Request, next: Next) -> Response {
    if !matches!(*request.method(), Method::POST | Method::PUT | Method::DELETE) {
        return next.run(request).await;
    }
    let role = request.extensions().get::<Role>().copied().unwrap_or(Role::Technician);
    let recorder: Recorder = Arc::new(Mutex::new(Some(Vec::new())));
    let mut response = RECORDER.scope(recorder.clone(), next.run(request)).await;
    let changes = recorder.lock().unwrap_or_else(|e| e.into_inner()).take();
    if let Some(changes) = changes.filter(|c| !c.is_empty() && response.status().is_success()) {
        let id = state.undo.push(role, changes);
        if let Some(id) = id.and_then(|id| HeaderValue::from_str(&id).ok()) {
            response.headers_mut().insert(HEADER, id);
        }
    }
    response
}

pub(crate) async fn undo(
    State(state): State<AppState>,
    Extension(role): Extension<Role>,
    UrlPath(id): UrlPath<String>,
) -> Result<StatusCode, ApiError> {
    let lock = state.writable().await?;
    let changes = state
        .undo
        .find(&id, role)
        .ok_or_else(|| ApiError::new(StatusCode::NOT_FOUND, "this change can no longer be undone"))?;
    let share = state.share.clone();
    blocking(move || {
        let _lock = lock;
        for change in changes.iter() {
            if read(&change.path).map_err(share::Error::from)? != change.after {
                return Err(share::Error::Conflict(
                    "the files changed since, so this change can no longer be undone".into(),
                )
                .into());
            }
        }
        // Catalogs are written last, so they go back first.
        let back: Vec<_> = changes
            .iter()
            .rev()
            .map(|c| (c.path.as_path(), c.before.as_deref()))
            .collect();
        share.check_restore(&back)?;
        share.write_control(&back)?;
        // Only now, still under the lock: after a passing error the same undo can be tried again.
        state.undo.forget(&id);
        // The folder of an undone task sequence goes too; remove_dir leaves one that holds files.
        let control = share.root().join("Control");
        for (path, _) in back.iter().filter(|(_, before)| before.is_none()) {
            if let Some(dir) = path.parent().filter(|dir| **dir != control) {
                let _ = std::fs::remove_dir(dir);
            }
        }
        Ok(StatusCode::NO_CONTENT)
    })
    .await
}
