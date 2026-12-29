//! HTTP API handlers for share catalog, settings, winget, and OS import routes.

use axum::extract::{Path, Query, State};
use axum::http::StatusCode;
use axum::Json;
use serde::{Deserialize, Serialize};
use serde_json::json;

use crate::driver_use::DriverUse;
use crate::model::{
    ApplicationDto, ApplicationInput, DriverDto, DriverInput, MachineDto, OperatingSystemDto, OperatingSystemInput,
    PackageDto, PackageInput, TaskSequenceDetail, TaskSequenceDto, TaskSequenceRequest, TaskSequenceXmlInput,
};
use crate::share::{self, SettingFile};
use crate::site_content::{self, Saved};
use crate::{blocking, inf, model, osimport, winget, ApiError, AppState};

// ----- task sequences ---------------------------------------------------

pub(crate) async fn list_task_sequences(State(state): State<AppState>) -> Result<Json<Vec<TaskSequenceDto>>, ApiError> {
    let share = state.share.clone();
    Ok(Json(blocking(move || Ok(share.task_sequences()?)).await?))
}

pub(crate) async fn get_task_sequence(
    State(state): State<AppState>,
    Path(id): Path<String>,
) -> Result<Json<TaskSequenceDetail>, ApiError> {
    let share = state.share.clone();
    Ok(Json(blocking(move || Ok(share.task_sequence(&id)?)).await?))
}

pub(crate) async fn create_task_sequence(
    State(state): State<AppState>,
    Json(request): Json<TaskSequenceRequest>,
) -> Result<Json<Saved<TaskSequenceDetail>>, ApiError> {
    let lock = state.writable().await?;
    Ok(Json(
        blocking(move || {
            let _lock = lock;
            site_content::check(&state, request.sites.as_deref(), &[])?;
            let entry = state.share.create_task_sequence(&request)?;
            let gaps = site_content::gaps_of(&state, &entry.summary.id);
            Ok(Saved { entry, gaps })
        })
        .await?,
    ))
}

pub(crate) async fn update_task_sequence(
    State(state): State<AppState>,
    Path(id): Path<String>,
    Json(request): Json<TaskSequenceRequest>,
) -> Result<Json<Saved<TaskSequenceDetail>>, ApiError> {
    let lock = state.writable().await?;
    Ok(Json(
        blocking(move || {
            let _lock = lock;
            if request.sites.is_some() {
                let now = state.share.task_sequence(&id)?.summary.sites;
                site_content::check(&state, request.sites.as_deref(), &now)?;
            }
            let entry = state.share.update_task_sequence(&id, &request)?;
            let gaps = site_content::gaps_of(&state, &entry.summary.id);
            Ok(Saved { entry, gaps })
        })
        .await?,
    ))
}

pub(crate) async fn save_task_sequence_xml(
    State(state): State<AppState>,
    Path(id): Path<String>,
    Json(input): Json<TaskSequenceXmlInput>,
) -> Result<Json<TaskSequenceDetail>, ApiError> {
    let lock = state.writable().await?;
    let share = state.share.clone();
    Ok(Json(
        blocking(move || {
            let _lock = lock;
            Ok(share.save_task_sequence_xml(&id, &input.xml, input.revision.as_deref())?)
        })
        .await?,
    ))
}

#[derive(Deserialize)]
pub(crate) struct DuplicateInput {
    /// Generated from the name when it is empty.
    #[serde(default)]
    id: String,
    name: String,
}

pub(crate) async fn duplicate_task_sequence(
    State(state): State<AppState>,
    Path(id): Path<String>,
    Json(input): Json<DuplicateInput>,
) -> Result<Json<TaskSequenceDetail>, ApiError> {
    let lock = state.writable().await?;
    let share = state.share.clone();
    Ok(Json(
        blocking(move || {
            let _lock = lock;
            Ok(share.duplicate_task_sequence(&id, &input.id, &input.name)?)
        })
        .await?,
    ))
}

pub(crate) async fn delete_task_sequence(
    State(state): State<AppState>,
    Path(id): Path<String>,
) -> Result<StatusCode, ApiError> {
    let lock = state.writable().await?;
    let share = state.share.clone();
    blocking(move || {
        let _lock = lock;
        Ok(share.delete_task_sequence(&id)?)
    })
    .await?;
    Ok(StatusCode::NO_CONTENT)
}

// ----- applications -----------------------------------------------------

