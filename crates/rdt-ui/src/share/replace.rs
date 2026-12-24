//! Mark an application as replaced by another one and, on request, change every place that names it.
//!
//! The mark is `<ReplacedBy>` in the entry of the old application. The engine follows it when it meets an
//! old reference, so the old entry stays in the catalog.

use std::collections::{HashMap, HashSet};

use super::*;

/// What [`Share::replace_application`] changed besides the mark.
#[derive(Debug, Default, PartialEq, serde::Serialize)]
pub struct Replaced {
    pub sequences: Vec<String>,
    /// Names of the profiles and applications that listed it.
    pub profiles: Vec<String>,
    pub machines: usize,
    /// Lines in CustomSettings.ini.
    pub rules: usize,
}

/// The old application and the one that takes its place in every list.
struct Swap {
    old: String,
    old_name: String,
    new: String,
    new_name: String,
}

impl Swap {
    fn is_old(&self, guid: &str) -> bool {
        guid_key(guid) == self.old
    }

    /// The list with the new application in the place of the old one, or `None` without the old one.
    /// It is not listed twice.
    fn list(&self, items: &[String]) -> Option<Vec<String>> {
        items.iter().any(|item| self.is_old(item)).then(|| {
            let mut out: Vec<String> = Vec::new();
            for item in items {
                let next = if self.is_old(item) { &self.new } else { item };
                if !out.iter().any(|known| guid_key(known) == guid_key(next)) {
                    out.push(next.clone());
                }
            }
            out
        })
    }

    /// The same for a list in one text, such as `{A},{B}`.
    fn text(&self, text: &str) -> Option<String> {
        let separator = if text.contains(';') && !text.contains(',') {
            ";"
        } else {
            ","
        };
        let items: Vec<String> = text.split([',', ';']).map(|item| item.trim().to_string()).collect();
        Some(self.list(&items)?.join(separator))
    }

    fn elements(&self, element: &mut Element) -> bool {
        let mut changed = false;
        if element.name == "step" && element.attr("name") == Some(&format!("Install {}", self.old_name)) {
            let installs = element
                .child("defaultVarList")
                .into_iter()
                .flat_map(|list| list.children_named("variable"))
                .any(|v| {
                    v.attr("name")
                        .is_some_and(|n| n.eq_ignore_ascii_case("ApplicationGUID"))
                        && self.is_old(&v.text())
                });
            if installs {
                element.set_attr("name", &format!("Install {}", self.new_name));
                changed = true;
            }
        }
        for node in &mut element.children {
            match node {
                Node::Text(text) => {
                    if let Some(next) = self.text(text) {
                        *text = next;
                        changed = true;
                    }
                }
                Node::Element(child) => changed |= self.elements(child),
                Node::Markup(_) => {}
            }
        }
        changed
    }

    /// The rules with the new application, and how many lines changed. Comments and order stay.
    fn rules(&self, text: &str) -> (String, usize) {
        let mut count = 0;
        let mut out = String::with_capacity(text.len());
        for line in text.split_inclusive('\n') {
            let body = line.trim_end_matches(['\r', '\n']);
            let next = match body.split_once('=') {
                Some((key, value)) if !key.trim_start().starts_with([';', '#', '[']) => {
                    self.text(value).map(|value| format!("{key}={value}"))
                }
                _ => None,
            };
            match next {
                Some(next) => {
                    count += 1;
                    out.push_str(&next);
                    out.push_str(&line[body.len()..]);
                }
                None => out.push_str(line),
            }
        }
        (out, count)
    }
}

