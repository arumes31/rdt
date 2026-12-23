//! Vendor driver packs: find the pack for a model in the vendor's catalog,
//! download and unpack it into the share (`DriverPacks\<Make>\<ModelKey>`),
//! where the engine injects it into the applied OS.
//!
//! Downloading, checking and unpacking run in a Linux container (curl,
//! sha256sum, innoextract, cabextract, 7z), like the unelevated boot image build: no elevation
//! and no HTTP client in RDT itself.

use std::collections::HashMap;
use std::fmt::Write as _;
use std::fs;
use std::io::{self, Read};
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
    let wanted = machine_type.trim().to_ascii_uppercase();

    let mut packs = Vec::new();
    let mut model = String::new();
    let mut model_packs: Vec<DriverPack> = Vec::new();
    let mut matches = false;
    let mut element = String::new();
    let mut text = String::new();
    let mut pending: Option<DriverPack> = None;

    loop {
        match reader.read_event()? {
            Event::Start(el) => {
                element = el.local_name().as_ref().to_string();
                text.clear();
                match element.as_str() {
                    "Model" => {
                        model = attr(&el, "name");
                        model_packs.clear();
                        matches = false;
                    }
                    "SCCM" => {
                        pending = Some(DriverPack {
                            model: model.clone(),
                            os: attr(&el, "os"),
                            release: attr(&el, "version"),
                            date: attr(&el, "date"),
                            url: String::new(),
                            sha256: attr(&el, "crc").to_ascii_lowercase(),
                        })
                    }
                    _ => {}
                }
            }
            Event::Text(t) => text.push_str(&t),
            Event::CData(c) => text.push_str(&c),
            Event::GeneralRef(r) => match r.resolve_char_ref()? {
                Some(c) => text.push(c),
                None => match quick_xml::escape::resolve_xml_entity(&r) {
                    Some(decoded) => text.push_str(decoded),
                    None => text.push_str(&format!("&{};", &*r)),
                },
            },
            Event::End(el) => match el.local_name().as_ref() {
                "Type" => {
                    if text.trim().eq_ignore_ascii_case(&wanted) {
                        matches = true;
                    }
                    text.clear();
                    element.clear();
                }
                "SCCM" => {
                    if let Some(mut pack) = pending.take() {
                        pack.url = text.trim().to_string();
                        model_packs.push(pack);
                    }
                    text.clear();
                    element.clear();
                }
                "Model" => {
                    if matches {
                        packs.append(&mut model_packs);
                    }
                    text.clear();
                    element.clear();
                }
                _ => {
                    text.clear();
                    element.clear();
                }
            },
            Event::Eof => break,
            _ => {}
        }
    }
    Ok(packs)
}

