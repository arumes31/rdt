//! Vendor driver packs: find the pack for a model in the vendor's catalog,
//! download and unpack it into the share (`DriverPacks\<Make>\<ModelKey>`),
//! where the engine injects it into the applied OS.
//!
//! Downloading, checking and unpacking run in a Linux container (curl,
//! sha256sum, innoextract, cabextract, 7z), like the unelevated boot image build: no elevation
//! and no HTTP client in RDT itself.

use std::collections::HashMap;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};

use quick_xml::events::Event;
use quick_xml::Reader;

use crate::boot::{docker_volume, Invocation, Runner};

/// Lenovo's catalog of SCCM driver packs per machine type.
pub const LENOVO_CATALOG_URL: &str = "https://download.lenovo.com/cdrt/td/catalogv2.xml";

/// Dell's catalog of driver packs per system SKU (a signed cab holding `DriverPackCatalog.xml`).
pub const DELL_CATALOG_URL: &str = "https://downloads.dell.com/catalog/DriverPackCatalog.cab";
/// HP's catalog of driver pack SoftPaqs per baseboard product.
pub const HP_CATALOG_URL: &str =
    "https://hpia.hpcloud.hp.com/downloads/driverpackcatalog/HPClientDriverPackCatalog.cab";

/// Docker image with the download and unpack tools.
pub const DRIVERTOOLS_IMAGE: &str = "rdt-drivertools:2";
const DRIVERTOOLS_DOCKERFILE: &str = "FROM debian:stable-slim\n\
RUN apt-get update && apt-get install -y --no-install-recommends ca-certificates curl innoextract \
cabextract p7zip-full && rm -rf /var/lib/apt/lists/*\n";

/// A hardware vendor whose driver packs RDT can fetch.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Vendor {
    /// Keyed by machine type, e.g. `21CB`.
    Lenovo,
    /// Keyed by system SKU (`Win32_ComputerSystem.SystemSKUNumber`), e.g. `0A6C`.
    Dell,
    /// Keyed by baseboard product (`Win32_BaseBoard.Product`), e.g. `8B41`.
    Hp,
}

impl Vendor {
    /// The `DriverPacks\<Make>` folder name the engine looks in.
    pub fn make(self) -> &'static str {
        match self {
            Vendor::Lenovo => "Lenovo",
            Vendor::Dell => "Dell",
            Vendor::Hp => "HP",
        }
    }

    /// Catalog URL, the downloaded file name and the XML file to read.
    fn catalog(self) -> (&'static str, &'static str, &'static str) {
        match self {
            Vendor::Lenovo => (LENOVO_CATALOG_URL, "catalogv2.xml", "catalogv2.xml"),
            Vendor::Dell => (DELL_CATALOG_URL, "DriverPackCatalog.cab", "DriverPackCatalog.xml"),
            Vendor::Hp => (
                HP_CATALOG_URL,
                "HPClientDriverPackCatalog.cab",
                "HPClientDriverPackCatalog.xml",
            ),
        }
    }

    /// The packs in `catalog` for the model `key`.
    pub fn packs(self, catalog: &str, key: &str) -> Result<Vec<DriverPack>, quick_xml::Error> {
        match self {
            Vendor::Lenovo => lenovo_packs(catalog, key),
            Vendor::Dell => dell_packs(catalog, key),
            Vendor::Hp => hp_packs(catalog, key),
        }
    }
}

/// One driver pack of a model.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DriverPack {
    pub model: String,
    /// `win10` or `win11`.
    pub os: String,
    /// Windows release the pack targets (`24H2`, `22H2`, `1809`, `*`).
    pub release: String,
    pub date: String,
    pub url: String,
    pub sha256: String,
}

/// The driver packs (`<SCCM>` entries) of every model in Lenovo's catalog
/// that lists `machine_type` (the first four characters of the model, e.g.
/// `21CB`). BIOS and HSA entries are not driver packs and are skipped.
pub fn lenovo_packs(catalog: &str, machine_type: &str) -> Result<Vec<DriverPack>, quick_xml::Error> {
    let mut reader = Reader::from_str(catalog.trim_start_matches('\u{feff}'));
    reader.config_mut().trim_text(true);
    let wanted = machine_type.trim().to_ascii_uppercase();

    let mut packs = Vec::new();
    let mut model = String::new();
    let mut model_packs: Vec<DriverPack> = Vec::new();
    let mut matches = false;
    let mut element = String::new();
    let mut pending: Option<DriverPack> = None;

    loop {
        match reader.read_event()? {
            Event::Start(el) => {
                element = el.local_name().as_ref().to_string();
                let attr = |name: &str| {
                    el.attributes()
                        .flatten()
                        .find(|a| a.key.local_name().as_ref() == name)
                        .map(|a| a.value.to_string())
                        .unwrap_or_default()
                };
                match element.as_str() {
                    "Model" => {
                        model = attr("name");
                        model_packs.clear();
                        matches = false;
                    }
                    "SCCM" => {
                        pending = Some(DriverPack {
                            model: model.clone(),
                            os: attr("os"),
                            release: attr("version"),
                            date: attr("date"),
                            url: String::new(),
                            sha256: attr("crc").to_ascii_lowercase(),
                        })
                    }
                    _ => {}
                }
            }
            Event::Text(t) => {
                let text: &str = t.as_ref();
                match element.as_str() {
                    "Type" if text.trim().eq_ignore_ascii_case(&wanted) => matches = true,
                    "SCCM" => {
                        if let Some(pack) = pending.as_mut() {
                            pack.url.push_str(text.trim());
                        }
                    }
                    _ => {}
                }
            }
            Event::End(el) => match el.local_name().as_ref() {
                "SCCM" => model_packs.extend(pending.take()),
                "Model" if matches => packs.append(&mut model_packs),
                _ => element.clear(),
            },
            Event::Eof => break,
            _ => {}
        }
    }
    Ok(packs)
}

