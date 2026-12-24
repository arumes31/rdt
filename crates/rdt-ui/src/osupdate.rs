//! `rdt os update`: brings every Windows image of a share to the newest
//! cumulative update (and .NET update when asked), offline with DISM, so a deployment does not spend its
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
use crate::update_products::{self, Product};

/// How long downloaded updates stay in the work folder.
const PACKAGES_KEPT: std::time::Duration = std::time::Duration::from_secs(40 * 86400);

/// One WIM file of the share and the images in it.
#[derive(Debug, Clone)]
pub struct Target {
    pub wim: PathBuf,
    /// Names and GUIDs of the operating systems that use it.
    pub names: Vec<String>,
    pub product: &'static Product,
    pub images: Vec<WimImage>,
    pub platform: String,
    pub build: u32,
    pub revision: u32,
}

/// Where the update pages and files come from (the internet, or a test).
pub struct Source<'a> {
    pub page: &'a dyn Fn(&str) -> Result<String, String>,
    pub download: &'a dyn Fn(&str, &Path) -> Result<(), String>,
    /// The Update Catalog's results for a search, and its download window for one of them.
    pub search: &'a dyn Fn(&str) -> Result<String, String>,
    pub details: &'a dyn Fn(&str) -> Result<String, String>,
}

impl Source<'static> {
    pub fn internet() -> Self {
        Source {
            page: &update_catalog::fetch_page,
            download: &update_catalog::download,
            search: &update_products::search,
            details: &update_products::details,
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
        let names = vec![name.clone(), os.attr("guid").unwrap_or_default().to_string()];
        if let Some(known) = targets
            .iter_mut()
            .find(|t| fs::canonicalize(&t.wim).unwrap_or_else(|_| t.wim.clone()) == key)
        {
            known.names.extend(names);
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
        let server = |i: &WimImage| i.installation_type.to_ascii_lowercase().starts_with("server");
        let first = &images[0];
        let same = images
            .iter()
            .all(|i| build_of(i) == build_of(first) && i.platform == first.platform && server(i) == server(first));
        match build_of(first) {
            Some(build) if same && !first.platform.is_empty() => {
                let Some(product) = update_products::product(build, &first.installation_type) else {
                    let why = update_products::unsupported(build, &first.installation_type);
                    notes.push(format!("{name}: {file}: {why}"));
                    continue;
                };
                targets.push(Target {
                    wim,
                    names,
                    product,
                    platform: first.platform.clone(),
                    build,
                    revision: images.iter().map(|i| i.revision).min().unwrap_or(0),
                    images,
                });
            }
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

/// An update file to add. `optional` ones may not fit the image: the .NET update comes as one file per version,
/// and an old servicing stack update may be in already.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Package {
    pub file: PathBuf,
    pub optional: bool,
}

/// What to do with one image of a WIM.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Work {
    pub index: u32,
    /// In this order: what the release needs first, then the release.
    pub updates: Vec<Package>,
    /// After the cleanup, which .NET updates would block.
    pub dotnet: Vec<Package>,
}

/// A DISM call and what the run goes on without.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Step {
    pub call: Invocation,
    pub optional: bool,
    /// Adds a .NET update.
    pub dotnet: bool,
}

/// The DISM steps that service the images of `wim` into `out`. DISM finds the checkpoint updates an image still
/// needs in the folder of the package and skips those it already has (adding one it has on its own fails and
/// leaves the image unserviceable: 552, then 14099).
/// An image without `work` has nothing to add and is only exported, like all of them.
pub fn plan(dism: &Path, wim: &Path, mount: &Path, out: &Path, work: &[Work], all: &[u32]) -> Vec<Step> {
    let step = |args: Vec<String>, optional: bool| Step {
        call: dism_call(dism, mount, args),
        optional,
        dotnet: false,
    };
    let image = format!("/Image:{}", mount.display());
    let add = |package: &Package| {
        step(
            vec![
                image.clone(),
                "/Add-Package".into(),
                format!("/PackagePath:{}", package.file.display()),
            ],
            package.optional,
        )
    };
    let mut steps = Vec::new();
    for Work { index, updates, dotnet } in work {
        steps.push(step(
            vec![
                "/Mount-Image".into(),
                format!("/ImageFile:{}", wim.display()),
                format!("/Index:{index}"),
                format!("/MountDir:{}", mount.display()),
            ],
            false,
        ));
        steps.extend(updates.iter().map(add));
        if !updates.is_empty() {
            steps.push(step(
                vec![
                    image.clone(),
                    "/Cleanup-Image".into(),
                    "/StartComponentCleanup".into(),
                    "/ResetBase".into(),
                ],
                false,
            ));
        }
        steps.extend(dotnet.iter().map(|package| Step {
            dotnet: true,
            ..add(package)
        }));
        steps.push(step(
            vec![
                "/Unmount-Image".into(),
                format!("/MountDir:{}", mount.display()),
                "/Commit".into(),
            ],
            false,
        ));
    }
    for index in all {
        steps.push(step(
            vec![
                "/Export-Image".into(),
                format!("/SourceImageFile:{}", wim.display()),
                format!("/SourceIndex:{index}"),
                format!("/DestinationImageFile:{}", out.display()),
                "/Compress:max".into(),
            ],
            false,
        ));
    }
    steps
}

/// The links to the files of `kb` in the Update Catalog.
fn catalog_links(kb: &str, product: &Product, arch: &str, source: &Source) -> Result<Vec<String>, String> {
    let found = update_products::results(&(source.search)(kb)?);
    let entry = update_products::pick(&found, kb, product, arch).ok_or_else(|| {
        format!(
            "{kb}: the Microsoft Update Catalog lists none for {} {arch}",
            product.name
        )
    })?;
    let links = update_products::files(&(source.details)(&entry.id)?);
    if links.is_empty() {
        return Err(format!("{kb}: the Microsoft Update Catalog offers no .msu file"));
    }
    Ok(links)
}

/// Download the .msu files that `links` finds into `dir` once and return them in the order given.
/// `<dir>.complete` lists a finished set. The folder of a release holds only its files, as DISM wants.
fn load(
    dir: &Path,
    source: &Source,
    links: impl FnOnce() -> Result<Vec<String>, String>,
) -> Result<Vec<PathBuf>, String> {
    let done = dir.with_extension("complete");
    if let Ok(list) = fs::read_to_string(&done) {
        let names: Vec<&str> = list.lines().map(str::trim).filter(|n| !n.is_empty()).collect();
        let whole = |n: &&str| fs::metadata(dir.join(n)).is_ok_and(|m| m.is_file() && m.len() > 0);
        if !names.is_empty() && names.iter().all(whole) {
            return Ok(names.iter().map(|n| dir.join(n)).collect());
        }
    }
    let links = links()?;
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
    Ok(names.iter().map(|n| dir.join(n)).collect())
}

/// `KB5143899-x64` or `KB5143899-x64-server`, as [`package_folder`] names them, and their `.complete`.
fn is_package(name: &str) -> bool {
    let name = name.strip_suffix(".complete").unwrap_or(name);
    let parts: Vec<&str> = name.split('-').collect();
    let kb = |part: &str| {
        part.strip_prefix("KB")
            .is_some_and(|n| !n.is_empty() && n.bytes().all(|b| b.is_ascii_digit()))
    };
    matches!(parts.as_slice(), [first, "x64" | "x86" | "arm64"] | [first, "x64" | "x86" | "arm64", "server"] if kb(first))
}

/// The file of `kb` itself among its files. The others are checkpoint updates.
fn own_file(kb: &str, files: &[PathBuf]) -> Result<PathBuf, String> {
    let marker = format!("-{}-", kb.to_ascii_lowercase());
    let name = |file: &PathBuf| {
        file.file_name()
            .unwrap_or_default()
            .to_string_lossy()
            .to_ascii_lowercase()
    };
    files
        .iter()
        .find(|f| name(f).contains(&marker))
        .cloned()
        .ok_or_else(|| {
            let names: Vec<String> = files.iter().map(name).collect();
            format!("{kb}: no package of its own among {}", names.join(", "))
        })
}

fn package_folder(work: &Path, kb: &str, product: &Product, arch: &str) -> PathBuf {
    // The catalog can have other files for a server than for a client under one KB.
    let server = if product.server { "-server" } else { "" };
    work.join("packages").join(format!("{kb}-{arch}{server}"))
}

/// The package of a release: from its page, or from the catalog when the page links none.
fn release_package(
    release: &Release,
    product: &Product,
    arch: &str,
    work: &Path,
    source: &Source,
) -> Result<Package, String> {
    let dir = package_folder(work, &release.kb, product, arch);
    let files = load(&dir, source, || {
        let links = update_catalog::msu_links(&(source.page)(&release.url)?, arch);
        let marker = format!("-{}-", release.kb.to_ascii_lowercase());
        if links.iter().any(|url| url.to_ascii_lowercase().contains(&marker)) {
            return Ok(links);
        }
        catalog_links(&release.kb, product, arch, source)
            .map_err(|e| format!("{} links no {arch} .msu file. {e}", release.url))
    })?;
    Ok(Package {
        file: own_file(&release.kb, &files)?,
        optional: false,
    })
}

/// Everything an image of `revision` needs for `release`, oldest first: a release can ask for an older one, and
/// that one for a servicing stack update.
fn chain(
    release: &Release,
    revision: u32,
    target: &Target,
    releases: &[Release],
    work: &Path,
    source: &Source,
) -> Result<Vec<Package>, String> {
    const MOST: usize = 6;
    let (product, arch) = (target.product, target.platform.as_str());
    let mut wanted: Vec<&Release> = vec![release];
    let mut stacks: Vec<String> = Vec::new();
    let mut at = 0;
    while product.asks_first() && at < wanted.len() {
        let page = (source.page)(&wanted[at].url)?;
        let needed = update_products::prerequisites(&page, &wanted[at].kb);
        for stack in needed.iter().filter(|n| n.stack) {
            if !stacks.contains(&stack.kb) {
                stacks.push(stack.kb.clone());
            }
        }
        for older in update_products::missing(&needed, releases, target.build, revision) {
            if !wanted.iter().any(|r| r.kb == older.kb) {
                wanted.push(older);
            }
        }
        at += 1;
        if wanted.len() > MOST {
            return Err(format!("{}: too many updates must be installed before it", release.kb));
        }
    }
    wanted.sort_by_key(|r| r.revision(target.build));
    let mut packages = Vec::new();
    for kb in &stacks {
        println!("  first {kb}, a servicing stack update");
        let dir = package_folder(work, kb, product, arch);
        let files = load(&dir, source, || catalog_links(kb, product, arch, source))?;
        packages.push(Package {
            file: own_file(kb, &files)?,
            optional: true,
        });
    }
    for older in wanted {
        if older.kb != release.kb {
            println!(
                "  first {} ({}.{})",
                older.kb,
                target.build,
                older.revision(target.build).unwrap_or_default()
            );
        }
        packages.push(release_package(older, product, arch, work, source)?);
    }
    Ok(packages)
}

/// The newest .NET Framework update for an image: its KB and its files.
fn dotnet(target: &Target, source: &Source) -> Result<(String, String), String> {
    let (product, arch) = (target.product, target.platform.as_str());
    let found = update_products::results(&(source.search)(&update_products::dotnet_query(product, arch))?);
    let (entry, kb) = update_products::newest_dotnet(&found, product, arch).ok_or_else(|| {
        format!(
            "no .NET Framework update for {} {arch} in the Microsoft Update Catalog",
            product.name
        )
    })?;
    Ok((kb, entry.id.clone()))
}

/// Which .NET update went into which image, by the hash of the file: the image itself does not say.
const DOTNET: &str = ".rdt-state/image-dotnet.json";

fn dotnet_notes(share: &Path) -> std::collections::BTreeMap<String, String> {
    let read = ensure_plain(share, Path::new(DOTNET)).and_then(|()| fs::read(share.join(DOTNET)));
    read.ok()
        .and_then(|bytes| serde_json::from_slice(&bytes).ok())
        .unwrap_or_default()
}

/// The .NET update that went into this image, as far as anybody noted it.
pub fn noted_dotnet(share: &Path, wim: &Path) -> Option<String> {
    let hash = filehash::current(wim)?;
    dotnet_notes(share).remove(&hash.sha256)
}

fn note_dotnet(share: &Path, sha256: &str, kb: &str) -> Result<(), String> {
    let mut notes = dotnet_notes(share);
    // Only images that are still there: the others never come back with the same hash.
    let (now, _) = targets(share);
    let hashes: Vec<String> = now
        .iter()
        .filter_map(|t| Some(filehash::current(&t.wim)?.sha256))
        .collect();
    notes.retain(|hash, _| hashes.contains(hash));
    notes.insert(sha256.into(), kb.into());
    ensure_plain(share, Path::new(DOTNET)).map_err(|e| e.to_string())?;
    let path = share.join(DOTNET);
    fs::create_dir_all(path.parent().expect("a file has a folder")).map_err(|e| e.to_string())?;
    let text = serde_json::to_vec_pretty(&notes).map_err(|e| e.to_string())?;
    rdt_share::mutation::write_atomic(&path, &text).map_err(|e| e.to_string())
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

/// DISM's 0x800f081e (CBS_E_NOT_APPLICABLE): the update is for something this image does not have.
fn not_applicable(error: &str) -> bool {
    let error = error.to_ascii_lowercase();
    error.contains("0x800f081e") || error.contains("-2146498530")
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

/// Which images to update, and with what.
#[derive(Debug, Clone, Default)]
pub struct Choice {
    /// Names or GUIDs of operating systems, or image files relative to the share. Empty for all.
    pub images: Vec<String>,
    /// Also the newest .NET Framework update.
    pub dotnet: bool,
}

fn plain_path(text: &str) -> String {
    text.trim()
        .replace('\\', "/")
        .trim_start_matches("./")
        .to_ascii_lowercase()
}

/// The chosen ones of `targets`. A name that fits none is an error: it would be updated in vain otherwise.
fn chosen(targets: Vec<Target>, share: &Path, images: &[String]) -> Result<Vec<Target>, String> {
    let fits = |target: &Target, wanted: &str| {
        let file = target.wim.strip_prefix(share).unwrap_or(&target.wim);
        target.names.iter().any(|name| name.eq_ignore_ascii_case(wanted.trim()))
            || plain_path(&file.to_string_lossy()) == plain_path(wanted)
    };
    if let Some(unknown) = images.iter().find(|wanted| !targets.iter().any(|t| fits(t, wanted))) {
        return Err(format!("no image to update is called '{unknown}'"));
    }
    Ok(targets
        .into_iter()
        .filter(|t| images.is_empty() || images.iter().any(|wanted| fits(t, wanted)))
        .collect())
}

/// Service the chosen WIMs of `share` that have newer updates. Returns one line per WIM and note.
pub fn update(
    share: &Path,
    work: &Path,
    dism: &Path,
    runner: &dyn Runner,
    source: &Source,
    choice: &Choice,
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
    if let Ok(share) = crate::share::Share::new(share) {
        crate::osimport::clear_leftovers(&share);
    }
    let (targets, mut report) = targets(share);
    let targets = chosen(targets, share, &choice.images).map_err(|e| format!("{e}\n{}", report.join("\n")))?;
    if !choice.images.is_empty() {
        report.clear();
    }
    if targets.is_empty() {
        return Err(format!(
            "no WIM image to service in {}\n{}",
            share.join("Control").join("OperatingSystems.xml").display(),
            report.join("\n")
        ));
    }
    let mut histories: Vec<(&str, Result<Vec<Release>, String>)> = Vec::new();
    let mut failed = false;
    for (n, target) in targets.iter().enumerate() {
        let shown = target
            .wim
            .strip_prefix(share)
            .unwrap_or(&target.wim)
            .display()
            .to_string();
        let url = target.product.history;
        if !histories.iter().any(|(known, _)| *known == url) {
            let releases = (source.page)(url).map(|page| update_catalog::releases(&page, url));
            histories.push((
                url,
                releases.and_then(|list| match list.is_empty() {
                    true => Err(format!("no release found on {url}")),
                    false => Ok(list),
                }),
            ));
        }
        let releases = &histories.iter().find(|(known, _)| *known == url).expect("just read").1;
        // A page that cannot be read concerns the images of this product only.
        let done = releases
            .as_ref()
            .map_err(Clone::clone)
            .and_then(|releases| look(share, work, dism, runner, source, n, target, releases, choice.dotnet));
        match done {
            Ok(done) => report.push(format!("{shown}: {done}")),
            Err(e) => {
                failed = true;
                report.push(format!("{shown}: failed: {e}"));
            }
        }
    }
    // Several GB each month. The next release brings its own files.
    let before = std::time::SystemTime::now() - PACKAGES_KEPT;
    for old in rdt_share::leftovers::sweep(&work.join("packages"), is_package, before) {
        println!("  removed {}", old.display());
    }
    if failed {
        Err(report.join("\n"))
    } else {
        Ok(report)
    }
}

/// Bring one WIM up to date, if there is something newer, and say what came of it.
#[allow(clippy::too_many_arguments)]
fn look(
    share: &Path,
    work: &Path,
    dism: &Path,
    runner: &dyn Runner,
    source: &Source,
    n: usize,
    target: &Target,
    releases: &[Release],
    with_dotnet: bool,
) -> Result<String, String> {
    let release = update_catalog::newest_for(releases, target.build, target.revision);
    let net = if with_dotnet {
        let (kb, id) = dotnet(target, source)?;
        let has = noted_dotnet(share, &target.wim);
        Some((kb, id)).filter(|(kb, _)| has.as_ref() != Some(kb))
    } else {
        None
    };
    if release.is_none() && net.is_none() {
        let known = releases.iter().any(|r| r.revision(target.build).is_some());
        return Ok(match known {
            true => format!("current ({}.{})", target.build, target.revision),
            false => format!(
                "Microsoft lists no update for build {} ({}), left as it is",
                target.build, target.product.name
            ),
        });
    }
    let wanted = release
        .and_then(|r| r.revision(target.build))
        .unwrap_or(target.revision);
    let kbs: Vec<&str> = release
        .map(|r| r.kb.as_str())
        .into_iter()
        .chain(net.as_ref().map(|(kb, _)| kb.as_str()))
        .collect();
    let kbs = kbs.join(", ");
    println!(
        "{} ({}): {}.{} -> {}.{wanted} ({kbs})",
        target.wim.strip_prefix(share).unwrap_or(&target.wim).display(),
        target.product.name,
        target.build,
        target.revision,
        target.build
    );
    let updates = match release {
        Some(release) => chain(release, target.revision, target, releases, work, source)?,
        None => Vec::new(),
    };
    let mut dotnet = Vec::new();
    if let Some((kb, id)) = &net {
        let dir = package_folder(work, kb, target.product, &target.platform);
        let files = load(&dir, source, || {
            let links = update_products::files(&(source.details)(id)?);
            match links.is_empty() {
                true => Err(format!("{kb}: the Microsoft Update Catalog offers no .msu file")),
                false => Ok(links),
            }
        })?;
        dotnet.extend(files.into_iter().map(|file| Package { file, optional: true }));
    }
    let steps: Vec<Work> = target
        .images
        .iter()
        .filter(|image| image.revision < wanted || !dotnet.is_empty())
        .map(|image| Work {
            index: image.index,
            updates: if image.revision < wanted {
                updates.clone()
            } else {
                Vec::new()
            },
            dotnet: dotnet.clone(),
        })
        .collect();
    let done = service(share, work, dism, runner, n, target, &steps, wanted)?;
    let missed = net.as_ref().filter(|_| !done.as_ref().is_some_and(|done| done.dotnet));
    let missed = missed.map_or(String::new(), |(kb, _)| {
        format!("; the .NET update {kb} does not fit this image")
    });
    let Some(done) = done else {
        return Ok(format!("current ({}.{}){missed}", target.build, target.revision));
    };
    let mut kbs: Vec<&str> = release.map(|r| r.kb.as_str()).into_iter().collect();
    if let Some((kb, _)) = net.as_ref().filter(|_| done.dotnet) {
        kbs.push(kb);
        if let Err(error) = note_dotnet(share, &done.sha256, kb) {
            println!("  the .NET update is in, but not noted: {error}");
        }
    }
    Ok(format!(
        "updated to {}.{wanted} ({}){missed}",
        target.build,
        kbs.join(", ")
    ))
}

/// A WIM that was serviced and published.
struct Serviced {
    sha256: String,
    /// A .NET update went into at least one edition.
    dotnet: bool,
}

/// Service a copy of the WIM and publish it. `None` when nothing fitted: the share keeps its file then.
#[allow(clippy::too_many_arguments)]
fn service(
    share: &Path,
    work: &Path,
    dism: &Path,
    runner: &dyn Runner,
    n: usize,
    target: &Target,
    steps: &[Work],
    wanted: u32,
) -> Result<Option<Serviced>, String> {
    let io = |p: &Path, e: std::io::Error| format!("{}: {e}", p.display());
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
        let mut dotnet = false;
        for step in plan(dism, &copy, &mount, &out, steps, &all) {
            let exports = step.call.args.iter().any(|a| a == "/Export-Image");
            if exports && !dotnet && steps.iter().all(|work| work.updates.is_empty()) {
                return Ok(None);
            }
            if let Err(e) = runner.run(&step.call) {
                let error = e.to_string();
                if step.optional && not_applicable(&error) {
                    println!("  not for this image, skipped: {}", step.call.args[2]);
                    continue;
                }
                if step.call.args.iter().any(|a| a == "/Cleanup-Image") && pending_operations(&error) {
                    println!("  component cleanup skipped: the image has pending operations ({error})");
                    continue;
                }
                let _ = runner.run_cleanup(&discard(dism, &mount));
                return Err(error);
            }
            dotnet |= step.dotnet;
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
            .prefix(crate::osimport::STAGED_IMAGE)
            .tempdir_in(dest_parent)
            .map_err(|e| io(dest_parent, e))?;
        let staged = staging.path().join("serviced.wim");
        rdt_share::share::copy_file(&out, &staged).map_err(|e| io(&staged, e))?;
        let previous = Path::new("Servicing").join("Previous").join(relative);
        // Hours of work wait here: no limit.
        let _lock =
            rdt_share::mutation::ShareLock::acquire(share).map_err(|e| format!("cannot lock the share: {e}"))?;
        ensure_plain(share, relative).map_err(|e| e.to_string())?;
        ensure_plain(share, &previous).map_err(|e| e.to_string())?;
        if identity(&target.wim)? != source_identity {
            return Err("the share's image changed while it was serviced; the share keeps it, run again".into());
        }
        let sha256 = hash.sha256.clone();
        swap_recorded(&target.wim, &staged, &share.join(previous), hash).map(|()| Some(Serviced { sha256, dotnet }))
    })();
    let _ = fs::remove_dir_all(&dir);
    result
}

#[cfg(test)]
mod tests;
