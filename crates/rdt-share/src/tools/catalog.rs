//! The catalogs, sequences, rules and machine records of a share in memory.

use super::sites::{Release, ELEMENT};
use super::{Finding, Severity};
use crate::media_catalog::{
    control_xml, field, field_values, find_entry_ci, guid_key, named, parse, CATALOGS, MACHINES,
};
use crate::mutation::is_link;
use crate::settings::{decode_text, read_text};
use rdt_core::profile::Profile;
use roxmltree::Node;
use std::collections::BTreeMap;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Kind {
    Application,
    System,
    Driver,
    Package,
    Sequence,
}

impl Kind {
    pub const ALL: [Kind; 5] = [
        Kind::Application,
        Kind::System,
        Kind::Driver,
        Kind::Package,
        Kind::Sequence,
    ];

    /// Catalog, folder tree and element name, in the order of [`Kind::ALL`].
    fn files(self) -> (&'static str, &'static str, &'static str) {
        CATALOGS[self as usize]
    }

    pub fn catalog(self) -> &'static str {
        self.files().0
    }

    pub fn groups(self) -> &'static str {
        self.files().1
    }

    pub fn element(self) -> &'static str {
        self.files().2
    }

    /// As in "application 'Tool'".
    pub fn word(self) -> &'static str {
        match self {
            Kind::Application => "application",
            Kind::System => "operating system",
            Kind::Driver => "driver",
            Kind::Package => "package",
            Kind::Sequence => "task sequence",
        }
    }

    /// The folder with its content.
    pub fn folder(self) -> &'static str {
        match self {
            Kind::Application => "Applications",
            Kind::System => "Operating Systems",
            Kind::Driver => "Out-of-Box Drivers",
            Kind::Package => "Packages",
            Kind::Sequence => "Task Sequences",
        }
    }
}

/// One entry of a catalog.
#[derive(Debug, Clone, Default)]
pub struct Item {
    /// Without braces, in lower case.
    pub guid: String,
    pub name: String,
    pub enabled: bool,
    /// As in the catalog: `.\Applications\Tool`.
    pub source: String,
    pub command: String,
    pub working: String,
    pub content_paths: Vec<String>,
    pub dependencies: Vec<String>,
    pub image_file: String,
    pub image_index: String,
    /// ID of a task sequence.
    pub id: String,
    /// Lint rules this sequence is exempt from.
    pub lint_ignore: Vec<String>,
    /// The sites that get this application or sequence.
    pub sites: Release,
    /// GUID of the application that takes its place.
    pub replaced_by: String,
    pub uninstall_replaced: bool,
    /// The element itself.
    pub xml: String,
}

#[derive(Debug, Clone, Default)]
pub struct Sequence {
    pub id: String,
    pub name: String,
    /// `None`: there is no body.
    pub xml: Option<String>,
    pub ignore: Vec<String>,
}

#[derive(Debug, Clone, Default)]
pub struct Group {
    pub guid: String,
    pub name: String,
    pub members: Vec<String>,
}

#[derive(Debug, Clone, Default)]
pub struct Machine {
    /// Serial number, or what else names it.
    pub label: String,
    pub serial: String,
    pub uuid: String,
    pub macs: Vec<String>,
    pub variables: Vec<(String, String)>,
    pub applications: Vec<String>,
}

#[derive(Debug, Default)]
pub struct Catalog {
    pub(super) items: [Vec<Item>; 5],
    pub(super) groups: [Vec<Group>; 5],
    pub sequences: Vec<Sequence>,
    pub profiles: Vec<Profile>,
    pub machines: Vec<Machine>,
    /// `CustomSettings.ini` and `Bootstrap.ini`; empty when missing.
    pub rules: String,
    pub bootstrap: String,
    /// The address PCs find the share under, from the rules or `Settings.xml`.
    pub addresses: Vec<String>,
    /// Catalogs that are not there.
    pub missing: Vec<Kind>,
    /// Files that cannot be read or are no XML.
    pub broken: Vec<Finding>,
}

fn is_true(value: &str) -> bool {
    matches!(value.to_ascii_lowercase().as_str(), "" | "true" | "yes" | "1")
}

/// The items a list variable can hold: `{a},{b}`.
pub fn list(value: &str) -> impl Iterator<Item = &str> {
    value.split([',', ';']).map(str::trim).filter(|v| !v.is_empty())
}

/// Two spellings of a MAC address are the same address.
pub fn mac_key(mac: &str) -> String {
    mac.chars()
        .filter(char::is_ascii_hexdigit)
        .map(|c| c.to_ascii_uppercase())
        .collect()
}

pub fn key(guid: &str) -> String {
    guid_key(guid)
}

