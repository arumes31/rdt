//! Puts a new boot image into the folder that TFTP and the sites read, and keeps the version before it.
//!
//! The folder stays where it is, because a TFTP server may read from it. A new version is complete beside the old
//! files before the first of them is replaced. Files that did not come from here, such as `loader.conf`, stay.

use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};

use crate::boot_size::Report;
use crate::mutation::{is_link, write_atomic};
use crate::pxe_loader::{has_2023, Choice, CHOICE_FILE};

/// All hidden: neither TFTP nor the agents of other sites get them.
const NEXT: &str = ".next";
const PREVIOUS: &str = ".previous";
/// The version before while the new one goes in.
const KEEPING: &str = ".previous-next";
const JOURNAL: &str = ".switch.json";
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

/// Whether `file` is a plain name below the folder. The records are files that somebody could have changed, and
/// what they name is replaced and deleted.
fn inside(file: &str) -> bool {
    !file.contains(':')
        && !file.is_empty()
        && file
            .split(['/', '\\'])
            .all(|part| !part.is_empty() && !part.starts_with('.'))
}

fn record(folder: &Path) -> Option<Version> {
    let bytes = fs::read(folder.join(RECORD)).ok()?;
    let version: Version = serde_json::from_slice(&bytes).ok()?;
    if let Some(file) = version.files.iter().find(|file| !inside(file)) {
        eprintln!("rdt: {} names {file} and is ignored", folder.join(RECORD).display());
        return None;
    }
    Some(version)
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
    // A program that this process starts holds a copy of the lock for a moment, also after it was given back.
    let until = Instant::now() + Duration::from_secs(2);
    loop {
        match file.try_lock() {
            Ok(()) => return Ok(file),
            Err(fs::TryLockError::WouldBlock) if Instant::now() < until => {
                std::thread::sleep(Duration::from_millis(50))
            }
            Err(fs::TryLockError::WouldBlock) => {
                return Err(io::Error::new(
                    io::ErrorKind::ResourceBusy,
                    "another boot image is being published right now",
                ))
            }
            Err(fs::TryLockError::Error(error)) => return Err(error),
        }
    }
}

/// Notes in `.previous-next` how far a switch is, so that a crash can be made good.
#[derive(Default, Serialize, Deserialize)]
struct Journal {
    /// The record of the folder before the switch.
    before: Option<Version>,
    /// The files that the switch puts into the folder.
    new: Vec<String>,
    /// The new version is complete. Only the name of the kept one is still to change.
    done: bool,
}

impl Journal {
    fn save(&self, keeping: &Path) -> io::Result<()> {
        write_atomic(&keeping.join(JOURNAL), &serde_json::to_vec(self)?)
    }
}

/// Remove a file of a version, but never through a link that leads elsewhere.
fn drop_file(root: &Path, file: &str) -> io::Result<()> {
    crate::mutation::ensure_plain(root, Path::new(file))?;
    match fs::remove_file(root.join(file)) {
        Err(error) if error.kind() != io::ErrorKind::NotFound => Err(error),
        _ => Ok(()),
    }
}

/// The kept files are no longer needed. The journal goes first: a removal that is cut off must not look like a
/// switch that was.
fn let_go(keeping: &Path) -> io::Result<()> {
    match fs::remove_file(keeping.join(JOURNAL)) {
        Err(error) if error.kind() != io::ErrorKind::NotFound => Err(error),
        _ => remove_folder(keeping),
    }
}

/// Put everything back as it was before the switch.
fn roll_back(root: &Path, keeping: &Path, journal: &Journal) -> io::Result<()> {
    let kept = record(keeping).ok_or_else(|| io::Error::other("the kept version has no record"))?;
    for file in &kept.files {
        crate::mutation::ensure_plain(root, Path::new(file))?;
        fs::create_dir_all(root.join(file).parent().expect("a file has a folder"))?;
        crate::share::copy_file(keeping.join(file), root.join(file))?;
    }
    for file in journal.new.iter().filter(|file| !kept.files.contains(file)) {
        // Something else of this name was in the way of the new file. It stays.
        if root.join(file).is_file() {
            drop_file(root, file)?;
        }
    }
    match &journal.before {
        Some(version) => write_atomic(&root.join(RECORD), &serde_json::to_vec_pretty(version)?)?,
        None => forget(root)?,
    }
    let_go(keeping)
}

/// Give the kept version its place. The new one is complete.
fn finish(root: &Path, keeping: &Path) -> io::Result<()> {
    // An empty first version is nothing to go back to.
    if record(keeping).is_none_or(|kept| kept.files.is_empty()) {
        return let_go(keeping);
    }
    let previous = root.join(PREVIOUS);
    remove_folder(&previous)?;
    fs::rename(keeping, &previous)
}

