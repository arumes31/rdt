//! Downloads from the master: a few at a time, resumed after a cut, verified, and shared by everyone
//! who needs the same content.

use std::collections::{BTreeSet, HashMap, HashSet};
use std::fs::{File, OpenOptions};
use std::io::{self, Read, Write};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Condvar, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};

use super::store::Store;
use crate::https::{Connection, Endpoint};
use crate::util::Hasher;

const WORKERS: usize = 4;
const RETRY: Duration = Duration::from_secs(5);
const ATTEMPTS: u32 = 3;
const PIECE: usize = 128 * 1024;

/// Who waits for it. Lower goes first.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Priority {
    Deployment,
    Current,
    Preload,
}

struct Job {
    size: u64,
    done: Arc<AtomicU64>,
    priority: Priority,
    order: u64,
    running: bool,
    attempts: u32,
    failed: Option<String>,
}

#[derive(Default)]
struct State {
    jobs: HashMap<String, Job>,
    waiting: BTreeSet<(Priority, u64, String)>,
    next: u64,
    /// Since when the master does not answer, and why.
    down: Option<(Instant, String)>,
    pause: Option<Instant>,
}

/// Bytes per second for all downloads together, 0 for no limit.
#[derive(Default)]
struct Limiter {
    rate: AtomicU64,
    next: Mutex<Option<Instant>>,
}

impl Limiter {
    fn take(&self, bytes: usize) {
        let rate = self.rate.load(Ordering::Relaxed);
        if rate == 0 {
            return;
        }
        let wait = {
            let mut next = self.next.lock().unwrap_or_else(PoisonError::into_inner);
            let start = next.filter(|t| *t > Instant::now()).unwrap_or_else(Instant::now);
            *next = Some(start + Duration::from_secs_f64(bytes as f64 / rate as f64));
            start.saturating_duration_since(Instant::now())
        };
        std::thread::sleep(wait.min(Duration::from_secs(10)));
    }
}

pub struct Downloads {
    state: Mutex<State>,
    wake: Condvar,
    store: Arc<Store>,
    endpoint: Endpoint,
    limiter: Limiter,
    clock: Box<dyn Fn() -> u64 + Send + Sync>,
}

enum Trouble {
    /// The connection: the same request may work later.
    Network(io::Error),
    /// This content: another try will not help.
    Content(String),
    Damaged,
    /// A deployment waits: this download goes on later.
    Outranked,
}

impl Downloads {
    pub fn new(store: Arc<Store>, endpoint: Endpoint, clock: Box<dyn Fn() -> u64 + Send + Sync>) -> Arc<Self> {
        Arc::new(Downloads {
            state: Mutex::default(),
            wake: Condvar::new(),
            store,
            endpoint,
            limiter: Limiter::default(),
            clock,
        })
    }

