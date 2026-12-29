//! What an MDT deployment share brings: which parts come over as they are, which are converted, and
//! which have no equivalent. Reads only.

use super::catalog::{key, list, Catalog, Item, Kind};
use super::mdt_rules::{convert, replace_roots, RuleChange};
use super::references::names_applications;
use super::sites::ELEMENT;
use super::steps::{assigned, commands, handler};
use super::texts::{is_stock_script, mentions, servers, Roots};
use super::walk::{walk, Inventory};
use super::{display, invalid, lint, relative, share_root, shown, Watch};
use crate::media_catalog::{named, parse, rewrite_ranges};
use serde::Serialize;
use std::collections::{BTreeMap, BTreeSet};
use std::io;
use std::path::{Path, PathBuf};

/// What happens to an entry.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum State {
    AsIs,
    Converted,
    /// Comes over, but something in it does not work here or is missing.
    Attention,
    NoEquivalent,
}

/// Something that can be chosen, or that is left behind.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Entry {
    /// `application:<guid>`, `sequence:<ID>` and the like. Empty: cannot be chosen.
    pub id: String,
    /// `applications`, `systems`, `drivers`, `packages`, `sequences`, `profiles`, `rules`, `scripts`.
    pub kind: &'static str,
    pub name: String,
    pub state: State,
    pub notes: Vec<String>,
    pub bytes: u64,
    pub files: u64,
    /// IDs of the entries it does not work without.
    pub needs: Vec<String>,
    /// The new share has it already.
    pub present: bool,
}

#[derive(Debug, Default, Serialize)]
pub struct Analysis {
    pub source: String,
    pub entries: Vec<Entry>,
    /// By rule file.
    pub rules: BTreeMap<String, Vec<RuleChange>>,
}

pub const KINDS: [&str; 8] = [
    "applications",
    "systems",
    "drivers",
    "packages",
    "sequences",
    "profiles",
    "rules",
    "scripts",
];
pub const RULE_FILES: [&str; 2] = ["CustomSettings.ini", "Bootstrap.ini"];

/// Both shares, read once for the analysis and the copy.
pub(super) struct Shares {
    pub source: PathBuf,
    pub target: PathBuf,
    pub old: Catalog,
    pub new: Catalog,
    pub inventory: Inventory,
    /// Addresses of the old share.
    pub roots: Roots,
    /// Address of the new one, or empty.
    pub address: String,
}

pub(super) fn open(source: &Path, target: &Path, address: &str, watch: &Watch) -> io::Result<Shares> {
    let (source, target) = (share_root(source)?, share_root(target)?);
    if source == target || source.starts_with(&target) || target.starts_with(&source) {
        return Err(invalid("the MDT share and the new share must be two separate folders"));
    }
    watch.begin("Reading the MDT share", 0);
    let mut old = Catalog::load(&source)?;
    let new = Catalog::load(&target)?;
    let inventory = walk(&source, watch, None)?;
    let shown = display(&source);
    if shown.starts_with(r"\\") {
        old.addresses.push(shown);
    }
    let roots = old.roots();
    let address = match address.trim().trim_end_matches('\\') {
        "" => new.addresses.first().cloned().unwrap_or_default(),
        given if given.starts_with(r"\\") => given.to_string(),
        given => {
            return Err(invalid(format!(
                r"'{given}' is no address of a share, such as \\deploy01\Deploy$"
            )))
        }
    };
    Ok(Shares {
        source,
        target,
        old,
        new,
        inventory,
        roots,
        address: address.trim_end_matches('\\').to_string(),
    })
}

pub fn analyze(source: &Path, target: &Path, address: &str, watch: &Watch) -> io::Result<Analysis> {
    Ok(inspect(&open(source, target, address, watch)?))
}

/// The entry of the old catalog as it goes into the new one.
pub(super) fn converted(shares: &Shares, kind: Kind, item: &Item) -> String {
    let item = &Item {
        // The IDs are those of the other server: here, somebody decides anew which sites get it.
        xml: without(&item.xml, ELEMENT),
        ..item.clone()
    };
    match kind {
        Kind::Application => {
            // The engine passes the command line of an application to cmd.exe as it is, without
            // putting in its variables. So it needs the address itself.
            if shares.address.is_empty() {
                return item.xml.clone();
            }
            let command = convert_command(shares, &item.command);
            let xml = replace_text(&item.xml, "CommandLine", &item.command, &command);
            let working = replace_roots(&item.working, &shares.roots, ".");
            replace_text(&xml, "WorkingDirectory", &item.working, &working)
        }
        _ => item.xml.clone(),
    }
}

