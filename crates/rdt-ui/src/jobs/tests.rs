use super::schedule::Every;
use super::*;
use crate::share::Share;
use axum::body::{to_bytes, Body};
use axum::http::Request;
use serde_json::{json, Value};
use std::time::Instant;

fn state(dir: &Path) -> AppState {
    let state = AppState::new(Share::new(dir).unwrap(), None, false);
    serve(&state);
    state
}

#[test]
fn winget_refresh_defaults_to_now_on_a_fresh_share_and_keeps_an_opt_out() {
    let dir = tempfile::tempdir().unwrap();
    let first = state(dir.path());
    let before = now();
    schedule_winget(&first);
    let saved = load(dir.path());
    let plan = &saved.plans["winget"];
    let defaults = plan.schedule.as_ref().unwrap();
    assert!(defaults.enabled && defaults.idle && defaults.catch_up);
    assert_eq!(defaults.every, Every::Daily);
    assert_eq!(defaults.time, "02:00");
    assert!((before..=now()).contains(&plan.next.unwrap()));

    {
        let mut inner = first.jobs.inner(dir.path());
        let plan = inner.saved.plans.get_mut("winget").unwrap();
        plan.schedule.as_mut().unwrap().enabled = false;
        plan.next = None;
        first.jobs.save(dir.path(), &mut inner.saved).unwrap();
    }
    let restarted = state(dir.path());
    schedule_winget(&restarted);
    let saved = load(dir.path());
    let plan = &saved.plans["winget"];
    assert!(!plan.schedule.as_ref().unwrap().enabled);
    assert_eq!(plan.next, None);
}

/// A job that waits for its cancel, or does what its item says.
fn act(run: &Run) -> Result<String, String> {
    match run.items.first().map(String::as_str) {
        Some("wait") => {
            run.progress("waiting", 1, 2);
            while !run.cancelled() {
                std::thread::sleep(Duration::from_millis(10));
            }
            Err("stopped".into())
        }
        Some("panic") => panic!("as asked"),
        Some("fail") => {
            run.result("Lenovo 21CB", false, "no pack");
            Err("one failed".into())
        }
        _ => {
            run.log("a line");
            Ok("fine".into())
        }
    }
}

static ACT: Kind = Kind {
    id: "act",
    name: "Act",
    run: act,
    ..Kind::NEW
};
static NEIGHBOUR: Kind = Kind {
    id: "neighbour",
    name: "Neighbour",
    lane: "act",
    run: act,
    ..Kind::NEW
};
static BROKEN: Kind = Kind {
    id: "broken",
    problem: |_| Some("not here".into()),
    ..Kind::NEW
};

fn finished(state: &AppState, kind: &Kind, id: &str) -> Record {
    let started = Instant::now();
    loop {
        let runs = state.jobs.runs(state.share.root(), kind.id);
        let (run, _) = runs.into_iter().find(|(run, _)| run.id == id).unwrap();
        if run.outcome != Outcome::Running {
            return run;
        }
        assert!(started.elapsed() < Duration::from_secs(30), "{run:?}");
        std::thread::sleep(Duration::from_millis(20));
    }
}

fn items(text: &str) -> Vec<String> {
    vec![text.into()]
}

#[test]
fn a_run_is_kept_with_its_outcome_and_log() {
    let dir = tempfile::tempdir().unwrap();
    let state = state(dir.path());
    static OWN: Kind = Kind {
        lane: "kept",
        ..Kind {
            id: "kept",
            run: act,
            ..Kind::NEW
        }
    };
    for (text, outcome) in [
        ("", Outcome::Done),
        ("fail", Outcome::Failed),
        ("panic", Outcome::Failed),
    ] {
        let id = start(&state, &OWN, items(text), false).unwrap();
        let run = finished(&state, &OWN, &id);
        assert_eq!(run.outcome, outcome);
        assert!(!run.text.is_empty() && run.finished >= run.started);
        assert_eq!(run.results.len(), usize::from(text == "fail"));
        let log = read_log(dir.path(), &id).unwrap();
        assert_eq!(log.contains("a line"), text.is_empty(), "{log}");
    }
    let again = AppState::new(Share::new(dir.path()).unwrap(), None, false);
    assert_eq!(again.jobs.runs(dir.path(), "kept").len(), 3, "a restart keeps them");
    assert_eq!(
        start(&again, &OWN, Vec::new(), false).unwrap_err().status,
        StatusCode::CONFLICT
    );
}

