//! What of a share the agents of other sites get. An application or task sequence names its sites in
//! its catalog entry, and stays on the main share when it names none:
//!
//! ```xml
//! <Sites>all</Sites>
//! <Sites>3f1c2a9b7d5e4f60,0a1b2c3d4e5f6071</Sites>
//! ```
//!
//! Images follow the sequences that install them. Drivers, packages, scripts and tools go to every site.

use super::catalog::{key, list, Catalog, Item, Kind};
use super::references::names_applications;
use super::steps::{assigned, commands, steps, variables};
use super::storage::{self, Uses};
use super::texts::{mentions, Roots};
use super::walk::{is_below, Entry, Inventory};
use super::{rules, Finding, Severity, Watch};
use crate::media_catalog::{control_xml, named, parse, rewrite_ranges};
use serde::Serialize;
use std::collections::{BTreeMap, BTreeSet};
use std::io;
use std::path::Path;

pub const ELEMENT: &str = "Sites";
pub const ALL: &str = "all";
/// Content that belongs to an entry of a catalog. Below these, only what a site may have is shown to it.
const OWNED: [&str; 2] = ["applications", "operating systems"];

/// Where an entry goes besides the main share, which always has it.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub enum Release {
    #[default]
    Master,
    All,
    /// IDs of sites, sorted.
    Only(BTreeSet<String>),
}

impl Release {
    pub fn parse(text: &str) -> Self {
        let ids: BTreeSet<String> = list(text).map(str::to_ascii_lowercase).collect();
        if ids.contains(ALL) {
            Release::All
        } else if ids.is_empty() {
            Release::Master
        } else {
            Release::Only(ids)
        }
    }

    /// As in the API: empty, `all`, or the IDs.
    pub fn ids(&self) -> Vec<String> {
        match self {
            Release::Master => Vec::new(),
            Release::All => vec![ALL.into()],
            Release::Only(ids) => ids.iter().cloned().collect(),
        }
    }

    pub fn has(&self, site: &str) -> bool {
        match self {
            Release::Master => false,
            Release::All => true,
            Release::Only(ids) => ids.contains(site),
        }
    }
}

/// The names of the entries a site may have, in lower case and without braces.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct Allowed {
    pub applications: BTreeSet<String>,
    /// By ID.
    pub sequences: BTreeSet<String>,
    pub systems: BTreeSet<String>,
}

impl Allowed {
    pub fn of(catalog: &Catalog, site: &str) -> Self {
        let apps = catalog.items(Kind::Application);
        let known: BTreeSet<&str> = apps.iter().map(|a| a.guid.as_str()).collect();
        let released = |item: &&Item| item.sites.has(site);
        let mut left: Vec<&Item> = apps.iter().filter(released).collect();
        // What cannot work there is not offered: a program without one it needs, and a bundle that is empty.
        loop {
            let names: BTreeSet<&str> = left.iter().map(|a| a.guid.as_str()).collect();
            let missing = |d: &&String| known.contains(d.as_str()) && !names.contains(d.as_str());
            let before = left.len();
            left.retain(|app| {
                let gone = app.dependencies.iter().filter(missing).count();
                gone == 0 || (app.command.is_empty() && gone < app.dependencies.len())
            });
            if left.len() == before {
                break;
            }
        }
        let applications = left.into_iter().map(|a| a.guid.clone()).collect();
        let sequences: BTreeSet<String> = catalog
            .items(Kind::Sequence)
            .iter()
            .filter(released)
            .map(|s| s.id.to_lowercase())
            .collect();
        let systems = systems(catalog, &sequences);
        Allowed {
            applications,
            sequences,
            systems,
        }
    }

    fn has(&self, kind: Kind, item: &Item) -> bool {
        match kind {
            Kind::Application => self.applications.contains(&item.guid),
            Kind::System => self.systems.contains(&item.guid),
            Kind::Sequence => self.sequences.contains(&item.id.to_lowercase()),
            Kind::Driver | Kind::Package => true,
        }
    }
}

