//! Headless control plane for RDT: JSON API plus an embedded SPA.
//!
//! The deployment share is the only source of truth. The API edits deployment control
//! files in place, so imported shares, the Workbench and the PS7 engine all
//! keep working. Run it with `rdt serve <share>`.

mod api;
mod apps;
mod audit;
mod bootimage;
mod branding;
mod builtinapps;
mod compliance;
pub mod config;
mod convert;
mod diagnostics;
mod diff;
pub mod driver_packs;
mod driver_request;
mod driver_use;
mod errors;
pub mod filehash;
mod finish;
mod finish_page;
mod history;
mod image_updates;
pub mod inf;
mod install_times;
pub mod installers;
mod jobs;
mod labels;
mod live;
pub mod mcp;
pub mod model;
pub mod monitor;
mod odj;
mod ops;
pub mod osimport;
pub mod osupdate;
mod passwords;
mod readable;
mod run;
mod screens;
mod server;
pub mod share;
mod shares;
mod site_content;
mod sites;
mod statistics;
mod status;
mod steps;
mod steptypes;
mod tools;
pub mod ts;
mod undo;
pub mod update_catalog;
pub mod update_products;
mod uploads;
mod versions;
mod webhook;
pub mod winget;
mod wipes;
mod xml;

use std::path::Path as FsPath;
use std::sync::Arc;

use axum::extract::{OriginalUri, Path, Query, Request, State};
use axum::http::{header, HeaderValue, StatusCode};
use axum::middleware::{self, Next};
use axum::response::{IntoResponse, Redirect, Response};
use axum::routing::{get, put};
use axum::Json;

pub use api::SettingsDoc;
pub use axum::Router;
use rdt_agent::util::same_secret;
use serde_json::json;

use crate::api::*;
use crate::model::{Counts, StateDto};
use crate::share::Share;

const INDEX_HTML: &str = include_str!("../assets/index.html");
/// The UI scripts, in the order index.html loads them.
const SCRIPTS: &[(&str, &str)] = &[
    ("core.js", include_str!("../assets/js/core.js")),
    ("language.js", include_str!("../assets/js/language.js")),
    ("shell.js", include_str!("../assets/js/shell.js")),
    ("fields.js", include_str!("../assets/js/fields.js")),
    ("grid.js", include_str!("../assets/js/grid.js")),
    ("live.js", include_str!("../assets/js/live.js")),
    ("monitoring.js", include_str!("../assets/js/monitoring.js")),
    ("runs.js", include_str!("../assets/js/runs.js")),
    ("dashboard.js", include_str!("../assets/js/dashboard.js")),
    ("statistics.js", include_str!("../assets/js/statistics.js")),
    ("sequences.js", include_str!("../assets/js/sequences.js")),
    ("conditions.js", include_str!("../assets/js/conditions.js")),
    ("partitions.js", include_str!("../assets/js/partitions.js")),
    ("stepeditor.js", include_str!("../assets/js/stepeditor.js")),
    ("convert.js", include_str!("../assets/js/convert.js")),
    ("applications.js", include_str!("../assets/js/applications.js")),
    ("uploads.js", include_str!("../assets/js/uploads.js")),
    ("apptools.js", include_str!("../assets/js/apptools.js")),
    ("winget.js", include_str!("../assets/js/winget.js")),
    ("machines.js", include_str!("../assets/js/machines.js")),
    ("catalog.js", include_str!("../assets/js/catalog.js")),
    ("driverpacks.js", include_str!("../assets/js/driverpacks.js")),
    ("osimport.js", include_str!("../assets/js/osimport.js")),
    ("imageupdate.js", include_str!("../assets/js/imageupdate.js")),
    ("jobs.js", include_str!("../assets/js/jobs.js")),
    ("bootimages.js", include_str!("../assets/js/bootimages.js")),
    ("labels.js", include_str!("../assets/js/labels.js")),
    ("screen.js", include_str!("../assets/js/screen.js")),
    ("sites.js", include_str!("../assets/js/sites.js")),
    ("sitecontent.js", include_str!("../assets/js/sitecontent.js")),
    ("sharetools.js", include_str!("../assets/js/sharetools.js")),
    ("mdtimport.js", include_str!("../assets/js/mdtimport.js")),
    ("builtinapps.js", include_str!("../assets/js/builtinapps.js")),
    ("compliance.js", include_str!("../assets/js/compliance.js")),
    ("domainjoin.js", include_str!("../assets/js/domainjoin.js")),
    ("wipes.js", include_str!("../assets/js/wipes.js")),
    ("passwords.js", include_str!("../assets/js/passwords.js")),
    ("settings.js", include_str!("../assets/js/settings.js")),
    ("alerts.js", include_str!("../assets/js/alerts.js")),
    ("access.js", include_str!("../assets/js/access.js")),
    ("branding.js", include_str!("../assets/js/branding.js")),
    ("versions.js", include_str!("../assets/js/versions.js")),
    ("main.js", include_str!("../assets/js/main.js")),
];
/// Translations of the UI. English is in the scripts.
const LANGUAGES: &[(&str, &str)] = &[("de.json", include_str!("../assets/lang/de.json"))];
const APP_CSS: &str = include_str!("../assets/app.css");
/// IBM Plex (SIL Open Font License, assets/fonts/OFL.txt), Latin subset.
const FONTS: &[(&str, &[u8])] = &[
    (
        "plex-condensed-400.woff2",
        include_bytes!("../assets/fonts/plex-condensed-400.woff2"),
    ),
    (
        "plex-condensed-500.woff2",
        include_bytes!("../assets/fonts/plex-condensed-500.woff2"),
    ),
    (
        "plex-condensed-600.woff2",
        include_bytes!("../assets/fonts/plex-condensed-600.woff2"),
    ),
    (
        "plex-mono-400.woff2",
        include_bytes!("../assets/fonts/plex-mono-400.woff2"),
    ),
    (
        "plex-mono-500.woff2",
        include_bytes!("../assets/fonts/plex-mono-500.woff2"),
    ),
];
const LOGO_PNG: &[u8] = include_bytes!("../assets/logo.png");
const FAVICON_ICO: &[u8] = include_bytes!("../assets/favicon.ico");

