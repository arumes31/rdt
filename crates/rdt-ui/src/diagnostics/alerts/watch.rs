//! What is worth a message: runs that start, end or fall silent, finished batches, and site agents
//! that no longer answer. Each of them is told once.

use std::collections::HashMap;

use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

use crate::monitor::Deployment;

/// A PC reports when a step starts and not while it runs, and an installer may take 60 minutes.
pub(super) const SILENT: u64 = 65 * 60;
/// No step runs during a restart, so that one is noticed sooner.
const SILENT_RESTART: u64 = 20 * 60;
/// An agent that restarts or updates is back sooner.
const OFFLINE: u64 = 10 * 60;
/// So long nothing may run before a batch counts as finished: the next PC may be about to start.
const BATCH_PAUSE: u64 = 10 * 60;
const MAX_NAMES: usize = 10;

/// In the order a summary lists them.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) enum Kind {
    Failed,
    Silent,
    Offline,
    Batch,
    Success,
    Started,
}

impl Kind {
    pub fn counted(self, count: usize) -> String {
        let word = match self {
            Kind::Failed => "failed",
            Kind::Silent => "stopped reporting",
            Kind::Offline => "about site agents",
            Kind::Batch => "finished batches",
            Kind::Success => "succeeded",
            Kind::Started => "started",
        };
        format!("{count} {word}")
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct Alert {
    pub time: u64,
    pub kind: Kind,
    /// Anybody can send unverified reports: they never use up what verified ones may send.
    pub verified: bool,
    pub site: String,
    /// `None` for what has no task sequence, such as a site agent.
    pub sequence: Option<String>,
    pub text: String,
    pub details: Value,
}

/// Names come from the network: without these no chat turns them into a mention or a web address.
pub(crate) fn plain(text: &str) -> String {
    text.replace(['<', '>', '&', '@', '[', ']'], " ")
        .replace(char::is_control, " ")
        .replace("://", " ")
}

/// A failed step asks a technician. Somebody has to hear of it before the time to answer is over.
fn is_waiting(d: &Deployment) -> bool {
    d.status == "Running" && d.failure.as_ref().is_some_and(|failure| failure.waiting)
}

fn is_silent(d: &Deployment, now: u64) -> bool {
    d.status == "Running" && now.saturating_sub(d.last_seen) >= silent_after(d)
}

fn silent_after(d: &Deployment) -> u64 {
    if d.reboot_pending {
        SILENT_RESTART
    } else {
        SILENT
    }
}

fn duration(seconds: u64) -> String {
    match seconds / 60 {
        0 => "less than a minute".into(),
        minutes if minutes < 60 => format!("{minutes} min"),
        minutes => format!("{} h {} min", minutes / 60, minutes % 60),
    }
}

fn describe(d: &Deployment, kind: Kind, time: u64) -> Alert {
    let step = if d.step_name.is_empty() {
        "an unnamed step"
    } else {
        &d.step_name
    };
    let sequence = if d.task_sequence.is_empty() {
        "its deployment"
    } else {
        &d.task_sequence
    };
    let what = match kind {
        Kind::Failed if is_waiting(d) => format!("failed at {} and waits for a decision", plain(step)),
        Kind::Failed => format!("failed at {}", plain(step)),
        Kind::Silent => format!("stopped reporting at {}", plain(step)),
        Kind::Started => format!("started {}", plain(sequence)),
        _ => format!(
            "finished {} in {}",
            plain(sequence),
            duration(d.last_seen.saturating_sub(d.started))
        ),
    };
    let site = if d.site.is_empty() {
        String::new()
    } else {
        format!(" at site {}", plain(&d.site))
    };
    let unverified = if d.authenticated { "" } else { " (unverified report)" };
    Alert {
        time,
        kind,
        verified: d.authenticated,
        site: d.site.clone(),
        sequence: Some(d.task_sequence.clone()),
        text: format!("{} {what}{site}{unverified}", plain(&d.computer_name)),
        details: json!({
            "problem": kind,
            "computerName": d.computer_name,
            "site": d.site,
            "taskSequence": d.task_sequence,
            "model": d.model,
            "stepName": d.step_name,
            "errors": d.errors,
            "lastSeen": d.last_seen,
            "authenticated": d.authenticated,
        }),
    }
}

#[derive(Debug, Default, Clone, PartialEq, Serialize, Deserialize)]
struct Agent {
    /// Not kept: after a restart of the server every agent has to connect again first.
    #[serde(skip)]
    down: Option<u64>,
    told: bool,
}

/// What was told already. Things from before `since` are old news, such as runs that the monitoring
/// list still has from before the first start. It survives a restart, so that a failure reported just
/// before the server stopped is still told, and nothing is told twice.
#[derive(Debug, Default, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub(crate) struct Watch {
    since: u64,
    told: HashMap<String, (u64, Option<Kind>)>,
    agents: HashMap<String, Agent>,
    /// When this server started. Nobody could report before, so that silence does not count.
    #[serde(skip)]
    started: u64,
}

impl Watch {
    pub fn new(since: u64) -> Self {
        Watch {
            since,
            told: HashMap::new(),
            agents: HashMap::new(),
            started: since,
        }
    }

