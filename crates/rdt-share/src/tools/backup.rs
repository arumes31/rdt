//! `rdt backup`: rules, catalogs, sequences, scripts, machine records and settings in one ZIP file.
//!
//! The file holds the passwords of the rules, so only administrators, SYSTEM and its owner can open
//! it. It is written next to its final place, read back and compared before it gets its name.
//!
//! With passwords on request they are not in the files of the share. The backup has the files with
//! them, and not the marker, so that it works on any server, as offline media do.

use super::{display, invalid, named, now, pump, relative, resolved, restrict, share_root, shown, stamp, Watch};
use crate::mutation::{is_link, ShareLock};
use crate::passwords::{folder_from_env, is_filtered, Store, MARKER};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::fs::{self, File};
use std::io::{self, BufWriter, Read, Write};
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};
use zip::write::SimpleFileOptions;
use zip::{CompressionMethod, ZipArchive, ZipWriter};

pub const MANIFEST: &str = "rdt-backup.json";
/// Files of the share are below this folder of the ZIP file.
pub const FILES: &str = "files/";
const PREFIX: &str = "rdt-backup-";
const VERSION: u32 = 1;
/// Always part of a backup. Shares of older versions have sequences in `Task Sequences`.
const SMALL: [&str; 4] = ["Control", "Scripts", "Templates", "Task Sequences"];
/// Runtime data and what belongs to the server.
const NEVER: [&str; 4] = [".rdt-state", "Logs", "Captures", "ISO"];
/// Settings and proofs that lie in one of those folders, or in one with content.
pub(super) const ALSO: [&str; 4] = [
    // The models that wait for a driver pack.
    "DriverPacks/Models.txt",
    ".rdt-state/boot.json",
    JOBS,
    CERTIFICATES,
];
/// The schedules of the page Jobs.
pub const JOBS: &str = ".rdt-state/jobs/jobs.json";
/// Proofs of erased disks, one file each.
pub(super) const CERTIFICATES: &str = "Logs/WipeCertificates";
/// Files that are packed already, or hardly get smaller.
const PACKED: [&str; 14] = [
    "wim", "esd", "swm", "cab", "msu", "msi", "msp", "exe", "zip", "7z", "msix", "iso", "png", "jpg",
];

