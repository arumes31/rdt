//! Which files of a share an account cannot read.
//!
//! A file that was moved within a volume keeps the rights of its old place, so a share can look
//! complete to its administrator while the PCs get "access denied". The rights are read from each
//! file and compared with the account and its groups; nothing is opened as that account.

use super::walk::{Access, Entry, Inventory};
use super::{shown, Finding};
use std::collections::{BTreeMap, BTreeSet};

const READ_DATA: u32 = 0x1;
const EXECUTE: u32 = 0x20;
const FILE_ALL: u32 = 0x1f_01ff;
const FILE_READ: u32 = 0x12_0089;
const FILE_EXECUTE: u32 = 0x12_00a0;
/// The entry only applies to what is created below.
const INHERIT_ONLY: u8 = 0x08;

/// What an account needs: to list a folder, to read a file, and to run a program from the share.
pub fn needed(path: &str, dir: bool) -> u32 {
    let lower = path.to_ascii_lowercase();
    let program = !dir && [".exe", ".dll", ".com", ".scr"].iter().any(|ext| lower.ends_with(ext));
    if program {
        READ_DATA | EXECUTE
    } else {
        READ_DATA
    }
}

/// Generic rights mean these file rights.
fn file_rights(mask: u32) -> u32 {
    let mut rights = mask & 0x00ff_ffff;
    for (generic, meaning) in [(1 << 31, FILE_READ), (1 << 29, FILE_EXECUTE), (1 << 28, FILE_ALL)] {
        if mask & generic != 0 {
            rights |= meaning;
        }
    }
    rights
}

/// Whether a self-relative security descriptor gives one of `sids` every right in `wanted`.
/// `None` when it cannot be read.
pub fn grants(descriptor: &[u8], sids: &[Vec<u8>], wanted: u32) -> Option<bool> {
    let word = |at: usize| Some(u16::from_le_bytes(descriptor.get(at..at + 2)?.try_into().ok()?));
    let long = |at: usize| Some(u32::from_le_bytes(descriptor.get(at..at + 4)?.try_into().ok()?));
    const DACL_PRESENT: u16 = 0x4;
    let list = long(16)? as usize;
    if word(2)? & DACL_PRESENT == 0 || list == 0 {
        // No list at all: everybody may do everything.
        return Some(true);
    }
    let count = word(list + 4)?;
    let mut at = list + 8;
    let mut missing = wanted;
    for _ in 0..count {
        let (kind, flags) = (*descriptor.get(at)?, *descriptor.get(at + 1)?);
        let size = usize::from(word(at + 2)?);
        let entry = descriptor.get(at..at + size).filter(|e| e.len() >= 8)?;
        at += size;
        // 0 allows and 1 denies. Other kinds carry conditions, which file servers rarely use.
        if flags & INHERIT_ONLY != 0 || kind > 1 {
            continue;
        }
        let who = &entry[8..];
        if !sids.iter().any(|sid| who.starts_with(sid)) {
            continue;
        }
        let rights = file_rights(u32::from_le_bytes(entry[4..8].try_into().ok()?));
        if kind == 1 && rights & missing != 0 {
            return Some(false);
        }
        if kind == 0 {
            missing &= !rights;
        }
        if missing == 0 {
            return Some(true);
        }
    }
    Some(false)
}

/// The bytes of a SID such as `S-1-5-11`.
pub fn sid(text: &str) -> Option<Vec<u8>> {
    let mut parts = text.strip_prefix("S-1-")?.split('-');
    let authority: u64 = parts.next()?.parse().ok()?;
    let numbers: Vec<u32> = parts.map(|p| p.parse().ok()).collect::<Option<_>>()?;
    let mut bytes = vec![1, u8::try_from(numbers.len()).ok()?];
    bytes.extend(&authority.to_be_bytes()[2..]);
    bytes.extend(numbers.iter().flat_map(|n| n.to_le_bytes()));
    Some(bytes)
}

