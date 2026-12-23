//! The page "Statistics": runs per week, how long sequences, steps and applications take, what fails
//! again and again, and from the same records how long a step usually takes.

use std::collections::{BTreeMap, BTreeSet, HashMap};

use axum::extract::{Path, Query, State};
use axum::http::{header, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::Json;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

use crate::history::History;
use crate::monitor::{now, Deployment};
use crate::run::{Part, Run};
use crate::{blocking, ApiError, AppState};

const DAY: u64 = 86_400;
const WEEK: u64 = 7 * DAY;
/// Rows of one table on the page. The CSV files have everything.
const MAX_ROWS: usize = 200;
/// Runs listed with a repeated failure.
const MAX_EXAMPLES: usize = 20;
/// The same failure this often in [`REPEAT_DAYS`] is worth a hint on the dashboard.
const REPEATED: usize = 3;
const REPEAT_DAYS: u64 = 7;

/// A step is compared with this many of its newest runs, and with nothing when there are fewer than
/// [`MIN_SAMPLES`]: the quartiles of less say little.
const SAMPLES: usize = 50;
const MIN_SAMPLES: usize = 5;
/// Short steps vary by more than their own length without meaning anything.
const MARGIN: u64 = 120;

/// The value below which the share `q` of the sorted values lies, between two of them if need be.
fn quantile(sorted: &[u64], q: f64) -> u64 {
    let Some(last) = sorted.len().checked_sub(1) else {
        return 0;
    };
    let at = q * last as f64;
    let (low, high) = (sorted[at.floor() as usize] as f64, sorted[at.ceil() as usize] as f64);
    (low + (high - low) * at.fract()).round() as u64
}

pub(crate) fn median(mut values: Vec<u64>) -> u64 {
    values.sort_unstable();
    quantile(&values, 0.5)
}

// ----- how long a step usually takes -------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct Usual {
    /// The median.
    pub seconds: u64,
    /// Longer than this is slow.
    pub limit: u64,
    pub runs: usize,
}

/// Slow is what is longer than all three: twice the median, the median and two minutes, and the third
/// quartile and three times the distance between the quartiles (Tukey's far outlier). The last one gives
/// room to steps that always vary, the first two keep steps that never vary from raising an alarm over
/// seconds. Median and quartiles do not move when one earlier run hung for hours, as a mean would.
fn usual(mut samples: Vec<u64>) -> Option<Usual> {
    if samples.len() < MIN_SAMPLES {
        return None;
    }
    samples.sort_unstable();
    let seconds = quantile(&samples, 0.5);
    let (low, high) = (quantile(&samples, 0.25), quantile(&samples, 0.75));
    Some(Usual {
        seconds,
        limit: (2 * seconds).max(seconds + MARGIN).max(high + 3 * (high - low)),
        runs: samples.len(),
    })
}

/// Reports name a sequence by its ID, summaries by its name.
struct Names(HashMap<String, String>);

impl Names {
    /// From runs that have both, the newest first.
    fn of(runs: &[Run]) -> Self {
        let mut names = HashMap::new();
        for run in runs
            .iter()
            .filter(|r| !r.sequence_id.is_empty() && !r.summary.is_empty())
        {
            names
                .entry(run.sequence_id.to_lowercase())
                .or_insert_with(|| run.sequence.clone());
        }
        Names(names)
    }

    fn by_id(&self, id: &str) -> String {
        self.0
            .get(&id.to_lowercase())
            .cloned()
            .unwrap_or_else(|| id.to_string())
    }

    fn name(&self, run: &Run) -> String {
        if run.sequence_id.is_empty() {
            run.sequence.clone()
        } else {
            self.by_id(&run.sequence_id)
        }
    }
}

/// By task sequence, model and step: the same step does other work in another sequence.
type StepKey = (String, String, String);

#[derive(Default)]
pub(crate) struct Usuals {
    names: HashMap<String, String>,
    steps: HashMap<StepKey, Usual>,
}

