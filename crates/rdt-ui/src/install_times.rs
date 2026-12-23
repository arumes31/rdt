//! `Control\InstallTimes.json`: how long each application usually takes to install, from the statistics.
//! The engine uses it for the time left, where the catalog has no `EstimatedInstallSeconds`.

use std::collections::{BTreeMap, HashMap};
use std::time::Duration;

use serde::{Deserialize, Serialize};

use crate::monitor::now;
use crate::statistics::install_times;
use crate::{blocking, share, ApiError, AppState};

const FILE: &str = "Control/InstallTimes.json";
const EVERY: Duration = Duration::from_secs(3600);
/// After the start of the server, when the statistics are read.
const FIRST: Duration = Duration::from_secs(60);
const LEARN_FROM: u64 = 180 * 86_400;

#[derive(Debug, Default, Clone, PartialEq, Serialize, Deserialize)]
struct Times {
    /// By the GUID of the application.
    applications: BTreeMap<String, Time>,
}

#[derive(Debug, Default, Clone, Copy, PartialEq, Serialize, Deserialize)]
struct Time {
    seconds: u64,
    runs: usize,
}

impl Times {
    /// Whether the file is worth a write. Site agents fetch it again after each one, so a few seconds more
    /// or less are not.
    fn differs(&self, old: &Times) -> bool {
        self.applications.len() != old.applications.len()
            || self.applications.iter().any(|(guid, new)| {
                old.applications
                    .get(guid)
                    .is_none_or(|old| new.seconds.abs_diff(old.seconds) > (old.seconds / 10).max(5))
            })
    }
}

/// `apps`: GUID and name of the catalog entries.
fn times(apps: &[(String, String)], learned: &HashMap<String, (u64, usize)>) -> Times {
    let applications = apps
        .iter()
        .filter_map(|(guid, name)| {
            let (seconds, runs) = *learned.get(&name.trim().to_lowercase())?;
            Some((guid.clone(), Time { seconds, runs }))
        })
        .collect();
    Times { applications }
}

/// Write the file when it says something new. Returns whether it did.
async fn refresh(state: &AppState) -> Result<bool, ApiError> {
    let Ok(history) = state.history.clone() else {
        return Ok(false);
    };
    let share = state.share.clone();
    let path = share.root().join(FILE);
    let file = path.clone();
    let new = blocking(move || {
        let runs = history
            .runs(now().saturating_sub(LEARN_FROM))
            .map_err(|e| share::Error::Io(std::io::Error::other(e)))?;
        let apps: Vec<(String, String)> = share.applications()?.into_iter().map(|a| (a.guid, a.name)).collect();
        let new = times(&apps, &install_times(&runs));
        // A broken file is replaced.
        let old: Times = std::fs::read(&file)
            .ok()
            .and_then(|bytes| serde_json::from_slice(&bytes).ok())
            .unwrap_or_default();
        Ok(Some(new).filter(|new| new.differs(&old)))
    })
    .await?;
    let Some(new) = new else { return Ok(false) };
    let lock = state.writable().await?;
    blocking(move || {
        let _lock = lock;
        let text = serde_json::to_vec_pretty(&new).map_err(|e| share::Error::Io(e.into()))?;
        share::write_atomic(&path, &text).map_err(share::Error::from)?;
        Ok(true)
    })
    .await
}

pub(crate) fn spawn(state: AppState) {
    if state.read_only || state.history.is_err() {
        return;
    }
    tokio::spawn(async move {
        tokio::time::sleep(FIRST).await;
        loop {
            // A busy share passes: the next round tries again.
            if let Err(error) = refresh(&state).await {
                eprintln!("WARN {FILE}: {}", error.message);
            }
            tokio::time::sleep(EVERY).await;
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::history::{self, tests::serve};
    use serde_json::{json, Value};

    #[tokio::test]
    async fn the_file_follows_the_statistics_and_is_not_written_without_need() {
        let (share, folder) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
        let control = share.path().join("Control");
        std::fs::create_dir_all(&control).unwrap();
        let catalog = "<applications><application guid=\"{A}\"><Name>Tool</Name></application>\
                       <application guid=\"{B}\"><Name>Other</Name></application></applications>";
        std::fs::write(control.join("Applications.xml"), catalog).unwrap();
        let state = serve(share.path(), folder.path());
        let file = share.path().join(FILE);
        assert!(
            !refresh(&state).await.unwrap() && !file.exists(),
            "nothing is known yet"
        );

        let add = |id: &str, seconds: u64| {
            let app = json!({"Name": "tool", "Status": "done", "Seconds": seconds});
            let gone = json!({"Name": "Removed", "Status": "done", "Seconds": 9});
            let summary = json!({"UniqueId": id, "Result": "Success", "Applications": [app, gone]});
            history::finished(&state, "", id, now(), &summary);
        };
        let written = || async {
            // The history writes on a thread of its own.
            for _ in 0..100 {
                if refresh(&state).await.unwrap() {
                    return true;
                }
                tokio::time::sleep(Duration::from_millis(50)).await;
            }
            false
        };
        add("1", 100);
        assert!(written().await);
        let read = || serde_json::from_slice::<Value>(&std::fs::read(&file).unwrap()).unwrap();
        assert_eq!(read(), json!({"applications": {"{A}": {"seconds": 100, "runs": 1}}}));
        assert!(!refresh(&state).await.unwrap());
        add("2", 104);
        add("3", 400);
        history::stop(&state);
        assert!(!refresh(&state).await.unwrap(), "104 instead of 100 seconds is no news");
        std::fs::write(&file, "{broken").unwrap();
        assert!(refresh(&state).await.unwrap());
        assert_eq!(read()["applications"]["{A}"]["seconds"], 104);

        let mut locked = state.clone();
        locked.read_only = true;
        std::fs::write(&file, "{broken").unwrap();
        assert!(refresh(&locked).await.is_err());
        assert_eq!(std::fs::read_to_string(&file).unwrap(), "{broken");
    }
}
