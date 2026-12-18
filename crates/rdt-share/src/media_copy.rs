//! Plan, reserve space for, and publish the files of an offline media update.

use crate::mutation::{ensure_plain, is_link, reserve, write_atomic, ATOMIC_PREFIX};
use crate::progress;
use crate::share::{copy_into, make_writable, CopyStats};
use std::collections::BTreeMap;
use std::fs::{self, File};
use std::io::{self, BufRead, BufReader, Write};
use std::path::{Path, PathBuf};

#[path = "media_ownership.rs"]
mod ownership;

use ownership::{Ownership, REPLACEMENTS};

pub(crate) const PENDING: &str = ".rdt-media-incomplete";
const WORK: &str = ".rdt-media-work";
const STAGES: &str = "stages.json";
const STAGE_PREFIX: &str = ".rdt-media-stage-";
const PENDING_TEXT: &[u8] = b"Run rdt media update again to complete this media.\n";

enum Source {
    File(PathBuf),
    Generated(Vec<u8>),
}

#[derive(Default)]
pub(crate) struct CopyPlan {
    files: BTreeMap<String, (PathBuf, Source)>,
    dirs: BTreeMap<String, PathBuf>,
    collisions: Vec<String>,
}

impl CopyPlan {
    pub(crate) fn file(&mut self, src: PathBuf, dst: PathBuf) {
        if unpublished_control(&src) {
            return;
        }
        let key = path_key(&dst);
        if let Some((_, Source::File(other))) = self.files.get(&key) {
            if *other != src {
                self.collisions.push(format!(
                    "{} and {} both map to {}",
                    other.display(),
                    src.display(),
                    dst.display()
                ));
            }
        }
        self.files.insert(key, (dst, Source::File(src)));
    }

    pub(crate) fn bytes(&mut self, dst: PathBuf, data: impl Into<Vec<u8>>) {
        self.files.insert(path_key(&dst), (dst, Source::Generated(data.into())));
    }

    pub(crate) fn dir(&mut self, path: PathBuf) {
        self.dirs.extend(
            path.ancestors()
                .filter(|p| !p.as_os_str().is_empty())
                .map(|path| (path_key(path), path.to_path_buf())),
        );
    }

    pub(crate) fn tree(
        &mut self,
        src: &Path,
        dst: &Path,
        dir_selected: impl Fn(&Path) -> bool,
        file_selected: impl Fn(&Path) -> bool,
    ) -> io::Result<CopyStats> {
        self.visit(src, dst, Path::new(""), &dir_selected, &file_selected)
    }

    fn visit(
        &mut self,
        src: &Path,
        dst: &Path,
        relative: &Path,
        dir_selected: &impl Fn(&Path) -> bool,
        file_selected: &impl Fn(&Path) -> bool,
    ) -> io::Result<CopyStats> {
        progress::check()?;
        let mut stats = CopyStats::default();
        let selected = dir_selected(relative);
        if selected {
            self.dir(dst.join(relative));
            stats.dirs = 1;
        }
        for entry in fs::read_dir(src.join(relative))? {
            let entry = entry?;
            let path = relative.join(entry.file_name());
            let metadata = fs::symlink_metadata(entry.path())?;
            if is_link(&metadata) {
                continue;
            }
            if metadata.is_dir() {
                stats.merge(self.visit(src, dst, &path, dir_selected, file_selected)?);
            } else if selected && metadata.is_file() && file_selected(&path) && !unpublished_control(&path) {
                self.file(entry.path(), dst.join(path));
                stats.files += 1;
                stats.bytes += metadata.len();
            }
        }
        Ok(stats)
    }

    /// Path membership uses Windows-style case insensitivity even when media
    /// is assembled on a case-sensitive host.
    pub(crate) fn includes(&self, relative: &Path, file: bool) -> bool {
        let key = path_key(relative);
        if file {
            self.files.contains_key(&key)
        } else {
            self.dirs.contains_key(&key)
        }
    }

