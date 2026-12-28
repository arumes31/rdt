//! Remove applications from the catalog, on request together with every place that still uses them.

use std::collections::HashSet;

use super::*;
use crate::ts;

/// What [`Share::remove_applications`] changed besides the catalog.
#[derive(Debug, Default, serde::Serialize)]
pub struct Removed {
    pub sequences: Vec<String>,
    pub machines: usize,
}

impl Share {
    /// Without `detach`, an application that a task sequence or machine still names is refused, as
    /// `delete_application` does. All files change in one transaction.
    pub(crate) fn remove_applications(&self, guids: &[String], detach: bool) -> Result<Removed> {
        let mut doc = self.load_doc("Applications.xml", "applications")?;
        let keys: HashSet<String> = guids.iter().map(|g| guid_key(g)).collect();
        let is_target = |e: &Element| keys.contains(&guid_key(e.attr("guid").unwrap_or_default()));
        for guid in guids {
            let known = doc
                .children_named("application")
                .any(|a| guid_key(a.attr("guid").unwrap_or_default()) == guid_key(guid));
            if !known {
                return Err(Error::NotFound(format!("application {guid} not found")));
            }
        }
        if keys.is_empty() {
            return Err(Error::Invalid("select at least one application".into()));
        }
        // Which PCs a rule is for is the author's own logic, and a mandatory application that is gone stops them all.
        let rules = rules_naming(&self.settings(SettingFile::CustomSettings)?, &keys);
        if !rules.is_empty() {
            return Err(Error::Conflict(format!(
                "CustomSettings.ini names the application in line {}: change the rules first",
                rules.join(", ")
            )));
        }

        let mut removed = Removed::default();
        let mut files: Vec<(PathBuf, String)> = Vec::new();
        if detach {
            for (id, path, xml) in self.sequences_without(&keys)? {
                removed.sequences.push(id);
                files.push((path, xml));
            }
            if let Some((count, xml)) = self.machines_without(&keys)? {
                removed.machines = count;
                files.push((self.control_path(MACHINES), xml));
            }
        } else {
            self.ensure_unreferenced(guids, true)?;
        }

        let group_file = "ApplicationGroups.xml";
        let mut groups = self.load_doc(group_file, "groups")?;
        let mut changed_groups = false;
        for group in &mut groups.children {
            let Node::Element(group) = group else { continue };
            if !group.name.eq_ignore_ascii_case("group") {
                continue;
            }
            let before = group.children.len();
            group.children.retain(|node| {
                !matches!(node, Node::Element(member)
                    if member.name.eq_ignore_ascii_case("member") && keys.contains(&guid_key(&member.text())))
            });
            changed_groups |= group.children.len() != before;
        }
        if changed_groups {
            crate::xml::validate_element(&groups).map_err(Error::Invalid)?;
            files.push((self.control_path(group_file), groups.write()));
        }

        doc.children
            .retain(|node| !matches!(node, Node::Element(e) if e.name == "application" && is_target(e)));
        drop_dependencies(&mut doc, &keys);
        crate::xml::validate_element(&doc).map_err(Error::Invalid)?;
        // The catalog last: until it is written, nothing points at an application that is gone.
        files.push((self.control_path("Applications.xml"), doc.write()));
        let changes: Vec<_> = files
            .iter()
            .map(|(path, xml)| (path.as_path(), Some(xml.as_bytes())))
            .collect();
        self.write_control(&changes)?;
        Ok(removed)
    }

    /// `(id, path, new body)` of every sequence that installs one of `keys`.
    fn sequences_without(&self, keys: &HashSet<String>) -> Result<Vec<(String, PathBuf, String)>> {
        let mut out = Vec::new();
        for entry in self.load_doc(TS_INDEX, "taskSequences")?.children_named("ts") {
            let id = entry.child_text("ID");
            let path = self.ts_body_path(&id)?;
            let xml = match read_text(&path) {
                Ok(xml) => xml,
                Err(Error::Io(e)) if e.kind() == io::ErrorKind::NotFound => continue,
                Err(e) => return Err(e),
            };
            if !mentions(&xml, keys).map_err(|e| Error::Xml(format!("{id}: {e}")))? {
                continue;
            }
            let without = strip_steps(&xml, keys).map_err(|e| Error::Xml(format!("{id}: {e}")))?;
            // A variable such as Applications001 is the author's own logic: leave it to them.
            if mentions(&without, keys).map_err(Error::Xml)? {
                return Err(Error::Conflict(format!(
                    "task sequence {id} names the application outside an install step; edit its XML first"
                )));
            }
            out.push((id, path, without));
        }
        Ok(out)
    }

