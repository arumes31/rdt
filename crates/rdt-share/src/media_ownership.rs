//! Track the profile-controlled files an export can safely remove later.

use super::{path_key, CopyPlan};
use crate::media_catalog::{is_catalog, legacy_owned_files};
use crate::mutation::{ensure_plain, write_atomic};
use crate::progress;
use crate::share::{make_writable, CONTENT_DIRS};
use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::io;
use std::path::{Path, PathBuf};

const MANIFEST: &str = ".rdt-media-files.json";

// Values use portable separators so the same media can be updated on either OS.
type Files = BTreeMap<String, String>;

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
                    .map(|path| {
                        if path
                            .split('/')
                            .any(|part| part.is_empty() || matches!(part, "." | "..") || part.contains(['\\', ':']))
                            || !managed(deploy, Path::new(&path))
                        {
                            return Err(io::Error::new(
                                io::ErrorKind::InvalidData,
                                format!("invalid media ownership path '{path}' in {}", manifest.display()),
                            ));
                        }
                        Ok(PathBuf::from(path))
                    })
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
                Err(error) if error.kind() == io::ErrorKind::NotFound => {}
                Err(error) => return Err(error),
            }
            previous.insert(path_key(&path), name);
        }
        Ok(Self {
            during_update: previous.clone(),
            current: Files::new(),
            previous,
        })
    }

    pub(super) fn plan_file(&mut self, deploy: &Path, path: &Path, owned_before_copy: bool) {
        if let Some(name) = manifest_name(path).filter(|_| managed(deploy, path)) {
            let key = path_key(path);
            self.current.insert(key.clone(), name.clone());
            if owned_before_copy {
                self.during_update.insert(key, name);
            }
        }
    }

    pub(super) fn mark_pending(&self, media: &Path) -> io::Result<()> {
        save(media, &self.during_update)
    }

    pub(super) fn finish(self, media: &Path, deploy: &Path, plan: &CopyPlan) -> io::Result<()> {
        let mut dirs = BTreeSet::new();
        for (key, target) in self.previous {
            if self.current.contains_key(&key) {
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
                Err(error) if matches!(error.kind(), io::ErrorKind::NotFound | io::ErrorKind::DirectoryNotEmpty) => {}
                Err(error) => return Err(error),
            }
        }
        save(media, &self.current)
    }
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
    CONTENT_DIRS.iter().any(|name| folder.eq_ignore_ascii_case(name))
        || (folder.eq_ignore_ascii_case("Control") && (parts.next().is_some() || is_catalog(&child.to_string_lossy())))
}

fn manifest_name(path: &Path) -> Option<String> {
    let segments = path
        .iter()
        .map(|part| part.to_str().filter(|part| !part.contains(['\\', ':'])))
        .collect::<Option<Vec<_>>>()?;
    Some(segments.join("/"))
}

fn save(media: &Path, files: &Files) -> io::Result<()> {
    let paths: Vec<_> = files.values().collect();
    let bytes = serde_json::to_vec(&paths).map_err(io::Error::other)?;
    write_atomic(&media.join(MANIFEST), &bytes)
}
