//! Duplicating sequences and the version history of control files, driven through the API.

use std::path::Path;

use axum::body::{to_bytes, Body};
use axum::http::Request;
use rdt_ui::{router, AppState, Router};
use serde_json::{json, Value};

fn share() -> tempfile::TempDir {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().join("share");
    std::fs::create_dir_all(root.join("Control")).unwrap();
    std::fs::create_dir_all(root.join("Templates")).unwrap();
    std::fs::write(root.join("os.wim"), "image").unwrap();
    std::fs::write(
        root.join("Templates/Unattend_x64.xml"),
        "<unattend><OOBE></OOBE></unattend>",
    )
    .unwrap();
    dir
}

fn state(dir: &Path) -> AppState {
    let share = rdt_ui::share::Share::new(&dir.join("share")).unwrap();
    AppState::new(share, Some("admin".into()), false)
        .with_tech_token(Some("tech".into()))
        .with_versions(&dir.join("versions"))
        .unwrap()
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

async fn ok(app: &Router, method: &str, path: &str, body: Value) -> Value {
    let (status, value) = call(app, "admin", method, path, body).await;
    assert!(status < 300, "{method} {path}: {status} {value}");
    value
}

async fn sequence(app: &Router, id: &str) -> Value {
    let os = json!({"name":"W11","platform":"x64","imageFile":"os.wim","imageIndex":"1"});
    let os = ok(app, "POST", "/api/operating-systems", os).await;
    let request = json!({"id":id,"name":"Office","description":"lab","osGuid":os["guid"]});
    ok(app, "POST", "/api/task-sequences", request).await
}

#[tokio::test]
async fn a_copy_of_a_sequence_has_its_files_and_settings_and_an_identity_of_its_own() {
    let dir = share();
    let app = router(state(dir.path()));
    sequence(&app, "OFFICE").await;
    let control = dir.path().join("share/Control");
    std::fs::write(control.join("OFFICE/Unattend.xml"), "<unattend>custom</unattend>").unwrap();
    std::fs::create_dir_all(control.join("OFFICE/Extra")).unwrap();
    std::fs::write(control.join("OFFICE/Extra/note.txt"), "note").unwrap();
    let index = std::fs::read_to_string(control.join("TaskSequences.xml")).unwrap();
    let index = index.replace("hide=\"False\"", "hide=\"True\" custom=\"kept\"");
    std::fs::write(control.join("TaskSequences.xml"), index).unwrap();

    let path = "/api/task-sequences/office/duplicate";
    let copy = ok(&app, "POST", path, json!({"name":"Office & lab"})).await;
    assert_eq!(
        (&copy["id"], &copy["name"]),
        (&json!("OFFICE-LAB"), &json!("Office & lab"))
    );
    assert_eq!(copy["editable"], true, "a guided sequence stays guided");
    assert_eq!(copy["request"]["description"], "lab");
    assert!(control.join("OFFICE-LAB/Extra/note.txt").is_file());
    let answer = std::fs::read_to_string(control.join("OFFICE-LAB/Unattend.xml")).unwrap();
    assert_eq!(answer, "<unattend>custom</unattend>");
    let index = std::fs::read_to_string(control.join("TaskSequences.xml")).unwrap();
    assert_eq!(index.matches("custom=\"kept\"").count(), 2, "{index}");
    let guids: std::collections::HashSet<&str> = index.split("guid=\"").skip(1).map(|p| &p[..38]).collect();
    assert_eq!(guids.len(), 2);

    // One of a kind the builder does not know keeps everything, but not the ID it had.
    let xml = "<sequence version=\"3.00\" name=\"Old\" custom=\"x\"><!-- note --><globalVarList>\
               <variable name=\"TaskSequenceID\">OFFICE</variable></globalVarList><group name=\"G\"/></sequence>";
    ok(&app, "PUT", "/api/task-sequences/OFFICE/xml", json!({"xml":xml})).await;
    let copy = ok(&app, "POST", path, json!({"id":"RAW","name":"Raw"})).await;
    let xml = copy["xml"].as_str().unwrap();
    for part in ["name=\"Raw\"", "custom=\"x\"", "<!-- note -->", ">RAW</variable>"] {
        assert!(xml.contains(part), "{part}: {xml}");
    }

    std::fs::create_dir_all(control.join("TAKEN")).unwrap();
    for (id, name, expected) in [
        ("raw", "x", 409),
        ("TAKEN", "x", 409),
        ("..", "x", 400),
        ("A/B", "x", 400),
        ("N", " ", 400),
    ] {
        let body = json!({"id":id,"name":name});
        assert_eq!(call(&app, "admin", "POST", path, body).await.0, expected, "{id}");
    }
    let missing = call(
        &app,
        "admin",
        "POST",
        "/api/task-sequences/NONE/duplicate",
        json!({"name":"x"}),
    )
    .await;
    assert_eq!(missing.0, 404);
    assert_eq!(call(&app, "tech", "POST", path, json!({"name":"x"})).await.0, 403);
}

#[tokio::test]
async fn versions_tell_who_changed_what_and_bring_it_back() {
    let dir = share();
    let app = router(state(dir.path()));
    let rules = dir.path().join("share/Control/CustomSettings.ini");
    let put = |text: &str| json!({ "content": text });
    let path = "/api/settings/customsettings";
    ok(
        &app,
        "PUT",
        path,
        put("[Default]\nAdminPassword=example-1\nOSInstall=YES\n"),
    )
    .await;
    let first = std::fs::read(&rules).unwrap();
    ok(
        &app,
        "PUT",
        path,
        put("[Default]\nAdminPassword=example-2\nOSInstall=NO\n"),
    )
    .await;
    let machine = call(&app, "tech", "POST", "/api/machines", json!({"serialNumber":"SN1"})).await;
    assert_eq!(machine.0, 200);

    let list = ok(&app, "GET", "/api/versions", Value::Null).await;
    let changes = list["changes"].as_array().unwrap();
    assert_eq!(changes.len(), 3);
    assert_eq!(
        (&changes[0]["role"], &changes[0]["action"]),
        (&json!("technician"), &json!("POST /api/machines"))
    );
    let list = ok(
        &app,
        "GET",
        "/api/versions?file=control%5Ccustomsettings.ini",
        Value::Null,
    )
    .await;
    assert_eq!(list["changes"].as_array().unwrap().len(), 2);
    let id = list["changes"][0]["id"].as_i64().unwrap();

    let one = format!("/api/versions/{id}");
    let diff = ok(&app, "GET", &one, Value::Null).await.to_string();
    assert!(diff.contains("OSInstall=NO") && !diff.contains("example-"), "{diff}");
    let preview = ok(&app, "GET", &format!("{one}?restore=before"), Value::Null)
        .await
        .to_string();
    assert!(
        preview.contains("OSInstall=YES") && !preview.contains("example-"),
        "{preview}"
    );
    let restore = format!("{one}/restore");
    ok(&app, "POST", &restore, json!({"state":"before"})).await;
    assert_eq!(
        std::fs::read(&rules).unwrap(),
        first,
        "with the password of that version"
    );
    assert_eq!(
        call(&app, "admin", "POST", &restore, json!({"state":"before"})).await.0,
        409
    );
    let list = ok(&app, "GET", "/api/versions", Value::Null).await;
    assert_eq!(
        list["changes"].as_array().unwrap().len(),
        4,
        "a restore is a change as well"
    );

    for (method, path) in [
        ("GET", "/api/versions"),
        ("GET", one.as_str()),
        ("POST", restore.as_str()),
    ] {
        let body = json!({"state":"after"});
        assert_eq!(call(&app, "tech", method, path, body).await.0, 403, "{method} {path}");
    }
    assert_eq!(
        call(&app, "admin", "GET", "/api/versions/999", Value::Null).await.0,
        404
    );
}

#[tokio::test]
async fn a_deleted_sequence_comes_back_and_a_dangling_restore_is_refused() {
    let dir = share();
    let app = router(state(dir.path()));
    sequence(&app, "OFFICE").await;
    let control = dir.path().join("share/Control");
    let body = std::fs::read(control.join("OFFICE/TS.xml")).unwrap();
    ok(&app, "DELETE", "/api/task-sequences/OFFICE", Value::Null).await;
    assert!(!control.join("OFFICE").exists());
    let list = ok(&app, "GET", "/api/versions?file=Control/OFFICE", Value::Null).await;
    let deleted = list["changes"][0]["id"].as_i64().unwrap();
    let created = list["changes"][1]["id"].as_i64().unwrap();
    let restore = format!("/api/versions/{deleted}/restore");
    ok(&app, "POST", &restore, json!({"state":"before"})).await;
    assert_eq!(std::fs::read(control.join("OFFICE/TS.xml")).unwrap(), body);
    assert!(control.join("OFFICE/Unattend.xml").is_file());

    // Before its creation there was nothing: the folder goes with it.
    ok(
        &app,
        "POST",
        &format!("/api/versions/{created}/restore"),
        json!({"state":"before"}),
    )
    .await;
    assert!(!control.join("OFFICE").exists());

    // Without its image the sequence must not come back.
    let os = ok(&app, "GET", "/api/operating-systems", Value::Null).await[0]["guid"].clone();
    ok(
        &app,
        "DELETE",
        &format!("/api/operating-systems/{}", os.as_str().unwrap()),
        Value::Null,
    )
    .await;
    assert_eq!(
        call(&app, "admin", "POST", &restore, json!({"state":"before"})).await.0,
        409
    );
    let only = json!({"state":"before","files":["Control/OFFICE/Unattend.xml"]});
    ok(&app, "POST", &restore, only).await;
    assert!(control.join("OFFICE/Unattend.xml").is_file() && !control.join("OFFICE/TS.xml").exists());
}

#[tokio::test]
async fn without_a_history_the_page_says_why() {
    let dir = share();
    let share = rdt_ui::share::Share::new(&dir.path().join("share")).unwrap();
    let app = router(AppState::new(share, Some("admin".into()), false));
    let list = ok(&app, "GET", "/api/versions", Value::Null).await;
    assert!(list["off"].as_str().unwrap().contains("not set up"));
    assert_eq!(call(&app, "admin", "GET", "/api/versions/1", Value::Null).await.0, 409);
}

#[tokio::test]
async fn steps_are_edited_as_a_tree_and_saved_only_from_the_state_they_were_opened_in() {
    let dir = share();
    let app = router(state(dir.path()));
    let created = sequence(&app, "OFFICE").await;
    let path = "/api/task-sequences/OFFICE/steps";
    let opened = ok(&app, "GET", path, Value::Null).await;
    assert_eq!(opened["guided"], true);
    let mut tree = opened["tree"].clone();
    for node in tree["nodes"].as_array_mut().unwrap() {
        node.as_object_mut().unwrap().remove("xml");
    }

    // Nothing changed: the text is the same, down to the last blank, and the sequence stays guided.
    let saved = ok(&app, "PUT", path, tree.clone()).await;
    assert_eq!((&saved["xml"], &saved["editable"]), (&created["xml"], &json!(true)));

    let kinds = opened["types"].as_array().unwrap();
    let mut step = kinds.iter().find(|k| k["id"] == "command").unwrap()["node"].clone();
    step["name"] = json!("Say hello");
    step["action"] = json!("cmd /c echo hello & exit 0");
    tree["nodes"].as_array_mut().unwrap().insert(2, step.clone());
    let saved = ok(&app, "PUT", path, tree.clone()).await;
    assert_eq!(saved["editable"], false, "the builder has no field for this step");
    assert_eq!(saved["steps"][2]["name"], "Say hello");
    let (status, answer) = call(&app, "admin", "PUT", path, tree.clone()).await;
    assert_eq!(status, 409, "opened before the last save: {answer}");

    // An application that is not in the catalog, and a value the engine cannot read.
    let opened = ok(&app, "GET", path, Value::Null).await;
    for (kind, change, expected) in [
        (
            "application",
            json!({"variables":[{"name":"ApplicationGUID","value":"{11111111-2222-3333-4444-555555555555}"}]}),
            409,
        ),
        ("command", json!({"action":"x","successCodes":"none"}), 400),
    ] {
        let mut tree = opened["tree"].clone();
        let mut step = kinds.iter().find(|k| k["id"] == kind).unwrap()["node"].clone();
        step.as_object_mut()
            .unwrap()
            .extend(change.as_object().unwrap().clone());
        tree["nodes"] = json!([step]);
        assert_eq!(call(&app, "admin", "PUT", path, tree).await.0, expected, "{kind}");
    }
    assert_eq!(call(&app, "tech", "PUT", path, opened["tree"].clone()).await.0, 403);
    let versions = ok(&app, "GET", "/api/versions?file=Control/OFFICE/TS.xml", Value::Null).await;
    assert_eq!(
        versions["changes"].as_array().unwrap().len(),
        2,
        "created, and one edit"
    );
}

async fn send(app: &Router, path: &str, data: &[u8]) -> (u16, Value) {
    let request = Request::put(path)
        .header("authorization", "Bearer admin")
        .body(Body::from(data.to_vec()))
        .unwrap();
    let response = tower::ServiceExt::oneshot(app.clone(), request).await.unwrap();
    let status = response.status().as_u16();
    let bytes = to_bytes(response.into_body(), usize::MAX).await.unwrap();
    (status, serde_json::from_slice(&bytes).unwrap_or(Value::Null))
}

#[tokio::test]
async fn an_upload_goes_on_after_a_break_and_appears_only_when_it_is_complete() {
    let dir = share();
    let app = router(state(dir.path()));
    let guid = ok(
        &app,
        "POST",
        "/api/applications",
        json!({"name":"Tool","commandLine":"x"}),
    )
    .await["guid"]
        .clone();
    let files = json!([{"path":"tool.msi","size":10,"modified":5},{"path":"data/empty.txt","size":0},{"path":"data/b.bin","size":4}]);
    let start = json!({"application":guid,"files":files});
    let upload = ok(&app, "POST", "/api/uploads", start.clone()).await;
    let base = format!("/api/uploads/{}", upload["id"].as_str().unwrap());
    let piece = |number: usize, offset: usize| format!("{base}/files/{number}?offset={offset}");
    assert_eq!(send(&app, &piece(0, 0), b"012345").await, (200, json!({"received":6})));
    assert_eq!(send(&app, &piece(0, 0), b"012345").await.0, 409, "sent twice");
    assert_eq!(send(&app, &piece(0, 6), b"678901").await.0, 400, "more than announced");
    assert_eq!(send(&app, &piece(9, 0), b"0").await.0, 404);
    let target = dir.path().join("share/Applications/Tool");
    assert_eq!(std::fs::read_dir(&target).unwrap().count(), 0);
    let publish = format!("{base}/publish");
    assert_eq!(
        call(&app, "admin", "POST", &publish, json!({})).await.0,
        409,
        "not complete"
    );

    // Another process, as after a restart, and the same files chosen again.
    let app = router(state(dir.path()));
    let again = ok(&app, "POST", "/api/uploads", start).await;
    assert_eq!((&again["id"], &again["received"]), (&upload["id"], &json!([6, 0, 0])));
    assert_eq!(send(&app, &piece(0, 6), b"6789").await.0, 200);
    assert_eq!(send(&app, &piece(2, 0), b"abcd").await.0, 200);
    let done = ok(&app, "POST", &publish, json!({})).await;
    assert_eq!(done["files"], 3);
    assert_eq!(
        done["installers"][0]["commandLine"],
        "msiexec.exe /i \"tool.msi\" /qn /norestart"
    );
    assert_eq!(std::fs::read(target.join("tool.msi")).unwrap(), b"0123456789");
    assert!(target.join("data/empty.txt").is_file());
    assert_eq!(
        std::fs::read_dir(dir.path().join("share/Applications"))
            .unwrap()
            .count(),
        1
    );
    let found = ok(
        &app,
        "GET",
        &format!("/api/applications/{}/installers", guid.as_str().unwrap()),
        Value::Null,
    )
    .await;
    assert_eq!(
        (&found["folder"], &found["installers"][0]["sure"]),
        (&json!(".\\Applications\\Tool"), &json!(true))
    );

    // A second upload over existing files asks first; a cancelled one leaves nothing.
    let one = json!({"application":guid,"files":[{"path":"TOOL.msi","size":1}]});
    let upload = ok(&app, "POST", "/api/uploads", one).await;
    let base = format!("/api/uploads/{}", upload["id"].as_str().unwrap());
    assert_eq!(send(&app, &format!("{base}/files/0?offset=0"), b"x").await.0, 200);
    let (status, answer) = call(&app, "admin", "POST", &format!("{base}/publish"), json!({})).await;
    assert_eq!(status, 409, "{answer}");
    assert!(answer["error"].as_str().unwrap().contains("already there"));
    let waiting = ok(&app, "GET", "/api/uploads", Value::Null).await;
    assert_eq!(waiting.as_array().unwrap().len(), 1);
    ok(&app, "DELETE", &base, Value::Null).await;
    assert_eq!(ok(&app, "GET", "/api/uploads", Value::Null).await, json!([]));
    assert_eq!(std::fs::read(target.join("tool.msi")).unwrap(), b"0123456789");

    // Only an admin, only into a folder of the share, and no piece in the audit trail.
    let bad = json!({"application":guid,"files":[{"path":"../x","size":1}]});
    assert_eq!(call(&app, "admin", "POST", "/api/uploads", bad).await.0, 400);
    let audit = ok(&app, "GET", "/api/audit", Value::Null).await.to_string();
    assert!(audit.contains("/publish") && !audit.contains("/files/"));
    for (method, path) in [
        ("GET", "/api/uploads"),
        ("POST", "/api/uploads"),
        ("DELETE", base.as_str()),
    ] {
        assert_eq!(
            call(&app, "tech", method, path, json!({})).await.0,
            403,
            "{method} {path}"
        );
    }
}

#[tokio::test]
async fn branding_shows_before_the_sign_in_and_only_an_admin_changes_it() {
    let dir = share();
    let app = router(state(dir.path()));
    let fetch = |path: &'static str| {
        let app = app.clone();
        async move {
            let request = Request::get(path).body(Body::empty()).unwrap();
            let response = tower::ServiceExt::oneshot(app, request).await.unwrap();
            let kind = response.headers()["content-type"].to_str().unwrap().to_string();
            (kind, to_bytes(response.into_body(), usize::MAX).await.unwrap().to_vec())
        }
    };
    let default = fetch("/logo.png").await;
    assert_eq!(fetch("/branding.css").await.1, b"");
    ok(
        &app,
        "PUT",
        "/api/branding",
        json!({"name":" Example <IT> ","accent":"#7A0019","logo":"../x"}),
    )
    .await;
    let logo = [
        &b"\x89PNG\r\n\x1a\n\0\0\0\x0dIHDR"[..],
        &[0, 0, 0, 64, 0, 0, 0, 64],
        b"own",
    ]
    .concat();
    assert_eq!(send(&app, "/api/branding/logo", &logo).await.0, 204);
    let shown: Value = serde_json::from_slice(&fetch("/branding.json").await.1).unwrap();
    assert_eq!(shown, json!({"name":"Example <IT>"}));
    assert!(String::from_utf8(fetch("/branding.css").await.1)
        .unwrap()
        .contains("--act: #7a0019;"));
    assert_eq!(fetch("/logo.png").await, ("image/png".into(), logo));
    let file = std::fs::read_to_string(dir.path().join("share/Control/Branding.json")).unwrap();
    assert!(file.contains("\"logo\": \"BrandingLogo.png\""), "{file}");

    for (data, why) in [(&b"<svg/>"[..], "SVG"), (&[0u8; 600 * 1024][..], "512 KB")] {
        let (status, answer) = send(&app, "/api/branding/logo", data).await;
        assert!(
            status == 400 && answer["error"].as_str().unwrap().contains(why),
            "{answer}"
        );
    }
    assert_eq!(
        call(&app, "admin", "PUT", "/api/branding", json!({"accent":"#ffff00"}))
            .await
            .0,
        400
    );
    assert_eq!(call(&app, "tech", "PUT", "/api/branding", json!({})).await.0, 403);
    assert_eq!(
        call(&app, "tech", "GET", "/api/branding", Value::Null).await.1["logo"],
        true
    );

    // Back to the default leaves no file, and a file somebody broke by hand breaks no page.
    ok(&app, "DELETE", "/api/branding/logo", Value::Null).await;
    ok(&app, "PUT", "/api/branding", json!({})).await;
    assert_eq!(fetch("/logo.png").await, default);
    let left: Vec<_> = std::fs::read_dir(dir.path().join("share/Control"))
        .unwrap()
        .flatten()
        .collect();
    assert!(left
        .iter()
        .all(|entry| !entry.file_name().to_string_lossy().starts_with("Branding")));
    let by_hand = r##"{"accent":"red;} body{display:none","logo":"Machines.xml","name":"x"}"##;
    std::fs::write(dir.path().join("share/Control/Branding.json"), by_hand).unwrap();
    assert_eq!(fetch("/branding.css").await.1, b"");
    assert_eq!(fetch("/logo.png").await, default);
}

