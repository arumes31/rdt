//! API behind the operations console: undo, removal with references, winget versions, status,
//! roles and the audit of refused calls.

use std::path::Path;

use axum::body::{to_bytes, Body};
use axum::http::{Request, Response};
use rdt_ui::{router, AppState, Router};
use serde_json::{json, Value};

fn share() -> tempfile::TempDir {
    let dir = tempfile::tempdir().unwrap();
    std::fs::create_dir_all(dir.path().join("Control")).unwrap();
    std::fs::write(dir.path().join("os.wim"), "image").unwrap();
    dir
}

fn state(root: &Path, token: Option<&str>) -> AppState {
    let share = rdt_ui::share::Share::new(root).unwrap();
    AppState::new(share, token.map(String::from), false)
}

async fn send(app: &Router, method: &str, path: &str, token: &str, body: Value) -> Response<Body> {
    let request = Request::builder()
        .method(method)
        .uri(path)
        .header("content-type", "application/json")
        .header("authorization", format!("Bearer {token}"))
        .body(Body::from(body.to_string()))
        .unwrap();
    tower::ServiceExt::oneshot(app.clone(), request).await.unwrap()
}

async fn call(app: &Router, method: &str, path: &str, body: Value) -> (u16, Value, Option<String>) {
    let response = send(app, method, path, "", body).await;
    let status = response.status().as_u16();
    let undo = response
        .headers()
        .get("x-rdt-undo")
        .map(|id| id.to_str().unwrap().to_string());
    let bytes = to_bytes(response.into_body(), usize::MAX).await.unwrap();
    (status, serde_json::from_slice(&bytes).unwrap_or(Value::Null), undo)
}

async fn ok(app: &Router, method: &str, path: &str, body: Value) -> Value {
    let (status, value, _) = call(app, method, path, body).await;
    assert!(status < 300, "{method} {path}: {status} {value}");
    value
}

/// Two applications, a profile and a guided sequence that installs both.
async fn catalog(app: &Router) -> (String, String) {
    let os = ok(
        app,
        "POST",
        "/api/operating-systems",
        json!({"name":"W11","platform":"x64","imageFile":"os.wim","imageIndex":"1"}),
    )
    .await;
    let mut guids = Vec::new();
    for name in ["Alpha", "Beta"] {
        let created = ok(
            app,
            "POST",
            "/api/applications",
            json!({"name":name,"commandLine":"setup.exe"}),
        )
        .await;
        guids.push(created["guid"].as_str().unwrap().to_string());
    }
    ok(
        app,
        "POST",
        "/api/applications",
        json!({"name":"Profile","dependencies":guids}),
    )
    .await;
    ok(
        app,
        "POST",
        "/api/task-sequences",
        json!({"id":"SEQ","name":"Seq","osGuid":os["guid"],"applications":guids}),
    )
    .await;
    (guids[0].clone(), guids[1].clone())
}

