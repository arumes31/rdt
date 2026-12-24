//! Passwords on request where it meets the other parts of the server: version history, copies of
//! sequences, the support bundle and the import of machine records.

use std::path::Path;
use std::sync::Arc;

use serde_json::{json, Value};

use crate::diagnostics::tests::{call, send, state, upload};
use crate::share::Share;
use crate::AppState;

const RULES: &str = "[Default]\r\nEventService=https://rdt.example.com\r\nEventToken=shared-event-token\r\nAdminPassword=Stored-Admin-1\r\n";
const ANSWERS: &str = "Control/W11/Unattend.xml";

fn put(share: &Path, file: &str, text: &str) {
    let path = share.join(file);
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(path, text).unwrap();
}

/// A share with a sequence, a machine record and a version history, its passwords on the server.
async fn lab() -> (tempfile::TempDir, AppState) {
    let (dir, mut st) = state();
    let root = st.share.root().to_path_buf();
    put(&root, "Control/CustomSettings.ini", RULES);
    put(&root, "Engine/Rdt/Passwords.ps1", "#");
    put(
        &root,
        "Control/TaskSequences.xml",
        "<tss><ts guid=\"{A}\"><Name>W11</Name><ID>W11</ID></ts></tss>",
    );
    put(&root, "Control/W11/TS.xml", "<sequence name=\"W11\"></sequence>");
    put(
        &root,
        ANSWERS,
        "<unattend><AdministratorPassword><Value>Stored-Answer-1</Value></AdministratorPassword></unattend>",
    );
    put(&root, "Control/Machines.xml", "<machines><machine guid=\"{B}\"><SerialNumber>S-1</SerialNumber><variables><variable name=\"OSDComputerName\">PC-1</variable><variable name=\"BDEPin\">987654</variable></variables></machine></machines>");
    st.share = Arc::new(
        Share::new(&root)
            .unwrap()
            .with_password_folder(dir.path().join("passwords")),
    );
    let st = st.with_versions(&dir.path().join("versions")).unwrap();
    let (status, answer) = call(
        &st,
        "POST",
        "/api/passwords",
        "admin",
        &json!({"on": true, "bootImages": true}),
    )
    .await;
    assert_eq!(status, 200, "{answer}");
    (dir, st)
}

/// What a PC gets for a file, or for the rules and its record.
async fn values(st: &AppState, file: &str) -> Vec<String> {
    let token = rdt_agent::util::deployment_token("shared-event-token", "passwords", "{9}");
    let ask = json!({"deployment": "{9}", "serialNumber": "S-1", "answer": file});
    let (_, answer) = call(st, "POST", "/events/passwords", &token, &ask).await;
    let secrets = answer["secrets"].as_array().cloned().unwrap_or_default();
    secrets
        .iter()
        .map(|s| s["value"].as_str().unwrap().to_string())
        .collect()
}

async fn newest(st: &AppState) -> i64 {
    let (_, list) = call(st, "GET", "/api/versions", "admin", &Value::Null).await;
    assert!(!list.to_string().contains("PasswordStore"), "{list}");
    list["changes"][0]["id"].as_i64().unwrap()
}

async fn restore(st: &AppState, id: i64) -> Value {
    let path = format!("/api/versions/{id}/restore");
    let (status, answer) = call(st, "POST", &path, "admin", &json!({"state": "before"})).await;
    assert_eq!(status, 200, "{answer}");
    answer["empty"].clone()
}

fn marker(st: &AppState) -> std::path::PathBuf {
    st.share.root().join("Control/PasswordStore.json")
}

