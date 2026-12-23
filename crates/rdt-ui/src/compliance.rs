//! Results of the compliance check at the end of deployments, from the finish summaries.

use axum::extract::State;
use axum::http::header;
use axum::response::{IntoResponse, Response};
use axum::Json;
use serde_json::{json, Value};

use crate::{blocking, finish, ApiError, AppState};

fn text<'a>(value: &'a Value, name: &str) -> &'a str {
    value[name].as_str().unwrap_or("")
}

/// Every kept deployment that ran the check, newest first.
fn collect(state: &AppState) -> Vec<Value> {
    finish::newest(state)
        .into_iter()
        .filter_map(|(id, stored)| {
            let (received, summary) = (stored.received, stored.summary);
            let checks = summary["Compliance"].as_array().filter(|list| !list.is_empty())?;
            let count = |result: &str| checks.iter().filter(|check| text(check, "Result") == result).count();
            let checks: Vec<Value> = checks
                .iter()
                .map(|c| json!({ "check": text(c, "Check"), "result": text(c, "Result"), "wanted": text(c, "Wanted"), "found": text(c, "Found") }))
                .collect();
            Some(json!({
                "id": id,
                "received": received,
                "computerName": text(&summary, "ComputerName"),
                "site": text(&summary, "Site"),
                "taskSequence": text(&summary, "TaskSequence"),
                "passed": count("passed"),
                "failed": count("failed"),
                "checks": checks,
            }))
        })
        .collect()
}

pub(crate) async fn list(State(state): State<AppState>) -> Result<Json<Vec<Value>>, ApiError> {
    blocking(move || Ok(Json(collect(&state)))).await
}

/// A PC chooses some of these values: a leading = + - @ must not become a formula.
fn cell(value: &str) -> String {
    let guard = value.starts_with(['=', '+', '-', '@', '\t', '\r']);
    let value = format!("{}{value}", if guard { "'" } else { "" });
    match value.contains([',', '"', '\r', '\n']) {
        true => format!("\"{}\"", value.replace('"', "\"\"")),
        false => value,
    }
}

/// One line per PC and check.
pub(crate) async fn csv(State(state): State<AppState>) -> Result<Response, ApiError> {
    blocking(move || {
        let mut out = String::from("\u{feff}Received,ComputerName,Site,TaskSequence,Check,Result,Wanted,Found\r\n");
        for pc in collect(&state) {
            for check in pc["checks"].as_array().into_iter().flatten() {
                let received = pc["received"].as_u64().unwrap_or(0).to_string();
                let fields = [
                    received.as_str(),
                    text(&pc, "computerName"),
                    text(&pc, "site"),
                    text(&pc, "taskSequence"),
                    text(check, "check"),
                    text(check, "result"),
                    text(check, "wanted"),
                    text(check, "found"),
                ];
                out.push_str(&fields.map(cell).join(","));
                out.push_str("\r\n");
            }
        }
        Ok((
            [
                (header::CONTENT_TYPE, "text/csv; charset=utf-8"),
                (
                    header::CONTENT_DISPOSITION,
                    "attachment; filename=\"rdt-compliance.csv\"",
                ),
                (header::CACHE_CONTROL, "no-store"),
            ],
            out,
        )
            .into_response())
    })
    .await
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{router, share::Share};
    use axum::body::Body;
    use axum::http::Request;
    use tower::ServiceExt;

    #[tokio::test]
    async fn results_show_in_the_list_the_csv_and_the_finish_page() {
        let dir = tempfile::tempdir().unwrap();
        let mut state = AppState::new(Share::new(dir.path()).unwrap(), Some("admin".into()), false);
        state.event_token = Some("reporter".into());
        let send = |method: &str, path: String, token: &str, body: Value| {
            let request = Request::builder()
                .method(method)
                .uri(path)
                .header("authorization", format!("Bearer {token}"))
                .body(Body::from(body.to_string()))
                .unwrap();
            let app = router(state.clone());
            async move {
                let bytes = axum::body::to_bytes(app.oneshot(request).await.unwrap().into_body(), usize::MAX)
                    .await
                    .unwrap();
                String::from_utf8(bytes.to_vec()).unwrap()
            }
        };
        let checks = json!([{ "Check": "TPM", "Result": "failed", "Wanted": "2.0 or newer", "Found": "No active TPM <b>" }, { "Check": "Firewall", "Result": "passed", "Wanted": "On, always", "Found": "On" }]);
        let summary =
            json!({ "summary": { "ComputerName": "=PC-1", "Result": "Success", "Compliance": checks }, "log": "" });
        let made: Value =
            serde_json::from_str(&send("POST", "/events/summary".into(), "reporter", summary).await).unwrap();
        send(
            "POST",
            "/events/summary".into(),
            "reporter",
            json!({ "summary": { "ComputerName": "PC-2", "Compliance": [] } }),
        )
        .await;
        let list: Value =
            serde_json::from_str(&send("GET", "/api/compliance".into(), "admin", Value::Null).await).unwrap();
        assert_eq!(
            (list.as_array().unwrap().len(), &list[0]["failed"], &list[0]["passed"]),
            (1, &json!(1), &json!(1)),
            "{list}"
        );
        let csv = send("GET", "/api/compliance.csv".into(), "admin", Value::Null).await;
        assert!(
            csv.contains(",'=PC-1,,,TPM,failed,2.0 or newer,No active TPM <b>\r\n") && csv.contains("\"On, always\""),
            "{csv}"
        );
        let page = send(
            "GET",
            format!("/api/finish/{}", made["id"].as_str().unwrap()),
            "admin",
            Value::Null,
        )
        .await;
        assert!(
            page.contains("<h2>Compliance</h2>")
                && page.contains("No active TPM &lt;b&gt;")
                && !page.contains("TPM <b>")
        );
    }
}