#[tokio::test]
async fn a_change_can_be_undone_once_and_only_while_nobody_edited_since() {
    let dir = share();
    let app = router(state(dir.path(), None));
    let (alpha, _) = catalog(&app).await;
    let control = dir.path().join("Control");
    let before = std::fs::read(control.join("Applications.xml")).unwrap();

    let edit = json!({"name":"Renamed","commandLine":"setup.exe"});
    let (status, _, undo) = call(&app, "PUT", &format!("/api/applications/{alpha}"), edit.clone()).await;
    assert_eq!(status, 200);
    let undo = undo.expect("a change names its undo");
    assert_eq!(
        call(&app, "POST", &format!("/api/undo/{undo}"), Value::Null).await.0,
        204
    );
    assert_eq!(std::fs::read(control.join("Applications.xml")).unwrap(), before);
    assert_eq!(
        call(&app, "POST", &format!("/api/undo/{undo}"), Value::Null).await.0,
        404
    );

    let (_, _, undo) = call(&app, "PUT", &format!("/api/applications/{alpha}"), edit).await;
    ok(&app, "POST", "/api/applications", json!({"name":"Later"})).await;
    let (status, body, _) = call(&app, "POST", &format!("/api/undo/{}", undo.unwrap()), Value::Null).await;
    assert_eq!(status, 409, "{body}");

    // Creating, then undoing, leaves no folder behind; deleting, then undoing, brings the body back.
    let os = ok(&app, "GET", "/api/operating-systems", Value::Null).await[0]["guid"].clone();
    let request = json!({"id":"NEW","name":"New","osGuid":os});
    let (_, _, undo) = call(&app, "POST", "/api/task-sequences", request).await;
    assert!(control.join("NEW").join("TS.xml").is_file());
    assert_eq!(
        call(&app, "POST", &format!("/api/undo/{}", undo.unwrap()), Value::Null)
            .await
            .0,
        204
    );
    assert!(!control.join("NEW").exists());
    let body = std::fs::read(control.join("SEQ").join("TS.xml")).unwrap();
    let (_, _, undo) = call(&app, "DELETE", "/api/task-sequences/SEQ", Value::Null).await;
    assert!(!control.join("SEQ").exists());
    assert_eq!(
        call(&app, "POST", &format!("/api/undo/{}", undo.unwrap()), Value::Null)
            .await
            .0,
        204
    );
    assert_eq!(std::fs::read(control.join("SEQ").join("TS.xml")).unwrap(), body);

    // Not while a sequence or machine would then point at nothing, and a refused undo stays available.
    let gone = json!({"name":"Gone","platform":"x64","imageFile":"os.wim","imageIndex":"1"});
    let (_, os, undo) = call(&app, "POST", "/api/operating-systems", gone).await;
    let undo_os = format!("/api/undo/{}", undo.unwrap());
    let user = json!({"id":"USER","name":"User","osGuid":os["guid"]});
    ok(&app, "POST", "/api/task-sequences", user).await;
    assert_eq!(call(&app, "POST", &undo_os, Value::Null).await.0, 409);
    ok(&app, "DELETE", "/api/task-sequences/USER", Value::Null).await;
    assert_eq!(call(&app, "POST", &undo_os, Value::Null).await.0, 204);
    let extra = ok(&app, "POST", "/api/applications", json!({"name":"Extra"})).await["guid"].clone();
    let machine = json!({"serialNumber":"SN9","applications":[extra]});
    let guid = ok(&app, "POST", "/api/machines", machine).await["guid"].clone();
    let machine = format!("/api/machines/{}", guid.as_str().unwrap());
    let (_, _, undo) = call(&app, "PUT", &machine, json!({"serialNumber":"SN9"})).await;
    let extra = format!("/api/applications/{}", extra.as_str().unwrap());
    ok(&app, "DELETE", &extra, Value::Null).await;
    let undo = format!("/api/undo/{}", undo.unwrap());
    assert_eq!(call(&app, "POST", &undo, Value::Null).await.0, 409);

    // A step that sets a variable names its application in a value of its own.
    let (_, late, undo) = call(&app, "POST", "/api/applications", json!({"name":"Late"})).await;
    let undo = format!("/api/undo/{}", undo.unwrap());
    let body = std::fs::read_to_string(control.join("SEQ").join("TS.xml")).unwrap();
    let step = format!(
        "<step type=\"SetVariable\" name=\"Set\"><defaultVarList><variable name=\"VariableName\">MandatoryApplications001</variable>\
         <variable name=\"VariableValue\">{}</variable></defaultVarList></step></sequence>",
        late["guid"].as_str().unwrap()
    );
    let end = body.rfind("</sequence>").unwrap();
    std::fs::write(control.join("SEQ").join("TS.xml"), format!("{}{step}", &body[..end])).unwrap();
    assert_eq!(call(&app, "POST", &undo, Value::Null).await.0, 409);

    // A hardware UUID is no reference, and a broken file elsewhere does not block an unrelated undo.
    let hardware = json!({"uuid":"4c4c4544-0042-3510-8054-b7c04f564831"});
    let guid = ok(&app, "POST", "/api/machines", hardware).await["guid"].clone();
    std::fs::create_dir_all(control.join("SEQ")).unwrap();
    let machine = format!("/api/machines/{}", guid.as_str().unwrap());
    for broken in [&b"<sequence"[..], b"<sequence name=\"B\xFCro\"/>"] {
        std::fs::write(control.join("SEQ").join("TS.xml"), broken).unwrap();
        let (_, _, undo) = call(&app, "DELETE", &machine, Value::Null).await;
        let undo = format!("/api/undo/{}", undo.unwrap());
        let (status, body, _) = call(&app, "POST", &undo, Value::Null).await;
        assert_eq!(status, 204, "{body}");
    }

    // Neither a refused change nor a read offers an undo.
    assert!(call(&app, "POST", "/api/applications", json!({"name":""}))
        .await
        .2
        .is_none());
    assert!(call(&app, "GET", "/api/applications", Value::Null).await.2.is_none());
}