    pub(crate) fn publish(self, media: &Path, deploy: &Path) -> io::Result<u64> {
        if !self.collisions.is_empty() {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                format!(
                    "source files differ only in letter case; rename one of each: {}",
                    self.collisions.join("; ")
                ),
            ));
        }
        let work = media.join(WORK);
        ensure_plain(media, Path::new(WORK))?;
        ensure_plain(media, Path::new(PENDING))?;
        if work.try_exists()? {
            let stages = journaled_stages(media, &work)?;
            // Ownership recovery reads a missing work/<index> as published; a rename consumes its stage.
            for (index, stage) in stages.iter().enumerate() {
                if stage.try_exists()? && !work.join(index.to_string()).try_exists()? {
                    private_file(&work.join(index.to_string()))?;
                }
            }
            Ownership::recover_pending(media, deploy, &work)?;
            remove_stages(&stages)?;
            fs::remove_dir_all(&work)?;
        }
        let was_pending = media.join(PENDING).try_exists()?;
        let was_pending = self.clear_stale_layout(media, deploy)? || was_pending;
        #[cfg_attr(not(unix), allow(unused_mut))]
        let mut builder = fs::DirBuilder::new();
        #[cfg(unix)]
        std::os::unix::fs::DirBuilderExt::mode(&mut builder, 0o700);
        builder.create(&work)?;
        let reused = self.publish_into(media, deploy, &work).inspect_err(|_| {
            // Nothing was published yet: leave the media as complete as it was.
            if matches!(work.join(REPLACEMENTS).try_exists(), Ok(false))
                && journaled_stages(media, &work)
                    .and_then(|stages| remove_stages(&stages))
                    .is_ok()
                && fs::remove_dir_all(&work).is_ok()
                && !was_pending
            {
                let _ = fs::remove_file(media.join(PENDING));
            }
        })?;
        fs::remove_dir_all(&work)?;
        fs::remove_file(media.join(PENDING))?;
        progress::checkpoint(&media.join("Content"));
        Ok(reused)
    }

    /// Remove stale published entries where the new layout swaps a file and a folder.
    /// Fails without removing anything when an entry the media did not publish is in the way.
    /// Returns whether it removed anything.
    fn clear_stale_layout(&self, media: &Path, deploy: &Path) -> io::Result<bool> {
        let ownership = Ownership::load(media, deploy)?;
        let stale = |path: &Path| ownership.previously_owned(path) && !self.files.contains_key(&path_key(path));
        let mut folders = self.dirs.clone();
        for (target, _) in self.files.values() {
            folders.extend(
                target
                    .ancestors()
                    .skip(1)
                    .filter(|path| !path.as_os_str().is_empty())
                    .map(|path| (path_key(path), path.to_path_buf())),
            );
        }
        // Parents sort before their descendants, so nothing below a stale file is visited.
        let mut files: Vec<PathBuf> = Vec::new();
        let below_file = |files: &[PathBuf], path: &Path| files.iter().any(|file| path.starts_with(file));
        for folder in folders.values() {
            progress::check()?;
            if below_file(&files, folder) {
                continue;
            }
            ensure_plain(media, folder)?;
            if fs::symlink_metadata(media.join(folder)).is_ok_and(|metadata| metadata.is_file()) {
                if !stale(folder) {
                    return Err(io::Error::other(format!(
                        "{} is a file this media update did not publish, but the new layout needs a folder there",
                        media.join(folder).display()
                    )));
                }
                files.push(folder.clone());
            }
        }
        let mut dirs = Vec::new();
        for (target, _) in self.files.values() {
            if below_file(&files, target) {
                continue;
            }
            ensure_plain(media, target)?;
            if fs::symlink_metadata(media.join(target)).is_ok_and(|metadata| metadata.is_dir()) {
                stale_tree(media, target, target, &stale, &mut files, &mut dirs)?;
            }
        }
        if files.is_empty() && dirs.is_empty() {
            return Ok(false);
        }
        write_atomic(&media.join(PENDING), PENDING_TEXT)?;
        for file in files {
            let path = media.join(file);
            make_writable(&path)?;
            fs::remove_file(&path)?;
            progress::checkpoint(&path);
        }
        // Children were collected before their parents.
        for dir in dirs {
            fs::remove_dir(media.join(dir))?;
        }
        Ok(true)
    }

    fn publish_into(&self, media: &Path, deploy: &Path, work: &Path) -> io::Result<u64> {
        let mut ownership = Ownership::load(media, deploy)?;
        let mut pending = Vec::new();
        let mut reused = 0;
        for (target, source) in self.files.values() {
            progress::check()?;
            ensure_plain(media, target)?;
            let dest = media.join(target);
            let bytes = source.len()?;
            let matches = source.matches(&dest, bytes)?;
            // A new file is claimed through the replacement journal once its rename publishes it.
            ownership.plan_file(deploy, target, matches);
            if matches {
                reused += 1;
                progress::checkpoint(&dest);
            } else {
                pending.push((target, source, stage_path(media, target, pending.len()), bytes));
            }
        }
        for dir in self.dirs.values() {
            ensure_plain(media, dir)?;
        }
        progress::check()?;
        // Stages live in the content tree, so the media is incomplete from their creation.
        write_atomic(&media.join(PENDING), PENDING_TEXT)?;
        // Recovery deletes journaled stages, so a name an operator file already uses must never be journaled.
        if let Some((_, _, stage, _)) = pending
            .iter()
            .find(|(_, _, stage, _)| fs::symlink_metadata(media.join(stage)).is_ok())
        {
            return Err(io::Error::new(
                io::ErrorKind::AlreadyExists,
                format!(
                    "{} exists; remove it before updating the media",
                    media.join(stage).display()
                ),
            ));
        }
        // Journal every stage before creating it so recovery can find the unpublished ones.
        let stages: Vec<_> = pending
            .iter()
            .map(|(_, _, stage, _)| portable(stage).expect("stages use portable folders"))
            .collect();
        write_atomic(
            &work.join(STAGES),
            &serde_json::to_vec(&stages).map_err(io::Error::other)?,
        )?;
        for (target, _, stage, bytes) in &pending {
            progress::check()?;
            reserve(&private_file(&media.join(stage))?, *bytes, &media.join(target))?;
        }
        ownership.mark_pending(media)?;
        Ownership::record_replacements(work, deploy, pending.iter().map(|(target, _, _, _)| target.as_path()))?;
        for dir in self.dirs.values() {
            fs::create_dir_all(media.join(dir))?;
        }

        for (target, source, stage, bytes) in pending {
            progress::check()?;
            let dest = media.join(target);
            let stage = media.join(stage);
            fs::create_dir_all(dest.parent().expect("planned media file has parent"))?;
            let mut out = File::options().write(true).open(&stage)?;
            source.copy(&mut out, bytes)?;
            drop(out);
            make_writable(&dest)?;
            fs::rename(&stage, &dest)?;
            progress::checkpoint(&dest);
        }
        ownership.finish(media, deploy, self)?;
        Ok(reused)
    }
}