/// The account PCs open the share with, and every group it is in.
#[derive(Debug, Clone, Default)]
pub struct Account {
    pub name: String,
    pub sids: Vec<Vec<u8>>,
    /// Groups of the domain could not be read: rights that come from them are not seen.
    pub partial: bool,
}

/// A folder with something the account cannot read.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Blocked {
    path: String,
    /// The folder itself is closed, so everything below is.
    whole: bool,
    files: usize,
    example: String,
    /// Files below it in other folders.
    deep: bool,
}

/// Join single files to folders, and many folders of one parent to that parent.
fn blocked(inventory: &Inventory) -> Vec<Blocked> {
    const SEVERAL: usize = 5;
    let mut whole: BTreeSet<String> = BTreeSet::new();
    let mut found: BTreeMap<String, Blocked> = BTreeMap::new();
    let parent = |path: &str| {
        path.rsplit_once('/')
            .map_or(String::new(), |(parent, _)| parent.to_string())
    };
    for entry in inventory.entries.iter().filter(|e| e.access == Access::Denied) {
        // The list is sorted, so a closed folder comes before what it holds.
        let mut above = entry.path.as_str();
        let covered = loop {
            match above.rsplit_once('/') {
                Some((next, _)) => above = next,
                None => break false,
            }
            if whole.contains(above) {
                break true;
            }
        };
        if covered {
            continue;
        }
        let folder = if entry.dir {
            entry.path.clone()
        } else {
            parent(&entry.path)
        };
        if entry.dir {
            whole.insert(entry.path.clone());
        }
        let slot = found.entry(folder.clone()).or_insert(Blocked {
            path: folder,
            whole: entry.dir,
            files: 0,
            example: entry.path.clone(),
            deep: false,
        });
        slot.files += usize::from(!entry.dir);
    }
    // From the deepest level up. Never join whole kinds of content: a repair of "Applications"
    // would also change what somebody set on one application on purpose.
    let depth = |path: &str| path.matches('/').count() + 1;
    let deepest = found.keys().map(|p| depth(p)).max().unwrap_or(0);
    for level in (3..=deepest).rev() {
        let mut families: BTreeMap<String, Vec<String>> = BTreeMap::new();
        for path in found.keys().filter(|p| depth(p) == level) {
            families.entry(parent(path)).or_default().push(path.clone());
        }
        for (above, members) in families.into_iter().filter(|(_, m)| m.len() >= SEVERAL) {
            let gone: Vec<Blocked> = members.iter().filter_map(|m| found.remove(m)).collect();
            let slot = found.entry(above.clone()).or_insert(Blocked {
                path: above,
                whole: false,
                files: 0,
                example: gone[0].example.clone(),
                deep: true,
            });
            slot.deep = true;
            slot.files += gone.iter().map(|b| b.files.max(1)).sum::<usize>();
        }
    }
    found.into_values().collect()
}

