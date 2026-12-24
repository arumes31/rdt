//! What takes the space of a share, and what of it nothing uses.
//!
//! Content counts as unused only when no catalog names it, no rule, sequence, script, machine record
//! or command line mentions it, and no script builds a path that could lead there. Disabled steps and
//! answer files count too, and while a file that may name content is damaged, nothing is unused.

use super::catalog::{Catalog, Kind};
use super::steps::variables;
use super::texts::{is_stock_script, mentions, Mention, Roots};
use super::walk::{is_below, Entry, Inventory};
use super::{relative, shown, Watch};
use crate::media_catalog::{find_entry_ci, parse};
use crate::settings::decode_text;
use serde::Serialize;
use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::fs;
use std::io;
use std::path::Path;
use std::time::UNIX_EPOCH;

/// Scripts above this size are installers that end in `.cmd` or the like.
const MAX_SCRIPT: u64 = 1024 * 1024;
/// Smaller files are not worth looking for twice.
const MIN_DUPLICATE: u64 = 1024 * 1024;
const LARGEST: usize = 25;
/// Kinds of content with a catalog of their own.
const CONTENT: [Kind; 4] = [Kind::Application, Kind::System, Kind::Driver, Kind::Package];
/// Ends the name of the file with the recorded hash of the one beside it.
pub(super) const RECORD: &str = ".hash.json";
const LANGUAGE_PACKS: &str = "Packages/LanguagePacks";

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Folder {
    pub path: String,
    pub bytes: u64,
    pub files: u64,
}

/// Content that nothing names.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Unused {
    /// Relative to the share, with backslashes.
    pub path: String,
    pub bytes: u64,
    pub files: u64,
    /// Newest change of a file in it, seconds since 1970.
    pub modified: u64,
    pub why: String,
}

/// A catalog entry that nothing uses.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Idle {
    pub kind: &'static str,
    pub name: String,
    pub path: String,
    pub bytes: u64,
    pub why: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Duplicate {
    /// Of one copy.
    pub bytes: u64,
    pub paths: Vec<String>,
}

#[derive(Debug, Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Report {
    pub bytes: u64,
    pub files: u64,
    /// The folders directly in the share.
    pub tops: Vec<Folder>,
    /// Applications, images, driver packs and the like, the largest first.
    pub largest: Vec<Folder>,
    pub largest_files: Vec<Folder>,
    pub unused: Vec<Unused>,
    pub idle: Vec<Idle>,
    /// `None`: not looked for.
    pub duplicates: Option<Vec<Duplicate>>,
    /// Folders in which nothing can be called unused, and why.
    pub notes: Vec<String>,
}

/// What names content, with the file or record that does.
#[derive(Debug, Default)]
pub struct Uses {
    /// Path in lower case with `/`, and who names it.
    paths: BTreeMap<String, String>,
    /// Folders below which a text builds its path itself.
    open: BTreeMap<String, String>,
    /// Texts of rules, sequences and scripts in lower case, for a last search by name.
    texts: Vec<(String, String)>,
    /// A sequence that cannot be read: nobody knows what it names.
    damaged: Option<String>,
}

impl Uses {
    /// A field that holds one path: in the share, or with the address of the share in front.
    fn name(&mut self, value: &str, roots: &Roots, who: &str) {
        for mention in Self::field(value, roots) {
            self.mention(mention, who);
        }
    }

    /// The same for a file whose neighbours belong to it, such as sxs and $OEM$ beside an image.
    fn name_folder(&mut self, value: &str, roots: &Roots, who: &str) {
        for mut mention in Self::field(value, roots) {
            if !mention.open {
                mention.path = mention
                    .path
                    .rsplit_once('/')
                    .map_or("", |(folder, _)| folder)
                    .to_string();
            }
            self.mention(mention, who);
        }
    }

    pub(super) fn field(value: &str, roots: &Roots) -> Vec<Mention> {
        match relative(value).filter(|_| !value.contains('%')) {
            Some(path) => vec![Mention {
                path,
                open: false,
                rooted: true,
            }],
            // Quoted: the whole field is the path, spaces included.
            None => mentions(&format!("\"{}\"", value.trim()), roots),
        }
    }

