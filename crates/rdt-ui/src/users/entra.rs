//! Sign-in with Microsoft Entra ID: authorization code with PKCE, one tenant. The app roles of a user decide the
//! profile. No token of Microsoft is kept, only which account there belongs to which one here.

use std::collections::{BTreeMap, HashMap};
use std::sync::Mutex;
use std::time::{Duration, Instant};

use rdt_agent::util::{base64, now, random_hex};
use rusqlite::{params, OptionalExtension};
use serde::{Deserialize, Serialize};
use serde_json::Value;

use super::rights::{self, ADMIN};
use super::sign_in::SignIn;
use super::{Accounts, Problem, Profile, User, ENTRA};

const MICROSOFT: &str = "https://login.microsoftonline.com";
/// How long somebody may take at Microsoft.
pub(super) const MINUTES: u64 = 10;
const MAX_FLOWS: usize = 5000;
/// Clocks differ.
const SKEW: u64 = 300;

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub(crate) struct Settings {
    pub on: bool,
    pub tenant: String,
    pub client: String,
    /// Never leaves the server.
    pub secret: String,
    /// The first sign-in creates the account. Otherwise somebody has to add it before.
    pub auto_add: bool,
    /// A role in Entra may also make somebody an admin here.
    pub admins: bool,
    /// The value of the app role for each profile.
    pub roles: BTreeMap<String, String>,
}

/// The app role of a profile unless another one is set.
pub(super) fn usual_role(profile: &str) -> &'static str {
    match profile {
        "viewer" => "RDT.Viewer",
        "read-only-admin" => "RDT.ReadOnlyAdmin",
        "technician" => "RDT.Technician",
        "manager" => "RDT.Manager",
        ADMIN => "RDT.Admin",
        _ => "",
    }
}

fn is_guid(text: &str) -> bool {
    text.len() == 36 && uuid::Uuid::parse_str(text).is_ok()
}

impl Settings {
    pub fn is_ready(&self) -> bool {
        self.on && self.problem().is_none()
    }

    /// What is missing or wrong.
    pub fn problem(&self) -> Option<&'static str> {
        if !is_guid(&self.tenant) {
            Some("the tenant ID of Entra looks like 00000000-0000-0000-0000-000000000000")
        } else if !is_guid(&self.client) {
            Some("the client ID of Entra looks like 00000000-0000-0000-0000-000000000000")
        } else if self.secret.is_empty() {
            Some("the client secret of the app registration is missing")
        } else {
            None
        }
    }

    pub(super) fn role_of(&self, profile: &str) -> &str {
        self.roles.get(profile).map_or(usual_role(profile), String::as_str)
    }

    /// The profile for the roles of somebody: the one that allows most. `None` without any that is known.
    pub(super) fn profile_for(&self, roles: &[String], profiles: &[Profile]) -> Option<String> {
        profiles
            .iter()
            .filter(|p| self.admins || !p.rights.has(rights::USERS))
            .filter(|p| {
                let role = self.role_of(&p.id);
                !role.is_empty() && roles.iter().any(|r| r == role)
            })
            .max_by_key(|p| p.rights.count())
            .map(|p| p.id.clone())
    }
}

/// A sign-in that is on its way.
pub(crate) struct Flow {
    verifier: String,
    nonce: String,
    begun: Instant,
    pub share: String,
}

#[derive(Default)]
pub(crate) struct Flows(Mutex<HashMap<String, Flow>>);

fn url_safe(bytes: &[u8]) -> String {
    base64(bytes).trim_end_matches('=').replace('+', "-").replace('/', "_")
}

fn coded(text: &str) -> String {
    let plain = |b: u8| b.is_ascii_alphanumeric() || b"-._~".contains(&b);
    let one = |b: u8| {
        if plain(b) {
            char::from(b).to_string()
        } else {
            format!("%{b:02X}")
        }
    };
    text.bytes().map(one).collect()
}

fn form(pairs: &[(&str, &str)]) -> String {
    let pairs: Vec<String> = pairs.iter().map(|(k, v)| format!("{k}={}", coded(v))).collect();
    pairs.join("&")
}

fn redirect_of(settings: &SignIn) -> String {
    format!("{}{REDIRECT}", settings.address.trim_end_matches('/'))
}

