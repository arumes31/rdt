//! The MCP server on a share, and in front of a running server.

use rdt_ui::mcp::Session;
use rdt_ui::monitor::PostEvent;
use rdt_ui::{router, share::Share, AppState};
use serde_json::{json, Value};

struct Client(Session);

impl Client {
    async fn ask(&self, method: &str, params: Value) -> Value {
        let msg = json!({ "jsonrpc": "2.0", "id": 1, "method": method, "params": params });
        self.0.handle(msg).await.unwrap()["result"].clone()
    }

    async fn call(&self, name: &str, args: Value) -> (bool, String) {
        let result = self.ask("tools/call", json!({ "name": name, "arguments": args })).await;
        let text = result["content"][0]["text"].as_str().unwrap().to_string();
        (result["isError"] == false, text)
    }

    async fn ok(&self, name: &str, args: Value) -> Value {
        let (fine, text) = self.call(name, args).await;
        assert!(fine, "{name}: {text}");
        serde_json::from_str(&text).unwrap_or(Value::String(text))
    }

    async fn refused(&self, name: &str, args: Value) -> String {
        let (fine, text) = self.call(name, args).await;
        assert!(!fine, "{name}: {text}");
        text
    }

    async fn names(&self) -> Vec<String> {
        let list = self.ask("tools/list", json!({})).await;
        let names = list["tools"].as_array().unwrap().iter();
        names.map(|t| t["name"].as_str().unwrap().to_string()).collect()
    }
}

const RULES: &str =
    "[Settings]\r\nPriority=Default\r\n\r\n[Default]\r\nAdminPassword=Example-1\r\nTimeZoneName=UTC\r\n";

fn share() -> tempfile::TempDir {
    let dir = tempfile::tempdir().unwrap();
    std::fs::create_dir_all(dir.path().join("Control")).unwrap();
    std::fs::write(dir.path().join("Control/CustomSettings.ini"), RULES).unwrap();
    dir
}

fn rules(dir: &tempfile::TempDir) -> String {
    std::fs::read_to_string(dir.path().join("Control/CustomSettings.ini")).unwrap()
}

fn on_share(dir: &tempfile::TempDir) -> Client {
    let state = AppState::new(Share::new(dir.path()).unwrap(), None, false);
    Client(Session::on_share(router(state)))
}

#[tokio::test]
async fn rules_change_without_showing_a_password() {
    let dir = share();
    let client = on_share(&dir);
    let read = client.ok("get_rules", json!({ "file": "customsettings" })).await;
    let text = read["content"].as_str().unwrap().to_string();
    assert!(
        text.contains("AdminPassword=[hidden-1]") && !text.contains("Example-1"),
        "{text}"
    );
    let raw = client
        .ok(
            "rdt_api",
            json!({ "method": "GET", "path": "/api/settings/customsettings" }),
        )
        .await;
    assert!(!raw.to_string().contains("Example-1"));

    let one = json!({ "file": "customsettings", "section": "Default", "name": "TimeZoneName", "value": "UTC+1" });
    client.ok("set_rule", one).await;
    assert_eq!(rules(&dir), RULES.replace("=UTC", "=UTC+1"));

    // The whole file: refused without the confirmation, and when it changed since.
    let new = text.replace("Priority=Default", "Priority=Model,Default");
    let mut save = json!({ "file": "customsettings", "content": new, "base": text });
    let asked = client.refused("save_rules", save.clone()).await;
    assert!(
        asked.contains("Nothing was changed") && asked.contains("\"customsettings\""),
        "{asked}"
    );
    save["confirm"] = json!("customsettings");
    assert!(client
        .refused("save_rules", save.clone())
        .await
        .contains("somebody else"));
    let text = client.ok("get_rules", json!({ "file": "customsettings" })).await["content"].clone();
    save["base"] = text.clone();
    save["content"] = json!(text
        .as_str()
        .unwrap()
        .replace("Priority=Default", "Priority=Model,Default"));
    client.ok("save_rules", save).await;
    assert!(rules(&dir).contains("Priority=Model,Default\r\n") && rules(&dir).contains("AdminPassword=Example-1\r\n"));

    let result = client
        .ok("simulate_rules", json!({ "facts": { "Make": "LENOVO" } }))
        .await;
    assert!(
        result.to_string().contains("UTC+1") && !result.to_string().contains("Example-1"),
        "{result}"
    );
    let gone =
        json!({ "file": "customsettings", "section": "Default", "name": "TimeZoneName", "confirm": "TimeZoneName" });
    client.ok("remove_rule", gone).await;
    assert!(!rules(&dir).contains("TimeZoneName"));
}