impl Share {
    /// Mark `guid` as replaced by `by`; an empty `by` takes the mark back. All files change in one transaction.
    pub(crate) fn replace_application(
        &self,
        guid: &str,
        by: &str,
        references: bool,
        uninstall: bool,
    ) -> Result<Replaced> {
        let mut doc = self.load_doc("Applications.xml", "applications")?;
        // Name, GUID as written and successor of every application.
        let known: HashMap<String, (String, String, String)> = doc
            .children_named("application")
            .map(|a| {
                let own = a.attr("guid").unwrap_or_default().to_string();
                (guid_key(&own), (a.child_text("Name"), own, a.child_text("ReplacedBy")))
            })
            .collect();
        let old = guid_key(guid);
        let missing = |guid: &str| Error::NotFound(format!("application {guid} not found"));
        let (old_name, _, _) = known.get(&old).ok_or_else(|| missing(guid))?;
        let mut target = String::new();
        if !by.trim().is_empty() {
            // The last one of a chain is what a PC installs in the end.
            let mut seen = HashSet::from([old.clone()]);
            let mut next = guid_key(by);
            if !known.contains_key(&next) {
                return Err(missing(by));
            }
            while known.contains_key(&next) {
                if !seen.insert(next.clone()) {
                    return Err(Error::Invalid(
                        "an application cannot be replaced by itself, also not by way of another one".into(),
                    ));
                }
                target = next.clone();
                next = guid_key(&known[&next].2);
            }
        }

        let mut done = Replaced::default();
        let mut files: Vec<(PathBuf, String)> = Vec::new();
        if references && !target.is_empty() {
            let (new_name, new, _) = &known[&target];
            let swap = Swap {
                old: old.clone(),
                old_name: old_name.clone(),
                new: new.clone(),
                new_name: new_name.clone(),
            };
            self.swap_in_sequences(&swap, &mut done, &mut files)?;
            let mut machines = self.load_doc(MACHINES, "machines")?;
            done.machines = swap_in_machines(&swap, &mut machines);
            if done.machines > 0 {
                files.push((self.control_path(MACHINES), machines.write()));
            }
            let (rules, count) = swap.rules(&self.settings(SettingFile::CustomSettings)?);
            done.rules = count;
            if count > 0 {
                files.push((self.control_path(SettingFile::CustomSettings.name()), rules));
            }
            swap_in_dependencies(&swap, &mut doc, &mut done);
        }

        for node in &mut doc.children {
            let Node::Element(e) = node else { continue };
            if e.name != "application" || guid_key(e.attr("guid").unwrap_or_default()) != old {
                continue;
            }
            e.children.retain(
                |n| !matches!(n, Node::Element(c) if matches!(c.name.as_str(), "ReplacedBy" | "UninstallReplaced")),
            );
            if !target.is_empty() {
                push_child(e, "ReplacedBy", &known[&guid_key(by)].1);
                if uninstall {
                    push_child(e, "UninstallReplaced", bool_text(true));
                }
            }
        }
        if needs_itself(&doc, &target) {
            let (new, old) = (&known[&target].0, old_name);
            return Err(Error::Conflict(format!(
                "{new} needs {old}, directly or by way of another application: change that prerequisite first"
            )));
        }
        crate::xml::validate_element(&doc).map_err(Error::Invalid)?;
        files.push((self.control_path("Applications.xml"), doc.write()));
        let changes: Vec<_> = files
            .iter()
            .map(|(path, text)| (path.as_path(), Some(text.as_bytes())))
            .collect();
        self.write_control(&changes)?;
        Ok(done)
    }

    fn swap_in_sequences(&self, swap: &Swap, done: &mut Replaced, files: &mut Vec<(PathBuf, String)>) -> Result<()> {
        for entry in self.load_doc(TS_INDEX, "taskSequences")?.children_named("ts") {
            let id = entry.child_text("ID");
            let existing = match self.task_sequence(&id) {
                Ok(existing) if existing.summary.exists => existing,
                Ok(_) => continue,
                Err(error) => return Err(error),
            };
            let raw = || -> Result<Option<String>> {
                let mut doc = crate::xml::parse(&existing.xml).map_err(|e| Error::Xml(format!("{id}: {e}")))?;
                Ok(swap.elements(&mut doc).then(|| doc.write()))
            };
            let changed = match existing.request.clone() {
                // A guided sequence is built again, or the builder could not read it any more. One whose
                // image is gone cannot be built: it changes as text, like an imported one.
                Some(mut request) => match swap.list(&request.applications) {
                    Some(applications) => {
                        request.applications = applications;
                        self.sequence_xml(&existing.summary.id, &request)
                            .map(Some)
                            .or_else(|_| raw())?
                    }
                    None => None,
                },
                None => raw()?,
            };
            if let Some(xml) = changed {
                files.push((self.ts_body_path(&existing.summary.id)?, xml));
                done.sequences.push(existing.summary.id);
            }
        }
        Ok(())
    }
}

fn swap_in_machines(swap: &Swap, doc: &mut Element) -> usize {
    let mut count = 0;
    for node in &mut doc.children {
        let Node::Element(machine) = node else { continue };
        let mut changed = false;
        for child in &mut machine.children {
            let Node::Element(list) = child else { continue };
            match list.name.as_str() {
                "applications" => {
                    let items: Vec<String> = list.children_named("application").map(Element::text).collect();
                    if let Some(items) = swap.list(&items) {
                        list.set_child_list("application", &items);
                        changed = true;
                    }
                }
                "variables" => changed |= swap.elements(list),
                _ => {}
            }
        }
        count += usize::from(changed);
    }
    count
}

