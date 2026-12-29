//! People who sign in: accounts, profiles, sessions and personal API tokens.
//!
//! They live in a database in the private folder of the server, never on the share, where every PC could
//! read them. The server keeps no password, session or token itself, only what it needs to check one.
//! All shares of a server have the same accounts.

mod account;
pub(crate) mod caller;
mod entra;
pub(crate) mod rights;
mod routes;
mod secret;
mod sign_in;
mod totp;

use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::Duration;

use rdt_agent::util::now;
use rusqlite::{params, Connection, OptionalExtension, Row, TransactionBehavior};
use serde::Serialize;

use crate::diagnostics::store;
use crate::{config, shares, ApiError, AppState};
use rights::{built_in, Rights, USERS};

pub(crate) use account::routes as account_routes;
pub(crate) use routes::routes;
pub(crate) use sign_in::routes as sign_in_routes;

const FILE: &str = "users.db";
const VERSION: i64 = 1;
const SCHEMA: &str = "
CREATE TABLE users (
  id INTEGER PRIMARY KEY AUTOINCREMENT,
  name TEXT NOT NULL UNIQUE COLLATE NOCASE,
  display TEXT NOT NULL,
  kind TEXT NOT NULL,
  profile TEXT NOT NULL,
  pinned INTEGER NOT NULL DEFAULT 0,
  active INTEGER NOT NULL DEFAULT 1,
  password TEXT,
  once_until INTEGER,
  totp TEXT,
  totp_step INTEGER NOT NULL DEFAULT 0,
  object TEXT UNIQUE,
  created INTEGER NOT NULL,
  last_sign_in INTEGER
);
CREATE TABLE profiles (id TEXT PRIMARY KEY, name TEXT NOT NULL UNIQUE COLLATE NOCASE, rights TEXT NOT NULL);
CREATE TABLE sessions (
  hash TEXT PRIMARY KEY,
  user INTEGER NOT NULL REFERENCES users(id) ON DELETE CASCADE,
  created INTEGER NOT NULL,
  seen INTEGER NOT NULL,
  address TEXT NOT NULL,
  browser TEXT NOT NULL
);
CREATE TABLE tokens (
  id INTEGER PRIMARY KEY AUTOINCREMENT,
  user INTEGER NOT NULL REFERENCES users(id) ON DELETE CASCADE,
  name TEXT NOT NULL,
  hash TEXT NOT NULL UNIQUE,
  rights TEXT NOT NULL,
  created INTEGER NOT NULL,
  expires INTEGER NOT NULL,
  used INTEGER
);
CREATE TABLE settings (key TEXT PRIMARY KEY, value TEXT NOT NULL);
PRAGMA user_version = 1;
";

/// A session ends after a working day, whatever happens: Entra may have taken a role away meanwhile.
const SESSION: u64 = 12 * 3600;
/// How exactly the pages know when somebody was last there.
const SEEN_EVERY: u64 = 60;
/// Somebody else saw this password: it is only good for the first sign-in.
const ONCE: u64 = 7 * 24 * 3600;
/// API tokens of somebody from Entra rest when they did not sign in for so long: only a sign-in shows that Entra
/// still lets them in.
const AWAY: u64 = 30 * 24 * 3600;
const LOCAL: &str = "local";
const ENTRA: &str = "entra";

/// Why something about an account did not work.
#[derive(Debug)]
pub(crate) enum Problem {
    /// What was asked for is wrong or not allowed. The text is for people.
    Refused(String),
    Missing,
    Database(rusqlite::Error),
}

type Result<T> = std::result::Result<T, Problem>;

impl From<rusqlite::Error> for Problem {
    fn from(error: rusqlite::Error) -> Self {
        Problem::Database(error)
    }
}

impl From<Problem> for ApiError {
    fn from(problem: Problem) -> Self {
        use axum::http::StatusCode;
        match problem {
            Problem::Refused(text) => ApiError::new(StatusCode::BAD_REQUEST, text),
            Problem::Missing => ApiError::new(StatusCode::NOT_FOUND, "this entry is gone"),
            Problem::Database(error) => {
                ApiError::new(StatusCode::INTERNAL_SERVER_ERROR, format!("user accounts: {error}"))
            }
        }
    }
}