impl Item {
    pub(super) fn read(node: Node<'_, '_>, xml: &str) -> Self {
        let text = |name: &str| field(node, name).to_string();
        let all = |name: &str| field_values(node, name).map(String::from).collect::<Vec<_>>();
        Item {
            guid: node.attribute("guid").map(guid_key).unwrap_or_default(),
            name: text("Name"),
            enabled: is_true(node.attribute("enable").unwrap_or_default()),
            source: text("Source"),
            command: text("CommandLine"),
            working: text("WorkingDirectory"),
            content_paths: all("ContentPath"),
            dependencies: field_values(node, "Dependency").map(guid_key).collect(),
            image_file: text("ImageFile"),
            image_index: text("ImageIndex"),
            id: text("ID"),
            lint_ignore: all("LintIgnore"),
            sites: Release::parse(field(node, ELEMENT)),
            replaced_by: guid_key(field(node, "ReplacedBy")),
            uninstall_replaced: field(node, "UninstallReplaced").eq_ignore_ascii_case("true"),
            xml: xml[node.range()].to_string(),
        }
    }
}

impl Catalog {
    /// Read everything below `Control`. A damaged file becomes a finding and is left out.
    pub fn load(share: &Path) -> io::Result<Self> {
        let mut catalog = Catalog::default();
        for kind in Kind::ALL {
            if let Some(xml) = catalog.read(share, kind.catalog())? {
                match parse(&xml, kind.catalog()) {
                    Ok(doc) => {
                        catalog.items[kind as usize] = doc
                            .root_element()
                            .children()
                            .filter(|n| named(*n, kind.element()))
                            .map(|n| Item::read(n, &xml))
                            .collect();
                    }
                    Err(error) => catalog.damaged(kind.catalog(), &error),
                }
            } else if !catalog.is_damaged(kind.catalog()) {
                catalog.missing.push(kind);
            }
            if let Some(xml) = catalog.read(share, kind.groups())? {
                match parse(&xml, kind.groups()) {
                    Ok(doc) => {
                        catalog.groups[kind as usize] = doc
                            .root_element()
                            .children()
                            .filter(|n| named(*n, "group"))
                            .map(|n| Group {
                                guid: n.attribute("guid").map(guid_key).unwrap_or_default(),
                                name: field(n, "Name").to_string(),
                                members: field_values(n, "Member").map(guid_key).collect(),
                            })
                            .collect();
                    }
                    Err(error) => catalog.damaged(kind.groups(), &error),
                }
            }
        }
        if let Some(xml) = catalog.read(share, "SelectionProfiles.xml")? {
            match Profile::parse_all(&xml) {
                Ok(profiles) => catalog.profiles = profiles,
                Err(error) => catalog.damaged("SelectionProfiles.xml", &error),
            }
        }
        if let Some(xml) = catalog.read(share, MACHINES)? {
            match parse(&xml, MACHINES) {
                Ok(doc) => {
                    catalog.machines = doc
                        .root_element()
                        .children()
                        .filter(|n| named(*n, "machine"))
                        .map(machine)
                        .collect();
                }
                Err(error) => catalog.damaged(MACHINES, &error),
            }
        }
        catalog.rules = catalog.rule_file(share, "CustomSettings.ini")?;
        catalog.bootstrap = catalog.rule_file(share, "Bootstrap.ini")?;
        let ini = rdt_core::settings::ini::Ini::parse(&catalog.bootstrap);
        catalog
            .addresses
            .extend(ini.get("Default", "DeployRoot").map(String::from));
        if let Some(xml) = catalog.read(share, "Settings.xml")? {
            match crate::settings::parse_settings(&xml) {
                Ok(settings) => catalog.addresses.push(settings.unc_path),
                Err(error) => catalog.damaged("Settings.xml", &error),
            }
        }
        catalog.addresses.retain(|a| a.starts_with(r"\\") && !a.contains('%'));
        for item in catalog.items[Kind::Sequence as usize].clone() {
            let xml = match body(share, &item.id) {
                Ok(Some(path)) => match read_text(&path) {
                    Ok(xml) => match parse(&xml, "TS.xml") {
                        Ok(_) => Some(xml),
                        Err(error) => {
                            catalog.damaged(&format!("{}\\TS.xml", item.id), &error);
                            continue;
                        }
                    },
                    Err(error) => {
                        catalog.damaged(&format!("{}\\TS.xml", item.id), &error);
                        continue;
                    }
                },
                Ok(None) => None,
                Err(error) => {
                    catalog.damaged(&item.id, &error);
                    continue;
                }
            };
            catalog.sequences.push(Sequence {
                id: item.id,
                name: item.name,
                xml,
                ignore: item.lint_ignore,
            });
        }
        Ok(catalog)
    }

