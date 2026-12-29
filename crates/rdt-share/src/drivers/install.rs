//! Loads a catalog or a pack, unpacks it in a work folder with a short path and publishes it in the share.
//!
//! The longest file of a pack can pass 259 characters in the share. The vendors' extractors, expand.exe
//! and folders mounted into Docker stop there, so everything is unpacked close to the root of a drive
//! and copied from there. Rust's file functions have no such limit.

use std::fs::{self, File};
use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime};

use super::payloads::{check_payloads, link_driver_payload, prune_payloads};
use super::tools::{interrupted, Host};
use super::unpack::{methods, nothing, unpack, Format, Method};
use super::{pack_dir, valid_https_url, valid_sha256, DriverPack, Options, Vendor};
use crate::boot::Invocation;
use crate::mutation::ShareLock;

/// Result of [`super::fetch`].
#[derive(Debug)]
pub struct Fetched {
    pub pack: DriverPack,
    pub dest: PathBuf,
    /// What unpacked it.
    pub unpacked: String,
    pub warnings: Vec<String>,
}

const WORKSHOP: &str = "rdt-dp-";
const STAGE: &str = ".rdt-pack-";
/// What a killed run left behind goes after this time. No run takes that long.
const ABANDONED: Duration = Duration::from_secs(2 * 24 * 60 * 60);
/// `MAX_PATH` without its closing zero: DISM and pnputil read nothing longer.
const MAX_PATH: usize = 259;

/// The folder a file is loaded into and unpacked in, at the root of the drive of `work` on Windows.
/// Only the account of this process and administrators may write there: programs start from it.
fn workshop(work: &Path, host: &dyn Host) -> io::Result<tempfile::TempDir> {
    let make = |parent: &Path| tempfile::Builder::new().prefix(WORKSHOP).tempdir_in(parent);
    if let Some(root) = host.drive_root(work) {
        sweep(&root, WORKSHOP);
        let short = make(&root).and_then(|dir| {
            host.run(&private(dir.path()))?;
            if fs::read_dir(dir.path())?.next().is_some() {
                return Err(io::Error::other("somebody else wrote into the new folder"));
            }
            Ok(dir)
        });
        match short {
            Ok(dir) => return Ok(dir),
            Err(error) if error.kind() == io::ErrorKind::Interrupted => return Err(error),
            Err(error) => host.say(&format!(
                "using {} for unpacking, a folder on {} is not possible: {error}",
                work.display(),
                root.display()
            )),
        }
    }
    make(work)
}

/// A new folder at the root of a drive is open to every signed-in user: take that away.
fn private(dir: &Path) -> Invocation {
    let mut args = vec![dir.display().to_string(), "/inheritance:r".into(), "/grant:r".into()];
    let mut who = vec!["*S-1-5-18".to_string(), "*S-1-5-32-544".to_string()];
    if let (Ok(domain), Ok(user)) = (std::env::var("USERDOMAIN"), std::env::var("USERNAME")) {
        // The name of the computer stands for the system account.
        if !user.ends_with('$') && !user.is_empty() {
            who.push(format!("{domain}\\{user}"));
        }
    }
    args.extend(who.into_iter().map(|name| format!("{name}:(OI)(CI)F")));
    Invocation {
        program: "icacls.exe".into(),
        args,
    }
}

/// Remove what killed runs left in `parent`.
fn sweep(parent: &Path, prefix: &str) {
    for entry in fs::read_dir(parent).into_iter().flatten().flatten() {
        let name = entry.file_name();
        let random = name.to_str().and_then(|name| name.strip_prefix(prefix));
        let ours = random.is_some_and(|rest| rest.len() == 6 && rest.bytes().all(|b| b.is_ascii_alphanumeric()));
        let old = fs::symlink_metadata(entry.path()).is_ok_and(|meta| {
            meta.is_dir()
                && !crate::mutation::is_link(&meta)
                && meta
                    .modified()
                    .is_ok_and(|time| SystemTime::now().duration_since(time).is_ok_and(|age| age > ABANDONED))
        });
        if ours && old {
            let _ = remove_tree(&entry.path());
        }
    }
}

