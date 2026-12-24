//! Operator status, `DriverPacks\Models.txt` queue, rule simulator,
//! bulk machine CSV import/export, and Autopilot hash CSV downloads.

use std::collections::{BTreeMap, BTreeSet};
use std::fs::{self, Metadata};
use std::path::{Path as FsPath, PathBuf};
use std::time::UNIX_EPOCH;

use axum::extract::{Path, State};
use axum::http::{header, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::Json;
use rdt_share::passwords::is_secret_name;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

use crate::model::{MachineDto, MachineVariable};
use crate::{blocking, ApiError, AppState};

const MAX_SIM_INI: usize = 256 * 1024;
const MAX_SIM_FACTS: usize = 64;
const MAX_IMPORT_CSV: usize = 2 * 1024 * 1024;

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct DriverPackInfo {
    pub make: String,
    pub key: String,
    pub complete: bool,
    detail: String,
    pub modified: u64,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct ModelQueueEntry {
    pub make: String,
    pub key: String,
    pub has_pack: bool,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
struct OsServicingInfo {
    guid: String,
    name: String,
    image_file: String,
    exists: bool,
    size_bytes: u64,
    modified: u64,
    /// `recorded`, `outdated` or `none`: whether PCs can check the file before they erase their disk.
    hash_state: &'static str,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct FileEntry {
    name: String,
    size_bytes: u64,
    modified: u64,
}

#[derive(Debug, Deserialize)]
pub(crate) struct ModelQueueInput {
    pub make: String,
    pub key: String,
}

#[derive(Debug, Deserialize)]
pub(crate) struct SimulateInput {
    content: String,
    #[serde(default)]
    facts: BTreeMap<String, String>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct MachineImportInput {
    csv: String,
    #[serde(default)]
    update_existing: bool,
}

fn mtime_secs(meta: &fs::Metadata) -> u64 {
    meta.modified()
        .ok()
        .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
        .map_or(0, |d| d.as_secs())
}

fn validate_model_token(label: &str, value: &str) -> Result<String, ApiError> {
    let trimmed = value.trim();
    if trimmed.is_empty()
        || trimmed.len() > 64
        || !trimmed
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.'))
    {
        return Err(ApiError::new(
            StatusCode::BAD_REQUEST,
            format!("{label} must be 1..=64 ASCII letters, digits, '-', '_', or '.'"),
        ));
    }
    Ok(trimmed.to_string())
}

/// The folders in `dir`, without links and without what RDT keeps for itself (`.rdt-*`).
fn pack_folders(dir: &FsPath) -> Vec<(String, PathBuf, Metadata)> {
    let Ok(entries) = fs::read_dir(dir) else {
        return Vec::new();
    };
    entries
        .flatten()
        .filter_map(|entry| {
            let name = entry.file_name().to_string_lossy().into_owned();
            let meta = fs::symlink_metadata(entry.path()).ok()?;
            let plain = meta.is_dir() && !rdt_share::mutation::is_link(&meta) && !name.starts_with('.');
            plain.then(|| (name, entry.path(), meta))
        })
        .collect()
}

pub(crate) fn scan_driver_packs(share: &FsPath) -> Vec<DriverPackInfo> {
    let base = share.join("DriverPacks");
    let mut packs = Vec::new();
    for (make, make_path, _) in pack_folders(&base) {
        let mut folders = Vec::new();
        for (key, path, meta) in pack_folders(&make_path) {
            // A pack for one operating system is a level deeper: DriverPacks\<root>\<Make>\<Key>.
            let has_marker = |path: &FsPath| path.join("DriverPack.txt").is_file();
            let scoped = pack_folders(&path);
            if has_marker(&path) || !scoped.iter().any(|(_, path, _)| has_marker(path)) {
                folders.push((make.clone(), key, path, meta));
            } else {
                let make = format!("{make}\\{key}");
                folders.extend(
                    scoped
                        .into_iter()
                        .map(|(key, path, meta)| (make.clone(), key, path, meta)),
                );
            }
        }
        for (make, key, path, k_meta) in folders {
            let marker = path.join("DriverPack.txt");
            let (complete, detail, modified) = match fs::metadata(&marker) {
                Ok(meta) if meta.is_file() => {
                    let first = fs::read_to_string(&marker)
                        .unwrap_or_default()
                        .lines()
                        .map(str::trim)
                        .find(|l| !l.is_empty())
                        .unwrap_or("")
                        .to_string();
                    (true, first, mtime_secs(&meta))
                }
                _ => (false, String::new(), mtime_secs(&k_meta)),
            };
            packs.push(DriverPackInfo {
                make,
                key,
                complete,
                detail,
                modified,
            });
        }
    }
    packs.sort_by(|a, b| {
        a.make
            .to_ascii_lowercase()
            .cmp(&b.make.to_ascii_lowercase())
            .then_with(|| a.key.to_ascii_lowercase().cmp(&b.key.to_ascii_lowercase()))
    });
    packs
}

pub(crate) fn read_model_queue(share: &FsPath, packs: &[DriverPackInfo]) -> crate::share::Result<Vec<ModelQueueEntry>> {
    let complete: BTreeSet<(String, String)> = packs
        .iter()
        .filter(|p| p.complete)
        .map(|p| (p.make.to_ascii_lowercase(), p.key.to_ascii_lowercase()))
        .collect();
    let mut entries = Vec::new();
    for line in rdt_share::drivers::read_models(share)?.lines() {
        let trimmed = line.trim();
        if trimmed.is_empty() || trimmed.starts_with('#') || trimmed.starts_with(';') {
            continue;
        }
        let mut parts = trimmed.split_whitespace();
        let (Some(make), Some(key)) = (parts.next(), parts.next()) else {
            continue;
        };
        let has_pack = complete.contains(&(make.to_ascii_lowercase(), key.to_ascii_lowercase()));
        entries.push(ModelQueueEntry {
            make: make.to_string(),
            key: key.to_string(),
            has_pack,
        });
    }
    Ok(entries)
}

fn scan_files(dir: &FsPath, prefix: &str, exts: &[&str]) -> Vec<FileEntry> {
    let mut out = Vec::new();
    let Ok(entries) = fs::read_dir(dir) else {
        return out;
    };
    for entry in entries.flatten() {
        let Ok(meta) = fs::symlink_metadata(entry.path()) else {
            continue;
        };
        if rdt_share::mutation::is_link(&meta) || !meta.is_file() {
            continue;
        }
        let name = entry.file_name().to_string_lossy().into_owned();
        let lower = name.to_ascii_lowercase();
        if exts.iter().any(|ext| lower.ends_with(ext)) {
            let label = if prefix.is_empty() {
                name
            } else {
                format!("{prefix}/{name}")
            };
            out.push(FileEntry {
                name: label,
                size_bytes: meta.len(),
                modified: mtime_secs(&meta),
            });
        }
    }
    out.sort_by_key(|a| a.name.to_ascii_lowercase());
    out
}

pub(crate) async fn status(State(state): State<AppState>) -> Result<Json<Value>, ApiError> {
    let share = state.share.clone();
    Ok(Json(
        blocking(move || {
            let root = share.root();
            let driver_packs = scan_driver_packs(root);
            let model_queue = read_model_queue(root, &driver_packs)?;
            let os_servicing: Vec<OsServicingInfo> = share
                .operating_systems()?
                .into_iter()
                .map(|os| {
                    let rel = os.image_file.replace('\\', "/");
                    let path = root.join(rel.trim_start_matches('/'));
                    let (exists, size_bytes, modified) = match fs::metadata(&path) {
                        Ok(meta) if meta.is_file() => (true, meta.len(), mtime_secs(&meta)),
                        _ => (false, 0, 0),
                    };
                    OsServicingInfo {
                        guid: os.guid,
                        name: os.name,
                        image_file: os.image_file,
                        exists,
                        size_bytes,
                        modified,
                        hash_state: if exists { crate::filehash::state(&path) } else { "none" },
                    }
                })
                .collect();
            let previous_backups = scan_files(&root.join("Servicing").join("Previous"), "", &[".wim", ".esd"]).len();
            let mut boot_media = scan_files(&root.join("Boot"), "", &[".wim", ".iso"]);
            boot_media.extend(scan_files(&root.join("Boot").join("x64"), "x64", &[".wim", ".iso"]));
            let autopilot_count = scan_files(&root.join("Autopilot"), "", &[".csv"]).len();
            Ok(json!({
                "driverPacks": driver_packs,
                "modelQueue": model_queue,
                "osServicing": os_servicing,
                "previousBackups": previous_backups,
                "bootMedia": boot_media,
                "autopilotCount": autopilot_count,
            }))
        })
        .await?,
    ))
}

pub(crate) async fn update_models(state: AppState, input: ModelQueueInput, add: bool) -> Result<Json<Value>, ApiError> {
    let make = validate_model_token("make", &input.make)?;
    let key = validate_model_token("key", &input.key)?;
    let lock = state.writable().await?;
    let share = state.share.clone();
    Ok(Json(
        blocking(move || {
            let _lock = lock;
            let root = share.root();
            let rel = FsPath::new("DriverPacks/Models.txt");
            rdt_share::mutation::ensure_plain(root, rel).map_err(crate::share::Error::from)?;
            let names_it = |line: &str| {
                let mut words = line.split_whitespace();
                [&make, &key]
                    .into_iter()
                    .all(|wanted| words.next().is_some_and(|word| word.eq_ignore_ascii_case(wanted)))
            };
            let queue = rdt_share::drivers::read_models(root).map_err(crate::share::Error::from)?;
            let changed = add != queue.lines().any(names_it);
            if changed {
                rdt_share::drivers::edit_models(root, |text| {
                    let end = if text.contains("\r\n") { "\r\n" } else { "\n" };
                    let kept = text.split_inclusive('\n').filter(|line| add || !names_it(line));
                    let mut out: String = kept.collect();
                    if add {
                        if !out.is_empty() && !out.ends_with('\n') {
                            out.push_str(end);
                        }
                        out.push_str(&format!("{make} {key}{end}"));
                    }
                    out
                })
                .map_err(crate::share::Error::from)?;
            }
            let packs = scan_driver_packs(root);
            Ok(json!({ "modelQueue": read_model_queue(root, &packs)?, "changed": changed }))
        })
        .await?,
    ))
}

pub(crate) async fn add_model(
    State(state): State<AppState>,
    Json(input): Json<ModelQueueInput>,
) -> Result<Json<Value>, ApiError> {
    update_models(state, input, true).await
}

pub(crate) async fn remove_model(
    State(state): State<AppState>,
    Json(input): Json<ModelQueueInput>,
) -> Result<Json<Value>, ApiError> {
    update_models(state, input, false).await
}

// ----- rule simulator ---------------------------------------------------

fn is_redactable_value(value: &str) -> bool {
    value.len() >= 4
        && !matches!(
            value.trim().to_ascii_lowercase().as_str(),
            "yes" | "no" | "true" | "false"
        )
}

pub(crate) async fn simulate_settings(Json(input): Json<SimulateInput>) -> Result<Json<Value>, ApiError> {
    if input.content.len() > MAX_SIM_INI {
        return Err(ApiError::new(
            StatusCode::PAYLOAD_TOO_LARGE,
            "INI content exceeds 256 KB limit",
        ));
    }
    if input.facts.len() > MAX_SIM_FACTS {
        return Err(ApiError::new(
            StatusCode::BAD_REQUEST,
            "at most 64 simulation facts are allowed",
        ));
    }
    let mut engine = rdt_core::settings::engine::Engine::new(rdt_core::settings::ini::Ini::parse(&input.content));
    for (k, v) in &input.facts {
        let key = k.trim();
        if !key.is_empty() {
            engine.env_mut().set(key, v);
        }
    }
    let result = engine.resolve();
    let mut secrets: Vec<String> = result
        .env
        .iter()
        .filter(|(k, _)| is_secret_name(k))
        .flat_map(|(_, v)| [v.clone(), engine.substitute(v, &mut Vec::new())])
        .filter(|v| is_redactable_value(v))
        .collect();
    secrets.sort_by_key(|s| std::cmp::Reverse(s.len()));
    let redact = |line: String| secrets.iter().fold(line, |s, sec| s.replace(sec, "[redacted]"));

    let trace: Vec<String> = result
        .trace
        .iter()
        .map(|ev| match ev {
            rdt_core::settings::engine::TraceEvent::KeySet { section, key, .. } if is_secret_name(key) => {
                format!("SET: [{section}] {key} = [redacted]")
            }
            _ => redact(ev.to_string()),
        })
        .collect();
    let mut vars: Vec<(&String, &String)> = result.env.iter().collect();
    vars.sort();
    let variables: Vec<Value> = vars
        .into_iter()
        .map(|(k, v)| {
            let shown = if is_secret_name(k) {
                "[redacted]".to_string()
            } else {
                redact(v.clone())
            };
            json!({ "key": k, "value": shown })
        })
        .collect();
    Ok(Json(json!({ "variables": variables, "trace": trace })))
}

// ----- machine CSV import / export --------------------------------------

fn csv_escape(field: &str) -> String {
    if field.contains([',', '"', '\r', '\n']) {
        format!("\"{}\"", field.replace('"', "\"\""))
    } else {
        field.to_string()
    }
}

/// RFC 4180. Excel separates by semicolons in countries with a decimal comma: the header line tells.
fn parse_csv(input: &str) -> Vec<Vec<String>> {
    let text = input.strip_prefix('\u{feff}').unwrap_or(input);
    let header = text.lines().next().unwrap_or_default();
    let separator = if header.contains(';') && !header.contains(',') {
        ';'
    } else {
        ','
    };
    let mut rows = Vec::new();
    let mut row = Vec::new();
    let mut field = String::new();
    let mut chars = text.chars().peekable();
    let mut in_quotes = false;
    while let Some(c) = chars.next() {
        if in_quotes {
            if c == '"' {
                if chars.peek() == Some(&'"') {
                    field.push('"');
                    chars.next();
                } else {
                    in_quotes = false;
                }
            } else {
                field.push(c);
            }
        } else {
            match c {
                '"' if field.is_empty() => in_quotes = true,
                c if c == separator => {
                    row.push(std::mem::take(&mut field));
                }
                '\r' => {
                    if chars.peek() == Some(&'\n') {
                        chars.next();
                    }
                    row.push(std::mem::take(&mut field));
                    rows.push(std::mem::take(&mut row));
                }
                '\n' => {
                    row.push(std::mem::take(&mut field));
                    rows.push(std::mem::take(&mut row));
                }
                _ => field.push(c),
            }
        }
    }
    if !field.is_empty() || !row.is_empty() {
        row.push(field);
        rows.push(row);
    }
    rows
}

fn machine_var<'a>(m: &'a MachineDto, name: &str) -> &'a str {
    m.variables
        .iter()
        .find(|v| v.name.eq_ignore_ascii_case(name))
        .map_or("", |v| v.value.as_str())
}

fn mac_key(mac: &str) -> String {
    mac.chars()
        .filter(|c| !matches!(c, ':' | '-' | '.' | ' '))
        .flat_map(char::to_lowercase)
        .collect()
}

pub(crate) async fn export_machines_csv(State(state): State<AppState>) -> Result<Response, ApiError> {
    let share = state.share.clone();
    let csv = blocking(move || {
        let machines = share.machines()?;
        let mut out = String::from(
            "ComputerName,Description,SerialNumber,UUID,AssetTag,MacAddresses,TaskSequenceID,JoinDomain,MachineObjectOU,TimeZoneName,Applications\r\n",
        );
        for m in machines {
            let fields = [
                machine_var(&m, "OSDComputerName").to_string(),
                m.description.clone(),
                m.serial_number.clone(),
                m.uuid.clone(),
                m.asset_tag.clone(),
                m.mac_addresses.join(";"),
                machine_var(&m, "TaskSequenceID").to_string(),
                machine_var(&m, "JoinDomain").to_string(),
                machine_var(&m, "MachineObjectOU").to_string(),
                machine_var(&m, "TimeZoneName").to_string(),
                m.applications.join(";"),
            ];
            out.push_str(&fields.iter().map(|s| csv_escape(s)).collect::<Vec<_>>().join(","));
            out.push_str("\r\n");
        }
        Ok(out)
    })
    .await?;
    Ok((
        [
            (header::CONTENT_TYPE, "text/csv; charset=utf-8"),
            (header::CONTENT_DISPOSITION, "attachment; filename=\"rdt-machines.csv\""),
            (header::CACHE_CONTROL, "no-store"),
        ],
        csv,
    )
        .into_response())
}

fn find_matching_machine<'a>(existing: &'a [MachineDto], dto: &MachineDto) -> Option<&'a MachineDto> {
    let sn = dto.serial_number.trim().to_ascii_lowercase();
    let uuid = dto.uuid.trim().to_ascii_lowercase();
    let macs: BTreeSet<String> = dto.mac_addresses.iter().map(|m| mac_key(m)).collect();
    existing.iter().find(|m| {
        (!sn.is_empty() && m.serial_number.trim().eq_ignore_ascii_case(&sn))
            || (!uuid.is_empty() && m.uuid.trim().eq_ignore_ascii_case(&uuid))
            || m.mac_addresses.iter().any(|mac| macs.contains(&mac_key(mac)))
    })
}

