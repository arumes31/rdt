//! The SHA-256 of an image file, recorded beside it as `<file>.hash.json`. A PC compares it before the first
//! step that erases its disk (`ImageHash.ps1`), and anybody who copies the file can do the same.
//!
//! A record belongs to one version of the file, known by size and time: the same version is never read twice.

use std::collections::HashSet;
use std::fs::{self, File};
use std::io::{self, Read};
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::UNIX_EPOCH;

use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Record {
    pub sha256: String,
    pub size: u64,
    /// Milliseconds since 1970. A PC does not compare it: a copy of the file can carry another time.
    pub modified: u64,
}

/// Files that are being read now. A second request for one would only slow both down.
static BUSY: Mutex<Option<HashSet<PathBuf>>> = Mutex::new(None);

pub fn record_path(file: &Path) -> PathBuf {
    let mut name = file.as_os_str().to_owned();
    name.push(".hash.json");
    PathBuf::from(name)
}

fn version(file: &Path) -> io::Result<(u64, u64)> {
    let meta = fs::metadata(file)?;
    let modified = meta
        .modified()?
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| u64::try_from(d.as_millis()).unwrap_or(u64::MAX));
    Ok((meta.len(), modified))
}

/// The record of `file`, whatever version of it that is.
pub fn recorded(file: &Path) -> Option<Record> {
    let record: Record = serde_json::from_slice(&fs::read(record_path(file)).ok()?).ok()?;
    (record.sha256.len() == 64 && record.sha256.bytes().all(|b| b.is_ascii_hexdigit())).then_some(record)
}

/// The record of the file as it is now.
pub fn current(file: &Path) -> Option<Record> {
    let record = recorded(file)?;
    (version(file).ok()? == (record.size, record.modified)).then_some(record)
}

/// `recorded`, `outdated` (the file changed since) or `none`.
pub fn state(file: &Path) -> &'static str {
    match (recorded(file), current(file)) {
        (_, Some(_)) => "recorded",
        (Some(_), None) => "outdated",
        _ => "none",
    }
}

/// Read the whole file. `stop` ends it early with `ErrorKind::Interrupted`.
pub fn compute(file: &Path, stop: &dyn Fn() -> bool) -> io::Result<Record> {
    let (size, modified) = version(file)?;
    let mut input = File::open(file)?;
    let mut hash = ring::digest::Context::new(&ring::digest::SHA256);
    let mut buffer = vec![0u8; 4 * 1024 * 1024];
    loop {
        if stop() {
            return Err(io::Error::new(io::ErrorKind::Interrupted, "cancelled"));
        }
        let n = input.read(&mut buffer)?;
        if n == 0 {
            break;
        }
        hash.update(&buffer[..n]);
    }
    if version(file)? != (size, modified) {
        return Err(io::Error::other(format!(
            "{} changed while it was read; try again",
            file.display()
        )));
    }
    let sha256 = hash.finish().as_ref().iter().map(|b| format!("{b:02x}")).collect();
    Ok(Record { sha256, size, modified })
}

/// Give `record` the size and time of `file`, a copy of what was hashed. Another size is an error.
pub fn stamp(file: &Path, record: &mut Record) -> io::Result<()> {
    let (size, modified) = version(file)?;
    if size != record.size {
        return Err(io::Error::other("the copy has another size"));
    }
    record.modified = modified;
    Ok(())
}

pub fn save(file: &Path, record: &Record) -> io::Result<()> {
    rdt_share::mutation::write_atomic(&record_path(file), &serde_json::to_vec_pretty(record)?)
}

/// Record the hash of `file` unless this version has one. Returns the record and whether the file was read.
/// `lock` is taken only to write: reading takes minutes. It must keep the file from being replaced.
pub fn ensure<L>(
    file: &Path,
    stop: &dyn Fn() -> bool,
    lock: impl FnOnce() -> Result<L, String>,
) -> Result<(Record, bool), String> {
    if let Some(record) = current(file) {
        return Ok((record, false));
    }
    let _busy = Busy::enter(file)?;
    let shown = |e: io::Error| format!("{}: {e}", file.display());
    let record = compute(file, stop).map_err(shown)?;
    let _lock = lock()?;
    if version(file).map_err(shown)? != (record.size, record.modified) {
        return Err(format!("{} changed while it was read; try again", file.display()));
    }
    save(file, &record).map_err(|e| format!("{}: {e}", record_path(file).display()))?;
    Ok((record, true))
}

struct Busy(PathBuf);

impl Busy {
    fn enter(file: &Path) -> Result<Self, String> {
        let mut busy = BUSY.lock().unwrap_or_else(|e| e.into_inner());
        if busy.get_or_insert_with(HashSet::new).insert(file.to_path_buf()) {
            Ok(Busy(file.to_path_buf()))
        } else {
            Err(format!("{} is being read already", file.display()))
        }
    }
}

