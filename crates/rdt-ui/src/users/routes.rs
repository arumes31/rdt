//! The page Users: accounts, profiles and how people sign in.

use axum::extract::{Path, State};
use axum::http::StatusCode;
use axum::routing::{delete, get, post, put};
use axum::{Extension, Json, Router};
use serde::Deserialize;
use serde_json::{json, Value};

use super::caller::Caller;
use super::rights::{self, Rights};
use super::sign_in::SignIn;
use super::{entra, Accounts, Change, LOCAL};
use crate::{blocking, sites, ApiError, AppState};

pub(crate) fn routes() -> Router<AppState> {
    Router::new()
        .route("/", get(list).post(add))
        .route("/sign-in", put(save_sign_in))
        .route("/profiles", post(add_profile))
        .route("/profiles/{id}", put(save_profile).delete(remove_profile))
        .route("/{id}", put(change).delete(remove))
        .route("/{id}/password", post(reset_password))
        .route("/{id}/authenticator", delete(reset_authenticator))
        .route("/{id}/sessions", get(sessions).delete(end_sessions))
        .route("/{id}/tokens", delete(remove_tokens))
}

fn bad(message: impl Into<String>) -> ApiError {
    ApiError::new(StatusCode::BAD_REQUEST, message)
}

/// Everything but the secret, which never leaves the server.
fn shown(accounts: &Accounts, profiles: &[super::Profile]) -> Result<Value, ApiError> {
    let settings = accounts.sign_in()?;
    let roles = profiles
        .iter()
        .map(|p| (p.id.clone(), json!(settings.entra.role_of(&p.id))));
    Ok(json!({
        "tokens": settings.tokens,
        "address": settings.address,
        "redirect": entra::REDIRECT,
        "entra": {
            "on": settings.entra.on,
            "tenant": settings.entra.tenant,
            "client": settings.entra.client,
            "hasSecret": !settings.entra.secret.is_empty(),
            "autoAdd": settings.entra.auto_add,
            "admins": settings.entra.admins,
            "roles": roles.collect::<serde_json::Map<_, _>>(),
        },
    }))
}

async fn list(State(state): State<AppState>, Extension(caller): Extension<Caller>) -> Result<Json<Value>, ApiError> {
    let accounts = state.accounts()?;
    blocking(move || {
        let profiles = accounts.profiles()?;
        let mut users = Vec::new();
        for user in accounts.users()? {
            let sessions = accounts.sessions(user.id)?.len();
            let tokens = accounts.tokens(user.id)?.len();
            let mut user = json!(user);
            user["sessions"] = json!(sessions);
            user["tokens"] = json!(tokens);
            users.push(user);
        }
        Ok(Json(json!({
            "users": users,
            "signIn": shown(&accounts, &profiles)?,
            "profiles": profiles,
            "rights": rights::describe(),
            "me": caller.user.map(|user| user.id),
        })))
    })
    .await
}

/// Work on the accounts of others, with a line in the audit trail about what it was.
async fn work<T: Send + 'static>(
    state: AppState,
    caller: Caller,
    change: impl FnOnce(&Accounts, &Caller) -> Result<(T, String), ApiError> + Send + 'static,
) -> Result<T, ApiError> {
    state.check_writable()?;
    let accounts = state.accounts()?;
    blocking(move || {
        let (done, action) = change(&accounts, &caller)?;
        sites::person_note(&state, &caller, "users", &action);
        Ok(done)
    })
    .await
}

#[derive(Deserialize)]
struct New {
    name: String,
    #[serde(default)]
    display: String,
    kind: String,
    profile: String,
    #[serde(default)]
    pinned: bool,
}

async fn add(
    State(state): State<AppState>,
    Extension(caller): Extension<Caller>,
    Json(new): Json<New>,
) -> Result<Json<Value>, ApiError> {
    let done = work(state, caller, move |accounts, _| {
        let pinned = new.pinned && new.kind != LOCAL;
        let (id, once) = accounts.add(&new.name, &new.display, &new.kind, &new.profile, pinned)?;
        let action = format!("added the user {} with the profile {}", new.name.trim(), new.profile);
        Ok((json!({ "id": id, "password": once }), action))
    });
    done.await.map(Json)
}

