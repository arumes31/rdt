//! Safe cleanup: unused content goes to an archive first, comes back with one command, and is deleted
//! only when it has been there for a chosen time.
//!
//! The archive is `.rdt-state\archive` of the share. No deployment, offline medium, site or share
//! sync reads that folder, and it is on the same volume, so moving takes no time and no space.

use super::catalog::{Catalog, Kind};
use super::storage::{self, Unused};
use super::walk::walk;
use super::{display, invalid, now, relative, share_root, stamp, Watch};
use crate::mutation::{ensure_plain, is_link, write_atomic, ShareLock};
use serde::{Deserialize, Serialize};
use std::fs;
use std::io;
use std::path::{Path, PathBuf};

const FOLDER: [&str; 2] = [".rdt-state", "archive"];
const MANIFEST: &str = "manifest.json";
/// A deployment that began before a change of the catalog may still read what is gone from it.
pub const IDLE_HOURS: u64 = 24;

/// Unused content that stays for now.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Kept {
    pub path: String,
    pub bytes: u64,
    pub why: String,
}

#[derive(Debug, Default, Serialize)]
pub struct Plan {
    pub take: Vec<Unused>,
    pub kept: Vec<Kept>,
    pub notes: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Item {
    pub path: String,
    pub bytes: u64,
    pub files: u64,
    pub why: String,
}

/// One cleanup: a folder in the archive with what it took.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Archive {
    pub id: String,
    /// Seconds since 1970.
    pub created: u64,
    pub items: Vec<Item>,
}

impl Archive {
    pub fn bytes(&self) -> u64 {
        self.items.iter().map(|i| i.bytes).sum()
    }
}

/// What a move did, and what it could not do.
#[derive(Debug, Default, Serialize)]
pub struct Outcome {
    pub archive: String,
    pub moved: Vec<Item>,
    pub problems: Vec<String>,
}

/// What a cleanup would take now.
pub fn plan(share: &Path, idle_hours: u64, watch: &Watch) -> io::Result<Plan> {
    let root = share_root(share)?;
    watch.begin("Reading the folders", 0);
    let inventory = walk(&root, watch, None)?;
    let catalog = Catalog::load(&root)?;
    let report = storage::report(&root, &catalog, &inventory, false, watch)?;
    Ok(sort_out(&root, &report, idle_hours))
}

/// What of a finished report can go, and what waits.
pub fn sort_out(root: &Path, report: &storage::Report, idle_hours: u64) -> Plan {
    let mut plan = Plan {
        notes: report.notes.clone(),
        ..Plan::default()
    };
    let quiet = now().saturating_sub(idle_hours * 3600);
    // A time nobody knows can be a moment ago.
    let recent = |time: Option<u64>| idle_hours > 0 && time.is_none_or(|t| t == 0 || t > quiet);
    for unused in report.unused.iter().cloned() {
        let key = unused.path.to_lowercase();
        let catalog = Kind::ALL
            .into_iter()
            .find(|k| key.starts_with(&format!("{}\\", k.folder().to_lowercase())))
            .unwrap_or(Kind::System)
            .catalog();
        let why = if recent(Some(unused.modified)) {
            format!("It changed less than {idle_hours} hours ago: somebody may still be adding it.")
        } else if recent(storage::changed(root, catalog)) {
            format!(
                "{catalog} changed less than {idle_hours} hours ago: a deployment that began before may still need it."
            )
        } else {
            plan.take.push(unused);
            continue;
        };
        plan.kept.push(Kept {
            path: unused.path,
            bytes: unused.bytes,
            why,
        });
    }
    plan
}

fn place(root: &Path) -> io::Result<PathBuf> {
    let relative: PathBuf = FOLDER.iter().collect();
    ensure_plain(root, &relative)?;
    Ok(root.join(relative))
}

fn save(folder: &Path, archive: &Archive) -> io::Result<()> {
    write_atomic(
        &folder.join(MANIFEST),
        &serde_json::to_vec_pretty(archive).map_err(io::Error::other)?,
    )
}