pub(crate) async fn import_machines_csv(
    State(state): State<AppState>,
    Json(input): Json<MachineImportInput>,
) -> Result<Json<Value>, ApiError> {
    if input.csv.len() > MAX_IMPORT_CSV {
        return Err(ApiError::new(
            StatusCode::PAYLOAD_TOO_LARGE,
            "CSV payload exceeds 2 MB limit",
        ));
    }
    let lock = state.writable().await?;
    let share = state.share.clone();
    Ok(Json(
        blocking(move || {
            let _lock = lock;
            let rows = parse_csv(&input.csv);
            let Some((headers, body)) = rows.split_first() else {
                return Err(ApiError::new(StatusCode::BAD_REQUEST, "CSV is empty"));
            };
            let header_names: Vec<String> = headers.iter().map(|h| h.trim().to_string()).collect();
            let named = |variable: &str| {
                let name = |column: &str| match column.to_ascii_lowercase().as_str() {
                    "computername" => "OSDComputerName".to_string(),
                    "macaddress" => "MacAddresses".to_string(),
                    _ => column.to_string(),
                };
                header_names.iter().any(|c| name(c).eq_ignore_ascii_case(variable))
            };
            let (mut created, mut updated, mut skipped) = (0u64, 0u64, 0u64);
            let mut errors = Vec::new();
            // All rows in memory and one save: a list is imported as a whole or not at all.
            let mut machines = share.edit_machines()?;

            for (idx, row) in body.iter().enumerate() {
                if row.iter().all(|c| c.trim().is_empty()) {
                    continue;
                }
                let line_no = idx + 2;
                let mut dto = MachineDto::default();
                let mut vars = Vec::new();
                for (col, raw_val) in header_names.iter().zip(row.iter()) {
                    let val = raw_val.trim();
                    if col.is_empty() || val.is_empty() {
                        continue;
                    }
                    match col.to_ascii_lowercase().as_str() {
                        "computername" | "osdcomputername" => vars.push(MachineVariable {
                            name: "OSDComputerName".into(),
                            value: val.into(),
                        }),
                        "description" => dto.description = val.into(),
                        "serialnumber" => dto.serial_number = val.into(),
                        "uuid" => dto.uuid = val.into(),
                        "assettag" => dto.asset_tag = val.into(),
                        "macaddresses" | "macaddress" => {
                            dto.mac_addresses = val
                                .split([';', ',', ' '])
                                .map(str::trim)
                                .filter(|s| !s.is_empty())
                                .map(String::from)
                                .collect();
                        }
                        "tasksequenceid" => vars.push(MachineVariable {
                            name: "TaskSequenceID".into(),
                            value: val.into(),
                        }),
                        "joindomain" => vars.push(MachineVariable {
                            name: "JoinDomain".into(),
                            value: val.into(),
                        }),
                        "joinworkgroup" => vars.push(MachineVariable {
                            name: "JoinWorkgroup".into(),
                            value: val.into(),
                        }),
                        "machineobjectou" => vars.push(MachineVariable {
                            name: "MachineObjectOU".into(),
                            value: val.into(),
                        }),
                        "timezonename" => vars.push(MachineVariable {
                            name: "TimeZoneName".into(),
                            value: val.into(),
                        }),
                        "applications" => {
                            dto.applications = val
                                .split([';', ','])
                                .map(str::trim)
                                .filter(|s| !s.is_empty())
                                .map(String::from)
                                .collect();
                        }
                        _ => vars.push(MachineVariable {
                            name: col.clone(),
                            value: val.into(),
                        }),
                    }
                }
                dto.variables = vars;
                let known = find_matching_machine(machines.known(), &dto).cloned();
                if let Some(known) = &known {
                    if !input.update_existing {
                        skipped += 1;
                        continue;
                    }
                    // A column that is missing says nothing. The export has none for a password, for example.
                    let kept = known.variables.iter().filter(|v| !named(&v.name));
                    dto.variables.extend(kept.cloned());
                    let keep = |column: &str, field: &mut String, old: &String| {
                        if !named(column) {
                            field.clone_from(old);
                        }
                    };
                    keep("Description", &mut dto.description, &known.description);
                    keep("SerialNumber", &mut dto.serial_number, &known.serial_number);
                    keep("UUID", &mut dto.uuid, &known.uuid);
                    keep("AssetTag", &mut dto.asset_tag, &known.asset_tag);
                    if !named("MacAddresses") {
                        dto.mac_addresses.clone_from(&known.mac_addresses);
                    }
                    if !named("Applications") {
                        dto.applications.clone_from(&known.applications);
                    }
                }
                match machines.put(known.as_ref().map(|m| m.guid.as_str()), &dto) {
                    Ok(_) if known.is_some() => updated += 1,
                    Ok(_) => created += 1,
                    Err(e) => errors.push(format!("line {line_no}: {e}")),
                }
            }
            if created + updated > 0 {
                share.save_machines(&machines)?;
            }
            Ok(json!({
                "created": created,
                "updated": updated,
                "skipped": skipped,
                "errors": errors,
            }))
        })
        .await?,
    ))
}

