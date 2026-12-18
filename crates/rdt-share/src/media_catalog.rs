//! Filter deployment catalogs against files that are actually present on media.

use crate::media_copy::CopyPlan;
use crate::mutation::ensure_plain;
use crate::settings::read_text;
use rdt_core::profile::Profile;
use roxmltree::{Document, Node};
use std::collections::{BTreeMap, BTreeSet};
use std::io;
use std::ops::Range;
use std::path::{Path, PathBuf};

pub(crate) const CATALOGS: [(&str, &str, &str); 5] = [
    ("Applications.xml", "ApplicationGroups.xml", "application"),
    ("OperatingSystems.xml", "OperatingSystemGroups.xml", "os"),
    ("Drivers.xml", "DriverGroups.xml", "driver"),
    ("Packages.xml", "PackageGroups.xml", "package"),
    ("TaskSequences.xml", "TaskSequenceGroups.xml", "ts"),
];
const ROOT_GROUP: &str = "00000000-0000-0000-0000-000000000000";
pub(crate) const MACHINES: &str = "Machines.xml";

pub(crate) fn is_catalog(name: &str) -> bool {
    name.eq_ignore_ascii_case(MACHINES)
        || CATALOGS
            .iter()
            .any(|(catalog, groups, _)| name.eq_ignore_ascii_case(catalog) || name.eq_ignore_ascii_case(groups))
}

/// Recognize files on media made before the ownership manifest was introduced.
pub(crate) fn legacy_owned_files(media: &Path, deploy: &Path) -> io::Result<Vec<PathBuf>> {
    let control = deploy.join("Control");
    ensure_plain(media, &control)?;
    let mut paths = Vec::new();
    paths.push(control.join(MACHINES));
    for (catalog, groups, record) in CATALOGS {
        let relative = control.join(catalog);
        paths.push(control.join(groups));
        paths.push(relative.clone());
        ensure_plain(media, &relative)?;
        let Some(xml) = source_xml(&media.join(relative))? else {
            continue;
        };
        let Ok(doc) = parse(&xml, catalog) else {
            continue;
        };
        for node in doc.root_element().children().filter(|node| named(*node, record)) {
            if record == "ts" {
                if let Some(id) = safe_relative(field(node, "ID")).filter(|id| id.components().count() == 1) {
                    paths.push(control.join(&id).join("TS.xml"));
                    paths.push(control.join(&id).join("Unattend.xml"));
                }
                continue;
            }
            let (folder, field_name) = match record {
                "application" => ("Applications", "Source"),
                "os" => ("Operating Systems", "ImageFile"),
                "driver" => ("Out-of-Box Drivers", "Source"),
                "package" => ("Packages", "Source"),
                _ => continue,
            };
            if let Some(path) = safe_relative(field(node, field_name)).filter(|path| path.starts_with(folder)) {
                paths.push(deploy.join(path));
            }
        }
    }
    Ok(paths)
}