/// Attribute `name` of an element, or "".
fn attr(el: &quick_xml::events::BytesStart, name: &str) -> String {
    el.attributes()
        .flatten()
        .find(|a| a.key.local_name().as_ref() == name)
        .map(|a| a.value.to_string())
        .unwrap_or_default()
}

/// The packs of Dell's `DriverPackCatalog.xml` that list the system SKU
/// `sku` (the `systemID` of a supported model), one per x64 Windows 10/11 OS
/// the pack supports. Dell packs are not per release (`*`).
pub fn dell_packs(catalog: &str, sku: &str) -> Result<Vec<DriverPack>, quick_xml::Error> {
    let mut reader = Reader::from_str(catalog.trim_start_matches('\u{feff}'));
    reader.config_mut().trim_text(true);
    let wanted = sku.trim().to_ascii_uppercase();

    let mut packs = Vec::new();
    let mut base: Option<DriverPack> = None;
    let mut oses: Vec<&str> = Vec::new();
    let mut matches = false;
    let mut in_metadata = false;
    let mut in_sha256 = false;
    loop {
        match reader.read_event()? {
            Event::Start(el) | Event::Empty(el) => match el.local_name().as_ref() {
                "DriverPackage" => {
                    let date = attr(&el, "dateTime");
                    base = Some(DriverPack {
                        model: String::new(),
                        os: String::new(),
                        release: "*".into(),
                        date: date.get(..10).unwrap_or(&date).to_string(),
                        url: format!(
                            "https://downloads.dell.com/{}",
                            attr(&el, "path").trim_start_matches('/')
                        ),
                        sha256: String::new(),
                    });
                    oses.clear();
                    matches = false;
                }
                "OperatingSystem" if attr(&el, "osArch").eq_ignore_ascii_case("x64") => {
                    match attr(&el, "osCode").as_str() {
                        "Windows11" => oses.push("win11"),
                        "Windows10" => oses.push("win10"),
                        _ => {}
                    }
                }
                "Model" if attr(&el, "systemID").trim().eq_ignore_ascii_case(&wanted) => {
                    matches = true;
                    if let Some(b) = base.as_mut() {
                        b.model = attr(&el, "name");
                    }
                }
                "DriverPackMetadataInfo" => in_metadata = true,
                // the pack's own hash; the metadata XML has its own Cryptography block
                "Hash" => in_sha256 = !in_metadata && attr(&el, "algorithm").eq_ignore_ascii_case("SHA256"),
                _ => {}
            },
            Event::Text(t) if in_sha256 => {
                if let Some(b) = base.as_mut() {
                    b.sha256 = t.as_ref().trim().to_ascii_lowercase();
                }
            }
            Event::End(el) => match el.local_name().as_ref() {
                "Hash" => in_sha256 = false,
                "DriverPackMetadataInfo" => in_metadata = false,
                "DriverPackage" => {
                    if let (true, Some(b)) = (matches, base.take()) {
                        packs.extend(oses.iter().map(|os| DriverPack {
                            os: os.to_string(),
                            ..b.clone()
                        }));
                    }
                }
                _ => {}
            },
            Event::Eof => break,
            _ => {}
        }
    }
    Ok(packs)
}

/// `6/22/2026 12:00:00 AM` -> `2026-06-22`.
fn us_date(date: &str) -> String {
    let mut parts = date.split_whitespace().next().unwrap_or("").split('/');
    match (parts.next(), parts.next(), parts.next()) {
        (Some(m), Some(d), Some(y)) => format!("{y}-{m:0>2}-{d:0>2}"),
        _ => date.to_string(),
    }
}

/// The packs of HP's `HPClientDriverPackCatalog.xml` for the baseboard
/// product `product` (one of the comma-separated `SystemId`s of a
/// `ProductOSDriverPack`), joined with their `SoftPaq` for URL and SHA-256.
pub fn hp_packs(catalog: &str, product: &str) -> Result<Vec<DriverPack>, quick_xml::Error> {
    // No reader trimming: it would also cut the spaces around an `&amp;` inside a value.
    let mut reader = Reader::from_str(catalog.trim_start_matches('\u{feff}'));
    let wanted = product.trim();

    let mut softpaqs: HashMap<String, HashMap<String, String>> = HashMap::new();
    let mut products: Vec<HashMap<String, String>> = Vec::new();
    let mut fields: HashMap<String, String> = HashMap::new();
    let mut element = String::new();
    // quick_xml splits `a&amp;b` into Text, GeneralRef and Text events.
    let mut text = String::new();
    loop {
        match reader.read_event()? {
            Event::Start(el) => {
                element = el.local_name().as_ref().to_string();
                text.clear();
                if element == "SoftPaq" || element == "ProductOSDriverPack" {
                    fields.clear();
                }
            }
            Event::Text(t) => text.push_str(&t),
            Event::GeneralRef(r) => match r.resolve_char_ref()? {
                Some(c) => text.push(c),
                None => match quick_xml::escape::resolve_xml_entity(&r) {
                    Some(decoded) => text.push_str(decoded),
                    None => text.push_str(&format!("&{};", &*r)),
                },
            },
            Event::End(el) => {
                if el.local_name().as_ref() == element {
                    fields.insert(element.clone(), text.trim().to_string());
                }
                text.clear();
                match el.local_name().as_ref() {
                    "SoftPaq" => {
                        let f = std::mem::take(&mut fields);
                        softpaqs.insert(f.get("Id").cloned().unwrap_or_default(), f);
                    }
                    "ProductOSDriverPack" => {
                        let ids = fields.get("SystemId").map(String::as_str).unwrap_or("");
                        if ids.split(',').any(|id| id.trim().eq_ignore_ascii_case(wanted)) {
                            products.push(std::mem::take(&mut fields));
                        }
                    }
                    _ => {}
                }
                element.clear();
            }
            Event::Eof => break,
            _ => {}
        }
    }

    let get = |m: &HashMap<String, String>, k: &str| m.get(k).cloned().unwrap_or_default();
    let mut packs = Vec::new();
    for p in &products {
        // `Windows 11 64-bit, 24H2`; IoT/LTSC names have another shape and are skipped
        let os_name = get(p, "OSName");
        let (os, release) = match os_name.split_once(" 64-bit, ") {
            Some(("Windows 11", r)) => ("win11", r),
            Some(("Windows 10", r)) => ("win10", r),
            _ => continue,
        };
        let Some(sp) = softpaqs.get(&get(p, "SoftPaqId")) else {
            continue;
        };
        packs.push(DriverPack {
            model: get(p, "SystemName"),
            os: os.into(),
            release: release.trim().into(),
            date: us_date(&get(sp, "DateReleased")),
            url: get(sp, "Url"),
            sha256: get(sp, "SHA256").to_ascii_lowercase(),
        });
    }
    Ok(packs)
}