type FinishCache = std::collections::HashMap<String, (u64, Option<(u64, serde_json::Value)>)>;

#[derive(Clone)]
pub struct AppState {
    pub share: Arc<Share>,
    pub monitor: Arc<monitor::Monitor>,
    token: Option<String>,
    tech_token: Option<String>,
    event_token: Option<String>,
    legacy_events: bool,
    finish_days: u64,
    /// The monitoring list and the statistics on disk, or why there are none.
    history: Result<Arc<history::History>, Arc<str>>,
    statistics_days: u64,
    streams: Arc<tokio::sync::Semaphore>,
    imports: osimport::Imports,
    jobs: Arc<jobs::Jobs>,
    read_only: bool,
    /// Serializes every load-edit-save of the share's control files.
    write_lock: Arc<tokio::sync::Mutex<()>>,
    /// Serializes `Logs\Deployments\` uploads and hourly purge independently of control writes.
    finish_lock: Arc<tokio::sync::Mutex<()>>,
    /// Serializes `Logs\audit.jsonl` appends and rotation.
    audit_lock: Arc<tokio::sync::Mutex<()>>,
    finish_cache: Arc<std::sync::Mutex<FinishCache>>,
    // At most one large MSIX download per share, independent of control file edits.
    refresh_lock: Arc<tokio::sync::Mutex<()>>,
    undo: Arc<undo::Undo>,
    uploads: Arc<uploads::Uploads>,
    /// The version history, or why there is none.
    versions: Result<Arc<versions::Versions>, String>,
    webhook: Option<String>,
    /// The settings `from_env` read; `None` for a state built by hand (tests, `rdt mcp`).
    started: Option<Arc<config::Started>>,
    /// Every share this server offers, and which of them this state serves.
    links: Arc<Vec<shares::ShareLink>>,
    link: String,
    /// The master for agents at other sites, on the first share only.
    sites: Option<Arc<sites::Sites>>,
    screens: Arc<rdt_agent::master::screens::Screens>,
    diagnostics: Arc<diagnostics::Diagnostics>,
    /// Checks, backups and other long jobs of this share.
    tools: Arc<tools::Jobs>,
}

impl AppState {
    pub fn new(share: Share, token: Option<String>, read_only: bool) -> Self {
        let token = token.map(|t| t.trim().to_string()).filter(|t| !t.is_empty());
        AppState {
            share: Arc::new(share),
            monitor: Arc::new(monitor::Monitor::default()),
            token,
            tech_token: None,
            event_token: None,
            legacy_events: true,
            finish_days: finish::MAX_RETENTION_DAYS,
            history: Err("only a running server keeps statistics (rdt serve)".into()),
            statistics_days: history::statistics_days(None),
            streams: Arc::new(tokio::sync::Semaphore::new(live::MAX_STREAMS)),
            imports: osimport::Imports::default(),
            jobs: Arc::default(),
            read_only,
            write_lock: Arc::default(),
            finish_lock: Arc::default(),
            audit_lock: Arc::default(),
            finish_cache: Arc::default(),
            refresh_lock: Arc::default(),
            undo: Arc::default(),
            uploads: Arc::default(),
            versions: Err("The version history is not set up on this server.".into()),
            webhook: None,
            started: None,
            links: Arc::default(),
            link: String::new(),
            sites: None,
            screens: Arc::default(),
            diagnostics: Arc::default(),
            tools: Arc::default(),
        }
    }

    /// Configure an optional scoped technician bearer token (`RDT_TECH_TOKEN`).
    pub fn with_tech_token(mut self, token: Option<String>) -> Self {
        self.tech_token = token.map(|t| t.trim().to_string()).filter(|t| !t.is_empty());
        self
    }

