//! Puts a new boot image into the folder that TFTP and the sites read, and keeps the version before it.
//!
//! The folder stays where it is, because a TFTP server may read from it. A new version is complete beside the old
//! files before the first of them is replaced. Files that did not come from here, such as `loader.conf`, stay.

use std::collections::BTreeSet;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::boot_size::Report;
use crate::mutation::{is_link, write_atomic};

/// All hidden: neither TFTP nor the agents of other sites get them.
const NEXT: &str = ".next";
const PREVIOUS: &str = ".previous";
const RECORD: &str = ".rdt-boot.json";
const LOCK: &str = ".rdt-boot.lock";

/// What is published, as noted beside the files.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct Version {
    /// Unix time of the build.
    pub built: u64,
    /// In short, how it was built.
    pub note: String,
    pub report: Option<Report>,
    /// Relative, with `/`.
    pub files: Vec<String>,
}

fn record(folder: &Path) -> Option<Version> {
    let bytes = fs::read(folder.join(RECORD)).ok()?;
    serde_json::from_slice(&bytes).ok()
}

/// The published version. `None` when there is none, or it was not published from here.
pub fn current(root: &Path) -> Option<Version> {
    record(root)
}

/// Other files were put there by hand: the record no longer tells what is published.
pub fn forget(root: &Path) -> io::Result<()> {
    match fs::remove_file(root.join(RECORD)) {
        Err(error) if error.kind() != io::ErrorKind::NotFound => Err(error),
        _ => Ok(()),
    }
}

/// The version to go back to.
pub fn previous(root: &Path) -> Option<Version> {
    record(&root.join(PREVIOUS))
}

/// All files below `folder` but the hidden ones.
fn list(folder: &Path, relative: &str, out: &mut Vec<String>) -> io::Result<()> {
    for entry in fs::read_dir(folder.join(relative))? {
        let entry = entry?;
        let name = entry.file_name().to_string_lossy().into_owned();
        let path = if relative.is_empty() {
            name.clone()
        } else {
            format!("{relative}/{name}")
        };
        let meta = fs::symlink_metadata(entry.path())?;
        if is_link(&meta) {
            return Err(io::Error::other(format!("{} is a link", entry.path().display())));
        }
        if name.starts_with('.') {
            continue;
        }
        if meta.is_dir() {
            list(folder, &path, out)?;
        } else {
            out.push(path);
        }
    }
    Ok(())
}

fn remove_folder(folder: &Path) -> io::Result<()> {
    match fs::remove_dir_all(folder) {
        Err(error) if error.kind() != io::ErrorKind::NotFound => {
            Err(io::Error::new(error.kind(), format!("{}: {error}", folder.display())))
        }
        _ => Ok(()),
    }
}

/// The same content under another name, without a second copy where the file system allows it.
fn keep(file: &Path, target: &Path) -> io::Result<()> {
    if !file.is_file() {
        return Err(io::Error::new(
            io::ErrorKind::NotFound,
            format!("{} is missing", file.display()),
        ));
    }
    fs::create_dir_all(target.parent().expect("a file has a folder"))?;
    if fs::hard_link(file, target).is_err() {
        crate::share::copy_file(file, target)?;
    }
    Ok(())
}

fn put(file: &Path, target: &Path) -> io::Result<()> {
    fs::create_dir_all(target.parent().expect("a file has a folder"))?;
    crate::share::make_writable(target)?;
    fs::rename(file, target).map_err(|e| io::Error::new(e.kind(), format!("{}: {e}", target.display())))
}

/// One publication at a time, whatever program does it.
fn lock(root: &Path) -> io::Result<fs::File> {
    let file = fs::File::options()
        .create(true)
        .truncate(false)
        .write(true)
        .open(root.join(LOCK))?;
    match file.try_lock() {
        Ok(()) => Ok(file),
        Err(fs::TryLockError::WouldBlock) => Err(io::Error::new(
            io::ErrorKind::ResourceBusy,
            "another boot image is being published right now",
        )),
        Err(fs::TryLockError::Error(error)) => Err(error),
    }
}

