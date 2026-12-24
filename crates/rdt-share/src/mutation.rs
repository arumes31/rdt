//! Share-wide file locking and recoverable publication of control files.

use serde::{Deserialize, Serialize};
use std::collections::BTreeSet;
use std::fs::{self, File, Metadata};
use std::io::{self, Write};
use std::path::{Component, Path, PathBuf};
use std::time::{Duration, Instant};

const STATE: &str = ".rdt-state";
/// Name prefix of control replacements staged beside their destination.
pub(crate) const ATOMIC_PREFIX: &str = ".rdt-atomic-";

/// How long a control write waits for somebody who reads the file.
const PATIENCE: Duration = Duration::from_secs(2);

/// Names that RDT gives to what is not finished or its own: staged copies, imports, driver packs, state.
pub(crate) fn is_own(name: &str) -> bool {
    name.get(..5).is_some_and(|start| start.eq_ignore_ascii_case(".rdt-"))
}

/// Windows neither replaces nor deletes a file that somebody has open, such as a PC that reads its rules.
fn patiently(mut change: impl FnMut() -> io::Result<()>) -> io::Result<()> {
    let until = Instant::now() + PATIENCE;
    loop {
        match change() {
            // ERROR_ACCESS_DENIED, ERROR_SHARING_VIOLATION
            Err(error) if cfg!(windows) && matches!(error.raw_os_error(), Some(5 | 32)) && Instant::now() < until => {
                std::thread::sleep(Duration::from_millis(50));
            }
            done => return done,
        }
    }
}

/// Keep the same lock file across runs and leave its lifetime to the OS.
/// A process exit releases the lock, including on an SMB file server.
pub struct ShareLock {
    _file: File,
}

/// How long the web UI and `rdt ui` startup wait before they report the share busy.
pub const BUSY_TIMEOUT: Duration = Duration::from_secs(10);

impl ShareLock {
    /// Wait as long as another rdt command holds the lock, saying so once on stderr.
    pub fn acquire(root: &Path) -> io::Result<Self> {
        Self::acquire_until(root, None)
    }

    /// Give up after `timeout` with `ErrorKind::TimedOut` ("share busy: ...").
    pub fn acquire_within(root: &Path, timeout: Duration) -> io::Result<Self> {
        Self::acquire_until(root, Some(Instant::now() + timeout))
    }

    fn acquire_until(root: &Path, deadline: Option<Instant>) -> io::Result<Self> {
        fs::create_dir_all(root)?;
        let state = root.join(STATE);
        ensure_plain(root, Path::new(STATE))?;
        fs::create_dir_all(&state)?;
        ensure_plain(root, &Path::new(STATE).join("write.lock"))?;
        let file = File::options()
            .read(true)
            .write(true)
            .create(true)
            .truncate(false)
            .open(state.join("write.lock"))?;
        Self::wait(&file, false, deadline)?;
        recover_control(root)?;
        Ok(Self { _file: file })
    }

    /// Share a read lock on an initialized source. A prepared journal needs
    /// exclusive access for recovery before the source can be read.
    pub fn acquire_source(root: &Path) -> io::Result<Self> {
        Self::acquire_source_with_recovery(root, true)
    }

    /// Preview only under an existing shared lock; never initialize or recover.
    pub(crate) fn acquire_source_for_preview(root: &Path) -> io::Result<Self> {
        Self::acquire_source_with_recovery(root, false)
    }

