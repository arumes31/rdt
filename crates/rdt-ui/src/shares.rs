//! Further shares for the switcher (`RDT_SHARES="Lab=\\lab01\RDT$;Offline media=E:\media"`).
//! Each one is served under `/s/<id>/` with its own state and the same tokens. The operator lists
//! them at startup: a request only picks one by its address and never supplies a path.

use std::path::{Path, PathBuf};

use serde::Serialize;

use crate::share::Share;

#[derive(Debug, Clone, Serialize)]
pub struct ShareLink {
    /// Empty for the share given on the command line, which is served at `/`.
    pub id: String,
    pub name: String,
    pub path: String,
}

/// The last component of a share path.
pub(crate) fn short_name(path: &str) -> String {
    path.split(['/', '\\'])
        .rfind(|part| !part.is_empty())
        .unwrap_or(path)
        .to_string()
}

/// Every share of this server. A folder with secrets must be in none of them.
pub(crate) fn folders(state: &crate::AppState) -> Vec<PathBuf> {
    let links = state.links.iter().map(|link| PathBuf::from(&link.path));
    links.chain([state.share.root().to_path_buf()]).collect()
}

/// `(id, name, path)` of every entry.
fn parse(setting: &str) -> Result<Vec<(String, String, PathBuf)>, String> {
    let mut list: Vec<(String, String, PathBuf)> = Vec::new();
    for entry in setting.split(';').map(str::trim).filter(|e| !e.is_empty()) {
        let (name, path) = entry
            .split_once('=')
            .map(|(name, path)| (name.trim(), path.trim()))
            .filter(|(name, path)| !name.is_empty() && !path.is_empty())
            .ok_or_else(|| format!("RDT_SHARES: '{entry}' is not Name=path"))?;
        let id = name
            .split(|c: char| !c.is_ascii_alphanumeric())
            .filter(|part| !part.is_empty())
            .collect::<Vec<_>>()
            .join("-")
            .to_ascii_lowercase();
        if id.is_empty() || list.iter().any(|(other, ..)| *other == id) {
            return Err(format!(
                "RDT_SHARES: '{name}' needs a name with letters or digits that no other entry has"
            ));
        }
        list.push((id, name.to_string(), PathBuf::from(path)));
    }
    Ok(list)
}

/// Open the shares of `setting`. One that is offline (unplugged media) is left out with a warning.
pub(crate) fn open(main: &Share, setting: Option<&str>) -> Result<(Vec<ShareLink>, Vec<Share>), String> {
    let mut links = vec![ShareLink {
        id: String::new(),
        name: short_name(&main.display_root()),
        path: main.display_root(),
    }];
    let mut shares: Vec<Share> = Vec::new();
    for (id, name, path) in parse(setting.unwrap_or_default())? {
        match open_one(&path) {
            // Two states on one share would each keep their own caches and monitoring list.
            Ok(share) if share.root() == main.root() || shares.iter().any(|s| s.root() == share.root()) => {
                eprintln!("WARN RDT_SHARES: {name} is listed twice and served once");
            }
            Ok(share) => {
                links.push(ShareLink {
                    id,
                    name,
                    path: share.display_root(),
                });
                shares.push(share);
            }
            Err(error) => eprintln!("WARN RDT_SHARES: {name} is not available: {error}"),
        }
    }
    Ok((links, shares))
}

fn open_one(path: &Path) -> Result<Share, String> {
    Share::new(path).map_err(|e| e.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn entries_get_url_ids_and_offline_shares_are_skipped() {
        let list = parse(r"Lab=\\lab01\RDT$; Offline media = E:\media;").unwrap();
        assert_eq!(list[0], ("lab".into(), "Lab".into(), PathBuf::from(r"\\lab01\RDT$")));
        assert_eq!(
            list[1],
            (
                "offline-media".into(),
                "Offline media".into(),
                PathBuf::from(r"E:\media")
            )
        );
        for bad in ["Lab", "=x", "Lab=", "Lab=a;lab=b", "###=a"] {
            assert!(parse(bad).is_err(), "{bad}");
        }
        let main = tempfile::tempdir().unwrap();
        let other = tempfile::tempdir().unwrap();
        let setting = format!(
            "Same={};Lab={};Gone={}",
            main.path().display(),
            other.path().display(),
            other.path().join("missing").display()
        );
        let (links, shares) = open(&Share::new(main.path()).unwrap(), Some(&setting)).unwrap();
        assert_eq!(shares.len(), 1);
        assert_eq!(links.iter().map(|l| l.id.as_str()).collect::<Vec<_>>(), ["", "lab"]);
        assert_eq!(short_name(r"\\srv\RDT$"), "RDT$");
    }
}
