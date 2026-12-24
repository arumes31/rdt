//! Messages about deployments and site agents to several targets, each with its own events, filters,
//! quiet hours and hourly limit. `RDT_WEBHOOK_URL` is a target of its own that works without any of it.

mod mail;
mod outbox;
mod watch;

use std::collections::HashMap;
use std::sync::{Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use axum::extract::{Path, State};
use axum::http::StatusCode;
use axum::Json;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

use self::mail::Mail;
use self::outbox::{Message, Outbox};
use self::watch::{Alert, Batch, Kind, Watch};
use crate::monitor::{now, Deployment};
use crate::{blocking, webhook, ApiError, AppState};

pub(crate) use self::watch::plain;

const SCAN: Duration = Duration::from_secs(30);
const FILE: &str = "alerts";
const STATE_FILE: &str = "alerts-state";
const MAX_TARGETS: usize = 20;
const MAX_LIST: usize = 50;
/// The target of `RDT_WEBHOOK_URL`.
const ENVIRONMENT: &str = "environment";

#[derive(Debug, Default, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub(crate) enum Channel {
    #[default]
    Email,
    Webhook,
}

#[derive(Default, Clone, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub(crate) struct Target {
    pub id: String,
    pub name: String,
    pub enabled: bool,
    pub kind: Channel,
    pub events: Vec<Kind>,
    /// Empty for all of them. The main share is the site with the empty name.
    pub sites: Vec<String>,
    pub sequences: Vec<String>,
    /// `HH:MM` by the clock of the server, both empty for none.
    pub quiet_from: String,
    pub quiet_to: String,
    pub max_per_hour: u32,
    /// Holds a secret, like a password.
    pub url: String,
    pub to: Vec<String>,
}

#[derive(Default, Clone, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub(crate) struct Config {
    pub revision: u64,
    pub mail: Mail,
    pub targets: Vec<Target>,
}

/// The minute of the day of `HH:MM`.
fn minute(text: &str) -> Option<u16> {
    let (hour, minute) = text.split_once(':')?;
    let part = |text: &str, max: u16| {
        (text.len() == 2 && text.bytes().all(|b| b.is_ascii_digit()))
            .then(|| text.parse::<u16>().ok())
            .flatten()
            .filter(|n| *n < max)
    };
    Some(part(hour, 24)? * 60 + part(minute, 60)?)
}

impl Target {
    fn is_quiet(&self, at: u16) -> bool {
        match (minute(&self.quiet_from), minute(&self.quiet_to)) {
            (Some(from), Some(to)) if from < to => (from..to).contains(&at),
            // Over midnight.
            (Some(from), Some(to)) if from > to => at >= from || at < to,
            _ => false,
        }
    }

    fn wants_site(&self, site: &str) -> bool {
        self.sites.is_empty() || self.sites.iter().any(|s| s == site)
    }

    fn wants_sequence(&self, sequence: &str) -> bool {
        self.sequences.is_empty() || self.sequences.iter().any(|s| s.eq_ignore_ascii_case(sequence))
    }

    fn wants(&self, alert: &Alert) -> bool {
        self.events.contains(&alert.kind)
            && self.wants_site(&alert.site)
            && alert.sequence.as_deref().is_none_or(|s| self.wants_sequence(s))
    }

    fn check(&self) -> Result<(), String> {
        let name = &self.name;
        if name.trim().is_empty() || name.chars().count() > 60 || name.chars().any(char::is_control) {
            return Err("a target needs a name of at most 60 characters".into());
        }
        if self.events.is_empty() {
            return Err(format!("{name}: choose at least one event"));
        }
        if self.sites.len() > MAX_LIST || self.sequences.len() > MAX_LIST {
            return Err(format!(
                "{name}: at most {MAX_LIST} sites and {MAX_LIST} task sequences"
            ));
        }
        if !(1..=60).contains(&self.max_per_hour) {
            return Err(format!("{name}: the limit must be 1 to 60 messages an hour"));
        }
        let quiet = (self.quiet_from.is_empty(), self.quiet_to.is_empty());
        let times = (minute(&self.quiet_from), minute(&self.quiet_to));
        match (quiet, times) {
            ((true, true), _) => {}
            (_, (Some(from), Some(to))) if from != to => {}
            _ => {
                return Err(format!(
                    "{name}: quiet hours need two different times, such as 22:00 and 06:00"
                ))
            }
        }
        match self.kind {
            Channel::Webhook if !webhook::valid_url(&self.url) => Err(format!(
                "{name}: the address must begin with https:// (http only works on this computer)"
            )),
            Channel::Email if self.to.is_empty() || self.to.len() > MAX_LIST => {
                Err(format!("{name}: enter 1 to {MAX_LIST} recipients"))
            }
            Channel::Email => match self.to.iter().find(|a| !mail::valid_address(a)) {
                Some(bad) => Err(format!("{name}: '{bad}' is not an e-mail address")),
                None => Ok(()),
            },
            Channel::Webhook => Ok(()),
        }
    }
}

