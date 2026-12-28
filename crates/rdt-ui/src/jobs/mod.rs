//! Background jobs of the server: started by a schedule or by hand, one at a time per lane, with a log
//! and a cancel button. They go on when the page closes.
//!
//! Schedules and the last runs are kept in `.rdt-state\jobs` of the share, which share sync and media
//! leave out. The process that serves the share is the only one that writes there.

mod group;
mod kinds;
mod routes;
mod schedule;

use std::collections::{BTreeMap, HashMap, VecDeque};
use std::fs::{self, File};
use std::io::{Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, LazyLock, Mutex, MutexGuard};
use std::time::Duration;

pub(crate) use rdt_share::time::now;

use axum::http::StatusCode;
use serde::{Deserialize, Serialize};

pub(crate) use kinds::elevated;
pub(crate) use routes::{routes, run_json};
pub(crate) use schedule::clock;
use schedule::{Every, Here, Schedule};

use crate::{ApiError, AppState};

pub(crate) const FOLDER: &str = ".rdt-state/jobs";
/// Runs kept per job, with their logs.
const KEEP_RUNS: usize = 20;
/// Runs of one job that may wait for their turn.
const MAX_WAITING: usize = 50;
const MAX_LOG: u64 = 4 * 1024 * 1024;
/// How much of a log the page shows, its end.
const SHOWN_LOG: u64 = 512 * 1024;
const TICK: Duration = Duration::from_secs(20);
/// Due for longer than that means the server did not run.
const MISSED: u64 = 15 * 60;
/// A deployment that has not reported for longer blocks no job. Installers may take an hour.
const SILENT: u64 = 65 * 60;

/// A choice an admin makes for a job. Never free text: a path must not come from a request.
pub(crate) struct Setting {
    pub key: &'static str,
    pub label: &'static str,
    pub default: &'static str,
    pub choices: &'static [&'static str],
}

/// A kind of job. See [`kinds`] for how to add one.
pub(crate) struct Kind {
    pub id: &'static str,
    pub name: &'static str,
    /// One or two sentences for the page.
    pub about: &'static str,
    pub settings: &'static [Setting],
    /// Jobs with the same lane never run at the same time, whatever share they are for. Empty: its own.
    pub lane: &'static str,
    /// Why this server cannot run it, and what to do.
    pub problem: fn(&AppState) -> Option<String>,
    /// Do the work and say in a few words what came of it. A panic counts as a failure.
    pub run: fn(&Run) -> Result<String, String>,
}

impl Kind {
    pub(crate) fn find(id: &str) -> Option<&'static Kind> {
        kinds::KINDS.iter().find(|kind| kind.id == id)
    }

    fn lane(&self) -> &'static str {
        if self.lane.is_empty() {
            self.id
        } else {
            self.lane
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) enum Outcome {
    Running,
    Done,
    Failed,
    Cancelled,
    /// The server ended while it ran.
    Interrupted,
    /// The server did not run at its time.
    Missed,
}

/// What a run did with one thing, such as a driver pack.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct Item {
    pub name: String,
    pub ok: bool,
    pub text: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct Record {
    pub id: String,
    pub kind: String,
    /// What it was started for; empty for everything.
    #[serde(default)]
    pub items: Vec<String>,
    pub scheduled: bool,
    pub started: u64,
    #[serde(default)]
    pub finished: u64,
    pub outcome: Outcome,
    #[serde(default)]
    pub text: String,
    #[serde(default)]
    pub results: Vec<Item>,
}

/// What an admin set for a job, and when it is due.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
struct Plan {
    schedule: Option<Schedule>,
    next: Option<u64>,
    settings: BTreeMap<String, String>,
}

#[derive(Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
struct Saved {
    plans: BTreeMap<String, Plan>,
    /// Oldest first.
    runs: Vec<Record>,
    /// Do not seed automatic jobs when existing settings could not be loaded.
    #[serde(skip)]
    unreadable: bool,
}

/// How far a running job is.
#[derive(Debug, Clone, Default, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct Progress {
    pub text: String,
    pub done: u64,
    /// 0 when nobody knows.
    pub total: u64,
}

