//! One look at every file of a share, by several threads: over a network each folder costs a round trip.

use super::{shown, Watch};
use crate::mutation::is_link;
use std::collections::HashMap;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::{Condvar, Mutex, PoisonError};
use std::time::UNIX_EPOCH;

/// Whether an account can read a file or folder.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Access {
    /// Nobody asked.
    #[default]
    Unchecked,
    Readable,
    Denied,
    /// The rights themselves cannot be read by who runs this.
    Unknown,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Entry {
    /// Relative to the share, with `/`.
    pub path: String,
    pub size: u64,
    /// Seconds since 1970.
    pub modified: u64,
    pub dir: bool,
    pub access: Access,
}

#[derive(Debug, Default)]
pub struct Inventory {
    /// Sorted by path without regard to case: a folder comes right before what it holds.
    pub entries: Vec<Entry>,
    by_key: HashMap<String, usize>,
    /// Folders and files that could not be looked at, and why.
    pub unreadable: Vec<(String, String)>,
    /// Hidden copies of content, unfinished or left by work that was cut off.
    pub unfinished: Vec<String>,
}

/// Asked for every file and folder: its full path, and whether it is a folder.
pub type Probe<'a> = &'a (dyn Fn(&Path, bool) -> Access + Sync);

impl Inventory {
    /// Of files that somebody listed already.
    pub(super) fn of(entries: Vec<Entry>) -> Self {
        Inventory {
            entries,
            ..Inventory::default()
        }
    }

    pub fn get(&self, path: &str) -> Option<&Entry> {
        self.by_key.get(&path.to_lowercase()).map(|&at| &self.entries[at])
    }

    pub fn has_file(&self, path: &str) -> bool {
        self.get(path).is_some_and(|e| !e.dir)
    }

    pub fn has_dir(&self, path: &str) -> bool {
        self.get(path).is_some_and(|e| e.dir)
    }

    /// The folder `path` and everything in it. An empty path is the whole share.
    pub fn below<'a>(&'a self, path: &str) -> impl Iterator<Item = &'a Entry> {
        let key = path.to_lowercase();
        let start = if key.is_empty() {
            Some(0)
        } else {
            self.by_key.get(&key).copied()
        };
        self.entries[start.unwrap_or(self.entries.len())..]
            .iter()
            .take_while(move |e| is_below(&e.path.to_lowercase(), &key))
    }

    /// What lies directly in a folder.
    pub fn children<'a>(&'a self, path: &str) -> impl Iterator<Item = &'a Entry> {
        let skip = if path.is_empty() { 0 } else { path.len() + 1 };
        let top = path.to_lowercase();
        self.below(path)
            .filter(move |e| e.path.to_lowercase() != top && e.path.get(skip..).is_some_and(|rest| !rest.contains('/')))
    }
}

/// `path` is `folder` or lies in it. Both in lower case.
pub(crate) fn is_below(path: &str, folder: &str) -> bool {
    folder.is_empty()
        || path
            .strip_prefix(folder)
            .is_some_and(|rest| rest.is_empty() || rest.starts_with('/'))
}

struct Queue {
    folders: Vec<PathBuf>,
    /// Threads that read a folder and may still add some.
    busy: usize,
    failed: Option<io::Error>,
}

/// List `root` without the folders the tools keep their own state in. Links are left out: they can
/// point anywhere.
pub fn walk(root: &Path, watch: &Watch, probe: Option<Probe<'_>>) -> io::Result<Inventory> {
    let queue = Mutex::new(Queue {
        folders: vec![PathBuf::new()],
        busy: 0,
        failed: None,
    });
    let more = Condvar::new();
    let lock = || queue.lock().unwrap_or_else(PoisonError::into_inner);
    let threads = std::thread::available_parallelism().map_or(4, usize::from).clamp(4, 16);
    let work = || {
        let mut found = Inventory::default();
        loop {
            let folder = {
                let mut state = lock();
                loop {
                    if state.failed.is_some() {
                        return found;
                    }
                    if let Some(folder) = state.folders.pop() {
                        state.busy += 1;
                        break folder;
                    }
                    if state.busy == 0 {
                        more.notify_all();
                        return found;
                    }
                    state = more.wait(state).unwrap_or_else(PoisonError::into_inner);
                }
            };
            let listed = watch.check().map(|()| list(root, &folder, probe, &mut found));
            let mut state = lock();
            state.busy -= 1;
            match listed {
                Ok(folders) => state.folders.extend(folders),
                Err(error) => state.failed = Some(error),
            }
            drop(state);
            more.notify_all();
            watch.add(1);
        }
    };
    let mut all = Inventory::default();
    std::thread::scope(|scope| {
        let workers: Vec<_> = (0..threads).map(|_| scope.spawn(work)).collect();
        for worker in workers {
            if let Ok(part) = worker.join() {
                all.entries.extend(part.entries);
                all.unreadable.extend(part.unreadable);
                all.unfinished.extend(part.unfinished);
            }
        }
    });
    if let Some(error) = queue.into_inner().unwrap_or_else(PoisonError::into_inner).failed {
        return Err(error);
    }
    // `/` sorts before every character a name can have, so that `a/b` stays with `a` and not behind `a b`.
    all.entries
        .sort_by_cached_key(|e| e.path.to_lowercase().replace('/', "\u{1}"));
    all.by_key = all
        .entries
        .iter()
        .enumerate()
        .map(|(at, e)| (e.path.to_lowercase(), at))
        .collect();
    all.unreadable.sort();
    all.unfinished.sort();
    Ok(all)
}