impl Source {
    fn len(&self) -> io::Result<u64> {
        match self {
            Self::File(path) => Ok(fs::metadata(path)?.len()),
            Self::Generated(bytes) => Ok(bytes.len() as u64),
        }
    }

    fn matches(&self, dest: &Path, bytes: u64) -> io::Result<bool> {
        let existing = match File::open(dest) {
            Ok(file) => file,
            Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(false),
            Err(error) => return Err(error),
        };
        let meta = existing.metadata()?;
        if !meta.is_file() {
            return Err(io::Error::other(format!(
                "media destination {} is not a file",
                dest.display()
            )));
        }
        if meta.len() != bytes {
            return Ok(false);
        }
        let existing = BufReader::with_capacity(256 * 1024, existing);
        match self {
            Self::File(path) => same_bytes(BufReader::with_capacity(256 * 1024, File::open(path)?), existing),
            Self::Generated(bytes) => same_bytes(bytes.as_slice(), existing),
        }
    }

    fn copy(&self, out: &mut File, reserved: u64) -> io::Result<()> {
        match self {
            Self::File(path) => copy_into(path, out, Some(reserved)).map(|_| ()),
            Self::Generated(bytes) => {
                out.write_all(bytes)?;
                // shortcut: fixed 0644 instead of the umask default, apply the umask if media must be stricter.
                #[cfg(unix)]
                out.set_permissions(std::os::unix::fs::PermissionsExt::from_mode(0o644))?;
                out.sync_all()
            }
        }
    }
}

