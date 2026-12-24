//! The hardware of deployed PCs, from the newest kept run of each. It is a part of the finish summary,
//! so it goes when the summary goes (`RDT_FINISH_RETENTION_DAYS`).

use std::collections::HashSet;

use axum::extract::State;
use axum::Json;
use serde_json::{json, Value};

use crate::{blocking, finish, ApiError, AppState};

/// Vendors that forget the serial number leave texts like these.
const NO_SERIAL: [&str; 7] = [
    "",
    "0",
    "none",
    "default string",
    "system serial number",
    "to be filled by o.e.m.",
    "not specified",
];

/// What makes a PC the same one in two runs.
fn key(summary: &Value) -> String {
    let serial = summary["Hardware"]["SerialNumber"].as_str().unwrap_or_default().trim();
    let serial = serial.to_ascii_lowercase();
    if NO_SERIAL.contains(&serial.as_str()) {
        let name = summary["ComputerName"].as_str().unwrap_or_default();
        format!("name:{}", name.to_ascii_lowercase())
    } else {
        format!("serial:{serial}")
    }
}

/// The inventory as the pages expect it. A PC chooses what it sends: a value of another type is left out, or
/// one PC would break the list of all.
pub(crate) fn clean(hardware: &Value) -> Value {
    fn fields(value: &Value) -> Value {
        let fields = value.as_object().into_iter().flatten();
        let plain = fields.filter(|(_, v)| v.is_string() || v.is_number());
        Value::Object(plain.map(|(name, v)| (name.clone(), v.clone())).collect())
    }
    let mut out = fields(hardware);
    for name in ["Disks", "Network", "MemoryModules"] {
        let entries = hardware[name].as_array().into_iter().flatten();
        out[name] = entries.filter(|entry| entry.is_object()).map(fields).collect();
    }
    if hardware["Battery"].is_object() {
        out["Battery"] = fields(&hardware["Battery"]);
    }
    out
}

pub(crate) async fn list(State(state): State<AppState>) -> Result<Json<Vec<Value>>, ApiError> {
    blocking(move || {
        let mut seen = HashSet::new();
        let list = finish::newest(&state)
            .into_iter()
            .filter(|(_, stored)| stored.summary["Hardware"].is_object() && seen.insert(key(&stored.summary)))
            .map(|(id, stored)| {
                let of = |name: &str| stored.summary[name].as_str().unwrap_or_default();
                json!({
                    "id": id,
                    "received": stored.received,
                    "computerName": of("ComputerName"),
                    "site": of("Site"),
                    "result": of("Result"),
                    "hardware": clean(&stored.summary["Hardware"]),
                })
            })
            .collect();
        Ok(Json(list))
    })
    .await
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::diagnostics::tests::{call, state, upload};

    #[tokio::test(flavor = "multi_thread")]
    async fn each_pc_is_listed_once_with_its_newest_hardware() {
        let (_dir, state) = state();
        let run = |name: &str, serial: &str, memory: u64| json!({ "ComputerName": name, "Hardware": { "SerialNumber": serial, "MemoryMB": memory } });
        upload(&state, run("PC-1", "SN1", 8192), "").await;
        upload(&state, json!({ "ComputerName": "OLD" }), "").await;
        upload(&state, run("PC-2", "Default string", 4096), "").await;
        upload(&state, run("PC-3", "Default string", 4096), "").await;
        // The age counts in seconds.
        tokio::time::sleep(std::time::Duration::from_millis(1100)).await;
        upload(&state, run("PC-9", "sn1", 16384), "").await;
        let (status, list) = call(&state, "GET", "/api/hardware", "tech", &Value::Null).await;
        let list = list.as_array().unwrap();
        assert_eq!((status, list.len()), (200, 3), "{list:?}");
        assert_eq!(list[0]["computerName"], "PC-9");
        assert_eq!(list[0]["hardware"]["MemoryMB"], 16384);
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn values_of_another_type_from_one_pc_are_left_out() {
        let (_dir, state) = state();
        let hardware = json!({ "Model": { "toString": 1 }, "Cores": 8, "Disks": "none", "Battery": [1],
            "Network": [null, "x", { "Name": "LAN", "Mac": ["00"] }], "MemoryModules": { "Slot": "A" } });
        let summary = json!({ "ComputerName": ["PC"], "Hardware": hardware });
        let id = upload(&state, summary, "").await;
        let wanted = json!({ "Cores": 8, "Disks": [], "Network": [{ "Name": "LAN" }], "MemoryModules": [] });
        let (_, list) = call(&state, "GET", "/api/hardware", "tech", &Value::Null).await;
        assert_eq!((&list[0]["computerName"], &list[0]["hardware"]), (&json!(""), &wanted));
        let (_, run) = call(
            &state,
            "GET",
            &format!("/api/finish/{id}/details"),
            "tech",
            &Value::Null,
        )
        .await;
        assert_eq!(run["summary"]["Hardware"], wanted);
    }
}
