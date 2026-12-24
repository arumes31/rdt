//! The log of a run, cut into its steps, for the log viewer in the browser.

use axum::extract::{Path, State};
use axum::http::StatusCode;
use axum::Json;
use serde::Serialize;
use serde_json::{json, Value};

use crate::{finish, ApiError, AppState};

/// The engine writes it when a step begins. Engines before 2027 only name a step at its end.
const BEGIN: &str = "step: ";

#[derive(Debug, Default, Serialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub(crate) struct Step {
    pub name: String,
    pub group: String,
    /// `done`, `failed`, `skipped` ... as the engine reports it, empty when it does not.
    pub status: String,
    pub seconds: Option<u64>,
    /// Lines from 0, `last` included. `None` when the log says nothing about it.
    pub first: Option<usize>,
    pub last: Option<usize>,
    pub warnings: usize,
    pub errors: usize,
}

#[derive(Debug, Serialize)]
pub(crate) struct Log {
    /// One letter for each line: e, w, i or d. A line without a level belongs to the one before it.
    pub levels: String,
    pub steps: Vec<Step>,
}

/// Level and message of `2026-12-18 10:00:00 [INFO] text`.
fn split(line: &str) -> Option<(char, &str)> {
    let rest = line.get(19..)?.strip_prefix(" [")?;
    if !line.as_bytes()[..4].iter().all(u8::is_ascii_digit) {
        return None;
    }
    let (level, message) = rest.split_once("] ")?;
    let letter = match level {
        "ERROR" => 'e',
        "WARN" => 'w',
        "DEBUG" => 'd',
        "INFO" => 'i',
        _ => return None,
    };
    Some((letter, message))
}

/// The step a line ends, in logs without `BEGIN`.
fn ended(message: &str) -> Option<&str> {
    ["failed: ", "continueOnError: "]
        .iter()
        .find_map(|start| {
            message
                .strip_prefix(start)?
                .rsplit_once(" exited ")
                .map(|(name, _)| name)
        })
        .or_else(|| message.strip_prefix("reboot required after: "))
}

pub(crate) fn parse(log: &str, summary: &Value) -> Log {
    let mut steps: Vec<Step> = summary["Steps"]
        .as_array()
        .into_iter()
        .flatten()
        .map(|step| {
            let text = |name: &str| step[name].as_str().unwrap_or_default().to_string();
            Step {
                name: text("Name"),
                group: text("Group"),
                status: text("Status"),
                seconds: step["Seconds"].as_u64(),
                ..Default::default()
            }
        })
        .collect();
    let begins = log
        .split('\n')
        .any(|line| split(line).is_some_and(|(_, message)| message.starts_with(BEGIN)));
    let mut levels = String::with_capacity(log.len() / 60);
    let mut level = 'i';
    let mut current: Option<usize> = None;
    // Where the step before ended, for logs that only name the end.
    let mut from = 0;
    for (number, line) in log.split('\n').enumerate() {
        let parsed = split(line);
        if let Some((letter, message)) = parsed {
            level = letter;
            if let Some(name) = message.strip_prefix(BEGIN).filter(|_| begins) {
                let name = name.trim_end();
                // Names can repeat: the next one of that name after the last. A step that runs again after a
                // restart is the same step.
                let after = current.map_or(0, |at| at + 1);
                let found = match current.filter(|at| steps[*at].name == name) {
                    Some(at) if !steps[after..].iter().any(|s| s.name == name) => Some(at),
                    _ => (after..steps.len()).chain(0..after).find(|at| steps[*at].name == name),
                };
                let at = found.unwrap_or_else(|| {
                    steps.push(Step {
                        name: name.to_string(),
                        ..Default::default()
                    });
                    steps.len() - 1
                });
                steps[at].first.get_or_insert(number);
                current = Some(at);
            }
        }
        levels.push(level);
        if begins {
            if let Some(at) = current {
                steps[at].last = Some(number);
                // Only the line itself counts, not what it goes on with.
                match parsed.map(|(letter, _)| letter) {
                    Some('e') => steps[at].errors += 1,
                    Some('w') => steps[at].warnings += 1,
                    _ => {}
                }
            }
        } else if let Some(name) = parsed.and_then(|(_, message)| ended(message)) {
            if let Some(step) = steps.iter_mut().find(|s| s.first.is_none() && s.name == name) {
                (step.first, step.last) = (Some(from), Some(number));
                from = number + 1;
            }
        }
    }
    if !begins {
        let kinds: Vec<Option<char>> = log.split('\n').map(|line| split(line).map(|(kind, _)| kind)).collect();
        for step in &mut steps {
            if let (Some(first), Some(last)) = (step.first, step.last) {
                let count = |kind| kinds[first..=last].iter().filter(|k| **k == Some(kind)).count();
                (step.errors, step.warnings) = (count('e'), count('w'));
            }
        }
    }
    Log { levels, steps }
}