pub(crate) async fn list_applications(State(state): State<AppState>) -> Result<Json<Vec<ApplicationDto>>, ApiError> {
    let share = state.share.clone();
    Ok(Json(blocking(move || Ok(share.applications()?)).await?))
}

/// The entry as it stands in Applications.xml, with everything this API has no field for.
pub(crate) async fn application_xml(
    State(state): State<AppState>,
    Path(guid): Path<String>,
) -> Result<Json<serde_json::Value>, ApiError> {
    let share = state.share.clone();
    Ok(Json(
        blocking(move || Ok(json!({ "xml": share.application_xml(&guid)? }))).await?,
    ))
}

pub(crate) async fn create_application(
    State(state): State<AppState>,
    Json(input): Json<ApplicationInput>,
) -> Result<Json<Saved<ApplicationDto>>, ApiError> {
    let lock = state.writable().await?;
    Ok(Json(
        blocking(move || {
            let _lock = lock;
            site_content::check(&state, input.sites.as_deref(), &[])?;
            let entry = state.share.add_application(&input)?;
            let gaps = site_content::gaps_of(&state, &entry.guid);
            Ok(Saved { entry, gaps })
        })
        .await?,
    ))
}

pub(crate) async fn update_application(
    State(state): State<AppState>,
    Path(guid): Path<String>,
    Json(input): Json<ApplicationInput>,
) -> Result<Json<Saved<ApplicationDto>>, ApiError> {
    let lock = state.writable().await?;
    Ok(Json(
        blocking(move || {
            let _lock = lock;
            if input.sites.is_some() {
                site_content::check(&state, input.sites.as_deref(), &state.share.application_sites(&guid)?)?;
            }
            let entry = state.share.update_application(&guid, &input)?;
            let gaps = site_content::gaps_of(&state, &entry.guid);
            Ok(Saved { entry, gaps })
        })
        .await?,
    ))
}

pub(crate) async fn delete_application(
    State(state): State<AppState>,
    Path(guid): Path<String>,
) -> Result<StatusCode, ApiError> {
    let lock = state.writable().await?;
    let share = state.share.clone();
    blocking(move || {
        let _lock = lock;
        Ok(share.delete_application(&guid)?)
    })
    .await?;
    Ok(StatusCode::NO_CONTENT)
}

#[derive(Deserialize)]
pub(crate) struct AddToSequences {
    guids: Vec<String>,
    sequences: Vec<String>,
}

pub(crate) async fn add_to_sequences(
    State(state): State<AppState>,
    Json(input): Json<AddToSequences>,
) -> Result<StatusCode, ApiError> {
    let lock = state.writable().await?;
    let share = state.share.clone();
    blocking(move || {
        let _lock = lock;
        Ok(share.add_to_sequences(&input.sequences, &input.guids)?)
    })
    .await?;
    Ok(StatusCode::NO_CONTENT)
}

#[derive(Deserialize)]
pub(crate) struct RemoveApplications {
    guids: Vec<String>,
    /// Also take them out of the task sequences and machine records that name them.
    #[serde(default)]
    detach: bool,
}

pub(crate) async fn remove_applications(
    State(state): State<AppState>,
    Json(input): Json<RemoveApplications>,
) -> Result<Json<share::Removed>, ApiError> {
    let lock = state.writable().await?;
    let share = state.share.clone();
    Ok(Json(
        blocking(move || {
            let _lock = lock;
            Ok(share.remove_applications(&input.guids, input.detach)?)
        })
        .await?,
    ))
}

// ----- machine records --------------------------------------------------

pub(crate) async fn list_machines(State(state): State<AppState>) -> Result<Json<Vec<MachineDto>>, ApiError> {
    let share = state.share.clone();
    Ok(Json(blocking(move || Ok(share.machines()?)).await?))
}

pub(crate) async fn get_machine(
    State(state): State<AppState>,
    Path(guid): Path<String>,
) -> Result<Json<MachineDto>, ApiError> {
    let share = state.share.clone();
    Ok(Json(blocking(move || Ok(share.machine(&guid)?)).await?))
}

pub(crate) async fn create_machine(
    State(state): State<AppState>,
    Json(input): Json<MachineDto>,
) -> Result<Json<MachineDto>, ApiError> {
    let lock = state.writable().await?;
    let share = state.share.clone();
    Ok(Json(
        blocking(move || {
            let _lock = lock;
            Ok(share.add_machine(&input)?)
        })
        .await?,
    ))
}

