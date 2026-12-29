//! Site agents: starts the master beside the web server and serves the page "Sites".
//!
//! Agents talk to their own port. Their keys do not open the admin API, nor the other way round.

use std::net::SocketAddr;
use std::sync::atomic::AtomicBool;
use std::sync::Arc;

use axum::extract::{Path, State};
use axum::http::StatusCode;
use axum::routing::{get, post, put};
use axum::{Json, Router};
use rdt_agent::master::install::{Install, IMAGE};
use rdt_agent::master::{default_state, Master, Options};
use rdt_agent::protocol::{Report, SiteSettings, Updates};
use rdt_agent::release;
use rdt_agent::site::config::{host_name, with_port, MASTER_PORT};
use serde::Deserialize;
use serde_json::{json, Value};

use crate::users::caller::Caller;
use crate::{audit, blocking, config, finish, monitor, ApiError, AppState};

pub(crate) struct Sites {
    master: Arc<Master>,
    /// Where the agents find this server.
    address: String,
}

#[cfg(test)]
impl Sites {
    pub(crate) fn of(master: Arc<Master>) -> Arc<Self> {
        let address = String::new();
        Arc::new(Sites { master, address })
    }
}

pub(crate) fn routes() -> Router<AppState> {
    Router::new()
        .route("/", get(list).post(add))
        .route("/{id}", put(change).delete(remove))
        .route("/{id}/blocked", post(block))
        .route("/{id}/approve", post(approve))
}

/// Start the listener for agents when `RDT_SITES_BIND` is set.
pub(crate) fn start(state: &mut AppState) -> Result<(), String> {
    let Some(bind) = config::var("RDT_SITES_BIND").filter(|v| !v.trim().is_empty()) else {
        return Ok(());
    };
    let bind: SocketAddr = bind.trim().parse().map_err(|_| {
        format!("RDT_SITES_BIND: '{bind}' is not an address with a port, such as 0.0.0.0:{MASTER_PORT}")
    })?;
    let boot = config::path("RDT_SITES_BOOT");
    if let Some(folder) = boot.as_deref().filter(|f| !f.is_dir()) {
        return Err(format!("RDT_SITES_BOOT: {} is not a folder", folder.display()));
    }
    let aliases = config::var("RDT_SITES_ALIASES").unwrap_or_default();
    // Agents are told an address before the port is open: it must not be a random one.
    if bind.port() == 0 {
        return Err("RDT_SITES_BIND needs a port".into());
    }
    let named = config::var("RDT_SITES_ADDRESS").filter(|v| !v.trim().is_empty());
    let address = match named {
        Some(name) => with_port(&name, bind.port()).map_err(|e| format!("RDT_SITES_ADDRESS: {e}"))?,
        None if bind.ip().is_unspecified() => {
            with_port(&host_name(), bind.port()).map_err(|_| "set RDT_SITES_ADDRESS to the name of this server")?
        }
        None => bind.to_string(),
    };
    let folder = config::path("RDT_SITES_STATE").unwrap_or_else(default_state);
    let options = Options {
        share: state.share.root().to_path_buf(),
        programs: config::path("RDT_SITES_PROGRAMS").unwrap_or_else(|| folder.join("programs")),
        image: config::var("RDT_SITES_IMAGE")
            .filter(|v| !v.trim().is_empty())
            .unwrap_or_else(|| IMAGE.into()),
        address: address.clone(),
        screens: state.screens.clone(),
        state: folder,
        passwords: state.share.password_folder().to_path_buf(),
        boot,
        aliases: aliases.split(',').map(|a| a.trim().to_string()).collect(),
    };
    let (reporting, auditing) = (state.clone(), state.clone());
    let master = Master::open(
        options,
        Box::new(move |site, report| take(&reporting, site, report)),
        Box::new(move |site, action| note(&auditing, site, action)),
    )
    .map_err(|e| format!("site agents: {e}"))?;
    // The server runs until the process ends.
    master
        .start(bind, Arc::new(AtomicBool::new(false)))
        .map_err(|e| format!("site agents: {e}"))?;
    println!("sites:  agents connect to {address}");
    state.sites = Some(Arc::new(Sites { master, address }));
    Ok(())
}