#[derive(Debug, Default, Clone)]
pub struct Options {
    /// Also applications, images, drivers, packages and every other folder of the share.
    pub content: bool,
    /// Keep this many backups in the folder and delete older ones.
    pub keep: Option<usize>,
    /// Folder of the password store. `None`: from `RDT_PASSWORDS_DIR`.
    pub passwords: Option<PathBuf>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Stored {
    pub size: u64,
    pub sha256: String,
    /// Seconds since 1970.
    pub modified: u64,
    /// The part of that second. Recorded hashes belong to an exact time.
    #[serde(default)]
    pub millis: u32,
    /// Who may read it, on a server with Unix permissions.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mode: Option<u32>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Manifest {
    pub version: u32,
    pub created: u64,
    /// The share it was made of.
    pub share: String,
    pub content: bool,
    /// The share had its passwords on request. They are in the files of the backup.
    #[serde(default)]
    pub on_request: bool,
    /// By path in the share, with `/`.
    pub files: BTreeMap<String, Stored>,
}

#[derive(Debug, Clone, Serialize)]
pub struct Made {
    pub path: String,
    pub bytes: u64,
    pub files: usize,
    /// Older backups that went, by name.
    pub removed: Vec<String>,
    /// What is not in the backup, with the reason: links, hidden files, what changed meanwhile.
    pub skipped: Vec<String>,
    /// Older backups that could not be read or deleted, with the reason. They stay.
    pub problems: Vec<String>,
    /// Passwords came from the store of this server.
    pub on_request: bool,
}

#[derive(Debug, Clone, Serialize)]
pub struct Kept {
    pub name: String,
    pub bytes: u64,
    pub modified: u64,
}

/// Refuse a folder for backups that PCs could read. Creates nothing.
pub fn check_folder(share: &Path, folder: &Path) -> io::Result<()> {
    if resolved(folder)?.starts_with(resolved(share)?) {
        return Err(invalid(format!(
            "{} is in the share: PCs could read the backup with its passwords. Choose a folder outside",
            display(folder)
        )));
    }
    Ok(())
}

/// Make a backup. A `target` that is a folder, or ends like one, gets a file named after the time.
pub fn make(share: &Path, target: &Path, options: &Options, watch: &Watch) -> io::Result<Made> {
    let root = share_root(share)?;
    let folder_wanted = target.is_dir() || target.as_os_str().to_string_lossy().ends_with(['/', '\\']);
    if options.keep.is_some() && !folder_wanted {
        return Err(invalid(
            "--keep needs a folder as the target: it counts the backups in it",
        ));
    }
    if options.keep == Some(0) {
        return Err(invalid("--keep must be at least 1"));
    }
    let created = now();
    let target = if folder_wanted {
        target.join(format!("{PREFIX}{}.zip", stamp(created)))
    } else {
        target.to_path_buf()
    };
    let folder = target
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or(Path::new("."));
    check_folder(&root, folder)?;
    fs::create_dir_all(folder).map_err(|e| named(folder, e))?;
    let folder = fs::canonicalize(folder)?;
    let target = folder.join(
        target
            .file_name()
            .ok_or_else(|| invalid("name a file for the backup"))?,
    );
    if target.exists() {
        return Err(io::Error::new(
            io::ErrorKind::AlreadyExists,
            format!("{} exists already", display(&target)),
        ));
    }
    let staged = tempfile::Builder::new().prefix(".rdt-backup-").tempfile_in(&folder)?;
    // Before the first byte of a password is in it.
    restrict(staged.path())?;
    let mut manifest = Manifest {
        version: VERSION,
        created,
        share: display(&root),
        content: options.content,
        on_request: false,
        files: BTreeMap::new(),
    };
    let mut zip = ZipWriter::new(BufWriter::with_capacity(1024 * 1024, staged.as_file()));
    let mut skipped = Vec::new();
    let content = {
        // Nobody changes a rule or catalog while they are read, so they belong together.
        let _lock = ShareLock::acquire_source(&root)?;
        let store = Store::open(&root, &options.passwords.clone().unwrap_or_else(folder_from_env))?;
        manifest.on_request = store.is_some();
        let (settings, content) = collect(&root, options.content, &mut skipped, watch)?;
        let all = settings.iter().chain(&content);
        watch.begin("Writing the backup", all.map(|file| file.size).sum());
        for file in settings {
            let source = File::open(&file.path).map_err(|e| named(&file.path, e))?;
            add(&mut zip, &mut manifest, file, source, store.as_ref(), watch)?;
        }
        content
    };
    // Images and drivers take hours, and nobody could save anything in that time. What somebody replaced
    // since it was listed does not fit to the catalogs above any more.
    for file in content {
        let opened = File::open(&file.path).and_then(|source| {
            let meta = source.metadata()?;
            Ok(((meta.len(), meta.modified()?), source))
        });
        match opened {
            Ok((now, source)) if now == (file.size, file.modified) => {
                add(&mut zip, &mut manifest, file, source, None, watch)?;
            }
            Err(error) if error.kind() != io::ErrorKind::NotFound => return Err(named(&file.path, error)),
            _ => skipped.push(format!("{} (changed while the backup was made)", shown(&file.name))),
        }
    }
    finish(zip, &manifest)?;
    skipped.sort();
    let checked = verify(staged.path(), watch)?;
    if checked != manifest {
        return Err(io::Error::other(
            "the backup does not read back as it was written; it was not kept",
        ));
    }
    staged.as_file().sync_all()?;
    staged.persist_noclobber(&target).map_err(|e| named(&target, e.error))?;
    let (removed, problems) = match options.keep {
        Some(keep) => rotate(&target, keep, &manifest)?,
        None => Default::default(),
    };
    Ok(Made {
        path: display(&target),
        bytes: fs::metadata(&target)?.len(),
        files: manifest.files.len(),
        removed,
        skipped,
        problems,
        on_request: manifest.on_request,
    })
}

struct Found {
    name: String,
    path: PathBuf,
    size: u64,
    modified: SystemTime,
}

/// The settings, and the content. What is left out goes to `skipped`.
fn collect(
    root: &Path,
    content: bool,
    skipped: &mut Vec<String>,
    watch: &Watch,
) -> io::Result<(Vec<Found>, Vec<Found>)> {
    watch.begin("Collecting files", 0);
    let mut open: Vec<(String, PathBuf, bool)> = Vec::new();
    for entry in fs::read_dir(root)? {
        let entry = entry?;
        let name = entry.file_name().to_string_lossy().into_owned();
        let is = |list: &[&str]| list.iter().any(|n| n.eq_ignore_ascii_case(&name));
        if is(&SMALL) {
            open.push((name, entry.path(), true));
        } else if content && !is(&NEVER) && !name.starts_with(".rdt-") {
            if name.starts_with('.') {
                // `.DS_Store`, a recycle bin, `.git`: leftovers of other programs. A restore takes none.
                skipped.push(format!("{name} (hidden)"));
            } else {
                open.push((name, entry.path(), false));
            }
        }
    }
    for name in ALSO {
        let path = root.join(name);
        if path.exists() {
            open.push((name.into(), path, true));
        }
    }
    let (mut settings, mut rest) = (Vec::new(), Vec::new());
    while let Some((name, path, small)) = open.pop() {
        watch.check()?;
        let meta = fs::symlink_metadata(&path).map_err(|e| named(&path, e))?;
        let last = name.rsplit('/').next().unwrap_or(&name);
        // The winget index is a download, and staging of the tools is no content. The marker belongs to
        // the store of this server.
        let own = ["Control/Winget", MARKER].iter().any(|n| name.eq_ignore_ascii_case(n));
        if own || last.starts_with(".rdt-") || (!small && ALSO.contains(&name.as_str())) {
            continue;
        }
        if is_link(&meta) {
            skipped.push(format!("{} (a link to another place)", shown(&name)));
            continue;
        }
        if relative(&name).as_deref() != Some(&name) {
            // Linux allows it. No PC can open it, and a restore refuses it.
            skipped.push(format!("{name} (a name Windows does not allow)"));
            continue;
        }
        if meta.is_dir() {
            for entry in fs::read_dir(&path).map_err(|e| named(&path, e))? {
                let entry = entry?;
                let name = format!("{name}/{}", entry.file_name().to_string_lossy());
                open.push((name, entry.path(), small));
            }
        } else if meta.is_file() {
            let found = Found {
                name,
                path,
                size: meta.len(),
                modified: meta.modified()?,
            };
            if small { &mut settings } else { &mut rest }.push(found);
        }
    }
    settings.sort_by(|a, b| a.name.cmp(&b.name));
    rest.sort_by(|a, b| a.name.cmp(&b.name));
    Ok((settings, rest))
}

fn zip_error(error: zip::result::ZipError) -> io::Error {
    match error {
        zip::result::ZipError::Io(error) => error,
        other => io::Error::new(io::ErrorKind::InvalidData, other.to_string()),
    }
}

type Zip<'a> = ZipWriter<BufWriter<&'a File>>;

fn add(
    zip: &mut Zip,
    manifest: &mut Manifest,
    file: Found,
    mut source: File,
    store: Option<&Store>,
    watch: &Watch,
) -> io::Result<()> {
    let Found { name, path, size, .. } = file;
    let extension = name
        .rsplit_once('.')
        .map(|(_, e)| e.to_ascii_lowercase())
        .unwrap_or_default();
    let method = if PACKED.contains(&extension.as_str()) {
        CompressionMethod::Stored
    } else {
        CompressionMethod::Deflated
    };
    let options = SimpleFileOptions::default()
        .compression_method(method)
        .large_file(size >= u32::MAX.into());
    zip.start_file(format!("{FILES}{name}"), options).map_err(zip_error)?;
    let meta = source.metadata()?;
    #[cfg(unix)]
    let mode = Some(std::os::unix::fs::PermissionsExt::mode(&meta.permissions()) & 0o777);
    #[cfg(not(unix))]
    let mode = None;
    let modified = meta.modified()?.duration_since(UNIX_EPOCH).unwrap_or_default();
    let filled = match store.filter(|_| is_filtered(&name)) {
        Some(store) => {
            let mut bytes = Vec::new();
            source.read_to_end(&mut bytes).map_err(|e| named(&path, e))?;
            Some(store.fill(&name, bytes).map_err(|e| named(&path, e))?)
        }
        None => None,
    };
    let (size, sha256) = match &filled {
        Some(bytes) => pump(&mut bytes.as_slice(), zip, watch),
        None => pump(&mut source, zip, watch),
    }
    .map_err(|e| named(&path, e))?;
    let stored = Stored {
        size,
        sha256,
        modified: modified.as_secs(),
        millis: modified.subsec_millis(),
        mode,
    };
    manifest.files.insert(name, stored);
    Ok(())
}

fn finish(mut zip: Zip, manifest: &Manifest) -> io::Result<()> {
    zip.start_file(MANIFEST, SimpleFileOptions::default())
        .map_err(zip_error)?;
    zip.write_all(&serde_json::to_vec_pretty(manifest).map_err(io::Error::other)?)?;
    zip.finish()
        .map_err(zip_error)?
        .into_inner()
        .map_err(|e| e.into_error())?;
    Ok(())
}

pub(super) fn open(path: &Path) -> io::Result<(ZipArchive<File>, Manifest)> {
    let file = File::open(path).map_err(|e| named(path, e))?;
    let bad = |what: String| io::Error::new(io::ErrorKind::InvalidData, format!("{}: {what}", display(path)));
    let mut zip = ZipArchive::new(file).map_err(|e| bad(e.to_string()))?;
    let manifest: Manifest = {
        let entry = zip
            .by_name(MANIFEST)
            .map_err(|_| bad("this is no backup made by RDT".into()))?;
        serde_json::from_reader(entry).map_err(|e| bad(e.to_string()))?
    };
    if manifest.version != VERSION {
        return Err(bad(format!(
            "the backup has format {}, this version of RDT reads {VERSION}",
            manifest.version
        )));
    }
    Ok((zip, manifest))
}

/// Read every file of a backup and compare it with the list in it.
pub fn verify(path: &Path, watch: &Watch) -> io::Result<Manifest> {
    let (mut zip, manifest) = open(path)?;
    watch.begin("Checking the backup", manifest.files.values().map(|f| f.size).sum());
    for (name, wanted) in &manifest.files {
        let damaged = |why: String| {
            io::Error::new(
                io::ErrorKind::InvalidData,
                format!("the backup is damaged: {name}: {why}"),
            )
        };
        let mut entry = zip
            .by_name(&format!("{FILES}{name}"))
            .map_err(|e| damaged(e.to_string()))?;
        let (size, hash) = pump(&mut entry, &mut io::sink(), watch).map_err(|e| match e.kind() {
            io::ErrorKind::Interrupted => e,
            _ => damaged(e.to_string()),
        })?;
        if (size, hash.as_str()) != (wanted.size, wanted.sha256.as_str()) {
            return Err(damaged("the content differs from the list".into()));
        }
    }
    Ok(manifest)
}

/// The backups in a folder that carry the name this tool gives them, the newest first.
pub fn list(folder: &Path) -> io::Result<Vec<Kept>> {
    let entries = match fs::read_dir(folder) {
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(Vec::new()),
        entries => entries?,
    };
    let mut found = Vec::new();
    for entry in entries {
        let entry = entry?;
        let name = entry.file_name().to_string_lossy().into_owned();
        let ours = name
            .strip_prefix(PREFIX)
            .and_then(|n| n.strip_suffix(".zip"))
            .is_some_and(|n| n.len() == 15 && n.bytes().all(|b| b.is_ascii_digit() || b == b'-'));
        let meta = entry.metadata()?;
        if ours && meta.is_file() {
            found.push(Kept {
                name,
                bytes: meta.len(),
                modified: meta
                    .modified()?
                    .duration_since(std::time::UNIX_EPOCH)
                    .map_or(0, |d| d.as_secs()),
            });
        }
    }
    found.sort_by(|a, b| b.name.cmp(&a.name));
    Ok(found)
}

/// Delete older backups than the newest `keep` of the same share and kind. A small backup never pushes out
/// one with content. Returns what went, and what could not be read or deleted.
fn rotate(made: &Path, keep: usize, manifest: &Manifest) -> io::Result<(Vec<String>, Vec<String>)> {
    let folder = made.parent().unwrap_or(made);
    let (mut removed, mut problems, mut kept) = (Vec::new(), Vec::new(), 1);
    for old in list(folder)? {
        let path = folder.join(&old.name);
        if path == made {
            continue;
        }
        match open(&path) {
            Ok((_, other)) if other.share == manifest.share && other.content == manifest.content => {}
            Ok(_) => continue,
            Err(error) => {
                problems.push(format!("the old backup {} stays: {error}", old.name));
                continue;
            }
        }
        if kept < keep {
            kept += 1;
        } else if let Err(error) = fs::remove_file(&path) {
            problems.push(format!("the old backup {} could not be deleted: {error}", old.name));
        } else {
            removed.push(old.name);
        }
    }
    Ok((removed, problems))
}

#[cfg(test)]
mod tests {
    use super::super::testing::{self, seed};
    use super::*;