fn refuse<T>(text: impl Into<String>) -> Result<T> {
    Err(Problem::Refused(text.into()))
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct User {
    pub id: i64,
    /// What they sign in with. The user principal name for Entra.
    pub name: String,
    pub display: String,
    pub kind: String,
    pub profile: String,
    /// The profile was chosen here, so a sign-in with Entra does not change it.
    pub pinned: bool,
    pub active: bool,
    /// The password is one that an admin handed over.
    pub must_change: bool,
    pub authenticator: bool,
    /// Signed in with Entra before, so the name can no longer be taken over by another account there.
    pub bound: bool,
    pub created: u64,
    pub last_sign_in: Option<u64>,
    #[serde(skip)]
    pub rights: Rights,
}

impl serde::Serialize for Rights {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> std::result::Result<S::Ok, S::Error> {
        self.keys().serialize(serializer)
    }
}

/// A profile that somebody made here.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct Profile {
    pub id: String,
    pub name: String,
    pub built_in: bool,
    pub rights: Rights,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct Session {
    /// The begin of the hash: enough to name one, and of no use to anybody.
    id: String,
    created: u64,
    seen: u64,
    address: String,
    browser: String,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct Token {
    id: i64,
    name: String,
    rights: Rights,
    created: u64,
    expires: u64,
    used: Option<u64>,
}

pub(crate) struct Accounts {
    db: Mutex<Connection>,
    pub(crate) guesses: secret::Guesses,
    pub(crate) flows: entra::Flows,
    /// Checking a password takes a processor for a while on purpose.
    checks: tokio::sync::Semaphore,
}

const USER: &str = "id, name, display, kind, profile, pinned, active, once_until, totp, object, created, last_sign_in";

fn user_of(row: &Row) -> rusqlite::Result<User> {
    Ok(User {
        id: row.get(0)?,
        name: row.get(1)?,
        display: row.get(2)?,
        kind: row.get(3)?,
        profile: row.get(4)?,
        pinned: row.get(5)?,
        active: row.get(6)?,
        must_change: row.get::<_, Option<u64>>(7)?.is_some(),
        authenticator: row.get::<_, Option<String>>(8)?.is_some(),
        bound: row.get::<_, Option<String>>(9)?.is_some(),
        created: row.get(10)?,
        last_sign_in: row.get(11)?,
        rights: Rights::NONE,
    })
}

fn rights_of(db: &Connection, profile: &str) -> rusqlite::Result<Rights> {
    if let Some(profile) = built_in(profile) {
        return Ok(profile.rights);
    }
    let kept: Option<String> = db
        .query_row("SELECT rights FROM profiles WHERE id = ?1", [profile], |row| row.get(0))
        .optional()?;
    // Unknown, or written by a newer version: no rights rather than too many.
    Ok(kept.map_or(Rights::NONE, |keys| parse_kept(&keys)))
}

fn parse_kept(keys: &str) -> Rights {
    let keys: Vec<&str> = keys.split_whitespace().collect();
    Rights::parse(&keys).unwrap_or(Rights::NONE)
}

fn with_rights(db: &Connection, mut user: User) -> rusqlite::Result<User> {
    user.rights = rights_of(db, &user.profile)?;
    Ok(user)
}

/// Accounts that look after the others. `ready`: only those that get in right now, not somebody who was only added.
fn admins(db: &Connection, ready: bool) -> rusqlite::Result<usize> {
    let mut query = db.prepare(
        "SELECT profile FROM users WHERE active = 1 AND (NOT ?1 OR object IS NOT NULL
         OR kind = 'local' AND coalesce(once_until, ?2) >= ?2)",
    )?;
    let profiles: Vec<String> = query
        .query_map(params![ready, now()], |row| row.get(0))?
        .collect::<rusqlite::Result<_>>()?;
    let mut count = 0;
    for profile in profiles {
        count += usize::from(rights_of(db, &profile)?.has(USERS));
    }
    Ok(count)
}

fn clean_name(name: &str) -> Result<String> {
    let name = name.trim();
    let safe = |c: char| c.is_alphanumeric() || matches!(c, '.' | '-' | '_' | '@' | '\'' | '+' | '#');
    if name.is_empty() || name.chars().count() > 120 || !name.chars().all(safe) {
        return refuse("a user name has letters, digits and . - _ @, and no spaces");
    }
    Ok(name.to_string())
}

fn clean_display(display: &str, otherwise: &str) -> String {
    let text: String = display.chars().filter(|c| !c.is_control()).take(80).collect();
    let text = text.trim();
    if text.is_empty() {
        otherwise.to_string()
    } else {
        text.to_string()
    }
}

/// What [`Accounts::change`] sets.
#[derive(Debug, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct Change {
    display: String,
    profile: String,
    active: bool,
    #[serde(default)]
    pinned: bool,
}

