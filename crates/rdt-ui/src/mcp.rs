//! MCP (Model Context Protocol) server over stdio: `rdt mcp <share>` or `rdt mcp <server address>`.
//!
//! Every tool is a thin call into the API the web UI uses, so MCP clients get identical validation
//! and file handling. With a share, that API runs in this process. With the address of a running
//! server, the calls go there, which is the only place that knows running deployments and sites.
//! `rdt_build` runs this executable's own build commands (share/media/boot/drivers).
//! Passwords never reach the client: see [`masks`].

mod actions;
mod build;
pub(crate) mod masks;
mod rules;
mod tools;

use std::io::{BufRead, Write};
use std::path::Path as FsPath;
use std::sync::Arc;
use std::time::Duration;

use axum::body::Body;
use axum::http::Request;
use serde_json::{json, Value};
use tower::ServiceExt;

use crate::share::Share;
use crate::{router, AppState, Router};
use masks::Masks;
use tools::{Effect, Tool, TOOLS};

const PROTOCOL: &str = "2025-06-18";
const MAX_ANSWER: usize = 16 * 1024 * 1024;
const HINT: &str = "Passwords show as [hidden-1]. Leave such a mark where it is to keep the password. \
Tools that remove or replace something need a confirm text, which their first answer tells: ask the user before you use it.";
const NOT_LIVE: &str = "this MCP server works on the share itself and does not know running deployments and sites. \
Start it with the address of the RDT server instead: `rdt mcp http://127.0.0.1:8080`, with RDT_TOKEN set";

/// Where the API is.
enum Target {
    Share(Router),
    Server { address: String, token: Option<String> },
}

struct Answer {
    status: u16,
    /// Takes the change back.
    undo: Option<String>,
    body: String,
}

impl Answer {
    fn failed(&self) -> bool {
        !(200..300).contains(&self.status)
    }

    /// What the API says went wrong.
    fn error(&self) -> String {
        serde_json::from_str::<Value>(&self.body)
            .ok()
            .and_then(|v| v["error"].as_str().map(str::to_string))
            .unwrap_or_else(|| format!("HTTP {} {}", self.status, self.body).trim_end().to_string())
    }
}

/// One MCP client.
pub struct Session {
    target: Target,
    /// `None`: ask the API.
    read_only: Option<bool>,
    masks: Masks,
}

impl Session {
    /// Works on the share behind `app`.
    pub fn on_share(app: Router) -> Self {
        Session {
            target: Target::Share(app),
            read_only: None,
            masks: Masks::default(),
        }
    }

    /// Asks a running server, such as `http://127.0.0.1:8080` or `https://rdt.example.com/s/lab`.
    pub fn on_server(address: &str, token: Option<String>) -> Result<Self, String> {
        let address = address.trim_end_matches('/').to_string();
        // The token goes along with every call.
        if !crate::webhook::valid_url(&address) {
            return Err(format!(
                "'{address}' is not an https address. http only works for a server on this computer"
            ));
        }
        Ok(Session {
            target: Target::Server { address, token },
            read_only: None,
            masks: Masks::default(),
        })
    }

    fn live(&self) -> bool {
        matches!(self.target, Target::Server { .. })
    }

    /// `rdt_build` works on this computer, a server can be another one.
    fn offers(&self, tool: &Tool) -> bool {
        if self.live() {
            tool.name != "rdt_build"
        } else {
            !tool.live
        }
    }

    async fn request(&self, method: &str, path: &str, body: Option<&Value>) -> Result<Answer, String> {
        match &self.target {
            Target::Share(app) => {
                let request = Request::builder()
                    .method(method)
                    .uri(path)
                    .header("content-type", "application/json")
                    .body(body.map_or_else(Body::empty, |b| Body::from(b.to_string())))
                    .map_err(|e| e.to_string())?;
                let Ok(response) = app.clone().oneshot(request).await;
                let status = response.status().as_u16();
                let undo = undo_id(response.headers());
                let bytes = axum::body::to_bytes(response.into_body(), MAX_ANSWER)
                    .await
                    .map_err(|_| "the answer is larger than 16 MB")?;
                Ok(Answer {
                    status,
                    undo,
                    body: String::from_utf8_lossy(&bytes).into_owned(),
                })
            }
            Target::Server { address, token } => {
                let (method, url) = (method.to_string(), format!("{address}{path}"));
                let (token, body) = (token.clone(), body.map(Value::to_string));
                tokio::task::spawn_blocking(move || ask(&method, &url, token.as_deref(), body))
                    .await
                    .map_err(|e| e.to_string())?
            }
        }
    }

