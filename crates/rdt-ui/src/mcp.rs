//! MCP (Model Context Protocol) server over stdio: `rdt mcp <share>`.
//!
//! Every tool is a thin call into the same in-process router the web UI uses,
//! so MCP clients get identical validation and file handling. `rdt_build`
//! runs this executable's own build commands (share/media/boot/drivers).

use std::io::{BufRead, Write};
use std::path::Path as FsPath;

use axum::body::Body;
use axum::http::{Method, Request};
use serde_json::{json, Value};
use tower::ServiceExt;

use crate::share::Share;
use crate::{router, AppState, Router};

const PROTOCOL: &str = "2025-06-18";

/// (name, description, method, path with {placeholders}, input schema)
fn tools() -> Vec<(&'static str, &'static str, &'static str, &'static str, Value)> {
    let id = json!({"type":"object","properties":{"id":{"type":"string","description":"Task sequence ID"}},"required":["id"]});
    let none = json!({"type":"object","properties":{}});
    vec![
        ("rdt_state", "Share overview: counts, checks, paths.", "GET", "/api/state", none.clone()),
        ("list_task_sequences", "List task sequences in Control\\TaskSequences.xml.", "GET", "/api/task-sequences", none.clone()),
        ("get_task_sequence", "One task sequence: metadata, summarized steps, the wizard settings it was built from, and its TS.xml.", "GET", "/api/task-sequences/{id}", id.clone()),
        ("create_task_sequence",
         "Create a task sequence from the standard client template. body: {name, id?, description?, osGuid, applications?: [application GUIDs], driverProfile?: null|\"All Drivers\"|profile, offlineUpdates?, onlineUpdates?, capture?}. Get osGuid from list_operating_systems and application GUIDs from list_applications.",
         "POST", "/api/task-sequences",
         json!({"type":"object","properties":{"body":{"type":"object"}},"required":["body"]})),
        ("update_task_sequence", "Rebuild a task sequence from wizard settings (same body as create_task_sequence; id comes from the path).", "PUT", "/api/task-sequences/{id}",
         json!({"type":"object","properties":{"id":{"type":"string"},"body":{"type":"object"}},"required":["id","body"]})),
        ("set_task_sequence_xml", "Replace a task sequence's TS.xml verbatim (for step-level edits: read it with get_task_sequence, edit, write back). The XML is validated before it is saved.", "PUT", "/api/task-sequences/{id}/xml",
         json!({"type":"object","properties":{"id":{"type":"string"},"xml":{"type":"string"}},"required":["id","xml"]})),
        ("delete_task_sequence", "Delete a task sequence and its folder.", "DELETE", "/api/task-sequences/{id}", id),
        ("list_operating_systems", "List imported operating systems (GUIDs for create_task_sequence).", "GET", "/api/operating-systems", none.clone()),
        ("list_applications", "List applications (GUIDs for create_task_sequence).", "GET", "/api/applications", none.clone()),
        ("winget_search", "Search the winget catalog.", "GET", "/api/winget/search?q={query}",
         json!({"type":"object","properties":{"query":{"type":"string"}},"required":["query"]})),
        ("rdt_api",
         "Call any RDT API endpoint directly: applications, operating-systems, drivers, packages, machines, settings/{file}, winget/add, monitoring and the task-sequence routes. path starts with /api/.",
         "", "",
         json!({"type":"object","properties":{
             "method":{"type":"string","enum":["GET","POST","PUT","DELETE"]},
             "path":{"type":"string"},
             "body":{"description":"JSON body for POST/PUT"}},"required":["method","path"]})),
        ("rdt_build",
         "Run an RDT build command and return its output, e.g. [\"share\",\"update\",<share>,\"--templates\",<dir>], [\"media\",\"update\",<share>,<media>], [\"boot\",\"wim\",...], [\"boot\",\"stage\",...], [\"boot\",\"iso\",...], [\"drivers\",\"sync\",<share>]. See `rdt --help`.",
         "", "",
         json!({"type":"object","properties":{"args":{"type":"array","items":{"type":"string"}}},"required":["args"]})),
    ]
}