/// The images that these sequences install, by themselves or by way of the rules and machine records.
fn systems(catalog: &Catalog, sequences: &BTreeSet<String>) -> BTreeSet<String> {
    let is_system = |name: &str| {
        ["osguid", "operatingsystemguid"]
            .iter()
            .any(|n| name.eq_ignore_ascii_case(n))
    };
    let is_file = |name: &str| ["imagefile", "imagepath"].iter().any(|n| name.eq_ignore_ascii_case(n));
    let clear = |value: &str| !value.is_empty() && !value.contains('%');
    let mut found = BTreeSet::new();
    let (mut installs, mut open) = (false, false);
    for sequence in catalog
        .sequences
        .iter()
        .filter(|s| sequences.contains(&s.id.to_lowercase()))
    {
        let Some(doc) = sequence.xml.as_deref().and_then(|xml| parse(xml, "TS.xml").ok()) else {
            continue;
        };
        let (mut named, mut file) = (false, false);
        // Disabled steps too: somebody can turn them on again.
        for (name, value) in doc.descendants().filter(|n| n.is_element()).flat_map(variables) {
            if is_system(&name) && clear(&value) {
                named = true;
                found.insert(key(&value));
            }
            // What the wizard offers besides must be at the site as well.
            if name.eq_ignore_ascii_case("ImageChoices") {
                found.extend(list(&value).filter(|id| clear(id)).map(key));
            }
            file |= is_file(&name) && clear(&value);
        }
        if steps(&doc).iter().any(|step| step.handler == "apply") {
            installs = true;
            open |= !named && !file;
        }
    }
    if installs {
        let rules = [&catalog.rules, &catalog.bootstrap]
            .into_iter()
            .flat_map(|text| rules::lines(text));
        let rules = rules.map(|line| (line.key, line.value));
        let machines = catalog.machines.iter().flat_map(|m| m.variables.iter().cloned());
        let given: Vec<String> = rules
            .chain(machines)
            .filter(|(name, value)| is_system(name) && clear(value))
            .map(|(_, value)| key(&value))
            .collect();
        // Nothing tells which image it is: better all of them than a PC that stops.
        if open && given.is_empty() {
            found.extend(catalog.items(Kind::System).iter().map(|s| s.guid.clone()));
        }
        found.extend(given);
    }
    found
}

/// The share as one site may see it.
#[derive(Debug, Default)]
pub struct View {
    pub allowed: Allowed,
    /// Folders of `Control` with a sequence the site may not have.
    closed: BTreeSet<String>,
    /// Folders of applications and images, and whether the site may have one of their owners.
    owned: BTreeMap<String, bool>,
    /// Folders without an owner that something the site has names.
    named: BTreeSet<String>,
    /// The catalogs as the site gets them, by their path in lower case.
    pub catalogs: Vec<(String, Vec<u8>)>,
}

impl View {
    /// `files`: every file of the share, with the size.
    pub fn new(share: &Path, catalog: &Catalog, site: &str, files: &[(String, u64)]) -> io::Result<Self> {
        let allowed = Allowed::of(catalog, site);
        let roots = catalog.roots();
        let mut view = View {
            catalogs: catalogs(share, catalog, &allowed)?,
            ..View::default()
        };
        for kind in [Kind::Application, Kind::System] {
            for item in catalog.items(kind) {
                let may = allowed.has(kind, item);
                for path in folders(item, &roots) {
                    *view.owned.entry(path).or_default() |= may;
                }
            }
        }
        view.allowed = allowed;
        for (path, _) in files {
            let path = path.to_lowercase();
            let mut parts = path.split('/');
            if let (Some("control"), Some(id), Some(name), None) =
                (parts.next(), parts.next(), parts.next(), parts.next())
            {
                // The answer file stays when somebody removed the sequence, and has passwords.
                let sequence = name == "ts.xml" || (name.starts_with("unattend") && name.ends_with(".xml"));
                if sequence && !view.allowed.sequences.contains(id) {
                    view.closed.insert(id.to_string());
                }
            }
        }
        view.name_others(share, catalog, files)?;
        Ok(view)
    }