    fn acquire_source_with_recovery(root: &Path, allow_recovery: bool) -> io::Result<Self> {
        let relative = Path::new(STATE).join("write.lock");
        let journal = Path::new(STATE).join("control").join("ready.json");
        ensure_plain(root, &relative)?;
        let path = root.join(&relative);
        let mut recovered = false;
        loop {
            let file = match File::open(&path) {
                Ok(file) => file,
                Err(error) if error.kind() == io::ErrorKind::NotFound => {
                    if !allow_recovery {
                        return Err(io::Error::new(
                            io::ErrorKind::NotFound,
                            format!(
                                "cannot preview: source lock is missing at {}; initialize the source separately",
                                path.display()
                            ),
                        ));
                    }
                    if recovered {
                        return Err(io::Error::new(
                            io::ErrorKind::NotFound,
                            format!("source lock disappeared at {}", path.display()),
                        ));
                    }
                    // Initialize under an exclusive lock, then drop it and re-acquire shared.
                    drop(Self::acquire(root).map_err(|error| {
                        io::Error::new(
                            error.kind(),
                            format!("cannot initialize source lock at {}: {error}", path.display()),
                        )
                    })?);
                    recovered = true;
                    continue;
                }
                Err(error) => return Err(error),
            };
            Self::wait(&file, true, None)?;
            ensure_plain(root, &journal)?;
            let ready = root.join(&journal).try_exists()?;
            if !allow_recovery {
                let preparing = Path::new(STATE).join("control").join("preparing.json");
                ensure_plain(root, &preparing)?;
                if ready || root.join(&preparing).try_exists()? {
                    return Err(io::Error::other(format!(
                        "cannot preview: source control transaction requires recovery at {}; complete recovery separately",
                        root.display()
                    )));
                }
            }
            if !ready {
                return Ok(Self { _file: file });
            }
            drop(file);
            if recovered {
                return Err(io::Error::other(format!(
                    "control journal at {} still present after recovery",
                    root.join(&journal).display()
                )));
            }
            drop(Self::acquire(root).map_err(|error| {
                io::Error::new(
                    error.kind(),
                    format!("cannot recover the control transaction at {}: {error}", root.display()),
                )
            })?);
            recovered = true;
        }
    }

    fn wait(file: &File, shared: bool, deadline: Option<Instant>) -> io::Result<()> {
        let mut told = false;
        loop {
            crate::progress::check()?;
            let result = if shared {
                file.try_lock_shared()
            } else {
                file.try_lock()
            };
            match result {
                Ok(()) => return Ok(()),
                Err(std::fs::TryLockError::WouldBlock) => {
                    match deadline {
                        Some(deadline) if Instant::now() >= deadline => {
                            return Err(io::Error::new(
                                io::ErrorKind::TimedOut,
                                "share busy: another rdt command holds the share lock",
                            ));
                        }
                        Some(_) => {}
                        None if !told => {
                            eprintln!("rdt: waiting for another rdt command to release the share lock");
                            told = true;
                        }
                        None => {}
                    }
                    std::thread::sleep(Duration::from_millis(25));
                }
                Err(std::fs::TryLockError::Error(error)) => return Err(error),
            }
        }
    }
}

/// The share lock and the control journal as they are right now.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct LockState {
    pub held: bool,
    /// A cut-off transaction that the next write completes first.
    pub journal_pending: bool,
}

/// Look without waiting for the lock and without creating anything.
pub fn lock_state(root: &Path) -> io::Result<LockState> {
    let state = root.join(STATE);
    let held = match File::open(state.join("write.lock")) {
        // Taken for an instant; whoever waits for it retries every 25 ms. A shared try would not see a
        // media update or share sync, which hold it shared; NFS allows only that on a read-only handle.
        Ok(file) => match file.try_lock().or_else(|error| match error {
            std::fs::TryLockError::Error(_) => file.try_lock_shared(),
            busy => Err(busy),
        }) {
            Ok(()) => false,
            Err(std::fs::TryLockError::WouldBlock) => true,
            Err(std::fs::TryLockError::Error(error)) => return Err(error),
        },
        Err(error) if error.kind() == io::ErrorKind::NotFound => false,
        Err(error) => return Err(error),
    };
    Ok(LockState {
        held,
        journal_pending: state.join("control").join("ready.json").try_exists()?,
    })
}