/// Replace the published files by those of `.next`, and keep the old ones.
fn switch(root: &Path) -> io::Result<()> {
    let (next, previous) = (root.join(NEXT), root.join(PREVIOUS));
    let version = record(&next).ok_or_else(|| io::Error::other("the new version has no record"))?;
    let new: BTreeSet<&String> = version.files.iter().collect();
    let mut old = current(root).unwrap_or_else(|| Version {
        // Made by hand or by rdt pxe serve: what gets replaced is what can come back.
        built: modified(&root.join("sources/boot.wim")),
        ..Version::default()
    });
    old.files.extend(version.files.iter().cloned());
    old.files.sort();
    old.files.dedup();
    old.files.retain(|file| root.join(file).is_file());

    let keeping = root.join(".previous-next");
    remove_folder(&keeping)?;
    fs::create_dir_all(&keeping)?;
    for file in &old.files {
        keep(&root.join(file), &keeping.join(file))?;
    }
    write_atomic(&keeping.join(RECORD), &serde_json::to_vec_pretty(&old)?)?;

    let mut done: Vec<&String> = Vec::new();
    for file in &version.files {
        if let Err(error) = put(&next.join(file), &root.join(file)) {
            for file in done {
                let kept = keeping.join(file);
                let back = root.join(file);
                let _ = if kept.is_file() {
                    crate::share::copy_file(&kept, &back).map(drop)
                } else {
                    fs::remove_file(&back)
                };
            }
            let _ = remove_folder(&keeping);
            return Err(error);
        }
        done.push(file);
    }
    for file in old.files.iter().filter(|file| !new.contains(file)) {
        let _ = fs::remove_file(root.join(file));
    }
    write_atomic(&root.join(RECORD), &serde_json::to_vec_pretty(&version)?)?;
    // An empty first version is nothing to go back to.
    if old.files.is_empty() {
        return remove_folder(&keeping);
    }
    remove_folder(&previous)?;
    fs::rename(&keeping, &previous)
}

fn modified(file: &Path) -> u64 {
    fs::metadata(file)
        .and_then(|meta| meta.modified())
        .ok()
        .and_then(|time| time.duration_since(std::time::UNIX_EPOCH).ok())
        .map_or(0, |d| d.as_secs())
}

fn plain(root: &Path) -> io::Result<()> {
    fs::create_dir_all(root)?;
    for name in [NEXT, PREVIOUS, ".previous-next"] {
        crate::mutation::ensure_plain(root, Path::new(name))?;
    }
    Ok(())
}

/// Publish a new version. `make` writes its files into the folder it gets.
pub fn publish(root: &Path, mut version: Version, make: impl FnOnce(&Path) -> io::Result<()>) -> io::Result<()> {
    plain(root)?;
    let _lock = lock(root)?;
    let next = root.join(NEXT);
    remove_folder(&next)?;
    fs::create_dir_all(&next)?;
    let result = make(&next).and_then(|()| {
        version.files.clear();
        list(&next, "", &mut version.files)?;
        version.files.sort();
        write_atomic(&next.join(RECORD), &serde_json::to_vec_pretty(&version)?)?;
        switch(root)
    });
    let cleared = remove_folder(&next);
    result.and(cleared)
}

/// Go back to the version before. The one that was published becomes the version before.
pub fn restore(root: &Path) -> io::Result<Version> {
    plain(root)?;
    let _lock = lock(root)?;
    let version =
        previous(root).ok_or_else(|| io::Error::new(io::ErrorKind::NotFound, "there is no version to go back to"))?;
    let next = root.join(NEXT);
    remove_folder(&next)?;
    let kept = root.join(PREVIOUS);
    for file in &version.files {
        // The list is a file that somebody could have changed.
        let inside = Path::new(file)
            .components()
            .all(|c| matches!(c, std::path::Component::Normal(_)));
        if !inside {
            return Err(io::Error::other(format!(
                "the record of the version before names {file}"
            )));
        }
        keep(&kept.join(file), &next.join(file))?;
    }
    write_atomic(&next.join(RECORD), &serde_json::to_vec_pretty(&version)?)?;
    let result = switch(root);
    let _ = remove_folder(&next);
    result.map(|()| version)
}