pub(crate) fn filter_catalogs(
    share: &Path,
    deploy: &Path,
    plan: &mut CopyPlan,
    directories: &[(String, PathBuf)],
    profile: &Profile,
    warnings: &mut Vec<String>,
) -> io::Result<()> {
    let mut applications = BTreeSet::new();
    let mut systems = BTreeSet::new();
    let mut sequences = BTreeSet::new();
    let sequence_groups = SequenceGroups::load(share)?;
    for (catalog, groups, entry) in CATALOGS {
        let relative = Path::new("Control").join(catalog);
        ensure_plain(share, &relative)?;
        let mut available = BTreeSet::new();
        if let Some(xml) = source_xml(&share.join(&relative))? {
            let doc = parse(&xml, catalog)?;
            let records: Vec<_> = doc
                .root_element()
                .children()
                .filter(|node| named(*node, entry))
                .collect();
            let mut selected = Vec::new();
            for record in &records {
                let keep = match entry {
                    "application" => {
                        let source = field(*record, "Source");
                        let command = field(*record, "CommandLine");
                        let fallback = format!("Applications/{}", field(*record, "ShortName"));
                        let source = if source.is_empty() { &fallback } else { source };
                        ((command.is_empty() && field_values(*record, "Dependency").next().is_some())
                            && safe_relative(source).is_some_and(|path| profile.is_included(&path.to_string_lossy())))
                            || included(plan, deploy, source, false, profile)
                    }
                    "os" => included(plan, deploy, field(*record, "ImageFile"), true, profile),
                    "ts" => {
                        let id = field(*record, "ID");
                        let folder = directories.iter().find(|(name, _)| name.eq_ignore_ascii_case(id));
                        if let Some((_, source)) = folder.filter(|_| {
                            safe_relative(id).is_some_and(|id| id.components().count() == 1)
                                && sequence_groups.selected(*record, id, profile)
                        }) {
                            let body = source.join("TS.xml");
                            ensure_plain(source, Path::new("TS.xml"))?;
                            if let Some(xml) = source_xml(&body)? {
                                let sequence = parse(&xml, &body.display().to_string())?;
                                if let Some(reference) = unavailable_reference(&sequence, &systems, &applications) {
                                    warnings.push(format!(
                                        "task sequence '{id}' omitted because {reference} is unavailable"
                                    ));
                                    false
                                } else {
                                    plan.tree(source, &deploy.join("Control").join(id), |_| true, |_| true)?;
                                    true
                                }
                            } else {
                                warnings.push(format!("task sequence '{id}' omitted because TS.xml is missing"));
                                false
                            }
                        } else {
                            false
                        }
                    }
                    _ => {
                        let source = field(*record, "Source");
                        included(plan, deploy, source, false, profile) || included(plan, deploy, source, true, profile)
                    }
                };
                if keep {
                    selected.push(*record);
                }
            }
            if entry == "application" {
                loop {
                    let guids: BTreeSet<_> = selected.iter().filter_map(|node| guid(*node)).collect();
                    let count = selected.len();
                    selected
                        .retain(|node| field_values(*node, "Dependency").all(|value| guids.contains(&guid_key(value))));
                    if selected.len() == count {
                        break;
                    }
                }
            }
            available.extend(selected.iter().filter_map(|node| guid(*node)));
            if entry == "ts" {
                sequences.extend(selected.iter().map(|node| field(*node, "ID").to_ascii_lowercase()));
            }
            let retained: BTreeSet<_> = selected.iter().map(|node| node.range().start).collect();
            let removed = records
                .iter()
                .filter(|node| !retained.contains(&node.range().start))
                .map(Node::range);
            plan.bytes(deploy.join(relative), without_ranges(&xml, removed));
        }
        filter_groups(share, deploy, plan, groups, &available)?;
        match entry {
            "os" => systems = available,
            "application" => applications = available,
            _ => {}
        }
    }
    filter_machines(share, deploy, plan, &applications, &sequences, warnings)
}

fn filter_machines(
    share: &Path,
    deploy: &Path,
    plan: &mut CopyPlan,
    applications: &BTreeSet<String>,
    sequences: &BTreeSet<String>,
    warnings: &mut Vec<String>,
) -> io::Result<()> {
    let relative = Path::new("Control").join(MACHINES);
    ensure_plain(share, &relative)?;
    let Some(xml) = source_xml(&share.join(&relative))? else {
        return Ok(());
    };
    let doc = parse(&xml, MACHINES)?;
    let mut edits = Vec::new();
    for machine in doc.root_element().children().filter(|node| named(*node, "machine")) {
        let mut removed_mandatory = BTreeMap::new();
        let variables: Vec<_> = machine
            .children()
            .filter(|node| named(*node, "variables"))
            .flat_map(|node| node.children().filter(|child| named(*child, "variable")))
            .collect();
        for &node in &variables {
            let name = node.attribute("name").unwrap_or_default();
            let value = node.text().unwrap_or_default().trim();
            if value.is_empty() {
                continue;
            }
            if name.eq_ignore_ascii_case("MandatoryApplications") {
                let values: Vec<_> = value
                    .split([',', ';'])
                    .map(str::trim)
                    .filter(|id| !id.is_empty())
                    .collect();
                let (selected, removed): (Vec<_>, Vec<_>) =
                    values.into_iter().partition(|id| applications.contains(&guid_key(id)));
                if !removed.is_empty() {
                    removed_mandatory.extend(removed.into_iter().map(|id| (guid_key(id), id)));
                    let replacement = if selected.is_empty() {
                        String::new()
                    } else {
                        machine_variable(name, &selected.join(","))
                    };
                    edits.push((node.range(), replacement));
                }
            } else if (name.eq_ignore_ascii_case("TaskSequenceID") && !sequences.contains(&value.to_ascii_lowercase()))
                || (["ApplicationGUID", "ApplicationProfile"]
                    .iter()
                    .any(|key| name.eq_ignore_ascii_case(key))
                    && !applications.contains(&guid_key(value)))
            {
                edits.push((node.range(), String::new()));
            }
        }
        for prefix in ["Applications", "MandatoryApplications"] {
            let mut indexed: Vec<_> = variables
                .iter()
                .filter_map(|&node| {
                    let name = node.attribute("name")?.to_ascii_lowercase();
                    let index = name.strip_prefix(&prefix.to_ascii_lowercase())?.parse::<u16>().ok()?;
                    (1..=999).contains(&index).then_some((index, node))
                })
                .collect();
            indexed.sort_by_key(|(index, _)| *index);
            let (selected, removed): (Vec<_>, Vec<_>) = indexed
                .iter()
                .partition(|(_, node)| applications.contains(&guid_key(node.text().unwrap_or_default())));
            if prefix == "MandatoryApplications" {
                removed_mandatory.extend(removed.iter().filter_map(|(_, node)| {
                    let id = node.text()?.trim();
                    (!id.is_empty()).then(|| (guid_key(id), id))
                }));
            }
            if !removed.is_empty() {
                let mut selected = selected.into_iter();
                for (offset, (_, node)) in indexed.iter().enumerate() {
                    let replacement = selected
                        .next()
                        .map(|(_, kept)| {
                            machine_variable(&format!("{prefix}{:03}", offset + 1), kept.text().unwrap_or_default())
                        })
                        .unwrap_or_default();
                    edits.push((node.range(), replacement));
                }
            }
        }
        let machine_id = machine.attribute("guid").unwrap_or("unknown");
        warnings.extend(removed_mandatory.into_values().map(|id| {
            format!("machine '{machine_id}' assignment to mandatory application {id} removed because it is unavailable on the media")
        }));
        for node in machine
            .children()
            .filter(|node| named(*node, "applications"))
            .flat_map(|node| node.children().filter(|child| named(*child, "application")))
        {
            if !applications.contains(&guid_key(node.text().unwrap_or_default())) {
                edits.push((node.range(), String::new()));
            }
        }
    }
    plan.bytes(deploy.join(relative), rewrite_ranges(&xml, edits));
    Ok(())
}