fn convert_command(shares: &Shares, command: &str) -> String {
    let mut roots = shares.roots.clone();
    roots.extend(["%deployroot%".into(), "%deployshare%".into()]);
    replace_roots(command, &roots, &shares.address)
}

fn without(xml: &str, element: &str) -> String {
    let Ok(doc) = parse(xml, element) else {
        return xml.to_string();
    };
    let nodes = doc.root_element().children().filter(|n| named(*n, element));
    rewrite_ranges(xml, nodes.map(|n| (n.range(), String::new())).collect())
}

/// Replace the text of the first element with this name.
fn replace_text(xml: &str, element: &str, old: &str, new: &str) -> String {
    if old == new {
        return xml.to_string();
    }
    let Ok(doc) = parse(xml, element) else {
        return xml.to_string();
    };
    let Some(node) = doc.root_element().children().find(|n| n.tag_name().name() == element) else {
        return xml.to_string();
    };
    let escaped = new.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;");
    let range = node.range();
    format!(
        "{}<{element}>{escaped}</{element}>{}",
        &xml[..range.start],
        &xml[range.end..]
    )
}

/// The body of a sequence with the address of the old share taken out.
pub(super) fn converted_sequence(shares: &Shares, xml: &str) -> String {
    replace_roots(xml, &shares.roots, "%DEPLOYROOT%")
}

/// Folders and files of the share an entry brings along, relative to it.
pub(super) fn content(item: &Item, kind: Kind) -> Vec<String> {
    let mut paths: Vec<String> = [&item.source].into_iter().filter_map(|p| relative(p)).collect();
    if kind == Kind::Application {
        paths.extend(item.content_paths.iter().filter_map(|p| relative(p)));
    }
    if let Some((folder, _)) = relative(&item.image_file).as_deref().and_then(|p| p.rsplit_once('/')) {
        paths.push(folder.to_string());
    }
    // A path inside another one comes along with it. A whole kind of content is never one entry.
    paths.retain(|p| p.contains('/'));
    paths.sort();
    let mut kept: Vec<String> = Vec::new();
    for path in paths {
        if !kept
            .iter()
            .any(|k| super::walk::is_below(&path.to_lowercase(), &k.to_lowercase()))
        {
            kept.push(path);
        }
    }
    kept
}

fn size(inventory: &Inventory, paths: &[String]) -> (u64, u64) {
    let files = paths.iter().flat_map(|p| inventory.below(p)).filter(|e| !e.dir);
    files.fold((0, 0), |(bytes, count), e| (bytes + e.size, count + 1))
}

/// The top folder of a driver in the tree of the Workbench.
pub(super) fn driver_folders(catalog: &Catalog) -> BTreeMap<String, String> {
    let mut folders = BTreeMap::new();
    for group in catalog.groups(Kind::Driver) {
        let name = group.name.trim_matches('\\');
        if name.is_empty() || name.eq_ignore_ascii_case("default") || name.eq_ignore_ascii_case("hidden") {
            continue;
        }
        let top = name.split('\\').next().unwrap_or(name);
        for member in &group.members {
            folders.entry(member.clone()).or_insert_with(|| top.to_string());
        }
    }
    folders
}

pub(super) const NO_FOLDER: &str = "(no folder)";

/// The entry of the analysis a driver belongs to.
pub(super) fn driver_entry(folders: &BTreeMap<String, String>, guid: &str) -> String {
    format!("drivers:{}", folders.get(guid).map_or(NO_FOLDER, String::as_str))
}

/// Scripts somebody added to the ones of MDT, relative to the share.
pub(super) fn own_scripts(inventory: &Inventory) -> Vec<String> {
    inventory
        .below("Scripts")
        .filter(|e| !e.dir && !is_stock_script(e.path.rsplit('/').next().unwrap_or_default()))
        .map(|e| e.path.clone())
        .collect()
}