/// Check every component below the trusted root before writing.
pub fn ensure_plain(root: &Path, relative: &Path) -> io::Result<()> {
    let mut path = root.to_path_buf();
    let mut missing = false;
    for component in relative.components() {
        let Component::Normal(name) = component else {
            return Err(io::Error::other(format!("unsafe destination {}", relative.display())));
        };
        if missing {
            continue;
        }
        path.push(name);
        match fs::symlink_metadata(&path) {
            Ok(metadata) if is_link(&metadata) => {
                return Err(io::Error::other(format!("linked destination {}", path.display())));
            }
            Ok(_) => {}
            // Keep checking remaining components for `..`, but skip stat below a missing entry or file.
            Err(error) if matches!(error.kind(), io::ErrorKind::NotFound | io::ErrorKind::NotADirectory) => {
                missing = true;
            }
            Err(error) => return Err(error),
        }
    }
    Ok(())
}

/// A symbolic link or junction: it can lead anywhere. A file that Windows Data Deduplication took over
/// is a reparse point too, but no link.
pub fn is_link(metadata: &Metadata) -> bool {
    metadata.is_symlink()
}

/// Physically allocate temporary space on Linux without falling back to zero-filling.
/// Filesystems without `fallocate` support (e.g. FAT32/exFAT) continue normally; `ENOSPC` fails.
pub(crate) fn reserve(file: &File, bytes: u64, path: &Path) -> io::Result<()> {
    if bytes == 0 {
        return Ok(());
    }
    #[cfg(all(target_os = "linux", target_pointer_width = "64"))]
    {
        use std::os::fd::AsRawFd;
        extern "C" {
            fn fallocate(fd: std::ffi::c_int, mode: std::ffi::c_int, offset: i64, len: i64) -> std::ffi::c_int;
        }
        let len = i64::try_from(bytes).map_err(|_| {
            io::Error::new(
                io::ErrorKind::InvalidInput,
                format!(
                    "cannot reserve {bytes} bytes at {}: size exceeds i64::MAX",
                    path.display()
                ),
            )
        })?;
        // SAFETY: fd stays open for the lifetime of `file`; mode 0 allocates extents without pointers.
        let rc = unsafe { fallocate(file.as_raw_fd(), 0, 0, len) };
        if rc != 0 {
            let error = io::Error::last_os_error();
            // EOPNOTSUPP/ENOTSUP (95) and EINVAL (22) mean the filesystem does not implement fallocate.
            if !matches!(error.raw_os_error(), Some(95 | 22)) {
                return Err(io::Error::new(
                    error.kind(),
                    format!("cannot reserve {bytes} bytes at {}: {error}", path.display()),
                ));
            }
        }
    }
    #[cfg(not(all(target_os = "linux", target_pointer_width = "64")))]
    let _ = (file, path);
    Ok(())
}