/// The path of an item, checked again: the manifest is a file somebody may have edited.
fn checked(root: &Path, path: &str) -> io::Result<PathBuf> {
    let clean = relative(path).ok_or_else(|| invalid(format!("'{path}' is no path in the share")))?;
    let clean = PathBuf::from(clean);
    ensure_plain(root, &clean)?;
    Ok(clean)
}

fn shift(from: &Path, to: &Path) -> io::Result<()> {
    if fs::symlink_metadata(to).is_ok() {
        return Err(io::Error::new(
            io::ErrorKind::AlreadyExists,
            format!("{} exists already", display(to)),
        ));
    }
    if let Some(parent) = to.parent() {
        fs::create_dir_all(parent)?;
    }
    fs::rename(from, to).map_err(|e| {
        let hint = if cfg!(windows) { ". Is a file in it open?" } else { "" };
        io::Error::new(e.kind(), format!("{}: {e}{hint}", display(from)))
    })
}

/// Move unused content to the archive. With `only`, nothing but these paths. The plan is made again
/// under the lock: a catalog may have changed since somebody looked at it.
pub fn archive(
    share: &Path,
    _lock: &ShareLock,
    idle_hours: u64,
    only: Option<&[String]>,
    watch: &Watch,
) -> io::Result<Outcome> {
    let root = share_root(share)?;
    let mut take = plan(&root, idle_hours, watch)?.take;
    let mut outcome = Outcome::default();
    if let Some(only) = only {
        let wanted = |path: &str| only.iter().any(|o| o.eq_ignore_ascii_case(path));
        take.retain(|u| wanted(&u.path));
        for path in only
            .iter()
            .filter(|o| !take.iter().any(|u| u.path.eq_ignore_ascii_case(o)))
        {
            outcome
                .problems
                .push(format!("{path} is not unused any more and stays."));
        }
    }
    if take.is_empty() {
        return Ok(outcome);
    }
    // The recorded hash of a file goes with it, and comes back with it.
    let records: Vec<Unused> = take
        .iter()
        .filter_map(|unused| {
            let path = format!("{}{}", unused.path, storage::RECORD);
            let meta = fs::metadata(root.join(relative(&path)?)).ok()?;
            Some(Unused {
                path,
                bytes: meta.len(),
                files: 1,
                why: "The recorded hash of the file above.".into(),
                ..unused.clone()
            })
        })
        .collect();
    take.extend(records);
    let created = now();
    let base = place(&root)?;
    let id = (1..)
        .map(|n| {
            if n == 1 {
                stamp(created)
            } else {
                format!("{}-{n}", stamp(created))
            }
        })
        .find(|id| !base.join(id).exists())
        .expect("a free name");
    let folder = base.join(&id);
    let mut archive = Archive {
        id: id.clone(),
        created,
        items: take
            .into_iter()
            .map(|u| Item {
                path: u.path,
                bytes: u.bytes,
                files: u.files,
                why: u.why,
            })
            .collect(),
    };
    // Written first: after a crash in the middle, a restore still knows every item.
    save(&folder, &archive)?;
    watch.begin("Moving to the archive", archive.items.len() as u64);
    let mut stopped = false;
    archive.items.retain(|item| {
        stopped |= watch.check().is_err();
        if stopped {
            return false;
        }
        watch.add(1);
        let moved =
            checked(&root, &item.path).and_then(|path| shift(&root.join(&path), &folder.join("files").join(&path)));
        if let Err(error) = &moved {
            outcome.problems.push(error.to_string());
        }
        moved.is_ok()
    });
    if stopped {
        outcome
            .problems
            .push("Cancelled. What was moved until then is in the archive.".into());
    }
    if archive.items.is_empty() {
        remove_tree(&folder)?;
    } else {
        save(&folder, &archive)?;
        outcome.archive = id;
    }
    outcome.moved = archive.items;
    Ok(outcome)
}