pub(super) fn inspect(shares: &Shares) -> Analysis {
    let mut analysis = Analysis {
        source: display(&shares.source),
        ..Analysis::default()
    };
    let entries = &mut analysis.entries;
    for item in shares.old.items(Kind::Application) {
        entries.push(application(shares, item));
    }
    for item in shares.old.items(Kind::System) {
        entries.push(system(shares, item));
    }
    drivers(shares, entries);
    for item in shares.old.items(Kind::Package) {
        entries.push(plain(shares, Kind::Package, "packages", item));
    }
    sequences(shares, entries);
    for profile in shares.old.profiles.iter() {
        let present = shares.new.profile(&profile.name).is_some();
        entries.push(Entry {
            id: format!("profile:{}", profile.name),
            kind: "profiles",
            name: profile.name.clone(),
            state: State::AsIs,
            notes: Vec::new(),
            bytes: 0,
            files: 0,
            needs: Vec::new(),
            present,
        });
    }
    for (name, text) in [
        (RULE_FILES[0], &shares.old.rules),
        (RULE_FILES[1], &shares.old.bootstrap),
    ] {
        if text.trim().is_empty() {
            continue;
        }
        let (_, changes) = convert(text, &shares.roots, &shares.address);
        let off = changes.iter().filter(|c| c.action == "off").count();
        let mut notes = vec!["It holds the passwords of the deployment. Check who can read the new share.".to_string()];
        if off > 0 {
            notes.push(format!(
                "{off} line(s) mean nothing here and become comments with the reason."
            ));
        }
        let there = if name == RULE_FILES[0] {
            &shares.new.rules
        } else {
            &shares.new.bootstrap
        };
        entries.push(Entry {
            id: format!("rules:{name}"),
            kind: "rules",
            name: name.to_string(),
            state: if changes.is_empty() {
                State::AsIs
            } else {
                State::Converted
            },
            notes,
            bytes: text.len() as u64,
            files: 1,
            needs: Vec::new(),
            present: !there.trim().is_empty(),
        });
        analysis.rules.insert(name.to_string(), changes);
    }
    let entries = &mut analysis.entries;
    scripts(shares, entries);
    left_behind(shares, entries);
    for finding in &shares.old.broken {
        entries.push(Entry {
            id: String::new(),
            kind: "rules",
            name: finding.place.clone(),
            state: State::Attention,
            notes: vec![format!("Cannot be read: {}", finding.message)],
            bytes: 0,
            files: 1,
            needs: Vec::new(),
            present: false,
        });
    }
    analysis
}

fn plain(shares: &Shares, kind: Kind, group: &'static str, item: &Item) -> Entry {
    let paths = content(item, kind);
    let (bytes, files) = size(&shares.inventory, &paths);
    let mut notes = Vec::new();
    for path in paths.iter().filter(|p| shares.inventory.get(p).is_none()) {
        notes.push(format!("{} does not exist, so only the entry comes over.", shown(path)));
    }
    if !item.source.is_empty() && relative(&item.source).is_none() {
        notes.push(format!(
            "Its source {} is not in the share. Copy it there first.",
            item.source
        ));
    }
    Entry {
        id: format!("{}:{}", group.trim_end_matches('s'), item.guid),
        kind: group,
        name: item.name.clone(),
        state: if notes.is_empty() {
            State::AsIs
        } else {
            State::Attention
        },
        notes,
        bytes,
        files,
        needs: Vec::new(),
        present: shares.new.has(kind, &item.guid),
    }
}

fn application(shares: &Shares, item: &Item) -> Entry {
    let mut entry = plain(shares, Kind::Application, "applications", item);
    entry.needs = item.dependencies.iter().map(|d| format!("application:{d}")).collect();
    let new = converted(shares, Kind::Application, item);
    if new != item.xml {
        entry
            .notes
            .push("The address of the old share in it is replaced by the new one.".into());
        entry.state = entry.state.max(State::Converted);
    } else if item.command.contains("%DEPLOYROOT%") || !mentions_root(shares, &item.command).is_empty() {
        entry.notes.push(
            "Its command line names the old share. Give the address of the new share to have it replaced.".into(),
        );
        entry.state = State::Attention;
    }
    foreign_servers(shares, &new, &mut entry);
    let command = item.command.to_ascii_lowercase();
    if command.contains(".wsf") {
        entry
            .notes
            .push("It runs a .wsf script. If the script uses ZTIUtility.vbs, rewrite it in PowerShell.".into());
        entry.state = State::Attention;
    }
    entry
}