#[tokio::test]
async fn applications_and_machines_keep_what_is_not_changed() {
    let dir = share();
    let client = on_share(&dir);
    let new =
        json!({ "name": "Editor", "commandLine": "setup.exe LICENSETOKEN=Example-2 /qn", "publisher": "Example" });
    let app = client.ok("create_application", new).await;
    let guid = app["guid"].as_str().unwrap().to_string();
    assert_eq!(app["commandLine"], "setup.exe LICENSETOKEN=[hidden-1] /qn");
    let changes = json!({ "guid": guid, "changes": { "version": "2" } });
    let app = client.ok("update_application", changes).await;
    assert_eq!((&app["version"], &app["publisher"]), (&json!("2"), &json!("Example")));
    let catalog = std::fs::read_to_string(dir.path().join("Control/Applications.xml")).unwrap();
    assert!(catalog.contains("LICENSETOKEN=Example-2 /qn"), "{catalog}");
    assert!(client
        .refused(
            "update_application",
            json!({ "guid": guid, "changes": { "guid": "x" } })
        )
        .await
        .contains("cannot be changed"));

    let pc = json!({ "serialNumber": "S1", "applications": [guid], "variables": { "OSDComputerName": "PC-1", "AdminPassword": "Example-3" } });
    let pc = client.ok("create_machine", pc).await;
    assert!(!pc.to_string().contains("Example-3"), "{pc}");
    let id = pc["guid"].as_str().unwrap().to_string();
    let changes = json!({ "guid": id, "changes": { "assetTag": "A1", "variables": { "JoinDomain": "example.com" } } });
    client.ok("update_machine", changes).await;
    let saved = std::fs::read_to_string(dir.path().join("Control/Machines.xml")).unwrap();
    assert!(["Example-3", "A1", "example.com", "PC-1"]
        .iter()
        .all(|t| saved.contains(t)));
    let app = client.ok("get_application", json!({ "guid": guid })).await;
    assert_eq!(app["usedByMachines"], json!(["PC-1"]));

    // Destroying needs the name, and says so. A wrong ID never gets that far.
    let asked = client.refused("delete_machine", json!({ "guid": id })).await;
    assert!(
        asked.contains("PC-1") && client.ok("list_machines", json!({})).await[0]["guid"] == json!(id),
        "{asked}"
    );
    client
        .refused("delete_machine", json!({ "guid": id, "confirm": "yes" }))
        .await;
    client
        .refused("delete_machine", json!({ "guid": "none", "confirm": "PC-1" }))
        .await;
    let path = format!("/api/machines/{id}");
    client
        .refused("rdt_api", json!({ "method": "DELETE", "path": path }))
        .await;
    // A PUT or POST changes as much as a DELETE. Only reading needs no question.
    for method in ["PUT", "POST", "post"] {
        let body = json!({ "on": false });
        let asked = client
            .refused(
                "rdt_api",
                json!({ "method": method, "path": "/api/passwords", "body": body }),
            )
            .await;
        assert!(asked.contains("/api/passwords"), "{asked}");
    }
    client.ok("rdt_api", json!({ "method": "GET", "path": path })).await;
    client
        .ok("delete_machine", json!({ "guid": id, "confirm": "PC-1" }))
        .await;
    assert_eq!(client.ok("list_machines", json!({})).await, json!([]));

    client.refused("remove_application", json!({ "guid": guid })).await;
    let result = client
        .ask(
            "tools/call",
            json!({ "name": "remove_application", "arguments": { "guid": guid, "confirm": "Editor" } }),
        )
        .await;
    let undo = result["content"][1]["text"]
        .as_str()
        .unwrap()
        .strip_prefix("Undo ID: ")
        .unwrap()
        .to_string();
    client.ok("undo_change", json!({ "id": undo })).await;
    assert_eq!(client.ok("list_applications", json!({})).await[0]["name"], "Editor");
    assert!(client
        .refused("create_application", json!({}))
        .await
        .contains("needs the argument name"));
}

