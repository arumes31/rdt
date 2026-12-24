//! Which PC models have their driver pack in the share: the models of machine records, of past
//! deployments and of the queue against the packs and the vendors' catalogs.

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

use super::{pack_dir, record, select_pack, sync_models, valid_model_key, Options, Packs, Vendor};

const SURFACE_PAGE: &str = "https://learn.microsoft.com/surface/manage-surface-driver-and-firmware-updates";

/// Where a model is known from.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub enum Source {
    Record,
    History,
    Queue,
    Pack,
}

/// One PC, as a machine record or a deployment names it. Any of the names may be empty.
#[derive(Debug, Clone)]
pub struct Sighting {
    pub source: Source,
    pub pc: String,
    pub make: String,
    pub model: String,
    /// The pack the engine looked for, e.g. `Lenovo 21CB`. It is exact, `make` and `model` are a guess for
    /// Dell and HP, whose packs go by a number the PC does not show.
    pub pack: String,
    /// Unix seconds, 0 when unknown.
    pub time: u64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub enum State {
    Missing,
    Outdated,
    NoOfficialPack,
    Covered,
}

impl State {
    pub fn text(self) -> &'static str {
        match self {
            State::Missing => "Missing",
            State::Outdated => "Outdated",
            State::NoOfficialPack => "No official pack",
            State::Covered => "Covered",
        }
    }
}

/// One model of the report.
#[derive(Debug, Clone, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Row {
    pub make: String,
    /// Empty for a model name that is in no catalog.
    pub key: String,
    pub model: String,
    pub state: State,
    /// Different PCs of this model in records and history.
    pub pcs: usize,
    pub last_seen: u64,
    pub sources: BTreeSet<Source>,
    /// Release and date of the pack in the share, and of the newest one in the catalog.
    pub have: String,
    pub newest: String,
    pub note: String,
    /// The vendor's page, when there is no pack to download.
    pub page: String,
}

/// The catalogs that could be read.
#[derive(Default)]
pub struct Catalogs(Vec<(Vendor, String)>);

impl Catalogs {
    /// What [`Options::keep_catalogs`] left in `folder`.
    pub fn kept(folder: &Path) -> Self {
        let read = |vendor: Vendor| {
            let text = crate::settings::read_text(&folder.join(format!("{}.xml", vendor.make()))).ok()?;
            Some((vendor, text))
        };
        Catalogs(Vendor::ALL.into_iter().filter_map(read).collect())
    }

    pub fn get(&self, vendor: Vendor) -> Option<&str> {
        self.0.iter().find(|(v, _)| *v == vendor).map(|(_, text)| text.as_str())
    }
}

fn vendor_of(make: &str) -> Option<Vendor> {
    let make = make.trim().to_ascii_lowercase();
    let starts = |names: &[&str]| names.iter().any(|name| make.starts_with(name));
    if starts(&["lenovo"]) {
        Some(Vendor::Lenovo)
    } else if starts(&["dell"]) {
        Some(Vendor::Dell)
    } else if starts(&["hp", "hewlett"]) {
        Some(Vendor::Hp)
    } else {
        None
    }
}

/// `21CB0012GE`: a Lenovo model is its machine type and six more letters or digits. Monitoring reports
/// the model without the make.
fn lenovo_number(model: &str) -> bool {
    let bytes = model.trim().as_bytes();
    bytes.len() == 10 && bytes[..2].iter().all(u8::is_ascii_digit) && bytes.iter().all(u8::is_ascii_alphanumeric)
}

fn virtual_machine(model: &str) -> bool {
    let model = model.trim().to_ascii_lowercase();
    ["virtual", "vmware", "kvm", "qemu", "standard pc", "hvm domu", "bochs"]
        .iter()
        .any(|name| model.starts_with(name))
}

/// The folder name the engine makes of a model without a vendor catalog (`Get-RdtDriverPackKey`).
fn folder_key(model: &str) -> String {
    model
        .trim()
        .to_uppercase()
        .replace(['\\', '/', ':', '*', '?', '"', '<', '>', '|'], "_")
}

/// The folder of that name whatever its case: PCs come by SMB, where it does not matter.
fn child(parent: &Path, name: &str) -> Option<PathBuf> {
    let mut entries = std::fs::read_dir(parent).ok()?.flatten();
    entries
        .find(|entry| entry.file_name().to_string_lossy().eq_ignore_ascii_case(name))
        .map(|entry| entry.path())
}

