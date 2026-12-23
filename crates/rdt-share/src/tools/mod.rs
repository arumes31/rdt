//! Tools that look after a whole share: check, doctor, storage report, cleanup, backup and the
//! import of an MDT share. The command line and the console both call them.

pub mod archive;
pub mod backup;
pub mod cases;
pub mod catalog;
pub mod check;
pub mod doctor;
pub mod lint;
pub mod mdt;
pub mod mdt_copy;
mod mdt_rules;
mod references;
pub mod restore;
pub mod rights;
mod rules;
mod steps;
pub mod storage;
mod texts;
pub mod walk;
mod wim;

use crate::passwords::{filter, Changes, Store};
use serde::{Deserialize, Serialize};
use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Mutex, PoisonError};
use std::time::{SystemTime, UNIX_EPOCH};

/// How bad a finding is. The order is the order in a report.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Severity {
    Error,
    Warn,
    Info,
}

/// One thing a check found.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Serialize)]
pub struct Finding {
    pub severity: Severity,
    /// What kind of problem, for filters and scripts.
    pub id: &'static str,
    /// The file, folder or record of the share.
    pub place: String,
    pub message: String,
    /// What to do, or the exact command.
    pub fix: String,
}

impl Finding {
    pub fn new(severity: Severity, id: &'static str, place: impl Into<String>, message: impl Into<String>) -> Self {
        Finding {
            severity,
            id,
            place: place.into(),
            message: message.into(),
            fix: String::new(),
        }
    }

    pub fn error(id: &'static str, place: impl Into<String>, message: impl Into<String>) -> Self {
        Self::new(Severity::Error, id, place, message)
    }

    pub fn warn(id: &'static str, place: impl Into<String>, message: impl Into<String>) -> Self {
        Self::new(Severity::Warn, id, place, message)
    }

    pub fn fix(mut self, fix: impl Into<String>) -> Self {
        self.fix = fix.into();
        self
    }
}

/// How many findings of a severity there are.
pub fn count(findings: &[Finding], severity: Severity) -> usize {
    findings.iter().filter(|f| f.severity == severity).count()
}

/// Progress of a long job, and the wish to stop it. The console asks for it while the job runs.
#[derive(Default)]
pub struct Watch {
    cancelled: AtomicBool,
    done: AtomicU64,
    total: AtomicU64,
    step: Mutex<String>,
}

/// `total` is 0 while nobody knows how much there is.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
pub struct Progress {
    pub step: String,
    pub done: u64,
    pub total: u64,
}

impl Watch {
    pub fn begin(&self, step: &str, total: u64) {
        *self.step.lock().unwrap_or_else(PoisonError::into_inner) = step.to_string();
        self.done.store(0, Ordering::Relaxed);
        self.total.store(total, Ordering::Relaxed);
    }

    pub fn add(&self, amount: u64) {
        self.done.fetch_add(amount, Ordering::Relaxed);
    }

    pub fn cancel(&self) {
        self.cancelled.store(true, Ordering::Relaxed);
    }

    /// Fails once somebody cancelled the job, or pressed Ctrl+C on the command line.
    pub fn check(&self) -> io::Result<()> {
        if self.cancelled.load(Ordering::Relaxed) {
            return Err(io::Error::new(io::ErrorKind::Interrupted, "cancelled"));
        }
        crate::progress::check()
    }

    pub fn progress(&self) -> Progress {
        Progress {
            step: self.step.lock().unwrap_or_else(PoisonError::into_inner).clone(),
            done: self.done.load(Ordering::Relaxed),
            total: self.total.load(Ordering::Relaxed),
        }
    }
}

pub(crate) fn invalid(message: impl Into<String>) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidInput, message.into())
}

pub(crate) fn named(path: &Path, error: io::Error) -> io::Error {
    io::Error::new(error.kind(), format!("{}: {error}", display(path)))
}

pub fn now() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |d| d.as_secs())
}

