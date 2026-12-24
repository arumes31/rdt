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
        search: &|query| panic!("searched for {query}"),
        details: &|id| panic!("asked for {id}"),
    };
    let result = update(
        &dir.join("share"),
        &dir.join("work"),
        Path::new("dism.exe"),
        dism,
        &source,
        &Choice::default(),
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
    assert!(result.unwrap_err().contains("build 19045 (Windows) is not Windows 11"));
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

/// The given images get one package, as a single release does.
fn work(indexes: &[u32]) -> Vec<Work> {
    let work = |index: &u32| Work {
        index: *index,
        updates: vec![Package {
            file: "p/target.msu".into(),
            optional: false,
        }],
        dotnet: Vec::new(),
    };
    indexes.iter().map(work).collect()
}

#[test]
fn an_edition_already_at_the_release_is_only_exported() {
    let steps = plan(
        Path::new("dism.exe"),
        Path::new("w/install.wim"),
        Path::new("w/mount"),
        Path::new("w/out.wim"),
        &work(&[2]),
        &[1, 2],
    );
    let mounted: Vec<&String> = steps
        .iter()
        .filter(|s| s.call.args[0] == "/Mount-Image")
        .map(|s| &s.call.args[2])
        .collect();
    assert_eq!(mounted, ["/Index:2"]);
    assert_eq!(steps.iter().filter(|s| s.call.args[0] == "/Export-Image").count(), 2);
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
        Path::new("w/out.wim"),
        &work(&[1, 2]),
        &[1, 2],
    );
    let verbs: Vec<&str> = steps
        .iter()
        .map(|s| s.call.args.iter().find(|a| !a.starts_with("/Image:")).unwrap().as_str())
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
        steps[1].call.args.iter().any(|a| a.ends_with("target.msu")),
        "only the target: DISM finds the checkpoints"
    );
    assert!(steps[3].call.args.contains(&"/Commit".to_string()));
    assert!(steps[9].call.args.contains(&"/SourceIndex:2".to_string()));
    let scratch = format!(
        "/ScratchDir:{}",
        Path::new("w/mount").with_file_name("scratch").display()
    );
    let log = format!("/LogPath:{}", Path::new("w/mount").with_file_name("dism.log").display());
    assert!(
        steps
            .iter()
            .all(|s| s.call.args.ends_with(&[scratch.clone(), log.clone()])),
        "every call has its scratch folder and log off the RAM disk"
    );
}

const HISTORY_2022: &str = include_str!("../../tests/data/updates/server-history.html");
const PAGE_2022: &str = include_str!("../../tests/data/updates/server-2022-release.html");
const PAGE_2022_JULY: &str = include_str!("../../tests/data/updates/server-2022-july-2025.html");
const FOUND_DOTNET: &str = include_str!("../../tests/data/updates/catalog-dotnet.html");
const DOTNET_FILES: &str = include_str!("../../tests/data/updates/catalog-files.html");

/// Plays DISM for a server image and notes the packages in the order they are added.
struct ServerDism {
    revision: u32,
    /// No .NET file fits this image.
    no_dotnet: bool,
    added: RefCell<Vec<String>>,
}

impl Runner for ServerDism {
    fn run(&self, inv: &Invocation) -> io::Result<()> {
        if let Some(package) = inv.args.iter().find_map(|a| a.strip_prefix("/PackagePath:")) {
            let name = Path::new(package).file_name().unwrap().to_string_lossy().into_owned();
            self.added.borrow_mut().push(name.clone());
            // This image has .NET Framework 4.8, not 4.8.1.
            if name.contains("ndp481") || (self.no_dotnet && name.contains("ndp")) {
                return Err(io::Error::other("dism.exe exited with exit code: 0x800f081e"));
            }
        }
        if inv.args.iter().any(|a| a == "/Cleanup-Image") {
            self.added.borrow_mut().push("cleanup".into());
        }
        if let Some(out) = inv.args.iter().find_map(|a| a.strip_prefix("/DestinationImageFile:")) {
            fs::write(out, server_wim(20348, self.revision)).unwrap();
        }
        Ok(())
    }
}