    /// The JSON answer of a call that went well.
    async fn json(&self, method: &str, path: &str, body: Option<&Value>) -> Result<Value, String> {
        let answer = self.request(method, path, body).await?;
        if answer.failed() {
            return Err(answer.error());
        }
        serde_json::from_str(&answer.body).map_err(|_| "the server did not answer with JSON".into())
    }

    /// Handle one JSON-RPC message; notifications (no id) get no reply.
    pub async fn handle(&self, msg: Value) -> Option<Value> {
        let id = msg.get("id")?.clone();
        let params = msg.get("params").cloned().unwrap_or(Value::Null);
        let result = match msg.get("method").and_then(Value::as_str).unwrap_or("") {
            "initialize" => Ok(json!({
                "protocolVersion": params.get("protocolVersion").and_then(Value::as_str).unwrap_or(PROTOCOL),
                "capabilities": {"tools": {}},
                "serverInfo": {"name": "rdt", "version": env!("CARGO_PKG_VERSION")},
                "instructions": if self.live() { HINT.to_string() } else { format!("{HINT} Not available here: {NOT_LIVE}.") },
            })),
            "ping" => Ok(json!({})),
            "tools/list" => Ok(json!({
                "tools": TOOLS.iter().filter(|t| self.offers(t)).map(Tool::describe).collect::<Vec<_>>()
            })),
            "tools/call" => Ok(self.call(&params).await),
            other => Err(json!({"code": -32601, "message": format!("unknown method {other}")})),
        };
        Some(match result {
            Ok(r) => json!({"jsonrpc":"2.0","id":id,"result":r}),
            Err(e) => json!({"jsonrpc":"2.0","id":id,"error":e}),
        })
    }

    async fn call(&self, params: &Value) -> Value {
        let name = params.get("name").and_then(Value::as_str).unwrap_or("");
        let Some(tool) = TOOLS.iter().find(|t| t.name == name) else {
            return text(format!("unknown tool {name}"), true);
        };
        if !self.offers(tool) {
            return if tool.live {
                text(NOT_LIVE.into(), true)
            } else {
                text(
                    "rdt_build works on this computer: start `rdt mcp <share-dir>` for it".into(),
                    true,
                )
            };
        }
        let args = params
            .get("arguments")
            .filter(|a| a.is_object())
            .cloned()
            .unwrap_or_else(|| json!({}));
        match self.run(tool, &args).await {
            Ok(answer) => {
                let failed = answer.failed();
                let shown = match serde_json::from_str::<Value>(&answer.body) {
                    Ok(body) => self.masks.hide(&body).to_string(),
                    Err(_) if answer.body.is_empty() => format!("HTTP {}", answer.status),
                    Err(_) => self.hide_text(&answer.body),
                };
                let mut reply = text(shown, failed);
                if let (Some(undo), Some(content)) = (answer.undo, reply["content"].as_array_mut()) {
                    content.push(json!({"type": "text", "text": format!("Undo ID: {undo}")}));
                }
                reply
            }
            Err(message) => text(self.hide_text(&message), true),
        }
    }

    fn hide_text(&self, text: &str) -> String {
        match self.masks.hide(&Value::String(text.into())) {
            Value::String(shown) => shown,
            other => other.to_string(),
        }
    }

    async fn run(&self, tool: &Tool, args: &Value) -> Result<Answer, String> {
        if let Some(missing) = tool.required().find(|name| args[*name].is_null()) {
            return Err(format!("{} needs the argument {missing}", tool.name));
        }
        let args = self.masks.restore(args)?;
        if tool.effect == Effect::Destroy {
            self.confirmed(tool, &args).await?;
        }
        let Some((method, path)) = tool.route else {
            return self.act(tool, &args).await;
        };
        let mut path = path.to_string();
        let mut body = args.clone();
        let fields = body.as_object_mut().expect("checked by the caller");
        fields.remove("confirm");
        for (name, ..) in tool.arguments {
            let place = format!("{{{name}}}");
            if path.contains(&place) {
                path = path.replace(&place, &encode(args[*name].as_str().unwrap_or_default()));
                fields.remove(*name);
            }
        }
        // The wizard settings of a sequence are one object.
        let body = fields.remove("body").unwrap_or(body);
        let body = (method != "GET" && method != "DELETE").then_some(&body);
        self.request(method, &path, body).await
    }