    pub fn from_env(share: Share) -> Self {
        let mut state = AppState::new(share, config::var("RDT_TOKEN"), config::flag("RDT_READ_ONLY"))
            .with_tech_token(config::var("RDT_TECH_TOKEN"));
        state.event_token = config::var("RDT_EVENT_TOKEN")
            .map(|s| s.trim().to_owned())
            .filter(|s| !s.is_empty());
        state.legacy_events = config::var("RDT_LEGACY_EVENTS")
            .is_none_or(|v| !matches!(v.trim().to_ascii_lowercase().as_str(), "0" | "false" | "no"));
        state.finish_days = finish::retention_days(config::var("RDT_FINISH_RETENTION_DAYS").as_deref());
        state.statistics_days = history::statistics_days(config::var(history::DAYS).as_deref());
        state.webhook = config::var("RDT_WEBHOOK_URL")
            .map(|s| s.trim().to_owned())
            .filter(|s| !s.is_empty());
        state.started = Some(Arc::new(config::started()));
        state
    }

    fn check_writable(&self) -> Result<(), ApiError> {
        if self.read_only {
            return Err(ApiError::new(
                StatusCode::FORBIDDEN,
                "the share is mounted read-only (RDT_READ_ONLY)",
            ));
        }
        Ok(())
    }

    /// Hold across load-edit-save, including any blocking worker doing the write.
    async fn writable(&self) -> Result<(tokio::sync::OwnedMutexGuard<()>, rdt_share::mutation::ShareLock), ApiError> {
        self.writable_within(rdt_share::mutation::BUSY_TIMEOUT).await
    }

    /// One budget covers the wait behind earlier API writes and the wait for the share lock.
    async fn writable_within(
        &self,
        budget: std::time::Duration,
    ) -> Result<(tokio::sync::OwnedMutexGuard<()>, rdt_share::mutation::ShareLock), ApiError> {
        self.check_writable()?;
        let deadline = tokio::time::Instant::now() + budget;
        let local = tokio::time::timeout_at(deadline, self.write_lock.clone().lock_owned())
            .await
            .map_err(|_| {
                ApiError::new(
                    StatusCode::SERVICE_UNAVAILABLE,
                    "share busy: another write is in progress",
                )
            })?;
        let remaining = deadline.saturating_duration_since(tokio::time::Instant::now());
        let share = self.share.clone();
        tokio::task::spawn_blocking(move || {
            use rdt_share::mutation::ShareLock;
            let shared = ShareLock::acquire_within(share.root(), remaining).map_err(|error| {
                if error.kind() == std::io::ErrorKind::TimedOut {
                    ApiError::new(StatusCode::SERVICE_UNAVAILABLE, error.to_string())
                } else {
                    share::Error::from(error).into()
                }
            })?;
            Ok((local, shared))
        })
        .await
        .map_err(|error| ApiError::new(StatusCode::INTERNAL_SERVER_ERROR, error.to_string()))?
    }
}

#[derive(Debug)]
pub struct ApiError {
    status: StatusCode,
    message: String,
}

impl ApiError {
    fn new(status: StatusCode, message: impl Into<String>) -> Self {
        ApiError {
            status,
            message: message.into(),
        }
    }
}

impl From<share::Error> for ApiError {
    fn from(error: share::Error) -> Self {
        let status = match error {
            share::Error::Invalid(_) | share::Error::Xml(_) => StatusCode::BAD_REQUEST,
            share::Error::NotFound(_) => StatusCode::NOT_FOUND,
            share::Error::Conflict(_) => StatusCode::CONFLICT,
            share::Error::Io(_) => StatusCode::INTERNAL_SERVER_ERROR,
        };
        ApiError::new(status, error.to_string())
    }
}

impl IntoResponse for ApiError {
    fn into_response(self) -> Response {
        (self.status, Json(json!({ "error": self.message }))).into_response()
    }
}

