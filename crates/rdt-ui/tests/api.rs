//! Integration tests for the rdt-ui HTTP API. The router is driven directly
//! (no network) against a temporary share so control-file CRUD is verified
//! end to end.

use std::path::Path;

use axum::body::{to_bytes, Body, Bytes};
use axum::http::{Request, Response};
use rdt_ui::{router, AppState};

type App = axum::Router<()>;

fn temp_share() -> tempfile::TempDir {
    tempfile::Builder::new().prefix("rdt-share").tempdir().unwrap()
}

fn app(root: &Path) -> App {
    let share = rdt_ui::share::Share::new(root).expect("share root");
    let state = AppState::new(share, None, false);
    router(state)
}

async fn json_body<T: serde::de::DeserializeOwned>(response: Response<Body>) -> T {
    let collected = to_bytes(response.into_body(), usize::MAX).await.unwrap();
    serde_json::from_slice(&collected).unwrap()
}

fn json_request<T: serde::Serialize>(method: &str, path: &str, value: &T) -> Request<Body> {
    let bytes = Bytes::from(serde_json::to_string(value).unwrap());
    Request::builder()
        .method(method)
        .uri(path)
        .header("content-type", "application/json")
        .body(Body::from(bytes))
        .unwrap()
}

fn empty_request(method: &str, path: &str) -> Request<Body> {
    Request::builder()
        .method(method)
        .uri(path)
        .body(Body::from(Bytes::new()))
        .unwrap()
}

async fn request(app: &mut App, req: Request<Body>) -> Response<Body> {
    tower::Service::call(app, req).await.unwrap()
}

#[tokio::test]
async fn state_and_catalog_crud() {
    let dir = temp_share();
    std::fs::create_dir_all(dir.path().join("Control")).unwrap();
    std::fs::write(dir.path().join("Control").join("CustomSettings.ini"), "").unwrap();
    let mut app = app(dir.path());

    // State
    let res = request(&mut app, empty_request("GET", "/api/state")).await;
    assert_eq!(res.status(), 200);
    let state: serde_json::Value = json_body(res).await;
    assert!(state["ok"].as_bool().unwrap());
    assert_eq!(state["counts"]["taskSequences"], 0);

    // Create application
    let app_input = serde_json::json!({
        "name": "7-Zip",
        "shortName": "7-Zip",
        "publisher": "Igor Pavlov",
        "commandLine": "setup.exe /S",
        "platforms": ["x64"]
    });
    let res = request(&mut app, json_request("POST", "/api/applications", &app_input)).await;
    assert_eq!(res.status(), 200, "create app: {:?}", res.status());
    let created: serde_json::Value = json_body(res).await;
    let guid = created["guid"].as_str().unwrap().to_string();
    assert_eq!(created["name"], "7-Zip");

    // List applications
    let res = request(&mut app, empty_request("GET", "/api/applications")).await;
    let list: serde_json::Value = json_body(res).await;
    assert_eq!(list.as_array().unwrap().len(), 1);

    // Update application
    let update_input = serde_json::json!({
        "name": "7-Zip Updated",
        "shortName": "7-Zip",
        "publisher": "Igor Pavlov",
        "version": "24.09"
    });
    let res = request(
        &mut app,
        json_request("PUT", &format!("/api/applications/{guid}"), &update_input),
    )
    .await;
    assert_eq!(res.status(), 200, "update app: {:?}", res.status());
    let updated: serde_json::Value = json_body(res).await;
    assert_eq!(updated["displayName"], "Igor Pavlov 7-Zip Updated");
    // The short name names the payload folder and <Source>, so an update cannot change it.
    let renamed = serde_json::json!({"name": "7-Zip", "shortName": "Other"});
    let res = request(
        &mut app,
        json_request("PUT", &format!("/api/applications/{guid}"), &renamed),
    )
    .await;
    assert_eq!(res.status(), 400, "a changed short name is refused");
    let res = request(&mut app, empty_request("GET", "/api/applications")).await;
    let list: serde_json::Value = json_body(res).await;
    assert_eq!(
        (&list[0]["shortName"], &list[0]["name"]),
        (&"7-Zip".into(), &"7-Zip Updated".into())
    );

    // Delete application
    let res = request(&mut app, empty_request("DELETE", &format!("/api/applications/{guid}"))).await;
    assert_eq!(res.status(), 204);
    let res = request(&mut app, empty_request("GET", "/api/applications")).await;
    let list: serde_json::Value = json_body(res).await;
    assert_eq!(list.as_array().unwrap().len(), 0);
}