fn mentions_root(shares: &Shares, text: &str) -> Vec<String> {
    mentions(text, &shares.roots)
        .into_iter()
        .filter(|m| m.rooted && !text.to_ascii_lowercase().contains("%scriptroot%"))
        .map(|m| m.path)
        .collect()
}

/// Servers besides the two shares.
fn foreign_servers(shares: &Shares, text: &str, entry: &mut Entry) {
    let own: Vec<&str> = shares
        .old
        .addresses
        .iter()
        .chain([&shares.address])
        .filter_map(|a| a.trim_start_matches('\\').split(['\\', '.']).next())
        .collect();
    let mut hosts: Vec<String> = servers(text).into_iter().map(|(_, host)| host).collect();
    hosts.retain(|h| {
        !own.iter()
            .any(|o| !o.is_empty() && h.split('.').next().is_some_and(|s| s.eq_ignore_ascii_case(o)))
    });
    if !hosts.is_empty() {
        entry.notes.push(format!(
            "It names another server: {}. Check that it stays.",
            hosts.join(", ")
        ));
        entry.state = entry.state.max(State::Attention);
    }
}

fn system(shares: &Shares, item: &Item) -> Entry {
    let mut entry = plain(shares, Kind::System, "systems", item);
    match relative(&item.image_file) {
        Some(image) if !shares.inventory.has_file(&image) => {
            entry.notes = vec![format!("Its image {} does not exist.", shown(&image))];
            entry.state = State::Attention;
        }
        Some(_) => {}
        None => {
            entry
                .notes
                .push("It has no image file, only setup files. The engine installs images.".into());
            entry.state = State::NoEquivalent;
            entry.id.clear();
        }
    }
    let text = |name: &str| {
        parse(&item.xml, "os")
            .ok()
            .map(|doc| crate::media_catalog::field(doc.root_element(), name).to_ascii_lowercase())
            .unwrap_or_default()
    };
    if text("Platform").contains("arm") {
        entry.notes.push("Images for ARM64 are not supported.".into());
        entry.state = State::NoEquivalent;
        entry.id.clear();
    } else if text("Build").starts_with("6.") {
        entry
            .notes
            .push("Windows 8.1, Server 2012 R2 and older are not tested with this engine.".into());
        entry.state = State::Attention;
    }
    entry
}

fn drivers(shares: &Shares, entries: &mut Vec<Entry>) {
    let folders = driver_folders(&shares.old);
    let mut found: BTreeMap<String, (Entry, BTreeSet<String>, usize, usize)> = BTreeMap::new();
    for item in shares.old.items(Kind::Driver) {
        let id = driver_entry(&folders, &item.guid);
        let slot = found.entry(id.clone()).or_insert_with(|| {
            let entry = Entry {
                name: id.trim_start_matches("drivers:").to_string(),
                id,
                kind: "drivers",
                state: State::AsIs,
                notes: Vec::new(),
                bytes: 0,
                files: 0,
                needs: Vec::new(),
                present: true,
            };
            (entry, BTreeSet::new(), 0, 0)
        });
        for path in content(item, Kind::Driver) {
            slot.3 += usize::from(shares.inventory.get(&path).is_none());
            slot.1.insert(path);
        }
        slot.2 += 1;
        slot.0.present &= shares.new.has(Kind::Driver, &item.guid);
    }
    for (mut entry, paths, count, missing) in found.into_values() {
        let paths: Vec<String> = paths.into_iter().collect();
        (entry.bytes, entry.files) = size(&shares.inventory, &paths);
        entry.notes.push(format!(
            "{count} driver(s). A vendor driver pack ('rdt drivers') may replace them."
        ));
        if missing > 0 {
            entry.notes.push(format!("{missing} source folder(s) do not exist."));
            entry.state = State::Attention;
        }
        entries.push(entry);
    }
}