/// Build the application router. Public so integration tests can drive the API.
pub fn router(state: AppState) -> Router<()> {
    // The operator selects the share at startup. Request extensions must never supply its root.
    let api = Router::new()
        .route("/state", get(get_state))
        .route("/task-sequences", get(list_task_sequences).post(create_task_sequence))
        .route(
            "/task-sequences/{id}",
            get(get_task_sequence)
                .put(update_task_sequence)
                .delete(delete_task_sequence),
        )
        .route("/task-sequences/{id}/xml", put(save_task_sequence_xml))
        .route("/task-sequences/{id}/lint", get(tools::lint).put(tools::ignore_lint))
        .route(
            "/task-sequences/{id}/duplicate",
            axum::routing::post(duplicate_task_sequence),
        )
        .route("/task-sequences/{id}/convert", get(convert::get))
        .route(
            "/task-sequences/{id}/steps",
            get(steps::get)
                .put(steps::put)
                .layer(axum::extract::DefaultBodyLimit::max(16 * 1024 * 1024)),
        )
        .route("/applications", get(list_applications).post(create_application))
        .route(
            "/applications/{guid}",
            put(update_application).delete(delete_application),
        )
        .route("/applications/{guid}/xml", get(application_xml))
        .route("/applications/remove", axum::routing::post(remove_applications))
        .route("/applications/sequences", axum::routing::post(add_to_sequences))
        .route(
            "/operating-systems",
            get(list_operating_systems).post(create_operating_system),
        )
        .route(
            "/operating-systems/{guid}",
            axum::routing::delete(delete_operating_system),
        )
        .route(
            "/operating-systems/{guid}/hash",
            axum::routing::post(hash_operating_system),
        )
        .route("/os-import", get(os_import_sources).post(os_import))
        .route("/os-import/{id}", axum::routing::delete(cancel_import))
        .route("/winget", get(winget_info))
        .route("/winget/refresh", axum::routing::post(winget_refresh))
        .route("/winget/search", get(winget_search))
        .route("/winget/add", axum::routing::post(winget_add))
        .route("/winget/versions", get(winget_versions))
        .route("/winget/update", axum::routing::post(winget_update))
        .route("/drivers", get(list_drivers).post(create_driver))
        .route("/drivers/remove", axum::routing::post(remove_drivers))
        .route("/drivers/{guid}", axum::routing::delete(delete_driver))
        .route("/packages", get(list_packages).post(create_package))
        .route("/packages/{guid}", axum::routing::delete(delete_package))
        .route("/machines/export.csv", get(ops::export_machines_csv))
        .route("/machines/import", axum::routing::post(ops::import_machines_csv))
        .route("/machines", get(list_machines).post(create_machine))
        .route(
            "/machines/{guid}",
            get(get_machine).put(update_machine).delete(delete_machine),
        )
        .route("/autopilot", get(ops::list_autopilot))
        .route("/autopilot/all.csv", get(ops::download_autopilot_all))
        .route("/autopilot/{file}", get(ops::download_autopilot_file))
        .route("/ops/status", get(ops::status))
        .route("/ops/models", axum::routing::post(ops::add_model))
        .route("/ops/models/remove", axum::routing::post(ops::remove_model))
        .route("/settings/simulate", axum::routing::post(ops::simulate_settings))
        .route("/settings/{file}", get(get_settings).put(put_settings))
        .route("/monitoring", get(live::list))
        .route("/monitoring/stream", get(live::stream))
        .route("/monitoring/{id}", axum::routing::delete(delete_monitoring))
        .route("/monitoring/{id}/screen", get(screens::look))
        .route("/monitoring/{id}/control", axum::routing::post(screens::control))
        .route("/monitoring/{id}/input", axum::routing::post(screens::input))
        .route("/finish", get(finish::list))
        .route("/finish/{id}", get(finish::admin_view))
        .route("/statistics", get(statistics::get))
        .route("/statistics/repeated", get(statistics::repeated))
        .route("/statistics/{file}", get(statistics::export))
        .merge(diagnostics::routes())
        .route("/finish/{id}/data", get(finish::data))
        .route("/audit", get(audit::list))
        .merge(apps::routes())
        .nest("/driver-packs", driver_packs::routes())
        .nest("/jobs", jobs::routes())
        .nest("/boot", bootimage::routes())
        .nest("/os-update", image_updates::routes())
        .nest("/labels", labels::routes())
        .nest("/sites", sites::routes())
        .nest("/site-content", site_content::routes())
        .nest("/tools", tools::routes())
        .nest("/built-in-apps", builtinapps::routes())
        .nest("/domain-join", odj::routes())
        .nest("/wipes", wipes::routes())
        .route("/compliance", get(compliance::list))
        .route("/compliance.csv", get(compliance::csv))
        .route(
            "/passwords",
            get(passwords::get).post(passwords::switch).put(passwords::replace),
        )
        .route("/status", get(status::status))
        .route("/undo/{id}", axum::routing::post(undo::undo))
        .route("/applications/{guid}/installers", get(uploads::suggestions))
        .route(
            "/uploads",
            get(uploads::list)
                .post(uploads::start)
                .layer(axum::extract::DefaultBodyLimit::max(8 * 1024 * 1024)),
        )
        .route("/uploads/{id}", get(uploads::show).delete(uploads::cancel))
        .route("/uploads/{id}/files/{number}", put(uploads::piece))
        .route("/uploads/{id}/publish", axum::routing::post(uploads::publish))
        .route("/branding", get(branding::get).put(branding::put))
        .route("/branding/logo", put(branding::put_logo).delete(branding::delete_logo))
        .route("/versions", get(versions::list))
        .route("/versions/{id}", get(versions::show))
        .route("/versions/{id}/restore", axum::routing::post(versions::restore))
        .route("/server", get(config::get).put(config::put))
        .route("/server/webhook-test", axum::routing::post(webhook::test))
        .fallback(api_fallback)
        .layer(middleware::from_fn_with_state(state.clone(), undo::middleware))
        // `audit::middleware` runs inside `require_token` so `Role` is set and 401/403 are blocked first.
        .layer(middleware::from_fn_with_state(state.clone(), audit::middleware))
        .layer(middleware::from_fn_with_state(state.clone(), require_token));

    Router::new()
        .route("/", get(index))
        .route("/js/{file}", get(script))
        .route("/lang/{file}", get(language))
        .route("/app.css", get(stylesheet))
        .route("/fonts/{file}", get(font))
        .route("/favicon.ico", get(|| image("image/x-icon", FAVICON_ICO)))
        .route("/logo.png", get(branding::logo))
        .route("/branding.css", get(branding::css))
        .route("/branding.json", get(branding::public))
        .nest("/api", api)
        // Event-only credentials never grant editor access.
        .route("/events", axum::routing::post(verified_monitor_event))
        .route("/events/token", axum::routing::post(diagnostics::tokens::exchange))
        .route("/events/screen", get(screens::pc).post(screens::pc))
        .route("/events/passwords", axum::routing::post(passwords::pc))
        .route("/events/offline-join", axum::routing::post(odj::pc))
        .route("/events/driver-pack", axum::routing::post(driver_request::pc))
        .route("/events/wipe", axum::routing::post(wipes::pc))
        // Reads its body only once the event token checks out, up to finish::UPLOAD_LIMIT.
        .route("/events/summary", axum::routing::post(finish::upload))
        // The key in the URL opens one deployment's finish page, nothing else.
        .route("/finish/{id}", get(finish::view))
        .route("/MDTMonitorEvent/PostEvent", get(post_monitor_event))
        .fallback(static_fallback)
        .layer(middleware::from_fn(security_headers))
        .layer(middleware::from_fn(server::log_request))
        .with_state(state)
}