    /// Shared folders have no entry of their own. A site gets those that something it has reads.
    fn name_others(&mut self, share: &Path, catalog: &Catalog, files: &[(String, u64)]) -> io::Result<()> {
        let others: BTreeSet<String> = files
            .iter()
            .map(|(path, _)| path.to_lowercase())
            .filter(|path| self.owner(path) == Some(None))
            .map(|path| group(&path))
            .collect();
        if others.is_empty() {
            return Ok(());
        }
        let mut own = Catalog {
            rules: catalog.rules.clone(),
            bootstrap: catalog.bootstrap.clone(),
            addresses: catalog.addresses.clone(),
            machines: catalog.machines.clone(),
            ..Catalog::default()
        };
        for kind in Kind::ALL {
            let items = catalog.items(kind).iter().filter(|item| self.allowed.has(kind, item));
            own.items[kind as usize] = items.cloned().collect();
        }
        let entries = files
            .iter()
            .filter(|(path, _)| self.shows(path))
            .map(|(path, size)| Entry {
                path: path.clone(),
                size: *size,
                modified: 0,
                dir: false,
                access: Default::default(),
            });
        let uses: Uses = storage::uses(share, &own, &Inventory::of(entries.collect()), &Watch::default())?;
        self.named = others.into_iter().filter(|folder| uses.leads_to(folder)).collect();
        Ok(())
    }

    /// `None`: no content with an owner. `Some(None)`: nobody owns it.
    fn owner(&self, path: &str) -> Option<Option<bool>> {
        let top = path.split('/').next().unwrap_or_default();
        if !OWNED.contains(&top) || top.len() == path.len() {
            return None;
        }
        // The nearest folder decides: one application can lie in the folder of another.
        let mut at = path;
        loop {
            if let Some(may) = self.owned.get(at) {
                return Some(Some(*may));
            }
            match at.rsplit_once('/') {
                Some((above, _)) => at = above,
                None => return Some(None),
            }
        }
    }

    /// Whether the site may know this file of the share.
    pub fn shows(&self, path: &str) -> bool {
        let path = path.to_lowercase();
        if let Some(owner) = self.owner(&path) {
            return owner.unwrap_or_else(|| self.named.contains(&group(&path)));
        }
        let mut parts = path.split('/');
        match (parts.next(), parts.next(), parts.next()) {
            (Some("control"), Some(id), Some(_)) => !self.closed.contains(id),
            (Some("task sequences"), Some(id), _) => {
                let id = id.strip_suffix(".xml").unwrap_or(id);
                self.allowed.sequences.contains(id)
            }
            _ => true,
        }
    }

    /// Another text when a file appears or disappears for the site without a change of its own.
    pub fn identity(&self) -> String {
        let shown: Vec<&str> = self
            .owned
            .iter()
            .filter(|(_, may)| **may)
            .map(|(p, _)| p.as_str())
            .collect();
        let cut = self
            .owned
            .iter()
            .filter(|(path, may)| !**may && shown.iter().any(|folder| is_below(path, folder)));
        format!(
            "{:?}\n{shown:?}\n{:?}\n{:?}",
            self.allowed,
            cut.map(|(path, _)| path).collect::<Vec<_>>(),
            self.named
        )
    }
}

/// An application or image below its kind: two folders deep.
fn group(path: &str) -> String {
    path.split('/').take(2).collect::<Vec<_>>().join("/")
}

/// The folders of an entry, in lower case.
fn folders(item: &Item, roots: &Roots) -> BTreeSet<String> {
    let mut found: BTreeSet<String> = [&item.source, &item.working]
        .into_iter()
        .chain(&item.content_paths)
        .flat_map(|value| Uses::field(value, roots))
        .filter(|mention| !mention.open)
        .map(|mention| mention.path.to_lowercase())
        .collect();
    let image = Uses::field(&item.image_file, roots).into_iter().filter(|m| !m.open);
    found.extend(image.map(|mention| group(&mention.path.to_lowercase())));
    // Nobody owns a whole kind of content.
    found.retain(|path| path.contains('/'));
    found
}