impl Drop for Busy {
    fn drop(&mut self) {
        let mut busy = BUSY.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(files) = busy.as_mut() {
            files.remove(&self.0);
        }
    }
}

/// `rdt os hash`: every image file the catalog names, once each. One line per file; `Err` when one failed.
pub fn update_share(root: &Path) -> Result<Vec<String>, String> {
    let share = crate::share::Share::new(root).map_err(|e| e.to_string())?;
    let mut lines = Vec::new();
    let mut failed = false;
    let mut seen = HashSet::new();
    for os in share.operating_systems().map_err(|e| e.to_string())? {
        if os.image_file.is_empty() || !seen.insert(os.image_file.to_ascii_lowercase()) {
            continue;
        }
        let result = share
            .resolve(&os.image_file)
            .map_err(|e| e.to_string())
            .and_then(|file| {
                ensure(&file, &rdt_share::progress::interrupted, || {
                    rdt_share::mutation::ShareLock::acquire(root).map_err(|e| format!("cannot lock the share: {e}"))
                })
            });
        lines.push(match result {
            Ok((record, true)) => format!("{}: recorded {}", os.image_file, record.sha256),
            Ok((_, false)) => format!("{}: unchanged", os.image_file),
            Err(error) => {
                failed = true;
                format!("{}: failed: {error}", os.image_file)
            }
        });
        if rdt_share::progress::interrupted() {
            break;
        }
    }
    if lines.is_empty() {
        return Err("no operating system is registered in this share".into());
    }
    if failed {
        Err(lines.join("\n"))
    } else {
        Ok(lines)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_version_is_read_once_and_a_changed_file_again() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("install.wim");
        fs::write(&file, b"abc").unwrap();
        assert_eq!(state(&file), "none");
        let go = || false;
        let (record, read) = ensure(&file, &go, || Ok(())).unwrap();
        assert!(read);
        assert_eq!(
            record.sha256,
            "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
        );
        assert_eq!(state(&file), "recorded");
        assert!(!ensure(&file, &go, || Err::<(), _>("no lock needed".into())).unwrap().1);
        fs::write(&file, b"abcd").unwrap();
        assert_eq!(state(&file), "outdated");
        assert!(ensure(&file, &go, || Ok(())).unwrap().1);
        fs::write(record_path(&file), b"{}").unwrap();
        assert_eq!(state(&file), "none", "a damaged record counts as none");
    }

    #[test]
    fn a_stopped_busy_or_unlocked_run_writes_nothing() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("install.wim");
        fs::write(&file, b"abc").unwrap();
        assert!(ensure(&file, &|| true, || Ok(())).is_err());
        assert!(ensure(&file, &|| false, || Err::<(), _>("busy".into())).is_err());
        let running = Busy::enter(&file).unwrap();
        assert!(ensure(&file, &|| false, || Ok(()))
            .unwrap_err()
            .contains("being read already"));
        drop(running);
        assert!(!record_path(&file).exists());
        // Replaced between reading and writing: the hash would belong to the old file.
        let changed = ensure(&file, &|| false, || {
            fs::write(&file, b"another").unwrap();
            Ok(())
        });
        assert!(changed.unwrap_err().contains("changed while"));
        assert!(!record_path(&file).exists());
    }

    #[test]
    fn a_share_run_names_every_image_once() {
        let dir = tempfile::tempdir().unwrap();
        fs::create_dir_all(dir.path().join("Control")).unwrap();
        fs::create_dir_all(dir.path().join("Operating Systems/W11")).unwrap();
        let os = |name: &str, file: &str| {
            format!("<os guid=\"{{{name}}}\"><Name>{name}</Name><ImageFile>{file}</ImageFile></os>")
        };
        let catalog = |entries: &str| {
            fs::write(
                dir.path().join("Control/OperatingSystems.xml"),
                format!("<operatingSystems>{entries}</operatingSystems>"),
            )
            .unwrap()
        };
        let image = ".\\Operating Systems\\W11\\install.wim";
        fs::write(dir.path().join("Operating Systems/W11/install.wim"), b"wim").unwrap();
        catalog(&(os("A", image) + &os("B", image)));
        let first = update_share(dir.path()).unwrap();
        assert!(first.len() == 1 && first[0].contains("recorded"), "{first:?}");
        assert!(update_share(dir.path()).unwrap()[0].contains("unchanged"));
        catalog(&(os("A", image) + &os("C", "gone.wim")));
        assert!(update_share(dir.path()).unwrap_err().contains("gone.wim: failed"));
        catalog("");
        assert!(update_share(dir.path()).is_err());
    }
}
