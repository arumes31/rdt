//! The record of an ended deployment that the statistics are made of.

use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::monitor::Deployment;

const MAX_PARTS: usize = 500;
const MAX_NAME: usize = 200;
const DAY: u64 = 86_400;

/// A step or an application of a run.
#[derive(Debug, Default, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub(crate) struct Part {
    #[serde(rename = "n")]
    pub name: String,
    /// 0 when nobody measured it.
    #[serde(rename = "s")]
    pub seconds: u64,
    #[serde(rename = "f")]
    pub failed: bool,
}

/// One ended deployment. Names, times and numbers only: no log text, no messages, no variables.
#[derive(Debug, Default, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub(crate) struct Run {
    pub time: u64,
    pub site: String,
    pub deployment: String,
    /// When the server heard of it first. With the ID it tells the tries of one deployment apart. 0: not known.
    pub started: u64,
    /// ID of its finish summary, empty when none arrived.
    pub summary: String,
    pub computer: String,
    pub sequence: String,
    pub sequence_id: String,
    pub os: String,
    pub model: String,
    pub success: bool,
    pub seconds: u64,
    pub warnings: u64,
    pub errors: u64,
    pub failed_step: String,
    pub code: Option<i64>,
    pub steps: Vec<Part>,
    pub applications: Vec<Part>,
}

fn clip(text: &str) -> String {
    let text = text.trim();
    text[..text.floor_char_boundary(MAX_NAME.min(text.len()))].to_string()
}

impl Run {
    /// From the last report. The finish summary, which knows more, replaces it when it arrives.
    pub(crate) fn from_deployment(d: &Deployment) -> Self {
        let success = d.status == "Success";
        Run {
            time: d.last_seen,
            site: d.site.clone(),
            deployment: d.id.trim_start_matches("verified:").to_string(),
            started: d.started,
            computer: clip(&d.computer_name),
            sequence: clip(&d.task_sequence),
            sequence_id: clip(&d.task_sequence),
            model: clip(&d.model),
            success,
            seconds: d.last_seen.saturating_sub(d.started),
            warnings: d.warnings.into(),
            errors: d.errors.into(),
            failed_step: if success { String::new() } else { clip(&d.step_name) },
            ..Run::default()
        }
    }

    pub(crate) fn from_summary(id: &str, time: u64, summary: &Value, site: &str, d: Option<&Deployment>) -> Self {
        let text = |value: &Value, name: &str| value.get(name).and_then(Value::as_str).map(clip).unwrap_or_default();
        let number = |name: &str| {
            let value = summary.get(name)?;
            value.as_u64().or_else(|| value.as_str()?.trim().parse().ok())
        };
        let list = |name: &str| {
            let items = summary.get(name).and_then(Value::as_array);
            items.into_iter().flatten().take(MAX_PARTS)
        };
        let seconds = |value: &Value| value.get("Seconds").and_then(Value::as_u64).unwrap_or(0).min(DAY);
        let steps: Vec<(Part, String)> = list("Steps")
            .map(|step| {
                let state = text(step, "Status");
                let part = Part {
                    name: text(step, "Name"),
                    seconds: seconds(step),
                    failed: state == "failed",
                };
                (part, state)
            })
            .collect();
        let applications = list("Applications")
            .filter_map(|app| {
                let (name, state) = (text(app, "Name"), text(app, "Status"));
                if !matches!(state.as_str(), "done" | "failed") {
                    return None;
                }
                // Older engines time the step only. A guided sequence has one per application.
                let of_step = || {
                    let step = format!("Install {name}");
                    steps.iter().find(|(p, _)| p.name == step).map_or(0, |(p, _)| p.seconds)
                };
                Some(Part {
                    seconds: Some(seconds(app)).filter(|s| *s > 0).unwrap_or_else(of_step),
                    failed: state == "failed",
                    name,
                })
            })
            .collect();
        let success = text(summary, "Result") == "Success";
        // A safety check stops the engine without marking its step as failed: then it is the running one.
        let failed_step = ["failed", "running"]
            .iter()
            .find_map(|wanted| steps.iter().rev().find(|(_, state)| state == wanted))
            .map(|(part, _)| part.name.clone())
            .or_else(|| d.map(|d| clip(&d.step_name)))
            .filter(|_| !success)
            .unwrap_or_default();
        let or = |first: String, second: Option<&str>| {
            if first.is_empty() {
                second.map(clip).unwrap_or_default()
            } else {
                first
            }
        };
        let active = number("ActiveSeconds").filter(|s| *s > 0);
        Run {
            time,
            site: site.to_string(),
            deployment: or(text(summary, "UniqueId"), Some(id)),
            started: d.map_or(0, |d| d.started),
            summary: id.to_string(),
            computer: text(summary, "ComputerName"),
            sequence: text(summary, "TaskSequence"),
            sequence_id: or(text(summary, "TaskSequenceId"), d.map(|d| d.task_sequence.as_str())),
            os: text(summary, "OperatingSystem"),
            model: or(text(summary, "Model"), d.map(|d| d.model.as_str())),
            success,
            seconds: active.unwrap_or_else(|| steps.iter().map(|(p, _)| p.seconds).sum()),
            warnings: number("Warnings").unwrap_or(0),
            errors: number("Errors").unwrap_or(0),
            failed_step,
            code: summary.get("ExitCode").and_then(Value::as_i64).filter(|c| *c != 0),
            steps: steps
                .into_iter()
                .map(|(part, _)| part)
                .filter(|p| p.seconds > 0 || p.failed)
                .collect(),
            applications,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn a_stopped_step_counts_as_the_failed_one() {
        let steps = json!([{"Name": "Format", "Status": "done", "Seconds": 3}, {"Name": "Apply", "Status": "running"}]);
        let summary = json!({"UniqueId": "1", "Result": "Failed", "Steps": steps});
        assert_eq!(Run::from_summary("a", 1, &summary, "", None).failed_step, "Apply");
        let summary = json!({"UniqueId": "1", "Result": "Success", "Steps": steps});
        assert_eq!(Run::from_summary("a", 1, &summary, "", None).failed_step, "");
    }
}