// ----- Autopilot hash CSV downloads -------------------------------------

pub(crate) async fn list_autopilot(State(state): State<AppState>) -> Result<Json<Vec<FileEntry>>, ApiError> {
    let share = state.share.clone();
    Ok(Json(
        blocking(move || Ok(scan_files(&share.root().join("Autopilot"), "", &[".csv"]))).await?,
    ))
}

/// One file with every column that any of them has: the group tag is only in those of PCs that have one.
fn merge_csv(texts: &[String]) -> String {
    let files: Vec<_> = texts.iter().map(|text| parse_csv(text)).collect();
    let mut columns: Vec<&str> = Vec::new();
    for name in files.iter().filter_map(|rows| rows.first()).flatten() {
        if !columns.iter().any(|known| known.eq_ignore_ascii_case(name.trim())) {
            columns.push(name.trim());
        }
    }
    let line = |fields: Vec<String>| fields.join(",") + "\r\n";
    let mut out = line(columns.iter().map(|name| csv_escape(name)).collect());
    for rows in &files {
        let Some((header, body)) = rows.split_first() else {
            continue;
        };
        for row in body
            .iter()
            .filter(|row| row.iter().any(|field| !field.trim().is_empty()))
        {
            let field = |column: &&str| {
                let at = header.iter().position(|name| name.trim().eq_ignore_ascii_case(column));
                at.and_then(|at| row.get(at))
                    .map_or(String::new(), |field| csv_escape(field))
            };
            out.push_str(&line(columns.iter().map(field).collect()));
        }
    }
    out
}

