//! Who calls the API, and what they may do. Every call goes through [`guard`].

use axum::body::Body;
use axum::extract::{Request, State};
use axum::http::{header, HeaderMap, Method, StatusCode};
use axum::middleware::Next;
use axum::response::{IntoResponse, Response};
use rdt_agent::util::same_secret;
use serde_json::Value;

use super::rights::{self, Rights, SECRETS_READ};
use super::secret::TOKEN;
use super::User;
use crate::{audit, diagnostics, ApiError, AppState};

/// Sent by the pages of the console. A form or a link of another site cannot send it, and a script of another
/// site has to ask first, which this server never allows.
const CONSOLE: &str = "x-rdt-client";
pub(super) const COOKIE: &str = "rdt-session";
/// Starts the answer to somebody who still has the password that an admin handed over. The console looks for it.
const FIRST: &str = "choose your own password first";
/// Larger than the body limit of any route that takes JSON.
const MAX_BODY: usize = 32 * 1024 * 1024;

#[derive(Debug, Clone)]
pub(crate) struct Caller {
    /// What this call may do: less than [`Self::own`] while an admin looks at the console as somebody else.
    pub rights: Rights,
    pub own: Rights,
    /// The profile, or whose token it was.
    pub role: String,
    /// `None` for the tokens of the server, which belong to nobody.
    pub name: Option<String>,
    pub user: Option<User>,
    /// The session, for a sign-in in the browser.
    pub session: Option<String>,
}

impl Caller {
    fn token(role: &'static str, rights: Rights) -> Self {
        Caller {
            rights,
            own: rights,
            role: role.into(),
            name: None,
            user: None,
            session: None,
        }
    }

    fn person(user: User, session: Option<String>) -> Self {
        Caller {
            rights: user.rights,
            own: user.rights,
            role: user.profile.clone(),
            name: Some(user.name.clone()),
            user: Some(user),
            session,
        }
    }

    pub fn can(&self, right: Rights) -> bool {
        self.rights.has(right)
    }

    /// For people: the name, or the role of a token.
    pub fn label(&self) -> &str {
        self.name.as_deref().unwrap_or(&self.role)
    }

    /// Whether both are the same person or token.
    pub fn is(&self, other: &Caller) -> bool {
        match (&self.user, &other.user) {
            (Some(one), Some(two)) => one.id == two.id,
            (None, None) => self.role == other.role,
            _ => false,
        }
    }
}

fn refuse(status: StatusCode, message: impl Into<String>) -> Response {
    ApiError::new(status, message).into_response()
}

fn text<'a>(headers: &'a HeaderMap, name: &str) -> Option<&'a str> {
    headers.get(name)?.to_str().ok()
}

pub(super) fn cookie<'a>(headers: &'a HeaderMap, name: &str) -> Option<&'a str> {
    let lines = headers.get_all(header::COOKIE).iter().filter_map(|v| v.to_str().ok());
    lines
        .flat_map(|line| line.split(';'))
        .filter_map(|pair| pair.trim().split_once('='))
        .find(|(key, _)| *key == name)
        .map(|(_, value)| value)
}

pub(crate) fn is_loopback_host(host: &str) -> bool {
    let name = if let Some(rest) = host.strip_prefix('[') {
        rest.split_once(']').map(|(ip, _)| ip).unwrap_or("")
    } else {
        host.rsplit_once(':').map_or(host, |(h, _)| h)
    };
    name.eq_ignore_ascii_case("localhost") || name.parse::<std::net::IpAddr>().is_ok_and(|ip| ip.is_loopback())
}

/// Without a token and without users everybody at this computer is an admin. Defend that against DNS rebinding
/// and requests of other sites.
fn local_only(request: &Request) -> Result<(), &'static str> {
    let headers = request.headers();
    if text(headers, "host").is_some_and(|host| !is_loopback_host(host)) {
        return Err("forbidden host");
    }
    if text(headers, "sec-fetch-site").is_some_and(|s| s.eq_ignore_ascii_case("cross-site")) {
        return Err("cross-site request blocked");
    }
    if !matches!(*request.method(), Method::GET | Method::HEAD) {
        if let Some(origin) = text(headers, "origin") {
            let host = origin
                .strip_prefix("http://")
                .or_else(|| origin.strip_prefix("https://"))
                .map(|rest| rest.split('/').next().unwrap_or(""));
            if !host.is_some_and(is_loopback_host) {
                return Err("cross-origin request blocked");
            }
        }
    }
    Ok(())
}