fn same_bytes(mut one: impl BufRead, mut two: impl BufRead) -> io::Result<bool> {
    loop {
        progress::check()?;
        let a = one.fill_buf()?;
        let b = two.fill_buf()?;
        let count = a.len().min(b.len());
        if count == 0 {
            return Ok(a.len() == b.len());
        }
        if a[..count] != b[..count] {
            return Ok(false);
        }
        one.consume(count);
        two.consume(count);
    }
}

/// Collect a folder for removal only if every file below it is stale.
fn stale_tree(
    media: &Path,
    top: &Path,
    folder: &Path,
    stale: &dyn Fn(&Path) -> bool,
    files: &mut Vec<PathBuf>,
    dirs: &mut Vec<PathBuf>,
) -> io::Result<()> {
    for entry in fs::read_dir(media.join(folder))? {
        progress::check()?;
        let entry = entry?;
        let path = folder.join(entry.file_name());
        let metadata = fs::symlink_metadata(entry.path())?;
        if metadata.is_dir() && !is_link(&metadata) {
            stale_tree(media, top, &path, stale, files, dirs)?;
        } else if metadata.is_file() && !is_link(&metadata) && stale(&path) {
            files.push(path);
        } else {
            return Err(io::Error::other(format!(
                "{} holds {} that this media update did not publish, but the new layout needs a file there",
                media.join(top).display(),
                media.join(path).display()
            )));
        }
    }
    dirs.push(folder.to_path_buf());
    Ok(())
}

/// Control replacements staged by an unfinished share transaction are not content.
fn unpublished_control(path: &Path) -> bool {
    path.file_name()
        .is_some_and(|name| name.to_string_lossy().starts_with(ATOMIC_PREFIX))
}

/// Stage in the destination's nearest existing folder, so the publishing rename
/// stays on its volume without creating folders before the media is marked incomplete.
fn stage_path(media: &Path, target: &Path, index: usize) -> PathBuf {
    let mut dir = target.parent().unwrap_or(Path::new(""));
    while !dir.as_os_str().is_empty() && !(portable(dir).is_some() && media.join(dir).is_dir()) {
        dir = dir.parent().unwrap_or(Path::new(""));
    }
    dir.join(format!("{STAGE_PREFIX}{index}"))
}

/// The same media can be updated from either OS.
fn portable(path: &Path) -> Option<String> {
    let parts = path
        .iter()
        .map(|part| part.to_str().filter(|part| !part.contains(['\\', ':'])))
        .collect::<Option<Vec<_>>>()?;
    Some(parts.join("/"))
}

fn private_file(path: &Path) -> io::Result<File> {
    let mut options = File::options();
    options.write(true).create_new(true);
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::mode(&mut options, 0o600);
    options.open(path)
}