#[tokio::test]
async fn an_imported_sequence_is_converted_in_the_editor_and_offers_more_images() {
    let dir = share();
    let app = router(state(dir.path()));
    sequence(&app, "OLD").await;
    let more = json!({"name":"W11 English","platform":"x64","imageFile":"os.wim","imageIndex":"2"});
    let more = ok(&app, "POST", "/api/operating-systems", more).await["guid"].clone();
    let own = ok(&app, "GET", "/api/task-sequences/OLD", Value::Null).await["osGuid"].clone();
    let old = format!(
        r#"<?xml version="1.0"?>
<sequence version="3.00" name="Old"><step type="BDD_InstallOS" name="Image"><defaultVarList><variable name="OSGUID" property="OSGUID">{}</variable></defaultVarList><action>cscript.exe "%SCRIPTROOT%\LTIApply.wsf"</action></step>
<step name="Copy scripts"><action>cscript.exe "%SCRIPTROOT%\LTICopyScripts.wsf"</action></step>
<step name="Tattoo"><defaultVarList><variable name="RunAsUser" property="RunAsUser">false</variable></defaultVarList><action>cscript.exe "%SCRIPTROOT%\ZTITatoo.wsf"</action></step></sequence>"#,
        own.as_str().unwrap()
    );
    let opened = ok(&app, "GET", "/api/task-sequences/OLD", Value::Null).await;
    let body = json!({"xml": old, "revision": opened["revision"]});
    ok(&app, "PUT", "/api/task-sequences/OLD/xml", body).await;

    let path = "/api/task-sequences/OLD/steps";
    let opened = ok(&app, "GET", path, Value::Null).await;
    assert_eq!((&opened["guided"], &opened["old"]), (&json!(false), &json!(2)));
    let answer = ok(
        &app,
        "GET",
        "/api/task-sequences/OLD/convert?removeOff=true",
        Value::Null,
    )
    .await;
    let what: Vec<_> = answer["changes"]
        .as_array()
        .unwrap()
        .iter()
        .map(|c| (c["step"].as_str().unwrap(), c["what"].as_str().unwrap()))
        .collect();
    assert_eq!(what, [("Copy scripts", "removed"), ("Tattoo", "renewed")]);
    // Only shown so far.
    assert_eq!(ok(&app, "GET", path, Value::Null).await["old"], 2);

    let mut tree = answer["tree"].clone();
    let choices = |value: &Value| json!({"name":"ImageChoices","property":"ImageChoices","value":value});
    tree["nodes"][0]["variables"]
        .as_array_mut()
        .unwrap()
        .push(choices(&json!("{11111111-2222-3333-4444-555555555555}")));
    assert_eq!(
        call(&app, "admin", "PUT", path, tree.clone()).await.0,
        409,
        "an image that is not in the catalog"
    );
    tree["nodes"][0]["variables"][1] = choices(&more);
    ok(&app, "PUT", path, tree).await;
    assert_eq!(ok(&app, "GET", path, Value::Null).await["old"], 0);
    let used = format!("/api/operating-systems/{}", more.as_str().unwrap());
    assert_eq!(
        call(&app, "admin", "DELETE", &used, Value::Null).await.0,
        409,
        "the sequence offers it"
    );
}