/// Sort key of a Windows release: `24H2` -> 2410, `21H1` -> 2104, `1809` -> 1809, `*` -> 0.
fn release_key(release: &str) -> u32 {
    let r = release.trim().to_ascii_uppercase();
    if let Some((year, half)) = r.split_once('H') {
        let year: u32 = year.parse().unwrap_or(0);
        return year * 100 + if half == "1" { 4 } else { 10 };
    }
    r.parse().unwrap_or(0)
}

/// The pack for `os` and `release`: the newest pack for a release up to
/// `release` (Lenovo does not publish one for every release), else the oldest
/// newer one. Packs for another OS never match.
pub fn select_pack<'a>(packs: &'a [DriverPack], os: &str, release: &str) -> Option<&'a DriverPack> {
    let target = release_key(release);
    let candidates = packs
        .iter()
        .filter(|p| p.os.eq_ignore_ascii_case(os) && !p.url.is_empty());
    candidates
        .clone()
        .filter(|p| release_key(&p.release) <= target)
        .max_by_key(|p| (release_key(&p.release), p.date.clone()))
        .or_else(|| candidates.min_by_key(|p| release_key(&p.release)))
}

/// A model key (Lenovo machine type, Dell SKU, HP product) is four ASCII
/// letters or digits; it becomes a folder that Docker empties as `/out`.
pub fn valid_model_key(key: &str) -> bool {
    key.len() == 4 && key.chars().all(|c| c.is_ascii_alphanumeric())
}

/// Where a model's drivers sit in the share, e.g. `DriverPacks\Lenovo\21CB`.
pub fn pack_dir(share: &Path, make: &str, model_key: &str) -> io::Result<PathBuf> {
    if !valid_model_key(model_key) {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            format!("invalid {make} model key '{model_key}': expected four letters or digits"),
        ));
    }
    Ok(share
        .join("DriverPacks")
        .join(make)
        .join(model_key.to_ascii_uppercase()))
}

/// A quoted shell word; URLs come from the vendor's catalog.
fn sh_quote(s: &str) -> String {
    format!("'{}'", s.replace('\'', r"'\''"))
}

fn docker_build(docker_dir: &Path) -> Invocation {
    Invocation {
        program: "docker".into(),
        args: vec![
            "build".into(),
            "-q".into(),
            "-t".into(),
            DRIVERTOOLS_IMAGE.into(),
            docker_dir.display().to_string(),
        ],
    }
}

/// The `docker run` that downloads `url` to `/work/<file>` and, for a cab,
/// extracts it there.
fn download(work_dir: &Path, url: &str, file: &str) -> Invocation {
    let mut script = format!("set -e; curl -fsSL -o /work/{file} {}", sh_quote(url));
    if file.ends_with(".cab") {
        script.push_str(&format!("; cabextract -q -d /work /work/{file}"));
    }
    Invocation {
        program: "docker".into(),
        args: vec![
            "run".into(),
            "--rm".into(),
            "-v".into(),
            docker_volume(work_dir, "/work"),
            DRIVERTOOLS_IMAGE.into(),
            "sh".into(),
            "-c".into(),
            script,
        ],
    }
}