impl Usuals {
    /// `runs`: the newest first.
    pub(crate) fn learn(runs: &[Run]) -> Self {
        let names = Names::of(runs);
        let mut samples: HashMap<StepKey, Vec<u64>> = HashMap::new();
        for run in runs.iter().filter(|r| !r.model.is_empty()) {
            let sequence = names.name(run);
            for step in run
                .steps
                .iter()
                .filter(|s| s.seconds > 0 && !s.failed && s.name != run.failed_step)
            {
                let key = (sequence.clone(), run.model.to_lowercase(), step.name.clone());
                let list = samples.entry(key).or_default();
                if list.len() < SAMPLES {
                    list.push(step.seconds);
                }
            }
        }
        Usuals {
            steps: samples
                .into_iter()
                .filter_map(|(key, list)| Some((key, usual(list)?)))
                .collect(),
            names: names.0,
        }
    }

    /// For the running step of a deployment.
    pub(crate) fn of(&self, d: &Deployment) -> Option<Usual> {
        if d.status != "Running" || d.reboot_pending || d.step_name.is_empty() || d.model.is_empty() {
            return None;
        }
        let id = d.task_sequence.to_lowercase();
        let sequence = self.names.get(&id).unwrap_or(&d.task_sequence).clone();
        let key = (sequence, d.model.to_lowercase(), d.step_name.clone());
        self.steps.get(&key).copied()
    }
}

/// How long each application took to install, by its name in lower case: the median of the newest 20
/// successful installs, and how many those are.
pub(crate) fn install_times(runs: &[Run]) -> HashMap<String, (u64, usize)> {
    let mut samples: HashMap<String, Vec<u64>> = HashMap::new();
    for app in runs.iter().flat_map(|r| &r.applications) {
        if app.seconds > 0 && !app.failed {
            let list = samples.entry(app.name.to_lowercase()).or_default();
            if list.len() < 20 {
                list.push(app.seconds);
            }
        }
    }
    samples
        .into_iter()
        .map(|(name, list)| {
            let runs = list.len();
            (name, (median(list), runs))
        })
        .collect()
}