#[tokio::test]
async fn applications_are_appended_to_sequences_as_they_are_now() {
    let dir = share();
    let app = router(state(dir.path(), None));
    let (alpha, beta) = catalog(&app).await;
    let new = ok(&app, "POST", "/api/applications", json!({"name":"Gamma"})).await["guid"].clone();
    let add = |sequences: Value| json!({"guids":[alpha, new], "sequences":sequences});
    let path = "/api/applications/sequences";
    let (status, _, undo) = call(&app, "POST", path, add(json!(["SEQ", "seq"]))).await;
    assert_eq!(status, 204);
    assert!(undo.is_some());
    let sequence = ok(&app, "GET", "/api/task-sequences/SEQ", Value::Null).await;
    assert_eq!(sequence["request"]["applications"], json!([alpha, beta, new]));
    // One that is missing stops all of them, before the first is written.
    let before = std::fs::read(dir.path().join("Control/SEQ/TS.xml")).unwrap();
    let more = ok(&app, "POST", "/api/applications", json!({"name":"Delta"})).await["guid"].clone();
    let body = json!({"guids":[more], "sequences":["SEQ", "NONE"]});
    assert_eq!(call(&app, "POST", path, body).await.0, 404);
    assert_eq!(std::fs::read(dir.path().join("Control/SEQ/TS.xml")).unwrap(), before);
}

