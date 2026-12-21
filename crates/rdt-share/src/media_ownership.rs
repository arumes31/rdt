//! Track the profile-controlled files an export can safely remove later.

use super::{path_key, CopyPlan};
use crate::media_catalog::{is_catalog, legacy_owned_files};
use crate::mutation::{ensure_plain, write_atomic};
use crate::progress;
use crate::share::{make_writable, CONTENT_DIRS};
use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::io;
use std::path::Path;

const MANIFEST: &str = ".rdt-media-files.json";
pub(super) const REPLACEMENTS: &str = "replacements.json";

// Folded key -> every exact spelling: on case-sensitive media a case-only rename leaves two files to track.
// Spellings use portable separators so the same media can be updated on either OS.
type Files = BTreeMap<String, BTreeSet<String>>;

fn add(files: &mut Files, path: &Path, name: String) {
    files.entry(path_key(path)).or_default().insert(name);
}

pub(super) struct Ownership {
    previous: Files,
    current: Files,
    during_update: Files,
}

impl Ownership {
    pub(super) fn load(media: &Path, deploy: &Path) -> io::Result<Self> {
        ensure_plain(media, Path::new(MANIFEST))?;
        let manifest = media.join(MANIFEST);
        let paths = match fs::read(&manifest) {
            Ok(bytes) => {
                let paths: Vec<String> = serde_json::from_slice(&bytes).map_err(io::Error::other)?;
                paths
                    .into_iter()
                    .map(|path| validate_name(deploy, &path, &manifest).map(Path::to_path_buf))
                    .collect::<io::Result<Vec<_>>>()?
            }
            Err(error) if error.kind() == io::ErrorKind::NotFound => legacy_owned_files(media, deploy)?,
            Err(error) => return Err(error),
        };
        let mut previous = Files::new();
        for path in paths {
            progress::check()?;
            let Some(name) = manifest_name(&path).filter(|_| managed(deploy, &path)) else {
                continue;
            };
            ensure_plain(media, &path)?;
            match fs::metadata(media.join(&path)) {
                Ok(metadata) if !metadata.is_file() => continue,
                Ok(_) => {}
                // An interrupted folder-to-file swap left the old file's folder a file: the entry is simply gone.
                Err(error) if error.kind() == io::ErrorKind::NotADirectory => continue,
                Err(error) if error.kind() == io::ErrorKind::NotFound => {}
                Err(error) => return Err(error),
            }
            add(&mut previous, &path, name);
        }
        Ok(Self {
            during_update: previous.clone(),
            current: Files::new(),
            previous,
        })
    }

    pub(super) fn plan_file(&mut self, deploy: &Path, path: &Path, owned_before_copy: bool) {
        if let Some(name) = manifest_name(path).filter(|_| managed(deploy, path)) {
            add(&mut self.current, path, name.clone());
            if owned_before_copy {
                add(&mut self.during_update, path, name);
            }
        }
    }

    /// Whether the last completed update published this file, and not only a file whose name differs in case.
    pub(super) fn previously_owned(&self, media: &Path, path: &Path) -> io::Result<bool> {
        let name = manifest_name(path);
        for recorded in self.previous.get(&path_key(path)).into_iter().flatten() {
            if name.as_ref() == Some(recorded) || same_file(&media.join(recorded), &media.join(path))? {
                return Ok(true);
            }
        }
        Ok(false)
    }

    pub(super) fn mark_pending(&self, media: &Path) -> io::Result<()> {
        save(media, &self.during_update)
    }