impl Accounts {
    fn file(folder: &Path) -> PathBuf {
        folder.join(FILE)
    }

    /// Open the accounts in `folder`, which must be in none of `shares`.
    pub(crate) fn open(folder: &Path, shares: &[PathBuf]) -> std::result::Result<Self, String> {
        let named = |error: &dyn std::fmt::Display| format!("user accounts in {}: {error}", folder.display());
        rdt_share::passwords::private_dir_outside(folder, shares).map_err(|e| named(&e))?;
        let db = Connection::open(Self::file(folder)).map_err(|e| named(&e))?;
        Self::with(db).map_err(|e| named(&e))
    }

    fn with(mut db: Connection) -> std::result::Result<Self, String> {
        let text = |e: rusqlite::Error| e.to_string();
        db.busy_timeout(Duration::from_secs(10)).map_err(text)?;
        db.execute_batch("PRAGMA foreign_keys = ON; PRAGMA secure_delete = ON;")
            .map_err(text)?;
        let first = db
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(text)?;
        let version: i64 = first
            .pragma_query_value(None, "user_version", |row| row.get(0))
            .map_err(text)?;
        match version {
            VERSION => {}
            0 => first.execute_batch(SCHEMA).map_err(text)?,
            _ => return Err("a newer version of rdt wrote it".into()),
        }
        first.commit().map_err(text)?;
        Ok(Accounts {
            db: Mutex::new(db),
            guesses: secret::Guesses::default(),
            flows: entra::Flows::default(),
            checks: tokio::sync::Semaphore::new(4),
        })
    }

    fn db(&self) -> MutexGuard<'_, Connection> {
        self.db.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// Change accounts in one go. Refused when nobody would be left who can look after them.
    fn edit<T>(&self, change: impl FnOnce(&Connection) -> Result<T>) -> Result<T> {
        let mut db = self.db();
        let work = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let before = admins(&work, true)?;
        let done = change(&work)?;
        if before > 0 && admins(&work, true)? == 0 {
            return refuse("this is the last user who can manage users: give somebody else that right first");
        }
        work.commit()?;
        Ok(done)
    }

    pub(crate) fn has_admin(&self) -> bool {
        // Not readable: act as if there was one, which keeps the door closed.
        admins(&self.db(), false).map_or(true, |count| count > 0)
    }

    pub(crate) fn users(&self) -> Result<Vec<User>> {
        let db = self.db();
        let mut query = db.prepare(&format!("SELECT {USER} FROM users ORDER BY name"))?;
        let users: Vec<User> = query.query_map([], user_of)?.collect::<rusqlite::Result<_>>()?;
        Ok(users
            .into_iter()
            .map(|user| with_rights(&db, user))
            .collect::<rusqlite::Result<_>>()?)
    }

    pub(crate) fn user(&self, id: i64) -> Result<User> {
        let db = self.db();
        let user = db
            .query_row(&format!("SELECT {USER} FROM users WHERE id = ?1"), [id], user_of)
            .optional()?;
        Ok(with_rights(&db, user.ok_or(Problem::Missing)?)?)
    }

    fn known_profile(db: &Connection, profile: &str) -> Result<()> {
        let own = db.query_row("SELECT count(*) FROM profiles WHERE id = ?1", [profile], |row| {
            row.get::<_, i64>(0)
        })?;
        if built_in(profile).is_some() || own > 0 {
            Ok(())
        } else {
            refuse("this profile does not exist")
        }
    }

