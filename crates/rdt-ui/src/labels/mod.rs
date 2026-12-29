//! Labels for finished PCs. When the summary of a successful deployment arrives, the server prints a label on
//! every printer that is set for its site. Templates and printers are in `Control\Labels.json`.

mod code128;
mod draw;
mod open;
mod printer;
mod qr;

use std::collections::{HashMap, HashSet, VecDeque};
use std::sync::Mutex;
use std::time::Duration;

use axum::extract::State;
use axum::http::StatusCode;
use axum::routing::{get, post};
use axum::{Json, Router};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

use crate::jobs::{self, clock, Kind as Job, Run};
use crate::share::Share;
use crate::{blocking, finish, ApiError, AppState};
use open::Open;

pub(crate) const JOB: &str = "labels";

/// A QR code as SVG. `None` when the text is too long for one.
pub(crate) fn qr_picture(text: &str) -> Option<String> {
    const QUIET: usize = 4;
    let code = qr::encode(text)?;
    let size = code.size + 2 * QUIET;
    let mut dark = String::new();
    for (x, y) in (0..code.size).flat_map(|y| (0..code.size).map(move |x| (x, y))) {
        if code.dark(x, y) {
            dark.push_str(&format!("M{} {}h1v1h-1z", x + QUIET, y + QUIET));
        }
    }
    Some(format!(
        r##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 {size} {size}" shape-rendering="crispEdges"><path fill="#fff" d="M0 0h{size}v{size}H0z"/><path d="{dark}"/></svg>"##
    ))
}
const FILE: &str = "Labels.json";
const MAX_FILE: usize = 512 * 1024;
const TRIES: u32 = 3;
#[cfg(not(test))]
const PAUSE: Duration = Duration::from_secs(15);
#[cfg(test)]
const PAUSE: Duration = Duration::from_millis(300);
/// Seconds a printer that failed is left alone by the labels of further PCs.
const REST: u64 = 5 * 60;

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
    x: f64,
    y: f64,
    /// Of a text: where it gets smaller. Of a barcode and a frame: its width.
    #[serde(default)]
    width: f64,
    #[serde(default)]
    height: f64,
    /// Of the letters, of a QR code, or the thickness of a line.
    #[serde(default)]
    size: f64,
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
    width: f64,
    height: f64,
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
        let text = |text: &str, y: f64, size: f64, bold: bool| Item {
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
    let inside = |value: f64, from: f64, to: f64| value.is_finite() && (from..=to).contains(&value);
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
    for printer in labels.printers.iter().filter(|p| p.automatic && p.serves(&site)) {
        let label = Open {
            summary: id.into(),
            printer: printer.id.clone(),
            computer: text("ComputerName"),
            since: jobs::now(),
            error: String::new(),
        };
        if let Err(error) = open::add(&state.share, label) {
            return eprintln!("WARN labels: {}: {error}", text("ComputerName"));
        }
    }
    let job = Job::find(JOB).expect("a registered job");
    if let Err(error) = jobs::start(state, job, vec![id.to_string()], true) {
        // The label is on the list: a run that waits already prints it too.
        eprintln!("WARN labels: {}: {}", text("ComputerName"), error.message);
    }
}

/// Printers that failed, with the share they belong to, and when.
static DOWN: Mutex<Option<HashMap<(String, String), u64>>> = Mutex::new(None);

fn down(share: &Share, printer: &str, change: Option<bool>) -> Option<u64> {
    let mut down = DOWN.lock().unwrap_or_else(|e| e.into_inner());
    let down = down.get_or_insert_with(HashMap::new);
    let key = (share.root().display().to_string(), printer.to_string());
    match change {
        Some(true) => down.insert(key, jobs::now()),
        Some(false) => down.remove(&key),
        None => down.get(&key).copied(),
    }
}

struct Label<'a> {
    summary: String,
    printer: &'a Printer,
    computer: String,
    picture: draw::Picture,
    error: String,
}

fn prepare<'a>(run: &Run, labels: &'a Labels, id: &str, printer: &str) -> Result<Label<'a>, String> {
    let printer = labels
        .printers
        .iter()
        .find(|p| p.id == printer)
        .ok_or("its printer does not exist any more")?;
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
    let template = labels
        .templates
        .iter()
        .find(|t| t.id == printer.template)
        .ok_or("its template does not exist any more")?;
    let computer = value("ComputerName").unwrap_or_default();
    let (picture, problems) = draw::draw(template, printer.dpi, &|text| fill(text, &value));
    for problem in problems {
        run.log(&format!("{computer}: {problem}"));
    }
    Ok(Label {
        summary: id.into(),
        printer,
        computer,
        picture,
        error: String::new(),
    })
}

