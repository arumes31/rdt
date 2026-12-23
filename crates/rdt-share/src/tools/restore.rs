//! `rdt restore`: put the files of a backup back into a share.

use super::backup::{open, verify, FILES};
use super::{display, invalid, named, pump, relative, Watch};
use crate::mutation::{ensure_plain, write_control_with_permissions, ShareLock};
use serde::Serialize;
use std::fs::{self, File};
use std::io::{self, Read};
use std::path::{Path, PathBuf};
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
}

/// What a restore would change. Reads the whole backup, so a damaged one is found before anything is written.
pub fn plan(backup: &Path, share: &Path, watch: &Watch) -> io::Result<Plan> {
    let manifest = verify(backup, watch)?;
    let mut plan = Plan {
        created: manifest.created,
        source: manifest.share.clone(),
        ..Plan::default()
    };
    watch.begin(
        "Comparing with the share",
        manifest.files.values().map(|f| f.size).sum(),
    );
    for (name, stored) in &manifest.files {
        // The names come from a file: they must not lead out of the share.
        if relative(name).as_deref() != Some(name) || name.starts_with('.') {
            return Err(invalid(format!(
                "the backup holds the path '{name}', which is not allowed"
            )));
        }
        let path = share.join(name);
        if share.exists() {
            ensure_plain(share, Path::new(name))?;
        }
        let action = match File::open(&path) {
            Err(error) if matches!(error.kind(), io::ErrorKind::NotFound | io::ErrorKind::NotADirectory) => Action::Add,
            Err(error) => return Err(named(&path, error)),
            Ok(mut file) => {
                let same = file.metadata()?.len() == stored.size
                    && pump(&mut file, &mut io::sink(), watch)?.1 == stored.sha256;
                if same {
                    plan.same += 1;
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
    for top in ["Control", "Scripts"] {
        let mut open = vec![(top.to_string(), share.join(top))];
        while let Some((name, path)) = open.pop() {
            for entry in fs::read_dir(&path).into_iter().flatten().flatten() {
                let name = format!("{name}/{}", entry.file_name().to_string_lossy());
                if name.eq_ignore_ascii_case("Control/Winget") {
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

/// Do it: content first, then everything in `Control` in one step, so that no catalog names content
/// that is not there yet.
pub fn apply(backup: &Path, share: &Path, watch: &Watch) -> io::Result<Plan> {
    fs::create_dir_all(share).map_err(|e| named(share, e))?;
    let _lock = ShareLock::acquire(share)?;
    let plan = plan(backup, share, watch)?;
    let (mut zip, manifest) = open(backup)?;
    let mut control: Vec<(PathBuf, Vec<u8>, Option<fs::Permissions>)> = Vec::new();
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
            control.push((share.join("Control").join(rest), bytes, permissions(stored.mode)));
            continue;
        }
        let folder = target.parent().unwrap_or(share);
        fs::create_dir_all(folder).map_err(|e| named(folder, e))?;
        let mut staged = tempfile::Builder::new().prefix(".rdt-copy-").tempfile_in(folder)?;
        let (_, hash) = pump(&mut entry, staged.as_file_mut(), watch)?;
        if hash != stored.sha256 {
            return Err(io::Error::other(format!(
                "{} changed while it was read",
                display(backup)
            )));
        }
        let _ = staged
            .as_file()
            .set_modified(UNIX_EPOCH + Duration::from_secs(stored.modified));
        // A temporary file is only for its owner. A file of the share is for the PCs.
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = fs::metadata(&target).map_or(stored.mode.unwrap_or(0o644), |m| m.permissions().mode() & 0o777);
            staged.as_file().set_permissions(fs::Permissions::from_mode(mode))?;
        }
        staged.as_file().sync_all()?;
        crate::share::make_writable(&target)?;
        staged.persist(&target).map_err(|e| named(&target, e.error))?;
        crate::progress::checkpoint(&target);
    }
    if !control.is_empty() {
        let writes: Vec<_> = control
            .iter()
            .map(|(path, bytes, mode)| (path.as_path(), Some((bytes.as_slice(), mode.as_ref()))))
            .collect();
        write_control_with_permissions(share, &writes)?;
    }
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
            keep: None,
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

        let planned = plan(&file, &share, &watch).unwrap();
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

        apply(&file, &share, &watch).unwrap();
        assert_eq!(fs::read(share.join("Control/CustomSettings.ini")).unwrap(), before);
        assert!(share.join("Applications/Tool/setup.exe").is_file() && share.join("Control/NEW/TS.xml").is_file());
        assert!(plan(&file, &share, &watch).unwrap().changes.is_empty());

        // Into an empty folder: a new share.
        let fresh = dir.path().join("fresh");
        apply(&file, &fresh, &watch).unwrap();
        assert_eq!(fs::read(fresh.join("Control/CustomSettings.ini")).unwrap(), before);
    }

    #[test]
    fn a_backup_cannot_write_outside_the_share() {
        use std::io::Write;
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("evil.zip");
        let mut zip = zip::ZipWriter::new(File::create(&file).unwrap());
        let options = zip::write::SimpleFileOptions::default();
        zip.start_file("files/../out.txt", options).unwrap();
        zip.write_all(b"x").unwrap();
        zip.start_file(super::super::backup::MANIFEST, options).unwrap();
        let hash = "2d711642b726b04401627ca9fbac32f5c8530fb1903cc4db02258717921a4881";
        let text = format!(
            r#"{{"version":1,"created":0,"share":"","content":true,"files":{{"../out.txt":{{"size":1,"sha256":"{hash}","modified":0}}}}}}"#
        );
        zip.write_all(text.as_bytes()).unwrap();
        zip.finish().unwrap();
        let share = dir.path().join("share");
        let error = apply(&file, &share, &Watch::default()).unwrap_err();
        assert!(error.to_string().contains("not allowed"), "{error}");
        assert!(!dir.path().join("out.txt").exists());
    }
}