fn machine_variable(name: &str, value: &str) -> String {
    let value = value.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;");
    format!("<variable name=\"{name}\">{value}</variable>")
}

fn filter_groups(
    share: &Path,
    deploy: &Path,
    plan: &mut CopyPlan,
    name: &str,
    available: &BTreeSet<String>,
) -> io::Result<()> {
    let relative = Path::new("Control").join(name);
    ensure_plain(share, &relative)?;
    let Some(xml) = source_xml(&share.join(&relative))? else {
        return Ok(());
    };
    let doc = parse(&xml, name)?;
    let groups: Vec<_> = doc
        .root_element()
        .children()
        .filter(|node| named(*node, "group"))
        .collect();
    let mut retained = available.clone();
    loop {
        let count = retained.len();
        for &group in &groups {
            if let Some(key) = guid(group) {
                if field_values(group, "Member").any(|member| retained.contains(&guid_key(member))) {
                    retained.insert(key);
                }
            }
        }
        if retained.len() == count {
            break;
        }
    }
    let mut removed = Vec::new();
    for group in groups {
        let key = guid(group).unwrap_or_default();
        if key == ROOT_GROUP || retained.contains(&key) {
            removed.extend(
                group
                    .children()
                    .filter(|node| named(*node, "Member") && !retained.contains(&guid_key(node.text().unwrap_or(""))))
                    .map(|node| node.range()),
            );
        } else {
            removed.push(group.range());
        }
    }
    plan.bytes(deploy.join(relative), without_ranges(&xml, removed));
    Ok(())
}

#[derive(Default)]
struct SequenceGroups {
    names: BTreeMap<String, String>,
    parents: BTreeMap<String, Vec<String>>,
}

impl SequenceGroups {
    fn load(share: &Path) -> io::Result<Self> {
        let relative = Path::new("Control").join("TaskSequenceGroups.xml");
        ensure_plain(share, &relative)?;
        let mut layout = Self::default();
        let Some(xml) = source_xml(&share.join(relative))? else {
            return Ok(layout);
        };
        let doc = parse(&xml, "TaskSequenceGroups.xml")?;
        for group in doc.root_element().children().filter(|node| named(*node, "group")) {
            let Some(key) = guid(group) else { continue };
            layout.names.insert(key.clone(), field(group, "Name").to_string());
            for member in field_values(group, "Member") {
                layout.parents.entry(guid_key(member)).or_default().push(key.clone());
            }
        }
        Ok(layout)
    }

    fn selected(&self, sequence: Node<'_, '_>, id: &str, profile: &Profile) -> bool {
        let key = guid(sequence).unwrap_or_default();
        let mut ancestors = BTreeSet::new();
        self.selected_at(&key, id, profile, &mut ancestors)
    }

