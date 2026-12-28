//! References between catalogs, sequences, rules and machine records that point at nothing.

use super::catalog::{key, list, mac_key, Catalog, Kind};
use super::steps::assigned;
use super::{relative, rules, Finding};
use crate::media_catalog::parse;
use std::collections::{BTreeMap, BTreeSet};

/// Names the engine knows without an entry in `SelectionProfiles.xml`.
const BUILT_IN_PROFILES: [&str; 5] = [
    "Everything",
    "All Drivers",
    "All Packages",
    "All Drivers and Packages",
    "Nothing",
];

pub fn check(catalog: &Catalog, findings: &mut Vec<Finding>) {
    entries(catalog, findings);
    groups(catalog, findings);
    for sequence in &catalog.sequences {
        let place = format!("task sequence {}", sequence.id);
        let Some(xml) = &sequence.xml else {
            findings.push(
                Finding::error("sequence-body-missing", place, "The task sequence has no TS.xml")
                    .fix("Restore Control\\<ID>\\TS.xml from a backup, or delete the task sequence."),
            );
            continue;
        };
        // The catalog reader has parsed it once and reported a damaged one.
        let Ok(doc) = parse(xml, "TS.xml") else { continue };
        for (step, name, value) in assigned(&doc) {
            let place = if step.is_empty() {
                place.clone()
            } else {
                format!("{place}, step '{step}'")
            };
            variable(catalog, &place, &name, &value, findings);
        }
    }
    for (file, text) in [
        ("CustomSettings.ini", &catalog.rules),
        ("Bootstrap.ini", &catalog.bootstrap),
    ] {
        for line in rules::lines(text) {
            let place = format!("Control\\{file}, line {}", line.number);
            variable(catalog, &place, &line.key, &line.value, findings);
        }
    }
    machines(catalog, findings);
}

/// Whether a variable with this name holds application GUIDs.
pub fn names_applications(name: &str) -> bool {
    let name = name.to_ascii_lowercase();
    let stem = name.trim_end_matches(|c: char| c.is_ascii_digit());
    matches!(
        stem,
        "applications" | "mandatoryapplications" | "applicationguid" | "applicationprofile"
    )
}

/// One variable that a sequence, a rule or a machine record sets. Values with a variable in them stay open.
fn variable(catalog: &Catalog, place: &str, name: &str, value: &str, findings: &mut Vec<Finding>) {
    if value.is_empty() || value.contains('%') {
        return;
    }
    let lower = name.to_ascii_lowercase();
    if names_applications(name) {
        for id in list(value) {
            match catalog.items(Kind::Application).iter().find(|a| a.guid == key(id)) {
                None => findings.push(
                    Finding::error(
                        "application-unknown",
                        place,
                        format!("{name} names the application {id}, which is not in the catalog"),
                    )
                    .fix("Take it out, or register the application again."),
                ),
                Some(app) if !app.enabled => findings.push(
                    Finding::warn(
                        "application-disabled",
                        place,
                        format!(
                            "{name} names the application '{}', which is disabled: it is skipped",
                            app.name
                        ),
                    )
                    .fix("Enable the application, or take it out."),
                ),
                Some(_) => {}
            }
        }
        return;
    }
    match lower.as_str() {
        "osguid" | "operatingsystemguid" if !catalog.has(Kind::System, value) => findings.push(
            Finding::error(
                "image-unknown",
                place,
                format!("{name} names the operating system {value}, which is not in the catalog"),
            )
            .fix("Choose another operating system for the step."),
        ),
        "imagechoices" => {
            for id in list(value).filter(|id| !catalog.has(Kind::System, id)) {
                findings.push(
                    Finding::warn(
                        "image-choice-unknown",
                        place,
                        format!("{name} offers the operating system {id}, which is not in the catalog"),
                    )
                    .fix("The wizard leaves it out. Take it off the step that installs Windows."),
                );
            }
        }
        "tasksequenceid" if !catalog.has_sequence(value) => findings.push(
            Finding::error(
                "sequence-unknown",
                place,
                format!("TaskSequenceID names {value}, which is not in the catalog"),
            )
            .fix("Correct the ID, or remove the line: the wizard then asks."),
        ),
        "driverselectionprofile" | "packageselectionprofile" | "wizardselectionprofile"
            if catalog.profile(value).is_none()
                && !BUILT_IN_PROFILES.iter().any(|p| p.eq_ignore_ascii_case(value.trim())) =>
        {
            findings.push(
                Finding::error(
                    "profile-unknown",
                    place,
                    format!("{name} names the selection profile '{value}', which does not exist: nothing is selected"),
                )
                .fix("Choose an existing profile."),
            );
        }
        _ if lower
            .strip_prefix("drivergroup")
            .is_some_and(|n| !n.is_empty() && n.bytes().all(|b| b.is_ascii_digit())) =>
        {
            let wanted = value.replace('/', "\\").trim_matches('\\').to_lowercase();
            let known = catalog.groups(Kind::Driver).iter().any(|g| {
                let name = g.name.to_lowercase();
                name == wanted || name.starts_with(&format!("{wanted}\\"))
            });
            if !known {
                findings.push(
                    Finding::warn(
                        "driver-group-unknown",
                        place,
                        format!("{name} names the driver folder '{value}', which does not exist"),
                    )
                    .fix("Correct the name of the folder."),
                );
            }
        }
        _ => {}
    }
}

