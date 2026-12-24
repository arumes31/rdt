//! Filter deployment catalogs against files that are actually present on media.

use crate::media_copy::CopyPlan;
use crate::mutation::ensure_plain;
use crate::progress;
use crate::settings::read_text;
use rdt_core::profile::Profile;
use roxmltree::{Document, Node};
use std::collections::{BTreeMap, BTreeSet};
use std::fs;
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
pub(crate) const ROOT_GROUP: &str = "00000000-0000-0000-0000-000000000000";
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
    let profiles = control_xml(share, "SelectionProfiles.xml")?
        .map(|xml| Profile::parse_all(&xml).map_err(io::Error::other))
        .transpose()?
        .unwrap_or_default();
    let mut excluded = Vec::new();
    for (catalog, groups, entry) in CATALOGS {
        let mut available = BTreeSet::new();
        if let Some(xml) = control_xml(share, catalog)? {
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
                        let selected = folder.is_some()
                            && safe_relative(id).is_some_and(|id| id.components().count() == 1)
                            && sequence_groups.selected(*record, id, profile)?;
                        if let Some((_, source)) = folder.filter(|_| selected) {
                            let body = find_entry_ci(source, "TS.xml")?;
                            if let Some(body) = body {
                                let relative = body.strip_prefix(source).map_err(io::Error::other)?;
                                ensure_plain(source, relative)?;
                                if let Some(xml) = source_xml(&body)? {
                                    let sequence = parse(&xml, &body.display().to_string())?;
                                    let missing = unavailable_reference(&sequence, &systems, &applications, |image| {
                                        safe_relative(image).is_some_and(|path| plan.includes(&deploy.join(path), true))
                                    });
                                    if let Some(reference) = missing {
                                        warnings.push(format!(
                                            "task sequence '{id}' omitted because {reference} is unavailable"
                                        ));
                                        false
                                    } else {
                                        check_profiles(id, &sequence, &profiles, &excluded, warnings);
                                        plan.tree(source, &deploy.join("Control").join(id), |_| true, |_| true)?;
                                        true
                                    }
                                } else {
                                    warnings.push(format!("task sequence '{id}' omitted because TS.xml is missing"));
                                    false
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
                } else if matches!(entry, "driver" | "package")
                    && !record
                        .attribute("enable")
                        .is_some_and(|v| v.eq_ignore_ascii_case("false"))
                {
                    excluded.push((entry, field(*record, "Source").to_owned()));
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
            plan.bytes(deploy.join("Control").join(catalog), without_ranges(&xml, removed));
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
    let Some(origin) = control_path(share, MACHINES)? else {
        return Ok(());
    };
    let Some(xml) = source_xml(&origin)? else {
        return Ok(());
    };
    let xml = filter_machine_xml(&xml, applications, sequences, warnings)?;
    // Machine records can hold credentials: keep the share file's permissions.
    plan.bytes_from(&origin, deploy.join("Control").join(MACHINES), xml);
    Ok(())
}

fn filter_machine_xml(
    xml: &str,
    applications: &BTreeSet<String>,
    sequences: &BTreeSet<String>,
    warnings: &mut Vec<String>,
) -> io::Result<String> {
    let doc = parse(xml, MACHINES)?;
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
            if name.eq_ignore_ascii_case("MandatoryApplications") || name.eq_ignore_ascii_case("Applications") {
                let values: Vec<_> = value
                    .split([',', ';'])
                    .map(str::trim)
                    .filter(|id| !id.is_empty())
                    .collect();
                let (selected, removed): (Vec<_>, Vec<_>) =
                    values.into_iter().partition(|id| applications.contains(&guid_key(id)));
                if !removed.is_empty() {
                    if name.eq_ignore_ascii_case("MandatoryApplications") {
                        removed_mandatory.extend(removed.into_iter().map(|id| (guid_key(id), id)));
                    }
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
                    && value
                        .split([',', ';'])
                        .map(str::trim)
                        .filter(|id| !id.is_empty())
                        .any(|id| !applications.contains(&guid_key(id))))
            {
                edits.push((node.range(), String::new()));
            }
        }
        for prefix in ["Applications", "MandatoryApplications"] {
            let lower = prefix.to_ascii_lowercase();
            let indexed: Vec<_> = variables
                .iter()
                .filter(|node| {
                    let name = node.attribute("name").unwrap_or_default().to_ascii_lowercase();
                    name.strip_prefix(&lower)
                        .is_some_and(|index| !index.is_empty() && index.bytes().all(|byte| byte.is_ascii_digit()))
                })
                .collect();
            let value = |name: String| {
                indexed.iter().find_map(|node| {
                    let text = node.text().unwrap_or_default().trim();
                    (node.attribute("name").is_some_and(|n| n.eq_ignore_ascii_case(&name)) && !text.is_empty())
                        .then_some(text)
                })
            };
            // Read the list as the engine does: Name001 before the Name1 alias, up to the first gap.
            let (selected, removed): (Vec<&str>, Vec<&str>) = (1..=999)
                .map_while(|index| value(format!("{prefix}{index:03}")).or_else(|| value(format!("{prefix}{index}"))))
                .partition(|id| applications.contains(&guid_key(id)));
            if prefix == "MandatoryApplications" {
                removed_mandatory.extend(removed.iter().map(|id| (guid_key(id), *id)));
            }
            if !removed.is_empty() {
                let mut selected = selected.into_iter();
                for (offset, node) in indexed.iter().enumerate() {
                    let replacement = selected
                        .next()
                        .map(|kept| machine_variable(&format!("{prefix}{:03}", offset + 1), kept))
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
    Ok(rewrite_ranges(xml, edits))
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
    let Some(xml) = control_xml(share, name)? else {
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
    plan.bytes(deploy.join("Control").join(name), without_ranges(&xml, removed));
    Ok(())
}

#[derive(Default)]
struct SequenceGroups {
    names: BTreeMap<String, String>,
    parents: BTreeMap<String, Vec<String>>,
}

impl SequenceGroups {
    fn load(share: &Path) -> io::Result<Self> {
        let mut layout = Self::default();
        let Some(xml) = control_xml(share, "TaskSequenceGroups.xml")? else {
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

    fn selected(&self, sequence: Node<'_, '_>, id: &str, profile: &Profile) -> io::Result<bool> {
        let key = guid(sequence).unwrap_or_default();
        Ok(self
            .selected_at(&key, id, profile, &mut BTreeSet::new(), &mut BTreeSet::new())?
            .0)
    }

    fn selected_at(
        &self,
        key: &str,
        suffix: &str,
        profile: &Profile,
        ancestors: &mut BTreeSet<String>,
        seen: &mut BTreeSet<(String, String)>,
    ) -> io::Result<(bool, bool)> {
        // Returns (matched, the failure holds on every route): a route the ancestor guard cut short may match elsewhere.
        progress::check()?;
        if key == ROOT_GROUP || !self.parents.contains_key(key) {
            return Ok((profile.is_included(&format!("Task Sequences/{suffix}")), true));
        }
        // A match ends the whole search, so a state seen before has already failed.
        // shortcut: distinct folder names on many shared parents still give distinct paths; bound by profile prefixes if real data needs it.
        let state = (key.to_string(), suffix.to_lowercase());
        if seen.contains(&state) {
            return Ok((false, true));
        }
        if !ancestors.insert(key.to_string()) {
            return Ok((false, false));
        }
        let mut settled = true;
        for parent in self.parents.get(key).into_iter().flatten() {
            let folder = self.names.get(parent).map(String::as_str).unwrap_or_default();
            let suffix = if parent == ROOT_GROUP || folder.is_empty() {
                suffix.to_string()
            } else {
                format!("{folder}/{suffix}")
            };
            let (matched, holds) = self.selected_at(parent, &suffix, profile, ancestors, seen)?;
            if matched {
                return Ok((true, true));
            }
            settled &= holds;
        }
        ancestors.remove(key);
        if settled {
            seen.insert(state);
        }
        Ok((false, settled))
    }
}

fn active_variables<'a>(doc: &'a Document<'_>) -> impl Iterator<Item = Node<'a, 'a>> {
    doc.descendants().filter(|node| {
        named(*node, "variable")
            && !node.ancestors().any(|ancestor| {
                ancestor
                    .attribute("disable")
                    .is_some_and(|value| value.eq_ignore_ascii_case("true"))
            })
    })
}

fn check_profiles(
    id: &str,
    doc: &Document<'_>,
    profiles: &[Profile],
    excluded: &[(&str, String)],
    warnings: &mut Vec<String>,
) {
    for node in active_variables(doc) {
        let value = node.text().unwrap_or("").trim();
        if value.is_empty() || value.contains('%') || value.eq_ignore_ascii_case("Nothing") {
            continue;
        }
        let Some(kind) = ["driver", "package"].into_iter().find(|kind| {
            ["name", "property"].iter().any(|attr| {
                node.attribute(*attr)
                    .is_some_and(|key| key.eq_ignore_ascii_case(&format!("{kind}SelectionProfile")))
            })
        }) else {
            continue;
        };
        let all = ["Everything", "All Drivers and Packages", &format!("All {kind}s")]
            .iter()
            .any(|s| value.eq_ignore_ascii_case(s));
        let profile = profiles.iter().find(|p| p.name.eq_ignore_ascii_case(value));
        if !all && profile.is_none() {
            warnings.push(format!(
                "task sequence '{id}' references unknown {kind} profile '{value}'"
            ));
        } else if let Some((_, source)) = excluded.iter().find(|(k, path)| {
            *k == kind
                && (all
                    || profile.is_some_and(|p| p.is_included(path.trim_start_matches(".\\").trim_start_matches("./"))))
        }) {
            warnings.push(format!(
                "task sequence '{id}' profile '{value}' needs excluded {kind} content including '{source}'"
            ));
        }
    }
}

fn is_apply_step(step: Node<'_, '_>, has_local_image: bool) -> bool {
    let kind = step.attribute("type").unwrap_or_default();
    if kind.eq_ignore_ascii_case("BDD_InstallOS")
        || kind.eq_ignore_ascii_case("SMS_TaskSequence_ApplyOperatingSystemAction")
    {
        return true;
    }
    let action = step
        .children()
        .find(|n| named(*n, "action"))
        .and_then(|n| n.text())
        .unwrap_or_default();
    if action.to_ascii_lowercase().contains("ltiapply.wsf") {
        return true;
    }
    has_local_image && kind.is_empty() && action.trim().is_empty()
}

fn unavailable_reference(
    doc: &Document<'_>,
    systems: &BTreeSet<String>,
    applications: &BTreeSet<String>,
    has_image: impl Fn(&str) -> bool,
) -> Option<String> {
    // Steps inherit globals and preceding step assignments in document order.
    let mut globals = [None; 3];
    let mut step_images: BTreeMap<usize, [Option<&str>; 3]> = BTreeMap::new();
    let mut scopes: BTreeMap<Option<usize>, BTreeMap<String, (&str, &str)>> = BTreeMap::new();
    for node in active_variables(doc) {
        let scope = node.ancestors().find(|n| named(*n, "step")).map(|n| n.range().start);
        // Ignore group-level defaults when collecting global variables; they only scope their group.
        if scope.is_none() && node.ancestors().any(|n| named(n, "group")) {
            continue;
        }
        let value = node.text().unwrap_or("").trim();
        let name = node
            .attribute("name")
            .filter(|s| !s.is_empty())
            .or_else(|| node.attribute("property"))
            .unwrap_or("");
        let key = name.to_ascii_lowercase();
        if let Some(priority) = match key.as_str() {
            "osguid" | "operatingsystemguid" => Some(0),
            "imagefile" => Some(1),
            "imagepath" => Some(2),
            _ => None,
        } {
            let entry = match scope {
                Some(id) => step_images.entry(id).or_insert([None; 3]),
                None => &mut globals,
            };
            entry[priority] = Some(value);
        }
        if !name.is_empty() {
            scopes.entry(scope).or_default().insert(key, (name, value));
        }
    }

    let check_image = |state: [Option<&str>; 3]| -> Option<String> {
        for (i, key) in ["OSGUID", "ImageFile", "ImagePath"].iter().enumerate() {
            let Some(image) = state[i].filter(|s| !s.is_empty()) else {
                continue;
            };
            if i > 0 && !image.contains('%') && !has_image(image) {
                return Some(format!("{key} {image}"));
            }
            break;
        }
        None
    };

    let mut image_state = globals;
    let mut saw_apply = false;
    for step in doc.descendants().filter(|n| {
        named(*n, "step")
            && !n
                .ancestors()
                .any(|a| a.attribute("disable").is_some_and(|v| v.eq_ignore_ascii_case("true")))
    }) {
        let id = step.range().start;
        if let Some(values) = step_images.get(&id) {
            for (slot, value) in image_state.iter_mut().zip(values.iter()) {
                if let Some(v) = value {
                    *slot = (!v.is_empty()).then_some(*v);
                }
            }
        }
        if is_apply_step(step, step_images.contains_key(&id)) {
            saw_apply = true;
            if let Some(missing) = check_image(image_state) {
                return Some(missing);
            }
        }
    }
    if !saw_apply {
        if let Some(missing) = check_image(globals) {
            return Some(missing);
        }
    }

    let check_ids = |name: &str, value: &str, available: &BTreeSet<String>| -> Option<String> {
        value
            .split([',', ';'])
            .map(str::trim)
            .find(|id| !id.is_empty() && !id.contains('%') && !available.contains(&guid_key(id)))
            .map(|id| format!("{name} {id}"))
    };

    let global_vars = scopes.get(&None).cloned().unwrap_or_default();
    let mut running = global_vars.clone();
    for (scope, vars) in &scopes {
        if scope.is_some() {
            for (k, v) in vars {
                if !v.1.is_empty() {
                    running.insert(k.clone(), *v);
                }
            }
        }
        let active = if scope.is_some() { &running } else { &global_vars };
        for (key, (name, value)) in vars {
            let available = match key.as_str() {
                "osguid" | "operatingsystemguid" => systems,
                "applicationguid" | "applicationprofile" | "mandatoryapplications" => applications,
                _ => continue,
            };
            if let Some(missing) = check_ids(name, value, available) {
                return Some(missing);
            }
        }
        for prefix in ["applications", "mandatoryapplications"] {
            let mut has_numbered = false;
            for index in 1..=999 {
                let padded = format!("{prefix}{index:03}");
                let plain = format!("{prefix}{index}");
                let Some((name, value)) = active
                    .get(&padded)
                    .filter(|(_, v)| !v.is_empty())
                    .or_else(|| active.get(&plain).filter(|(_, v)| !v.is_empty()))
                else {
                    break;
                };
                has_numbered = true;
                if let Some(missing) = check_ids(name, value, applications) {
                    return Some(missing);
                }
            }
            if prefix == "applications" && !has_numbered {
                if let Some((name, value)) = active.get(prefix).filter(|(_, v)| !v.is_empty()) {
                    if let Some(missing) = check_ids(name, value, applications) {
                        return Some(missing);
                    }
                }
            }
        }
    }
    None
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

/// Read a share catalog whose on-disk spelling may differ in case, as Workbench treats names.
pub(crate) fn control_xml(share: &Path, name: &str) -> io::Result<Option<String>> {
    match control_path(share, name)? {
        Some(path) => source_xml(&path),
        None => Ok(None),
    }
}

/// Find `name` inside `dir` regardless of letter case, rejecting ambiguous duplicates.
pub(crate) fn find_entry_ci(dir: &Path, name: &str) -> io::Result<Option<PathBuf>> {
    let entries = match fs::read_dir(dir) {
        Ok(entries) => entries,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(error),
    };
    let mut found = None;
    for entry in entries {
        let file = entry?.file_name();
        if file.to_str().is_some_and(|file| file.eq_ignore_ascii_case(name)) && found.replace(file).is_some() {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                format!("{} has more than one {name} differing only in case", dir.display()),
            ));
        }
    }
    Ok(found.map(|file| dir.join(file)))
}

/// The share's control file with this name in any case.
fn control_path(share: &Path, name: &str) -> io::Result<Option<PathBuf>> {
    ensure_plain(share, Path::new("Control"))?;
    let Some(path) = find_entry_ci(&share.join("Control"), name)? else {
        return Ok(None);
    };
    let relative = path.strip_prefix(share).map_err(io::Error::other)?;
    ensure_plain(share, relative)?;
    Ok(Some(path))
}

pub(crate) fn source_xml(path: &Path) -> io::Result<Option<String>> {
    if !path.try_exists()? {
        return Ok(None);
    }
    read_text(path)
        .map(Some)
        .map_err(|error| io::Error::new(error.kind(), format!("{}: {error}", path.display())))
}

pub(crate) fn parse<'a>(xml: &'a str, name: &str) -> io::Result<Document<'a>> {
    Document::parse(xml).map_err(|error| io::Error::new(io::ErrorKind::InvalidData, format!("{name}: {error}")))
}

pub(crate) fn named(node: Node<'_, '_>, name: &str) -> bool {
    node.is_element() && node.tag_name().name().eq_ignore_ascii_case(name)
}

pub(crate) fn field<'a>(node: Node<'a, '_>, field: &str) -> &'a str {
    field_values(node, field).next().unwrap_or_default()
}

pub(crate) fn field_values<'a, 'input, 'field>(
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

pub(crate) fn guid_key(value: &str) -> String {
    value.trim().trim_matches(['{', '}']).to_ascii_lowercase()
}

fn without_ranges(xml: &str, ranges: impl IntoIterator<Item = Range<usize>>) -> String {
    rewrite_ranges(xml, ranges.into_iter().map(|range| (range, String::new())).collect())
}

pub(crate) fn rewrite_ranges(xml: &str, mut edits: Vec<(Range<usize>, String)>) -> String {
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

#[cfg(test)]
mod tests {
    use super::*;

    fn profile() -> Profile {
        Profile {
            name: "Media".into(),
            guid: String::new(),
            comments: String::new(),
            read_only: false,
            enabled: true,
            entries: Vec::new(),
        }
    }

    #[test]
    fn catalogs_resolve_their_spelling_and_reject_ambiguous_names() {
        let share = tempfile::tempdir().unwrap();
        let control = share.path().join("Control");
        fs::create_dir(&control).unwrap();
        fs::write(control.join("applications.xml"), "<applications />").unwrap();
        let deploy = Path::new("Content").join("Deploy");
        let mut plan = CopyPlan::default();
        filter_catalogs(share.path(), &deploy, &mut plan, &[], &profile(), &mut Vec::new()).unwrap();
        assert!(plan.includes(&deploy.join("Control").join("Applications.xml"), true));

        fs::write(control.join("Applications.xml"), "<applications />").unwrap();
        // Only a case-sensitive file system can hold both spellings.
        if fs::read_dir(&control).unwrap().count() == 2 {
            let error = filter_catalogs(share.path(), &deploy, &mut plan, &[], &profile(), &mut Vec::new());
            assert!(error.unwrap_err().to_string().contains("differing only in case"));
        }
    }

    #[test]
    fn machine_lists_use_padded_names_before_aliases_and_stop_at_a_gap() {
        let xml = r#"<machines><machine guid="m"><variables><variable name="Applications001">{A}</variable><variable name="Applications1">{B}</variable><variable name="Applications002">{C}</variable><variable name="Applications004">{D}</variable></variables></machine></machines>"#;
        let applications = ["a", "b", "d"].map(String::from).into();
        let result = filter_machine_xml(xml, &applications, &BTreeSet::new(), &mut Vec::new()).unwrap();
        assert!(
            result.contains(r#"<variable name="Applications001">{A}</variable></variables>"#),
            "{result}"
        );
    }

    #[test]
    fn sequence_group_search_does_not_revisit_equal_states() {
        let mut groups = SequenceGroups::default();
        for layer in 0..64 {
            for side in ["a", "b"] {
                let key = format!("{layer}{side}");
                groups.names.insert(key.clone(), "Folder".into());
                let parents = if layer == 63 {
                    vec![ROOT_GROUP.to_string()]
                } else {
                    vec![format!("{}a", layer + 1), format!("{}b", layer + 1)]
                };
                groups.parents.insert(key, parents);
            }
        }
        groups.parents.insert("ts".into(), vec!["0a".into(), "0b".into()]);
        let found = groups.selected_at("ts", "ID", &profile(), &mut BTreeSet::new(), &mut BTreeSet::new());
        assert!(!found.unwrap().0);
    }

    #[test]
    fn a_route_cut_short_by_a_cycle_is_not_cached_as_failed() {
        // s -> a -> x -> a is cut by the cycle guard; s -> b -> x -> a -> ROOT gives Task Sequences/a/x/a/ID.
        let mut groups = SequenceGroups::default();
        for (key, name, parents) in [
            ("a", "a", vec!["x", ROOT_GROUP]),
            ("b", "a", vec!["x"]),
            ("x", "x", vec!["a"]),
        ] {
            groups.names.insert(key.into(), name.into());
            groups
                .parents
                .insert(key.into(), parents.into_iter().map(String::from).collect());
        }
        groups.parents.insert("s".into(), vec!["a".into(), "b".into()]);
        let mut only = profile();
        only.entries.push(rdt_core::profile::Entry {
            include: true,
            path: "task sequences\\a\\x\\a\\id".into(),
        });
        let found = groups.selected_at("s", "ID", &only, &mut BTreeSet::new(), &mut BTreeSet::new());
        assert!(found.unwrap().0);
    }
}

#[test]
fn required_lists_and_profile_references_are_checked() {
    for key in [
        "MandatoryApplications001",
        "Applications1",
        "ApplicationProfile",
        "ApplicationGUID",
        "OSGUID",
    ] {
        let xml = format!(r#"<sequence><variable property="{key}">{{a}};{{missing}}</variable></sequence>"#);
        let known = BTreeSet::from([guid_key("a")]);
        assert_eq!(
            unavailable_reference(&Document::parse(&xml).unwrap(), &known, &known, |_| true),
            Some(format!("{key} {{missing}}"))
        );
    }
}

#[test]
fn filtered_image_and_profile_content_is_reported() {
    let doc=Document::parse(r#"<sequence><variable property="ImagePath">Operating Systems/test.wim</variable><variable name="DriverSelectionProfile">Printers</variable><variable name="PackageSelectionProfile">absent</variable></sequence>"#).unwrap();
    let fallback=Document::parse(r#"<sequence><variable name="OSGUID">{a}</variable><step><variable name="ImageFile">ignored.wim</variable></step></sequence>"#).unwrap();
    let known = BTreeSet::from([guid_key("a")]);
    assert!(unavailable_reference(&fallback, &known, &known, |_| false).is_none());
    assert!(unavailable_reference(&doc, &known, &known, |_| false)
        .unwrap()
        .contains("test.wim"));
    let profiles = Profile::parse_all(include_str!("../../rdt-core/tests/data/SelectionProfiles.xml")).unwrap();
    let mut warnings = Vec::new();
    check_profiles(
        "test",
        &doc,
        &profiles,
        &[("driver", r".\Out-of-Box Drivers\Print\Example".into())],
        &mut warnings,
    );
    assert_eq!(warnings.len(), 2);
    assert!(warnings[0].contains("Example") && warnings[1].contains("absent"));

    // Global ImageFile is ignored when an apply step picks an available OSGUID (#3).
    let override_global = Document::parse(
        r#"<sequence><variable name="ImageFile">missing.wim</variable><step type="BDD_InstallOS"><variable name="OSGUID">{a}</variable></step></sequence>"#,
    )
    .unwrap();
    assert!(unavailable_reference(&override_global, &known, &known, |_| false).is_none());

    // Preceding step's ImageFile persists into a later apply step with ImagePath (#4).
    let carried = Document::parse(
        r#"<sequence><step type="BDD_InstallOS"><variable name="ImageFile">good.wim</variable></step><step type="BDD_InstallOS"><variable name="ImagePath">unused.wim</variable></step></sequence>"#,
    )
    .unwrap();
    assert!(unavailable_reference(&carried, &known, &known, |p| p == "good.wim").is_none());

    // Action-only LTIApply.wsf step with no type or local image vars still checks carried ImageFile.
    let action_only = Document::parse(
        r#"<sequence><step type="SMS_TaskSequence_SetVariableAction"><variable name="ImageFile">missing.wim</variable></step><step><action>cscript.exe "%SCRIPTROOT%\LTIApply.wsf"</action></step></sequence>"#,
    )
    .unwrap();
    assert!(unavailable_reference(&action_only, &known, &known, |_| false)
        .unwrap()
        .contains("missing.wim"));

    // Numbered lists use padded precedence and stop at the first gap (#5).
    let numbered = Document::parse(
        r#"<sequence><variable name="Applications001">{a}</variable><variable name="Applications1">{missing}</variable><variable name="Applications003">{missing2}</variable></sequence>"#,
    )
    .unwrap();
    assert!(unavailable_reference(&numbered, &known, &known, |_| true).is_none());
}
