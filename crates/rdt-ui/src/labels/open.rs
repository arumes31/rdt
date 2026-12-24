//! Labels that are not printed yet. The runs of the job are forgotten after a while; a printer can be off for longer.

use std::sync::Mutex;

use serde::{Deserialize, Serialize};

use crate::jobs;
use crate::share::Share;

const FILE: &str = "labels.json";
const MOST: usize = 1000;

/// One label on one printer.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct Open {
    pub summary: String,
    pub printer: String,
    pub computer: String,
    pub since: u64,
    /// Why it is not printed. Empty: nobody tried yet.
    #[serde(default)]
    pub error: String,
}

impl Open {
    fn is(&self, summary: &str, printer: &str) -> bool {
        self.summary == summary && self.printer == printer
    }
}

static LOCK: Mutex<()> = Mutex::new(());

pub(super) fn list(share: &Share) -> Vec<Open> {
    let path = share.root().join(jobs::FOLDER).join(FILE);
    let bytes = std::fs::read(&path).unwrap_or_else(|_| b"[]".to_vec());
    serde_json::from_slice(&bytes).unwrap_or_else(|error| {
        eprintln!("WARN labels: {}: {error}", path.display());
        Vec::new()
    })
}

fn change(share: &Share, edit: impl FnOnce(&mut Vec<Open>)) -> Result<(), String> {
    let _lock = LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let before = list(share);
    let mut now = before.clone();
    edit(&mut now);
    now.drain(..now.len().saturating_sub(MOST));
    if now == before {
        return Ok(());
    }
    let folder = jobs::folder(share.root()).map_err(|e| e.to_string())?;
    std::fs::create_dir_all(&folder).map_err(|e| e.to_string())?;
    let text = serde_json::to_vec_pretty(&now).map_err(|e| e.to_string())?;
    rdt_share::mutation::write_atomic(&folder.join(FILE), &text).map_err(|e| e.to_string())
}

/// Note a label that is to be printed, or why it was not.
pub(super) fn add(share: &Share, label: Open) -> Result<(), String> {
    change(share, |open| {
        match open.iter_mut().find(|known| known.is(&label.summary, &label.printer)) {
            Some(known) => known.error = label.error,
            None => open.push(label),
        }
    })
}

/// It is printed, or never will be.
pub(super) fn remove(share: &Share, summary: &str, printer: &str) -> Result<(), String> {
    change(share, |open| open.retain(|known| !known.is(summary, printer)))
}
