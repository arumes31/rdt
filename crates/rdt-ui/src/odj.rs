//! Offline domain join: `djoin` prepares a computer account here, the PC takes it once, and it is deleted.
//!
//! The prepared data is a secret like the password of the computer account. It lies in a folder of its
//! own beside the stores of `passwords.rs`, never on the share, and no answer to the console has it.

use std::path::{Path as FsPath, PathBuf};
use std::process::Command;
use std::sync::Mutex;
use std::time::Duration;

use axum::body::Body;
use axum::extract::{Path, State};
use axum::http::{header, HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::routing::{delete, get, post};
use axum::{Json, Router};
use rdt_share::mutation::write_atomic;
use rdt_share::passwords::private_dir_outside;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

use crate::{blocking, monitor, passwords, shares, sites, ApiError, AppState};

/// A join a PC took but never confirmed goes after this time.
const TAKEN: u64 = 24 * 3600;
/// `djoin` writes a few kilobytes. With certificates and policies it can be more.
const MAX_DATA: usize = 512 * 1024;
const MAX_ASK: usize = 16 * 1024;

/// Serializes take, done and prepare: a join goes to one PC only.
static STORE: Mutex<()> = Mutex::new(());

pub(crate) fn routes() -> Router<AppState> {
    Router::new()
        .route("/", get(list).post(provision))
        .route("/upload", post(upload))
        .route("/{computer}", delete(remove))
}

#[derive(Serialize, Deserialize)]
struct Prepared {
    computer: String,
    domain: String,
    created: u64,
    data: String,
    #[serde(default)]
    taken: u64,
    /// The PC that took it.
    #[serde(default)]
    pc: String,
}

fn bad(message: impl Into<String>) -> ApiError {
    ApiError::new(StatusCode::BAD_REQUEST, message)
}

fn failed(error: std::io::Error) -> ApiError {
    ApiError::new(StatusCode::INTERNAL_SERVER_ERROR, error.to_string())
}

/// A NetBIOS computer name. It also names the file, so nothing else gets through.
fn computer_name(name: &str) -> Result<String, String> {
    let name = name.trim().to_ascii_uppercase();
    let fits = (1..=15).contains(&name.len()) && name.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-');
    if fits && !name.starts_with('-') && !name.bytes().all(|b| b.is_ascii_digit()) {
        Ok(name)
    } else {
        Err("a computer name has at most 15 letters, digits and hyphens, and is not only digits".into())
    }
}

/// The folder of this share. Several shares of one server can have a PC of the same name.
fn folder(state: &AppState) -> PathBuf {
    let share = rdt_agent::util::sha256(state.share.root().to_string_lossy().to_lowercase().as_bytes());
    state.share.password_folder().join("join").join(&share[..16])
}

fn read(folder: &FsPath, computer: &str) -> std::io::Result<Option<Prepared>> {
    match std::fs::read(folder.join(format!("{computer}.json"))) {
        Ok(bytes) => Ok(Some(serde_json::from_slice(&bytes)?)),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(error) => Err(error),
    }
}

fn write(folder: &FsPath, prepared: &Prepared) -> std::io::Result<()> {
    write_atomic(
        &folder.join(format!("{}.json", prepared.computer)),
        &serde_json::to_vec(prepared)?,
    )
}

/// The joins a PC took and never confirmed go after a day, also when nobody opens the page.
pub(crate) async fn purge(state: &AppState) {
    let folder = folder(state);
    let _ = tokio::task::spawn_blocking(move || {
        let _store = STORE.lock().unwrap_or_else(|e| e.into_inner());
        if let Err(error) = all(&folder) {
            eprintln!("WARN offline domain join: {error}");
        }
    })
    .await;
}

/// All prepared joins, without those a PC took and never confirmed. A broken file does not hide the others.
fn all(folder: &FsPath) -> std::io::Result<Vec<Prepared>> {
    let mut found = Vec::new();
    let entries = match std::fs::read_dir(folder) {
        Ok(entries) => entries,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(found),
        Err(error) => return Err(error),
    };
    for entry in entries {
        let path = entry?.path();
        if path.extension().is_none_or(|ext| ext != "json") {
            continue;
        }
        let read = || -> std::io::Result<Prepared> { Ok(serde_json::from_slice(&std::fs::read(&path)?)?) };
        let prepared = match read() {
            Ok(prepared) => prepared,
            Err(error) => {
                eprintln!("WARN offline domain join: {}: {error}", path.display());
                continue;
            }
        };
        if prepared.taken > 0 && monitor::now().saturating_sub(prepared.taken) > TAKEN {
            std::fs::remove_file(&path)?;
        } else {
            found.push(prepared);
        }
    }
    found.sort_by(|a, b| a.computer.cmp(&b.computer));
    Ok(found)
}

async fn list(State(state): State<AppState>) -> Result<Json<Value>, ApiError> {
    blocking(move || {
        let _store = STORE.lock().unwrap_or_else(|e| e.into_inner());
        let list: Vec<Value> = all(&folder(&state))
            .map_err(failed)?
            .iter()
            .map(|p| json!({ "computer": p.computer, "domain": p.domain, "created": p.created, "taken": p.taken }))
            .collect();
        Ok(Json(json!({ "canProvision": cfg!(windows), "prepared": list })))
    })
    .await
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Provision {
    computer: String,
    domain: String,
    #[serde(default)]
    ou: String,
    /// The account exists and gets a new password. The PC that uses it now loses its domain.
    #[serde(default)]
    reuse: bool,
}

/// What `djoin` is started with. Every value is an argument of its own and cannot become an option.
fn provision_arguments(input: &Provision, file: &FsPath) -> Result<Vec<String>, String> {
    let computer = computer_name(&input.computer)?;
    let domain = input.domain.trim();
    let part = |part: &str| {
        !part.is_empty() && part.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-') && !part.starts_with('-')
    };
    if domain.len() > 255 || !domain.split('.').all(part) {
        return Err("enter the DNS name of the domain, such as corp.example.com".into());
    }
    let mut arguments = vec![
        "/provision".into(),
        "/domain".into(),
        domain.into(),
        "/machine".into(),
        computer,
    ];
    let ou = input.ou.trim();
    if !ou.is_empty() {
        if !ou.to_ascii_uppercase().starts_with("OU=") && !ou.to_ascii_uppercase().starts_with("CN=")
            || ou.contains(['"', '\r', '\n'])
            || ou.len() > 1024
        {
            return Err(
                "the organizational unit is a distinguished name, such as OU=PCs,DC=corp,DC=example,DC=com".into(),
            );
        }
        arguments.extend(["/machineou".into(), ou.into()]);
    }
    if input.reuse {
        arguments.push("/reuse".into());
    }
    arguments.extend(["/savefile".into(), file.to_string_lossy().into_owned()]);
    Ok(arguments)
}

/// The base64 text of a `djoin` file, which is UTF-16 with a byte order mark and a zero at the end.
fn join_data(bytes: Vec<u8>) -> Result<String, String> {
    if bytes.len() > MAX_DATA {
        return Err("the file is too large for an offline domain join".into());
    }
    let text = rdt_share::settings::decode_text(bytes).map_err(|_| "this is no file of djoin")?;
    let text: String = text
        .chars()
        .filter(|c| !c.is_whitespace() && *c != '\0' && *c != '\u{feff}')
        .collect();
    let base64 = |b: u8| b.is_ascii_alphanumeric() || b"+/=".contains(&b);
    if text.len() < 40 || !text.len().is_multiple_of(4) || !text.bytes().all(base64) {
        return Err("this is no file of djoin".into());
    }
    Ok(text)
}

fn save(state: &AppState, computer: String, domain: String, data: String) -> Result<(), ApiError> {
    let folder = folder(state);
    // Each level gets its protection when it is made.
    let shares = shares::folders(state);
    private_dir_outside(state.share.password_folder(), &shares).map_err(failed)?;
    private_dir_outside(&folder, &shares).map_err(failed)?;
    let _store = STORE.lock().unwrap_or_else(|e| e.into_inner());
    let prepared = Prepared {
        computer,
        domain,
        created: monitor::now(),
        data,
        taken: 0,
        pc: String::new(),
    };
    write(&folder, &prepared).map_err(failed)
}

async fn provision(State(state): State<AppState>, Json(input): Json<Provision>) -> Result<StatusCode, ApiError> {
    state.check_writable()?;
    blocking(move || {
        let computer = computer_name(&input.computer).map_err(bad)?;
        let folder = state.share.password_folder().to_path_buf();
        private_dir_outside(&folder, &shares::folders(&state)).map_err(failed)?;
        let file = folder.join(format!("djoin-{}.tmp", uuid::Uuid::new_v4().simple()));
        let arguments = provision_arguments(&input, &file).map_err(bad)?;
        if !cfg!(windows) {
            return Err(ApiError::new(
                StatusCode::CONFLICT,
                "djoin runs on Windows only: run it on a PC of the domain and upload its file here",
            ));
        }
        let output = Command::new("djoin.exe").args(&arguments).output();
        let data = std::fs::read(&file);
        let _ = std::fs::remove_file(&file);
        let output = output.map_err(|e| ApiError::new(StatusCode::BAD_GATEWAY, format!("cannot start djoin: {e}")))?;
        if !output.status.success() {
            let said = String::from_utf8_lossy(&output.stdout);
            let why: Vec<&str> = said.lines().map(str::trim).filter(|line| !line.is_empty()).collect();
            let why = why[why.len().saturating_sub(3)..].join(" ");
            return Err(ApiError::new(
                StatusCode::BAD_GATEWAY,
                format!("djoin could not create the account, with the rights of the server's own account: {why}"),
            ));
        }
        let data = join_data(data.map_err(failed)?).map_err(|e| ApiError::new(StatusCode::BAD_GATEWAY, e))?;
        save(&state, computer, input.domain.trim().to_string(), data)?;
        Ok(StatusCode::NO_CONTENT)
    })
    .await
}

#[derive(Deserialize)]
struct Upload {
    computer: String,
    #[serde(default)]
    domain: String,
    /// The text of the file.
    data: String,
}

async fn upload(State(state): State<AppState>, Json(input): Json<Upload>) -> Result<StatusCode, ApiError> {
    state.check_writable()?;
    blocking(move || {
        let computer = computer_name(&input.computer).map_err(bad)?;
        let data = join_data(input.data.into_bytes()).map_err(bad)?;
        save(&state, computer, input.domain.trim().chars().take(255).collect(), data)?;
        Ok(StatusCode::NO_CONTENT)
    })
    .await
}

async fn remove(State(state): State<AppState>, Path(computer): Path<String>) -> Result<StatusCode, ApiError> {
    state.check_writable()?;
    blocking(move || {
        let computer = computer_name(&computer).map_err(bad)?;
        let _store = STORE.lock().unwrap_or_else(|e| e.into_inner());
        match std::fs::remove_file(folder(&state).join(format!("{computer}.json"))) {
            Ok(()) => Ok(StatusCode::NO_CONTENT),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => Err(ApiError::new(
                StatusCode::NOT_FOUND,
                format!("nothing is prepared for {computer}"),
            )),
            Err(error) => Err(failed(error)),
        }
    })
    .await
}

// ----- the PCs --------------------------------------------------------------------

#[derive(Default, Deserialize)]
#[serde(default)]
struct Ask {
    deployment: String,
    /// The same for a PC that comes by way of its site.
    #[serde(rename = "uniqueID")]
    unique_id: String,
    computer: String,
    /// UUID and serial number: a second try of the same PC gets the join again.
    pc: String,
    step: String,
}

fn answer(state: &AppState, site: &str, ask: &Ask) -> Result<Value, (u16, String)> {
    let internal = |error: std::io::Error| {
        eprintln!("rdt: offline domain join: {error}");
        (
            500,
            "the server cannot read its prepared joins: see its log".to_string(),
        )
    };
    let computer = computer_name(&ask.computer).map_err(|e| (400, e))?;
    let folder = folder(state);
    let _store = STORE.lock().unwrap_or_else(|e| e.into_inner());
    all(&folder).map_err(internal)?; // Drops what is too old.
    let deployment = if ask.deployment.is_empty() {
        &ask.unique_id
    } else {
        &ask.deployment
    };
    let pc = if ask.pc.trim().is_empty() { deployment } else { &ask.pc };
    let missing = || {
        let text = format!("no offline domain join is prepared for {computer}. Prepare it in the console under Machines, Offline domain join");
        (404, text)
    };
    let mut prepared = read(&folder, &computer).map_err(internal)?.ok_or_else(missing)?;
    if prepared.taken > 0 && !rdt_agent::util::same_secret(&prepared.pc, pc) {
        return Err((
            409,
            format!("the offline domain join of {computer} went to another PC already. Prepare a new one"),
        ));
    }
    if ask.step == "done" {
        std::fs::remove_file(folder.join(format!("{computer}.json"))).map_err(internal)?;
        sites::note(
            state,
            site,
            &format!("{computer} used its offline domain join, which is deleted now"),
        );
        return Ok(json!({}));
    }
    prepared.taken = monitor::now();
    prepared.pc = pc.clone();
    write(&folder, &prepared).map_err(internal)?;
    sites::note(state, site, &format!("{computer} took its offline domain join"));
    Ok(json!({ "data": prepared.data, "domain": prepared.domain }))
}

/// A PC at a site asks by way of its agent. Blocks.
pub(crate) fn take(state: &AppState, site: &str, body: Value) -> Result<Value, (u16, String)> {
    let ask: Ask = serde_json::from_value(body).map_err(|e| (400, e.to_string()))?;
    answer(state, site, &ask)
}

pub(crate) async fn pc(State(state): State<AppState>, headers: HeaderMap, body: Body) -> Response {
    let Ok(bytes) = axum::body::to_bytes(body, MAX_ASK).await else {
        return StatusCode::PAYLOAD_TOO_LARGE.into_response();
    };
    let Ok(ask) = serde_json::from_slice::<Ask>(&bytes) else {
        return StatusCode::BAD_REQUEST.into_response();
    };
    if let Err(status) = passwords::proven(&state, &headers, "offline-join", &ask.deployment) {
        tokio::time::sleep(Duration::from_secs(1)).await;
        return status.into_response();
    }
    let reply = blocking(move || {
        answer(&state, "", &ask).map_err(|(status, message)| {
            ApiError::new(
                StatusCode::from_u16(status).unwrap_or(StatusCode::INTERNAL_SERVER_ERROR),
                message,
            )
        })
    })
    .await;
    match reply {
        Ok(reply) => ([(header::CACHE_CONTROL, "no-store")], Json(reply)).into_response(),
        Err(error) => error.into_response(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{router, share::Share};
    use axum::http::Request;
    use rdt_agent::util::deployment_token;
    use tower::ServiceExt;

    fn input(computer: &str, domain: &str, ou: &str, reuse: bool) -> Provision {
        Provision {
            computer: computer.into(),
            domain: domain.into(),
            ou: ou.into(),
            reuse,
        }
    }

    #[test]
    fn djoin_gets_plain_arguments_only() {
        let file = FsPath::new("x.tmp");
        let arguments = provision_arguments(&input("pc-1", "corp.example.com", "OU=PCs,DC=corp", true), file).unwrap();
        assert_eq!(
            arguments,
            [
                "/provision",
                "/domain",
                "corp.example.com",
                "/machine",
                "PC-1",
                "/machineou",
                "OU=PCs,DC=corp",
                "/reuse",
                "/savefile",
                "x.tmp"
            ]
        );
        assert!(!provision_arguments(&input("PC-1", "example.com", "", false), file)
            .unwrap()
            .contains(&"/reuse".to_string()));
        for (computer, domain, ou) in [
            ("PC-1", "/dcname", ""),
            ("PC-1", "a b", ""),
            ("PC-1", "", ""),
            ("/machine", "example.com", ""),
            ("A-NAME-OF-16-CHAR", "example.com", ""),
            ("../../x", "example.com", ""),
            ("PC-1", "example.com", "/reuse"),
            ("PC-1", "example.com", "OU=a\"b"),
        ] {
            assert!(
                provision_arguments(&input(computer, domain, ou, false), file).is_err(),
                "{computer} {domain} {ou}"
            );
        }
    }

    #[test]
    fn the_file_of_djoin_is_read_in_its_encoding() {
        let text = "QUJD".repeat(20);
        let file: Vec<u8> = [0xFF, 0xFE]
            .into_iter()
            .chain(format!("{text}\0").encode_utf16().flat_map(u16::to_le_bytes))
            .collect();
        assert_eq!(join_data(file).unwrap(), text);
        assert_eq!(join_data(format!("{text}\r\n").into_bytes()).unwrap(), text);
        assert!(join_data(b"<html>".to_vec()).is_err() && join_data(vec![b'A'; MAX_DATA + 4]).is_err());
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn a_join_goes_to_one_pc_and_is_deleted_after_its_use() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(dir.path().join("share/Control")).unwrap();
        let share = Share::new(&dir.path().join("share"))
            .unwrap()
            .with_password_folder(dir.path().join("passwords"));
        let mut state = AppState::new(share, Some("admin".into()), false).with_tech_token(Some("tech".into()));
        state.event_token = Some("reporter".into());
        let app = router(state.clone());
        let send = |method: &str, path: &str, token: String, body: Value| {
            let request = Request::builder()
                .method(method)
                .uri(path)
                .header("content-type", "application/json")
                .header("authorization", format!("Bearer {token}"))
                .body(Body::from(body.to_string()))
                .unwrap();
            let app = app.clone();
            async move {
                let response = app.oneshot(request).await.unwrap();
                let status = response.status().as_u16();
                let bytes = axum::body::to_bytes(response.into_body(), usize::MAX).await.unwrap();
                (status, serde_json::from_slice::<Value>(&bytes).unwrap_or(Value::Null))
            }
        };
        let data = "QUJD".repeat(20);
        let new = json!({ "computer": "pc-1", "domain": "example.com", "data": data });
        assert_eq!(
            send("POST", "/api/domain-join/upload", "tech".into(), new.clone())
                .await
                .0,
            403
        );
        assert_eq!(
            send(
                "POST",
                "/api/domain-join/upload",
                "admin".into(),
                json!({ "computer": "pc-1", "data": "x" })
            )
            .await
            .0,
            400
        );
        assert_eq!(
            send("POST", "/api/domain-join/upload", "admin".into(), new.clone())
                .await
                .0,
            204
        );
        let (_, list) = send("GET", "/api/domain-join", "tech".into(), Value::Null).await;
        assert_eq!(
            (&list["prepared"][0]["computer"], &list["prepared"][0]["taken"]),
            (&json!("PC-1"), &json!(0))
        );
        assert!(!list.to_string().contains(&data));

        let ask = |deployment: &str, pc: &str, step: &str| {
            let token = deployment_token("reporter", "offline-join", deployment);
            send(
                "POST",
                "/events/offline-join",
                token,
                json!({ "deployment": deployment, "computer": "PC-1", "pc": pc, "step": step }),
            )
        };
        let wrong = send(
            "POST",
            "/events/offline-join",
            "reporter".into(),
            json!({ "deployment": "{1}", "computer": "PC-1" }),
        )
        .await;
        assert_eq!(wrong.0, 401);
        let (status, got) = ask("{1}", "U-1|S-1", "take").await;
        assert_eq!(
            (status, &got["data"], &got["domain"]),
            (200, &json!(data), &json!("example.com"))
        );
        // The same PC tries again after an error. Another PC of the same name gets nothing, and cannot delete it.
        assert_eq!(ask("{2}", "U-1|S-1", "take").await.0, 200);
        assert_eq!(ask("{3}", "U-9|S-9", "take").await.0, 409);
        assert_eq!(ask("{3}", "U-9|S-9", "done").await.0, 409);
        assert_eq!(ask("{2}", "U-1|S-1", "done").await.0, 200);
        let (status, gone) = ask("{2}", "U-1|S-1", "take").await;
        assert!(status == 404 && gone["error"].as_str().unwrap().contains("PC-1"));

        // Taken and never confirmed: it goes after a day.
        assert_eq!(
            send("POST", "/api/domain-join/upload", "admin".into(), new).await.0,
            204
        );
        let mut old = read(&folder(&state), "PC-1").unwrap().unwrap();
        old.taken = monitor::now() - TAKEN - 1;
        write(&folder(&state), &old).unwrap();
        // The hourly task does it, and a broken file stops neither that nor the page.
        std::fs::write(folder(&state).join("BROKEN.json"), "{").unwrap();
        purge(&state).await;
        assert!(read(&folder(&state), "PC-1").unwrap().is_none());
        assert_eq!(
            send("GET", "/api/domain-join", "admin".into(), Value::Null).await,
            (200, json!({ "canProvision": cfg!(windows), "prepared": [] }))
        );
        assert_eq!(
            send("DELETE", "/api/domain-join/PC-1", "admin".into(), Value::Null)
                .await
                .0,
            404
        );
        let audit = std::fs::read_to_string(dir.path().join("share/Logs/audit-pcs.jsonl")).unwrap();
        assert!(audit.contains("PC-1 took its offline domain join") && !audit.contains(&data));
    }
}