// ----- repeated failures ---------------------------------------------------------

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct Example {
    time: u64,
    /// Empty once the finish summary is deleted.
    summary: String,
    computer: String,
    site: String,
    sequence: String,
    model: String,
    step: String,
    code: Option<i64>,
    success: bool,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct Failure {
    /// application, step or model.
    kind: &'static str,
    name: String,
    failures: usize,
    /// Runs that had this application, step or model at all.
    runs: usize,
    computers: usize,
    last: u64,
    codes: Vec<i64>,
    models: Vec<String>,
    /// More precise entries say why these runs failed: without them it would not be in the list.
    covered: bool,
    examples: Vec<Example>,
}

/// What failed at least `least` times: an application, a step, or deployments of a model. Runs that ended
/// well count for an optional application that failed. `kept`: summaries since then still exist.
fn failures(runs: &[Run], least: usize, kept: u64) -> Vec<Failure> {
    let names = Names::of(runs);
    // From the most precise to the least precise: `covered` depends on this order.
    let mut groups: BTreeMap<(usize, &str), BTreeSet<usize>> = BTreeMap::new();
    let mut totals: HashMap<(usize, &str), usize> = HashMap::new();
    for (index, run) in runs.iter().enumerate() {
        let mut had: BTreeSet<(usize, &str)> = BTreeSet::new();
        let mut failed: BTreeSet<(usize, &str)> = BTreeSet::new();
        for app in &run.applications {
            had.insert((0, &app.name));
            if app.failed {
                failed.insert((0, &app.name));
            }
        }
        had.extend(run.steps.iter().map(|step| (1, step.name.as_str())));
        had.insert((2, &run.model));
        if !run.success {
            had.insert((1, &run.failed_step));
            failed.insert((1, &run.failed_step));
            failed.insert((2, &run.model));
        }
        for key in had {
            *totals.entry(key).or_default() += 1;
        }
        for key in failed.into_iter().filter(|(_, name)| !name.is_empty()) {
            groups.entry(key).or_default().insert(index);
        }
    }
    groups.retain(|_, members| members.len() >= least);
    let mut list: Vec<Failure> = groups
        .iter()
        .map(|((kind, name), members)| {
            let of = |index: &usize| &runs[*index];
            let codes: BTreeSet<i64> = members.iter().filter_map(|i| of(i).code).collect();
            let models: BTreeSet<&str> = members.iter().map(|i| of(i).model.as_str()).collect();
            let computers: BTreeSet<String> = members.iter().map(|i| of(i).computer.to_lowercase()).collect();
            Failure {
                kind: ["application", "step", "model"][*kind],
                name: name.to_string(),
                failures: members.len(),
                runs: totals.get(&(*kind, *name)).copied().unwrap_or(0),
                computers: computers.len(),
                last: members.iter().map(|i| of(i).time).max().unwrap_or(0),
                codes: codes.into_iter().take(10).collect(),
                models: models
                    .into_iter()
                    .filter(|m| !m.is_empty())
                    .take(10)
                    .map(str::to_string)
                    .collect(),
                covered: {
                    let precise = || groups.iter().filter(|((other, _), _)| other < kind);
                    let explained = |run: &&usize| precise().any(|(_, more)| more.contains(*run));
                    members.iter().filter(|run| !explained(run)).count() < least
                },
                examples: members
                    .iter()
                    .take(MAX_EXAMPLES)
                    .map(|i| {
                        let run = of(i);
                        Example {
                            time: run.time,
                            summary: if run.time >= kept {
                                run.summary.clone()
                            } else {
                                String::new()
                            },
                            computer: run.computer.clone(),
                            site: run.site.clone(),
                            sequence: names.name(run),
                            model: run.model.clone(),
                            step: run.failed_step.clone(),
                            code: run.code,
                            success: run.success,
                        }
                    })
                    .collect(),
            }
        })
        .collect();
    list.sort_by(|a, b| b.failures.cmp(&a.failures).then(b.last.cmp(&a.last)));
    list
}

// ----- the page --------------------------------------------------------------------

/// The Monday (UTC) of the week of `time`. The first of January 1970 was a Thursday.
fn monday(time: u64) -> u64 {
    let day = time / DAY;
    day.saturating_sub((day + 3) % 7) * DAY
}

#[derive(Default)]
struct Tally {
    runs: usize,
    failed: usize,
    seconds: Vec<u64>,
}

impl Tally {
    fn add(&mut self, failed: bool, seconds: u64) {
        self.runs += 1;
        if failed {
            self.failed += 1;
        } else if seconds > 0 {
            // A failed one ended early or ran into its time limit: neither tells how long the work takes.
            self.seconds.push(seconds);
        }
    }

    fn json(mut self) -> Value {
        self.seconds.sort_unstable();
        json!({
            "runs": self.runs,
            "failed": self.failed,
            "seconds": quantile(&self.seconds, 0.5),
            // One in ten takes longer.
            "long": quantile(&self.seconds, 0.9),
        })
    }
}

fn parts<'a>(items: impl Iterator<Item = (&'a Part, bool)>) -> Vec<Value> {
    let mut tallies: BTreeMap<&str, Tally> = BTreeMap::new();
    for (part, failed) in items.filter(|(part, _)| !part.name.is_empty()) {
        tallies.entry(&part.name).or_default().add(failed, part.seconds);
    }
    let mut rows: Vec<Value> = tallies
        .into_iter()
        .map(|(name, tally)| {
            let mut row = tally.json();
            row["name"] = name.into();
            row
        })
        .collect();
    rows.sort_by_key(|row| std::cmp::Reverse(row["seconds"].as_u64()));
    rows.truncate(MAX_ROWS);
    rows
}

