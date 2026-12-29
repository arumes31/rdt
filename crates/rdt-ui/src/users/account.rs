//! What everybody does with their own account: password, authenticator app, sessions and personal API tokens.

use std::sync::Arc;

use axum::extract::{Path, State};
use axum::http::StatusCode;
use axum::routing::{delete, get, post};
use axum::{Extension, Json, Router};
use rdt_agent::util::base64;
use serde::Deserialize;
use serde_json::{json, Value};

use super::caller::Caller;
use super::rights::{Rights, USERS};
use super::{secret, totp, Accounts, User, LOCAL};
use crate::{audit, blocking, labels, sites, ApiError, AppState};

const LONGEST_DAYS: u64 = 365;
const MAX_TOKENS: usize = 20;

pub(crate) fn routes() -> Router<AppState> {
    Router::new()
        .route("/", get(show))
        .route("/password", post(password))
        .route("/authenticator", post(prepare).put(confirm).delete(remove))
        .route("/sessions/{id}", delete(end))
        .route("/tokens", post(add_token))
        .route("/tokens/{id}", delete(remove_token))
}

fn bad(message: impl Into<String>) -> ApiError {
    ApiError::new(StatusCode::BAD_REQUEST, message)
}

/// Only somebody who signed in: a token must not be able to make another one, or to change a password.
fn person(state: &AppState, caller: Caller) -> Result<(Arc<Accounts>, User, String), ApiError> {
    match (caller.user, caller.session) {
        (Some(user), Some(session)) => Ok((state.accounts()?, user, session)),
        _ => Err(ApiError::new(
            StatusCode::CONFLICT,
            "sign in with your user name for this",
        )),
    }
}

fn note(state: &AppState, user: &User, text: &str) {
    sites::write_entry(
        state,
        &audit::AuditEntry::person(&user.profile, &user.name, "account", text),
    );
}

async fn show(State(state): State<AppState>, Extension(caller): Extension<Caller>) -> Result<Json<Value>, ApiError> {
    let (accounts, user, session) = person(&state, caller)?;
    blocking(move || {
        Ok(Json(json!({
            "user": user,
            "rights": user.rights,
            "sessions": accounts.sessions(user.id)?,
            "session": session[..16],
            "tokens": accounts.tokens(user.id)?,
        })))
    })
    .await
}

/// Ask for the current password again, so that an open browser alone is not enough. Wrong ones count as at the
/// sign-in.
fn confirm_password(accounts: &Accounts, user: &User, given: &str) -> Result<(), ApiError> {
    if accounts.guesses.wait(&user.name) > 0 {
        return Err(ApiError::new(
            StatusCode::TOO_MANY_REQUESTS,
            "too many wrong passwords: try again later",
        ));
    }
    let (hash, ..) = accounts.keys_of(user.id)?;
    if given.len() > 1024 || !secret::matches(given, hash.as_deref()) {
        accounts.guesses.wrong(&user.name);
        return Err(bad("the current password is wrong"));
    }
    accounts.guesses.right(&user.name);
    Ok(())
}

fn local(user: &User) -> Result<(), ApiError> {
    if user.kind == LOCAL {
        Ok(())
    } else {
        Err(bad(
            "Microsoft looks after the password and the second factor of this user",
        ))
    }
}

#[derive(Deserialize)]
struct Passwords {
    current: String,
    new: String,
}

async fn password(
    State(state): State<AppState>,
    Extension(caller): Extension<Caller>,
    Json(input): Json<Passwords>,
) -> Result<StatusCode, ApiError> {
    let (accounts, user, session) = person(&state, caller)?;
    let turn = accounts.clone();
    let _turn = turn.checks.acquire().await;
    blocking(move || {
        local(&user)?;
        confirm_password(&accounts, &user, &input.current)?;
        if let Some(why) = secret::weakness(&input.new, &user.name) {
            return Err(bad(why));
        }
        if input.new == input.current {
            return Err(bad("choose another password than the current one"));
        }
        accounts.set_password(user.id, &secret::hash(&input.new), &session)?;
        note(&state, &user, "changed their password");
        Ok(StatusCode::NO_CONTENT)
    })
    .await
}

