//! The build data of one deployment: work out what is missing, make room, fetch, show it in the share.

use std::collections::{HashMap, HashSet, VecDeque};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};

use super::fetch::{Downloads, Priority};
use super::store::{Needed, Store};
use super::Agent;
use crate::protocol::{PrepareRequest, PrepareStatus};

/// Left free for logs, the database and a new boot image.
pub const RESERVE: u64 = 2 * 1024 * 1024 * 1024;
/// How long a download waits for a master that does not answer.
const PATIENCE: Duration = Duration::from_secs(30 * 60);
/// How long a deployment waits for the master to read a file again that it replaced.
const REREAD: Duration = Duration::from_secs(5 * 60);
const TICK: Duration = Duration::from_millis(500);
/// The share can change while it is read. More than that is another problem.
const ROUNDS: usize = 3;
const MAX_PATHS: usize = 5000;

pub struct Job {
    status: Mutex<PrepareStatus>,
    cancelled: AtomicBool,
    request: Vec<String>,
}

#[derive(Default)]
pub struct Preparations(Mutex<HashMap<String, Arc<Job>>>);

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

pub fn size_text(bytes: u64) -> String {
    let (value, unit) = match bytes {
        b if b >= 1 << 30 => (b as f64 / (1u64 << 30) as f64, "GB"),
        b if b >= 1 << 20 => (b as f64 / (1u64 << 20) as f64, "MB"),
        b => (b as f64 / 1024.0, "KB"),
    };
    format!("{value:.1} {unit}")
}

/// At most three names, and how many there are besides.
fn names(paths: &[String]) -> String {
    let shown = paths.iter().take(3).cloned().collect::<Vec<_>>().join(", ");
    match paths.len() {
        0..=3 => shown,
        n => format!("{shown} and {} more", n - 3),
    }
}

/// Bytes per second over the last ten seconds.
#[derive(Default)]
struct Speed(VecDeque<(Instant, u64)>);

impl Speed {
    fn add(&mut self, done: u64) -> u64 {
        let now = Instant::now();
        self.0.push_back((now, done));
        while self.0.len() > 2 && now.duration_since(self.0[0].0) > Duration::from_secs(10) {
            self.0.pop_front();
        }
        let (then, before) = self.0[0];
        let seconds = now.duration_since(then).as_secs_f64();
        if seconds < 0.9 {
            0
        } else {
            (done.saturating_sub(before) as f64 / seconds) as u64
        }
    }
}

enum Outcome {
    Ready,
    /// The master replaced a file and reads its share again.
    Changed(String),
    /// The master does not list what was asked for.
    Unknown(String),
    Failed(String),
    Cancelled,
}

impl Preparations {
    pub fn status(&self, deployment: &str) -> Option<PrepareStatus> {
        let job = lock(&self.0).get(deployment).cloned()?;
        let status = lock(&job.status).clone();
        Some(status)
    }

    pub fn cancel(&self, deployment: &str) -> bool {
        match lock(&self.0).get(deployment) {
            Some(job) => {
                job.cancelled.store(true, Ordering::Relaxed);
                true
            }
            None => false,
        }
    }

    pub fn forget(&self, deployment: &str) {
        lock(&self.0).remove(deployment);
    }

    /// Start a preparation, or return the state of the one that runs for this deployment.
    pub fn start(&self, agent: &Arc<Agent>, request: PrepareRequest) -> Result<PrepareStatus, String> {
        let id = &request.deployment;
        if id.is_empty() || id.len() > 100 || id.chars().any(char::is_control) {
            return Err("the deployment has no valid ID".into());
        }
        if request.paths.len() + request.optional.len() > MAX_PATHS {
            return Err(format!("more than {MAX_PATHS} paths"));
        }
        let mut wanted: Vec<String> = request
            .paths
            .iter()
            .chain(&request.optional)
            .map(|p| crate::util::key(p))
            .collect();
        wanted.sort();
        let mut jobs = lock(&self.0);
        if let Some(job) = jobs.get(id) {
            let status = lock(&job.status).clone();
            let working = matches!(status.state.as_str(), "running" | "waiting");
            if working && job.request == wanted && !job.cancelled.load(Ordering::Relaxed) {
                return Ok(status);
            }
            job.cancelled.store(true, Ordering::Relaxed);
        }
        let status = PrepareStatus {
            state: "running".into(),
            message: "Looking up what is needed".into(),
            ..PrepareStatus::default()
        };
        let job = Arc::new(Job {
            status: Mutex::new(status.clone()),
            cancelled: AtomicBool::new(false),
            request: wanted,
        });
        jobs.insert(id.clone(), job.clone());
        drop(jobs);
        let agent = agent.clone();
        std::thread::spawn(move || run(&agent, &job, &request));
        Ok(status)
    }
}