/// A report of a PC at a site. Runs on a thread of the agent listener.
fn take(state: &AppState, site: &str, report: Report) -> Result<Value, (u16, String)> {
    let bad = |error: serde_json::Error| (400, error.to_string());
    match report.kind.as_str() {
        "event" => {
            let event: monitor::PostEvent = serde_json::from_value(report.body).map_err(bad)?;
            crate::screens::heard(state, site, &event);
            if state.monitor.record_from(&event, true, site) {
                Ok(Value::Null)
            } else {
                Err((400, "the report names no deployment".into()))
            }
        }
        "summary" => finish::take(state, site, report.body),
        "offline-join" => crate::odj::take(state, site, report.body),
        "wipe" => crate::wipes::take(state, site, report.body),
        _ => Err((400, "unknown kind of report".into())),
    }
}

/// What a PC or an agent did, for the log and the audit trail. An empty site is this server.
pub(crate) fn note(state: &AppState, site: &str, action: &str) {
    let site = if site.is_empty() { "server" } else { site };
    write_entry(state, &audit::AuditEntry::note(site, action));
}

/// The same for what somebody did.
pub(crate) fn person_note(state: &AppState, caller: &Caller, site: &str, action: &str) {
    let site = if site.is_empty() { "server" } else { site };
    write_entry(
        state,
        &audit::AuditEntry::of(&caller.role, caller.name.clone(), site, action),
    );
}

/// Blocks.
pub(crate) fn write_entry(state: &AppState, entry: &audit::AuditEntry) {
    println!("{}: {}", entry.method, entry.path);
    if state.read_only {
        return;
    }
    let _lock = state.audit_lock.blocking_lock();
    if let Err(error) = audit::append(state.share.root(), entry) {
        eprintln!("WARN audit trail: {error}");
    }
}

/// Whether the agent of a site is connected. The main share always is.
pub(crate) fn online(state: &AppState, site: &str) -> Result<bool, ApiError> {
    if site.is_empty() {
        return Ok(true);
    }
    let known = sites(state)?.master.sites.list().map_err(failed)?;
    Ok(known.iter().any(|s| s.name == site && s.online))
}

/// Every site an admin approved, and whether its agent answers.
pub(crate) fn agents(state: &AppState) -> Vec<(String, bool)> {
    let known = state.sites.as_ref().and_then(|s| s.master.sites.list().ok());
    let approved = known.into_iter().flatten().filter(|s| s.approved && !s.blocked);
    approved.map(|s| (s.name, s.online)).collect()
}

/// Every site with its ID, also one that waits for its approval. Empty without rdt-anywhere.
pub(crate) fn all(state: &AppState) -> Result<Vec<rdt_agent::master::sites::Site>, ApiError> {
    match &state.sites {
        Some(sites) => sites.master.sites.list().map_err(failed),
        None => Ok(Vec::new()),
    }
}

fn sites(state: &AppState) -> Result<Arc<Sites>, ApiError> {
    state
        .sites
        .clone()
        .ok_or_else(|| ApiError::new(StatusCode::CONFLICT, "rdt-anywhere is off: set RDT_SITES_BIND"))
}

fn failed(error: std::io::Error) -> ApiError {
    let status = match error.kind() {
        std::io::ErrorKind::InvalidInput => StatusCode::BAD_REQUEST,
        std::io::ErrorKind::AlreadyExists => StatusCode::CONFLICT,
        std::io::ErrorKind::NotFound => StatusCode::NOT_FOUND,
        _ => StatusCode::INTERNAL_SERVER_ERROR,
    };
    ApiError::new(status, error.to_string())
}

async fn list(State(state): State<AppState>) -> Result<Json<Value>, ApiError> {
    let Some(sites) = state.sites.clone() else {
        return Ok(Json(json!({ "enabled": false, "sites": [] })));
    };
    blocking(move || {
        let master = &sites.master;
        let last = master.scan_state();
        let [always, demand] = master.totals().map_err(failed)?;
        let few = |list: &[String]| list.iter().take(20).cloned().collect::<Vec<_>>();
        let mut shown = Vec::new();
        for site in master.sites.list().map_err(failed)? {
            let mut entry = json!(site);
            // Told by the page as "not known yet": the log says why.
            entry["receives"] = json!(master.received(&site.id).unwrap_or_else(|error| {
                eprintln!("rdt: site agents: {}: {error}", site.name);
                None
            }));
            shown.push(entry);
        }
        Ok(Json(json!({
            "enabled": true,
            "address": sites.address,
            "index": {
                "generation": last.scan.generation,
                "running": last.running,
                "finished": last.finished,
                "error": last.error,
                "unsettled": few(&last.scan.unsettled),
                "problems": few(&last.scan.problems),
                "alwaysFiles": always.0, "alwaysBytes": always.1,
                "demandFiles": demand.0, "demandBytes": demand.1,
            },
            "bootConfigured": master.has_boot_files(),
            "bootImage": master.boot_image().map_err(failed)?,
            "programs": master.program_states(),
            "signedUpdates": !release::keys().is_empty(),
            "sites": shown,
        })))
    })
    .await
}