    /// A new account. A local one gets a password for the first sign-in, which is only known now.
    pub(crate) fn add(
        &self,
        name: &str,
        display: &str,
        kind: &str,
        profile: &str,
        pinned: bool,
    ) -> Result<(i64, Option<String>)> {
        let name = clean_name(name)?;
        let display = clean_display(display, &name);
        if kind != LOCAL && kind != ENTRA {
            return refuse("an account is local or from Entra");
        }
        let once = (kind == LOCAL).then(secret::once);
        let hash = once.as_deref().map(secret::hash);
        let id = self.edit(|db| {
            Self::known_profile(db, profile)?;
            let taken: i64 = db.query_row("SELECT count(*) FROM users WHERE name = ?1", [&name], |row| row.get(0))?;
            if taken > 0 {
                return refuse(format!("there is a user '{name}' already"));
            }
            db.execute(
                "INSERT INTO users (name, display, kind, profile, pinned, password, once_until, created)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)",
                params![
                    name,
                    display,
                    kind,
                    profile,
                    pinned,
                    hash,
                    once.as_ref().map(|_| now() + ONCE),
                    now()
                ],
            )?;
            Ok(db.last_insert_rowid())
        })?;
        Ok((id, once))
    }

    pub(crate) fn change(&self, id: i64, change: &Change) -> Result<()> {
        self.edit(|db| {
            Self::known_profile(db, &change.profile)?;
            let name: Option<String> = db
                .query_row("SELECT name FROM users WHERE id = ?1", [id], |row| row.get(0))
                .optional()?;
            let display = clean_display(&change.display, &name.ok_or(Problem::Missing)?);
            db.execute(
                "UPDATE users SET display = ?2, profile = ?3, active = ?4, pinned = ?5 WHERE id = ?1",
                params![id, display, change.profile, change.active, change.pinned],
            )?;
            if !change.active {
                db.execute("DELETE FROM sessions WHERE user = ?1", [id])?;
            }
            Ok(())
        })
    }

    pub(crate) fn remove(&self, id: i64) -> Result<()> {
        self.edit(|db| match db.execute("DELETE FROM users WHERE id = ?1", [id])? {
            0 => Err(Problem::Missing),
            _ => Ok(()),
        })
    }

    /// A new password for the first sign-in. Whoever was signed in with the old one is not any more, and the API
    /// tokens end: somebody else could have made one.
    pub(crate) fn reset_password(&self, id: i64) -> Result<String> {
        let once = secret::once();
        let hash = secret::hash(&once);
        self.edit(|db| {
            let changed = db.execute(
                "UPDATE users SET password = ?2, once_until = ?3 WHERE id = ?1 AND kind = 'local'",
                params![id, hash, now() + ONCE],
            )?;
            if changed == 0 {
                return refuse("Microsoft keeps the password of this user");
            }
            db.execute("DELETE FROM sessions WHERE user = ?1", [id])?;
            db.execute("DELETE FROM tokens WHERE user = ?1", [id])?;
            Ok(())
        })?;
        Ok(once)
    }

    /// The password somebody chose. Their other sessions end.
    fn set_password(&self, id: i64, hash: &str, keep: &str) -> Result<()> {
        self.edit(|db| {
            db.execute(
                "UPDATE users SET password = ?2, once_until = NULL WHERE id = ?1",
                params![id, hash],
            )?;
            db.execute("DELETE FROM sessions WHERE user = ?1 AND hash <> ?2", params![id, keep])?;
            Ok(())
        })
    }

    /// Set up or remove the authenticator app. `step` is the last code that was used.
    fn set_authenticator(&self, id: i64, secret: Option<&str>, step: u64) -> Result<()> {
        self.edit(|db| {
            db.execute(
                "UPDATE users SET totp = ?2, totp_step = ?3 WHERE id = ?1",
                params![id, secret, step],
            )?;
            Ok(())
        })
    }

    /// The hash of the password, until when a handed over one is good, and the secret of the authenticator app.
    fn keys_of(&self, id: i64) -> Result<(Option<String>, Option<u64>, Option<String>)> {
        let found = self.db().query_row(
            "SELECT password, once_until, totp FROM users WHERE id = ?1",
            [id],
            |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
        );
        found.optional()?.ok_or(Problem::Missing)
    }

    /// Each code counts once: whoever looked over a shoulder cannot use it again.
    fn use_code(&self, id: i64, step: u64) -> Result<bool> {
        let changed = self.db().execute(
            "UPDATE users SET totp_step = ?2 WHERE id = ?1 AND totp_step < ?2",
            params![id, step],
        )?;
        Ok(changed == 1)
    }