#[test]
fn the_backup_job_fills_the_folder_of_the_page_backups() {
    let dir = tempfile::tempdir().unwrap();
    let (share, safe) = (dir.path().join("share"), dir.path().join("safe"));
    std::fs::create_dir_all(share.join("Control")).unwrap();
    std::fs::write(
        share.join("Control/CustomSettings.ini"),
        "[Settings]\nPriority=Default\n",
    )
    .unwrap();
    std::env::set_var("RDT_BACKUP_DIR", &safe);
    let state = state(&share);
    let kind = Kind::find("backup").unwrap();
    let id = start(&state, kind, Vec::new(), false).unwrap();
    let run = finished(&state, kind, &id);
    // The rules, and the schedules of the jobs.
    assert_eq!((run.outcome, run.text.as_str()), (Outcome::Done, "2 files"), "{run:?}");
    let made = rdt_share::tools::backup::list(&safe).unwrap();
    assert_eq!(made.len(), 1);
}

#[test]
fn one_lane_runs_one_job_and_a_cancel_reaches_both() {
    let dir = tempfile::tempdir().unwrap();
    let state = state(dir.path());
    let share = dir.path();
    let first = start(&state, &ACT, items("wait"), false).unwrap();
    let second = start(&state, &NEIGHBOUR, Vec::new(), false).unwrap();
    let third = start(&state, &NEIGHBOUR, items("wait"), false).unwrap();
    assert_eq!(
        start(&state, &ACT, items("wait"), false).unwrap_err().status,
        StatusCode::CONFLICT,
        "not the same work twice"
    );
    std::thread::sleep(Duration::from_millis(400));
    let progress = |kind: &str, id: &str| {
        let runs = state.jobs.runs(share, kind);
        runs.into_iter().find(|(run, _)| run.id == id).unwrap().1.unwrap()
    };
    assert_eq!(progress("act", &first).total, 2);
    assert!(progress("neighbour", &second)
        .text
        .starts_with("Waiting for another job"));
    // One that waits can be cancelled, and the lane goes on with the next.
    assert!(state.jobs.cancel(&third));
    assert_eq!(finished(&state, &NEIGHBOUR, &third).outcome, Outcome::Cancelled);
    assert!(state.jobs.cancel(&first));
    assert_eq!(finished(&state, &ACT, &first).outcome, Outcome::Cancelled);
    assert_eq!(finished(&state, &NEIGHBOUR, &second).outcome, Outcome::Done);
    assert!(!state.jobs.cancel(&first));
}

/// The page Backups makes its backup in the lane of the job.
#[test]
fn other_work_waits_for_its_turn_in_a_lane() {
    let stop = || Err(std::io::Error::other("stop"));
    let first = turn("a lane", stop).unwrap();
    assert!(turn("a lane", stop).is_err(), "the first is not done");
    drop(first);
    assert!(turn("a lane", stop).is_ok(), "nobody is left in it");
}

#[test]
fn nothing_starts_where_it_cannot_run() {
    let dir = tempfile::tempdir().unwrap();
    let error = start(&state(dir.path()), &BROKEN, Vec::new(), false).unwrap_err();
    assert_eq!(
        (error.status, error.message.as_str()),
        (StatusCode::CONFLICT, "not here")
    );
    let locked = AppState::new(Share::new(dir.path()).unwrap(), None, true);
    serve(&locked);
    assert_eq!(
        start(&locked, &ACT, Vec::new(), false).unwrap_err().status,
        StatusCode::FORBIDDEN
    );
}