#[tokio::test]
async fn removing_applications_can_take_them_out_of_sequences_and_machines() {
    let dir = share();
    let app = router(state(dir.path(), None));
    let (alpha, beta) = catalog(&app).await;
    let xml_path = dir.path().join("Control").join("SEQ").join("TS.xml");

    let xml = ok(&app, "GET", &format!("/api/applications/{alpha}/xml"), Value::Null).await;
    let xml = xml["xml"].as_str().unwrap();
    assert!(
        xml.starts_with("<application ") && xml.contains("<Name>Alpha</Name>"),
        "{xml}"
    );

    // An imported sequence keeps what the guided builder does not know.
    let raw = std::fs::read_to_string(&xml_path)
        .unwrap()
        .replacen("<sequence ", "<sequence custom=\"kept\" ", 1);
    let os = ok(&app, "GET", "/api/operating-systems", Value::Null).await[0]["guid"].clone();
    ok(
        &app,
        "POST",
        "/api/task-sequences",
        json!({"id":"RAW","name":"Raw","osGuid":os}),
    )
    .await;
    ok(&app, "PUT", "/api/task-sequences/RAW/xml", json!({"xml":raw})).await;
    ok(
        &app,
        "POST",
        "/api/machines",
        json!({"serialNumber":"SN1","applications":[alpha, beta]}),
    )
    .await;
    let list = ok(&app, "GET", "/api/task-sequences", Value::Null).await;
    for sequence in list.as_array().unwrap() {
        assert_eq!(sequence["applications"], json!([alpha, beta]), "{}", sequence["id"]);
    }

    let remove = |detach: bool| json!({"guids":[alpha],"detach":detach});
    let (status, _, _) = call(&app, "POST", "/api/applications/remove", remove(false)).await;
    assert_eq!(status, 409, "without detach the references still protect it");
    let (status, removed, undo) = call(&app, "POST", "/api/applications/remove", remove(true)).await;
    assert_eq!(
        (status, &removed),
        (200, &json!({"sequences":["SEQ","RAW"],"machines":1}))
    );

    let list = ok(&app, "GET", "/api/task-sequences", Value::Null).await;
    for sequence in list.as_array().unwrap() {
        assert_eq!(sequence["applications"], json!([beta]), "{}", sequence["id"]);
    }
    assert_eq!(list[0]["editable"], true, "a guided sequence stays guided");
    let raw = std::fs::read_to_string(dir.path().join("Control").join("RAW").join("TS.xml")).unwrap();
    assert!(raw.contains("custom=\"kept\"") && !raw.contains("Install Alpha"));
    assert!(raw.lines().count() > 20 && !raw.contains("&#x"), "the layout stays");
    let machines = ok(&app, "GET", "/api/machines", Value::Null).await;
    assert_eq!(machines[0]["applications"], json!([beta]));
    let apps = ok(&app, "GET", "/api/applications", Value::Null).await;
    assert_eq!(apps.as_array().unwrap().len(), 2);
    assert_eq!(apps[1]["dependencies"], json!([beta]));

    // One undo restores the catalog, both sequences and the machine record.
    assert_eq!(
        call(&app, "POST", &format!("/api/undo/{}", undo.unwrap()), Value::Null)
            .await
            .0,
        204
    );
    let machines = ok(&app, "GET", "/api/machines", Value::Null).await;
    assert_eq!(machines[0]["applications"], json!([alpha, beta]));

    // A variable that names it is the author's logic: refused, and nothing is written.
    let before = std::fs::read(&xml_path).unwrap();
    let guid = machines[0]["guid"].as_str().unwrap();
    let record = json!({"serialNumber":"SN1","variables":[{"name":"Applications001","value":alpha}]});
    ok(&app, "PUT", &format!("/api/machines/{guid}"), record).await;
    assert_eq!(
        call(&app, "POST", "/api/applications/remove", remove(true)).await.0,
        409
    );
    assert_eq!(std::fs::read(&xml_path).unwrap(), before);
}

#[tokio::test]
async fn an_application_that_the_rules_name_stays() {
    let dir = share();
    let app = router(state(dir.path(), None));
    let (alpha, beta) = catalog(&app).await;
    let bare = alpha.trim_matches(['{', '}']).to_lowercase();
    let rules =
        format!("[Settings]\nPriority=Role\n;Applications001={beta}\nNote={beta}\n[Role-Lab]\nMandatoryApplications001={{x}};{bare}\n");
    std::fs::write(dir.path().join("Control/CustomSettings.ini"), rules).unwrap();
    for detach in [false, true] {
        let body = json!({"guids":[beta, alpha],"detach":detach});
        let (status, answer, _) = call(&app, "POST", "/api/applications/remove", body).await;
        assert_eq!(status, 409, "{answer}");
        assert!(answer["error"].as_str().unwrap().contains("in line 6:"), "{answer}");
    }
    // A comment and a rule that names no applications do not count.
    ok(
        &app,
        "POST",
        "/api/applications/remove",
        json!({"guids":[beta],"detach":true}),
    )
    .await;
}