#[derive(Default)]
struct Live {
    cancelled: AtomicBool,
    progress: Mutex<Progress>,
}

#[derive(Default)]
struct Inner {
    saved: Saved,
    live: HashMap<String, Arc<Live>>,
    /// Due jobs and what they wait for.
    waiting: BTreeMap<String, String>,
}

impl Inner {
    fn active<'a>(&'a self, kind: &'a Kind) -> impl Iterator<Item = &'a Record> {
        let active = |run: &&Record| run.kind == kind.id && run.outcome == Outcome::Running;
        self.saved.runs.iter().filter(active)
    }
}

/// The jobs of one share.
#[derive(Default)]
pub(crate) struct Jobs {
    /// Set in the process that serves the share. `rdt mcp` only looks.
    serving: AtomicBool,
    inner: Mutex<Inner>,
}

fn locked<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(|e| e.into_inner())
}

pub(crate) fn folder(share: &Path) -> std::io::Result<PathBuf> {
    rdt_share::mutation::ensure_plain(share, Path::new(FOLDER))?;
    Ok(share.join(FOLDER))
}

fn load(share: &Path) -> Saved {
    let path = share.join(FOLDER).join("jobs.json");
    match fs::read(&path) {
        Ok(bytes) => serde_json::from_slice(&bytes).unwrap_or_else(|error| {
            // Keep it: the schedules in it can be repaired by hand.
            let aside = path.with_extension("json.damaged");
            let _ = fs::copy(&path, &aside);
            eprintln!(
                "WARN {}: {error}. All jobs are off; the file is kept as {}",
                path.display(),
                aside.display()
            );
            Saved {
                unreadable: true,
                ..Saved::default()
            }
        }),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Saved::default(),
        Err(_) => Saved {
            unreadable: true,
            ..Saved::default()
        },
    }
}

impl Jobs {
    /// The state of the jobs. A process that does not serve the share reads it anew each time.
    fn inner(&self, share: &Path) -> MutexGuard<'_, Inner> {
        let mut inner = locked(&self.inner);
        if !self.serving.load(Ordering::Acquire) {
            inner.saved = load(share);
        }
        inner
    }

    fn save(&self, share: &Path, saved: &mut Saved) -> Result<(), String> {
        let folder = folder(share).map_err(|e| e.to_string())?;
        for kind in kinds::KINDS {
            let mut ended: Vec<String> = saved
                .runs
                .iter()
                .filter(|run| run.kind == kind.id && run.outcome != Outcome::Running)
                .map(|run| run.id.clone())
                .collect();
            ended.truncate(ended.len().saturating_sub(KEEP_RUNS));
            for id in &ended {
                let _ = fs::remove_file(folder.join(format!("{id}.log")));
            }
            saved.runs.retain(|run| !ended.contains(&run.id));
        }
        let text = serde_json::to_vec_pretty(saved).map_err(|e| e.to_string())?;
        rdt_share::mutation::write_atomic(&folder.join("jobs.json"), &text).map_err(|e| e.to_string())
    }

    /// The value of a setting of a job.
    pub(crate) fn setting(&self, share: &Path, kind: &str, key: &str) -> String {
        let inner = self.inner(share);
        let chosen = inner.saved.plans.get(kind).and_then(|plan| plan.settings.get(key));
        let setting = Kind::find(kind).and_then(|kind| kind.settings.iter().find(|setting| setting.key == key));
        match (chosen, setting) {
            // A choice of an older version may be gone.
            (Some(value), Some(setting)) if setting.choices.contains(&value.as_str()) => value.clone(),
            (_, Some(setting)) => setting.default.into(),
            _ => String::new(),
        }
    }

    /// The runs of a job, newest first, with the progress of those that run or wait for their turn.
    pub(crate) fn runs(&self, share: &Path, kind: &str) -> Vec<(Record, Option<Progress>)> {
        let inner = self.inner(share);
        inner
            .saved
            .runs
            .iter()
            .rev()
            .filter(|run| run.kind == kind)
            .map(|run| {
                let live = inner.live.get(&run.id);
                (run.clone(), live.map(|live| locked(&live.progress).clone()))
            })
            .collect()
    }

    fn cancel(&self, id: &str) -> bool {
        let inner = locked(&self.inner);
        let live = inner.live.get(id);
        if let Some(live) = live {
            live.cancelled.store(true, Ordering::Release);
        }
        live.is_some()
    }
}

