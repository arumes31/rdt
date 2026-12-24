//! Deployment monitoring (legacy `MDTMonitorEvent` service replacement).
//!
//! Targets report progress with the protocol: `GET
//! /MDTMonitorEvent/PostEvent?uniqueID=..&computerName=..&messageID=..`.
//! RDT's engine sends the same request when `EventService` is set, so
//! `EventService=http://<rdt-server>:<port>` works for both.
//!
//! Deployments live in memory, at most [`MAX_DEPLOYMENTS`]. `history` keeps a copy on disk when it is on.

use std::collections::{HashMap, HashSet, VecDeque};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, OnceLock};

pub(crate) use rdt_share::time::now;
use serde::{Deserialize, Serialize};
use tokio::sync::watch;

use crate::history::History;

pub const MAX_DEPLOYMENTS: usize = 1000;
const MAX_EVENTS: usize = 50;
const MAX_TEXT: usize = 512;

/// Query of a legacy `PostEvent` call; every field is optional on the wire.
#[derive(Debug, Default, Deserialize)]
#[serde(default)]
pub struct PostEvent {
    #[serde(rename = "uniqueID")]
    pub unique_id: String,
    #[serde(rename = "computerName")]
    pub computer_name: String,
    #[serde(rename = "messageID")]
    pub message_id: String,
    pub severity: String,
    #[serde(rename = "stepName")]
    pub step_name: String,
    #[serde(rename = "currentStep")]
    pub current_step: String,
    #[serde(rename = "totalSteps")]
    pub total_steps: String,
    pub message: String,
    #[serde(rename = "macAddress")]
    pub mac_address: String,
    /// ID of the task sequence. Engines before 2026-12 send neither this nor the model.
    #[serde(rename = "taskSequence")]
    pub task_sequence: String,
    pub model: String,
    /// With 41014 and 41019: the code the failed step got, and from which program.
    #[serde(rename = "errorCode")]
    pub error_code: String,
    #[serde(rename = "errorSource")]
    pub error_source: String,
    /// With 41014 and 41015: `YES` when a technician can finish the deployment later at the PC.
    #[serde(rename = "canFinish")]
    pub can_finish: String,
}

impl PostEvent {
    pub(crate) fn can_finish(&self) -> bool {
        self.can_finish.eq_ignore_ascii_case("YES")
    }

    /// The deployment it speaks for: the one the monitor files it under.
    pub(crate) fn id(&self) -> &str {
        match self.unique_id.trim() {
            "" => self.computer_name.trim(),
            id => id,
        }
    }
}

#[derive(Debug, Default, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct Event {
    pub time: u64,
    pub message_id: u32,
    pub severity: u32,
    pub message: String,
}

#[derive(Debug, Default, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct Deployment {
    pub authenticated: bool,
    pub step_started: u64,
    pub reboot_pending: bool,
    pub id: String,
    pub computer_name: String,
    pub mac_address: String,
    pub task_sequence: String,
    pub model: String,
    /// Running, Success or Failed.
    pub status: String,
    pub step_name: String,
    pub current_step: u32,
    pub total_steps: u32,
    pub percent: u32,
    pub errors: u32,
    pub warnings: u32,
    pub started: u64,
    pub last_seen: u64,
    pub events: VecDeque<Event>,
    /// The site whose agent reports it, empty for the main share.
    pub site: String,
    /// Set while a failed step waits for a decision, and after the deployment failed.
    pub failure: Option<crate::errors::Failure>,
    /// It ended with failed or open steps, and a technician can go on at the PC.
    pub can_finish: bool,
    /// The change of the list that touched it last.
    #[serde(skip)]
    pub(crate) revision: u64,
}

#[derive(Default)]
pub struct Monitor {
    deployments: Mutex<HashMap<String, Deployment>>,
    /// Grows with every change. Only moved while `deployments` is locked.
    revision: watch::Sender<u64>,
    /// Finish summaries that arrived since the start.
    summaries: AtomicU64,
    closing: AtomicBool,
    history: OnceLock<Arc<History>>,
}