pub(crate) async fn download_autopilot_all(State(state): State<AppState>) -> Result<Response, ApiError> {
    let share = state.share.clone();
    let merged = blocking(move || {
        let dir = share.root().join("Autopilot");
        let files = scan_files(&dir, "", &[".csv"]);
        if files.is_empty() {
            return Err(ApiError::new(StatusCode::NOT_FOUND, "no Autopilot CSV files found"));
        }
        let texts = files
            .iter()
            .filter_map(|file| fs::read_to_string(dir.join(&file.name)).ok());
        Ok(merge_csv(&texts.collect::<Vec<_>>()))
    })
    .await?;
    Ok((
        [
            (header::CONTENT_TYPE, "text/csv; charset=utf-8"),
            (
                header::CONTENT_DISPOSITION,
                "attachment; filename=\"autopilot-all.csv\"",
            ),
            (header::CACHE_CONTROL, "no-store"),
        ],
        merged,
    )
        .into_response())
}

pub(crate) async fn download_autopilot_file(
    State(state): State<AppState>,
    Path(file): Path<String>,
) -> Result<Response, ApiError> {
    if file.is_empty()
        || file.contains('/')
        || file.contains('\\')
        || file.contains("..")
        || !file.to_ascii_lowercase().ends_with(".csv")
        || !file
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.'))
    {
        return Err(ApiError::new(StatusCode::BAD_REQUEST, "invalid Autopilot filename"));
    }
    let share = state.share.clone();
    let name = file.clone();
    let body = blocking(move || {
        let rel = FsPath::new("Autopilot").join(&name);
        rdt_share::mutation::ensure_plain(share.root(), &rel).map_err(crate::share::Error::from)?;
        let path = share.root().join("Autopilot").join(&name);
        fs::read_to_string(&path).map_err(|e| {
            if e.kind() == std::io::ErrorKind::NotFound {
                ApiError::new(StatusCode::NOT_FOUND, format!("Autopilot file {name} not found"))
            } else {
                crate::share::Error::from(e).into()
            }
        })
    })
    .await?;
    let disp = format!("attachment; filename=\"{file}\"");
    Ok((
        [
            (header::CONTENT_TYPE.as_str(), "text/csv; charset=utf-8".to_string()),
            (header::CONTENT_DISPOSITION.as_str(), disp),
            (header::CACHE_CONTROL.as_str(), "no-store".to_string()),
        ],
        body,
    )
        .into_response())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::share::Share;
    use axum::body::Body;
    use axum::extract::Request;
    use tower::ServiceExt;

    fn test_app(dir: &FsPath) -> (axum::Router, AppState) {
        let state = AppState::new(Share::new(dir).unwrap(), Some("admin-tok".into()), false)
            .with_tech_token(Some("tech-tok".into()));
        (crate::router(state.clone()), state)
    }

    async fn read_body(resp: Response) -> String {
        let bytes = axum::body::to_bytes(resp.into_body(), usize::MAX).await.unwrap();
        String::from_utf8(bytes.to_vec()).unwrap()
    }

    #[tokio::test]
    async fn ops_status_and_models_queue_round_trip() {
        let dir = tempfile::tempdir().unwrap();
        fs::create_dir_all(dir.path().join("DriverPacks/Lenovo/21CB")).unwrap();
        fs::write(dir.path().join("DriverPacks/Lenovo/21CB/DriverPack.txt"), "v2.1\n").unwrap();
        fs::create_dir_all(dir.path().join("DriverPacks/Dell/0A6C")).unwrap();
        fs::create_dir_all(dir.path().join("DriverPacks/.rdt-payloads/sha256/ab")).unwrap();
        let scoped = dir.path().join("DriverPacks/Windows 11 x64/HP/8B41");
        fs::create_dir_all(&scoped).unwrap();
        fs::write(scoped.join("DriverPack.txt"), "v1\n").unwrap();
        fs::create_dir_all(scoped.with_file_name("8B42")).unwrap();
        fs::create_dir_all(dir.path().join("Servicing/Previous")).unwrap();
        fs::write(dir.path().join("Servicing/Previous/old.wim"), b"wim").unwrap();
        fs::create_dir_all(dir.path().join("Boot/x64")).unwrap();
        fs::write(dir.path().join("Boot/x64/LiteTouchPE_x64.wim"), b"boot").unwrap();
        fs::create_dir_all(dir.path().join("Autopilot")).unwrap();
        fs::write(dir.path().join("Autopilot/SN1.csv"), "Serial,Hash\r\nSN1,h1\r\n").unwrap();

        let (app, _) = test_app(dir.path());
        let add_req = Request::post("/api/ops/models")
            .header("Authorization", "Bearer tech-tok")
            .header("Content-Type", "application/json")
            .body(Body::from(json!({"make":"Lenovo","key":"21CB"}).to_string()))
            .unwrap();
        let added: Value = serde_json::from_str(&read_body(app.clone().oneshot(add_req).await.unwrap()).await).unwrap();
        assert_eq!(added["changed"], true);
        let again = Request::post("/api/ops/models")
            .header("Authorization", "Bearer tech-tok")
            .header("Content-Type", "application/json")
            .body(Body::from(json!({"make":"LENOVO","key":"21cb"}).to_string()))
            .unwrap();
        let again: Value = serde_json::from_str(&read_body(app.clone().oneshot(again).await.unwrap()).await).unwrap();
        assert_eq!(again["changed"], false, "undo must not remove what was there before");

        let st_req = Request::get("/api/ops/status")
            .header("Authorization", "Bearer tech-tok")
            .body(Body::empty())
            .unwrap();
        let st: Value = serde_json::from_str(&read_body(app.clone().oneshot(st_req).await.unwrap()).await).unwrap();
        let packs: Vec<_> = st["driverPacks"]
            .as_array()
            .unwrap()
            .iter()
            .map(|p| (&p["make"], &p["complete"]))
            .collect();
        assert_eq!(
            json!(packs),
            json!([
                ["Dell", false],
                ["Lenovo", true],
                ["Windows 11 x64\\HP", true],
                ["Windows 11 x64\\HP", false]
            ])
        );
        assert_eq!(st["modelQueue"][0]["hasPack"], true);
        assert_eq!(st["previousBackups"], 1);
        assert_eq!(st["bootMedia"].as_array().unwrap().len(), 1);
        assert_eq!(st["autopilotCount"], 1);

        let rm_req = Request::post("/api/ops/models/remove")
            .header("Authorization", "Bearer tech-tok")
            .header("Content-Type", "application/json")
            .body(Body::from(json!({"make":"lenovo","key":"21cb"}).to_string()))
            .unwrap();
        let rm: Value = serde_json::from_str(&read_body(app.oneshot(rm_req).await.unwrap()).await).unwrap();
        assert!(rm["modelQueue"].as_array().unwrap().is_empty());
    }

    #[tokio::test]
    async fn simulate_settings_resolves_and_redacts_secrets() {
        let dir = tempfile::tempdir().unwrap();
        let (app, _) = test_app(dir.path());
        let ini = "[Settings]\nPriority=Default\n[Default]\nOSDComputerName=LAB-%SerialNumber%\nAdminPassword=SuperSecret123\nSkipAdminPassword=YES\n";
        let req = Request::post("/api/settings/simulate")
            .header("Authorization", "Bearer admin-tok")
            .header("Content-Type", "application/json")
            .body(Body::from(
                json!({"content": ini, "facts": {"SerialNumber": "XYZ99"}}).to_string(),
            ))
            .unwrap();
        let resp = app.oneshot(req).await.unwrap();
        assert_eq!(resp.status(), StatusCode::OK);
        let text = read_body(resp).await;
        assert!(!text.contains("SuperSecret123"));
        let val: Value = serde_json::from_str(&text).unwrap();
        let vars = val["variables"].as_array().unwrap();
        assert!(vars
            .iter()
            .any(|v| v["key"] == "osdcomputername" && v["value"] == "LAB-XYZ99"));
        assert!(vars
            .iter()
            .any(|v| v["key"] == "adminpassword" && v["value"] == "[redacted]"));
        assert!(vars
            .iter()
            .any(|v| v["key"] == "skipadminpassword" && v["value"] == "YES"));
    }

    #[tokio::test]
    async fn machines_csv_import_export_autopilot_rbac_and_audit() {
        let dir = tempfile::tempdir().unwrap();
        fs::create_dir_all(dir.path().join("Autopilot")).unwrap();
        fs::write(
            dir.path().join("Autopilot/A.csv"),
            "Device Serial Number,Hardware Hash\r\nSN1,HASH1\r\n",
        )
        .unwrap();
        fs::write(
            dir.path().join("Autopilot/B.csv"),
            "Device Serial Number,Hardware Hash,Group Tag\r\nSN2,HASH2,Lab\r\n",
        )
        .unwrap();

        let (app, _) = test_app(dir.path());
        let csv = "ComputerName,Description,SerialNumber,MacAddresses,CustomTag\r\nPC-1,\"Lab, 1\",SN1,00:11:22:33:44:55,Blue\r\nPC-BAD,NoId,,,\r\n";
        let imp = Request::post("/api/machines/import")
            .header("Authorization", "Bearer tech-tok")
            .header("Content-Type", "application/json")
            .body(Body::from(json!({"csv": csv, "updateExisting": false}).to_string()))
            .unwrap();
        let imp_res: Value = serde_json::from_str(&read_body(app.clone().oneshot(imp).await.unwrap()).await).unwrap();
        assert_eq!(imp_res["created"], 1);
        assert_eq!(imp_res["errors"].as_array().unwrap().len(), 1);

        let imp_upd = Request::post("/api/machines/import")
            .header("Authorization", "Bearer tech-tok")
            .header("Content-Type", "application/json")
            .body(Body::from(
                json!({"csv": "ComputerName,SerialNumber\r\nPC-1-NEW,SN1\r\n", "updateExisting": true}).to_string(),
            ))
            .unwrap();
        let upd_res: Value =
            serde_json::from_str(&read_body(app.clone().oneshot(imp_upd).await.unwrap()).await).unwrap();
        assert_eq!(upd_res["updated"], 1);

        let exp = Request::get("/api/machines/export.csv")
            .header("Authorization", "Bearer tech-tok")
            .body(Body::empty())
            .unwrap();
        let exp_text = read_body(app.clone().oneshot(exp).await.unwrap()).await;
        assert!(exp_text.contains("PC-1-NEW") && exp_text.contains("SN1"));

        let all_ap = Request::get("/api/autopilot/all.csv")
            .header("Authorization", "Bearer tech-tok")
            .body(Body::empty())
            .unwrap();
        let ap_text = read_body(app.clone().oneshot(all_ap).await.unwrap()).await;
        assert_eq!(
            ap_text,
            "Device Serial Number,Hardware Hash,Group Tag\r\nSN1,HASH1,\r\nSN2,HASH2,Lab\r\n"
        );
        let bad_ap = Request::get("/api/autopilot/..%2FControl%2FSettings.xml")
            .header("Authorization", "Bearer admin-tok")
            .body(Body::empty())
            .unwrap();
        assert_eq!(
            app.clone().oneshot(bad_ap).await.unwrap().status(),
            StatusCode::BAD_REQUEST
        );

        // RBAC checks + audit trail.
        let tech_settings = Request::get("/api/settings/customsettings")
            .header("Authorization", "Bearer tech-tok")
            .body(Body::empty())
            .unwrap();
        assert_eq!(
            app.clone().oneshot(tech_settings).await.unwrap().status(),
            StatusCode::FORBIDDEN
        );
        let tech_audit = Request::get("/api/audit")
            .header("Authorization", "Bearer tech-tok")
            .body(Body::empty())
            .unwrap();
        assert_eq!(
            app.clone().oneshot(tech_audit).await.unwrap().status(),
            StatusCode::FORBIDDEN
        );
        let admin_audit = Request::get("/api/audit")
            .header("Authorization", "Bearer admin-tok")
            .body(Body::empty())
            .unwrap();
        let entries: Value = serde_json::from_str(&read_body(app.oneshot(admin_audit).await.unwrap()).await).unwrap();
        let arr = entries.as_array().unwrap();
        assert!(arr.len() >= 2);
        assert!(arr
            .iter()
            .any(|e| e["role"] == "technician" && e["path"] == "/api/machines/import"));
    }
}