/// Unpack `file` into `out` with the first way that works; `check` looks at the result of each.
fn unpack_any(
    vendor: Vendor,
    format: Format,
    file: &Path,
    out: &Path,
    options: &Options,
    host: &dyn Host,
    check: &dyn Fn(&Path) -> io::Result<()>,
) -> io::Result<String> {
    let mut errors = Vec::new();
    for method in methods(format, options.unpack, host) {
        if method == Method::Docker && !host.docker() {
            continue;
        }
        let name = method.name(vendor);
        if out.try_exists()? {
            remove_tree(out)?;
        }
        fs::create_dir(out)?;
        match unpack(&method, vendor, format, file, out, host).and_then(|()| check(out)) {
            Ok(()) => return Ok(name),
            Err(error) if error.kind() == io::ErrorKind::Interrupted => return Err(error),
            Err(error) => {
                host.say(&format!("unpacking with {name} failed: {error}"));
                errors.push(format!("{name}: {error}"));
            }
        }
    }
    if errors.is_empty() {
        return Err(nothing(format, options.unpack));
    }
    Err(io::Error::other(format!("cannot unpack it. {}", errors.join("; "))))
}

/// The vendor's catalog XML: a local copy when the options name one, else downloaded.
pub(super) fn load_catalog(vendor: Vendor, work: &Path, options: &Options, host: &dyn Host) -> io::Result<String> {
    if let Some(path) = options.local_catalog(vendor) {
        return crate::settings::read_text(path);
    }
    host.say(&format!("reading the catalog of {}", vendor.make()));
    let (url, file, xml) = vendor.catalog();
    let folder = tempfile::Builder::new().prefix("rdt-catalog-").tempdir_in(work)?;
    let mut path = folder.path().join(file);
    host.download(url, Some(vendor.hosts()), &path)?;
    if Format::of(vendor, url) == Format::Cab {
        let out = folder.path().join("x");
        let one = |out: &Path| find_xml(out, xml).map(drop);
        unpack_any(vendor, Format::Cab, &path, &out, options, host, &one)?;
        path = find_xml(&out, xml)?;
    }
    let text = crate::settings::read_text(&path)?;
    if let Some(folder) = &options.keep_catalogs {
        crate::mutation::write_atomic(&folder.join(format!("{}.xml", vendor.make())), text.as_bytes())?;
    }
    Ok(text)
}

/// The catalog in the unpacked cab. expand.exe names the only file of a cab after the cab.
fn find_xml(dir: &Path, name: &str) -> io::Result<PathBuf> {
    let files: Vec<PathBuf> = fs::read_dir(dir)?.flatten().map(|entry| entry.path()).collect();
    let named = files
        .iter()
        .find(|path| path.file_name().is_some_and(|found| found.eq_ignore_ascii_case(name)));
    match (named, files.as_slice()) {
        (Some(path), _) | (None, [path]) => Ok(path.clone()),
        _ => Err(io::Error::other(format!("the catalog holds no {name}"))),
    }
}

/// A file of an unpacked pack: its path in the pack and its hash.
struct Copied {
    path: PathBuf,
    hash: String,
    bytes: u64,
}

/// Copy the unpacked files into `stage`, hashing them on the way. Never moved: a moved file keeps the
/// access rights of the work folder, and the PCs could not read it.
fn bring(from: &Path, stage: &Path, host: &dyn Host) -> io::Result<Vec<Copied>> {
    let mut copied = Vec::new();
    let mut folders = vec![PathBuf::new()];
    let mut buffer = vec![0; 256 * 1024];
    while let Some(folder) = folders.pop() {
        for entry in fs::read_dir(from.join(&folder))? {
            let entry = entry?;
            let path = folder.join(entry.file_name());
            let meta = fs::symlink_metadata(entry.path())?;
            if crate::mutation::is_link(&meta) {
                return Err(io::Error::other("unexpected link in driver pack"));
            }
            if meta.is_dir() {
                fs::create_dir(stage.join(&path))?;
                folders.push(path);
                continue;
            }
            if host.cancelled() {
                return Err(interrupted());
            }
            let mut input = File::open(entry.path())?;
            let mut output = File::create(stage.join(&path))?;
            let mut hash = ring::digest::Context::new(&ring::digest::SHA256);
            let mut bytes = 0;
            loop {
                let count = input.read(&mut buffer)?;
                if count == 0 {
                    break;
                }
                hash.update(&buffer[..count]);
                output.write_all(&buffer[..count])?;
                bytes += count as u64;
            }
            if let Ok(time) = meta.modified() {
                let _ = output.set_modified(time);
            }
            let hash = hash
                .finish()
                .as_ref()
                .iter()
                .map(|byte| format!("{byte:02x}"))
                .collect();
            copied.push(Copied { path, hash, bytes });
        }
    }
    Ok(copied)
}