/// What happened since a revision.
#[derive(Debug, Default)]
pub(crate) struct Changes {
    pub revision: u64,
    pub deployments: Vec<Deployment>,
    pub removed: Vec<String>,
    pub summaries: u64,
}

fn clip(text: &str) -> String {
    text[..text.floor_char_boundary(MAX_TEXT.min(text.len()))].to_string()
}

impl Monitor {
    /// Record one event; returns false when it cannot be attributed to a
    /// deployment (no uniqueID or computer name).
    pub fn post(&self, event: &PostEvent) -> bool {
        self.record(event, false)
    }

    pub(crate) fn record(&self, event: &PostEvent, authenticated: bool) -> bool {
        self.record_from(event, authenticated, "")
    }

    pub(crate) fn record_from(&self, event: &PostEvent, authenticated: bool, site: &str) -> bool {
        let id = event.id();
        if id.is_empty() || id.len() > MAX_TEXT || id.starts_with("verified:") {
            return false;
        }
        let id = if authenticated {
            format!("verified:{id}")
        } else {
            id.to_owned()
        };
        let time = now();
        let message_id = event.message_id.trim().parse().unwrap_or(0);
        let severity = event.severity.trim().parse().unwrap_or(1);
        let mut map = self.deployments.lock().unwrap_or_else(|e| e.into_inner());
        if !map.contains_key(&id) && map.len() >= MAX_DEPLOYMENTS {
            // Make room by forgetting the deployment heard from longest ago.
            let Some(oldest) = map
                .values()
                .filter(|d| authenticated || !d.authenticated)
                .min_by_key(|d| (d.authenticated, d.last_seen))
                .map(|d| d.id.clone())
            else {
                return false;
            };
            map.remove(&oldest);
            self.keep(&oldest);
        }
        let revision = self.next_revision();
        let entry = map.entry(id.clone()).or_insert_with(|| Deployment {
            id,
            authenticated,
            step_started: time,
            reboot_pending: false,
            computer_name: String::new(),
            mac_address: String::new(),
            task_sequence: String::new(),
            model: String::new(),
            status: "Running".into(),
            step_name: String::new(),
            current_step: 0,
            total_steps: 0,
            percent: 0,
            errors: 0,
            warnings: 0,
            started: time,
            last_seen: time,
            events: VecDeque::new(),
            site: String::new(),
            failure: None,
            can_finish: false,
            revision,
        });
        entry.revision = revision;
        entry.site = site.to_owned();
        entry.last_seen = time;
        if !event.computer_name.trim().is_empty() {
            entry.computer_name = clip(event.computer_name.trim());
        }
        if !event.mac_address.trim().is_empty() {
            entry.mac_address = clip(event.mac_address.trim());
        }
        // Resumed. After its end that is a technician who finishes it later: the same deployment goes on.
        if message_id == 41018 {
            entry.status = "Running".into();
        }
        if matches!(message_id, 41001 | 41014 | 41015 | 41018) {
            entry.can_finish = event.can_finish();
        }
        // A re-imaged PC reusing its uniqueID/computerName starts a new deployment on 41001.
        if message_id == 41001 && entry.status != "Running" {
            entry.status = "Running".into();
            entry.started = time;
            entry.errors = 0;
            entry.warnings = 0;
            entry.percent = 0;
            entry.current_step = 0;
            entry.total_steps = 0;
            entry.task_sequence.clear();
            entry.model.clear();
        }
        if !event.task_sequence.trim().is_empty() {
            entry.task_sequence = clip(event.task_sequence.trim());
        }
        if !event.model.trim().is_empty() {
            entry.model = clip(event.model.trim());
        }
        // A download can report its own label within a named task sequence step.
        if message_id == 41001
            || (!event.step_name.trim().is_empty() && (message_id != 41017 || entry.step_name.is_empty()))
        {
            let step = clip(event.step_name.trim());
            if step != entry.step_name || message_id == 41001 {
                entry.step_started = time;
            }
            entry.step_name = step;
        }
        if let (Ok(current), Ok(total)) = (
            event.current_step.trim().parse::<u32>(),
            event.total_steps.trim().parse::<u32>(),
        ) {
            if total > 0 {
                entry.current_step = current.min(total);
                entry.total_steps = total;
                entry.percent = (u64::from(entry.current_step) * 100 / u64::from(total)) as u32;
            }
        }
        match severity {
            2 => entry.warnings += 1,
            3 => entry.errors += 1,
            _ => {}
        }
        if matches!(message_id, 41001 | 41014..=41016 | 41018) {
            entry.reboot_pending = message_id == 41016;
        }
        // 41019: a step failed and the PC asks a technician what to do.
        match message_id {
            41014 | 41019 => {
                let waiting = message_id == 41019;
                let known = crate::errors::explain(&event.error_source, &event.error_code).or(entry.failure.take());
                entry.failure = (waiting || known.is_some()).then(|| crate::errors::Failure {
                    waiting,
                    ..known.unwrap_or_default()
                });
            }
            41001 | 41002 | 41015 | 41016 | 41018 => entry.failure = None,
            _ => {}
        }
        // legacy: 41014 = deployment failed, 41015 = deployment completed.
        match message_id {
            41014 => entry.status = "Failed".into(),
            41015 => {
                entry.status = "Success".into();
                entry.percent = 100;
            }
            _ => {}
        }
        entry.events.push_back(Event {
            time,
            message_id,
            severity,
            message: clip(&event.message),
        });
        while entry.events.len() > MAX_EVENTS {
            entry.events.pop_front();
        }
        // Anybody can send unverified reports: they are shown, but do not count as runs.
        if authenticated && matches!(message_id, 41014 | 41015) {
            if let Some(history) = self.history.get() {
                history.ended(entry);
            }
        }
        self.keep(&entry.id);
        self.revision.send_replace(revision);
        true
    }