#[test]
fn a_run_that_a_restart_cut_off_says_so() {
    let dir = tempfile::tempdir().unwrap();
    let folder = dir.path().join(FOLDER);
    fs::create_dir_all(&folder).unwrap();
    let text = json!({"runs": [{"id": "1", "kind": "winget", "scheduled": true, "started": 5, "outcome": "running"}]});
    fs::write(folder.join("jobs.json"), text.to_string()).unwrap();
    let state = state(dir.path());
    let runs = state.jobs.runs(dir.path(), "winget");
    assert_eq!(runs[0].0.outcome, Outcome::Interrupted);
    // Damaged state turns the jobs off and is kept.
    fs::write(folder.join("jobs.json"), "{").unwrap();
    assert!(self::state(dir.path()).jobs.runs(dir.path(), "winget").is_empty());
    assert!(folder.join("jobs.json.damaged").is_file());
}

#[test]
fn old_runs_and_their_logs_go() {
    let dir = tempfile::tempdir().unwrap();
    let state = state(dir.path());
    let folder = dir.path().join(FOLDER);
    fs::create_dir_all(&folder).unwrap();
    let mut saved = Saved::default();
    for n in 0..KEEP_RUNS + 3 {
        fs::write(folder.join(format!("{n}.log")), "x").unwrap();
        saved.runs.push(Record {
            id: n.to_string(),
            kind: "winget".into(),
            items: Vec::new(),
            scheduled: false,
            started: 1,
            finished: 2,
            // Still running: it stays however old it is.
            outcome: if n == 0 { Outcome::Running } else { Outcome::Done },
            text: String::new(),
            results: Vec::new(),
        });
    }
    state.jobs.save(dir.path(), &mut saved).unwrap();
    assert_eq!(saved.runs.len(), KEEP_RUNS + 1);
    assert!(folder.join("0.log").is_file() && !folder.join("2.log").exists() && folder.join("3.log").is_file());
}

/// The winget job, due at `next`. It cannot reach the internet here: `refresh_lock` is taken.
fn due(state: &AppState, next: u64, idle: bool, catch_up: bool) {
    let schedule = Schedule {
        enabled: true,
        every: Every::Daily,
        time: "02:00".into(),
        idle,
        catch_up,
        ..Schedule::off()
    };
    let plan = Plan {
        schedule: Some(schedule),
        next: Some(next),
        settings: BTreeMap::new(),
    };
    locked(&state.jobs.inner).saved.plans.insert("winget".into(), plan);
}

fn next(state: &AppState) -> u64 {
    locked(&state.jobs.inner).saved.plans["winget"].next.unwrap()
}

#[test]
fn a_due_job_starts_once_and_after_a_downtime_only_when_wanted() {
    let dir = tempfile::tempdir().unwrap();
    let state = state(dir.path());
    let _taken = state.refresh_lock.try_lock().unwrap();
    let now = 1_798_070_400;
    due(&state, now + 1, false, true);
    tick(&state, now);
    assert!(state.jobs.runs(dir.path(), "winget").is_empty(), "not yet");
    tick(&state, now + 1);
    let runs = state.jobs.runs(dir.path(), "winget");
    assert_eq!((runs.len(), runs[0].0.scheduled), (1, true));
    assert!(next(&state) > now + 1);
    let id = runs[0].0.id.clone();
    let kind = Kind::find("winget").unwrap();
    assert!(finished(&state, kind, &id).text.contains("already running"));

    due(&state, now - 86_400, false, false);
    tick(&state, now);
    let runs = state.jobs.runs(dir.path(), "winget");
    assert_eq!((runs.len(), runs[0].0.outcome), (2, Outcome::Missed));
    assert!(next(&state) > now);
    due(&state, now - 86_400, false, true);
    tick(&state, now);
    let runs = state.jobs.runs(dir.path(), "winget");
    assert_eq!(runs.len(), 3);
    assert_ne!(finished(&state, kind, &runs[0].0.id).outcome, Outcome::Missed);
}