#[tokio::test]
async fn a_csv_changes_only_the_columns_it_has_and_is_saved_at_once() {
    let dir = share();
    let app = router(state(dir.path(), None));
    let (alpha, _) = catalog(&app).await;
    let record = json!({"description":"Front desk","serialNumber":"SN1","uuid":"U-1","assetTag":"A1",
        "macAddresses":["00:11:22:33:44:55"],"applications":[alpha],
        "variables":[{"name":"OSDComputerName","value":"PC-1"},{"name":"Room","value":"12"}]});
    ok(&app, "POST", "/api/machines", record).await;
    let import = |csv: &str| json!({"csv":csv,"updateExisting":true});

    // Semicolons, as Excel writes them in some countries. A bad row and one of a new PC stand between.
    let csv = "ComputerName;SerialNumber\r\nPC-9;SN1\r\nPC-X;\r\nPC-2;SN2\r\n";
    let (status, answer, undo) = call(&app, "POST", "/api/machines/import", import(csv)).await;
    assert_eq!(
        (status, &answer["created"], &answer["updated"]),
        (200, &json!(1), &json!(1))
    );
    let errors = answer["errors"].as_array().unwrap();
    assert!(
        errors.len() == 1 && errors[0].as_str().unwrap().starts_with("line 3: "),
        "{answer}"
    );
    let machines = ok(&app, "GET", "/api/machines", Value::Null).await;
    let first = &machines[0];
    for (field, value) in [
        ("description", json!("Front desk")),
        ("uuid", json!("U-1")),
        ("assetTag", json!("A1")),
        ("macAddresses", json!(["00:11:22:33:44:55"])),
        ("applications", json!([alpha])),
        (
            "variables",
            json!([{"name":"OSDComputerName","value":"PC-9"},{"name":"Room","value":"12"}]),
        ),
    ] {
        assert_eq!(first[field], value, "{field}");
    }
    // One save, so one undo takes all of it back.
    ok(&app, "POST", &format!("/api/undo/{}", undo.unwrap()), Value::Null).await;
    let machines = ok(&app, "GET", "/api/machines", Value::Null).await;
    assert_eq!(machines.as_array().unwrap().len(), 1);

    // A column that is there with an empty cell empties the field, and two rows with one MAC collide.
    let csv = "SerialNumber,Description,MacAddress\nSN1,,00-11-22-33-44-55\nSN3,x,AABBCCDDEEFF\nSN4,y,AABBCCDDEEFF\n";
    let answer = ok(&app, "POST", "/api/machines/import", json!({"csv":csv})).await;
    assert_eq!(
        (&answer["created"], &answer["skipped"]),
        (&json!(1), &json!(2)),
        "{answer}"
    );
    ok(&app, "POST", "/api/machines/import", import(csv)).await;
    let machines = ok(&app, "GET", "/api/machines", Value::Null).await;
    assert_eq!(
        (&machines[0]["description"], &machines[0]["uuid"]),
        (&json!(""), &json!("U-1"))
    );
}

#[tokio::test]
async fn a_save_from_an_old_state_is_refused_when_it_says_so() {
    let dir = share();
    let app = router(state(dir.path(), None));
    let (alpha, _) = catalog(&app).await;
    let machine = ok(&app, "POST", "/api/machines", json!({"serialNumber":"SN1"})).await;
    let list = ok(&app, "GET", "/api/applications", Value::Null).await;
    let application = list
        .as_array()
        .unwrap()
        .iter()
        .find(|a| a["guid"] == json!(alpha))
        .unwrap();
    let sequences = ok(&app, "GET", "/api/task-sequences", Value::Null).await;
    let sequence = format!("/api/task-sequences/{}", sequences[0]["id"].as_str().unwrap());
    let opened = ok(&app, "GET", &sequence, Value::Null).await;
    let mut request = opened["request"].clone();
    request["revision"] = opened["revision"].clone();
    let body = |of: &Value, field: &str, value: &str| {
        let mut body = of.clone();
        body[field] = json!(value);
        body
    };
    let xml = opened["xml"].as_str().unwrap();
    for (path, first, second) in [
        (
            format!("/api/machines/{}", machine["guid"].as_str().unwrap()),
            body(&machine, "description", "one"),
            body(&machine, "assetTag", "two"),
        ),
        (
            format!("/api/applications/{alpha}"),
            body(application, "comments", "one"),
            body(application, "version", "2"),
        ),
        (
            sequence.clone(),
            body(&request, "description", "one"),
            body(&request, "name", "Two"),
        ),
        (
            format!("{sequence}/xml"),
            json!({"xml":xml.replace("\"Seq\"", "\"Three\"")}),
            json!({"xml":xml,"revision":opened["revision"]}),
        ),
    ] {
        ok(&app, "PUT", &path, first).await;
        let (status, answer, _) = call(&app, "PUT", &path, second.clone()).await;
        assert_eq!(status, 409, "{path}: {answer}");
        assert!(answer["error"]
            .as_str()
            .unwrap()
            .starts_with("somebody else changed this"));
        // Clients that know no revision work as before.
        let mut old = second;
        old.as_object_mut().unwrap().remove("revision");
        ok(&app, "PUT", &path, old).await;
    }
}