/// Whether nobody has to sign in: a server for this computer only, without a token and without users.
pub(super) fn is_open(state: &AppState) -> bool {
    let users = || state.accounts.as_ref().is_ok_and(|accounts| accounts.has_admin());
    state.token.is_none() && state.tech_token.is_none() && !users()
}

fn identify(state: &AppState, request: &Request) -> Result<Caller, Response> {
    let headers = request.headers();
    if is_open(state) {
        local_only(request).map_err(|why| refuse(StatusCode::FORBIDDEN, why))?;
        return Ok(Caller::token(rights::ADMIN, Rights::ALL));
    }
    let stranger = || refuse(StatusCode::UNAUTHORIZED, "authentication required");
    let failed = |problem: super::Problem| ApiError::from(problem).into_response();
    if let Some(given) = diagnostics::tokens::bearer(headers) {
        if given.starts_with(TOKEN) {
            let accounts = state.accounts.as_ref().map_err(|_| stranger())?;
            let owner = accounts.token_owner(given).map_err(failed)?.ok_or_else(stranger)?;
            return Ok(Caller::person(owner, None));
        }
        let is = |token: &Option<String>| token.as_deref().is_some_and(|token| same_secret(given, token));
        let caller = if is(&state.token) {
            Caller::token(rights::ADMIN, Rights::ALL)
        } else if is(&state.tech_token) {
            Caller::token("technician", rights::TECHNICIAN)
        } else {
            return Err(stranger());
        };
        // Browsers always say where a request comes from, programs never do.
        let browser = headers.contains_key("sec-fetch-site");
        if browser && !tokens_for_people(state) {
            return Err(refuse(
                StatusCode::UNAUTHORIZED,
                "on this server the access token is only for programs: sign in with your user name",
            ));
        }
        return Ok(caller);
    }
    let value = cookie(headers, COOKIE).ok_or_else(stranger)?;
    let accounts = state.accounts.as_ref().map_err(|_| stranger())?;
    let (user, session) = accounts.signed_in(value).map_err(failed)?.ok_or_else(stranger)?;
    // The browser sends the cookie by itself, so somebody else's page must not be able to use it.
    if !matches!(*request.method(), Method::GET | Method::HEAD) && !headers.contains_key(CONSOLE) {
        return Err(refuse(StatusCode::FORBIDDEN, "cross-site request blocked"));
    }
    Ok(Caller::person(user, Some(session)))
}

/// Whether people may still use the tokens of the server in the browser.
pub(super) fn tokens_for_people(state: &AppState) -> bool {
    let Ok(accounts) = &state.accounts else { return true };
    accounts.sign_in().map_or(true, |settings| settings.tokens)
}

pub(crate) async fn guard(State(state): State<AppState>, mut request: Request, next: Next) -> Response {
    let mut caller = match identify(&state, &request) {
        Ok(caller) => caller,
        Err(answer) => return answer,
    };
    let path = request.uri().path().to_string();
    let method = request.method().clone();
    let own_account = path == "/account" || path.starts_with("/account/");
    if !own_account && caller.user.as_ref().is_some_and(|user| user.must_change) {
        return refuse(StatusCode::FORBIDDEN, FIRST);
    }
    // An admin may look at the console the way others see it. The header only ever takes rights away.
    let view = text(request.headers(), "x-rdt-view").and_then(rights::built_in);
    if let Some(view) = view.filter(|view| !view.rights.has(caller.own)) {
        caller.rights = caller.own.only(view.rights);
    }
    let needed = rights::needed(&method, &path);
    if !caller.can(needed) {
        // Somebody who only looks at it as somebody else tried nothing.
        if caller.rights == caller.own {
            audit::record(&state, &caller, &method, &path, StatusCode::FORBIDDEN).await;
        }
        let message = format!("your profile does not allow this: {}", caller.rights.lacks(needed));
        return refuse(StatusCode::FORBIDDEN, message);
    }
    // What these two answer with is new and for the caller alone, such as a token that was just made.
    let sees = caller.can(SECRETS_READ) || own_account || path == "/users" || path.starts_with("/users/");
    request.extensions_mut().insert(caller);
    if sees {
        return next.run(request).await;
    }
    let request = match with_passwords(&state, request).await {
        Ok(request) => request,
        Err(answer) => return answer,
    };
    without_passwords(&state, next.run(request).await).await
}