#[test]
fn a_schedule_that_meets_a_run_by_hand_adds_no_failure() {
    let dir = tempfile::tempdir().unwrap();
    let state = state(dir.path());
    let now = 1_798_070_400;
    locked(&state.jobs.inner).saved.runs.push(Record {
        id: "a".into(),
        kind: "winget".into(),
        items: Vec::new(),
        scheduled: false,
        started: now - 60,
        finished: 0,
        outcome: Outcome::Running,
        text: String::new(),
        results: Vec::new(),
    });
    due(&state, now, false, true);
    tick(&state, now);
    let runs = state.jobs.runs(dir.path(), "winget");
    assert_eq!((runs.len(), runs[0].0.outcome), (1, Outcome::Running));
    assert!(next(&state) > now);
}

#[test]
fn an_idle_job_waits_for_deployments_and_the_share_lock() {
    let dir = tempfile::tempdir().unwrap();
    let state = state(dir.path());
    let _taken = state.refresh_lock.try_lock().unwrap();
    let time = now();
    let report = |id: &str| crate::monitor::PostEvent {
        unique_id: "PC-1".into(),
        message_id: id.into(),
        ..Default::default()
    };
    assert!(state.monitor.record(&report("41001"), true));
    due(&state, time, true, false);
    let count = || state.jobs.runs(dir.path(), "winget").len();
    tick(&state, time);
    assert_eq!(count(), 0);
    let waiting = locked(&state.jobs.inner).waiting["winget"].clone();
    assert!(waiting.contains("1 deployment"), "{waiting}");
    assert!(state.monitor.record(&report("41015"), true));
    let lock = rdt_share::mutation::ShareLock::acquire(dir.path()).unwrap();
    // Waiting for long is not a downtime.
    tick(&state, time + 3 * MISSED);
    assert_eq!(count(), 0);
    drop(lock);
    tick(&state, time + 3 * MISSED);
    assert_eq!(count(), 1);
    assert!(locked(&state.jobs.inner).waiting.is_empty());
}

#[test]
fn a_programs_output_is_logged_and_a_cancel_ends_it() {
    let dir = tempfile::tempdir().unwrap();
    let state = state(dir.path());
    let run = |cancelled: bool| Run {
        state: state.clone(),
        items: Vec::new(),
        scheduled: false,
        live: Arc::new(Live {
            cancelled: AtomicBool::new(cancelled),
            ..Live::default()
        }),
        log: Mutex::new(File::create(dir.path().join("log")).ok()),
        results: Mutex::default(),
    };
    let shell = |text: &str| {
        let mut command = Command::new(if cfg!(windows) { "cmd" } else { "sh" });
        command.args([if cfg!(windows) { "/c" } else { "-c" }, text]);
        command
    };
    let log = || fs::read_to_string(dir.path().join("log")).unwrap();
    assert_eq!(run(false).command(&mut shell("echo one&& echo two")).unwrap(), "two");
    assert!(log().contains("  one\n") && log().contains("  two\n"), "{}", log());
    let error = run(false).command(&mut shell("echo broken&& exit 3")).unwrap_err();
    assert_eq!(error, "broken");
    let started = Instant::now();
    let long = if cfg!(windows) {
        "ping -n 60 127.0.0.1"
    } else {
        "sleep 60; true"
    };
    assert_eq!(run(true).command(&mut shell(long)).unwrap_err(), "cancelled");
    assert!(started.elapsed() < Duration::from_secs(30));
}

async fn call(state: &AppState, method: &str, path: &str, body: Value) -> (u16, Value) {
    let request = Request::builder()
        .method(method)
        .uri(path)
        .header("content-type", "application/json")
        .body(Body::from(body.to_string()))
        .unwrap();
    let response = tower::ServiceExt::oneshot(crate::router(state.clone()), request)
        .await
        .unwrap();
    let status = response.status().as_u16();
    let bytes = to_bytes(response.into_body(), usize::MAX).await.unwrap();
    (status, serde_json::from_slice(&bytes).unwrap_or_default())
}

