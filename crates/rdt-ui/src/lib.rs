//! Headless control plane for RDT: JSON API plus an embedded SPA.
//!
//! The deployment share is the only source of truth. The API edits deployment control
//! files in place, so imported shares, the Workbench and the PS7 engine all
//! keep working. Run it with `rdt serve <share>`.

mod finish;
mod finish_page;
pub mod inf;
pub mod mcp;
pub mod model;
pub mod monitor;
pub mod osimport;
pub mod osupdate;
mod server;
pub mod share;
pub mod ts;
pub mod update_catalog;
pub mod winget;
mod xml;

use std::path::Path as FsPath;
use std::sync::Arc;

use axum::extract::{Path, Query, Request, State};
use axum::http::{header, HeaderValue, StatusCode};
use axum::middleware::{self, Next};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, put};
use axum::Json;

pub use axum::Router;
use serde::{Deserialize, Serialize};
use serde_json::json;

use crate::model::{
    ApplicationDto, ApplicationInput, Counts, DriverDto, DriverInput, MachineDto, OperatingSystemDto,
    OperatingSystemInput, PackageDto, PackageInput, StateDto, TaskSequenceDetail, TaskSequenceDto, TaskSequenceRequest,
    TaskSequenceXmlInput,
};
use crate::share::{SettingFile, Share};

const INDEX_HTML: &str = include_str!("../assets/index.html");
/// The UI scripts, in the order index.html loads them.
const SCRIPTS: &[(&str, &str)] = &[
    ("core.js", include_str!("../assets/js/core.js")),
    ("dashboard.js", include_str!("../assets/js/dashboard.js")),
    ("sequences.js", include_str!("../assets/js/sequences.js")),
    ("conditions.js", include_str!("../assets/js/conditions.js")),
    ("applications.js", include_str!("../assets/js/applications.js")),
    ("machines.js", include_str!("../assets/js/machines.js")),
    ("catalog.js", include_str!("../assets/js/catalog.js")),
    ("monitoring.js", include_str!("../assets/js/monitoring.js")),
    ("settings.js", include_str!("../assets/js/settings.js")),
    ("main.js", include_str!("../assets/js/main.js")),
];
const APP_CSS: &str = include_str!("../assets/app.css");
const LOGO_PNG: &[u8] = include_bytes!("../assets/logo.png");
const FAVICON_ICO: &[u8] = include_bytes!("../assets/favicon.ico");

#[derive(Clone)]
pub struct AppState {
    pub share: Arc<Share>,
    pub monitor: Arc<monitor::Monitor>,
    token: Option<String>,
    event_token: Option<String>,
    legacy_events: bool,
    finish_days: u64,
    imports: osimport::Imports,
    read_only: bool,
    /// Serializes every load-edit-save of the share's control files.
    write_lock: Arc<tokio::sync::Mutex<()>>,
    // At most one large MSIX download per share, independent of control file edits.
    refresh_lock: Arc<tokio::sync::Mutex<()>>,
}

impl AppState {
    pub fn new(share: Share, token: Option<String>, read_only: bool) -> Self {
        let token = token.map(|t| t.trim().to_string()).filter(|t| !t.is_empty());
        AppState {
            share: Arc::new(share),
            monitor: Arc::new(monitor::Monitor::default()),
            token,
            event_token: None,
            legacy_events: true,
            finish_days: finish::MAX_RETENTION_DAYS,
            imports: osimport::Imports::default(),
            read_only,
            write_lock: Arc::default(),
            refresh_lock: Arc::default(),
        }
    }

