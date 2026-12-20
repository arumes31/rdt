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
    let doc = match fs::read_to_string(&path)
        .map_err(|e| e.to_string())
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
        let wim = share.join(&relative);
        if !relative.to_ascii_lowercase().ends_with(".wim") {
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

/// A DISM call with its scratch folder beside `mount`: without one DISM uses the running Windows' temp
/// folder, which in WinPE is the small RAM disk (error 112 already at the mount).
fn dism_call(dism: &Path, mount: &Path, mut args: Vec<String>) -> Invocation {
    args.push(format!("/ScratchDir:{}", mount.with_file_name("scratch").display()));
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

/// The DISM steps that service every image of `wim` with the packages in `packages` into `out`.
pub fn plan(dism: &Path, wim: &Path, mount: &Path, packages: &[PathBuf], out: &Path, indexes: &[u32]) -> Vec<Step> {
    let call = |args: Vec<String>| dism_call(dism, mount, args);
    let run = |args: Vec<String>| Step {
        run: call(args),
        may_fail: false,
    };
    let image = format!("/Image:{}", mount.display());
    let mut steps = Vec::new();
    for index in indexes {
        steps.push(run(vec![
            "/Mount-Image".into(),
            format!("/ImageFile:{}", wim.display()),
            format!("/Index:{index}"),
            format!("/MountDir:{}", mount.display()),
        ]));
        // One package at a time, checkpoints first: a checkpoint the image already contains fails
        // (0x80070228 on 26300 for the 26100 checkpoint), and only the export's build check decides.
        for (n, package) in packages.iter().enumerate() {
            steps.push(Step {
                run: call(vec![
                    image.clone(),
                    "/Add-Package".into(),
                    format!("/PackagePath:{}", package.display()),
                ]),
                may_fail: n + 1 < packages.len(),
            });
        }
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
    for index in indexes {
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

/// One DISM call of the plan; a checkpoint package `may_fail`.
#[derive(Debug)]
pub struct Step {
    pub run: Invocation,
    pub may_fail: bool,
}

/// Download the .msu files of `release` for `arch` into `dir` once (a finished set is listed in `complete`).
/// Returns them checkpoints first, the release's own package last.
fn packages(release: &Release, arch: &str, dir: &Path, source: &Source) -> Result<Vec<PathBuf>, String> {
    let order = |mut names: Vec<String>| {
        let own = format!("-{}-", release.kb.to_ascii_lowercase());
        names.sort_by_key(|n| n.to_ascii_lowercase().contains(&own));
        names.iter().map(|n| dir.join(n)).collect::<Vec<_>>()
    };
    if let Ok(done) = fs::read_to_string(dir.join("complete")) {
        return Ok(order(done.lines().map(str::to_string).collect()));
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
    fs::write(dir.join("complete"), names.join("\n")).map_err(|e| format!("{}: {e}", dir.display()))?;
    Ok(order(names))
}

/// Replace `wim` with `serviced`, keeping the replaced file at `previous` (one generation).
fn swap(wim: &Path, serviced: &Path, previous: &Path) -> Result<(), String> {
    let err = |p: &Path, e: std::io::Error| format!("{}: {e}", p.display());
    let staged = wim.with_extension("wim.new");
    rdt_share::share::copy_file(serviced, &staged).map_err(|e| err(&staged, e))?;
    if let Some(parent) = previous.parent() {
        fs::create_dir_all(parent).map_err(|e| err(parent, e))?;
    }
    if previous.exists() {
        writable(previous);
        fs::remove_file(previous).map_err(|e| err(previous, e))?;
    }
    fs::rename(wim, previous).map_err(|e| err(wim, e))?;
    if let Err(e) = fs::rename(&staged, wim) {
        // Put the old image back rather than leave the share without one.
        let _ = fs::rename(previous, wim);
        return Err(err(wim, e));
    }
    Ok(())
}

fn writable(path: &Path) {
    if let Ok(meta) = fs::metadata(path) {
        let mut permissions = meta.permissions();
        #[allow(clippy::permissions_set_readonly_false)]
        permissions.set_readonly(false);
        let _ = fs::set_permissions(path, permissions);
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
    let (targets, mut report) = targets(share);
    if targets.is_empty() {
        return Err(format!(
            "no WIM image to service in {}",
            share.join("Control").join("OperatingSystems.xml").display()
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
    for folder in [&mount, &dir.join("scratch")] {
        fs::create_dir_all(folder).map_err(|e| io(folder, e))?;
    }
    rdt_share::share::copy_file(&target.wim, &copy).map_err(|e| io(&copy, e))?;
    writable(&copy);
    let indexes: Vec<u32> = target.images.iter().map(|i| i.index).collect();
    for step in plan(dism, &copy, &mount, &msu, &out, &indexes) {
        if let Err(e) = runner.run(&step.run) {
            if step.may_fail {
                println!(
                    "  {} not added ({e}); the build check after the export decides",
                    step.run.args[2]
                );
                continue;
            }
            let _ = runner.run_cleanup(&discard(dism, &mount));
            return Err(e.to_string());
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
    let relative = target.wim.strip_prefix(share).unwrap_or(Path::new("install.wim"));
    // The swap is the only change to the share: hold its write lock only for that.
    let _lock = rdt_share::mutation::ShareLock::acquire_within(share, std::time::Duration::from_secs(300))
        .map_err(|e| format!("cannot lock the share: {e}"))?;
    swap(
        &target.wim,
        &out,
        &share.join("Servicing").join("Previous").join(relative),
    )?;
    let _ = fs::remove_dir_all(&dir);
    Ok(())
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

    /// Plays DISM: the export writes a WIM at `revision`; a step named in `fail` fails.
    struct FakeDism {
        revision: u32,
        fail: Option<&'static str>,
        seen: RefCell<Vec<String>>,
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
                return Err(io::Error::other("dism failed"));
            }
            if verb == "/Export-Image" {
                let out = inv
                    .args
                    .iter()
                    .find_map(|a| a.strip_prefix("/DestinationImageFile:"))
                    .unwrap();
                fs::write(out, wim(self.revision, 2)).unwrap();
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
        let dism = FakeDism {
            revision: 10253,
            fail: None,
            seen: RefCell::new(Vec::new()),
        };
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

        // A second run finds the image current and downloads nothing.
        let again = FakeDism {
            revision: 10253,
            fail: None,
            seen: RefCell::new(Vec::new()),
        };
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
    fn a_checkpoint_the_image_already_has_may_fail() {
        let dir = tempfile::tempdir().unwrap();
        let share = dir.path().join("share");
        share_with(&share, &[("A", ".\\Operating Systems\\W11\\install.wim")]);
        fs::create_dir_all(share.join("Operating Systems/W11")).unwrap();
        fs::write(share.join("Operating Systems/W11/install.wim"), wim(9457, 2)).unwrap();
        let dism = FakeDism {
            revision: 10253,
            fail: Some("kb5043080"),
            seen: RefCell::new(Vec::new()),
        };
        let (result, _) = run(dir.path(), &dism);
        assert!(result.unwrap().iter().any(|l| l.contains("updated to 26300.10253")));
        assert_eq!(
            wim_images(&share.join("Operating Systems/W11/install.wim")).unwrap()[0].revision,
            10253
        );
    }

    #[test]
    fn a_failed_or_short_servicing_leaves_the_share_image_alone() {
        for (fail, revision) in [(Some("kb5143899"), 10253), (None, 9999)] {
            let dir = tempfile::tempdir().unwrap();
            let share = dir.path().join("share");
            share_with(&share, &[("A", ".\\Operating Systems\\W11\\install.wim")]);
            fs::create_dir_all(share.join("Operating Systems/W11")).unwrap();
            fs::write(share.join("Operating Systems/W11/install.wim"), wim(9457, 2)).unwrap();
            let dism = FakeDism {
                revision,
                fail,
                seen: RefCell::new(Vec::new()),
            };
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

    #[test]
    fn the_plan_services_every_image_then_exports_them() {
        let steps = plan(
            Path::new("dism.exe"),
            Path::new("w/install.wim"),
            Path::new("w/mount"),
            &[PathBuf::from("p/checkpoint.msu"), PathBuf::from("p/target.msu")],
            Path::new("w/out.wim"),
            &[1, 2],
        );
        let verbs: Vec<&str> = steps
            .iter()
            .map(|s| s.run.args.iter().find(|a| !a.starts_with("/Image:")).unwrap().as_str())
            .collect();
        assert_eq!(
            verbs,
            [
                "/Mount-Image",
                "/Add-Package",
                "/Add-Package",
                "/Cleanup-Image",
                "/Unmount-Image",
                "/Mount-Image",
                "/Add-Package",
                "/Add-Package",
                "/Cleanup-Image",
                "/Unmount-Image",
                "/Export-Image",
                "/Export-Image"
            ]
        );
        let may_fail: Vec<bool> = steps.iter().map(|s| s.may_fail).collect();
        assert_eq!(&may_fail[..3], [false, true, false], "only the checkpoint may fail");
        assert!(steps[2].run.args.iter().any(|a| a.ends_with("target.msu")));
        assert!(steps[4].run.args.contains(&"/Commit".to_string()));
        assert!(steps[11].run.args.contains(&"/SourceIndex:2".to_string()));
        let scratch = format!(
            "/ScratchDir:{}",
            Path::new("w/mount").with_file_name("scratch").display()
        );
        assert!(
            steps.iter().all(|s| s.run.args.last() == Some(&scratch)),
            "every call has its scratch folder"
        );
    }
}