fn sequences(shares: &Shares, entries: &mut Vec<Entry>) {
    for sequence in &shares.old.sequences {
        let mut entry = Entry {
            id: format!("sequence:{}", sequence.id),
            kind: "sequences",
            name: if sequence.name.is_empty() {
                sequence.id.clone()
            } else {
                format!("{} ({})", sequence.name, sequence.id)
            },
            state: State::AsIs,
            notes: Vec::new(),
            bytes: 0,
            files: 1,
            needs: Vec::new(),
            present: shares.new.has_sequence(&sequence.id),
        };
        let Some(xml) = &sequence.xml else {
            entry.id.clear();
            entry.state = State::Attention;
            entry
                .notes
                .push("It has no TS.xml, so there is nothing to bring over.".into());
            entries.push(entry);
            continue;
        };
        entry.bytes = xml.len() as u64;
        let new = converted_sequence(shares, xml);
        if new != *xml {
            entry.state = State::Converted;
            entry
                .notes
                .push("The address of the old share in it becomes %DEPLOYROOT%.".into());
        }
        if let Ok(doc) = parse(xml, "TS.xml") {
            let mut needs = BTreeSet::new();
            for (_, name, value) in assigned(&doc)
                .into_iter()
                .filter(|(_, _, v)| !v.is_empty() && !v.contains('%'))
            {
                let lower = name.to_ascii_lowercase();
                if names_applications(&name) {
                    needs.extend(list(&value).map(|id| format!("application:{}", key(id))));
                } else if matches!(lower.as_str(), "osguid" | "operatingsystemguid") {
                    needs.insert(format!("system:{}", key(&value)));
                } else if lower == "imagechoices" {
                    needs.extend(list(&value).map(|id| format!("system:{}", key(id))));
                } else if lower.ends_with("selectionprofile") && shares.old.profile(&value).is_some() {
                    needs.insert(format!("profile:{value}"));
                }
            }
            entry.needs = needs.into_iter().collect();
            let unknown: BTreeSet<String> = commands(&doc)
                .into_iter()
                .filter(|(_, command)| handler("", command).is_empty())
                .flat_map(|(_, command)| super::texts::words(&command))
                .map(|word| word.rsplit(['\\', '/']).next().unwrap_or_default().to_string())
                .filter(|word| {
                    word.to_ascii_lowercase().ends_with(".wsf") || word.to_ascii_lowercase().ends_with(".vbs")
                })
                .collect();
            if !unknown.is_empty() {
                entry.state = State::Attention;
                entry.notes.push(format!(
                    "It runs {}, which the engine does not replace. Scripts that use ZTIUtility.vbs must be rewritten in PowerShell.",
                    unknown.into_iter().collect::<Vec<_>>().join(", ")
                ));
            }
        }
        for hit in lint::lint(&new, &[])
            .unwrap_or_default()
            .into_iter()
            .filter(|h| h.rule != "unsupported-script")
        {
            entry.state = State::Attention;
            entry
                .notes
                .push(format!("Step '{}': {}. {}", hit.step, hit.title, hit.explanation));
        }
        foreign_servers(shares, &new, &mut entry);
        entries.push(entry);
    }
}

fn scripts(shares: &Shares, entries: &mut Vec<Entry>) {
    let own = own_scripts(&shares.inventory);
    if !own.is_empty() {
        let (bytes, files) = size(&shares.inventory, &own);
        let old = |p: &&String| {
            [".vbs", ".wsf", ".hta"]
                .iter()
                .any(|e| p.to_ascii_lowercase().ends_with(e))
        };
        let legacy: Vec<String> = own.iter().filter(old).map(|p| shown(p)).collect();
        let mut notes = vec![format!("{files} file(s) that do not come with MDT.")];
        if !legacy.is_empty() {
            notes.push(format!(
                "These run outside the engine and must be rewritten in PowerShell when they use ZTIUtility.vbs: {}.",
                legacy.join(", ")
            ));
        }
        entries.push(Entry {
            id: "scripts:own".into(),
            kind: "scripts",
            name: "Own scripts".into(),
            state: if legacy.is_empty() {
                State::AsIs
            } else {
                State::Attention
            },
            notes,
            bytes,
            files,
            needs: Vec::new(),
            present: false,
        });
    }
    if shares.inventory.has_dir("$OEM$") {
        let (bytes, files) = size(&shares.inventory, &["$OEM$".to_string()]);
        entries.push(Entry {
            id: "scripts:$OEM$".into(),
            kind: "scripts",
            name: "$OEM$".into(),
            state: State::AsIs,
            notes: vec!["Files that are copied into every new Windows.".into()],
            bytes,
            files,
            needs: Vec::new(),
            present: false,
        });
    }
}

