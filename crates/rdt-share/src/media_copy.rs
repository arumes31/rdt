//! Plan, reserve space for, and publish the files of an offline media update.

use crate::mutation::{ensure_plain, is_link, reserve, write_atomic};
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

enum Source {
    File(PathBuf),
    Generated(Vec<u8>),
}

#[derive(Default)]
pub(crate) struct CopyPlan {
    files: BTreeMap<String, (PathBuf, Source)>,
    dirs: BTreeMap<String, PathBuf>,
}

impl CopyPlan {
    pub(crate) fn file(&mut self, src: PathBuf, dst: PathBuf) {
        self.files.insert(path_key(&dst), (dst, Source::File(src)));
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
            } else if selected && metadata.is_file() && file_selected(&path) {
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
        let work = media.join(WORK);
        ensure_plain(media, Path::new(WORK))?;
        ensure_plain(media, Path::new(PENDING))?;
        if work.try_exists()? {
            Ownership::recover_pending(media, deploy, &work)?;
            fs::remove_dir_all(&work)?;
        }
        fs::create_dir(&work)?;
        let reused = self.publish_into(media, deploy, &work).inspect_err(|_| {
            if matches!(work.join(REPLACEMENTS).try_exists(), Ok(false)) {
                let _ = fs::remove_dir_all(&work);
            }
        })?;
        fs::remove_dir_all(&work)?;
        fs::remove_file(media.join(PENDING))?;
        progress::checkpoint(&media.join("Content"));
        Ok(reused)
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
            ownership.plan_file(deploy, target, matches || !dest.try_exists()?);
            if matches {
                reused += 1;
                progress::checkpoint(&dest);
            } else {
                let staged = work.join(pending.len().to_string());
                let file = File::options().write(true).create_new(true).open(&staged)?;
                reserve(&file, bytes, &dest)?;
                pending.push((target, source, staged, bytes));
            }
        }
        for dir in self.dirs.values() {
            ensure_plain(media, dir)?;
        }
        progress::check()?;
        write_atomic(
            &media.join(PENDING),
            b"Run rdt media update again to complete this media.\n",
        )?;
        ownership.mark_pending(media)?;
        Ownership::record_replacements(work, deploy, pending.iter().map(|(target, _, _, _)| target.as_path()))?;
        for dir in self.dirs.values() {
            fs::create_dir_all(media.join(dir))?;
        }

        for (target, source, staged, bytes) in pending {
            progress::check()?;
            let dest = media.join(target);
            fs::create_dir_all(dest.parent().expect("planned media file has parent"))?;
            let mut out = File::options().write(true).open(&staged)?;
            source.copy(&mut out, bytes)?;
            drop(out);
            make_writable(&dest)?;
            fs::rename(&staged, &dest)?;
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

pub(crate) fn path_key(path: &Path) -> String {
    path.to_string_lossy()
        .replace('\\', "/")
        .trim_end_matches('/')
        .to_lowercase()
}