    /// Only while `deployments` is locked.
    fn next_revision(&self) -> u64 {
        *self.revision.borrow() + 1
    }

    fn keep(&self, id: &str) {
        if let Some(history) = self.history.get() {
            history.touch(id);
        }
    }

    /// Show what an earlier server process saw, and save every change from now on.
    pub(crate) fn attach(&self, history: Arc<History>, earlier: Vec<Deployment>) {
        let mut map = self.deployments.lock().unwrap_or_else(|e| e.into_inner());
        let revision = self.next_revision();
        for mut deployment in earlier {
            deployment.revision = revision;
            map.entry(deployment.id.clone()).or_insert(deployment);
        }
        let _ = self.history.set(history);
        self.revision.send_replace(revision);
    }

    /// Drop deployments not heard from since `time`.
    pub(crate) fn forget_before(&self, time: u64) {
        let mut map = self.deployments.lock().unwrap_or_else(|e| e.into_inner());
        let old: Vec<String> = map
            .values()
            .filter(|d| d.last_seen < time)
            .map(|d| d.id.clone())
            .collect();
        for id in &old {
            map.remove(id);
            self.keep(id);
        }
        if !old.is_empty() {
            self.revision.send_replace(self.next_revision());
        }
    }

    /// A finish summary was stored: open pages list the finished runs again.
    pub(crate) fn summary_stored(&self) {
        let _map = self.deployments.lock().unwrap_or_else(|e| e.into_inner());
        self.summaries.fetch_add(1, Ordering::Relaxed);
        self.revision.send_replace(self.next_revision());
    }

    pub(crate) fn watch(&self) -> watch::Receiver<u64> {
        self.revision.subscribe()
    }

    /// The server stops: open live views end, or it would wait for them.
    pub(crate) fn close(&self) {
        let _map = self.deployments.lock().unwrap_or_else(|e| e.into_inner());
        self.closing.store(true, Ordering::Relaxed);
        self.revision.send_replace(self.next_revision());
    }

    pub(crate) fn is_closing(&self) -> bool {
        self.closing.load(Ordering::Relaxed)
    }