fn not_yourself(caller: &Caller, id: i64, what: &str) -> Result<(), ApiError> {
    match &caller.user {
        Some(user) if user.id == id => Err(bad(format!("you cannot {what} your own account"))),
        _ => Ok(()),
    }
}

async fn change(
    State(state): State<AppState>,
    Extension(caller): Extension<Caller>,
    Path(id): Path<i64>,
    Json(change): Json<Change>,
) -> Result<StatusCode, ApiError> {
    let done = work(state, caller, move |accounts, caller| {
        if !change.active {
            not_yourself(caller, id, "disable")?;
        }
        let user = accounts.user(id)?;
        accounts.change(id, &change)?;
        let state = if change.active { "" } else { ", disabled" };
        let action = format!("changed the user {}: profile {}{state}", user.name, change.profile);
        Ok((StatusCode::NO_CONTENT, action))
    });
    done.await
}

async fn remove(
    State(state): State<AppState>,
    Extension(caller): Extension<Caller>,
    Path(id): Path<i64>,
) -> Result<StatusCode, ApiError> {
    let done = work(state, caller, move |accounts, caller| {
        not_yourself(caller, id, "delete")?;
        let user = accounts.user(id)?;
        accounts.remove(id)?;
        Ok((StatusCode::NO_CONTENT, format!("deleted the user {}", user.name)))
    });
    done.await
}

async fn reset_password(
    State(state): State<AppState>,
    Extension(caller): Extension<Caller>,
    Path(id): Path<i64>,
) -> Result<Json<Value>, ApiError> {
    let done = work(state, caller, move |accounts, caller| {
        // Their own password they change with the old one.
        not_yourself(caller, id, "reset the password of")?;
        let user = accounts.user(id)?;
        let once = accounts.reset_password(id)?;
        accounts.guesses.right(&user.name);
        Ok((
            json!({ "password": once }),
            format!("reset the password of {}", user.name),
        ))
    });
    done.await.map(Json)
}

async fn reset_authenticator(
    State(state): State<AppState>,
    Extension(caller): Extension<Caller>,
    Path(id): Path<i64>,
) -> Result<StatusCode, ApiError> {
    let done = work(state, caller, move |accounts, caller| {
        not_yourself(caller, id, "reset the authenticator app of")?;
        let user = accounts.user(id)?;
        accounts.set_authenticator(id, None, 0)?;
        accounts.end(id, None, "")?;
        let action = format!("removed the authenticator app of {}", user.name);
        Ok((StatusCode::NO_CONTENT, action))
    });
    done.await
}

async fn sessions(State(state): State<AppState>, Path(id): Path<i64>) -> Result<Json<Value>, ApiError> {
    let accounts = state.accounts()?;
    blocking(move || Ok(Json(json!(accounts.sessions(id)?)))).await
}

async fn end_sessions(
    State(state): State<AppState>,
    Extension(caller): Extension<Caller>,
    Path(id): Path<i64>,
) -> Result<StatusCode, ApiError> {
    let done = work(state, caller, move |accounts, caller| {
        let user = accounts.user(id)?;
        let count = accounts.end(id, None, caller.session.as_deref().unwrap_or_default())?;
        Ok((
            StatusCode::NO_CONTENT,
            format!("ended {count} sessions of {}", user.name),
        ))
    });
    done.await
}

async fn remove_tokens(
    State(state): State<AppState>,
    Extension(caller): Extension<Caller>,
    Path(id): Path<i64>,
) -> Result<StatusCode, ApiError> {
    let done = work(state, caller, move |accounts, _| {
        let user = accounts.user(id)?;
        let count = accounts.remove_tokens(id)?;
        Ok((
            StatusCode::NO_CONTENT,
            format!("removed {count} API tokens of {}", user.name),
        ))
    });
    done.await
}

#[derive(Deserialize)]
struct NewProfile {
    name: String,
    rights: Vec<String>,
}

async fn add_profile(
    State(state): State<AppState>,
    Extension(caller): Extension<Caller>,
    Json(new): Json<NewProfile>,
) -> Result<Json<Value>, ApiError> {
    let done = work(state, caller, move |accounts, _| {
        let id = accounts.save_profile(None, &new.name, Rights::parse(&new.rights).map_err(bad)?)?;
        Ok((json!({ "id": id }), format!("added the profile {}", new.name.trim())))
    });
    done.await.map(Json)
}