/// The stages an unfinished update recorded, in planning order.
fn journaled_stages(media: &Path, work: &Path) -> io::Result<Vec<PathBuf>> {
    ensure_plain(work, Path::new(STAGES))?;
    let journal = work.join(STAGES);
    let bytes = match fs::read(&journal) {
        Ok(bytes) => bytes,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(error) => return Err(error),
    };
    let stages: Vec<String> = serde_json::from_slice(&bytes).map_err(io::Error::other)?;
    let mut paths = Vec::new();
    for stage in stages {
        let parts: Vec<_> = stage.split('/').collect();
        if parts
            .iter()
            .any(|part| part.is_empty() || matches!(*part, "." | "..") || part.contains(['\\', ':']))
            || !parts.last().is_some_and(|name| name.starts_with(STAGE_PREFIX))
        {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                format!("invalid media stage '{stage}' in {}", journal.display()),
            ));
        }
        let relative: PathBuf = parts.iter().collect();
        ensure_plain(media, &relative)?;
        paths.push(media.join(relative));
    }
    Ok(paths)
}

/// A stage that still exists was never published.
fn remove_stages(stages: &[PathBuf]) -> io::Result<()> {
    for stage in stages {
        match fs::remove_file(stage) {
            Ok(()) => {}
            Err(error) if error.kind() == io::ErrorKind::NotFound => {}
            Err(error) => return Err(error),
        }
    }
    Ok(())
}

pub(crate) fn path_key(path: &Path) -> String {
    path.to_string_lossy()
        .replace('\\', "/")
        .trim_end_matches('/')
        .to_lowercase()
}

#[cfg(test)]
mod tests {
    use super::*;

    const DEPLOY: &str = "Content/Deploy";
    const TARGET: &str = "Content/Deploy/Applications/App/setup.exe";

    /// Publish a new file whose rename fails after the media was marked incomplete.
    fn fail_publication(root: &Path) -> PathBuf {
        let media = root.join("media");
        fs::create_dir_all(media.join(DEPLOY).join("Applications")).unwrap();
        fs::write(root.join("setup.exe"), b"app").unwrap();
        let mut plan = CopyPlan::default();
        plan.file(root.join("setup.exe"), PathBuf::from(TARGET));
        // Sorts after TARGET, so its stage is reserved but never written.
        plan.file(
            root.join("setup.exe"),
            PathBuf::from("Content/Deploy/Applications/Zed.exe"),
        );
        // A planned folder at the file's own path blocks the publishing rename.
        plan.dir(PathBuf::from(TARGET));
        assert!(plan.publish(&media, Path::new(DEPLOY)).is_err());
        media
    }

    #[test]
    fn distinct_sources_for_one_media_path_are_rejected_before_publishing() {
        let dir = tempfile::tempdir().unwrap();
        let media = dir.path().join("media");
        fs::create_dir_all(&media).unwrap();
        let (one, two) = (dir.path().join("one/setup.exe"), dir.path().join("two/Setup.exe"));
        let mut plan = CopyPlan::default();
        plan.file(one.clone(), PathBuf::from(TARGET));
        plan.file(two.clone(), PathBuf::from(TARGET.replace("setup", "Setup")));

        let error = plan.publish(&media, Path::new(DEPLOY)).unwrap_err().to_string();

        assert!(error.contains(&one.display().to_string()), "{error}");
        assert!(error.contains(&two.display().to_string()), "{error}");
        assert!(fs::read_dir(&media).unwrap().next().is_none());
    }

    #[test]
    fn an_operator_file_with_a_stage_name_is_never_journaled_or_deleted() {
        let dir = tempfile::tempdir().unwrap();
        let media = dir.path().join("media");
        let apps = media.join(DEPLOY).join("Applications");
        fs::create_dir_all(&apps).unwrap();
        let operator = apps.join(format!("{STAGE_PREFIX}0"));
        fs::write(&operator, b"operator file").unwrap();
        fs::write(dir.path().join("setup.exe"), b"app").unwrap();
        let mut plan = CopyPlan::default();
        plan.file(dir.path().join("setup.exe"), PathBuf::from(TARGET));

        let error = plan.publish(&media, Path::new(DEPLOY)).unwrap_err();
        CopyPlan::default().publish(&media, Path::new(DEPLOY)).unwrap();

        assert_eq!(error.kind(), io::ErrorKind::AlreadyExists);
        assert_eq!(fs::read(&operator).unwrap(), b"operator file");
    }

