//! Signing in and out in the browser, with a password or with Entra.

use axum::extract::{Query, State};
use axum::http::{header, HeaderMap, HeaderValue, StatusCode};
use axum::response::{IntoResponse, Redirect, Response};
use axum::routing::{get, post};
use axum::{Json, Router};
use rdt_agent::util::now;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

use super::caller::{cookie, is_loopback_host, is_open, session_cookie, tokens_for_people, COOKIE};
use super::{entra, secret, totp, Accounts, Problem, User, SESSION};
use crate::{audit, blocking, ApiError, AppState};

const SETTINGS: &str = "sign-in";
const FLOW: &str = "rdt-entra";

/// How people sign in.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub(crate) struct SignIn {
    /// The tokens of the server also work in the browser.
    pub tokens: bool,
    /// `https://rdt.example.org`: where people open the console.
    pub address: String,
    pub entra: entra::Settings,
}

impl Default for SignIn {
    fn default() -> Self {
        SignIn {
            tokens: true,
            address: String::new(),
            entra: entra::Settings::default(),
        }
    }
}

impl Accounts {
    pub(crate) fn sign_in(&self) -> super::Result<SignIn> {
        let kept = self.setting(SETTINGS)?;
        match kept.map(|text| serde_json::from_str(&text)) {
            None => Ok(SignIn::default()),
            Some(Ok(settings)) => Ok(settings),
            Some(Err(error)) => super::refuse(format!("the settings of the sign-in cannot be read: {error}")),
        }
    }

    pub(super) fn save_sign_in(&self, settings: &SignIn) -> super::Result<()> {
        self.set(SETTINGS, &serde_json::to_string(settings).unwrap_or_default())
    }
}

pub(crate) fn routes() -> Router<AppState> {
    Router::new()
        .route("/", get(ways))
        .route("/password", post(password))
        .route("/out", post(out))
        .route("/entra", get(to_entra))
        .route("/entra/callback", get(from_entra))
}

fn header_of<'a>(headers: &'a HeaderMap, name: &str) -> &'a str {
    headers.get(name).and_then(|v| v.to_str().ok()).unwrap_or_default()
}

/// Whether the way to the browser is encrypted. `None` when nothing tells. A browser cannot be made to send a wrong
/// header, so this keeps people from typing a password into a page that others can read.
fn is_encrypted(headers: &HeaderMap) -> Option<bool> {
    let first = |name: &str| {
        header_of(headers, name)
            .split(',')
            .next()
            .unwrap_or_default()
            .trim()
            .to_string()
    };
    // The browser says itself how the page came that sends this.
    if first("origin").starts_with("https://") {
        return Some(true);
    }
    let (proxy, origin) = (first("x-forwarded-proto"), first("origin"));
    if !proxy.is_empty() {
        return Some(proxy.eq_ignore_ascii_case("https"));
    }
    // A page of this computer proves nothing about the network, and needs none.
    let page = origin.strip_prefix("http://")?;
    (!is_loopback_host(page)).then_some(false)
}

/// Whether a password may travel this way: encrypted, or at this computer.
fn is_private(headers: &HeaderMap, address: &str) -> bool {
    if let Some(encrypted) = is_encrypted(headers) {
        return encrypted;
    }
    let host = header_of(headers, "host");
    // A proxy that says nothing about it: the public address leads to it, the port of this server does not.
    let known = address.strip_prefix("https://").unwrap_or_default();
    is_loopback_host(host) || !known.is_empty() && host.eq_ignore_ascii_case(known.trim_end_matches('/'))
}

fn set_cookie(name: &str, value: &str, age: u64, same_site: &str, headers: &HeaderMap) -> HeaderValue {
    // At this computer there is no https.
    let local = is_loopback_host(header_of(headers, "host")) && is_encrypted(headers) != Some(true);
    let secure = if local { "" } else { "; Secure" };
    let text = format!("{name}={value}; Path=/; Max-Age={age}; HttpOnly; SameSite={same_site}{secure}");
    HeaderValue::from_str(&text).unwrap_or_else(|_| HeaderValue::from_static(""))
}

/// Where somebody comes from, as the proxy tells it. For people to recognise their own sessions.
fn address_of(headers: &HeaderMap) -> String {
    let last = header_of(headers, "x-forwarded-for")
        .rsplit(',')
        .next()
        .unwrap_or_default();
    last.trim()
        .parse::<std::net::IpAddr>()
        .map(|ip| ip.to_string())
        .unwrap_or_default()
}

/// Which ways there are. Anybody may ask: the page needs it before somebody is signed in.
async fn ways(State(state): State<AppState>, headers: HeaderMap) -> Result<Json<Value>, ApiError> {
    blocking(move || {
        let settings = match &state.accounts {
            Ok(accounts) => accounts.sign_in()?,
            Err(_) => SignIn::default(),
        };
        let users = state.accounts.as_ref().is_ok_and(|accounts| accounts.has_admin());
        let token = state.token.is_some() || state.tech_token.is_some();
        Ok(Json(json!({
            "open": is_open(&state),
            "users": users,
            "tokens": token && tokens_for_people(&state),
            "entra": users && settings.entra.is_ready(),
            "private": is_private(&headers, &settings.address),
            "address": settings.address,
        })))
    })
    .await
}