/// A pack without a driver, such as a self-extractor that 7-Zip took apart as a program, is none.
fn has_inf(dir: &Path) -> io::Result<()> {
    let mut folders = vec![dir.to_path_buf()];
    while let Some(folder) = folders.pop() {
        for entry in fs::read_dir(folder)? {
            let path = entry?.path();
            let meta = fs::symlink_metadata(&path)?;
            if meta.is_dir() && !crate::mutation::is_link(&meta) {
                folders.push(path);
            } else if meta.len() > 0 && path.extension().is_some_and(|ext| ext.eq_ignore_ascii_case("inf")) {
                return Ok(());
            }
        }
    }
    Err(io::Error::other("driver pack contains no nonempty INF"))
}

/// Where PCs find the share: every `DeployRoot` of Bootstrap.ini, and the folder itself on Windows.
fn roots(share: &Path, host: &dyn Host) -> Vec<String> {
    let rules = crate::settings::read_text(&share.join("Control").join("Bootstrap.ini")).unwrap_or_default();
    let mut roots: Vec<String> = rules
        .lines()
        .filter_map(|line| line.split_once('='))
        .filter(|(key, value)| key.trim().eq_ignore_ascii_case("DeployRoot") && !value.contains('%'))
        .map(|(_, value)| value.trim().trim_end_matches('\\').to_string())
        .filter(|root| !root.is_empty())
        .collect();
    if host.windows() {
        let root = std::path::absolute(share).unwrap_or_else(|_| share.to_path_buf());
        roots.push(root.display().to_string());
    }
    if roots.is_empty() {
        roots.push(r"\\deploy.example.com\Deployment$".into());
    }
    roots
}

/// A warning for the files whose path in the share is too long for the programs that install drivers.
fn long_paths(roots: &[String], folder: &str, files: &[Copied]) -> Option<String> {
    let units = |text: &str| text.encode_utf16().count();
    let root = roots.iter().max_by_key(|root| units(root))?;
    let front = format!("{root}\\{folder}\\");
    let mut long: Vec<(usize, String)> = files
        .iter()
        .map(|file| file.path.display().to_string().replace('/', "\\"))
        .map(|path| (units(&front) + units(&path), path))
        .filter(|(length, _)| *length > MAX_PATH)
        .collect();
    long.sort_by_key(|(length, _)| std::cmp::Reverse(*length));
    let (length, longest) = long.first()?;
    Some(format!(
        "{} of {} files have a path over {MAX_PATH} characters below {root}. DISM and pnputil cannot read them, so \
their drivers are not installed. A shorter share name helps. The longest has {length}: {longest}",
        long.len(),
        files.len()
    ))
}

/// The share lock, without waiting for ever after a cancel.
pub(super) fn lock(share: &Path, host: &dyn Host) -> io::Result<ShareLock> {
    let mut told = false;
    loop {
        match ShareLock::acquire_within(share, Duration::from_secs(2)) {
            Err(error) if error.kind() == io::ErrorKind::TimedOut => {
                if host.cancelled() {
                    return Err(interrupted());
                }
                if !told {
                    host.say("waiting for another rdt command to release the share lock");
                    told = true;
                }
            }
            done => return done,
        }
    }
}

