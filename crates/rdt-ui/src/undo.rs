//! One-step undo for control-file edits made through the API. A changing request that succeeds
//! answers with `X-RDT-Undo: <id>`; `POST /api/undo/<id>` puts the previous files back as long as
//! nobody edited them since.
//!
//! shortcut: kept in memory (last [`MAX_ENTRIES`] changes for [`KEEP`]), so a restart forgets them;
//! persist them if undo must survive one.

use std::collections::VecDeque;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use axum::extract::{Path as UrlPath, Request, State};
use axum::http::{HeaderValue, Method, StatusCode};
use axum::middleware::Next;
use axum::response::Response;
use axum::Extension;

use crate::users::{
    caller::Caller,
    rights::{needed, Rights},
};
use crate::{blocking, share, ApiError, AppState};

pub(crate) const HEADER: &str = "x-rdt-undo";
const MAX_ENTRIES: usize = 20;
const MAX_BYTES: usize = 32 * 1024 * 1024;
const KEEP: Duration = Duration::from_secs(600);

#[derive(Clone)]
pub(crate) struct Change {
    pub(crate) path: PathBuf,
    pub(crate) before: Option<Vec<u8>>,
    pub(crate) after: Option<Vec<u8>>,
}

pub(crate) struct Recording {
    /// `None` once a file could not be read back: a partial undo would be worse than none.
    changes: Mutex<Option<Vec<Change>>>,
    skipped: AtomicBool,
}

impl Default for Recording {
    fn default() -> Self {
        Recording {
            changes: Mutex::new(Some(Vec::new())),
            skipped: AtomicBool::new(false),
        }
    }
}

impl Recording {
    fn take(&self) -> Option<Vec<Change>> {
        self.changes.lock().unwrap_or_else(|e| e.into_inner()).take()
    }
}

pub(crate) type Recorder = Arc<Recording>;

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

/// Work outside of a request: the control files it writes get versions too. For one write at a time, as
/// what others change in between would count as its own.
pub(crate) fn recording<T>(state: &AppState, action: &str, work: impl FnOnce() -> T) -> T {
    let recorder = Recorder::default();
    let result = within(Some(recorder.clone()), work);
    crate::versions::keep(state, "job", action, &recorder.take().unwrap_or_default());
    result
}

pub(crate) fn read(path: &Path) -> io::Result<Option<Vec<u8>>> {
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
    let mut slot = recorder.changes.lock().unwrap_or_else(|e| e.into_inner());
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

/// The current request changed more than files can show: it cannot be undone. The version history
/// still shows what it did to the files.
pub(crate) fn skip() {
    if let Some(recorder) = current() {
        recorder.skipped.store(true, Ordering::Relaxed);
    }
}

struct Entry {
    id: String,
    caller: Caller,
    /// What the change needed: taking it back needs the same.
    needed: Rights,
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
    fn push(&self, caller: Caller, needed: Rights, changes: Vec<Change>) -> Option<String> {
        let id = uuid::Uuid::new_v4().to_string();
        let mut entries = self.0.lock().unwrap_or_else(|e| e.into_inner());
        entries.push_back(Entry {
            id: id.clone(),
            caller,
            needed,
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

    /// People take back what they changed themselves. An admin also takes back changes of others.
    fn find(&self, id: &str, caller: &Caller) -> Option<Arc<Vec<Change>>> {
        let entries = self.0.lock().unwrap_or_else(|e| e.into_inner());
        let entry = entries.iter().find(|e| {
            e.id == id
                && e.at.elapsed() <= KEEP
                && caller.can(e.needed)
                && (caller.can(Rights::ALL) || e.caller.is(caller))
        })?;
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
    let Some(caller) = request.extensions().get::<Caller>().cloned() else {
        return next.run(request).await;
    };
    let needed = needed(request.method(), request.uri().path());
    let action = format!("{} /api{}", request.method(), request.uri().path());
    let recorder = Recorder::default();
    let mut response = RECORDER.scope(recorder.clone(), next.run(request)).await;
    let changes = recorder.take();
    // Also what a request wrote before it failed: the files changed all the same.
    if let Some(changes) = changes.as_deref().filter(|c| !c.is_empty()) {
        crate::versions::remember(&state, caller.label(), action, changes).await;
    }
    let undoable = response.status().is_success() && !recorder.skipped.load(Ordering::Relaxed);
    if let Some(changes) = changes.filter(|c| !c.is_empty() && undoable) {
        let id = state.undo.push(caller, needed, changes);
        if let Some(id) = id.and_then(|id| HeaderValue::from_str(&id).ok()) {
            response.headers_mut().insert(HEADER, id);
        }
    }
    response
}

pub(crate) async fn undo(
    State(state): State<AppState>,
    Extension(caller): Extension<Caller>,
    UrlPath(id): UrlPath<String>,
) -> Result<StatusCode, ApiError> {
    let lock = state.writable().await?;
    let changes = state
        .undo
        .find(&id, &caller)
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
        share.put_back(&back)?;
        // Only now, still under the lock: after a passing error the same undo can be tried again.
        state.undo.forget(&id);
        Ok(StatusCode::NO_CONTENT)
    })
    .await
}
