//! One ZIP file with what somebody needs to help with a run: log, summary, hardware, sequence, rules
//! and versions, all without secrets, and a list of what was taken out.

use std::io::{Cursor, Write};
use std::path::Path as FsPath;

use axum::extract::{Path, State};
use axum::http::{header, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::Extension;
use rdt_share::passwords::{control_files, is_filtered};
use rdt_share::settings::decode_text;
use serde_json::{json, Value};
use zip::write::SimpleFileOptions;

use super::redact::{self, Redactor, Removed};
use crate::model::MachineDto;
use crate::{audit, blocking, finish, share, ApiError, AppState};

const RULES: [&str; 2] = ["CustomSettings.ini", "Bootstrap.ini"];
const NOTE: &str = "\
This file holds the data of one deployment for support.

Taken out: passwords, tokens, product keys and recovery keys. REMOVED.txt lists each place, never the
value. Still in it: names of computers, users and servers, addresses, serial numbers and paths. Read it
before you pass it on.
";

struct Bundle {
    redactor: Redactor,
    files: Vec<(String, Vec<u8>)>,
    removed: Vec<String>,
}

impl Bundle {
    fn note(&mut self, name: &str, removed: Vec<Removed>) {
        self.removed.extend(removed.into_iter().map(|r| match r.line {
            0 => format!("{name}: {}", r.what),
            line => format!("{name}, line {line}: {}", r.what),
        }));
    }

    fn text(&mut self, name: &str, text: &str) {
        let (clean, removed) = self.redactor.text(text);
        self.note(name, removed);
        self.files.push((name.into(), clean.into_bytes()));
    }

    fn json(&mut self, name: &str, value: &Value) {
        let (clean, removed) = self.redactor.json(value);
        self.note(name, removed);
        let bytes = serde_json::to_vec_pretty(&clean).unwrap_or_default();
        self.files.push((name.into(), bytes));
    }

    /// A file of the share, without what stands in its places for passwords. One that is not there is left out.
    fn file(&mut self, name: &str, root: &FsPath, path: &str) -> Result<(), ApiError> {
        if let Some(text) = texts(root, path)?.first() {
            let (clean, removed) = if path.ends_with(".ini") {
                redact::rules(text)
            } else {
                redact::xml(text).map_err(|error| refuse(path, &error))?
            };
            self.note(name, removed);
            self.text(name, &clean);
        }
        Ok(())
    }

    fn pack(mut self) -> zip::result::ZipResult<Vec<u8>> {
        self.files.insert(0, ("README.txt".into(), NOTE.into()));
        let mut list = self.removed.join("\r\n");
        if list.is_empty() {
            list = "Nothing was taken out.".into();
        }
        self.files
            .push(("REMOVED.txt".into(), format!("{list}\r\n").into_bytes()));
        let mut zip = zip::ZipWriter::new(Cursor::new(Vec::new()));
        for (name, bytes) in &self.files {
            zip.start_file(name.as_str(), SimpleFileOptions::default())?;
            zip.write_all(bytes)?;
        }
        Ok(zip.finish()?.into_inner())
    }
}

fn refuse(path: &str, error: &dyn std::fmt::Display) -> ApiError {
    let text = format!("nothing was passed on, because {path} cannot be checked for passwords: {error}");
    ApiError::new(StatusCode::CONFLICT, text)
}

/// A file of the share as text, nothing when it is not there or empty. MDT also saved files in the code page
/// of Windows. Those give two texts: with their letters, and as the engine reads them (it takes everything
/// for UTF-8), because a log has a password the way the engine used it.
fn texts(root: &FsPath, path: &str) -> Result<Vec<String>, ApiError> {
    let bytes = match std::fs::read(root.join(path)) {
        Ok(bytes) => bytes,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(error) => return Err(refuse(path, &error)),
    };
    let mut texts = match decode_text(bytes.clone()) {
        Ok(text) => vec![text],
        Err(error) if bytes.starts_with(&[0xFF, 0xFE]) || bytes.starts_with(&[0xFE, 0xFF]) => {
            return Err(refuse(path, &error))
        }
        Err(_) => vec![
            bytes.iter().map(|byte| char::from(*byte)).collect(),
            String::from_utf8_lossy(&bytes).into_owned(),
        ],
    };
    texts.retain(|text| !text.trim().is_empty());
    Ok(texts)
}

/// Values of all rules, machine records, answer files and sequences: one of them can stand in any log.
fn share_secrets(root: &FsPath) -> Result<Vec<String>, ApiError> {
    let wanted = |path: &str| {
        let path = path.to_lowercase();
        is_filtered(&path)
            || path.ends_with("/ts.xml")
            || (path.starts_with("task sequences/") && path.ends_with(".xml"))
    };
    let mut values = Vec::new();
    for path in control_files(root, wanted).map_err(|error| refuse("Control", &error))? {
        for text in texts(root, &path)? {
            if path.to_lowercase().ends_with(".ini") {
                values.extend(redact::values_of_rules(&text));
            } else {
                values.extend(redact::values_of_xml(&text).map_err(|error| refuse(&path, &error))?);
            }
        }
    }
    Ok(values)
}

/// Knows every secret of the server and its share. An error when it cannot know them all: then nothing
/// may leave the server.
pub(super) fn redactor(state: &AppState) -> Result<Redactor, ApiError> {
    let mut values = super::known_secrets(state);
    values.extend(share_secrets(state.share.root())?);
    let stored = state.share.store().map_err(|error| {
        let text = format!("nothing was passed on, because its passwords could not be hidden: {error}");
        ApiError::new(StatusCode::CONFLICT, text)
    })?;
    values.extend(stored.iter().flat_map(|store| store.values()));
    Ok(Redactor::new(values))
}

/// The machine record of the PC, by serial number, MAC address or name.
fn machine_of(machines: Vec<MachineDto>, summary: &Value) -> Option<MachineDto> {
    let plain = |text: &str| {
        text.chars()
            .filter(char::is_ascii_alphanumeric)
            .collect::<String>()
            .to_ascii_lowercase()
    };
    let hardware = &summary["Hardware"];
    let serial = hardware["SerialNumber"].as_str().unwrap_or_default().trim();
    let macs: Vec<String> = hardware["Network"]
        .as_array()
        .into_iter()
        .flatten()
        .map(|adapter| plain(adapter["Mac"].as_str().unwrap_or_default()))
        .filter(|mac| !mac.is_empty())
        .collect();
    let name = summary["ComputerName"].as_str().unwrap_or_default();
    let named = |m: &MachineDto| {
        m.variables
            .iter()
            .any(|v| v.name.eq_ignore_ascii_case("OSDComputerName") && v.value.eq_ignore_ascii_case(name))
    };
    machines.into_iter().find(|m| {
        (!serial.is_empty() && m.serial_number.trim().eq_ignore_ascii_case(serial))
            || m.mac_addresses.iter().any(|mac| macs.contains(&plain(mac)))
            || (!name.is_empty() && named(m))
    })
}

fn collect(state: &AppState, received: u64, summary: &Value, log: &str) -> Result<Bundle, ApiError> {
    let mut bundle = Bundle {
        redactor: redactor(state)?,
        files: Vec::new(),
        removed: Vec::new(),
    };
    let root = state.share.root();
    bundle.text("deployment.log", log);
    bundle.json("summary.json", summary);

    let text = |name: &str| summary[name].as_str().unwrap_or_default();
    // Engines before 2027 send only the name.
    let (id, name) = (text("TaskSequenceId"), text("TaskSequence"));
    let sequence = state.share.task_sequences().unwrap_or_default().into_iter().find(|ts| {
        if id.is_empty() {
            ts.name == name || ts.id.eq_ignore_ascii_case(name)
        } else {
            ts.id.eq_ignore_ascii_case(id)
        }
    });
    if let Some(sequence) = &sequence {
        if let Ok(folder) = share::validate_component(&sequence.id) {
            let folder = format!("Control/{folder}");
            bundle.file("sequence/TS.xml", root, &format!("{folder}/TS.xml"))?;
            for file in std::fs::read_dir(root.join(&folder)).into_iter().flatten().flatten() {
                let name = file.file_name().to_string_lossy().into_owned();
                let lower = name.to_ascii_lowercase();
                if lower.starts_with("unattend") && lower.ends_with(".xml") {
                    bundle.file(&format!("sequence/{name}"), root, &format!("{folder}/{name}"))?;
                }
            }
        }
        let apps = state.share.applications().unwrap_or_default();
        let used: Vec<_> = apps
            .into_iter()
            .filter(|app| {
                sequence
                    .applications
                    .iter()
                    .any(|guid| guid.eq_ignore_ascii_case(&app.guid))
            })
            .collect();
        bundle.json("sequence/applications.json", &json!(used));
    }
    for name in RULES {
        bundle.file(&format!("rules/{name}"), root, &format!("Control/{name}"))?;
    }
    if let Some(machine) = machine_of(state.share.machines().unwrap_or_default(), summary) {
        bundle.json("rules/machine.json", &json!(machine));
    }
    if let Some(live) = state.monitor.get(&format!("verified:{}", text("UniqueId"))) {
        bundle.json("reports.json", &json!(live));
    }
    bundle.json(
        "versions.json",
        &json!({
            "server": env!("CARGO_PKG_VERSION"),
            "serverSystem": std::env::consts::OS,
            "engine": text("EngineVersion"),
            "operatingSystem": text("OperatingSystem"),
            "sequence": sequence.map(|s| json!({ "id": s.id, "name": s.name, "version": s.version })),
            "received": received,
        }),
    );
    Ok(bundle)
}

pub(crate) async fn download(
    State(state): State<AppState>,
    Extension(role): Extension<audit::Role>,
    Path(id): Path<String>,
) -> Result<Response, ApiError> {
    super::admin_only(role)?;
    let (stored, log) = finish::load(&state, id, None)
        .await
        .ok_or_else(|| ApiError::new(StatusCode::NOT_FOUND, "this run is no longer kept"))?;
    blocking(move || {
        let bytes = collect(&state, stored.received, &stored.summary, &log)?
            .pack()
            .map_err(|e| ApiError::new(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?;
        Ok((
            [
                (header::CONTENT_TYPE, "application/zip"),
                (header::CONTENT_DISPOSITION, "attachment; filename=\"rdt-support.zip\""),
                (header::CACHE_CONTROL, "no-store"),
            ],
            bytes,
        )
            .into_response())
    })
    .await
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::diagnostics::tests::{send, state, upload};
    use crate::monitor::PostEvent;
    use std::io::Read;

    fn unpack(bytes: Vec<u8>) -> Vec<(String, String)> {
        let mut archive = zip::ZipArchive::new(Cursor::new(bytes)).unwrap();
        (0..archive.len())
            .map(|i| {
                let mut file = archive.by_index(i).unwrap();
                let mut text = String::new();
                file.read_to_string(&mut text).unwrap();
                (file.name().unwrap().into_owned(), text)
            })
            .collect()
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn no_file_of_the_bundle_holds_a_planted_secret() {
        let (_dir, mut state) = state();
        state.webhook = Some("https://hooks.example.com/planted-webhook".into());
        let control = state.share.root().join("Control");
        let write = |name: &str, text: &str| {
            let path = control.join(name);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(path, text).unwrap();
        };
        write(
            "CustomSettings.ini",
            "[Default]\r\nAdminPassword=planted-admin\r\n;DomainAdminPassword=planted-comment\r\nEventService=https://rdt.example.com\r\n",
        );
        write(
            "Bootstrap.ini",
            "[Default]\r\nUserPassword=planted-boot\r\nUserID=svc-deploy\r\n",
        );
        write(
            "TaskSequences.xml",
            "<tss><ts guid=\"{A}\"><Name>Windows 11</Name><ID>W11</ID><TaskSequenceTemplate>Client.xml</TaskSequenceTemplate></ts></tss>",
        );
        write(
            "W11/TS.xml",
            "<sequence name=\"Windows 11\"><step type=\"SMS_TaskSequence_RunCommandLineAction\" name=\"Run\"><action>tool.exe -p planted-switch</action>\
             <defaultVarList><variable name=\"BDEPin\">planted-pin</variable></defaultVarList></step></sequence>",
        );
        write(
            "W11/Unattend.xml",
            "<unattend><AutoLogon><Password><Value>planted-answer</Value></Password></AutoLogon><ProductKey><Key>PLANT-PLANT-PLANT-PLANT-PLANT</Key></ProductKey></unattend>",
        );
        write("W11/Unattend_x64.xml", "<unattend><Password>planted-broken</Password>");
        // Another sequence is not in the bundle, but its password can be in the log.
        write(
            "OTHER/Unattend.xml",
            "<unattend><Password>planted-other</Password></unattend>",
        );
        write(
            "Machines.xml",
            "<machines><machine guid=\"{1}\"><serialNumber>SN1</serialNumber><variables><variable name=\"OSDComputerName\">PC-1</variable>\
             <variable name=\"OSDJoinPassword\">planted-machine</variable></variables></machine></machines>",
        );
        let log = "2026-12-18 10:00:00 [INFO] joined with planted-machine and planted-other\n\
             2026-12-18 10:00:01 [INFO] AdminPassword=planted-log Bearer planted-bearer-token-1\n\
             2026-12-18 10:00:02 [INFO] shared-event-token https://hooks.example.com/planted-webhook\n\
             2026-12-18 10:00:03 [INFO] harmless line\n";
        let summary = json!({
            "UniqueId": "{1}", "ComputerName": "PC-1", "TaskSequence": "Windows 11", "TaskSequenceId": "W11", "Result": "Failed",
            "Message": "failed with planted-admin", "Steps": [{ "Name": "setup --password planted-step", "Status": "failed" }],
            "Hardware": { "SerialNumber": "SN1", "Note": "planted-boot" },
        });
        state.monitor.record(
            &PostEvent {
                unique_id: "{1}".into(),
                computer_name: "PC-1".into(),
                message_id: "41014".into(),
                message: "exit 5 after pwd=planted-event".into(),
                ..Default::default()
            },
            true,
        );
        let id = upload(&state, summary, log).await;
        let path = format!("/api/finish/{id}/bundle");
        assert_eq!(send(&state, "GET", &path, "tech", &Value::Null).await.0, 403);
        // The passwords of a broken file cannot be known: nothing leaves the server, for the AI neither.
        let (status, error) = send(&state, "GET", &path, "admin", &Value::Null).await;
        let error = String::from_utf8(error).unwrap();
        assert!(
            status == 409 && error.contains("Control/W11/Unattend_x64.xml"),
            "{error}"
        );
        assert!(redactor(&state).is_err());
        write("W11/Unattend_x64.xml", "");
        let (status, bytes) = send(&state, "GET", &path, "admin", &Value::Null).await;
        assert_eq!(status, 200);
        let files = unpack(bytes);
        for (name, text) in &files {
            let lower = text.to_ascii_lowercase();
            assert!(!lower.contains("planted") && !text.contains("PLANT-"), "{name}: {text}");
            assert!(!text.contains("shared-event-token"), "{name}: {text}");
        }
        let names: Vec<&str> = files.iter().map(|(name, _)| name.as_str()).collect();
        for wanted in [
            "README.txt",
            "deployment.log",
            "summary.json",
            "sequence/TS.xml",
            "sequence/Unattend.xml",
            "sequence/applications.json",
            "rules/CustomSettings.ini",
            "rules/Bootstrap.ini",
            "rules/machine.json",
            "reports.json",
            "versions.json",
            "REMOVED.txt",
        ] {
            assert!(names.contains(&wanted), "{wanted} is missing: {names:?}");
        }
        let text = |name: &str| files.iter().find(|(n, _)| n == name).map(|(_, t)| t.as_str()).unwrap();
        assert!(text("deployment.log").contains("harmless line") && text("rules/Bootstrap.ini").contains("svc-deploy"));
        let removed = text("REMOVED.txt");
        for wanted in [
            "rules/CustomSettings.ini, line 2: AdminPassword",
            "rules/CustomSettings.ini, line 3: DomainAdminPassword",
            "sequence/TS.xml, line 1: BDEPin",
            "rules/machine.json: OSDJoinPassword",
            "deployment.log, line 1: known secret",
            "reports.json: pwd",
        ] {
            assert!(removed.contains(wanted), "{wanted}: {removed}");
        }
        assert!(!names.contains(&"sequence/Unattend_x64.xml"));
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn passwords_of_files_from_mdt_are_known_too() {
        let (_dir, state) = state();
        let root = state.share.root();
        // Saved in the code page of Windows. The engine takes it for UTF-8 and uses the password it gets.
        std::fs::write(
            root.join("Control/CustomSettings.ini"),
            b"[Default]\r\nOrgName=B\xFCro\r\nAdminPassword=planted-1\r\nDomainAdminPassword=pl\xE4nted-2\r\n",
        )
        .unwrap();
        // The folder of older sequences.
        std::fs::create_dir_all(root.join("Task Sequences/OLD")).unwrap();
        let sequence =
            "<sequence><step name=\"x\"><variable name=\"JoinPassword\">planted-3</variable></step></sequence>";
        std::fs::write(root.join("Task Sequences/OLD/OLD.xml"), sequence).unwrap();
        let answers = "<!DOCTYPE unattend><unattend><Password>planted-4</Password></unattend>";
        std::fs::write(root.join("Task Sequences/OLD/Unattend.xml"), answers).unwrap();
        let log = "with planted-1 and pl\u{e4}nted-2 or pl\u{fffd}nted-2, planted-3, planted-4\n";
        let id = upload(&state, json!({ "UniqueId": "{1}", "Result": "Failed" }), log).await;
        let path = format!("/api/finish/{id}/bundle");
        let (status, bytes) = send(&state, "GET", &path, "admin", &Value::Null).await;
        assert_eq!(status, 200);
        let files = unpack(bytes);
        for (name, text) in &files {
            assert!(!text.contains("nted-"), "{name}: {text}");
        }
        let rules = files
            .iter()
            .find(|(name, _)| name == "rules/CustomSettings.ini")
            .unwrap();
        assert!(rules.1.contains("OrgName=B\u{fc}ro") && rules.1.contains("AdminPassword=********"));
    }
}