#[tokio::test]
async fn task_sequence_create_and_xml() {
    let dir = temp_share();
    let wim = dir.path().join("Operating Systems").join("Windows 11");
    std::fs::create_dir_all(wim.join("Control")).unwrap();
    std::fs::write(wim.join("install.wim"), []).unwrap();
    let os_input = serde_json::json!({
        "name": "Windows 11 x64",
        "platform": "x64",
        "imageFile": "Operating Systems\\Windows 11\\install.wim",
        "imageIndex": "1"
    });
    let mut app = app(dir.path());
    // A folder an ISO import is still writing is refused.
    std::fs::write(wim.join(".rdt-importing"), []).unwrap();
    let res = request(&mut app, json_request("POST", "/api/operating-systems", &os_input)).await;
    assert_eq!(res.status(), 400, "an unfinished import cannot be registered");
    std::fs::remove_file(wim.join(".rdt-importing")).unwrap();
    let res = request(&mut app, json_request("POST", "/api/operating-systems", &os_input)).await;
    assert_eq!(res.status(), 200);
    let os: serde_json::Value = json_body(res).await;
    let os_guid = os["guid"].as_str().unwrap().to_string();

    let ts_input = serde_json::json!({
        "name": "Windows 11 Standard",
        "osGuid": os_guid,
        "applications": [],
        "driverProfile": "All Drivers",
        "offlineUpdates": false,
        "onlineUpdates": true,
        "capture": false
    });
    std::fs::create_dir_all(dir.path().join("Templates")).unwrap();
    std::fs::write(dir.path().join("Templates").join("Unattend_x64.xml"), "<unattend />").unwrap();
    let res = request(&mut app, json_request("POST", "/api/task-sequences", &ts_input)).await;
    assert_eq!(res.status(), 200, "create ts: {:?}", res.status());
    let created: serde_json::Value = json_body(res).await;
    let id = created["id"].as_str().unwrap().to_string();
    assert!(!id.is_empty());
    assert_eq!(
        std::fs::read_to_string(dir.path().join("Control").join(&id).join("Unattend.xml")).unwrap(),
        "<unattend />",
        "new task sequence gets the architecture's answer file"
    );
    assert!(created["xml"].as_str().unwrap().contains("<sequence"));

    let path = format!("/api/task-sequences/{id}");
    let answer = dir.path().join("Control").join(&id).join("Unattend.xml");
    let mut x86 = os_input.clone();
    x86["name"] = "Windows x86".into();
    x86["platform"] = "x86".into();
    x86["imageIndex"] = "2".into();
    let res = request(&mut app, json_request("POST", "/api/operating-systems", &x86)).await;
    assert_eq!(res.status(), 200);
    let mut change = ts_input.clone();
    change["osGuid"] = json_body::<serde_json::Value>(res).await["guid"].clone();
    std::fs::write(dir.path().join("Templates/Unattend_x86.xml"), "<x86/>").unwrap();
    assert_eq!(
        request(&mut app, json_request("PUT", &path, &change)).await.status(),
        200
    );
    assert_eq!(std::fs::read_to_string(&answer).unwrap(), "<x86/>");
    std::fs::write(&answer, "<custom/>").unwrap();
    assert_eq!(
        request(&mut app, json_request("PUT", &path, &ts_input)).await.status(),
        409
    );
    assert_eq!(std::fs::read_to_string(&answer).unwrap(), "<custom/>");
    std::fs::write(&answer, "<x86/>").unwrap();
    assert_eq!(
        request(&mut app, json_request("PUT", &path, &ts_input)).await.status(),
        200
    );

    // Get task sequence
    let res = request(&mut app, empty_request("GET", &format!("/api/task-sequences/{id}"))).await;
    assert_eq!(res.status(), 200);
    let detail: serde_json::Value = json_body(res).await;
    assert_eq!(detail["id"], id);

    assert_eq!(detail["editable"], true);
    let custom = detail["xml"]
        .as_str()
        .unwrap()
        .replacen("<sequence ", "<sequence extension=\"keep\" ", 1);
    let res = request(
        &mut app,
        json_request("PUT", &format!("{path}/xml"), &serde_json::json!({"xml": custom})),
    )
    .await;
    assert_eq!(res.status(), 200);
    let detail: serde_json::Value = json_body(res).await;
    assert_eq!(detail["editable"], false);
    assert!(detail["request"].is_null());
    let res = request(&mut app, json_request("PUT", &path, &ts_input)).await;
    assert_eq!(res.status(), 409);
    assert_eq!(
        std::fs::read_to_string(dir.path().join("Control").join(&id).join("TS.xml")).unwrap(),
        custom
    );

    // XML the task sequence parser rejects is not saved
    let bad = serde_json::json!({ "xml": "<sequence name=\"Bad\"><unknown /></sequence>" });
    let res = request(&mut app, json_request("PUT", &format!("{path}/xml"), &bad)).await;
    assert_eq!(res.status(), 400);
    assert_eq!(
        std::fs::read_to_string(dir.path().join("Control").join(&id).join("TS.xml")).unwrap(),
        custom
    );

    // Save raw XML
    let xml_input = serde_json::json!({ "xml": "<sequence name=\"Custom\" description=\"d\"><step name=\"s\" action=\"cmd.exe\" /></sequence>" });
    let res = request(
        &mut app,
        json_request("PUT", &format!("/api/task-sequences/{id}/xml"), &xml_input),
    )
    .await;
    assert_eq!(res.status(), 200);

    let body = dir.path().join("Control").join(&id).join("TS.xml");
    for broken in ["<sequence>", "<sequence/><sequence/>", "<sequence>&unknown;</sequence>"] {
        std::fs::write(&body, broken).unwrap();
        let res = request(&mut app, empty_request("GET", "/api/state")).await;
        let state: serde_json::Value = json_body(res).await;
        assert_eq!(state["ok"], false, "{state}");
        assert_eq!(state["counts"]["taskSequences"], 1);
    }
    std::fs::write(&body, xml_input["xml"].as_str().unwrap()).unwrap();

    // Delete task sequence
    std::fs::write(dir.path().join("Control").join(&id).join("Unattend.xml"), "<unattend/>").unwrap();
    let res = request(&mut app, empty_request("DELETE", &format!("/api/task-sequences/{id}"))).await;
    assert_eq!(res.status(), 204);
    assert!(
        !dir.path().join("Control").join(&id).exists(),
        "task sequence folder left behind"
    );
}

