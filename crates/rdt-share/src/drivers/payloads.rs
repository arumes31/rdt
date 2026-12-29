//! Byte-identical files of the vendor driver packs are kept once and hard-linked into every pack.

use std::collections::HashMap;
use std::fmt::Write as _;
use std::fs;
use std::io::{self, Read};
use std::path::{Path, PathBuf};
use std::time::SystemTime;

use crate::mutation::ShareLock;

/// Identical files of all packs, by content. Every file in it is a link to one in a pack.
pub(crate) const PAYLOADS: &str = ".rdt-payloads";

pub(super) fn payload_hash(path: &Path) -> io::Result<String> {
    let mut file = fs::File::open(path)?;
    let mut hash = ring::digest::Context::new(&ring::digest::SHA256);
    let mut buffer = vec![0; 128 * 1024];
    loop {
        let count = file.read(&mut buffer)?;
        if count == 0 {
            break;
        }
        hash.update(&buffer[..count]);
    }
    let mut hex = String::with_capacity(64);
    for byte in hash.finish().as_ref() {
        write!(&mut hex, "{byte:02x}").expect("writing to String cannot fail");
    }
    Ok(hex)
}

/// Size and time of the pool files whose content is known to be right.
pub(super) type Checked = HashMap<String, (u64, SystemTime)>;

fn stamp(path: &Path) -> io::Result<(u64, SystemTime)> {
    let meta = fs::metadata(path)?;
    Ok((meta.len(), meta.modified()?))
}

/// Read the pool files with these hashes. Do it before taking the share lock: for a large pack it
/// takes minutes, and everybody else who writes would wait for it.
pub(super) fn check_payloads<'a>(share: &Path, hashes: impl Iterator<Item = &'a String>) -> Checked {
    let pool = share.join("DriverPacks").join(PAYLOADS).join("sha256");
    let mut checked = Checked::new();
    for hash in hashes {
        let path = pool.join(&hash[..2]).join(hash);
        if checked.contains_key(hash) {
            continue;
        }
        if let Ok(stamp) = stamp(&path) {
            if payload_hash(&path).is_ok_and(|found| found == *hash) {
                checked.insert(hash.clone(), stamp);
            }
        }
    }
    checked
}

/// Keep every model's file layout while sharing identical bytes. The share
/// lock serializes pool updates, and links are only installed in the unpublished
/// pack directory. Filesystems without hard links keep their original copies.
pub(super) fn link_driver_payload(share: &Path, path: &Path, hash: &str, checked: &Checked) -> io::Result<()> {
    let relative = Path::new("DriverPacks").join(PAYLOADS).join("sha256").join(&hash[..2]);
    crate::mutation::ensure_plain(share, &relative)?;
    let folder = share.join(&relative);
    fs::create_dir_all(&folder)?;
    let mut shard = 0;
    loop {
        let name = if shard == 0 {
            hash.to_owned()
        } else {
            format!("{hash}.{shard}")
        };
        // Not a plain file. The staged copy will do.
        if crate::mutation::ensure_plain(share, &relative.join(&name)).is_err() {
            return Ok(());
        }
        let canonical = folder.join(name);
        if !canonical.try_exists()? {
            // The staged file is already a correct copy. A failed pool link
            // need not prevent ordinary installation on this filesystem.
            let _ = fs::hard_link(path, canonical);
            return Ok(());
        }
        let known = shard == 0
            && checked
                .get(hash)
                .is_some_and(|before| stamp(&canonical).is_ok_and(|now| now == *before));
        if !known && payload_hash(&canonical)? != hash {
            shard += 1;
            continue;
        }
        let parent = path.parent().expect("a staged pack file has a parent");
        let temp = tempfile::Builder::new().prefix(".rdt-link-").tempdir_in(parent)?;
        let linked = temp.path().join("payload");
        if let Err(error) = fs::hard_link(&canonical, &linked) {
            // EMLINK on Unix, ERROR_TOO_MANY_LINKS on Windows.
            if matches!(error.raw_os_error(), Some(31 | 1142)) {
                shard += 1;
                continue;
            }
            return Ok(());
        }
        #[cfg(windows)]
        crate::share::make_writable(path)?;
        fs::remove_file(path)?;
        fs::rename(linked, path)?;
        return Ok(());
    }
}

/// How many names a file has.
fn link_count(path: &Path) -> io::Result<u64> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        Ok(fs::metadata(path)?.nlink())
    }
    #[cfg(windows)]
    {
        use std::os::windows::io::AsRawHandle;
        // BY_HANDLE_FILE_INFORMATION is 13 DWORDs; nNumberOfLinks is the eleventh.
        extern "system" {
            fn GetFileInformationByHandle(file: *mut std::ffi::c_void, info: *mut [u32; 13]) -> i32;
        }
        let file = fs::File::open(path)?;
        let mut info = [0u32; 13];
        // SAFETY: the handle stays open for the call, and `info` has the size and alignment of the struct.
        if unsafe { GetFileInformationByHandle(file.as_raw_handle().cast(), &mut info) } == 0 {
            return Err(io::Error::last_os_error());
        }
        Ok(info[10].into())
    }
}

/// Delete what no pack uses any more, or every refresh of a pack would leave the old one behind.
/// Only a name in the pool goes: a pack never loses a file. Call it under the share lock.
/// Looking at every file of a large pool takes a while, so that happens without the share lock. `lock` is asked for only
/// when there is something to remove, and what got used in between stays.
pub(super) fn prune_payloads(share: &Path, lock: impl FnOnce() -> io::Result<ShareLock>) {
    let pruned = unused(share).and_then(|files| {
        if files.is_empty() {
            return Ok(());
        }
        let _lock = lock()?;
        for path in files {
            if link_count(&path)? == 1 {
                crate::share::make_writable(&path)?;
                fs::remove_file(&path)?;
            }
        }
        Ok(())
    });
    if let Err(error) = pruned {
        eprintln!("rdt: warning: could not remove driver files that no pack uses: {error}");
    }
}

fn unused(share: &Path) -> io::Result<Vec<PathBuf>> {
    let mut found = Vec::new();
    let relative = Path::new("DriverPacks").join(PAYLOADS).join("sha256");
    crate::mutation::ensure_plain(share, &relative)?;
    let pool = share.join(relative);
    if !pool.try_exists()? {
        return Ok(found);
    }
    for folder in fs::read_dir(pool)? {
        let folder = folder?;
        if !folder.file_type()?.is_dir() {
            continue;
        }
        for file in fs::read_dir(folder.path())? {
            let path = file?.path();
            if fs::symlink_metadata(&path)?.is_file() && link_count(&path)? == 1 {
                found.push(path);
            }
        }
    }
    Ok(found)
}