    #[test]
    fn an_interrupted_update_never_claims_a_file_it_did_not_publish() {
        let dir = tempfile::tempdir().unwrap();
        let media = fail_publication(dir.path());
        fs::remove_dir(media.join(TARGET)).unwrap();
        fs::write(media.join(TARGET), b"operator file").unwrap();

        CopyPlan::default().publish(&media, Path::new(DEPLOY)).unwrap();

        assert_eq!(fs::read(media.join(TARGET)).unwrap(), b"operator file");
    }

    #[test]
    fn payloads_are_staged_beside_their_destination_and_discarded_on_retry() {
        let dir = tempfile::tempdir().unwrap();
        let media = fail_publication(dir.path());
        let stage = media.join(DEPLOY).join("Applications").join(format!("{STAGE_PREFIX}0"));
        assert!(stage.is_file());

        CopyPlan::default().publish(&media, Path::new(DEPLOY)).unwrap();

        assert!(!stage.exists());
        assert!(!media.join(WORK).exists());
    }

    #[test]
    fn stale_published_entries_give_way_to_a_file_folder_swap_but_operator_files_do_not() {
        let dir = tempfile::tempdir().unwrap();
        let media = dir.path().join("media");
        let app = "Content/Deploy/Applications/App";
        let setup = format!("{app}/setup.exe");
        fs::write(dir.path().join("payload"), b"new").unwrap();
        let publish = |target: &str| {
            let mut plan = CopyPlan::default();
            plan.file(dir.path().join("payload"), PathBuf::from(target));
            plan.publish(&media, Path::new(DEPLOY))
        };
        fs::create_dir_all(media.join(DEPLOY).join("Applications")).unwrap();
        fs::write(media.join(app), b"published file").unwrap();
        fs::write(media.join(".rdt-media-files.json"), format!(r#"["{app}"]"#)).unwrap();

        publish(&setup).unwrap();
        assert_eq!(fs::read(media.join(&setup)).unwrap(), b"new");
        publish(app).unwrap();
        assert_eq!(fs::read(media.join(app)).unwrap(), b"new");

        fs::remove_file(media.join(app)).unwrap();
        fs::create_dir_all(media.join(app)).unwrap();
        fs::write(media.join(&setup), b"published").unwrap();
        fs::write(media.join(app).join("notes.txt"), b"operator notes").unwrap();
        fs::write(media.join(".rdt-media-files.json"), format!(r#"["{setup}"]"#)).unwrap();
        let error = publish(app).unwrap_err().to_string();
        assert!(error.contains("notes.txt"), "{error}");
        assert_eq!(fs::read(media.join(&setup)).unwrap(), b"published");
        assert!(crate::media::require_complete(&media).is_ok());
    }

    #[cfg(unix)]
    #[test]
    fn staged_payloads_stay_private_until_published() {
        use std::os::unix::fs::PermissionsExt;
        let mode = |path: &Path| fs::metadata(path).unwrap().permissions().mode() & 0o777;
        let dir = tempfile::tempdir().unwrap();
        let media = fail_publication(dir.path());
        assert_eq!(mode(&media.join(WORK)), 0o700);
        assert_eq!(
            mode(&media.join(DEPLOY).join("Applications").join(format!("{STAGE_PREFIX}1"))),
            0o600
        );

        let mut plan = CopyPlan::default();
        plan.bytes(PathBuf::from("Content/Deploy/Scripts/Media.tag"), b"".as_slice());
        plan.publish(&media, Path::new(DEPLOY)).unwrap();
        assert_eq!(mode(&media.join("Content/Deploy/Scripts/Media.tag")), 0o644);
    }
}