    fn share() -> (tempfile::TempDir, PathBuf, PathBuf) {
        let dir = tempfile::tempdir().unwrap();
        let (share, safe) = (dir.path().join("share"), dir.path().join("safe"));
        testing::share(&share);
        seed(
            &share,
            &[
                ("Templates/Unattend_x64.xml", "<unattend/>"),
                ("Control/Winget/index.db", "cache"),
                ("DriverPacks/Models.txt", "Lenovo 21CB"),
                ("DriverPacks/Lenovo/21CB/a.inf", ""),
                ("Task Sequences/OLD/OLD.xml", "<sequence/>"),
                ("Logs/audit.jsonl", ""),
                ("Logs/WipeCertificates/a.json", "{}"),
                (".rdt-state/boot.json", "{}"),
                (".rdt-state/jobs/jobs.json", "{}"),
                (".rdt-state/jobs/a.log", ""),
                (".DS_Store", ""),
            ],
        );
        fs::create_dir_all(&safe).unwrap();
        (dir, share, safe)
    }

    #[test]
    fn a_backup_holds_the_settings_and_on_request_the_content() {
        let (_dir, share, safe) = share();
        let watch = Watch::default();
        let made = make(&share, &safe.join("one.zip"), &Options::default(), &watch).unwrap();
        let small = verify(&safe.join("one.zip"), &watch).unwrap();
        let names: Vec<_> = small.files.keys().map(String::as_str).collect();
        assert_eq!(
            names,
            [
                ".rdt-state/boot.json",
                ".rdt-state/jobs/jobs.json",
                "Control/Applications.xml",
                "Control/Bootstrap.ini",
                "Control/CustomSettings.ini",
                "Control/OperatingSystems.xml",
                "Control/TaskSequences.xml",
                "Control/W11/TS.xml",
                "DriverPacks/Models.txt",
                "Logs/WipeCertificates/a.json",
                "Scripts/Custom.ps1",
                "Task Sequences/OLD/OLD.xml",
                "Templates/Unattend_x64.xml",
            ]
        );
        assert_eq!(
            (made.files, made.bytes),
            (13, fs::metadata(safe.join("one.zip")).unwrap().len())
        );
        assert!(watch.progress().done > 0);

        let all = Options {
            content: true,
            ..Options::default()
        };
        let made = make(&share, &safe.join("all.zip"), &all, &watch).unwrap();
        assert_eq!(made.skipped, [".DS_Store (hidden)"]);
        let all = verify(&safe.join("all.zip"), &watch).unwrap();
        assert!(all.content && all.files.contains_key("Applications/Tool/setup.exe"));
        assert!(all.files.contains_key("DriverPacks/Lenovo/21CB/a.inf"));
        assert!(!all
            .files
            .keys()
            .any(|k| k.contains("audit") || k.contains("Winget") || k.ends_with(".log")));
    }