    /// What changed after `revision` for somebody who knows the deployments `known`.
    pub(crate) fn changes(&self, revision: u64, known: &mut HashSet<String>) -> Changes {
        let map = self.deployments.lock().unwrap_or_else(|e| e.into_inner());
        let changes = Changes {
            revision: *self.revision.borrow(),
            deployments: map.values().filter(|d| d.revision > revision).cloned().collect(),
            removed: known.iter().filter(|id| !map.contains_key(*id)).cloned().collect(),
            summaries: self.summaries.load(Ordering::Relaxed),
        };
        *known = map.keys().cloned().collect();
        changes
    }

    /// Deployments, most recently heard from first.
    pub fn list(&self) -> Vec<Deployment> {
        let map = self.deployments.lock().unwrap_or_else(|e| e.into_inner());
        let mut list: Vec<Deployment> = map.values().cloned().collect();
        list.sort_by(|a, b| b.last_seen.cmp(&a.last_seen).then_with(|| a.id.cmp(&b.id)));
        list
    }

    pub(crate) fn count(&self, status: &str) -> usize {
        let map = self.deployments.lock().unwrap_or_else(|e| e.into_inner());
        map.values().filter(|d| d.status == status).count()
    }

    pub(crate) fn get(&self, id: &str) -> Option<Deployment> {
        let map = self.deployments.lock().unwrap_or_else(|e| e.into_inner());
        map.get(id).cloned()
    }