    fn read(&mut self, share: &Path, name: &str) -> io::Result<Option<String>> {
        // XML files go through the same reader: it finds them in any letter case.
        match control_xml(share, name) {
            Ok(text) => Ok(text),
            Err(error) if error.kind() == io::ErrorKind::PermissionDenied => Err(error),
            Err(error) => {
                self.damaged(name, &error);
                Ok(None)
            }
        }
    }

    /// Older rule files are in the code page of the PC they were written on.
    fn rule_file(&mut self, share: &Path, name: &str) -> io::Result<String> {
        let Some(path) = find_entry_ci(&share.join("Control"), name)? else {
            return Ok(String::new());
        };
        let bytes = fs::read(&path).map_err(|e| super::named(&path, e))?;
        match decode_text(bytes.clone()) {
            Ok(text) => Ok(text),
            Err(_) => {
                self.broken.push(
                    Finding::warn(
                        "rules-encoding",
                        format!("Control\\{name}"),
                        "The file is not in UTF-8 or UTF-16: letters such as \u{e4} and \u{e9} arrive wrong on the PCs",
                    )
                    .fix("Open it in an editor and save it as UTF-8."),
                );
                // Latin-1 has every byte, and the letters of Western Europe in the same places.
                Ok(bytes.into_iter().map(char::from).collect())
            }
        }
    }

    fn damaged(&mut self, name: &str, error: &dyn std::fmt::Display) {
        self.broken.push(
            Finding::error("xml-invalid", format!("Control\\{name}"), error.to_string())
                .fix("Correct the file, or restore it from a backup."),
        );
    }

    /// Whether this file of `Control` cannot be read.
    pub(super) fn is_damaged(&self, name: &str) -> bool {
        let place = format!("Control\\{name}");
        self.broken.iter().any(|f| f.id == "xml-invalid" && f.place == place)
    }

    pub fn items(&self, kind: Kind) -> &[Item] {
        &self.items[kind as usize]
    }

    pub fn groups(&self, kind: Kind) -> &[Group] {
        &self.groups[kind as usize]
    }

    pub fn has(&self, kind: Kind, guid: &str) -> bool {
        let wanted = guid_key(guid);
        self.items(kind).iter().any(|i| i.guid == wanted)
    }

    pub fn has_sequence(&self, id: &str) -> bool {
        self.items(Kind::Sequence)
            .iter()
            .any(|i| i.id.eq_ignore_ascii_case(id.trim()))
    }

    pub fn profile(&self, name: &str) -> Option<&Profile> {
        self.profiles.iter().find(|p| p.name.eq_ignore_ascii_case(name.trim()))
    }

    /// The addresses of the share in lower case, for the search in texts.
    pub(crate) fn roots(&self) -> super::texts::Roots {
        let mut roots: Vec<String> = Vec::new();
        for address in &self.addresses {
            let root = address.trim_end_matches(['\\', '/']).to_ascii_lowercase();
            // Scripts name the server with and without its domain.
            let short = root[2..]
                .split_once('\\')
                .filter(|(host, _)| host.parse::<std::net::IpAddr>().is_err())
                .map(|(host, rest)| format!(r"\\{}\{rest}", host.split('.').next().unwrap_or(host)));
            for root in std::iter::once(root).chain(short) {
                if root.len() > 2 && !roots.contains(&root) {
                    roots.push(root);
                }
            }
        }
        roots
    }
}

fn machine(node: Node<'_, '_>) -> Machine {
    let serial = field(node, "SerialNumber").to_string();
    let macs: Vec<String> = field_values(node, "MACAddress").map(String::from).collect();
    let children = |list: &'static str, item: &'static str| {
        node.children()
            .filter(move |n| named(*n, list))
            .flat_map(|n| n.children())
            .filter(move |n| named(*n, item))
    };
    let label = [
        serial.as_str(),
        field(node, "UUID"),
        macs.first().map_or("", String::as_str),
    ]
    .into_iter()
    .find(|v| !v.is_empty())
    .unwrap_or(node.attribute("guid").unwrap_or("record without an identifier"))
    .to_string();
    Machine {
        label,
        serial,
        uuid: field(node, "UUID").to_string(),
        macs,
        variables: children("variables", "variable")
            .map(|n| {
                (
                    n.attribute("name").unwrap_or_default().to_string(),
                    n.text().unwrap_or_default().trim().to_string(),
                )
            })
            .collect(),
        applications: children("applications", "application")
            .map(|n| n.text().unwrap_or_default().trim().to_string())
            .filter(|v| !v.is_empty())
            .collect(),
    }
}