#[derive(Default)]
struct Found {
    model: String,
    pcs: BTreeSet<String>,
    last_seen: u64,
    sources: BTreeSet<Source>,
}

/// Compare what is deployed with what the share and the catalogs have, what needs attention first.
pub fn coverage(
    share: &Path,
    sightings: &[Sighting],
    catalogs: &Catalogs,
    options: &Options,
) -> std::io::Result<Vec<Row>> {
    let mut found: BTreeMap<(String, String), Found> = BTreeMap::new();
    for (vendor, key) in sync_models(share)? {
        if valid_model_key(&key) {
            let has = pack_dir(share, vendor.make(), &key).is_ok_and(|dir| dir.join("DriverPack.txt").is_file());
            let entry = found.entry((vendor.make().to_string(), key)).or_default();
            entry.sources.insert(if has { Source::Pack } else { Source::Queue });
        }
    }
    let names: Vec<(Vendor, Vec<(String, String)>)> = [Vendor::Dell, Vendor::Hp]
        .into_iter()
        .filter_map(|vendor| Some((vendor, super::models(vendor, catalogs.get(vendor)?).ok()?)))
        .collect();
    for sighting in sightings {
        if virtual_machine(&sighting.model) {
            continue;
        }
        let Some((make, key, model)) = identify(sighting, &names, &found) else {
            continue;
        };
        let entry = found.entry((make, key)).or_default();
        if entry.model.is_empty() {
            entry.model = model;
        }
        if !sighting.pc.is_empty() {
            entry.pcs.insert(sighting.pc.to_ascii_lowercase());
        }
        entry.last_seen = entry.last_seen.max(sighting.time);
        entry.sources.insert(sighting.source);
    }
    let packs: Vec<(Vendor, Packs)> = catalogs
        .0
        .iter()
        .map(|(vendor, text)| (*vendor, vendor.all_packs(text).unwrap_or_default()))
        .collect();
    let mut rows: Vec<Row> = found
        .into_iter()
        .map(|((make, key), found)| judge(share, make, key, found, &packs, options))
        .collect();
    rows.sort_by(|a, b| {
        (a.state, std::cmp::Reverse(a.pcs), &a.make, &a.key).cmp(&(b.state, std::cmp::Reverse(b.pcs), &b.make, &b.key))
    });
    Ok(rows)
}

/// Make, key and model name of a PC.
fn identify(
    sighting: &Sighting,
    names: &[(Vendor, Vec<(String, String)>)],
    known: &BTreeMap<(String, String), Found>,
) -> Option<(String, String, String)> {
    let model = sighting.model.trim();
    if let Some((make, key)) = sighting.pack.trim().split_once(' ') {
        return Some((make.to_string(), key.trim().to_uppercase(), model.to_string()));
    }
    if model.is_empty() {
        return None;
    }
    let vendor = vendor_of(&sighting.make);
    if vendor == Some(Vendor::Lenovo) || sighting.make.trim().is_empty() && lenovo_number(model) {
        // Its name comes from the catalog, the number says nothing.
        let key = model.get(..4)?.to_ascii_uppercase();
        return Some((Vendor::Lenovo.make().into(), key, String::new()));
    }
    for (candidate, models) in names {
        if vendor.is_some_and(|vendor| vendor != *candidate) {
            continue;
        }
        let keys: Vec<&String> = models
            .iter()
            .filter(|(_, name)| name.eq_ignore_ascii_case(model))
            .map(|(key, _)| key)
            .collect();
        // Several boards can carry one name. One that is known already is the likely one.
        let make = candidate.make().to_string();
        let key = keys
            .iter()
            .find(|key| known.contains_key(&(make.clone(), key.to_string())))
            .or(keys.first());
        if let Some(key) = key {
            return Some((make, key.to_string(), model.to_string()));
        }
    }
    match vendor {
        Some(vendor) => Some((vendor.make().into(), String::new(), model.to_string())),
        None => {
            let make = sighting.make.trim();
            let make = if make.to_ascii_lowercase().starts_with("microsoft") {
                "Microsoft"
            } else {
                make
            };
            Some((make.to_string(), folder_key(model), model.to_string()))
        }
    }
}

