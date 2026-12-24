//! Hidden folders that work leaves behind when it is cut off, and their removal.

use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use crate::mutation::is_link;

/// Copies of images take hours at most. Whoever is still at it has touched the folder since.
pub const IDLE: Duration = Duration::from_secs(2 * 86400);

/// `prefix` and the six random letters or digits of the crate `tempfile`: nobody else names a folder like that.
pub fn is_temporary(name: &str, prefix: &str) -> bool {
    name.strip_prefix(prefix)
        .is_some_and(|rest| rest.len() == 6 && rest.bytes().all(|b| b.is_ascii_alphanumeric()))
}

/// When something in `path` changed last. Links are not followed.
fn newest(path: &Path) -> io::Result<SystemTime> {
    let meta = fs::symlink_metadata(path)?;
    // 7-Zip gives a file the time it has in the ISO: when it came here counts too.
    let mut newest = meta.modified()?.max(meta.created().unwrap_or(UNIX_EPOCH));
    if meta.is_dir() && !is_link(&meta) {
        for entry in fs::read_dir(path)? {
            newest = newest.max(self::newest(&entry?.path())?);
        }
    }
    Ok(newest)
}

/// Remove what lies directly in `folder`, has a name that `ours` knows and did not change after `before`.
/// Links stay, and so does everything whose age cannot be told. Returns what is gone.
pub fn sweep(folder: &Path, ours: impl Fn(&str) -> bool, before: SystemTime) -> Vec<PathBuf> {
    let plain = |path: &Path| fs::symlink_metadata(path).ok().filter(|meta| !is_link(meta));
    if plain(folder).is_none() {
        return Vec::new();
    }
    let mut gone = Vec::new();
    for entry in fs::read_dir(folder).into_iter().flatten().flatten() {
        let path = entry.path();
        let Some(meta) = plain(&path).filter(|_| entry.file_name().to_str().is_some_and(&ours)) else {
            continue;
        };
        if !newest(&path).is_ok_and(|time| time < before) {
            continue;
        }
        let removed = if meta.is_dir() {
            fs::remove_dir_all(&path)
        } else {
            fs::remove_file(&path)
        };
        if removed.is_ok() {
            gone.push(path);
        }
    }
    gone
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_old_folders_of_ours_go() {
        let dir = tempfile::tempdir().unwrap();
        let names = [
            ".rdt-wim-a1B2c3",
            ".rdt-wim-mine",
            ".rdt-wim-a1B2c3x",
            ".rdt-rollback-a1B2c3",
            "W11",
        ];
        for name in names {
            fs::create_dir_all(dir.path().join(name).join("sub")).unwrap();
            fs::write(dir.path().join(name).join("sub/file"), "x").unwrap();
        }
        let ours = |name: &str| is_temporary(name, ".rdt-wim-");
        let hour = Duration::from_secs(3600);
        assert!(
            sweep(dir.path(), ours, SystemTime::now() - hour).is_empty(),
            "too young"
        );
        // One file inside was written just now, as while a copy runs.
        let file = fs::File::options()
            .write(true)
            .open(dir.path().join(names[0]).join("sub/file"));
        file.unwrap().set_modified(SystemTime::now() + 2 * hour).unwrap();
        assert!(sweep(dir.path(), ours, SystemTime::now() + hour).is_empty(), "in use");
        assert_eq!(
            sweep(dir.path(), ours, SystemTime::now() + 3 * hour),
            [dir.path().join(names[0])]
        );
        assert_eq!(fs::read_dir(dir.path()).unwrap().count(), names.len() - 1);
        assert!(sweep(&dir.path().join("missing"), ours, SystemTime::now()).is_empty());
    }

    #[cfg(unix)]
    #[test]
    fn links_are_neither_followed_nor_removed() {
        let dir = tempfile::tempdir().unwrap();
        fs::create_dir_all(dir.path().join("real/.rdt-wim-a1B2c3")).unwrap();
        std::os::unix::fs::symlink(dir.path().join("real"), dir.path().join(".rdt-wim-abcdef")).unwrap();
        let later = SystemTime::now() + Duration::from_secs(3600);
        for folder in [dir.path().to_path_buf(), dir.path().join(".rdt-wim-abcdef")] {
            assert!(sweep(&folder, |name| is_temporary(name, ".rdt-wim-"), later).is_empty());
        }
        assert!(dir.path().join("real/.rdt-wim-a1B2c3").is_dir());
    }
}
