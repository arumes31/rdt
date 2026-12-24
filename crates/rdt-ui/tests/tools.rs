//! API behind the pages that look after the share: jobs, archive, backups, MDT import and the order
//! of steps in a task sequence.

use std::fs;
use std::path::Path;
use std::time::Duration;

use axum::body::{to_bytes, Body};
use axum::http::Request;
use rdt_ui::{router, AppState, Router};
use serde_json::{json, Value};

const IMAGE: &str = "{33333333-3333-3333-3333-333333333333}";

fn seed(root: &Path, files: &[(&str, &str)]) {
    for (path, text) in files {
        let path = root.join(path);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, text).unwrap();
    }
}

/// A share with one sequence that has no restart after the image, and one folder nobody names.
fn share(root: &Path) {
    let body = format!(
        r#"<sequence name="Windows"><step name="Configure"><action>cscript.exe "%SCRIPTROOT%\ZTIConfigure.wsf"</action></step><step name="Image" type="BDD_InstallOS"><defaultVarList><variable name="OSGUID">{IMAGE}</variable></defaultVarList></step><step name="Apps" type="BDD_InstallApplication"/></sequence>"#
    );
    seed(
        root,
        &[
            (
                "Control/CustomSettings.ini",
                "[Settings]\nPriority=Default\n[Default]\nAdminPassword=sample-value\n",
            ),
            (
                "Control/OperatingSystems.xml",
                &format!(
                    r#"<oss><os guid="{IMAGE}"><Name>W</Name><ImageFile>.\Operating Systems\W\install.wim</ImageFile></os></oss>"#
                ),
            ),
            (
                "Control/TaskSequences.xml",
                r#"<tss><ts guid="{4}"><Name>Windows</Name><ID>W11</ID></ts></tss>"#,
            ),
            ("Control/W11/TS.xml", &body),
            ("Control/Applications.xml", "<applications/>"),
            ("Applications/Old/setup.exe", "MZ"),
            ("Operating Systems/W/install.wim", "image"),
        ],
    );
}

fn app(root: &Path, read_only: bool) -> (Router, AppState) {
    let share = rdt_ui::share::Share::new(root).unwrap();
    let state = AppState::new(share, Some("admin-token".into()), read_only).with_tech_token(Some("tech-token".into()));
    (router(state.clone()), state)
}

async fn call(app: &Router, token: &str, method: &str, path: &str, body: Value) -> (u16, Value) {
    let request = Request::builder()
        .method(method)
        .uri(path)
        .header("content-type", "application/json")
        .header("authorization", format!("Bearer {token}"))
        .body(Body::from(body.to_string()))
        .unwrap();
    let response = tower::ServiceExt::oneshot(app.clone(), request).await.unwrap();
    let status = response.status().as_u16();
    let bytes = to_bytes(response.into_body(), usize::MAX).await.unwrap();
    (status, serde_json::from_slice(&bytes).unwrap_or(Value::Null))
}

async fn admin(app: &Router, method: &str, path: &str, body: Value) -> (u16, Value) {
    call(app, "admin-token", method, path, body).await
}