#[tokio::test]
async fn an_edited_import_keeps_the_name_it_has_in_the_catalog() {
    let dir = share();
    let control = dir.path().join("Control");
    std::fs::create_dir_all(control.join("W11")).unwrap();
    std::fs::write(
        control.join("TaskSequences.xml"),
        r#"<tss><ts guid="{1}"><Name>Windows 11 Office</Name><Comments>Second floor</Comments><ID>W11</ID></ts></tss>"#,
    )
    .unwrap();
    let body = |name: &str, step: &str| {
        format!(
            r#"<sequence name="{name}" description="A complete sequence"><group name="G"/><step name="{step}"><action>a</action></step></sequence>"#
        )
    };
    std::fs::write(control.join("W11/TS.xml"), body("Standard Client Task Sequence", "A")).unwrap();
    let app = router(state(dir.path(), None));
    let path = "/api/task-sequences/W11/steps";
    let mut tree = ok(&app, "GET", path, Value::Null).await["tree"].clone();
    tree["nodes"][1].as_object_mut().unwrap().remove("xml");
    tree["nodes"][1]["name"] = json!("B");
    let saved = ok(&app, "PUT", path, tree).await;
    assert_eq!(
        (&saved["name"], &saved["description"]),
        (&json!("Windows 11 Office"), &json!("Second floor"))
    );
    // A new name in the body is meant.
    let xml = json!({"xml":body("Renamed", "B")});
    let saved = ok(&app, "PUT", "/api/task-sequences/W11/xml", xml).await;
    assert_eq!(
        (&saved["name"], &saved["description"]),
        (&json!("Renamed"), &json!("Second floor"))
    );
}

#[tokio::test]
async fn winget_versions_are_compared_and_updated_together() {
    let dir = share();
    let app = router(state(dir.path(), None));
    let folder = dir.path().join("Control").join("Winget");
    std::fs::create_dir_all(&folder).unwrap();
    let db = rusqlite::Connection::open(folder.join("index.db")).unwrap();
    db.execute_batch(
        "CREATE TABLE packages(rowid INTEGER PRIMARY KEY, id TEXT NOT NULL, name TEXT NOT NULL, moniker TEXT, latest_version TEXT NOT NULL);
         CREATE TABLE norm_publishers2(norm_publisher TEXT NOT NULL, package INT64 NOT NULL);
         INSERT INTO packages VALUES (1,'7zip.7zip','7-Zip','7zip','26.06');",
    )
    .unwrap();
    drop(db);
    let added = ok(&app, "POST", "/api/winget/add", json!({"ids":["7zip.7zip"]})).await;
    assert_eq!(added["added"][0]["version"], "26.06", "the catalog version is recorded");
    let guid = added["added"][0]["guid"].clone();
    let own = ok(&app, "POST", "/api/applications", json!({"name":"Own"})).await["guid"].clone();

    let db = rusqlite::Connection::open(folder.join("index.db")).unwrap();
    db.execute("UPDATE packages SET latest_version = '27.00'", []).unwrap();
    drop(db);
    let versions = ok(&app, "GET", "/api/winget/versions", Value::Null).await;
    assert_eq!(versions, json!([{"guid":guid,"id":"7zip.7zip","latest":"27.00"}]));
    let updated = ok(&app, "POST", "/api/winget/update", json!({"guids":[guid, own]})).await;
    assert_eq!(updated.as_array().unwrap().len(), 1);
    assert_eq!(updated[0]["version"], "27.00");
    assert_eq!(
        call(&app, "POST", "/api/winget/update", json!({"guids":[own]})).await.0,
        400
    );
}