    fn mention(&mut self, mention: Mention, who: &str) {
        let path = mention.path.to_lowercase();
        // Whoever names a whole kind of content may read any of it.
        let list = if mention.open || !path.contains('/') {
            &mut self.open
        } else {
            &mut self.paths
        };
        list.entry(path).or_insert_with(|| who.to_string());
    }

    /// Who names `path`, something in it, or a folder around it.
    fn of(&self, path: &str) -> Option<&str> {
        let path = path.to_lowercase();
        let below = self
            .paths
            .range(path.clone()..)
            .take_while(|(p, _)| p.starts_with(&path))
            .find(|(p, _)| is_below(p, &path));
        below
            .or_else(|| self.paths.iter().find(|(p, _)| is_below(&path, p)))
            .map(|(_, who)| who.as_str())
    }

    /// Who names something in `path`, but not `path` as a whole.
    fn inside(&self, path: &str) -> bool {
        let path = path.to_lowercase();
        !self.paths.iter().any(|(p, _)| is_below(&path, p))
            && self.paths.keys().any(|p| *p != path && is_below(p, &path))
    }

    /// A text that may lead to `path` by way of a variable.
    fn open_at(&self, path: &str) -> Option<(&str, &str)> {
        let path = path.to_lowercase();
        self.open
            .iter()
            .find(|(p, _)| is_below(&path, p))
            .map(|(p, who)| (p.as_str(), who.as_str()))
    }

    /// Whether a text names `path`, or may lead there by way of a variable.
    pub(super) fn leads_to(&self, path: &str) -> bool {
        self.of(path).is_some() || self.open_at(path).is_some()
    }

    /// A text that has the name of the folder in it, without its path.
    fn by_name(&self, path: &str) -> Option<&str> {
        let name = path.rsplit('/').next().unwrap_or(path).to_lowercase();
        // Such a short name is a part of many words, or an ID: it counts as a part of a path or in quotes.
        let short = name.len() < 4;
        let alone = |text: &str, at: usize| {
            let around = [text[..at].chars().next_back(), text[at + name.len()..].chars().next()];
            let both = |set: &str| around.iter().all(|c| c.is_some_and(|c| set.contains(c)));
            let one = around.iter().any(|c| matches!(c, Some('\\' | '/')));
            both("\"'") || one && !around.iter().any(|c| c.is_some_and(char::is_alphanumeric))
        };
        let named = |text: &str| text.match_indices(&name).any(|(at, _)| !short || alone(text, at));
        self.texts
            .iter()
            .find(|(_, text)| named(text))
            .map(|(who, _)| who.as_str())
    }
}

/// When a control file changed. `None`: it is not there or cannot be asked.
pub(super) fn changed(share: &Path, name: &str) -> Option<u64> {
    let path = find_entry_ci(&share.join("Control"), name).ok()??;
    let time = fs::metadata(path).ok()?.modified().ok()?;
    Some(time.duration_since(UNIX_EPOCH).ok()?.as_secs())
}