/// Docker steps that download `pack`, check its SHA-256 and unpack its
/// drivers into `dest`. The old pack is only removed once the new one is
/// fully copied, so a failed download or copy keeps the model's drivers.
pub fn plan_pack_fetch(
    vendor: Vendor,
    docker_dir: &Path,
    work_dir: &Path,
    pack: &DriverPack,
    dest: &Path,
) -> Vec<Invocation> {
    let unpack = match vendor {
        // Inno Setup installers that extract to {code:GetExtractPath}: take that folder's content.
        Vendor::Lenovo => {
            "innoextract -s -d /work/x /work/pack.exe; \
src=$(find /work/x -mindepth 1 -maxdepth 1 -type d | head -1)"
        }
        Vendor::Dell if pack.url.to_ascii_lowercase().ends_with(".cab") => {
            "cabextract -q -d /work/x /work/pack.exe; src=/work/x"
        }
        // Dell's exe packs and HP's SoftPaqs are self-extractors 7-Zip opens.
        Vendor::Dell | Vendor::Hp => "7z x -y -bd -o/work/x /work/pack.exe >/dev/null; src=/work/x",
    };
    let script = format!(
        "set -e; curl -fsSL -o /work/pack.exe {url}; \
echo {sha}'  /work/pack.exe' | sha256sum -c -; \
rm -rf /work/x; {unpack}; \
[ -n \"$src\" ] || src=/work/x; \
ls -A \"$src\" | grep -q . || {{ echo 'the driver pack extracted no files' >&2; exit 1; }}; \
rm -rf /out/.new; mkdir /out/.new; cp -a \"$src\"/. /out/.new/; \
find /out -mindepth 1 -maxdepth 1 ! -name .new -exec rm -rf {{}} +; \
find /out/.new -mindepth 1 -maxdepth 1 -exec mv -t /out {{}} +; rmdir /out/.new; \
rm -rf /work/x /work/pack.exe",
        url = sh_quote(&pack.url),
        sha = sh_quote(&pack.sha256),
    );
    vec![
        docker_build(docker_dir),
        Invocation {
            program: "docker".into(),
            args: vec![
                "run".into(),
                "--rm".into(),
                "-v".into(),
                docker_volume(work_dir, "/work"),
                "-v".into(),
                docker_volume(dest, "/out"),
                DRIVERTOOLS_IMAGE.into(),
                "sh".into(),
                "-c".into(),
                script,
            ],
        },
    ]
}

/// Result of [`fetch`].
#[derive(Debug)]
pub struct Fetched {
    pub pack: DriverPack,
    pub dest: PathBuf,
}

/// The vendor's catalog XML: `catalog` if given, else downloaded into `work_dir`.
fn load_catalog(vendor: Vendor, work_dir: &Path, catalog: Option<&Path>, runner: &dyn Runner) -> io::Result<String> {
    let docker_dir = work_dir.join("docker");
    fs::create_dir_all(&docker_dir)?;
    fs::write(docker_dir.join("Dockerfile"), DRIVERTOOLS_DOCKERFILE)?;
    let path = match catalog {
        Some(path) => path.to_path_buf(),
        None => {
            let (url, file, xml) = vendor.catalog();
            runner.run(&docker_build(&docker_dir))?;
            runner.run(&download(work_dir, url, file))?;
            work_dir.join(xml)
        }
    };
    fs::read_to_string(path)
}

/// The pack for the model `key` in `catalog`.
fn find_pack(vendor: Vendor, catalog: &str, key: &str, os: &str, release: &str) -> io::Result<DriverPack> {
    let make = vendor.make();
    let packs = vendor
        .packs(catalog, key)
        .map_err(|e| io::Error::other(format!("{make} catalog: {e}")))?;
    select_pack(&packs, os, release).cloned().ok_or_else(|| {
        io::Error::new(
            io::ErrorKind::NotFound,
            format!("no {os} driver pack for {make} model {key} in the catalog"),
        )
    })
}

/// Unpack `pack` into `DriverPacks\<Make>\<key>` and record it in `DriverPack.txt`.
fn install(
    vendor: Vendor,
    share: &Path,
    work_dir: &Path,
    key: &str,
    pack: DriverPack,
    runner: &dyn Runner,
) -> io::Result<Fetched> {
    let dest = pack_dir(share, vendor.make(), key)?;
    fs::create_dir_all(&dest)?;
    for step in plan_pack_fetch(vendor, &work_dir.join("docker"), work_dir, &pack, &dest) {
        runner.run(&step)?;
    }
    crate::mutation::write_atomic(
        &dest.join("DriverPack.txt"),
        format!(
            "Model={}\r\nOS={}\r\nRelease={}\r\nDate={}\r\nUrl={}\r\nSHA256={}\r\n",
            pack.model, pack.os, pack.release, pack.date, pack.url, pack.sha256
        )
        .as_bytes(),
    )?;
    crate::progress::checkpoint(&dest);
    Ok(Fetched { pack, dest })
}

/// Download `vendor`'s catalog, pick the pack for the model `key`, `os` and
/// `release`, and unpack it into `DriverPacks\<Make>\<key>` of `share`.
/// `catalog` uses a local copy of the catalog XML instead of downloading it.
#[allow(clippy::too_many_arguments)]
pub fn fetch(
    vendor: Vendor,
    share: &Path,
    work_dir: &Path,
    key: &str,
    os: &str,
    release: &str,
    catalog: Option<&Path>,
    runner: &dyn Runner,
) -> io::Result<Fetched> {
    let xml = load_catalog(vendor, work_dir, catalog, runner)?;
    let pack = find_pack(vendor, &xml, key, os, release)?;
    install(vendor, share, work_dir, key, pack, runner)
}

/// What [`sync`] did for one model.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SyncOutcome {
    Unchanged,
    Updated(DriverPack),
    Added(DriverPack),
    Failed(String),
}