fn run(agent: &Arc<Agent>, job: &Job, request: &PrepareRequest) {
    let began = Instant::now();
    let mut outcome = Outcome::Failed(String::new());
    for _ in 0..ROUNDS {
        let list = agent.store.generation().unwrap_or(0);
        outcome = round(agent, job, request).unwrap_or_else(|error| {
            eprintln!("rdt-anywhere: deployment {}: {error}", request.deployment);
            Outcome::Failed(format!("The rdt-anywhere agent has a problem: {error}"))
        });
        match &outcome {
            Outcome::Changed(why) if wait_for_list(agent, job, list, why, began) => {}
            Outcome::Unknown(_) => {
                // Ask for the new list now instead of within the next minute.
                let _ = agent.sync();
            }
            _ => break,
        }
    }
    let (state, message) = match outcome {
        Outcome::Ready => ("ready", String::new()),
        Outcome::Cancelled => ("cancelled", String::new()),
        Outcome::Changed(why) | Outcome::Unknown(why) | Outcome::Failed(why) => ("failed", why),
    };
    let mut status = lock(&job.status);
    status.state = state.into();
    status.message = message;
    status.bytes_per_second = 0;
    status.seconds_left = 0;
    status.age_seconds = agent.age();
}

/// Wait until the master has another list than `known`. The agent's question for the old file made it look again.
fn wait_for_list(agent: &Agent, job: &Job, known: u64, why: &str, began: Instant) -> bool {
    {
        let mut status = lock(&job.status);
        status.state = "waiting".into();
        status.message = format!("The master reads its share again. {why}");
    }
    while began.elapsed() < REREAD && !agent.stopping() {
        let _ = agent.sync();
        // The next round sees a cancelled job.
        if job.cancelled.load(Ordering::Relaxed) || agent.store.generation().is_ok_and(|now| now != known) {
            return true;
        }
        std::thread::sleep(Duration::from_secs(2));
    }
    false
}

/// The files behind the requested paths, or the paths the master does not have.
fn resolve(agent: &Agent, request: &PrepareRequest) -> std::io::Result<Result<Vec<Needed>, Vec<String>>> {
    let mut files: HashMap<String, Needed> = HashMap::new();
    let mut unknown = Vec::new();
    let required = request.paths.iter().map(|p| (p, true));
    for (path, needed) in required.chain(request.optional.iter().map(|p| (p, false))) {
        let found = agent.store.below(path)?;
        if found.is_empty() && needed {
            unknown.push(path.clone());
        }
        files.extend(found.into_iter().map(|f| (crate::util::key(&f.path), f)));
    }
    Ok(if unknown.is_empty() {
        Ok(files.into_values().collect())
    } else {
        Err(unknown)
    })
}

fn round(agent: &Arc<Agent>, job: &Job, request: &PrepareRequest) -> std::io::Result<Outcome> {
    let store = &agent.store;
    let began = Instant::now();
    if store.generation()? == 0 {
        return Ok(Outcome::Failed(
            "The rdt-anywhere agent has not received the list of files from the master yet.".into(),
        ));
    }
    let files = match resolve(agent, request)? {
        Ok(files) => files,
        Err(unknown) => {
            return Ok(Outcome::Unknown(format!(
                "The master does not have it, or it is not released for this site: {}",
                names(&unknown)
            )))
        }
    };
    store.use_files(&request.deployment, &request.computer, &files, agent.time())?;
    store.keep_catalogs(&request.deployment)?;
    let mut seen = HashSet::new();
    let unique: Vec<&Needed> = files.iter().filter(|f| seen.insert(f.hash.as_str())).collect();
    let total: u64 = unique.iter().map(|f| f.size).sum();
    let mut missing: Vec<(String, u64)> = unique
        .iter()
        .filter(|f| !f.present)
        .map(|f| (f.hash.clone(), f.size))
        .collect();
    let download: u64 = missing.iter().map(|(_, size)| size).sum();
    {
        let mut status = lock(&job.status);
        status.total_bytes = total;
        status.download_bytes = download;
        status.done_bytes = total - download;
        status.age_seconds = agent.age();
    }
    if !missing.is_empty() {
        let (free, pins) = (agent.free_space()?.0, agent.site_settings().pins);
        if let Some(short) = make_room(store, &agent.downloads, free, &pins, agent.time(), &missing, &files)? {
            return Ok(Outcome::Failed(format!(
                "The disk of the rdt-anywhere agent is too small: {} more are needed.",
                size_text(short)
            )));
        }
        agent.downloads.want(&missing, Priority::Deployment);
        agent.downloads.retry();
    }
    let mut arrived = total - download;
    let mut speed = Speed::default();
    while !missing.is_empty() {
        if job.cancelled.load(Ordering::Relaxed) {
            return Ok(Outcome::Cancelled);
        }
        if agent.stopping() {
            return Ok(Outcome::Failed("The rdt-anywhere agent is stopping.".into()));
        }
        let (mut partial, mut left) = (0, Vec::new());
        for (hash, size) in missing {
            match agent.downloads.progress(&hash) {
                Some(Ok(done)) => {
                    partial += done.min(size);
                    left.push((hash, size));
                }
                Some(Err(reason)) => {
                    let paths: Vec<String> = files
                        .iter()
                        .filter(|f| f.hash == hash)
                        .map(|f| f.path.clone())
                        .collect();
                    let text = format!("{}: {reason}", names(&paths));
                    let changed = reason.contains("changed on the master");
                    return Ok(if changed {
                        Outcome::Changed(text)
                    } else {
                        Outcome::Failed(text)
                    });
                }
                None if store.has(&hash)? => arrived += size,
                None => {
                    agent.downloads.want(&[(hash.clone(), size)], Priority::Deployment);
                    left.push((hash, size));
                }
            }
        }
        missing = left;
        let done = arrived + partial;
        let rate = speed.add(done);
        let down = agent.downloads.down();
        {
            let mut status = lock(&job.status);
            status.done_bytes = done;
            status.bytes_per_second = rate;
            status.seconds_left = (total - done.min(total)).checked_div(rate).unwrap_or(0);
            match &down {
                Some((_, why)) => {
                    let waiting: Vec<String> = files
                        .iter()
                        .filter(|f| missing.iter().any(|(hash, _)| *hash == f.hash))
                        .map(|f| f.path.clone())
                        .collect();
                    status.state = "waiting".into();
                    status.message = format!("The master does not answer ({why}). Still missing: {}", names(&waiting));
                }
                None => {
                    status.state = "running".into();
                    status.message.clear();
                }
            }
        }
        if let Some((_, why)) = down.filter(|(time, _)| (*time).min(began.elapsed()) > PATIENCE) {
            let text = lock(&job.status).message.clone();
            return Ok(Outcome::Failed(if text.is_empty() { why } else { text }));
        }
        if !missing.is_empty() {
            // The deployment lives as long as its PC asks. Nothing else keeps a long download locked.
            std::thread::sleep(TICK);
        }
    }
    let present: Vec<Needed> = files.into_iter().map(|f| Needed { present: true, ..f }).collect();
    store.link(&present)?;
    Ok(Outcome::Ready)
}