fn is_kind(headers: &HeaderMap, kind: &str) -> bool {
    text(headers, "content-type").is_some_and(|given| given.starts_with(kind))
}

/// Take the passwords out of an answer. A mark takes the place of each.
async fn without_passwords(state: &AppState, response: Response) -> Response {
    let headers = response.headers();
    let (json, page) = (is_kind(headers, "application/json"), is_kind(headers, "text/html"));
    let (other, stream) = (is_kind(headers, "text/"), is_kind(headers, "text/event-stream"));
    // The stream of the deployments never ends, and has nothing but their progress.
    if !json && !page && (!other || stream) {
        return response;
    }
    let (mut parts, body) = response.into_parts();
    let Ok(bytes) = axum::body::to_bytes(body, usize::MAX).await else {
        return refuse(StatusCode::INTERNAL_SERVER_ERROR, "the answer was cut off");
    };
    let masks = state.masks.clone();
    let shown = tokio::task::spawn_blocking(move || {
        if json {
            let value: Value = serde_json::from_slice(&bytes).ok()?;
            return Some(masks.hide(&value).to_string());
        }
        let text = String::from_utf8(bytes.to_vec()).ok()?;
        let known = masks.hide_known_text(&text);
        if page {
            return Some(known);
        }
        // A table: each cell by itself, or a password would take the rest of its row along.
        let mut shown = String::with_capacity(known.len());
        for part in known.split_inclusive([',', '"', '\n']) {
            let cell = part.trim_end_matches([',', '"', '\r', '\n']);
            shown.push_str(&masks.hide_in_text(cell));
            shown.push_str(&part[cell.len()..]);
        }
        Some(shown)
    });
    let Some(shown) = shown.await.ok().flatten() else {
        return refuse(
            StatusCode::INTERNAL_SERVER_ERROR,
            "the answer could not be checked for passwords",
        );
    };
    parts.headers.remove(header::CONTENT_LENGTH);
    Response::from_parts(parts, Body::from(shown))
}

/// Put them back into what is saved: a sequence can be edited without seeing the passwords in it. Refused when a
/// mark stands where no password was.
async fn with_passwords(state: &AppState, request: Request) -> Result<Request, Response> {
    if !is_kind(request.headers(), "application/json") || matches!(*request.method(), Method::GET | Method::HEAD) {
        return Ok(request);
    }
    // Only what saves a text with passwords in it. Anything else could show them, such as the picture of a label.
    let section = request.uri().path().split('/').nth(1).unwrap_or_default().to_string();
    let saves = matches!(
        section.as_str(),
        "settings" | "task-sequences" | "applications" | "machines"
    );
    let (mut parts, body) = request.into_parts();
    let bytes = axum::body::to_bytes(body, MAX_BODY)
        .await
        .map_err(|_| refuse(StatusCode::PAYLOAD_TOO_LARGE, "too large"))?;
    let marked = |value: &Value| state.masks.has_mark(value);
    let body = match serde_json::from_slice::<Value>(&bytes) {
        Ok(value) if marked(&value) && !saves => {
            return Err(refuse(
                StatusCode::BAD_REQUEST,
                "this holds a password that you may not see",
            ));
        }
        Ok(value) if marked(&value) => {
            // Records of PCs also leave as a table, where nothing tells a password from other text.
            let restored = state.masks.restore_safely(&value, section == "machines");
            let restored = restored.map_err(|why| refuse(StatusCode::BAD_REQUEST, why))?;
            parts.headers.remove(header::CONTENT_LENGTH);
            Body::from(restored.to_string())
        }
        // What is no JSON is for the route to refuse.
        _ => Body::from(bytes),
    };
    Ok(Request::from_parts(parts, body))
}

/// Whether a stream that was allowed once is still allowed, for example after somebody's sessions were ended.
pub(crate) fn still_allowed(state: &AppState, caller: &Caller, cookie: Option<&str>) -> bool {
    match (&caller.session, &state.accounts, cookie) {
        (Some(_), Ok(accounts), Some(cookie)) => accounts.signed_in(cookie).is_ok_and(|user| user.is_some()),
        _ => true,
    }
}

pub(crate) fn session_cookie(headers: &HeaderMap) -> Option<String> {
    cookie(headers, COOKIE).map(str::to_string)
}