/// Read what every catalog, rule, sequence, machine record and script names.
pub fn uses(share: &Path, catalog: &Catalog, inventory: &Inventory, watch: &Watch) -> io::Result<Uses> {
    let roots = catalog.roots();
    let mut uses = Uses::default();
    let mut texts: Vec<(String, String)> = Vec::new();
    // The engine looks there when no LanguagePackPath is set.
    uses.name(LANGUAGE_PACKS, &roots, "the step for language packs");
    for kind in CONTENT {
        for item in catalog.items(kind) {
            let who = format!("the {} '{}'", kind.word(), item.name);
            for path in [&item.source, &item.working].into_iter().chain(&item.content_paths) {
                uses.name(path, &roots, &who);
            }
            uses.name_folder(&item.image_file, &roots, &who);
            if !item.command.is_empty() {
                texts.push((who, item.command.clone()));
            }
        }
    }
    texts.push(("CustomSettings.ini".into(), catalog.rules.clone()));
    texts.push(("Bootstrap.ini".into(), catalog.bootstrap.clone()));
    for entry in inventory.entries.iter().filter(|e| is_control_xml(e)) {
        watch.check()?;
        let who = shown(&entry.path);
        let Ok(text) = fs::read(share.join(&entry.path)).and_then(decode_text) else {
            uses.damaged.get_or_insert(who);
            continue;
        };
        let Ok(doc) = parse(&text, &entry.path) else {
            // An answer file is read as it is. A sequence can be repaired, and what it names is needed then.
            if is_sequence(&entry.path) {
                uses.damaged.get_or_insert(who);
            } else {
                texts.push((who, text));
            }
            continue;
        };
        // All steps, also disabled ones: somebody can turn them on again.
        for node in doc.descendants().filter(|n| n.is_element()) {
            for (name, value) in variables(node) {
                match name.to_ascii_lowercase().as_str() {
                    "imagefile" | "imagepath" => uses.name_folder(&value, &roots, &who),
                    "languagepackpath" | "sourcepath" | "windowssource" => uses.name(&value, &roots, &who),
                    _ => {}
                }
            }
            let own = node.children().filter_map(|n| n.text().filter(|_| n.is_text()));
            for text in own.chain(node.attribute("startIn")).filter(|t| !t.trim().is_empty()) {
                texts.push((who.clone(), text.to_string()));
            }
        }
    }
    for machine in &catalog.machines {
        let who = format!("the machine record {}", machine.label);
        texts.extend(machine.variables.iter().map(|(_, value)| (who.clone(), value.clone())));
    }
    for (place, text) in scripts(share, inventory, watch)? {
        texts.push((shown(&place), text));
    }
    for (who, text) in &texts {
        for mention in mentions(text, &roots) {
            uses.mention(mention, who);
        }
    }
    uses.texts = texts
        .into_iter()
        .map(|(who, text)| (who, text.to_lowercase()))
        .collect();
    Ok(uses)
}

fn is_sequence(path: &str) -> bool {
    let lower = path.to_ascii_lowercase();
    lower.ends_with("/ts.xml") || lower.starts_with("task sequences/")
}

/// Sequences and answer files, also those no catalog names: `Control\<ID>\*.xml` and `Task Sequences`.
fn is_control_xml(entry: &Entry) -> bool {
    let lower = entry.path.to_ascii_lowercase();
    let name = lower.rsplit('/').next().unwrap_or_default();
    let xml = name.ends_with(".xml") && lower.starts_with("control/") && lower.matches('/').count() > 1;
    // The engine also takes a sequence without an extension there.
    let legacy = lower.starts_with("task sequences/") && (name.ends_with(".xml") || !name.contains('.'));
    !entry.dir && (xml || legacy)
}

/// The scripts of the share with their text, without those that come with MDT.
pub(super) fn scripts(share: &Path, inventory: &Inventory, watch: &Watch) -> io::Result<Vec<(String, String)>> {
    let mut found = Vec::new();
    for entry in inventory.entries.iter().filter(|e| is_script(e)) {
        watch.check()?;
        // A file that cannot be read or is no text names nothing that can be looked up.
        let Ok(bytes) = fs::read(share.join(&entry.path)) else {
            continue;
        };
        let text = decode_text(bytes.clone()).unwrap_or_else(|_| bytes.into_iter().map(char::from).collect());
        found.push((entry.path.clone(), text));
    }
    Ok(found)
}

fn is_script(entry: &Entry) -> bool {
    let lower = entry.path.to_ascii_lowercase();
    let Some((top, _)) = lower.split_once('/') else {
        return false;
    };
    let name = lower.rsplit('/').next().unwrap_or_default();
    let extension = name.rsplit_once('.').map_or("", |(_, ext)| ext);
    !entry.dir
        && entry.size <= MAX_SCRIPT
        && matches!(top, "scripts" | "applications" | "packages" | "control" | "$oem$")
        && matches!(extension, "ps1" | "psm1" | "cmd" | "bat" | "vbs" | "wsf" | "js" | "kix")
        && !(top == "scripts" && is_stock_script(name))
}

fn sum<'a>(path: &str, entries: impl Iterator<Item = &'a Entry>) -> (Folder, u64) {
    let mut folder = Folder {
        path: shown(path),
        bytes: 0,
        files: 0,
    };
    let mut newest = 0;
    for entry in entries.filter(|e| !e.dir) {
        folder.bytes += entry.size;
        folder.files += 1;
        newest = newest.max(entry.modified);
    }
    (folder, newest)
}