/// Finish or take back a switch that a crash or a power failure cut off. PCs would start from a mix otherwise.
/// Does nothing where none was cut off, and nothing while another program publishes.
pub fn recover(root: &Path) -> io::Result<()> {
    if !root.join(KEEPING).is_dir() {
        // Not even a lock file is left in a folder that needs nothing.
        return Ok(());
    }
    plain(root)?;
    match lock(root) {
        Err(error) if error.kind() == io::ErrorKind::ResourceBusy => Ok(()),
        locked => recover_locked(root, &locked?),
    }
}

fn recover_locked(root: &Path, _lock: &fs::File) -> io::Result<()> {
    let keeping = root.join(KEEPING);
    if !keeping.is_dir() {
        return Ok(());
    }
    let bytes = match fs::read(keeping.join(JOURNAL)) {
        Ok(bytes) => bytes,
        // It was cut off before the first file was replaced.
        Err(error) if error.kind() == io::ErrorKind::NotFound => return remove_folder(&keeping),
        Err(error) => return Err(error),
    };
    let journal: Option<Journal> = serde_json::from_slice(&bytes).ok();
    let Some(journal) = journal.filter(|journal| journal.new.iter().all(|file| inside(file))) else {
        return Err(io::Error::other(format!(
            "{} is damaged. Remove this folder and publish again",
            keeping.display()
        )));
    };
    if journal.done {
        return finish(root, &keeping);
    }
    eprintln!("rdt: a boot image was not published to the end: the version before is back");
    roll_back(root, &keeping, &journal)
}

/// Replace the published files by those of `.next`, and keep the old ones.
fn switch(root: &Path) -> io::Result<()> {
    let next = root.join(NEXT);
    let version = record(&next).ok_or_else(|| io::Error::other("the new version has no record"))?;
    // A file that cannot be read is a problem of its own, which the DHCP server reports.
    let wanted = Choice::load(root).is_ok_and(|choice| choice.wants_2023());
    if wanted && has_2023(root) && !has_2023(&next) {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            format!(
                "this version has no boot manager signed by CA 2023, but some or all PCs are set to get it. Set them to 2011 first (page Boot images, or {CHOICE_FILE}), or build with a newer ADK"
            ),
        ));
    }
    let before = current(root);
    let mut old = before.clone().unwrap_or_else(|| Version {
        // Made by hand or by rdt pxe serve: what gets replaced is what can come back.
        built: modified(&root.join("sources/boot.wim")),
        ..Version::default()
    });
    old.files.extend(version.files.iter().cloned());
    old.files.sort();
    old.files.dedup();
    for file in &old.files {
        crate::mutation::ensure_plain(root, Path::new(file))?;
    }
    old.files.retain(|file| root.join(file).is_file());

    let keeping = root.join(KEEPING);
    remove_folder(&keeping)?;
    fs::create_dir_all(&keeping)?;
    for file in &old.files {
        keep(&root.join(file), &keeping.join(file))?;
    }
    write_atomic(&keeping.join(RECORD), &serde_json::to_vec_pretty(&old)?)?;
    let mut journal = Journal {
        before,
        new: version.files.clone(),
        done: false,
    };
    journal.save(&keeping)?;

    let replaced = (|| {
        for file in &version.files {
            put(&next.join(file), &root.join(file))?;
        }
        for file in old.files.iter().filter(|file| !version.files.contains(file)) {
            // A file that cannot go does no harm: nothing names it any more.
            let _ = drop_file(root, file);
        }
        write_atomic(&root.join(RECORD), &serde_json::to_vec_pretty(&version)?)?;
        journal.done = true;
        journal.save(&keeping)
    })();
    if let Err(error) = replaced {
        journal.done = false;
        // When this fails too, the kept files stay for `recover`.
        return match roll_back(root, &keeping, &journal) {
            Ok(()) => Err(error),
            Err(back) => Err(io::Error::new(
                error.kind(),
                format!("{error}. The version before could not be put back yet: {back}"),
            )),
        };
    }
    // PCs get the new version already. `recover` does the rest later.
    if let Err(error) = finish(root, &keeping) {
        eprintln!("rdt: the version before is not in its place yet: {error}");
    }
    Ok(())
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
    for name in [NEXT, PREVIOUS, KEEPING] {
        crate::mutation::ensure_plain(root, Path::new(name))?;
    }
    Ok(())
}