pub(super) const REDIRECT: &str = "/auth/entra/callback";

impl Flows {
    fn list(&self) -> std::sync::MutexGuard<'_, HashMap<String, Flow>> {
        self.0.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// Returns the value that comes back, and where to send the browser.
    pub fn begin(&self, settings: &SignIn, share: String) -> (String, String) {
        let state = random_hex(24);
        let flow = Flow {
            verifier: random_hex(32),
            nonce: random_hex(24),
            begun: Instant::now(),
            share,
        };
        let challenge = ring::digest::digest(&ring::digest::SHA256, flow.verifier.as_bytes());
        let query = form(&[
            ("client_id", &settings.entra.client),
            ("response_type", "code"),
            ("redirect_uri", &redirect_of(settings)),
            ("response_mode", "query"),
            ("scope", "openid profile email"),
            ("state", &state),
            ("nonce", &flow.nonce),
            ("code_challenge", &url_safe(challenge.as_ref())),
            ("code_challenge_method", "S256"),
        ]);
        let mut list = self.list();
        list.retain(|_, flow| flow.begun.elapsed() < Duration::from_secs(MINUTES * 60));
        if list.len() >= MAX_FLOWS {
            // Whoever fills it does not take the place of all others.
            let oldest = list
                .iter()
                .min_by_key(|(_, flow)| flow.begun)
                .map(|(key, _)| key.clone());
            list.remove(&oldest.unwrap_or_default());
        }
        list.insert(state.clone(), flow);
        let address = format!("{MICROSOFT}/{}/oauth2/v2.0/authorize?{query}", settings.entra.tenant);
        (state, address)
    }

    /// Each one works once.
    pub fn take(&self, state: &str) -> Option<Flow> {
        let flow = self.list().remove(state)?;
        (flow.begun.elapsed() < Duration::from_secs(MINUTES * 60)).then_some(flow)
    }
}

/// What Microsoft sends the browser back with.
#[derive(Debug, Default, Deserialize)]
pub(crate) struct Answer {
    pub state: Option<String>,
    code: Option<String>,
    error: Option<String>,
    error_description: Option<String>,
}

/// Somebody that Microsoft vouches for.
#[derive(Debug, PartialEq)]
pub(crate) struct Person {
    /// Tenant and object ID: it stays when the name changes, and never belongs to somebody else.
    object: String,
    pub name: String,
    display: String,
    pub roles: Vec<String>,
}

fn one_line(text: &str) -> String {
    text.lines().next().unwrap_or_default().chars().take(300).collect()
}

/// Exchange the code for the ID token and check it.
pub(super) fn finish(settings: &SignIn, flow: &Flow, answer: &Answer) -> Result<Person, String> {
    if let Some(error) = &answer.error {
        let detail = answer.error_description.as_deref().unwrap_or_default();
        return Err(one_line(&format!("Microsoft answered {error}: {detail}")));
    }
    let code = answer.code.as_deref().ok_or("Microsoft sent no code")?;
    let entra = &settings.entra;
    let body = form(&[
        ("client_id", &entra.client),
        ("client_secret", &entra.secret),
        ("grant_type", "authorization_code"),
        ("code", code),
        ("redirect_uri", &redirect_of(settings)),
        ("code_verifier", &flow.verifier),
        ("scope", "openid profile email"),
    ]);
    let agent: ureq::Agent = ureq::Agent::config_builder()
        .http_status_as_error(false)
        .https_only(true)
        // The secret must not follow to another address.
        .max_redirects(0)
        .timeout_global(Some(Duration::from_secs(20)))
        .build()
        .into();
    let mut response = agent
        .post(format!("{MICROSOFT}/{}/oauth2/v2.0/token", entra.tenant))
        .header("content-type", "application/x-www-form-urlencoded")
        .send(body)
        .map_err(|e| format!("Microsoft does not answer: {e}"))?;
    let text = response.body_mut().with_config().limit(1024 * 1024).read_to_string();
    let reply: Value = text
        .ok()
        .and_then(|text| serde_json::from_str(&text).ok())
        .ok_or("the answer of Microsoft cannot be read")?;
    match reply["id_token"].as_str() {
        Some(token) => person_of(token, settings, &flow.nonce, now()),
        None => Err(one_line(&format!(
            "Microsoft refused the code: {}",
            reply["error_description"]
                .as_str()
                .or(reply["error"].as_str())
                .unwrap_or("no reason given")
        ))),
    }
}