/// A site that waits for signed programs would never get one from a build without a release key.
fn check_updates(settings: &SiteSettings) -> Result<(), ApiError> {
    if settings.update == Updates::Signed && release::keys().is_empty() {
        return Err(ApiError::new(
            StatusCode::CONFLICT,
            "this version of rdt has no release key, so agents cannot check signatures: choose another kind of update",
        ));
    }
    Ok(())
}

#[derive(Deserialize)]
struct NewSite {
    name: String,
    #[serde(default)]
    settings: SiteSettings,
    #[serde(default)]
    install: Install,
}

async fn add(State(state): State<AppState>, Json(input): Json<NewSite>) -> Result<(StatusCode, Json<Value>), ApiError> {
    state.check_writable()?;
    check_updates(&input.settings)?;
    let sites = sites(&state)?;
    blocking(move || {
        let options = input.install.options().map_err(failed)?;
        let (code, expires) = sites
            .master
            .new_code(&input.name, input.settings, input.install)
            .map_err(failed)?;
        Ok((
            StatusCode::CREATED,
            Json(json!({
                "code": code,
                "expires": expires,
                "install": sites.master.install_command(&code).map_err(failed)?,
                "programs": sites.master.programs(),
                "image": sites.master.image(),
                "command": format!("sudo rdt agent join --master {} --code {code} {options}", sites.address).trim_end(),
            })),
        ))
    })
    .await
}

async fn change(
    State(state): State<AppState>,
    Path(id): Path<String>,
    Json(settings): Json<SiteSettings>,
) -> Result<StatusCode, ApiError> {
    state.check_writable()?;
    check_updates(&settings)?;
    let sites = sites(&state)?;
    blocking(move || {
        sites.master.sites.set_settings(&id, settings).map_err(failed)?;
        Ok(StatusCode::NO_CONTENT)
    })
    .await
}

#[derive(Deserialize)]
struct Block {
    blocked: bool,
}

async fn block(
    State(state): State<AppState>,
    Path(id): Path<String>,
    Json(input): Json<Block>,
) -> Result<StatusCode, ApiError> {
    state.check_writable()?;
    let sites = sites(&state)?;
    blocking(move || {
        sites.master.sites.set_blocked(&id, input.blocked).map_err(failed)?;
        Ok(StatusCode::NO_CONTENT)
    })
    .await
}

async fn approve(State(state): State<AppState>, Path(id): Path<String>) -> Result<StatusCode, ApiError> {
    state.check_writable()?;
    let sites = sites(&state)?;
    blocking(move || {
        sites.master.sites.approve(&id).map_err(failed)?;
        Ok(StatusCode::NO_CONTENT)
    })
    .await
}