pub fn report(
    share: &Path,
    catalog: &Catalog,
    inventory: &Inventory,
    duplicates: bool,
    watch: &Watch,
) -> io::Result<Report> {
    let uses = uses(share, catalog, inventory, watch)?;
    let mut report = Report::default();
    let (all, _) = sum("", inventory.entries.iter());
    (report.bytes, report.files) = (all.bytes, all.files);
    for top in inventory.children("").filter(|e| e.dir) {
        report.tops.push(sum(&top.path, inventory.below(&top.path)).0);
        if top.path.eq_ignore_ascii_case("Control") {
            continue;
        }
        // Driver packs are sorted by vendor and model, the other kinds hold one item per folder.
        let deeper = top.path.eq_ignore_ascii_case("DriverPacks");
        for child in inventory.children(&top.path).filter(|e| e.dir) {
            if deeper {
                for pack in inventory.children(&child.path).filter(|e| e.dir) {
                    report.largest.push(sum(&pack.path, inventory.below(&pack.path)).0);
                }
            } else {
                report.largest.push(sum(&child.path, inventory.below(&child.path)).0);
            }
        }
    }
    let by_size = |folders: &mut Vec<Folder>| {
        folders.sort_by(|a, b| b.bytes.cmp(&a.bytes).then_with(|| a.path.cmp(&b.path)));
    };
    by_size(&mut report.tops);
    by_size(&mut report.largest);
    report.largest.truncate(LARGEST);
    report.largest_files = inventory
        .entries
        .iter()
        .filter(|e| !e.dir)
        .map(|e| Folder {
            path: shown(&e.path),
            bytes: e.size,
            files: 1,
        })
        .collect();
    by_size(&mut report.largest_files);
    report.largest_files.truncate(LARGEST);
    unused(catalog, inventory, &uses, &mut report);
    for path in &inventory.unfinished {
        report.notes.push(format!(
            "{} ({}) is a copy that is not finished, or was cut off.",
            shown(path),
            super::size_text(size_of(&share.join(path)))
        ));
    }
    idle(catalog, inventory, &uses, &mut report);
    if duplicates {
        report.duplicates = Some(find_duplicates(share, inventory, watch)?);
    }
    Ok(report)
}

fn size_of(path: &Path) -> u64 {
    match fs::symlink_metadata(path) {
        Ok(meta) if meta.is_dir() => {
            let entries = fs::read_dir(path).into_iter().flatten().flatten();
            entries.map(|entry| size_of(&entry.path())).sum()
        }
        Ok(meta) => meta.len(),
        Err(_) => 0,
    }
}

/// Why the catalog of a kind says nothing about its content. That does not make the content unused.
fn silent(catalog: &Catalog, kind: Kind) -> Option<String> {
    if let Some(name) = [kind.catalog(), kind.groups()]
        .into_iter()
        .find(|name| catalog.is_damaged(name))
    {
        return Some(format!("Control\\{name} is damaged"));
    }
    let missing = catalog.missing.contains(&kind);
    missing.then(|| format!("Control\\{} is missing", kind.catalog()))
}

