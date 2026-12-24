//! Server settings from the environment, and from an optional `.env` file the operator names in
//! `RDT_ENV_FILE`. A value in that file replaces the environment variable of the same name, and an
//! admin may change the tokens, the webhook and the retention in it from the Settings page. The
//! running server keeps what it started with, so a change needs a restart.

use std::collections::{hash_map::RandomState, BTreeMap, HashMap};
use std::hash::BuildHasher;
use std::io;
use std::path::PathBuf;
use std::sync::OnceLock;

use axum::extract::State;
use axum::http::StatusCode;
use axum::Json;
use serde_json::{json, Value};

use crate::{blocking, diagnostics, finish, history, share, webhook, ApiError, AppState};

const FILE: &str = "RDT_ENV_FILE";
const TOKENS: [&str; 3] = ["RDT_TOKEN", "RDT_TECH_TOKEN", "RDT_EVENT_TOKEN"];
const WEBHOOK: &str = "RDT_WEBHOOK_URL";
const LEGACY: &str = "RDT_LEGACY_EVENTS";
const RETENTION: &str = "RDT_FINISH_RETENTION_DAYS";
const REQUIRE: &str = diagnostics::REQUIRE;
/// Shown, never changed here: a path must not come from a request, and a wrong address or a
/// read-only switch would lock the admin out of this page.
const SHOWN: [&str; 9] = [
    "RDT_BIND",
    "RDT_READ_ONLY",
    "RDT_ISO_DIR",
    "RDT_SHARES",
    diagnostics::store::FOLDER,
    "RDT_VERSIONS_DIR",
    "RDT_VERSIONS_KEEP",
    "RDT_VERSIONS_DAYS",
    "RDT_UPLOAD_LIMIT_GB",
];
const MIN_TOKEN: usize = 16;

/// The values the server started with.
pub(crate) type Started = BTreeMap<&'static str, String>;

/// Serializes edits of the file, which every share of this process has in common.
static EDIT: std::sync::Mutex<()> = std::sync::Mutex::new(());

fn file() -> Option<PathBuf> {
    std::env::var_os(FILE).filter(|v| !v.is_empty()).map(PathBuf::from)
}

fn read_text() -> Result<String, String> {
    let Some(path) = file() else { return Ok(String::new()) };
    match std::fs::read_to_string(&path) {
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(String::new()),
        // Windows editors like to start a file with a byte order mark.
        Ok(text) => Ok(text.trim_start_matches('\u{feff}').to_string()),
        Err(error) => Err(format!("{FILE} {}: {error}", path.display())),
    }
}

fn key_of(line: &str) -> Option<(&str, &str)> {
    let line = line.trim();
    if line.starts_with('#') {
        return None;
    }
    let (key, value) = line.strip_prefix("export ").unwrap_or(line).split_once('=')?;
    Some((key.trim(), value.trim()))
}

fn parse(text: &str) -> HashMap<String, String> {
    text.lines()
        .filter_map(key_of)
        .map(|(key, value)| {
            let quoted = ['"', '\'']
                .iter()
                .find_map(|q| value.strip_prefix(*q)?.split_once(*q).map(|(inside, _)| inside));
            let value = quoted.unwrap_or_else(|| value.split(" #").next().unwrap_or(value).trim_end());
            (key.to_string(), value.to_string())
        })
        .collect()
}

/// Replace or append `changes`, keeping every other line of the file.
fn edit(text: &str, changes: &BTreeMap<String, String>) -> String {
    let mut left = changes.clone();
    let mut out: Vec<String> = Vec::new();
    for line in text.lines() {
        match key_of(line).map(|(key, _)| key) {
            Some(key) if changes.contains_key(key) => {
                // The last of two equal keys would win: keep one line.
                if let Some(value) = left.remove(key) {
                    out.push(format!("{key}={value}"));
                }
            }
            _ => out.push(line.to_string()),
        }
    }
    out.extend(left.into_iter().map(|(key, value)| format!("{key}={value}")));
    out.join("\n") + "\n"
}

/// The file as this process found it. Read once: a later read that fails must not look like a
/// server without a token.
fn at_start() -> &'static Result<HashMap<String, String>, String> {
    static AT_START: OnceLock<Result<HashMap<String, String>, String>> = OnceLock::new();
    AT_START.get_or_init(|| read_text().map(|text| parse(&text)))
}

/// Stop at startup when the file cannot be read: it may hold the token.
pub fn check() -> Result<(), String> {
    at_start().as_ref().map(drop).map_err(Clone::clone)
}

/// A setting from `RDT_ENV_FILE`, or else from the environment, as of the start of the server.
pub fn var(key: &str) -> Option<String> {
    let listed = at_start().as_ref().ok().and_then(|listed| listed.get(key).cloned());
    listed.or_else(|| std::env::var(key).ok())
}