fn swap_in_dependencies(swap: &Swap, doc: &mut Element, done: &mut Replaced) {
    for node in &mut doc.children {
        let Node::Element(app) = node else { continue };
        let key = guid_key(app.attr("guid").unwrap_or_default());
        if key == swap.old {
            continue;
        }
        let items: Vec<String> = app.children_named("Dependency").map(Element::text).collect();
        if let Some(next) = swap.list(&items) {
            // The new version does not need itself.
            let items: Vec<String> = next.into_iter().filter(|item| guid_key(item) != key).collect();
            app.set_child_list("Dependency", &items);
            done.profiles.push(app.child_text("Name"));
        }
    }
}

/// Whether an application needs itself once every replaced application gives way to its newest version.
pub(super) fn needs_itself(doc: &Element, guid: &str) -> bool {
    let apps: HashMap<String, &Element> = doc
        .children_named("application")
        .map(|app| (guid_key(app.attr("guid").unwrap_or_default()), app))
        .collect();
    let newest = |mut key: String| {
        let mut seen = HashSet::new();
        while let Some(app) = apps.get(&key).filter(|_| seen.insert(key.clone())) {
            let next = guid_key(&app.child_text("ReplacedBy"));
            if !apps.contains_key(&next) {
                break;
            }
            key = next;
        }
        key
    };
    let own = guid_key(guid);
    let mut pending = vec![own.clone()];
    let mut seen = HashSet::new();
    while let Some(app) = pending.pop().and_then(|key| apps.get(&key)) {
        for need in app.children_named("Dependency") {
            let key = newest(guid_key(&need.text()));
            if key == own {
                return true;
            }
            if seen.insert(key.clone()) {
                pending.push(key);
            }
        }
    }
    false
}

#[cfg(test)]
mod tests {
    use super::*;

    const OLD: &str = "{11111111-1111-1111-1111-111111111111}";
    const NEW: &str = "{22222222-2222-2222-2222-222222222222}";
    const OTHER: &str = "{33333333-3333-3333-3333-333333333333}";

    fn share(apps: &str) -> (tempfile::TempDir, Share) {
        let dir = tempfile::tempdir().unwrap();
        fs::create_dir_all(dir.path().join("Control/RAW")).unwrap();
        fs::write(
            dir.path().join("Control/Applications.xml"),
            format!("<applications>{apps}</applications>"),
        )
        .unwrap();
        let share = Share::new(dir.path()).unwrap();
        (dir, share)
    }

    fn app(guid: &str, name: &str, more: &str) -> String {
        format!("<application guid=\"{guid}\"><Name>{name}</Name><ShortName>{name}</ShortName><CommandLine>x</CommandLine>{more}</application>")
    }