    pub(super) fn record_replacements<'a>(
        work: &Path,
        deploy: &Path,
        targets: impl Iterator<Item = &'a Path>,
    ) -> io::Result<()> {
        let targets: Vec<_> = targets
            .map(|target| manifest_name(target).filter(|_| managed(deploy, target)))
            .collect();
        let bytes = serde_json::to_vec(&targets).map_err(io::Error::other)?;
        write_atomic(&work.join(REPLACEMENTS), &bytes)
    }

    pub(super) fn recover_pending(media: &Path, deploy: &Path, work: &Path) -> io::Result<()> {
        ensure_plain(work, Path::new(REPLACEMENTS))?;
        let journal = work.join(REPLACEMENTS);
        let bytes = match fs::read(&journal) {
            Ok(bytes) => bytes,
            Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(()),
            Err(error) => return Err(error),
        };
        let targets: Vec<Option<String>> = serde_json::from_slice(&bytes).map_err(io::Error::other)?;
        let mut ownership = Self::load(media, deploy)?;
        for (index, target) in targets.into_iter().enumerate() {
            if let Some(target) = target {
                let path = validate_name(deploy, &target, &journal)?;
                ensure_plain(media, path)?;
                // Every staged file existed before recording its target. Its
                // rename publishes the payload and consumes the staging file.
                if !work.join(index.to_string()).try_exists()? && media.join(path).is_file() {
                    add(&mut ownership.during_update, path, target.clone());
                }
            }
        }
        ownership.mark_pending(media)?;
        // Retire the record before the caller removes any unconsumed staging files.
        fs::remove_file(journal)
    }

    pub(super) fn finish(self, media: &Path, deploy: &Path, plan: &CopyPlan) -> io::Result<()> {
        let mut dirs = BTreeSet::new();
        for (key, target) in self
            .previous
            .into_iter()
            .flat_map(|(key, names)| names.into_iter().map(move |name| (key.clone(), name)))
        {
            // On case-sensitive media a case-only rename leaves the old spelling as a separate file.
            let mut kept = false;
            for current in self.current.get(&key).into_iter().flatten() {
                if *current == target || same_file(&media.join(current), &media.join(&target))? {
                    kept = true;
                    break;
                }
            }
            if kept {
                continue;
            }
            progress::check()?;
            let target = Path::new(&target);
            let path = media.join(target);
            if path.is_file() {
                make_writable(&path)?;
                fs::remove_file(&path)?;
                progress::checkpoint(&path);
            }
            dirs.extend(
                target
                    .ancestors()
                    .skip(1)
                    .take_while(|dir| *dir != deploy)
                    .filter(|dir| !plan.includes(dir, false))
                    .map(Path::to_path_buf),
            );
        }
        // Descendants sort after their parents. Only empty directories can be removed.
        for dir in dirs.into_iter().rev() {
            progress::check()?;
            match fs::remove_dir(media.join(dir)) {
                Ok(()) => {}
                // A folder can be replaced by a published file of the same name.
                Err(error)
                    if matches!(
                        error.kind(),
                        io::ErrorKind::NotFound | io::ErrorKind::DirectoryNotEmpty | io::ErrorKind::NotADirectory
                    ) => {}
                Err(error) => return Err(error),
            }
        }
        save(media, &self.current)
    }
}

fn validate_name<'a>(deploy: &Path, name: &'a str, manifest: &Path) -> io::Result<&'a Path> {
    let path = Path::new(name);
    if name
        .split('/')
        .any(|part| part.is_empty() || matches!(part, "." | "..") || part.contains(['\\', ':']))
        || !managed(deploy, path)
    {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            format!("invalid media ownership path '{name}' in {}", manifest.display()),
        ));
    }
    Ok(path)
}

fn managed(deploy: &Path, path: &Path) -> bool {
    let Ok(relative) = path.strip_prefix(deploy) else {
        return false;
    };
    let mut parts = relative.iter();
    let Some(folder) = parts.next().and_then(|part| part.to_str()) else {
        return false;
    };
    let Some(child) = parts.next() else {
        return false;
    };
    CONTENT_DIRS
        .iter()
        .chain(crate::media::SUPPORT.iter())
        .any(|name| folder.eq_ignore_ascii_case(name))
        || (folder.eq_ignore_ascii_case("Control") && (parts.next().is_some() || is_catalog(&child.to_string_lossy())))
}

