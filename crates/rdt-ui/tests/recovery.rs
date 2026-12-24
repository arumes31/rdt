//! Image hashes over the HTTP API, and steps with repeats and limits.

use std::path::Path;

use axum::body::{to_bytes, Body};
use axum::http::Request;
use rdt_ui::{router, AppState};
use serde_json::{json, Value};
use tower::ServiceExt;

async fn send(app: &axum::Router<()>, method: &str, path: &str, token: &str, body: Value) -> (u16, Value) {
    let request = Request::builder()
        .method(method)
        .uri(path)
        .header("content-type", "application/json")
        .header("authorization", format!("Bearer {token}"))
        .body(Body::from(body.to_string()))
        .unwrap();
    let response = app.clone().oneshot(request).await.unwrap();
    let status = response.status().as_u16();
    let bytes = to_bytes(response.into_body(), usize::MAX).await.unwrap();
    (status, serde_json::from_slice(&bytes).unwrap_or(Value::Null))
}

fn app(root: &Path, read_only: bool) -> axum::Router<()> {
    let share = rdt_ui::share::Share::new(root).unwrap();
    router(AppState::new(share, Some("admin".into()), read_only).with_tech_token(Some("tech".into())))
}

#[tokio::test]
async fn an_admin_records_the_hash_of_an_image() {
    let dir = tempfile::tempdir().unwrap();
    let folder = dir.path().join("Operating Systems/W11");
    std::fs::create_dir_all(&folder).unwrap();
    std::fs::create_dir_all(dir.path().join("Control")).unwrap();
    std::fs::write(folder.join("install.wim"), b"abc").unwrap();
    std::fs::write(
        dir.path().join("Control/OperatingSystems.xml"),
        "<operatingSystems><os guid=\"{OS1}\"><Name>W11</Name><ImageFile>.\\Operating Systems\\W11\\install.wim</ImageFile></os>\
         <os guid=\"{OS2}\"><Name>Gone</Name><ImageFile>.\\Operating Systems\\gone.wim</ImageFile></os>\
         <os guid=\"{OS3}\"><Name>Out</Name><ImageFile>..\\secret.wim</ImageFile></os></operatingSystems>",
    )
    .unwrap();
    let path = "/api/operating-systems/%7BOS1%7D/hash";
    let record = folder.join("install.wim.hash.json");
    let locked = app(dir.path(), true);
    assert_eq!(send(&locked, "POST", path, "admin", Value::Null).await.0, 403);
    let app = app(dir.path(), false);
    assert_eq!(send(&app, "POST", path, "tech", Value::Null).await.0, 403);
    assert!(!record.exists());

    let state = |status: Value| status["osServicing"][0]["hashState"].clone();
    assert_eq!(
        state(send(&app, "GET", "/api/ops/status", "tech", Value::Null).await.1),
        "none"
    );
    let (status, answer) = send(&app, "POST", path, "admin", Value::Null).await;
    assert_eq!((status, &answer["read"]), (200, &json!(true)));
    let saved: Value = serde_json::from_slice(&std::fs::read(&record).unwrap()).unwrap();
    assert_eq!((&saved["sha256"], &saved["size"]), (&answer["sha256"], &json!(3)));
    let (_, again) = send(&app, "POST", path, "admin", Value::Null).await;
    assert_eq!(again["read"], false, "the same version is not read twice");
    assert_eq!(
        state(send(&app, "GET", "/api/ops/status", "tech", Value::Null).await.1),
        "recorded"
    );

    for (guid, expected) in [("OS2", 404), ("OS9", 404), ("OS3", 400)] {
        let path = format!("/api/operating-systems/%7B{guid}%7D/hash");
        assert_eq!(
            send(&app, "POST", &path, "admin", Value::Null).await.0,
            expected,
            "{guid}"
        );
    }
}

#[tokio::test]
async fn xml_with_step_limits_is_checked_and_never_rewritten() {
    let dir = tempfile::tempdir().unwrap();
    std::fs::create_dir_all(dir.path().join("Control/W11")).unwrap();
    std::fs::write(
        dir.path().join("Control/TaskSequences.xml"),
        "<taskSequences><ts guid=\"{1}\"><Name>W11</Name><ID>W11</ID></ts></taskSequences>",
    )
    .unwrap();
    let app = app(dir.path(), false);
    let xml = |attribute: &str| json!({ "xml": format!("<sequence version=\"3.00\" name=\"W11\"><step name=\"S\" {attribute}><action>x</action></step></sequence>") });
    let path = "/api/task-sequences/W11/xml";
    let (status, answer) = send(&app, "PUT", path, "admin", xml("timeLimitMinutes=\"soon\"")).await;
    assert_eq!(status, 400);
    assert!(
        answer["error"].as_str().unwrap().contains("timeLimitMinutes 'soon'"),
        "{answer}"
    );
    let (status, answer) = send(&app, "PUT", path, "admin", xml("retryCount=\"2\" allowSkip=\"false\"")).await;
    assert_eq!(status, 200, "{answer}");
    assert_eq!(
        answer["editable"], false,
        "the guided builder would lose the attributes"
    );
    let kept = std::fs::read_to_string(dir.path().join("Control/W11/TS.xml")).unwrap();
    assert!(kept.contains("retryCount=\"2\" allowSkip=\"false\""));
}