/// Like [`var`], for a path: outside Windows it can hold bytes that are no Unicode.
pub(crate) fn path(key: &str) -> Option<PathBuf> {
    let listed = at_start()
        .as_ref()
        .ok()
        .and_then(|listed| listed.get(key).map(PathBuf::from));
    listed
        .or_else(|| std::env::var_os(key).map(PathBuf::from))
        .filter(|path| !path.as_os_str().is_empty())
}

/// Changes with the file and tells nothing about its secrets: the key is random, new with each start.
fn revision(text: &str) -> String {
    static KEY: OnceLock<RandomState> = OnceLock::new();
    format!("{:016x}", KEY.get_or_init(RandomState::new).hash_one(text))
}

/// What the next start will use.
fn saved(listed: &HashMap<String, String>, key: &str) -> String {
    let value = listed.get(key).cloned().or_else(|| std::env::var(key).ok());
    value.unwrap_or_default()
}

pub(crate) fn flag(key: &str) -> bool {
    var(key).is_some_and(|v| matches!(v.trim().to_ascii_lowercase().as_str(), "1" | "true" | "yes"))
}

fn keys() -> impl Iterator<Item = &'static str> {
    let editable = [WEBHOOK, LEGACY, REQUIRE, RETENTION, history::DAYS];
    TOKENS.into_iter().chain(editable).chain(SHOWN)
}

pub(crate) fn started() -> Started {
    keys().map(|key| (key, var(key).unwrap_or_default())).collect()
}

fn describe(started: &Started, running: bool) -> Result<Value, String> {
    let path = file().filter(|_| running);
    let text = read_text()?;
    let listed = parse(&text);
    let settings: Vec<Value> = keys()
        .map(|key| {
            let value = if running { saved(&listed, key) } else { String::new() };
            let secret = TOKENS.contains(&key) || key == WEBHOOK;
            json!({
                "key": key,
                "secret": secret,
                "editable": path.is_some() && !SHOWN.contains(&key),
                "set": !value.trim().is_empty(),
                // A secret never leaves the server. The webhook shows where it goes.
                "value": if key == WEBHOOK { webhook::host(&value) } else if secret { String::new() } else { value.clone() },
                "source": if path.is_some() && listed.contains_key(key) { "file" } else if value.is_empty() { "default" } else { "environment" },
                "pending": running && started.get(key).is_some_and(|old| *old != value),
            })
        })
        .collect();
    Ok(json!({
        "file": path.map(|p| p.display().to_string()),
        "revision": revision(&text),
        "restart": settings.iter().any(|s| s["pending"] == true),
        "settings": settings,
    }))
}

fn validate(changes: &BTreeMap<String, String>, listed: &HashMap<String, String>) -> Result<(), String> {
    for (key, value) in changes {
        match key.as_str() {
            key if TOKENS.contains(&key) => {
                if value.is_empty() {
                    // Without it the API is open to everyone who reaches the port.
                    if key == "RDT_TOKEN" {
                        return Err("RDT_TOKEN cannot be cleared here".into());
                    }
                    continue;
                }
                let safe = |b: u8| b.is_ascii_alphanumeric() || b"-._~+/=".contains(&b);
                if !(MIN_TOKEN..=256).contains(&value.len()) || !value.bytes().all(safe) {
                    return Err(format!(
                        "{key} needs {MIN_TOKEN} to 256 characters: letters, digits and - . _ ~ + / ="
                    ));
                }
            }
            WEBHOOK if value.is_empty() || webhook::valid_url(value) => {}
            WEBHOOK => {
                return Err(format!(
                    "{WEBHOOK} must be an https address; http only works on this computer"
                ))
            }
            LEGACY | REQUIRE if matches!(value.as_str(), "0" | "1") => {}
            LEGACY | REQUIRE => return Err(format!("{key} must be 0 or 1")),
            RETENTION
                if value
                    .parse::<u64>()
                    .is_ok_and(|days| (1..=finish::MAX_RETENTION_DAYS).contains(&days)) => {}
            RETENTION => return Err(format!("{RETENTION} must be 1 to {}", finish::MAX_RETENTION_DAYS)),
            history::DAYS if value.parse::<u64>().is_ok_and(|days| days <= history::MAX_DAYS) => {}
            history::DAYS => {
                return Err(format!(
                    "{key} must be 0 to {}; 0 keeps no statistics",
                    history::MAX_DAYS
                ))
            }
            _ => return Err(format!("{key} cannot be changed here")),
        }
    }
    let token = |key: &str| changes.get(key).cloned().unwrap_or_else(|| saved(listed, key));
    let mut used: Vec<String> = TOKENS.iter().map(|key| token(key)).filter(|t| !t.is_empty()).collect();
    used.sort();
    if used.windows(2).any(|pair| pair[0] == pair[1]) {
        return Err("each token must be different from the other two".into());
    }
    Ok(())
}