    fn named(&self, name: &str) -> Result<Option<User>> {
        let db = self.db();
        let found = db
            .query_row(&format!("SELECT {USER} FROM users WHERE name = ?1"), [name], user_of)
            .optional()?;
        Ok(found.map(|user| with_rights(&db, user)).transpose()?)
    }

    // ----- sessions ---------------------------------------------------------------

    /// Sign somebody in. Returns the value of the cookie.
    fn begin(&self, user: i64, address: &str, browser: &str) -> Result<String> {
        let value = rdt_agent::util::random_hex(32);
        let short = |text: &str| -> String { text.chars().filter(|c| !c.is_control()).take(200).collect() };
        self.edit(|db| {
            db.execute(
                "DELETE FROM sessions WHERE created < ?1",
                [now().saturating_sub(SESSION)],
            )?;
            db.execute(
                "INSERT INTO sessions (hash, user, created, seen, address, browser) VALUES (?1, ?2, ?3, ?3, ?4, ?5)",
                params![secret::digest(&value), user, now(), short(address), short(browser)],
            )?;
            db.execute("UPDATE users SET last_sign_in = ?2 WHERE id = ?1", params![user, now()])?;
            Ok(())
        })?;
        Ok(value)
    }

    /// Who a cookie belongs to, with the rights they have right now.
    pub(crate) fn signed_in(&self, cookie: &str) -> Result<Option<(User, String)>> {
        let hash = secret::digest(cookie);
        let db = self.db();
        let columns = USER
            .split(", ")
            .map(|c| format!("users.{c}"))
            .collect::<Vec<_>>()
            .join(", ");
        let found = db
            .query_row(
                &format!(
                    "SELECT {columns}, sessions.seen FROM sessions JOIN users ON users.id = sessions.user
                     WHERE sessions.hash = ?1 AND sessions.created > ?2 AND users.active = 1"
                ),
                params![hash, now().saturating_sub(SESSION)],
                |row| Ok((user_of(row)?, row.get::<_, u64>(12)?)),
            )
            .optional()?;
        let Some((user, seen)) = found else { return Ok(None) };
        if now().saturating_sub(seen) >= SEEN_EVERY {
            db.execute("UPDATE sessions SET seen = ?2 WHERE hash = ?1", params![hash, now()])?;
        }
        Ok(Some((with_rights(&db, user)?, hash)))
    }

    pub(crate) fn sessions(&self, user: i64) -> Result<Vec<Session>> {
        let db = self.db();
        let mut query = db.prepare(
            "SELECT hash, created, seen, address, browser FROM sessions WHERE user = ?1 AND created > ?2 ORDER BY seen DESC",
        )?;
        let rows = query.query_map(params![user, now().saturating_sub(SESSION)], |row| {
            Ok(Session {
                id: row.get::<_, String>(0)?[..16].to_string(),
                created: row.get(1)?,
                seen: row.get(2)?,
                address: row.get(3)?,
                browser: row.get(4)?,
            })
        })?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }

    /// End the sessions of a user: one by its ID, or all but `keep`.
    pub(crate) fn end(&self, user: i64, id: Option<&str>, keep: &str) -> Result<usize> {
        let db = self.db();
        Ok(match id {
            Some(id) => db.execute(
                "DELETE FROM sessions WHERE user = ?1 AND substr(hash, 1, 16) = ?2",
                params![user, id],
            )?,
            None => db.execute(
                "DELETE FROM sessions WHERE user = ?1 AND hash <> ?2",
                params![user, keep],
            )?,
        })
    }

    // ----- personal API tokens ----------------------------------------------------

    fn add_token(&self, user: i64, name: &str, rights: Rights, days: u64) -> Result<String> {
        let value = format!("{}{}", secret::TOKEN, rdt_agent::util::random_hex(32));
        self.db().execute(
            "INSERT INTO tokens (user, name, hash, rights, created, expires) VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
            params![
                user,
                name,
                secret::digest(&value),
                rights.keys().join(" "),
                now(),
                now() + days * 86400
            ],
        )?;
        Ok(value)
    }

