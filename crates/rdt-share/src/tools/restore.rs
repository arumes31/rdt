//! `rdt restore`: put the files of a backup back into a share.
//!
//! The files of a backup have their passwords in them. A share with passwords on request gets them in
//! its store, any other share in its files.

use super::backup::{open, verify, Stored, ALSO, CERTIFICATES, FILES};
use super::{display, hex, invalid, named, pump, relative, shown, write_files, Watch};
use crate::mutation::{ensure_plain, write_control_with_permissions, ShareLock};
use crate::passwords::{is_filtered, Changes, Store, MARKER};
use serde::Serialize;
use std::fs::{self, File};
use std::io::{self, Read};
use std::path::Path;
use std::time::{Duration, UNIX_EPOCH};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Action {
    Add,
    Replace,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Change {
    pub action: Action,
    /// Relative to the share, with `/`.
    pub path: String,
    pub bytes: u64,
}

#[derive(Debug, Default, Serialize)]
pub struct Plan {
    /// When the backup was made, seconds since 1970, and of which share.
    pub created: u64,
    pub source: String,
    pub changes: Vec<Change>,
    /// Files that are the same already.
    pub same: usize,
    /// Files in `Control` and `Scripts` that the backup does not have. They stay.
    pub extra: Vec<String>,
    /// Files of the backup that are not taken, with the reason.
    pub left_out: Vec<String>,
    /// The share of the backup had its passwords on request.
    pub was_on_request: bool,
    /// This share has. Otherwise the passwords are readable in its files afterwards.
    pub on_request: bool,
}

fn store(share: &Path, passwords: &Path) -> io::Result<Option<Store>> {
    Store::open(share, passwords).map_err(|e| {
        io::Error::new(
            e.kind(),
            format!("{e}. To restore the passwords into the files of the share instead, delete {MARKER} in it first"),
        )
    })
}

/// What a restore would change. Reads the whole backup, so a damaged one is found before anything is written.
pub fn plan(backup: &Path, share: &Path, passwords: &Path, watch: &Watch) -> io::Result<Plan> {
    let manifest = verify(backup, watch)?;
    let mut plan = Plan {
        created: manifest.created,
        source: manifest.share.clone(),
        was_on_request: manifest.on_request,
        ..Plan::default()
    };
    let store = store(share, passwords)?;
    plan.on_request = store.is_some();
    // Only a version before the store was part of the backup wrote the marker. Its files have empty places.
    if store.is_none() && manifest.files.keys().any(|k| k.eq_ignore_ascii_case(MARKER)) {
        return Err(invalid(
            "this backup was made without the passwords of the share, which were on request. It would empty the passwords in this share",
        ));
    }
    watch.begin(
        "Comparing with the share",
        manifest.files.values().map(|f| f.size).sum(),
    );
    for (name, stored) in &manifest.files {
        // The names come from a file: they must not lead out of the share.
        if relative(name).as_deref() != Some(name) {
            return Err(invalid(format!(
                "the backup holds the path '{name}', which is not allowed"
            )));
        }
        if name.eq_ignore_ascii_case(MARKER) {
            continue;
        }
        // Older backups have `.DS_Store` and the like. The state of the share itself is never replaced.
        if name.starts_with('.') && !ALSO.contains(&name.as_str()) {
            plan.left_out.push(format!("{} (hidden)", shown(name)));
            continue;
        }
        let path = share.join(name);
        if share.exists() {
            ensure_plain(share, Path::new(name))?;
        }
        let action = match File::open(&path) {
            Err(error) if matches!(error.kind(), io::ErrorKind::NotFound | io::ErrorKind::NotADirectory) => Action::Add,
            Err(error) => return Err(named(&path, error)),
            Ok(mut file) => {
                let same = match store.as_ref().filter(|_| is_filtered(name)) {
                    Some(store) => {
                        let mut bytes = Vec::new();
                        file.read_to_end(&mut bytes)?;
                        // A damaged file is replaced.
                        let filled = store.fill(name, bytes).unwrap_or_default();
                        hex(ring::digest::digest(&ring::digest::SHA256, &filled).as_ref()) == stored.sha256
                    }
                    None => {
                        file.metadata()?.len() == stored.size
                            && pump(&mut file, &mut io::sink(), watch)?.1 == stored.sha256
                    }
                };
                if same {
                    plan.same += 1;
                    continue;
                }
                if name.starts_with(CERTIFICATES) {
                    plan.left_out
                        .push(format!("{} (the share has it: a certificate is final)", shown(name)));
                    continue;
                }
                Action::Replace
            }
        };
        plan.changes.push(Change {
            action,
            path: name.clone(),
            bytes: stored.size,
        });
    }
    for top in ["Control", "Scripts", "Task Sequences"] {
        let mut open = vec![(top.to_string(), share.join(top))];
        while let Some((name, path)) = open.pop() {
            for entry in fs::read_dir(&path).into_iter().flatten().flatten() {
                let name = format!("{name}/{}", entry.file_name().to_string_lossy());
                if ["Control/Winget", MARKER].iter().any(|n| name.eq_ignore_ascii_case(n)) {
                    continue;
                }
                if entry.file_type()?.is_dir() {
                    open.push((name, entry.path()));
                } else if !manifest.files.keys().any(|k| k.eq_ignore_ascii_case(&name)) {
                    plan.extra.push(name);
                }
            }
        }
    }
    plan.extra.sort();
    Ok(plan)
}

/// For a file that is new in the share. One that is there keeps its own.
#[cfg(unix)]
fn permissions(mode: Option<u32>) -> Option<fs::Permissions> {
    mode.map(std::os::unix::fs::PermissionsExt::from_mode)
}

#[cfg(not(unix))]
fn permissions(_: Option<u32>) -> Option<fs::Permissions> {
    None
}

/// Publish a file outside `Control`.
fn place(target: &Path, source: &mut dyn Read, stored: &Stored, watch: &Watch) -> io::Result<()> {
    let folder = target.parent().unwrap_or(target);
    fs::create_dir_all(folder).map_err(|e| named(folder, e))?;
    let mut staged = tempfile::Builder::new().prefix(".rdt-copy-").tempfile_in(folder)?;
    let (_, hash) = pump(source, staged.as_file_mut(), watch)?;
    if hash != stored.sha256 {
        return Err(io::Error::other(format!(
            "the backup changed while {} was read",
            display(target)
        )));
    }
    let _ = staged
        .as_file()
        .set_modified(UNIX_EPOCH + Duration::from_secs(stored.modified) + Duration::from_millis(stored.millis.into()));
    // A temporary file is only for its owner. A file of the share is for the PCs.
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mode = fs::metadata(target).map_or(stored.mode.unwrap_or(0o644), |m| m.permissions().mode() & 0o777);
        staged.as_file().set_permissions(fs::Permissions::from_mode(mode))?;
    }
    staged.as_file().sync_all()?;
    crate::share::make_writable(target)?;
    staged.persist(target).map_err(|e| named(target, e.error))?;
    crate::progress::checkpoint(target);
    Ok(())
}