/// Report what `account` cannot read. `root` is the share as an administrator writes it. `inherits`
/// tells whether a folder of the share passes the right to read on to what lies in it.
pub fn report(
    inventory: &Inventory,
    root: &str,
    account: &Account,
    root_readable: bool,
    inherits: &dyn Fn(&str) -> bool,
    findings: &mut Vec<Finding>,
) {
    let root = root.trim_end_matches(['\\', '/']);
    let separator = if root.contains('/') { '/' } else { '\\' };
    let full = |path: &str| {
        if path.is_empty() {
            root.to_string()
        } else {
            format!("{root}{separator}{}", path.replace('/', &separator.to_string()))
        }
    };
    let grant = |path: &str| {
        format!(
            "icacls \"{}\" /grant \"{}:(OI)(CI)RX\" /T /C /Q",
            full(path),
            account.name
        )
    };
    if !root_readable {
        findings.push(
            Finding::error(
                "rights-share",
                root,
                format!("{} cannot open the share's own folder", account.name),
            )
            .fix(grant("")),
        );
    }
    // With the whole share closed, each folder would only repeat it.
    let folders = if root_readable { blocked(inventory) } else { Vec::new() };
    for blocked in folders {
        let place = if blocked.path.is_empty() {
            root.to_string()
        } else {
            shown(&blocked.path)
        };
        // Resetting only helps where the folder above gives the right.
        let above = blocked.path.rsplit_once('/').map_or("", |(above, _)| above);
        let inherits = inherits(if blocked.whole { above } else { &blocked.path });
        let (message, fix) = if blocked.whole {
            (
                format!(
                    "{} cannot open this folder, so nothing in it reaches a PC",
                    account.name
                ),
                if inherits {
                    format!("icacls \"{}\" /reset /T /C /Q", full(&blocked.path))
                } else {
                    grant(&blocked.path)
                },
            )
        } else {
            (
                format!(
                    "{} cannot read {} file(s) {}, for example {}",
                    account.name,
                    blocked.files,
                    if blocked.deep {
                        "below this folder"
                    } else {
                        "in this folder"
                    },
                    shown(&blocked.example)
                ),
                if inherits {
                    let below = if blocked.deep { " /T" } else { "" };
                    format!("icacls \"{}{separator}*\" /reset{below} /C /Q", full(&blocked.path))
                } else {
                    grant(&blocked.path)
                },
            )
        };
        findings.push(Finding::error("rights-read", place, message).fix(fix));
    }
    let hidden: Vec<&Entry> = inventory
        .entries
        .iter()
        .filter(|e| e.access == Access::Unknown)
        .collect();
    if let Some(first) = hidden.first() {
        findings.push(
            Finding::warn(
                "rights-hidden",
                root,
                format!(
                    "The rights of {} file(s) or folder(s) cannot be read, the first is {}",
                    hidden.len(),
                    shown(&first.path)
                ),
            )
            .fix("Run the command as an administrator on the server that holds the share."),
        );
    }
    if account.partial {
        findings.push(
            Finding::warn(
                "rights-groups",
                root,
                format!(
                    "Not every group of {} could be read: a right that comes from such a group is reported as missing",
                    account.name
                ),
            )
            .fix("Run the command on the server that holds the share, as a user of the domain."),
        );
    }
}

/// Whether the folder passes a right to read on to files and folders below it.
pub fn inherits(descriptor: &[u8], sids: &[Vec<u8>]) -> Option<bool> {
    // Entries that files and folders get: object inherit and container inherit.
    const BOTH: u8 = 0x03;
    let word = |at: usize| Some(u16::from_le_bytes(descriptor.get(at..at + 2)?.try_into().ok()?));
    let list = u32::from_le_bytes(descriptor.get(16..20)?.try_into().ok()?) as usize;
    if word(2)? & 0x4 == 0 || list == 0 {
        return Some(true);
    }
    let mut at = list + 8;
    for _ in 0..word(list + 4)? {
        let entry = descriptor
            .get(at..at + usize::from(word(at + 2)?))
            .filter(|e| e.len() >= 8)?;
        at += entry.len();
        let rights = file_rights(u32::from_le_bytes(entry[4..8].try_into().ok()?));
        if entry[0] <= 1
            && entry[1] & BOTH == BOTH
            && rights & READ_DATA != 0
            && sids.iter().any(|s| entry[8..].starts_with(s))
        {
            return Some(entry[0] == 0);
        }
    }
    Some(false)
}

#[cfg(windows)]
pub use windows::{descriptor, lookup, probe};

#[cfg(windows)]
mod windows {
    use super::*;
    use std::cell::RefCell;
    use std::collections::HashMap;
    use std::ffi::c_void;
    use std::io;
    use std::os::windows::ffi::OsStrExt;
    use std::path::Path;
    use std::ptr::{null, null_mut};
    use std::sync::atomic::{AtomicU64, Ordering};

