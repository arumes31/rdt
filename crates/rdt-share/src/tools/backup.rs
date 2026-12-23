//! `rdt backup`: rules, catalogs, sequences, scripts, machine records and settings in one ZIP file.
//!
//! The file holds the passwords of the rules, so only administrators, SYSTEM and its owner can open
//! it. It is written next to its final place, read back and compared before it gets its name.
//!
//! With passwords on request they are not in the files of the share. The backup has the files with
//! them, and not the marker, so that it works on any server, as offline media do.

use super::{display, invalid, named, now, pump, resolved, restrict, share_root, shown, stamp, Watch};
use crate::mutation::{is_link, ShareLock};
use crate::passwords::{folder_from_env, is_filtered, Store, MARKER};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::fs::{self, File};
use std::io::{self, BufWriter, Read, Write};
use std::path::{Path, PathBuf};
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
    /// Links, which are not followed: what they lead to is not in the backup.
    pub skipped: Vec<String>,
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
    let (manifest, skipped) = {
        // Nobody changes a rule or catalog while they are read, so they belong together.
        let _lock = ShareLock::acquire_source(&root)?;
        let store = Store::open(&root, &options.passwords.clone().unwrap_or_else(folder_from_env))?;
        let (files, skipped) = collect(&root, options.content, watch)?;
        let manifest = Manifest {
            version: VERSION,
            created,
            share: display(&root),
            content: options.content,
            on_request: store.is_some(),
            files: BTreeMap::new(),
        };
        (
            write(staged.as_file(), manifest, files, store.as_ref(), watch)?,
            skipped,
        )
    };
    let checked = verify(staged.path(), watch)?;
    if checked != manifest {
        return Err(io::Error::other(
            "the backup does not read back as it was written; it was not kept",
        ));
    }
    staged.as_file().sync_all()?;
    staged.persist_noclobber(&target).map_err(|e| named(&target, e.error))?;
    Ok(Made {
        path: display(&target),
        bytes: fs::metadata(&target)?.len(),
        files: manifest.files.len(),
        removed: options
            .keep
            .map(|keep| rotate(&folder, keep))
            .transpose()?
            .unwrap_or_default(),
        skipped,
        on_request: manifest.on_request,
    })
}

/// Name, path and size of a file.
type Found = (String, PathBuf, u64);

/// The files, and the links that are left out.
fn collect(root: &Path, content: bool, watch: &Watch) -> io::Result<(Vec<Found>, Vec<String>)> {
    watch.begin("Collecting files", 0);
    let mut found = Vec::new();
    let mut skipped = Vec::new();
    let mut open = Vec::new();
    for entry in fs::read_dir(root)? {
        let entry = entry?;
        let name = entry.file_name().to_string_lossy().into_owned();
        let is = |list: &[&str]| list.iter().any(|n| n.eq_ignore_ascii_case(&name));
        if is(&SMALL) || (content && !is(&NEVER)) {
            open.push((name, entry.path()));
        }
    }
    // The models that wait for a driver pack are a setting, not content.
    let models = root.join("DriverPacks").join("Models.txt");
    if !content && models.is_file() {
        open.push(("DriverPacks/Models.txt".into(), models));
    }
    while let Some((name, path)) = open.pop() {
        watch.check()?;
        let meta = fs::symlink_metadata(&path).map_err(|e| named(&path, e))?;
        let last = name.rsplit('/').next().unwrap_or(&name);
        // The winget index is a download, and staging of the tools is no content. The marker belongs to
        // the store of this server.
        let own = ["Control/Winget", MARKER].iter().any(|n| name.eq_ignore_ascii_case(n));
        if own || last.starts_with(".rdt-") {
            continue;
        }
        if is_link(&meta) {
            skipped.push(shown(&name));
            continue;
        }
        if meta.is_dir() {
            for entry in fs::read_dir(&path).map_err(|e| named(&path, e))? {
                let entry = entry?;
                open.push((format!("{name}/{}", entry.file_name().to_string_lossy()), entry.path()));
            }
        } else if meta.is_file() {
            found.push((name, path, meta.len()));
        }
    }
    found.sort();
    skipped.sort();
    Ok((found, skipped))
}

fn zip_error(error: zip::result::ZipError) -> io::Error {
    match error {
        zip::result::ZipError::Io(error) => error,
        other => io::Error::new(io::ErrorKind::InvalidData, other.to_string()),
    }
}