fn from_url_safe(text: &str) -> Option<Vec<u8>> {
    let (mut out, mut bits, mut count) = (Vec::new(), 0u32, 0);
    for sign in text.trim_end_matches('=').bytes() {
        let value = match sign {
            b'A'..=b'Z' => sign - b'A',
            b'a'..=b'z' => sign - b'a' + 26,
            b'0'..=b'9' => sign - b'0' + 52,
            b'-' => 62,
            b'_' => 63,
            _ => return None,
        };
        bits = (bits << 6 | u32::from(value)) & 0xff_ffff;
        count += 6;
        if count >= 8 {
            count -= 8;
            out.push((bits >> count & 0xff) as u8);
        }
    }
    Some(out)
}

/// The token came straight from Microsoft over TLS, which stands in for its signature (OpenID Connect Core,
/// 3.1.3.7). Who it is for and when it was made still have to fit.
fn person_of(token: &str, settings: &SignIn, nonce: &str, now: u64) -> Result<Person, String> {
    let entra = &settings.entra;
    let claims: Value = token
        .split('.')
        .nth(1)
        .and_then(from_url_safe)
        .and_then(|bytes| serde_json::from_slice(&bytes).ok())
        .ok_or("the ID token cannot be read")?;
    let text = |key: &str| claims[key].as_str().unwrap_or_default();
    let same = |a: &str, b: &str| a.eq_ignore_ascii_case(b);
    if !same(text("tid"), &entra.tenant) || !same(text("iss"), &format!("{MICROSOFT}/{}/v2.0", entra.tenant)) {
        return Err("the ID token is from another tenant".into());
    }
    if !same(text("aud"), &entra.client) {
        return Err("the ID token is for another application".into());
    }
    if text("nonce") != nonce {
        return Err("the ID token belongs to another sign-in".into());
    }
    let expires = claims["exp"].as_u64().unwrap_or_default();
    if expires + SKEW < now || claims["nbf"].as_u64().unwrap_or(u64::MAX) > now + SKEW {
        return Err("the ID token is out of date: check the clock of this server".into());
    }
    let (object, name) = (text("oid"), text("preferred_username"));
    if !is_guid(object) || name.is_empty() {
        return Err("the ID token does not say who it is".into());
    }
    let roles = claims["roles"].as_array().into_iter().flatten();
    Ok(Person {
        object: format!("{}/{}", entra.tenant, object).to_lowercase(),
        name: name.to_string(),
        display: text("name").to_string(),
        roles: roles.filter_map(Value::as_str).map(str::to_string).collect(),
    })
}

impl Accounts {
    /// Entra no longer lets somebody in: what they still have here ends as well.
    pub(super) fn lost_role(&self, person: &Person) -> super::Result<()> {
        self.edit(|db| {
            for table in ["sessions", "tokens"] {
                db.execute(
                    &format!("DELETE FROM {table} WHERE user IN (SELECT id FROM users WHERE object = ?1)"),
                    [&person.object],
                )?;
            }
            Ok(())
        })
    }