fn unused(catalog: &Catalog, inventory: &Inventory, uses: &Uses, report: &mut Report) {
    // The list of sequences, the machine records and the settings can lead to any content.
    // The recorded hash of a file goes with that file.
    let record = |file: &Entry| {
        let of = file.path.strip_suffix(RECORD);
        !file.dir && of.is_some_and(|of| inventory.has_file(of))
    };
    let any = |place: &str| {
        !CONTENT
            .iter()
            .flat_map(|kind| [kind.catalog(), kind.groups()])
            .chain(["SelectionProfiles.xml"])
            .any(|name| place == format!("Control\\{name}"))
    };
    let damaged = catalog.broken.iter().find(|f| f.id == "xml-invalid" && any(&f.place));
    if let Some(place) = uses.damaged.as_ref().or(damaged.map(|f| &f.place)) {
        report.notes.push(format!(
            "{place} cannot be read. It may name content, so nothing counts as unused until it is repaired."
        ));
        return;
    }
    for kind in CONTENT {
        let top = kind.folder();
        if let Some(why) = silent(catalog, kind) {
            if inventory.children(top).next().is_some() {
                report
                    .notes
                    .push(format!("{top}: {why}, so nothing there counts as unused."));
            }
            continue;
        }
        if let Some((_, who)) = uses.open_at(top) {
            report.notes.push(format!(
                "{top}: {who} builds paths there with a variable, so nothing there counts as unused."
            ));
            continue;
        }
        let mut folders = vec![top.to_string()];
        while let Some(folder) = folders.pop() {
            for child in inventory.children(&folder) {
                if child.dir && uses.inside(&child.path) {
                    // Part of it is in use: look one level deeper. Files beside it stay.
                    folders.push(child.path.clone());
                } else if uses.of(&child.path).is_none()
                    && uses.open_at(&child.path).is_none()
                    && (child.dir || folder == top && !record(child))
                {
                    if let Some(who) = uses.by_name(&child.path) {
                        report.notes.push(format!(
                            "{}: kept, {who} has this name in its text.",
                            shown(&child.path)
                        ));
                        continue;
                    }
                    let (size, modified) = sum(&child.path, inventory.below(&child.path));
                    report.unused.push(Unused {
                        path: size.path,
                        bytes: size.bytes,
                        files: size.files,
                        modified: modified.max(child.modified),
                        why: format!(
                            "No entry in {} names it, and no rule, task sequence, machine record or script mentions it.",
                            kind.catalog()
                        ),
                    });
                }
            }
        }
    }
    // The image update keeps the file it replaced. One generation is worth keeping, but not forever.
    let known = silent(catalog, Kind::System).is_none();
    for file in inventory
        .below("Servicing/Previous")
        .filter(|e| !e.dir && known && !record(e))
    {
        if uses.of(&file.path).is_none() && uses.open_at(&file.path).is_none() && uses.by_name(&file.path).is_none() {
            report.unused.push(Unused {
                path: shown(&file.path),
                bytes: file.size,
                files: 1,
                modified: file.modified,
                why: "'rdt os update' replaced this image by a newer one and kept it in case that one does not work."
                    .into(),
            });
        }
    }
    report
        .unused
        .sort_by(|a, b| b.bytes.cmp(&a.bytes).then_with(|| a.path.cmp(&b.path)));
    report.notes.sort();
    report.notes.dedup();
}

/// Applications and images in the catalog that no sequence, profile, rule or machine record uses.
fn idle(catalog: &Catalog, inventory: &Inventory, uses: &Uses, report: &mut Report) {
    let named = |guid: &str| uses.texts.iter().any(|(_, text)| text.contains(guid));
    let assigned_to: BTreeSet<&str> = catalog
        .items(Kind::Application)
        .iter()
        .filter(|a| a.enabled)
        .flat_map(|a| a.dependencies.iter().map(String::as_str))
        .collect();
    let machines: BTreeSet<String> = catalog
        .machines
        .iter()
        .flat_map(|m| m.applications.iter().map(|a| super::catalog::key(a)))
        .collect();
    for (kind, why) in [
        (
            Kind::Application,
            "The application is disabled, and no task sequence, profile, rule or machine record names it. Delete it from the catalog to free the space.",
        ),
        (
            Kind::System,
            "No task sequence or rule installs this image. Delete it from the catalog to free the space.",
        ),
    ] {
        for item in catalog.items(kind) {
            // Technicians can pick every enabled application in the wizard.
            let free = kind == Kind::Application
                && (item.enabled || assigned_to.contains(item.guid.as_str()) || machines.contains(&item.guid));
            if item.guid.is_empty() || free || named(&item.guid) {
                continue;
            }
            let Some(path) = relative(&item.source).or_else(|| relative(&item.image_file)) else { continue };
            report.idle.push(Idle {
                kind: kind.word(),
                name: item.name.clone(),
                bytes: sum(&path, inventory.below(&path)).0.bytes,
                path: shown(&path),
                why: why.into(),
            });
        }
    }
    report.idle.sort_by_key(|i| std::cmp::Reverse(i.bytes));
}

