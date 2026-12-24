//! Hashes for peer caching (`PeerCache=YES`, `PeerCache.ps1`): PCs that deploy at the same time fetch
//! images, driver packs and applications from each other, in pieces. A PC takes a piece only when its
//! SHA-256 is the one the server recorded here.
//!
//! The list of a folder is `rdt-files.json` in it, that of a single file `<file>.pieces.json` beside it.
//! The files of a folder count as one file: one after the other, in the order of the list.

use std::io::Read;
use std::path::{Path, PathBuf};
use std::time::UNIX_EPOCH;

use ring::digest::{Context, SHA256};
use serde::{Deserialize, Serialize};

use crate::filehash;
use crate::jobs::Run;
use crate::share::Share;

pub(crate) const JOB: &str = "peer-content";
const LIST: &str = "rdt-files.json";
const PIECES: &str = ".pieces.json";
const PIECE: usize = 4 * 1024 * 1024;
/// Smaller content comes from the share just as fast.
const MIN_BYTES: u64 = 50 * 1024 * 1024;
const MAX_FILES: usize = 100_000;
const MAX_DEPTH: usize = 30;

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
struct File {
    /// Relative to the folder, with backslashes.
    path: String,
    size: u64,
    /// Milliseconds since 1970, to see whether the content changed.
    modified: u64,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct Content {
    /// Of everything together. PCs that know it can read what others send.
    sha256: String,
    size: u64,
    piece_size: usize,
    pieces: Vec<String>,
    files: Vec<File>,
}

fn file_entry(path: String, meta: &std::fs::Metadata) -> std::io::Result<File> {
    let modified = meta.modified()?.duration_since(UNIX_EPOCH);
    Ok(File {
        path,
        size: meta.len(),
        modified: modified.map_or(0, |d| d.as_millis() as u64),
    })
}

/// Every file of a folder. One with links is an error: a PC would not get the same.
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
            out.push(file_entry(path, &meta).map_err(shown)?);
            if out.len() > MAX_FILES {
                return Err(format!("{} has more than {MAX_FILES} files", root.display()));
            }
        }
    }
    Ok(())
}

/// Where the list of `path` is, the folder its files are in, and those files in order.
fn look(path: &Path) -> Result<(PathBuf, PathBuf, Vec<File>), String> {
    let shown = |error: std::io::Error| format!("{}: {error}", path.display());
    let meta = std::fs::metadata(path).map_err(shown)?;
    if meta.is_dir() {
        let mut files = Vec::new();
        scan(path, path, "", 0, &mut files)?;
        files.sort_by(|a, b| a.path.cmp(&b.path));
        return Ok((path.join(LIST), path.to_path_buf(), files));
    }
    let name = path.file_name().unwrap_or_default().to_string_lossy().into_owned();
    let list = path.with_file_name(format!("{name}{PIECES}"));
    let folder = path.parent().unwrap_or(path).to_path_buf();
    Ok((list, folder, vec![file_entry(name, &meta).map_err(shown)?]))
}

enum Outcome {
    Recorded(u64),
    Current,
    Small,
}

/// Record the content of a file or folder unless it is as it was. `lock` is taken only to write.
fn ensure<L>(
    path: &Path,
    min: u64,
    stop: &dyn Fn() -> bool,
    progress: &dyn Fn(u64, u64),
    lock: impl FnOnce() -> Result<L, String>,
) -> Result<Outcome, String> {
    let (list, folder, files) = look(path)?;
    let size: u64 = files.iter().map(|file| file.size).sum();
    if size < min {
        return Ok(Outcome::Small);
    }
    let before = std::fs::read(&list)
        .ok()
        .and_then(|b| serde_json::from_slice::<Content>(&b).ok());
    if before.is_some_and(|before| before.files == files && before.piece_size == PIECE) {
        return Ok(Outcome::Current);
    }
    let hex = |context: Context| rdt_agent::util::hex(context.finish().as_ref());
    let (mut whole, mut piece, mut pieces) = (Context::new(&SHA256), Context::new(&SHA256), Vec::new());
    let mut buffer = vec![0u8; 1024 * 1024];
    let (mut done, mut room) = (0u64, PIECE);
    for file in &files {
        let source = folder.join(file.path.split('\\').collect::<PathBuf>());
        let shown = |error: std::io::Error| format!("{}: {error}", source.display());
        let mut input = std::fs::File::open(&source).map_err(shown)?;
        loop {
            if stop() {
                return Err("cancelled".into());
            }
            let part = room.min(buffer.len());
            let count = input.read(&mut buffer[..part]).map_err(shown)?;
            if count == 0 {
                break;
            }
            whole.update(&buffer[..count]);
            piece.update(&buffer[..count]);
            room -= count;
            if room == 0 {
                pieces.push(hex(std::mem::replace(&mut piece, Context::new(&SHA256))));
                room = PIECE;
            }
            done += count as u64;
            progress(done, size);
        }
    }
    if room < PIECE {
        pieces.push(hex(piece));
    }
    let content = Content {
        sha256: hex(whole),
        size,
        piece_size: PIECE,
        pieces,
        files,
    };
    let _lock = lock()?;
    if done != size || look(path)?.2 != content.files {
        return Err(format!("{} changed while it was read; try again", path.display()));
    }
    let text = serde_json::to_vec(&content).map_err(|e| e.to_string())?;
    rdt_share::mutation::write_atomic(&list, &text).map_err(|e| format!("{}: {e}", list.display()))?;
    // An image was read as a whole just now: it need not be read again for its own record. A record of another
    // version stays, so that a schedule never accepts a replaced image.
    if path.is_file() && filehash::recorded(path).is_none() {
        let mut record = filehash::Record {
            sha256: content.sha256,
            size,
            modified: 0,
        };
        filehash::stamp(path, &mut record)
            .and_then(|()| filehash::save(path, &record))
            .map_err(|e| format!("{}: {e}", path.display()))?;
    }
    Ok(Outcome::Recorded(size))
}