/// `Control\<ID>\TS.xml`, or the place older shares keep a sequence in, as the engine looks for it.
pub fn body(share: &Path, id: &str) -> io::Result<Option<PathBuf>> {
    let Some(id) = super::relative(id).filter(|id| !id.contains('/')) else {
        return Ok(None);
    };
    if let Some(folder) = find_entry_ci(&share.join("Control"), &id)?.filter(|p| p.is_dir()) {
        if let Some(body) = find_entry_ci(&folder, "TS.xml")? {
            return Ok(Some(body));
        }
    }
    let legacy = share.join("Task Sequences");
    let Some(folder) = find_entry_ci(&legacy, &id)? else {
        return find_entry_ci(&legacy, &format!("{id}.xml"));
    };
    if folder.is_file() {
        return Ok(Some(folder));
    }
    let mut files: Vec<PathBuf> = fs::read_dir(&folder)?.flatten().map(|e| e.path()).collect();
    files.retain(|p| p.extension().is_some_and(|x| x.eq_ignore_ascii_case("xml")));
    files.sort();
    Ok(files.into_iter().next())
}

/// Every XML file below `Control` that no catalog reader looked at, such as answer files.
pub fn check_other_xml(share: &Path, findings: &mut Vec<Finding>) -> io::Result<()> {
    let known: BTreeMap<String, ()> = Kind::ALL
        .iter()
        .flat_map(|k| [k.catalog(), k.groups()])
        .chain(["SelectionProfiles.xml", "Settings.xml", MACHINES])
        .map(|name| (name.to_ascii_lowercase(), ()))
        .collect();
    let mut folders = vec![(share.join("Control"), "Control".to_string(), true)];
    while let Some((folder, place, top)) = folders.pop() {
        for entry in fs::read_dir(&folder)? {
            let entry = entry?;
            let name = entry.file_name().to_string_lossy().into_owned();
            let lower = name.to_ascii_lowercase();
            let meta = entry.metadata()?;
            if is_link(&meta) {
                continue;
            }
            if meta.is_dir() {
                folders.push((entry.path(), format!("{place}\\{name}"), false));
                continue;
            }
            // The catalog reader has reported the bodies of the sequences.
            if !lower.ends_with(".xml") || (top && known.contains_key(&lower)) || lower == "ts.xml" {
                continue;
            }
            let problem = match fs::read(entry.path()).and_then(decode_text) {
                Ok(text) => parse(&text, &name).err(),
                Err(error) => Some(error),
            };
            if let Some(error) = problem {
                findings.push(
                    Finding::new(
                        Severity::Error,
                        "xml-invalid",
                        format!("{place}\\{name}"),
                        error.to_string(),
                    )
                    .fix("Correct the file, or restore it from a backup."),
                );
            }
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::super::testing::{self, seed, APP, IMAGE};
    use super::*;

    #[test]
    fn a_share_is_read_with_what_is_broken_in_it() {
        let dir = tempfile::tempdir().unwrap();
        testing::share(dir.path());
        seed(
            dir.path(),
            &[
                (
                    "Control/Machines.xml",
                    r#"<machines><machine guid="{5}"><SerialNumber>SN1</SerialNumber><MACAddress>00:11:22:33:44:55</MACAddress><variables><variable name="TaskSequenceID">W11</variable></variables><applications><application>{x}</application></applications></machine></machines>"#,
                ),
                (
                    "Control/ApplicationGroups.xml",
                    r#"<groups><group guid="{0}"><Name>default</Name><Member>{1}</Member></group></groups>"#,
                ),
                ("Control/Drivers.xml", "<drivers><driver"),
                ("Control/W11/Unattend.xml", "<unattend>"),
            ],
        );
        let catalog = Catalog::load(dir.path()).unwrap();
        assert_eq!(catalog.items(Kind::Application).len(), 2);
        assert!(catalog.has(Kind::Application, APP) && catalog.has(Kind::System, IMAGE));
        assert!(catalog.has_sequence("w11") && catalog.sequences[0].xml.is_some());
        assert_eq!(catalog.machines[0].label, "SN1");
        assert_eq!(catalog.machines[0].variables, [("TaskSequenceID".into(), "W11".into())]);
        assert_eq!(catalog.groups(Kind::Application)[0].members, ["1"]);
        assert_eq!(catalog.roots(), [r"\\deploy01\deploy$"]);
        assert_eq!(catalog.broken.len(), 1);
        assert_eq!(catalog.broken[0].place, r"Control\Drivers.xml");
        let mut findings = Vec::new();
        check_other_xml(dir.path(), &mut findings).unwrap();
        assert_eq!(findings.len(), 1);
        assert_eq!(findings[0].place, r"Control\W11\Unattend.xml");
    }

    #[test]
    fn the_short_and_the_long_name_of_the_server_are_the_same_share() {
        let catalog = Catalog {
            addresses: vec![r"\\deploy01.example.com\Deploy$\".into(), r"\\10.20.0.5\Deploy$".into()],
            ..Catalog::default()
        };
        assert_eq!(
            catalog.roots(),
            [
                r"\\deploy01.example.com\deploy$",
                r"\\deploy01\deploy$",
                r"\\10.20.0.5\deploy$"
            ]
        );
    }
}