pub(crate) async fn update_machine(
    State(state): State<AppState>,
    Path(guid): Path<String>,
    Json(input): Json<MachineDto>,
) -> Result<Json<MachineDto>, ApiError> {
    let lock = state.writable().await?;
    let share = state.share.clone();
    Ok(Json(
        blocking(move || {
            let _lock = lock;
            Ok(share.update_machine(&guid, &input)?)
        })
        .await?,
    ))
}

pub(crate) async fn delete_machine(
    State(state): State<AppState>,
    Path(guid): Path<String>,
) -> Result<StatusCode, ApiError> {
    let lock = state.writable().await?;
    let share = state.share.clone();
    blocking(move || {
        let _lock = lock;
        Ok(share.delete_machine(&guid)?)
    })
    .await?;
    Ok(StatusCode::NO_CONTENT)
}

// ----- winget catalog ---------------------------------------------------

/// Comments marker of applications added from the winget catalog.
pub(crate) const WINGET_MARKER: &str = "winget:";

fn winget_error(message: String) -> ApiError {
    ApiError::new(StatusCode::BAD_GATEWAY, message)
}

pub(crate) async fn winget_info(State(state): State<AppState>) -> Json<Option<winget::CatalogInfo>> {
    let root = state.share.root().to_path_buf();
    Json(
        tokio::task::spawn_blocking(move || winget::info(&root))
            .await
            .ok()
            .flatten(),
    )
}

