//! What outlives the server process, in one SQLite file per share: the monitoring list, the deployments
//! that are closed for remote control, and a small record of every ended deployment for the statistics.
//!
//! The file is not on the share, where PCs could read it. A report only puts a name into a queue; a
//! thread of its own writes, so a slow disk never holds up a PC. A read-only server reads the file but
//! never writes it.

use std::collections::HashSet;
use std::path::Path;
use std::sync::{Arc, Condvar, Mutex, MutexGuard, PoisonError, RwLock};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use rusqlite::{params, Connection, OpenFlags, OptionalExtension};
use serde_json::Value;

use crate::diagnostics::store::{self, FOLDER};
use crate::monitor::{now, Deployment, Monitor};
use crate::run::Run;
use crate::statistics::Usuals;
use crate::{finish, AppState};

pub(crate) const DAYS: &str = "RDT_STATISTICS_DAYS";
const DEFAULT_DAYS: u64 = 730;
pub(crate) const MAX_DAYS: u64 = 3650;
const DAY: u64 = 86_400;

/// Between two writes. What is reported meanwhile is one write.
const PAUSE: Duration = Duration::from_secs(1);
const PURGE_EVERY: Duration = Duration::from_secs(3600);
/// Between two looks at all runs for the usual durations, while one PC after the other finishes.
const LEARN_EVERY: Duration = Duration::from_secs(60);
/// Between two tries while the disk does not take the changes.
const RETRY: Duration = Duration::from_secs(10);
/// Runs that wait for such a disk.
const MAX_WAITING: usize = 1000;
/// As many as `Screens` remembers.
const MAX_CLOSED: i64 = 5000;

const VERSION: i64 = 1;
const SCHEMA: &str = "
CREATE TABLE deployments (id TEXT PRIMARY KEY, data TEXT NOT NULL) WITHOUT ROWID;
CREATE TABLE closed (
  number INTEGER PRIMARY KEY, site TEXT NOT NULL, deployment TEXT NOT NULL, UNIQUE (site, deployment));
CREATE TABLE runs (
  number INTEGER PRIMARY KEY, time INTEGER NOT NULL, site TEXT NOT NULL, deployment TEXT NOT NULL,
  started INTEGER NOT NULL, summary TEXT NOT NULL, data TEXT NOT NULL, UNIQUE (site, deployment, started));
CREATE INDEX runs_time ON runs (time);
PRAGMA user_version = 1;
";

/// How long the records for the statistics stay. 0 keeps none.
pub(crate) fn statistics_days(setting: Option<&str>) -> u64 {
    setting
        .and_then(|value| value.trim().parse::<u64>().ok())
        .map_or(DEFAULT_DAYS, |days| days.min(MAX_DAYS))
}

#[derive(Default)]
struct Queue {
    touched: HashSet<String>,
    closed: Vec<(String, String)>,
    runs: Vec<Run>,
    stop: bool,
}

impl Queue {
    fn is_empty(&self) -> bool {
        self.touched.is_empty() && self.closed.is_empty() && self.runs.is_empty()
    }
}

pub(crate) struct History {
    db: Mutex<Connection>,
    queue: Mutex<Queue>,
    wake: Condvar,
    writable: bool,
    /// How long runs, and how long rows of the monitoring list stay.
    days: u64,
    list_days: u64,
    usuals: RwLock<Arc<Usuals>>,
    thread: Mutex<Option<JoinHandle<()>>>,
}

fn file_name(root: &Path) -> String {
    format!("{}.db", store::prefix(root))
}

/// Turn it on for a share the server is about to serve. Without it the server works as before, from memory.
pub(crate) async fn attach(mut state: AppState) -> Result<AppState, String> {
    tokio::task::spawn_blocking(move || {
        if let Err(error) = History::start(&mut state, &store::folder()) {
            eprintln!("WARN {error}. Monitoring starts empty after a restart, and there are no statistics");
            state.history = Err(error.into());
        }
        state
    })
    .await
    .map_err(|e| e.to_string())
}

/// Save what is still in the queue. Blocks.
pub(crate) fn stop(state: &AppState) {
    if let Ok(history) = &state.history {
        history.stop();
    }
}

