//! Share-wide file locking and recoverable publication of control files.

use serde::{Deserialize, Serialize};
use std::fs::{self, File, Metadata};
use std::io::{self, Write};
use std::path::{Component, Path, PathBuf};

const STATE: &str = ".rdt-state";

/// Keep the same lock file across runs and leave its lifetime to the OS.
/// A process exit releases the lock, including on an SMB file server.
pub struct ShareLock {
    _file: File,
}

impl ShareLock {
    pub fn acquire(root: &Path) -> io::Result<Self> {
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
        Self::wait(&file, false)?;
        recover_control(root)?;
        Ok(Self { _file: file })
    }

    /// Share a read lock on an initialized source. A prepared journal needs
    /// exclusive access for recovery before the source can be read.
    pub(crate) fn acquire_source(root: &Path) -> io::Result<Self> {
        let relative = Path::new(STATE).join("write.lock");
        ensure_plain(root, &relative)?;
        let path = root.join(relative);
        let file = match File::open(&path) {
            Ok(file) => file,
            Err(error) if error.kind() == io::ErrorKind::NotFound => {
                return Self::acquire(root).map_err(|error| {
                    io::Error::new(
                        error.kind(),
                        format!("cannot initialize source lock at {}: {error}", path.display()),
                    )
                });
            }
            Err(error) => return Err(error),
        };
        Self::wait(&file, true)?;
        let journal = Path::new(STATE).join("control").join("ready.json");
        ensure_plain(root, &journal)?;
        if !root.join(journal).try_exists()? {
            return Ok(Self { _file: file });
        }
        drop(file);
        Self::acquire(root).map_err(|error| {
            io::Error::new(
                error.kind(),
                format!("cannot recover the control transaction at {}: {error}", root.display()),
            )
        })
    }

    fn wait(file: &File, shared: bool) -> io::Result<()> {
        loop {
            crate::progress::check()?;
            let result = if shared {
                file.try_lock_shared()
            } else {
                file.try_lock()
            };
            match result {
                Ok(()) => return Ok(()),
                Err(std::fs::TryLockError::WouldBlock) => std::thread::sleep(std::time::Duration::from_millis(25)),
                Err(std::fs::TryLockError::Error(error)) => return Err(error),
            }
        }
    }
}

/// Check every existing component below the trusted root before writing.
pub(crate) fn ensure_plain(root: &Path, relative: &Path) -> io::Result<()> {
    let mut path = root.to_path_buf();
    for component in relative.components() {
        let Component::Normal(name) = component else {
            return Err(io::Error::other(format!("unsafe destination {}", relative.display())));
        };
        path.push(name);
        match fs::symlink_metadata(&path) {
            Ok(metadata) if is_link(&metadata) => {
                return Err(io::Error::other(format!("linked destination {}", path.display())));
            }
            Ok(_) => {}
            Err(error) if error.kind() == io::ErrorKind::NotFound => break,
            Err(error) => return Err(error),
        }
    }
    Ok(())
}

pub(crate) fn is_link(metadata: &Metadata) -> bool {
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        const REPARSE_POINT: u32 = 0x400;
        metadata.file_attributes() & REPARSE_POINT != 0
    }
    #[cfg(not(windows))]
    metadata.is_symlink()
}

/// Physically allocate temporary space before writing. Using set_len alone can
/// create a sparse file and allow a later write to fail for lack of space.
pub(crate) fn reserve(file: &File, bytes: u64, path: &Path) -> io::Result<()> {
    if bytes == 0 {
        return Ok(());
    }
    fs2::FileExt::allocate(file, bytes).map_err(|error| {
        io::Error::new(
            error.kind(),
            format!("cannot reserve {bytes} bytes at {}: {error}", path.display()),
        )
    })
}

/// Write on the destination volume and publish only after flushing the bytes.
pub fn write_atomic(path: &Path, data: &[u8]) -> io::Result<()> {
    let dir = path
        .parent()
        .filter(|dir| !dir.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."));
    fs::create_dir_all(dir)?;
    let mut builder = tempfile::Builder::new();
    builder.prefix(".rdt-atomic-");
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        builder.permissions(fs::Permissions::from_mode(0o666));
    }
    let mut temp = builder.tempfile_in(dir)?;
    reserve(temp.as_file(), data.len() as u64, path)?;
    temp.write_all(data)?;
    temp.as_file().sync_all()?;
    temp.persist(path)?;
    Ok(())
}

#[derive(Deserialize, Serialize)]
struct Change {
    path: PathBuf,
    replace: bool,
}

/// Stage every replacement before publishing any changes. After the manifest
/// has been published, recovery completes the transaction in the recorded
/// order (sequence body/answer file first, catalog last).
///
/// The caller must hold the share lock for the entire read-edit-write cycle.
pub fn write_control(root: &Path, writes: &[(&Path, Option<&[u8]>)]) -> io::Result<()> {
    let journal = root.join(STATE).join("control");
    recover_control(root)?;
    let mut changes = Vec::new();
    for &(path, data) in writes {
        let relative = path.strip_prefix(root).map_err(io::Error::other)?;
        let change = Change {
            path: relative.to_path_buf(),
            replace: data.is_some(),
        };
        validate_control(root, &change)?;
        changes.push(change);
    }
    fs::create_dir_all(&journal)?;
    for (index, (_, data)) in writes.iter().enumerate() {
        if let Some(data) = data {
            write_atomic(&journal.join(index.to_string()), data)?;
        }
    }
    write_atomic(
        &journal.join("ready.json"),
        &serde_json::to_vec(&changes).map_err(io::Error::other)?,
    )?;
    recover_control(root)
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
        let changes: Vec<Change> = serde_json::from_slice(&bytes).map_err(io::Error::other)?;
        for (index, change) in changes.iter().enumerate() {
            validate_control(root, change)?;
            let path = root.join(&change.path);
            if change.replace {
                let staged = journal.join(index.to_string());
                ensure_plain(&journal, Path::new(&index.to_string()))?;
                if staged.try_exists()? {
                    fs::create_dir_all(path.parent().expect("validated control path"))?;
                    fs::rename(staged, path)?;
                } else if !path.is_file() {
                    return Err(io::Error::other(format!(
                        "missing staged control file {}",
                        path.display()
                    )));
                }
            } else {
                match fs::remove_file(path) {
                    Ok(()) => {}
                    Err(error) if error.kind() == io::ErrorKind::NotFound => {}
                    Err(error) => return Err(error),
                }
            }
        }
        fs::remove_file(ready)?;
    }
    match fs::remove_dir_all(journal) {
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
            },
            Change {
                path: index.clone(),
                replace: true,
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
}