/// `20261223-184500` in UTC: sorts by time and works as a file name.
pub fn stamp(seconds: u64) -> String {
    let (days, rest) = ((seconds / 86400) as i64, seconds % 86400);
    // Days to a date in the Gregorian calendar, with years that begin in March.
    let shifted = days + 719_468;
    let era = shifted.div_euclid(146_097);
    let day_of_era = shifted.rem_euclid(146_097);
    let year_of_era = (day_of_era - day_of_era / 1460 + day_of_era / 36_524 - day_of_era / 146_096) / 365;
    let day_of_year = day_of_era - (365 * year_of_era + year_of_era / 4 - year_of_era / 100);
    let part = (5 * day_of_year + 2) / 153;
    let day = day_of_year - (153 * part + 2) / 5 + 1;
    let month = if part < 10 { part + 3 } else { part - 9 };
    let year = year_of_era + era * 400 + i64::from(month <= 2);
    format!(
        "{year:04}{month:02}{day:02}-{:02}{:02}{:02}",
        rest / 3600,
        rest / 60 % 60,
        rest % 60
    )
}

pub fn size_text(bytes: u64) -> String {
    match bytes {
        b if b >= 1 << 30 => format!("{:.1} GB", b as f64 / (1u64 << 30) as f64),
        b if b >= 1 << 20 => format!("{:.1} MB", b as f64 / (1u64 << 20) as f64),
        b => format!("{:.1} KB", b as f64 / 1024.0),
    }
}

/// A path below the share as catalogs write it (`.\Applications\7-Zip`), with `/` and without the
/// dot. `None` when it is empty, absolute or leaves the share.
pub(crate) fn relative(raw: &str) -> Option<String> {
    let unified = raw.trim().replace('\\', "/");
    if unified.starts_with('/') || unified.contains(':') || unified.contains('\0') {
        return None;
    }
    let mut parts = Vec::new();
    for part in unified.split('/') {
        match part.trim_end_matches(['.', ' ']) {
            "" if part.is_empty() || part == "." => {}
            "" => return None,
            // Windows drops trailing dots and spaces: such a name could mean another file there.
            name if name.len() != part.len() => return None,
            name => parts.push(name),
        }
    }
    (!parts.is_empty()).then(|| parts.join("/"))
}

/// `/` as people on Windows write it.
pub(crate) fn shown(path: &str) -> String {
    path.replace('/', "\\")
}

/// Write files of a share. With passwords on request, theirs go to the store and never into a file.
pub(crate) fn write_files(
    share: &Path,
    store: Option<Store>,
    changes: Changes,
    write: impl FnOnce(&Changes) -> io::Result<()>,
) -> io::Result<()> {
    let Some(mut store) = store else {
        return write(&changes);
    };
    // The store says what is wrong with a file, but not with which.
    for (path, bytes) in &changes {
        let name = path
            .strip_prefix(share)
            .unwrap_or(path)
            .to_string_lossy()
            .replace('\\', "/");
        filter(&name, bytes.clone().unwrap_or_default()).map_err(|e| named(path, e))?;
    }
    let kept = store.keep(changes)?;
    if store.changed {
        store.publish(|| write(&kept))
    } else {
        write(&kept)
    }
}

/// Where a path leads, also when its last parts do not exist yet.
pub(crate) fn resolved(path: &Path) -> io::Result<PathBuf> {
    let path = std::path::absolute(path)?;
    let mut missing = Vec::new();
    let mut at = path.as_path();
    loop {
        match fs::canonicalize(at) {
            Ok(mut found) => {
                found.extend(missing.iter().rev());
                return Ok(found);
            }
            Err(error) if error.kind() == io::ErrorKind::NotFound => {
                // A `..` behind a folder that does not exist leads nowhere.
                let (Some(name), Some(parent)) = (at.file_name(), at.parent()) else {
                    return Err(named(&path, error));
                };
                missing.push(name.to_os_string());
                at = parent;
            }
            Err(error) => return Err(named(at, error)),
        }
    }
}