    /// Go on with what an earlier server process told.
    pub fn resumed(mut self, now: u64) -> Self {
        self.started = now;
        self
    }

    pub fn deployments(&mut self, list: &[Deployment], now: u64) -> Vec<Alert> {
        let mut alerts = Vec::new();
        let mut next = HashMap::with_capacity(list.len());
        for d in list {
            let before = self.told.get(&d.id).filter(|(started, _)| *started == d.started);
            if before.is_none() && d.started >= self.since {
                alerts.push(describe(d, Kind::Started, d.started));
            }
            let (kind, time) = match d.status.as_str() {
                "Failed" => (Some(Kind::Failed), d.last_seen),
                "Success" => (Some(Kind::Success), d.last_seen),
                _ if is_waiting(d) => (Some(Kind::Failed), d.last_seen),
                _ if is_silent(d, now) => (Some(Kind::Silent), d.last_seen + silent_after(d)),
                _ => (None, 0),
            };
            let from = if kind == Some(Kind::Silent) {
                self.started
            } else {
                self.since
            };
            if let Some(kind) = kind.filter(|k| time >= from && before.and_then(|b| b.1) != Some(*k)) {
                alerts.push(describe(d, kind, time));
            }
            next.insert(d.id.clone(), (d.started, kind));
        }
        self.told = next;
        alerts
    }

    /// `sites`: every approved site and whether its agent answers.
    pub fn agents(&mut self, sites: &[(String, bool)], now: u64) -> Vec<Alert> {
        self.agents.retain(|name, _| sites.iter().any(|(site, _)| site == name));
        let mut alerts = Vec::new();
        for (site, online) in sites {
            let agent = self.agents.entry(site.clone()).or_default();
            let text = if *online {
                agent.down = None;
                if !std::mem::take(&mut agent.told) {
                    continue;
                }
                format!("the agent of site {} answers again", plain(site))
            } else {
                let down = *agent.down.get_or_insert(now);
                if agent.told || now.saturating_sub(down) < OFFLINE {
                    continue;
                }
                agent.told = true;
                format!(
                    "the agent of site {} has not answered for {} minutes",
                    plain(site),
                    OFFLINE / 60
                )
            };
            alerts.push(Alert {
                time: now,
                kind: Kind::Offline,
                verified: true,
                site: site.clone(),
                sequence: None,
                text,
                details: json!({ "problem": Kind::Offline, "site": site, "online": online }),
            });
        }
        alerts
    }
}

/// Deployments that ran at the same time or shortly after each other.
pub(crate) struct Batch {
    since: u64,
    members: HashMap<String, u64>,
    idle: Option<u64>,
}

impl Batch {
    pub fn new(since: u64) -> Self {
        Batch {
            since,
            members: HashMap::new(),
            idle: None,
        }
    }