fn write(
    file: &File,
    mut manifest: Manifest,
    files: Vec<Found>,
    store: Option<&Store>,
    watch: &Watch,
) -> io::Result<Manifest> {
    let mut zip = ZipWriter::new(BufWriter::with_capacity(1024 * 1024, file));
    watch.begin("Writing the backup", files.iter().map(|(_, _, size)| size).sum());
    for (name, path, size) in files {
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
        let mut source = File::open(&path).map_err(|e| named(&path, e))?;
        let meta = source.metadata()?;
        #[cfg(unix)]
        let mode = Some(std::os::unix::fs::PermissionsExt::mode(&meta.permissions()) & 0o777);
        #[cfg(not(unix))]
        let mode = None;
        let modified = meta
            .modified()?
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |d| d.as_secs());
        let filled = match store.filter(|_| is_filtered(&name)) {
            Some(store) => {
                let mut bytes = Vec::new();
                source.read_to_end(&mut bytes).map_err(|e| named(&path, e))?;
                Some(store.fill(&name, bytes).map_err(|e| named(&path, e))?)
            }
            None => None,
        };
        let (size, sha256) = match &filled {
            Some(bytes) => pump(&mut bytes.as_slice(), &mut zip, watch),
            None => pump(&mut source, &mut zip, watch),
        }
        .map_err(|e| named(&path, e))?;
        let stored = Stored {
            size,
            sha256,
            modified,
            mode,
        };
        manifest.files.insert(name, stored);
    }
    zip.start_file(MANIFEST, SimpleFileOptions::default())
        .map_err(zip_error)?;
    zip.write_all(&serde_json::to_vec_pretty(&manifest).map_err(io::Error::other)?)?;
    zip.finish()
        .map_err(zip_error)?
        .into_inner()
        .map_err(|e| e.into_error())?;
    Ok(manifest)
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

fn rotate(folder: &Path, keep: usize) -> io::Result<Vec<String>> {
    let mut removed = Vec::new();
    for old in list(folder)?.into_iter().skip(keep) {
        fs::remove_file(folder.join(&old.name))?;
        removed.push(old.name);
    }
    Ok(removed)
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
                "Control/Applications.xml",
                "Control/Bootstrap.ini",
                "Control/CustomSettings.ini",
                "Control/OperatingSystems.xml",
                "Control/TaskSequences.xml",
                "Control/W11/TS.xml",
                "DriverPacks/Models.txt",
                "Scripts/Custom.ps1",
                "Task Sequences/OLD/OLD.xml",
                "Templates/Unattend_x64.xml",
            ]
        );
        assert_eq!(
            (made.files, made.bytes),
            (10, fs::metadata(safe.join("one.zip")).unwrap().len())
        );
        assert!(watch.progress().done > 0);

        let all = Options {
            content: true,
            ..Options::default()
        };
        make(&share, &safe.join("all.zip"), &all, &watch).unwrap();
        let all = verify(&safe.join("all.zip"), &watch).unwrap();
        assert!(all.content && all.files.contains_key("Applications/Tool/setup.exe"));
        assert!(all.files.contains_key("DriverPacks/Lenovo/21CB/a.inf"));
        assert!(!all
            .files
            .keys()
            .any(|k| k.starts_with("Logs") || k.contains("Winget") || k.starts_with('.')));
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
        let at = bytes.windows(5).position(|w| w == b"files").unwrap() + 60;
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
        assert_eq!(made.skipped, [r"Scripts\Elsewhere"]);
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
    fn rotation_counts_only_its_own_files() {
        let (_dir, share, safe) = share();
        for name in [
            "rdt-backup-20200101-000000.zip",
            "rdt-backup-20200102-000000.zip",
            "rdt-backup-mine.zip",
            "notes.txt",
        ] {
            fs::write(safe.join(name), "").unwrap();
        }
        let options = Options {
            keep: Some(2),
            ..Options::default()
        };
        let made = make(&share, &safe, &options, &Watch::default()).unwrap();
        assert_eq!(made.removed, ["rdt-backup-20200101-000000.zip"]);
        let left = list(&safe).unwrap();
        assert_eq!(left.len(), 2);
        assert!(made.path.ends_with(&left[0].name));
        assert!(safe.join("rdt-backup-mine.zip").exists() && safe.join("notes.txt").exists());
    }
}