fn judge(
    share: &Path,
    make: String,
    key: String,
    found: Found,
    catalogs: &[(Vendor, Packs)],
    options: &Options,
) -> Row {
    let vendor = Vendor::of_make(&make).filter(|_| valid_model_key(&key));
    let folder = match vendor {
        Some(vendor) => pack_dir(share, vendor.make(), &key).ok(),
        // Not from the share but from a PC: it must stay one folder name.
        None if [&make, &key]
            .iter()
            .any(|part| part.is_empty() || part.starts_with('.')) =>
        {
            None
        }
        None => child(&share.join("DriverPacks"), &folder_key(&make)).and_then(|dir| child(&dir, &folder_key(&key))),
    };
    let have = folder.and_then(|dir| record(&dir));
    // Dell's packs are for every release (`*`).
    let shown = |release: &str, date: &str| format!("{} {date}", release.trim_matches('*')).trim().to_string();
    let mut row = Row {
        have: have
            .as_ref()
            .map_or(String::new(), |have| shown(&have.release, &have.date)),
        model: found.model,
        state: if have.is_some() { State::Covered } else { State::Missing },
        pcs: found.pcs.len(),
        last_seen: found.last_seen,
        sources: found.sources,
        newest: String::new(),
        note: String::new(),
        page: String::new(),
        make,
        key,
    };
    if row.model.is_empty() {
        row.model = have.as_ref().map(|have| have.model.clone()).unwrap_or_default();
    }
    let Some(maker) = Vendor::of_make(&row.make) else {
        if have.is_none() {
            row.state = State::NoOfficialPack;
            row.note = "RDT downloads packs from Lenovo, Dell and HP only".into();
            if row.make == "Microsoft" {
                row.page = SURFACE_PAGE.into();
            }
        }
        return row;
    };
    let Some((_, catalog)) = catalogs.iter().find(|(read, _)| *read == maker) else {
        row.note = format!("The catalog of {} was not read", maker.make());
        return row;
    };
    let packs = catalog
        .get(&row.key)
        .filter(|_| vendor.is_some())
        .map(Vec::as_slice)
        .unwrap_or_default();
    if row.model.is_empty() {
        row.model = packs.first().map(|pack| pack.model.clone()).unwrap_or_default();
    }
    match (select_pack(packs, &options.os, &options.release), &have) {
        (Some(pack), have) => {
            row.newest = shown(&pack.release, &pack.date);
            if have.as_ref().is_some_and(|have| have.sha256 != pack.sha256) {
                row.state = State::Outdated;
            }
        }
        (None, None) => {
            row.state = State::NoOfficialPack;
            row.page = maker.page().into();
            row.note = if packs.is_empty() {
                format!("Not in the catalog of {}", maker.make())
            } else {
                format!("The catalog has packs for this model, but none for {}", options.os)
            };
        }
        (None, Some(_)) => row.note = format!("No longer in the catalog of {}", maker.make()),
    }
    row
}

/// The report as CSV. Model names come from PCs: none may start a formula.
pub fn csv(rows: &[Row]) -> String {
    let cell = |text: &str| {
        let text = match text.starts_with(['=', '+', '-', '@', '\t', '\r']) {
            true => format!("'{text}"),
            false => text.to_string(),
        };
        match text.contains([',', '"', '\r', '\n']) {
            true => format!("\"{}\"", text.replace('"', "\"\"")),
            false => text,
        }
    };
    let mut out = String::from(
        "Make,Model key,Model,State,PCs,Last deployment (UTC),Known from,Pack in the share,Newest pack,Note,Vendor page\r\n",
    );
    for row in rows {
        let sources: Vec<&str> = row
            .sources
            .iter()
            .map(|source| match source {
                Source::Record => "machine record",
                Source::History => "deployment",
                Source::Queue => "Models.txt",
                Source::Pack => "share",
            })
            .collect();
        let fields = [
            &row.make,
            &row.key,
            &row.model,
            row.state.text(),
            &row.pcs.to_string(),
            &day(row.last_seen),
            &sources.join("; "),
            &row.have,
            &row.newest,
            &row.note,
            &row.page,
        ];
        out.push_str(&fields.map(cell).join(","));
        out.push_str("\r\n");
    }
    out
}

/// `2026-12-23` of Unix seconds, empty for 0.
fn day(time: u64) -> String {
    if time == 0 {
        return String::new();
    }
    // Days since 0000-03-01, so that the leap day ends a year (Howard Hinnant, civil_from_days).
    let days = time / 86400 + 719_468;
    let era = days / 146_097;
    let doe = days % 146_097;
    let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let month = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = yoe + era * 400 + u64::from(month <= 2);
    format!("{year}-{month:02}-{:02}", doy - (153 * mp + 2) / 5 + 1)
}