#[tokio::test]
async fn status_roles_and_refused_calls() {
    let dir = share();
    let app = router(state(dir.path(), Some("admin-token")).with_tech_token(Some("tech-token".into())));
    let get = |token: &'static str, path: &'static str| {
        let app = app.clone();
        async move {
            let response = send(&app, "GET", path, token, Value::Null).await;
            let bytes = to_bytes(response.into_body(), usize::MAX).await.unwrap();
            serde_json::from_slice::<Value>(&bytes).unwrap()
        }
    };
    let machine = json!({"serialNumber":"SN1"});
    let created = send(&app, "POST", "/api/machines", "tech-token", machine).await;
    assert_eq!(created.status(), 200);
    let undo = created.headers()["x-rdt-undo"].to_str().unwrap().to_string();
    let mark = created.headers()["x-rdt-change"].to_str().unwrap().to_string();
    let refused = send(&app, "POST", "/api/applications", "tech-token", json!({"name":"X"})).await;
    assert_eq!(refused.status(), 403);

    let audit = get("admin-token", "/api/audit").await;
    assert_eq!(
        (&audit[0]["path"], &audit[0]["status"]),
        (&json!("/api/applications"), &json!(403))
    );
    let status = get("admin-token", "/api/status").await;
    assert_eq!(
        status["lastChange"]["path"], "/api/machines",
        "a refused call is no change"
    );
    assert_eq!(
        (&status["locked"], &status["journalPending"]),
        (&json!(false), &json!(false))
    );
    let seen = get("tech-token", "/api/status").await;
    assert_eq!(seen["lastChange"], Value::Null);
    // Every page hears that something changed, and the one that did it knows its own.
    assert_eq!(
        (&seen["changeMark"], &status["changeMark"]),
        (&json!(mark), &json!(mark))
    );
    assert!(!refused.headers().contains_key("x-rdt-change"));

    // A technician takes back their own change, never one of an admin.
    let app_created = send(&app, "POST", "/api/applications", "admin-token", json!({"name":"X"})).await;
    let admin_undo = app_created.headers()["x-rdt-undo"].to_str().unwrap().to_string();
    let path = format!("/api/undo/{admin_undo}");
    assert_eq!(send(&app, "POST", &path, "tech-token", Value::Null).await.status(), 404);
    let path = format!("/api/undo/{undo}");
    assert_eq!(send(&app, "POST", &path, "tech-token", Value::Null).await.status(), 204);

    // "View as technician" lowers an admin to the technician's rights and never raises anyone.
    let view = |token: &str, view: &str| {
        Request::get("/api/audit")
            .header("authorization", format!("Bearer {token}"))
            .header("x-rdt-view", view)
            .body(Body::empty())
            .unwrap()
    };
    for (token, role, expected) in [
        ("admin-token", "technician", 403),
        ("admin-token", "admin", 200),
        ("tech-token", "admin", 403),
    ] {
        let response = tower::ServiceExt::oneshot(app.clone(), view(token, role))
            .await
            .unwrap();
        assert_eq!(response.status(), expected, "{token} as {role}");
    }

    // What an admin changes in that view still carries the admin's name.
    let request = Request::post("/api/machines")
        .header("authorization", "Bearer admin-token")
        .header("x-rdt-view", "technician")
        .header("content-type", "application/json")
        .body(Body::from(json!({"serialNumber":"SN-VIEW"}).to_string()))
        .unwrap();
    let response = tower::ServiceExt::oneshot(app.clone(), request).await.unwrap();
    assert_eq!(response.status(), 200);
    assert_eq!(get("admin-token", "/api/audit").await[0]["role"], "admin");

    // Built by hand: there is no .env file to change.
    let server = get("admin-token", "/api/server").await;
    assert_eq!(server["file"], Value::Null);
    let change = json!({"RDT_TECH_TOKEN":"aaaaaaaaaaaaaaaa"});
    assert_eq!(
        send(&app, "PUT", "/api/server", "admin-token", change).await.status(),
        409
    );
    assert_eq!(
        send(&app, "GET", "/api/server", "tech-token", Value::Null)
            .await
            .status(),
        403
    );
}