/// What a job works with while it runs.
pub(crate) struct Run {
    pub state: AppState,
    /// What it was started for, empty for everything.
    pub items: Vec<String>,
    /// Nobody asked for it just now.
    pub scheduled: bool,
    live: Arc<Live>,
    log: Mutex<Option<File>>,
    results: Mutex<Vec<Item>>,
}

impl Run {
    #[cfg(test)]
    pub fn for_test(state: AppState, cancelled: bool) -> Self {
        let live = Live::default();
        live.cancelled.store(cancelled, Ordering::Release);
        Run {
            state,
            items: Vec::new(),
            scheduled: false,
            live: Arc::new(live),
            log: Mutex::default(),
            results: Mutex::default(),
        }
    }

    pub fn share(&self) -> String {
        self.state.share.root().display().to_string()
    }

    /// Add a line to the log. Never a password or a token: everybody who reads the share can read it.
    pub fn log(&self, line: &str) {
        let mut log = locked(&self.log);
        let Some(file) = log.as_mut() else { return };
        let _ = writeln!(file, "{}  {}", clock(now()), line.trim_end());
        if file.metadata().is_ok_and(|meta| meta.len() > MAX_LOG) {
            let _ = writeln!(file, "The log is full. The job goes on.");
            *log = None;
        }
    }

    pub fn progress(&self, text: &str, done: u64, total: u64) {
        *locked(&self.live.progress) = Progress {
            text: text.into(),
            done,
            total,
        };
    }

    pub fn cancelled(&self) -> bool {
        self.live.cancelled.load(Ordering::Acquire)
    }

    pub fn check(&self) -> Result<(), String> {
        if self.cancelled() {
            return Err("cancelled".into());
        }
        Ok(())
    }

    /// Note what became of one thing, for the pages that show it beside that thing.
    pub fn result(&self, name: &str, ok: bool, text: &str) {
        locked(&self.results).push(Item {
            name: name.into(),
            ok,
            text: text.into(),
        });
    }

    /// Run a command of this program, such as `["os", "update", <share>]`, with its output in the log.
    pub fn rdt(&self, args: &[&str]) -> Result<String, String> {
        let program = std::env::current_exe().map_err(|e| e.to_string())?;
        self.log(&format!("rdt {}", args.join(" ")));
        self.command(Command::new(program).args(args))
    }

    /// Run a program with its output in the log. A cancel ends it with everything it started.
    pub(crate) fn command(&self, command: &mut Command) -> Result<String, String> {
        self.program(command, "", true)
    }

    /// The same with `label` in front of the progress. Without `ends`, a cancel lets it finish: it cleans up.
    pub fn program(&self, command: &mut Command, label: &str, ends: bool) -> Result<String, String> {
        // A group of its own, so that a cancel reaches the programs it starts.
        #[cfg(unix)]
        std::os::unix::process::CommandExt::process_group(command, 0);
        let mut child = command
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .map_err(|e| e.to_string())?;
        let group = group::Group::of(&child);
        let pipes: [Option<Box<dyn Read + Send>>; 2] = [
            child.stdout.take().map(|pipe| Box::new(pipe) as _),
            child.stderr.take().map(|pipe| Box::new(pipe) as _),
        ];
        let last = Mutex::new(String::new());
        let status = std::thread::scope(|scope| {
            for pipe in pipes.into_iter().flatten() {
                scope.spawn(|| {
                    self.follow(pipe, |line| {
                        *locked(&last) = line.to_string();
                        self.progress(&format!("{label}{line}"), 0, 0);
                    })
                });
            }
            loop {
                match child.try_wait() {
                    Ok(Some(status)) => return Ok(status),
                    Ok(None) if ends && self.cancelled() => {
                        group.end(&mut child);
                        return Err("cancelled".to_string());
                    }
                    Ok(None) => std::thread::sleep(Duration::from_millis(200)),
                    Err(error) => {
                        group.end(&mut child);
                        return Err(error.to_string());
                    }
                }
            }
        })?;
        let last = last.into_inner().unwrap_or_default();
        if status.success() {
            Ok(last)
        } else {
            Err(if last.is_empty() { status.to_string() } else { last })
        }
    }