    #[test]
    fn unsafe_targets_are_refused_and_a_damaged_file_is_noticed() {
        let (_dir, share, safe) = share();
        let watch = Watch::default();
        let refused = |target: &Path, options: &Options| make(&share, target, options, &watch).unwrap_err().to_string();
        assert!(refused(&share.join("Backup/x.zip"), &Options::default()).contains("in the share"));
        assert!(!share.join("Backup").exists(), "refused before anything is created");
        fs::write(safe.join("x.zip"), "").unwrap();
        assert!(refused(&safe.join("x.zip"), &Options::default()).contains("exists already"));
        let keep = Options {
            keep: Some(2),
            ..Options::default()
        };
        assert!(refused(&safe.join("y.zip"), &keep).contains("folder"));
        assert!(verify(&safe.join("x.zip"), &watch).is_err());

        make(&share, &safe.join("good.zip"), &Options::default(), &watch).unwrap();
        let mut bytes = fs::read(safe.join("good.zip")).unwrap();
        let name = b"Control/Applications.xml";
        let at = bytes.windows(name.len()).position(|w| w == name).unwrap() + name.len() + 40;
        bytes[at] ^= 0xff;
        fs::write(safe.join("bad.zip"), bytes).unwrap();
        assert!(verify(&safe.join("bad.zip"), &watch).is_err());
        assert_eq!(fs::read_dir(&safe).unwrap().count(), 3, "no staging file stays");
    }

