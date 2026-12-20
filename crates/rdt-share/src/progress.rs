//! Cooperative cancellation and the last fully published CLI checkpoint.

use std::io;
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Mutex;

static INTERRUPTED: AtomicBool = AtomicBool::new(false);
static LAST: Mutex<Option<String>> = Mutex::new(None);

pub fn interrupt() {
    INTERRUPTED.store(true, Ordering::SeqCst);
}

pub fn interrupted() -> bool {
    INTERRUPTED.load(Ordering::SeqCst)
}

pub fn check() -> io::Result<()> {
    if interrupted() {
        Err(io::Error::new(io::ErrorKind::Interrupted, "interrupted"))
    } else {
        Ok(())
    }
}

pub fn checkpoint(path: &Path) {
    *LAST.lock().expect("checkpoint lock") = Some(path.display().to_string());
}

pub fn last_checkpoint() -> Option<String> {
    LAST.lock().expect("checkpoint lock").clone()
}