/// Do it: content first, then everything in `Control` in one step, so that no catalog names content
/// that is not there yet.
pub fn apply(backup: &Path, share: &Path, passwords: &Path, watch: &Watch) -> io::Result<Plan> {
    fs::create_dir_all(share).map_err(|e| named(share, e))?;
    let _lock = ShareLock::acquire(share)?;
    let plan = plan(backup, share, passwords, watch)?;
    let (mut zip, manifest) = open(backup)?;
    // Everything in `Control`, and files elsewhere that can have a password.
    let mut texts = Changes::new();
    watch.begin("Restoring", plan.changes.iter().map(|c| c.bytes).sum());
    for change in &plan.changes {
        let stored = &manifest.files[&change.path];
        let mut entry = zip
            .by_name(&format!("{FILES}{}", change.path))
            .map_err(|e| io::Error::new(io::ErrorKind::InvalidData, format!("{}: {e}", change.path)))?;
        let target = share.join(&change.path);
        if let Some(rest) = change
            .path
            .strip_prefix("Control/")
            .or_else(|| change.path.strip_prefix("control/"))
        {
            let mut bytes = Vec::new();
            entry.read_to_end(&mut bytes)?;
            watch.add(bytes.len() as u64);
            texts.push((share.join("Control").join(rest), Some(bytes)));
            continue;
        }
        if is_filtered(&change.path) {
            let mut bytes = Vec::new();
            entry.read_to_end(&mut bytes)?;
            texts.push((target, Some(bytes)));
            continue;
        }
        place(&target, &mut entry, stored, watch)?;
    }
    // The mode a new file gets is that of the one in the backup.
    let of = |path: &Path| {
        let name = path.strip_prefix(share).ok()?.to_string_lossy().replace('\\', "/");
        manifest.files.get(&name)
    };
    let write = |changes: &Changes| {
        let mut control = Vec::new();
        for (path, bytes) in changes {
            let bytes = bytes.as_deref();
            let stored = of(path);
            if path.starts_with(share.join("Control")) {
                control.push((path.as_path(), bytes, permissions(stored.and_then(|s| s.mode))));
            } else if let (Some(mut bytes), Some(stored)) = (bytes, stored) {
                // Without its passwords it is another content than in the backup.
                let mut stored = stored.clone();
                stored.sha256 = hex(ring::digest::digest(&ring::digest::SHA256, bytes).as_ref());
                place(path, &mut bytes, &stored, watch)?;
            }
        }
        let writes: Vec<_> = control
            .iter()
            .map(|(path, bytes, mode)| (*path, bytes.map(|bytes| (bytes, mode.as_ref()))))
            .collect();
        match writes.is_empty() {
            true => Ok(()),
            false => write_control_with_permissions(share, &writes),
        }
    };
    write_files(share, store(share, passwords)?, texts, write)?;
    Ok(plan)
}