fn unreadable(error: String) -> ApiError {
    ApiError::new(StatusCode::INTERNAL_SERVER_ERROR, error)
}

pub(crate) async fn get(State(state): State<AppState>) -> Result<Json<Value>, ApiError> {
    let started = state.started.clone();
    blocking(move || {
        describe(started.as_deref().unwrap_or(&Started::new()), started.is_some())
            .map(Json)
            .map_err(unreadable)
    })
    .await
}

pub(crate) async fn put(
    State(state): State<AppState>,
    Json(mut changes): Json<BTreeMap<String, String>>,
) -> Result<Json<Value>, ApiError> {
    state.check_writable()?;
    // Only a server that read its settings from here may change them (never `rdt mcp`).
    let started = state.started.clone().filter(|_| file().is_some()).ok_or_else(|| {
        ApiError::new(
            StatusCode::CONFLICT,
            "start the server with RDT_ENV_FILE to change these settings here",
        )
    })?;
    blocking(move || {
        let _edit = EDIT.lock().unwrap_or_else(|e| e.into_inner());
        let text = read_text().map_err(unreadable)?;
        if changes.remove("revision").is_some_and(|base| base != revision(&text)) {
            return Err(ApiError::new(
                StatusCode::CONFLICT,
                "somebody else changed these settings since you opened them",
            ));
        }
        validate(&changes, &parse(&text)).map_err(|e| ApiError::new(StatusCode::BAD_REQUEST, e))?;
        let text = edit(&text, &changes);
        let path = file().unwrap_or_default();
        rdt_share::mutation::write_atomic(&path, text.as_bytes()).map_err(share::Error::from)?;
        describe(&started, true).map(Json).map_err(unreadable)
    })
    .await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn env_files_keep_comments_and_other_keys() {
        let text = "# tokens\nRDT_TOKEN=old # note\nOTHER='a b'\nRDT_TOKEN=older\nexport RDT_BIND=\"0.0.0.0:8080\"\n";
        let read = parse(text);
        assert_eq!(read["OTHER"], "a b");
        assert_eq!(read["RDT_BIND"], "0.0.0.0:8080");
        assert_eq!(read["RDT_TOKEN"], "older");
        assert_eq!(parse("A=\"x # y\" # note\nB='z'")["A"], "x # y");
        let changes = BTreeMap::from([
            ("RDT_TOKEN".to_string(), "new".to_string()),
            ("RDT_TECH_TOKEN".to_string(), "tech".to_string()),
        ]);
        assert_eq!(
            edit(text, &changes),
            "# tokens\nRDT_TOKEN=new\nOTHER='a b'\nexport RDT_BIND=\"0.0.0.0:8080\"\nRDT_TECH_TOKEN=tech\n"
        );
    }

    #[test]
    fn only_safe_values_reach_the_file() {
        let file = HashMap::new();
        let one = |key: &str, value: &str| validate(&BTreeMap::from([(key.to_string(), value.to_string())]), &file);
        assert!(one("RDT_TECH_TOKEN", "aaaaaaaaaaaaaaaa").is_ok());
        assert!(one("RDT_TECH_TOKEN", "").is_ok());
        assert!(one("RDT_WEBHOOK_URL", "https://hooks.example.com/x").is_ok());
        assert!(one("RDT_FINISH_RETENTION_DAYS", "7").is_ok());
        assert!(one("RDT_STATISTICS_DAYS", "0").is_ok() && one("RDT_STATISTICS_DAYS", "3650").is_ok());
        for (key, value) in [
            ("RDT_TOKEN", ""),
            ("RDT_TOKEN", "short"),
            ("RDT_TECH_TOKEN", "aaaaaaaaaaaaaaaa\nRDT_READ_ONLY=0"),
            ("RDT_WEBHOOK_URL", "https://x/\nRDT_TOKEN=a"),
            ("RDT_FINISH_RETENTION_DAYS", "90"),
            ("RDT_STATISTICS_DAYS", "3651"),
            ("RDT_STATE_DIR", "C:\\Elsewhere"),
            ("RDT_LEGACY_EVENTS", "maybe"),
            ("RDT_REQUIRE_PC_TOKEN", "yes"),
            ("RDT_ISO_DIR", "C:\\"),
            ("RDT_BIND", "0.0.0.0:80"),
            ("PATH", "x"),
        ] {
            assert!(one(key, value).is_err(), "{key}={value}");
        }
        let same = BTreeMap::from([
            ("RDT_TECH_TOKEN".to_string(), "aaaaaaaaaaaaaaaa".to_string()),
            ("RDT_EVENT_TOKEN".to_string(), "aaaaaaaaaaaaaaaa".to_string()),
        ]);
        assert!(validate(&same, &file).is_err());
    }
}
