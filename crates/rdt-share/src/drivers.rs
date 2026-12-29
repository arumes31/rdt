//! Vendor driver packs: find the pack for a model in the vendor's catalog, download it, check its
//! SHA-256 and unpack it into the share (`DriverPacks\<Make>\<ModelKey>`), where the engine injects
//! it into the applied OS. `unpack` decides which program does that; no elevation is needed for most.

use std::fs;
use std::io;
use std::path::{Path, PathBuf};

mod catalog;
mod install;
mod payloads;
pub mod report;
mod tools;
mod unpack;

use catalog::{dell_packs, hp_packs, lenovo_packs};
pub use catalog::{models, Packs};
pub use install::Fetched;
use install::{install, load_catalog};
use payloads::{prune_payloads, PAYLOADS};
pub use tools::{Host, Machine};
pub use unpack::Unpack;

/// Lenovo's catalog of SCCM driver packs per machine type.
pub const LENOVO_CATALOG_URL: &str = "https://download.lenovo.com/cdrt/td/catalogv2.xml";

/// Dell's catalog of driver packs per system SKU (a signed cab holding `DriverPackCatalog.xml`).
pub const DELL_CATALOG_URL: &str = "https://downloads.dell.com/catalog/DriverPackCatalog.cab";
/// HP's catalog of driver pack SoftPaqs per baseboard product.
pub const HP_CATALOG_URL: &str =
    "https://hpia.hpcloud.hp.com/downloads/driverpackcatalog/HPClientDriverPackCatalog.cab";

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
    pub const ALL: [Vendor; 3] = [Vendor::Lenovo, Vendor::Dell, Vendor::Hp];

    /// The `DriverPacks\<Make>` folder name the engine looks in.
    pub fn make(self) -> &'static str {
        match self {
            Vendor::Lenovo => "Lenovo",
            Vendor::Dell => "Dell",
            Vendor::Hp => "HP",
        }
    }

    pub fn of_make(make: &str) -> Option<Self> {
        let make = make.trim();
        Self::ALL
            .into_iter()
            .find(|vendor| vendor.make().eq_ignore_ascii_case(make))
    }

    /// Everything of the vendor comes from these domains.
    fn hosts(self) -> &'static [&'static str] {
        match self {
            Vendor::Lenovo => &["lenovo.com"],
            Vendor::Dell => &["dell.com"],
            Vendor::Hp => &["hp.com"],
        }
    }

    /// The organizations in the vendor's code signing certificates.
    fn signers(self) -> &'static [&'static str] {
        match self {
            Vendor::Lenovo => &["Lenovo", "Lenovo Group Limited", "Lenovo (United States) Inc."],
            Vendor::Dell => &["Dell Inc", "Dell Inc.", "Dell Technologies Inc."],
            Vendor::Hp => &["HP Inc.", "Hewlett-Packard Company", "Hewlett Packard"],
        }
    }

    /// Where the vendor lists its driver packs, for a model that is in no catalog.
    pub fn page(self) -> &'static str {
        match self {
            Vendor::Lenovo => "https://support.lenovo.com/solutions/ht074984",
            Vendor::Dell => "https://www.dell.com/support/kbdoc/000124139",
            Vendor::Hp => "https://ftp.hp.com/pub/caps-softpaq/cmit/HP_Driverpack_Matrix_x64.html",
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

    /// The packs of all models in `catalog`.
    pub fn all_packs(self, catalog: &str) -> Result<Packs, quick_xml::Error> {
        match self {
            Vendor::Lenovo => lenovo_packs(catalog),
            Vendor::Dell => dell_packs(catalog),
            Vendor::Hp => hp_packs(catalog),
        }
    }

    /// The packs in `catalog` for the model `key`.
    pub fn packs(self, catalog: &str, key: &str) -> Result<Vec<DriverPack>, quick_xml::Error> {
        let mut all = self.all_packs(catalog)?;
        Ok(all.remove(&key.trim().to_ascii_uppercase()).unwrap_or_default())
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

/// What to fetch, and with what.
#[derive(Debug, Clone)]
pub struct Options {
    /// `win11` or `win10`.
    pub os: String,
    pub release: String,
    pub unpack: Unpack,
    /// Local copies of catalog XML files, read instead of downloading them.
    pub catalogs: Vec<(Vendor, PathBuf)>,
    /// Keep a downloaded catalog as `<Make>.xml` in this folder.
    pub keep_catalogs: Option<PathBuf>,
}

impl Default for Options {
    fn default() -> Self {
        Options {
            os: "win11".into(),
            release: "24H2".into(),
            unpack: Unpack::Auto,
            catalogs: Vec::new(),
            keep_catalogs: None,
        }
    }
}

impl Options {
    fn local_catalog(&self, vendor: Vendor) -> Option<&Path> {
        self.catalogs
            .iter()
            .find(|(v, _)| *v == vendor)
            .map(|(_, path)| path.as_path())
    }
}

/// The pack for the model `key` in `catalog`.
fn find_pack(vendor: Vendor, catalog: &str, key: &str, options: &Options) -> io::Result<DriverPack> {
    let make = vendor.make();
    let packs = vendor
        .packs(catalog, key)
        .map_err(|e| io::Error::other(format!("{make} catalog: {e}")))?;
    select_pack(&packs, &options.os, &options.release)
        .cloned()
        .ok_or_else(|| {
            io::Error::new(
                io::ErrorKind::NotFound,
                format!("no {} driver pack for {make} model {key} in the catalog", options.os),
            )
        })
}

fn recover_previous(share: &Path, vendor: Vendor, key: &str, host: &dyn Host) -> io::Result<()> {
    let dest = pack_dir(share, vendor.make(), key)?;
    let parent = dest.parent().unwrap();
    let previous = parent.join(format!(".rdt-pack-previous-{}", key.to_ascii_uppercase()));
    for path in [&previous, &dest] {
        crate::mutation::ensure_plain(share, path.strip_prefix(share).unwrap())?;
    }
    if previous.try_exists()? && !dest.try_exists()? {
        let _lock = install::lock(share, host)?;
        for path in [&previous, &dest] {
            crate::mutation::ensure_plain(share, path.strip_prefix(share).unwrap())?;
        }
        if previous.try_exists()? && !dest.try_exists()? {
            fs::rename(&previous, &dest)?;
        }
    }
    Ok(())
}

/// Download `vendor`'s catalog, pick the pack for the model `key` and unpack it into
/// `DriverPacks\<Make>\<key>` of `share`.
pub fn fetch(
    vendor: Vendor,
    share: &Path,
    work_dir: &Path,
    key: &str,
    options: &Options,
    host: &dyn Host,
) -> io::Result<Fetched> {
    let xml = load_catalog(vendor, work_dir, options, host)?;
    let pack = find_pack(vendor, &xml, key, options)?;
    install(vendor, share, work_dir, key, pack, options, host)
}

/// Remove the pack of a model. The caller holds the share lock.
pub fn remove(share: &Path, vendor: Vendor, key: &str) -> io::Result<PathBuf> {
    install::remove(share, vendor, key)
}

/// The same for a pack in any folder below `DriverPacks`, for example one for a single Windows.
pub fn remove_folder(share: &Path, folder: &Path) -> io::Result<PathBuf> {
    install::remove_folder(share, folder)
}

/// Delete what [`remove`] or [`remove_folder`] took away, and the driver files that no pack uses any more. That takes a
/// while for a large pack, so the caller holds no lock here.
pub fn clear_away(share: &Path, aside: &Path) -> io::Result<()> {
    install::clear_away(share, aside)
}

/// Delete a folder of the share, read-only files as well. It never follows a link.
pub fn remove_tree(share: &Path, folder: &Path) -> io::Result<()> {
    let relative = folder
        .strip_prefix(share)
        .map_err(|_| io::Error::new(io::ErrorKind::InvalidInput, "the folder is not in the share"))?;
    crate::mutation::ensure_plain(share, relative)?;
    install::remove_tree(folder)
}

/// Download the catalogs of `vendors` into the folder [`Options::keep_catalogs`] names.
pub fn refresh_catalogs(
    vendors: &[Vendor],
    work_dir: &Path,
    options: &Options,
    host: &dyn Host,
) -> Vec<(Vendor, io::Result<()>)> {
    vendors
        .iter()
        .map(|&vendor| (vendor, load_catalog(vendor, work_dir, options, host).map(drop)))
        .collect()
}

/// What [`sync`] did for one model.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SyncOutcome {
    Unchanged,
    Updated(DriverPack),
    Added(DriverPack),
    Failed(String),
}

impl SyncOutcome {
    /// `Lenovo 21CB: updated to win11 24H2 (2026-07-17)`, as terminal and job log show it.
    pub fn line(&self, vendor: Vendor, key: &str) -> String {
        let make = vendor.make();
        match self {
            SyncOutcome::Unchanged => format!("{make} {key}: current"),
            SyncOutcome::Updated(p) => format!("{make} {key}: updated to {} {} ({})", p.os, p.release, p.date),
            SyncOutcome::Added(p) => format!("{make} {key}: added {} {} {} ({})", p.model, p.os, p.release, p.date),
            SyncOutcome::Failed(error) => format!("{make} {key}: {error}"),
        }
    }
}

/// `DriverPacks\Models.txt` as text. Without a mark for UTF-16 each byte is one character: makes and
/// keys are ASCII, and an edit gives every other sign back as it was, whatever the encoding.
fn models_text(bytes: &[u8]) -> io::Result<String> {
    match bytes {
        [0xFF, 0xFE, ..] | [0xFE, 0xFF, ..] => crate::settings::decode_text(bytes.to_vec()),
        _ => Ok(bytes.iter().copied().map(char::from).collect()),
    }
}

/// The mark some editors put before UTF-8, and what follows it.
fn models_bytes(share: &Path) -> io::Result<(Vec<u8>, Vec<u8>)> {
    let named = |e: io::Error| io::Error::new(e.kind(), format!("DriverPacks\\Models.txt: {e}"));
    let mut bytes = match fs::read(share.join("DriverPacks").join("Models.txt")) {
        Err(error) if error.kind() == io::ErrorKind::NotFound => Vec::new(),
        read => read.map_err(named)?,
    };
    let mark = if bytes.starts_with(&[0xEF, 0xBB, 0xBF]) { 3 } else { 0 };
    let rest = bytes.split_off(mark);
    Ok((bytes, rest))
}

/// The queue of models, empty when there is none. For makes and keys only: see [`models_text`].
pub fn read_models(share: &Path) -> io::Result<String> {
    models_text(&models_bytes(share)?.1)
}

/// Change the queue of models and keep its encoding. The caller holds the share lock.
pub fn edit_models(share: &Path, edit: impl FnOnce(&str) -> String) -> io::Result<()> {
    let (mark, old) = models_bytes(share)?;
    let new = edit(&models_text(&old)?);
    let new = match old.as_slice() {
        [0xFF, 0xFE, ..] | [0xFE, 0xFF, ..] => crate::passwords::encoded(&old, &new),
        _ => mark.into_iter().chain(new.chars().map(|c| c as u8)).collect(),
    };
    crate::mutation::write_atomic(&share.join("DriverPacks").join("Models.txt"), &new)
}

/// Models to keep current: every `DriverPacks\<Make>\<Key>` folder plus the
/// `<Make> <Key>` lines of `DriverPacks\Models.txt` (new models, also
/// reported there by the engine when it meets a model without a pack).
/// Keys are not checked here: [`sync`] reports an invalid one as failed.
pub fn sync_models(share: &Path) -> io::Result<Vec<(Vendor, String)>> {
    let root = share.join("DriverPacks");
    let mut models: Vec<(Vendor, String)> = Vec::new();
    let mut add = |vendor: Vendor, key: &str| {
        let key = key.trim().to_ascii_uppercase();
        if !key.is_empty() && !models.contains(&(vendor, key.clone())) {
            models.push((vendor, key));
        }
    };
    for vendor in Vendor::ALL {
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
    for line in read_models(share)?.lines() {
        let mut words = line.split_whitespace();
        let (Some(make), Some(key)) = (words.next(), words.next()) else {
            continue;
        };
        if make.starts_with('#') {
            continue;
        }
        if let Some(vendor) = Vendor::of_make(make) {
            add(vendor, key);
        }
    }
    Ok(models)
}

/// The values of `name` in a model's `DriverPack.txt`, which has `Key=Value` lines.
fn recorded_all(dir: &Path, name: &str) -> Vec<String> {
    let text = fs::read_to_string(dir.join("DriverPack.txt")).unwrap_or_default();
    text.lines()
        .filter_map(|line| line.strip_prefix(name)?.strip_prefix('='))
        .map(|value| value.trim().to_string())
        .collect()
}

/// The value of `name` in a model's `DriverPack.txt`.
fn recorded(dir: &Path, name: &str) -> Option<String> {
    recorded_all(dir, name).into_iter().next()
}

/// What `DriverPack.txt` says about a pack. Packs of older versions name fewer things.
#[derive(Debug, Clone, Default, PartialEq, Eq, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Record {
    pub model: String,
    pub os: String,
    pub release: String,
    pub date: String,
    pub url: String,
    pub sha256: String,
    /// Bytes on the share, 0 when the pack is older than this value.
    pub bytes: u64,
    pub files: u64,
    pub unpacked: String,
    pub warnings: Vec<String>,
}

/// `None` when `dir` holds no complete pack.
pub fn record(dir: &Path) -> Option<Record> {
    if !dir.join("DriverPack.txt").is_file() {
        return None;
    }
    let text = |name: &str| recorded(dir, name).unwrap_or_default();
    let number = |name: &str| text(name).parse().unwrap_or(0);
    Some(Record {
        model: text("Model"),
        os: text("OS"),
        release: text("Release"),
        date: text("Date"),
        url: text("Url"),
        sha256: text("SHA256"),
        bytes: number("Bytes"),
        files: number("Files"),
        unpacked: text("Unpacked"),
        warnings: recorded_all(dir, "Warning"),
    })
}

/// Bring every model of [`sync_models`] up to the newest pack in its vendor's catalog.
pub fn sync(
    share: &Path,
    work_dir: &Path,
    options: &Options,
    host: &dyn Host,
) -> io::Result<Vec<(Vendor, String, SyncOutcome)>> {
    let models = {
        let _lock = share
            .join(".rdt-state/write.lock")
            .exists()
            .then(|| crate::mutation::ShareLock::acquire_source(share).ok())
            .flatten();
        sync_models(share)?
    };
    let mut report = Vec::new();
    update(share, work_dir, &models, options, host, &mut |vendor, key, outcome| {
        report.push((vendor, key.to_string(), outcome));
    });
    Ok(report)
}

/// Bring `models` up to the newest pack; each catalog is read once. A model already on the catalog's
/// pack (same SHA-256) is not downloaded again. `done` hears of each model when it is finished.
pub fn update(
    share: &Path,
    work_dir: &Path,
    models: &[(Vendor, String)],
    options: &Options,
    host: &dyn Host,
    done: &mut dyn FnMut(Vendor, &str, SyncOutcome),
) {
    for vendor in Vendor::ALL {
        let keys: Vec<&str> = models
            .iter()
            .filter(|(v, _)| *v == vendor)
            .map(|(_, key)| key.as_str())
            .collect();
        if keys.is_empty() {
            continue;
        }
        let mut stopped = |keys: &[&str], error: String| {
            for key in keys {
                done(vendor, key, SyncOutcome::Failed(error.clone()));
            }
        };
        if host.cancelled() {
            stopped(&keys, "interrupted".into());
            continue;
        }
        let xml = match load_catalog(vendor, work_dir, options, host) {
            Ok(xml) => xml,
            Err(e) => {
                stopped(&keys, format!("catalog: {e}"));
                continue;
            }
        };
        for key in keys {
            let outcome = if host.cancelled() {
                SyncOutcome::Failed("interrupted".into())
            } else {
                update_one(share, work_dir, vendor, key, &xml, options, host)
                    .unwrap_or_else(|e| SyncOutcome::Failed(e.to_string()))
            };
            done(vendor, key, outcome);
        }
    }
    // Also what a pack deleted by hand, or an install that failed, left behind.
    if share.join("DriverPacks").join(PAYLOADS).is_dir() && !host.cancelled() {
        prune_payloads(share, || install::lock(share, host));
    }
}

fn update_one(
    share: &Path,
    work_dir: &Path,
    vendor: Vendor,
    key: &str,
    xml: &str,
    options: &Options,
    host: &dyn Host,
) -> io::Result<SyncOutcome> {
    recover_previous(share, vendor, key, host)?;
    let dir = pack_dir(share, vendor.make(), key)?;
    let pack = find_pack(vendor, xml, key, options)?;
    let had = recorded(&dir, "SHA256");
    if had.as_deref() == Some(pack.sha256.as_str()) {
        return Ok(SyncOutcome::Unchanged);
    }
    let fetched = install(vendor, share, work_dir, key, pack, options, host)?;
    Ok(match had {
        Some(_) => SyncOutcome::Updated(fetched.pack),
        None => SyncOutcome::Added(fetched.pack),
    })
}

#[cfg(test)]
mod tests;
