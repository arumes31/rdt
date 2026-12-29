//! `/events/driver-pack`: a PC whose driver pack is missing asks for it when its deployment starts. The server downloads
//! it while Windows is installed, and the PC asks again until it is there (`DriverRequest.ps1`).

use std::time::Duration;

use axum::body::Body;
use axum::extract::State;
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::Json;
use rdt_share::drivers;
use serde::Deserialize;
use serde_json::{json, Value};

use crate::driver_packs::{model, SYNC};
use crate::jobs::{self, Outcome, Progress, Record};
use crate::monitor::now;
use crate::{blocking, passwords, AppState};

const MAX_ASK: usize = 4096;
/// After a failure other PCs of the model do not start the same download again for a while.
const PAUSE: u64 = 3600;

#[derive(Deserialize)]
struct Ask {
    deployment: String,
    make: String,
    key: String,
}

/// What the runs of the download job say about this pack. Nothing when a new download may begin.
fn known(runs: &[(Record, Option<Progress>)], name: &str, now: u64) -> Option<Value> {
    let own = |run: &Record| run.items.iter().any(|item| item.eq_ignore_ascii_case(name));
    if let Some((_, progress)) = runs.iter().find(|(run, _)| run.outcome == Outcome::Running && own(run)) {
        // No progress yet: it waits for another download.
        let progress = progress.clone().unwrap_or_default();
        return Some(
            json!({ "state": "loading", "text": progress.text, "done": progress.done, "total": progress.total }),
        );
    }
    let (run, _) = runs.iter().find(|(run, _)| own(run))?;
    (now < run.finished + PAUSE).then(|| {
        let item = run.results.iter().find(|item| item.name.eq_ignore_ascii_case(name));
        json!({ "state": "failed", "text": item.map_or(&run.text, |item| &item.text) })
    })
}

/// `state` is `ready`, `loading`, `failed` or `none` (no vendor pack for this PC).
fn answer(state: &AppState, make: &str, key: &str) -> Value {
    let Some((vendor, key)) = model(&format!("{make} {key}")) else {
        return json!({ "state": "none", "text": "RDT downloads driver packs of Lenovo, Dell and HP only" });
    };
    let share = state.share.root();
    let there =
        || drivers::pack_dir(share, vendor.make(), &key).is_ok_and(|folder| folder.join("DriverPack.txt").is_file());
    if there() {
        return json!({ "state": "ready" });
    }
    let name = format!("{} {key}", vendor.make());
    if let Some(known) = known(&state.jobs.runs(share, SYNC), &name, now()) {
        return known;
    }
    // It may have come between the two looks.
    if there() {
        return json!({ "state": "ready" });
    }
    let kind = jobs::Kind::find(SYNC).expect("a registered job");
    match jobs::start(state, kind, vec![name], false) {
        Ok(_) => json!({ "state": "loading", "text": "", "done": 0, "total": 0 }),
        Err(error) => json!({ "state": "failed", "text": error.message }),
    }
}

pub(crate) async fn pc(State(state): State<AppState>, headers: HeaderMap, body: Body) -> Response {
    let Ok(bytes) = axum::body::to_bytes(body, MAX_ASK).await else {
        return StatusCode::PAYLOAD_TOO_LARGE.into_response();
    };
    let Ok(ask) = serde_json::from_slice::<Ask>(&bytes) else {
        return StatusCode::BAD_REQUEST.into_response();
    };
    if let Err(status) = passwords::proven(&state, &headers, "driver-pack", &ask.deployment) {
        tokio::time::sleep(Duration::from_secs(1)).await;
        return status.into_response();
    }
    match blocking(move || Ok(answer(&state, &ask.make, &ask.key))).await {
        Ok(reply) => Json(reply).into_response(),
        Err(error) => error.into_response(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::history::tests::serve;

    #[test]
    fn a_pc_hears_what_became_of_its_pack() {
        let (share, folder) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
        let state = serve(share.path(), folder.path());
        let ask = |make: &str, key: &str| answer(&state, make, key);
        assert_eq!(ask("Microsoft", "VIRT")["state"], "none");
        assert_eq!(ask("Lenovo", "..\\x")["state"], "none", "the key becomes a folder");

        let pack = share.path().join("DriverPacks/Lenovo/21CB");
        std::fs::create_dir_all(&pack).unwrap();
        // The jobs of this server are not started, so a download cannot begin.
        assert_eq!(
            ask("LENOVO", "21cb")["state"],
            "failed",
            "a folder without its record is no pack"
        );
        std::fs::write(pack.join("DriverPack.txt"), "Model=21CB").unwrap();
        assert_eq!(ask("LENOVO", "21cb")["state"], "ready");

        let run = |finished: u64, outcome: Outcome, item: &str| Record {
            id: "1".into(),
            kind: SYNC.into(),
            items: vec![item.into()],
            scheduled: false,
            started: 1,
            finished,
            outcome,
            text: "the vendor does not answer".into(),
            results: Vec::new(),
        };
        let says = |record: Record| known(&[(record, None)], "Dell 0A6C", 10_000);
        assert_eq!(says(run(0, Outcome::Running, "dell 0a6c")).unwrap()["state"], "loading");
        let failed = says(run(9_000, Outcome::Failed, "Dell 0A6C")).unwrap();
        assert_eq!(
            (&failed["state"], &failed["text"]),
            (&json!("failed"), &json!("the vendor does not answer"))
        );
        // Another try after a while, and what happened to other models does not count.
        assert!(says(run(9_000 - PAUSE, Outcome::Failed, "Dell 0A6C")).is_none());
        assert!(says(run(9_000, Outcome::Failed, "Dell 0B00")).is_none());
    }
}