pub(crate) async fn details(State(state): State<AppState>, Path(id): Path<String>) -> Result<Json<Value>, ApiError> {
    let (mut stored, log) = finish::load(&state, id.clone(), None)
        .await
        .ok_or_else(|| ApiError::new(StatusCode::NOT_FOUND, "this run is no longer kept"))?;
    crate::blocking(move || {
        let parsed = parse(&log, &stored.summary);
        if stored.summary["Hardware"].is_object() {
            stored.summary["Hardware"] = super::hardware::clean(&stored.summary["Hardware"]);
        }
        Ok(Json(json!({
            "id": id,
            "received": stored.received,
            "summary": stored.summary,
            "log": log,
            "levels": parsed.levels,
            "steps": parsed.steps,
        })))
    })
    .await
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::diagnostics::tests::{call, state, upload};

    const HEAD: &str = "2026-12-18 10:00:00";

    #[test]
    fn a_log_is_cut_at_the_begin_of_its_steps() {
        let summary = json!({ "Steps": [
            { "Name": "Gather", "Group": "A", "Status": "done", "Seconds": 3 },
            { "Name": "Apply", "Status": "done" },
            { "Name": "Gather", "Group": "B", "Status": "failed" },
            { "Name": "Never", "Status": "pending" },
        ] });
        let log = format!(
            "{HEAD} [INFO] start\n{HEAD} [INFO] step: Gather\n{HEAD} [WARN] w\n{HEAD} [INFO] step: Apply\n\
             {HEAD} [ERROR] e1\n  at line 2\n{HEAD} [INFO] step: Apply\n{HEAD} [INFO] step: Gather\r\n{HEAD} [ERROR] e2\n"
        );
        let parsed = parse(&log, &summary);
        assert_eq!(parsed.levels, "iiwieeiiee");
        let spans: Vec<_> = parsed
            .steps
            .iter()
            .map(|s| (s.first, s.last, s.warnings, s.errors))
            .collect();
        assert_eq!(
            spans,
            [
                (Some(1), Some(2), 1, 0),
                (Some(3), Some(6), 0, 1),
                (Some(7), Some(9), 0, 1),
                (None, None, 0, 0)
            ]
        );
        assert_eq!(
            (parsed.steps[0].group.as_str(), parsed.steps[0].seconds),
            ("A", Some(3))
        );
        // Without a summary the log names the steps.
        assert_eq!(parse(&log, &Value::Null).steps.len(), 2);
    }

    #[test]
    fn a_log_of_an_older_engine_is_cut_where_steps_failed() {
        let summary = json!({ "Steps": [{ "Name": "A" }, { "Name": "B" }] });
        let log = format!(
            "{HEAD} [INFO] x\n{HEAD} [WARN] continueOnError: A exited 5\n{HEAD} [ERROR] y\n{HEAD} [ERROR] failed: B exited 1"
        );
        let steps = parse(&log, &summary).steps;
        assert_eq!(
            (steps[0].first, steps[0].last, steps[0].warnings),
            (Some(0), Some(1), 1)
        );
        assert_eq!((steps[1].first, steps[1].last, steps[1].errors), (Some(2), Some(3), 2));
        assert_eq!(parse("", &Value::Null).levels, "i");
        assert_eq!(parse("ü[INFO] no level at all, just text", &Value::Null).levels, "i");
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn the_viewer_gets_log_and_steps() {
        let (_dir, state) = state();
        let id = upload(&state, json!({ "UniqueId": "{1}", "Result": "Failed" }), "a\nb").await;
        let path = format!("/api/finish/{id}/details");
        let (status, run) = call(&state, "GET", &path, "tech", &Value::Null).await;
        assert_eq!(
            (status, &run["log"], &run["levels"], &run["summary"]["UniqueId"]),
            (200, &json!("a\nb"), &json!("ii"), &json!("{1}"))
        );
        for bad in ["0".repeat(32), "..".into()] {
            let path = format!("/api/finish/{bad}/details");
            assert_eq!(call(&state, "GET", &path, "admin", &Value::Null).await.0, 404);
        }
    }
}
