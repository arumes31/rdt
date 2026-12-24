//! Which applications and task sequences go to which site, and what a site would miss.
//!
//! The entries carry it themselves (`share/site_release.rs`). This names the sites, checks what is
//! chosen against them, and tells after each change what does not fit together.

use axum::extract::State;
use axum::routing::get;
use axum::{Json, Router};
use rdt_share::tools::catalog::Catalog;
use rdt_share::tools::sites::{gaps, Gap, ALL};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

use crate::{blocking, ApiError, AppState};

pub(crate) fn routes() -> Router<AppState> {
    Router::new().route("/", get(show).post(change))
}

/// An entry that was saved, and what its sites miss now.
#[derive(Serialize)]
pub(crate) struct Saved<T> {
    #[serde(flatten)]
    pub(crate) entry: T,
    #[serde(rename = "siteGaps", skip_serializing_if = "Vec::is_empty")]
    pub(crate) gaps: Vec<Gap>,
}

/// Every site, also one that waits for its approval. Nothing while the server has no agents.
fn sites(state: &AppState) -> Result<Vec<rdt_agent::master::sites::Site>, ApiError> {
    crate::sites::all(state)
}

fn all_gaps(state: &AppState, share: &crate::share::Share) -> Result<Vec<Gap>, ApiError> {
    let ids: Vec<String> = sites(state)?.into_iter().map(|site| site.id).collect();
    if ids.is_empty() {
        return Ok(Vec::new());
    }
    Ok(gaps(
        &Catalog::load(share.root()).map_err(crate::share::Error::from)?,
        &ids,
    ))
}

/// What concerns one entry: the ID of a sequence or the GUID of an application. The entry is saved by now, so
/// a share that cannot be read only leaves the hint out.
pub(crate) fn gaps_of(state: &AppState, id: &str) -> Vec<Gap> {
    let key = id.trim().trim_matches(['{', '}']);
    let same = |other: &str| other.eq_ignore_ascii_case(key);
    let mut found = all_gaps(state, &state.share).unwrap_or_default();
    found.retain(|gap| same(&gap.id) || gap.applications.iter().any(|app| same(&app.guid)));
    found
}

/// Refuse a site that does not exist. One the entry names already may stay.
pub(crate) fn check(state: &AppState, wanted: Option<&[String]>, now: &[String]) -> Result<(), ApiError> {
    let Some(wanted) = wanted else { return Ok(()) };
    let known = sites(state)?;
    let fits = |id: &&String| {
        id.eq_ignore_ascii_case(ALL) || known.iter().any(|site| site.id.eq_ignore_ascii_case(id)) || now.contains(id)
    };
    match wanted.iter().find(|id| !fits(id)) {
        Some(id) => Err(crate::share::Error::Invalid(format!("there is no site with the ID '{id}'")).into()),
        None => Ok(()),
    }
}

async fn show(State(state): State<AppState>) -> Result<Json<Value>, ApiError> {
    blocking(move || {
        let names: Vec<Value> = sites(&state)?
            .into_iter()
            .map(|s| json!({ "id": s.id, "name": s.name, "approved": s.approved, "blocked": s.blocked }))
            .collect();
        Ok(Json(json!({ "sites": names, "gaps": all_gaps(&state, &state.share)? })))
    })
    .await
}

#[derive(Deserialize)]
struct Change {
    /// GUIDs.
    #[serde(default)]
    applications: Vec<String>,
    /// IDs.
    #[serde(default)]
    sequences: Vec<String>,
    sites: Vec<String>,
    /// Keep the sites the entries have.
    #[serde(default)]
    add: bool,
}