    /// Log what comes out of a program. A progress display redraws its line with a carriage return.
    fn follow(&self, mut pipe: Box<dyn Read + Send>, seen: impl Fn(&str)) {
        let mut buffer = [0; 8192];
        let mut line = Vec::new();
        let flush = |line: &mut Vec<u8>| {
            let text = String::from_utf8_lossy(line).trim().to_string();
            line.clear();
            if !text.is_empty() {
                self.log(&text);
                seen(&text);
            }
        };
        while let Ok(count @ 1..) = pipe.read(&mut buffer) {
            for byte in &buffer[..count] {
                match byte {
                    b'\n' | b'\r' => flush(&mut line),
                    byte if line.len() < 4000 => line.push(*byte),
                    _ => {}
                }
            }
        }
        flush(&mut line);
    }
}

/// Who runs and who waits in each lane, over all shares of this server.
static LANES: LazyLock<Mutex<HashMap<&'static str, VecDeque<String>>>> = LazyLock::new(Mutex::default);

/// A place in a lane, given up when it goes.
pub(crate) struct Place(&'static str, String);

impl Place {
    fn take(lane: &'static str, id: &str) -> Self {
        locked(&LANES).entry(lane).or_default().push_back(id.to_string());
        Place(lane, id.to_string())
    }

    fn first(&self) -> bool {
        locked(&LANES)
            .get(self.0)
            .and_then(VecDeque::front)
            .is_some_and(|id| *id == self.1)
    }
}

impl Drop for Place {
    fn drop(&mut self) {
        if let Some(queue) = locked(&LANES).get_mut(self.0) {
            queue.retain(|id| *id != self.1);
        }
    }
}

/// Wait for a turn in a lane, for work that is no job. `check` ends the wait. The turn ends with the value.
pub(crate) fn turn(lane: &'static str, check: impl Fn() -> std::io::Result<()>) -> std::io::Result<Place> {
    let place = Place::take(lane, &uuid::Uuid::new_v4().simple().to_string());
    while !place.first() {
        check()?;
        std::thread::sleep(Duration::from_millis(250));
    }
    Ok(place)
}

/// Start a job, for `items` only when there are some. Returns the ID of the run.
pub(crate) fn start(
    state: &AppState,
    kind: &'static Kind,
    items: Vec<String>,
    scheduled: bool,
) -> Result<String, ApiError> {
    state.check_writable()?;
    let refuse = |text: String| ApiError::new(StatusCode::CONFLICT, text);
    if !state.jobs.serving.load(Ordering::Acquire) {
        return Err(refuse("jobs run in the web server only (rdt serve)".into()));
    }
    if let Some(problem) = (kind.problem)(state) {
        return Err(refuse(problem));
    }
    let share = state.share.root();
    let mut inner = state.jobs.inner(share);
    if inner.active(kind).any(|run| run.items == items) {
        return Err(refuse(format!("{} is already running", kind.name)));
    }
    if inner.active(kind).count() >= MAX_WAITING {
        return Err(refuse(format!("{MAX_WAITING} runs are waiting already")));
    }
    let id = uuid::Uuid::new_v4().simple().to_string();
    let log = folder(share).and_then(|folder| {
        fs::create_dir_all(&folder)?;
        File::create(folder.join(format!("{id}.log")))
    });
    let log = log.map_err(|error| {
        ApiError::new(
            StatusCode::INTERNAL_SERVER_ERROR,
            format!("cannot write the log: {error}"),
        )
    })?;
    inner.saved.runs.push(Record {
        id: id.clone(),
        kind: kind.id.into(),
        items: items.clone(),
        scheduled,
        started: now(),
        finished: 0,
        outcome: Outcome::Running,
        text: String::new(),
        results: Vec::new(),
    });
    if let Err(error) = state.jobs.save(share, &mut inner.saved) {
        // A record without a run would count as running until the server restarts.
        inner.saved.runs.retain(|run| run.id != id);
        drop(log);
        if let Ok(folder) = folder(share) {
            let _ = fs::remove_file(folder.join(format!("{id}.log")));
        }
        return Err(ApiError::new(StatusCode::INTERNAL_SERVER_ERROR, error));
    }
    let live = Arc::new(Live::default());
    inner.live.insert(id.clone(), live.clone());
    let run = Run {
        state: state.clone(),
        items,
        scheduled,
        live,
        log: Mutex::new(Some(log)),
        results: Mutex::default(),
    };
    // Taken here, so that runs start in the order they were asked for.
    let place = Place::take(kind.lane(), &id);
    let own = id.clone();
    std::thread::spawn(move || work(run, kind, &own, place));
    Ok(id)
}

fn work(run: Run, kind: &Kind, id: &str, place: Place) {
    if !place.first() {
        run.progress("Waiting for another job to finish", 0, 0);
        run.log("waiting for another job to finish");
        while !place.first() && !run.cancelled() {
            std::thread::sleep(Duration::from_millis(250));
        }
    }
    run.progress("Starting", 0, 0);
    let result = run.check().and_then(|()| {
        std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| (kind.run)(&run)))
            .unwrap_or_else(|_| Err("the job stopped with an internal error; the log of the server has it".into()))
    });
    drop(place);
    let (outcome, text) = match result {
        Ok(text) => (Outcome::Done, text),
        Err(text) if run.cancelled() => (Outcome::Cancelled, text),
        Err(text) => (Outcome::Failed, text),
    };
    run.log(match outcome {
        Outcome::Done => "finished",
        Outcome::Cancelled => "cancelled",
        _ => "failed",
    });
    if !text.is_empty() && outcome != Outcome::Cancelled {
        run.log(&text);
    }
    let share = run.state.share.root();
    let mut inner = run.state.jobs.inner(share);
    if let Some(record) = inner.saved.runs.iter_mut().find(|record| record.id == id) {
        record.finished = now();
        record.outcome = outcome;
        record.text = text;
        record.results = std::mem::take(&mut locked(&run.results));
    }
    inner.live.remove(id);
    if let Err(error) = run.state.jobs.save(share, &mut inner.saved) {
        eprintln!("WARN jobs: {error}");
    }
}

