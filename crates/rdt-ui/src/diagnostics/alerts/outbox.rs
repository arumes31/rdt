//! What waits for one target: during quiet hours, behind the hourly limit, or for a receiver that
//! does not answer.

use std::collections::{BTreeMap, VecDeque};

use serde::{Deserialize, Serialize};
use serde_json::Value;

use super::watch::{Alert, Kind};

/// Alerts in one message.
const MAX_LISTED: usize = 20;
const MAX_HELD: usize = 1000;
const MAX_WAITING: usize = 50;
/// With the growing pause between them, about a quarter of an hour.
const MAX_TRIES: u32 = 5;
const RETRY: u64 = 30;
const HOUR: u64 = 3600;

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub(crate) struct Message {
    pub subject: String,
    /// All of it in one line, for a chat.
    pub text: String,
    pub lines: Vec<String>,
    pub alerts: Vec<Value>,
    tries: u32,
    next: u64,
}

impl Message {
    pub fn new(subject: String, text: String, lines: Vec<String>, alerts: Vec<Value>) -> Self {
        Message {
            subject,
            text,
            lines,
            alerts,
            tries: 0,
            next: 0,
        }
    }
}

/// The alerts that are not in a message yet.
#[derive(Debug, Default, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
struct Held {
    alerts: VecDeque<Alert>,
    dropped: usize,
    /// They were held back: what goes out is a summary.
    late: bool,
}

#[derive(Debug, Default, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
struct Lane {
    held: Held,
    waiting: VecDeque<Message>,
    sent: VecDeque<u64>,
}

/// Verified and unverified reports go separate ways, each with its own limit: whoever floods the
/// server with unverified ones cannot keep the others back. All of it survives a restart of the server.
#[derive(Debug, Default, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub(crate) struct Outbox {
    lanes: [Lane; 2],
}

/// The hour and minute of a time, `offset` minutes from UTC.
fn clock(time: u64, offset: i64) -> String {
    let minute = ((time / 60) as i64 + offset).rem_euclid(1440);
    format!("{:02}:{:02}", minute / 60, minute % 60)
}

fn summary(share: &str, held: Held, offset: i64) -> Message {
    let mut alerts: Vec<Alert> = held.alerts.into_iter().collect();
    let since = alerts.iter().map(|a| a.time).min().unwrap_or(0);
    let mut counts: BTreeMap<Kind, usize> = BTreeMap::new();
    for alert in &alerts {
        *counts.entry(alert.kind).or_default() += 1;
    }
    let counts: Vec<String> = counts.into_iter().map(|(kind, count)| kind.counted(count)).collect();
    let total = alerts.len() + held.dropped;
    alerts.sort_by_key(|a| (a.kind, a.time));
    let mut lines: Vec<String> = alerts
        .iter()
        .take(MAX_LISTED)
        .map(|a| format!("{} {}", clock(a.time, offset), a.text))
        .collect();
    if total > lines.len() {
        lines.push(format!("and {} more", total - lines.len()));
    }
    let subject = format!(
        "RDT {share}: {total} events since {}: {}",
        clock(since, offset),
        counts.join(", ")
    );
    Message::new(
        subject.clone(),
        format!("{subject}. {}", lines.join("; ")),
        lines,
        alerts.into_iter().take(MAX_LISTED).map(|a| a.details).collect(),
    )
}

fn single(share: &str, alerts: &[Alert]) -> Message {
    let subject = match alerts {
        [one] => format!("RDT {share}: {}", one.text),
        more => format!("RDT {share}: {} events", more.len()),
    };
    let lines: Vec<String> = alerts.iter().map(|a| a.text.clone()).collect();
    Message::new(
        subject,
        format!("RDT {share}: {}", lines.join("; ")),
        lines,
        alerts.iter().map(|a| a.details.clone()).collect(),
    )
}

impl Outbox {
    /// Alerts and messages that did not go out yet.
    pub fn len(&self) -> usize {
        self.lanes
            .iter()
            .map(|lane| lane.held.alerts.len() + lane.waiting.iter().map(|m| m.alerts.len()).sum::<usize>())
            .sum()
    }

    pub fn add(&mut self, alert: Alert) {
        let held = &mut self.lanes[usize::from(!alert.verified)].held;
        held.alerts.push_back(alert);
        if held.alerts.len() > MAX_HELD {
            held.alerts.pop_front();
            held.dropped += 1;
        }
    }

    /// Turn what is held into messages, unless it is quiet now or this hour had enough of them.
    pub fn pack(&mut self, share: &str, now: u64, quiet: bool, limit: Option<u32>, offset: i64) {
        for lane in &mut self.lanes {
            if lane.held.alerts.is_empty() {
                continue;
            }
            while lane.sent.front().is_some_and(|time| time + HOUR <= now) {
                lane.sent.pop_front();
            }
            if quiet || limit.is_some_and(|limit| lane.sent.len() >= limit as usize) {
                lane.held.late = true;
                continue;
            }
            let mut held = std::mem::take(&mut lane.held);
            let messages = if held.late || (limit.is_some() && held.alerts.len() > MAX_LISTED) {
                vec![summary(share, held, offset)]
            } else {
                held.alerts
                    .make_contiguous()
                    .chunks(MAX_LISTED)
                    .map(|part| single(share, part))
                    .collect()
            };
            if limit.is_some() {
                lane.sent.extend(messages.iter().map(|_| now));
            }
            lane.waiting.extend(messages);
            while lane.waiting.len() > MAX_WAITING {
                lane.waiting.pop_front();
                eprintln!("WARN alerts: too many messages are waiting; dropped one");
            }
        }
    }

