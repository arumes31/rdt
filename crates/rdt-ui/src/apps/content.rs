//! Hashes for peer caching (`PeerCache=YES`, `PeerCache.ps1`): PCs that deploy at the same time fetch
//! images, driver packs and applications from each other. What a PC received counts only when its SHA-256
//! is the one the server recorded.
//!
//! An image has its record beside it ([`filehash`]). A folder has `rdt-files.json` in it: its files in the
//! order they are hashed, one after the other as if they were one file.

use std::io::Read;
use std::path::{Path, PathBuf};
use std::time::UNIX_EPOCH;

use serde::{Deserialize, Serialize};

use crate::filehash;
use crate::jobs::Run;
use crate::share::Share;

pub(crate) const JOB: &str = "peer-content";
const LIST: &str = "rdt-files.json";
/// Smaller content comes from the share just as fast.
const MIN_BYTES: u64 = 50 * 1024 * 1024;
const MAX_FILES: usize = 100_000;
const MAX_DEPTH: usize = 30;

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
struct File {
    /// Relative to the folder, with backslashes.
    path: String,
    size: u64,
    /// Milliseconds since 1970, to see whether the folder changed.
    modified: u64,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
struct Folder {
    sha256: String,
    size: u64,
    files: Vec<File>,
}

/// Every file of a folder in a fixed order. A folder with links is an error: a PC would not get the same.
fn scan(root: &Path, folder: &Path, prefix: &str, depth: usize, out: &mut Vec<File>) -> Result<(), String> {
    let shown = |error: std::io::Error| format!("{}: {error}", folder.display());
    if depth > MAX_DEPTH {
        return Err(format!("{} has too many folders in each other", root.display()));
    }
    for entry in std::fs::read_dir(folder).map_err(shown)? {
        let entry = entry.map_err(shown)?;
        let name = entry
            .file_name()
            .into_string()
            .map_err(|_| format!("{} has a file whose name cannot be read", folder.display()))?;
        let meta = entry.metadata().map_err(shown)?;
        if name.starts_with(".rdt-") || (prefix.is_empty() && name == LIST) {
            continue;
        }
        let path = format!("{prefix}{name}");
        if rdt_share::mutation::is_link(&meta) {
            return Err(format!("{path} is a link"));
        }
        if meta.is_dir() {
            scan(root, &entry.path(), &format!("{path}\\"), depth + 1, out)?;
        } else {
            let modified = meta.modified().map_err(shown)?.duration_since(UNIX_EPOCH);
            out.push(File {
                path,
                size: meta.len(),
                modified: modified.map_or(0, |d| d.as_millis() as u64),
            });
            if out.len() > MAX_FILES {
                return Err(format!("{} has more than {MAX_FILES} files", root.display()));
            }
        }
    }
    Ok(())
}

fn list(root: &Path) -> Result<Vec<File>, String> {
    let mut files = Vec::new();
    scan(root, root, "", 0, &mut files)?;
    files.sort_by(|a, b| a.path.cmp(&b.path));
    Ok(files)
}

enum Outcome {
    Recorded(u64),
    Current,
    Small,
}

/// Record the content of a folder unless it is as it was. `lock` is taken only to write.
fn ensure<L>(
    root: &Path,
    min: u64,
    stop: &dyn Fn() -> bool,
    progress: &dyn Fn(u64, u64),
    lock: impl FnOnce() -> Result<L, String>,
) -> Result<Outcome, String> {
    let record = root.join(LIST);
    let files = list(root)?;
    let size: u64 = files.iter().map(|file| file.size).sum();
    if size < min {
        return Ok(Outcome::Small);
    }
    let before = std::fs::read(&record)
        .ok()
        .and_then(|bytes| serde_json::from_slice::<Folder>(&bytes).ok());
    if before.is_some_and(|before| before.files == files) {
        return Ok(Outcome::Current);
    }
    let mut hash = ring::digest::Context::new(&ring::digest::SHA256);
    let mut buffer = vec![0u8; 1024 * 1024];
    let mut done = 0;
    for file in &files {
        let path = root.join(file.path.split('\\').collect::<PathBuf>());
        let shown = |error: std::io::Error| format!("{}: {error}", path.display());
        let mut input = std::fs::File::open(&path).map_err(shown)?;
        loop {
            if stop() {
                return Err("cancelled".into());
            }
            let count = input.read(&mut buffer).map_err(shown)?;
            if count == 0 {
                break;
            }
            hash.update(&buffer[..count]);
            done += count as u64;
            progress(done, size);
        }
    }
    let folder = Folder {
        sha256: rdt_agent::util::hex(hash.finish().as_ref()),
        size,
        files,
    };
    let _lock = lock()?;
    if list(root)? != folder.files {
        return Err(format!("{} changed while it was read; try again", root.display()));
    }
    let text = serde_json::to_vec(&folder).map_err(|e| e.to_string())?;
    rdt_share::mutation::write_atomic(&record, &text).map_err(|e| format!("{}: {e}", record.display()))?;
    Ok(Outcome::Recorded(size))
}

/// The folders PCs may fetch from each other, with the name for the log.
fn folders(share: &Share) -> Result<Vec<(String, PathBuf)>, String> {
    let mut out: Vec<(String, PathBuf)> = crate::ops::scan_driver_packs(share.root())
        .into_iter()
        .filter(|pack| pack.complete)
        .map(|pack| {
            let make: PathBuf = pack.make.split('\\').collect();
            let folder = share.root().join("DriverPacks").join(make).join(&pack.key);
            (format!("Driver pack {} {}", pack.make, pack.key), folder)
        })
        .collect();
    for app in share.applications().map_err(|e| e.to_string())? {
        // The kept installers of a winget application have a record each.
        if app.run_from_share || !app.winget_cache.is_empty() {
            continue;
        }
        if let Some(folder) = super::pins::folder(share, &app) {
            if out.iter().all(|(_, known)| *known != folder) {
                out.push((app.name, folder));
            }
        }
    }
    Ok(out)
}

pub(crate) fn run(run: &Run) -> Result<String, String> {
    let share = &run.state.share;
    let lock = || {
        rdt_share::mutation::ShareLock::acquire_within(share.root(), rdt_share::mutation::BUSY_TIMEOUT)
            .map_err(|e| e.to_string())
    };
    let stop = || run.cancelled();
    let (mut recorded, mut current, mut failed) = (0, 0, 0);
    let mut fail = |name: &str, error: String| -> Result<(), String> {
        run.check()?;
        failed += 1;
        run.log(&format!("{name}: {error}"));
        run.result(name, false, &error);
        Ok(())
    };
    let mut images: Vec<PathBuf> = Vec::new();
    for os in share.operating_systems().map_err(|e| e.to_string())? {
        run.check()?;
        let Ok(file) = share.resolve(&os.image_file) else {
            continue;
        };
        if !file.is_file() || images.contains(&file) {
            continue;
        }
        run.progress(&os.image_file, 0, 0);
        match filehash::ensure(&file, &stop, lock) {
            Ok((_, true)) => {
                recorded += 1;
                run.log(&format!("{}: recorded", os.image_file));
            }
            Ok(_) => current += 1,
            Err(error) => fail(&os.image_file, error)?,
        }
        images.push(file);
    }
    for (name, folder) in folders(share)? {
        run.check()?;
        let progress = |done, total| run.progress(&name, done, total);
        match ensure(&folder, MIN_BYTES, &stop, &progress, lock) {
            Ok(Outcome::Recorded(size)) => {
                recorded += 1;
                run.log(&format!(
                    "{name}: recorded, {}",
                    rdt_agent::site::prepare::size_text(size)
                ));
            }
            Ok(Outcome::Current) => current += 1,
            Ok(Outcome::Small) => {}
            Err(error) => fail(&name, error)?,
        }
    }
    let text = format!("{recorded} recorded, {current} current, {failed} failed");
    if failed > 0 {
        Err(text)
    } else {
        Ok(text)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn go(root: &Path, min: u64) -> Result<Outcome, String> {
        ensure(root, min, &|| false, &|_, _| {}, || Ok(()))
    }

    #[test]
    fn a_folder_is_hashed_as_one_file_and_again_only_after_a_change() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        std::fs::create_dir_all(root.join("b")).unwrap();
        std::fs::write(root.join("b/two.sys"), b"two").unwrap();
        std::fs::write(root.join("a.inf"), b"one").unwrap();
        std::fs::write(root.join("empty"), b"").unwrap();
        assert!(matches!(go(root, 100), Ok(Outcome::Small)));
        assert!(!root.join(LIST).exists());
        assert!(matches!(go(root, 1), Ok(Outcome::Recorded(6))));
        let folder: Folder = serde_json::from_slice(&std::fs::read(root.join(LIST)).unwrap()).unwrap();
        assert_eq!(folder.sha256, rdt_agent::util::sha256(b"onetwo"));
        let names: Vec<_> = folder.files.iter().map(|f| f.path.as_str()).collect();
        assert_eq!(
            names,
            ["a.inf", "b\\two.sys", "empty"],
            "the list is not part of itself"
        );
        assert!(matches!(go(root, 1), Ok(Outcome::Current)));
        std::fs::write(root.join("new.txt"), b"x").unwrap();
        assert!(matches!(go(root, 1), Ok(Outcome::Recorded(7))));
    }

    #[test]
    fn a_stopped_or_changed_folder_gets_no_record() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        std::fs::write(root.join("a"), b"one").unwrap();
        assert!(ensure(root, 1, &|| true, &|_, _| {}, || Ok(())).is_err());
        let changed = ensure(root, 1, &|| false, &|_, _| {}, || {
            std::fs::write(root.join("a"), b"other").unwrap();
            Ok(())
        });
        assert!(changed.is_err_and(|e| e.contains("changed while")));
        assert!(!root.join(LIST).exists());
    }
}