#[tokio::test]
async fn settings_round_trip() {
    let dir = temp_share();
    std::fs::create_dir_all(dir.path().join("Control")).unwrap();
    std::fs::write(
        dir.path().join("Control").join("CustomSettings.ini"),
        "DefaultOS=Windows 11\r\n",
    )
    .unwrap();
    let mut app = app(dir.path());

    let res = request(&mut app, empty_request("GET", "/api/settings/customsettings")).await;
    assert_eq!(res.status(), 200);
    let doc: serde_json::Value = json_body(res).await;
    assert!(doc["content"].as_str().unwrap().contains("DefaultOS=Windows 11"));

    let new = serde_json::json!({ "content": "DefaultOS=Windows 11\r\nTimeZone=UTC\r\n" });
    let res = request(&mut app, json_request("PUT", "/api/settings/CustomSettings.ini", &new)).await;
    assert_eq!(res.status(), 204);

    let res = request(&mut app, empty_request("GET", "/api/settings/customsettings")).await;
    let doc: serde_json::Value = json_body(res).await;
    assert!(doc["content"].as_str().unwrap().contains("TimeZone=UTC"));

    let bootstrap = serde_json::json!({ "content": "[Settings]\r\nPriority=Default\r\n" });
    let res = request(&mut app, json_request("PUT", "/api/settings/bootstrap", &bootstrap)).await;
    assert_eq!(res.status(), 204);
    let res = request(&mut app, empty_request("GET", "/api/settings/Bootstrap.ini")).await;
    assert_eq!(res.status(), 200);
    let doc: serde_json::Value = json_body(res).await;
    assert_eq!(doc, bootstrap);

    let res = request(&mut app, empty_request("GET", "/api/settings/Unknown.ini")).await;
    assert_eq!(res.status(), 404);

    // A save that started from an older text is refused; line ends do not count.
    for (base, status) in [
        ("DefaultOS=Windows 11\r\n", 409),
        ("DefaultOS=Windows 11\nTimeZone=UTC\n", 204),
    ] {
        let new = serde_json::json!({ "content": "DefaultOS=Windows 10\r\n", "base": base });
        let res = request(&mut app, json_request("PUT", "/api/settings/customsettings", &new)).await;
        assert_eq!(res.status(), status);
    }
}

#[tokio::test]
async fn path_traversal_rejected() {
    let dir = temp_share();
    std::fs::create_dir_all(dir.path().join("Control")).unwrap();
    let mut app = app(dir.path());

    let bad = serde_json::json!({ "name": "Evil", "folder": "../../../Windows" });
    let res = request(&mut app, json_request("POST", "/api/drivers", &bad)).await;
    assert_eq!(res.status(), 400);
}

#[tokio::test]
async fn monitoring_accepts_progress_events() {
    let dir = temp_share();
    let mut app = app(dir.path());
    let res = request(
        &mut app,
        empty_request(
            "GET",
            "/MDTMonitorEvent/PostEvent?uniqueID=abc&computerName=PC1&messageID=41001&severity=1&stepName=Apply&currentStep=3&totalSteps=12&message=Running",
        ),
    )
    .await;
    assert_eq!(res.status(), 200);
    let res = request(&mut app, empty_request("GET", "/MDTMonitorEvent/PostEvent")).await;
    assert_eq!(res.status(), 400, "anonymous events are rejected");

    let res = request(&mut app, empty_request("GET", "/api/monitoring")).await;
    let list: serde_json::Value = json_body(res).await;
    assert_eq!(list[0]["computerName"], "PC1");
    assert_eq!(list[0]["percent"], 25);
    assert_eq!(list[0]["status"], "Running");

    let res = request(&mut app, empty_request("DELETE", "/api/monitoring/abc")).await;
    assert_eq!(res.status(), 204);
}