/// Parts of an MDT share that nothing here takes.
fn left_behind(shares: &Shares, entries: &mut Vec<Entry>) {
    let mut add = |name: &str, note: &str| {
        entries.push(Entry {
            id: String::new(),
            kind: "other",
            name: name.into(),
            state: State::NoEquivalent,
            notes: vec![note.into()],
            bytes: 0,
            files: 0,
            needs: Vec::new(),
            present: false,
        });
    };
    let has = |path: &str| shares.inventory.get(path).is_some();
    if has("Boot") {
        add(
            "Boot images",
            "They start MDT, not this engine. Build new ones: rdt boot wim, or Import on the console.",
        );
    }
    if has("Control/LinkedDeploymentShares.xml") {
        add(
            "Linked deployment shares",
            "Use 'rdt share sync' for a copy of the share, or rdt-anywhere for another site.",
        );
    }
    if has("Control/Medias.xml") {
        add("Offline media", "Make them again with 'rdt media update'.");
    }
    let queried = [&shares.old.rules, &shares.old.bootstrap]
        .into_iter()
        .flat_map(|text| super::rules::lines(text))
        .any(|l| l.key.eq_ignore_ascii_case("SQLServer") && !l.value.is_empty());
    if queried {
        add(
            "MDT database",
            "The engine asks no database. Export the computers as CSV and import them on the page Machines.",
        );
    }
    if has("Control/Settings.xml") {
        add(
            "Settings.xml",
            "It holds the address and the boot images of the old share. Set them for the new share.",
        );
    }
}

#[cfg(test)]
pub(super) mod tests {
    use super::super::testing::{self, seed, APP, IMAGE};
    use super::*;

    /// An MDT share with a bit of everything, and an empty share for it.
    pub fn shares(root: &Path) -> (PathBuf, PathBuf) {
        let (old, new) = (root.join("mdt"), root.join("rdt"));
        testing::share(&old);
        let apps = format!(
            r#"<?xml version="1.0" encoding="utf-8"?><applications><application guid="{APP}" enable="True"><Name>Tool</Name><Source>.\Applications\Tool</Source><CommandLine>"\\old01\DeploymentShare$\Applications\Tool\setup.exe" /a &amp; b</CommandLine><WorkingDirectory>\\OLD01\DeploymentShare$\Applications\Tool</WorkingDirectory><Extra>kept</Extra></application><application guid="{{a2}}"><Name>Suite</Name><Dependency>{APP}</Dependency></application><application guid="{{a3}}"><Name>Lost</Name><Source>.\Applications\Lost</Source><CommandLine>\\files02\x\setup.exe</CommandLine></application></applications>"#
        );
        let body = testing::sequence(
            r#"<step name="Mine"><action>cscript.exe "%SCRIPTROOT%\Own.wsf"</action></step><step name="Copy"><action>cmd /c copy \\old01\DeploymentShare$\Tools\a.exe C:\</action></step>"#,
        );
        seed(
            &old,
            &[
                ("Control/Applications.xml", &apps),
                ("Control/W11/TS.xml", &body),
                ("Control/W11/Unattend.xml", "<unattend/>"),
                ("Control/Bootstrap.ini", "[Settings]\nPriority=Default\n[Default]\nDeployRoot=\\\\old01\\DeploymentShare$\nUserID=svc\n"),
                (
                    "Control/CustomSettings.ini",
                    "[Settings]\nPriority=CSettings,Default\n[CSettings]\nSQLServer=DB01\n[Default]\nSLShare=\\\\old01\\Logs$\nTaskSequenceID=W11\n",
                ),
                (
                    "Control/Drivers.xml",
                    r#"<drivers><driver guid="{d1}"><Name>Net</Name><Source>.\Out-of-Box Drivers\Net\e1</Source></driver><driver guid="{d2}"><Name>Disk</Name><Source>.\Out-of-Box Drivers\Disk\s1</Source></driver></drivers>"#,
                ),
                (
                    "Control/DriverGroups.xml",
                    r#"<groups><group guid="{00000000-0000-0000-0000-000000000000}"><Name>default</Name><Member>{d2}</Member></group><group guid="{g1}"><Name>WinPE\Net</Name><Member>{d1}</Member></group></groups>"#,
                ),
                (
                    "Control/SelectionProfiles.xml",
                    r#"<selectionProfiles><selectionProfile guid="{p1}"><Name>WinPE</Name><Definition>&lt;SelectionProfile&gt;&lt;Include path="Out-of-Box Drivers\WinPE"/&gt;&lt;/SelectionProfile&gt;</Definition></selectionProfile></selectionProfiles>"#,
                ),
                ("Control/Medias.xml", "<medias/>"),
                ("Out-of-Box Drivers/Net/e1/e1.inf", "net"),
                ("Out-of-Box Drivers/Disk/s1/s1.inf", "disk"),
                ("Scripts/ZTIGather.wsf", "mdt"),
                ("Scripts/Own.wsf", "own"),
                ("Boot/LiteTouchPE_x64.wim", ""),
            ],
        );
        seed(
            &new,
            &[(
                "Control/Bootstrap.ini",
                "[Settings]\nPriority=Default\n[Default]\nDeployRoot=\\\\deploy01\\Deploy$\n",
            )],
        );
        (old, new)
    }