/// What PCs may fetch from each other, with the name for the log.
fn contents(share: &Share) -> Result<Vec<(String, PathBuf)>, String> {
    let mut out: Vec<(String, PathBuf)> = Vec::new();
    let mut add = |name: String, path: PathBuf| {
        if path.exists() && out.iter().all(|(_, known)| *known != path) {
            out.push((name, path));
        }
    };
    for os in share.operating_systems().map_err(|e| e.to_string())? {
        // A split image is several files, and DISM looks for the others beside the first.
        if !os.image_file.to_ascii_lowercase().ends_with(".swm") {
            if let Ok(file) = share.resolve(&os.image_file) {
                add(os.image_file, file);
            }
        }
    }
    for pack in crate::ops::scan_driver_packs(share.root())
        .iter()
        .filter(|p| p.complete)
    {
        let make: PathBuf = pack.make.split('\\').collect();
        let folder = share.root().join("DriverPacks").join(make).join(&pack.key);
        add(format!("Driver pack {} {}", pack.make, pack.key), folder);
    }
    for app in share.applications().map_err(|e| e.to_string())? {
        let Some(folder) = super::pins::folder(share, &app).filter(|_| !app.run_from_share) else {
            continue;
        };
        if app.winget_cache.is_empty() {
            add(app.name, folder);
        } else {
            // A PC needs the installers for its own architecture only.
            for file in super::winget_cache::files(&folder) {
                add(app.name.clone(), file);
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
    let (mut recorded, mut current, mut failed) = (0, 0, 0);
    for (name, path) in contents(share)? {
        run.check()?;
        let progress = |done, total| run.progress(&name, done, total);
        match ensure(&path, MIN_BYTES, &|| run.cancelled(), &progress, lock) {
            Ok(Outcome::Recorded(size)) => {
                recorded += 1;
                run.log(&format!(
                    "{name}: recorded, {}",
                    rdt_agent::site::prepare::size_text(size)
                ));
            }
            Ok(Outcome::Current) => current += 1,
            Ok(Outcome::Small) => {}
            Err(error) => {
                run.check()?;
                failed += 1;
                run.log(&format!("{name}: {error}"));
                run.result(&name, false, &error);
            }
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
    use rdt_agent::util::sha256;

    fn go(path: &Path, min: u64) -> Result<Outcome, String> {
        ensure(path, min, &|| false, &|_, _| {}, || Ok(()))
    }

    fn read(list: &Path) -> Content {
        serde_json::from_slice(&std::fs::read(list).unwrap()).unwrap()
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
        let content = read(&root.join(LIST));
        assert_eq!(content.sha256, sha256(b"onetwo"));
        assert_eq!(content.pieces, [sha256(b"onetwo")]);
        let names: Vec<_> = content.files.iter().map(|f| f.path.as_str()).collect();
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
    fn pieces_have_a_fixed_size_and_a_file_gets_its_own_record_too() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("install.wim");
        let bytes: Vec<u8> = (0..PIECE + 10).map(|i| (i / 7) as u8).collect();
        std::fs::write(&file, &bytes).unwrap();
        assert!(matches!(go(&file, 1), Ok(Outcome::Recorded(_))));
        let content = read(&dir.path().join("install.wim.pieces.json"));
        assert_eq!(content.pieces, [sha256(&bytes[..PIECE]), sha256(&bytes[PIECE..])]);
        assert_eq!(filehash::current(&file).unwrap().sha256, sha256(&bytes));
        assert!(matches!(go(&file, 1), Ok(Outcome::Current)));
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