/// A finish summary was stored under `id`. Open pages hear of it once the statistics have it too.
pub(crate) fn finished(state: &AppState, site: &str, id: &str, time: u64, summary: &Value) {
    let mut queued = false;
    if let Ok(history) = &state.history {
        let unique = summary.get("UniqueId").and_then(Value::as_str).unwrap_or_default();
        let deployment = state
            .monitor
            .get(&format!("verified:{}", unique.trim()))
            .filter(|d| d.site == site);
        queued = history.add(Run::from_summary(id, time, summary, site, deployment.as_ref()));
    }
    if !queued {
        state.monitor.summary_stored();
    }
}

impl History {
    pub(crate) fn start(state: &mut AppState, folder: &Path) -> Result<(), String> {
        let root = state.share.root().to_path_buf();
        let named = |error: &dyn std::fmt::Display| format!("{FOLDER} {}: {error}", folder.display());
        let path = folder.join(file_name(&root));
        if state.read_only && !path.is_file() {
            return Err("this server is read-only and has no history of the share".into());
        }
        let shares = crate::shares::folders(state);
        rdt_share::passwords::outside_shares(folder, &shares).map_err(|e| named(&e))?;
        if !state.read_only {
            rdt_agent::util::private_dir(folder).map_err(|e| named(&e))?;
        }
        let (db, new) = open(&path, state.read_only).map_err(|e| format!("cannot use {}: {e}", path.display()))?;
        let history = Arc::new(History {
            db: Mutex::new(db),
            queue: Mutex::default(),
            wake: Condvar::new(),
            writable: !state.read_only,
            days: state.statistics_days,
            list_days: state.finish_days,
            usuals: RwLock::default(),
            thread: Mutex::default(),
        });
        let known = |e: rusqlite::Error| format!("cannot read {}: {e}", path.display());
        for (site, deployment) in history.closed_before().map_err(known)? {
            state.screens.close(&site, &deployment);
        }
        let earlier = history.deployments().map_err(known)?;
        state.monitor.attach(history.clone(), earlier);
        if history.writable {
            let (writer, monitor) = (history.clone(), state.monitor.clone());
            let thread = std::thread::Builder::new()
                .name("history".into())
                .spawn(move || {
                    if new {
                        writer.import(&root);
                    }
                    writer.work(&monitor);
                })
                .map_err(|e| e.to_string())?;
            *history.thread.lock().unwrap_or_else(PoisonError::into_inner) = Some(thread);
        }
        history.learn();
        state.history = Ok(history);
        Ok(())
    }