fn list(root: &Path, folder: &Path, probe: Option<Probe<'_>>, found: &mut Inventory) -> Vec<PathBuf> {
    let mut folders = Vec::new();
    let place = folder.to_string_lossy().replace('\\', "/");
    let entries = match fs::read_dir(root.join(folder)) {
        Ok(entries) => entries,
        Err(error) => {
            found.unreadable.push((shown(&place), error.to_string()));
            return folders;
        }
    };
    for entry in entries {
        let entry = match entry {
            Ok(entry) => entry,
            Err(error) => {
                found.unreadable.push((shown(&place), error.to_string()));
                continue;
            }
        };
        let name = entry.file_name();
        // Staging, the driver pool and the lock belong to the tools.
        if name.to_string_lossy().starts_with(".rdt-") {
            const COPIES: [&str; 4] = [".rdt-wim-", crate::media::IMPORT_PREFIX, ".rdt-copy-", ".rdt-rollback-"];
            if COPIES.iter().any(|prefix| name.to_string_lossy().starts_with(prefix)) {
                let path = folder.join(&name).to_string_lossy().replace('\\', "/");
                found.unfinished.push(path);
            }
            continue;
        }
        let meta = match entry.metadata() {
            Ok(meta) => meta,
            Err(error) => {
                let path = folder.join(&name).to_string_lossy().replace('\\', "/");
                found.unreadable.push((shown(&path), error.to_string()));
                continue;
            }
        };
        if is_link(&meta) {
            continue;
        }
        let path = folder.join(&name);
        found.entries.push(Entry {
            path: path.to_string_lossy().replace('\\', "/"),
            size: if meta.is_dir() { 0 } else { meta.len() },
            modified: meta
                .modified()
                .ok()
                .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
                .map_or(0, |d| d.as_secs()),
            dir: meta.is_dir(),
            access: probe.map_or(Access::Unchecked, |ask| ask(&root.join(&path), meta.is_dir())),
        });
        if meta.is_dir() {
            folders.push(path);
        }
    }
    folders
}

#[cfg(test)]
mod tests {
    use super::super::testing::seed;
    use super::*;

    #[test]
    fn finds_everything_once_and_answers_without_regard_to_case() {
        let dir = tempfile::tempdir().unwrap();
        seed(
            dir.path(),
            &[
                ("Applications/A/setup.exe", "MZ"),
                ("Applications/A b/x.txt", ""),
                ("Applications/A/sub/deep.txt", "12345"),
                (".rdt-state/write.lock", ""),
                ("DriverPacks/.rdt-payloads/x", ""),
            ],
        );
        for i in 0..200 {
            fs::create_dir_all(dir.path().join(format!("Many/{i}/x"))).unwrap();
        }
        let watch = Watch::default();
        let all = walk(dir.path(), &watch, None).unwrap();
        assert_eq!(all.entries.len(), 2 + 1 + 1 + 3 + 2 + 1 + 400 - 1);
        assert!(all.has_file("applications/a/SETUP.EXE") && all.has_dir("Applications/A"));
        assert!(!all.has_file("Applications/A") && all.get(".rdt-state").is_none());
        let below: Vec<_> = all.below("Applications/A").map(|e| e.path.as_str()).collect();
        assert_eq!(
            below,
            [
                "Applications/A",
                "Applications/A/setup.exe",
                "Applications/A/sub",
                "Applications/A/sub/deep.txt"
            ]
        );
        assert_eq!(all.children("Applications").count(), 2);
        assert_eq!(all.children("").count(), 3);
        assert_eq!(all.below("Nothing").count(), 0);
        assert_eq!(watch.progress().done, 1 + 2 + 3 + 1 + 1 + 400 - 1);
    }

    /// Data Deduplication leaves such files behind: a reparse point that is no link.
    #[cfg(windows)]
    #[test]
    fn a_reparse_point_that_is_no_link_is_a_file() {
        let dir = tempfile::tempdir().unwrap();
        seed(dir.path(), &[("a/setup.exe", "")]);
        super::super::testing::reparse(&dir.path().join("a/setup.exe"));
        let all = walk(dir.path(), &Watch::default(), None).unwrap();
        assert!(all.has_file("a/setup.exe"));
    }

    #[test]
    fn stops_when_cancelled_and_passes_on_the_answer_of_the_probe() {
        let dir = tempfile::tempdir().unwrap();
        seed(dir.path(), &[("a/one.txt", ""), ("a/two.txt", "")]);
        let probe = |path: &Path, _: bool| {
            if path.ends_with("two.txt") {
                Access::Denied
            } else {
                Access::Readable
            }
        };
        let all = walk(dir.path(), &Watch::default(), Some(&probe)).unwrap();
        assert_eq!(all.get("a/two.txt").unwrap().access, Access::Denied);
        assert_eq!(all.get("a").unwrap().access, Access::Readable);
        let watch = Watch::default();
        watch.cancel();
        assert_eq!(
            walk(dir.path(), &watch, None).unwrap_err().kind(),
            io::ErrorKind::Interrupted
        );
    }
}