#[cfg(test)]
mod tests {
    use super::super::tests::{CATALOG, DELL, SHA_EE};
    use super::*;

    fn seen(source: Source, pc: &str, make: &str, model: &str, pack: &str) -> Sighting {
        Sighting {
            source,
            pc: pc.into(),
            make: make.into(),
            model: model.into(),
            pack: pack.into(),
            time: 1_798_070_400,
        }
    }

    fn pack(share: &Path, folder: &str, sha: &str) {
        let dir = share.join("DriverPacks").join(folder);
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(
            dir.join("DriverPack.txt"),
            format!("Model=X\r\nRelease=24H2\r\nDate=2024-07-17\r\nSHA256={sha}\r\n"),
        )
        .unwrap();
    }

    #[test]
    fn every_known_model_gets_one_row_with_its_state() {
        let dir = tempfile::tempdir().unwrap();
        let share = dir.path();
        pack(share, "Lenovo/21CB", SHA_EE);
        pack(share, "Lenovo/21CC", "old");
        pack(share, "Example/TABLET 1", "");
        std::fs::write(share.join("DriverPacks/Models.txt"), "Lenovo 10M4\nLenovo ../x\n").unwrap();
        let catalogs = Catalogs(vec![(Vendor::Lenovo, CATALOG.into()), (Vendor::Dell, DELL.into())]);
        let sightings = [
            seen(Source::History, "PC-1", "", "21CB0012GE", ""),
            seen(Source::Record, "pc-1", "LENOVO", "21CB0012GE", ""),
            seen(Source::History, "PC-2", "", "Dell Pro 3 16 P316265", ""),
            seen(Source::History, "PC-3", "HP", "HP Example 1", ""),
            seen(Source::History, "PC-4", "Example", "Tablet 1", ""),
            seen(
                Source::History,
                "PC-5",
                "Microsoft Corporation",
                "=Surface, \"Example\"",
                "",
            ),
            seen(Source::History, "PC-6", "Microsoft Corporation", "Virtual Machine", ""),
            seen(Source::History, "PC-7", "", "ThinkPad", "Lenovo 99ZZ"),
            seen(Source::History, "PC-8", "..", "..", ""),
        ];
        let rows = coverage(share, &sightings, &catalogs, &Options::default()).unwrap();
        let row = |make: &str, key: &str| {
            rows.iter()
                .find(|row| row.make == make && row.key == key)
                .unwrap_or_else(|| panic!("{make} {key} in {rows:#?}"))
        };
        assert_eq!(
            (row("Lenovo", "21CB").state, row("Lenovo", "21CB").pcs),
            (State::Covered, 1)
        );
        assert_eq!(row("Lenovo", "21CC").state, State::Outdated);
        assert_eq!(row("Lenovo", "21CC").newest, "24H2 2024-07-17");
        let old = row("Lenovo", "10M4");
        assert_eq!(
            (old.state, old.model.as_str()),
            (State::NoOfficialPack, "ThinkCentre M715Q")
        );
        assert!(old.note.contains("none for win11"), "{}", old.note);
        assert_eq!(row("Lenovo", "99ZZ").state, State::NoOfficialPack);
        assert!(row("Lenovo", "99ZZ").page.starts_with("https://support.lenovo.com/"));
        assert_eq!(row("Dell", "0E2A").state, State::Missing);
        assert_eq!(
            (row("HP", "").state, row("HP", "").model.as_str()),
            (State::Missing, "HP Example 1")
        );
        assert!(row("HP", "").note.contains("was not read"));
        assert_eq!(row("Example", "TABLET 1").state, State::Covered);
        assert_eq!(row("..", "..").state, State::NoOfficialPack);
        assert!(!rows.iter().any(|row| row.model == "Virtual Machine"));
        assert_eq!(
            rows.last().unwrap().state,
            State::Covered,
            "what needs attention comes first"
        );

        let text = csv(&rows);
        assert_eq!(text.lines().count(), rows.len() + 1);
        assert!(text.contains(",\"'=Surface, \"\"Example\"\"\","), "{text}");
        assert!(text.contains(",2026-12-24,"), "{text}");
    }

    #[test]
    fn days_are_written_as_dates() {
        assert_eq!(day(951_782_400), "2000-02-29");
        assert_eq!(day(1_798_761_599), "2026-12-31");
        assert_eq!(day(0), "");
    }
}