/// Unpack `pack` into `DriverPacks\<Make>\<key>` and record it in `DriverPack.txt`.
pub(super) fn install(
    vendor: Vendor,
    share: &Path,
    work: &Path,
    key: &str,
    pack: DriverPack,
    options: &Options,
    host: &dyn Host,
) -> io::Result<Fetched> {
    if !valid_https_url(&pack.url) {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            format!("refusing non-HTTPS or invalid driver pack URL '{}'", pack.url),
        ));
    }
    if !valid_sha256(&pack.sha256) {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            format!("refusing invalid SHA-256 '{}' for {}", pack.sha256, pack.url),
        ));
    }
    let make = vendor.make();
    let dest = pack_dir(share, make, key)?;
    let parent = dest.parent().unwrap();
    let previous = parent.join(format!(".rdt-pack-previous-{}", key.to_ascii_uppercase()));
    let plain = || {
        [&previous, &dest]
            .into_iter()
            .try_for_each(|path| crate::mutation::ensure_plain(share, path.strip_prefix(share).unwrap()))
    };
    plain()?;
    fs::create_dir_all(parent)?;
    sweep(parent, STAGE);

    // Everything slow happens outside ShareLock, so it does not block the web UI or media.
    let workshop = workshop(work, host)?;
    let format = Format::of(vendor, &pack.url);
    // Not only a name: Windows starts nothing without .exe, and expand.exe wants a .cab.
    let file = workshop
        .path()
        .join(if format == Format::Cab { "pack.cab" } else { "pack.exe" });
    host.say(&format!("{make} {key}: downloading {}", pack.url));
    // A local copy of the catalog can point to a server of the owner.
    let hosts = options.local_catalog(vendor).is_none().then(|| vendor.hosts());
    host.download(&pack.url, hosts, &file)?;
    let found = super::payloads::payload_hash(&file)?;
    if found != pack.sha256 {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            format!(
                "the download does not match the catalog: SHA-256 {found} instead of {}. Try again later",
                pack.sha256
            ),
        ));
    }
    let size = fs::metadata(&file)?.len();
    let out = workshop.path().join("x");
    let unpacked = unpack_any(vendor, format, &file, &out, options, host, &has_inf)?;
    host.say(&format!(
        "{make} {key}: unpacked with {unpacked}, copying into the share"
    ));
    let _ = fs::remove_file(&file);

    let stage = tempfile::Builder::new().prefix(STAGE).tempdir_in(parent)?;
    let files = bring(&out, stage.path(), host)?;
    let folder = format!("DriverPacks\\{make}\\{}", key.to_ascii_uppercase());
    let warnings: Vec<String> = long_paths(&roots(share, host), &folder, &files).into_iter().collect();
    let mut marker = format!(
        "Model={}\r\nOS={}\r\nRelease={}\r\nDate={}\r\nUrl={}\r\nSHA256={}\r\nDownload={size}\r\nFiles={}\r\nBytes={}\r\nUnpacked={unpacked}\r\n",
        pack.model,
        pack.os,
        pack.release,
        pack.date,
        pack.url,
        pack.sha256,
        files.len(),
        files.iter().map(|file| file.bytes).sum::<u64>(),
    );
    for warning in &warnings {
        host.say(&format!("{make} {key}: warning: {warning}"));
        marker.push_str(&format!("Warning={warning}\r\n"));
    }
    crate::mutation::write_atomic(&stage.path().join("DriverPack.txt"), marker.as_bytes())?;
    let checked = check_payloads(share, files.iter().map(|file| &file.hash));
    // Lock around pool publication and the final directory swap.
    let locked = lock(share, host)?;
    for file in files {
        let own = file
            .path
            .file_name()
            .is_some_and(|name| name.eq_ignore_ascii_case("DriverPack.txt"));
        if !own {
            link_driver_payload(share, &stage.path().join(&file.path), &file.hash, &checked)?;
        }
    }
    plain()?;
    if previous.try_exists()? && !dest.try_exists()? {
        fs::rename(&previous, &dest)?;
    }
    let replacing = dest.try_exists()?;
    if replacing {
        if previous.try_exists()? {
            remove_tree(&previous)?;
        }
        fs::rename(&dest, &previous).map_err(in_use)?;
    }
    if let Err(error) = fs::rename(stage.path(), &dest) {
        if replacing {
            fs::rename(&previous, &dest).map_err(|rollback| {
                io::Error::other(format!("{error}, restoring {} failed: {rollback}", previous.display()))
            })?;
        }
        return Err(error);
    }
    let _ = stage.keep();
    // The new pack is in place. Deleting thousands of old files must not keep others from saving.
    drop(locked);
    if replacing {
        if let Err(error) = remove_tree(&previous) {
            host.say(&format!(
                "warning: could not remove old driver pack {}: {error}",
                previous.display()
            ));
        }
        prune_payloads(share, || lock(share, host));
    }
    crate::progress::checkpoint(&dest);
    Ok(Fetched {
        pack,
        dest,
        unpacked,
        warnings,
    })
}

/// Take a model's pack away. The caller holds the share lock, and deletes the returned folder without it: [`clear_away`].
pub(super) fn remove(share: &Path, vendor: Vendor, key: &str) -> io::Result<PathBuf> {
    remove_folder(share, &pack_dir(share, vendor.make(), key)?)
}