impl Mail {
    fn check(&self) -> Result<(), String> {
        if !mail::valid_host(&self.host) || self.port == 0 {
            return Err("the mail server needs a name and a port".into());
        }
        if !mail::valid_address(&self.from) {
            return Err("the sender is not an e-mail address".into());
        }
        if self.user.len() > 256 || self.password.len() > 1024 || self.user.contains(char::is_control) {
            return Err("user or password of the mail server is too long or has control characters".into());
        }
        if self.user.is_empty() != self.password.is_empty() {
            return Err("the mail server needs a user and a password, or neither".into());
        }
        if !self.fingerprint.is_empty() && !rdt_agent::util::is_hash(&self.fingerprint) {
            return Err("the fingerprint must be the SHA-256 of the certificate: 64 digits and letters a to f".into());
        }
        Ok(())
    }
}

impl Config {
    /// Secrets come back empty from the page: take them from what is saved.
    fn completed(mut self, saved: &Config) -> Result<Config, String> {
        for target in &mut self.targets {
            target.name = target.name.trim().to_string();
            let known = saved.targets.iter().find(|t| t.id == target.id);
            match known {
                Some(known) if target.kind == Channel::Webhook && target.url.is_empty() => {
                    target.url = known.url.clone();
                }
                Some(_) => {}
                None => target.id = rdt_agent::util::random_hex(8),
            }
            match target.kind {
                Channel::Webhook => target.to.clear(),
                Channel::Email => target.url.clear(),
            }
            target.check()?;
        }
        if self.targets.len() > MAX_TARGETS {
            return Err(format!("at most {MAX_TARGETS} targets"));
        }
        let mail = &mut self.mail;
        mail.fingerprint = mail.fingerprint.replace([':', ' '], "").to_ascii_lowercase();
        if mail.user.is_empty() {
            mail.password.clear();
        } else if mail.password.is_empty() && !saved.mail.password.is_empty() {
            // The saved password goes to the server it was entered for and to no other.
            let same = |a: &Mail, b: &Mail| {
                (&a.host, a.port, a.security, &a.user, &a.fingerprint)
                    == (&b.host, b.port, b.security, &b.user, &b.fingerprint)
            };
            if !same(mail, &saved.mail) {
                return Err("enter the password again: the mail server or its user changed".into());
            }
            mail.password = saved.mail.password.clone();
        }
        let uses_mail = self.targets.iter().any(|t| t.kind == Channel::Email);
        if uses_mail || !mail.host.is_empty() {
            if uses_mail && mail.host.is_empty() {
                return Err("set up the mail server first".into());
            }
            mail.check()?;
        }
        Ok(self)
    }

    pub fn secrets(&self) -> Vec<String> {
        let urls = self.targets.iter().map(|t| t.url.clone());
        urls.chain([self.mail.password.clone()])
            .filter(|s| !s.is_empty())
            .collect()
    }
}

/// How a target does, for the Settings page.
#[derive(Default, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
struct Report {
    waiting: usize,
    last_sent: u64,
    error: String,
    /// The last message went out, but not to all recipients. `error` has the others.
    partly: bool,
}

#[derive(Default)]
pub(crate) struct Alerts {
    config: Mutex<Config>,
    reports: Mutex<HashMap<String, Report>>,
}

fn locked<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