/// Path text cannot tell: case-insensitive volumes (FAT on Linux too) map both spellings to one file.
fn same_file(one: &Path, two: &Path) -> io::Result<bool> {
    let identity = |path: &Path| -> io::Result<_> {
        #[cfg(unix)]
        {
            use std::os::unix::fs::MetadataExt;
            let metadata = fs::metadata(path)?;
            Ok((metadata.dev(), metadata.ino()))
        }
        #[cfg(not(unix))]
        {
            // Windows returns the stored spelling of the final path.
            fs::canonicalize(path)
        }
    };
    match (identity(one), identity(two)) {
        (Ok(one), Ok(two)) => Ok(one == two),
        (Err(error), _) | (_, Err(error)) if error.kind() == io::ErrorKind::NotFound => Ok(false),
        (Err(error), _) | (_, Err(error)) => Err(error),
    }
}

fn manifest_name(path: &Path) -> Option<String> {
    let segments = path
        .iter()
        .map(|part| part.to_str().filter(|part| !part.contains(['\\', ':'])))
        .collect::<Option<Vec<_>>>()?;
    Some(segments.join("/"))
}

fn save(media: &Path, files: &Files) -> io::Result<()> {
    let paths: Vec<_> = files.values().flatten().collect();
    let bytes = serde_json::to_vec(&paths).map_err(io::Error::other)?;
    write_atomic(&media.join(MANIFEST), &bytes)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn case_only_rename_removes_the_old_spelling_only_when_it_is_a_separate_file() {
        let media = tempfile::tempdir().unwrap();
        let deploy = Path::new("Content").join("Deploy");
        let folder = media.path().join("Content/Deploy/Applications/App");
        fs::create_dir_all(&folder).unwrap();
        fs::write(folder.join("setup.exe"), "old").unwrap();
        fs::write(folder.join("SETUP.exe"), "new").unwrap();
        let file = |name: &str| format!("Content/Deploy/Applications/App/{name}");
        let key = path_key(Path::new(&file("setup.exe")));
        let ownership = Ownership {
            previous: Files::from([(key.clone(), BTreeSet::from([file("setup.exe")]))]),
            current: Files::from([(key, BTreeSet::from([file("SETUP.exe")]))]),
            during_update: Files::new(),
        };
        ownership.finish(media.path(), &deploy, &CopyPlan::default()).unwrap();
        let names: Vec<_> = fs::read_dir(&folder)
            .unwrap()
            .map(|entry| entry.unwrap().file_name())
            .collect();
        assert_eq!(names.len(), 1, "{names:?}");
        assert_eq!(fs::read_to_string(folder.join("SETUP.exe")).unwrap(), "new");
    }

    #[test]
    fn both_spellings_of_a_case_only_rename_stay_tracked_while_it_is_pending() {
        let media = tempfile::tempdir().unwrap();
        let deploy = Path::new("Content").join("Deploy");
        let folder = media.path().join("Content/Deploy/Applications/App");
        fs::create_dir_all(&folder).unwrap();
        fs::write(folder.join("setup.exe"), "old").unwrap();
        let file = |name: &str| format!("Content/Deploy/Applications/App/{name}");
        fs::write(media.path().join(MANIFEST), format!(r#"["{}"]"#, file("setup.exe"))).unwrap();
        let mut ownership = Ownership::load(media.path(), &deploy).unwrap();
        // The new spelling is recorded as owned before its copy, as an interrupted update would leave it.
        ownership.plan_file(&deploy, Path::new(&file("SETUP.exe")), true);
        ownership.mark_pending(media.path()).unwrap();

        let saved: BTreeSet<String> = serde_json::from_slice(&fs::read(media.path().join(MANIFEST)).unwrap()).unwrap();

        assert!(saved.contains(&file("setup.exe")), "{saved:?}");
        assert!(saved.contains(&file("SETUP.exe")), "{saved:?}");
    }
}