/// Files with the same content. Driver packs share theirs by hard links already and are left out.
fn find_duplicates(share: &Path, inventory: &Inventory, watch: &Watch) -> io::Result<Vec<Duplicate>> {
    let mut sizes: HashMap<u64, Vec<&Entry>> = HashMap::new();
    for entry in &inventory.entries {
        let packs = entry.path.to_ascii_lowercase().starts_with("driverpacks/");
        if !entry.dir && entry.size >= MIN_DUPLICATE && !packs {
            sizes.entry(entry.size).or_default().push(entry);
        }
    }
    sizes.retain(|_, entries| entries.len() > 1);
    watch.begin(
        "Comparing files",
        sizes.iter().map(|(size, e)| size * e.len() as u64).sum(),
    );
    let mut found = Vec::new();
    for (size, entries) in sizes {
        let mut contents: BTreeMap<String, Vec<String>> = BTreeMap::new();
        for entry in entries {
            // Somebody may have it open or have deleted it meanwhile.
            let Ok(mut file) = fs::File::open(share.join(&entry.path)) else {
                continue;
            };
            match super::pump(&mut file, &mut io::sink(), watch) {
                Ok((_, hash)) => contents.entry(hash).or_default().push(shown(&entry.path)),
                Err(error) if error.kind() == io::ErrorKind::Interrupted => return Err(error),
                Err(_) => {}
            }
        }
        found.extend(
            contents
                .into_values()
                .filter(|paths| paths.len() > 1)
                .map(|paths| Duplicate { bytes: size, paths }),
        );
    }
    found.sort_by(|a, b| {
        let wasted = |d: &Duplicate| d.bytes * (d.paths.len() as u64 - 1);
        wasted(b).cmp(&wasted(a)).then_with(|| a.paths.cmp(&b.paths))
    });
    Ok(found)
}

#[cfg(test)]
mod tests {
    use super::super::testing::{self, seed};
    use super::super::walk::walk;
    use super::*;

    fn look(root: &Path, duplicates: bool) -> Report {
        let watch = Watch::default();
        let inventory = walk(root, &watch, None).unwrap();
        report(root, &Catalog::load(root).unwrap(), &inventory, duplicates, &watch).unwrap()
    }

    fn unused(report: &Report) -> Vec<&str> {
        let mut paths: Vec<_> = report.unused.iter().map(|u| u.path.as_str()).collect();
        paths.sort();
        paths
    }

    #[test]
    fn only_content_that_nothing_names_is_unused() {
        let dir = tempfile::tempdir().unwrap();
        testing::share(dir.path());
        seed(
            dir.path(),
            &[
                ("Applications/Old/setup.exe", "MZMZ"),
                ("Applications/Studio/Used/a.msi", ""),
                ("Applications/Studio/Lost/b.msi", ""),
                ("Applications/Studio/beside.txt", ""),
                ("Applications/ByScript/x.ps1", ""),
                ("Applications/ByRule/x", ""),
                ("Applications/NamedOnly/x", ""),
                ("Applications/VC/setup.exe", ""),
                ("Applications/Git/setup.exe", ""),
                ("Applications/ByScript/y.cmd", "start %~dp0..\\VC\\setup.exe\r\nrem digital, git"),
                ("Applications/loose.zip", "zip"),
                ("Applications/loose.zip.hash.json", "{}"),
                ("Packages/KB1/kb.msu", ""),
                ("Operating Systems/W11/sources/sxs/a.cab", ""),
                ("Operating Systems/W10/install.wim", "old image"),
                ("Servicing/Previous/install-1.wim", "older"),
                ("Operating Systems/W10/.rdt-wim-a1B2c3/serviced.wim", "half"),
                ("Scripts/Copy.ps1", "Copy-Item \"$root\\Applications\\ByScript\\x.ps1\" C:\\"),
                (
                    "Control/CustomSettings.ini",
                    "[Settings]\nPriority=Default\n[Default]\nExtra=%DEPLOYROOT%\\Applications\\ByRule\nFolder=NamedOnly\n",
                ),
                (
                    "Control/Packages.xml",
                    r#"<packages><package guid="{9}"><Name>S</Name><Source>.\Applications\Studio\Used</Source></package></packages>"#,
                ),
            ],
        );
        let found = look(dir.path(), false);
        assert_eq!(
            unused(&found),
            [
                r"Applications\Git",
                r"Applications\Old",
                r"Applications\Studio\Lost",
                r"Applications\loose.zip",
                r"Operating Systems\W10",
                r"Packages\KB1",
                r"Servicing\Previous\install-1.wim",
            ]
        );
        assert!(found
            .notes
            .iter()
            .any(|n| n.contains("NamedOnly") && n.contains("CustomSettings.ini")));
        let half = r"Operating Systems\W10\.rdt-wim-a1B2c3 (0.0 KB) is a copy";
        assert!(found.notes.iter().any(|n| n.starts_with(half)), "{:?}", found.notes);
        assert!(found.duplicates.is_none());
        assert!(found.tops.iter().any(|t| t.path == "Applications" && t.files == 13));
        let old = found.unused.iter().find(|u| u.path == r"Applications\Old").unwrap();
        assert_eq!((old.bytes, old.files), (4, 1));
        assert!(old.why.contains("Applications.xml") && old.modified > 0);
    }

