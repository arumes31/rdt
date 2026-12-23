//! `rdt os update`: brings every Windows image of a share to the newest
//! cumulative update, offline with DISM, so a deployment does not spend its
//! time (and restarts) in Windows Update.
//!
//! Each distinct WIM that `OperatingSystems.xml` points to is copied into the
//! work folder, every image in it is mounted, given the release's .msu files
//! (DISM orders the checkpoint update first), cleaned up and exported. Only a
//! result whose images all report the new revision replaces the share's file;
//! the replaced file stays in `Servicing\Previous`.

use std::fs;
use std::path::{Path, PathBuf};

use rdt_share::boot::{Invocation, Runner};
use rdt_share::mutation::ensure_plain;

use crate::filehash;
use crate::osimport::{wim_images, WimImage};
use crate::update_catalog::{self, Release};

/// One WIM file of the share and the images in it.
#[derive(Debug, Clone)]
pub struct Target {
    pub wim: PathBuf,
    pub images: Vec<WimImage>,
    pub platform: String,
    pub build: u32,
    pub revision: u32,
}

/// Where the update pages and files come from (the internet, or a test).
pub struct Source<'a> {
    pub page: &'a dyn Fn(&str) -> Result<String, String>,
    pub download: &'a dyn Fn(&str, &Path) -> Result<(), String>,
}

impl Source<'static> {
    pub fn internet() -> Self {
        Source {
            page: &update_catalog::fetch_page,
            download: &update_catalog::download,
        }
    }
}

/// The share's WIM files, once each, and a note for every entry that cannot be serviced.
pub fn targets(share: &Path) -> (Vec<Target>, Vec<String>) {
    let mut targets: Vec<Target> = Vec::new();
    let mut notes = Vec::new();
    let path = share.join("Control").join("OperatingSystems.xml");
    let doc = match ensure_plain(share, Path::new("Control/OperatingSystems.xml"))
        .map_err(|e| e.to_string())
        .and_then(|_| rdt_share::settings::read_text(&path).map_err(|e| e.to_string()))
        .and_then(|t| crate::xml::parse(&t))
    {
        Ok(doc) => doc,
        Err(e) => {
            notes.push(format!("{}: {e}", path.display()));
            return (targets, notes);
        }
    };
    for os in doc.children_named("os") {
        let name = os.child_text("Name");
        let file = os.child_text("ImageFile");
        if file.is_empty() {
            continue;
        }
        let relative = file
            .trim_start_matches(".\\")
            .trim_start_matches("./")
            .replace('\\', "/");
        if relative.contains(':') || relative.starts_with('/') || relative.split('/').any(|p| p.trim_end() == "..") {
            notes.push(format!("{name}: unsafe image path {file}"));
            continue;
        }
        let relative = Path::new(&relative);
        if let Err(e) = ensure_plain(share, relative) {
            notes.push(format!("{name}: {e}"));
            continue;
        }
        let wim = share.join(relative);
        if !relative.extension().is_some_and(|s| s.eq_ignore_ascii_case("wim")) {
            notes.push(format!(
                "{name}: {file} is not a WIM file (ESD and split images are not serviced)"
            ));
            continue;
        }
        let key = fs::canonicalize(&wim).unwrap_or_else(|_| wim.clone());
        if targets
            .iter()
            .any(|t| fs::canonicalize(&t.wim).unwrap_or_else(|_| t.wim.clone()) == key)
        {
            continue;
        }
        let images = match wim_images(&wim) {
            Ok(images) if !images.is_empty() => images,
            Ok(_) => {
                notes.push(format!("{name}: {file} holds no image"));
                continue;
            }
            Err(e) => {
                notes.push(format!("{name}: {e}"));
                continue;
            }
        };
        let build_of = |i: &WimImage| i.version.rsplit('.').next().and_then(|b| b.parse::<u32>().ok());
        if images
            .iter()
            .any(|i| i.installation_type.to_ascii_lowercase().starts_with("server"))
        {
            notes.push(format!(
                "{name}: {file} is a Windows Server image (only Windows 11 Client updates are serviced)"
            ));
            continue;
        }
        let first = &images[0];
        let same = images
            .iter()
            .all(|i| build_of(i) == build_of(first) && i.platform == first.platform);
        match build_of(first) {
            Some(build) if same && !first.platform.is_empty() => targets.push(Target {
                wim,
                platform: first.platform.clone(),
                build,
                revision: images.iter().map(|i| i.revision).min().unwrap_or(0),
                images,
            }),
            _ => notes.push(format!(
                "{name}: {file} mixes builds or architectures, or does not name them"
            )),
        }
    }
    (targets, notes)
}