/// Begin to serve the jobs of a share: read what is kept and watch the schedules.
pub(crate) fn spawn(state: AppState) {
    if state.read_only {
        return;
    }
    serve(&state);
    schedule_winget(&state);
    std::thread::spawn(move || {
        let mut cleared = 0;
        loop {
            tick(&state, now());
            if now().saturating_sub(cleared) >= 3600 {
                cleared = now();
                crate::osimport::clear_leftovers(&state.share);
            }
            std::thread::sleep(TICK);
        }
    });
}

/// Give a writable web server a current WinGet catalog without an admin setting up the job first.
fn schedule_winget(state: &AppState) {
    let share = state.share.root();
    let mut inner = state.jobs.inner(share);
    if inner.saved.unreadable || inner.saved.plans.contains_key("winget") {
        return;
    }

    let schedule = Schedule {
        enabled: true,
        every: Every::Daily,
        weekday: 0,
        days: 0,
        time: "02:00".into(),
        idle: true,
        catch_up: true,
    };
    let now = now();
    let next = if crate::winget::info(share).is_some() {
        schedule.next(now, &Here)
    } else {
        Some(now)
    };
    inner.saved.plans.insert(
        "winget".into(),
        Plan {
            schedule: Some(schedule),
            next,
            ..Plan::default()
        },
    );
    if let Err(error) = state.jobs.save(share, &mut inner.saved) {
        eprintln!("WARN jobs: {error}");
    }
}