/// Write on the destination volume and publish only after flushing the bytes.
pub fn write_atomic(path: &Path, data: &[u8]) -> io::Result<()> {
    let dir = path
        .parent()
        .filter(|dir| !dir.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."));
    fs::create_dir_all(dir)?;
    let mut temp = atomic_temp(dir)?;
    write_staged(temp.as_file_mut(), path, data, None)?;
    // Windows refuses to replace or delete a read-only file (seeded from optical media).
    #[cfg(windows)]
    crate::share::make_writable(path)?;
    temp.persist(path)?;
    Ok(())
}

fn atomic_temp(dir: &Path) -> io::Result<tempfile::NamedTempFile> {
    let mut builder = tempfile::Builder::new();
    builder.prefix(ATOMIC_PREFIX);
    builder.tempfile_in(dir)
}

fn write_staged(file: &mut File, path: &Path, data: &[u8], permissions: Option<&fs::Permissions>) -> io::Result<()> {
    reserve(file, data.len() as u64, path)?;
    file.write_all(data)?;
    #[cfg(unix)]
    let current = match fs::metadata(path) {
        Ok(meta) => Some(meta.permissions()),
        Err(e) if e.kind() == io::ErrorKind::NotFound => {
            if permissions.is_none()
                && (path.extension().is_some_and(|s| s.eq_ignore_ascii_case("xml")) || path.ends_with("DriverPack.txt"))
            {
                // Probe the destination's umask and default ACL on an empty file. Never change the process umask.
                use std::os::unix::fs::PermissionsExt;
                let parent = path
                    .parent()
                    .filter(|dir| !dir.as_os_str().is_empty())
                    .unwrap_or(Path::new("."));
                let probe = tempfile::Builder::new()
                    .prefix(ATOMIC_PREFIX)
                    .permissions(fs::Permissions::from_mode(0o666))
                    .tempfile_in(parent)?;
                Some(probe.as_file().metadata()?.permissions())
            } else {
                None
            }
        }
        Err(e) => return Err(e),
    };
    #[cfg(unix)]
    let permissions = current.as_ref().or(permissions);
    if let Some(permissions) = permissions {
        file.set_permissions(permissions.clone())?;
    }
    file.sync_all()
}

#[derive(Deserialize, Serialize)]
struct Change {
    path: PathBuf,
    replace: bool,
    #[serde(default)]
    staged: Option<PathBuf>,
    #[serde(default)]
    sha256: Option<Vec<u8>>,
}

fn fingerprint(data: &[u8]) -> Vec<u8> {
    ring::digest::digest(&ring::digest::SHA256, data).as_ref().to_vec()
}

impl Change {
    fn staged_path(&self, root: &Path, journal: &Path, index: usize) -> io::Result<PathBuf> {
        match &self.staged {
            Some(name)
                if matches!(name.components().next(), Some(Component::Normal(_)))
                    && name.components().count() == 1
                    && name.to_string_lossy().starts_with(ATOMIC_PREFIX) =>
            {
                let relative = self.path.parent().expect("validated control path").join(name);
                ensure_plain(root, &relative)?;
                Ok(root.join(relative))
            }
            Some(_) => Err(io::Error::other("invalid staged control file name")),
            None => {
                let relative = index.to_string();
                ensure_plain(journal, Path::new(&relative))?;
                Ok(journal.join(relative))
            }
        }
    }
}

/// Stage every replacement before publishing any changes. After the manifest
/// has been published, recovery completes the transaction in the recorded
/// order (sequence body/answer file first, catalog last).
///
/// The caller must hold the share lock for the entire read-edit-write cycle.
pub fn write_control(root: &Path, writes: &[(&Path, Option<&[u8]>)]) -> io::Result<()> {
    let writes: Vec<_> = writes
        .iter()
        .map(|&(path, data)| (path, data.map(|data| (data, None))))
        .collect();
    write_control_with_permissions(root, &writes)
}

type ControlData<'a> = (&'a [u8], Option<&'a fs::Permissions>);

pub(crate) fn write_control_with_permissions(
    root: &Path,
    writes: &[(&Path, Option<ControlData<'_>>)],
) -> io::Result<()> {
    let journal = root.join(STATE).join("control");
    recover_control(root)?;
    let mut changes = Vec::new();
    let mut seen = BTreeSet::new();
    for &(path, data) in writes {
        let relative = path.strip_prefix(root).map_err(io::Error::other)?;
        let key = crate::media_copy::path_key(relative);
        if !seen.insert(key) {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                format!("duplicate control path {}", relative.display()),
            ));
        }
        let change = Change {
            path: relative.to_path_buf(),
            replace: data.is_some(),
            staged: None,
            sha256: data.map(|(bytes, _)| fingerprint(bytes)),
        };
        validate_control(root, &change)?;
        changes.push(change);
    }
    fs::create_dir_all(&journal)?;
    let mut staged = Vec::new();
    for (change, &(path, data)) in changes.iter_mut().zip(writes) {
        if let Some((bytes, permissions)) = data {
            let parent = path.parent().expect("validated control path");
            fs::create_dir_all(parent)?;
            let temp = atomic_temp(parent)?;
            change.staged = temp.path().file_name().map(PathBuf::from);
            staged.push((temp, path, bytes, permissions));
        }
    }
    // Record the empty sibling files before filling them so recovery can
    // discard their contents if the writer exits before the journal is ready.
    let preparing = journal.join("preparing.json");
    write_atomic(&preparing, &serde_json::to_vec(&changes).map_err(io::Error::other)?)?;
    let mut dirs = BTreeSet::new();
    for (mut temp, path, bytes, permissions) in staged {
        write_staged(temp.as_file_mut(), path, bytes, permissions)?;
        temp.keep()?;
        dirs.insert(path.parent().expect("validated control path"));
    }
    // Recovery reads a missing stage as already published, so stages must be durable first.
    for dir in dirs {
        sync_dir(dir)?;
    }
    sync_dir(&journal)?;
    fs::rename(preparing, journal.join("ready.json"))?;
    sync_dir(&journal)?;
    recover_control(root)
}

/// A rename is atomic but only durable once its directory is synced.
fn sync_dir(dir: &Path) -> io::Result<()> {
    #[cfg(unix)]
    match File::open(dir).and_then(|dir| dir.sync_all()) {
        // Some network filesystems reject a directory flush; they order renames themselves.
        Err(error) if matches!(error.kind(), io::ErrorKind::InvalidInput | io::ErrorKind::Unsupported) => {}
        result => result?,
    }
    // Windows cannot open a directory for flushing; NTFS journals its renames.
    #[cfg(not(unix))]
    let _ = dir;
    Ok(())
}

fn validate_control(root: &Path, change: &Change) -> io::Result<()> {
    let mut parts = change.path.components();
    if parts.next() != Some(Component::Normal("Control".as_ref())) || parts.next().is_none() {
        return Err(io::Error::other(format!(
            "invalid control path {}",
            change.path.display()
        )));
    }
    ensure_plain(root, &change.path)?;
    match fs::metadata(root.join(&change.path)) {
        Ok(metadata) if !metadata.is_file() => {
            Err(io::Error::other(format!("{} is not a file", change.path.display())))
        }
        Ok(_) => Ok(()),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(()),
        Err(error) => Err(error),
    }
}

fn recover_control(root: &Path) -> io::Result<()> {
    let relative = Path::new(STATE).join("control");
    ensure_plain(root, &relative)?;
    let journal = root.join(&relative);
    ensure_plain(root, &relative.join("ready.json"))?;
    let ready = journal.join("ready.json");
    let bytes = match fs::read(&ready) {
        Ok(bytes) => Some(bytes),
        Err(error) if error.kind() == io::ErrorKind::NotFound => None,
        Err(error) => return Err(error),
    };
    if let Some(bytes) = bytes {
        let mut changes: Vec<Change> = serde_json::from_slice(&bytes).map_err(io::Error::other)?;
        if changes.iter().any(|change| change.replace && change.sha256.is_none()) {
            for (index, change) in changes.iter_mut().enumerate() {
                if change.replace && change.sha256.is_none() {
                    validate_control(root, change)?;
                    let staged = change.staged_path(root, &journal, index)?;
                    if !staged.try_exists()? {
                        return Err(io::Error::other(format!("cannot verify legacy replacement at {}. Verify the destination and finish recovery with the previous journal-aware version before upgrading",root.join(&change.path).display())));
                    }
                    change.sha256 = Some(fingerprint(&fs::read(staged)?));
                }
            }
            write_atomic(&ready, &serde_json::to_vec(&changes).map_err(io::Error::other)?)?;
        }
        sync_dir(&journal)?;
        let mut dirs = BTreeSet::new();
        for (index, change) in changes.iter().enumerate() {
            validate_control(root, change)?;
            let path = root.join(&change.path);
            let parent = path.parent().expect("validated control path").to_path_buf();
            if change.replace {
                let staged = change.staged_path(root, &journal, index)?;
                let pending = staged.try_exists()?;
                let candidate = if pending { &staged } else { &path };
                if Some(fingerprint(&fs::read(candidate)?)) != change.sha256 {
                    return Err(io::Error::other(format!(
                        "control replacement mismatch at {}",
                        candidate.display()
                    )));
                }
                if pending {
                    fs::create_dir_all(path.parent().expect("validated control path"))?;
                    #[cfg(windows)]
                    crate::share::make_writable(&path)?;
                    if let Err(error) = patiently(|| fs::rename(&staged, &path)) {
                        if change.staged.is_some() || error.kind() != io::ErrorKind::CrossesDevices {
                            return Err(error);
                        }
                        // Transactions from older versions staged on the share root.
                        // Replay them through a sibling temporary file across mounts.
                        let input = fs::read(&staged)?;
                        let permissions = fs::metadata(&staged)?.permissions();
                        let mut temp = atomic_temp(path.parent().expect("validated control path"))?;
                        write_staged(temp.as_file_mut(), &path, &input, Some(&permissions))?;
                        temp.persist(&path)?;
                        fs::remove_file(staged)?;
                    }
                }
                dirs.insert(parent);
            } else {
                #[cfg(windows)]
                crate::share::make_writable(&path)?;
                match patiently(|| fs::remove_file(&path)) {
                    Ok(()) => {
                        dirs.insert(parent);
                    }
                    Err(error) if error.kind() == io::ErrorKind::NotFound => {}
                    Err(error) => return Err(error),
                }
            }
        }
        for dir in dirs {
            sync_dir(&dir)?;
        }
        fs::remove_file(ready)?;
        sync_dir(&journal)?;
    } else {
        let preparing = relative.join("preparing.json");
        ensure_plain(root, &preparing)?;
        match fs::read(root.join(preparing)) {
            Ok(bytes) => {
                let changes: Vec<Change> = serde_json::from_slice(&bytes).map_err(io::Error::other)?;
                for (index, change) in changes.iter().enumerate() {
                    if change.replace {
                        validate_control(root, change)?;
                        let staged = change.staged_path(root, &journal, index)?;
                        #[cfg(windows)]
                        crate::share::make_writable(&staged)?;
                        remove_file_if_present(&staged)?;
                    }
                }
            }
            Err(error) if error.kind() == io::ErrorKind::NotFound => {}
            Err(error) => return Err(error),
        }
    }
    match fs::remove_dir_all(journal) {
        Ok(()) => Ok(()),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(()),
        Err(error) => Err(error),
    }
}

fn remove_file_if_present(path: &Path) -> io::Result<()> {
    match fs::remove_file(path) {
        Ok(()) => Ok(()),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(()),
        Err(error) => Err(error),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::process::Command;
    use std::time::{Duration, Instant};

    #[test]
    fn lock_state_reports_a_held_lock_and_a_waiting_journal() {
        let dir = tempfile::tempdir().unwrap();
        let free = LockState {
            held: false,
            journal_pending: false,
        };
        assert_eq!(lock_state(dir.path()).unwrap(), free);
        assert!(!dir.path().join(STATE).exists(), "looking creates nothing");
        let lock = ShareLock::acquire(dir.path()).unwrap();
        assert!(lock_state(dir.path()).unwrap().held);
        drop(lock);
        let source = ShareLock::acquire_source(dir.path()).unwrap();
        assert!(lock_state(dir.path()).unwrap().held);
        drop(source);
        let journal = dir.path().join(STATE).join("control");
        fs::create_dir_all(&journal).unwrap();
        fs::write(journal.join("ready.json"), "[]").unwrap();
        assert!(lock_state(dir.path()).unwrap().journal_pending);
    }

    #[test]
    fn lock_child() {
        let Some(root) = std::env::var_os("RDT_TEST_LOCK_ROOT") else {
            return;
        };
        let root = Path::new(&root);
        let _lock = ShareLock::acquire(root).unwrap();
        fs::write(root.join("child-ready"), b"").unwrap();
        std::thread::sleep(Duration::from_secs(30));
    }

    #[test]
    fn process_death_releases_the_lock_for_the_same_share() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        let mut child = Command::new(std::env::current_exe().unwrap())
            .args(["--exact", "mutation::tests::lock_child"])
            .env("RDT_TEST_LOCK_ROOT", root)
            .stdout(std::process::Stdio::null())
            .spawn()
            .unwrap();
        let start = Instant::now();
        while !root.join("child-ready").exists() {
            if start.elapsed() > Duration::from_secs(5) {
                let _ = child.kill();
                let _ = child.wait();
                panic!("lock test child did not start");
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        let contender = File::options()
            .read(true)
            .write(true)
            .open(root.join(STATE).join("write.lock"))
            .unwrap();
        let blocked = contender.try_lock().is_err();
        child.kill().unwrap();
        child.wait().unwrap();
        assert!(blocked);
        let _next = ShareLock::acquire(root).unwrap();
    }

    #[test]
    fn a_crash_after_one_rename_recovers_before_next_writer() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        let journal = root.join(STATE).join("control");
        fs::create_dir_all(&journal).unwrap();
        let body = PathBuf::from("Control/SEQ/TS.xml");
        let index = PathBuf::from("Control/TaskSequences.xml");
        write_atomic(&root.join(&body), b"already published body").unwrap();
        write_atomic(&root.join(&index), b"old catalog").unwrap();
        let changes = vec![
            Change {
                path: body,
                replace: true,
                staged: None,
                sha256: Some(fingerprint(b"already published body")),
            },
            Change {
                path: index.clone(),
                replace: true,
                staged: None,
                sha256: None,
            },
        ];
        write_atomic(&journal.join("1"), b"recovered catalog").unwrap();
        write_atomic(&journal.join("ready.json"), &serde_json::to_vec(&changes).unwrap()).unwrap();

        let _lock = ShareLock::acquire(root).unwrap();
        assert_eq!(fs::read(root.join(index)).unwrap(), b"recovered catalog");
        assert!(!journal.exists());
    }

    #[test]
    fn unprepared_transaction_is_discarded_and_bad_destination_leaves_old_body() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        let journal = root.join(STATE).join("control");
        write_atomic(&journal.join("0"), b"partially staged body").unwrap();
        let _lock = ShareLock::acquire(root).unwrap();
        assert!(!journal.exists());

        let body = root.join("Control/SEQ/TS.xml");
        let index = root.join("Control/TaskSequences.xml");
        fs::create_dir_all(&index).unwrap();
        write_atomic(&body, b"old body").unwrap();
        let result = write_control(root, &[(&body, Some(b"new body")), (&index, Some(b"catalog"))]);
        assert!(result.is_err());
        assert_eq!(fs::read(body).unwrap(), b"old body");
    }

    #[test]
    fn read_only_control_files_are_replaced_and_deleted() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        let read_only = |path: &Path| {
            let mut perms = fs::metadata(path).unwrap().permissions();
            perms.set_readonly(true);
            fs::set_permissions(path, perms).unwrap();
        };
        let ini = root.join("Control/CustomSettings.ini");
        let gone = root.join("Control/Old.xml");
        write_atomic(&ini, b"seeded").unwrap();
        write_atomic(&gone, b"seeded").unwrap();
        read_only(&ini);
        read_only(&gone);
        write_control(root, &[(&ini, Some(b"edited")), (&gone, None)]).unwrap();
        assert_eq!(fs::read(&ini).unwrap(), b"edited");
        assert!(!gone.exists());
        read_only(&ini);
        write_atomic(&ini, b"again").unwrap();
        assert_eq!(fs::read(&ini).unwrap(), b"again");
    }

    #[cfg(windows)]
    #[test]
    fn a_file_that_is_being_read_is_replaced_and_deleted_a_moment_later() {
        use std::os::windows::fs::OpenOptionsExt;
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        let ini = root.join("Control/CustomSettings.ini");
        write_atomic(&ini, b"old").unwrap();
        for new in [Some(b"new".as_slice()), None] {
            // As PowerShell reads: others may read, but not replace.
            let reader = File::options().read(true).share_mode(1).open(&ini).unwrap();
            let reading = std::thread::spawn(move || {
                std::thread::sleep(Duration::from_millis(300));
                drop(reader);
            });
            write_control(root, &[(&ini, new)]).unwrap();
            assert_eq!(fs::read(&ini).ok().as_deref(), new);
            reading.join().unwrap();
        }
    }

    #[cfg(unix)]
    #[test]
    fn private_control_files_remain_private() {
        use std::os::unix::fs::PermissionsExt;
        let root = tempfile::tempdir().unwrap();
        let body = root.path().join("Control/X/TS.xml");
        write_control(root.path(), &[(&body, Some(b"new"))]).unwrap();
        let probe = root.path().join("Control/X/probe");
        fs::write(&probe, b"").unwrap();
        assert_eq!(
            fs::metadata(&body).unwrap().permissions().mode(),
            fs::metadata(probe).unwrap().permissions().mode()
        );
        let path = root.path().join("Control/Bootstrap.ini");
        write_atomic(&path, b"seed").unwrap();
        fs::set_permissions(&path, fs::Permissions::from_mode(0o600)).unwrap();
        let mode = || fs::metadata(&path).unwrap().permissions().mode() & 0o777;
        write_atomic(&path, b"direct").unwrap();
        assert_eq!(mode(), 0o600);
        write_control(root.path(), &[(&path, Some(b"journal"))]).unwrap();
        assert_eq!(mode(), 0o600);
    }

    #[test]
    fn recovery_only_publishes_prepared_destination_local_staging() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        let journal = root.join(STATE).join("control");
        let body = PathBuf::from("Control/SEQ/TS.xml");
        let staged = PathBuf::from(".rdt-atomic-test");
        let sibling = root.join(body.with_file_name(&staged));
        write_atomic(&root.join(&body), b"published").unwrap();

        let changes = vec![Change {
            path: body.clone(),
            replace: true,
            staged: Some(staged),
            sha256: Some(fingerprint(b"replacement")),
        }];
        let bytes = serde_json::to_vec(&changes).unwrap();
        write_atomic(&journal.join("ready.json"), &bytes).unwrap();
        assert!(ShareLock::acquire(root).is_err());
        assert!(journal.join("ready.json").is_file());
        assert_eq!(fs::read(root.join(&body)).unwrap(), b"published");
        fs::remove_file(journal.join("ready.json")).unwrap();
        for (marker, expected) in [
            ("preparing.json", b"published".as_slice()),
            ("ready.json", b"replacement".as_slice()),
        ] {
            write_atomic(&sibling, b"replacement").unwrap();
            write_atomic(&journal.join(marker), &bytes).unwrap();
            let _lock = ShareLock::acquire(root).unwrap();
            assert_eq!(fs::read(root.join(&body)).unwrap(), expected);
            assert!(!sibling.exists());
            assert!(!journal.exists());
        }
    }

    #[test]
    fn ensure_plain_rejects_traversal_after_missing_segment() {
        let dir = tempfile::tempdir().unwrap();
        assert!(ensure_plain(dir.path(), Path::new("Control/missing/../../outside.txt")).is_err());
    }

    #[test]
    fn write_control_rejects_duplicate_and_case_colliding_paths() {
        let dir = tempfile::tempdir().unwrap();
        let a = dir.path().join("Control/CustomSettings.ini");
        let b = dir.path().join("Control/customsettings.ini");
        let err = write_control(dir.path(), &[(&a, Some(b"1")), (&b, Some(b"2"))]).unwrap_err();
        assert_eq!(err.kind(), io::ErrorKind::InvalidInput);
    }

    #[test]
    fn acquire_source_downgrades_to_shared_after_init_and_recovery() {
        let dir = tempfile::tempdir().unwrap();
        let first = ShareLock::acquire_source(dir.path()).unwrap();
        let second = ShareLock::acquire_source(dir.path()).unwrap();
        drop((first, second));

        let journal = dir.path().join(STATE).join("control");
        write_atomic(&journal.join("0"), b"recovered").unwrap();
        write_atomic(
            &journal.join("ready.json"),
            br#"[{"path":"Control/Test.xml","replace":true}]"#,
        )
        .unwrap();
        let first = ShareLock::acquire_source(dir.path()).unwrap();
        let second = ShareLock::acquire_source(dir.path()).unwrap();
        drop((first, second));
        assert_eq!(fs::read(dir.path().join("Control/Test.xml")).unwrap(), b"recovered");
    }
}
