//! Certificates of secure wipes. The PC reports the start and the result, the server keeps both in
//! `Logs\WipeCertificates` for good: they prove what happened to a disk long after the deployment logs are gone.

use std::fmt::Write;
use std::path::{Path as FsPath, PathBuf};
use std::time::Duration;

use axum::body::Body;
use axum::extract::{Path, State};
use axum::http::{header, HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use axum::{Json, Router};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

use crate::finish_page::esc;
use crate::{blocking, monitor, passwords, sites, ApiError, AppState};

const MAX_RECORD: usize = 64 * 1024;
const MAX_DISKS: usize = 64;

pub(crate) fn routes() -> Router<AppState> {
    Router::new()
        .route("/", get(list))
        .route("/{id}", get(view))
        .route("/sequence", post(create_sequence))
}

/// What the engine sends (`Invoke-RdtSecureWipe`). Unknown fields are dropped.
#[derive(Default, Serialize, Deserialize)]
#[serde(default)]
struct Record {
    id: String,
    /// `started`, `erased` or `failed`.
    result: String,
    started: String,
    finished: String,
    technician: String,
    confirmed: String,
    engine: String,
    computer: Computer,
    disks: Vec<Disk>,
}

#[derive(Default, Serialize, Deserialize)]
#[serde(default, rename_all = "PascalCase")]
struct Computer {
    name: String,
    serial_number: String,
    #[serde(rename = "UUID")]
    uuid: String,
    make: String,
    model: String,
    asset_tag: String,
}

#[derive(Default, Serialize, Deserialize)]
#[serde(default, rename_all = "PascalCase")]
struct Disk {
    index: u32,
    model: String,
    serial: String,
    size: u64,
    bus: String,
    media: String,
    method: String,
    level: String,
    samples: u32,
    /// `erased`, `failed` or `not erased`.
    result: String,
    note: String,
    started: String,
    finished: String,
}

#[derive(Serialize, Deserialize)]
struct Stored {
    received: u64,
    site: String,
    record: Record,
}

fn root(share: &FsPath) -> PathBuf {
    share.join("Logs").join("WipeCertificates")
}

fn valid_id(id: &str) -> bool {
    id.len() == 32 && id.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
}

fn read(share: &FsPath, id: &str) -> Option<Stored> {
    if !valid_id(id) {
        return None;
    }
    serde_json::from_slice(&std::fs::read(root(share).join(format!("{id}.json"))).ok()?).ok()
}

#[derive(Deserialize)]
struct Report {
    #[serde(default)]
    deployment: String,
    record: Record,
}

fn store(state: &AppState, site: &str, record: Record) -> Result<Value, (u16, String)> {
    if state.read_only {
        return Err((
            403,
            "the share is read-only: the server cannot keep a certificate".into(),
        ));
    }
    if !valid_id(&record.id) || !matches!(record.result.as_str(), "started" | "erased" | "failed") {
        return Err((400, "not a valid wipe certificate".into()));
    }
    if record.disks.len() > MAX_DISKS {
        return Err((400, "too many disks".into()));
    }
    let _lock = state.finish_lock.blocking_lock();
    let share = state.share.root();
    let relative = FsPath::new("Logs/WipeCertificates").join(format!("{}.json", record.id));
    rdt_share::mutation::ensure_plain(share, &relative).map_err(|e| (500, e.to_string()))?;
    if let Some(known) = read(share, &record.id) {
        // A certificate is final. The PC may send the same one twice when it missed the answer.
        if known.record.result != "started" {
            let same = serde_json::to_value(&known.record).ok() == serde_json::to_value(&record).ok();
            return if same {
                Ok(json!({ "id": record.id }))
            } else {
                Err((409, "this certificate is final".into()))
            };
        }
        if known.record.computer.serial_number != record.computer.serial_number
            || known.record.computer.uuid != record.computer.uuid
        {
            return Err((409, "this certificate belongs to another PC".into()));
        }
    }
    let action = format!(
        "secure wipe of {} {}, by {}",
        if record.computer.serial_number.is_empty() {
            &record.computer.uuid
        } else {
            &record.computer.serial_number
        },
        record.result,
        record.technician
    );
    let action: String = action.chars().filter(|c| !c.is_control()).take(200).collect();
    let id = record.id.clone();
    let stored = Stored {
        received: monitor::now(),
        site: site.into(),
        record,
    };
    let bytes = serde_json::to_vec_pretty(&stored).map_err(|e| (500, e.to_string()))?;
    crate::share::write_atomic(&share.join(relative), &bytes).map_err(|e| (500, e.to_string()))?;
    sites::note(state, site, &action);
    Ok(json!({ "id": id }))
}

/// A certificate that came by way of a site agent. Blocks.
pub(crate) fn take(state: &AppState, site: &str, body: Value) -> Result<Value, (u16, String)> {
    let report: Report = serde_json::from_value(body).map_err(|e| (400, e.to_string()))?;
    if state.read_only {
        // It passes: the agent keeps the certificate and sends it again.
        return Err((503, "the share is read-only".into()));
    }
    store(state, site, report.record)
}

pub(crate) async fn pc(State(state): State<AppState>, headers: HeaderMap, body: Body) -> Response {
    let Ok(bytes) = axum::body::to_bytes(body, MAX_RECORD).await else {
        return StatusCode::PAYLOAD_TOO_LARGE.into_response();
    };
    let Ok(report) = serde_json::from_slice::<Report>(&bytes) else {
        return StatusCode::BAD_REQUEST.into_response();
    };
    if let Err(status) = passwords::proven(&state, &headers, "wipe", &report.deployment) {
        tokio::time::sleep(Duration::from_secs(1)).await;
        return status.into_response();
    }
    let reply = blocking(move || {
        store(&state, "", report.record).map_err(|(status, message)| {
            ApiError::new(
                StatusCode::from_u16(status).unwrap_or(StatusCode::INTERNAL_SERVER_ERROR),
                message,
            )
        })
    })
    .await;
    match reply {
        Ok(reply) => Json(reply).into_response(),
        Err(error) => error.into_response(),
    }
}

async fn list(State(state): State<AppState>) -> Result<Json<Vec<Value>>, ApiError> {
    blocking(move || {
        let share = state.share.root();
        let entries = std::fs::read_dir(root(share)).into_iter().flatten().flatten();
        let mut found: Vec<Stored> = entries
            .filter_map(|entry| read(share, entry.file_name().to_string_lossy().strip_suffix(".json")?))
            .collect();
        found.sort_by_key(|stored| std::cmp::Reverse(stored.received));
        Ok(Json(
            found
                .into_iter()
                .map(|stored| {
                    let record = &stored.record;
                    json!({
                        "id": record.id, "received": stored.received, "site": stored.site, "result": record.result,
                        "serialNumber": record.computer.serial_number, "computer": record.computer.name,
                        "model": format!("{} {}", record.computer.make, record.computer.model).trim(),
                        "technician": record.technician,
                        "disks": record.disks.iter().map(|d| json!({ "serial": d.serial, "result": d.result, "method": d.method })).collect::<Vec<_>>(),
                    })
                })
                .collect(),
        ))
    })
    .await
}

const STYLE: &str = "body{font:14px 'Segoe UI',system-ui,sans-serif;color:#111;background:#fff;max-width:900px;margin:32px auto;padding:0 24px}\
h1{font-size:24px;margin:0 0 4px}h2{font-size:16px;margin:24px 0 8px}.muted{color:#555}\
table{width:100%;border-collapse:collapse}th,td{text-align:left;vertical-align:top;padding:6px 8px;border:1px solid #bbb;overflow-wrap:anywhere}\
th{background:#f2f2f2;font-weight:600}.facts th{width:220px}.result{font-size:18px;font-weight:600;margin:16px 0;padding:10px 14px;border:2px solid #1a7f37}\
.result.bad{border-color:#b42318}.sign{display:flex;gap:48px;margin-top:56px}.sign div{flex:1;border-top:1px solid #111;padding-top:6px}\
@media print{body{margin:0;max-width:none}tr{break-inside:avoid}}";

fn render(stored: &Stored) -> String {
    let record = &stored.record;
    let (result, bad) = match record.result.as_str() {
        "erased" => ("All internal disks were erased", false),
        "failed" => ("Not all disks were erased. Destroy the failed ones physically.", true),
        _ => ("Not finished: the PC reported the start and no result", true),
    };
    let mut html = format!(
        "<!DOCTYPE html><html lang=\"en\"><head><meta charset=\"utf-8\"><title>Wipe certificate {id}</title><style>{STYLE}</style></head><body>\
         <h1>Certificate of data erasure</h1><div class=\"muted\">{id}</div><div class=\"result{kind}\">{result}</div><table class=\"facts\">",
        id = esc(&record.id),
        kind = if bad { " bad" } else { "" },
    );
    let computer = &record.computer;
    for (name, value) in [
        ("Serial number of the PC", &computer.serial_number),
        ("Computer name", &computer.name),
        ("Make and model", &format!("{} {}", computer.make, computer.model)),
        ("UUID", &computer.uuid),
        ("Asset tag", &computer.asset_tag),
        ("Started", &record.started),
        ("Finished", &record.finished),
        ("Technician", &record.technician),
        ("Confirmed by typing", &record.confirmed),
        ("Site", &stored.site),
        ("Software", &format!("RDT {}", record.engine)),
    ] {
        if !value.trim().is_empty() {
            let _ = write!(html, "<tr><th>{name}</th><td>{}</td></tr>", esc(value.trim()));
        }
    }
    html.push_str("</table><h2>Disks</h2><table><tr><th>Disk</th><th>Serial number</th><th>Size</th><th>Method</th><th>Checked</th><th>Result</th></tr>");
    for disk in &record.disks {
        let method = match disk.level.as_str() {
            "" => disk.method.clone(),
            level => format!("{} (NIST SP 800-88: {level})", disk.method),
        };
        let checked = if disk.samples > 0 {
            format!("{} samples read, no old data", disk.samples)
        } else {
            String::new()
        };
        let note = if disk.note.is_empty() {
            String::new()
        } else {
            format!("<br><span class=\"muted\">{}</span>", esc(&disk.note))
        };
        let _ = write!(
            html,
            "<tr><td>{} {}<br><span class=\"muted\">{} {}</span></td><td>{}</td><td>{:.0} GB</td><td>{}</td><td>{}</td><td>{}{note}</td></tr>",
            disk.index,
            esc(&disk.model),
            esc(&disk.bus),
            esc(&disk.media),
            esc(if disk.serial.is_empty() { "unknown" } else { &disk.serial }),
            disk.size as f64 / 1e9,
            esc(&method),
            checked,
            esc(&disk.result),
        );
    }
    html.push_str("</table><p class=\"muted\">The PC read samples at the start, the end and random places of each disk after erasing it. \
        They cannot prove that no sector was missed. Areas the disk hides from the PC are erased only by its own erase command, not by overwriting.</p>\
        <div class=\"sign\"><div>Date and signature of the technician</div><div>Date and signature of the owner</div></div></body></html>");
    html
}

/// The certificate as a page to print or to save as PDF.
async fn view(State(state): State<AppState>, Path(id): Path<String>) -> Result<Response, ApiError> {
    blocking(move || {
        let stored = read(state.share.root(), &id)
            .ok_or_else(|| ApiError::new(StatusCode::NOT_FOUND, "certificate not found"))?;
        Ok((
            [
                (header::CONTENT_TYPE, "text/html; charset=utf-8"),
                (header::CACHE_CONTROL, "no-store"),
            ],
            render(&stored),
        )
            .into_response())
    })
    .await
}

/// The sequence that PCs need to offer a wipe.
async fn create_sequence(State(state): State<AppState>) -> Result<(StatusCode, Json<Value>), ApiError> {
    let lock = state.writable().await?;
    blocking(move || {
        let _lock = lock;
        let id = state.share.create_wipe_sequence()?;
        Ok((StatusCode::CREATED, Json(json!({ "id": id }))))
    })
    .await
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{router, share::Share};
    use axum::http::Request;
    use rdt_agent::util::deployment_token;
    use tower::ServiceExt;

    fn record(id: &str, result: &str) -> Value {
        json!({ "id": id, "result": result, "started": "2026-01-01 10:00:00Z", "technician": "Alex <b>", "confirmed": "S-1", "engine": "1",
            "computer": { "SerialNumber": "S-1", "UUID": "U-1", "Make": "Example", "Model": "One" },
            "disks": [{ "Index": 0, "Model": "Disk <script>", "Serial": "D-1", "Size": 512000000000u64, "Bus": "NVMe", "Method": "NVMe sanitize, crypto erase", "Level": "Purge", "Samples": 256, "Result": "erased" }] })
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn a_certificate_arrives_once_and_stays_as_it_is() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(dir.path().join("Control")).unwrap();
        let mut state = AppState::new(Share::new(dir.path()).unwrap(), Some("admin".into()), false)
            .with_tech_token(Some("tech".into()));
        state.event_token = Some("reporter".into());
        let app = router(state.clone());
        let send = |app: Router, method: &str, path: &str, token: String, body: Value| {
            let request = Request::builder()
                .method(method)
                .uri(path)
                .header("content-type", "application/json")
                .header("authorization", format!("Bearer {token}"))
                .body(Body::from(body.to_string()))
                .unwrap();
            async move {
                let response = app.oneshot(request).await.unwrap();
                let status = response.status().as_u16();
                let bytes = axum::body::to_bytes(response.into_body(), usize::MAX).await.unwrap();
                (status, String::from_utf8(bytes.to_vec()).unwrap())
            }
        };
        let id = "a".repeat(32);
        let post = |app: Router, record: Value| {
            let token = deployment_token("reporter", "wipe", "{1}");
            send(
                app,
                "POST",
                "/events/wipe",
                token,
                json!({ "deployment": "{1}", "record": record }),
            )
        };
        assert_eq!(
            send(
                app.clone(),
                "POST",
                "/events/wipe",
                "reporter".into(),
                json!({ "deployment": "{1}", "record": record(&id, "started") })
            )
            .await
            .0,
            401
        );
        assert_eq!(post(app.clone(), record("../../x", "erased")).await.0, 400);
        assert_eq!(post(app.clone(), record(&id, "started")).await.0, 200);
        let mut other = record(&id, "erased");
        other["computer"]["SerialNumber"] = json!("S-2");
        assert_eq!(
            post(app.clone(), other.clone()).await.0,
            409,
            "another PC cannot finish it"
        );
        assert_eq!(post(app.clone(), record(&id, "erased")).await.0, 200);
        assert_eq!(
            post(app.clone(), record(&id, "erased")).await.0,
            200,
            "the same one again is no error"
        );
        assert_eq!(
            post(app.clone(), record(&id, "failed")).await.0,
            409,
            "a certificate does not change"
        );

        let (_, list) = send(app.clone(), "GET", "/api/wipes", "tech".into(), Value::Null).await;
        assert!(list.contains("\"serialNumber\":\"S-1\"") && list.contains("\"result\":\"erased\""));
        let (status, page) = send(
            app.clone(),
            "GET",
            &format!("/api/wipes/{id}"),
            "tech".into(),
            Value::Null,
        )
        .await;
        assert!(
            status == 200
                && page.contains("D-1")
                && page.contains("512 GB")
                && page.contains("NIST SP 800-88: Purge")
                && page.contains("256 samples")
        );
        assert!(!page.contains("<script") && !page.contains("Alex <b>") && page.contains("Disk &lt;script&gt;"));
        assert_eq!(
            send(app.clone(), "GET", "/api/wipes/..%2Faudit", "admin".into(), Value::Null)
                .await
                .0,
            404
        );
        // The purge of finish summaries leaves it alone.
        crate::finish::purge(dir.path(), u64::MAX / 2, 1);
        assert_eq!(
            send(
                app.clone(),
                "GET",
                &format!("/api/wipes/{id}"),
                "admin".into(),
                Value::Null
            )
            .await
            .0,
            200
        );

        assert_eq!(
            send(app.clone(), "POST", "/api/wipes/sequence", "tech".into(), Value::Null)
                .await
                .0,
            403
        );
        let (status, made) = send(app.clone(), "POST", "/api/wipes/sequence", "admin".into(), Value::Null).await;
        assert_eq!((status, made.as_str()), (201, "{\"id\":\"SECURE-WIPE\"}"));
        assert_eq!(
            send(app.clone(), "POST", "/api/wipes/sequence", "admin".into(), Value::Null)
                .await
                .0,
            409
        );
        let (_, sequence) = send(
            app.clone(),
            "GET",
            "/api/task-sequences/SECURE-WIPE",
            "admin".into(),
            Value::Null,
        )
        .await;
        let sequence: Value = serde_json::from_str(&sequence).unwrap();
        assert_eq!(
            (
                &sequence["steps"][0]["kind"],
                sequence["steps"].as_array().unwrap().len()
            ),
            (&json!("wipe"), 1)
        );
        let mixed = sequence["xml"].as_str().unwrap().replace(
            "</sequence>",
            "<step type=\"BDD_InstallOS\" name=\"Apply\"><action>x</action></step></sequence>",
        );
        let (status, why) = send(
            app,
            "PUT",
            "/api/task-sequences/SECURE-WIPE/xml",
            "admin".into(),
            json!({ "xml": mixed }),
        )
        .await;
        assert!(status == 400 && why.contains("secure wipe"), "{why}");

        state.read_only = true;
        let by_agent = json!({ "record": record(&"b".repeat(32), "started") });
        assert_eq!(take(&state, "Branch", by_agent).unwrap_err().0, 503);
        assert_eq!(post(router(state), record(&"b".repeat(32), "started")).await.0, 403);
    }
}