async fn remove(State(state): State<AppState>, Path(id): Path<String>) -> Result<StatusCode, ApiError> {
    let sites = sites(&state)?;
    let lock = state.writable().await?;
    blocking(move || {
        let _lock = lock;
        sites.master.remove_site(&id).map_err(failed)?;
        // The site itself does not come back with an undo.
        crate::undo::skip();
        state.share.forget_site(&id)?;
        Ok(StatusCode::NO_CONTENT)
    })
    .await
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{router, share::Share};
    use axum::body::Body;
    use axum::http::Request;
    use rdt_agent::cert::client_config;
    use rdt_agent::https::{call, refused, Endpoint};
    use tower::ServiceExt;

    async fn send(app: &Router, method: &str, path: &str, token: &str, body: Value) -> (u16, Value) {
        let request = Request::builder()
            .method(method)
            .uri(path)
            .header("content-type", "application/json")
            .header("authorization", format!("Bearer {token}"))
            .body(Body::from(body.to_string()))
            .unwrap();
        let response = app.clone().oneshot(request).await.unwrap();
        let status = response.status().as_u16();
        let bytes = axum::body::to_bytes(response.into_body(), usize::MAX).await.unwrap();
        (status, serde_json::from_slice(&bytes).unwrap_or(Value::Null))
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn an_admin_adds_a_site_and_its_reports_arrive() {
        let dir = tempfile::tempdir().unwrap();
        let share = dir.path().join("share");
        std::fs::create_dir_all(share.join("Control")).unwrap();
        let mut state = AppState::new(Share::new(&share).unwrap(), Some("admin".into()), false)
            .with_tech_token(Some("tech".into()));
        let off = send(&router(state.clone()), "GET", "/api/sites", "admin", Value::Null).await;
        assert_eq!((off.0, &off.1["enabled"]), (200, &json!(false)));
        let (reporting, auditing) = (state.clone(), state.clone());
        let options = Options {
            share: share.clone(),
            state: dir.path().join("state"),
            passwords: dir.path().join("passwords"),
            boot: None,
            programs: dir.path().join("programs"),
            image: IMAGE.into(),
            address: "rdt.example.com:8443".into(),
            screens: state.screens.clone(),
            aliases: Vec::new(),
        };
        let master = Master::open(
            options,
            Box::new(move |site, report| take(&reporting, site, report)),
            Box::new(move |site, action| note(&auditing, site, action)),
        )
        .unwrap();
        let stop = Arc::new(AtomicBool::new(false));
        let address = master.start("127.0.0.1:0".parse().unwrap(), stop.clone()).unwrap();
        state.sites = Some(Arc::new(Sites {
            master,
            address: address.to_string(),
        }));
        let app = router(state.clone());

        let new = json!({ "name": "Branch", "settings": { "keepAdminPassword": true } });
        assert_eq!(send(&app, "POST", "/api/sites", "tech", new.clone()).await.0, 403);
        let (status, added) = send(&app, "POST", "/api/sites", "admin", new).await;
        assert_eq!(status, 201, "{added}");
        let code = added["code"].as_str().unwrap().to_string();
        assert!(added["command"].as_str().unwrap().ends_with(&format!("--code {code}")));

        assert!(added["install"]
            .as_str()
            .unwrap()
            .contains("https://rdt.example.com:8443/install/"));

        let (folder, target) = (dir.path().join("agent"), address.to_string());
        let membership =
            tokio::task::spawn_blocking(move || rdt_agent::site::config::join(&folder, &target, &code, false).unwrap())
                .await
                .unwrap();
        let (_, list) = send(&app, "GET", "/api/sites", "tech", Value::Null).await;
        let site = &list["sites"][0];
        assert_eq!(
            (&site["name"], &site["settings"]["keepAdminPassword"]),
            (&json!("Branch"), &json!(true))
        );
        // Neither the key nor its hash leaves the server.
        assert!(!list.to_string().contains(&membership.key) && !site.to_string().contains("hash"));
        let id = site["id"].as_str().unwrap().to_string();
        assert_eq!(site["approved"], json!(false));

        let report = |endpoint: Endpoint, kind: &str, body: Value| {
            let report = Report {
                kind: kind.into(),
                body,
            };
            tokio::task::spawn_blocking(move || call::<_, Value>(&endpoint, "POST", "/agent/v1/events", Some(&report)))
        };
        let endpoint = membership.endpoint().unwrap();
        // Nothing before an admin approved the agent, and a technician cannot.
        let error = report(endpoint.clone(), "event", json!({})).await.unwrap().unwrap_err();
        assert_eq!(refused(&error), Some(403));
        let approve = format!("/api/sites/{id}/approve");
        assert_eq!(send(&app, "POST", &approve, "tech", Value::Null).await.0, 403);
        assert_eq!(send(&app, "POST", &approve, "admin", Value::Null).await.0, 204);
        let event = json!({ "uniqueID": "{1}", "computerName": "PC-1", "messageID": "41001", "severity": "1" });
        report(endpoint.clone(), "event", event).await.unwrap().unwrap();
        let shown = state.monitor.list()[0].clone();
        assert_eq!((shown.computer_name.as_str(), shown.site.as_str()), ("PC-1", "Branch"));
        // The browser asks for the screen, the PC answers by way of the agent.
        let screen = format!(
            "/api/monitoring/{}/screen",
            shown.id.replace('{', "%7B").replace('}', "%7D")
        );
        assert_eq!(send(&app, "GET", &screen, "tech", Value::Null).await.0, 403);
        let (status, look) = send(&app, "GET", &screen, "admin", Value::Null).await;
        assert_eq!(
            (status, &look["number"], &look["picture"]),
            (200, &json!(0), &Value::Null),
            "{look}"
        );
        let master = &state.sites.as_ref().unwrap().master;
        assert_eq!(master.screens.wanted("Branch"), ["{1}"]);
        assert!(
            master
                .screens
                .put("Branch", "{1}", &[0xff, 0xd8, 0xff, 0], "", true)
                .wanted
        );
        let (_, look) = send(&app, "GET", &screen, "admin", Value::Null).await;
        assert_eq!(look["picture"], json!("data:image/jpeg;base64,/9j/AA=="));
        // Control needs an admin who takes it, and ends with the deployment.
        let base = screen.trim_end_matches("/screen").to_string();
        let click = json!([{ "t": "down", "b": 0, "x": 0.5, "y": 0.5 }]);
        let (take_it, input) = (format!("{base}/control"), format!("{base}/input"));
        assert_eq!(send(&app, "POST", &input, "admin", click.clone()).await.0, 409);
        assert_eq!(send(&app, "POST", &take_it, "tech", json!({ "on": true })).await.0, 403);
        assert_eq!(
            send(&app, "POST", &take_it, "admin", json!({ "on": true })).await.0,
            204
        );
        assert_eq!(send(&app, "POST", &input, "tech", click.clone()).await.0, 403);
        assert_eq!(
            send(&app, "POST", &input, "admin", json!([{ "t": "wheel", "d": 99999 }]))
                .await
                .0,
            400
        );
        assert_eq!(send(&app, "POST", &input, "admin", click.clone()).await.0, 204);
        assert_eq!(master.screens.put("Branch", "{1}", b"", "", true).inputs.len(), 1);
        let end = json!({ "uniqueID": "{1}", "computerName": "PC-1", "messageID": "41015" });
        report(endpoint.clone(), "event", end).await.unwrap().unwrap();
        assert_eq!(send(&app, "GET", &screen, "admin", Value::Null).await.0, 410);
        assert_eq!(send(&app, "POST", &input, "admin", click).await.0, 410);
        assert!(master.screens.put("Branch", "{1}", b"", "", true).finished);
        let summary = json!({ "summary": { "ComputerName": "PC-1", "Result": "Success" }, "log": "x" });
        let answer = report(endpoint.clone(), "summary", summary).await.unwrap().unwrap();
        assert!(answer["url"].as_str().unwrap().starts_with("/finish/"));

        // The keys of the two sides do not open each other's door.
        assert_eq!(
            send(&app, "GET", "/api/sites", &membership.key, Value::Null).await.0,
            401
        );
        let admin = Endpoint {
            address: address.to_string(),
            config: client_config(&membership.fingerprint).unwrap(),
            headers: vec![("Authorization".into(), "Bearer admin".into())],
        };
        let error = report(admin, "event", json!({})).await.unwrap().unwrap_err();
        assert_eq!(refused(&error), Some(401));

        let path = format!("/api/sites/{id}");
        let wrong = json!({ "pins": ["..\\x"] });
        assert_eq!(send(&app, "PUT", &path, "admin", wrong).await.0, 400);
        let settings = json!({ "limitKbps": 500, "pins": ["Applications\\A"] });
        assert_eq!(send(&app, "PUT", &path, "admin", settings).await.0, 204);
        // Updates are off until somebody chooses, and signed ones need a release key.
        let (_, list) = send(&app, "GET", "/api/sites", "admin", Value::Null).await;
        assert_eq!(list["sites"][0]["settings"]["update"], json!("off"));
        assert_eq!(list["signedUpdates"], json!(!release::keys().is_empty()));
        let signed = send(&app, "PUT", &path, "admin", json!({ "update": "signed" })).await.0;
        assert_eq!(signed, if release::keys().is_empty() { 409 } else { 204 });
        assert_eq!(
            send(&app, "PUT", &path, "admin", json!({ "update": "yes" })).await.0,
            422
        );
        assert_eq!(
            send(&app, "PUT", &path, "admin", json!({ "update": "any" })).await.0,
            204
        );
        let blocked = json!({ "blocked": true });
        assert_eq!(
            send(&app, "POST", &format!("{path}/blocked"), "admin", blocked).await.0,
            204
        );
        let error = report(endpoint, "event", json!({})).await.unwrap().unwrap_err();
        assert_eq!(refused(&error), Some(401));
        assert_eq!(send(&app, "DELETE", &path, "admin", Value::Null).await.0, 204);
        assert_eq!(send(&app, "DELETE", &path, "admin", Value::Null).await.0, 404);

        let read = |file: &str| std::fs::read_to_string(share.join("Logs").join(file)).unwrap();
        let audit = read("audit.jsonl") + &read("audit-pcs.jsonl");
        assert!(audit.contains("controls PC-1"));
        // Only the refused try of the technician. What an admin types is not in there.
        assert_eq!(audit.matches("/input").count(), 1);
        assert!(audit.contains("joined from 127.0.0.1") && !audit.contains(&membership.key));
        stop.store(true, std::sync::atomic::Ordering::Relaxed);
        tokio::time::sleep(std::time::Duration::from_millis(700)).await;
    }
}