    type Handle = *mut c_void;
    /// An access list and the wanted rights, with the answer.
    type Judged = HashMap<(Vec<u8>, u32), Access>;

    #[repr(C)]
    struct Luid {
        low: u32,
        high: i32,
    }

    #[link(name = "advapi32")]
    extern "system" {
        fn GetFileSecurityW(name: *const u16, what: u32, buffer: *mut u8, size: u32, needed: *mut u32) -> i32;
        fn LookupAccountNameW(
            system: *const u16,
            name: *const u16,
            sid: *mut u8,
            sid_size: *mut u32,
            domain: *mut u16,
            domain_size: *mut u32,
            kind: *mut u32,
        ) -> i32;
        fn GetLengthSid(sid: *const c_void) -> u32;
    }

    // By name at run time: these libraries are needed for this check only.
    #[link(name = "authz", kind = "raw-dylib")]
    extern "system" {
        fn AuthzInitializeResourceManager(
            flags: u32,
            access: *const c_void,
            compute: *const c_void,
            free: *const c_void,
            name: *const u16,
            manager: *mut Handle,
        ) -> i32;
        fn AuthzInitializeContextFromSid(
            flags: u32,
            sid: *const c_void,
            manager: Handle,
            expires: *const i64,
            identifier: Luid,
            dynamic: *const c_void,
            context: *mut Handle,
        ) -> i32;
        fn AuthzGetInformationFromContext(
            context: Handle,
            class: u32,
            size: u32,
            needed: *mut u32,
            buffer: *mut c_void,
        ) -> i32;
        fn AuthzFreeContext(context: Handle) -> i32;
        fn AuthzFreeResourceManager(manager: Handle) -> i32;
    }

    #[link(name = "netapi32", kind = "raw-dylib")]
    extern "system" {
        fn NetUserGetLocalGroups(
            server: *const u16,
            user: *const u16,
            level: u32,
            flags: u32,
            buffer: *mut *mut *const u16,
            most: u32,
            read: *mut u32,
            total: *mut u32,
        ) -> u32;
        fn NetApiBufferFree(buffer: *mut c_void) -> u32;
    }

    fn wide(text: impl AsRef<std::ffi::OsStr>) -> Vec<u16> {
        text.as_ref().encode_wide().chain([0]).collect()
    }

    /// Owner and access list of a file or folder.
    pub fn descriptor(path: &Path) -> io::Result<Vec<u8>> {
        const DACL: u32 = 4;
        let name = wide(path);
        let mut buffer = vec![0u8; 1024];
        loop {
            let mut needed = 0;
            // SAFETY: `name` ends with NUL, and the buffer has the size that is passed with it.
            let done = unsafe {
                GetFileSecurityW(
                    name.as_ptr(),
                    DACL,
                    buffer.as_mut_ptr(),
                    buffer.len() as u32,
                    &mut needed,
                )
            };
            if done != 0 {
                buffer.truncate((needed as usize).max(20));
                return Ok(buffer);
            }
            let error = io::Error::last_os_error();
            // ERROR_INSUFFICIENT_BUFFER
            if error.raw_os_error() != Some(122) || needed as usize <= buffer.len() {
                return Err(error);
            }
            buffer = vec![0; needed as usize];
        }
    }

    fn sid_of(name: &str) -> io::Result<Vec<u8>> {
        let name = wide(name);
        let mut bytes = vec![0u8; 68];
        let mut domain = vec![0u16; 256];
        let (mut size, mut length, mut kind) = (bytes.len() as u32, domain.len() as u32, 0);
        // SAFETY: both buffers have the sizes passed with them. 68 bytes are the longest SID.
        let done = unsafe {
            LookupAccountNameW(
                null(),
                name.as_ptr(),
                bytes.as_mut_ptr(),
                &mut size,
                domain.as_mut_ptr(),
                &mut length,
                &mut kind,
            )
        };
        if done == 0 {
            return Err(io::Error::last_os_error());
        }
        // SAFETY: the call above wrote a valid SID.
        bytes.truncate(unsafe { GetLengthSid(bytes.as_ptr().cast()) } as usize);
        Ok(bytes)
    }