/// Models to keep current: every `DriverPacks\<Make>\<Key>` folder plus the
/// `<Make> <Key>` lines of `DriverPacks\Models.txt` (new models, also
/// reported there by the engine when it meets a model without a pack).
/// Keys are not checked here: [`sync`] reports an invalid one as failed.
pub fn sync_models(share: &Path) -> Vec<(Vendor, String)> {
    let root = share.join("DriverPacks");
    let vendors = [Vendor::Lenovo, Vendor::Dell, Vendor::Hp];
    let mut models: Vec<(Vendor, String)> = Vec::new();
    let mut add = |vendor: Vendor, key: &str| {
        let key = key.trim().to_ascii_uppercase();
        if !key.is_empty() && !models.contains(&(vendor, key.clone())) {
            models.push((vendor, key));
        }
    };
    for vendor in vendors {
        if let Ok(entries) = fs::read_dir(root.join(vendor.make())) {
            for entry in entries.flatten().filter(|e| e.path().is_dir()) {
                add(vendor, &entry.file_name().to_string_lossy());
            }
        }
    }
    for line in fs::read_to_string(root.join("Models.txt")).unwrap_or_default().lines() {
        let mut words = line.split_whitespace();
        let (Some(make), Some(key)) = (words.next(), words.next()) else {
            continue;
        };
        if make.starts_with('#') {
            continue;
        }
        if let Some(vendor) = vendors.into_iter().find(|v| v.make().eq_ignore_ascii_case(make)) {
            add(vendor, key);
        }
    }
    models
}

/// The `Key=Value` lines of a model's `DriverPack.txt`.
fn recorded(dir: &Path, name: &str) -> Option<String> {
    let text = fs::read_to_string(dir.join("DriverPack.txt")).ok()?;
    text.lines()
        .find_map(|l| l.strip_prefix(&format!("{name}=")).map(|v| v.trim().to_string()))
}