/// The scripts share one global scope: a second function of the same name silently replaces the first.
#[test]
fn every_script_is_loaded_and_no_global_name_is_used_twice() {
    let assets = Path::new(env!("CARGO_MANIFEST_DIR")).join("assets");
    let index = std::fs::read_to_string(assets.join("index.html")).unwrap();
    let mut owners = std::collections::BTreeMap::new();
    for entry in std::fs::read_dir(assets.join("js")).unwrap() {
        let path = entry.unwrap().path();
        let file = path.file_name().unwrap().to_string_lossy().into_owned();
        assert_eq!(
            index.matches(&format!("\"js/{file}\"")).count(),
            1,
            "{file} in index.html"
        );
        for line in std::fs::read_to_string(&path).unwrap().lines() {
            let line = line.strip_prefix("async ").unwrap_or(line);
            let Some(rest) = ["function ", "function* ", "const ", "let ", "var ", "class "]
                .iter()
                .find_map(|word| line.strip_prefix(word))
            else {
                continue;
            };
            let name: String = rest
                .chars()
                .take_while(|c| c.is_alphanumeric() || *c == '_' || *c == '$')
                .collect();
            if name.is_empty() {
                continue;
            }
            if let Some(other) = owners.insert(name.clone(), file.clone()) {
                panic!("{name} is in {other} and in {file}");
            }
        }
    }
    assert!(owners.len() > 500);
}

/// The table of the partitions offers what the engine takes, no more and no less.
#[test]
fn the_partition_table_offers_what_the_engine_takes() {
    use std::collections::BTreeSet;
    let root = Path::new(env!("CARGO_MANIFEST_DIR"));
    let engine = std::fs::read_to_string(root.join("../../powershell/engine/Rdt/Disk.ps1")).unwrap();
    let table = std::fs::read_to_string(root.join("assets/js/partitions.js")).unwrap();
    // The list that the engine checks before it stops with this message.
    let taken = |message: &str| -> BTreeSet<String> {
        let before = &engine[..engine.find(message).unwrap()];
        let list = &before[before.rfind("-notin @(").unwrap()..];
        list.split('\'').skip(1).step_by(2).map(str::to_string).collect()
    };
    let offered = |name: &str| -> BTreeSet<String> {
        let start = table.find(&format!("const {name} = [")).unwrap();
        let list = table[start..].lines().next().unwrap();
        let items = list.split("['").skip(1);
        items.map(|item| item[..item.find('\'').unwrap()].to_string()).collect()
    };
    assert_eq!(offered("partitionTypes"), taken("invalid partition type"));
    let mut systems = taken("invalid partition filesystem");
    systems.insert("NONE".into());
    assert_eq!(offered("fileSystems"), systems);
    let units = &engine[..engine.find("unknown partition size units").unwrap()];
    for unit in offered("sizeUnits") {
        assert!(
            units.contains(&format!("'{unit}' {{")),
            "{unit} is no unit of the engine"
        );
    }
}