    /// The groups Windows itself works out, nested ones of the domain included.
    fn all_groups(user: &[u8]) -> io::Result<Vec<Vec<u8>>> {
        const NO_AUDIT: u32 = 1;
        const GROUPS: u32 = 2;
        const ENABLED: u32 = 4;
        let mut manager: Handle = null_mut();
        let mut context: Handle = null_mut();
        // SAFETY: every pointer is valid for its call, and both handles are freed below.
        unsafe {
            if AuthzInitializeResourceManager(NO_AUDIT, null(), null(), null(), null(), &mut manager) == 0 {
                return Err(io::Error::last_os_error());
            }
            if AuthzInitializeContextFromSid(
                0,
                user.as_ptr().cast(),
                manager,
                null(),
                Luid { low: 0, high: 0 },
                null(),
                &mut context,
            ) == 0
            {
                let error = io::Error::last_os_error();
                AuthzFreeResourceManager(manager);
                return Err(error);
            }
        }
        let mut size = 0;
        // SAFETY: asks for the size only.
        unsafe { AuthzGetInformationFromContext(context, GROUPS, 0, &mut size, null_mut()) };
        // The answer starts with pointers: a buffer of u64 has their alignment.
        let mut buffer = vec![0u64; (size as usize).div_ceil(8).max(1)];
        // SAFETY: the buffer has at least `size` bytes.
        let done =
            unsafe { AuthzGetInformationFromContext(context, GROUPS, size, &mut size, buffer.as_mut_ptr().cast()) };
        let error = io::Error::last_os_error();
        let mut sids = Vec::new();
        if done != 0 {
            #[repr(C)]
            struct Group {
                sid: *const c_void,
                attributes: u32,
            }
            // SAFETY: TOKEN_GROUPS is a count, then an array of `Group` at the alignment of a pointer.
            // Its SIDs point into the same buffer.
            unsafe {
                let count = *buffer.as_ptr().cast::<u32>() as usize;
                let first = buffer
                    .as_ptr()
                    .cast::<u8>()
                    .add(size_of::<*const c_void>())
                    .cast::<Group>();
                for group in std::slice::from_raw_parts(first, count) {
                    if group.attributes & ENABLED != 0 {
                        let length = GetLengthSid(group.sid) as usize;
                        sids.push(std::slice::from_raw_parts(group.sid.cast::<u8>(), length).to_vec());
                    }
                }
            }
        }
        // SAFETY: both were created above and are used no more.
        unsafe {
            AuthzFreeContext(context);
            AuthzFreeResourceManager(manager);
        }
        if done == 0 {
            Err(error)
        } else {
            Ok(sids)
        }
    }

    /// The groups of this computer only, for when the domain does not answer.
    fn local_groups(user: &str) -> Vec<Vec<u8>> {
        const INDIRECT: u32 = 1;
        let name = wide(user);
        let mut buffer: *mut *const u16 = null_mut();
        let (mut read, mut total) = (0, 0);
        // SAFETY: the function allocates the buffer, which is freed below.
        let status = unsafe {
            NetUserGetLocalGroups(
                null(),
                name.as_ptr(),
                0,
                INDIRECT,
                &mut buffer,
                u32::MAX,
                &mut read,
                &mut total,
            )
        };
        let mut sids = Vec::new();
        if status == 0 && !buffer.is_null() {
            for at in 0..read as usize {
                // SAFETY: the buffer holds `read` pointers to texts that end with NUL.
                let name = unsafe {
                    let text = *buffer.add(at);
                    let length = (0..).take_while(|i| *text.add(*i) != 0).count();
                    String::from_utf16_lossy(std::slice::from_raw_parts(text, length))
                };
                sids.extend(sid_of(&name).ok());
            }
        }
        if !buffer.is_null() {
            // SAFETY: allocated by the call above.
            unsafe { NetApiBufferFree(buffer.cast()) };
        }
        sids
    }