#[tokio::test]
async fn machine_records_crud_and_validation() {
    let dir = temp_share();
    std::fs::create_dir_all(dir.path().join("Control")).unwrap();
    let mut app = app(dir.path());

    let res = request(
        &mut app,
        json_request("POST", "/api/applications", &serde_json::json!({"name": "7-Zip"})),
    )
    .await;
    let app_guid = json_body::<serde_json::Value>(res).await["guid"]
        .as_str()
        .unwrap()
        .to_string();

    // Create, MAC normalised and serial trimmed
    let input = serde_json::json!({
        "description": "Front desk",
        "serialNumber": "  PF1ABC  ",
        "macAddresses": ["aa-bb-cc-dd-ee-ff"],
        "variables": [{"name": "OSDComputerName", "value": "PC01"}, {"name": "", "value": ""}],
        "applications": [app_guid.trim_matches(['{','}'])]
    });
    let res = request(&mut app, json_request("POST", "/api/machines", &input)).await;
    assert_eq!(res.status(), 200);
    let created: serde_json::Value = json_body(res).await;
    let guid = created["guid"].as_str().unwrap().to_string();
    assert_eq!(created["serialNumber"], "PF1ABC");
    assert_eq!(created["macAddresses"][0], "AA:BB:CC:DD:EE:FF");
    assert_eq!(created["variables"].as_array().unwrap().len(), 1);
    let xml = std::fs::read_to_string(dir.path().join("Control").join("Machines.xml")).unwrap();
    assert!(
        xml.contains("<variable name=\"OSDComputerName\">PC01</variable>"),
        "{xml}"
    );

    assert_eq!(created["applications"][0], app_guid);
    let machines = dir.path().join("Control/Machines.xml");
    std::fs::write(
        &machines,
        xml.replace("<machine ", "<machine extra=\"keep\" ")
            .replace("</machine>", "<custom>data</custom></machine>"),
    )
    .unwrap();
    let delete = empty_request("DELETE", &format!("/api/applications/{app_guid}"));
    assert_eq!(request(&mut app, delete).await.status(), 409);

    // Get and list
    let res = request(&mut app, empty_request("GET", &format!("/api/machines/{guid}"))).await;
    assert_eq!(res.status(), 200);
    let res = request(&mut app, empty_request("GET", "/api/machines")).await;
    assert_eq!(json_body::<serde_json::Value>(res).await.as_array().unwrap().len(), 1);

    // Validation
    for bad in [
        serde_json::json!({"description": "no identifier"}),
        serde_json::json!({"assetTag":"unused"}),
        serde_json::json!({"macAddresses":["000000000000"]}),
        serde_json::json!({"macAddresses":["FF:FF:FF:FF:FF:FF"]}),
        serde_json::json!({"macAddresses": ["not-a-mac"]}),
        serde_json::json!({"uuid": "X", "applications": ["{00000000-0000-0000-0000-000000000000}"]}),
        serde_json::json!({"uuid": "X", "variables": [{"name": "bad name", "value": "1"}]}),
    ] {
        let res = request(&mut app, json_request("POST", "/api/machines", &bad)).await;
        assert_eq!(res.status(), 400, "{bad}");
    }

    // Duplicate identifiers across records
    let dup = serde_json::json!({"uuid": "U1", "macAddresses": ["AABBCCDDEEFF"]});
    let res = request(&mut app, json_request("POST", "/api/machines", &dup)).await;
    assert_eq!(res.status(), 409);
    let dup = serde_json::json!({"serialNumber": "pf1abc"});
    let res = request(&mut app, json_request("POST", "/api/machines", &dup)).await;
    assert_eq!(res.status(), 409);

    // Update keeps its own identifiers without conflicting with itself
    let update = serde_json::json!({"serialNumber": "PF1ABC", "uuid": "U2", "macAddresses": ["aa:bb:cc:dd:ee:ff"]});
    let res = request(&mut app, json_request("PUT", &format!("/api/machines/{guid}"), &update)).await;
    assert_eq!(res.status(), 200);
    let updated: serde_json::Value = json_body(res).await;
    assert_eq!(updated["uuid"], "U2");
    let saved = std::fs::read_to_string(machines).unwrap();
    assert!(saved.contains("extra=\"keep\"") && saved.contains("<custom>data</custom>"));
    assert_eq!(updated["guid"], guid);
    let res = request(
        &mut app,
        json_request("PUT", "/api/machines/{00000000-0000-0000-0000-000000000001}", &update),
    )
    .await;
    assert_eq!(res.status(), 404);

    // Delete
    let res = request(&mut app, empty_request("DELETE", &format!("/api/machines/{guid}"))).await;
    assert_eq!(res.status(), 204);
    let res = request(&mut app, empty_request("GET", &format!("/api/machines/{guid}"))).await;
    assert_eq!(res.status(), 404);
}

fn winget_fixture(root: &Path) {
    let dir = root.join("Control").join("Winget");
    std::fs::create_dir_all(&dir).unwrap();
    let db = rusqlite::Connection::open(dir.join("index.db")).unwrap();
    db.execute_batch(
        "CREATE TABLE packages(rowid INTEGER PRIMARY KEY, id TEXT NOT NULL, name TEXT NOT NULL, moniker TEXT, latest_version TEXT NOT NULL);
         CREATE TABLE norm_publishers2(norm_publisher TEXT NOT NULL, package INT64 NOT NULL);
         INSERT INTO packages VALUES (1,'Mozilla.Firefox','Mozilla Firefox (en-US)','firefox','162.0');
         INSERT INTO packages VALUES (2,'7zip.7zip','7-Zip','7zip','26.06');
         INSERT INTO packages VALUES (3,'Allen&Heath.X','Bad id',NULL,'1.0');
         INSERT INTO norm_publishers2 VALUES ('mozilla',1),('igorpavlov',2);",
    )
    .unwrap();
}