async fn change(State(state): State<AppState>, Json(input): Json<Change>) -> Result<Json<Value>, ApiError> {
    let lock = state.writable().await?;
    blocking(move || {
        let _lock = lock;
        check(&state, Some(&input.sites), &[])?;
        state
            .share
            .release(&input.applications, &input.sequences, &input.sites, input.add)?;
        Ok(Json(json!({ "gaps": all_gaps(&state, &state.share)? })))
    })
    .await
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::share::Share;
    use axum::body::Body;
    use axum::http::Request;
    use rdt_agent::master::{Master, Options};
    use tower::ServiceExt;

    async fn send(app: &Router, method: &str, path: &str, token: &str, body: Value) -> (u16, Value, String) {
        let request = Request::builder()
            .method(method)
            .uri(path)
            .header("content-type", "application/json")
            .header("authorization", format!("Bearer {token}"))
            .body(Body::from(body.to_string()))
            .unwrap();
        let response = app.clone().oneshot(request).await.unwrap();
        let status = response.status().as_u16();
        let undo = response.headers().get(crate::undo::HEADER);
        let undo = undo.map(|v| v.to_str().unwrap().to_string()).unwrap_or_default();
        let bytes = axum::body::to_bytes(response.into_body(), usize::MAX).await.unwrap();
        (status, serde_json::from_slice(&bytes).unwrap_or(Value::Null), undo)
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn an_admin_says_which_site_gets_what() {
        let dir = tempfile::tempdir().unwrap();
        let share = dir.path().join("share");
        std::fs::create_dir_all(share.join("Control")).unwrap();
        std::fs::write(
            share.join("Control/OperatingSystems.xml"),
            "<operatingSystems><os guid=\"{1}\"><Name>W</Name></os></operatingSystems>",
        )
        .unwrap();
        let mut state = AppState::new(Share::new(&share).unwrap(), Some("admin".into()), false)
            .with_tech_token(Some("tech".into()));
        let options = Options {
            share: share.clone(),
            state: dir.path().join("state"),
            passwords: dir.path().join("passwords"),
            boot: None,
            programs: dir.path().join("programs"),
            image: String::new(),
            address: String::new(),
            screens: state.screens.clone(),
            aliases: Vec::new(),
        };
        let master = Master::open(options, Box::new(|_, _| Ok(Value::Null)), Box::new(|_, _| {})).unwrap();
        let (code, _) = master
            .sites
            .new_code("Branch", Default::default(), Default::default())
            .unwrap();
        // It waits for its approval, and can be chosen already.
        let site = master.sites.join(&code, "10.20.0.9", "box").unwrap().unwrap().id;
        state.sites = Some(crate::sites::Sites::of(master));
        let app = crate::router(state);

        let (_, tool, _) = send(
            &app,
            "POST",
            "/api/applications",
            "admin",
            json!({ "name": "Tool", "commandLine": "x" }),
        )
        .await;
        assert_eq!(tool["sites"], json!([]), "master only unless somebody says so");
        let guid = tool["guid"].as_str().unwrap().to_string();
        let sequence = json!({ "name": "W", "id": "W", "osGuid": "{1}", "applications": [guid], "sites": [site] });
        let (status, saved, _) = send(&app, "POST", "/api/task-sequences", "admin", sequence.clone()).await;
        assert_eq!((status, &saved["sites"]), (200, &json!([site])), "{saved}");
        assert_eq!(saved["siteGaps"][0]["applications"][0]["name"], json!("Tool"));
        let (_, shown, _) = send(&app, "GET", "/api/site-content", "tech", Value::Null).await;
        assert_eq!(
            (&shown["sites"][0]["name"], &shown["gaps"][0]["sites"]),
            (&json!("Branch"), &json!([site]))
        );

        // Saved again without the field, everything stays. An unknown site is refused.
        let mut edit = sequence;
        edit.as_object_mut().unwrap().remove("sites");
        assert_eq!(
            send(&app, "PUT", "/api/task-sequences/W", "admin", edit.clone())
                .await
                .1["sites"],
            json!([site])
        );
        edit["sites"] = json!(["0123456789abcdef"]);
        assert_eq!(send(&app, "PUT", "/api/task-sequences/W", "admin", edit).await.0, 400);

        // One click closes the gap, and one more takes that back.
        let fix = json!({ "applications": [guid], "sites": [site], "add": true });
        assert_eq!(
            send(&app, "POST", "/api/site-content", "tech", fix.clone()).await.0,
            403
        );
        let (status, left, undo) = send(&app, "POST", "/api/site-content", "admin", fix.clone()).await;
        assert_eq!((status, &left["gaps"]), (200, &json!([])));
        let sites = |app: Router| async move {
            send(&app, "GET", "/api/applications", "admin", Value::Null).await.1[0]["sites"].clone()
        };
        assert_eq!(sites(app.clone()).await, json!([site]));
        assert_eq!(
            send(&app, "POST", &format!("/api/undo/{undo}"), "admin", Value::Null)
                .await
                .0,
            204
        );
        assert_eq!(sites(app.clone()).await, json!([]));
        send(&app, "POST", "/api/site-content", "admin", fix).await;
        let gone = json!({ "sequences": ["GONE"], "sites": ["all"] });
        assert_eq!(send(&app, "POST", "/api/site-content", "admin", gone).await.0, 404);

        // A copy starts anew, and a site that is removed leaves nothing behind.
        let (_, copy, _) = send(
            &app,
            "POST",
            "/api/task-sequences/W/duplicate",
            "admin",
            json!({ "name": "Copy" }),
        )
        .await;
        assert_eq!(copy["sites"], json!([]));
        assert_eq!(
            send(&app, "DELETE", &format!("/api/sites/{site}"), "admin", Value::Null)
                .await
                .0,
            204
        );
        assert_eq!(sites(app).await, json!([]));
        let catalog = std::fs::read_to_string(share.join("Control/TaskSequences.xml")).unwrap();
        assert!(!catalog.contains(&site) && !catalog.contains("<Sites>"));
    }
}