/// Every cleanup that is still in the archive, the newest first.
pub fn list(share: &Path) -> io::Result<Vec<Archive>> {
    let root = share_root(share)?;
    let entries = match fs::read_dir(place(&root)?) {
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(Vec::new()),
        entries => entries?,
    };
    let mut found = Vec::new();
    for entry in entries {
        let folder = entry?.path();
        let Ok(bytes) = fs::read(folder.join(MANIFEST)) else {
            continue;
        };
        let mut archive: Archive = serde_json::from_slice(&bytes).map_err(|e| {
            io::Error::new(
                io::ErrorKind::InvalidData,
                format!("{}: {e}", display(&folder.join(MANIFEST))),
            )
        })?;
        // The name of the folder counts, not what the file says.
        archive.id = folder.file_name().unwrap_or_default().to_string_lossy().into_owned();
        found.push(archive);
    }
    found.sort_by(|a, b| b.id.cmp(&a.id));
    Ok(found)
}

fn find(share: &Path, id: &str) -> io::Result<Archive> {
    list(share)?.into_iter().find(|a| a.id == id).ok_or_else(|| {
        io::Error::new(
            io::ErrorKind::NotFound,
            format!("there is no archive {id}; 'rdt cleanup list' shows them"),
        )
    })
}

/// Put everything of one cleanup back in its place. Nothing is overwritten.
pub fn restore(share: &Path, _lock: &ShareLock, id: &str, watch: &Watch) -> io::Result<Outcome> {
    let root = share_root(share)?;
    let mut archive = find(&root, id)?;
    let folder = place(&root)?.join(&archive.id);
    let mut outcome = Outcome {
        archive: archive.id.clone(),
        ..Outcome::default()
    };
    watch.begin("Moving back", archive.items.len() as u64);
    archive.items.retain(|item| {
        watch.add(1);
        let moved = watch.check().and_then(|()| {
            let path = checked(&root, &item.path)?;
            let from = folder.join("files").join(&path);
            // The cleanup stopped before it moved this one.
            if !from.exists() && root.join(&path).exists() {
                return Ok(());
            }
            shift(&from, &root.join(&path))
        });
        match moved {
            Ok(()) => {
                outcome.moved.push(item.clone());
                false
            }
            Err(error) => {
                outcome.problems.push(error.to_string());
                true
            }
        }
    });
    if archive.items.is_empty() {
        remove_tree(&folder)?;
    } else {
        save(&folder, &archive)?;
    }
    Ok(outcome)
}

/// The cleanups that are in the archive for at least `days` days.
pub fn expired(share: &Path, days: u64) -> io::Result<Vec<Archive>> {
    if days == 0 {
        return Err(invalid("choose an age of at least 1 day"));
    }
    let limit = now().saturating_sub(days.saturating_mul(86400));
    Ok(list(share)?.into_iter().filter(|a| a.created <= limit).collect())
}

/// Delete them for good.
pub fn purge(share: &Path, _lock: &ShareLock, days: u64, watch: &Watch) -> io::Result<Vec<Archive>> {
    let root = share_root(share)?;
    let gone = expired(&root, days)?;
    let base = place(&root)?;
    watch.begin("Deleting from the archive", gone.len() as u64);
    for archive in &gone {
        watch.check()?;
        let folder = base.join(&archive.id);
        // The list goes last: without it nobody would find what a crash left of the files.
        if folder.join("files").exists() {
            remove_tree(&folder.join("files"))?;
        }
        remove_tree(&folder)?;
        watch.add(1);
    }
    Ok(gone)
}

/// Delete a folder with read-only files in it. Links are removed, not followed.
fn remove_tree(folder: &Path) -> io::Result<()> {
    for entry in fs::read_dir(folder)? {
        let entry = entry?;
        let path = entry.path();
        let meta = fs::symlink_metadata(&path)?;
        if is_link(&meta) {
            // A link to a folder is deleted as a folder on Windows.
            fs::remove_file(&path).or_else(|_| fs::remove_dir(&path))?;
        } else if meta.is_dir() {
            remove_tree(&path)?;
        } else {
            crate::share::make_writable(&path)?;
            fs::remove_file(&path)?;
        }
    }
    fs::remove_dir(folder)
}

#[cfg(test)]
mod tests {
    use super::super::testing::{self, seed};
    use super::*;

