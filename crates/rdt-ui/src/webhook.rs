//! Failure webhook (`RDT_WEBHOOK_URL`): one JSON message when deployments fail or fall silent.
//! `text` is what Slack, Mattermost and Teams workflows show; `alerts` carries the details.

use std::collections::{HashMap, VecDeque};
use std::time::Duration;

use axum::extract::State;
use axum::http::StatusCode;
use serde_json::{json, Value};

use crate::monitor::{self, Deployment};
use crate::{blocking, ApiError, AppState};

const SCAN: Duration = Duration::from_secs(30);
/// A PC reports when a step starts and not while it runs, and an installer may take 60 minutes.
const SILENT: u64 = 65 * 60;
/// No step runs during a restart, so that one is noticed sooner.
const SILENT_RESTART: u64 = 20 * 60;
/// With the growing pause between them, about a quarter of an hour.
const MAX_TRIES: u32 = 5;
/// Deployments in one message; more of them get further messages.
const MAX_LISTED: usize = 20;
/// Messages that wait for a receiver that does not answer: room for every deployment on the list.
const MAX_WAITING: usize = monitor::MAX_DEPLOYMENTS / MAX_LISTED;

/// An https URL that also survives a `.env` file unquoted. The address holds a secret, so http only
/// goes to a receiver on this computer.
pub(crate) fn valid_url(url: &str) -> bool {
    url.len() <= 2048
        && url.bytes().all(|b| b.is_ascii_graphic() && !b"\"'`\\$#".contains(&b))
        && url
            .parse::<ureq::http::Uri>()
            .is_ok_and(|uri| match (uri.scheme_str(), uri.host()) {
                (Some("https"), Some(host)) => !host.is_empty(),
                (Some("http"), Some(host)) => crate::is_loopback_host(host),
                _ => false,
            })
}

/// The address without its secret path.
pub(crate) fn host(url: &str) -> String {
    url.parse::<ureq::http::Uri>()
        .ok()
        .and_then(|uri| uri.host().map(str::to_string))
        .unwrap_or_default()
}

fn problem(d: &Deployment, now: u64) -> Option<&'static str> {
    let limit = if d.reboot_pending { SILENT_RESTART } else { SILENT };
    match d.status.as_str() {
        "Failed" => Some("failed"),
        // The PC asks a technician. Somebody has to hear of it before the time to answer is over.
        "Running" if d.failure.as_ref().is_some_and(|f| f.waiting) => Some("failed"),
        "Running" if now.saturating_sub(d.last_seen) >= limit => Some("silent"),
        _ => None,
    }
}

/// Deployments with a problem nobody was told about yet, and the set to remember once they were.
fn news<'a>(
    list: &'a [Deployment],
    told: &HashMap<String, String>,
    now: u64,
) -> (Vec<(&'a Deployment, &'static str)>, HashMap<String, String>) {
    let mut next = HashMap::new();
    let mut fresh = Vec::new();
    for d in list {
        let Some(problem) = problem(d, now) else { continue };
        let key = format!("{problem} {}", d.started);
        if told.get(&d.id) != Some(&key) {
            fresh.push((d, problem));
        }
        next.insert(d.id.clone(), key);
    }
    (fresh, next)
}

/// Names come from the network: without these no chat turns them into a mention or a web address.
fn plain(text: &str) -> String {
    text.replace(['<', '>', '&', '@', '[', ']', '\r', '\n'], " ")
        .replace("://", " ")
}