#[tokio::test]
async fn a_share_offers_no_tools_that_need_the_server() {
    let dir = share();
    let client = on_share(&dir);
    let names = client.names().await;
    assert!(
        names.iter().any(|n| n == "rdt_build") && !names.iter().any(|n| n == "list_deployments" || n == "list_sites")
    );
    assert!(client
        .refused("list_deployments", json!({}))
        .await
        .contains("rdt mcp http://127.0.0.1:8080"));
    let read_only = AppState::new(Share::new(dir.path()).unwrap(), None, true);
    let client = Client(Session::on_share(router(read_only)));
    let rule = json!({ "file": "customsettings", "section": "Default", "name": "X", "value": "1" });
    assert!(client.refused("set_rule", rule).await.contains("read-only"));
    let list = client.ask("tools/list", json!({})).await;
    let read = |name: &str| {
        let tools = list["tools"].as_array().unwrap();
        tools.iter().find(|t| t["name"] == name).unwrap()["annotations"].clone()
    };
    assert_eq!(read("get_rules")["readOnlyHint"], true);
    assert_eq!(read("delete_machine")["destructiveHint"], true);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_running_server_knows_deployments_and_history() {
    let dir = share();
    let state = AppState::new(Share::new(dir.path()).unwrap(), Some("admin-token".into()), false)
        .with_tech_token(Some("tech-token".into()));
    for (id, name, message) in [("1", "PC-1", "41001"), ("2", "PC-2", "41014")] {
        state.monitor.post(&PostEvent {
            unique_id: id.into(),
            computer_name: name.into(),
            message_id: message.into(),
            step_name: "Apply".into(),
            ..Default::default()
        });
    }
    let run = dir.path().join("Logs/Deployments").join("a".repeat(32));
    std::fs::create_dir_all(&run).unwrap();
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_secs();
    let summary =
        json!({ "received": now, "keyHash": "x", "summary": { "ComputerName": "PC-3", "Result": "Success" } });
    std::fs::write(run.join("summary.json"), summary.to_string()).unwrap();
    std::fs::write(
        run.join("deployment.log"),
        "<![LOG[one]LOG]!>\ntwo: AdminPassword=Example-4\nthree\n",
    )
    .unwrap();

    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = format!("http://{}", listener.local_addr().unwrap());
    let app = router(state);
    tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });

    let client = Client(Session::on_server(&address, Some("admin-token".into())).unwrap());
    assert!(!client.names().await.iter().any(|n| n == "rdt_build"));
    let list = client.ok("list_deployments", json!({ "status": "failed" })).await;
    assert_eq!(
        (&list["found"], &list["deployments"][0]["computerName"]),
        (&json!(1), &json!("PC-2"))
    );
    assert!(list["deployments"][0]["events"].is_null());
    let one = client.ok("get_deployment", json!({ "id": "1" })).await;
    assert_eq!(one["events"].as_array().unwrap().len(), 1);
    let asked = client.refused("dismiss_deployment", json!({ "id": "2" })).await;
    assert!(asked.contains("PC-2"));
    client
        .ok("dismiss_deployment", json!({ "id": "2", "confirm": "PC-2" }))
        .await;
    assert_eq!(client.ok("list_deployments", json!({})).await["found"], 1);

    let history = client
        .ok("list_finished_deployments", json!({ "computer": "pc-3" }))
        .await;
    let id = history["deployments"][0]["id"].clone();
    let log = client
        .ok("get_finished_deployment", json!({ "id": id, "lines": 2 }))
        .await;
    assert_eq!(log["log"], "two: AdminPassword=[hidden-1]\nthree");
    assert_eq!(
        (&log["logLinesLeftOut"], &log["summary"]["Result"]),
        (&json!(1), &json!("Success"))
    );
    assert!(client.refused("list_sites", json!({})).await.contains("RDT_SITES_BIND"));

    // The server decides about the role, and a wrong token is told as such.
    let rule = json!({ "file": "customsettings", "section": "Default", "name": "X", "value": "1" });
    let client = Client(Session::on_server(&address, Some("tech-token".into())).unwrap());
    assert!(client
        .refused("set_rule", rule)
        .await
        .contains("your profile does not allow this"));
    let client = Client(Session::on_server(&address, None).unwrap());
    assert!(client
        .refused("list_deployments", json!({}))
        .await
        .contains("authentication required"));
    assert!(Session::on_server("http://rdt.example.com:8080", None).is_err());
}