    /// The next message to try, verified ones first, and its lane for `settle`.
    pub fn due(&self, now: u64) -> Option<(usize, &Message)> {
        self.lanes
            .iter()
            .enumerate()
            .filter_map(|(number, lane)| Some((number, lane.waiting.front()?)))
            .find(|(_, message)| message.next <= now)
    }

    /// The result of the message that `due` named. Returns whether it stays for another try.
    pub fn settle(&mut self, lane: usize, sent: bool, now: u64) -> bool {
        let lane = &mut self.lanes[lane];
        if let Some(message) = lane.waiting.front_mut().filter(|_| !sent) {
            message.tries += 1;
            if message.tries < MAX_TRIES {
                message.next = now + RETRY * 2u64.pow(message.tries);
                return true;
            }
        }
        lane.waiting.pop_front();
        false
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn alert(kind: Kind, time: u64, verified: bool) -> Alert {
        Alert {
            time,
            kind,
            verified,
            site: String::new(),
            sequence: None,
            text: format!("PC-{time} {kind:?}"),
            details: json!({ "problem": kind }),
        }
    }

    fn take(outbox: &mut Outbox, now: u64) -> Vec<Message> {
        let mut out = Vec::new();
        while let Some((lane, message)) = outbox.due(now) {
            out.push(message.clone());
            assert!(!outbox.settle(lane, true, now));
        }
        out
    }

    #[test]
    fn quiet_hours_end_with_one_summary_that_begins_with_the_failures() {
        let mut outbox = Outbox::default();
        for i in 0..30 {
            outbox.add(alert(Kind::Success, 3600 + i * 60, true));
        }
        outbox.add(alert(Kind::Failed, 7200, true));
        outbox.pack("Lab", 8000, true, Some(12), 60);
        assert!(outbox.due(8000).is_none());
        assert_eq!(outbox.len(), 31);
        // A restart in the night loses nothing.
        let saved = serde_json::to_string(&outbox).unwrap();
        let mut outbox: Outbox = serde_json::from_str(&saved).unwrap();
        outbox.pack("Lab", 9000, false, Some(12), 60);
        let sent = take(&mut outbox, 9000);
        assert_eq!(sent.len(), 1);
        assert_eq!(
            sent[0].subject,
            "RDT Lab: 31 events since 02:00: 1 failed, 30 succeeded"
        );
        assert_eq!(sent[0].lines[0], "03:00 PC-7200 Failed");
        assert_eq!(sent[0].lines.last().unwrap(), "and 11 more");
        assert_eq!((sent[0].alerts.len(), outbox.len()), (20, 0));
    }

    #[test]
    fn a_flood_becomes_a_summary_and_unverified_reports_use_up_only_their_own_limit() {
        let mut outbox = Outbox::default();
        for now in 0..10 {
            outbox.add(alert(Kind::Started, now, false));
            outbox.pack("Lab", now, false, Some(3), 0);
        }
        assert_eq!(take(&mut outbox, 10).len(), 3);
        outbox.add(alert(Kind::Failed, 11, true));
        outbox.pack("Lab", 11, false, Some(3), 0);
        let sent = take(&mut outbox, 11);
        assert_eq!(
            sent.iter().map(|m| m.subject.as_str()).collect::<Vec<_>>(),
            ["RDT Lab: PC-11 Failed"]
        );
        outbox.pack("Lab", 3600, false, Some(3), 0);
        let sent = take(&mut outbox, 3600);
        assert!(sent.len() == 1 && sent[0].subject.contains("7 events"), "{sent:?}");
        // The webhook of RDT_WEBHOOK_URL has no limit: every alert is in one of its messages.
        for i in 0..45 {
            outbox.add(alert(Kind::Failed, i, true));
        }
        outbox.pack("Lab", 4000, false, None, 0);
        let sizes: Vec<usize> = take(&mut outbox, 4000).iter().map(|m| m.alerts.len()).collect();
        assert_eq!(sizes, [20, 20, 5]);
    }

    #[test]
    fn a_receiver_that_does_not_answer_gets_five_tries() {
        let mut outbox = Outbox::default();
        outbox.add(alert(Kind::Failed, 1, true));
        outbox.pack("Lab", 0, false, None, 0);
        let mut now = 0;
        for _ in 1..MAX_TRIES {
            let (lane, _) = outbox.due(now).unwrap();
            assert!(outbox.settle(lane, false, now));
            assert!(outbox.due(now).is_none(), "not again at once");
            now += 2000;
        }
        assert!(!outbox.settle(0, false, now));
        assert!(outbox.due(now + 9000).is_none());
    }

    #[test]
    fn a_slow_send_settles_its_own_message() {
        let mut outbox = Outbox::default();
        outbox.add(alert(Kind::Failed, 1, true));
        outbox.pack("Lab", 0, false, None, 0);
        assert!(outbox.settle(0, false, 0));
        outbox.add(alert(Kind::Started, 2, false));
        outbox.pack("Lab", 55, false, None, 0);
        let (lane, message) = outbox.due(55).unwrap();
        assert!(message.subject.contains("Started"));
        // Meanwhile the next try of the verified one is due.
        assert!(!outbox.settle(lane, true, 62));
        let left: Vec<String> = take(&mut outbox, 62).into_iter().map(|m| m.subject).collect();
        assert_eq!(left, ["RDT Lab: PC-1 Failed"]);
    }
}
