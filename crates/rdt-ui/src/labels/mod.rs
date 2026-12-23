//! Labels for finished PCs. When the summary of a successful deployment arrives, the server prints a label on
//! every printer that is set for its site. Templates and printers are in `Control\Labels.json`.

mod code128;
mod draw;
mod printer;
mod qr;

use std::collections::VecDeque;
use std::sync::Mutex;
use std::time::Duration;

use axum::extract::State;
use axum::http::StatusCode;
use axum::routing::{get, post};
use axum::{Json, Router};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

use crate::jobs::{self, clock, Kind as Job, Outcome, Run};
use crate::share::Share;
use crate::{blocking, finish, ApiError, AppState};

pub(crate) const JOB: &str = "labels";
const FILE: &str = "Labels.json";
const MAX_FILE: usize = 512 * 1024;
const TRIES: u32 = 3;
const PAUSE: Duration = Duration::from_secs(15);

#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
enum Kind {
    Text,
    Qr,
    Barcode,
    /// A frame, or a line when it is flat.
    Box,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
enum Align {
    #[default]
    Left,
    Center,
    Right,
}

/// All sizes are in millimetres.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct Item {
    kind: Kind,
    /// With names in braces, such as `{ComputerName}`.
    #[serde(default)]
    text: String,
    x: f32,
    y: f32,
    /// Of a text: where it gets smaller. Of a barcode and a frame: its width.
    #[serde(default)]
    width: f32,
    #[serde(default)]
    height: f32,
    /// Of the letters, of a QR code, or the thickness of a line.
    #[serde(default)]
    size: f32,
    #[serde(default)]
    bold: bool,
    #[serde(default)]
    align: Align,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct Template {
    id: String,
    name: String,
    width: f32,
    height: f32,
    items: Vec<Item>,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
enum Language {
    #[default]
    Zpl,
    /// Brother QL.
    Brother,
    /// Any printer Windows has a driver for.
    Driver,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
struct Printer {
    id: String,
    name: String,
    /// Names of sites, `Main` for the share of this server. Empty for all.
    sites: Vec<String>,
    language: Language,
    /// `address` is the name of a printer queue of this server, else a network address.
    queue: bool,
    address: String,
    dpi: u32,
    /// What is in a Brother printer.
    media: String,
    template: String,
    /// Print by itself when a deployment succeeds.
    automatic: bool,
    copies: u32,
    /// Turn the label by a quarter.
    turn: bool,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Labels {
    templates: Vec<Template>,
    printers: Vec<Printer>,
}

impl Default for Labels {
    fn default() -> Self {
        let text = |text: &str, y: f32, size: f32, bold: bool| Item {
            kind: Kind::Text,
            text: text.into(),
            x: 2.0,
            y,
            width: 36.0,
            height: 0.0,
            size,
            bold,
            align: Align::Left,
        };
        Labels {
            templates: vec![Template {
                id: "standard".into(),
                name: "Standard".into(),
                width: 58.0,
                height: 23.0,
                items: vec![
                    text("{ComputerName}", 0.5, 7.0, true),
                    text("{Model}", 8.5, 3.6, false),
                    text("S/N {SerialNumber}", 12.6, 3.6, false),
                    text("{Date}  {TaskSequence}", 16.7, 3.2, false),
                    Item {
                        kind: Kind::Qr,
                        x: 39.0,
                        y: 2.0,
                        width: 0.0,
                        size: 18.0,
                        ..text("{SerialNumber}", 0.0, 0.0, false)
                    },
                ],
            }],
            printers: Vec::new(),
        }
    }
}

/// The names a template may use, with what the preview shows for them.
const FIELDS: [(&str, &str); 12] = [
    ("ComputerName", "PC-0042"),
    ("SerialNumber", "5CG1234XYZ"),
    ("AssetTag", "A-10042"),
    ("Make", "Example"),
    ("Model", "Notebook 14 G5"),
    ("Date", "2026-12-24"),
    ("Time", "10:30"),
    ("Site", "Main"),
    ("TaskSequence", "W11-OFFICE"),
    ("OperatingSystem", "Windows 11 Enterprise"),
    ("Profile", "Office"),
    ("Year", "2026"),
];

fn sample(name: &str) -> Option<String> {
    let found = FIELDS.iter().find(|(field, _)| field.eq_ignore_ascii_case(name));
    found.map(|(_, value)| value.to_string())
}

/// The value of a field for a deployment. Its texts come from the PC: signs that do not print are left out.
fn field(received: u64, summary: &Value, name: &str) -> Option<String> {
    let text = |value: Option<&Value>| value.and_then(Value::as_str).unwrap_or_default().to_string();
    let model = |name: &str| text(summary.get("DriverModel").and_then(|model| model.get(name)));
    let time = clock(received);
    let name = FIELDS.iter().find(|(field, _)| field.eq_ignore_ascii_case(name))?.0;
    let value = match name {
        "Make" | "Model" => model(name),
        "Date" => time.get(..10).unwrap_or_default().into(),
        "Time" => time.get(11..16).unwrap_or_default().into(),
        "Year" => time.get(..4).unwrap_or_default().into(),
        "Site" => site(summary),
        name => text(summary.get(name)),
    };
    Some(
        value
            .chars()
            .filter(|c| !c.is_control())
            .take(200)
            .collect::<String>()
            .trim()
            .to_string(),
    )
}

fn site(summary: &Value) -> String {
    let site = summary.get("Site").and_then(Value::as_str).unwrap_or_default();
    if site.is_empty() {
        "Main".into()
    } else {
        site.into()
    }
}

/// Fill in `{Name}`. A name that is not known stays as it is written, so that a typing error shows.
fn fill(text: &str, value: &dyn Fn(&str) -> Option<String>) -> String {
    let (mut out, mut rest) = (String::new(), text);
    while let Some(open) = rest.find('{') {
        out.push_str(&rest[..open]);
        rest = &rest[open..];
        let found = rest
            .find('}')
            .and_then(|close| Some((close, value(rest[1..close].trim())?)));
        match found {
            Some((close, value)) => {
                out.push_str(&value);
                rest = &rest[close + 1..];
            }
            None => {
                out.push('{');
                rest = &rest[1..];
            }
        }
    }
    out + rest
}

// ----- the settings ----------------------------------------------------------

fn load(share: &Share) -> Result<Labels, String> {
    let path = share.root().join("Control").join(FILE);
    match std::fs::read(&path) {
        Ok(bytes) => serde_json::from_slice(&bytes).map_err(|e| format!("Control\\{FILE}: {e}")),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(Labels::default()),
        Err(error) => Err(format!("Control\\{FILE}: {error}")),
    }
}

fn check_template(template: &Template) -> Result<(), String> {
    let name = &template.name;
    let inside = |value: f32, from: f32, to: f32| value.is_finite() && (from..=to).contains(&value);
    if name.trim().is_empty() || name.len() > 80 {
        return Err("a template needs a name of at most 80 characters".into());
    }
    if !inside(template.width, 5.0, 220.0) || !inside(template.height, 5.0, 320.0) {
        return Err(format!("{name}: a label is 5 to 220 mm wide and 5 to 320 mm high"));
    }
    if template.items.len() > 50 {
        return Err(format!("{name}: at most 50 elements"));
    }
    for item in &template.items {
        let places = [item.x, item.y, item.width, item.height, item.size];
        if places.iter().any(|value| !inside(*value, 0.0, 320.0)) {
            return Err(format!("{name}: every place and size is 0 to 320 mm"));
        }
        if item.text.len() > 500 {
            return Err(format!("{name}: a text has at most 500 characters"));
        }
        if matches!(item.kind, Kind::Text) && !inside(item.size, 1.0, 100.0) {
            return Err(format!("{name}: letters are 1 to 100 mm high"));
        }
    }
    Ok(())
}

fn check(labels: &Labels) -> Result<(), String> {
    if labels.templates.is_empty() || labels.templates.len() > 50 || labels.printers.len() > 100 {
        return Err("1 to 50 templates and at most 100 printers".into());
    }
    let id = |id: &str| (1..=64).contains(&id.len()) && id.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-');
    let mut ids: Vec<&str> = labels.templates.iter().map(|t| t.id.as_str()).collect();
    ids.extend(labels.printers.iter().map(|p| p.id.as_str()));
    let count = ids.len();
    ids.sort_unstable();
    ids.dedup();
    if ids.len() != count || !ids.iter().all(|i| id(i)) {
        return Err("every template and printer needs an ID of its own: letters, digits and dashes".into());
    }
    labels.templates.iter().try_for_each(check_template)?;
    for printer in &labels.printers {
        let name = &printer.name;
        if name.trim().is_empty() || name.len() > 80 {
            return Err("a printer needs a name of at most 80 characters".into());
        }
        let network = !printer.queue;
        if network && printer.language == Language::Driver {
            return Err(format!("{name}: a Windows driver needs a printer queue"));
        }
        if network && printer::address(&printer.address).is_none() {
            return Err(format!(
                "{name}: enter the address of the printer, such as 10.20.0.50 or 10.20.0.50:9100"
            ));
        }
        let queue = printer.address.trim();
        if printer.queue && (queue.is_empty() || queue.len() > 220 || queue.chars().any(char::is_control)) {
            return Err(format!("{name}: enter the name of the printer queue"));
        }
        let resolution = match printer.language {
            Language::Brother => printer.dpi == printer::BROTHER_DPI,
            _ => matches!(printer.dpi, 203 | 300 | 600),
        };
        if !resolution {
            return Err(format!(
                "{name}: the resolution is 203, 300 or 600 dpi, for Brother 300"
            ));
        }
        if printer.language == Language::Brother && !printer::MEDIA.iter().any(|m| m.id == printer.media) {
            return Err(format!("{name}: choose the label that is in the printer"));
        }
        if !(1..=10).contains(&printer.copies) {
            return Err(format!("{name}: 1 to 10 copies"));
        }
        if !labels.templates.iter().any(|t| t.id == printer.template) {
            return Err(format!("{name}: choose a template"));
        }
        if printer.sites.len() > 200 || printer.sites.iter().any(|s| s.trim().is_empty() || s.len() > 200) {
            return Err(format!("{name}: a site has no name"));
        }
    }
    Ok(())
}

impl Printer {
    fn serves(&self, site: &str) -> bool {
        self.sites.is_empty() || self.sites.iter().any(|own| own.trim().eq_ignore_ascii_case(site))
    }
}

// ----- printing ------------------------------------------------------------------

/// Deployments whose label is on its way or done. A site agent that got no answer sends its summary again.
static SEEN: Mutex<VecDeque<String>> = Mutex::new(VecDeque::new());

/// A summary was stored: print its label where that is wanted. Never fails the upload. Blocks.
pub(crate) fn finished(state: &AppState, id: &str) {
    let labels = match load(&state.share) {
        Ok(labels) => labels,
        Err(error) => return eprintln!("WARN labels: {error}"),
    };
    if !labels.printers.iter().any(|p| p.automatic) {
        return;
    }
    let Some((_, summary)) = finish::summary(state.share.root(), id) else {
        return;
    };
    let site = site(&summary);
    if summary["Result"] != "Success" || !labels.printers.iter().any(|p| p.automatic && p.serves(&site)) {
        return;
    }
    let text = |name: &str| summary[name].as_str().unwrap_or_default().to_string();
    let mark = format!(
        "{}|{}|{}",
        state.share.root().display(),
        text("UniqueId"),
        text("Finished")
    );
    {
        let mut seen = SEEN.lock().unwrap_or_else(|e| e.into_inner());
        if seen.contains(&mark) {
            return;
        }
        seen.push_back(mark);
        if seen.len() > 500 {
            seen.pop_front();
        }
    }
    let job = Job::find(JOB).expect("a registered job");
    if let Err(error) = jobs::start(state, job, vec![id.to_string()], true) {
        eprintln!("WARN labels: {}: {}", text("ComputerName"), error.message);
    }
}

/// `<summary>` for every automatic printer of its site, `<summary>@<printer>` for one printer, `test@<printer>`.
fn print(run: &Run, labels: &Labels, item: &str) -> Result<(), String> {
    let (id, wanted) = item
        .split_once('@')
        .map_or((item, None), |(id, printer)| (id, Some(printer)));
    let summary = match id {
        "test" => None,
        id => Some(
            finish::summary(run.state.share.root(), id).ok_or("the summary of this deployment is no longer kept")?,
        ),
    };
    let value = |name: &str| match &summary {
        Some((received, summary)) => field(*received, summary, name),
        None => sample(name),
    };
    let site = summary.as_ref().map_or_else(String::new, |(_, s)| site(s));
    let printers: Vec<&Printer> = labels
        .printers
        .iter()
        .filter(|p| match wanted {
            Some(wanted) => p.id == wanted,
            None => p.automatic && p.serves(&site),
        })
        .collect();
    if printers.is_empty() {
        return Err("no printer is set for it any more".into());
    }
    let pc = value("ComputerName").unwrap_or_default();
    let mut failed = 0;
    for printer in &printers {
        let Some(template) = labels.templates.iter().find(|t| t.id == printer.template) else {
            continue;
        };
        let (picture, problems) = draw::draw(template, printer.dpi, &|text| fill(text, &value));
        for problem in problems {
            run.log(&format!("{pc}: {problem}"));
        }
        let mut result = Err(String::new());
        for attempt in 1..=TRIES {
            run.progress(&format!("{pc} on {}", printer.name), 0, 0);
            result = printer::print(run, printer, &picture);
            let Err(error) = &result else { break };
            run.log(&format!("{pc} on {}: try {attempt} of {TRIES}: {error}", printer.name));
            // Out of labels or asleep: often it works a moment later.
            let until = std::time::Instant::now() + PAUSE;
            while attempt < TRIES && std::time::Instant::now() < until {
                run.check()?;
                std::thread::sleep(Duration::from_millis(200));
            }
        }
        let text = match &result {
            Ok(()) => format!("printed on {}", printer.name),
            Err(error) => {
                failed += 1;
                format!("{}: {error}", printer.name)
            }
        };
        run.log(&format!("{pc}: {text}"));
        run.result(&pc, result.is_ok(), &text);
    }
    if failed > 0 {
        return Err(format!("{pc}: {failed} of {} labels were not printed", printers.len()));
    }
    Ok(())
}

/// What failed and was not printed since, for a run by hand or by schedule.
fn open(state: &AppState) -> Vec<String> {
    let runs = state.jobs.runs(state.share.root(), JOB);
    let mut done: Vec<&String> = Vec::new();
    let mut out: Vec<String> = Vec::new();
    // Newest first: the last word on each label counts.
    for (record, _) in &runs {
        for item in record.items.iter().filter(|item| !item.starts_with("test@")) {
            if done.contains(&item) {
                continue;
            }
            done.push(item);
            if matches!(record.outcome, Outcome::Failed | Outcome::Interrupted) {
                out.push(item.clone());
            }
        }
    }
    out.reverse();
    out
}

pub(crate) fn run(run: &Run) -> Result<String, String> {
    let labels = load(&run.state.share)?;
    let items = if run.items.is_empty() {
        open(&run.state)
    } else {
        run.items.clone()
    };
    if items.is_empty() {
        return Ok("Every label was printed".into());
    }
    let mut problems = Vec::new();
    for item in &items {
        run.check()?;
        if let Err(error) = print(run, &labels, item) {
            run.check()?;
            problems.push(error);
        }
    }
    if problems.is_empty() {
        Ok(if items.len() == 1 {
            "Printed".into()
        } else {
            format!("{} printed", items.len())
        })
    } else {
        Err(problems.join("; "))
    }
}

// ----- the page --------------------------------------------------------------------

pub(crate) fn routes() -> Router<AppState> {
    Router::new()
        .route("/", get(show).put(save))
        .route("/preview", post(preview))
        .route("/print", post(reprint))
        .route("/test", post(test))
}

fn failed(error: String) -> ApiError {
    ApiError::new(StatusCode::INTERNAL_SERVER_ERROR, error)
}

fn bad(error: String) -> ApiError {
    ApiError::new(StatusCode::BAD_REQUEST, error)
}

/// Changes with the settings, so that two people do not overwrite each other.
fn revision(labels: &Labels) -> String {
    rdt_agent::util::sha256(&serde_json::to_vec(labels).unwrap_or_default())[..16].to_string()
}

async fn show(State(state): State<AppState>) -> Result<Json<Value>, ApiError> {
    blocking(move || {
        let labels = load(&state.share).map_err(failed)?;
        let runs: Vec<Value> = state
            .jobs
            .runs(state.share.root(), JOB)
            .iter()
            .map(jobs::run_json)
            .collect();
        let media: Vec<Value> = printer::MEDIA
            .iter()
            .map(|m| json!({ "id": m.id, "width": m.width, "length": m.length }))
            .collect();
        Ok(Json(json!({
            "revision": revision(&labels),
            "templates": labels.templates,
            "printers": labels.printers,
            "fields": FIELDS.map(|(name, _)| name),
            "media": media,
            "queues": cfg!(windows),
            "runs": runs,
        })))
    })
    .await
}

#[derive(Deserialize)]
struct Save {
    revision: String,
    #[serde(flatten)]
    labels: Value,
}

async fn save(State(state): State<AppState>, Json(input): Json<Save>) -> Result<Json<Value>, ApiError> {
    let labels: Labels = serde_json::from_value(input.labels).map_err(|e| bad(e.to_string()))?;
    check(&labels).map_err(bad)?;
    let text = serde_json::to_vec_pretty(&labels).map_err(|e| failed(e.to_string()))?;
    if text.len() > MAX_FILE {
        return Err(bad("the templates are too large".into()));
    }
    let lock = state.writable().await?;
    blocking(move || {
        let _lock = lock;
        // A damaged file is replaced: it cannot be edited here in any other way.
        if load(&state.share).is_ok_and(|now| revision(&now) != input.revision) {
            return Err(ApiError::new(
                StatusCode::CONFLICT,
                "somebody else changed the labels since you opened them",
            ));
        }
        let path = state.share.root().join("Control").join(FILE);
        state.share.write_control(&[(&path, Some(&text))])?;
        Ok(Json(json!({ "revision": revision(&labels) })))
    })
    .await
}

#[derive(Deserialize)]
struct Preview {
    template: Template,
    /// A kept deployment instead of the sample.
    #[serde(default)]
    summary: String,
}

async fn preview(State(state): State<AppState>, Json(input): Json<Preview>) -> Result<Json<Value>, ApiError> {
    check_template(&input.template).map_err(bad)?;
    blocking(move || {
        let summary = finish::summary(state.share.root(), &input.summary);
        let value = |name: &str| match &summary {
            Some((received, summary)) => field(*received, summary, name),
            None => sample(name),
        };
        let (picture, problems) = draw::draw(&input.template, 300, &|text| fill(text, &value));
        let image = rdt_agent::util::base64(&picture.bitmap(300));
        Ok(Json(
            json!({ "image": format!("data:image/bmp;base64,{image}"), "problems": problems }),
        ))
    })
    .await
}

#[derive(Deserialize)]
struct Reprint {
    summary: String,
    /// Empty: every automatic printer of the site.
    #[serde(default)]
    printer: String,
}

async fn reprint(State(state): State<AppState>, Json(input): Json<Reprint>) -> Result<Json<Value>, ApiError> {
    blocking(move || {
        let gone = |text: &str| ApiError::new(StatusCode::NOT_FOUND, text);
        let labels = load(&state.share).map_err(failed)?;
        let (_, summary) = finish::summary(state.share.root(), &input.summary)
            .ok_or_else(|| gone("the summary of this deployment is no longer kept"))?;
        let item = if input.printer.is_empty() {
            let site = site(&summary);
            if !labels.printers.iter().any(|p| p.automatic && p.serves(&site)) {
                return Err(ApiError::new(
                    StatusCode::CONFLICT,
                    format!("no printer prints for {site} by itself: choose one"),
                ));
            }
            input.summary
        } else if labels.printers.iter().any(|p| p.id == input.printer) {
            format!("{}@{}", input.summary, input.printer)
        } else {
            return Err(gone("this printer does not exist any more"));
        };
        begin(&state, item)
    })
    .await
}

#[derive(Deserialize)]
struct Test {
    printer: String,
}

async fn test(State(state): State<AppState>, Json(input): Json<Test>) -> Result<Json<Value>, ApiError> {
    blocking(move || {
        let labels = load(&state.share).map_err(failed)?;
        if !labels.printers.iter().any(|p| p.id == input.printer) {
            return Err(ApiError::new(StatusCode::NOT_FOUND, "save the printer first"));
        }
        begin(&state, format!("test@{}", input.printer))
    })
    .await
}

fn begin(state: &AppState, item: String) -> Result<Json<Value>, ApiError> {
    let job = Job::find(JOB).expect("a registered job");
    Ok(Json(
        json!({ "job": JOB, "run": jobs::start(state, job, vec![item], false)? }),
    ))
}

#[cfg(test)]
mod tests;