/// Without the `\\?\` that a canonical Windows path starts with.
pub fn display(path: &Path) -> String {
    let text = path.display().to_string();
    match text.strip_prefix(r"\\?\UNC\") {
        Some(rest) => format!(r"\\{rest}"),
        None => text.strip_prefix(r"\\?\").unwrap_or(&text).to_string(),
    }
}

/// The folder a tool works on. Canonical, so that paths longer than 260 characters work on Windows.
pub fn share_root(path: &Path) -> io::Result<PathBuf> {
    let root = fs::canonicalize(path).map_err(|e| named(path, e))?;
    if !root.join("Control").is_dir() {
        return Err(io::Error::new(
            io::ErrorKind::NotFound,
            format!("{} has no Control folder: it is not a deployment share", display(&root)),
        ));
    }
    Ok(root)
}

/// Let only administrators, SYSTEM and the owner open a file: it holds passwords.
pub(crate) fn restrict(path: &Path) -> io::Result<()> {
    #[cfg(windows)]
    {
        let done = std::process::Command::new("icacls.exe")
            .arg(display(path))
            .args(["/inheritance:r", "/grant:r"])
            .args(["*S-1-5-18:F", "*S-1-5-32-544:F", "*S-1-3-4:F"])
            .output()?;
        if !done.status.success() {
            return Err(io::Error::other(format!(
                "cannot restrict the permissions of {}",
                display(path)
            )));
        }
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(path, fs::Permissions::from_mode(0o600))?;
    }
    Ok(())
}

pub(crate) fn hex(bytes: &[u8]) -> String {
    use std::fmt::Write;
    bytes.iter().fold(String::new(), |mut out, byte| {
        let _ = write!(out, "{byte:02x}");
        out
    })
}

/// For `--json`.
pub fn to_json(value: &impl Serialize) -> io::Result<String> {
    serde_json::to_string_pretty(value).map_err(io::Error::other)
}

/// Copy `from` to `to` in pieces, telling `watch` and stopping when asked. Returns size and SHA-256.
pub(crate) fn pump(from: &mut dyn io::Read, to: &mut dyn io::Write, watch: &Watch) -> io::Result<(u64, String)> {
    let mut hash = ring::digest::Context::new(&ring::digest::SHA256);
    let mut buffer = vec![0; 1024 * 1024];
    let mut size = 0;
    loop {
        watch.check()?;
        let count = from.read(&mut buffer)?;
        if count == 0 {
            return Ok((size, hex(hash.finish().as_ref())));
        }
        to.write_all(&buffer[..count])?;
        hash.update(&buffer[..count]);
        size += count as u64;
        watch.add(count as u64);
    }
}

#[cfg(test)]
pub(crate) mod testing {
    use std::fs;
    use std::path::Path;

    /// Write files below `root`, creating their folders.
    pub fn seed(root: &Path, files: &[(&str, &str)]) {
        for (path, text) in files {
            let path = root.join(path);
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            fs::write(path, text).unwrap();
        }
    }

    /// Turn an empty file into a reparse point of a kind nobody knows, which is no link.
    #[cfg(windows)]
    pub fn reparse(path: &Path) {
        use std::os::windows::io::AsRawHandle;
        #[link(name = "kernel32")]
        extern "system" {
            fn DeviceIoControl(
                file: *mut std::ffi::c_void,
                code: u32,
                input: *const u8,
                input_size: u32,
                output: *mut u8,
                output_size: u32,
                returned: *mut u32,
                overlapped: *mut std::ffi::c_void,
            ) -> i32;
        }
        const SET_REPARSE_POINT: u32 = 0x0009_00a4;
        // Tag, length of the data, reserved, a GUID, and four bytes of data.
        let mut data = 0x42u32.to_le_bytes().to_vec();
        data.extend([4, 0, 0, 0]);
        data.extend([7; 16]);
        data.extend([0; 4]);
        let file = fs::File::options().write(true).open(path).unwrap();
        let mut returned = 0;
        // SAFETY: the handle stays open for the call, and both pointers are valid with their sizes.
        let done = unsafe {
            DeviceIoControl(
                file.as_raw_handle().cast(),
                SET_REPARSE_POINT,
                data.as_ptr(),
                data.len() as u32,
                std::ptr::null_mut(),
                0,
                &mut returned,
                std::ptr::null_mut(),
            )
        };
        assert!(done != 0, "{}", std::io::Error::last_os_error());
    }

    pub const APP: &str = "{11111111-1111-1111-1111-111111111111}";
    pub const OTHER_APP: &str = "{22222222-2222-2222-2222-222222222222}";
    pub const IMAGE: &str = "{33333333-3333-3333-3333-333333333333}";

    /// A small share without a fault, apart from its image, which is no WIM.
    pub fn share(root: &Path) {
        let apps = format!(
            r#"<applications><application guid="{APP}" enable="True"><Name>Tool</Name><ShortName>Tool</ShortName><Source>.\Applications\Tool</Source><CommandLine>setup.exe /s</CommandLine><WorkingDirectory>.\Applications\Tool</WorkingDirectory></application><application guid="{OTHER_APP}" enable="True"><Name>Customer</Name><Dependency>{APP}</Dependency></application></applications>"#
        );
        let systems = format!(
            r#"<oss><os guid="{IMAGE}" enable="True"><Name>Windows</Name><Source>.\Operating Systems\W11</Source><ImageFile>.\Operating Systems\W11\install.wim</ImageFile><ImageIndex>1</ImageIndex></os></oss>"#
        );
        seed(
            root,
            &[
                ("Control/Applications.xml", &apps),
                ("Control/OperatingSystems.xml", &systems),
                (
                    "Control/TaskSequences.xml",
                    r#"<tss><ts guid="{4}" enable="True"><Name>Windows 11</Name><ID>W11</ID></ts></tss>"#,
                ),
                ("Control/W11/TS.xml", &sequence("")),
                (
                    "Control/CustomSettings.ini",
                    "[Settings]\r\nPriority=Make,Default\r\n[LENOVO]\r\nTaskSequenceID=W11\r\n[Default]\r\nJoinWorkgroup=LAB\r\n",
                ),
                (
                    "Control/Bootstrap.ini",
                    "[Settings]\r\nPriority=Default\r\n[Default]\r\nDeployRoot=\\\\deploy01\\Deploy$\r\nUserID=svc\r\nUserDomain=EXAMPLE\r\n",
                ),
                ("Applications/Tool/setup.exe", "MZ"),
                ("Operating Systems/W11/install.wim", "image"),
                ("Scripts/Custom.ps1", "Write-Output 1"),
            ],
        );
    }

    /// Partition, configure, apply, drivers, restart, applications, then `more`.
    pub fn sequence(more: &str) -> String {
        format!(
            r#"<sequence version="3.00" name="Windows 11"><step type="SMS_TaskSequence_PartitionDiskAction" name="Disk"/><step name="Configure"><action>cscript.exe "%SCRIPTROOT%\ZTIConfigure.wsf"</action></step><step type="BDD_InstallOS" name="Image"><defaultVarList><variable name="OSGUID">{IMAGE}</variable></defaultVarList></step><step type="BDD_InjectDrivers" name="Drivers"/><step type="SMS_TaskSequence_RebootAction" name="Restart"/><step type="BDD_InstallApplication" name="Tool"><defaultVarList><variable name="ApplicationGUID">{APP}</variable></defaultVarList></step>{more}</sequence>"#
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn times_sizes_and_paths_read_well() {
        assert_eq!(stamp(0), "19700101-000000");
        assert_eq!(stamp(951_782_399), "20000228-235959");
        assert_eq!(stamp(951_782_400), "20000229-000000");
        assert_eq!(stamp(1_798_049_700), "20261223-181500");
        assert_eq!(size_text(1536), "1.5 KB");
        assert_eq!(size_text(5 << 30), "5.0 GB");
        assert_eq!(
            relative(r".\Applications\7-Zip\").as_deref(),
            Some("Applications/7-Zip")
        );
        for bad in ["", ".", r"\\srv\x", r"C:\x", r"a\..\b", "/etc", "a/b.", "a /b"] {
            assert_eq!(relative(bad), None, "{bad:?}");
        }
        assert_eq!(display(Path::new(r"\\?\UNC\deploy01\Deploy$")), r"\\deploy01\Deploy$");
    }

    #[test]
    fn a_cancelled_job_stops_at_its_next_check() {
        let watch = Watch::default();
        watch.begin("Reading", 10);
        watch.add(4);
        assert!(watch.check().is_ok());
        assert_eq!(
            watch.progress(),
            Progress {
                step: "Reading".into(),
                done: 4,
                total: 10
            }
        );
        watch.cancel();
        assert_eq!(watch.check().unwrap_err().kind(), io::ErrorKind::Interrupted);
        let copied = pump(&mut &b"abc"[..], &mut Vec::new(), &watch);
        assert!(copied.is_err());
    }
}