/// Remove idle content when the download does not fit. Returns how much is still missing.
fn make_room(
    store: &Store,
    downloads: &Downloads,
    free: u64,
    pins: &[String],
    now: u64,
    missing: &[(String, u64)],
    files: &[Needed],
) -> std::io::Result<Option<u64>> {
    let begun = store.begun(missing.iter().map(|(hash, _)| hash.as_str()));
    let own: u64 = missing.iter().map(|(_, size)| size).sum();
    let mine: HashSet<&str> = missing.iter().map(|(hash, _)| hash.as_str()).collect();
    let needed = || own.saturating_sub(begun) + downloads.reserved(&mine) + RESERVE;
    if free >= needed() {
        return Ok(None);
    }
    // A preload gives way. The agent adds it again within a minute when it still fits.
    downloads.drop_waiting(Priority::Preload, |_| false);
    let needed = needed();
    if free >= needed {
        return Ok(None);
    }
    // Rests of downloads nobody waits for go first.
    let rests = store.drop_partials(|hash| mine.contains(hash) || downloads.progress(hash).is_some())?;
    if free + rests >= needed {
        return Ok(None);
    }
    let free = free + rests;
    let keep: HashSet<String> = files.iter().map(|f| f.hash.clone()).collect();
    let short = needed - free;
    let freed = store.make_room(short, pins, &keep, now)?;
    Ok((freed < short).then_some(short - freed))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn texts_for_people() {
        assert_eq!(size_text(5 * 1024 * 1024 * 1024), "5.0 GB");
        assert_eq!(size_text(1536), "1.5 KB");
        let paths: Vec<String> = (1..=5).map(|i| format!("p{i}")).collect();
        assert_eq!(names(&paths), "p1, p2, p3 and 2 more");
        assert_eq!(names(&paths[..2]), "p1, p2");
    }

    #[test]
    fn a_preload_gives_way_to_a_deployment() {
        let dir = tempfile::tempdir().unwrap();
        let store = Arc::new(Store::open(dir.path()).unwrap());
        let endpoint = crate::https::Endpoint {
            address: "127.0.0.1:1".into(),
            config: crate::cert::client_config("00").unwrap(),
            headers: Vec::new(),
        };
        // Nothing starts these downloads: they wait.
        let downloads = Downloads::new(store.clone(), endpoint, Box::new(|| 0));
        let gb = 1u64 << 30;
        let room = |free: u64| {
            let missing = [("a".to_string(), 20 * gb)];
            make_room(&store, &downloads, free * gb, &[], 0, &missing, &[]).unwrap()
        };
        downloads.want(&[("p".into(), 100 * gb)], Priority::Preload);
        assert_eq!(room(200), None);
        assert!(downloads.progress("p").is_some(), "there is room for both");
        assert_eq!(room(120), None);
        assert!(downloads.progress("p").is_none());
        // What another PC waits for counts.
        downloads.want(&[("d".into(), 100 * gb)], Priority::Deployment);
        assert_eq!(room(120), Some(2 * gb));
    }
}