#[cfg(test)]
mod tests {
    use super::super::backup::{make, Options};
    use super::super::testing::{self, seed};
    use super::*;

    #[test]
    fn a_restore_lists_first_and_then_brings_back_what_differs() {
        let dir = tempfile::tempdir().unwrap();
        let (share, file) = (dir.path().join("share"), dir.path().join("b.zip"));
        testing::share(&share);
        let watch = Watch::default();
        let all = Options {
            content: true,
            ..Options::default()
        };
        make(&share, &file, &all, &watch).unwrap();
        let before = fs::read(share.join("Control/CustomSettings.ini")).unwrap();
        fs::remove_file(share.join("Applications/Tool/setup.exe")).unwrap();
        fs::remove_dir_all(share.join("Control/W11")).unwrap();
        seed(
            &share,
            &[
                ("Control/CustomSettings.ini", "broken"),
                ("Control/NEW/TS.xml", "<sequence/>"),
            ],
        );

        let planned = plan(&file, &share, dir.path(), &watch).unwrap();
        let changes: Vec<_> = planned.changes.iter().map(|c| (c.action, c.path.as_str())).collect();
        assert_eq!(
            changes,
            [
                (Action::Add, "Applications/Tool/setup.exe"),
                (Action::Replace, "Control/CustomSettings.ini"),
                (Action::Add, "Control/W11/TS.xml"),
            ]
        );
        assert_eq!(planned.extra, ["Control/NEW/TS.xml"]);
        assert_eq!(
            fs::read_to_string(share.join("Control/CustomSettings.ini")).unwrap(),
            "broken"
        );

        apply(&file, &share, dir.path(), &watch).unwrap();
        assert_eq!(fs::read(share.join("Control/CustomSettings.ini")).unwrap(), before);
        assert!(share.join("Applications/Tool/setup.exe").is_file() && share.join("Control/NEW/TS.xml").is_file());
        assert!(plan(&file, &share, dir.path(), &watch).unwrap().changes.is_empty());

        // Into an empty folder: a new share.
        let fresh = dir.path().join("fresh");
        apply(&file, &fresh, dir.path(), &watch).unwrap();
        assert_eq!(fs::read(fresh.join("Control/CustomSettings.ini")).unwrap(), before);
    }

