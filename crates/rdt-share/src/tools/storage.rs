//! What takes the space of a share, and what of it nothing uses.
//!
//! Content counts as unused only when no catalog names it, no rule, sequence, script, machine record
//! or command line mentions it, and no script builds a path that could lead there.

use super::catalog::{Catalog, Kind};
use super::steps::{assigned, commands};
use super::texts::{is_stock_script, mentions, Mention};
use super::walk::{is_below, Entry, Inventory};
use super::{relative, shown, Watch};
use crate::media_catalog::parse;
use crate::settings::decode_text;
use serde::Serialize;
use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::fs;
use std::io;
use std::path::Path;

/// Scripts above this size are installers that end in `.cmd` or the like.
const MAX_SCRIPT: u64 = 1024 * 1024;
/// Smaller files are not worth looking for twice.
const MIN_DUPLICATE: u64 = 1024 * 1024;
const LARGEST: usize = 25;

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
}

impl Uses {
    fn name(&mut self, path: &str, who: &str) {
        if let Some(path) = relative(path) {
            let (open, rooted) = (false, true);
            self.mention(Mention { path, open, rooted }, who);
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

    /// A text that has the name of the folder in it, without its path.
    fn by_name(&self, path: &str) -> Option<&str> {
        let name = path.rsplit('/').next().unwrap_or(path).to_lowercase();
        if name.len() < 4 {
            // Such a short name is in every text.
            return None;
        }
        self.texts
            .iter()
            .find(|(_, text)| text.contains(&name))
            .map(|(who, _)| who.as_str())
    }
}

/// Read what every catalog, rule, sequence, machine record and script names.
pub fn uses(share: &Path, catalog: &Catalog, inventory: &Inventory, watch: &Watch) -> io::Result<Uses> {
    let roots = catalog.roots();
    let mut uses = Uses::default();
    let mut texts: Vec<(String, String)> = Vec::new();
    for kind in [Kind::Application, Kind::System, Kind::Driver, Kind::Package] {
        for item in catalog.items(kind) {
            let who = format!("the {} '{}'", kind.word(), item.name);
            uses.name(&item.source, &who);
            uses.name(&item.working, &who);
            for path in &item.content_paths {
                uses.name(path, &who);
            }
            // Files beside the image, such as sxs and $OEM$, belong to it.
            if let Some((folder, _)) = relative(&item.image_file).as_deref().and_then(|p| p.rsplit_once('/')) {
                uses.name(folder, &who);
            }
            if !item.command.is_empty() {
                texts.push((who, item.command.clone()));
            }
        }
    }
    texts.push(("CustomSettings.ini".into(), catalog.rules.clone()));
    texts.push(("Bootstrap.ini".into(), catalog.bootstrap.clone()));
    for sequence in &catalog.sequences {
        let who = format!("the task sequence {}", sequence.id);
        let Some(doc) = sequence.xml.as_deref().and_then(|xml| parse(xml, "TS.xml").ok()) else {
            continue;
        };
        for (_, name, value) in assigned(&doc) {
            if matches!(
                name.to_ascii_lowercase().as_str(),
                "imagefile" | "imagepath" | "languagepackpath" | "sourcepath" | "windowssource"
            ) {
                uses.name(&value, &who);
            }
            texts.push((who.clone(), format!("{value}\n")));
        }
        texts.extend(commands(&doc).into_iter().map(|(_, command)| (who.clone(), command)));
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
    idle(catalog, inventory, &uses, &mut report);
    if duplicates {
        report.duplicates = Some(find_duplicates(share, inventory, watch)?);
    }
    Ok(report)
}

fn unused(catalog: &Catalog, inventory: &Inventory, uses: &Uses, report: &mut Report) {
    for kind in [Kind::Application, Kind::System, Kind::Driver, Kind::Package] {
        let top = kind.folder();
        // A damaged catalog names nothing. That does not make its content unused.
        if catalog
            .broken
            .iter()
            .any(|f| f.id == "xml-invalid" && [kind.catalog(), kind.groups()].iter().any(|n| f.place.ends_with(n)))
        {
            report.notes.push(format!(
                "{top}: Control\\{} is damaged, so nothing there counts as unused.",
                kind.catalog()
            ));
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
                    && (child.dir || folder == top)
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
    for file in inventory.below("Servicing/Previous").filter(|e| !e.dir) {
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
                ("Applications/loose.zip", "zip"),
                ("Packages/KB1/kb.msu", ""),
                ("Operating Systems/W11/sources/sxs/a.cab", ""),
                ("Operating Systems/W10/install.wim", "old image"),
                ("Servicing/Previous/install-1.wim", "older"),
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
        assert!(found.duplicates.is_none());
        assert!(found.tops.iter().any(|t| t.path == "Applications" && t.files == 9));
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