pub(crate) async fn winget_refresh(State(state): State<AppState>) -> Result<Json<winget::CatalogInfo>, ApiError> {
    state.check_writable()?;
    let refresh = state
        .refresh_lock
        .clone()
        .try_lock_owned()
        .map_err(|_| ApiError::new(StatusCode::CONFLICT, "winget refresh already running"))?;
    let root = state.share.root().to_path_buf();
    tokio::task::spawn_blocking(move || {
        let _refresh = refresh;
        let bytes = winget::download()?;
        winget::install(&root, &bytes, winget::SOURCE_URL)
    })
    .await
    .map_err(|e| ApiError::new(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?
    .map(Json)
    .map_err(winget_error)
}

#[derive(Deserialize)]
pub(crate) struct WingetQuery {
    #[serde(default)]
    q: String,
}

pub(crate) async fn winget_search(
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
pub(crate) struct WingetAdd {
    ids: Vec<String>,
}

#[derive(Serialize)]
pub(crate) struct WingetAddResult {
    added: Vec<ApplicationDto>,
    skipped: Vec<String>,
}

pub(crate) async fn winget_add(
    State(state): State<AppState>,
    Json(input): Json<WingetAdd>,
) -> Result<Json<WingetAddResult>, ApiError> {
    if input.ids.len() > 200 {
        return Err(ApiError::new(
            StatusCode::BAD_REQUEST,
            "at most 200 winget IDs can be added at once",
        ));
    }
    if let Some(bad) = input.ids.iter().find(|id| !winget::valid_id(id)) {
        return Err(ApiError::new(
            StatusCode::BAD_REQUEST,
            format!("invalid winget id '{bad}'"),
        ));
    }
    let root = state.share.root().to_path_buf();
    let ids = input.ids;
    // Resolve every id outside the control write lock so SQLite work never blocks API writes.
    let packages = blocking(move || {
        let found = winget::find_many(&root, &ids).map_err(|e| ApiError::new(StatusCode::CONFLICT, e))?;
        ids.iter()
            .zip(found)
            .map(|(id, pkg)| {
                pkg.ok_or_else(|| ApiError::new(StatusCode::NOT_FOUND, format!("'{id}' is not in the winget catalog")))
            })
            .collect::<Result<Vec<_>, _>>()
    })
    .await?;
    let inputs: Vec<_> = packages
        .into_iter()
        .map(|package| ApplicationInput {
            command_line: winget::command_line(&package.id),
            comments: format!("{WINGET_MARKER}{}", package.id),
            name: package.name,
            short_name: String::new(),
            version: package.version,
            publisher: package.publisher,
            language: String::new(),
            working_directory: String::new(),
            uninstall_key: String::new(),
            reboot: false,
            platforms: model::default_platforms(),
            dependencies: None,
            content_paths: None,
            uninstall_command: None,
            run_from_share: None,
            sites: None,
            revision: None,
        })
        .collect();
    let lock = state.writable().await?;
    let share = state.share.clone();
    let (added, skipped) = blocking(move || {
        let _lock = lock;
        Ok(share.import_applications(&inputs)?)
    })
    .await?;
    Ok(Json(WingetAddResult { added, skipped }))
}

#[derive(Serialize)]
pub(crate) struct WingetVersion {
    guid: String,
    id: String,
    /// Empty when the catalog no longer lists the package.
    latest: String,
}

/// The catalog version of every application added from winget.
fn catalog_versions(share: &share::Share) -> Result<Vec<WingetVersion>, ApiError> {
    let (guids, ids): (Vec<String>, Vec<String>) = share
        .applications()?
        .into_iter()
        .filter_map(|app| Some((app.guid, app.comments.strip_prefix(WINGET_MARKER)?.trim().to_string())))
        .unzip();
    if ids.is_empty() {
        return Ok(Vec::new());
    }
    let found = winget::find_many(share.root(), &ids).map_err(|e| ApiError::new(StatusCode::CONFLICT, e))?;
    Ok(guids
        .into_iter()
        .zip(ids)
        .zip(found)
        .map(|((guid, id), package)| WingetVersion {
            guid,
            id,
            latest: package.map(|p| p.version).unwrap_or_default(),
        })
        .collect())
}

pub(crate) async fn winget_versions(State(state): State<AppState>) -> Result<Json<Vec<WingetVersion>>, ApiError> {
    let share = state.share.clone();
    Ok(Json(blocking(move || catalog_versions(&share)).await?))
}

#[derive(Deserialize)]
pub(crate) struct WingetUpdate {
    guids: Vec<String>,
}

/// Record the catalog version on applications added from winget; others are left alone.
pub(crate) async fn winget_update(
    State(state): State<AppState>,
    Json(input): Json<WingetUpdate>,
) -> Result<Json<Vec<ApplicationDto>>, ApiError> {
    let lock = state.writable().await?;
    let share = state.share.clone();
    Ok(Json(
        blocking(move || {
            let lock = lock;
            let wanted: Vec<String> = input.guids.iter().map(|g| share::guid_key(g)).collect();
            let versions: Vec<(String, String)> = catalog_versions(&share)?
                .into_iter()
                .filter(|v| !v.latest.is_empty() && wanted.contains(&share::guid_key(&v.guid)))
                .map(|v| (v.guid, v.latest))
                .collect();
            if versions.is_empty() {
                return Err(ApiError::new(
                    StatusCode::BAD_REQUEST,
                    "none of these applications comes from the winget catalog",
                ));
            }
            let updated = share.set_application_versions(&versions)?;
            drop(lock);
            crate::apps::winget_cache::follow(&state, &updated);
            Ok(updated)
        })
        .await?,
    ))
}

// ----- operating systems, drivers, packages -----------------------------

pub(crate) async fn list_operating_systems(
    State(state): State<AppState>,
) -> Result<Json<Vec<OperatingSystemDto>>, ApiError> {
    let share = state.share.clone();
    Ok(Json(blocking(move || Ok(share.operating_systems()?)).await?))
}

pub(crate) async fn create_operating_system(
    State(state): State<AppState>,
    Json(input): Json<OperatingSystemInput>,
) -> Result<Json<OperatingSystemDto>, ApiError> {
    let lock = state.writable().await?;
    let share = state.share.clone();
    Ok(Json(
        blocking(move || {
            let _lock = lock;
            Ok(share.add_operating_system(&input)?)
        })
        .await?,
    ))
}

#[derive(Deserialize)]
pub(crate) struct OsImportInput {
    #[serde(default)]
    reuse: bool,
    #[serde(default)]
    iso: String,
    folder: String,
    #[serde(default, rename = "jobId")]
    job_id: Option<String>,
}

pub(crate) async fn cancel_import(
    State(state): State<AppState>,
    Path(id): Path<String>,
) -> Result<StatusCode, ApiError> {
    state.check_writable()?;
    let id = uuid::Uuid::parse_str(&id).map_err(|_| ApiError::new(StatusCode::BAD_REQUEST, "invalid import ID"))?;
    if state.imports.cancel(id) {
        Ok(StatusCode::NO_CONTENT)
    } else {
        Err(ApiError::new(StatusCode::NOT_FOUND, "Import is no longer active"))
    }
}

pub(crate) async fn os_import_sources(State(state): State<AppState>) -> Json<serde_json::Value> {
    let dir = osimport::iso_dir(state.share.root());
    let dir_clone = dir.clone();
    let isos = tokio::task::spawn_blocking(move || osimport::list_isos(&dir_clone))
        .await
        .unwrap_or_default();
    Json(json!({ "dir": crate::share::display_path(&dir), "isos": isos }))
}

/// Copies the image out of an ISO and lists its editions; the caller then registers the ones it wants.
pub(crate) async fn os_import(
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
        let iso_name = input.iso;
        let dir_clone = dir.clone();
        let iso = blocking(move || {
            osimport::list_isos(&dir_clone)
                .into_iter()
                .find(|i| i.name == iso_name)
                .ok_or_else(|| {
                    ApiError::new(
                        StatusCode::NOT_FOUND,
                        format!("no ISO '{iso_name}' in {}", dir_clone.display()),
                    )
                })
        })
        .await?;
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
    let (file, images) = blocking(move || {
        match iso_path {
            Some(iso) => job.extract(&iso, &dest),
            None => job.reopen(&dest),
        }
        .map_err(|e| ApiError::new(StatusCode::BAD_REQUEST, e))
    })
    .await?;
    let name = file.file_name().unwrap_or_default().to_string_lossy();
    Ok(Json(json!({
        "imageFile": format!("{}\\{folder}\\{name}", osimport::OS_FOLDER),
        "images": images,
    })))
}

pub(crate) async fn delete_operating_system(
    State(state): State<AppState>,
    Path(guid): Path<String>,
) -> Result<StatusCode, ApiError> {
    let lock = state.writable().await?;
    let share = state.share.clone();
    blocking(move || {
        let _lock = lock;
        Ok(share.delete_operating_system(&guid)?)
    })
    .await?;
    Ok(StatusCode::NO_CONTENT)
}

/// Reads the image file and records its SHA-256, which a PC compares before it erases its disk.
pub(crate) async fn hash_operating_system(
    State(state): State<AppState>,
    Path(guid): Path<String>,
) -> Result<Json<serde_json::Value>, ApiError> {
    state.check_writable()?;
    let share = state.share.clone();
    let (record, read) = blocking(move || {
        let key = share::guid_key(&guid);
        let system = share
            .operating_systems()?
            .into_iter()
            .find(|os| share::guid_key(&os.guid) == key)
            .ok_or_else(|| ApiError::new(StatusCode::NOT_FOUND, format!("operating system {guid} not found")))?;
        let file = share.resolve(&system.image_file)?;
        if !file.is_file() {
            return Err(ApiError::new(
                StatusCode::NOT_FOUND,
                format!("image '{}' does not exist in the share", system.image_file),
            ));
        }
        // The write lock only for the record: reading a large image takes minutes.
        crate::filehash::ensure(&file, &|| false, || {
            rdt_share::mutation::ShareLock::acquire_within(share.root(), rdt_share::mutation::BUSY_TIMEOUT)
                .map_err(|e| e.to_string())
        })
        .map_err(|e| ApiError::new(StatusCode::CONFLICT, e))
    })
    .await?;
    Ok(Json(json!({ "sha256": record.sha256, "read": read })))
}

pub(crate) async fn list_drivers(State(state): State<AppState>) -> Result<Json<Vec<DriverDto>>, ApiError> {
    let share = state.share.clone();
    let list = move || {
        let used = DriverUse::read(share.root());
        let mut drivers = share.drivers()?;
        for driver in &mut drivers {
            driver.last_used = used.driver(&driver.guid);
        }
        Ok(drivers)
    };
    Ok(Json(blocking(list).await?))
}

pub(crate) async fn create_driver(
    State(state): State<AppState>,
    Json(input): Json<DriverInput>,
) -> Result<Json<DriverDto>, ApiError> {
    state.check_writable()?;
    // Scan INFs outside the write lock so large driver trees never block other API edits.
    let share_scan = state.share.clone();
    let folder = input.folder.clone();
    let ids = blocking(move || {
        let path = share_scan.resolve(&folder)?;
        if !path.is_dir() {
            return Err(share::Error::Invalid(format!("driver folder '{folder}' does not exist in the share")).into());
        }
        Ok(inf::folder_hardware_ids(&path))
    })
    .await?;
    let lock = state.writable().await?;
    let share = state.share.clone();
    Ok(Json(
        blocking(move || {
            let _lock = lock;
            Ok(share.add_driver_with_ids(&input, &ids)?)
        })
        .await?,
    ))
}

pub(crate) async fn delete_driver(
    State(state): State<AppState>,
    Path(guid): Path<String>,
) -> Result<StatusCode, ApiError> {
    let lock = state.writable().await?;
    let share = state.share.clone();
    blocking(move || {
        let _lock = lock;
        Ok(share.delete_driver(&guid)?)
    })
    .await?;
    Ok(StatusCode::NO_CONTENT)
}

#[derive(Deserialize)]
pub(crate) struct RemoveDrivers {
    guids: Vec<String>,
    /// Also delete their folders on the share.
    #[serde(default)]
    files: bool,
}

pub(crate) async fn remove_drivers(
    State(state): State<AppState>,
    Json(input): Json<RemoveDrivers>,
) -> Result<Json<serde_json::Value>, ApiError> {
    let lock = state.writable().await?;
    let share = state.share.clone();
    if input.files {
        // Undo would bring back the entries, but not their files.
        crate::undo::skip();
    }
    let (deleted, problems) = blocking(move || {
        let folders = share.remove_drivers(&input.guids)?;
        drop(lock);
        Ok(if input.files {
            share.delete_driver_folders(&folders)
        } else {
            (0, Vec::new())
        })
    })
    .await?;
    Ok(Json(json!({ "deleted": deleted, "problems": problems })))
}

pub(crate) async fn list_packages(State(state): State<AppState>) -> Result<Json<Vec<PackageDto>>, ApiError> {
    let share = state.share.clone();
    Ok(Json(blocking(move || Ok(share.packages()?)).await?))
}

pub(crate) async fn create_package(
    State(state): State<AppState>,
    Json(input): Json<PackageInput>,
) -> Result<Json<PackageDto>, ApiError> {
    let lock = state.writable().await?;
    let share = state.share.clone();
    Ok(Json(
        blocking(move || {
            let _lock = lock;
            Ok(share.add_package(&input)?)
        })
        .await?,
    ))
}

pub(crate) async fn delete_package(
    State(state): State<AppState>,
    Path(guid): Path<String>,
) -> Result<StatusCode, ApiError> {
    let lock = state.writable().await?;
    let share = state.share.clone();
    blocking(move || {
        let _lock = lock;
        Ok(share.delete_package(&guid)?)
    })
    .await?;
    Ok(StatusCode::NO_CONTENT)
}

// ----- settings ---------------------------------------------------------

#[derive(Debug, Serialize, Deserialize)]
pub struct SettingsDoc {
    pub content: String,
    /// On a save: the text the edits started from. Without it the file is replaced as it is.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub base: Option<String>,
    /// On a read: `section\nname` of the values that are in the store of the server and empty here.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub stored: Vec<String>,
    /// On a save: lines with a stored value may go, and the value with them.
    #[serde(default, skip_serializing)]
    pub forget: bool,
}

pub(crate) async fn get_settings(
    State(state): State<AppState>,
    Path(file): Path<String>,
) -> Result<Json<SettingsDoc>, ApiError> {
    let file =
        SettingFile::parse(&file).ok_or_else(|| ApiError::new(StatusCode::NOT_FOUND, "unknown settings file"))?;
    let share = state.share.clone();
    Ok(Json(
        blocking(move || {
            Ok(SettingsDoc {
                content: share.settings(file)?,
                base: None,
                stored: share.stored_settings(file)?,
                forget: false,
            })
        })
        .await?,
    ))
}

pub(crate) async fn put_settings(
    State(state): State<AppState>,
    Path(file): Path<String>,
    Json(doc): Json<SettingsDoc>,
) -> Result<StatusCode, ApiError> {
    let lock = state.writable().await?;
    let file =
        SettingFile::parse(&file).ok_or_else(|| ApiError::new(StatusCode::NOT_FOUND, "unknown settings file"))?;
    let share = state.share.clone();
    blocking(move || {
        let _lock = lock;
        let lines = |text: &str| text.replace("\r\n", "\n");
        if let Some(base) = &doc.base {
            if lines(base) != lines(&share.settings(file)?) {
                return Err(ApiError::new(
                    StatusCode::CONFLICT,
                    "somebody else changed this file since you opened it",
                ));
            }
        }
        if !doc.forget {
            let lost = share.lost_settings(file, &doc.content)?;
            if !lost.is_empty() {
                return Err(ApiError::new(
                    StatusCode::PRECONDITION_FAILED,
                    format!("this save also deletes the stored password of {}", lost.join(", ")),
                ));
            }
        }
        Ok(share.save_settings(file, &doc.content)?)
    })
    .await?;
    Ok(StatusCode::NO_CONTENT)
}