fn server_wim(build: u32, revision: u32) -> Vec<u8> {
    let plain = wim_of(build, revision, 2);
    let text: Vec<u16> = plain[96..]
        .as_chunks::<2>()
        .0
        .iter()
        .map(|c| u16::from_le_bytes(*c))
        .collect();
    let xml = String::from_utf16(&text)
        .unwrap()
        .replace("<ARCH>", "<INSTALLATIONTYPE>Server Core</INSTALLATIONTYPE><ARCH>");
    let text: Vec<u8> = xml.encode_utf16().flat_map(u16::to_le_bytes).collect();
    let mut bytes = plain[..96].to_vec();
    bytes[72..80].copy_from_slice(&(text.len() as u64).to_le_bytes());
    bytes.extend(text);
    bytes
}

fn run_server(dir: &Path, revision: u32, choice: &Choice) -> (Result<Vec<String>, String>, Vec<String>) {
    run_server_with(dir, revision, choice, false)
}

fn run_server_with(
    dir: &Path,
    revision: u32,
    choice: &Choice,
    no_dotnet: bool,
) -> (Result<Vec<String>, String>, Vec<String>) {
    let page = |url: &str| {
        if url == update_catalog::HISTORY_URL {
            return Err(format!("{url}: no answer"));
        }
        Ok(match url {
            url if url.contains("update-history") => HISTORY_2022,
            url if url.contains("kb5143584") => PAGE_2022,
            url if url.contains("kb5062572") => PAGE_2022_JULY,
            _ => "",
        }
        .to_string())
    };
    // The page of the catalog for a cumulative update of Server 2022.
    let search = |query: &str| {
        Ok(match query.starts_with("KB") {
            true => format!(
                "<a id='00000000-0000-0000-0000-0000{:0>8}_link' href='#'>\n2026-12 Cumulative Update for Microsoft server operating system version 21H2 for x64-based Systems ({query})\n</a>",
                &query[2..]
            ),
            false => FOUND_DOTNET.to_string(),
        })
    };
    let details = |id: &str| {
        let kb = id.rsplit('-').next().unwrap().trim_start_matches('0').to_string();
        Ok(match id.starts_with("00000000-") {
            true => format!("downloadInformation[0].files[0].url = 'https://catalog.s.download.windowsupdate.com/c/windows10.0-kb{kb}-x64_aa.msu';"),
            false => DOTNET_FILES.to_string(),
        })
    };
    let source = Source {
        page: &page,
        download: &|_, dest| fs::write(dest, b"msu").map_err(|e| e.to_string()),
        search: &search,
        details: &details,
    };
    let dism = ServerDism {
        revision,
        no_dotnet,
        added: RefCell::default(),
    };
    let result = update(
        &dir.join("share"),
        &dir.join("work"),
        Path::new("dism.exe"),
        &dism,
        &source,
        choice,
    );
    (result, dism.added.into_inner())
}

#[test]
fn a_server_image_gets_what_its_update_needs_first_and_then_dotnet() {
    let dir = tempfile::tempdir().unwrap();
    let share = dir.path().join("share");
    share_with(
        &share,
        &[
            ("Server 2022", ".\\Operating Systems\\S22\\install.wim"),
            ("Client", ".\\Operating Systems\\W11\\install.wim"),
        ],
    );
    for (folder, content) in [("S22", server_wim(20348, 169)), ("W11", wim(9457, 1))] {
        let folder = share.join("Operating Systems").join(folder);
        fs::create_dir_all(&folder).unwrap();
        fs::write(folder.join("install.wim"), content).unwrap();
    }
    let choice = Choice {
        images: vec!["server 2022".into()],
        dotnet: true,
    };
    let (result, added) = run_server(dir.path(), 6019, &choice);
    let report = result.unwrap();
    assert_eq!(report.len(), 1, "only the chosen image: {report:?}");
    assert!(
        report[0].contains("updated to 20348.6019 (KB5143584, KB5139776)"),
        "{report:?}"
    );
    let one = [
        "windows10.0-kb5030216-x64_aa.msu",
        "windows10.0-kb5062572-x64_aa.msu",
        "windows10.0-kb5143584-x64_aa.msu",
        "cleanup",
        "windows10.0-kb5137284-x64-ndp481_5c0042077c156198fe75e13ab56d5e8fdb854723.msu",
        "windows10.0-kb5137287-x64-ndp48_f158b8233dc919e1e05eee762672afcd5d8b2904.msu",
    ];
    assert_eq!(added, [one, one].concat(), "both editions, oldest first");

    // Everything is in: nothing to do, also for .NET.
    let (result, added) = run_server(dir.path(), 6019, &choice);
    assert!(result.unwrap()[0].contains("current (20348.6019)") && added.is_empty());

    // A newer image without a note about .NET gets only that.
    let image = share.join("Operating Systems/S22/install.wim");
    fs::write(&image, server_wim(20348, 6019)).unwrap();
    let _ = fs::remove_file(filehash::record_path(&image));
    let (result, added) = run_server(dir.path(), 6019, &choice);
    assert!(result.unwrap()[0].contains("20348.6019 (KB5139776)"));
    assert_eq!(added.len(), 4, "{added:?}");

    let (result, _) = run_server(
        dir.path(),
        6019,
        &Choice {
            images: vec!["Server 2019".into()],
            dotnet: false,
        },
    );
    assert!(result.unwrap_err().contains("'Server 2019'"));
}