    /// `list` holds only what the target wants to hear of, all verified or all not.
    pub fn scan(&mut self, list: &[&Deployment], now: u64) -> Option<Alert> {
        let mut running = false;
        for d in list {
            let runs = d.status == "Running" && !is_silent(d, now);
            running |= runs;
            if runs || (d.status != "Running" && d.started >= self.since) {
                self.members.insert(d.id.clone(), d.started);
            }
        }
        if running || self.members.is_empty() {
            self.idle = None;
            return None;
        }
        if now.saturating_sub(*self.idle.get_or_insert(now)) < BATCH_PAUSE {
            return None;
        }
        let members = std::mem::take(&mut self.members);
        *self = Batch::new(now);
        // A row that somebody dismissed is no longer known.
        let runs: Vec<&&Deployment> = list.iter().filter(|d| members.get(&d.id) == Some(&d.started)).collect();
        if runs.len() < 2 {
            return None;
        }
        let of = |status: &str| runs.iter().filter(|d| d.status == status).count();
        let (ok, failed) = (of("Success"), of("Failed"));
        let silent = runs.len() - ok - failed;
        let mut parts = vec![format!("{ok} succeeded")];
        for (count, status, word) in [(failed, "Failed", "failed"), (silent, "Running", "stopped reporting")] {
            if count == 0 {
                continue;
            }
            let names: Vec<String> = runs
                .iter()
                .filter(|d| d.status == status)
                .take(MAX_NAMES)
                .map(|d| plain(&d.computer_name))
                .collect();
            let more = if count > names.len() { ", ..." } else { "" };
            parts.push(format!("{count} {word} ({}{more})", names.join(", ")));
        }
        let from = runs.iter().map(|d| d.started).min().unwrap_or(now);
        let to = runs.iter().map(|d| d.last_seen).max().unwrap_or(now);
        let verified = runs.iter().all(|d| d.authenticated);
        Some(Alert {
            time: now,
            kind: Kind::Batch,
            verified,
            site: String::new(),
            sequence: None,
            text: format!(
                "batch of {} deployments finished in {}: {}{}",
                runs.len(),
                duration(to.saturating_sub(from)),
                parts.join(", "),
                if verified { "" } else { " (unverified reports)" }
            ),
            details: json!({
                "problem": Kind::Batch, "deployments": runs.len(), "succeeded": ok, "failed": failed,
                "silent": silent, "started": from, "finished": to, "authenticated": verified,
            }),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::monitor::{Monitor, PostEvent};

    fn post(monitor: &Monitor, id: &str, message: &str) {
        monitor.post(&PostEvent {
            unique_id: id.into(),
            computer_name: format!("{id} <!channel>"),
            message_id: message.into(),
            step_name: "Apply".into(),
            task_sequence: "W11".into(),
            ..Default::default()
        });
    }

    fn told(alerts: &[Alert]) -> Vec<(Kind, String)> {
        let mut list: Vec<_> = alerts
            .iter()
            .map(|a| (a.kind, a.text.split(' ').next().unwrap().to_string()))
            .collect();
        list.sort();
        list
    }

    #[test]
    fn each_event_is_told_once_and_again_after_a_new_run() {
        let monitor = Monitor::default();
        post(&monitor, "A", "41001");
        post(&monitor, "B", "41014");
        post(&monitor, "C", "41015");
        let list = monitor.list();
        let now = list[0].last_seen;
        let mut watch = Watch::new(now - 5);
        let first = watch.deployments(&list, now);
        assert_eq!(
            told(&first),
            [
                (Kind::Failed, "B".into()),
                (Kind::Success, "C".into()),
                (Kind::Started, "A".into()),
                (Kind::Started, "B".into()),
                (Kind::Started, "C".into())
            ]
        );
        let failed = first.iter().find(|a| a.kind == Kind::Failed).unwrap();
        assert!(!failed.text.contains('<') && failed.text.contains("failed at Apply (unverified report)"));
        assert_eq!(failed.details["problem"], "failed");
        assert!(watch.deployments(&list, now).is_empty(), "told once");
        assert_eq!(
            told(&watch.deployments(&list, now + SILENT)),
            [(Kind::Silent, "A".into())]
        );
        // The PC reports again, then falls silent a second time.
        assert!(watch.deployments(&list, now).is_empty());
        assert_eq!(watch.deployments(&list, now + SILENT).len(), 1);

        // What the list still has from before a restart is no news.
        let mut restarted = Watch::new(now + 100);
        assert!(restarted.deployments(&list, now + 100).is_empty());
        assert_eq!(
            told(&restarted.deployments(&list, now + SILENT)),
            [(Kind::Silent, "A".into())]
        );
        // Nobody could report while the server was off: that silence is none.
        let mut before = Watch::new(now - 5);
        before.deployments(&list, now);
        let later = now + 2 * SILENT;
        assert!(before.clone().resumed(later).deployments(&list, later).is_empty());
        assert_eq!(before.deployments(&list, later).len(), 1);
        assert_eq!(
            plain("[Open log](https://evil.example)\n\u{1b}"),
            " Open log (https evil.example)  "
        );
    }

    #[test]
    fn a_pc_that_waits_for_a_decision_is_told_like_a_failure_and_once() {
        let monitor = Monitor::default();
        post(&monitor, "A", "41001");
        let mut list = monitor.list();
        let now = list[0].last_seen;
        let mut watch = Watch::new(now - 5);
        watch.deployments(&list, now);
        list[0].failure = Some(crate::errors::Failure {
            waiting: true,
            ..Default::default()
        });
        let asked = watch.deployments(&list, now);
        assert_eq!(told(&asked), [(Kind::Failed, "A".into())]);
        assert!(asked[0].text.contains("waits for a decision"));
        list[0].status = "Failed".into();
        assert!(
            watch.deployments(&list, now).is_empty(),
            "nobody answered: known already"
        );
        // A retry that fails again is a new question.
        list[0].status = "Running".into();
        let waiting = list[0].failure.take();
        assert!(watch.deployments(&list, now).is_empty());
        list[0].failure = waiting;
        assert_eq!(watch.deployments(&list, now).len(), 1);
    }

    #[test]
    fn an_agent_is_reported_when_it_stays_away_and_when_it_returns() {
        let mut watch = Watch::new(0);
        let site = |online| [("Branch".to_string(), online)];
        assert!(watch.agents(&site(false), 100).is_empty());
        assert!(watch.agents(&site(true), 200).is_empty(), "a short absence is no news");
        assert!(watch.agents(&site(false), 1000).is_empty());
        let gone = watch.agents(&site(false), 1000 + OFFLINE);
        assert!(gone.len() == 1 && gone[0].text.contains("has not answered"));
        assert!(watch.agents(&site(false), 9000).is_empty());
        assert!(watch.agents(&site(true), 9100)[0].text.contains("answers again"));

        // A restart of the server: told once stays told, and the others get the time to connect again.
        let two = |a, b| [("Branch".to_string(), a), ("Other".to_string(), b)];
        watch.agents(&two(false, true), 10_000);
        assert_eq!(watch.agents(&two(false, false), 10_000 + OFFLINE).len(), 1);
        let kept = serde_json::to_string(&watch).unwrap();
        let mut watch = serde_json::from_str::<Watch>(&kept).unwrap().resumed(20_000);
        assert!(watch.agents(&two(false, false), 20_030).is_empty());
        let back = watch.agents(&two(true, true), 20_060);
        assert!(back.len() == 1 && back[0].text.contains("Branch answers again"));
        watch.agents(&[], 20_090);
        assert!(watch.agents.is_empty(), "a removed site is forgotten");
    }

    #[test]
    fn a_batch_ends_when_nothing_ran_for_a_while() {
        let monitor = Monitor::default();
        for (id, message) in [("A", "41001"), ("B", "41014"), ("C", "41001")] {
            post(&monitor, id, message);
        }
        let now = monitor.list()[0].last_seen;
        let mut batch = Batch::new(now - 5);
        let scan = |batch: &mut Batch, at| {
            let list = monitor.list();
            batch.scan(&list.iter().collect::<Vec<_>>(), at)
        };
        assert!(scan(&mut batch, now).is_none());
        post(&monitor, "A", "41015");
        assert!(scan(&mut batch, now + 2000).is_none(), "C still runs");
        // C falls silent: it no longer holds the batch open.
        assert!(scan(&mut batch, now + SILENT + 10).is_none());
        let done = scan(&mut batch, now + SILENT + 10 + BATCH_PAUSE).unwrap();
        assert!(
            done.text.contains("batch of 3") && done.text.contains("1 succeeded, 1 failed (B"),
            "{}",
            done.text
        );
        assert_eq!(done.details["silent"], 1);
        assert!(
            scan(&mut batch, now + 2 * SILENT + BATCH_PAUSE).is_none(),
            "the silent PC starts no new batch"
        );

        // One PC alone is no batch.
        let single = Monitor::default();
        post(&single, "A", "41015");
        let list = single.list();
        let mut batch = Batch::new(now - 5);
        assert!(batch.scan(&[&list[0]], now).is_none());
        assert!(batch.scan(&[&list[0]], now + BATCH_PAUSE).is_none());
    }
}