    /// Schedules, boot image settings and certificates lie in folders a backup leaves out otherwise.
    #[test]
    fn state_comes_back_and_a_certificate_stays_as_it_is() {
        let dir = tempfile::tempdir().unwrap();
        let (share, file) = (dir.path().join("share"), dir.path().join("b.zip"));
        testing::share(&share);
        let kept = [
            (".rdt-state/boot.json", "boot"),
            (".rdt-state/jobs/jobs.json", "jobs"),
            ("Logs/WipeCertificates/a.json", "erased"),
            ("Logs/WipeCertificates/b.json", "erased"),
        ];
        seed(&share, &kept);
        let image = share.join("Operating Systems/W11/install.wim");
        let time = UNIX_EPOCH + Duration::from_millis(1_700_000_000_123);
        File::options()
            .write(true)
            .open(&image)
            .unwrap()
            .set_modified(time)
            .unwrap();
        let watch = Watch::default();
        let all = Options {
            content: true,
            ..Options::default()
        };
        make(&share, &file, &all, &watch).unwrap();

        let fresh = dir.path().join("fresh");
        seed(&fresh, &[("Logs/WipeCertificates/a.json", "another")]);
        let done = apply(&file, &fresh, dir.path(), &watch).unwrap();
        assert_eq!(done.left_out.len(), 1, "{done:?}");
        let read = |name: &str| fs::read_to_string(fresh.join(name)).unwrap();
        assert_eq!(read(kept[0].0) + &read(kept[1].0), "bootjobs");
        assert_eq!(read(kept[2].0) + &read(kept[3].0), "anothererased");
        // Hashes are recorded for the exact time of a file.
        let copy = fresh.join("Operating Systems/W11/install.wim");
        assert_eq!(fs::metadata(copy).unwrap().modified().unwrap(), time);
    }

    const ANSWER: &str = "<unattend><AdministratorPassword><Value></Value></AdministratorPassword></unattend>";

    /// The sample share with passwords in its rules and in two answer files.
    fn with_passwords(root: &Path) {
        testing::share(root);
        let answer = ANSWER.replace("<Value></Value>", "<Value>sample-answer</Value>");
        seed(
            root,
            &[
                (
                    "Control/CustomSettings.ini",
                    "[Settings]\r\nPriority=Default\r\n[Default]\r\nAdminPassword=sample-rule\r\n",
                ),
                ("Control/W11/Unattend.xml", &answer),
                ("Task Sequences/OLD/Unattend.xml", &answer),
            ],
        );
    }

    /// Turn passwords on request on, as the console does.
    fn on_request(share: &Path, folder: &Path) {
        let mut store = Store::create(share, folder).unwrap();
        let changes = store.collect().unwrap();
        store
            .publish(|| {
                for (path, bytes) in &changes {
                    fs::write(path, bytes.as_ref().unwrap())?;
                }
                Ok(())
            })
            .unwrap();
    }

    fn readable(share: &Path) -> Vec<bool> {
        [
            "Control/CustomSettings.ini",
            "Control/W11/Unattend.xml",
            "Task Sequences/OLD/Unattend.xml",
        ]
        .iter()
        .map(|name| fs::read_to_string(share.join(name)).unwrap().contains("sample-"))
        .collect()
    }