fn put_image(share: &Path, folder: &str, content: Vec<u8>) -> PathBuf {
    let folder = share.join("Operating Systems").join(folder);
    fs::create_dir_all(&folder).unwrap();
    fs::write(folder.join("install.wim"), content).unwrap();
    folder.join("install.wim")
}

#[test]
fn a_page_that_cannot_be_read_fails_only_its_own_images() {
    let dir = tempfile::tempdir().unwrap();
    let share = dir.path().join("share");
    share_with(
        &share,
        &[
            ("Client", ".\\Operating Systems\\W11\\install.wim"),
            ("Server 2022", ".\\Operating Systems\\S22\\install.wim"),
        ],
    );
    put_image(&share, "W11", wim(9457, 1));
    let server = put_image(&share, "S22", server_wim(20348, 3932));
    let report = run_server(dir.path(), 6019, &Choice::default()).0.unwrap_err();
    assert!(report.contains("W11") && report.contains("no answer"), "{report}");
    assert!(report.contains("updated to 20348.6019 (KB5143584)"), "{report}");
    assert_eq!(wim_images(&server).unwrap()[0].revision, 6019);
}

#[test]
fn a_dotnet_update_that_fits_nowhere_is_not_noted() {
    let dir = tempfile::tempdir().unwrap();
    let share = dir.path().join("share");
    share_with(&share, &[("Server 2022", ".\\Operating Systems\\S22\\install.wim")]);
    let image = put_image(&share, "S22", server_wim(20348, 3932));
    let choice = Choice {
        images: Vec::new(),
        dotnet: true,
    };
    let run = || run_server_with(dir.path(), 6019, &choice, true).0.unwrap()[0].clone();
    let line = run();
    assert!(
        line.contains("updated to 20348.6019 (KB5143584); the .NET update KB5139776 does not fit"),
        "{line}"
    );
    assert_eq!(noted_dotnet(&share, &image), None);
    // With nothing else to add, the share keeps its file.
    let before = identity(&image).unwrap();
    let line = run();
    assert!(
        line.contains("current (20348.6019); the .NET update KB5139776 does not fit"),
        "{line}"
    );
    assert_eq!(identity(&image).unwrap(), before);
}

#[test]
fn only_package_folders_are_cleared() {
    for ours in ["KB5143899-x64", "KB5143899-arm64-server", "KB5143899-x64.complete"] {
        assert!(is_package(ours), "{ours}");
    }
    for other in [
        "KB-x64",
        "KB5143899",
        "KB5143899-x64-old",
        "kb1-x64",
        "notes",
        "KB1a-x64",
    ] {
        assert!(!is_package(other), "{other}");
    }
}

#[test]
fn a_required_update_that_does_not_fit_is_an_error() {
    assert!(not_applicable("dism.exe exited with exit code: 0x800F081E"));
    assert!(!not_applicable("dism.exe exited with exit code: 0x800f0823"));
    let files = [
        PathBuf::from("windows11.0-kb5043080-x64_1.msu"),
        PathBuf::from("windows11.0-KB5143580-x64_2.msu"),
    ];
    assert_eq!(own_file("KB5143580", &files).unwrap(), files[1]);
    assert!(own_file("KB1", &files).is_err());
}