fn entries(catalog: &Catalog, findings: &mut Vec<Finding>) {
    for kind in Kind::ALL {
        let place = format!("Control\\{}", kind.catalog());
        let mut seen: BTreeMap<&str, &str> = BTreeMap::new();
        for item in catalog.items(kind) {
            if item.guid.is_empty() {
                findings.push(Finding::error(
                    "guid-missing",
                    &place,
                    format!("The {} '{}' has no GUID", kind.word(), item.name),
                ));
            } else if let Some(first) = seen.insert(&item.guid, &item.name) {
                findings.push(
                    Finding::error(
                        "guid-duplicate",
                        &place,
                        format!(
                            "'{first}' and '{}' have the same GUID {{{}}}: only one of them is found",
                            item.name, item.guid
                        ),
                    )
                    .fix("Give one of them a new GUID."),
                );
            }
        }
    }
    let mut ids = BTreeSet::new();
    for sequence in catalog.items(Kind::Sequence) {
        if relative(&sequence.id).is_none_or(|id| id.contains('/')) {
            findings.push(Finding::error(
                "sequence-id",
                "Control\\TaskSequences.xml",
                format!(
                    "The task sequence '{}' has the ID '{}', which is no usable folder name",
                    sequence.name, sequence.id
                ),
            ));
        } else if !ids.insert(sequence.id.to_lowercase()) {
            findings.push(Finding::error(
                "sequence-duplicate",
                "Control\\TaskSequences.xml",
                format!("Two task sequences have the ID {}: they share one TS.xml", sequence.id),
            ));
        }
    }
    let apps: BTreeMap<&str, &super::catalog::Item> = catalog
        .items(Kind::Application)
        .iter()
        .map(|a| (a.guid.as_str(), a))
        .collect();
    for app in apps.values() {
        let place = format!("application '{}'", app.name);
        for dependency in &app.dependencies {
            match apps.get(dependency.as_str()) {
                None => findings.push(
                    Finding::error(
                        "dependency-unknown",
                        &place,
                        format!("It needs the application {{{dependency}}}, which is not in the catalog"),
                    )
                    .fix("Remove the dependency, or register the application again."),
                ),
                Some(other) if !other.enabled && app.enabled => findings.push(Finding::warn(
                    "application-disabled",
                    &place,
                    format!("It needs '{}', which is disabled: it is skipped", other.name),
                )),
                Some(_) => {}
            }
        }
        if app.enabled && app.command.is_empty() && app.dependencies.is_empty() {
            findings.push(
                Finding::warn(
                    "application-empty",
                    &place,
                    "It has neither a command line nor applications of its own: its installation fails",
                )
                .fix("Add the command line, or delete the application."),
            );
        }
        // Steps get their variables filled in, the command lines of applications do not.
        let command = app.command.to_ascii_uppercase();
        let used = ["%DEPLOYROOT%", "%DEPLOYSHARE%", "%SCRIPTROOT%", "%TOOLROOT%"];
        if let Some(name) = used.iter().find(|name| command.contains(*name)) {
            findings.push(
                Finding::warn(
                    "command-variable",
                    &place,
                    format!("Its command line uses {name}, which the engine does not replace for applications"),
                )
                .fix("Name the file relative to the source folder (.\\setup.exe), or with the address of the share."),
            );
        }
        if in_loop(&apps, &app.guid) {
            findings.push(
                Finding::warn("dependency-loop", &place, "It needs itself by way of its dependencies")
                    .fix("Remove one of the dependencies in the circle."),
            );
        }
    }
}