/// Start a job and wait for its end.
async fn run(app: &Router, kind: &str, body: Value) -> Value {
    let path = format!("/api/tools/jobs/{kind}");
    let (status, answer) = admin(app, "POST", &path, body).await;
    assert_eq!(status, 202, "{kind}: {answer}");
    for _ in 0..600 {
        let (_, job) = admin(app, "GET", &path, Value::Null).await;
        if job["state"] != "running" {
            return job;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    panic!("{kind} does not end");
}

#[tokio::test]
async fn a_check_runs_in_the_background_for_admins_only() {
    let dir = tempfile::tempdir().unwrap();
    share(dir.path());
    let (app, _) = app(dir.path(), true);
    let (_, none) = admin(&app, "GET", "/api/tools/jobs/doctor", Value::Null).await;
    assert_eq!(none["state"], "none");
    // Reading is allowed on a read-only server.
    let job = run(&app, "doctor", json!({ "skipRights": true })).await;
    assert_eq!(job["state"], "done", "{job}");
    let ids: Vec<_> = job["result"]["findings"]
        .as_array()
        .unwrap()
        .iter()
        .map(|f| f["id"].as_str().unwrap())
        .collect();
    assert_eq!(ids, ["image-damaged", "missing-restart"]);
    assert!(!job.to_string().contains("sample-value"));

    for (method, path) in [
        ("GET", "/api/tools/jobs/doctor"),
        ("GET", "/api/tools/backups"),
        ("GET", "/api/tools/archives"),
        ("POST", "/api/tools/jobs/doctor"),
        ("DELETE", "/api/tools/jobs/doctor"),
    ] {
        assert_eq!(
            call(&app, "tech-token", method, path, json!({})).await.0,
            403,
            "{method} {path}"
        );
    }
    assert_eq!(
        admin(&app, "DELETE", "/api/tools/jobs/doctor", Value::Null).await.0,
        404
    );
    assert!(admin(&app, "POST", "/api/tools/jobs/nothing", json!({})).await.0 >= 400);
    for kind in ["cleanup", "purge", "mdt-import"] {
        let body = json!({ "items": ["x"], "days": 9, "source": dir.path() });
        assert_eq!(
            admin(&app, "POST", &format!("/api/tools/jobs/{kind}"), body).await.0,
            403,
            "{kind}"
        );
    }
}

#[tokio::test]
async fn cleanup_waits_for_running_deployments_and_for_quiet_content() {
    let dir = tempfile::tempdir().unwrap();
    share(dir.path());
    let (app, state) = app(dir.path(), false);
    let looked = run(&app, "storage", json!({})).await;
    assert_eq!(looked["state"], "done", "{looked}");
    assert_eq!(looked["result"]["plan"]["take"], json!([]));
    assert_eq!(looked["result"]["plan"]["kept"][0]["path"], r"Applications\Old");
    assert_eq!(admin(&app, "POST", "/api/tools/jobs/cleanup", json!({})).await.0, 400);

    // Content and catalogs that nobody has touched for days.
    let past = std::time::SystemTime::now() - Duration::from_secs(5 * 86400);
    for path in ["Applications/Old/setup.exe", "Control/OperatingSystems.xml"] {
        fs::File::options()
            .write(true)
            .open(dir.path().join(path))
            .unwrap()
            .set_modified(past)
            .unwrap();
    }
    let event = |message: &str| {
        serde_json::from_value(json!({ "uniqueID": "PC1", "computerName": "PC1", "messageID": message })).unwrap()
    };
    assert!(state.monitor.post(&event("41001")));
    let body = json!({ "items": [r"Applications\Old"] });
    let (status, refused) = admin(&app, "POST", "/api/tools/jobs/cleanup", body.clone()).await;
    assert_eq!(status, 409);
    assert!(refused["error"].as_str().unwrap().contains("1 PC(s) are deploying"));
    assert!(state.monitor.post(&event("41015")));

    // The folder itself has the time of its creation, so it is still new.
    let kept = run(&app, "cleanup", body).await;
    assert_eq!(kept["state"], "done", "{kept}");
    assert_eq!(kept["result"]["moved"], json!([]));
    assert!(dir.path().join("Applications/Old/setup.exe").is_file());

    let lock = rdt_share::mutation::ShareLock::acquire(dir.path()).unwrap();
    let watch = rdt_share::tools::Watch::default();
    let done = rdt_share::tools::archive::archive(dir.path(), &lock, 0, None, &watch).unwrap();
    drop(lock);
    let (_, archives) = admin(&app, "GET", "/api/tools/archives", Value::Null).await;
    assert_eq!(archives[0]["items"][0]["path"], r"Applications\Old");
    let path = format!("/api/tools/archives/{}/restore", done.archive);
    let (status, back) = admin(&app, "POST", &path, Value::Null).await;
    assert_eq!((status, back["moved"].as_array().unwrap().len()), (200, 1), "{back}");
    assert_eq!(admin(&app, "POST", &path, Value::Null).await.0, 404);
    assert_eq!(admin(&app, "POST", "/api/tools/jobs/purge", json!({})).await.0, 400);
    assert_eq!(run(&app, "purge", json!({ "days": 1 })).await["result"], json!([]));
}

#[tokio::test]
async fn backup_and_import_work_from_the_console() {
    let dir = tempfile::tempdir().unwrap();
    let (old, new, safe) = (dir.path().join("old"), dir.path().join("new"), dir.path().join("safe"));
    share(&old);
    seed(
        &new,
        &[("Control/CustomSettings.ini", "[Settings]\nPriority=Default\n")],
    );
    let (_, state) = app(&new, false);
    let app = router(state.with_versions(&dir.path().join("versions")).unwrap());
    // Refused before the folder gets the permissions of a private one.
    std::env::set_var("RDT_BACKUP_DIR", new.join("Backups"));
    let refused = run(&app, "backup", json!({})).await;
    assert_eq!(refused["state"], "failed");
    assert!(
        refused["error"].as_str().unwrap().contains("is in the share"),
        "{refused}"
    );
    assert!(!new.join("Backups").exists());
    std::env::set_var("RDT_BACKUP_DIR", &safe);
    let made = run(&app, "backup", json!({})).await;
    assert_eq!(made["state"], "done", "{made}");
    let (_, list) = admin(&app, "GET", "/api/tools/backups", Value::Null).await;
    assert_eq!(list["backups"].as_array().unwrap().len(), 1);
    assert_eq!(list["keep"], 10);

    let source = old.to_str().unwrap();
    let refused = admin(&app, "POST", "/api/tools/jobs/mdt-analysis", json!({ "source": "old" })).await;
    assert_eq!(refused.0, 400);
    let found = run(&app, "mdt-analysis", json!({ "source": source })).await;
    assert_eq!(found["state"], "done", "{found}");
    assert!(!found.to_string().contains("sample-value"));
    let wrong = run(
        &app,
        "mdt-import",
        json!({ "source": source, "items": ["sequence:NONE"] }),
    )
    .await;
    assert_eq!(wrong["state"], "failed");
    let done = run(
        &app,
        "mdt-import",
        json!({ "source": source, "items": ["sequence:W11"] }),
    )
    .await;
    assert_eq!(done["state"], "done", "{done}");
    assert_eq!(done["result"]["done"]["systems"], json!(["W"]));
    let (_, sequences) = admin(&app, "GET", "/api/task-sequences", Value::Null).await;
    assert_eq!(sequences[0]["id"], "W11");
    assert!(new.join("Operating Systems/W/install.wim").is_file());
    // The history has it, and it can go back.
    let (_, versions) = admin(&app, "GET", "/api/versions", Value::Null).await;
    let change = &versions["changes"][0];
    assert_eq!(
        (&change["role"], &change["action"]),
        (&json!("job"), &json!("job mdt-import")),
        "{versions}"
    );
    let path = format!("/api/versions/{}/restore", change["id"]);
    let (status, answer) = admin(&app, "POST", &path, json!({ "state": "before" })).await;
    assert_eq!(status, 200, "{answer}");
    let (_, sequences) = admin(&app, "GET", "/api/task-sequences", Value::Null).await;
    assert_eq!(sequences, json!([]));
}

#[tokio::test]
async fn a_rule_can_be_turned_off_for_one_sequence() {
    let dir = tempfile::tempdir().unwrap();
    share(dir.path());
    let (app, _) = app(dir.path(), false);
    let path = "/api/task-sequences/W11/lint";
    let (status, found) = call(&app, "tech-token", "GET", path, Value::Null).await;
    assert_eq!(
        (status, &found["hits"][0]["rule"]),
        (200, &json!("missing-restart")),
        "{found}"
    );
    assert_eq!(found["hits"][0]["number"], 3);

    let body = json!({ "ignore": ["missing-restart", "missing-restart"] });
    assert_eq!(call(&app, "tech-token", "PUT", path, body.clone()).await.0, 403);
    let (status, quiet) = admin(&app, "PUT", path, body).await;
    assert_eq!((status, &quiet["hits"]), (200, &json!([])), "{quiet}");
    assert_eq!(
        quiet["ignored"],
        json!([["missing-restart", "No restart after the image"]])
    );
    let saved = fs::read_to_string(dir.path().join("Control/TaskSequences.xml")).unwrap();
    assert!(saved.contains("<LintIgnore>missing-restart</LintIgnore>"));
    assert_eq!(admin(&app, "PUT", path, json!({ "ignore": ["nonsense"] })).await.0, 400);
    assert_eq!(
        admin(&app, "GET", "/api/task-sequences/NONE/lint", Value::Null).await.0,
        404
    );
    let (_, again) = admin(&app, "PUT", path, json!({ "ignore": [] })).await;
    assert_eq!(again["hits"].as_array().unwrap().len(), 1);
}
