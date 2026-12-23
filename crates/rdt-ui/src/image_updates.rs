//! Updates for Windows images from the page "Operating systems": which images can be updated, and the job for
//! the chosen ones. `rdt os update` does the work.

use axum::extract::State;
use axum::http::StatusCode;
use axum::routing::get;
use axum::{Json, Router};
use serde::Deserialize;
use serde_json::{json, Value};

use crate::jobs::{self, Kind, Outcome, Run, Setting};
use crate::{blocking, osupdate, ApiError, AppState};

pub(crate) const JOB: &str = "os-update";
pub(crate) const SETTINGS: &[Setting] = &[Setting {
    key: "dotnet",
    label: ".NET Framework updates",
    default: "no",
    choices: &["no", "yes"],
}];
/// The item of a run for chosen images that wants .NET updates too. A file cannot be called like this.
const DOTNET: &str = "with .NET Framework";

pub(crate) fn routes() -> Router<AppState> {
    Router::new().route("/", get(list).post(start))
}

/// The command for a run: everything as the job is set, or the chosen images.
fn arguments(share: &str, items: &[String], setting: &str) -> Vec<String> {
    let mut args: Vec<String> = ["os", "update", share].map(String::from).to_vec();
    let files = items.iter().filter(|item| *item != DOTNET);
    args.extend(files.flat_map(|file| ["--image".to_string(), file.clone()]));
    let dotnet = match items.is_empty() {
        true => setting == "yes",
        false => items.iter().any(|item| item == DOTNET),
    };
    if dotnet {
        args.push("--dotnet".into());
    }
    args
}

pub(crate) fn run(run: &Run) -> Result<String, String> {
    let setting = run.state.jobs.setting(run.state.share.root(), JOB, "dotnet");
    let args = arguments(&run.share(), &run.items, &setting);
    run.rdt(&args.iter().map(String::as_str).collect::<Vec<_>>())
}

/// Files as the page and the command name them.
fn file_of(state: &AppState, target: &osupdate::Target) -> String {
    let share = state.share.root();
    let file = target.wim.strip_prefix(share).unwrap_or(&target.wim);
    file.to_string_lossy().replace('/', "\\")
}

async fn list(State(state): State<AppState>) -> Result<Json<Value>, ApiError> {
    blocking(move || {
        let share = state.share.root();
        let (targets, notes) = osupdate::targets(share);
        let kind = Kind::find(JOB).expect("a registered job");
        let images: Vec<Value> = targets
            .iter()
            .map(|target| {
                json!({
                    "file": file_of(&state, target),
                    // Every second one is a GUID.
                    "names": target.names.iter().filter(|name| !name.starts_with('{')).collect::<Vec<_>>(),
                    "product": target.product.name,
                    "platform": target.platform,
                    "version": format!("{}.{}", target.build, target.revision),
                    "editions": target.images.iter().map(|image| &image.name).collect::<Vec<_>>(),
                    "dotnet": osupdate::noted_dotnet(share, &target.wim),
                })
            })
            .collect();
        let active = state
            .jobs
            .runs(share, JOB)
            .iter()
            .any(|(run, _)| run.outcome == Outcome::Running);
        Ok(Json(json!({
            "images": images,
            "notes": notes,
            "problem": (kind.problem)(&state),
            "dotnet": state.jobs.setting(share, JOB, "dotnet") == "yes",
            "active": active,
        })))
    })
    .await
}

#[derive(Deserialize)]
struct Input {
    /// As `GET` lists them.
    files: Vec<String>,
    #[serde(default)]
    dotnet: bool,
}

async fn start(State(state): State<AppState>, Json(input): Json<Input>) -> Result<Json<Value>, ApiError> {
    let kind = Kind::find(JOB).expect("a registered job");
    blocking(move || {
        let (targets, _) = osupdate::targets(state.share.root());
        let known: Vec<String> = targets.iter().map(|target| file_of(&state, target)).collect();
        if let Some(file) = input.files.iter().find(|file| !known.contains(file)) {
            return Err(ApiError::new(
                StatusCode::BAD_REQUEST,
                format!("'{file}' is no Windows image that can be updated"),
            ));
        }
        if input.files.is_empty() {
            return Err(ApiError::new(StatusCode::BAD_REQUEST, "choose at least one image"));
        }
        let mut items = input.files;
        items.sort();
        items.dedup();
        if input.dotnet {
            items.push(DOTNET.into());
        }
        Ok(Json(json!({ "run": jobs::start(&state, kind, items, false)? })))
    })
    .await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_schedule_follows_the_setting_and_a_choice_its_own() {
        let list = |items: &[&str], setting: &str| {
            let items: Vec<String> = items.iter().map(|item| item.to_string()).collect();
            arguments("D:\\Deploy", &items, setting)[2..].join(" ")
        };
        assert_eq!(list(&[], "no"), "D:\\Deploy");
        assert_eq!(list(&[], "yes"), "D:\\Deploy --dotnet");
        assert_eq!(
            list(&["a.wim", "b.wim"], "yes"),
            "D:\\Deploy --image a.wim --image b.wim"
        );
        assert_eq!(list(&["a.wim", DOTNET], "no"), "D:\\Deploy --image a.wim --dotnet");
    }
}