fn overview(runs: &[Run], since: u64, now: u64) -> Value {
    let names = Names::of(runs);
    let mut all = Tally::default();
    let mut weeks: BTreeMap<u64, [usize; 2]> = BTreeMap::new();
    let mut sequences: BTreeMap<(String, &str), Tally> = BTreeMap::new();
    if let Some(oldest) = runs.last() {
        let mut week = monday(oldest.time.max(since));
        while week <= now {
            weeks.insert(week, [0, 0]);
            week += WEEK;
        }
    }
    for run in runs {
        all.add(!run.success, run.seconds);
        weeks.entry(monday(run.time)).or_default()[usize::from(!run.success)] += 1;
        sequences
            .entry((names.name(run), &run.model))
            .or_default()
            .add(!run.success, run.seconds);
    }
    let mut sequences: Vec<Value> = sequences
        .into_iter()
        .map(|((sequence, model), tally)| {
            let mut row = tally.json();
            row["sequence"] = sequence.into();
            row["model"] = model.into();
            row
        })
        .collect();
    sequences.sort_by_key(|row| std::cmp::Reverse(row["runs"].as_u64()));
    sequences.truncate(MAX_ROWS);
    let steps = runs.iter().flat_map(|r| {
        r.steps
            .iter()
            .map(move |s| (s, s.failed || (!r.success && s.name == r.failed_step)))
    });
    let mut totals = all.json();
    totals["weeks"] = weeks
        .into_iter()
        .map(|(start, [ok, failed])| json!({ "start": start, "ok": ok, "failed": failed }))
        .collect();
    totals["sequences"] = sequences.into();
    totals["steps"] = parts(steps).into();
    totals["applications"] = parts(runs.iter().flat_map(|r| &r.applications).map(|a| (a, a.failed))).into();
    totals
}

#[derive(Deserialize)]
pub(crate) struct Range {
    days: Option<u64>,
}

impl Range {
    /// 90 days when nothing is given, at most as far as the records go.
    fn days(&self, history: &History) -> u64 {
        self.days.unwrap_or(90).clamp(1, history.days().max(1))
    }
}

fn history(state: &AppState) -> Result<std::sync::Arc<History>, String> {
    let history = state.history.clone().map_err(|reason| reason.to_string())?;
    if history.days() == 0 {
        return Err("RDT_STATISTICS_DAYS is 0: this server keeps no records of finished deployments".into());
    }
    Ok(history)
}

fn failed(error: String) -> ApiError {
    ApiError::new(StatusCode::INTERNAL_SERVER_ERROR, error)
}

pub(crate) async fn get(State(state): State<AppState>, Query(range): Query<Range>) -> Result<Json<Value>, ApiError> {
    let history = match history(&state) {
        Ok(history) => history,
        Err(reason) => return Ok(Json(json!({ "enabled": false, "reason": reason }))),
    };
    let kept = now().saturating_sub(state.finish_days * DAY);
    blocking(move || {
        let (now, days) = (now(), range.days(&history));
        let since = now.saturating_sub(days * DAY);
        let runs = history.runs(since).map_err(failed)?;
        let mut answer = overview(&runs, since, now);
        let mut repeated = failures(&runs, 2, kept);
        repeated.truncate(MAX_ROWS);
        answer["failures"] = json!(repeated);
        answer["enabled"] = true.into();
        answer["days"] = days.into();
        answer["keepDays"] = history.days().into();
        Ok(Json(answer))
    })
    .await
}

/// For the work queue of the dashboard: what failed at least three times in seven days.
pub(crate) async fn repeated(State(state): State<AppState>) -> Result<Json<Value>, ApiError> {
    let Ok(history) = history(&state) else {
        return Ok(Json(json!([])));
    };
    let kept = now().saturating_sub(state.finish_days * DAY);
    blocking(move || {
        let runs = history.runs(now().saturating_sub(REPEAT_DAYS * DAY)).map_err(failed)?;
        let mut list = failures(&runs, REPEATED, kept);
        list.retain(|failure| !failure.covered);
        list.truncate(10);
        Ok(Json(json!(list)))
    })
    .await
}

// ----- CSV -----------------------------------------------------------------------------