    pub(crate) fn tokens(&self, user: i64) -> Result<Vec<Token>> {
        let db = self.db();
        let mut query =
            db.prepare("SELECT id, name, rights, created, expires, used FROM tokens WHERE user = ?1 ORDER BY name")?;
        let rows = query.query_map([user], |row| {
            Ok(Token {
                id: row.get(0)?,
                name: row.get(1)?,
                rights: parse_kept(&row.get::<_, String>(2)?),
                created: row.get(3)?,
                expires: row.get(4)?,
                used: row.get(5)?,
            })
        })?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }

    fn remove_token(&self, user: i64, id: i64) -> Result<()> {
        let gone = self
            .db()
            .execute("DELETE FROM tokens WHERE id = ?1 AND user = ?2", params![id, user])?;
        if gone == 0 {
            Err(Problem::Missing)
        } else {
            Ok(())
        }
    }

    pub(crate) fn remove_tokens(&self, user: i64) -> Result<usize> {
        Ok(self.db().execute("DELETE FROM tokens WHERE user = ?1", [user])?)
    }

    /// Whose token this is. It can never do more than its owner, and never look after users.
    pub(crate) fn token_owner(&self, value: &str) -> Result<Option<User>> {
        let hash = secret::digest(value);
        let db = self.db();
        let found: Option<(i64, String, Option<u64>)> = db
            .query_row(
                "SELECT user, rights, used FROM tokens WHERE hash = ?1 AND expires > ?2",
                params![hash, now()],
                |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
            )
            .optional()?;
        let Some((id, rights, used)) = found else {
            return Ok(None);
        };
        let user = db
            .query_row(
                &format!("SELECT {USER} FROM users WHERE id = ?1 AND active = 1"),
                [id],
                user_of,
            )
            .optional()?;
        let Some(user) = user else { return Ok(None) };
        if used.is_none_or(|at| now().saturating_sub(at) >= SEEN_EVERY) {
            db.execute("UPDATE tokens SET used = ?2 WHERE hash = ?1", params![hash, now()])?;
        }
        if user.kind == ENTRA && user.last_sign_in.is_none_or(|at| now().saturating_sub(at) > AWAY) {
            return Ok(None);
        }
        let mut user = with_rights(&db, user)?;
        user.rights = user.rights.only(parse_kept(&rights)).without(USERS);
        Ok(Some(user))
    }

    // ----- profiles and settings --------------------------------------------------

    pub(crate) fn profiles(&self) -> Result<Vec<Profile>> {
        let own = |p: &rights::BuiltIn| Profile {
            id: p.id.into(),
            name: p.name.into(),
            built_in: true,
            rights: p.rights,
        };
        let mut list: Vec<Profile> = rights::PROFILES.iter().map(own).collect();
        let db = self.db();
        let mut query = db.prepare("SELECT id, name, rights FROM profiles ORDER BY name")?;
        let rows = query.query_map([], |row| {
            Ok(Profile {
                id: row.get(0)?,
                name: row.get(1)?,
                built_in: false,
                rights: parse_kept(&row.get::<_, String>(2)?),
            })
        })?;
        list.extend(rows.collect::<rusqlite::Result<Vec<_>>>()?);
        Ok(list)
    }

    /// Add a profile, or change the one with `id`.
    pub(crate) fn save_profile(&self, id: Option<&str>, name: &str, rights: Rights) -> Result<String> {
        let name = clean_display(name, "");
        if name.is_empty() {
            return refuse("name the profile");
        }
        self.edit(|db| {
            let other = rights::PROFILES.iter().any(|p| p.name.eq_ignore_ascii_case(&name));
            let taken: i64 = db.query_row(
                "SELECT count(*) FROM profiles WHERE name = ?1 AND id <> ?2",
                params![name, id.unwrap_or_default()],
                |row| row.get(0),
            )?;
            if other || taken > 0 {
                return refuse(format!("there is a profile '{name}' already"));
            }
            let keys = rights.keys().join(" ");
            let Some(id) = id else {
                let id = format!("own-{}", rdt_agent::util::random_hex(6));
                db.execute(
                    "INSERT INTO profiles (id, name, rights) VALUES (?1, ?2, ?3)",
                    params![id, name, keys],
                )?;
                return Ok(id);
            };
            match db.execute(
                "UPDATE profiles SET name = ?2, rights = ?3 WHERE id = ?1",
                params![id, name, keys],
            )? {
                0 => Err(Problem::Missing),
                _ => Ok(id.to_string()),
            }
        })
    }