    /// Find an account: `EXAMPLE\svc-deploy`, `svc-deploy@example.com` or a local name.
    pub fn lookup(name: &str) -> io::Result<Account> {
        let short = name.rsplit('\\').next().unwrap_or(name);
        // The domain in Bootstrap.ini can be the address of the server, which is no domain here.
        let (known, user) = sid_of(name)
            .map(|sid| (name, sid))
            .or_else(|_| sid_of(short).map(|sid| (short, sid)))
            .map_err(|error| {
                io::Error::new(
                    io::ErrorKind::NotFound,
                    format!("the account {name} is not known here: {error}"),
                )
            })?;
        let (groups, partial) = match all_groups(&user) {
            Ok(groups) => (groups, false),
            Err(_) => (local_groups(known), true),
        };
        let mut sids = vec![user];
        sids.extend(groups);
        // Everybody who signs in over the network is in these: Everyone, Network, Authenticated Users, Users.
        for text in ["S-1-1-0", "S-1-5-2", "S-1-5-11", "S-1-5-32-545"] {
            sids.extend(sid(text));
        }
        sids.sort();
        sids.dedup();
        Ok(Account {
            name: known.to_string(),
            sids,
            partial,
        })
    }

    /// Asks for one file after the other. Hundreds of thousands of files share a few access lists,
    /// so each list is judged once per thread.
    pub fn probe(account: &Account) -> impl Fn(&Path, bool) -> Access + Sync + '_ {
        // A thread can serve two checks one after the other: the number tells them apart.
        static CHECKS: AtomicU64 = AtomicU64::new(1);
        thread_local! {
            static KNOWN: RefCell<(u64, Judged)> = RefCell::default();
        }
        let check = CHECKS.fetch_add(1, Ordering::Relaxed);
        move |path, dir| {
            let wanted = needed(&path.to_string_lossy(), dir);
            let Ok(descriptor) = descriptor(path) else {
                return Access::Unknown;
            };
            KNOWN.with_borrow_mut(|(owner, known)| {
                if *owner != check {
                    known.clear();
                    *owner = check;
                }
                *known.entry((descriptor, wanted)).or_insert_with_key(|(descriptor, _)| {
                    match grants(descriptor, &account.sids, wanted) {
                        Some(true) => Access::Readable,
                        Some(false) => Access::Denied,
                        None => Access::Unknown,
                    }
                })
            })
        }
    }

    #[cfg(test)]
    mod tests {
        use super::super::super::testing::seed;
        use super::super::super::walk::walk;
        use super::super::super::Watch;
        use super::*;

        /// Rights of files in a folder of its own, set with icacls. Guest is an account every Windows
        /// has, by its SID: its name depends on the language.
        #[test]
        fn files_that_kept_other_rights_are_found() {
            let dir = tempfile::tempdir().unwrap();
            seed(
                dir.path(),
                &[
                    ("Applications/Good/setup.exe", ""),
                    ("Applications/Moved/setup.exe", ""),
                    ("Applications/Moved/sub/a.txt", ""),
                    ("Applications/Mixed/readme.txt", ""),
                    ("Applications/Mixed/kept.txt", ""),
                ],
            );
            let icacls = |path: &str, args: &[&str]| {
                let done = std::process::Command::new("icacls.exe")
                    .arg(dir.path().join(path))
                    .args(args)
                    .output()
                    .unwrap();
                assert!(done.status.success(), "{}", String::from_utf8_lossy(&done.stdout));
            };
            let everyone = "*S-1-1-0:(OI)(CI)RX";
            icacls(
                "",
                &["/inheritance:r", "/grant:r", "*S-1-3-4:(OI)(CI)F", "/grant", everyone],
            );
            icacls(
                "Applications/Moved",
                &["/inheritance:r", "/grant:r", "*S-1-3-4:(OI)(CI)F"],
            );
            icacls(
                "Applications/Mixed/kept.txt",
                &["/inheritance:r", "/grant:r", "*S-1-3-4:F"],
            );
            let account = Account {
                name: r"EXAMPLE\svc".into(),
                sids: vec![sid("S-1-1-0").unwrap()],
                partial: false,
            };
            let ask = probe(&account);
            let inventory = walk(dir.path(), &Watch::default(), Some(&ask)).unwrap();
            assert_eq!(
                inventory.get("Applications/Good/setup.exe").unwrap().access,
                Access::Readable
            );
            assert_eq!(inventory.get("Applications/Moved").unwrap().access, Access::Denied);
            let mut findings = Vec::new();
            let passes = |folder: &str| {
                let rights = descriptor(&dir.path().join(folder)).unwrap();
                inherits(&rights, &account.sids) == Some(true)
            };
            report(&inventory, r"D:\Deploy", &account, true, &passes, &mut findings);
            let found: Vec<_> = findings.iter().map(|f| (f.place.as_str(), f.fix.as_str())).collect();
            assert_eq!(
                found,
                [
                    (
                        r"Applications\Mixed",
                        r#"icacls "D:\Deploy\Applications\Mixed\*" /reset /C /Q"#
                    ),
                    (
                        r"Applications\Moved",
                        r#"icacls "D:\Deploy\Applications\Moved" /reset /T /C /Q"#
                    ),
                ]
            );
        }

        #[test]
        fn accounts_come_with_their_groups() {
            let me = std::env::var("USERNAME").unwrap();
            let account = lookup(&format!(r"NOT-A-DOMAIN\{me}")).unwrap();
            assert_eq!(account.name, me);
            assert!(account.sids.contains(&sid("S-1-5-11").unwrap()) && account.sids.len() > 4);
            let error = lookup("no-such-account-here").unwrap_err();
            assert!(error.to_string().contains("no-such-account-here"));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A self-relative descriptor with these entries: kind, flags, mask, SID.
    fn descriptor(entries: &[(u8, u8, u32, &str)]) -> Vec<u8> {
        let mut list = Vec::new();
        for (kind, flags, mask, who) in entries {
            let who = sid(who).unwrap();
            list.extend([*kind, *flags]);
            list.extend(((8 + who.len()) as u16).to_le_bytes());
            list.extend(mask.to_le_bytes());
            list.extend(who);
        }
        let mut bytes = vec![1, 0, 0x04, 0x80];
        bytes.extend([0; 12]);
        bytes.extend(20u32.to_le_bytes());
        bytes.extend([2, 0]);
        bytes.extend(((8 + list.len()) as u16).to_le_bytes());
        bytes.extend((entries.len() as u16).to_le_bytes());
        bytes.extend([0, 0]);
        bytes.extend(list);
        bytes
    }

    #[test]
    fn access_lists_are_judged_in_their_order() {
        let me = [sid("S-1-5-21-1-2-3-1001").unwrap(), sid("S-1-1-0").unwrap()];
        let judge = |entries: &[(u8, u8, u32, &str)], wanted| grants(&descriptor(entries), &me, wanted);
        assert_eq!(judge(&[(0, 0, FILE_READ, "S-1-1-0")], READ_DATA), Some(true));
        assert_eq!(judge(&[(0, 0, FILE_READ, "S-1-1-0")], READ_DATA | EXECUTE), Some(false));
        assert_eq!(judge(&[(0, 0, 1 << 28, "S-1-1-0")], READ_DATA | EXECUTE), Some(true));
        assert_eq!(judge(&[(0, 0, FILE_ALL, "S-1-5-32-544")], READ_DATA), Some(false));
        // Two entries together give what neither gives alone.
        assert_eq!(
            judge(
                &[(0, 0, READ_DATA, "S-1-1-0"), (0, 0, EXECUTE, "S-1-5-21-1-2-3-1001")],
                READ_DATA | EXECUTE
            ),
            Some(true)
        );
        assert_eq!(
            judge(&[(1, 0, READ_DATA, "S-1-1-0"), (0, 0, FILE_ALL, "S-1-1-0")], READ_DATA),
            Some(false)
        );
        // A deny entry for another account, one that only children get, and an empty list.
        assert_eq!(
            judge(
                &[(1, 0, FILE_ALL, "S-1-5-21-1-2-3-1002"), (0, 0, FILE_READ, "S-1-1-0")],
                READ_DATA
            ),
            Some(true)
        );
        assert_eq!(judge(&[(0, INHERIT_ONLY, FILE_ALL, "S-1-1-0")], READ_DATA), Some(false));
        assert_eq!(judge(&[], READ_DATA), Some(false));
        // No list at all, and a damaged one.
        assert_eq!(
            grants(&[1, 0, 0, 0x80, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0], &me, 1),
            Some(true)
        );
        assert_eq!(grants(&[1, 0, 4], &me, 1), None);
        assert_eq!(sid("S-1-1-0").unwrap(), [1, 1, 0, 0, 0, 0, 0, 1, 0, 0, 0, 0]);
        assert_eq!(sid("nonsense"), None);
        let inherited = descriptor(&[(0, 0x0b, FILE_READ, "S-1-1-0")]);
        assert_eq!(inherits(&inherited, &me), Some(true));
        assert_eq!(inherits(&descriptor(&[(0, 0, FILE_READ, "S-1-1-0")]), &me), Some(false));
    }

    #[test]
    fn many_files_become_a_few_folders() {
        let entry = |path: String, dir: bool, access: Access| Entry {
            path,
            size: 1,
            modified: 0,
            dir,
            access,
        };
        let mut entries = vec![
            entry("Applications/A".into(), true, Access::Denied),
            entry("Applications/A/x.txt".into(), false, Access::Denied),
            entry("Applications/A/s".into(), true, Access::Denied),
            entry("loose.txt".into(), false, Access::Denied),
        ];
        for i in 0..9 {
            entries.push(entry(
                format!("DriverPacks/Lenovo/21CB/d{i}/a.inf"),
                false,
                Access::Denied,
            ));
        }
        entries.push(entry("Applications/B/x.txt".into(), false, Access::Unknown));
        let mut inventory = Inventory::default();
        inventory.entries = entries;
        let account = Account {
            name: "svc".into(),
            sids: vec![],
            partial: true,
        };
        let mut findings = Vec::new();
        report(&inventory, "/srv/deploy/", &account, true, &|_| false, &mut findings);
        let found: Vec<_> = findings.iter().map(|f| (f.id, f.place.as_str())).collect();
        assert_eq!(
            found,
            [
                ("rights-read", "/srv/deploy"),
                ("rights-read", r"Applications\A"),
                ("rights-read", r"DriverPacks\Lenovo\21CB"),
                ("rights-hidden", "/srv/deploy"),
                ("rights-groups", "/srv/deploy"),
            ]
        );
        assert!(findings[2].message.contains("9 file(s) below this folder"));
        assert_eq!(
            findings[1].fix,
            r#"icacls "/srv/deploy/Applications/A" /grant "svc:(OI)(CI)RX" /T /C /Q"#
        );
        findings.clear();
        report(&inventory, "/srv/deploy/", &account, false, &|_| false, &mut findings);
        let found: Vec<_> = findings.iter().map(|f| f.id).collect();
        assert_eq!(found, ["rights-share", "rights-hidden", "rights-groups"]);
    }
}