/// The folder with the boot image, for its size.
pub fn image(root: &Path) -> PathBuf {
    root.join("sources/boot.wim")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn version(built: u64) -> Version {
        Version {
            built,
            ..Version::default()
        }
    }

    fn write(folder: &Path, files: &[(&str, &str)]) -> io::Result<()> {
        for (name, content) in files {
            let path = folder.join(name);
            fs::create_dir_all(path.parent().unwrap())?;
            fs::write(path, content)?;
        }
        Ok(())
    }

    fn read(root: &Path, file: &str) -> Option<String> {
        fs::read_to_string(root.join(file)).ok()
    }

    #[test]
    fn a_version_goes_live_whole_and_the_one_before_comes_back() {
        let dir = tempfile::tempdir().unwrap();
        let root = &dir.path().join("pxe");
        write(
            root,
            &[("sources/boot.wim", "by hand"), ("loader.conf", "default=2023")],
        )
        .unwrap();

        publish(root, version(1), |next| {
            write(
                next,
                &[("bootmgfw.efi", "a"), ("sources/boot.wim", "one"), ("old/x", "x")],
            )
        })
        .unwrap();
        assert_eq!(read(root, "sources/boot.wim").unwrap(), "one");
        assert_eq!(
            current(root).unwrap().files,
            ["bootmgfw.efi", "old/x", "sources/boot.wim"]
        );
        assert_eq!(
            previous(root).unwrap().files,
            ["sources/boot.wim"],
            "what was made by hand"
        );
        assert!(previous(root).unwrap().built > 0);

        // A TFTP transfer has the file open meanwhile.
        let open = fs::File::open(root.join("sources/boot.wim")).unwrap();
        publish(root, version(2), |next| {
            write(next, &[("bootmgfw.efi", "b"), ("sources/boot.wim", "two")])
        })
        .unwrap();
        assert_eq!(io::read_to_string(open).unwrap(), "one");
        assert_eq!(read(root, "sources/boot.wim").unwrap(), "two");
        assert_eq!(read(root, "old/x"), None, "files of the version before go");
        assert_eq!(read(root, "loader.conf").unwrap(), "default=2023", "settings stay");

        assert_eq!(restore(root).unwrap().built, 1);
        assert_eq!(read(root, "sources/boot.wim").unwrap(), "one");
        assert_eq!(read(root, "old/x").unwrap(), "x");
        assert_eq!((current(root).unwrap().built, previous(root).unwrap().built), (1, 2));
        restore(root).unwrap();
        assert_eq!(read(root, "sources/boot.wim").unwrap(), "two");
        assert_eq!(read(root, "old/x"), None);
        assert!(!root.join(NEXT).exists());
    }

    #[test]
    fn a_failure_leaves_the_published_version() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        assert_eq!(restore(root).unwrap_err().kind(), io::ErrorKind::NotFound);
        publish(root, version(1), |next| write(next, &[("a", "1"), ("b", "1")])).unwrap();
        assert!(previous(root).is_none(), "nothing was there before");
        let failed = publish(root, version(2), |next| {
            write(next, &[("a", "2")])?;
            Err(io::Error::other("no space"))
        });
        assert!(failed.is_err());
        assert_eq!(
            (read(root, "a").unwrap(), current(root).unwrap().built),
            ("1".into(), 1)
        );

        // The second file cannot be replaced: the first one comes back.
        fs::remove_file(root.join("b")).unwrap();
        fs::create_dir_all(root.join("b/in the way")).unwrap();
        assert!(publish(root, version(2), |next| write(next, &[("a", "2"), ("b", "2")])).is_err());
        assert_eq!(
            (read(root, "a").unwrap(), current(root).unwrap().built),
            ("1".into(), 1)
        );

        // A version before that somebody took a file from is not published in part.
        publish(root, version(1), |next| write(next, &[("a", "1")])).unwrap();
        publish(root, version(2), |next| write(next, &[("a", "2")])).unwrap();
        fs::remove_file(root.join(PREVIOUS).join("a")).unwrap();
        assert!(restore(root).unwrap_err().to_string().contains("is missing"));
        assert_eq!(read(root, "a").unwrap(), "2");

        let _busy = lock(root).unwrap();
        let error = publish(root, version(3), |_| Ok(())).unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::ResourceBusy);
    }
}