#[tokio::test]
async fn winget_catalog_search_and_add() {
    let dir = temp_share();
    std::fs::create_dir_all(dir.path().join("Control")).unwrap();
    let mut app = app(dir.path());

    // Not downloaded yet.
    let res = request(&mut app, empty_request("GET", "/api/winget/search?q=fire")).await;
    assert_eq!(res.status(), 409);

    winget_fixture(dir.path());
    for (q, id) in [
        ("FIRE", "Mozilla.Firefox"),
        ("igorpav", "7zip.7zip"),
        ("7zip", "7zip.7zip"),
    ] {
        let res = request(&mut app, empty_request("GET", &format!("/api/winget/search?q={q}"))).await;
        assert_eq!(res.status(), 200);
        let hits: serde_json::Value = json_body(res).await;
        assert_eq!(hits[0]["id"], id, "query {q}");
    }
    let res = request(&mut app, empty_request("GET", "/api/winget/search?q=%25")).await;
    let hits: serde_json::Value = json_body(res).await;
    assert_eq!(hits.as_array().unwrap().len(), 0, "LIKE wildcards are literal");

    // Injection attempts are rejected before anything is written.
    let res = request(
        &mut app,
        json_request(
            "POST",
            "/api/winget/add",
            &serde_json::json!({"ids": ["Mozilla.Firefox", "x & calc"]}),
        ),
    )
    .await;
    assert_eq!(res.status(), 400);
    let res = request(
        &mut app,
        json_request(
            "POST",
            "/api/winget/add",
            &serde_json::json!({"ids": ["Allen&Heath.X"]}),
        ),
    )
    .await;
    assert_eq!(res.status(), 400);
    let res = request(
        &mut app,
        json_request("POST", "/api/winget/add", &serde_json::json!({"ids": ["No.Such"]})),
    )
    .await;
    assert_eq!(res.status(), 404);

    let res = request(
        &mut app,
        json_request(
            "POST",
            "/api/winget/add",
            &serde_json::json!({"ids": ["mozilla.firefox", "7zip.7zip"]}),
        ),
    )
    .await;
    assert_eq!(res.status(), 200);
    let result: serde_json::Value = json_body(res).await;
    assert_eq!(result["added"].as_array().unwrap().len(), 2);
    let firefox = &result["added"][0];
    assert_eq!(firefox["name"], "Mozilla Firefox (en-US)");
    assert_eq!(firefox["comments"], "winget:Mozilla.Firefox");
    assert_eq!(
        firefox["commandLine"],
        "winget install --id Mozilla.Firefox --exact --source winget --silent --scope machine --accept-package-agreements --accept-source-agreements --disable-interactivity"
    );

    // Already added packages are skipped.
    let res = request(
        &mut app,
        json_request(
            "POST",
            "/api/winget/add",
            &serde_json::json!({"ids": ["Mozilla.Firefox"]}),
        ),
    )
    .await;
    let result: serde_json::Value = json_body(res).await;
    assert_eq!(result["skipped"][0], "Mozilla.Firefox");
    assert_eq!(result["added"].as_array().unwrap().len(), 0);

    let res = request(&mut app, empty_request("GET", "/api/applications")).await;
    let apps: serde_json::Value = json_body(res).await;
    assert_eq!(apps.as_array().unwrap().len(), 2);
}

#[test]
fn winget_install_extracts_index_from_msix() {
    use std::io::Write;
    let dir = temp_share();
    let scratch = temp_share();
    winget_fixture(scratch.path());
    let db = std::fs::read(scratch.path().join("Control/Winget/index.db")).unwrap();
    let mut msix = std::io::Cursor::new(Vec::new());
    let mut zip = zip::ZipWriter::new(&mut msix);
    zip.start_file("Public/index.db", zip::write::SimpleFileOptions::default())
        .unwrap();
    zip.write_all(&db).unwrap();
    zip.finish().unwrap();
    let info = rdt_ui::winget::install(dir.path(), msix.get_ref(), "test://source2.msix").unwrap();
    assert_eq!(info.packages, 3);
    std::fs::write(dir.path().join("Control/Winget/source.json"), b"stale").unwrap();
    assert!(rdt_ui::winget::install(dir.path(), b"broken", "test://bad").is_err());
    assert_eq!(rdt_ui::winget::info(dir.path()).unwrap().packages, 3);
    assert_eq!(
        rdt_ui::winget::info(dir.path()).unwrap().source_url,
        "test://source2.msix"
    );
}