    pub(crate) fn remove_profile(&self, id: &str) -> Result<()> {
        self.edit(|db| {
            let used: i64 = db.query_row("SELECT count(*) FROM users WHERE profile = ?1", [id], |row| row.get(0))?;
            if used > 0 {
                return refuse("users have this profile: give them another one first");
            }
            match db.execute("DELETE FROM profiles WHERE id = ?1", [id])? {
                0 => Err(Problem::Missing),
                _ => Ok(()),
            }
        })
    }

    fn setting(&self, key: &str) -> Result<Option<String>> {
        let found = self
            .db()
            .query_row("SELECT value FROM settings WHERE key = ?1", [key], |row| row.get(0));
        Ok(found.optional()?)
    }

    fn set(&self, key: &str, value: &str) -> Result<()> {
        self.db().execute(
            "INSERT INTO settings (key, value) VALUES (?1, ?2) ON CONFLICT (key) DO UPDATE SET value = ?2",
            params![key, value],
        )?;
        Ok(())
    }
}

/// Open the accounts of this server, or say why it has none. Fails when they are there and cannot be read: the
/// server must not run without a door that it had before.
pub(crate) fn start(state: &mut AppState) -> std::result::Result<(), String> {
    let folder = store::folder();
    let exists = Accounts::file(&folder).is_file();
    if state.read_only && !exists {
        state.accounts = Err("This server is read-only and has no user accounts.".into());
        return Ok(());
    }
    match Accounts::open(&folder, &shares::folders(state)) {
        Ok(accounts) => state.accounts = Ok(accounts.into()),
        Err(error) if exists => return Err(error),
        Err(error) => {
            eprintln!("WARN no {error}. Set {} to a folder outside the share", store::FOLDER);
            let why = "The server cannot write to its own folder, so there are no user accounts. \
                Set RDT_STATE_DIR to a folder outside the share and restart the server.";
            state.accounts = Err(why.into());
        }
    }
    Ok(())
}

/// What people call a profile.
pub(crate) fn profile_name(state: &AppState, id: &str) -> String {
    if let Some(profile) = built_in(id) {
        return profile.name.into();
    }
    let own = state
        .accounts
        .as_ref()
        .ok()
        .and_then(|accounts| accounts.profiles().ok());
    let own = own.into_iter().flatten().find(|profile| profile.id == id);
    own.map_or_else(|| id.to_string(), |profile| profile.name)
}

impl AppState {
    pub(crate) fn accounts(&self) -> std::result::Result<Arc<Accounts>, ApiError> {
        let missing = |why: &Arc<str>| ApiError::new(axum::http::StatusCode::CONFLICT, why.to_string());
        self.accounts.as_ref().map(Arc::clone).map_err(missing)
    }

    /// Keep the accounts in `folder`.
    pub fn with_accounts(mut self, folder: &Path) -> std::result::Result<Self, String> {
        self.accounts = Ok(Accounts::open(folder, &shares::folders(&self))?.into());
        Ok(self)
    }
}

/// `rdt user admin <name>`, on the server itself: make an admin, or let one in again who lost the password or the
/// authenticator app. Returns the password for the first sign-in.
pub fn rescue(name: &str) -> std::result::Result<String, String> {
    config::check()?;
    let accounts = Accounts::open(&store::folder(), &[])?;
    let text = |problem: Problem| ApiError::from(problem).message;
    match accounts.named(name.trim()).map_err(text)? {
        None => {
            let (_, once) = accounts.add(name, "", LOCAL, rights::ADMIN, true).map_err(text)?;
            Ok(once.unwrap_or_default())
        }
        Some(user) if user.kind != LOCAL => Err(format!(
            "{} signs in with Entra: choose another name for a local admin",
            user.name
        )),
        Some(user) => {
            let change = Change {
                display: user.display,
                profile: rights::ADMIN.into(),
                active: true,
                pinned: true,
            };
            accounts.change(user.id, &change).map_err(text)?;
            accounts.set_authenticator(user.id, None, 0).map_err(text)?;
            accounts.reset_password(user.id).map_err(text)
        }
    }
}