/// Applications, images and sequences with their folders in the tree, without what the site may not have.
fn catalogs(share: &Path, catalog: &Catalog, allowed: &Allowed) -> io::Result<Vec<(String, Vec<u8>)>> {
    let mut found = Vec::new();
    for kind in [Kind::Application, Kind::System, Kind::Sequence] {
        let hidden: BTreeSet<&str> = catalog
            .items(kind)
            .iter()
            .filter(|item| !allowed.has(kind, item))
            .map(|item| item.guid.as_str())
            .collect();
        for (name, element) in [(kind.catalog(), kind.element()), (kind.groups(), "group")] {
            let Some(xml) = control_xml(share, name)? else {
                continue;
            };
            let doc = parse(&xml, name)?;
            let mut out = Vec::new();
            for node in doc.root_element().children().filter(|n| named(*n, element)) {
                if element != "group" {
                    // Read again just now: only what is known and allowed stays.
                    let item = Item::read(node, &xml);
                    if !allowed.has(kind, &item) {
                        out.push(node.range());
                        continue;
                    }
                }
                let lost = |n: &roxmltree::Node<'_, '_>| {
                    named(*n, ELEMENT)
                        || ((named(*n, "Dependency") || named(*n, "Member"))
                            && hidden.contains(key(n.text().unwrap_or_default()).as_str()))
                };
                out.extend(node.children().filter(lost).map(|n| n.range()));
            }
            let text = rewrite_ranges(&xml, out.into_iter().map(|range| (range, String::new())).collect());
            found.push((format!("control/{}", name.to_lowercase()), text.into_bytes()));
        }
    }
    Ok(found)
}

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Serialize)]
pub struct Named {
    pub guid: String,
    pub name: String,
}

/// Something that goes to a site without the applications it needs there.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Serialize)]
pub struct Gap {
    /// `sequence`, `application` or `rules`.
    pub kind: &'static str,
    /// ID of the sequence or GUID of the application.
    pub id: String,
    pub name: String,
    pub applications: Vec<Named>,
    /// IDs of the sites.
    pub sites: Vec<String>,
}

/// What the named applications bring along: what they need, what replaced them, and old versions to remove.
fn with_needs(catalog: &Catalog, roots: &Roots, start: impl IntoIterator<Item = String>) -> BTreeSet<String> {
    let apps = catalog.items(Kind::Application);
    let mut open: Vec<String> = start.into_iter().collect();
    let mut found = BTreeSet::new();
    while let Some(guid) = open.pop() {
        let Some(app) = apps.iter().find(|a| a.guid == guid).filter(|a| a.enabled) else {
            continue;
        };
        if !found.insert(guid) {
            continue;
        }
        open.extend(app.dependencies.iter().cloned());
        open.extend(Some(app.replaced_by.clone()).filter(|guid| !guid.is_empty()));
        open.extend(
            apps.iter()
                .filter(|old| old.replaced_by == app.guid && old.uninstall_replaced)
                .map(|old| old.guid.clone()),
        );
        open.extend(in_text(catalog, roots, &app.command));
    }
    found
}

/// The applications whose folder a command line names.
fn in_text(catalog: &Catalog, roots: &Roots, text: &str) -> Vec<String> {
    let paths: Vec<String> = mentions(text, roots)
        .into_iter()
        .filter(|m| !m.open)
        .map(|m| m.path.to_lowercase())
        .collect();
    if paths.is_empty() {
        return Vec::new();
    }
    let owns = |app: &&Item| {
        let own = Uses::field(&app.source, roots);
        let own: Vec<String> = own
            .into_iter()
            .map(|m| m.path.to_lowercase())
            .filter(|p| p.contains('/'))
            .collect();
        paths.iter().any(|path| own.iter().any(|folder| is_below(path, folder)))
    };
    let apps = catalog.items(Kind::Application).iter().filter(owns);
    apps.map(|a| a.guid.clone()).collect()
}