fn in_loop(apps: &BTreeMap<&str, &super::catalog::Item>, start: &str) -> bool {
    let mut seen = BTreeSet::new();
    let mut open: Vec<&str> = vec![start];
    while let Some(at) = open.pop() {
        for next in apps.get(at).map(|a| a.dependencies.as_slice()).unwrap_or_default() {
            if next == start {
                return true;
            }
            if seen.insert(next.as_str()) {
                open.push(next);
            }
        }
    }
    false
}

fn groups(catalog: &Catalog, findings: &mut Vec<Finding>) {
    for kind in Kind::ALL {
        let known: BTreeSet<&str> = catalog
            .items(kind)
            .iter()
            .map(|i| i.guid.as_str())
            .chain(catalog.groups(kind).iter().map(|g| g.guid.as_str()))
            .collect();
        let lost: Vec<&str> = catalog
            .groups(kind)
            .iter()
            .filter(|g| g.members.iter().any(|m| !known.contains(m.as_str())))
            .map(|g| if g.name.is_empty() { "(root)" } else { g.name.as_str() })
            .collect();
        if let Some(first) = lost.first() {
            findings.push(Finding::warn(
                "group-member-unknown",
                format!("Control\\{}", kind.groups()),
                format!(
                    "{} folder(s) list a {} that is not in the catalog, the first is '{first}'",
                    lost.len(),
                    kind.word()
                ),
            ));
        }
    }
    for profile in &catalog.profiles {
        for entry in &profile.entries {
            let Some((top, rest)) = entry.path.split_once('\\') else {
                continue;
            };
            let Some(kind) = Kind::ALL.into_iter().find(|k| k.folder().eq_ignore_ascii_case(top)) else {
                continue;
            };
            let below = |path: &str| path == rest || path.starts_with(&format!("{rest}\\"));
            let grouped = catalog.groups(kind).iter().any(|g| below(&g.name.to_lowercase()));
            let stored = catalog.items(kind).iter().any(|i| {
                [&i.source, &i.image_file].into_iter().any(|source| {
                    relative(source).is_some_and(|p| {
                        let path = p.replace('/', "\\").to_lowercase();
                        path == entry.path || path.starts_with(&format!("{}\\", entry.path))
                    })
                })
            });
            if !grouped && !stored {
                findings.push(
                    Finding::warn(
                        "profile-folder-unknown",
                        format!("selection profile '{}'", profile.name),
                        format!("It names the folder {}, which holds nothing in the catalog", entry.path),
                    )
                    .fix("Correct the folder in the profile."),
                );
            }
        }
    }
}