    fn selected_at(&self, key: &str, suffix: &str, profile: &Profile, ancestors: &mut BTreeSet<String>) -> bool {
        if key == ROOT_GROUP || !self.parents.contains_key(key) {
            return profile.is_included(&format!("Task Sequences/{suffix}"));
        }
        if !ancestors.insert(key.to_string()) {
            return false;
        }
        let selected = self.parents.get(key).into_iter().flatten().any(|parent| {
            let folder = self.names.get(parent).map(String::as_str).unwrap_or_default();
            if parent == ROOT_GROUP || folder.is_empty() {
                self.selected_at(parent, suffix, profile, ancestors)
            } else {
                self.selected_at(parent, &format!("{folder}/{suffix}"), profile, ancestors)
            }
        });
        ancestors.remove(key);
        selected
    }
}

fn unavailable_reference(
    doc: &Document<'_>,
    systems: &BTreeSet<String>,
    applications: &BTreeSet<String>,
) -> Option<String> {
    doc.descendants()
        .filter(|node| named(*node, "variable"))
        .filter(|node| {
            !node.ancestors().any(|ancestor| {
                ancestor
                    .attribute("disable")
                    .is_some_and(|value| value.eq_ignore_ascii_case("true"))
            })
        })
        .find_map(|node| {
            let name = node.attribute("name").unwrap_or_default();
            let value = node.text().unwrap_or("").trim();
            if value.is_empty() || value.contains('%') {
                return None;
            }
            let available = if name.eq_ignore_ascii_case("OSGUID") {
                systems
            } else if name.eq_ignore_ascii_case("ApplicationGUID") {
                applications
            } else {
                return None;
            };
            (!available.contains(&guid_key(value))).then(|| format!("{name} {value}"))
        })
}

fn included(plan: &CopyPlan, deploy: &Path, path: &str, file: bool, profile: &Profile) -> bool {
    safe_relative(path).is_some_and(|path| {
        let folder = if file { path.parent().unwrap_or(&path) } else { &path };
        profile.is_included(&folder.to_string_lossy()) && plan.includes(&deploy.join(path), file)
    })
}

fn safe_relative(value: &str) -> Option<PathBuf> {
    let value = value.trim();
    if value.contains(':') || value.starts_with(['/', '\\']) {
        return None;
    }
    let mut path = PathBuf::new();
    for part in value.split(['/', '\\']) {
        if part == ".." {
            return None;
        }
        if !part.is_empty() && part != "." {
            path.push(part);
        }
    }
    (!path.as_os_str().is_empty()).then_some(path)
}

fn source_xml(path: &Path) -> io::Result<Option<String>> {
    if !path.try_exists()? {
        return Ok(None);
    }
    read_text(path)
        .map(Some)
        .map_err(|error| io::Error::other(format!("{}: {error}", path.display())))
}

fn parse<'a>(xml: &'a str, name: &str) -> io::Result<Document<'a>> {
    Document::parse(xml).map_err(|error| io::Error::new(io::ErrorKind::InvalidData, format!("{name}: {error}")))
}

fn named(node: Node<'_, '_>, name: &str) -> bool {
    node.is_element() && node.tag_name().name().eq_ignore_ascii_case(name)
}

fn field<'a>(node: Node<'a, '_>, field: &str) -> &'a str {
    field_values(node, field).next().unwrap_or_default()
}

fn field_values<'a, 'input, 'field>(
    node: Node<'a, 'input>,
    field: &'field str,
) -> impl Iterator<Item = &'a str> + use<'a, 'input, 'field> {
    node.children().filter_map(move |child| {
        named(child, field)
            .then(|| child.text())
            .flatten()
            .map(str::trim)
            .filter(|text| !text.is_empty())
    })
}

fn guid(node: Node<'_, '_>) -> Option<String> {
    node.attribute("guid").map(guid_key)
}

fn guid_key(value: &str) -> String {
    value.trim().trim_matches(['{', '}']).to_ascii_lowercase()
}

fn without_ranges(xml: &str, ranges: impl IntoIterator<Item = Range<usize>>) -> String {
    rewrite_ranges(xml, ranges.into_iter().map(|range| (range, String::new())).collect())
}

fn rewrite_ranges(xml: &str, mut edits: Vec<(Range<usize>, String)>) -> String {
    edits.sort_unstable_by_key(|(range, _)| range.start);
    let mut pos = 0;
    let mut result = String::new();
    for (range, replacement) in edits {
        result.push_str(&xml[pos..range.start]);
        result.push_str(&replacement);
        pos = range.end;
    }
    result.push_str(&xml[pos..]);
    // Workbench can emit UTF-16. The rewritten document contains UTF-8 bytes.
    let body = result.trim_start_matches('\u{feff}').trim_start();
    if body.starts_with("<?xml") {
        if let Some((_, rest)) = body.split_once("?>") {
            return format!("<?xml version=\"1.0\" encoding=\"UTF-8\"?>{rest}");
        }
    }
    result
}