/// `2026-12-23 08:15:00` in UTC, which every spreadsheet reads as a time.
fn utc(time: u64) -> String {
    let (days, rest) = (time / DAY, time % DAY);
    // Howard Hinnant's civil_from_days, with years that begin in March.
    let shifted = days + 719_468;
    let era = shifted / 146_097;
    let day_of_era = shifted % 146_097;
    let year_of_era = (day_of_era - day_of_era / 1460 + day_of_era / 36_524 - day_of_era / 146_096) / 365;
    let day_of_year = day_of_era - (365 * year_of_era + year_of_era / 4 - year_of_era / 100);
    let month = (5 * day_of_year + 2) / 153;
    let day = day_of_year - (153 * month + 2) / 5 + 1;
    let month = if month < 10 { month + 3 } else { month - 9 };
    let year = year_of_era + era * 400 + u64::from(month <= 2);
    format!(
        "{year:04}-{month:02}-{day:02} {:02}:{:02}:{:02}",
        rest / 3600,
        rest / 60 % 60,
        rest % 60
    )
}

/// A deploying PC chooses some of these values: a leading = + - @ must not become a formula.
fn cell(text: &str) -> String {
    let text = if text.starts_with(['=', '+', '-', '@', '\t', '\r']) {
        format!("'{text}")
    } else {
        text.to_string()
    };
    if text.contains([',', '"', '\r', '\n']) {
        format!("\"{}\"", text.replace('"', "\"\""))
    } else {
        text
    }
}

fn csv(runs: &[Run], details: bool) -> String {
    let names = Names::of(runs);
    let mut out = String::from("\u{feff}Time (UTC),Computer,Site,Sequence,Operating system,Model,Result");
    out.push_str(if details {
        ",Kind,Name,Seconds,Failed\r\n"
    } else {
        ",Seconds,Warnings,Errors,Failed step,Failed applications,Error code\r\n"
    });
    for run in runs {
        let start = [
            utc(run.time),
            cell(&run.computer),
            cell(&run.site),
            cell(&names.name(run)),
            cell(&run.os),
            cell(&run.model),
            (if run.success { "Success" } else { "Failed" }).to_string(),
        ]
        .join(",");
        if details {
            for (kind, list) in [("Step", &run.steps), ("Application", &run.applications)] {
                for part in list {
                    // An application nobody timed has no duration, which is not a duration of 0.
                    let seconds = Some(part.seconds).filter(|s| *s > 0).map(|s| s.to_string());
                    let failed = if part.failed { "yes" } else { "no" };
                    let seconds = seconds.unwrap_or_default();
                    out.push_str(&format!("{start},{kind},{},{seconds},{failed}\r\n", cell(&part.name)));
                }
            }
        } else {
            let failed: Vec<&str> = run
                .applications
                .iter()
                .filter(|a| a.failed)
                .map(|a| a.name.as_str())
                .collect();
            let code = run.code.map(|c| c.to_string()).unwrap_or_default();
            out.push_str(&format!(
                "{start},{},{},{},{},{},{code}\r\n",
                run.seconds,
                run.warnings,
                run.errors,
                cell(&run.failed_step),
                cell(&failed.join("; ")),
            ));
        }
    }
    out
}