/// A DISM call with its scratch folder and log beside `mount`: by default both go to the running Windows,
/// which in WinPE is a RAM disk of a few MB (error 112, and a cumulative update's log alone fills it).
fn dism_call(dism: &Path, mount: &Path, mut args: Vec<String>) -> Invocation {
    args.push(format!("/ScratchDir:{}", mount.with_file_name("scratch").display()));
    args.push(format!("/LogPath:{}", mount.with_file_name("dism.log").display()));
    Invocation {
        program: dism.to_path_buf(),
        args,
    }
}

/// Unmount whatever is mounted at `mount`, dropping the changes.
fn discard(dism: &Path, mount: &Path) -> Invocation {
    dism_call(
        dism,
        mount,
        vec![
            "/Unmount-Image".into(),
            format!("/MountDir:{}", mount.display()),
            "/Discard".into(),
        ],
    )
}

/// The DISM steps that service every image of `wim` with the release's `package` into `out`. DISM finds the
/// checkpoint updates the image still needs in the package's folder and skips those it already has (adding
/// one it has on its own fails and leaves the image unserviceable: 552, then 14099).
/// Only `service` gets the package (an edition already at the release has nothing to add); `all` are exported.
pub fn plan(
    dism: &Path,
    wim: &Path,
    mount: &Path,
    package: &Path,
    out: &Path,
    service: &[u32],
    all: &[u32],
) -> Vec<Invocation> {
    let run = |args: Vec<String>| dism_call(dism, mount, args);
    let image = format!("/Image:{}", mount.display());
    let mut steps = Vec::new();
    for index in service {
        steps.push(run(vec![
            "/Mount-Image".into(),
            format!("/ImageFile:{}", wim.display()),
            format!("/Index:{index}"),
            format!("/MountDir:{}", mount.display()),
        ]));
        steps.push(run(vec![
            image.clone(),
            "/Add-Package".into(),
            format!("/PackagePath:{}", package.display()),
        ]));
        steps.push(run(vec![
            image.clone(),
            "/Cleanup-Image".into(),
            "/StartComponentCleanup".into(),
            "/ResetBase".into(),
        ]));
        steps.push(run(vec![
            "/Unmount-Image".into(),
            format!("/MountDir:{}", mount.display()),
            "/Commit".into(),
        ]));
    }
    for index in all {
        steps.push(run(vec![
            "/Export-Image".into(),
            format!("/SourceImageFile:{}", wim.display()),
            format!("/SourceIndex:{index}"),
            format!("/DestinationImageFile:{}", out.display()),
            "/Compress:max".into(),
        ]));
    }
    steps
}

/// Download the .msu files of `release` for `arch` into `dir` once and return the release's own package. The
/// folder holds only them, as DISM wants; `<dir>.complete` lists a finished set.
fn packages(release: &Release, arch: &str, dir: &Path, source: &Source) -> Result<PathBuf, String> {
    let done = dir.with_extension("complete");
    let own = |names: Vec<String>| {
        let kb = format!("-{}-", release.kb.to_ascii_lowercase());
        names
            .iter()
            .find(|n| n.to_ascii_lowercase().contains(&kb))
            .map(|n| dir.join(n))
            .ok_or_else(|| format!("{}: no package of its own among {}", release.kb, names.join(", ")))
    };
    if let Ok(list) = fs::read_to_string(&done) {
        let names: Vec<String> = list
            .lines()
            .map(str::trim)
            .filter(|n| !n.is_empty())
            .map(String::from)
            .collect();
        if !names.is_empty()
            && names
                .iter()
                .all(|n| fs::metadata(dir.join(n)).is_ok_and(|m| m.is_file() && m.len() > 0))
        {
            return own(names);
        }
    }
    let links = update_catalog::msu_links(&(source.page)(&release.url)?, arch);
    if links.is_empty() {
        return Err(format!("{}: no {arch} .msu file on {}", release.kb, release.url));
    }
    fs::create_dir_all(dir).map_err(|e| format!("{}: {e}", dir.display()))?;
    let mut names = Vec::new();
    for url in &links {
        let name = update_catalog::msu_name(url).ok_or_else(|| format!("{url}: unexpected file name"))?;
        if !dir.join(name).is_file() {
            println!("  download {name}");
            (source.download)(url, &dir.join(name))?;
        }
        names.push(name.to_string());
    }
    rdt_share::mutation::write_atomic(&done, names.join("\n").as_bytes())
        .map_err(|e| format!("{}: {e}", done.display()))?;
    own(names)
}