    pub fn from_env(share: Share) -> Self {
        let read_only = std::env::var("RDT_READ_ONLY")
            .map(|v| matches!(v.trim().to_ascii_lowercase().as_str(), "1" | "true" | "yes"))
            .unwrap_or(false);
        let mut state = AppState::new(share, std::env::var("RDT_TOKEN").ok(), read_only);
        state.event_token = std::env::var("RDT_EVENT_TOKEN")
            .ok()
            .map(|s| s.trim().to_owned())
            .filter(|s| !s.is_empty());
        state.legacy_events = std::env::var("RDT_LEGACY_EVENTS").map_or(true, |v| v.trim() != "0");
        state.finish_days = finish::retention_days(std::env::var("RDT_FINISH_RETENTION_DAYS").ok().as_deref());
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
        .route("/applications", get(list_applications).post(create_application))
        .route(
            "/applications/{guid}",
            put(update_application).delete(delete_application),
        )
        .route(
            "/operating-systems",
            get(list_operating_systems).post(create_operating_system),
        )
        .route(
            "/operating-systems/{guid}",
            axum::routing::delete(delete_operating_system),
        )
        .route("/os-import", get(os_import_sources).post(os_import))
        .route("/os-import/{id}", axum::routing::delete(cancel_import))
        .route("/winget", get(winget_info))
        .route("/winget/refresh", axum::routing::post(winget_refresh))
        .route("/winget/search", get(winget_search))
        .route("/winget/add", axum::routing::post(winget_add))
        .route("/drivers", get(list_drivers).post(create_driver))
        .route("/drivers/{guid}", axum::routing::delete(delete_driver))
        .route("/packages", get(list_packages).post(create_package))
        .route("/packages/{guid}", axum::routing::delete(delete_package))
        .route("/machines", get(list_machines).post(create_machine))
        .route(
            "/machines/{guid}",
            get(get_machine).put(update_machine).delete(delete_machine),
        )
        .route("/settings/{file}", get(get_settings).put(put_settings))
        .route("/monitoring", get(list_monitoring))
        .route("/monitoring/{id}", axum::routing::delete(delete_monitoring))
        .route("/finish", get(finish::list))
        .route("/finish/{id}", get(finish::admin_view))
        .fallback(api_fallback)
        .layer(middleware::from_fn_with_state(state.clone(), require_token));

    Router::new()
        .route("/", get(index))
        .route("/js/{file}", get(script))
        .route("/app.css", get(stylesheet))
        .route("/favicon.ico", get(|| image("image/x-icon", FAVICON_ICO)))
        .route("/logo.png", get(|| image("image/png", LOGO_PNG)))
        .nest("/api", api)
        // Event-only credentials never grant editor access.
        .route("/events", axum::routing::post(verified_monitor_event))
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
    let provided = headers
        .get(header::AUTHORIZATION)
        .and_then(|v| v.to_str().ok())
        .and_then(|s| s.strip_prefix("Bearer "));
    if !provided.is_some_and(|p| finish::same(p, token)) {
        return Err(StatusCode::UNAUTHORIZED);
    }
    Ok(())
}

async fn verified_monitor_event(
    State(state): State<AppState>,
    headers: axum::http::HeaderMap,
    Json(event): Json<monitor::PostEvent>,
) -> StatusCode {
    if let Err(status) = event_authorized(&state, &headers) {
        return status;
    }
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

async fn list_monitoring(State(state): State<AppState>) -> Json<Vec<monitor::Deployment>> {
    Json(state.monitor.list())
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

async fn require_token(State(state): State<AppState>, request: Request, next: Next) -> Response {
    if let Some(expected) = &state.token {
        let provided = request
            .headers()
            .get(header::AUTHORIZATION)
            .and_then(|value| value.to_str().ok())
            .and_then(|value| value.strip_prefix("Bearer "))
            .map(str::trim);
        if !provided.is_some_and(|p| finish::same(p, expected)) {
            return ApiError::new(StatusCode::UNAUTHORIZED, "authentication required").into_response();
        }
    }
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
            "default-src 'self'; script-src 'self'; style-src 'self' 'unsafe-inline'; img-src 'self' data:; connect-src 'self'",
        ),
    );
    response
}

async fn get_state(State(state): State<AppState>) -> Result<Json<StateDto>, ApiError> {
    tokio::task::spawn_blocking(move || {
        let share = &state.share;
        let systems = share.operating_systems()?;
        let apps = share.applications()?;
        let sequences = share.checked_sequences(&systems, &apps)?;
        let counts = Counts {
            task_sequences: sequences.len(),
            applications: apps.len(),
            drivers: share.drivers()?.len(),
            packages: share.packages()?.len(),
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
            version: env!("CARGO_PKG_VERSION").to_string(),
            counts,
            checks,
            selection_profiles: profiles,
        }))
    })
    .await
    .map_err(|e| ApiError::new(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?
}

// ----- task sequences ---------------------------------------------------

async fn list_task_sequences(State(state): State<AppState>) -> Result<Json<Vec<TaskSequenceDto>>, ApiError> {
    Ok(Json(state.share.task_sequences()?))
}

async fn get_task_sequence(
    State(state): State<AppState>,
    Path(id): Path<String>,
) -> Result<Json<TaskSequenceDetail>, ApiError> {
    Ok(Json(state.share.task_sequence(&id)?))
}

async fn create_task_sequence(
    State(state): State<AppState>,
    Json(request): Json<TaskSequenceRequest>,
) -> Result<Json<TaskSequenceDetail>, ApiError> {
    let _write = state.writable().await?;
    Ok(Json(state.share.create_task_sequence(&request)?))
}

async fn update_task_sequence(
    State(state): State<AppState>,
    Path(id): Path<String>,
    Json(request): Json<TaskSequenceRequest>,
) -> Result<Json<TaskSequenceDetail>, ApiError> {
    let _write = state.writable().await?;
    Ok(Json(state.share.update_task_sequence(&id, &request)?))
}

async fn save_task_sequence_xml(
    State(state): State<AppState>,
    Path(id): Path<String>,
    Json(input): Json<TaskSequenceXmlInput>,
) -> Result<Json<TaskSequenceDetail>, ApiError> {
    let _write = state.writable().await?;
    Ok(Json(state.share.save_task_sequence_xml(&id, &input.xml)?))
}

async fn delete_task_sequence(State(state): State<AppState>, Path(id): Path<String>) -> Result<StatusCode, ApiError> {
    let _write = state.writable().await?;
    state.share.delete_task_sequence(&id)?;
    Ok(StatusCode::NO_CONTENT)
}

// ----- applications -----------------------------------------------------

async fn list_applications(State(state): State<AppState>) -> Result<Json<Vec<ApplicationDto>>, ApiError> {
    Ok(Json(state.share.applications()?))
}

async fn create_application(
    State(state): State<AppState>,
    Json(input): Json<ApplicationInput>,
) -> Result<Json<ApplicationDto>, ApiError> {
    let _write = state.writable().await?;
    Ok(Json(state.share.add_application(&input)?))
}

async fn update_application(
    State(state): State<AppState>,
    Path(guid): Path<String>,
    Json(input): Json<ApplicationInput>,
) -> Result<Json<ApplicationDto>, ApiError> {
    let _write = state.writable().await?;
    Ok(Json(state.share.update_application(&guid, &input)?))
}

async fn delete_application(State(state): State<AppState>, Path(guid): Path<String>) -> Result<StatusCode, ApiError> {
    let _write = state.writable().await?;
    state.share.delete_application(&guid)?;
    Ok(StatusCode::NO_CONTENT)
}

// ----- machine records --------------------------------------------------

async fn list_machines(State(state): State<AppState>) -> Result<Json<Vec<MachineDto>>, ApiError> {
    Ok(Json(state.share.machines()?))
}

async fn get_machine(State(state): State<AppState>, Path(guid): Path<String>) -> Result<Json<MachineDto>, ApiError> {
    Ok(Json(state.share.machine(&guid)?))
}

async fn create_machine(
    State(state): State<AppState>,
    Json(input): Json<MachineDto>,
) -> Result<Json<MachineDto>, ApiError> {
    let _write = state.writable().await?;
    Ok(Json(state.share.add_machine(&input)?))
}

async fn update_machine(
    State(state): State<AppState>,
    Path(guid): Path<String>,
    Json(input): Json<MachineDto>,
) -> Result<Json<MachineDto>, ApiError> {
    let _write = state.writable().await?;
    Ok(Json(state.share.update_machine(&guid, &input)?))
}

async fn delete_machine(State(state): State<AppState>, Path(guid): Path<String>) -> Result<StatusCode, ApiError> {
    let _write = state.writable().await?;
    state.share.delete_machine(&guid)?;
    Ok(StatusCode::NO_CONTENT)
}

// ----- winget catalog ---------------------------------------------------

/// Comments marker of applications added from the winget catalog.
const WINGET_MARKER: &str = "winget:";

fn winget_error(message: String) -> ApiError {
    ApiError::new(StatusCode::BAD_GATEWAY, message)
}

async fn winget_info(State(state): State<AppState>) -> Json<Option<winget::CatalogInfo>> {
    Json(winget::info(state.share.root()))
}

async fn winget_refresh(State(state): State<AppState>) -> Result<Json<winget::CatalogInfo>, ApiError> {
    state.check_writable()?;
    let refresh = state
        .refresh_lock
        .clone()
        .try_lock_owned()
        .map_err(|_| ApiError::new(StatusCode::CONFLICT, "winget refresh already running"))?;
    let (refresh, bytes) = tokio::task::spawn_blocking(move || winget::download().map(|bytes| (refresh, bytes)))
        .await
        .map_err(|e| ApiError::new(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?
        .map_err(winget_error)?;
    let write = state.writable().await?;
    let root = state.share.root().to_path_buf();
    tokio::task::spawn_blocking(move || {
        // A disconnected client must not release the locks while the worker is writing.
        let _guards = (refresh, write);
        winget::install(&root, &bytes, winget::SOURCE_URL)
    })
    .await
    .map_err(|e| ApiError::new(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?
    .map(Json)
    .map_err(winget_error)
}

#[derive(Deserialize)]
struct WingetQuery {
    #[serde(default)]
    q: String,
}

async fn winget_search(
    State(state): State<AppState>,
    Query(query): Query<WingetQuery>,
) -> Result<Json<Vec<winget::Package>>, ApiError> {
    let root = state.share.root().to_path_buf();
    tokio::task::spawn_blocking(move || winget::search(&root, &query.q, winget::MAX_RESULTS))
        .await
        .map_err(|e| ApiError::new(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?
        .map(Json)
        .map_err(|e| ApiError::new(StatusCode::CONFLICT, e))
}

#[derive(Deserialize)]
struct WingetAdd {
    ids: Vec<String>,
}

#[derive(Serialize)]
struct WingetAddResult {
    added: Vec<ApplicationDto>,
    skipped: Vec<String>,
}

async fn winget_add(
    State(state): State<AppState>,
    Json(input): Json<WingetAdd>,
) -> Result<Json<WingetAddResult>, ApiError> {
    let _write = state.writable().await?;
    if let Some(bad) = input.ids.iter().find(|id| !winget::valid_id(id)) {
        return Err(ApiError::new(
            StatusCode::BAD_REQUEST,
            format!("invalid winget id '{bad}'"),
        ));
    }
    let root = state.share.root().to_path_buf();
    // Resolve every id before writing so an unknown id adds nothing.
    let mut packages = Vec::new();
    for id in &input.ids {
        packages.push(
            winget::find(&root, id)
                .map_err(|e| ApiError::new(StatusCode::CONFLICT, e))?
                .ok_or_else(|| ApiError::new(StatusCode::NOT_FOUND, format!("'{id}' is not in the winget catalog")))?,
        );
    }
    let inputs: Vec<_> = packages
        .into_iter()
        .map(|package| ApplicationInput {
            command_line: winget::command_line(&package.id),
            comments: format!("{WINGET_MARKER}{}", package.id),
            name: package.name,
            short_name: String::new(),
            version: String::new(),
            publisher: package.publisher,
            language: String::new(),
            working_directory: String::new(),
            uninstall_key: String::new(),
            reboot: false,
            platforms: model::default_platforms(),
            dependencies: None,
        })
        .collect();
    let (added, skipped) = state.share.import_applications(&inputs)?;
    Ok(Json(WingetAddResult { added, skipped }))
}

// ----- operating systems, drivers, packages -----------------------------

async fn list_operating_systems(State(state): State<AppState>) -> Result<Json<Vec<OperatingSystemDto>>, ApiError> {
    Ok(Json(state.share.operating_systems()?))
}

async fn create_operating_system(
    State(state): State<AppState>,
    Json(input): Json<OperatingSystemInput>,
) -> Result<Json<OperatingSystemDto>, ApiError> {
    let _write = state.writable().await?;
    Ok(Json(state.share.add_operating_system(&input)?))
}

#[derive(Deserialize)]
struct OsImportInput {
    #[serde(default)]
    reuse: bool,
    #[serde(default)]
    iso: String,
    folder: String,
    #[serde(default, rename = "jobId")]
    job_id: Option<String>,
}

async fn cancel_import(State(state): State<AppState>, Path(id): Path<String>) -> Result<StatusCode, ApiError> {
    state.check_writable()?;
    let id = uuid::Uuid::parse_str(&id).map_err(|_| ApiError::new(StatusCode::BAD_REQUEST, "invalid import ID"))?;
    if state.imports.cancel(id) {
        Ok(StatusCode::NO_CONTENT)
    } else {
        Err(ApiError::new(StatusCode::NOT_FOUND, "Import is no longer active"))
    }
}

async fn os_import_sources(State(state): State<AppState>) -> Json<serde_json::Value> {
    let dir = osimport::iso_dir(state.share.root());
    Json(json!({ "dir": dir.display().to_string(), "isos": osimport::list_isos(&dir) }))
}

/// Copies the image out of an ISO and lists its editions; the caller then registers the ones it wants.
async fn os_import(
    State(state): State<AppState>,
    Json(input): Json<OsImportInput>,
) -> Result<Json<serde_json::Value>, ApiError> {
    // No control file changes here, and the copy takes minutes: the write lock stays free.
    state.check_writable()?;
    let dir = osimport::iso_dir(state.share.root());
    // Only a file the listing shows: no path from the request reaches the file system.
    let iso_path = if input.reuse {
        if !input.iso.is_empty() {
            return Err(ApiError::new(
                StatusCode::BAD_REQUEST,
                "choose either an ISO or reuse, not both",
            ));
        }
        None
    } else {
        let iso = osimport::list_isos(&dir)
            .into_iter()
            .find(|i| i.name == input.iso)
            .ok_or_else(|| {
                ApiError::new(
                    StatusCode::NOT_FOUND,
                    format!("no ISO '{}' in {}", input.iso, dir.display()),
                )
            })?;
        Some(dir.join(iso.name))
    };
    let folder = share::validate_component(&input.folder)?;
    let dest = state.share.root().join(osimport::OS_FOLDER).join(&folder);
    let id = input
        .job_id
        .as_deref()
        .map(uuid::Uuid::parse_str)
        .transpose()
        .map_err(|_| ApiError::new(StatusCode::BAD_REQUEST, "invalid import ID"))?
        .unwrap_or_else(uuid::Uuid::new_v4);
    let job = state
        .imports
        .start(id)
        .ok_or_else(|| ApiError::new(StatusCode::CONFLICT, "Import ID already used"))?;
    let (file, images) = tokio::task::spawn_blocking(move || match iso_path {
        Some(iso) => job.extract(&iso, &dest),
        None => job.reopen(&dest),
    })
    .await
    .map_err(|e| ApiError::new(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?
    .map_err(|e| ApiError::new(StatusCode::BAD_REQUEST, e))?;
    let name = file.file_name().unwrap_or_default().to_string_lossy();
    Ok(Json(json!({
        "imageFile": format!("{}\\{folder}\\{name}", osimport::OS_FOLDER),
        "images": images,
    })))
}

async fn delete_operating_system(
    State(state): State<AppState>,
    Path(guid): Path<String>,
) -> Result<StatusCode, ApiError> {
    let _write = state.writable().await?;
    state.share.delete_operating_system(&guid)?;
    Ok(StatusCode::NO_CONTENT)
}

async fn list_drivers(State(state): State<AppState>) -> Result<Json<Vec<DriverDto>>, ApiError> {
    Ok(Json(state.share.drivers()?))
}

async fn create_driver(
    State(state): State<AppState>,
    Json(input): Json<DriverInput>,
) -> Result<Json<DriverDto>, ApiError> {
    let _write = state.writable().await?;
    Ok(Json(state.share.add_driver(&input)?))
}

async fn delete_driver(State(state): State<AppState>, Path(guid): Path<String>) -> Result<StatusCode, ApiError> {
    let _write = state.writable().await?;
    state.share.delete_driver(&guid)?;
    Ok(StatusCode::NO_CONTENT)
}

async fn list_packages(State(state): State<AppState>) -> Result<Json<Vec<PackageDto>>, ApiError> {
    Ok(Json(state.share.packages()?))
}

async fn create_package(
    State(state): State<AppState>,
    Json(input): Json<PackageInput>,
) -> Result<Json<PackageDto>, ApiError> {
    let _write = state.writable().await?;
    Ok(Json(state.share.add_package(&input)?))
}

async fn delete_package(State(state): State<AppState>, Path(guid): Path<String>) -> Result<StatusCode, ApiError> {
    let _write = state.writable().await?;
    state.share.delete_package(&guid)?;
    Ok(StatusCode::NO_CONTENT)
}

// ----- settings ---------------------------------------------------------

#[derive(Debug, Serialize, Deserialize)]
pub struct SettingsDoc {
    pub content: String,
}

async fn get_settings(State(state): State<AppState>, Path(file): Path<String>) -> Result<Json<SettingsDoc>, ApiError> {
    let file =
        SettingFile::parse(&file).ok_or_else(|| ApiError::new(StatusCode::NOT_FOUND, "unknown settings file"))?;
    Ok(Json(SettingsDoc {
        content: state.share.settings(file)?,
    }))
}

async fn put_settings(
    State(state): State<AppState>,
    Path(file): Path<String>,
    Json(doc): Json<SettingsDoc>,
) -> Result<StatusCode, ApiError> {
    let _write = state.writable().await?;
    let file =
        SettingFile::parse(&file).ok_or_else(|| ApiError::new(StatusCode::NOT_FOUND, "unknown settings file"))?;
    state.share.save_settings(file, &doc.content)?;
    Ok(StatusCode::NO_CONTENT)
}

// ----- static assets ----------------------------------------------------

async fn index() -> impl IntoResponse {
    (
        [
            (header::CONTENT_TYPE, "text/html; charset=utf-8"),
            (header::CACHE_CONTROL, "no-store"),
        ],
        INDEX_HTML,
    )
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

async fn stylesheet() -> impl IntoResponse {
    (
        [
            (header::CONTENT_TYPE, "text/css; charset=utf-8"),
            (header::CACHE_CONTROL, "no-cache"),
        ],
        APP_CSS,
    )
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
    let share = Share::new(share).map_err(|e| e.to_string())?;
    let state = AppState::from_env(share);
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
    if !state.read_only {
        state.writable().await.map_err(|error| error.message.clone())?;
        finish::spawn_retention(state.clone());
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
    axum::serve(listener, router(state))
        .with_graceful_shutdown(server::shutdown_signal())
        .await
        .map_err(|e| e.to_string())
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
}