    pub fn remove(&self, id: &str) -> bool {
        let mut map = self.deployments.lock().unwrap_or_else(|e| e.into_inner());
        let known = map.remove(id).is_some();
        if known {
            self.keep(id);
            self.revision.send_replace(self.next_revision());
        }
        known
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn event(id: &str, msg: &str, current: &str, total: &str) -> PostEvent {
        PostEvent {
            unique_id: id.into(),
            computer_name: "PC1".into(),
            message_id: msg.into(),
            severity: "1".into(),
            step_name: "Apply".into(),
            current_step: current.into(),
            total_steps: total.into(),
            ..Default::default()
        }
    }

    #[test]
    fn a_deployment_finished_later_is_the_same_one() {
        let m = Monitor::default();
        let mut stopped = event("a", "41014", "34", "48");
        stopped.can_finish = "YES".into();
        assert!(m.post(&event("a", "41001", "33", "48")) && m.post(&stopped));
        m.deployments.lock().unwrap().get_mut("a").unwrap().started = 5;
        let d = &m.list()[0];
        assert_eq!((d.status.as_str(), d.can_finish), ("Failed", true));
        assert!(m.post(&event("a", "41018", "0", "48")) && m.post(&event("a", "41001", "34", "48")));
        let d = &m.list()[0];
        assert_eq!((d.status.as_str(), d.can_finish, d.started), ("Running", false, 5));
        assert!(m.post(&event("a", "41015", "", "")));
        assert_eq!(m.list()[0].status, "Success");
        // Without the resume it is another deployment with the same ID.
        assert!(m.post(&event("a", "41001", "1", "48")));
        assert_ne!(m.list()[0].started, 5);
    }

    #[test]
    fn tracks_progress_and_completion() {
        let m = Monitor::default();
        assert!(m.post(&event("a", "41001", "5", "20")));
        let d = &m.list()[0];
        assert_eq!((d.percent, d.status.as_str()), (25, "Running"));
        assert_eq!((m.count("Running"), m.count("Failed")), (1, 0));
        assert!(m.post(&event("a", "41015", "", "")));
        let d = &m.list()[0];
        assert_eq!((d.percent, d.status.as_str(), d.events.len()), (100, "Success", 2));
    }

    #[test]
    fn a_failed_step_waits_for_a_decision_and_keeps_its_explanation() {
        let m = Monitor::default();
        let failed = |id: &str, code: &str| {
            let mut e = event("a", id, "3", "20");
            e.error_code = code.into();
            e.error_source = "dism".into();
            e
        };
        m.post(&failed("41019", "112"));
        let d = m.get("a").unwrap();
        let failure = d.failure.unwrap();
        assert_eq!((d.status.as_str(), failure.waiting), ("Running", true));
        assert_eq!(
            (failure.source.as_str(), failure.cause.as_str()),
            ("DISM", "The disk is full.")
        );
        // The technician repeats the step.
        m.post(&event("a", "41001", "3", "20"));
        assert_eq!(m.get("a").unwrap().failure, None);
        m.post(&failed("41019", "112"));
        m.post(&event("a", "41014", "", ""));
        let d = m.get("a").unwrap();
        let failure = d.failure.unwrap();
        assert_eq!(
            (d.status.as_str(), failure.waiting, failure.code.as_str()),
            ("Failed", false, "112")
        );
    }

    #[test]
    fn sequence_and_model_stay_when_a_later_report_leaves_them_out() {
        let m = Monitor::default();
        let mut first = event("a", "41001", "1", "2");
        first.task_sequence = "W11".into();
        first.model = "21ML".into();
        m.post(&first);
        m.post(&event("a", "41001", "2", "2"));
        let d = &m.list()[0];
        assert_eq!((d.task_sequence.as_str(), d.model.as_str()), ("W11", "21ML"));
    }

    #[test]
    fn update_progress_preserves_the_step() {
        let m = Monitor::default();
        m.post(&event("a", "41001", "5", "20"));
        let mut progress = event("a", "41017", "5", "20");
        progress.step_name = "Windows Update".into();
        m.post(&progress);
        assert_eq!(m.list()[0].step_name, "Apply");
    }

    #[test]
    fn resume_ends_reboot_wait_and_unnamed_steps_clear_the_old_label() {
        let m = Monitor::default();
        m.post(&event("a", "41016", "2", "3"));
        assert!(m.list()[0].reboot_pending);
        m.post(&event("a", "41018", "2", "3"));
        assert!(!m.list()[0].reboot_pending);
        let mut next = event("a", "41001", "3", "3");
        next.step_name.clear();
        m.post(&next);
        assert!(m.list()[0].step_name.is_empty());
    }

    #[test]
    fn a_new_run_forgets_the_sequence_and_model_of_the_last_one() {
        let m = Monitor::default();
        let mut first = event("a", "41001", "1", "2");
        first.task_sequence = "OLD".into();
        first.model = "Old model".into();
        m.post(&first);
        m.post(&event("a", "41014", "", ""));
        m.post(&event("a", "41001", "1", "2"));
        let list = m.list();
        assert_eq!((list[0].task_sequence.as_str(), list[0].model.as_str()), ("", ""));
    }

    #[test]
    fn changes_name_only_what_is_new_and_what_is_gone() {
        let m = Monitor::default();
        m.post(&event("a", "41001", "1", "2"));
        m.post(&event("b", "41001", "1", "2"));
        let mut known = HashSet::new();
        let all = m.changes(0, &mut known);
        assert_eq!((all.deployments.len(), known.len()), (2, 2));
        let none = m.changes(all.revision, &mut known);
        assert!(none.revision == all.revision && none.deployments.is_empty() && none.removed.is_empty());
        m.post(&event("b", "41001", "2", "2"));
        assert!(m.remove("a") && !m.remove("a"));
        let changed = m.changes(all.revision, &mut known);
        let ids: Vec<&str> = changed.deployments.iter().map(|d| d.id.as_str()).collect();
        assert_eq!((ids, changed.removed), (vec!["b"], vec!["a".to_string()]));
        m.summary_stored();
        let summary = m.changes(changed.revision, &mut known);
        assert_eq!((summary.deployments.len(), summary.summaries), (0, 1));
        m.forget_before(now() + 10);
        assert!(m.list().is_empty());
    }

    #[test]
    fn rejects_anonymous_events_and_caps_history() {
        let m = Monitor::default();
        assert!(!m.post(&PostEvent::default()));
        for _ in 0..(MAX_EVENTS + 10) {
            m.post(&event("a", "41001", "1", "2"));
        }
        assert_eq!(m.list()[0].events.len(), MAX_EVENTS);
        assert!(m.post(&event("b", "41014", "", "")));
        assert_eq!(m.list().iter().find(|d| d.id == "b").unwrap().status, "Failed");
    }
}