impl Alerts {
    pub fn new(config: Config) -> Self {
        Alerts {
            config: Mutex::new(config),
            reports: Mutex::default(),
        }
    }

    pub fn config(&self) -> Config {
        locked(&self.config).clone()
    }

    fn note(&self, id: &str, result: &Result<Vec<String>, String>) {
        let mut reports = locked(&self.reports);
        let report = reports.entry(id.to_string()).or_default();
        report.partly = result.is_ok();
        match result {
            Ok(refused) => {
                report.last_sent = now();
                report.error = refused.join("; ");
            }
            Err(error) => report.error = error.clone(),
        }
    }
}

pub(crate) fn load(store: &super::store::Store) -> Config {
    store
        .read(FILE)
        .unwrap_or_else(|error| {
            eprintln!("WARN alerts are off: {error}");
            None
        })
        .unwrap_or_default()
}

/// Returns the refusals when only some of the recipients get it.
fn send(mail: &Mail, target: &Target, message: &Message) -> Result<Vec<String>, String> {
    match target.kind {
        Channel::Webhook => {
            webhook::send(&target.url, &json!({ "text": message.text, "alerts": message.alerts })).map(|()| Vec::new())
        }
        Channel::Email => mail::send(mail, &target.to, &message.subject, &message.lines.join("\n")),
    }
}

/// The hour and minute here, as minutes of the day.
fn local_minute() -> u16 {
    #[cfg(windows)]
    {
        #[link(name = "kernel32")]
        extern "system" {
            fn GetLocalTime(time: *mut [u16; 8]);
        }
        let mut time = [0u16; 8];
        // SAFETY: SYSTEMTIME is eight 16-bit numbers, and `time` lives through the call.
        unsafe { GetLocalTime(&mut time) };
        time[4] * 60 + time[5]
    }
    #[cfg(not(windows))]
    {
        let utc = (now() / 60 % 1440) as u16;
        std::process::Command::new("date")
            .arg("+%H:%M")
            .output()
            .ok()
            .and_then(|output| minute(String::from_utf8_lossy(&output.stdout).trim()))
            .unwrap_or(utc)
    }
}

/// One target at work.
struct Post {
    outbox: Outbox,
    /// Verified and unverified deployments make batches of their own.
    batches: [Batch; 2],
}

/// What the next server process has to know: what was told, and what still waits for whom.
#[derive(Default, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
struct Kept {
    /// `None` while there is no target.
    watch: Option<Watch>,
    outboxes: HashMap<String, Outbox>,
}

struct Round {
    watch: Watch,
    posts: HashMap<String, Post>,
    /// As it is on disk.
    saved: Kept,
}

impl Round {
    fn new(state: &AppState) -> Self {
        // A read-only server could not note what it sent, and would send it again with each start.
        let store = state.diagnostics.store.as_ref().filter(|_| !state.read_only);
        let saved: Option<Kept> = store.and_then(|store| {
            store.read(STATE_FILE).unwrap_or_else(|error| {
                eprintln!("WARN alerts: {error}");
                None
            })
        });
        let saved = saved.unwrap_or_default();
        let time = now();
        let watch = saved.watch.clone().map(|watch| watch.resumed(time));
        Round {
            watch: watch.unwrap_or_else(|| Watch::new(time)),
            posts: HashMap::new(),
            saved,
        }
    }