    #[test]
    fn every_reference_changes_in_one_go() {
        let bundle = format!("<Dependency>{OLD}</Dependency><Dependency>{NEW}</Dependency>");
        let (dir, share) = share(
            &(app(OLD, "Tool 1", "")
                + &app(NEW, "Tool 2", &format!("<Dependency>{OLD}</Dependency>"))
                + &app(OTHER, "Office PC", &bundle)),
        );
        let control = dir.path().join("Control");
        fs::write(
            control.join("TaskSequences.xml"),
            "<tss><ts guid=\"{A}\"><ID>RAW</ID><Name>Raw</Name></ts></tss>",
        )
        .unwrap();
        let bare = OLD.trim_matches(['{', '}']).to_lowercase();
        fs::write(
            control.join("RAW/TS.xml"),
            format!("<sequence version=\"3.00\" name=\"Raw\"><!-- keep --><step type=\"BDD_InstallApplication\" name=\"Install Tool 1\"><defaultVarList><variable name=\"ApplicationGUID\">{OLD}</variable></defaultVarList><action>x</action></step><step name=\"Set\"><defaultVarList><variable name=\"VariableValue\">{bare},{OTHER}</variable></defaultVarList><action>y</action></step></sequence>"),
        )
        .unwrap();
        fs::write(
            control.join("Machines.xml"),
            format!("<machines><machine guid=\"{{M}}\"><variables><variable name=\"MandatoryApplications001\">{OLD}</variable></variables><applications><application>{OLD}</application><application>{NEW}</application></applications></machine><machine guid=\"{{N}}\"><applications/></machine></machines>"),
        )
        .unwrap();
        let rules = format!("[Default]\r\n;Applications001={OLD}\r\nApplications001={OLD}\r\nOther=1\r\n");
        fs::write(control.join("CustomSettings.ini"), &rules).unwrap();

        let done = share.replace_application(OLD, NEW, true, true).unwrap();
        assert_eq!(
            done,
            Replaced {
                sequences: vec!["RAW".into()],
                profiles: vec!["Tool 2".into(), "Office PC".into()],
                machines: 1,
                rules: 1
            }
        );
        let xml = fs::read_to_string(control.join("RAW/TS.xml")).unwrap();
        assert!(
            xml.contains("Install Tool 2") && xml.contains(&format!("{NEW},{OTHER}")) && xml.contains("<!-- keep -->"),
            "{xml}"
        );
        assert!(!xml.to_lowercase().contains(&bare));
        let machines = share.machines().unwrap();
        assert_eq!(
            (
                machines[0].applications.as_slice(),
                machines[0].variables[0].value.as_str()
            ),
            (&[NEW.to_string()][..], NEW)
        );
        let text = fs::read_to_string(control.join("CustomSettings.ini")).unwrap();
        assert_eq!(
            text,
            rules.replacen(
                &format!("\r\nApplications001={OLD}"),
                &format!("\r\nApplications001={NEW}"),
                1
            )
        );
        let apps = share.applications().unwrap();
        assert_eq!((apps[0].replaced_by.as_str(), apps[0].uninstall_replaced), (NEW, true));
        assert!(
            apps[1].dependencies.is_empty(),
            "the new version does not need the old one"
        );
        assert_eq!(apps[2].dependencies, [NEW], "listed once");

        assert_eq!(
            share.replace_application(OLD, "", true, true).unwrap(),
            Replaced::default()
        );
        assert!(share.applications().unwrap()[0].replaced_by.is_empty());
    }

    #[test]
    fn circles_and_unknown_applications_are_refused() {
        let (_dir, share) = share(
            &(app(OLD, "A", "")
                + &app(NEW, "B", &format!("<Dependency>{OTHER}</Dependency>"))
                + &app(OTHER, "C", &format!("<Dependency>{OLD}</Dependency>"))),
        );
        assert!(share.replace_application(OLD, OLD, false, false).is_err());
        assert!(share.replace_application(OLD, "{9}", false, false).is_err());
        assert!(share.replace_application("{9}", OLD, false, false).is_err());
        // B needs C, and C needs A: with B in the place of A, B would need itself.
        assert!(matches!(
            share.replace_application(OLD, NEW, true, false),
            Err(Error::Conflict(_))
        ));
        // The same without changing the places that name it.
        assert!(matches!(
            share.replace_application(OLD, NEW, false, false),
            Err(Error::Conflict(_))
        ));
        let needs = |share: &Share, guid: &str, needs: &[&str]| {
            let input = serde_json::json!({ "name": "X", "commandLine": "x", "dependencies": needs });
            share.update_application(guid, &serde_json::from_value(input).unwrap())
        };
        needs(&share, OTHER, &[]).unwrap();
        share.replace_application(OLD, NEW, false, false).unwrap();
        for (guid, wanted) in [(OTHER, OLD), (NEW, OLD)] {
            let refused = needs(&share, guid, &[wanted]).unwrap_err().to_string();
            assert!(refused.contains("replaced"), "{refused}");
        }
        assert!(
            share.replace_application(NEW, OLD, false, false).is_err(),
            "a circle of replacements"
        );
        // The mark goes with the application it names.
        share.remove_applications(&[NEW.into()], true).unwrap();
        assert!(share.applications().unwrap()[0].replaced_by.is_empty());
    }

    #[test]
    fn a_chain_ends_at_the_newest() {
        let (dir, share) = share(&(app(OLD, "A", "") + &app(NEW, "B", "") + &app(OTHER, "C", "")));
        share.replace_application(NEW, OTHER, false, false).unwrap();
        fs::write(
            dir.path().join("Control/CustomSettings.ini"),
            format!("[Default]\nApplications1={OLD};{OTHER}\n"),
        )
        .unwrap();
        assert_eq!(share.replace_application(OLD, NEW, true, false).unwrap().rules, 1);
        let text = fs::read_to_string(dir.path().join("Control/CustomSettings.ini")).unwrap();
        assert_eq!(text, format!("[Default]\nApplications1={OTHER}\n"));
        assert_eq!(share.applications().unwrap()[0].replaced_by, NEW);
    }
}