/// What a run prints, as summary and printer. Its items are `<summary>` for every automatic printer of
/// the site, `<summary>@<printer>`, or `test@<printer>`.
fn wanted(run: &Run, labels: &Labels, automatic: bool) -> Vec<(String, String)> {
    if run.items.is_empty() || automatic {
        // The labels of PCs that finished meanwhile come along. What failed waits for somebody to look after it.
        let open = open::list(&run.state.share).into_iter();
        return open
            .filter(|label| !automatic || label.error.is_empty())
            .map(|label| (label.summary, label.printer))
            .collect();
    }
    let mut out = Vec::new();
    for item in &run.items {
        if let Some((id, printer)) = item.split_once('@') {
            out.push((id.into(), printer.into()));
            continue;
        }
        let site = finish::summary(run.state.share.root(), item).map_or_else(String::new, |(_, s)| site(&s));
        let own = labels.printers.iter().filter(|p| p.automatic && p.serves(&site));
        out.extend(own.map(|p| (item.clone(), p.id.clone())));
    }
    out
}

/// Print each label, a printer that fails up to three times. The others do not wait for it.
fn print<'a>(run: &Run, mut left: Vec<Label<'a>>) -> Result<Vec<Label<'a>>, String> {
    let share = &run.state.share;
    for attempt in 1..=TRIES {
        if attempt > 1 {
            // Out of labels or asleep: often it works a moment later.
            let until = std::time::Instant::now() + PAUSE;
            while std::time::Instant::now() < until {
                run.check()?;
                std::thread::sleep(Duration::from_millis(200));
            }
        }
        let (mut failed, mut tried, mut later) = (HashMap::new(), Vec::new(), Vec::new());
        for mut label in left {
            run.check()?;
            let name = &label.printer.name;
            if let Some(error) = failed.get(&label.printer.id) {
                label.error = String::clone(error);
                later.push(label);
                continue;
            }
            run.progress(&format!("{} on {name}", label.computer), 0, 0);
            match printer::print(run, label.printer, &label.picture) {
                Ok(()) => {
                    down(share, &label.printer.id, Some(false));
                    if let Err(error) = open::remove(share, &label.summary, &label.printer.id) {
                        run.log(&error);
                    }
                    run.log(&format!("{}: printed on {name}", label.computer));
                    run.result(&label.computer, true, &format!("printed on {name}"));
                }
                Err(error) => {
                    run.log(&format!(
                        "{} on {name}: try {attempt} of {TRIES}: {error}",
                        label.computer
                    ));
                    label.error.clone_from(&error);
                    failed.insert(label.printer.id.clone(), error);
                    tried.push(label);
                }
            }
        }
        // Another label first the next time: it may be this one that the printer does not like.
        later.append(&mut tried);
        left = later;
        if left.is_empty() {
            break;
        }
    }
    Ok(left)
}

pub(crate) fn run(run: &Run) -> Result<String, String> {
    let share = &run.state.share;
    let labels = load(share)?;
    let automatic = run.scheduled && !run.items.is_empty();
    let wanted = wanted(run, &labels, automatic);
    if wanted.is_empty() {
        return Ok(if automatic {
            "Done together with the labels of other PCs".into()
        } else {
            "Every label was printed".into()
        });
    }
    let count = wanted.len();
    let (mut ready, mut failed) = (Vec::new(), Vec::new());
    for (id, printer) in wanted {
        match prepare(run, &labels, &id, &printer) {
            Ok(mut label) => match down(share, &printer, None) {
                Some(since) if automatic && jobs::now().saturating_sub(since) < REST => {
                    label.error = format!("not tried, the printer failed at {}", clock(since));
                    failed.push(label);
                }
                _ => ready.push(label),
            },
            Err(error) => {
                // It can never be printed any more.
                open::remove(share, &id, &printer)?;
                run.log(&format!("{id}: {error}"));
                run.result("", false, &error);
            }
        }
    }
    let gone = count - ready.len() - failed.len();
    let printers: HashSet<String> = ready.iter().map(|label| label.printer.id.clone()).collect();
    let left = print(run, ready)?;
    for printer in printers {
        if left.iter().any(|label| label.printer.id == printer) {
            down(share, &printer, Some(true));
        }
    }
    failed.extend(left);
    for label in &failed {
        let text = format!("{}: {}", label.printer.name, label.error);
        run.log(&format!("{}: {text}", label.computer));
        run.result(&label.computer, false, &text);
        if label.summary != "test" {
            let open = Open {
                summary: label.summary.clone(),
                printer: label.printer.id.clone(),
                computer: label.computer.clone(),
                since: jobs::now(),
                error: label.error.clone(),
            };
            open::add(share, open)?;
        }
    }
    match (failed.len() + gone, count) {
        (0, 1) => Ok("Printed".into()),
        (0, count) => Ok(format!("{count} printed")),
        (missing, count) => Err(format!("{missing} of {count} labels were not printed")),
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
        let open: Vec<Value> = open::list(&state.share)
            .into_iter()
            .map(|label| {
                let printer = labels.printers.iter().find(|p| p.id == label.printer);
                json!({
                    "computer": label.computer,
                    "printer": printer.map_or(label.printer.as_str(), |p| p.name.as_str()),
                    "since": label.since,
                    "error": label.error,
                })
            })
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
            "open": open,
        })))
    })
    .await
}

#[derive(Deserialize)]
struct Save {
    revision: String,
    #[serde(flatten)]
    labels: Labels,
}

async fn save(State(state): State<AppState>, Json(input): Json<Save>) -> Result<Json<Value>, ApiError> {
    let labels = input.labels;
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