/// Serve MCP on stdin/stdout until stdin closes.
pub fn serve_stdio(share: &FsPath) -> Result<(), String> {
    let share = Share::new(share).map_err(|e| e.to_string())?;
    crate::config::check()?;
    let read_only = crate::config::flag("RDT_READ_ONLY");
    if !read_only {
        use rdt_share::mutation::{ShareLock, BUSY_TIMEOUT};
        ShareLock::acquire_within(share.root(), BUSY_TIMEOUT).map_err(|error| error.to_string())?;
    }
    // Local stdio: the client already runs as this user, so no bearer token.
    let mut state = AppState::new(share, None, read_only);
    state.finish_days = crate::finish::retention_days(crate::config::var("RDT_FINISH_RETENTION_DAYS").as_deref());
    // An answer that never ends would block the one conversation this process has.
    state.streams = std::sync::Arc::new(tokio::sync::Semaphore::new(0));
    let app = router(state);
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()
        .map_err(|e| format!("cannot start async runtime: {e}"))?;
    let mut imports = tokio::task::JoinSet::new();
    for line in std::io::stdin().lock().lines() {
        let line = line.map_err(|e| e.to_string())?;
        if line.trim().is_empty() {
            continue;
        }
        let reply = match serde_json::from_str::<Value>(&line) {
            Ok(msg)
                if msg["params"]["name"] == "rdt_api"
                    && msg["params"]["arguments"]["method"]
                        .as_str()
                        .is_some_and(|s| s.eq_ignore_ascii_case("POST"))
                    && msg["params"]["arguments"]["path"]
                        .as_str()
                        .is_some_and(|s| s.split('?').next() == Some("/api/os-import")) =>
            {
                let app = app.clone();
                while let Some(done) = imports.try_join_next() {
                    done.map_err(|e| e.to_string())??;
                }
                imports.spawn_on(
                    async move { write_reply(handle_with_policy(&app, msg, Some(read_only)).await) },
                    runtime.handle(),
                );
                continue;
            }
            Ok(msg) => runtime.block_on(handle_with_policy(&app, msg, Some(read_only))),
            Err(e) => Some(json!({"jsonrpc":"2.0","id":null,"error":{"code":-32700,"message":e.to_string()}})),
        };
        write_reply(reply)?;
    }
    while let Some(done) = runtime.block_on(imports.join_next()) {
        done.map_err(|e| e.to_string())??;
    }
    Ok(())
}

fn write_reply(reply: Option<Value>) -> Result<(), String> {
    if let Some(reply) = reply {
        let mut out = std::io::stdout().lock();
        writeln!(out, "{reply}").map_err(|e| e.to_string())?;
        out.flush().map_err(|e| e.to_string())?;
    }
    Ok(())
}

/// Handle one JSON-RPC message; notifications (no id) get no reply.
pub async fn handle(app: &Router, msg: Value) -> Option<Value> {
    handle_with_policy(app, msg, None).await
}

async fn handle_with_policy(app: &Router, msg: Value, read_only: Option<bool>) -> Option<Value> {
    let id = msg.get("id")?.clone();
    let params = msg.get("params").cloned().unwrap_or(Value::Null);
    let result = match msg.get("method").and_then(Value::as_str).unwrap_or("") {
        "initialize" => Ok(json!({
            "protocolVersion": params.get("protocolVersion").and_then(Value::as_str).unwrap_or(PROTOCOL),
            "capabilities": {"tools": {}},
            "serverInfo": {"name": "rdt", "version": env!("CARGO_PKG_VERSION")},
        })),
        "ping" => Ok(json!({})),
        "tools/list" => Ok(
            json!({"tools": tools().into_iter().map(|(name, description, _, _, schema)|
            json!({"name": name, "description": description, "inputSchema": schema})).collect::<Vec<_>>()}),
        ),
        "tools/call" => Ok(call(app, &params, read_only).await),
        other => Err(json!({"code": -32601, "message": format!("unknown method {other}")})),
    };
    Some(match result {
        Ok(r) => json!({"jsonrpc":"2.0","id":id,"result":r}),
        Err(e) => json!({"jsonrpc":"2.0","id":id,"error":e}),
    })
}

fn text(body: String, is_error: bool) -> Value {
    json!({"content":[{"type":"text","text":body}],"isError":is_error})
}

async fn call(app: &Router, params: &Value, read_only: Option<bool>) -> Value {
    let name = params.get("name").and_then(Value::as_str).unwrap_or("");
    let args = params.get("arguments").cloned().unwrap_or_else(|| json!({}));
    let arg = |k: &str| args.get(k).and_then(Value::as_str).unwrap_or("").to_string();
    let Some((_, _, method, path, _)) = tools().into_iter().find(|t| t.0 == name) else {
        return text(format!("unknown tool {name}"), true);
    };
    let (method, path, body) = match name {
        "rdt_build" => {
            let read_only = match read_only {
                Some(value) => value,
                None => router_read_only(app).await,
            };
            return build(&args, read_only).await;
        }
        "rdt_api" => {
            let path = arg("path");
            if !path.starts_with("/api/") {
                return text("path must start with /api/".into(), true);
            }
            (
                arg("method").to_ascii_uppercase(),
                path,
                args.get("body").filter(|b| !b.is_null()).cloned(),
            )
        }
        _ => {
            let mut p = path.to_string();
            for key in ["id", "query"] {
                p = p.replace(&format!("{{{key}}}"), &encode(&arg(key)));
            }
            let body = match name {
                "set_task_sequence_xml" => Some(json!({"xml": arg("xml")})),
                _ => args.get("body").cloned(),
            };
            (method.to_string(), p, body)
        }
    };
    let Ok(method) = Method::from_bytes(method.as_bytes()) else {
        return text("invalid method".into(), true);
    };
    let request = Request::builder()
        .method(method)
        .uri(&path)
        .header("content-type", "application/json")
        .body(body.map(|b| Body::from(b.to_string())).unwrap_or_else(Body::empty));
    let request = match request {
        Ok(r) => r,
        Err(e) => return text(e.to_string(), true),
    };
    match app.clone().oneshot(request).await {
        Ok(response) => {
            let status = response.status();
            let bytes = axum::body::to_bytes(response.into_body(), 16 * 1024 * 1024)
                .await
                .unwrap_or_default();
            let body = String::from_utf8_lossy(&bytes).into_owned();
            text(
                if body.is_empty() { status.to_string() } else { body },
                !status.is_success(),
            )
        }
        Err(never) => match never {},
    }
}