    /// The account of somebody who comes from Entra, up to date. `None` when there is none, or a disabled one.
    pub(super) fn entra_user(&self, person: &Person, profile: &str, add: bool) -> super::Result<Option<User>> {
        let name = super::clean_name(&person.name)?;
        let display = super::clean_display(&person.display, &name);
        let id = self.edit(|db| {
            let bound: Option<i64> = db
                .query_row("SELECT id FROM users WHERE object = ?1", [&person.object], |row| {
                    row.get(0)
                })
                .optional()?;
            // Somebody added the name before the first sign-in. A local account of that name is somebody else's.
            let waiting: Option<i64> = db
                .query_row(
                    "SELECT id FROM users WHERE name = ?1 AND kind = 'entra' AND object IS NULL",
                    [&name],
                    |row| row.get(0),
                )
                .optional()?;
            let taken: i64 = db.query_row(
                "SELECT count(*) FROM users WHERE name = ?1 AND id <> ?2",
                params![name, bound.or(waiting).unwrap_or(-1)],
                |row| row.get(0),
            )?;
            if let Some(id) = bound.or(waiting) {
                db.execute(
                    "UPDATE users SET object = ?2, display = ?3 WHERE id = ?1",
                    params![id, person.object, display],
                )?;
                if taken == 0 {
                    db.execute("UPDATE users SET name = ?2 WHERE id = ?1", params![id, name])?;
                }
                db.execute(
                    "UPDATE users SET profile = ?2 WHERE id = ?1 AND pinned = 0",
                    params![id, profile],
                )?;
                return Ok(Some(id));
            }
            if !add || taken > 0 {
                return Ok(None);
            }
            db.execute(
                "INSERT INTO users (name, display, kind, profile, object, created) VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
                params![name, display, ENTRA, profile, person.object, now()],
            )?;
            Ok(Some(db.last_insert_rowid()))
        })?;
        match id.map(|id| self.user(id)).transpose() {
            Ok(user) => Ok(user.filter(|user| user.active)),
            Err(Problem::Missing) => Ok(None),
            Err(error) => Err(error),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    const TENANT: &str = "11111111-2222-3333-4444-555555555555";
    const CLIENT: &str = "66666666-7777-8888-9999-000000000000";
    static NONCE: std::sync::LazyLock<String> = std::sync::LazyLock::new(|| random_hex(8));
    const OBJECT: &str = "aaaaaaaa-bbbb-cccc-dddd-eeeeeeeeeeee";

    fn settings() -> SignIn {
        SignIn {
            address: "https://rdt.example.org/".into(),
            entra: Settings {
                on: true,
                tenant: TENANT.into(),
                client: CLIENT.into(),
                secret: "s".into(),
                ..Settings::default()
            },
            ..SignIn::default()
        }
    }

    fn claims() -> Value {
        json!({
            "tid": TENANT, "iss": format!("{MICROSOFT}/{TENANT}/v2.0"), "aud": CLIENT, "nonce": *NONCE,
            "exp": 2000, "nbf": 1000, "oid": OBJECT, "preferred_username": "eva@example.org", "name": "Eva",
            "roles": ["RDT.Viewer", "RDT.Manager", 7],
        })
    }

    fn check(claims: &Value) -> Result<Person, String> {
        let token = format!("e30.{}.x", url_safe(claims.to_string().as_bytes()));
        person_of(&token, &settings(), &NONCE, 1500)
    }

    #[test]
    fn only_a_token_for_this_server_counts() {
        let person = check(&claims()).unwrap();
        assert_eq!(person.name, "eva@example.org");
        assert_eq!(person.object, format!("{TENANT}/{OBJECT}"));
        assert_eq!(person.roles, ["RDT.Viewer", "RDT.Manager"]);
        for (key, value) in [
            ("tid", json!(CLIENT)),
            ("iss", json!("https://evil.example/v2.0")),
            ("aud", json!(TENANT)),
            ("aud", json!(null)),
            ("nonce", json!("other")),
            ("exp", json!(1000)),
            ("exp", json!(null)),
            ("nbf", json!(5000)),
            ("oid", json!("")),
            ("preferred_username", json!(null)),
        ] {
            let mut wrong = claims();
            wrong[key] = value.clone();
            assert!(check(&wrong).is_err(), "{key}={value}");
        }
        assert!(person_of("no token", &settings(), &NONCE, 1500).is_err());
    }

    #[test]
    fn the_address_has_everything_and_a_flow_works_once() {
        let flows = Flows::default();
        let (state, address) = flows.begin(&settings(), "lab".into());
        for part in [
            &format!("{MICROSOFT}/{TENANT}/oauth2/v2.0/authorize?client_id={CLIENT}&"),
            "redirect_uri=https%3A%2F%2Frdt.example.org%2Fauth%2Fentra%2Fcallback&",
            "scope=openid%20profile%20email&",
            &format!("state={state}&"),
            "code_challenge_method=S256",
        ] {
            assert!(address.contains(part), "{part} in {address}");
        }
        assert_eq!(flows.take(&state).unwrap().share, "lab");
        assert!(flows.take(&state).is_none());
    }

    #[test]
    fn the_strongest_role_wins_and_admin_needs_a_switch() {
        let (folder, share) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
        let accounts = Accounts::open(folder.path(), &[share.path().to_path_buf()]).unwrap();
        let profiles = accounts.profiles().unwrap();
        let mut entra = settings().entra;
        let of = |entra: &Settings, roles: &[&str]| {
            entra.profile_for(&roles.iter().map(|r| r.to_string()).collect::<Vec<_>>(), &profiles)
        };
        assert_eq!(of(&entra, &["RDT.Viewer", "RDT.Manager"]).as_deref(), Some("manager"));
        assert_eq!(of(&entra, &["RDT.Admin"]), None);
        assert_eq!(of(&entra, &["RDT.Admin", "RDT.Viewer"]).as_deref(), Some("viewer"));
        assert_eq!(of(&entra, &["Other", ""]), None);
        entra.admins = true;
        assert_eq!(of(&entra, &["RDT.Admin", "RDT.Viewer"]).as_deref(), Some("admin"));
        entra.roles.insert("viewer".into(), "Looker".into());
        assert_eq!(of(&entra, &["Looker"]).as_deref(), Some("viewer"));
        assert_eq!(of(&entra, &["RDT.Viewer"]), None);
    }

    #[test]
    fn accounts_follow_entra_and_never_take_over_a_local_one() {
        let folder = tempfile::tempdir().unwrap();
        let accounts = Accounts::open(folder.path(), &[]).unwrap();
        let eva = check(&claims()).unwrap();
        assert!(accounts.entra_user(&eva, "viewer", false).unwrap().is_none());
        accounts.add("Eva@example.org", "", ENTRA, "technician", false).unwrap();
        let user = accounts.entra_user(&eva, "viewer", false).unwrap().unwrap();
        assert_eq!(
            (user.profile.as_str(), user.display.as_str(), user.bound),
            ("viewer", "Eva", true)
        );

        // Renamed there: still the same account. Pinned: the profile from here stays.
        let renamed = Person {
            name: "eva.new@example.org".into(),
            ..check(&claims()).unwrap()
        };
        let change = |active: bool| super::super::Change {
            display: "Eva".into(),
            profile: "technician".into(),
            active,
            pinned: true,
        };
        accounts.change(user.id, &change(true)).unwrap();
        let again = accounts.entra_user(&renamed, "manager", false).unwrap().unwrap();
        assert_eq!((again.id, again.name.as_str()), (user.id, "eva.new@example.org"));
        assert_eq!(again.profile, "technician");
        // Without a role there, a token from here ends too. It also does when nobody signed in for long.
        let token = accounts.add_token(user.id, "t", rights::VIEW, 300).unwrap();
        accounts
            .db()
            .execute("UPDATE users SET last_sign_in = ?1", [now()])
            .unwrap();
        assert!(accounts.token_owner(&token).unwrap().is_some());
        accounts
            .db()
            .execute("UPDATE users SET last_sign_in = ?1", [now() - super::super::AWAY - 1])
            .unwrap();
        assert!(accounts.token_owner(&token).unwrap().is_none());
        accounts
            .db()
            .execute("UPDATE users SET last_sign_in = ?1", [now()])
            .unwrap();
        accounts.lost_role(&renamed).unwrap();
        assert!(accounts.token_owner(&token).unwrap().is_none() && accounts.tokens(user.id).unwrap().is_empty());
        // Somebody else gets the old name there.
        let other = Person {
            object: format!("{TENANT}/other"),
            name: "eva.new@example.org".into(),
            ..renamed
        };
        assert!(accounts.entra_user(&other, "viewer", true).unwrap().is_none());
        accounts.change(user.id, &change(false)).unwrap();
        assert!(
            accounts.entra_user(&eva, "viewer", true).unwrap().is_none(),
            "disabled here"
        );

        accounts.add("max@example.org", "", "local", "admin", false).unwrap();
        let max = Person {
            object: format!("{TENANT}/max"),
            name: "max@example.org".into(),
            ..other
        };
        assert!(accounts.entra_user(&max, "viewer", true).unwrap().is_none());
        let new = Person {
            object: format!("{TENANT}/new"),
            name: "new@example.org".into(),
            ..max
        };
        assert_eq!(accounts.entra_user(&new, "viewer", true).unwrap().unwrap().kind, ENTRA);
    }
}