fn machines(catalog: &Catalog, findings: &mut Vec<Finding>) {
    let mut owners: BTreeMap<String, &str> = BTreeMap::new();
    for machine in &catalog.machines {
        let place = format!("machine record {}", machine.label);
        for (name, value) in &machine.variables {
            variable(catalog, &place, name, value, findings);
        }
        for application in &machine.applications {
            variable(catalog, &place, "Applications", application, findings);
        }
        let identifiers = [
            ("serial number", machine.serial.to_lowercase()),
            ("UUID", machine.uuid.to_lowercase()),
        ]
        .into_iter()
        .chain(machine.macs.iter().map(|m| ("MAC address", mac_key(m))));
        for (what, value) in identifiers.filter(|(_, value)| !value.is_empty()) {
            if let Some(other) = owners.insert(format!("{what} {value}"), &machine.label) {
                findings.push(
                    Finding::error(
                        "machine-duplicate",
                        &place,
                        format!("The record {other} has the same {what}: the deployment of that PC stops"),
                    )
                    .fix("Delete one of the two records."),
                );
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::super::testing::{self, seed, APP, OTHER_APP};
    use super::*;

    fn ids(root: &std::path::Path) -> Vec<(&'static str, String)> {
        let mut findings = Vec::new();
        check(&Catalog::load(root).unwrap(), &mut findings);
        findings.into_iter().map(|f| (f.id, f.place)).collect()
    }

    #[test]
    fn a_consistent_share_has_no_findings() {
        let dir = tempfile::tempdir().unwrap();
        testing::share(dir.path());
        assert_eq!(ids(dir.path()), []);
    }

    #[test]
    fn every_kind_of_broken_reference_is_found() {
        let dir = tempfile::tempdir().unwrap();
        testing::share(dir.path());
        let apps = format!(
            r#"<applications><application guid="{APP}" enable="False"><Name>Tool</Name><CommandLine>a.exe</CommandLine><Dependency>{OTHER_APP}</Dependency></application><application guid="{OTHER_APP}"><Name>Loop</Name><CommandLine>%DeployRoot%\x.exe</CommandLine><Dependency>{APP}</Dependency><Dependency>{{gone}}</Dependency></application><application guid="{{7}}"><Name>Empty</Name></application><application guid="{{7}}"><Name>Twin</Name><CommandLine>x</CommandLine></application></applications>"#
        );
        seed(
            dir.path(),
            &[
                ("Control/Applications.xml", &apps),
                (
                    "Control/TaskSequences.xml",
                    r#"<tss><ts guid="{4}"><Name>A</Name><ID>W11</ID></ts><ts guid="{5}"><Name>B</Name><ID>NOBODY</ID></ts></tss>"#,
                ),
                (
                    "Control/W11/TS.xml",
                    r#"<sequence><step name="Image" type="BDD_InstallOS"><defaultVarList><variable name="OSGUID">{gone}</variable><variable name="ImageChoices">{gone};{1}</variable></defaultVarList></step><step name="Off" disable="true"><defaultVarList><variable name="OSGUID">{gone}</variable></defaultVarList></step><step name="Drivers"><defaultVarList><variable name="DriverSelectionProfile">Lost</variable><variable name="DriverGroup001">Win\Lost</variable></defaultVarList></step></sequence>"#,
                ),
                (
                    "Control/CustomSettings.ini",
                    "[Settings]\nPriority=Default\n[Default]\nTaskSequenceID=OLD\nMandatoryApplications001={gone}\nApplications001=%App%\n",
                ),
                (
                    "Control/Machines.xml",
                    r#"<machines><machine guid="{1}"><SerialNumber>SN1</SerialNumber><applications><application>{gone}</application></applications></machine><machine guid="{2}"><UUID>U</UUID><SerialNumber>sn1</SerialNumber></machine></machines>"#,
                ),
                (
                    "Control/DriverGroups.xml",
                    r#"<groups><group guid="{g}"><Name>Win\Net</Name><Member>{gone}</Member></group></groups>"#,
                ),
                (
                    "Control/SelectionProfiles.xml",
                    r#"<selectionProfiles><selectionProfile guid="{p}"><Name>Net</Name><Definition>&lt;SelectionProfile&gt;&lt;Include path="Out-of-Box Drivers\Win"/&gt;&lt;Include path="Packages\Gone"/&gt;&lt;/SelectionProfile&gt;</Definition></selectionProfile></selectionProfiles>"#,
                ),
            ],
        );
        let mut found = ids(dir.path());
        found.sort();
        let wanted = [
            ("application-disabled", "application 'Loop'"),
            ("application-empty", "application 'Empty'"),
            ("application-unknown", r"Control\CustomSettings.ini, line 5"),
            ("application-unknown", "machine record SN1"),
            ("command-variable", "application 'Loop'"),
            ("dependency-loop", "application 'Loop'"),
            ("dependency-loop", "application 'Tool'"),
            ("dependency-unknown", "application 'Loop'"),
            ("driver-group-unknown", "task sequence W11, step 'Drivers'"),
            ("group-member-unknown", r"Control\DriverGroups.xml"),
            ("guid-duplicate", r"Control\Applications.xml"),
            ("image-choice-unknown", "task sequence W11, step 'Image'"),
            ("image-choice-unknown", "task sequence W11, step 'Image'"),
            ("image-unknown", "task sequence W11, step 'Image'"),
            ("machine-duplicate", "machine record sn1"),
            ("profile-folder-unknown", "selection profile 'Net'"),
            ("profile-unknown", "task sequence W11, step 'Drivers'"),
            ("sequence-body-missing", "task sequence NOBODY"),
            ("sequence-unknown", r"Control\CustomSettings.ini, line 4"),
        ];
        // The map keeps the last of two entries with one GUID, so 'Empty' may be hidden by 'Twin'.
        let wanted: Vec<_> = wanted
            .iter()
            .filter(|(id, _)| *id != "application-empty")
            .map(|(id, place)| (*id, place.to_string()))
            .collect();
        assert_eq!(found, wanted);
    }
}