    #[test]
    fn links_are_named_and_files_that_cannot_be_read_stop_it() {
        let (_dir, share, safe) = share();
        let watch = Watch::default();
        #[cfg(unix)]
        std::os::unix::fs::symlink(&safe, share.join("Scripts/Elsewhere")).unwrap();
        // A junction needs no rights of its own.
        #[cfg(windows)]
        {
            let done = std::process::Command::new("cmd.exe")
                .args(["/c", "mklink", "/J"])
                .arg(share.join("Scripts").join("Elsewhere"))
                .arg(&safe)
                .output()
                .unwrap();
            assert!(done.status.success());
        }
        let made = make(&share, &safe.join("a.zip"), &Options::default(), &watch).unwrap();
        assert_eq!(made.skipped, [r"Scripts\Elsewhere (a link to another place)"]);
        // A reparse point that is no link belongs into the backup. Nobody can open this one.
        #[cfg(windows)]
        {
            seed(&share, &[("Scripts/Kept.ps1", "")]);
            testing::reparse(&share.join("Scripts/Kept.ps1"));
            let error = make(&share, &safe.join("b.zip"), &Options::default(), &watch).unwrap_err();
            assert!(error.to_string().contains("Kept.ps1"), "{error}");
            assert!(!safe.join("b.zip").exists());
        }
    }