/// Replace `wim` with `serviced`, keeping the replaced file at `previous` (one generation). The share's image
/// never goes missing: `previous` is a hard link to it (a copy where links do not work), then one rename
/// replaces it.
fn swap(wim: &Path, serviced: &Path, previous: &Path) -> Result<(), String> {
    let err = |p: &Path, e: std::io::Error| format!("{}: {e}", p.display());
    // Retain both the active image and the last rollback until atomic publication succeeds.
    let parent = previous.parent().ok_or("missing rollback directory")?;
    fs::create_dir_all(parent).map_err(|e| err(parent, e))?;
    let staging = tempfile::Builder::new()
        .prefix(".rdt-rollback-")
        .tempdir_in(parent)
        .map_err(|e| err(parent, e))?;
    let backup = staging.path().join("previous.wim");
    if fs::hard_link(wim, &backup).is_err() {
        rdt_share::share::copy_file(wim, &backup).map_err(|e| err(&backup, e))?;
    }
    let _ = rdt_share::share::make_writable(wim);
    if fs::rename(serviced, wim).is_err() {
        rdt_share::share::copy_file(serviced, wim).map_err(|e| err(wim, e))?;
    }
    rdt_share::progress::checkpoint(wim);
    let _ = rdt_share::share::make_writable(previous);
    if let Err(e) = fs::rename(&backup, previous) {
        let _ = staging.keep();
        return Err(format!(
            "{} published, rollback retained at {}: {e}",
            wim.display(),
            backup.display()
        ));
    }
    Ok(())
}

/// [`swap`] with the hash records of both files. A PC that starts meanwhile finds no record, never one of the
/// other image. `serviced` was hashed before it was copied to the share, so a damaged copy is found too.
fn swap_recorded(wim: &Path, serviced: &Path, previous: &Path, mut hash: filehash::Record) -> Result<(), String> {
    let old = fs::read(filehash::record_path(wim)).ok();
    let forget = |file: &Path| match fs::remove_file(filehash::record_path(file)) {
        Err(e) if e.kind() != std::io::ErrorKind::NotFound => {
            Err(format!("{}: {e}", filehash::record_path(file).display()))
        }
        _ => Ok(()),
    };
    forget(wim)?;
    if let Err(error) = swap(wim, serviced, previous) {
        if let Some(old) = &old {
            let _ = rdt_share::mutation::write_atomic(&filehash::record_path(wim), old);
        }
        return Err(error);
    }
    forget(previous)?;
    if let Some(old) = old {
        let _ = rdt_share::mutation::write_atomic(&filehash::record_path(previous), &old);
    }
    let saved = filehash::stamp(wim, &mut hash).and_then(|()| filehash::save(wim, &hash));
    if let Err(error) = saved {
        println!("  no hash recorded for {}: {error}", wim.display());
    }
    Ok(())
}

/// Size and time of `wim`: a copy serviced from it may only replace it while they are unchanged.
fn identity(wim: &Path) -> Result<(u64, Option<std::time::SystemTime>), String> {
    let meta = fs::metadata(wim).map_err(|e| format!("{}: {e}", wim.display()))?;
    Ok((meta.len(), meta.modified().ok()))
}

/// DISM's 0x800f0806 (CBS_E_PENDING): the image has pending operations and cannot be cleaned up. The update
/// itself is in; Microsoft's guidance is to skip the cleanup then.
fn pending_operations(error: &str) -> bool {
    let error = error.to_ascii_lowercase();
    error.contains("0x800f0806") || error.contains("-2146498554")
}

