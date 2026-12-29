//! Passwords on request: the share keeps none, a PC asks this server for those of its deployment.
//!
//! The values are in `rdt_share::passwords::Store`, outside the share. Every write of a control file
//! goes through [`write`], so an edit in the console never puts one back into a file.

use std::path::Path;
use std::time::Duration;

use axum::body::Body;
use axum::extract::State;
use axum::http::{header, HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::{Extension, Json};
use rdt_agent::protocol::SecretsReply;
use rdt_agent::util::{deployment_token, same_secret};
use rdt_share::passwords::{list, outside_shares, Changes, Listed, Store, MARKER};
use serde::Deserialize;
use serde_json::{json, Value};

use crate::diagnostics::tokens::bearer;
use crate::share::{self, Share};
use crate::users::caller::Caller;
use crate::{blocking, model, shares, sites, undo, ApiError, AppState};

/// Part of the engine that asks for the passwords. An older engine would deploy with empty ones.
const ENGINE_PART: &str = "Engine/Rdt/Passwords.ps1";
const MAX_ASK: usize = 16 * 1024;

pub(crate) fn apply(root: &Path, changes: &Changes) -> std::io::Result<()> {
    let changes: Vec<_> = changes.iter().map(|(p, d)| (p.as_path(), d.as_deref())).collect();
    // Neither undo nor the version history gets the marker: put back later, it could name a store that is gone.
    let marker = root.join(MARKER);
    let kept: Vec<_> = changes.iter().filter(|(path, _)| *path != marker).copied().collect();
    undo::recorded(&kept, || rdt_share::mutation::write_control(root, &changes))
}

/// Write control files. With passwords on request, their passwords go to the store.
pub(crate) fn write(share: &Share, changes: &[(&Path, Option<&[u8]>)]) -> share::Result<()> {
    let changes: Changes = changes
        .iter()
        .map(|(path, data)| (path.to_path_buf(), data.map(<[u8]>::to_vec)))
        .collect();
    let Some(mut store) = share.store()? else {
        return Ok(apply(share.root(), &changes)?);
    };
    let changes = store.keep(changes)?;
    if !store.changed {
        return Ok(apply(share.root(), &changes)?);
    }
    store.publish(|| apply(share.root(), &changes))?;
    // Undo puts files back, not passwords: it would only look as if it had worked.
    undo::skip();
    Ok(())
}

// ----- the console --------------------------------------------------------------

/// What must be right before a PC can ask. Empty when passwords on request can be turned on.
fn missing(state: &AppState) -> share::Result<Vec<String>> {
    let share = &state.share;
    let mut needs = Vec::new();
    let mut found = [Vec::new(), Vec::new()];
    for file in [share::SettingFile::CustomSettings, share::SettingFile::Bootstrap] {
        for line in share.settings(file)?.lines() {
            let Some((name, value)) = line.split_once('=').map(|(n, v)| (n.trim(), v.trim())) else {
                continue;
            };
            for (at, wanted) in ["EventService", "EventToken"].iter().enumerate() {
                if name.eq_ignore_ascii_case(wanted) && !value.is_empty() {
                    found[at].push(value.to_string());
                }
            }
        }
    }
    let [services, tokens] = found;
    match state.event_token.as_deref() {
        None => needs.push("Set RDT_EVENT_TOKEN and restart the server.".to_string()),
        Some(_) if tokens.is_empty() => {
            needs.push("Set EventToken in the rules to the value of RDT_EVENT_TOKEN.".into())
        }
        Some(token) if !tokens.iter().any(|t| same_secret(t, token)) => {
            needs.push("EventToken in the rules is not the value of RDT_EVENT_TOKEN.".into());
        }
        Some(_) => {}
    }
    let safe = |service: &str| {
        let service = service.to_ascii_lowercase();
        service.starts_with("https://")
            || service.starts_with("http://127.0.0.1")
            || service.starts_with("http://localhost")
    };
    if services.is_empty() {
        needs.push("Set EventService in the rules to the https address of this server.".into());
    } else if !services.iter().any(|service| safe(service)) {
        needs.push(
            "EventService in the rules must be an https address: passwords never travel without encryption.".into(),
        );
    }
    if !share.root().join(ENGINE_PART).is_file() {
        needs.push(
            "Update the engine on the share with \"rdt share update\": this one cannot ask for passwords.".into(),
        );
    }
    let container = ["/.dockerenv", "/run/.containerenv"]
        .iter()
        .any(|f| Path::new(f).exists());
    if container && crate::config::path("RDT_PASSWORDS_DIR").is_none() {
        needs.push("Set RDT_PASSWORDS_DIR to a folder on a volume: in the container itself the passwords would be lost with the next update.".into());
    }
    if let Err(error) = outside_shares(share.password_folder(), &shares::folders(state)) {
        needs.push(format!("RDT_PASSWORDS_DIR {error}."));
    }
    Ok(needs)
}

fn describe(state: &AppState) -> share::Result<Value> {
    let share = &state.share;
    let (store, problem) = match share.store() {
        Ok(store) => (store, String::new()),
        Err(error) => (None, error.to_string()),
    };
    let places: Vec<Listed> = list(share.root(), store.as_ref())?;
    Ok(json!({
        "enabled": store.is_some() || !problem.is_empty(),
        "problem": problem,
        "folder": share::display_path(share.password_folder()),
        "needs": if store.is_some() { Vec::new() } else { missing(state)? },
        "places": places,
    }))
}

pub(crate) async fn get(State(state): State<AppState>) -> Result<Json<Value>, ApiError> {
    blocking(move || Ok(Json(describe(&state)?))).await
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct Switch {
    on: bool,
    /// Somebody confirmed that the boot images have an engine that asks for passwords.
    #[serde(default)]
    boot_images: bool,
    /// Somebody confirmed that the store is lost, and its passwords with it.
    #[serde(default)]
    abandon: bool,
}

/// Turn it on, move passwords that became readable again, or put all of them back into the files.
pub(crate) async fn switch(
    State(state): State<AppState>,
    Extension(caller): Extension<Caller>,
    Json(input): Json<Switch>,
) -> Result<Json<Value>, ApiError> {
    let lock = state.writable().await?;
    blocking(move || {
        let _lock = lock;
        let share = &state.share;
        // Not by way of `write`, and nothing for undo: it would keep every password in memory.
        let plain = |changes: &Changes| {
            let changes: Vec<_> = changes.iter().map(|(p, d)| (p.as_path(), d.as_deref())).collect();
            rdt_share::mutation::write_control(share.root(), &changes)
        };
        let io = share::Error::from;
        let store = match share.store() {
            Err(error) if !input.on => {
                if !input.abandon {
                    return Err(ApiError::new(
                        StatusCode::CONFLICT,
                        format!(
                            "{error}. Bring that folder back, or turn it off without the passwords: they are lost then"
                        ),
                    ));
                }
                plain(&Store::abandon(share.root())).map_err(io)?;
                sites::person_note(&state, &caller, "", "gave up the lost store of the passwords");
                return Ok(Json(describe(&state)?));
            }
            store => store?,
        };
        match (input.on, store) {
            (true, store) => {
                let mut store = match store {
                    Some(store) => store,
                    None => {
                        if let Some(need) = missing(&state)?.into_iter().next() {
                            return Err(ApiError::new(StatusCode::CONFLICT, need));
                        }
                        if !input.boot_images {
                            return Err(ApiError::new(
                                StatusCode::BAD_REQUEST,
                                "confirm that the boot images were built with this version of RDT",
                            ));
                        }
                        Store::create(share.root(), share.password_folder()).map_err(io)?
                    }
                };
                let changes = store.collect().map_err(io)?;
                store.publish(|| plain(&changes)).map_err(io)?;
                sites::person_note(
                    &state,
                    &caller,
                    "",
                    "moved the passwords of the share into the store of the server",
                );
            }
            (false, Some(store)) => {
                plain(&store.give_back().map_err(io)?).map_err(io)?;
                store.delete().map_err(io)?;
                sites::person_note(
                    &state,
                    &caller,
                    "",
                    "put the passwords back into the files of the share",
                );
            }
            (false, None) => {}
        }
        Ok(Json(describe(&state)?))
    })
    .await
}

#[derive(Deserialize)]
pub(crate) struct Replace {
    file: String,
    key: String,
    /// Empty to forget the password.
    value: String,
}

/// Replace one password without opening its file.
pub(crate) async fn replace(State(state): State<AppState>, Json(input): Json<Replace>) -> Result<StatusCode, ApiError> {
    if input.value.len() > 4096 || input.value.contains(['\r', '\n']) {
        return Err(ApiError::new(
            StatusCode::BAD_REQUEST,
            "a password is one line of at most 4096 characters",
        ));
    }
    let lock = state.writable().await?;
    blocking(move || {
        let _lock = lock;
        let off = || share::Error::Conflict("passwords on request is off".into());
        let mut store = state.share.store()?.ok_or_else(off)?;
        // Only a file with places for passwords: no path from the request reaches the file system.
        let known = rdt_share::passwords::files(state.share.root()).map_err(share::Error::from)?;
        let file = known
            .into_iter()
            .find(|file| file.eq_ignore_ascii_case(&input.file))
            .ok_or_else(|| share::Error::NotFound(format!("{} is not on the share", input.file)))?;
        store
            .set(&file, &input.key, input.value.trim())
            .map_err(|error| match error.kind() {
                std::io::ErrorKind::NotFound => share::Error::NotFound(error.to_string()),
                std::io::ErrorKind::InvalidInput => share::Error::Conflict(error.to_string()),
                _ => share::Error::Io(error),
            })?;
        let marker = store.marker_change().map_err(share::Error::from)?;
        let root = state.share.root();
        store.publish(|| apply(root, &marker)).map_err(share::Error::from)?;
        undo::skip();
        Ok(StatusCode::NO_CONTENT)
    })
    .await
}

// ----- the PCs --------------------------------------------------------------------

/// Whether the caller proves `deployment`. The one place that decides it. A PC with a token of its own
/// sends that one, and then nobody else can ask for this deployment. Before it has one, it proves with
/// the event token that it belongs to this share, for this purpose only.
pub(crate) fn proven(state: &AppState, headers: &HeaderMap, purpose: &str, deployment: &str) -> Result<(), StatusCode> {
    let key = state.event_token.as_deref().ok_or(StatusCode::NOT_FOUND)?;
    let given = bearer(headers).unwrap_or_default();
    let proven = match state.diagnostics.tokens.speaks_for(deployment, given) {
        Some(own) => own,
        None => same_secret(given, &deployment_token(key, purpose, deployment)),
    };
    if deployment.is_empty() || !proven {
        return Err(StatusCode::UNAUTHORIZED);
    }
    // The end of the deployment ends its access.
    if state.screens.is_closed("", deployment) {
        return Err(StatusCode::GONE);
    }
    Ok(())
}

#[derive(Default, Deserialize)]
#[serde(default, rename_all = "camelCase")]
struct Ask {
    deployment: String,
    computer: String,
    serial_number: String,
    uuid: String,
    mac_addresses: Vec<String>,
    /// An answer file of the share. Without it, the passwords of the rules and of the PC's own record.
    answer: String,
}

/// Sections of the machine records this PC may read: those the engine would match.
fn own_records(machines: &[model::MachineDto], ask: &Ask) -> Vec<String> {
    let same = |a: &str, b: &str| !b.trim().is_empty() && a.trim().eq_ignore_ascii_case(b.trim());
    let plain = |mac: &str| -> String {
        let digits = mac.chars().filter(char::is_ascii_hexdigit);
        digits.map(|c| c.to_ascii_lowercase()).collect()
    };
    let macs: Vec<String> = ask
        .mac_addresses
        .iter()
        .map(|m| plain(m))
        .filter(|m| m.len() == 12)
        .collect();
    machines
        .iter()
        .filter(|m| {
            same(&m.serial_number, &ask.serial_number)
                || same(&m.uuid, &ask.uuid)
                || m.mac_addresses.iter().any(|mac| macs.contains(&plain(mac)))
        })
        .map(|m| format!("machine:{}", m.guid))
        .collect()
}

fn answer(state: &AppState, ask: &Ask) -> share::Result<SecretsReply> {
    let gone = || share::Error::NotFound("the passwords of this share are in its files".into());
    let store = state.share.store()?.ok_or_else(gone)?;
    let file = ask.answer.replace('\\', "/").to_lowercase();
    let is_answer = |name: &str| name.rsplit('/').next().is_some_and(|name| name.starts_with("unattend"));
    let mut secrets = store.secrets(|name| {
        if file.is_empty() {
            !is_answer(name)
        } else {
            name == file && is_answer(name)
        }
    })?;
    let own = own_records(&state.share.machines()?, ask);
    secrets.retain(|s| !s.section.starts_with("machine:") || own.iter().any(|o| o.eq_ignore_ascii_case(&s.section)));
    let plain = |text: &str| -> String { text.chars().filter(|c| !c.is_control()).take(80).collect() };
    let what = if file.is_empty() {
        "the rules".to_string()
    } else {
        plain(&ask.answer)
    };
    let action = format!(
        "{} read the passwords of {what} for deployment {}",
        if ask.computer.is_empty() {
            "a PC".into()
        } else {
            plain(&ask.computer)
        },
        plain(&ask.deployment)
    );
    sites::note(state, "", &action);
    Ok(SecretsReply {
        secrets,
        offline: false,
    })
}

/// A PC of the main share asks for the passwords of its deployment.
pub(crate) async fn pc(State(state): State<AppState>, headers: HeaderMap, body: Body) -> Response {
    let Ok(bytes) = axum::body::to_bytes(body, MAX_ASK).await else {
        return StatusCode::PAYLOAD_TOO_LARGE.into_response();
    };
    let Ok(ask) = serde_json::from_slice::<Ask>(&bytes) else {
        return StatusCode::BAD_REQUEST.into_response();
    };
    if let Err(status) = proven(&state, &headers, "passwords", &ask.deployment) {
        // Makes guessing slow.
        tokio::time::sleep(Duration::from_secs(1)).await;
        return status.into_response();
    }
    let reply = blocking(move || {
        answer(&state, &ask).map_err(|error| {
            eprintln!("rdt: passwords on request: {error}");
            match error {
                share::Error::NotFound(message) => ApiError::new(StatusCode::NOT_FOUND, message),
                // The reason can name folders of the server: it stays in its log.
                _ => ApiError::new(
                    StatusCode::INTERNAL_SERVER_ERROR,
                    "the server cannot read its passwords: see its log",
                ),
            }
        })
    })
    .await;
    match reply {
        Ok(reply) => ([(header::CACHE_CONTROL, "no-store")], Json(reply)).into_response(),
        Err(error) => error.into_response(),
    }
}

#[cfg(test)]
#[path = "passwords_packages_tests.rs"]
mod packages_tests;

#[cfg(test)]
mod tests {
    use super::*;
    use crate::router;
    use axum::http::Request;
    use tower::ServiceExt;

    const RULES: &str =
        "[Default]\r\nEventService=https://rdt.example.com\r\nEventToken=reporter\r\nAdminPassword=Example-1\r\n";
    const MACHINES: &str = "<machines><machine guid=\"{A}\"><SerialNumber>S-1</SerialNumber><variables><variable name=\"BDEPin\">1111</variable></variables></machine><machine guid=\"{B}\"><MACAddress>02:00:00:00:00:02</MACAddress><variables><variable name=\"BDEPin\">2222</variable></variables></machine></machines>";
    const ANSWERS: &str =
        "<unattend><AdministratorPassword><Value>Example-3</Value></AdministratorPassword></unattend>";

    struct Lab {
        dir: tempfile::TempDir,
        state: AppState,
    }

    fn lab() -> Lab {
        let dir = tempfile::tempdir().unwrap();
        let share = dir.path().join("share");
        for (file, text) in [
            ("Control/CustomSettings.ini", RULES),
            ("Control/Machines.xml", MACHINES),
            ("Control/W11/Unattend.xml", ANSWERS),
            (ENGINE_PART, "#"),
        ] {
            let path = share.join(file);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(path, text).unwrap();
        }
        let share = Share::new(&share)
            .unwrap()
            .with_password_folder(dir.path().join("passwords"));
        let mut state = AppState::new(share, Some("admin".into()), false).with_tech_token(Some("tech".into()));
        state.event_token = Some("reporter".into());
        Lab { dir, state }
    }

    impl Lab {
        async fn send(&self, method: &str, path: &str, token: &str, body: Value) -> (u16, Value, bool) {
            let request = Request::builder()
                .method(method)
                .uri(path)
                .header("content-type", "application/json")
                .header("authorization", format!("Bearer {token}"))
                .body(Body::from(body.to_string()))
                .unwrap();
            let response = router(self.state.clone()).oneshot(request).await.unwrap();
            let (status, undo) = (
                response.status().as_u16(),
                response.headers().contains_key(undo::HEADER),
            );
            let bytes = axum::body::to_bytes(response.into_body(), usize::MAX).await.unwrap();
            (status, serde_json::from_slice(&bytes).unwrap_or(Value::Null), undo)
        }

        async fn turn_on(&self) {
            let body = json!({ "on": true, "bootImages": true });
            let (status, answer, undo) = self.send("POST", "/api/passwords", "admin", body).await;
            assert_eq!((status, undo), (200, false), "{answer}");
        }

        fn read(&self, file: &str) -> String {
            std::fs::read_to_string(self.dir.path().join("share").join(file)).unwrap()
        }

        /// What a PC gets, as `section name value`.
        async fn ask(&self, body: Value) -> Vec<String> {
            let token = deployment_token("reporter", "passwords", body["deployment"].as_str().unwrap());
            let (status, answer, _) = self.send("POST", "/events/passwords", &token, body).await;
            assert_eq!(status, 200, "{answer}");
            let text = |secret: &Value, name: &str| secret[name].as_str().unwrap().to_string();
            let secrets = answer["secrets"].as_array().unwrap().iter();
            secrets
                .map(|s| format!("{} {} {}", text(s, "section"), text(s, "name"), text(s, "value")))
                .collect()
        }
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn the_share_loses_its_passwords_and_only_a_proven_deployment_gets_them() {
        let lab = lab();
        for token in ["tech", "reporter"] {
            assert!(lab.send("GET", "/api/passwords", token, Value::Null).await.0 >= 401);
        }
        let (_, preview, _) = lab.send("GET", "/api/passwords", "admin", Value::Null).await;
        assert_eq!(
            (&preview["enabled"], preview["places"].as_array().unwrap().len()),
            (&json!(false), 4),
            "{preview}"
        );
        assert_eq!(preview["needs"], json!([]));
        // Old boot images would deploy with empty passwords: somebody must have thought of them.
        assert_eq!(
            lab.send("POST", "/api/passwords", "admin", json!({ "on": true }))
                .await
                .0,
            400
        );
        lab.turn_on().await;
        let (_, shown, _) = lab.send("GET", "/api/passwords", "admin", Value::Null).await;
        let all = [preview.to_string(), shown.to_string()].concat();
        for file in [
            "Control/CustomSettings.ini",
            "Control/Machines.xml",
            "Control/W11/Unattend.xml",
        ] {
            let text = lab.read(file) + &all;
            assert!(
                !["Example-1", "Example-3", "1111", "2222"]
                    .iter()
                    .any(|p| text.contains(p)),
                "{file}"
            );
        }

        let own = lab.ask(json!({ "deployment": "{1}", "serialNumber": "s-1" })).await;
        assert_eq!(own, ["Default AdminPassword Example-1", "machine:{A} BDEPin 1111"]);
        let other = lab
            .ask(json!({ "deployment": "{1}", "macAddresses": ["02-00-00-00-00-02"] }))
            .await;
        assert_eq!(other, ["Default AdminPassword Example-1", "machine:{B} BDEPin 2222"]);
        let answers = lab
            .ask(json!({ "deployment": "{1}", "answer": "Control\\W11\\Unattend.xml" }))
            .await;
        assert_eq!(answers, ["answer:Control/W11/Unattend.xml 0/1 Example-3"]);
        assert!(lab
            .ask(json!({ "deployment": "{1}", "answer": "Control/CustomSettings.ini" }))
            .await
            .is_empty());

        // The event token itself, the proof of another deployment or of another purpose open nothing.
        for token in [
            "reporter".to_string(),
            deployment_token("reporter", "passwords", "{2}"),
            deployment_token("reporter", "screen", "{1}"),
        ] {
            let refused = lab
                .send("POST", "/events/passwords", &token, json!({ "deployment": "{1}" }))
                .await;
            assert_eq!((refused.0, refused.1), (401, Value::Null));
        }
        // Once a PC has a token of its own, only that one opens the passwords of its deployment.
        let proof = json!({ "uniqueID": "{2}", "proof": "ab".repeat(32) });
        let (status, answer, _) = lab.send("POST", "/events/token", "reporter", proof).await;
        assert_eq!(status, 200, "{answer}");
        let own = answer["token"].as_str().unwrap();
        let shared = deployment_token("reporter", "passwords", "{2}");
        for (token, deployment, wanted) in [(own, "{2}", 200), (&shared, "{2}", 401), (own, "{1}", 401)] {
            let ask = json!({ "deployment": deployment });
            let (status, ..) = lab.send("POST", "/events/passwords", token, ask).await;
            assert_eq!(status, wanted, "{deployment}");
        }

        let end: crate::monitor::PostEvent =
            serde_json::from_value(json!({ "uniqueID": "{1}", "messageID": "41015" })).unwrap();
        crate::screens::heard(&lab.state, "", &end);
        let token = deployment_token("reporter", "passwords", "{1}");
        assert_eq!(
            lab.send("POST", "/events/passwords", &token, json!({ "deployment": "{1}" }))
                .await
                .0,
            410
        );
        let audit = lab.read("Logs/audit-pcs.jsonl");
        assert!(audit.contains("read the passwords of the rules for deployment {1}") && !audit.contains("Example-1"));

        let (status, back, _) = lab
            .send("POST", "/api/passwords", "admin", json!({ "on": false }))
            .await;
        assert_eq!((status, &back["enabled"]), (200, &json!(false)));
        assert_eq!(
            (
                lab.read("Control/CustomSettings.ini").as_str(),
                lab.read("Control/Machines.xml").as_str()
            ),
            (RULES, MACHINES)
        );
        assert_eq!(std::fs::read_dir(lab.dir.path().join("passwords")).unwrap().count(), 0);
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn the_console_edits_around_stored_passwords() {
        let lab = lab();
        lab.turn_on().await;
        let (_, doc, _) = lab
            .send("GET", "/api/settings/customsettings", "admin", Value::Null)
            .await;
        assert_eq!(doc["stored"], json!(["default\nadminpassword"]));
        let rules = doc["content"].as_str().unwrap().to_string();
        let save = |content: String, forget: bool| json!({ "content": content, "forget": forget });
        // Another line changes: undo is offered, the password stays.
        let (status, _, undo) = lab
            .send(
                "PUT",
                "/api/settings/customsettings",
                "admin",
                save(format!("{rules}JoinDomain=example.com\r\n"), false),
            )
            .await;
        assert_eq!((status, undo), (204, true));
        // A new password goes to the store. Undo cannot bring the old one back, so it is not offered.
        let new = rules.replace("AdminPassword=", "AdminPassword=Example-9");
        let (status, _, undo) = lab
            .send("PUT", "/api/settings/customsettings", "admin", save(new, false))
            .await;
        assert_eq!((status, undo), (204, false));
        assert!(!lab.read("Control/CustomSettings.ini").contains("Example-9"));
        assert!(lab
            .ask(json!({ "deployment": "{3}" }))
            .await
            .contains(&"Default AdminPassword Example-9".to_string()));
        // Deleting the line deletes the password: only when that was meant.
        let without = rules.replace("AdminPassword=\r\n", "");
        let refused = lab
            .send(
                "PUT",
                "/api/settings/customsettings",
                "admin",
                save(without.clone(), false),
            )
            .await;
        assert!(
            refused.0 == 412 && refused.1["error"].as_str().unwrap().contains("adminpassword"),
            "{refused:?}"
        );
        assert_eq!(
            lab.send("PUT", "/api/settings/customsettings", "admin", save(without, true))
                .await
                .0,
            204
        );
        assert!(lab.ask(json!({ "deployment": "{3}" })).await.is_empty());

        let (_, machine, _) = lab.send("GET", "/api/machines/%7BA%7D", "tech", Value::Null).await;
        assert_eq!(
            (&machine["stored"], &machine["variables"][0]["value"]),
            (&json!(["BDEPin"]), &json!(""))
        );
        let mut edited = machine.clone();
        edited["description"] = json!("Desk 4");
        assert_eq!(
            lab.send("PUT", "/api/machines/%7BA%7D", "tech", edited.clone()).await.0,
            200
        );
        assert!(lab
            .ask(json!({ "deployment": "{3}", "serialNumber": "S-1" }))
            .await
            .contains(&"machine:{A} BDEPin 1111".to_string()));
        edited["variables"][0]["value"] = json!("7777");
        let (_, saved, _) = lab.send("PUT", "/api/machines/%7BA%7D", "tech", edited).await;
        assert!(!saved.to_string().contains("7777") && !lab.read("Control/Machines.xml").contains("7777"));

        let (_, shown, _) = lab.send("GET", "/api/passwords", "admin", Value::Null).await;
        let place = shown["places"]
            .as_array()
            .unwrap()
            .iter()
            .find(|p| p["file"] == "Control/W11/Unattend.xml")
            .unwrap()
            .clone();
        let new = json!({ "file": place["file"], "key": place["key"], "value": "Example-8" });
        assert_eq!(lab.send("PUT", "/api/passwords", "tech", new.clone()).await.0, 403);
        assert_eq!(lab.send("PUT", "/api/passwords", "admin", new).await.0, 204);
        let answers = lab
            .ask(json!({ "deployment": "{3}", "answer": "Control/W11/Unattend.xml" }))
            .await;
        assert_eq!(answers, ["answer:Control/W11/Unattend.xml 0/1 Example-8"]);
        let elsewhere = json!({ "file": "../passwords/x", "key": "k", "value": "v" });
        assert_eq!(lab.send("PUT", "/api/passwords", "admin", elsewhere).await.0, 404);
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn it_is_not_turned_on_before_a_pc_could_ask() {
        let mut lab = lab();
        let on = json!({ "on": true, "bootImages": true });
        let rules = lab.dir.path().join("share/Control/CustomSettings.ini");
        for (text, word) in [
            (RULES.replace("https://", "http://"), "https"),
            (
                RULES.replace("EventToken=reporter", "EventToken=other"),
                "RDT_EVENT_TOKEN",
            ),
            (RULES.replace("EventService", "Nothing"), "EventService"),
        ] {
            std::fs::write(&rules, text).unwrap();
            let (status, answer, _) = lab.send("POST", "/api/passwords", "admin", on.clone()).await;
            assert!(
                status == 409 && answer["error"].as_str().unwrap().contains(word),
                "{answer}"
            );
        }
        std::fs::write(&rules, RULES).unwrap();
        std::fs::remove_file(lab.dir.path().join("share").join(ENGINE_PART)).unwrap();
        assert_eq!(lab.send("POST", "/api/passwords", "admin", on.clone()).await.0, 409);
        std::fs::write(lab.dir.path().join("share").join(ENGINE_PART), "#").unwrap();
        lab.state.read_only = true;
        assert_eq!(lab.send("POST", "/api/passwords", "admin", on.clone()).await.0, 403);
        lab.state.read_only = false;
        assert_eq!(lab.read("Control/CustomSettings.ini"), RULES);
        lab.turn_on().await;
        // Without its store no file is saved: an edit must not lose what cannot be read.
        std::fs::remove_dir_all(lab.dir.path().join("passwords")).unwrap();
        let save = json!({ "content": "[Default]\r\n" });
        assert_eq!(
            lab.send("PUT", "/api/settings/customsettings", "admin", save).await.0,
            500
        );
        let (_, shown, _) = lab.send("GET", "/api/passwords", "admin", Value::Null).await;
        assert!(shown["enabled"] == json!(true) && !shown["problem"].as_str().unwrap().is_empty());
    }
}