    fn queue(&self) -> MutexGuard<'_, Queue> {
        self.queue.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn db(&self) -> MutexGuard<'_, Connection> {
        self.db.lock().unwrap_or_else(PoisonError::into_inner)
    }

    // ----- what the reports leave behind ------------------------------------

    /// A deployment of the monitoring list changed or is gone.
    pub(crate) fn touch(&self, id: &str) {
        if self.writable && self.queue().touched.insert(id.to_string()) {
            self.wake.notify_one();
        }
    }

    /// Nobody may control this PC any more, also after a restart of the server.
    pub(crate) fn closed(&self, site: &str, deployment: &str) {
        if self.writable {
            self.queue().closed.push((site.to_string(), deployment.to_string()));
            self.wake.notify_one();
        }
    }

    pub(crate) fn ended(&self, deployment: &Deployment) {
        self.add(Run::from_deployment(deployment));
    }

    fn add(&self, run: Run) -> bool {
        if !self.writable || self.days == 0 {
            return false;
        }
        let mut queue = self.queue();
        if queue.runs.len() >= MAX_WAITING {
            queue.runs.remove(0);
        }
        queue.runs.push(run);
        self.wake.notify_one();
        true
    }

    fn stop(&self) {
        self.queue().stop = true;
        self.wake.notify_one();
        let thread = self.thread.lock().unwrap_or_else(PoisonError::into_inner).take();
        if let Some(thread) = thread {
            let _ = thread.join();
        }
    }

    // ----- the writing thread ------------------------------------------------

    /// The finish summaries of the last days are a start for the statistics.
    fn import(&self, share: &Path) {
        if self.days == 0 {
            return;
        }
        let runs: Vec<Run> = finish::kept(share)
            .iter()
            .map(|(id, received, summary)| {
                let site = summary.get("Site").and_then(Value::as_str).unwrap_or_default();
                Run::from_summary(id, *received, summary, site, None)
            })
            .collect();
        let mut db = self.db();
        let mut save = || -> rusqlite::Result<()> {
            let tx = db.transaction()?;
            for run in &runs {
                add_run(&tx, run)?;
            }
            tx.commit()
        };
        if let Err(error) = save() {
            eprintln!("WARN monitoring history: {error}");
        }
        drop(db);
        self.learn();
    }

    fn work(&self, monitor: &Monitor) {
        let mut purge = Instant::now();
        let mut failing = false;
        let mut next = Instant::now();
        let (mut news, mut learn) = (false, Instant::now());
        loop {
            if news && Instant::now() >= learn {
                self.learn();
                news = false;
                learn = Instant::now() + LEARN_EVERY;
            }
            if Instant::now() >= purge {
                purge = Instant::now() + PURGE_EVERY;
                monitor.forget_before(now().saturating_sub(self.list_days * DAY));
                if let Err(error) = self.purge(now()) {
                    eprintln!("WARN monitoring history: {error}");
                }
            }
            let work = self.wait(if news { purge.min(learn) } else { purge }, next);
            let written = self.write(monitor, &work);
            next = Instant::now() + PAUSE;
            // A run without its summary has no steps to learn from.
            if work.runs.iter().any(|run| !run.summary.is_empty()) {
                monitor.summary_stored();
                news = true;
            }
            if let Err(error) = written {
                if !failing {
                    eprintln!("WARN monitoring history: {error}; trying again");
                }
                failing = true;
                if work.stop {
                    return;
                }
                self.put_back(work);
                continue;
            }
            failing = false;
            if work.stop {
                return;
            }
        }
    }

    /// What there is to write, but not before `next`. The end of a remote access does not wait for that.
    fn wait(&self, until: Instant, next: Instant) -> Queue {
        let left = until.saturating_duration_since(Instant::now());
        let queue = self
            .wake
            .wait_timeout_while(self.queue(), left, |q| q.is_empty() && !q.stop)
            .unwrap_or_else(PoisonError::into_inner)
            .0;
        let left = next.saturating_duration_since(Instant::now());
        let mut queue = self
            .wake
            .wait_timeout_while(queue, left, |q| !q.is_empty() && q.closed.is_empty() && !q.stop)
            .unwrap_or_else(PoisonError::into_inner)
            .0;
        let stop = queue.stop;
        Queue {
            stop,
            ..std::mem::take(&mut *queue)
        }
    }

    fn put_back(&self, work: Queue) {
        let mut queue = self.queue();
        queue.touched.extend(work.touched);
        queue.closed.splice(0..0, work.closed);
        queue.runs.splice(0..0, work.runs);
        let extra = queue.runs.len().saturating_sub(MAX_WAITING);
        queue.runs.drain(..extra);
        let _ = self.wake.wait_timeout_while(queue, RETRY, |q| !q.stop);
    }

    fn write(&self, monitor: &Monitor, work: &Queue) -> Result<(), String> {
        if work.is_empty() {
            return Ok(());
        }
        // Read before the database is locked: reports wait for the list, but never for the disk.
        let rows: Vec<(&String, Option<String>)> = work
            .touched
            .iter()
            .map(|id| (id, monitor.get(id).and_then(|d| serde_json::to_string(&d).ok())))
            .collect();
        let mut db = self.db();
        let mut save = || -> rusqlite::Result<()> {
            let tx = db.transaction()?;
            for (id, data) in &rows {
                match data {
                    Some(data) => tx
                        .prepare_cached("INSERT OR REPLACE INTO deployments (id, data) VALUES (?1, ?2)")?
                        .execute(params![id, data])?,
                    None => tx.execute("DELETE FROM deployments WHERE id = ?1", [id])?,
                };
            }
            for (site, deployment) in &work.closed {
                tx.execute(
                    "INSERT OR IGNORE INTO closed (site, deployment) VALUES (?1, ?2)",
                    [site, deployment],
                )?;
            }
            for run in &work.runs {
                add_run(&tx, run)?;
            }
            tx.commit()
        };
        save().map_err(|e| e.to_string())
    }

    fn purge(&self, now: u64) -> Result<(), String> {
        let db = self.db();
        let clean = || -> rusqlite::Result<()> {
            // From before the clock was set back: its age counts from now on.
            db.execute("UPDATE runs SET time = ?1 WHERE time > ?1 + 86400", [int(now)])?;
            let oldest = if self.days == 0 {
                u64::MAX
            } else {
                now.saturating_sub(self.days * DAY)
            };
            db.execute("DELETE FROM runs WHERE time < ?1", [int(oldest)])?;
            db.execute(
                "DELETE FROM closed WHERE number <= (SELECT MAX(number) FROM closed) - ?1",
                [MAX_CLOSED],
            )?;
            Ok(())
        };
        clean().map_err(|e| e.to_string())
    }

    fn learn(&self) {
        match self.runs(now().saturating_sub(180 * DAY)) {
            Ok(runs) => *self.usuals.write().unwrap_or_else(PoisonError::into_inner) = Arc::new(Usuals::learn(&runs)),
            Err(error) => eprintln!("WARN monitoring history: {error}"),
        }
    }

    // ----- reading -----------------------------------------------------------

    pub(crate) fn usuals(&self) -> Arc<Usuals> {
        self.usuals.read().unwrap_or_else(PoisonError::into_inner).clone()
    }

    pub(crate) fn days(&self) -> u64 {
        self.days
    }

    /// The runs that ended since `time`, newest first.
    pub(crate) fn runs(&self, since: u64) -> Result<Vec<Run>, String> {
        let since = since.max(now().saturating_sub(self.days * DAY));
        let db = self.db();
        let read = || -> rusqlite::Result<Vec<Run>> {
            let mut statement =
                db.prepare_cached("SELECT time, data FROM runs WHERE time >= ?1 ORDER BY time DESC, number DESC")?;
            let rows = statement.query_map([int(since)], |row| {
                Ok((row.get::<_, i64>(0)?, row.get::<_, String>(1)?))
            })?;
            let mut runs = Vec::new();
            for row in rows {
                let (time, data) = row?;
                if let Ok(run) = serde_json::from_str::<Run>(&data) {
                    runs.push(Run {
                        time: time.unsigned_abs(),
                        ..run
                    });
                }
            }
            Ok(runs)
        };
        read().map_err(|e| e.to_string())
    }

    fn deployments(&self) -> rusqlite::Result<Vec<Deployment>> {
        let db = self.db();
        let mut statement = db.prepare("SELECT data FROM deployments")?;
        let rows = statement.query_map([], |row| row.get::<_, String>(0))?;
        let mut list = Vec::new();
        for data in rows {
            list.extend(
                serde_json::from_str::<Deployment>(&data?)
                    .ok()
                    .filter(|d| !d.id.is_empty()),
            );
        }
        Ok(list)
    }

    fn closed_before(&self) -> rusqlite::Result<Vec<(String, String)>> {
        let db = self.db();
        let mut statement = db.prepare("SELECT site, deployment FROM closed ORDER BY number")?;
        let rows = statement.query_map([], |row| Ok((row.get(0)?, row.get(1)?)))?;
        rows.collect()
    }
}