fn in_variables<'a>(variables: impl Iterator<Item = (&'a str, &'a str)>) -> Vec<String> {
    variables
        .filter(|(name, value)| names_applications(name) && !value.contains('%'))
        .flat_map(|(_, value)| list(value).map(key).collect::<Vec<_>>())
        .collect()
}

/// What goes to one of `sites` without the applications it needs there. In no order that means something.
pub fn gaps(catalog: &Catalog, sites: &[String]) -> Vec<Gap> {
    let roots = catalog.roots();
    let mut needs: Vec<(&'static str, String, String, Release, BTreeSet<String>)> = Vec::new();
    for item in catalog
        .items(Kind::Sequence)
        .iter()
        .filter(|i| i.sites != Release::Master)
    {
        let xml = catalog
            .sequences
            .iter()
            .find(|s| s.id == item.id)
            .and_then(|s| s.xml.as_deref());
        let Some(doc) = xml.and_then(|xml| parse(xml, "TS.xml").ok()) else {
            continue;
        };
        let set = assigned(&doc);
        let mut start = in_variables(set.iter().map(|(_, name, value)| (name.as_str(), value.as_str())));
        for (_, command) in commands(&doc) {
            start.extend(in_text(catalog, &roots, &command));
        }
        let all = with_needs(catalog, &roots, start);
        needs.push(("sequence", item.id.clone(), item.name.clone(), item.sites.clone(), all));
    }
    for item in catalog
        .items(Kind::Application)
        .iter()
        .filter(|i| i.sites != Release::Master)
    {
        let mut all = with_needs(catalog, &roots, [item.guid.clone()]);
        all.remove(&item.guid);
        needs.push((
            "application",
            item.guid.clone(),
            item.name.clone(),
            item.sites.clone(),
            all,
        ));
    }
    let lines = rules::lines(&catalog.rules);
    let start = in_variables(lines.iter().map(|l| (l.key.as_str(), l.value.as_str())));
    let all = with_needs(catalog, &roots, start);
    // The rules apply wherever a sequence can run.
    let used: BTreeSet<String> = sites
        .iter()
        .filter(|site| catalog.items(Kind::Sequence).iter().any(|s| s.sites.has(site)))
        .cloned()
        .collect();
    needs.push((
        "rules",
        String::new(),
        "CustomSettings.ini".into(),
        Release::Only(used),
        all,
    ));

    let mut found: BTreeMap<(usize, Vec<Named>), Gap> = BTreeMap::new();
    for site in sites {
        for (at, (kind, id, name, release, all)) in needs.iter().enumerate() {
            if !release.has(site) {
                continue;
            }
            let missing: Vec<Named> = catalog
                .items(Kind::Application)
                .iter()
                .filter(|app| all.contains(&app.guid) && !app.sites.has(site))
                .map(|app| Named {
                    guid: app.guid.clone(),
                    name: app.name.clone(),
                })
                .collect();
            if missing.is_empty() {
                continue;
            }
            let gap = found.entry((at, missing.clone())).or_insert_with(|| Gap {
                kind,
                id: id.clone(),
                name: name.clone(),
                applications: missing,
                sites: Vec::new(),
            });
            gap.sites.push(site.clone());
        }
    }
    found.into_values().collect()
}

/// For `rdt check`, which knows no names of sites. Silent while nothing goes to a site.
pub(super) fn check(catalog: &Catalog, findings: &mut Vec<Finding>) {
    let entries = || {
        catalog
            .items(Kind::Application)
            .iter()
            .chain(catalog.items(Kind::Sequence))
    };
    let mut sites: BTreeSet<String> = BTreeSet::new();
    for entry in entries() {
        match &entry.sites {
            Release::Master => {}
            // Any site that no entry names.
            Release::All => drop(sites.insert("*".into())),
            Release::Only(ids) => sites.extend(ids.iter().cloned()),
        }
    }
    if sites.is_empty() {
        return;
    }
    let sites: Vec<String> = sites.into_iter().collect();
    for gap in gaps(catalog, &sites) {
        let place = match gap.kind {
            "sequence" => format!("task sequence {}", gap.id),
            "application" => format!("application '{}'", gap.name),
            _ => format!("Control\\{}", gap.name),
        };
        let names: Vec<String> = gap.applications.iter().map(|a| format!("'{}'", a.name)).collect();
        findings.push(
            Finding::warn(
                "site-application-missing",
                place,
                format!(
                    "It is used at a site that does not get the application {}",
                    names.join(", ")
                ),
            )
            .fix("Make the application available at the same sites (Available at), or take it out there."),
        );
    }
    let partly = |id: &str| {
        let mut all = catalog.items(Kind::Sequence).iter();
        let found = all.find(|s| s.id.eq_ignore_ascii_case(id.trim()));
        found
            .filter(|s| sites.iter().any(|site| !s.sites.has(site)))
            .map(|s| s.id.clone())
    };
    let is_sequence = |name: &str| name.eq_ignore_ascii_case("TaskSequenceID");
    for line in rules::lines(&catalog.rules)
        .iter()
        .filter(|line| is_sequence(&line.key))
    {
        if let Some(id) = partly(&line.value) {
            findings.push(not_everywhere(
                &format!("Control\\CustomSettings.ini, line {}", line.number),
                &id,
            ));
        }
    }
    for machine in &catalog.machines {
        let named = machine.variables.iter().find(|(name, _)| is_sequence(name));
        if let Some(id) = named.and_then(|(_, id)| partly(id)) {
            findings.push(not_everywhere(&format!("machine record {}", machine.label), &id));
        }
    }
}

fn not_everywhere(place: &str, id: &str) -> Finding {
    Finding::new(
        Severity::Info,
        "site-sequence-missing",
        place,
        format!("It names the task sequence {id}, which not every site gets: a PC there stops with a message"),
    )
    .fix("Fine for PCs of the main share. Otherwise make the sequence available at the site (Available at).")
}

#[cfg(test)]
mod tests {
    use super::super::testing::{self, seed, APP, IMAGE, OTHER_APP};
    use super::*;

    const A: &str = "aaaaaaaaaaaaaaaa";
    const B: &str = "bbbbbbbbbbbbbbbb";

    /// The share of the other tests with a release for the application, the bundle and the sequence.
    fn share(root: &Path, app: &str, bundle: &str, sequence: &str) -> Catalog {
        testing::share(root);
        let sites = |ids: &str| {
            if ids.is_empty() {
                String::new()
            } else {
                format!("<Sites>{ids}</Sites>")
            }
        };
        let apps = format!(
            r#"<applications><application guid="{APP}" enable="True"><Name>Tool</Name><Source>.\Applications\Tool</Source><CommandLine>setup.exe /s</CommandLine>{}</application><application guid="{OTHER_APP}" enable="True"><Name>Customer</Name><Dependency>{APP}</Dependency><Dependency>{{5}}</Dependency>{}</application><application guid="{{5}}" enable="True"><Name>Fonts</Name><Source>.\Applications\Fonts</Source><CommandLine>fonts.cmd</CommandLine><Sites>all</Sites></application></applications>"#,
            sites(app),
            sites(bundle)
        );
        let sequences = format!(
            r#"<tss><ts guid="{{4}}" enable="True"><Name>Windows 11</Name><ID>W11</ID>{}</ts><ts guid="{{6}}" enable="True"><Name>Lab</Name><ID>LAB</ID></ts></tss>"#,
            sites(sequence)
        );
        seed(
            root,
            &[
                ("Control/Applications.xml", &apps),
                (
                    "Control/ApplicationGroups.xml",
                    &format!(
                        r#"<groups><group guid="{{0}}"><Name>default</Name><Member>{APP}</Member><Member>{{5}}</Member></group></groups>"#
                    ),
                ),
                ("Control/TaskSequences.xml", &sequences),
                ("Control/LAB/Unattend.xml", "<unattend/>"),
                ("Control/LAB/TS.xml", "<sequence/>"),
                (
                    "Applications/Fonts/fonts.cmd",
                    r"copy %DEPLOYROOT%\Applications\Shared\x.ttf",
                ),
                ("Applications/Shared/x.ttf", "x"),
                ("Applications/Secret/x.exe", "x"),
            ],
        );
        Catalog::load(root).unwrap()
    }

    fn view(root: &Path, catalog: &Catalog, site: &str) -> View {
        let files: Vec<(String, u64)> = super::super::walk::walk(root, &Watch::default(), None)
            .unwrap()
            .entries
            .into_iter()
            .filter(|e| !e.dir)
            .map(|e| (e.path, e.size))
            .collect();
        View::new(root, catalog, site, &files).unwrap()
    }

    fn text(view: &View, name: &str) -> String {
        let (_, bytes) = view.catalogs.iter().find(|(path, _)| path == name).unwrap();
        String::from_utf8(bytes.clone()).unwrap()
    }

    #[test]
    fn releases_are_read_and_written() {
        for (text, ids) in [("", vec![]), (" ALL , x", vec!["all"]), ("B; a,b", vec!["a", "b"])] {
            assert_eq!(Release::parse(text).ids(), ids, "{text}");
        }
        assert!(!Release::Master.has(A) && Release::All.has(A) && !Release::parse(B).has(A));
    }

    #[test]
    fn a_site_sees_nothing_until_somebody_releases_it() {
        let dir = tempfile::tempdir().unwrap();
        let catalog = share(dir.path(), "", "", "");
        let seen = view(dir.path(), &catalog, A);
        for hidden in [
            "Applications/Tool/setup.exe",
            "Applications/Secret/x.exe",
            "Operating Systems/W11/install.wim",
            "Operating Systems/W11/install.wim.rdt-image.xml",
            "Control/W11/TS.xml",
            "Control/LAB/Unattend.xml",
            "Task Sequences/W11/x.xml",
            "Task Sequences/W11.xml",
        ] {
            assert!(!seen.shows(hidden), "{hidden}");
        }
        for shown in [
            "Control/CustomSettings.ini",
            "Control/Winget/index.json",
            "Scripts/Custom.ps1",
            "DriverPacks/Lenovo/x.inf",
            "Applications/Fonts/fonts.cmd",
            // The script of an application the site has reads it.
            "Applications/Shared/x.ttf",
        ] {
            assert!(seen.shows(shown), "{shown}");
        }
        let apps = text(&seen, "control/applications.xml");
        assert!(
            apps.contains("Fonts") && !apps.contains("Tool") && !apps.contains("Customer") && !apps.contains("Sites")
        );
        assert!(!text(&seen, "control/applicationgroups.xml").contains(APP));
        assert!(!text(&seen, "control/tasksequences.xml").contains("W11"));
        assert!(!text(&seen, "control/operatingsystems.xml").contains(IMAGE));
        assert!(gaps(&catalog, &[A.into()]).is_empty());
    }

    #[test]
    fn one_of_two_sites_gets_a_sequence_with_its_image() {
        let dir = tempfile::tempdir().unwrap();
        let catalog = share(dir.path(), A, "all", A);
        let (a, b) = (view(dir.path(), &catalog, A), view(dir.path(), &catalog, B));
        for path in [
            "Applications/Tool/setup.exe",
            "Operating Systems/W11/install.wim",
            "Control/W11/TS.xml",
        ] {
            assert!(a.shows(path) && !b.shows(path), "{path}");
        }
        assert!(!a.shows("Control/LAB/TS.xml"));
        assert!(text(&a, "control/operatingsystems.xml").contains(IMAGE));
        assert!(text(&a, "control/applications.xml").contains(&format!("<Dependency>{APP}</Dependency>")));
        // The bundle works at the other site too, without the application that is not there.
        let apps = text(&b, "control/applications.xml");
        assert!(apps.contains("Customer") && !apps.contains(APP), "{apps}");
        assert_ne!(a.identity(), b.identity());
        assert_eq!(a.identity(), view(dir.path(), &catalog, A).identity());

        let found = gaps(&catalog, &[A.into(), B.into()]);
        assert_eq!(found.len(), 1, "{found:?}");
        assert_eq!(
            (found[0].kind, found[0].name.as_str(), &found[0].sites[..]),
            ("application", "Customer", &[B.to_string()][..])
        );
        assert_eq!(found[0].applications[0].name, "Tool");
    }

    #[test]
    fn a_program_without_what_it_needs_is_not_offered() {
        let app = |guid: &str, command: &str, needs: &[&str], sites: Release| Item {
            guid: guid.into(),
            name: guid.into(),
            enabled: true,
            command: command.into(),
            dependencies: needs.iter().map(|n| n.to_string()).collect(),
            sites,
            ..Item::default()
        };
        let mut catalog = Catalog::default();
        catalog.items[Kind::Application as usize] = vec![
            app("a", "a.exe", &["b"], Release::All),
            app("b", "b.exe", &["c", "gone"], Release::All),
            app("c", "c.exe", &[], Release::Master),
            app("bundle", "", &["a"], Release::All),
            app("d", "d.exe", &["gone"], Release::All),
        ];
        assert_eq!(Allowed::of(&catalog, A).applications, BTreeSet::from(["d".to_string()]));
        let found = gaps(&catalog, &[A.into()]);
        assert!(found
            .iter()
            .all(|gap| gap.applications.len() == 1 && gap.applications[0].guid == "c"));
        assert_eq!(found.len(), 3);
    }

    #[test]
    fn the_check_names_what_is_missing_at_a_site() {
        let dir = tempfile::tempdir().unwrap();
        // Shares without sites have nothing to hear.
        let mut findings = Vec::new();
        testing::share(dir.path());
        check(&Catalog::load(dir.path()).unwrap(), &mut findings);
        assert!(findings.is_empty());

        let catalog = share(dir.path(), B, "", "all");
        check(&catalog, &mut findings);
        let found: Vec<_> = findings.iter().map(|f| (f.id, f.place.as_str())).collect();
        assert_eq!(found, [("site-application-missing", "task sequence W11")]);
        assert!(findings[0].message.contains("'Tool'"));

        findings.clear();
        check(&share(dir.path(), "all", "", A), &mut findings);
        // LENOVO in the rules leads to W11, which only one site has.
        let found: Vec<_> = findings.iter().map(|f| (f.id, f.severity)).collect();
        assert_eq!(found, [("site-sequence-missing", Severity::Info)]);
    }

    #[test]
    fn a_sequence_that_leaves_the_image_open_brings_all_of_them() {
        let dir = tempfile::tempdir().unwrap();
        let mut catalog = share(dir.path(), "", "", "all");
        let body = "<sequence><step type=\"BDD_InstallOS\" name=\"Image\"/></sequence>";
        catalog.sequences[0].xml = Some(body.into());
        assert_eq!(Allowed::of(&catalog, A).systems, BTreeSet::from([key(IMAGE)]));
        let two = "<sequence><step type=\"BDD_InstallOS\" name=\"Image\"><variable name=\"OSGUID\">{7}</variable><variable name=\"ImageChoices\">{8}; {6}</variable></step></sequence>";
        catalog.sequences[0].xml = Some(two.into());
        assert_eq!(
            Allowed::of(&catalog, A).systems,
            BTreeSet::from(["6".to_string(), "7".into(), "8".into()])
        );
        catalog.sequences[0].xml = Some(body.into());
        catalog.rules.push_str("OSGUID={9}\r\n");
        assert_eq!(Allowed::of(&catalog, A).systems, BTreeSet::from(["9".to_string()]));
        catalog.sequences[0].xml = Some("<sequence/>".into());
        assert!(Allowed::of(&catalog, A).systems.is_empty());
    }
}