    #[test]
    fn the_analysis_says_what_happens_to_each_part() {
        let dir = tempfile::tempdir().unwrap();
        let (old, new) = shares(dir.path());
        let found = analyze(&old, &new, "", &Watch::default()).unwrap();
        let states: Vec<_> = found
            .entries
            .iter()
            .map(|e| (e.kind, e.name.as_str(), e.state))
            .collect();
        assert_eq!(
            states,
            [
                ("applications", "Tool", State::Converted),
                ("applications", "Suite", State::AsIs),
                ("applications", "Lost", State::Attention),
                ("systems", "Windows", State::AsIs),
                ("drivers", NO_FOLDER, State::AsIs),
                ("drivers", "WinPE", State::AsIs),
                ("sequences", "Windows 11 (W11)", State::Attention),
                ("profiles", "WinPE", State::AsIs),
                ("rules", "CustomSettings.ini", State::Converted),
                ("rules", "Bootstrap.ini", State::Converted),
                ("scripts", "Own scripts", State::Attention),
                ("other", "Boot images", State::NoEquivalent),
                ("other", "Offline media", State::NoEquivalent),
                ("other", "MDT database", State::NoEquivalent),
            ]
        );
        let entry = |name: &str| found.entries.iter().find(|e| e.name == name).unwrap();
        assert!(entry("Lost").notes.iter().any(|n| n.contains("files02")));
        assert_eq!(
            entry("Windows 11 (W11)").needs,
            [format!("application:{}", key(APP)), format!("system:{}", key(IMAGE))]
        );
        assert!(entry("Windows 11 (W11)").notes.iter().any(|n| n.contains("Own.wsf")));
        assert_eq!(entry("Own scripts").files, 2);
        assert!(entry("Bootstrap.ini").present && !entry("CustomSettings.ini").present);
        assert!(found.rules["CustomSettings.ini"]
            .iter()
            .any(|c| c.key == "SLShare" && c.action == "off"));
        assert!(analyze(&old, &old, "", &Watch::default()).is_err());
        assert!(analyze(&old, &new, "deploy01", &Watch::default()).is_err());
    }

    #[test]
    fn catalog_entries_keep_what_nobody_knows() {
        let dir = tempfile::tempdir().unwrap();
        let (old, new) = shares(dir.path());
        let both = open(&old, &new, "", &Watch::default()).unwrap();
        let xml = converted(&both, Kind::Application, &both.old.items(Kind::Application)[0]);
        assert!(
            xml.contains(r#"<CommandLine>"\\deploy01\Deploy$\Applications\Tool\setup.exe" /a &amp; b</CommandLine>"#),
            "{xml}"
        );
        assert!(xml.contains(r"<WorkingDirectory>.\Applications\Tool</WorkingDirectory><Extra>kept</Extra>"));
        let body = converted_sequence(&both, both.old.sequences[0].xml.as_ref().unwrap());
        assert!(body.contains(r"copy %DEPLOYROOT%\Tools\a.exe"));
    }
}