fn note(state: &AppState, user: &User, text: &str) {
    let entry = audit::AuditEntry::person(&user.profile, &user.name, "sign-in", text);
    crate::sites::write_entry(state, &entry);
}

#[derive(Deserialize)]
struct Password {
    name: String,
    password: String,
    /// From the authenticator app.
    #[serde(default)]
    code: String,
}

/// Checks a password. `Ok(None)` when it is right and the code of the authenticator app is still missing.
fn check(accounts: &Accounts, given: &Password) -> Result<Option<User>, ApiError> {
    let wrong = || {
        ApiError::new(
            StatusCode::UNAUTHORIZED,
            "the user name, the password or the code is wrong",
        )
    };
    let name = given.name.trim();
    let wait = accounts.guesses.wait(name);
    if wait > 0 {
        let minutes = wait.div_ceil(60);
        return Err(ApiError::new(
            StatusCode::TOO_MANY_REQUESTS,
            format!("too many wrong passwords: try again in {minutes} minutes"),
        ));
    }
    let failed = || {
        if accounts.guesses.wrong(name) {
            eprintln!("WARN sign-in: too many wrong passwords for one user name, which has to wait now");
        }
        wrong()
    };
    let user = accounts.named(name)?.filter(|user| user.active);
    let (hash, once_until, app) = match &user {
        Some(user) => accounts.keys_of(user.id)?,
        None => (None, None, None),
    };
    let right = given.password.len() <= 1024 && secret::matches(&given.password, hash.as_deref());
    let Some(user) = user.filter(|_| right) else {
        return Err(failed());
    };
    if once_until.is_some_and(|until| until < now()) {
        return Err(ApiError::new(
            StatusCode::UNAUTHORIZED,
            "this first password is too old: ask an admin for a new one",
        ));
    }
    if let Some(app) = app {
        if given.code.trim().is_empty() {
            return Ok(None);
        }
        let step = totp::step_of(&app, &given.code).ok_or_else(failed)?;
        if !accounts.use_code(user.id, step)? {
            return Err(failed());
        }
    }
    accounts.guesses.right(name);
    Ok(Some(user))
}

async fn password(
    State(state): State<AppState>,
    headers: HeaderMap,
    Json(given): Json<Password>,
) -> Result<Response, ApiError> {
    let accounts = state.accounts()?;
    let _turn = accounts.checks.acquire().await;
    let (checking, asked) = (accounts.clone(), headers.clone());
    let done = blocking(move || {
        if !is_private(&asked, &checking.sign_in()?.address) {
            return Err(ApiError::new(
                StatusCode::FORBIDDEN,
                "sign in over https: here others on the network could read your password",
            ));
        }
        let Some(user) = check(&checking, &given)? else {
            return Ok(None);
        };
        let value = checking.begin(user.id, &address_of(&asked), header_of(&asked, "user-agent"))?;
        note(&state, &user, "signed in with a password");
        Ok(Some((value, user.must_change)))
    })
    .await?;
    let Some((value, must_change)) = done else {
        return Ok(Json(json!({ "code": true })).into_response());
    };
    let cookie = set_cookie(COOKIE, &value, SESSION, "Strict", &headers);
    let answer = Json(json!({ "mustChange": must_change }));
    Ok(([(header::SET_COOKIE, cookie)], answer).into_response())
}

/// Needs no sign-in: whoever has the cookie may end its session.
async fn out(State(state): State<AppState>, headers: HeaderMap) -> Result<Response, ApiError> {
    if let (Ok(accounts), Some(value)) = (state.accounts.clone(), session_cookie(&headers)) {
        blocking(move || {
            if let Some((user, session)) = accounts.signed_in(&value)? {
                accounts.end(user.id, Some(&session[..16]), "")?;
            }
            Ok(())
        })
        .await?;
    }
    let cookie = set_cookie(COOKIE, "", 0, "Strict", &headers);
    Ok(([(header::SET_COOKIE, cookie)], StatusCode::NO_CONTENT).into_response())
}

#[derive(Deserialize)]
struct From {
    /// The share whose console was open.
    #[serde(default)]
    share: String,
}