    /// Look, sort and send once.
    fn turn(&mut self, state: &AppState) {
        let config = state.diagnostics.alerts.config();
        let mut targets: Vec<Target> = config.targets.iter().filter(|t| t.enabled).cloned().collect();
        targets.extend(environment(state));
        if targets.is_empty() {
            // The first target hears what happens from then on.
            self.watch = Watch::new(now());
            self.posts.clear();
            self.save(state, Kept::default());
            return;
        }
        let list = state.monitor.list();
        self.collect(state, &targets, &list, now());
        std::thread::scope(|scope| {
            for (id, post) in &mut self.posts {
                let Some(target) = targets.iter().find(|t| t.id == *id) else {
                    continue;
                };
                let (mail, alerts) = (&config.mail, &state.diagnostics.alerts);
                scope.spawn(move || {
                    while let Some((lane, message)) = post.outbox.due(now()) {
                        let result = send(mail, target, message);
                        alerts.note(&target.id, &result);
                        let again = post.outbox.settle(lane, result.is_ok(), now());
                        match result {
                            Ok(refused) => refused
                                .iter()
                                .for_each(|error| eprintln!("WARN alert target {}: {error}", target.name)),
                            Err(error) => {
                                let what = if again { "trying again" } else { "gave up on a message" };
                                eprintln!("WARN alert target {}: {error}; {what}", target.name);
                                break;
                            }
                        }
                    }
                });
            }
        });
        let mut reports = locked(&state.diagnostics.alerts.reports);
        reports.retain(|id, _| self.posts.contains_key(id));
        for (id, post) in &self.posts {
            reports.entry(id.clone()).or_default().waiting = post.outbox.len();
        }
        drop(reports);
        let outboxes = self.posts.iter().filter(|(_, post)| post.outbox != Outbox::default());
        let kept = Kept {
            watch: Some(self.watch.clone()),
            outboxes: outboxes.map(|(id, post)| (id.clone(), post.outbox.clone())).collect(),
        };
        self.save(state, kept);
    }

    fn collect(&mut self, state: &AppState, targets: &[Target], list: &[Deployment], time: u64) {
        let mut alerts = self.watch.deployments(list, time);
        alerts.extend(self.watch.agents(&crate::sites::agents(state), time));
        let share = plain(&webhook::share_name(state));
        let here = local_minute();
        let offset = i64::from(here) - (time / 60 % 1440) as i64;
        self.posts.retain(|id, _| targets.iter().any(|t| t.id == *id));
        for target in targets {
            let post = self.posts.entry(target.id.clone()).or_insert_with(|| Post {
                outbox: self.saved.outboxes.get(&target.id).cloned().unwrap_or_default(),
                batches: [Batch::new(time), Batch::new(time)],
            });
            for alert in alerts.iter().filter(|alert| target.wants(alert)) {
                post.outbox.add(alert.clone());
            }
            if target.events.contains(&Kind::Batch) {
                for (batch, verified) in post.batches.iter_mut().zip([true, false]) {
                    let of_target: Vec<&Deployment> = list
                        .iter()
                        .filter(|d| {
                            d.authenticated == verified
                                && target.wants_site(&d.site)
                                && target.wants_sequence(&d.task_sequence)
                        })
                        .collect();
                    if let Some(alert) = batch.scan(&of_target, time) {
                        post.outbox.add(alert);
                    }
                }
            }
            let limit = (target.id != ENVIRONMENT).then_some(target.max_per_hour);
            post.outbox.pack(&share, time, target.is_quiet(here), limit, offset);
        }
    }

    fn save(&mut self, state: &AppState, kept: Kept) {
        let store = state.diagnostics.store.as_ref().filter(|_| !state.read_only);
        if kept != self.saved {
            if let Some(Err(error)) = store.map(|store| store.write(STATE_FILE, &kept)) {
                eprintln!("WARN alerts: {error}");
            }
            self.saved = kept;
        }
    }
}

fn environment(state: &AppState) -> Option<Target> {
    let url = state.webhook.clone().filter(|url| webhook::valid_url(url))?;
    Some(Target {
        id: ENVIRONMENT.into(),
        name: "RDT_WEBHOOK_URL".into(),
        enabled: true,
        kind: Channel::Webhook,
        events: vec![Kind::Failed, Kind::Silent],
        url,
        ..Default::default()
    })
}

pub(crate) fn spawn(state: AppState) {
    tokio::spawn(async move {
        loop {
            let first = state.clone();
            let Ok(mut round) = tokio::task::spawn_blocking(move || Round::new(&first)).await else {
                return;
            };
            loop {
                tokio::time::sleep(SCAN).await;
                let state = state.clone();
                let turn = tokio::task::spawn_blocking(move || {
                    round.turn(&state);
                    round
                });
                match turn.await {
                    Ok(next) => round = next,
                    Err(error) => {
                        eprintln!("WARN alerts start again: {error}");
                        break;
                    }
                }
            }
        }
    });
}