#[tokio::test]
async fn the_page_sets_schedules_and_refuses_what_is_no_choice() {
    let dir = tempfile::tempdir().unwrap();
    let state = state(dir.path());
    let (status, list) = call(&state, "GET", "/api/jobs", Value::Null).await;
    assert_eq!(status, 200);
    let ids: Vec<&str> = list["jobs"]
        .as_array()
        .unwrap()
        .iter()
        .map(|j| j["id"].as_str().unwrap())
        .collect();
    let known = [
        "drivers",
        "driver-catalogs",
        "os-update",
        "boot-image",
        "winget",
        "backup",
        "winget-cache",
        "installers",
        "peer-content",
        "labels",
    ];
    assert_eq!(ids, known);

    let plan = |time: &str, release: &str| json!({"schedule": {"enabled": true, "every": "patchDay", "days": 3, "time": time, "idle": true}, "settings": {"release": release}});
    let (status, job) = call(&state, "PUT", "/api/jobs/drivers", plan("02:30", "26H2")).await;
    assert_eq!(status, 200, "{job}");
    assert!(job["next"].as_u64().unwrap() > now());
    assert_eq!(job["settings"][1]["value"], "26H2");
    let again = AppState::new(Share::new(dir.path()).unwrap(), None, false);
    assert_eq!(again.jobs.setting(dir.path(), "drivers", "release"), "26H2");
    for (path, body, expected) in [
        ("/api/jobs/drivers", plan("25:00", "26H2"), 400),
        ("/api/jobs/drivers", plan("02:30", "..\\x"), 400),
        ("/api/jobs/unknown", plan("02:30", "26H2"), 404),
    ] {
        assert_eq!(call(&state, "PUT", path, body).await.0, expected, "{path}");
    }
    assert_eq!(
        call(&state, "GET", "/api/jobs/drivers/runs/..%2Fjobs", Value::Null)
            .await
            .0,
        404
    );
    assert_eq!(
        call(&state, "POST", "/api/jobs/drivers/runs/x/cancel", Value::Null)
            .await
            .0,
        404
    );
    let mcp = call(&again, "PUT", "/api/jobs/drivers", plan("02:30", "26H2")).await;
    assert_eq!(mcp.0, 409, "only the server that runs the jobs changes them");
}

#[tokio::test]
async fn the_driver_page_updates_only_models_it_can_download() {
    let dir = tempfile::tempdir().unwrap();
    let share = dir.path();
    let pack = share.join("DriverPacks/Lenovo/21CB");
    fs::create_dir_all(&pack).unwrap();
    fs::write(pack.join("a.inf"), "x").unwrap();
    fs::write(
        pack.join("DriverPack.txt"),
        "Model=Example\r\nRelease=24H2\r\nBytes=5\r\nWarning=long\r\n",
    )
    .unwrap();
    fs::create_dir_all(share.join("DriverPacks/Example/Tablet")).unwrap();
    fs::write(share.join("DriverPacks/Models.txt"), "Lenovo 21CB\nLenovo 21NX\n").unwrap();
    let state = state(share);
    // Another download holds the lane: nothing here reaches the internet.
    let _busy = Place::take(crate::driver_packs::LANE, "another");
    let (_, page) = call(&state, "GET", "/api/driver-packs", Value::Null).await;
    assert_eq!(page["packs"][1]["record"]["bytes"], 5);
    assert_eq!(
        (&page["packs"][1]["managed"], &page["packs"][0]["managed"]),
        (&json!(true), &json!(false))
    );
    for bad in ["Example Tablet", "Lenovo ..\\x", "Lenovo", "Lenovo 21CB1"] {
        let (status, _) = call(&state, "POST", "/api/driver-packs/update", json!({"models": [bad]})).await;
        assert_eq!(status, 400, "{bad}");
    }
    let models = json!({"models": ["lenovo 21nx", "Lenovo 21NX"]});
    let (status, answer) = call(&state, "POST", "/api/driver-packs/update", models.clone()).await;
    assert_eq!(status, 200, "{answer}");
    assert_eq!(call(&state, "POST", "/api/driver-packs/update", models).await.0, 409);
    let (_, page) = call(&state, "GET", "/api/driver-packs", Value::Null).await;
    assert_eq!(page["active"][0]["items"], json!(["Lenovo 21NX"]));

    let remove = |make: &str, key: &str| json!({"make": make, "key": key});
    let path = "/api/driver-packs/remove";
    // A folder that somebody added by hand goes too, but nothing that the page does not list.
    for bad in [
        remove("Example", "..\\..\\Control"),
        remove("..", "Control"),
        remove("Example", "Other"),
    ] {
        assert_eq!(call(&state, "POST", path, bad).await.0, 404);
    }
    assert_eq!(call(&state, "POST", path, remove("Example", "Tablet")).await.0, 200);
    assert!(!share.join("DriverPacks/Example/Tablet").exists());
    assert_eq!(
        call(&state, "POST", path, remove("Lenovo", "21NX")).await.0,
        409,
        "it is being loaded"
    );
    assert_eq!(call(&state, "POST", path, remove("Lenovo", "21CB")).await.0, 200);
    assert!(!pack.exists());
    assert_eq!(
        fs::read_to_string(share.join("DriverPacks/Models.txt")).unwrap(),
        "Lenovo 21NX\n"
    );
    let run = answer["run"].as_str().unwrap();
    let (status, _) = call(
        &state,
        "POST",
        &format!("/api/jobs/drivers/runs/{run}/cancel"),
        Value::Null,
    )
    .await;
    assert_eq!(status, 204);
    let run = finished(&state, Kind::find("drivers").unwrap(), run);
    assert_eq!(run.outcome, Outcome::Cancelled);
}