#[tokio::test(flavor = "multi_thread")]
async fn a_restore_says_which_passwords_are_gone_and_never_brings_a_marker_back() {
    let (_dir, st) = lab().await;
    assert_eq!(
        send(&st, "DELETE", "/api/task-sequences/W11", "admin", &Value::Null)
            .await
            .0,
        204
    );
    let sequence = newest(&st).await;
    assert_eq!(
        send(&st, "DELETE", "/api/machines/%7BB%7D", "admin", &Value::Null)
            .await
            .0,
        204
    );
    let machine = newest(&st).await;
    assert_eq!(
        restore(&st, machine).await,
        json!([{"file": "Control/Machines.xml", "place": "PC-1 BDEPin"}])
    );
    let empty = restore(&st, sequence).await;
    assert_eq!(
        (&empty[0]["file"], empty.as_array().unwrap().len()),
        (&json!(ANSWERS), 1),
        "{empty}"
    );
    assert!(empty[0]["place"].as_str().unwrap().contains("AdministratorPassword"));
    // A change of the rules keeps their password on the server: nothing to say.
    let (_, rules) = call(&st, "GET", "/api/settings/customsettings", "admin", &Value::Null).await;
    let edited = format!("{}JoinDomain=example.com\r\n", rules["content"].as_str().unwrap());
    assert_eq!(
        send(
            &st,
            "PUT",
            "/api/settings/customsettings",
            "admin",
            &json!({"content": edited})
        )
        .await
        .0,
        204
    );
    let rules = newest(&st).await;
    assert_eq!(restore(&st, rules).await, json!([]));

    // Off, then back to a version from before: the store of that time is gone, and so is its marker.
    let (status, answer) = call(&st, "POST", "/api/passwords", "admin", &json!({"on": false})).await;
    assert_eq!((status, marker(&st).exists()), (200, false), "{answer}");
    let empty = restore(&st, rules).await;
    assert_eq!(
        empty,
        json!([{"file": "Control/CustomSettings.ini", "place": "[Default] AdminPassword"}])
    );
    assert!(!marker(&st).exists());
    assert_eq!(
        send(
            &st,
            "PUT",
            "/api/settings/customsettings",
            "admin",
            &json!({"content": RULES})
        )
        .await
        .0,
        204
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn a_history_that_has_a_marker_does_not_restore_it() {
    let (_dir, st) = lab().await;
    let old = std::fs::read(marker(&st)).unwrap();
    assert_eq!(
        call(&st, "POST", "/api/passwords", "admin", &json!({"on": false}))
            .await
            .0,
        200
    );
    let versions = st.versions.clone().unwrap();
    let change = |path, before| crate::versions::FileChange {
        path,
        before: Some(before),
        after: None,
    };
    let files = [
        change("Control/PasswordStore.json", old.as_slice()),
        change("Control/Extra.xml", b"<x/>"),
    ];
    versions
        .record("admin", "older", crate::monitor::now(), &files)
        .unwrap();
    let (_, list) = call(&st, "GET", "/api/versions", "admin", &Value::Null).await;
    restore(&st, list["changes"][0]["id"].as_i64().unwrap()).await;
    assert!(st.share.root().join("Control/Extra.xml").exists() && !marker(&st).exists());
}

#[tokio::test(flavor = "multi_thread")]
async fn a_lost_store_can_be_given_up_but_only_on_purpose() {
    let (dir, st) = lab().await;
    std::fs::remove_dir_all(dir.path().join("passwords")).unwrap();
    let rules = json!({"content": RULES});
    assert_eq!(
        send(&st, "PUT", "/api/settings/customsettings", "admin", &rules)
            .await
            .0,
        500
    );
    let (status, answer) = call(&st, "POST", "/api/passwords", "admin", &json!({"on": false})).await;
    assert!(
        status == 409 && answer["error"].as_str().unwrap().contains("Bring that folder back"),
        "{answer}"
    );
    assert!(marker(&st).exists());
    let (status, answer) = call(
        &st,
        "POST",
        "/api/passwords",
        "admin",
        &json!({"on": false, "abandon": true}),
    )
    .await;
    assert_eq!(
        (status, &answer["enabled"], marker(&st).exists()),
        (200, &json!(false), false),
        "{answer}"
    );
    assert_eq!(
        send(&st, "PUT", "/api/settings/customsettings", "admin", &rules)
            .await
            .0,
        204
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn a_copied_sequence_has_the_passwords_of_the_original() {
    let (_dir, st) = lab().await;
    let copy = json!({"id": "COPY", "name": "Copy"});
    let (status, answer) = call(&st, "POST", "/api/task-sequences/W11/duplicate", "admin", &copy).await;
    assert!((200..300).contains(&status), "{answer}");
    assert_eq!(values(&st, "Control/COPY/Unattend.xml").await, ["Stored-Answer-1"]);
    assert!(std::fs::read_to_string(marker(&st))
        .unwrap()
        .contains("control/copy/unattend.xml"));
    let file = std::fs::read_to_string(st.share.root().join("Control/COPY/Unattend.xml")).unwrap();
    assert!(!file.contains("Stored-"), "{file}");
}

#[tokio::test(flavor = "multi_thread")]
async fn nothing_leaves_the_server_with_a_stored_password() {
    let (dir, st) = lab().await;
    let settings = json!({"enabled": true, "url": "http://127.0.0.1:1", "model": "m", "key": "k-123456"});
    assert_eq!(call(&st, "PUT", "/api/server/ai", "admin", &settings).await.0, 200);
    let log = "2026-12-18 10:00:00 [ERROR] logon with Stored-Admin-1 and Stored-Answer-1 and 987654 failed\n";
    let summary = json!({"UniqueId": "{1}", "ComputerName": "PC-1", "TaskSequenceId": "W11", "Result": "Failed"});
    let id = upload(&st, summary, log).await;
    let (bundle, ai) = (format!("/api/finish/{id}/bundle"), format!("/api/finish/{id}/ai"));
    let (status, bytes) = send(&st, "GET", &bundle, "admin", &Value::Null).await;
    assert_eq!(status, 200);
    let mut zip = zip::ZipArchive::new(std::io::Cursor::new(bytes)).unwrap();
    let mut text = String::new();
    std::io::Read::read_to_string(&mut zip.by_name("deployment.log").unwrap(), &mut text).unwrap();
    let (status, request) = call(&st, "GET", &ai, "admin", &Value::Null).await;
    assert_eq!(status, 200, "{request}");
    for text in [text, request.to_string()] {
        assert!(text.contains("logon with"), "{text}");
        assert!(!text.contains("Stored-") && !text.contains("987654"), "{text}");
    }
    std::fs::remove_dir_all(dir.path().join("passwords")).unwrap();
    for path in [bundle, ai] {
        let (status, answer) = call(&st, "GET", &path, "admin", &Value::Null).await;
        assert!(
            status == 409 && answer["error"].as_str().unwrap().contains("could not be hidden"),
            "{path}: {answer}"
        );
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn an_import_keeps_the_variables_its_csv_does_not_name() {
    let (_dir, st) = lab().await;
    let (_, csv) = send(&st, "GET", "/api/machines/export.csv", "tech", &Value::Null).await;
    let csv = String::from_utf8(csv).unwrap().replace("PC-1", "PC-2");
    let import = json!({"csv": csv, "updateExisting": true});
    let (_, answer) = call(&st, "POST", "/api/machines/import", "tech", &import).await;
    assert_eq!(
        (&answer["updated"], &answer["errors"]),
        (&json!(1), &json!([])),
        "{answer}"
    );
    assert!(values(&st, "").await.contains(&"987654".to_string()));
    let (_, machine) = call(&st, "GET", "/api/machines/%7BB%7D", "admin", &Value::Null).await;
    assert_eq!(machine["variables"].as_array().unwrap().len(), 2, "{machine}");
    assert!(machine.to_string().contains("PC-2") && !machine.to_string().contains("PC-1"));
}

#[tokio::test(flavor = "multi_thread")]
async fn a_folder_on_a_share_is_refused_before_its_rights_change() {
    let (dir, mut st) = lab().await;
    call(&st, "POST", "/api/passwords", "admin", &json!({"on": false})).await;
    let root = st.share.root().to_path_buf();
    // As an operator writes it: without the prefix that Windows gives a resolved path.
    let plain = std::path::PathBuf::from(crate::share::display_path(&root));
    for folder in [
        plain.join("Control"),
        plain.join("Control/new"),
        dir.path().to_path_buf(),
    ] {
        st.share = Arc::new(Share::new(&root).unwrap().with_password_folder(folder.clone()));
        let (status, answer) = call(
            &st,
            "POST",
            "/api/passwords",
            "admin",
            &json!({"on": true, "bootImages": true}),
        )
        .await;
        assert!(
            status == 409 && answer["error"].as_str().unwrap().contains("a share"),
            "{folder:?} {answer}"
        );
        let join = json!({"computer": "PC-1", "data": "QUJD".repeat(20)});
        assert_eq!(
            send(&st, "POST", "/api/domain-join/upload", "admin", &join).await.0,
            500,
            "{folder:?}"
        );
    }
    assert!(!root.join("Control/new").exists() && !root.join("Control/join").exists());
}

#[tokio::test(flavor = "multi_thread")]
async fn the_shared_token_cannot_speak_for_a_pc_by_its_computer_name() {
    let (_dir, st) = state();
    let ask = json!({"uniqueID": "{1}", "proof": "a".repeat(64)});
    let (status, own) = call(&st, "POST", "/events/token", "shared-event-token", &ask).await;
    assert_eq!(status, 200, "{own}");
    let own = own["token"].as_str().unwrap().to_string();
    let event =
        |id: &str, name: &str, message: &str| json!({"uniqueID": id, "computerName": name, "messageID": message});
    assert_eq!(
        send(&st, "POST", "/events", &own, &event("{1}", "PC-1", "41001"))
            .await
            .0,
        204
    );
    for id in ["", " "] {
        assert_eq!(
            send(&st, "POST", "/events", "shared-event-token", &event(id, "{1}", "41015"))
                .await
                .0,
            403
        );
    }
    assert_eq!(st.monitor.list()[0].status, "Running");
    // A PC that sends no ID, and has no token of its own, still reports under its name.
    assert_eq!(
        send(
            &st,
            "POST",
            "/events",
            "shared-event-token",
            &event("", "PC-2", "41001")
        )
        .await
        .0,
        204
    );
}