/// `runs.csv` has a line for each deployment, `durations.csv` one for each step and application.
pub(crate) async fn export(
    State(state): State<AppState>,
    Path(file): Path<String>,
    Query(range): Query<Range>,
) -> Result<Response, ApiError> {
    let details = match file.as_str() {
        "runs.csv" => false,
        "durations.csv" => true,
        _ => return Err(ApiError::new(StatusCode::NOT_FOUND, "unknown API endpoint")),
    };
    let history = history(&state).map_err(|reason| ApiError::new(StatusCode::CONFLICT, reason))?;
    let text = blocking(move || {
        let since = now().saturating_sub(range.days(&history) * DAY);
        Ok(csv(&history.runs(since).map_err(failed)?, details))
    })
    .await?;
    Ok((
        [
            (header::CONTENT_TYPE, "text/csv; charset=utf-8".to_string()),
            (
                header::CONTENT_DISPOSITION,
                format!("attachment; filename=\"rdt-{file}\""),
            ),
        ],
        text,
    )
        .into_response())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn part(name: &str, seconds: u64, failed: bool) -> Part {
        Part {
            name: name.into(),
            seconds,
            failed,
        }
    }

    /// A good run of an hour, on `computer`.
    fn run(time: u64, computer: &str) -> Run {
        Run {
            time,
            summary: format!("s{time}"),
            computer: computer.into(),
            sequence: "Windows 11".into(),
            sequence_id: "W11".into(),
            model: "Model A".into(),
            success: true,
            seconds: 3600,
            steps: vec![part("Apply", 600, false)],
            ..Run::default()
        }
    }

    fn failing(time: u64, computer: &str, step: &str, code: i64) -> Run {
        Run {
            success: false,
            failed_step: step.into(),
            code: Some(code),
            seconds: 60,
            steps: vec![part("Apply", 600, false), part(step, 10, true)],
            ..run(time, computer)
        }
    }

    #[test]
    fn a_step_is_slow_past_twice_its_median_two_minutes_and_the_far_outliers() {
        assert_eq!(quantile(&[], 0.5), 0);
        assert_eq!(median(vec![4, 1, 3, 2]), 3);
        assert_eq!(quantile(&[10, 20, 30, 40, 50], 0.25), 20);
        assert_eq!(usual(vec![10; 4]), None, "four runs are not enough");
        // Always the same: twice as long. Short: two minutes more. One run that hung changes nothing.
        assert_eq!(usual(vec![600; 5]).unwrap().limit, 1200);
        assert_eq!(usual(vec![10; 5]).unwrap().limit, 130);
        assert_eq!(usual(vec![600, 600, 600, 600, 36_000]).unwrap().limit, 1200);
        // Always different, such as updates: the spread gives room.
        let varied = usual(vec![100, 400, 1000, 2000, 3000]).unwrap();
        assert_eq!((varied.seconds, varied.limit, varied.runs), (1000, 2000 + 3 * 1600, 5));
    }

    #[test]
    fn the_usual_time_is_by_sequence_model_and_step() {
        let mut runs: Vec<Run> = (0..5).map(|i| run(100 - i, "PC")).collect();
        // From before the engine sent the ID: the name tells which sequence it is.
        runs[4].sequence_id.clear();
        let usuals = Usuals::learn(&runs);
        let mut d = Deployment {
            status: "Running".into(),
            step_name: "Apply".into(),
            task_sequence: "w11".into(),
            model: "MODEL A".into(),
            ..Deployment::default()
        };
        assert_eq!(usuals.of(&d).unwrap().seconds, 600);
        for change in [
            |d: &mut Deployment| d.model = "Model B".into(),
            |d: &mut Deployment| d.task_sequence = "OTHER".into(),
            |d: &mut Deployment| d.step_name = "Drivers".into(),
            |d: &mut Deployment| d.reboot_pending = true,
            |d: &mut Deployment| d.status = "Failed".into(),
        ] {
            let mut other = d.clone();
            change(&mut other);
            assert_eq!(usuals.of(&other), None);
        }
        // A step that failed does not tell how long it takes.
        for run in &mut runs[..2] {
            run.success = false;
            run.failed_step = "Apply".into();
        }
        d.model = "Model A".into();
        assert_eq!(Usuals::learn(&runs).of(&d), None);
    }

    #[test]
    fn install_times_are_the_median_of_successful_installs() {
        let mut runs: Vec<Run> = (0..30).map(|i| run(100 - i, "PC")).collect();
        for (index, run) in runs.iter_mut().enumerate() {
            // The newest 20 count.
            let seconds = if index < 20 { 40 } else { 900 };
            run.applications = vec![
                part("Tool", seconds, false),
                part("Bad", 5, true),
                part("Unknown", 0, false),
            ];
        }
        let times = install_times(&runs);
        assert_eq!(times.len(), 1);
        assert_eq!(times["tool"], (40, 20));
    }

    #[test]
    fn repeated_failures_name_the_most_precise_cause() {
        let mut runs = vec![run(900, "PC-9"), run(800, "PC-8")];
        for (time, pc) in [(700, "PC-1"), (600, "PC-2"), (500, "pc-1")] {
            let mut bad = failing(time, pc, "Install Tool", 1603);
            bad.applications = vec![part("Tool", 10, true)];
            runs.push(bad);
        }
        let list = failures(&runs, 3, 550);
        let kinds: Vec<_> = list.iter().map(|f| (f.kind, f.name.as_str(), f.covered)).collect();
        assert_eq!(
            kinds,
            [
                ("application", "Tool", false),
                ("step", "Install Tool", true),
                ("model", "Model A", true)
            ]
        );
        let tool = &list[0];
        assert_eq!((tool.failures, tool.runs, tool.computers, tool.last), (3, 3, 2, 700));
        assert_eq!((tool.codes.as_slice(), tool.models.len()), ([1603].as_slice(), 1));
        assert_eq!(list[2].runs, 5, "of all runs of the model");
        let links: Vec<&str> = tool.examples.iter().map(|e| e.summary.as_str()).collect();
        assert_eq!(links, ["s700", "s600", ""], "a deleted summary has no link");
        assert!(failures(&runs, 4, 0).is_empty());

        // A run without a finish summary names its step only. That is no second problem.
        runs.push(failing(400, "PC-3", "Install Tool", 1603));
        let list = failures(&runs, 3, 0);
        assert_eq!(
            (list[0].name.as_str(), list[0].failures, list[0].covered),
            ("Install Tool", 4, true)
        );

        // Different steps on one model: only the model says what they share.
        let runs = [
            failing(3, "A", "One", 1),
            failing(2, "B", "Two", 1),
            failing(1, "C", "Three", 1),
        ];
        let list = failures(&runs, 3, 0);
        assert_eq!((list.len(), list[0].kind, list[0].covered), (1, "model", false));

        // An optional application that fails in good runs counts too.
        let mut good = run(1, "A");
        good.applications = vec![part("Extra", 3, true)];
        assert_eq!(failures(&[good.clone(), good.clone(), good], 3, 0)[0].name, "Extra");
    }

    #[test]
    fn the_overview_counts_weeks_and_times_successful_runs_only() {
        // 1970-01-05 was a Monday.
        assert_eq!(
            (monday(0), monday(4 * DAY), monday(11 * DAY - 1)),
            (0, 4 * DAY, 4 * DAY)
        );
        let start = monday(1_700_000_000);
        let runs = [
            run(start + 15 * DAY, "A"),
            failing(start + DAY, "B", "Drivers", 5),
            run(start, "C"),
        ];
        let view = overview(&runs, 0, start + 20 * DAY);
        assert_eq!(
            (&view["runs"], &view["failed"], &view["seconds"]),
            (&json!(3), &json!(1), &json!(3600))
        );
        assert_eq!(
            view["weeks"],
            json!([
                {"start": start, "ok": 1, "failed": 1},
                {"start": start + WEEK, "ok": 0, "failed": 0},
                {"start": start + 2 * WEEK, "ok": 1, "failed": 0}
            ])
        );
        assert_eq!(view["sequences"][0]["sequence"], "Windows 11");
        assert_eq!(view["steps"][0]["name"], "Apply");
        assert_eq!(view["steps"][1]["failed"], 1);
        assert_eq!(overview(&[], 0, start)["weeks"], json!([]));
    }

    #[test]
    fn csv_files_hold_no_formulas() {
        assert_eq!(utc(0), "1970-01-01 00:00:00");
        assert_eq!(utc(951_782_400), "2000-02-29 00:00:00");
        assert_eq!(utc(1_798_013_700), "2026-12-23 08:15:00");
        let mut bad = failing(0, "=cmd|' /C calc'!A0", "Install \"Tool\", x", -2);
        bad.applications = vec![part("Tool", 0, true)];
        let runs = csv(&[bad.clone()], false);
        assert!(runs.contains(",'=cmd|' /C calc'!A0,"), "{runs}");
        assert!(
            runs.ends_with(",60,0,0,\"Install \"\"Tool\"\", x\",Tool,-2\r\n"),
            "{runs}"
        );
        let details = csv(&[bad], true);
        assert!(details.contains(",Step,Apply,600,no\r\n") && details.ends_with(",Application,Tool,,yes\r\n"));
    }
}