/// SQLite has signed numbers only.
fn int(value: u64) -> i64 {
    i64::try_from(value).unwrap_or(i64::MAX)
}

/// The database, and whether it is new.
fn open(path: &Path, read_only: bool) -> Result<(Connection, bool), String> {
    let flags = if read_only {
        OpenFlags::SQLITE_OPEN_READ_ONLY
    } else {
        OpenFlags::SQLITE_OPEN_READ_WRITE | OpenFlags::SQLITE_OPEN_CREATE
    };
    let db = Connection::open_with_flags(path, flags | OpenFlags::SQLITE_OPEN_NO_MUTEX).map_err(|e| e.to_string())?;
    db.busy_timeout(Duration::from_secs(10)).map_err(|e| e.to_string())?;
    let version: i64 = db
        .pragma_query_value(None, "user_version", |row| row.get(0))
        .map_err(|e| e.to_string())?;
    match version {
        VERSION => Ok((db, false)),
        0 if !read_only => {
            db.execute_batch(&format!("BEGIN;{SCHEMA}COMMIT;"))
                .map_err(|e| e.to_string())?;
            Ok((db, true))
        }
        0 => Err("it is empty".into()),
        _ => Err("a newer version of rdt wrote it".into()),
    }
}

/// The finish summary replaces the entry its last report left. A summary of a deployment the monitoring
/// list no longer has belongs to the newest entry without one.
fn add_run(db: &Connection, run: &Run) -> rusqlite::Result<()> {
    let mut run = run.clone();
    if run.started == 0 {
        let waiting = db
            .query_row(
                "SELECT started FROM runs WHERE site = ?1 AND deployment = ?2 AND summary = '' ORDER BY time DESC LIMIT 1",
                [&run.site, &run.deployment],
                |row| row.get::<_, i64>(0),
            )
            .optional()?;
        run.started = waiting.map_or(run.time, i64::unsigned_abs);
    }
    let data = serde_json::to_string(&run).unwrap_or_default();
    db.prepare_cached(
        "INSERT INTO runs (time, site, deployment, started, summary, data) VALUES (?1, ?2, ?3, ?4, ?5, ?6)
         ON CONFLICT (site, deployment, started) DO UPDATE
         SET time = excluded.time, summary = excluded.summary, data = excluded.data WHERE excluded.summary <> ''",
    )?
    .execute(params![
        int(run.time),
        run.site,
        run.deployment,
        int(run.started),
        run.summary,
        data
    ])?;
    Ok(())
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use crate::monitor::PostEvent;
    use crate::run::Part;
    use crate::share::Share;
    use serde_json::json;

    /// A server for `share` that keeps its history in `folder`.
    pub(crate) fn serve(share: &Path, folder: &Path) -> AppState {
        let mut state = AppState::new(Share::new(share).unwrap(), Some("admin".into()), false);
        state.event_token = Some("reporter".into());
        History::start(&mut state, folder).unwrap();
        state
    }

    pub(crate) fn report(state: &AppState, site: &str, id: &str, message: &str, step: &str) {
        let event = PostEvent {
            unique_id: id.into(),
            computer_name: format!("PC-{id}"),
            message_id: message.into(),
            step_name: step.into(),
            task_sequence: "W11".into(),
            model: "Model A".into(),
            message: format!("{step} of {id}"),
            ..PostEvent::default()
        };
        crate::screens::heard(state, site, &event);
        assert!(state.monitor.record_from(&event, true, site));
    }

    /// Save everything, and learn from it without the pause.
    pub(crate) fn stop_and_learn(state: &AppState) {
        stop(state);
        history(state).learn();
    }

    fn history(state: &AppState) -> Arc<History> {
        state.history.clone().unwrap()
    }

    #[test]
    fn the_usual_durations_follow_the_first_summary_and_then_wait() {
        let (share, folder) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
        let state = serve(share.path(), folder.path());
        let summary = |i: usize| {
            json!({ "UniqueId": i.to_string(), "Result": "Success", "TaskSequence": "W11", "Model": "Model A",
                "Steps": [{ "Name": "Apply", "Status": "done", "Seconds": 600 }] })
        };
        let known = || {
            let running = Deployment {
                status: "Running".into(),
                step_name: "Apply".into(),
                task_sequence: "W11".into(),
                model: "Model A".into(),
                ..Deployment::default()
            };
            history(&state).usuals().of(&running).map(|usual| usual.runs)
        };
        let runs = (0..5).map(|i| Run::from_summary(&format!("s{i}"), now(), &summary(i), "", None));
        history(&state).queue().runs.extend(runs);
        history(&state).wake.notify_one();
        for _ in 0..200 {
            if known().is_some() {
                break;
            }
            std::thread::sleep(Duration::from_millis(50));
        }
        let first = known().expect("learned at once");
        finished(&state, "", "s9", now(), &summary(9));
        stop(&state);
        assert_eq!(known(), Some(first), "not again within a minute");
        history(&state).learn();
        assert_eq!(known(), Some(6));
    }

    #[test]
    fn a_restarted_server_shows_the_same_list_and_keeps_finished_pcs_closed() {
        let (share, folder) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
        let folder = folder.path().join("state");
        let first = serve(share.path(), &folder);
        report(&first, "", "1", "41001", "Apply");
        report(&first, "Branch", "2", "41001", "Apply");
        report(&first, "Branch", "2", "41015", "");
        report(&first, "", "3", "41014", "Drivers");
        report(&first, "", "4", "41001", "Apply");
        first.monitor.remove("verified:4");
        let before = first.monitor.list();
        stop(&first);

        let second = serve(share.path(), &folder);
        let mut after = second.monitor.list();
        after.sort_by(|a, b| a.id.cmp(&b.id));
        let names: Vec<_> = after
            .iter()
            .map(|d| (d.id.as_str(), d.site.as_str(), d.status.as_str(), d.events.len()))
            .collect();
        assert_eq!(
            names,
            [
                ("verified:1", "", "Running", 1),
                ("verified:2", "Branch", "Success", 2),
                ("verified:3", "", "Failed", 1)
            ]
        );
        assert_eq!(before.len(), 3);
        assert!(second.screens.is_closed("Branch", "2"));
        assert!(!second.screens.is_closed("", "1") && !second.screens.is_closed("", "3"));
        // A deployment goes on where it was.
        report(&second, "", "1", "41015", "");
        assert_eq!(second.monitor.get("verified:1").unwrap().events.len(), 2);
        stop(&second);
        assert!(
            std::fs::read_dir(share.path()).unwrap().next().is_none(),
            "nothing on the share"
        );
    }

    #[test]
    fn a_summary_completes_its_run_and_every_try_counts() {
        let (share, folder) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
        let state = serve(share.path(), folder.path());
        report(&state, "", "1", "41014", "Drivers");
        let summary = json!({
            "UniqueId": "1", "ComputerName": "PC-1", "TaskSequence": "Windows 11", "OperatingSystem": "Windows 11 Pro",
            "Result": "Failed", "ExitCode": 5, "Message": "secret text", "ActiveSeconds": 90, "Warnings": 2, "Errors": "1",
            "Steps": [{"Name": "Format", "Status": "done", "Seconds": 30}, {"Name": "Install Tool", "Status": "failed", "Seconds": 60},
                      {"Name": "Later", "Status": "pending", "Seconds": null}],
            "Applications": [{"Name": "Tool", "Status": "failed"}, {"Name": "Never", "Status": "pending"}]
        });
        finished(&state, "", "aa", now(), &summary);
        // Another site cannot speak for this deployment.
        finished(
            &state,
            "Branch",
            "bb",
            now(),
            &json!({"UniqueId": "1", "Result": "Success"}),
        );
        // Anybody can send unverified reports: they are no runs.
        state.monitor.post(&PostEvent {
            unique_id: "9".into(),
            message_id: "41014".into(),
            ..PostEvent::default()
        });
        stop(&state);
        let runs = history(&state).runs(0).unwrap();
        assert_eq!(runs.len(), 2);
        let run = runs.iter().find(|r| r.site.is_empty()).unwrap();
        assert_eq!(
            (run.summary.as_str(), run.sequence.as_str(), run.sequence_id.as_str()),
            ("aa", "Windows 11", "W11")
        );
        assert_eq!((run.model.as_str(), run.code, run.seconds), ("Model A", Some(5), 90));
        assert_eq!(
            (run.warnings, run.errors, run.failed_step.as_str()),
            (2, 1, "Install Tool")
        );
        assert_eq!(run.steps.len(), 2);
        let tool = Part {
            name: "Tool".into(),
            seconds: 60,
            failed: true,
        };
        assert_eq!(run.applications, [tool]);
        assert!(!serde_json::to_string(&runs).unwrap().contains("secret text"));

        // The next try of the same deployment is a run of its own.
        let db = history(&state);
        let mut again = run.clone();
        again.started += 60;
        again.success = true;
        add_run(&db.db(), &again).unwrap();
        // One whose deployment nobody knows any more goes to the entry that waits for it, or stands alone.
        let mut late = Run::from_summary("cc", now(), &json!({"UniqueId": "7", "Result": "Failed"}), "", None);
        add_run(&db.db(), &late).unwrap();
        late.summary.clear();
        late.started = 5;
        late.deployment = "8".into();
        add_run(&db.db(), &late).unwrap();
        late.summary = "dd".into();
        late.started = 0;
        add_run(&db.db(), &late).unwrap();
        let runs = db.runs(0).unwrap();
        assert_eq!(runs.len(), 5);
        assert_eq!(runs.iter().find(|r| r.deployment == "8").unwrap().summary, "dd");
    }

    #[test]
    fn a_run_that_goes_on_after_its_failure_stays_one_record() {
        let (share, folder) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
        let state = serve(share.path(), folder.path());
        report(&state, "", "1", "41001", "Apply");
        report(&state, "", "1", "41014", "Drivers");
        let summary = |result: &str| json!({"UniqueId": "1", "Result": result, "CanFinish": result == "Failed"});
        finished(&state, "", "aa", now(), &summary("Failed"));
        report(&state, "", "1", "41018", "");
        report(&state, "", "1", "41001", "Drivers");
        report(&state, "", "1", "41015", "");
        finished(&state, "", "bb", now(), &summary("Success"));
        stop(&state);
        let runs = history(&state).runs(0).unwrap();
        assert_eq!(runs.len(), 1);
        assert_eq!((runs[0].summary.as_str(), runs[0].success), ("bb", true));
    }

    #[test]
    fn records_go_after_their_time_and_0_days_keep_none() {
        let (share, folder) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
        let state = serve(share.path(), folder.path());
        let db = history(&state);
        for (id, time) in [
            ("old", now() - 731 * DAY),
            ("new", now() - 729 * DAY),
            ("future", now() + 30 * DAY),
        ] {
            let run = Run::from_summary(id, time, &json!({"UniqueId": id}), "", None);
            add_run(&db.db(), &run).unwrap();
        }
        db.purge(now()).unwrap();
        let ids: Vec<String> = db.runs(0).unwrap().into_iter().map(|r| r.deployment).collect();
        assert_eq!(ids, ["future", "new"]);
        assert!(db.runs(0).unwrap()[0].time <= now(), "a time in the future becomes now");
        report(&state, "", "1", "41001", "Apply");
        state.monitor.forget_before(now() + 1);
        stop(&state);
        assert!(db.deployments().unwrap().is_empty());
        drop((db, state));

        let mut off = AppState::new(Share::new(share.path()).unwrap(), None, false);
        off.statistics_days = 0;
        History::start(&mut off, folder.path()).unwrap();
        report(&off, "", "2", "41014", "Apply");
        stop(&off);
        let count = |db: &History| -> i64 {
            db.db()
                .query_row("SELECT COUNT(*) FROM runs", [], |row| row.get(0))
                .unwrap()
        };
        assert_eq!(count(&history(&off)), 0);
        assert_eq!(
            history(&off).deployments().unwrap().len(),
            1,
            "the list is no statistic"
        );
        assert_eq!(statistics_days(None), 730);
        assert_eq!(statistics_days(Some("99999")), MAX_DAYS);
        assert_eq!(statistics_days(Some("x")), 730);
    }

    #[test]
    fn a_read_only_server_reads_the_history_and_writes_nothing() {
        let (share, folder) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
        let open = || AppState::new(Share::new(share.path()).unwrap(), None, true);
        let missing = folder.path().join("none");
        assert!(History::start(&mut open(), &missing).is_err());
        assert!(!missing.exists());

        let first = serve(share.path(), folder.path());
        report(&first, "", "1", "41001", "Apply");
        stop(&first);
        drop(first);
        let file = folder.path().join(file_name(Share::new(share.path()).unwrap().root()));
        let before = std::fs::read(&file).unwrap();
        let mut second = open();
        History::start(&mut second, folder.path()).unwrap();
        assert_eq!(second.monitor.list().len(), 1);
        report(&second, "", "1", "41014", "Apply");
        report(&second, "", "2", "41015", "Apply");
        stop(&second);
        assert_eq!(second.monitor.list().len(), 2, "from memory, as before");
        assert_eq!(std::fs::read(&file).unwrap(), before);
    }

    #[test]
    fn the_file_is_never_inside_a_share_and_a_broken_one_is_left_alone() {
        let (share, folder) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
        let open = || AppState::new(Share::new(share.path()).unwrap(), None, false);
        let inside = share.path().join("a/b");
        let error = History::start(&mut open(), &inside).unwrap_err();
        assert!(
            error.contains("inside a share") && !share.path().join("a").exists(),
            "{error}"
        );

        let file = folder.path().join(file_name(Share::new(share.path()).unwrap().root()));
        std::fs::write(&file, "this is no database, and longer than its header is").unwrap();
        assert!(History::start(&mut open(), folder.path()).is_err());
        assert!(std::fs::read_to_string(&file).unwrap().starts_with("this is"));
    }

    #[test]
    fn kept_summaries_start_the_statistics() {
        let (share, folder) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
        let mut state = AppState::new(Share::new(share.path()).unwrap(), None, false);
        let body = json!({"summary": {"UniqueId": "1", "Result": "Success", "ActiveSeconds": 5}, "log": "x"});
        finish::take(&state, "Branch", body).unwrap();
        History::start(&mut state, folder.path()).unwrap();
        stop(&state);
        let runs = history(&state).runs(0).unwrap();
        assert_eq!((runs.len(), runs[0].site.as_str(), runs[0].seconds), (1, "Branch", 5));
        drop(state);
        let again = serve(share.path(), folder.path());
        stop(&again);
        assert_eq!(history(&again).runs(0).unwrap().len(), 1, "only once");
    }
}