/// Hold `work` for this run: two runs on one folder would discard each other's mounts and downloads. The OS
/// drops the lock when the process ends, so a crash leaves nothing to clean up.
fn lock_work(work: &Path) -> Result<fs::File, String> {
    fs::create_dir_all(work).map_err(|e| format!("{}: {e}", work.display()))?;
    let path = work.join(".rdt-os-update.lock");
    let file = fs::File::options()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .open(&path)
        .map_err(|e| format!("{}: {e}", path.display()))?;
    match file.try_lock() {
        Ok(()) => Ok(file),
        Err(fs::TryLockError::WouldBlock) => Err(format!(
            "another rdt os update is using {}; wait for it or give a different --work",
            work.display()
        )),
        Err(fs::TryLockError::Error(e)) => Err(format!("{}: {e}", path.display())),
    }
}

/// Service every WIM of `share` that has a newer cumulative update. Returns one line per WIM and note.
pub fn update(
    share: &Path,
    work: &Path,
    dism: &Path,
    runner: &dyn Runner,
    source: &Source,
) -> Result<Vec<String>, String> {
    let _work = lock_work(work)?;
    if let Ok(entries) = fs::read_dir(work) {
        for entry in entries.flatten() {
            let name = entry.file_name();
            if name.to_string_lossy().starts_with("image") && entry.path().is_dir() {
                let _ = runner.run_cleanup(&discard(dism, &entry.path().join("mount")));
                let _ = fs::remove_dir_all(entry.path());
            }
        }
    }
    let (targets, mut report) = targets(share);
    if targets.is_empty() {
        return Err(format!(
            "no WIM image to service in {}\n{}",
            share.join("Control").join("OperatingSystems.xml").display(),
            report.join("\n")
        ));
    }
    let history = (source.page)(update_catalog::HISTORY_URL)?;
    let releases = update_catalog::releases(&history, update_catalog::HISTORY_URL);
    if releases.is_empty() {
        return Err(format!("no release found on {}", update_catalog::HISTORY_URL));
    }
    let mut failed = false;
    for (n, target) in targets.iter().enumerate() {
        let shown = target
            .wim
            .strip_prefix(share)
            .unwrap_or(&target.wim)
            .display()
            .to_string();
        let Some(release) = update_catalog::newest_for(&releases, target.build, target.revision) else {
            let known = releases.iter().any(|r| r.revision(target.build).is_some());
            report.push(match known {
                true => format!("{shown}: current ({}.{})", target.build, target.revision),
                false => format!(
                    "{shown}: build {} has no Windows 11 update listed, left as it is",
                    target.build
                ),
            });
            continue;
        };
        let wanted = release.revision(target.build).unwrap_or_default();
        println!(
            "{shown}: {}.{} -> {}.{wanted} ({})",
            target.build, target.revision, target.build, release.kb
        );
        match service(share, work, dism, runner, source, n, target, release, wanted) {
            Ok(()) => report.push(format!(
                "{shown}: updated to {}.{wanted} ({})",
                target.build, release.kb
            )),
            Err(e) => {
                failed = true;
                report.push(format!("{shown}: failed: {e}"));
            }
        }
    }
    if failed {
        Err(report.join("\n"))
    } else {
        Ok(report)
    }
}