pub(super) fn remove_folder(share: &Path, dest: &Path) -> io::Result<PathBuf> {
    let relative = dest
        .strip_prefix(share)
        .ok()
        .filter(|path| path.starts_with("DriverPacks") && path.components().count() >= 3)
        .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "this is no folder of a driver pack"))?;
    crate::mutation::ensure_plain(share, relative)?;
    if !dest.is_dir() {
        return Err(io::Error::new(
            io::ErrorKind::NotFound,
            format!("there is no driver pack in {}", relative.display()),
        ));
    }
    // Away in one step: a deployment sees the whole pack or none.
    let aside = tempfile::Builder::new()
        .prefix(STAGE)
        .tempdir_in(dest.parent().unwrap())?;
    fs::rename(dest, aside.path().join("pack")).map_err(in_use)?;
    Ok(aside.keep())
}

pub(super) fn clear_away(share: &Path, aside: &Path) -> io::Result<()> {
    remove_tree(aside)?;
    prune_payloads(share, || ShareLock::acquire(share));
    Ok(())
}

fn in_use(error: io::Error) -> io::Error {
    match error.kind() {
        io::ErrorKind::PermissionDenied | io::ErrorKind::ResourceBusy => io::Error::new(
            io::ErrorKind::ResourceBusy,
            format!("the pack is in use, probably by a PC that installs its drivers. Try again later ({error})"),
        ),
        _ => error,
    }
}

pub(super) fn remove_tree(dir: &Path) -> io::Result<()> {
    #[cfg(windows)]
    if dir.exists() {
        let mut stack = vec![dir.to_path_buf()];
        while let Some(folder) = stack.pop() {
            for entry in fs::read_dir(&folder)? {
                let path = entry?.path();
                let meta = fs::symlink_metadata(&path)?;
                if crate::mutation::is_link(&meta) {
                    continue;
                }
                if meta.is_dir() {
                    stack.push(path);
                } else {
                    crate::share::make_writable(&path)?;
                }
            }
        }
    }
    fs::remove_dir_all(dir)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_a_folder_of_a_pack_can_be_removed() {
        let share = tempfile::tempdir().unwrap();
        let root = share.path();
        let pack = root
            .join("DriverPacks")
            .join("Windows 11 x64")
            .join("Lenovo")
            .join("21CB");
        fs::create_dir_all(&pack).unwrap();
        fs::write(pack.join("DriverPack.txt"), "x").unwrap();
        fs::create_dir_all(root.join("Control")).unwrap();
        for wrong in [
            "Control",
            "DriverPacks",
            "DriverPacks/Lenovo",
            "DriverPacks/../Control/x",
            "DriverPacks/Lenovo/21CC",
        ] {
            assert!(remove_folder(root, &root.join(wrong)).is_err(), "{wrong}");
        }
        let aside = remove_folder(root, &pack).unwrap();
        assert!(!pack.exists() && aside.is_dir(), "deployments do not see it any more");
        clear_away(root, &aside).unwrap();
        assert!(!aside.exists() && root.join("Control").is_dir());
    }

    fn files(paths: &[String]) -> Vec<Copied> {
        paths
            .iter()
            .map(|path| Copied {
                path: path.into(),
                hash: String::new(),
                bytes: 1,
            })
            .collect()
    }

    #[test]
    fn files_that_dism_cannot_read_are_reported_with_the_longest() {
        let roots = [r"\\srv\D$".to_string(), r"\\srv.example.com\Deploy$".to_string()];
        let front = r"\\srv.example.com\Deploy$\DriverPacks\Lenovo\21CB\".len();
        let fits = format!("{}.inf", "a".repeat(MAX_PATH - front - 4));
        let long = format!("net/{}.sys", "b".repeat(MAX_PATH - front));
        assert!(long_paths(&roots, r"DriverPacks\Lenovo\21CB", &files(std::slice::from_ref(&fits))).is_none());
        let warning = long_paths(&roots, r"DriverPacks\Lenovo\21CB", &files(&[fits, long])).unwrap();
        assert!(warning.starts_with("1 of 2 files"), "{warning}");
        assert!(warning.contains("The longest has 267: net\\bbb"), "{warning}");
    }

    #[test]
    fn only_old_folders_of_this_program_are_swept() {
        let dir = tempfile::tempdir().unwrap();
        for name in [".rdt-pack-abc123", ".rdt-pack-previous-21CB", "21CB"] {
            fs::create_dir(dir.path().join(name)).unwrap();
        }
        sweep(dir.path(), STAGE);
        assert_eq!(fs::read_dir(dir.path()).unwrap().count(), 3, "a running download stays");
    }
}