#[tokio::test]
async fn os_import_lists_isos_and_only_takes_listed_ones() {
    // RDT_ISO_DIR on a developer machine points the server away from this test's folder.
    if std::env::var_os("RDT_ISO_DIR").is_some() {
        return;
    }
    let dir = temp_share();
    std::fs::create_dir_all(dir.path().join("ISO")).unwrap();
    std::fs::write(dir.path().join("ISO").join("Win11.iso"), b"not an iso").unwrap();
    std::fs::write(dir.path().join("secret.iso"), b"outside the ISO folder").unwrap();
    let mut app = app(dir.path());

    let res = request(&mut app, empty_request("GET", "/api/os-import")).await;
    let sources: serde_json::Value = json_body(res).await;
    assert_eq!(sources["isos"][0]["name"], "Win11.iso");
    assert_eq!(sources["isos"].as_array().unwrap().len(), 1);

    let post = |iso: &str, folder: &str| {
        json_request(
            "POST",
            "/api/os-import",
            &serde_json::json!({"iso": iso, "folder": folder}),
        )
    };
    let res = request(&mut app, post("..\\secret.iso", "W11")).await;
    assert_eq!(res.status(), 404, "a path outside the ISO folder is not found");
    let res = request(&mut app, post("Win11.iso", "..\\Control")).await;
    assert_eq!(res.status(), 400, "the folder is one path component");
    // Not a real ISO (or no 7-Zip on this machine): refused, and no half-made folder stays behind.
    let res = request(&mut app, post("Win11.iso", "W11")).await;
    assert_eq!(res.status(), 400);
    assert!(!dir.path().join("Operating Systems").join("W11").exists());

    // A folder that already holds something is never removed by a refused import.
    let taken = dir.path().join("Operating Systems").join("Taken");
    std::fs::create_dir_all(&taken).unwrap();
    std::fs::write(taken.join("install.wim"), b"still being copied").unwrap();
    let res = request(&mut app, post("Win11.iso", "Taken")).await;
    assert_eq!(res.status(), 400);
    assert!(taken.join("install.wim").exists());

    // A job ID is accepted once: a late cancel cannot reach a newer import.
    let job = serde_json::json!({"iso": "Win11.iso", "folder": "W11", "jobId": uuid::Uuid::new_v4().to_string()});
    let res = request(&mut app, json_request("POST", "/api/os-import", &job)).await;
    assert_eq!(res.status(), 400);
    let res = request(&mut app, json_request("POST", "/api/os-import", &job)).await;
    assert_eq!(res.status(), 409);
    let cancel = format!("/api/os-import/{}", job["jobId"].as_str().unwrap());
    let res = request(&mut app, empty_request("DELETE", &cancel)).await;
    assert_eq!(res.status(), 404);
}

#[tokio::test]
async fn customer_profile_is_an_application_with_dependencies() {
    let dir = temp_share();
    std::fs::create_dir_all(dir.path().join("Control")).unwrap();
    let mut app = app(dir.path());
    let input = serde_json::json!({"name": "7-Zip", "commandLine": "7z.exe /S"});
    let res = request(&mut app, json_request("POST", "/api/applications", &input)).await;
    let created: serde_json::Value = json_body(res).await;
    let member = created["guid"].as_str().unwrap().to_string();

    let profile = serde_json::json!({"name": "Contoso office", "dependencies": [member, member]});
    let res = request(&mut app, json_request("POST", "/api/applications", &profile)).await;
    assert_eq!(res.status(), 200);
    let created: serde_json::Value = json_body(res).await;
    assert_eq!(
        created["dependencies"],
        serde_json::json!([member]),
        "duplicates are dropped"
    );
    assert_eq!(created["folderExists"], false, "a profile has no payload folder");
    let guid = created["guid"].as_str().unwrap().to_string();

    let res = request(&mut app, empty_request("GET", "/api/applications")).await;
    let listed: serde_json::Value = json_body(res).await;
    assert_eq!(
        listed[1]["dependencies"],
        serde_json::json!([member]),
        "read back from Applications.xml"
    );

    for bad in [serde_json::json!(["{unknown}"]), serde_json::json!([guid])] {
        let input = serde_json::json!({"name": "Contoso office", "dependencies": bad});
        let res = request(
            &mut app,
            json_request("PUT", &format!("/api/applications/{guid}"), &input),
        )
        .await;
        assert_eq!(res.status(), 400, "unknown and self dependencies are refused");
    }

    // An update that does not mention the dependencies keeps them.
    let renamed = serde_json::json!({"name": "Contoso office 2"});
    let res = request(
        &mut app,
        json_request("PUT", &format!("/api/applications/{guid}"), &renamed),
    )
    .await;
    let updated: serde_json::Value = json_body(res).await;
    assert_eq!(updated["dependencies"], serde_json::json!([member]));
    assert_eq!(updated["contentPaths"], serde_json::json!([]));

    // A deleted application leaves no dangling member behind.
    let res = request(
        &mut app,
        empty_request("DELETE", &format!("/api/applications/{member}")),
    )
    .await;
    assert!(res.status().is_success());
    let res = request(&mut app, empty_request("GET", "/api/applications")).await;
    let listed: serde_json::Value = json_body(res).await;
    assert_eq!(listed[0]["dependencies"], serde_json::json!([]));
}