    fn old(root: &Path) -> ShareLock {
        testing::share(root);
        seed(
            root,
            &[
                ("Applications/Old/setup.exe", "MZ"),
                ("Applications/Old/sub/data.txt", "data"),
                ("Packages/KB1/kb.msu", "update"),
                ("Servicing/Previous/install.wim", "image"),
                ("Servicing/Previous/install.wim.hash.json", "{}"),
                ("Control/Packages.xml", "<packages/>"),
            ],
        );
        ShareLock::acquire(root).unwrap()
    }

    #[test]
    fn content_goes_to_the_archive_and_comes_back() {
        let dir = tempfile::tempdir().unwrap();
        let lock = old(dir.path());
        let watch = Watch::default();
        let fresh = plan(dir.path(), IDLE_HOURS, &watch).unwrap();
        assert!(fresh.take.is_empty() && fresh.kept.len() == 3);
        assert!(fresh.kept[0].why.contains("less than 24 hours"));
        let nothing = archive(dir.path(), &lock, IDLE_HOURS, None, &watch).unwrap();
        assert!(nothing.moved.is_empty() && list(dir.path()).unwrap().is_empty());

        let done = archive(dir.path(), &lock, 0, None, &watch).unwrap();
        assert_eq!(done.moved.len(), 4, "{done:?}");
        assert!(!dir.path().join("Servicing/Previous/install.wim.hash.json").exists());
        assert!(!dir.path().join("Applications/Old").exists() && dir.path().join("Applications/Tool").exists());
        let kept = list(dir.path()).unwrap();
        assert_eq!(
            (kept.len(), kept[0].id.as_str(), kept[0].bytes()),
            (1, done.archive.as_str(), 19)
        );
        assert!(
            plan(dir.path(), 0, &watch).unwrap().take.is_empty(),
            "the archive itself is no content"
        );

        // Somebody has put something else in one of the places.
        seed(dir.path(), &[("Packages/KB1/new.msu", "")]);
        let back = restore(dir.path(), &lock, &done.archive, &watch).unwrap();
        assert_eq!((back.moved.len(), back.problems.len()), (3, 1));
        assert!(back.problems[0].contains("exists already"));
        assert_eq!(
            fs::read_to_string(dir.path().join("Applications/Old/sub/data.txt")).unwrap(),
            "data"
        );
        fs::remove_dir_all(dir.path().join("Packages/KB1")).unwrap();
        assert!(restore(dir.path(), &lock, &done.archive, &watch)
            .unwrap()
            .problems
            .is_empty());
        assert!(dir.path().join("Packages/KB1/kb.msu").is_file() && list(dir.path()).unwrap().is_empty());
        let error = restore(dir.path(), &lock, "../../x", &watch).unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::NotFound);
    }

    #[test]
    fn only_chosen_paths_move_and_the_age_decides_what_is_deleted() {
        let dir = tempfile::tempdir().unwrap();
        let lock = old(dir.path());
        let watch = Watch::default();
        let only = [
            r"packages\kb1".to_string(),
            r"Applications\Tool".to_string(),
            r"..\outside".to_string(),
        ];
        let done = archive(dir.path(), &lock, 0, Some(&only), &watch).unwrap();
        assert_eq!(done.moved.len(), 1);
        assert_eq!(done.problems.len(), 2);
        assert!(dir.path().join("Applications/Old").exists());

        assert!(purge(dir.path(), &lock, 0, &watch).is_err());
        assert!(purge(dir.path(), &lock, 1, &watch).unwrap().is_empty());
        let manifest = dir.path().join(".rdt-state/archive").join(&done.archive).join(MANIFEST);
        let mut archive = list(dir.path()).unwrap().remove(0);
        archive.created -= 2 * 86400;
        archive.items[0].path = r"..\outside".into();
        fs::write(&manifest, serde_json::to_vec(&archive).unwrap()).unwrap();
        let refused = restore(dir.path(), &lock, &done.archive, &watch).unwrap();
        assert!(refused.moved.is_empty() && refused.problems[0].contains("no path in the share"));
        assert_eq!(purge(dir.path(), &lock, 1, &watch).unwrap().len(), 1);
        assert!(!manifest.parent().unwrap().exists());
    }
}