#[allow(clippy::too_many_arguments)]
fn service(
    share: &Path,
    work: &Path,
    dism: &Path,
    runner: &dyn Runner,
    source: &Source,
    n: usize,
    target: &Target,
    release: &Release,
    wanted: u32,
) -> Result<(), String> {
    let io = |p: &Path, e: std::io::Error| format!("{}: {e}", p.display());
    let msu = work
        .join("packages")
        .join(format!("{}-{}", release.kb, target.platform));
    let msu = packages(release, &target.platform, &msu, source)?;
    let dir = work.join(format!("image{n}"));
    let (copy, mount, out) = (dir.join("install.wim"), dir.join("mount"), dir.join("serviced.wim"));
    if dir.exists() {
        // A run that stopped half way may have left an image mounted there.
        let _ = runner.run_cleanup(&discard(dism, &mount));
        fs::remove_dir_all(&dir).map_err(|e| io(&dir, e))?;
    }
    let result = (|| {
        for folder in [&mount, &dir.join("scratch")] {
            fs::create_dir_all(folder).map_err(|e| io(folder, e))?;
        }
        let relative = target.wim.strip_prefix(share).map_err(|e| e.to_string())?;
        ensure_plain(share, relative).map_err(|e| e.to_string())?;
        let source_identity = identity(&target.wim)?;
        rdt_share::share::copy_file(&target.wim, &copy).map_err(|e| io(&copy, e))?;
        let _ = rdt_share::share::make_writable(&copy);
        let all: Vec<u32> = target.images.iter().map(|i| i.index).collect();
        let behind: Vec<u32> = target
            .images
            .iter()
            .filter(|i| i.revision < wanted)
            .map(|i| i.index)
            .collect();
        for step in plan(dism, &copy, &mount, &msu, &out, &behind, &all) {
            if let Err(e) = runner.run(&step) {
                let error = e.to_string();
                if step.args.iter().any(|a| a == "/Cleanup-Image") && pending_operations(&error) {
                    println!("  component cleanup skipped: the image has pending operations ({error})");
                    continue;
                }
                let _ = runner.run_cleanup(&discard(dism, &mount));
                return Err(error);
            }
        }
        let serviced = wim_images(&out)?;
        let short = serviced.len() != target.images.len() || serviced.iter().any(|i| i.revision < wanted);
        if short {
            let got: Vec<String> = serviced
                .iter()
                .map(|i| format!("{}.{}", i.version, i.revision))
                .collect();
            return Err(format!(
                "the serviced image reports {} instead of revision {wanted}; the share keeps the old one",
                got.join(", ")
            ));
        }
        let hash = filehash::compute(&out, &rdt_share::progress::interrupted).map_err(|e| io(&out, e))?;
        // Stage onto the target's volume before taking ShareLock so publication is a rename.
        let dest_parent = target.wim.parent().ok_or("missing image parent directory")?;
        let staging = tempfile::Builder::new()
            .prefix(".rdt-wim-")
            .tempdir_in(dest_parent)
            .map_err(|e| io(dest_parent, e))?;
        let staged = staging.path().join("serviced.wim");
        rdt_share::share::copy_file(&out, &staged).map_err(|e| io(&staged, e))?;
        let previous = Path::new("Servicing").join("Previous").join(relative);
        let _lock = rdt_share::mutation::ShareLock::acquire_within(share, std::time::Duration::from_secs(300))
            .map_err(|e| format!("cannot lock the share: {e}"))?;
        ensure_plain(share, relative).map_err(|e| e.to_string())?;
        ensure_plain(share, &previous).map_err(|e| e.to_string())?;
        if identity(&target.wim)? != source_identity {
            return Err("the share's image changed while it was serviced; the share keeps it, run again".into());
        }
        swap_recorded(&target.wim, &staged, &share.join(previous), hash)
    })();
    let _ = fs::remove_dir_all(&dir);
    result
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::RefCell;
    use std::io;

    fn wim(revision: u32, images: u32) -> Vec<u8> {
        wim_of(26300, revision, images)
    }

    fn wim_of(build: u32, revision: u32, images: u32) -> Vec<u8> {
        let mut xml = String::from("<WIM>");
        for i in 1..=images {
            xml.push_str(&format!(
                "<IMAGE INDEX=\"{i}\"><NAME>Windows 11 Pro</NAME><WINDOWS><ARCH>9</ARCH><VERSION><MAJOR>10</MAJOR><MINOR>0</MINOR>\
                 <BUILD>{build}</BUILD><SPBUILD>{revision}</SPBUILD></VERSION></WINDOWS></IMAGE>"
            ));
        }
        xml.push_str("</WIM>");
        let text: Vec<u8> = xml.encode_utf16().flat_map(u16::to_le_bytes).collect();
        let mut bytes = vec![0u8; 96];
        bytes[..8].copy_from_slice(b"MSWIM\0\0\0");
        bytes[72..80].copy_from_slice(&(text.len() as u64).to_le_bytes());
        bytes[80..88].copy_from_slice(&96u64.to_le_bytes());
        bytes.extend(text);
        bytes
    }

    fn share_with(dir: &Path, entries: &[(&str, &str)]) {
        let mut xml = String::from("<operatingSystems>");
        for (name, file) in entries {
            xml.push_str(&format!(
                "<os guid=\"{{x}}\"><Name>{name}</Name><ImageFile>{file}</ImageFile><ImageIndex>1</ImageIndex></os>"
            ));
        }
        xml.push_str("</operatingSystems>");
        fs::create_dir_all(dir.join("Control")).unwrap();
        fs::write(dir.join("Control/OperatingSystems.xml"), xml).unwrap();
    }

    /// Plays DISM: the export writes a WIM at `revision`; a step named in `fail` fails with `error`; the
    /// export changes the file `change` (another run publishing meanwhile).
    struct FakeDism {
        revision: u32,
        fail: Option<&'static str>,
        error: &'static str,
        change: Option<PathBuf>,
        seen: RefCell<Vec<String>>,
    }

    impl FakeDism {
        fn new(revision: u32, fail: Option<&'static str>) -> Self {
            FakeDism {
                revision,
                fail,
                error: "dism failed",
                change: None,
                seen: RefCell::new(Vec::new()),
            }
        }
    }

    impl Runner for FakeDism {
        fn run(&self, inv: &Invocation) -> io::Result<()> {
            let verb = inv
                .args
                .iter()
                .find(|a| a.starts_with('/') && !a.starts_with("/Image:"))
                .cloned()
                .unwrap_or_default();
            self.seen.borrow_mut().push(verb.clone());
            if self.fail.is_some_and(|f| inv.args.join(" ").contains(f)) {
                return Err(io::Error::other(self.error));
            }
            if verb == "/Export-Image" {
                let out = inv
                    .args
                    .iter()
                    .find_map(|a| a.strip_prefix("/DestinationImageFile:"))
                    .unwrap();
                fs::write(out, wim(self.revision, 2)).unwrap();
                if let Some(path) = &self.change {
                    fs::write(path, wim(10300, 2)).unwrap();
                }
            }
            Ok(())
        }
    }

    const HISTORY: &str = r#"<a href="../../2026/12/kb5143899-update" class="learnRenderLeftNavLink">December 11, 2026—KB5143899 (OS Builds 26300.10253 and 26200.10253) Out-of-band</a>"#;
    const PAGE: &str = r#"<a href="https://catalog.sf.dl.delivery.mp.microsoft.com/f/a/public/windows11.0-kb5043080-x64_95.msu">checkpoint</a>
        <a href="https://catalog.sf.dl.delivery.mp.microsoft.com/f/b/public/windows11.0-kb5143899-x64_d8.msu">target</a>"#;

    fn run(dir: &Path, dism: &FakeDism) -> (Result<Vec<String>, String>, RefCell<Vec<String>>) {
        let downloads = RefCell::new(Vec::new());
        let page = |url: &str| {
            Ok(if url == update_catalog::HISTORY_URL {
                HISTORY.to_string()
            } else {
                PAGE.to_string()
            })
        };
        let download = |url: &str, dest: &Path| {
            downloads.borrow_mut().push(url.rsplit('/').next().unwrap().to_string());
            fs::write(dest, b"msu").map_err(|e| e.to_string())
        };
        let source = Source {
            page: &page,
            download: &download,
        };
        let result = update(
            &dir.join("share"),
            &dir.join("work"),
            Path::new("dism.exe"),
            dism,
            &source,
        );
        (result, downloads)
    }

    #[test]
    fn rejects_external_catalog_paths_and_explains_skipped_entries() {
        let dir = tempfile::tempdir().unwrap();
        let share = dir.path().join("share");
        fs::write(dir.path().join("outside.wim"), wim(9457, 2)).unwrap();
        share_with(&share, &[("escape", "../outside.wim"), ("split", "install.esd")]);
        let error = run(dir.path(), &FakeDism::new(10253, None)).0.unwrap_err();
        assert!(
            error.contains("unsafe image path") && error.contains("install.esd"),
            "{error}"
        );
        #[cfg(unix)]
        {
            std::os::unix::fs::symlink(dir.path(), share.join("link")).unwrap();
            share_with(&share, &[("linked", "link/outside.wim")]);
            assert!(targets(&share).0.is_empty());
        }
    }

    #[test]
    fn failed_publication_keeps_both_generations() {
        let dir = tempfile::tempdir().unwrap();
        let live = dir.path().join("live.wim");
        let previous = dir.path().join("previous.wim");
        fs::write(&live, b"current").unwrap();
        fs::write(&previous, b"older").unwrap();
        assert!(swap(&live, &dir.path().join("missing.wim"), &previous).is_err());
        assert_eq!(fs::read(previous).unwrap(), b"older");
        assert_eq!(fs::read(live).unwrap(), b"current");
    }

    #[test]
    fn services_each_wim_once_and_keeps_the_replaced_one() {
        let dir = tempfile::tempdir().unwrap();
        let share = dir.path().join("share");
        share_with(
            &share,
            &[
                ("A", ".\\Operating Systems\\W11\\install.wim"),
                ("B", ".\\Operating Systems\\W11\\install.wim"),
                ("C", ".\\Operating Systems\\X\\install.esd"),
            ],
        );
        fs::create_dir_all(share.join("Operating Systems/W11")).unwrap();
        fs::write(share.join("Operating Systems/W11/install.wim"), wim(9457, 2)).unwrap();
        let dism = FakeDism::new(10253, None);
        let (result, downloads) = run(dir.path(), &dism);
        let report = result.unwrap();
        assert!(
            report
                .iter()
                .any(|l| l.contains("install.esd") && l.contains("not a WIM")),
            "{report:?}"
        );
        assert!(
            report.iter().any(|l| l.contains("updated to 26300.10253 (KB5143899)")),
            "{report:?}"
        );
        assert_eq!(downloads.borrow().len(), 2, "checkpoint and target, once");
        let folder = dir.path().join("work/packages/KB5143899-x64");
        let names: Vec<String> = fs::read_dir(&folder)
            .unwrap()
            .map(|e| e.unwrap().file_name().into_string().unwrap())
            .collect();
        assert!(
            names.iter().all(|n| n.ends_with(".msu")),
            "the package folder holds only the packages: {names:?}"
        );
        let seen = dism.seen.borrow().join(" ");
        assert_eq!(
            seen.matches("/Mount-Image").count(),
            2,
            "both images of the one WIM: {seen}"
        );
        let images = wim_images(&share.join("Operating Systems/W11/install.wim")).unwrap();
        assert!(images.iter().all(|i| i.revision == 10253));
        let kept = wim_images(&share.join("Servicing/Previous/Operating Systems/W11/install.wim")).unwrap();
        assert_eq!(kept[0].revision, 9457, "the replaced image is kept");
        let live = share.join("Operating Systems/W11/install.wim");
        assert_eq!(
            filehash::current(&live).unwrap().sha256,
            filehash::compute(&live, &|| false).unwrap().sha256,
            "the new image has its own hash"
        );

        // A second run finds the image current and downloads nothing.
        let again = FakeDism::new(10253, None);
        let (result, downloads) = run(dir.path(), &again);
        assert!(result.unwrap().iter().any(|l| l.contains("current (26300.10253)")));
        assert!(downloads.borrow().is_empty() && again.seen.borrow().is_empty());

        // A build the update history does not list (Windows 10) is named, not called current.
        fs::write(share.join("Operating Systems/W11/install.wim"), wim_of(19045, 6456, 1)).unwrap();
        let (result, _) = run(dir.path(), &again);
        assert!(result
            .unwrap()
            .iter()
            .any(|l| l.contains("build 19045 has no Windows 11 update")));
    }

    #[test]
    fn a_failed_or_short_servicing_leaves_the_share_image_alone() {
        for (fail, revision) in [(Some("kb5143899"), 10253), (None, 9999)] {
            let dir = tempfile::tempdir().unwrap();
            let share = dir.path().join("share");
            share_with(&share, &[("A", ".\\Operating Systems\\W11\\install.wim")]);
            fs::create_dir_all(share.join("Operating Systems/W11")).unwrap();
            fs::write(share.join("Operating Systems/W11/install.wim"), wim(9457, 2)).unwrap();
            let dism = FakeDism::new(revision, fail);
            let (result, _) = run(dir.path(), &dism);
            let error = result.unwrap_err();
            assert!(error.contains("failed"), "{error}");
            assert_eq!(
                wim_images(&share.join("Operating Systems/W11/install.wim")).unwrap()[0].revision,
                9457
            );
            assert!(!share.join("Servicing").exists());
            if fail.is_some() {
                assert!(
                    dism.seen.borrow().last().unwrap() == "/Unmount-Image",
                    "a failed step discards the mount"
                );
            }
        }
    }

    fn one_wim_share(dir: &Path, revision: u32) -> PathBuf {
        let share = dir.join("share");
        let image = share.join("Operating Systems/W11/install.wim");
        share_with(&share, &[("A", ".\\Operating Systems\\W11\\install.wim")]);
        fs::create_dir_all(image.parent().unwrap()).unwrap();
        fs::write(&image, wim(revision, 2)).unwrap();
        image
    }

    #[test]
    fn an_edition_already_at_the_release_is_only_exported() {
        let steps = plan(
            Path::new("dism.exe"),
            Path::new("w/install.wim"),
            Path::new("w/mount"),
            Path::new("p/target.msu"),
            Path::new("w/out.wim"),
            &[2],
            &[1, 2],
        );
        let mounted: Vec<&String> = steps
            .iter()
            .filter(|s| s.args[0] == "/Mount-Image")
            .map(|s| &s.args[2])
            .collect();
        assert_eq!(mounted, ["/Index:2"]);
        assert_eq!(steps.iter().filter(|s| s.args[0] == "/Export-Image").count(), 2);
    }

    #[test]
    fn pending_operations_skip_only_the_cleanup() {
        let dir = tempfile::tempdir().unwrap();
        let image = one_wim_share(dir.path(), 9457);
        let mut dism = FakeDism::new(10253, Some("/Cleanup-Image"));
        dism.error = "dism.exe exited with exit code: 0x800f0806";
        let (result, _) = run(dir.path(), &dism);
        assert!(result.is_ok(), "{result:?}");
        assert_eq!(wim_images(&image).unwrap()[0].revision, 10253);
        // Any other cleanup failure still discards the image.
        let dir = tempfile::tempdir().unwrap();
        let image = one_wim_share(dir.path(), 9457);
        assert!(run(dir.path(), &FakeDism::new(10253, Some("/Cleanup-Image")))
            .0
            .is_err());
        assert_eq!(wim_images(&image).unwrap()[0].revision, 9457);
    }

    #[test]
    fn a_share_image_changed_meanwhile_is_not_replaced() {
        let dir = tempfile::tempdir().unwrap();
        let image = one_wim_share(dir.path(), 9457);
        let mut dism = FakeDism::new(10253, None);
        dism.change = Some(image.clone());
        let error = run(dir.path(), &dism).0.unwrap_err();
        assert!(error.contains("changed while it was serviced"), "{error}");
        assert_eq!(wim_images(&image).unwrap()[0].revision, 10300, "the newer image stays");
    }

    #[test]
    fn a_second_run_on_the_same_work_folder_is_refused() {
        let dir = tempfile::tempdir().unwrap();
        let _first = lock_work(dir.path()).unwrap();
        let error = lock_work(dir.path()).unwrap_err();
        assert!(error.contains("another rdt os update"), "{error}");
    }

    #[test]
    fn the_plan_services_every_image_then_exports_them() {
        let steps = plan(
            Path::new("dism.exe"),
            Path::new("w/install.wim"),
            Path::new("w/mount"),
            Path::new("p/target.msu"),
            Path::new("w/out.wim"),
            &[1, 2],
            &[1, 2],
        );
        let verbs: Vec<&str> = steps
            .iter()
            .map(|s| s.args.iter().find(|a| !a.starts_with("/Image:")).unwrap().as_str())
            .collect();
        assert_eq!(
            verbs,
            [
                "/Mount-Image",
                "/Add-Package",
                "/Cleanup-Image",
                "/Unmount-Image",
                "/Mount-Image",
                "/Add-Package",
                "/Cleanup-Image",
                "/Unmount-Image",
                "/Export-Image",
                "/Export-Image"
            ]
        );
        assert!(
            steps[1].args.iter().any(|a| a.ends_with("target.msu")),
            "only the target: DISM finds the checkpoints"
        );
        assert!(steps[3].args.contains(&"/Commit".to_string()));
        assert!(steps[9].args.contains(&"/SourceIndex:2".to_string()));
        let scratch = format!(
            "/ScratchDir:{}",
            Path::new("w/mount").with_file_name("scratch").display()
        );
        let log = format!("/LogPath:{}", Path::new("w/mount").with_file_name("dism.log").display());
        assert!(
            steps.iter().all(|s| s.args.ends_with(&[scratch.clone(), log.clone()])),
            "every call has its scratch folder and log off the RAM disk"
        );
    }
}