/// Client reports carry `RDT_EVENT_TOKEN`; without one configured the routes do not exist.
fn event_authorized(state: &AppState, headers: &axum::http::HeaderMap) -> Result<(), StatusCode> {
    let Some(token) = state.event_token.as_deref() else {
        return Err(StatusCode::NOT_FOUND);
    };
    if !diagnostics::tokens::bearer(headers).is_some_and(|given| same_secret(given, token)) {
        return Err(StatusCode::UNAUTHORIZED);
    }
    Ok(())
}

async fn blocking<T: Send + 'static>(f: impl FnOnce() -> Result<T, ApiError> + Send + 'static) -> Result<T, ApiError> {
    let recorder = undo::current();
    tokio::task::spawn_blocking(move || undo::within(recorder, f))
        .await
        .map_err(|e| ApiError::new(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?
}

async fn verified_monitor_event(
    State(state): State<AppState>,
    headers: axum::http::HeaderMap,
    body: axum::body::Body,
) -> StatusCode {
    let reporter = match diagnostics::tokens::authorize(&state, &headers) {
        Ok(reporter) => reporter,
        Err(status) => return status,
    };
    let Ok(bytes) = axum::body::to_bytes(body, 16 * 1024).await else {
        return StatusCode::PAYLOAD_TOO_LARGE;
    };
    let Ok(event) = serde_json::from_slice::<monitor::PostEvent>(&bytes) else {
        return StatusCode::BAD_REQUEST;
    };
    if let Err(status) = reporter.may_report(&state, event.id()) {
        return status;
    }
    screens::heard(&state, "", &event);
    diagnostics::tokens::heard(&state, &event);
    if state.monitor.record(&event, true) {
        StatusCode::NO_CONTENT
    } else {
        StatusCode::BAD_REQUEST
    }
}

async fn post_monitor_event(State(state): State<AppState>, Query(event): Query<monitor::PostEvent>) -> Response {
    if !state.legacy_events {
        return StatusCode::NOT_FOUND.into_response();
    }
    if state.monitor.post(&event) {
        (StatusCode::OK, "OK").into_response()
    } else {
        (StatusCode::BAD_REQUEST, "uniqueID or computerName required").into_response()
    }
}

async fn delete_monitoring(State(state): State<AppState>, Path(id): Path<String>) -> Result<StatusCode, ApiError> {
    if state.monitor.remove(&id) {
        Ok(StatusCode::NO_CONTENT)
    } else {
        Err(ApiError::new(
            StatusCode::NOT_FOUND,
            format!("deployment {id} not found"),
        ))
    }
}

fn is_loopback_host(host: &str) -> bool {
    let name = if let Some(rest) = host.strip_prefix('[') {
        rest.split_once(']').map(|(ip, _)| ip).unwrap_or("")
    } else {
        host.rsplit_once(':').map_or(host, |(h, _)| h)
    };
    name.eq_ignore_ascii_case("localhost") || name.parse::<std::net::IpAddr>().is_ok_and(|ip| ip.is_loopback())
}

async fn require_token(State(state): State<AppState>, mut request: Request, next: Next) -> Response {
    let mut role = if state.token.is_some() || state.tech_token.is_some() {
        let given = diagnostics::tokens::bearer(request.headers()).unwrap_or_default();
        let is = |token: &Option<String>| token.as_deref().is_some_and(|token| same_secret(given, token));
        if is(&state.token) {
            audit::Role::Admin
        } else if is(&state.tech_token) {
            audit::Role::Technician
        } else {
            return ApiError::new(StatusCode::UNAUTHORIZED, "authentication required").into_response();
        }
    } else {
        // Loopback mode has no bearer token: defend against DNS rebinding and cross-site requests.
        if let Some(host) = request.headers().get(header::HOST).and_then(|v| v.to_str().ok()) {
            if !is_loopback_host(host) {
                return ApiError::new(StatusCode::FORBIDDEN, "forbidden host").into_response();
            }
        }
        if request
            .headers()
            .get("sec-fetch-site")
            .and_then(|v| v.to_str().ok())
            .is_some_and(|s| s.eq_ignore_ascii_case("cross-site"))
        {
            return ApiError::new(StatusCode::FORBIDDEN, "cross-site request blocked").into_response();
        }
        if !matches!(*request.method(), axum::http::Method::GET | axum::http::Method::HEAD) {
            if let Some(origin) = request.headers().get(header::ORIGIN).and_then(|v| v.to_str().ok()) {
                let origin_host = origin
                    .strip_prefix("http://")
                    .or_else(|| origin.strip_prefix("https://"))
                    .map(|rest| rest.split('/').next().unwrap_or(""));
                if !origin_host.is_some_and(is_loopback_host) {
                    return ApiError::new(StatusCode::FORBIDDEN, "cross-origin request blocked").into_response();
                }
            }
        }
        audit::Role::Admin
    };
    // An admin may look at the console the way a technician sees it. The header only ever lowers the role.
    let viewing = role == audit::Role::Admin
        && request
            .headers()
            .get("x-rdt-view")
            .is_some_and(|view| view == "technician");
    request.extensions_mut().insert(audit::Actor(role));
    if viewing {
        role = audit::Role::Technician;
    }
    if role == audit::Role::Technician && !audit::technician_allowed(request.method(), request.uri().path()) {
        if !viewing {
            audit::record(
                &state,
                role,
                request.method(),
                request.uri().path(),
                StatusCode::FORBIDDEN,
            )
            .await;
        }
        return ApiError::new(StatusCode::FORBIDDEN, "admin token required").into_response();
    }
    request.extensions_mut().insert(role);
    next.run(request).await
}

async fn security_headers(request: Request, next: Next) -> Response {
    let mut response = next.run(request).await;
    let headers = response.headers_mut();
    headers.insert(header::X_CONTENT_TYPE_OPTIONS, HeaderValue::from_static("nosniff"));
    headers.insert(header::REFERRER_POLICY, HeaderValue::from_static("no-referrer"));
    headers.insert(
        header::CONTENT_SECURITY_POLICY,
        HeaderValue::from_static(
            "default-src 'self'; script-src 'self'; style-src 'self' 'unsafe-inline'; img-src 'self' data:; connect-src 'self'; frame-ancestors 'none'",
        ),
    );
    response
}

async fn get_state(
    State(state): State<AppState>,
    axum::Extension(role): axum::Extension<audit::Role>,
) -> Result<Json<StateDto>, ApiError> {
    tokio::task::spawn_blocking(move || {
        let share = &state.share;
        let systems = share.operating_systems()?;
        let apps = share.applications()?;
        let sequences = share.checked_sequences(&systems, &apps)?;
        let counts = Counts {
            task_sequences: sequences.len(),
            applications: apps.len(),
            drivers: share.count_catalog("Drivers.xml", "drivers", "driver")?,
            packages: share.count_catalog("Packages.xml", "packages", "package")?,
            operating_systems: systems.len(),
        };
        let checks = share.checks(&systems, &sequences);
        let ok = !checks.iter().any(|check| check.level == "error");
        let mut profiles = share.selection_profiles()?;
        if !profiles.iter().any(|p| p.eq_ignore_ascii_case("All Drivers")) {
            profiles.push("All Drivers".into());
        }
        Ok(Json(StateDto {
            share: share.display_root(),
            ok,
            read_only: state.read_only,
            role: role.as_str(),
            version: env!("CARGO_PKG_VERSION").to_string(),
            counts,
            checks,
            selection_profiles: profiles,
            shares: state.links.to_vec(),
            current_share: state.link,
        }))
    })
    .await
    .map_err(|e| ApiError::new(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?
}

// ----- static assets ----------------------------------------------------

async fn index(OriginalUri(uri): OriginalUri) -> Response {
    // The page loads its files relative to its own address, so `/s/lab` needs the slash.
    if !uri.path().ends_with('/') {
        return Redirect::temporary(&format!("{}/", uri.path())).into_response();
    }
    (
        [
            (header::CONTENT_TYPE, "text/html; charset=utf-8"),
            (header::CACHE_CONTROL, "no-store"),
        ],
        INDEX_HTML,
    )
        .into_response()
}

async fn script(Path(file): Path<String>) -> Response {
    match SCRIPTS.iter().find(|(name, _)| *name == file) {
        Some((_, body)) => (
            [
                (header::CONTENT_TYPE, "text/javascript; charset=utf-8"),
                (header::CACHE_CONTROL, "no-cache"),
            ],
            *body,
        )
            .into_response(),
        None => StatusCode::NOT_FOUND.into_response(),
    }
}

async fn language(Path(file): Path<String>) -> Response {
    match LANGUAGES.iter().find(|(name, _)| *name == file) {
        Some((_, body)) => (
            [
                (header::CONTENT_TYPE, "application/json"),
                (header::CACHE_CONTROL, "no-cache"),
            ],
            *body,
        )
            .into_response(),
        None => StatusCode::NOT_FOUND.into_response(),
    }
}

async fn stylesheet() -> impl IntoResponse {
    (
        [
            (header::CONTENT_TYPE, "text/css; charset=utf-8"),
            (header::CACHE_CONTROL, "no-cache"),
        ],
        APP_CSS,
    )
}

async fn font(Path(file): Path<String>) -> Response {
    match FONTS.iter().find(|(name, _)| *name == file) {
        Some((_, body)) => image("font/woff2", body).await.into_response(),
        None => StatusCode::NOT_FOUND.into_response(),
    }
}

async fn image(kind: &'static str, body: &'static [u8]) -> impl IntoResponse {
    (
        [(header::CONTENT_TYPE, kind), (header::CACHE_CONTROL, "max-age=86400")],
        body,
    )
}

async fn api_fallback() -> ApiError {
    ApiError::new(StatusCode::NOT_FOUND, "unknown API endpoint")
}

async fn static_fallback() -> (StatusCode, &'static str) {
    (StatusCode::NOT_FOUND, "not found")
}

// ----- server -----------------------------------------------------------

/// Run the UI on `bind`, blocking the current thread. `bind` is usually
/// `127.0.0.1:8080`; Docker sets `0.0.0.0:8080`.
pub fn serve_blocking(share: &FsPath, bind: &str) -> Result<(), String> {
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()
        .map_err(|e| format!("cannot start async runtime: {e}"))?;
    runtime.block_on(serve(share, bind))
}

pub async fn serve(share: &FsPath, bind: &str) -> Result<(), String> {
    config::check()?;
    let share = Share::new(share).map_err(|e| e.to_string())?;
    let (links, others) = shares::open(&share, config::var("RDT_SHARES").as_deref())?;
    let links = Arc::new(links);
    let mut state = AppState::from_env(share);
    state.links = links.clone();
    let listener = tokio::net::TcpListener::bind(bind)
        .await
        .map_err(|e| format!("cannot bind {bind}: {e}"))?;
    let local = listener.local_addr().map_err(|e| e.to_string())?;
    // The API edits what runs as SYSTEM on every deployed PC and serves
    // settings files with passwords: never open it to the network unauthenticated.
    if !local.ip().is_loopback() && state.token.is_none() {
        return Err(format!(
            "refusing to listen on {local} without RDT_TOKEN: set a token, or bind 127.0.0.1"
        ));
    }
    // Only for a server that may start: it creates its folder.
    versions::start(&mut state)?;
    if !state.read_only {
        state.writable().await.map_err(|error| error.message.clone())?;
        finish::spawn_retention(state.clone());
    }
    let mut state = history::attach(state).await?;
    // Before the first request, and outside the runtime: opening the index can take a moment.
    let mut state = tokio::task::spawn_blocking(move || sites::start(&mut state).map(|()| state))
        .await
        .map_err(|e| e.to_string())??;
    state.links = links.clone();
    state.diagnostics = Arc::new(diagnostics::Diagnostics::start(&state));
    install_times::spawn(state.clone());
    let mut open = vec![state.clone()];
    diagnostics::alerts::spawn(state.clone());
    jobs::spawn(state.clone());
    bootimage::recover(&state);
    if state.webhook.as_deref().is_some_and(|url| !webhook::valid_url(url)) {
        eprintln!("WARN RDT_WEBHOOK_URL is not an https address (http only works on this computer): no failure messages are sent");
    }
    let address = local.to_string();
    println!("RDT UI: http://{address}/");
    println!("share:  {}", state.share.display_root());
    if state.token.is_some() {
        println!("auth:   bearer token required (RDT_TOKEN)");
    }
    if state.read_only {
        println!("mode:   read-only");
    }
    let mut app = router(state);
    for (link, share) in links.iter().skip(1).zip(others) {
        let mut state = AppState::from_env(share);
        state.links = links.clone();
        versions::start(&mut state)?;
        state.link = link.id.clone();
        if !state.read_only {
            // Offline media can be write-protected: it is still worth looking at.
            match state.writable().await {
                Ok(_) => finish::spawn_retention(state.clone()),
                // Another rdt command holds its lock right now: that passes.
                Err(error) if error.status == StatusCode::SERVICE_UNAVAILABLE => {
                    eprintln!("WARN share {}: {}", link.name, error.message);
                    finish::spawn_retention(state.clone());
                }
                Err(error) => {
                    eprintln!("WARN share {} is read-only: {}", link.name, error.message);
                    state.read_only = true;
                }
            }
        }
        state.diagnostics = Arc::new(diagnostics::Diagnostics::start(&state));
        let state = history::attach(state).await?;
        install_times::spawn(state.clone());
        open.push(state.clone());
        diagnostics::alerts::spawn(state.clone());
        jobs::spawn(state.clone());
        bootimage::recover(&state);
        println!("share:  {} at /s/{}/", link.path, link.id);
        app = app.nest_service(&format!("/s/{}", link.id), router(state));
    }
    let open = Arc::new(open);
    let closing = open.clone();
    let served = axum::serve(listener, app)
        .with_graceful_shutdown(async move {
            server::shutdown_signal().await;
            closing.iter().for_each(|state| state.monitor.close());
        })
        .await;
    let _ = tokio::task::spawn_blocking(move || open.iter().for_each(history::stop)).await;
    served.map_err(|e| e.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn reports_require_a_separate_credential_and_never_merge_with_legacy() {
        use axum::body::Body;
        use tower::ServiceExt;
        let dir = tempfile::tempdir().unwrap();
        let mut state = AppState::new(Share::new(dir.path()).unwrap(), Some("editor".into()), true);
        state.event_token = Some("reporter".into());
        let app = router(state.clone());
        let report = |key: &str, id: &str| {
            Request::post("/events")
                .header("Content-Type", "application/json")
                .header("Authorization", format!("Bearer {key}"))
                .body(Body::from(
                    json!({"uniqueID":"X","messageID":id,"stepName":"Apply"}).to_string(),
                ))
                .unwrap()
        };
        assert_eq!(
            app.clone().oneshot(report("editor", "41001")).await.unwrap().status(),
            StatusCode::UNAUTHORIZED
        );
        assert_eq!(
            app.clone().oneshot(report("reporter", "41016")).await.unwrap().status(),
            StatusCode::NO_CONTENT
        );
        let legacy = || {
            Request::get("/MDTMonitorEvent/PostEvent?uniqueID=X&messageID=41015")
                .body(Body::empty())
                .unwrap()
        };
        assert_eq!(app.clone().oneshot(legacy()).await.unwrap().status(), StatusCode::OK);
        let list = state.monitor.list();
        assert_eq!(list.len(), 2);
        let verified = list.iter().find(|r| r.authenticated).unwrap();
        assert!(verified.reboot_pending);
        assert_eq!(verified.status, "Running");
        assert_eq!(
            app.oneshot(report("reporter", "41001")).await.unwrap().status(),
            StatusCode::NO_CONTENT
        );
        assert!(!state.monitor.list().iter().any(|r| r.reboot_pending));
        state.legacy_events = false;
        assert_eq!(
            router(state).oneshot(legacy()).await.unwrap().status(),
            StatusCode::NOT_FOUND
        );
    }

    #[tokio::test]
    async fn refresh_rejects_read_only_and_duplicate_requests_before_downloading() {
        let dir = tempfile::tempdir().unwrap();
        let share = Share::new(dir.path()).unwrap();
        let locked = AppState::new(share.clone(), None, true);
        let err = winget_refresh(State(locked)).await.unwrap_err();
        assert_eq!(err.status, StatusCode::FORBIDDEN);
        let active = AppState::new(share, None, false);
        let _downloading = active.refresh_lock.lock().await;
        let err = winget_refresh(State(active.clone())).await.unwrap_err();
        assert_eq!(err.status, StatusCode::CONFLICT);
        assert!(active.write_lock.try_lock().is_ok());
    }

    #[tokio::test]
    async fn a_write_queued_behind_another_reports_busy_within_its_budget() {
        let dir = tempfile::tempdir().unwrap();
        let state = AppState::new(Share::new(dir.path()).unwrap(), None, false);
        let _earlier = state.write_lock.clone().lock_owned().await;
        let queued = tokio::time::timeout(
            std::time::Duration::from_secs(5),
            state.writable_within(std::time::Duration::from_millis(100)),
        )
        .await
        .expect("the local wait counts against the budget");
        assert!(matches!(queued, Err(error) if error.status == StatusCode::SERVICE_UNAVAILABLE));
    }

    #[tokio::test]
    async fn loopback_mode_rejects_foreign_host_origin_and_cross_site_requests() {
        use axum::body::Body;
        use tower::ServiceExt;
        let dir = tempfile::tempdir().unwrap();
        let app = router(AppState::new(Share::new(dir.path()).unwrap(), None, false));
        let rebind = Request::get("/api/state")
            .header(header::HOST, "evil.example:8080")
            .body(Body::empty())
            .unwrap();
        assert_eq!(
            app.clone().oneshot(rebind).await.unwrap().status(),
            StatusCode::FORBIDDEN
        );
        let csrf = Request::post("/api/winget/refresh")
            .header(header::HOST, "127.0.0.1:8080")
            .header(header::ORIGIN, "https://evil.example")
            .body(Body::empty())
            .unwrap();
        assert_eq!(app.clone().oneshot(csrf).await.unwrap().status(), StatusCode::FORBIDDEN);
        let fetch_site = Request::get("/api/state")
            .header(header::HOST, "127.0.0.1:8080")
            .header("sec-fetch-site", "cross-site")
            .body(Body::empty())
            .unwrap();
        assert_eq!(app.oneshot(fetch_site).await.unwrap().status(), StatusCode::FORBIDDEN);
    }
}