fn encode(s: &str) -> String {
    s.bytes()
        .map(|b| match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => (b as char).to_string(),
            _ => format!("%{b:02X}"),
        })
        .collect()
}

async fn router_read_only(app: &Router) -> bool {
    let response = app
        .clone()
        .oneshot(Request::builder().uri("/api/state").body(Body::empty()).unwrap())
        .await
        .expect("Axum router is infallible");
    let Ok(body) = axum::body::to_bytes(response.into_body(), 1024 * 1024).await else {
        return true;
    };
    serde_json::from_slice::<Value>(&body)
        .ok()
        .and_then(|state| state.get("readOnly").and_then(Value::as_bool))
        .unwrap_or(true)
}

const MAX_BUILD_OUTPUT: usize = 1024 * 1024;

async fn build(args: &Value, read_only: bool) -> Value {
    let Some(args): Option<Vec<String>> = args
        .get("args")
        .and_then(Value::as_array)
        .and_then(|args| args.iter().map(|v| v.as_str().map(str::to_string)).collect())
    else {
        return text("args must be an array of strings".into(), true);
    };
    // Only build commands: never `serve`/`mcp`/`pxe serve`, which would block forever.
    if !matches!(
        args.first().map(String::as_str),
        Some("share" | "media" | "boot" | "drivers" | "settings")
    ) {
        return text(
            "args must start with share, media, boot, drivers or settings".into(),
            true,
        );
    }
    if read_only
        && !matches!(
            args.iter().map(String::as_str).collect::<Vec<_>>().as_slice(),
            ["settings", "resolve", _]
        )
    {
        return text("the share is mounted read-only (RDT_READ_ONLY)".into(), true);
    }
    let exe = match std::env::current_exe() {
        Ok(e) => e,
        Err(e) => return text(e.to_string(), true),
    };
    tokio::task::spawn_blocking(move || {
        use std::io::Read;
        let mut child = match std::process::Command::new(exe)
            .args(&args)
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::piped())
            .stderr(std::process::Stdio::piped())
            .spawn()
        {
            Ok(c) => c,
            Err(e) => return text(e.to_string(), true),
        };
        let drain = |mut pipe: Box<dyn Read + Send>| {
            let mut buf = Vec::new();
            let mut chunk = [0u8; 8192];
            while let Ok(n) = pipe.read(&mut chunk) {
                if n == 0 {
                    break;
                }
                let room = MAX_BUILD_OUTPUT.saturating_sub(buf.len());
                buf.extend_from_slice(&chunk[..n.min(room)]);
            }
            buf
        };
        let stdout = child
            .stdout
            .take()
            .map(|p| std::thread::spawn(move || drain(Box::new(p))));
        let stderr = child
            .stderr
            .take()
            .map(|p| std::thread::spawn(move || drain(Box::new(p))));
        let status = match child.wait() {
            Ok(s) => s,
            Err(e) => return text(e.to_string(), true),
        };
        let mut out = stdout.and_then(|h| h.join().ok()).unwrap_or_default();
        let err = stderr.and_then(|h| h.join().ok()).unwrap_or_default();
        let room = MAX_BUILD_OUTPUT.saturating_sub(out.len());
        out.extend_from_slice(&err[..err.len().min(room)]);
        let s = String::from_utf8_lossy(&out);
        text(format!("exit {}\n{s}", status.code().unwrap_or(-1)), !status.success())
    })
    .await
    .unwrap_or_else(|e| text(e.to_string(), true))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn read_only_router_rejects_build_before_spawning() {
        let directory = tempfile::tempdir().unwrap();
        let app = router(AppState::new(Share::new(directory.path()).unwrap(), None, true));
        let msg = json!({
            "jsonrpc": "2.0", "id": 1, "method": "tools/call",
            "params": {"name": "rdt_build", "arguments": {"args": ["share", "update", "somewhere"]}}
        });
        let reply = handle(&app, msg).await.unwrap();
        assert_eq!(reply["result"]["isError"], true);
        assert!(reply["result"]["content"][0]["text"]
            .as_str()
            .unwrap()
            .contains("RDT_READ_ONLY"));
    }
}