fn message(share: &str, fresh: &[(&Deployment, &'static str)]) -> Value {
    let lines: Vec<String> = fresh
        .iter()
        .map(|(d, problem)| {
            let what = if *problem == "failed" {
                "failed"
            } else {
                "stopped reporting"
            };
            let step = if d.step_name.is_empty() {
                "an unnamed step"
            } else {
                &d.step_name
            };
            let unverified = if d.authenticated { "" } else { " (unverified report)" };
            format!("{} {what} at {}{unverified}", plain(&d.computer_name), plain(step))
        })
        .collect();
    json!({
        "text": format!("RDT {}: {}", plain(share), lines.join("; ")),
        "alerts": fresh.iter().map(|(d, problem)| json!({
            "problem": problem,
            "computerName": d.computer_name,
            "taskSequence": d.task_sequence,
            "model": d.model,
            "stepName": d.step_name,
            "errors": d.errors,
            "lastSeen": d.last_seen,
            "authenticated": d.authenticated,
        })).collect::<Vec<_>>(),
    })
}

/// A message keeps its text while it waits: the PC may have started its next run by then.
struct Waiting {
    verified: bool,
    tries: u32,
    body: Value,
}

/// Anybody can send unverified reports: they get messages of their own, and make room first.
fn queue(waiting: &mut VecDeque<Waiting>, share: &str, fresh: Vec<(&Deployment, &'static str)>) {
    let (verified, other): (Vec<_>, Vec<_>) = fresh.into_iter().partition(|(d, _)| d.authenticated);
    for (verified, part) in [(true, verified), (false, other)] {
        waiting.extend(part.chunks(MAX_LISTED).map(|part| Waiting {
            verified,
            tries: 0,
            body: message(share, part),
        }));
    }
    while waiting.len() > MAX_WAITING {
        waiting.remove(waiting.iter().position(|m| !m.verified).unwrap_or(0));
        eprintln!("WARN webhook: too many messages are waiting; dropped one");
    }
}

fn send(url: &str, body: &Value) -> Result<(), String> {
    // The URL is a secret: errors name its host only.
    let response = ureq::post(url)
        .config()
        .max_redirects(0)
        .timeout_global(Some(Duration::from_secs(10)))
        .http_status_as_error(false)
        .build()
        .header("Content-Type", "application/json")
        .send(body.to_string())
        .map_err(|error| match error {
            ureq::Error::Timeout(_) => format!("{} did not answer in 10 seconds", host(url)),
            _ => format!("cannot reach {}", host(url)),
        })?;
    if response.status().is_success() {
        Ok(())
    } else {
        Err(format!("{} answered {}", host(url), response.status()))
    }
}

/// The name an operator knows the share by.
fn share_name(state: &AppState) -> String {
    crate::shares::short_name(&state.share.display_root())
}

pub(crate) fn spawn(state: AppState) {
    let Some(url) = state.webhook.clone().filter(|url| valid_url(url)) else {
        return;
    };
    tokio::spawn(async move {
        // What the monitoring list still has from before a restart was told then.
        let mut told = news(&state.monitor.list(), &HashMap::new(), monitor::now()).1;
        let mut waiting = VecDeque::new();
        loop {
            let tries = waiting.front().map_or(0, |m: &Waiting| m.tries);
            tokio::time::sleep(SCAN * 2u32.pow(tries)).await;
            let list = state.monitor.list();
            let (fresh, next) = news(&list, &told, monitor::now());
            told = next;
            queue(&mut waiting, &share_name(&state), fresh);
            while let Some(first) = waiting.front_mut() {
                let (url, body) = (url.clone(), first.body.clone());
                let sent = tokio::task::spawn_blocking(move || send(&url, &body)).await;
                if let Err(error) = sent.unwrap_or_else(|e| Err(e.to_string())) {
                    first.tries += 1;
                    if first.tries < MAX_TRIES {
                        eprintln!("WARN webhook: {error}; trying again");
                        break;
                    }
                    eprintln!("WARN webhook: {error}; gave up on a message");
                }
                waiting.pop_front();
            }
        }
    });
}

pub(crate) async fn test(State(state): State<AppState>) -> Result<StatusCode, ApiError> {
    let url = state.webhook.clone().filter(|url| valid_url(url)).ok_or_else(|| {
        ApiError::new(
            StatusCode::CONFLICT,
            "no webhook is active: set RDT_WEBHOOK_URL and restart the server",
        )
    })?;
    let body = json!({ "text": format!("RDT {}: test message", plain(&share_name(&state))), "alerts": [] });
    blocking(move || send(&url, &body).map_err(|e| ApiError::new(StatusCode::BAD_GATEWAY, e))).await?;
    Ok(StatusCode::NO_CONTENT)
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
            ..Default::default()
        });
    }

    #[test]
    fn reports_each_problem_once_and_again_after_a_new_run() {
        let monitor = Monitor::default();
        post(&monitor, "A", "41001");
        post(&monitor, "B", "41014");
        let list = monitor.list();
        let now = list[0].last_seen;
        let (fresh, told) = news(&list, &HashMap::new(), now);
        assert_eq!(
            fresh.iter().map(|(d, p)| (d.id.as_str(), *p)).collect::<Vec<_>>(),
            [("B", "failed")]
        );
        assert!(news(&list, &told, now).0.is_empty(), "told once");
        let (fresh, told) = news(&list, &told, now + SILENT);
        assert_eq!(
            fresh.iter().map(|(d, p)| (d.id.as_str(), *p)).collect::<Vec<_>>(),
            [("A", "silent")]
        );
        // The PC reports again, then falls silent a second time.
        let (fresh, told) = news(&list, &told, now);
        assert!(fresh.is_empty());
        assert_eq!(news(&list, &told, now + SILENT).0.len(), 1);
        let body = message("Lab", &[(&list[0], "failed")]);
        assert!(!body["text"].as_str().unwrap().contains('<'), "{body}");
        assert!(body["text"].as_str().unwrap().contains("unverified"));
        assert_eq!(
            plain("[Open log](https://evil.example)"),
            " Open log (https evil.example)"
        );
    }

    #[test]
    fn unverified_reports_make_room_for_verified_ones() {
        let monitor = Monitor::default();
        post(&monitor, "A", "41014");
        let mut list = monitor.list();
        let other = list[0].clone();
        list[0].authenticated = true;
        let mut waiting = VecDeque::new();
        queue(&mut waiting, "Lab", vec![(&other, "failed"); MAX_LISTED * MAX_WAITING]);
        assert_eq!(waiting.len(), MAX_WAITING);
        queue(&mut waiting, "Lab", vec![(&other, "failed"), (&list[0], "failed")]);
        assert_eq!(waiting.len(), MAX_WAITING);
        let verified: Vec<_> = waiting.iter().filter(|m| m.verified).collect();
        assert_eq!(verified.len(), 1);
        assert_eq!(verified[0].body["alerts"].as_array().unwrap().len(), 1);
    }

    #[test]
    fn only_plain_http_urls_are_accepted() {
        assert!(valid_url("https://hooks.example.com/services/T0/B0/x?sig=a%2Fb&v=1"));
        assert!(valid_url("http://127.0.0.1:9000/hook"));
        for bad in [
            "",
            "ftp://x/y",
            "http://hooks.example.com/x",
            "https://",
            "hooks.example.com/x",
            "https://x/a b",
            "https://x/$HOME",
            "https://x/#a",
        ] {
            assert!(!valid_url(bad), "{bad}");
        }
        assert_eq!(host("https://hooks.example.com/services/secret"), "hooks.example.com");
    }

    #[test]
    fn sends_json_and_treats_other_answers_as_failures() {
        use std::io::{Read, Write};
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("http://{}/hook/secret", listener.local_addr().unwrap());
        let server = std::thread::spawn(move || {
            let mut seen = Vec::new();
            for answer in ["204 No Content", "302 Found\r\nLocation: http://127.0.0.1:1/"] {
                let (mut stream, _) = listener.accept().unwrap();
                let mut text = String::new();
                let mut buffer = [0; 4096];
                while !text.contains("\"text\"") {
                    let read = stream.read(&mut buffer).unwrap();
                    text.push_str(&String::from_utf8_lossy(&buffer[..read]));
                }
                seen.push(text);
                write!(
                    stream,
                    "HTTP/1.1 {answer}\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
                )
                .unwrap();
            }
            seen
        });
        let body = json!({ "text": "hello" });
        assert_eq!(send(&url, &body), Ok(()));
        let error = send(&url, &body).unwrap_err();
        assert!(error.contains("302") && !error.contains("secret"), "{error}");
        assert!(server.join().unwrap()[0].contains("{\"text\":\"hello\"}"));
    }
}