/// The configuration without its secrets.
fn describe(state: &AppState) -> Value {
    let alerts = &state.diagnostics.alerts;
    let config = alerts.config();
    let reports = locked(&alerts.reports).clone();
    let targets: Vec<Value> = config
        .targets
        .iter()
        .map(|target| {
            let mut value = json!(target);
            value["url"] = json!("");
            value["host"] = json!(webhook::host(&target.url));
            value["report"] = json!(reports.get(&target.id).cloned().unwrap_or_default());
            value
        })
        .collect();
    let mut mail = json!(config.mail);
    mail["password"] = json!("");
    mail["passwordSet"] = json!(!config.mail.password.is_empty());
    let here = local_minute();
    json!({
        "available": state.diagnostics.store.is_some(),
        "revision": config.revision,
        "mail": mail,
        "targets": targets,
        "serverTime": format!("{:02}:{:02}", here / 60, here % 60),
        "sites": state.sites.is_some(),
    })
}

pub(crate) async fn get(State(state): State<AppState>) -> Result<Json<Value>, ApiError> {
    blocking(move || Ok(Json(describe(&state)))).await
}

pub(crate) async fn put(State(state): State<AppState>, Json(input): Json<Config>) -> Result<Json<Value>, ApiError> {
    state.check_writable()?;
    blocking(move || {
        let store = state.diagnostics.store()?;
        let alerts = &state.diagnostics.alerts;
        let mut config = locked(&alerts.config);
        if input.revision != config.revision {
            return Err(ApiError::new(
                StatusCode::CONFLICT,
                "somebody else changed the alerts since you opened them: reload the page",
            ));
        }
        let mut next = input
            .completed(&config)
            .map_err(|e| ApiError::new(StatusCode::BAD_REQUEST, e))?;
        next.revision += 1;
        // A file that could not be read is not overwritten: it may hold what somebody still needs.
        let failed = |e| ApiError::new(StatusCode::INTERNAL_SERVER_ERROR, e);
        store.read::<Config>(FILE).map_err(failed)?;
        store.write(FILE, &next).map_err(failed)?;
        *config = next;
        drop(config);
        Ok(Json(describe(&state)))
    })
    .await
}