/// Bring every model of [`sync_models`] up to the newest pack in its vendor's
/// catalog for `os`/`release`; each catalog is read once. A model already on
/// the catalog's pack (same SHA-256) is not downloaded again. `catalogs`
/// supplies local catalog copies instead of downloading.
pub fn sync(
    share: &Path,
    work_dir: &Path,
    os: &str,
    release: &str,
    catalogs: &[(Vendor, PathBuf)],
    runner: &dyn Runner,
) -> Vec<(Vendor, String, SyncOutcome)> {
    let models = sync_models(share);
    let mut report = Vec::new();
    for vendor in [Vendor::Lenovo, Vendor::Dell, Vendor::Hp] {
        let keys: Vec<&String> = models.iter().filter(|(v, _)| *v == vendor).map(|(_, k)| k).collect();
        if keys.is_empty() {
            continue;
        }
        let local = catalogs.iter().find(|(v, _)| *v == vendor).map(|(_, p)| p.as_path());
        let xml = match load_catalog(vendor, work_dir, local, runner) {
            Ok(xml) => xml,
            Err(e) => {
                for key in keys {
                    report.push((vendor, key.clone(), SyncOutcome::Failed(format!("catalog: {e}"))));
                }
                continue;
            }
        };
        for key in keys {
            let dir = match pack_dir(share, vendor.make(), key) {
                Ok(dir) => dir,
                Err(e) => {
                    report.push((vendor, key.clone(), SyncOutcome::Failed(e.to_string())));
                    continue;
                }
            };
            let outcome = match find_pack(vendor, &xml, key, os, release) {
                Err(e) => SyncOutcome::Failed(e.to_string()),
                Ok(pack) if recorded(&dir, "SHA256").as_deref() == Some(pack.sha256.as_str()) => SyncOutcome::Unchanged,
                Ok(pack) => {
                    let had = recorded(&dir, "SHA256").is_some();
                    match install(vendor, share, work_dir, key, pack, runner) {
                        Ok(f) if had => SyncOutcome::Updated(f.pack),
                        Ok(f) => SyncOutcome::Added(f.pack),
                        Err(e) => SyncOutcome::Failed(e.to_string()),
                    }
                }
            };
            report.push((vendor, key.clone(), outcome));
        }
    }
    report
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::RefCell;

    const CATALOG: &str = "\u{feff}\n<ModelList version=\"1.0\">\n\
 <Model name=\"ThinkCentre M715Q\" arch=\"AMD\"><Types><Type>10M4</Type></Types>\n\
  <SCCM os=\"win10\" version=\"*\" date=\"2018-04-30\" crc=\"AA\">https://x/m715q.exe</SCCM></Model>\n\
 <Model name=\"ThinkPad X1 Carbon 10TH Gen\" arch=\"Intel\"><Types><Type>21CB</Type><Type>21CC</Type></Types>\n\
  <BIOS version=\"1.58\" crc=\"BB\">https://x/bios.exe</BIOS>\n\
  <SCCM os=\"win10\" version=\"22H2\" date=\"2024-03-27\" crc=\"CC\">https://x/w10_22h2.exe</SCCM>\n\
  <SCCM os=\"win11\" version=\"22H2\" date=\"2023-10-03\" crc=\"DD\">https://x/w11_22.exe</SCCM>\n\
  <SCCM os=\"win11\" version=\"24H2\" date=\"2024-07-17\" crc=\"EE\">https://x/w11_24.exe</SCCM>\n\
  <SCCM os=\"win11\" version=\"25H2\" date=\"2025-12-23\" crc=\"FF\">https://x/w11_25.exe</SCCM>\n\
  <HSA os=\"win11\" version=\"22H2\" crc=\"00\">https://x/hsa.exe</HSA>\n\
 </Model>\n</ModelList>\n";

    #[test]
    fn finds_the_packs_of_a_machine_type() {
        let packs = lenovo_packs(CATALOG, "21cc").unwrap();
        assert_eq!(packs.len(), 4, "SCCM packs only, no BIOS/HSA: {packs:?}");
        assert!(packs.iter().all(|p| p.model == "ThinkPad X1 Carbon 10TH Gen"));
        assert_eq!(packs[2].url, "https://x/w11_24.exe");
        assert_eq!(packs[2].sha256, "ee");
        assert!(lenovo_packs(CATALOG, "9999").unwrap().is_empty());
    }

    #[test]
    fn selects_the_release_or_the_closest_older_one() {
        let packs = lenovo_packs(CATALOG, "21CB").unwrap();
        assert_eq!(select_pack(&packs, "win11", "24H2").unwrap().release, "24H2");
        assert_eq!(select_pack(&packs, "win11", "23H2").unwrap().release, "22H2");
        assert_eq!(select_pack(&packs, "win11", "26H1").unwrap().release, "25H2");
        // older than every pack: take the oldest one rather than nothing
        assert_eq!(select_pack(&packs, "win11", "21H2").unwrap().release, "22H2");
        assert_eq!(
            select_pack(&packs, "win10", "22H2").unwrap().url,
            "https://x/w10_22h2.exe"
        );
        let m715q = lenovo_packs(CATALOG, "10M4").unwrap();
        assert!(select_pack(&m715q, "win11", "24H2").is_none(), "no win11 pack");
        assert_eq!(select_pack(&m715q, "win10", "22H2").unwrap().release, "*");
    }

    #[test]
    fn release_keys_order_both_naming_schemes() {
        assert!(release_key("1809") < release_key("2004"));
        assert!(release_key("2004") < release_key("20H2"));
        assert!(release_key("21H1") < release_key("21H2"));
        assert_eq!(release_key("*"), 0);
    }

    struct Recording(RefCell<Vec<Invocation>>);
    impl Runner for Recording {
        fn run(&self, invocation: &Invocation) -> io::Result<()> {
            self.0.borrow_mut().push(invocation.clone());
            Ok(())
        }
    }

    #[test]
    fn fetch_unpacks_into_the_model_folder_and_records_the_pack() {
        let tmp = std::env::temp_dir().join(format!("rdt-drivers-{}", std::process::id()));
        let _ = fs::remove_dir_all(&tmp);
        let share = tmp.join("share");
        let work = tmp.join("work");
        fs::create_dir_all(&work).unwrap();
        let catalog = tmp.join("catalog.xml");
        fs::write(&catalog, CATALOG).unwrap();

        let runner = Recording(RefCell::new(Vec::new()));
        let fetched = fetch(
            Vendor::Lenovo,
            &share,
            &work,
            "21cb",
            "win11",
            "24H2",
            Some(&catalog),
            &runner,
        )
        .unwrap();
        assert_eq!(fetched.dest, share.join("DriverPacks").join("Lenovo").join("21CB"));
        let calls = runner.0.into_inner();
        assert_eq!(calls.len(), 2, "build + unpack, no catalog download");
        let script = calls[1].args.last().unwrap();
        assert!(
            script.contains("curl -fsSL -o /work/pack.exe 'https://x/w11_24.exe'"),
            "{script}"
        );
        assert!(
            script.contains("echo 'ee''  /work/pack.exe' | sha256sum -c -"),
            "{script}"
        );
        assert!(
            calls[1]
                .args
                .iter()
                .any(|a| a.ends_with("DriverPacks/Lenovo/21CB:/out")),
            "{:?}",
            calls[1].args
        );
        let record = fs::read_to_string(fetched.dest.join("DriverPack.txt")).unwrap();
        assert!(record.contains("Release=24H2"));
        fs::remove_dir_all(&tmp).unwrap();
    }

    // Real entries from DriverPackCatalog.xml (descriptions trimmed).
    const DELL: &str = "<DriverPackManifest baseLocation=\"downloads.dell.com\">\n\
  <DriverPackage format=\"exe\" hashMD5=\"CBDE\" size=\"627277824\" dateTime=\"2026-12-07T23:43:58\" dellVersion=\"A02\" path=\"FOLDER15180980M/1/P316265-7D86W_Win11_1.0_A02.exe\" releaseID=\"7D86W\" type=\"win\">\n\
    <Name><Display lang=\"en\"><![CDATA[P316265-7D86W_Win11_1.0_A02.exe]]></Display></Name>\n\
    <SupportedOperatingSystems>\n\
      <OperatingSystem osCode=\"Windows11\" osVendor=\"Microsoft\" osArch=\"x64\" osType=\"client\"><Display lang=\"en\"><![CDATA[ Windows 11 x64 ]]></Display></OperatingSystem>\n\
    </SupportedOperatingSystems>\n\
    <SupportedSystems>\n\
      <Brand key=\"4\" prefix=\"DP\"><Model systemID=\"0E2A\" name=\"Dell Pro 3 16 P316265\" rtsDate=\"2026-05-27T16:00:00\"/></Brand>\n\
      <Brand key=\"4\" prefix=\"DP\"><Model systemID=\"0E5E\" name=\"Dell Pro 3 16 P316265\" rtsDate=\"2026-05-27T16:00:00\"/></Brand>\n\
    </SupportedSystems>\n\
    <Cryptography>\n\
      <Hash algorithm=\"MD5\">CBDE9CE96B213B99D5EA9524341BB296</Hash>\n\
      <Hash algorithm=\"SHA256\">ACAA37008895DB1196A8A224A95CC55D3FBA8C627F3813C7807873DC4B6227BA</Hash>\n\
    </Cryptography>\n\
    <DriverPackMetadataInfo><Size>1</Size><Cryptography><Hash algorithm=\"SHA256\">81C975BD</Hash></Cryptography></DriverPackMetadataInfo>\n\
  </DriverPackage>\n\
  <DriverPackage format=\"cab\" dateTime=\"2025-01-02T00:00:00\" path=\"FOLDER1/1/Latitude-5455-21T49_Win11_1.0_A00.cab\" type=\"win\">\n\
    <SupportedOperatingSystems>\n\
      <OperatingSystem osCode=\"Windows11\" osArch=\"ARM64\"></OperatingSystem>\n\
      <OperatingSystem osCode=\"Windows10\" osArch=\"x64\"></OperatingSystem>\n\
    </SupportedOperatingSystems>\n\
    <SupportedSystems><Brand><Model systemID=\"0E2A\" name=\"Old Pack\"></Model></Brand></SupportedSystems>\n\
    <Cryptography><Hash algorithm=\"SHA256\">AB</Hash></Cryptography>\n\
  </DriverPackage>\n\
</DriverPackManifest>\n";

    // Real entries from HPClientDriverPackCatalog.xml.
    const HP: &str = "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n<NewDataSet>\n\
<HPClientDriverPackCatalog SchemaVersion=\"1.0.0.0\">\n<SoftPaqList>\n\
  <SoftPaq><Id>sp142807</Id><Name>HP ProBook 4x5 G7 Windows 11 Driver Pack</Name><DateReleased>9/27/2022 12:00:00 AM</DateReleased>\n\
    <Url>https://ftp.hp.com/pub/softpaq/sp142501-143000/sp142807.exe</Url><MD5>X</MD5>\n\
    <SHA256>89692D165C4A886BD4E23DA26A7739B21BE28A5DBDEBE06EAC46482B3797B31C</SHA256></SoftPaq>\n\
  <SoftPaq><Id>sp1</Id><Name>W10</Name><DateReleased>1/2/2021 12:00:00 AM</DateReleased><Url>https://x/sp1.exe</Url><SHA256>AA</SHA256></SoftPaq>\n\
</SoftPaqList>\n<ProductOSDriverPackList>\n\
  <ProductOSDriverPack><SystemId>8861,8A8E</SystemId><SystemName>HP ProBook 445 G7</SystemName><OSName>Windows 11 64-bit, 22H2</OSName><SoftPaqId>sp142807</SoftPaqId></ProductOSDriverPack>\n\
  <ProductOSDriverPack><SystemId>8a8e</SystemId><SystemName>HP ProBook 445 G7</SystemName><OSName>Windows 10 64-bit, 21H2</OSName><SoftPaqId>sp1</SoftPaqId></ProductOSDriverPack>\n\
  <ProductOSDriverPack><SystemId>8A8E</SystemId><SystemName>HP ProBook 445 G7</SystemName><OSName>Windows 11 IoT Enterprise 24H2 LTSC, 64-bit</OSName><SoftPaqId>sp1</SoftPaqId></ProductOSDriverPack>\n\
  <ProductOSDriverPack><SystemId>8B7C</SystemId><SystemName>Other</SystemName><OSName>Windows 11 64-bit, 24H2</OSName><SoftPaqId>sp1</SoftPaqId></ProductOSDriverPack>\n\
</ProductOSDriverPackList>\n</HPClientDriverPackCatalog>\n</NewDataSet>\n";

    #[test]
    fn finds_dell_packs_by_sku() {
        let packs = dell_packs(DELL, "0e5e").unwrap();
        assert_eq!(packs.len(), 1, "{packs:?}");
        let p = &packs[0];
        assert_eq!(p.model, "Dell Pro 3 16 P316265");
        assert_eq!(
            (p.os.as_str(), p.release.as_str(), p.date.as_str()),
            ("win11", "*", "2026-12-07")
        );
        assert_eq!(
            p.url,
            "https://downloads.dell.com/FOLDER15180980M/1/P316265-7D86W_Win11_1.0_A02.exe"
        );
        assert_eq!(
            p.sha256, "acaa37008895db1196a8a224a95cc55d3fba8c627f3813c7807873dc4b6227ba",
            "not the metadata hash"
        );
        // 0E2A also has an older pack: x64 Windows 10 only (the ARM64 OS is skipped)
        let packs = dell_packs(DELL, "0E2A").unwrap();
        assert_eq!(packs.len(), 2);
        assert_eq!(select_pack(&packs, "win11", "24H2").unwrap().date, "2026-12-07");
        assert_eq!(select_pack(&packs, "win10", "22H2").unwrap().sha256, "ab");
        assert!(dell_packs(DELL, "FFFF").unwrap().is_empty());
    }

    #[test]
    fn finds_hp_packs_by_product() {
        let packs = hp_packs(HP, "8a8e").unwrap();
        assert_eq!(packs.len(), 2, "IoT entries skipped: {packs:?}");
        let w11 = select_pack(&packs, "win11", "24H2").unwrap();
        assert_eq!((w11.release.as_str(), w11.date.as_str()), ("22H2", "2022-09-27"));
        assert_eq!(w11.url, "https://ftp.hp.com/pub/softpaq/sp142501-143000/sp142807.exe");
        assert_eq!(
            w11.sha256,
            "89692d165c4a886bd4e23da26a7739b21be28a5dbdebe06eac46482b3797b31c"
        );
        assert_eq!(select_pack(&packs, "win10", "22H2").unwrap().url, "https://x/sp1.exe");
        assert_eq!(hp_packs(HP, "8861").unwrap().len(), 1);
        assert!(hp_packs(HP, "9999").unwrap().is_empty());
        let amp = HP
            .replace("https://x/sp1.exe", "https://x/a?b=1&amp;c=&#50;")
            .replace("HP ProBook 445 G7", "HP ProBook &amp; Elite");
        let packs = hp_packs(&amp, "8a8e").unwrap();
        assert_eq!(select_pack(&packs, "win10", "22H2").unwrap().url, "https://x/a?b=1&c=2");
        assert_eq!(packs[0].model, "HP ProBook & Elite");
    }

    #[test]
    fn unpacks_each_vendor_format_with_its_tool() {
        let p = |url: &str| DriverPack {
            url: url.into(),
            sha256: "ab".into(),
            ..lenovo_packs(CATALOG, "21CB").unwrap()[0].clone()
        };
        let script = |v, url| {
            plan_pack_fetch(v, Path::new("d"), Path::new("w"), &p(url), Path::new("o"))[1]
                .args
                .last()
                .unwrap()
                .clone()
        };
        assert!(script(Vendor::Lenovo, "https://x/a.exe").contains("innoextract"));
        assert!(script(Vendor::Dell, "https://x/a.CAB").contains("cabextract -q -d /work/x"));
        assert!(script(Vendor::Dell, "https://x/a.exe").contains("7z x"));
        assert!(script(Vendor::Hp, "https://x/sp1.exe").contains("7z x"));
        // A flat Lenovo pack has no subfolder: copy /work/x, never the container root.
        let lenovo = script(Vendor::Lenovo, "https://x/a.exe");
        let guard = lenovo.find("[ -n \"$src\" ] || src=/work/x").unwrap();
        assert!(guard < lenovo.find("cp -a").unwrap());
        for v in [Vendor::Lenovo, Vendor::Dell, Vendor::Hp] {
            let s = script(v, "https://x/a.exe");
            assert!(s.find("ls -A \"$src\" | grep -q .").unwrap() < s.find("rm -rf /out/.new").unwrap());
        }
        let dl = download(Path::new("w"), HP_CATALOG_URL, "HPClientDriverPackCatalog.cab");
        assert!(dl
            .args
            .last()
            .unwrap()
            .contains("cabextract -q -d /work /work/HPClientDriverPackCatalog.cab"));
    }

    #[test]
    fn rejects_model_keys_that_leave_the_vendor_folder() {
        for key in ["..", "../..", "21/B", "21\\B", "21CB/..", "", "21CB1"] {
            assert!(pack_dir(Path::new("s"), "Lenovo", key).is_err(), "{key}");
        }
        assert!(pack_dir(Path::new("s"), "Lenovo", "21cb")
            .unwrap()
            .ends_with("DriverPacks/Lenovo/21CB"));

        // A hostile Models.txt line is reported and never reaches Docker.
        let tmp = tempfile::tempdir().unwrap();
        let share = tmp.path().join("share");
        fs::create_dir_all(share.join("DriverPacks")).unwrap();
        fs::write(
            share.join("DriverPacks").join("Models.txt"),
            "Lenovo ../..
",
        )
        .unwrap();
        let catalog = tmp.path().join("catalog.xml");
        fs::write(&catalog, CATALOG).unwrap();
        let runner = Recording(RefCell::new(Vec::new()));
        let report = sync(
            &share,
            tmp.path(),
            "win11",
            "24H2",
            &[(Vendor::Lenovo, catalog)],
            &runner,
        );
        assert!(
            matches!(report.as_slice(), [(Vendor::Lenovo, key, SyncOutcome::Failed(_))] if key == "../.."),
            "{report:?}"
        );
        assert!(runner.0.into_inner().is_empty());
    }

    #[test]
    fn quotes_shell_words() {
        assert_eq!(sh_quote("a'b"), r"'a'\''b'");
    }

    #[test]
    fn sync_updates_changed_packs_and_adds_listed_models() {
        let tmp = std::env::temp_dir().join(format!("rdt-sync-{}", std::process::id()));
        let _ = fs::remove_dir_all(&tmp);
        let share = tmp.join("share");
        let work = tmp.join("work");
        fs::create_dir_all(&work).unwrap();
        let catalog = tmp.join("catalog.xml");
        fs::write(&catalog, CATALOG).unwrap();
        // 21CB is on an old pack, 10M4 has no win11 pack, 21CC is listed but not downloaded yet
        let old = share.join("DriverPacks").join("Lenovo").join("21CB");
        fs::create_dir_all(&old).unwrap();
        fs::write(old.join("DriverPack.txt"), "SHA256=dd\r\n").unwrap();
        fs::create_dir_all(share.join("DriverPacks").join("Lenovo").join("10M4")).unwrap();
        fs::write(
            share.join("DriverPacks").join("Models.txt"),
            "# new models\nlenovo 21cc\nAcme 1234\n",
        )
        .unwrap();

        let runner = Recording(RefCell::new(Vec::new()));
        let catalogs = [(Vendor::Lenovo, catalog.clone())];
        let report = sync(&share, &work, "win11", "24H2", &catalogs, &runner);
        let outcome = |key: &str| {
            report
                .iter()
                .find(|(_, k, _)| k == key)
                .map(|(_, _, o)| o.clone())
                .unwrap()
        };
        assert!(
            matches!(outcome("21CB"), SyncOutcome::Updated(p) if p.release == "24H2"),
            "{report:?}"
        );
        assert!(matches!(outcome("21CC"), SyncOutcome::Added(_)), "{report:?}");
        assert!(matches!(outcome("10M4"), SyncOutcome::Failed(_)), "{report:?}");
        assert_eq!(report.len(), 3, "unknown makes are ignored: {report:?}");

        // a second run finds both packs current and downloads nothing
        let again = Recording(RefCell::new(Vec::new()));
        let report = sync(&share, &work, "win11", "24H2", &catalogs, &again);
        assert!(
            report
                .iter()
                .filter(|(_, k, _)| k != "10M4")
                .all(|(_, _, o)| *o == SyncOutcome::Unchanged),
            "{report:?}"
        );
        assert!(again.0.into_inner().is_empty());
        fs::remove_dir_all(&tmp).unwrap();
    }
}