    #[test]
    fn rotation_counts_only_backups_of_this_share_and_kind() {
        let (_dir, share, safe) = share();
        let watch = Watch::default();
        let make = |target: &Path, content, keep| {
            let options = Options {
                content,
                keep,
                ..Options::default()
            };
            super::make(&share, target, &options, &watch).unwrap()
        };
        let old = |day: u32| safe.join(format!("rdt-backup-202001{day:02}-000000.zip"));
        make(&old(1), true, None);
        make(&old(2), false, None);
        make(&old(3), false, None);
        fs::write(old(4), "damaged").unwrap();
        fs::write(safe.join("rdt-backup-mine.zip"), "").unwrap();
        // A backup of another share in the same folder.
        let other = safe.join("other");
        testing::share(&other);
        super::make(&other, &old(5), &Options::default(), &watch).unwrap();

        let made = make(&safe, false, Some(2));
        assert_eq!(made.removed, ["rdt-backup-20200102-000000.zip"]);
        assert!(
            made.problems.len() == 1 && made.problems[0].contains("20200104"),
            "{made:?}"
        );
        for stays in [old(1), old(3), old(4), old(5), safe.join("rdt-backup-mine.zip")] {
            assert!(stays.exists(), "{}", stays.display());
        }
        assert!(made.path.ends_with(&list(&safe).unwrap()[0].name));
    }

    /// Somebody replaces an image while the content is packed: nobody waits for the lock any more.
    #[test]
    fn the_lock_is_free_while_content_is_packed() {
        let (_dir, share, safe) = share();
        // One file is read after the settings, so the share is locked no more once it is reached.
        let big = share.join("Applications/A big one.bin");
        File::create(&big).unwrap().set_len(256 << 20).unwrap();
        seed(&share, &[("Packages/late.msu", "listed")]);
        let watch = Watch::default();
        let options = Options {
            content: true,
            ..Options::default()
        };
        let made = std::thread::scope(|scope| {
            let made = scope.spawn(|| make(&share, &safe.join("a.zip"), &options, &watch));
            while watch.progress().step != "Writing the backup" || watch.progress().done < 1 << 20 {
                std::thread::yield_now();
            }
            let _lock = ShareLock::acquire_within(&share, std::time::Duration::from_secs(5)).unwrap();
            assert_eq!(watch.progress().step, "Writing the backup");
            seed(&share, &[("Packages/late.msu", "another one")]);
            made.join().unwrap().unwrap()
        });
        assert_eq!(
            made.skipped,
            [
                ".DS_Store (hidden)",
                r"Packages\late.msu (changed while the backup was made)"
            ]
        );
        let files = verify(&safe.join("a.zip"), &watch).unwrap().files;
        assert!(files.contains_key("Applications/A big one.bin") && !files.contains_key("Packages/late.msu"));
    }
}
