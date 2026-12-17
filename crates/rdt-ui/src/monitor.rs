//! Deployment monitoring (legacy `MDTMonitorEvent` service replacement).
//!
//! Targets report progress with the protocol: `GET
//! /MDTMonitorEvent/PostEvent?uniqueID=..&computerName=..&messageID=..`.
//! RDT's engine sends the same request when `EventService` is set, so
//! `EventService=http://<rdt-server>:<port>` works for both.
//!
//! shortcut: deployments live in memory (lost on restart, capped at
//! [`MAX_DEPLOYMENTS`]); persist them if history must survive restarts.

use std::collections::{HashMap, VecDeque};
use std::sync::Mutex;
use std::time::{SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};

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
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Event {
    pub time: u64,
    pub message_id: u32,
    pub severity: u32,
    pub message: String,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Deployment {
    pub id: String,
    pub computer_name: String,
    pub mac_address: String,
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
}

#[derive(Default)]
pub struct Monitor {
    deployments: Mutex<HashMap<String, Deployment>>,
}

fn clip(text: &str) -> String {
    text.chars().take(MAX_TEXT).collect()
}

fn now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

impl Monitor {
    /// Record one event; returns false when it cannot be attributed to a
    /// deployment (no uniqueID or computer name).
    pub fn post(&self, event: &PostEvent) -> bool {
        let id = if event.unique_id.trim().is_empty() {
            event.computer_name.trim()
        } else {
            event.unique_id.trim()
        };
        if id.is_empty() {
            return false;
        }
        let id = clip(id);
        let time = now();
        let message_id = event.message_id.trim().parse().unwrap_or(0);
        let severity = event.severity.trim().parse().unwrap_or(1);
        let mut map = self.deployments.lock().unwrap_or_else(|e| e.into_inner());
        if !map.contains_key(&id) && map.len() >= MAX_DEPLOYMENTS {
            // Make room by forgetting the deployment heard from longest ago.
            if let Some(oldest) = map.values().min_by_key(|d| d.last_seen).map(|d| d.id.clone()) {
                map.remove(&oldest);
            }
        }
        let entry = map.entry(id.clone()).or_insert_with(|| Deployment {
            id,
            computer_name: String::new(),
            mac_address: String::new(),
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
        });
        entry.last_seen = time;
        if !event.computer_name.trim().is_empty() {
            entry.computer_name = clip(event.computer_name.trim());
        }
        if !event.mac_address.trim().is_empty() {
            entry.mac_address = clip(event.mac_address.trim());
        }
        if !event.step_name.trim().is_empty() {
            entry.step_name = clip(event.step_name.trim());
        }
        if let (Ok(current), Ok(total)) = (
            event.current_step.trim().parse::<u32>(),
            event.total_steps.trim().parse::<u32>(),
        ) {
            if total > 0 {
                entry.current_step = current.min(total);
                entry.total_steps = total;
                entry.percent = entry.current_step * 100 / total;
            }
        }
        match severity {
            2 => entry.warnings += 1,
            3 => entry.errors += 1,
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
        true
    }

    /// Deployments, most recently heard from first.
    pub fn list(&self) -> Vec<Deployment> {
        let map = self.deployments.lock().unwrap_or_else(|e| e.into_inner());
        let mut list: Vec<Deployment> = map.values().cloned().collect();
        list.sort_by_key(|d| std::cmp::Reverse(d.last_seen));
        list
    }

    pub fn remove(&self, id: &str) -> bool {
        let mut map = self.deployments.lock().unwrap_or_else(|e| e.into_inner());
        map.remove(id).is_some()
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
    fn tracks_progress_and_completion() {
        let m = Monitor::default();
        assert!(m.post(&event("a", "41001", "5", "20")));
        let d = &m.list()[0];
        assert_eq!((d.percent, d.status.as_str()), (25, "Running"));
        assert!(m.post(&event("a", "41015", "", "")));
        let d = &m.list()[0];
        assert_eq!((d.percent, d.status.as_str(), d.events.len()), (100, "Success", 2));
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