/// Send a test message to a saved target, also one that is turned off.
pub(crate) async fn test(State(state): State<AppState>, Path(id): Path<String>) -> Result<StatusCode, ApiError> {
    blocking(move || {
        let config = state.diagnostics.alerts.config();
        let target = config
            .targets
            .iter()
            .find(|target| target.id == id)
            .ok_or_else(|| ApiError::new(StatusCode::NOT_FOUND, "this target is gone: reload the page"))?;
        let subject = format!("RDT {}: test message", plain(&webhook::share_name(&state)));
        let message = Message::new(subject.clone(), subject.clone(), vec![subject], Vec::new());
        let result = send(&config.mail, target, &message);
        state.diagnostics.alerts.note(&target.id, &result);
        let refused = result.map_err(|e| ApiError::new(StatusCode::BAD_GATEWAY, e))?;
        if !refused.is_empty() {
            let text = format!("{}. The other recipients got it", refused.join("; "));
            return Err(ApiError::new(StatusCode::BAD_GATEWAY, text));
        }
        Ok(StatusCode::NO_CONTENT)
    })
    .await
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::diagnostics::{tests::state, Diagnostics};
    use crate::monitor::PostEvent;
    use std::sync::Arc;

    fn mail() -> Mail {
        Mail {
            host: "smtp.example.com".into(),
            port: 587,
            user: "rdt".into(),
            password: "Example-1".into(),
            from: "rdt@example.com".into(),
            ..Default::default()
        }
    }

    fn target(name: &str) -> Target {
        Target {
            name: name.into(),
            enabled: true,
            events: vec![Kind::Failed],
            max_per_hour: 12,
            to: vec!["ops@example.com".into()],
            ..Default::default()
        }
    }

    #[test]
    fn quiet_hours_and_filters() {
        let mut t = target("x");
        assert!(!t.is_quiet(0));
        (t.quiet_from, t.quiet_to) = ("22:00".into(), "06:30".into());
        assert!(t.is_quiet(22 * 60) && t.is_quiet(0) && t.is_quiet(389) && !t.is_quiet(390) && !t.is_quiet(720));
        (t.quiet_from, t.quiet_to) = ("12:00".into(), "13:00".into());
        assert!(t.is_quiet(720) && !t.is_quiet(780));
        for bad in ["", "24:00", "1:00", "12:60", "12", "+1:00"] {
            assert_eq!(minute(bad), None, "{bad}");
        }
        assert!(local_minute() < 1440);

        let mut alert = Alert {
            time: 0,
            kind: Kind::Failed,
            verified: true,
            site: "Branch".into(),
            sequence: Some("w11".into()),
            text: String::new(),
            details: Value::Null,
        };
        assert!(t.wants(&alert));
        t.sites = vec![String::new()];
        assert!(!t.wants(&alert), "only the main share");
        t.sites = vec!["Branch".into()];
        t.sequences = vec!["W11".into()];
        assert!(t.wants(&alert));
        alert.sequence = Some("other".into());
        assert!(!t.wants(&alert));
        alert.kind = Kind::Started;
        t.sequences.clear();
        assert!(!t.wants(&alert));
    }

    #[test]
    fn saved_secrets_stay_with_what_they_were_entered_for() {
        let first = Config {
            mail: mail(),
            targets: vec![
                target("Mail"),
                Target {
                    kind: Channel::Webhook,
                    url: "https://hooks.example.com/secret".into(),
                    ..target("Chat")
                },
            ],
            ..Default::default()
        };
        let saved = first.completed(&Config::default()).unwrap_or_else(|e| panic!("{e}"));
        assert!(saved.targets.iter().all(|t| t.id.len() == 16));
        assert!(saved.targets[1].to.is_empty());

        // The page sends the secrets back empty.
        let blank = || {
            let mut config = saved.clone();
            config.mail.password.clear();
            config.targets[1].url.clear();
            config
        };
        let kept = blank().completed(&saved).unwrap_or_else(|e| panic!("{e}"));
        assert_eq!(kept.secrets(), saved.secrets());
        let mut moved = blank();
        moved.mail.host = "evil.example.com".into();
        assert!(moved
            .completed(&saved)
            .err()
            .unwrap()
            .contains("enter the password again"));
        let mut open = blank();
        open.mail.user.clear();
        assert!(open.completed(&saved).is_ok_and(|c| c.mail.password.is_empty()));

        let refuse = |change: &dyn Fn(&mut Config)| {
            let mut config = blank();
            change(&mut config);
            config.completed(&saved).err().unwrap_or_default()
        };
        assert!(refuse(&|c| c.targets[0].events.clear()).contains("at least one event"));
        assert!(refuse(&|c| c.targets[0].max_per_hour = 0).contains("limit"));
        assert!(refuse(&|c| c.targets[0].quiet_from = "22:00".into()).contains("quiet hours"));
        assert!(refuse(&|c| c.targets[0].to = vec!["a@b\r\nBcc: x@y".into()]).contains("not an e-mail address"));
        assert!(refuse(&|c| c.targets[1].url = "http://hooks.example.com/".into()).contains("https"));
        assert!(refuse(&|c| c.mail.host.clear()).contains("mail server"));
        assert!(refuse(&|c| c.mail.fingerprint = "ab".into()).contains("password again"));
        assert!(refuse(&|c| c.targets[0].name = " ".into()).contains("name"));
    }

    #[test]
    fn a_round_mails_what_its_targets_asked_for_and_keeps_the_rest_for_the_morning() {
        let (dir, mut state) = state();
        let (mail, server) = mail::tests::server(true, "PLAIN", 1);
        let here = local_minute();
        let at = |minutes: u16| {
            let minute = (here + minutes) % 1440;
            format!("{:02}:{:02}", minute / 60, minute % 60)
        };
        let quiet = Target {
            events: vec![Kind::Failed, Kind::Started],
            quiet_from: at(1439),
            quiet_to: at(60),
            ..target("Quiet")
        };
        let config = Config {
            mail,
            targets: vec![target("Day"), quiet],
            ..Default::default()
        };
        let config = config.completed(&Config::default()).unwrap_or_else(|e| panic!("{e}"));
        let store = crate::diagnostics::store::Store::new(dir.path().join("state"), state.share.root(), Vec::new());
        state.diagnostics = Arc::new(Diagnostics {
            alerts: Alerts::new(config),
            store: Some(store),
            ..Default::default()
        });
        let mut round = Round::new(&state);
        state.monitor.record(
            &PostEvent {
                unique_id: "A".into(),
                computer_name: "PC-1".into(),
                message_id: "41014".into(),
                step_name: "Apply".into(),
                ..Default::default()
            },
            true,
        );
        round.turn(&state);
        let seen = server.join().unwrap().remove(0).join("\n");
        assert!(
            seen.contains(&rdt_agent::util::base64(b"PC-1 failed at Apply")),
            "{seen}"
        );
        let shown = describe(&state);
        assert_eq!(shown["targets"][0]["report"]["waiting"], 0);
        assert_eq!(shown["targets"][1]["report"]["waiting"], 2);
        assert!(!shown.to_string().contains("Example-1"));

        // A restart keeps what waits, and tells nothing twice.
        Round::new(&state).turn(&state);
        assert_eq!(describe(&state)["targets"][1]["report"]["waiting"], 2);
    }

    /// A webhook nobody answers at.
    fn hook(state: &mut AppState, folder: &std::path::Path) -> String {
        let hook = Target {
            kind: Channel::Webhook,
            url: "http://127.0.0.1:1/x".into(),
            events: vec![Kind::Failed, Kind::Offline],
            ..target("Hook")
        };
        let config = Config {
            targets: vec![hook],
            ..Default::default()
        };
        let config = config.completed(&Config::default()).unwrap_or_else(|e| panic!("{e}"));
        let id = config.targets[0].id.clone();
        let store = crate::diagnostics::store::Store::new(folder.join("state"), state.share.root(), Vec::new());
        state.diagnostics = Arc::new(Diagnostics {
            alerts: Alerts::new(config),
            store: Some(store),
            ..Default::default()
        });
        id
    }

    fn report(state: &AppState, id: &str, message: &str) {
        let event = PostEvent {
            unique_id: id.into(),
            computer_name: id.into(),
            message_id: message.into(),
            step_name: "Apply".into(),
            ..Default::default()
        };
        assert!(state.monitor.record(&event, true));
    }

    #[test]
    fn a_restart_loses_no_message_and_repeats_none() {
        let (dir, mut state) = state();
        let id = hook(&mut state, dir.path());
        let mut round = Round::new(&state);
        report(&state, "PC-1", "41001");
        report(&state, "PC-2", "41014");
        round.turn(&state);
        assert_eq!(round.posts[&id].outbox.len(), 1, "PC-2 waits for another try");
        // After the last look of this server.
        report(&state, "PC-1", "41014");
        for start in 1..=3 {
            let mut round = Round::new(&state);
            round.turn(&state);
            round.turn(&state);
            assert_eq!(round.posts[&id].outbox.len(), 2, "start {start}");
        }
        // Delivered is delivered, also for the next start.
        let mut round = Round::new(&state);
        round.posts.clear();
        round.saved.outboxes.clear();
        round.saved.watch = None;
        round.turn(&state);
        assert_eq!(round.posts[&id].outbox.len(), 0);
        let mut round = Round::new(&state);
        round.turn(&state);
        assert_eq!(round.posts[&id].outbox.len(), 0);
        // Without a target nothing is kept: a new one hears only of what comes.
        state.diagnostics.alerts.config.lock().unwrap().targets[0].enabled = false;
        round.turn(&state);
        assert!(Round::new(&state).saved == Kept::default());
    }

    #[test]
    fn the_webhook_of_the_environment_works_as_before() {
        let (_dir, mut state) = state();
        assert!(environment(&state).is_none());
        state.webhook = Some("https://hooks.example.com/x".into());
        let target = environment(&state).unwrap();
        assert_eq!(target.events, [Kind::Failed, Kind::Silent]);
        assert!(!target.is_quiet(0) && target.wants_site("Branch") && target.wants_sequence("W11"));
    }
}