/// Attribute `name` of an element, unescaped, or "".
fn attr(el: &quick_xml::events::BytesStart, name: &str) -> String {
    el.attributes()
        .flatten()
        .find(|a| a.key.local_name().as_ref() == name)
        .map(|a| {
            a.normalized_value(quick_xml::XmlVersion::Explicit1_0)
                .map(|v| v.into_owned())
                .unwrap_or_else(|_| a.value.to_string())
        })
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
            Event::Start(el) => match el.local_name().as_ref() {
                "DriverPackage" => {
                    let path = attr(&el, "path");
                    let path = path.trim().trim_start_matches('/');
                    base = (!path.is_empty()).then(|| {
                        let date = attr(&el, "dateTime");
                        DriverPack {
                            model: String::new(),
                            os: String::new(),
                            release: "*".into(),
                            date: date.get(..10).unwrap_or(&date).to_string(),
                            url: format!("https://downloads.dell.com/{path}"),
                            sha256: String::new(),
                        }
                    });
                    oses.clear();
                    matches = false;
                    in_metadata = false;
                    in_sha256 = false;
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
                // Only Start enters a block; self-closing tags emit no End event.
                "DriverPackMetadataInfo" => in_metadata = true,
                // the pack's own hash; the metadata XML has its own Cryptography block
                "Hash" => in_sha256 = !in_metadata && attr(&el, "algorithm").eq_ignore_ascii_case("SHA256"),
                _ => {}
            },
            Event::Empty(el) => match el.local_name().as_ref() {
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
                if el.local_name().as_ref() == element
                    && matches!(
                        element.as_str(),
                        "Id" | "DateReleased" | "Url" | "SHA256" | "SystemId" | "OSName" | "SoftPaqId" | "SystemName"
                    )
                {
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
        .max_by(|a, b| {
            release_key(&a.release)
                .cmp(&release_key(&b.release))
                .then_with(|| a.date.cmp(&b.date))
        })
        .or_else(|| {
            candidates.min_by(|a, b| {
                release_key(&a.release)
                    .cmp(&release_key(&b.release))
                    .then_with(|| b.date.cmp(&a.date))
            })
        })
}

/// A model key (Lenovo machine type, Dell SKU, HP product) is four ASCII
/// letters or digits.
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
pub(crate) fn sh_quote(s: &str) -> String {
    format!("'{}'", s.replace('\'', r"'\''"))
}

fn valid_https_url(url: &str) -> bool {
    url.starts_with("https://") && !url.bytes().any(|b| b <= b' ' || b == 0x7f)
}

fn valid_sha256(sha: &str) -> bool {
    sha.len() == 64 && sha.bytes().all(|b| b.is_ascii_hexdigit())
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
    let mut script = format!(
        "set -e; trap 'status=$?; [ \"$status\" -eq 0 ] || rm -f /work/{file}; exit \"$status\"' EXIT; \
curl --proto '=https' --proto-redir '=https' -fsSL -o /work/{file} -- {}",
        sh_quote(url)
    );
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
        // Only descend when the Inno installer extracted a single top-level directory; keep siblings.
        Vendor::Lenovo => {
            "innoextract -s -d /work/x /work/pack.exe; \
if [ \"$(ls -A /work/x | wc -l)\" -eq 1 ]; then \
src=$(find /work/x -mindepth 1 -maxdepth 1 -type d); else src=/work/x; fi"
        }
        Vendor::Dell if pack.url.to_ascii_lowercase().ends_with(".cab") => {
            "cabextract -q -d /work/x /work/pack.exe; src=/work/x"
        }
        // Dell's exe packs and HP's SoftPaqs are self-extractors 7-Zip opens.
        Vendor::Dell | Vendor::Hp => "7z x -y -bd -o/work/x /work/pack.exe >/dev/null; src=/work/x",
    };
    let script = format!(
        "set -e; trap 'rm -rf /work/x /work/pack.exe' EXIT; \
curl --proto '=https' --proto-redir '=https' -fsSL -o /work/pack.exe -- {url}; \
printf '%s  /work/pack.exe\\n' {sha} | sha256sum -c -; \
rm -rf /work/x; {unpack}; \
[ -n \"$src\" ] || src=/work/x; \
ls -A \"$src\" | grep -q . || {{ echo 'the driver pack extracted no files' >&2; exit 1; }}; \
find \"$src\" -mindepth 1 -maxdepth 1 -exec cp -a -t /out/ -- {{}} +; \
owner=$(stat -c '%u:%g' /out); [ \"$owner\" = '0:0' ] || chown -R \"$owner\" /out; chmod -R u+rwX /out",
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
fn load_catalog(
    vendor: Vendor,
    work_dir: &Path,
    catalog: Option<&Path>,
    runner: &dyn Runner,
    built: &mut bool,
) -> io::Result<String> {
    let docker_dir = work_dir.join("docker");
    fs::create_dir_all(&docker_dir)?;
    fs::write(docker_dir.join("Dockerfile"), DRIVERTOOLS_DOCKERFILE)?;
    let path = match catalog {
        Some(path) => path.to_path_buf(),
        None => {
            let (url, file, xml) = vendor.catalog();
            if !valid_https_url(url) {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidData,
                    format!("invalid catalog URL '{url}'"),
                ));
            }
            if !*built {
                runner.run(&docker_build(&docker_dir))?;
                *built = true;
            }
            runner.run(&download(work_dir, url, file))?;
            work_dir.join(xml)
        }
    };
    crate::settings::read_text(&path)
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

fn remove_tree_writable(dir: &Path) -> io::Result<()> {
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

fn recover_previous(share: &Path, vendor: Vendor, key: &str) -> io::Result<()> {
    let dest = pack_dir(share, vendor.make(), key)?;
    let parent = dest.parent().unwrap();
    let previous = parent.join(format!(".rdt-pack-previous-{}", key.to_ascii_uppercase()));
    for path in [&previous, &dest] {
        crate::mutation::ensure_plain(share, path.strip_prefix(share).unwrap())?;
    }
    if previous.try_exists()? && !dest.try_exists()? {
        let _lock = crate::mutation::ShareLock::acquire(share)?;
        for path in [&previous, &dest] {
            crate::mutation::ensure_plain(share, path.strip_prefix(share).unwrap())?;
        }
        if previous.try_exists()? && !dest.try_exists()? {
            fs::rename(&previous, &dest)?;
        }
    }
    Ok(())
}

fn payload_hash(path: &Path) -> io::Result<String> {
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

/// Keep every model's file layout while sharing identical bytes. The share
/// lock serializes pool updates, and links are only installed in the unpublished
/// pack directory. Filesystems without hard links keep their original copies.
fn link_driver_payload(share: &Path, path: &Path, hash: &str) -> io::Result<()> {
    let relative = Path::new("DriverPacks/.rdt-payloads/sha256").join(&hash[..2]);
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
        crate::mutation::ensure_plain(share, &relative.join(&name))?;
        let canonical = folder.join(name);
        if !canonical.try_exists()? {
            // The staged file is already a correct copy. A failed pool link
            // need not prevent ordinary installation on this filesystem.
            let _ = fs::hard_link(path, canonical);
            return Ok(());
        }
        if payload_hash(&canonical)? != hash {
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

/// Unpack `pack` into `DriverPacks\<Make>\<key>` and record it in `DriverPack.txt`.
fn install(
    vendor: Vendor,
    share: &Path,
    work_dir: &Path,
    key: &str,
    pack: DriverPack,
    runner: &dyn Runner,
    built: &mut bool,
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
    let dest = pack_dir(share, vendor.make(), key)?;
    let parent = dest.parent().unwrap();
    let previous = parent.join(format!(".rdt-pack-previous-{}", key.to_ascii_uppercase()));
    for path in [&previous, &dest] {
        crate::mutation::ensure_plain(share, path.strip_prefix(share).unwrap())?;
    }
    fs::create_dir_all(parent)?;
    // Stage and extract outside ShareLock so slow downloads do not block UI/media.
    let stage = tempfile::Builder::new().prefix(".rdt-pack-").tempdir_in(parent)?;
    let steps = plan_pack_fetch(vendor, &work_dir.join("docker"), work_dir, &pack, stage.path());
    for (index, step) in steps.iter().enumerate() {
        if index == 0 && *built {
            continue;
        }
        runner.run(step)?;
        if index == 0 {
            *built = true;
        }
    }
    let mut folders = vec![stage.path().to_path_buf()];
    let mut inf = false;
    let mut payloads = Vec::new();
    while let Some(folder) = folders.pop() {
        for entry in fs::read_dir(folder)? {
            let path = entry?.path();
            let meta = fs::symlink_metadata(&path)?;
            if crate::mutation::is_link(&meta) {
                return Err(io::Error::other("unexpected link in driver pack"));
            }
            if meta.is_dir() {
                folders.push(path);
            } else if meta.is_file() {
                inf |= meta.len() > 0 && path.extension().is_some_and(|ext| ext.eq_ignore_ascii_case("inf"));
                payloads.push((payload_hash(&path)?, path));
            }
        }
    }
    if !inf {
        return Err(io::Error::other("driver pack contains no nonempty INF"));
    }
    crate::mutation::write_atomic(
        &stage.path().join("DriverPack.txt"),
        format!(
            "Model={}\r\nOS={}\r\nRelease={}\r\nDate={}\r\nUrl={}\r\nSHA256={}\r\n",
            pack.model, pack.os, pack.release, pack.date, pack.url, pack.sha256
        )
        .as_bytes(),
    )?;
    // Lock around pool publication and the final directory swap.
    let _lock = crate::mutation::ShareLock::acquire(share)?;
    for (hash, path) in payloads {
        if path
            .file_name()
            .is_some_and(|name| name.eq_ignore_ascii_case("DriverPack.txt"))
        {
            continue;
        }
        link_driver_payload(share, &path, &hash)?;
    }
    for path in [&previous, &dest] {
        crate::mutation::ensure_plain(share, path.strip_prefix(share).unwrap())?;
    }
    if previous.try_exists()? && !dest.try_exists()? {
        fs::rename(&previous, &dest)?;
    }
    let replacing = dest.try_exists()?;
    if replacing {
        if previous.try_exists()? {
            remove_tree_writable(&previous)?;
        }
        fs::rename(&dest, &previous)?;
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
    if replacing {
        if let Err(error) = remove_tree_writable(&previous) {
            eprintln!(
                "rdt: warning: could not remove old driver pack {}: {error}",
                previous.display()
            );
        }
    }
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
    let mut built = false;
    let xml = load_catalog(vendor, work_dir, catalog, runner, &mut built)?;
    let pack = find_pack(vendor, &xml, key, os, release)?;
    install(vendor, share, work_dir, key, pack, runner, &mut built)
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
                let name = entry.file_name();
                let name = name.to_string_lossy();
                let model = name.strip_prefix(".rdt-pack-previous-").unwrap_or(&name);
                if valid_model_key(model) {
                    add(vendor, model);
                }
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
    let models = {
        let _lock = share
            .join(".rdt-state/write.lock")
            .exists()
            .then(|| crate::mutation::ShareLock::acquire_source(share).ok())
            .flatten();
        sync_models(share)
    };
    let mut report = Vec::new();
    let mut built = false;
    for vendor in [Vendor::Lenovo, Vendor::Dell, Vendor::Hp] {
        let keys: Vec<&String> = models.iter().filter(|(v, _)| *v == vendor).map(|(_, k)| k).collect();
        if keys.is_empty() {
            continue;
        }
        if crate::progress::interrupted() {
            for key in keys {
                report.push((vendor, key.clone(), SyncOutcome::Failed("interrupted".into())));
            }
            continue;
        }
        let local = catalogs.iter().find(|(v, _)| *v == vendor).map(|(_, p)| p.as_path());
        let xml = match load_catalog(vendor, work_dir, local, runner, &mut built) {
            Ok(xml) => xml,
            Err(e) => {
                for key in keys {
                    report.push((vendor, key.clone(), SyncOutcome::Failed(format!("catalog: {e}"))));
                }
                continue;
            }
        };
        for key in keys {
            if crate::progress::interrupted() {
                report.push((vendor, key.clone(), SyncOutcome::Failed("interrupted".into())));
                continue;
            }
            if let Err(e) = recover_previous(share, vendor, key) {
                report.push((vendor, key.clone(), SyncOutcome::Failed(e.to_string())));
                continue;
            }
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
                    match install(vendor, share, work_dir, key, pack, runner, &mut built) {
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
mod tests;