    async fn is_read_only(&self) -> bool {
        match self.read_only {
            Some(value) => value,
            None => self
                .json("GET", "/api/state", None)
                .await
                .ok()
                .and_then(|state| state["readOnly"].as_bool())
                .unwrap_or(true),
        }
    }
}

fn undo_id(headers: &axum::http::HeaderMap) -> Option<String> {
    let id = headers.get(crate::undo::HEADER)?.to_str().ok()?;
    Some(id.to_string())
}

/// One call to a running server. Blocks.
fn ask(method: &str, url: &str, token: Option<&str>, body: Option<String>) -> Result<Answer, String> {
    let agent: ureq::Agent = ureq::Agent::config_builder()
        .http_status_as_error(false)
        // The token must not follow to another address.
        .max_redirects(0)
        .timeout_connect(Some(Duration::from_secs(10)))
        .build()
        .into();
    let mut request = ureq::http::Request::builder().method(method).uri(url);
    if let Some(token) = token {
        request = request.header("authorization", format!("Bearer {token}"));
    }
    let failed = |error: ureq::Error| format!("the RDT server does not answer: {error}");
    let wrong = |error: ureq::http::Error| error.to_string();
    let mut response = match body {
        Some(body) => {
            let request = request
                .header("content-type", "application/json")
                .body(body)
                .map_err(wrong)?;
            agent.run(request).map_err(failed)?
        }
        None if matches!(method, "POST" | "PUT") => {
            agent.run(request.body(String::new()).map_err(wrong)?).map_err(failed)?
        }
        None => agent.run(request.body(()).map_err(wrong)?).map_err(failed)?,
    };
    Ok(Answer {
        status: response.status().as_u16(),
        undo: undo_id(response.headers()),
        body: response
            .body_mut()
            .with_config()
            .limit(MAX_ANSWER as u64)
            .read_to_string()
            .map_err(failed)?,
    })
}

/// Serve MCP on stdin/stdout until stdin closes.
pub fn serve_stdio(target: &FsPath) -> Result<(), String> {
    crate::config::check()?;
    let address = target.to_str().filter(|t| t.contains("://"));
    let session = match address {
        Some(address) => {
            let token = crate::config::var("RDT_TOKEN").map(|t| t.trim().to_string());
            Session::on_server(address, token.filter(|t| !t.is_empty()))?
        }
        None => {
            let share = Share::new(target).map_err(|e| e.to_string())?;
            let read_only = crate::config::flag("RDT_READ_ONLY");
            if !read_only {
                use rdt_share::mutation::{ShareLock, BUSY_TIMEOUT};
                ShareLock::acquire_within(share.root(), BUSY_TIMEOUT).map_err(|error| error.to_string())?;
            }
            // Local stdio: the client already runs as this user, so no bearer token.
            let mut state = AppState::new(share, None, read_only);
            crate::versions::start(&mut state)?;
            state.finish_days =
                crate::finish::retention_days(crate::config::var("RDT_FINISH_RETENTION_DAYS").as_deref());
            // An answer that never ends would block the one conversation this process has.
            state.streams = Arc::new(tokio::sync::Semaphore::new(0));
            Session {
                read_only: Some(read_only),
                ..Session::on_share(router(state))
            }
        }
    };
    let session = Arc::new(session);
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
                let session = session.clone();
                while let Some(done) = imports.try_join_next() {
                    done.map_err(|e| e.to_string())??;
                }
                imports.spawn_on(async move { write_reply(session.handle(msg).await) }, runtime.handle());
                continue;
            }
            Ok(msg) => runtime.block_on(session.handle(msg)),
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

/// Handle one message in a session of its own.
pub async fn handle(app: &Router, msg: Value) -> Option<Value> {
    Session::on_share(app.clone()).handle(msg).await
}

fn text(body: String, is_error: bool) -> Value {
    json!({"content":[{"type":"text","text":body}],"isError":is_error})
}

fn encode(s: &str) -> String {
    s.bytes()
        .map(|b| match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => (b as char).to_string(),
            _ => format!("%{b:02X}"),
        })
        .collect()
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