#[tokio::test]
async fn mcp_lists_tools_and_calls_api() {
    use rdt_ui::mcp::handle;
    use serde_json::json;
    let dir = temp_share();
    std::fs::create_dir_all(dir.path().join("Control")).unwrap();
    std::fs::write(dir.path().join("Control").join("CustomSettings.ini"), "").unwrap();
    let app = app(dir.path());

    let init = handle(
        &app,
        json!({"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2025-06-18"}}),
    )
    .await
    .unwrap();
    assert_eq!(init["result"]["serverInfo"]["name"], "rdt");
    assert!(
        handle(&app, json!({"jsonrpc":"2.0","method":"notifications/initialized"}))
            .await
            .is_none()
    );

    let list = handle(&app, json!({"jsonrpc":"2.0","id":2,"method":"tools/list"}))
        .await
        .unwrap();
    let names: Vec<&str> = list["result"]["tools"]
        .as_array()
        .unwrap()
        .iter()
        .map(|t| t["name"].as_str().unwrap())
        .collect();
    assert!(names.contains(&"create_task_sequence") && names.contains(&"rdt_build"));

    let call = |name: &str, args: serde_json::Value| json!({"jsonrpc":"2.0","id":3,"method":"tools/call","params":{"name":name,"arguments":args}});
    let state = handle(&app, call("rdt_state", json!({}))).await.unwrap();
    assert_eq!(state["result"]["isError"], false);
    assert!(state["result"]["content"][0]["text"]
        .as_str()
        .unwrap()
        .contains("taskSequences"));

    let missing = handle(&app, call("get_task_sequence", json!({"id":"NOPE"})))
        .await
        .unwrap();
    assert_eq!(missing["result"]["isError"], true);
    let bad = handle(&app, call("rdt_api", json!({"method":"GET","path":"/etc"})))
        .await
        .unwrap();
    assert_eq!(bad["result"]["isError"], true);
    let refused = handle(&app, call("rdt_build", json!({"args":["serve","x"]})))
        .await
        .unwrap();
    assert_eq!(refused["result"]["isError"], true);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn parallel_writes_keep_every_entry() {
    use tower::ServiceExt;
    let dir = temp_share();
    std::fs::create_dir_all(dir.path().join("Control")).unwrap();
    let app = app(dir.path());
    let tasks: Vec<_> = (0..20)
        .map(|i| {
            let input = serde_json::json!({ "name": format!("App {i}"), "shortName": format!("App{i}"), "commandLine": "setup.exe", "platforms": ["x64"] });
            tokio::spawn(app.clone().oneshot(json_request("POST", "/api/applications", &input)))
        })
        .collect();
    for task in tasks {
        assert_eq!(task.await.unwrap().unwrap().status(), 200);
    }
    let apps: serde_json::Value =
        json_body(app.oneshot(empty_request("GET", "/api/applications")).await.unwrap()).await;
    assert_eq!(apps.as_array().unwrap().len(), 20, "a concurrent save erased an entry");
}

#[test]
fn write_atomic_replaces_an_existing_file() {
    let dir = temp_share();
    let path = dir.path().join("x.xml");
    rdt_ui::share::write_atomic(&path, b"old").unwrap();
    rdt_ui::share::write_atomic(&path, b"new").unwrap();
    assert_eq!(std::fs::read(&path).unwrap(), b"new");
    assert_eq!(
        std::fs::read_dir(dir.path()).unwrap().count(),
        1,
        "temp file left behind"
    );
}

#[tokio::test]
async fn serve_refuses_the_network_without_a_token() {
    let dir = temp_share();
    std::env::remove_var("RDT_TOKEN");
    let error = rdt_ui::serve(dir.path(), "0.0.0.0:0").await.unwrap_err();
    assert!(error.contains("RDT_TOKEN"), "{error}");
}

#[tokio::test]
async fn every_script_index_html_loads_is_served() {
    use tower::ServiceExt;
    let dir = temp_share();
    let app = app(dir.path());
    let page = app.clone().oneshot(empty_request("GET", "/")).await.unwrap();
    let html = String::from_utf8(to_bytes(page.into_body(), usize::MAX).await.unwrap().to_vec()).unwrap();
    let scripts: Vec<&str> = html
        .split("<script src=\"")
        .skip(1)
        .map(|s| s.split('"').next().unwrap())
        .collect();
    assert!(scripts.len() > 1, "{scripts:?}");
    // Relative, so the page also works below /s/<id>/.
    for (src, kind) in [("logo.png", "image/png"), ("favicon.ico", "image/x-icon")] {
        assert!(html.contains(&format!("\"{src}\"")), "the page uses {src}");
        let res = app
            .clone()
            .oneshot(empty_request("GET", &format!("/{src}")))
            .await
            .unwrap();
        assert_eq!(
            (res.status().as_u16(), res.headers()["content-type"].to_str().unwrap()),
            (200, kind),
            "{src}"
        );
    }
    for src in scripts {
        assert_eq!(
            app.clone()
                .oneshot(empty_request("GET", &format!("/{src}")))
                .await
                .unwrap()
                .status(),
            200,
            "{src}"
        );
    }
    assert_eq!(
        app.oneshot(empty_request("GET", "/js/nope.js")).await.unwrap().status(),
        404
    );
}

