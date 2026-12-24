//! The owner of a private folder. Whoever owns a folder can open it whatever its permissions say, so a folder
//! that somebody else made before must change hands first.

use std::io;
use std::path::Path;

/// Whether the folder belongs to an account that may see what is in it: this one, or the administrators.
#[cfg(windows)]
fn trusted(path: &Path) -> io::Result<bool> {
    use std::ffi::c_void;
    use std::os::windows::ffi::OsStrExt;
    use std::ptr::null_mut as null;

    const FILE_OBJECT: i32 = 1;
    const OWNER: u32 = 1;
    const TOKEN_QUERY: u32 = 8;
    const TOKEN_USER: i32 = 1;
    /// `WinLocalSystemSid` and `WinBuiltinAdministratorsSid`
    const SYSTEM_AND_ADMINISTRATORS: [i32; 2] = [22, 26];

    #[link(name = "advapi32")]
    extern "system" {
        fn GetNamedSecurityInfoW(
            name: *const u16,
            kind: i32,
            what: u32,
            owner: *mut *mut c_void,
            group: *mut *mut c_void,
            list: *mut *mut c_void,
            audit: *mut *mut c_void,
            descriptor: *mut *mut c_void,
        ) -> u32;
        fn OpenProcessToken(process: *mut c_void, access: u32, token: *mut *mut c_void) -> i32;
        fn GetTokenInformation(token: *mut c_void, class: i32, data: *mut c_void, size: u32, needed: *mut u32) -> i32;
        fn EqualSid(first: *mut c_void, second: *mut c_void) -> i32;
        fn IsWellKnownSid(sid: *mut c_void, kind: i32) -> i32;
    }
    #[link(name = "kernel32")]
    extern "system" {
        fn GetCurrentProcess() -> *mut c_void;
        fn CloseHandle(handle: *mut c_void) -> i32;
        fn LocalFree(memory: *mut c_void) -> *mut c_void;
    }

    let name: Vec<u16> = path.as_os_str().encode_wide().chain([0]).collect();
    let (mut owner, mut descriptor, mut token) = (null(), null(), null());
    // TOKEN_USER begins with the pointer to the SID, which follows in the same memory.
    let mut user = [0usize; 32];
    let mut needed = 0;
    // SAFETY: every pointer is null where that is allowed, or to a local that lives through the calls. `owner`
    // points into `descriptor`, which is freed last. `user` has the size that is given and is aligned for a pointer.
    unsafe {
        let status = GetNamedSecurityInfoW(
            name.as_ptr(),
            FILE_OBJECT,
            OWNER,
            &mut owner,
            null(),
            null(),
            null(),
            &mut descriptor,
        );
        if status != 0 {
            return Err(io::Error::from_raw_os_error(status as i32));
        }
        let mut same = SYSTEM_AND_ADMINISTRATORS
            .iter()
            .any(|kind| IsWellKnownSid(owner, *kind) != 0);
        if !same && OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut token) != 0 {
            let size = std::mem::size_of_val(&user) as u32;
            let read = GetTokenInformation(token, TOKEN_USER, user.as_mut_ptr().cast(), size, &mut needed);
            same = read != 0 && EqualSid(owner, user[0] as *mut c_void) != 0;
            CloseHandle(token);
        }
        LocalFree(descriptor);
        Ok(same)
    }
}

#[cfg(windows)]
fn take(path: &Path) -> io::Result<()> {
    let done = std::process::Command::new("icacls.exe")
        .arg(path)
        .args(["/setowner", "*S-1-5-32-544"])
        .output()?;
    if done.status.success() {
        Ok(())
    } else {
        Err(io::Error::from(io::ErrorKind::PermissionDenied))
    }
}

#[cfg(unix)]
fn me() -> u32 {
    extern "C" {
        fn geteuid() -> u32;
    }
    // SAFETY: it takes nothing and cannot fail.
    unsafe { geteuid() }
}

#[cfg(unix)]
fn trusted(path: &Path) -> io::Result<bool> {
    use std::os::unix::fs::MetadataExt;
    let owner = std::fs::metadata(path)?.uid();
    Ok(owner == 0 || owner == me())
}

#[cfg(unix)]
fn take(path: &Path) -> io::Result<()> {
    std::os::unix::fs::chown(path, Some(me()), None)
}

/// Make sure that no other user owns the folder. An administrator takes it over, anybody else refuses it.
pub(crate) fn ensure(path: &Path) -> io::Result<()> {
    ensure_with(path, trusted, take)
}

fn ensure_with(
    path: &Path,
    trusted: impl Fn(&Path) -> io::Result<bool>,
    take: impl FnOnce(&Path) -> io::Result<()>,
) -> io::Result<()> {
    if trusted(path)? {
        return Ok(());
    }
    let taken = take(path).and_then(|()| trusted(path));
    if matches!(taken, Ok(true)) {
        return Ok(());
    }
    Err(io::Error::new(
        io::ErrorKind::PermissionDenied,
        format!(
            "{} belongs to another user, who could read what is stored there. Remove the folder, or choose another one",
            path.display()
        ),
    ))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::Cell;

    #[test]
    fn own_folders_are_trusted_and_foreign_ones_are_not() {
        let dir = tempfile::tempdir().unwrap();
        assert!(trusted(dir.path()).unwrap());
        ensure(dir.path()).unwrap();
        assert!(trusted(&dir.path().join("missing")).is_err());
        // TrustedInstaller owns the folder of Windows: neither this account nor the administrators.
        #[cfg(windows)]
        if let Some(windows) = std::env::var_os("SystemRoot") {
            assert!(!trusted(Path::new(&windows)).unwrap());
        }
    }

    #[test]
    fn a_foreign_folder_is_taken_over_or_refused() {
        let mine = Cell::new(false);
        let take = |_: &Path| {
            mine.set(true);
            Ok(())
        };
        ensure_with(Path::new("x"), |_| Ok(mine.get()), take).unwrap();
        assert!(mine.get());
        let refused = |_: &Path| Err(io::Error::from(io::ErrorKind::PermissionDenied));
        let error = ensure_with(Path::new("x"), |_| Ok(false), refused).unwrap_err();
        assert!(error.to_string().contains("belongs to another user"), "{error}");
        // It must really have changed hands.
        assert!(ensure_with(Path::new("x"), |_| Ok(false), |_| Ok(())).is_err());
    }
}