    fn machines_without(&self, keys: &HashSet<String>) -> Result<Option<(usize, String)>> {
        let mut doc = self.load_doc(MACHINES, "machines")?;
        let mut count = 0;
        for node in &mut doc.children {
            let Node::Element(machine) = node else { continue };
            for child in &mut machine.children {
                let Node::Element(list) = child else { continue };
                match list.name.as_str() {
                    "applications" => {
                        let before = list.children.len();
                        list.children
                            .retain(|n| !matches!(n, Node::Element(e) if keys.contains(&guid_key(&e.text()))));
                        count += usize::from(list.children.len() != before);
                    }
                    "variables" if list.children_named("variable").any(|v| names_any(&v.text(), keys)) => {
                        return Err(Error::Conflict(format!(
                            "machine {} names the application in a variable; edit that record first",
                            machine.attr("guid").unwrap_or_default()
                        )));
                    }
                    _ => {}
                }
            }
        }
        Ok((count > 0).then(|| (count, doc.write())))
    }
}

/// Profiles, prerequisites and replaced applications must not keep pointing at an application that is gone.
pub(super) fn drop_dependencies(doc: &mut Element, keys: &HashSet<String>) {
    for node in &mut doc.children {
        let Node::Element(other) = node else { continue };
        let all: Vec<String> = other.children_named("Dependency").map(Element::text).collect();
        let kept: Vec<String> = all.iter().filter(|d| !keys.contains(&guid_key(d))).cloned().collect();
        if kept.len() != all.len() {
            other.set_child_list("Dependency", &kept);
        }
        if keys.contains(&guid_key(&other.child_text("ReplacedBy"))) {
            other.children.retain(
                |n| !matches!(n, Node::Element(e) if matches!(e.name.as_str(), "ReplacedBy" | "UninstallReplaced")),
            );
        }
    }
}

pub(super) fn names_any(text: &str, keys: &HashSet<String>) -> bool {
    text.split([',', ';']).any(|part| keys.contains(&guid_key(part)))
}

/// Numbers of the lines, in any section, that set one of `keys` for a PC.
fn rules_naming(rules: &str, keys: &HashSet<String>) -> Vec<String> {
    let names = |line: &str| {
        line.split_once('=').is_some_and(|(name, value)| {
            let name = name.trim().to_ascii_lowercase();
            !name.starts_with([';', '#', '[']) && name.contains("application") && names_any(value, keys)
        })
    };
    let lines = rules.lines().enumerate().filter(|(_, line)| names(line));
    lines.map(|(at, _)| (at + 1).to_string()).collect()
}

pub(super) fn mentions(xml: &str, keys: &HashSet<String>) -> std::result::Result<bool, String> {
    let options = roxmltree::ParsingOptions {
        allow_dtd: true,
        ..Default::default()
    };
    let doc = roxmltree::Document::parse_with_options(xml, options).map_err(|e| e.to_string())?;
    let found = doc
        .descendants()
        .filter(|n| n.is_element())
        .any(|n| n.text().is_some_and(|text| names_any(text, keys)));
    Ok(found)
}

fn strip_steps(xml: &str, keys: &HashSet<String>) -> std::result::Result<String, String> {
    if let Ok(mut sequence) = rdt_core::ts::parse(xml) {
        // Only a body this writer reproduces may go through it: that keeps guided sequences guided
        // and everything the model does not know in imported ones.
        if xml.trim() == rdt_core::ts::write(&sequence).trim() {
            ts::remove_applications(&mut sequence.nodes, keys);
            return Ok(rdt_core::ts::write(&sequence));
        }
    }
    let mut doc = crate::xml::parse(xml)?;
    strip_elements(&mut doc, keys);
    Ok(doc.write())
}

fn strip_elements(parent: &mut Element, keys: &HashSet<String>) {
    parent.children.retain_mut(|node| {
        let Node::Element(e) = node else { return true };
        if e.name == "step" && e.attr("type") == Some("BDD_InstallApplication") {
            let installs = e
                .child("defaultVarList")
                .into_iter()
                .flat_map(|list| list.children_named("variable"))
                .filter(|v| {
                    v.attr("name")
                        .is_some_and(|n| n.eq_ignore_ascii_case("ApplicationGUID"))
                })
                .any(|v| keys.contains(&guid_key(&v.text())));
            return !installs;
        }
        strip_elements(e, keys);
        true
    });
}