    fn state(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    pub fn start(self: &Arc<Self>, stop: &Arc<AtomicBool>) {
        for _ in 0..WORKERS {
            let (downloads, stop) = (self.clone(), stop.clone());
            std::thread::spawn(move || downloads.work(&stop));
        }
    }

    pub fn set_limit(&self, bytes_per_second: u64) {
        self.limiter.rate.store(bytes_per_second, Ordering::Relaxed);
    }

    /// Another download shares the limit of the site.
    pub fn wait_for_limit(&self, bytes: usize) {
        self.limiter.take(bytes);
    }

    /// Fetch this content, or raise the priority of a download that already waits.
    pub fn want(&self, content: &[(String, u64)], priority: Priority) {
        let mut state = self.state();
        for (hash, size) in content {
            let order = state.next;
            state.next += 1;
            let entry = match state.jobs.get_mut(hash) {
                Some(job) if job.failed.is_none() && (job.running || job.priority <= priority) => {
                    job.priority = job.priority.min(priority);
                    continue;
                }
                Some(job) => {
                    let old = (job.priority, job.order, hash.clone());
                    job.priority = job.priority.min(priority);
                    job.order = order;
                    job.failed = None;
                    job.attempts = 0;
                    let new = (job.priority, order, hash.clone());
                    state.waiting.remove(&old);
                    new
                }
                None => {
                    let job = Job {
                        size: *size,
                        done: Arc::default(),
                        priority,
                        order,
                        running: false,
                        attempts: 0,
                        failed: None,
                    };
                    state.jobs.insert(hash.clone(), job);
                    (priority, order, hash.clone())
                }
            };
            state.waiting.insert(entry);
        }
        self.wake.notify_all();
    }

    /// Give up downloads of this priority that `keep` does not name and that have not begun.
    pub fn drop_waiting(&self, priority: Priority, keep: impl Fn(&str) -> bool) {
        let mut state = self.state();
        let gone: Vec<_> = state
            .waiting
            .iter()
            .filter(|(p, _, hash)| *p == priority && !keep(hash))
            .cloned()
            .collect();
        for entry in gone {
            state.waiting.remove(&entry);
            state.jobs.remove(&entry.2);
        }
    }

    /// Bytes that arrived for a download, or why it failed. `None` when nobody asked for it, or it is done.
    pub fn progress(&self, hash: &str) -> Option<Result<u64, String>> {
        self.state().jobs.get(hash).map(|job| match &job.failed {
            Some(reason) => Err(reason.clone()),
            None => Ok(job.done.load(Ordering::Relaxed)),
        })
    }

    /// The master answers again.
    fn answered(&self) {
        let mut state = self.state();
        state.down = None;
        state.pause = None;
    }

    /// Whether something more urgent waits for one of the few places.
    fn outranked(&self, hash: &str) -> bool {
        let state = self.state();
        let first = state.waiting.first().map(|(priority, ..)| *priority);
        let own = state.jobs.get(hash).map(|job| job.priority);
        matches!((first, own), (Some(first), Some(own)) if first == Priority::Deployment && first < own)
    }

    /// How long the master does not answer, and the last error.
    pub fn down(&self) -> Option<(Duration, String)> {
        self.state()
            .down
            .as_ref()
            .map(|(since, why)| (since.elapsed(), why.clone()))
    }

    /// Try again at once instead of after the pause.
    pub fn retry(&self) {
        self.state().pause = None;
        self.wake.notify_all();
    }

    /// Bytes still to come for all downloads but these.
    pub fn reserved(&self, except: &HashSet<&str>) -> u64 {
        self.state()
            .jobs
            .iter()
            .filter(|(hash, job)| job.failed.is_none() && !except.contains(hash.as_str()))
            .map(|(_, j)| j.size.saturating_sub(j.done.load(Ordering::Relaxed)))
            .sum()
    }

    fn take(&self, stop: &AtomicBool) -> Option<(String, u64, Arc<AtomicU64>)> {
        let mut state = self.state();
        loop {
            if stop.load(Ordering::Relaxed) {
                return None;
            }
            let paused = state.pause.is_some_and(|until| until > Instant::now());
            if !paused {
                if let Some((_, _, hash)) = state.waiting.pop_first() {
                    if let Some(job) = state.jobs.get_mut(&hash) {
                        job.running = true;
                        return Some((hash, job.size, job.done.clone()));
                    }
                    continue;
                }
            }
            state = self
                .wake
                .wait_timeout(state, Duration::from_millis(300))
                .unwrap_or_else(PoisonError::into_inner)
                .0;
        }
    }

    fn work(&self, stop: &AtomicBool) {
        let mut connection = None;
        while let Some((hash, size, done)) = self.take(stop) {
            let result = self.fetch(&mut connection, &hash, size, &done, stop);
            if result.is_err() {
                connection = None;
            }
            let mut state = self.state();
            let now = Instant::now();
            if !matches!(result, Err(Trouble::Network(_) | Trouble::Outranked)) {
                state.down = None;
                state.pause = None;
            }
            match result {
                Ok(()) => {
                    state.jobs.remove(&hash);
                    continue;
                }
                Err(Trouble::Network(error)) => {
                    let since = state.down.as_ref().map_or(now, |(since, _)| *since);
                    state.down = Some((since, error.to_string()));
                    state.pause = Some(now + RETRY);
                }
                Err(Trouble::Content(reason)) => {
                    if let Some(job) = state.jobs.get_mut(&hash) {
                        job.failed = Some(reason);
                    }
                }
                Err(Trouble::Outranked) => {}
                Err(Trouble::Damaged) => {
                    if let Some(job) = state.jobs.get_mut(&hash) {
                        job.attempts += 1;
                        if job.attempts >= ATTEMPTS {
                            job.failed = Some("the download arrives damaged".into());
                        }
                    }
                }
            }
            if let Some(job) = state.jobs.get_mut(&hash) {
                job.running = false;
                if job.failed.is_none() {
                    let entry = (job.priority, job.order, hash);
                    state.waiting.insert(entry);
                }
            }
        }
    }

    fn fetch(
        &self,
        connection: &mut Option<Connection>,
        hash: &str,
        size: u64,
        done: &AtomicU64,
        stop: &AtomicBool,
    ) -> Result<(), Trouble> {
        let local = |error: io::Error| match error.kind() {
            io::ErrorKind::StorageFull => Trouble::Content("the disk of the rdt-anywhere agent is full".into()),
            _ => Trouble::Content(format!("the rdt-anywhere agent cannot store the file: {error}")),
        };
        if self.store.has(hash).map_err(local)? {
            return Ok(());
        }
        let path = self.store.partial(hash);
        let mut hasher = Hasher::default();
        let mut have = 0u64;
        let mut piece = vec![0u8; PIECE];
        if let Ok(mut file) = File::open(&path) {
            loop {
                match file.read(&mut piece).map_err(local)? {
                    0 => break,
                    n => {
                        hasher.update(&piece[..n]);
                        have += n as u64;
                    }
                }
            }
        }
        let damaged = || {
            let _ = std::fs::remove_file(&path);
            done.store(0, Ordering::Relaxed);
            Trouble::Damaged
        };
        if have > size {
            return Err(damaged());
        }
        done.store(have, Ordering::Relaxed);
        let mut file = OpenOptions::new()
            .create(true)
            .append(true)
            .open(&path)
            .map_err(local)?;
        if have < size {
            let server = match connection {
                Some(open) => open,
                None => connection.insert(Connection::open(&self.endpoint).map_err(Trouble::Network)?),
            };
            let range = [("Range", format!("bytes={have}-"))];
            let headers = if have > 0 { &range[..] } else { &[] };
            let answer = server
                .send("GET", &format!("/agent/v1/objects/{hash}"), headers, b"")
                .map_err(Trouble::Network)?;
            match answer.status {
                200 | 206 if answer.length == size - have => self.answered(),
                // Also when the server cannot continue there: start this file again.
                200 | 206 | 416 => return Err(damaged()),
                401 => return Err(Trouble::Content("the master blocked this rdt-anywhere agent".into())),
                404 | 409 => {
                    return Err(Trouble::Content(
                        "the file changed on the master while it was requested".into(),
                    ))
                }
                other => {
                    return Err(Trouble::Network(io::Error::other(format!(
                        "the master answered with HTTP {other}"
                    ))))
                }
            }
            loop {
                if stop.load(Ordering::Relaxed) {
                    return Err(Trouble::Network(io::Error::other("the agent is stopping")));
                }
                let n = server.read_piece(&mut piece).map_err(Trouble::Network)?;
                if n == 0 {
                    break;
                }
                file.write_all(&piece[..n]).map_err(local)?;
                hasher.update(&piece[..n]);
                done.fetch_add(n as u64, Ordering::Relaxed);
                self.limiter.take(n);
                if self.outranked(hash) {
                    return Err(Trouble::Outranked);
                }
            }
        }
        // The database says it is there from now on: also after a power cut.
        file.sync_all().map_err(local)?;
        drop(file);
        if hasher.finish() != hash {
            return Err(damaged());
        }
        self.store.commit(hash, size, (self.clock)()).map_err(local)
    }
}