    #[test]
    fn passwords_survive_wherever_the_store_was_turned_on_or_off() {
        let dir = tempfile::tempdir().unwrap();
        let (share, folder) = (dir.path().join("share"), dir.path().join("passwords"));
        let (before, during) = (dir.path().join("before.zip"), dir.path().join("during.zip"));
        let watch = Watch::default();
        let options = Options {
            passwords: Some(folder.clone()),
            ..Options::default()
        };
        with_passwords(&share);
        assert!(!make(&share, &before, &options, &watch).unwrap().on_request);
        on_request(&share, &folder);
        assert_eq!(readable(&share), [false; 3]);
        assert!(make(&share, &during, &options, &watch).unwrap().on_request);
        assert!(!verify(&during, &watch).unwrap().files.contains_key(MARKER));

        // While it is on, both backups are what the share has, and nothing becomes readable.
        for backup in [&before, &during] {
            assert_eq!(plan(backup, &share, &folder, &watch).unwrap().changes, []);
            for name in ["Control/CustomSettings.ini", "Task Sequences/OLD/Unattend.xml"] {
                fs::write(share.join(name), "").unwrap();
            }
            let done = apply(backup, &share, &folder, &watch).unwrap();
            assert!(done.on_request && done.changes.len() == 2, "{done:?}");
            assert_eq!(readable(&share), [false; 3]);
            let store = Store::open(&share, &folder).unwrap().unwrap();
            assert_eq!(store.list().unwrap().iter().filter(|p| p.stored).count(), 3);
            assert_eq!(plan(backup, &share, &folder, &watch).unwrap().changes, []);
        }

        // On a new server, which has no store.
        let fresh = dir.path().join("fresh");
        let done = apply(&during, &fresh, &dir.path().join("none"), &watch).unwrap();
        assert!(done.was_on_request && !done.on_request);
        assert_eq!(readable(&fresh), [true; 3]);
        assert!(!fresh.join(MARKER).exists());

        // Turned off again: the passwords are in the files, and stay there.
        let store = Store::open(&share, &folder).unwrap().unwrap();
        for (path, bytes) in store.give_back().unwrap() {
            match bytes {
                Some(bytes) => fs::write(path, bytes).unwrap(),
                None => fs::remove_file(path).unwrap(),
            }
        }
        store.delete().unwrap();
        apply(&during, &share, &folder, &watch).unwrap();
        assert_eq!(readable(&share), [true; 3]);
    }

    #[test]
    fn a_lost_store_stops_backup_and_restore_with_the_way_out() {
        let dir = tempfile::tempdir().unwrap();
        let (share, folder, file) = (
            dir.path().join("share"),
            dir.path().join("passwords"),
            dir.path().join("b.zip"),
        );
        let watch = Watch::default();
        let options = Options {
            passwords: Some(folder.clone()),
            ..Options::default()
        };
        with_passwords(&share);
        on_request(&share, &folder);
        make(&share, &file, &options, &watch).unwrap();
        fs::remove_dir_all(&folder).unwrap();
        assert!(make(&share, &dir.path().join("c.zip"), &options, &watch).is_err());
        let error = apply(&file, &share, &folder, &watch).unwrap_err();
        assert!(error.to_string().contains(&format!("delete {MARKER}")), "{error}");
        fs::remove_file(share.join(MARKER)).unwrap();
        apply(&file, &share, &folder, &watch).unwrap();
        assert_eq!(readable(&share), [true; 3]);
    }

    #[test]
    fn a_backup_cannot_write_outside_the_share() {
        use std::io::Write;
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("evil.zip");
        let share = dir.path().join("share");
        // As an older version wrote it, without the part of a second.
        let restore = |name: &str| {
            let mut zip = zip::ZipWriter::new(File::create(&file).unwrap());
            let options = zip::write::SimpleFileOptions::default();
            zip.start_file(format!("files/{name}"), options).unwrap();
            zip.write_all(b"x").unwrap();
            zip.start_file(super::super::backup::MANIFEST, options).unwrap();
            let hash = "2d711642b726b04401627ca9fbac32f5c8530fb1903cc4db02258717921a4881";
            let text = format!(
                r#"{{"version":1,"created":0,"share":"","content":true,"files":{{"{name}":{{"size":1,"sha256":"{hash}","modified":0}}}}}}"#
            );
            zip.write_all(text.as_bytes()).unwrap();
            zip.finish().unwrap();
            apply(&file, &share, dir.path(), &Watch::default())
        };
        let error = restore("../out.txt").unwrap_err();
        assert!(error.to_string().contains("not allowed"), "{error}");
        assert!(!dir.path().join("out.txt").exists());
        // Hidden files stay out, and do not stop the rest.
        for hidden in [".DS_Store", ".rdt-state/write.lock"] {
            assert_eq!(restore(hidden).unwrap().left_out.len(), 1, "{hidden}");
        }
        assert!(!share.join(".DS_Store").exists());
    }
}