async fn save_profile(
    State(state): State<AppState>,
    Extension(caller): Extension<Caller>,
    Path(id): Path<String>,
    Json(new): Json<NewProfile>,
) -> Result<StatusCode, ApiError> {
    let done = work(state, caller, move |accounts, _| {
        accounts.save_profile(Some(&id), &new.name, Rights::parse(&new.rights).map_err(bad)?)?;
        Ok((
            StatusCode::NO_CONTENT,
            format!("changed the profile {}", new.name.trim()),
        ))
    });
    done.await
}

async fn remove_profile(
    State(state): State<AppState>,
    Extension(caller): Extension<Caller>,
    Path(id): Path<String>,
) -> Result<StatusCode, ApiError> {
    let done = work(state, caller, move |accounts, _| {
        accounts.remove_profile(&id)?;
        Ok((StatusCode::NO_CONTENT, "deleted a profile".to_string()))
    });
    done.await
}

/// The public address of the console: https, and nothing behind the name.
fn clean_address(address: &str) -> Result<String, ApiError> {
    let address = address.trim().trim_end_matches('/');
    if address.is_empty() {
        return Ok(String::new());
    }
    let wrong = || bad("the public address looks like https://rdt.example.org");
    let host = address.strip_prefix("https://").ok_or_else(wrong)?;
    let safe = |c: char| c.is_ascii_alphanumeric() || matches!(c, '.' | '-' | ':');
    if host.is_empty() || host.len() > 200 || !host.chars().all(safe) {
        return Err(wrong());
    }
    Ok(address.to_ascii_lowercase())
}

async fn save_sign_in(
    State(state): State<AppState>,
    Extension(caller): Extension<Caller>,
    Json(mut new): Json<SignIn>,
) -> Result<StatusCode, ApiError> {
    let done = work(state, caller, move |accounts, caller| {
        let old = accounts.sign_in()?;
        new.address = clean_address(&new.address)?;
        for text in [&mut new.entra.tenant, &mut new.entra.client, &mut new.entra.secret] {
            *text = text.trim().to_string();
        }
        // The page never gets the secret, so it sends none unless somebody typed a new one.
        if new.entra.secret.is_empty() {
            new.entra.secret = old.entra.secret;
        }
        if new.entra.on {
            if let Some(problem) = new.entra.problem() {
                return Err(bad(problem));
            }
            if new.address.is_empty() {
                return Err(bad("Entra needs the public address of the console"));
            }
        }
        // Whoever turns the tokens off must be able to come back without one.
        if old.tokens && !new.tokens && caller.session.is_none() {
            return Err(bad("sign in with your user name first, then turn the tokens off"));
        }
        let mut used: Vec<&str> = new
            .entra
            .roles
            .values()
            .map(|r| r.trim())
            .filter(|r| !r.is_empty())
            .collect();
        used.sort_unstable();
        if used.windows(2).any(|pair| pair[0] == pair[1]) {
            return Err(bad("each profile needs an app role of its own"));
        }
        new.entra.roles = new
            .entra
            .roles
            .iter()
            .map(|(k, v)| (k.clone(), v.trim().to_string()))
            .collect();
        accounts.save_sign_in(&new)?;
        let on = |on: bool| if on { "on" } else { "off" };
        let action = format!(
            "changed the sign-in: Entra {}, tokens in the browser {}",
            on(new.entra.on),
            on(new.tokens)
        );
        Ok((StatusCode::NO_CONTENT, action))
    });
    done.await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_public_address_is_only_an_address() {
        assert_eq!(
            clean_address(" https://RDT.example.org/ ").unwrap(),
            "https://rdt.example.org"
        );
        assert_eq!(clean_address("").unwrap(), "");
        for wrong in [
            "http://rdt.example.org",
            "rdt",
            "https://",
            "https://a/b",
            "https://a?b",
            "https://u@a",
        ] {
            assert!(clean_address(wrong).is_err(), "{wrong}");
        }
    }
}