#[tokio::test]
async fn request_extensions_cannot_replace_the_configured_share_or_token() {
    let dir = temp_share();
    let share = rdt_ui::share::Share::new(dir.path()).unwrap();
    let mut app = router(AppState::new(share, Some("expected".into()), true));
    let other = temp_share();
    let mut req = empty_request("GET", "/api/state");
    req.extensions_mut().insert(AppState::new(
        rdt_ui::share::Share::new(other.path()).unwrap(),
        None,
        false,
    ));
    assert_eq!(request(&mut app, req).await.status(), 401);
    let mut req = empty_request("GET", "/api/state");
    req.headers_mut()
        .insert("authorization", "Bearer expected".parse().unwrap());
    let response = request(&mut app, req).await;
    assert_eq!(response.status(), 200);
    let body: serde_json::Value = json_body(response).await;
    assert_eq!(body["readOnly"], true);
}

#[tokio::test]
async fn broken_catalog_stays_intact() {
    let dir = temp_share();
    let mut app = app(dir.path());
    let control = dir.path().join("Control");
    std::fs::create_dir_all(&control).unwrap();
    let path = control.join("Applications.xml");
    for broken in [
        "<applications/><applications/>",
        "<applications>&unknown;</applications>",
        "<machines/>",
    ] {
        std::fs::write(&path, broken).unwrap();
        for req in [
            empty_request("GET", "/api/state"),
            json_request("POST", "/api/applications", &serde_json::json!({"name":"Example"})),
        ] {
            assert_eq!(request(&mut app, req).await.status(), 400, "{broken}");
            assert_eq!(std::fs::read_to_string(&path).unwrap(), broken);
        }
    }
}

#[tokio::test]
async fn application_names_platforms_and_dependency_cycles() {
    use serde_json::json;
    let dir = temp_share();
    let mut app = app(dir.path());
    let path = "/api/applications";
    let mut entries = Vec::new();
    for name in ["AUX".to_string(), "x".repeat(120), "x".repeat(120)] {
        let res = request(&mut app, json_request("POST", path, &json!({"name":name}))).await;
        assert_eq!(res.status(), 200);
        let entry: serde_json::Value = json_body(res).await;
        let short = entry["shortName"].as_str().unwrap();
        assert_ne!(short, "AUX");
        assert!(short.len() <= 80);
        entries.push(entry);
    }
    assert_ne!(entries[1]["shortName"], entries[2]["shortName"]);
    assert_eq!(
        request(
            &mut app,
            json_request("POST", path, &json!({"name":"None","platforms":[]}))
        )
        .await
        .status(),
        400
    );
    for (from, to, expected) in [(0, 1, 200), (1, 2, 200), (2, 0, 400)] {
        let url = format!("{path}/{}", entries[from]["guid"].as_str().unwrap());
        let edit = json!({"name":"Edited","dependencies":[entries[to]["guid"]]});
        assert_eq!(
            request(&mut app, json_request("PUT", &url, &edit)).await.status(),
            expected
        );
    }

    // Commandless profile has no payload folder until a command is added (#8).
    let res = request(
        &mut app,
        json_request(
            "POST",
            path,
            &json!({"name":"Bundle","dependencies":[entries[0]["guid"]]}),
        ),
    )
    .await;
    assert_eq!(res.status(), 200);
    let bundle: serde_json::Value = json_body(res).await;
    let bundle_dir = dir
        .path()
        .join("Applications")
        .join(bundle["shortName"].as_str().unwrap());
    assert!(!bundle_dir.exists());
    let bundle_url = format!("{path}/{}", bundle["guid"].as_str().unwrap());
    let res = request(
        &mut app,
        json_request(
            "PUT",
            &bundle_url,
            &json!({"name":"Bundle","commandLine":"install.exe"}),
        ),
    )
    .await;
    assert_eq!(res.status(), 200);
    assert!(bundle_dir.is_dir());

    // Absent TS.xml and DTD-bearing TS.xml do not break reference checks or parseability (#6, #7).
    let ts_index = dir.path().join("Control").join("TaskSequences.xml");
    std::fs::write(
        &ts_index,
        "<taskSequences><ts guid=\"{1}\"><ID>MISSING</ID><Name>Missing</Name></ts><ts guid=\"{2}\"><ID>DTD</ID><Name>DTD</Name></ts></taskSequences>",
    )
    .unwrap();
    let dtd_xml = "<!DOCTYPE sequence><sequence version=\"3.00\" name=\"DTD\"/>";
    let res = request(
        &mut app,
        json_request("PUT", "/api/task-sequences/DTD/xml", &json!({"xml": dtd_xml})),
    )
    .await;
    assert_eq!(res.status(), 200);
    let dtd_detail: serde_json::Value = json_body(res).await;
    assert_eq!(dtd_detail["parseable"], true);
    assert_eq!(
        request(&mut app, empty_request("DELETE", &bundle_url)).await.status(),
        204
    );
}
