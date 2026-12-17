//! Roll back control files in reverse order when publishing the index fails.
//! The caller holds the share write lock. This does not provide crash recovery.

use super::{write_atomic, Result};
use std::{fs, io, path::Path};

pub(super) fn with_change(path: &Path, next: Option<&[u8]>, commit: impl FnOnce() -> Result<()>) -> Result<()> {
    let previous = match fs::read(path) {
        Ok(data) => Some(data),
        Err(e) if e.kind() == io::ErrorKind::NotFound => None,
        Err(e) => return Err(e.into()),
    };
    if previous.as_deref() == next {
        return commit();
    }

    let apply = |data: Option<&[u8]>| match data {
        Some(bytes) => write_atomic(path, bytes),
        None => fs::remove_file(path),
    };
    apply(next)?;
    if let Err(failure) = commit() {
        apply(previous.as_deref())
            .map_err(|error| io::Error::other(format!("{failure}. Could not restore {}: {error}", path.display())))?;
        return Err(failure);
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn index_failure_restores_created_replaced_and_deleted_files() {
        let dir = tempfile::tempdir().unwrap();
        let body = dir.path().join("TS.xml");
        let answer = dir.path().join("Unattend.xml");
        let fail = || Err(io::Error::other("index write failed").into());
        assert!(with_change(&body, Some(b"new"), || with_change(&answer, Some(b"answer"), fail)).is_err());
        assert!(!body.exists() && !answer.exists());
        with_change(&body, Some(b"original"), || Ok(())).unwrap();
        fs::write(&answer, b"preserve").unwrap();
        assert!(with_change(&body, Some(b"edited"), fail).is_err());
        assert_eq!(fs::read(&body).unwrap(), b"original");
        assert!(with_change(&body, None, || with_change(&answer, None, fail)).is_err());
        assert_eq!(fs::read(&body).unwrap(), b"original");
        assert_eq!(fs::read(&answer).unwrap(), b"preserve");
    }
}