#[tokio::test]
async fn the_coverage_report_joins_records_and_deployments() {
    let dir = tempfile::tempdir().unwrap();
    let share = dir.path();
    fs::create_dir_all(share.join("Control")).unwrap();
    fs::write(
        share.join("Control/Machines.xml"),
        "<machines><machine guid=\"{1}\"><variables><variable name=\"Make\">Dell Inc.</variable><variable name=\"SystemSKU\">0c09</variable></variables></machine></machines>",
    )
    .unwrap();
    let id = "a".repeat(32);
    let folder = share.join("Logs/Deployments").join(&id);
    fs::create_dir_all(&folder).unwrap();
    let summary = json!({"received": now(), "keyHash": "", "summary": {"ComputerName": "PC-1", "DriverModel": {"Make": "LENOVO", "Model": "21CB0012GE", "Pack": "Lenovo 21CB"}}});
    fs::write(folder.join("summary.json"), summary.to_string()).unwrap();
    let state = state(share);
    let (status, report) = call(&state, "GET", "/api/driver-packs/report", Value::Null).await;
    assert_eq!(status, 200, "{report}");
    let rows: Vec<String> = report["rows"]
        .as_array()
        .unwrap()
        .iter()
        .map(|row| format!("{} {} {} {}", row["make"], row["key"], row["state"], row["pcs"]).replace('"', ""))
        .collect();
    assert_eq!(rows, ["Dell 0C09 missing 1", "Lenovo 21CB missing 1"]);
    assert_eq!(report["catalogs"][0]["read"], Value::Null);
    let request = Request::get("/api/driver-packs/report.csv")
        .body(Body::empty())
        .unwrap();
    let response = tower::ServiceExt::oneshot(crate::router(state), request).await.unwrap();
    assert_eq!(response.headers()["content-type"], "text/csv; charset=utf-8");
}

#[test]
fn a_job_that_could_not_be_saved_can_be_started_again() {
    static OWN: Kind = Kind {
        id: "unsaved",
        lane: "unsaved",
        run: act,
        ..Kind::NEW
    };
    let dir = tempfile::tempdir().unwrap();
    let state = state(dir.path());
    let jobs = dir.path().join(FOLDER);
    // A folder in the place of the file: the job list cannot be written.
    fs::create_dir_all(jobs.join("jobs.json")).unwrap();
    let error = start(&state, &OWN, Vec::new(), true).unwrap_err();
    assert_eq!(error.status, StatusCode::INTERNAL_SERVER_ERROR);
    assert!(state.jobs.runs(state.share.root(), "unsaved").is_empty());
    assert_eq!(fs::read_dir(&jobs).unwrap().count(), 1, "its log is gone too");
    fs::remove_dir(jobs.join("jobs.json")).unwrap();
    assert!(start(&state, &OWN, Vec::new(), true).is_ok());
}