    #[test]
    fn a_path_built_with_a_variable_and_a_damaged_catalog_protect_the_folder() {
        let dir = tempfile::tempdir().unwrap();
        testing::share(dir.path());
        seed(
            dir.path(),
            &[
                ("Applications/Old/setup.exe", ""),
                ("Applications/Models/21CB/x", ""),
                ("Packages/KB1/kb.msu", ""),
                (
                    "Scripts/ZTIApplications.wsf",
                    r#"path = root & "\Applications\" & name"#,
                ),
                ("Scripts/Model.cmd", r"%DEPLOYROOT%\Applications\Models\%Model%\x"),
                ("Control/Packages.xml", "<packages"),
            ],
        );
        // Scripts of MDT do not count: the engine has its own.
        assert_eq!(unused(&look(dir.path(), false)), [r"Applications\Old"]);
        seed(dir.path(), &[("Scripts/Any.ps1", r#""$share\Applications\$name""#)]);
        let found = look(dir.path(), false);
        assert_eq!(unused(&found), Vec::<&str>::new());
        assert!(
            found
                .notes
                .iter()
                .any(|n| n.starts_with("Applications: Scripts\\Any.ps1")),
            "{:?}",
            found.notes
        );
        assert!(found
            .notes
            .iter()
            .any(|n| n.starts_with("Packages: ") && n.contains("damaged")));
    }

    #[test]
    fn paths_with_the_address_and_what_the_engine_looks_for_itself_are_in_use() {
        let dir = tempfile::tempdir().unwrap();
        testing::share(dir.path());
        seed(
            dir.path(),
            &[
                (
                    "Control/Applications.xml",
                    r#"<applications><application guid="{1}"><Name>A</Name><Source>\\deploy01\Deploy$\Applications\By Address</Source><WorkingDirectory>%DEPLOYROOT%\Applications\By Variable</WorkingDirectory><ContentPath>\\DEPLOY01\deploy$\Applications\Fonts\</ContentPath></application></applications>"#,
                ),
                (
                    "Control/OperatingSystems.xml",
                    r#"<oss><os guid="{2}"><Name>W</Name><ImageFile>%DEPLOYROOT%\Operating Systems\W 11\sources\install.wim</ImageFile></os></oss>"#,
                ),
                ("Control/Packages.xml", "<packages/>"),
                ("Applications/By Address/setup.exe", ""),
                ("Applications/By Variable/setup.exe", ""),
                ("Applications/Fonts/a.ttf", ""),
                ("Applications/Old/setup.exe", ""),
                ("Operating Systems/W 11/sources/sxs/a.cab", ""),
                ("Operating Systems/W 11/sources/install.wim", ""),
                ("Packages/LanguagePacks/de-de/lp.cab", ""),
                ("Packages/KB1/a.msu", ""),
            ],
        );
        // The application and image of the sample share have no entry any more.
        assert_eq!(
            unused(&look(dir.path(), false)),
            [
                r"Applications\Old",
                r"Applications\Tool",
                r"Operating Systems\W11",
                r"Packages\KB1"
            ]
        );
    }

    #[test]
    fn a_missing_catalog_and_a_damaged_sequence_protect_content() {
        let dir = tempfile::tempdir().unwrap();
        testing::share(dir.path());
        seed(
            dir.path(),
            &[
                ("Applications/Old/setup.exe", ""),
                ("Packages/KB1/a.msu", ""),
                ("Servicing/Previous/install-1.wim", ""),
            ],
        );
        let found = look(dir.path(), false);
        assert_eq!(
            unused(&found),
            [r"Applications\Old", r"Servicing\Previous\install-1.wim"]
        );
        assert_eq!(
            found.notes,
            [r"Packages: Control\Packages.xml is missing, so nothing there counts as unused."]
        );
        fs::remove_file(dir.path().join("Control/OperatingSystems.xml")).unwrap();
        assert_eq!(unused(&look(dir.path(), false)), [r"Applications\Old"]);

        // Also one that no catalog names, and the list of sequences.
        for (path, text) in [
            ("Control/OTHER/TS.xml", "<sequence"),
            ("Task Sequences/OLD/ts.xml", "<sequence"),
            ("Control/TaskSequences.xml", "<tss"),
        ] {
            let before = fs::read(dir.path().join(path)).ok();
            seed(dir.path(), &[(path, text)]);
            let found = look(dir.path(), false);
            assert_eq!(unused(&found), Vec::<&str>::new(), "{path}");
            assert!(found.notes[0].starts_with(&shown(path)), "{:?}", found.notes);
            match before {
                Some(bytes) => fs::write(dir.path().join(path), bytes).unwrap(),
                None => fs::remove_file(dir.path().join(path)).unwrap(),
            }
        }
    }

    #[test]
    fn disabled_steps_and_answer_files_name_content() {
        let dir = tempfile::tempdir().unwrap();
        testing::share(dir.path());
        seed(
            dir.path(),
            &[
                ("Applications/Paused/a.exe", ""),
                ("Applications/R & D/a.exe", ""),
                ("Applications/Damaged/a.exe", ""),
                ("Applications/Old/a.exe", ""),
                (
                    "Control/W11/TS.xml",
                    &testing::sequence(
                        r#"<group name="Later" disable="true"><step name="Off"><action>"%DEPLOYROOT%\Applications\Paused\a.exe"</action></step></group>"#,
                    ),
                ),
                (
                    "Control/W11/Unattend.xml",
                    r#"<unattend><Path>"\\deploy01\Deploy$\Applications\R &amp; D\a.exe"</Path></unattend>"#,
                ),
                (
                    "Control/OTHER/Unattend.xml",
                    r"<unattend><Path>\\deploy01\Deploy$\Applications\Damaged\a.exe</Path>",
                ),
            ],
        );
        assert_eq!(unused(&look(dir.path(), false)), [r"Applications\Old"]);
    }

    #[test]
    fn idle_entries_and_duplicates() {
        let dir = tempfile::tempdir().unwrap();
        testing::share(dir.path());
        let big = "x".repeat(MIN_DUPLICATE as usize);
        seed(
            dir.path(),
            &[
                (
                    "Control/Applications.xml",
                    r#"<applications><application guid="{aaaa-1}" enable="False"><Name>Off</Name><Source>.\Applications\Off</Source></application><application guid="{aaaa-2}"><Name>On</Name><Source>.\Applications\On</Source></application></applications>"#,
                ),
                (
                    "Control/OperatingSystems.xml",
                    r#"<oss><os guid="{33333333-3333-3333-3333-333333333333}"><Name>Used</Name><ImageFile>.\Operating Systems\W11\install.wim</ImageFile></os><os guid="{bbbb}"><Name>Spare</Name><ImageFile>.\Operating Systems\S\install.wim</ImageFile></os></oss>"#,
                ),
                ("Applications/Off/a.bin", &big),
                ("Applications/On/b.bin", &big),
                ("Applications/On/c.bin", &format!("y{}", &big[1..])),
                ("DriverPacks/Lenovo/21CB/d.bin", &big),
            ],
        );
        let found = look(dir.path(), true);
        let idle: Vec<_> = found.idle.iter().map(|i| (i.kind, i.name.as_str())).collect();
        assert_eq!(idle, [("application", "Off"), ("operating system", "Spare")]);
        assert_eq!(
            found.duplicates.unwrap(),
            [Duplicate {
                bytes: MIN_DUPLICATE,
                paths: vec![r"Applications\Off\a.bin".into(), r"Applications\On\b.bin".into()],
            }]
        );
        assert!(found.largest.iter().any(|l| l.path == r"DriverPacks\Lenovo\21CB"));
    }
}