pub(crate) fn serve(state: &AppState) {
    let share = state.share.root();
    let mut inner = state.jobs.inner(share);
    let mut cut = false;
    for run in &mut inner.saved.runs {
        if run.outcome == Outcome::Running {
            run.outcome = Outcome::Interrupted;
            run.finished = now();
            run.text = "The server ended while this ran. Start it again.".into();
            cut = true;
        }
    }
    state.jobs.serving.store(true, Ordering::Release);
    if cut {
        if let Err(error) = state.jobs.save(share, &mut inner.saved) {
            eprintln!("WARN jobs: {error}");
        }
    }
}

/// What keeps a job waiting that wants to be alone.
fn busy(state: &AppState, now: u64) -> Option<String> {
    let running = state
        .monitor
        .list()
        .iter()
        .filter(|d| d.status == "Running" && now.saturating_sub(d.last_seen) < SILENT)
        .count();
    match running {
        0 => rdt_share::mutation::lock_state(state.share.root())
            .is_ok_and(|lock| lock.held)
            .then(|| "Waiting: another program holds the share lock".into()),
        1 => Some("Waiting until 1 deployment is finished".into()),
        count => Some(format!("Waiting until {count} deployments are finished")),
    }
}

/// Start what is due at `now`.
fn tick(state: &AppState, now: u64) {
    let share = state.share.root();
    for kind in kinds::KINDS {
        let (schedule, next, waited) = {
            let inner = state.jobs.inner(share);
            let plan = inner.saved.plans.get(kind.id);
            let Some((schedule, next)) = plan.and_then(|plan| Some((plan.schedule.clone()?, plan.next?))) else {
                continue;
            };
            (schedule, next, inner.waiting.contains_key(kind.id))
        };
        if next > now {
            continue;
        }
        let missed = !waited && now - next > MISSED;
        let skipped = missed && !schedule.catch_up;
        // The time after this one passed while it waited: it is due once, not twice.
        let reason = (!skipped && schedule.idle).then(|| busy(state, now)).flatten();
        if let Some(reason) = reason {
            locked(&state.jobs.inner).waiting.insert(kind.id.into(), reason);
            continue;
        }
        let refused = if skipped {
            Some((Outcome::Missed, format!("The server did not run at {}", clock(next))))
        } else if state.jobs.inner(share).active(kind).any(|run| run.items.is_empty()) {
            // Somebody started it by hand, and it does the same.
            None
        } else {
            start(state, kind, Vec::new(), true)
                .err()
                .map(|error| (Outcome::Failed, error.message))
        };
        let mut inner = state.jobs.inner(share);
        inner.waiting.remove(kind.id);
        if let Some((outcome, text)) = refused {
            eprintln!("WARN job {}: {text}", kind.id);
            inner.saved.runs.push(Record {
                id: uuid::Uuid::new_v4().simple().to_string(),
                kind: kind.id.into(),
                items: Vec::new(),
                scheduled: true,
                started: now,
                finished: now,
                outcome,
                text,
                results: Vec::new(),
            });
        }
        if let Some(plan) = inner.saved.plans.get_mut(kind.id) {
            // Not a time that an admin set meanwhile.
            if plan.next == Some(next) {
                plan.next = plan.schedule.as_ref().and_then(|schedule| schedule.next(now, &Here));
            }
        }
        if let Err(error) = state.jobs.save(share, &mut inner.saved) {
            eprintln!("WARN jobs: {error}");
        }
    }
}

/// The end of the log of a run.
fn read_log(share: &Path, id: &str) -> std::io::Result<String> {
    let mut file = File::open(folder(share)?.join(format!("{id}.log")))?;
    let from = file.metadata()?.len().saturating_sub(SHOWN_LOG);
    file.seek(SeekFrom::Start(from))?;
    let mut bytes = Vec::new();
    file.take(SHOWN_LOG).read_to_end(&mut bytes)?;
    let text = String::from_utf8_lossy(&bytes);
    Ok(match from {
        0 => text.into_owned(),
        // Not the half line it begins with.
        _ => text.split_once('\n').map_or("", |(_, rest)| rest).to_string(),
    })
}

#[cfg(test)]
mod tests;