/// Publish a new version. `make` writes its files into the folder it gets.
pub fn publish(root: &Path, mut version: Version, make: impl FnOnce(&Path) -> io::Result<()>) -> io::Result<()> {
    plain(root)?;
    let lock = lock(root)?;
    recover_locked(root, &lock)?;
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
    let lock = lock(root)?;
    recover_locked(root, &lock)?;
    let version =
        previous(root).ok_or_else(|| io::Error::new(io::ErrorKind::NotFound, "there is no version to go back to"))?;
    let next = root.join(NEXT);
    remove_folder(&next)?;
    let kept = root.join(PREVIOUS);
    for file in &version.files {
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

    /// The folder as a crash leaves it: the first file is replaced, a new one is there, the record is the old one.
    fn cut_off(root: &Path, done: bool) {
        publish(root, version(1), |next| write(next, &[("a", "1"), ("b", "1")])).unwrap();
        publish(root, version(2), |next| write(next, &[("a", "2"), ("b", "2")])).unwrap();
        let keeping = root.join(KEEPING);
        write(&keeping, &[("a", "2"), ("b", "2")]).unwrap();
        let old = current(root).unwrap();
        fs::write(keeping.join(RECORD), serde_json::to_vec(&old).unwrap()).unwrap();
        let journal = Journal {
            before: Some(old),
            new: vec!["a".into(), "b".into(), "c".into()],
            done,
        };
        journal.save(&keeping).unwrap();
        write(root, &[("a", "3"), ("c", "3")]).unwrap();
    }

    #[test]
    fn a_crash_leaves_no_mix_and_keeps_the_version_before() {
        for publish_next in [false, true] {
            let dir = tempfile::tempdir().unwrap();
            let root = dir.path();
            cut_off(root, false);
            if publish_next {
                publish(root, version(4), |next| write(next, &[("a", "4")])).unwrap();
                restore(root).unwrap();
            } else {
                recover(root).unwrap();
                assert_eq!(read(&root.join(PREVIOUS), "a").unwrap(), "1", "it was never touched");
            }
            assert_eq!(
                (read(root, "a").unwrap(), read(root, "b").unwrap()),
                ("2".into(), "2".into())
            );
            assert_eq!(read(root, "c"), None);
            assert_eq!(current(root).unwrap().built, 2);
            assert!(!root.join(KEEPING).exists());
        }
        // The new version was complete: only the kept one still needed its name.
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        cut_off(root, true);
        recover(root).unwrap();
        assert_eq!(read(root, "a").unwrap(), "3");
        assert_eq!(read(&root.join(PREVIOUS), "a").unwrap(), "2");
        // Cut off while the old files were still being kept: nothing had changed yet.
        write(root, &[(".previous-next/a", "half")]).unwrap();
        recover(root).unwrap();
        assert_eq!(read(root, "a").unwrap(), "3");
        assert!(!root.join(KEEPING).exists());
    }

    #[test]
    fn the_boot_manager_that_pcs_are_set_to_does_not_disappear() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        let both = [("bootmgfw.efi", "a"), (crate::pxe_loader::LOADER_2023, "b")];
        publish(root, version(1), |next| write(next, &both[..1])).unwrap();
        publish(root, version(2), |next| write(next, &both)).unwrap();
        fs::write(root.join(CHOICE_FILE), "52:54:00:12:34:56=2023").unwrap();
        for result in [
            restore(root).map(drop),
            publish(root, version(3), |next| write(next, &both[..1])),
        ] {
            let error = result.unwrap_err();
            assert_eq!(error.kind(), io::ErrorKind::InvalidInput);
            assert!(error.to_string().contains("2011 first"), "{error}");
        }
        assert!(has_2023(root) && current(root).unwrap().built == 2);
        fs::write(root.join(CHOICE_FILE), "default=2011").unwrap();
        restore(root).unwrap();
        assert!(!has_2023(root));
    }

    #[test]
    fn a_changed_record_deletes_nothing_elsewhere() {
        let dir = tempfile::tempdir().unwrap();
        let root = &dir.path().join("pxe");
        fs::write(dir.path().join("letter.txt"), "x").unwrap();
        for name in [
            "../letter.txt",
            "..\\letter.txt",
            "C:letter.txt",
            "/letter.txt",
            "a//b",
            ".next/a",
            "",
        ] {
            assert!(!inside(name), "{name}");
        }
        assert!(inside("efi/microsoft/boot/bcd"));
        for folder in [root.clone(), root.join(PREVIOUS)] {
            write(&folder, &[(RECORD, r#"{"built":1,"files":["a","../letter.txt"]}"#)]).unwrap();
        }
        assert!(current(root).is_none() && previous(root).is_none());
        publish(root, version(2), |next| write(next, &[("a", "2")])).unwrap();
        publish(root, version(3), |next| write(next, &[("b", "3")])).unwrap();
        assert!(dir.path().join("letter.txt").is_file());
    }
}