/// A new secret for an authenticator app. It counts once the first code of it is confirmed.
async fn prepare(State(state): State<AppState>, Extension(caller): Extension<Caller>) -> Result<Json<Value>, ApiError> {
    let (_, user, _) = person(&state, caller)?;
    local(&user)?;
    let secret = totp::secret();
    let picture = labels::qr_picture(&totp::address(&secret, &user.name));
    Ok(Json(json!({
        "secret": secret,
        "picture": picture.map(|svg| format!("data:image/svg+xml;base64,{}", base64(svg.as_bytes()))),
    })))
}

#[derive(Deserialize)]
struct Confirm {
    password: String,
    #[serde(default)]
    secret: String,
    #[serde(default)]
    code: String,
}

async fn confirm(
    State(state): State<AppState>,
    Extension(caller): Extension<Caller>,
    Json(input): Json<Confirm>,
) -> Result<StatusCode, ApiError> {
    let (accounts, user, _) = person(&state, caller)?;
    let turn = accounts.clone();
    let _turn = turn.checks.acquire().await;
    blocking(move || {
        local(&user)?;
        confirm_password(&accounts, &user, &input.password)?;
        if input.secret.len() != 32 {
            return Err(bad("begin again"));
        }
        let step = totp::step_of(&input.secret, &input.code)
            .ok_or_else(|| bad("this code is wrong: check the time of your phone and try the next one"))?;
        accounts.set_authenticator(user.id, Some(&input.secret), step)?;
        note(&state, &user, "set up an authenticator app");
        Ok(StatusCode::NO_CONTENT)
    })
    .await
}

async fn remove(
    State(state): State<AppState>,
    Extension(caller): Extension<Caller>,
    Json(input): Json<Confirm>,
) -> Result<StatusCode, ApiError> {
    let (accounts, user, _) = person(&state, caller)?;
    let turn = accounts.clone();
    let _turn = turn.checks.acquire().await;
    blocking(move || {
        local(&user)?;
        confirm_password(&accounts, &user, &input.password)?;
        accounts.set_authenticator(user.id, None, 0)?;
        note(&state, &user, "removed their authenticator app");
        Ok(StatusCode::NO_CONTENT)
    })
    .await
}

async fn end(
    State(state): State<AppState>,
    Extension(caller): Extension<Caller>,
    Path(id): Path<String>,
) -> Result<StatusCode, ApiError> {
    let (accounts, user, session) = person(&state, caller)?;
    blocking(move || {
        let id = (id != "others").then_some(id.as_str());
        accounts.end(user.id, id, &session)?;
        Ok(StatusCode::NO_CONTENT)
    })
    .await
}

#[derive(Deserialize)]
struct NewToken {
    name: String,
    days: u64,
    rights: Vec<String>,
    /// Asked again, so that an open browser is not enough for a token that lasts longer than it.
    #[serde(default)]
    password: String,
}

async fn add_token(
    State(state): State<AppState>,
    Extension(caller): Extension<Caller>,
    Json(input): Json<NewToken>,
) -> Result<Json<Value>, ApiError> {
    let (accounts, user, _) = person(&state, caller)?;
    let turn = accounts.clone();
    let _turn = turn.checks.acquire().await;
    blocking(move || {
        let name = super::clean_display(&input.name, "");
        if name.is_empty() {
            return Err(bad("name the token after what it is for"));
        }
        if !(1..=LONGEST_DAYS).contains(&input.days) {
            return Err(bad(format!("a token is good for 1 to {LONGEST_DAYS} days")));
        }
        if accounts.tokens(user.id)?.len() >= MAX_TOKENS {
            return Err(bad(format!("{MAX_TOKENS} tokens are enough: remove one first")));
        }
        let rights = Rights::parse(&input.rights).map_err(bad)?;
        if !user.rights.has(rights) || rights.has(USERS) {
            return Err(bad("a token can do no more than you, and never manage users"));
        }
        if user.kind == LOCAL {
            confirm_password(&accounts, &user, &input.password)?;
        }
        let token = accounts.add_token(user.id, &name, rights, input.days)?;
        note(
            &state,
            &user,
            &format!("made the API token '{name}' for {} days", input.days),
        );
        Ok(Json(json!({ "token": token })))
    })
    .await
}

async fn remove_token(
    State(state): State<AppState>,
    Extension(caller): Extension<Caller>,
    Path(id): Path<i64>,
) -> Result<StatusCode, ApiError> {
    let (accounts, user, _) = person(&state, caller)?;
    blocking(move || {
        accounts.remove_token(user.id, id)?;
        note(&state, &user, "removed an API token");
        Ok(StatusCode::NO_CONTENT)
    })
    .await
}