async fn to_entra(
    State(state): State<AppState>,
    headers: HeaderMap,
    Query(from): Query<From>,
) -> Result<Response, ApiError> {
    let accounts = state.accounts()?;
    let known = state.links.iter().any(|link| link.id == from.share);
    let share = if known { from.share } else { String::new() };
    let (flow, address) = blocking(move || {
        let settings = accounts.sign_in()?;
        if !settings.entra.is_ready() || settings.address.is_empty() {
            return Err(ApiError::new(StatusCode::NOT_FOUND, "sign-in with Entra is off"));
        }
        Ok(accounts.flows.begin(&settings, share))
    })
    .await?;
    // Only this browser can finish it. Lax: Microsoft sends the browser back from another site.
    let cookie = set_cookie(FLOW, &flow, entra::MINUTES * 60, "Lax", &headers);
    Ok(([(header::SET_COOKIE, cookie)], Redirect::to(&address)).into_response())
}

/// Why a sign-in with Entra did not work, for the page and for the log.
type Failed = (&'static str, String);

fn enter(
    state: &AppState,
    accounts: &Accounts,
    headers: &HeaderMap,
    answer: &entra::Answer,
) -> Result<(String, String), Failed> {
    let broken = |problem: Problem| ("failed", ApiError::from(problem).message);
    let settings = accounts.sign_in().map_err(broken)?;
    let given = answer.state.as_deref().unwrap_or_default();
    if given.is_empty() || cookie(headers, FLOW) != Some(given) {
        return Err(("failed", "the answer belongs to another browser".into()));
    }
    let flow = accounts
        .flows
        .take(given)
        .ok_or(("late", "it took too long".to_string()))?;
    let person = entra::finish(&settings, &flow, answer).map_err(|why| ("failed", why))?;
    let profiles = accounts.profiles().map_err(broken)?;
    let role = settings.entra.profile_for(&person.roles, &profiles);
    let Some(profile) = role else {
        accounts.lost_role(&person).map_err(broken)?;
        return Err(("role", format!("{} has no app role that RDT knows", person.name)));
    };
    let user = accounts
        .entra_user(&person, &profile, settings.entra.auto_add)
        .map_err(broken)?;
    let Some(user) = user else {
        return Err(("unknown", format!("{} has no account here", person.name)));
    };
    let value = accounts
        .begin(user.id, &address_of(headers), header_of(headers, "user-agent"))
        .map_err(broken)?;
    note(state, &user, "signed in with Entra");
    Ok((value, flow.share))
}

async fn from_entra(
    State(state): State<AppState>,
    headers: HeaderMap,
    Query(answer): Query<entra::Answer>,
) -> Result<Response, ApiError> {
    let accounts = state.accounts()?;
    let asked = headers.clone();
    let done = blocking(move || Ok(enter(&state, &accounts, &asked, &answer))).await?;
    let mut response = match done {
        Ok((value, share)) => {
            let page = if share.is_empty() {
                "/".to_string()
            } else {
                format!("/s/{share}/")
            };
            let cookie = set_cookie(COOKIE, &value, SESSION, "Strict", &headers);
            ([(header::SET_COOKIE, cookie)], Redirect::to(&page)).into_response()
        }
        Err((why, detail)) => {
            eprintln!("WARN sign-in with Entra: {detail}");
            Redirect::to(&format!("/?sign-in={why}")).into_response()
        }
    };
    let over = set_cookie(FLOW, "", 0, "Lax", &headers);
    response.headers_mut().append(header::SET_COOKIE, over);
    Ok(response)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn passwords_only_travel_encrypted() {
        let from = |pairs: &[(&'static str, &'static str)]| {
            let pairs = pairs
                .iter()
                .map(|(k, v)| (k.parse().unwrap(), HeaderValue::from_static(v)));
            pairs.collect::<HeaderMap>()
        };
        let public = "https://rdt.example.org";
        for (headers, address, expected) in [
            (from(&[("host", "127.0.0.1:8080")]), "", true),
            (from(&[("host", "localhost")]), "", true),
            (
                from(&[("host", "localhost:8080"), ("origin", "http://localhost:8080")]),
                "",
                true,
            ),
            // A proxy that calls this server by the name of its own computer.
            (
                from(&[("host", "127.0.0.1:8080"), ("origin", "http://rdt.example.org")]),
                "",
                false,
            ),
            (
                from(&[("host", "127.0.0.1:8080"), ("x-forwarded-proto", "http")]),
                "",
                false,
            ),
            (from(&[("host", "server:8080")]), "", false),
            (from(&[("host", "server:8080")]), public, false),
            (from(&[("host", "rdt.example.org:8080")]), public, false),
            (from(&[("host", "RDT.example.org")]), public, true),
            (from(&[("host", "x"), ("x-forwarded-proto", "https")]), "", true),
            (
                from(&[("host", "x:8080"), ("origin", "https://rdt.example.org")]),
                "",
                true,
            ),
            (from(&[("host", "x:8080"), ("origin", "http://x:8080")]), "", false),
            (
                from(&[("host", "rdt.example.org"), ("x-forwarded-proto", "http")]),
                public,
                false,
            ),
        ] {
            assert_eq!(is_private(&headers, address), expected, "{headers:?} {address}");
        }
    }
}
