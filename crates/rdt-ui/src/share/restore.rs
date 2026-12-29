//! Refuse an undo that would leave a task sequence or machine pointing at nothing: an application
//! or image can be used, or deleted, after the change that is taken back.

use std::collections::HashSet;

use super::*;

/// What a file will hold once the undo went through; `None` removes it.
type Files<'a> = [(&'a Path, Option<&'a [u8]>)];

impl Share {
    /// Refuse a body that names an application or image which is not in the catalog, unless it did before.
    pub(crate) fn check_sequence(&self, id: &str, xml: &str) -> Result<()> {
        self.check_restore(&[(&self.ts_body_path(id)?, Some(xml.as_bytes()))])
    }

    /// Put files back as an undo or a version of the history has them, unless that would leave a
    /// sequence or machine pointing at nothing. Call it under the write lock.
    pub(crate) fn put_back(&self, back: &Files) -> Result<()> {
        self.check_restore(back)?;
        self.write_control(back)?;
        // The folder of a task sequence that is gone goes too; remove_dir leaves one that holds files.
        let control = self.root.join("Control");
        for (path, _) in back.iter().filter(|(_, bytes)| bytes.is_none()) {
            for dir in path.ancestors().skip(1).take_while(|dir| *dir != control) {
                if fs::remove_dir(dir).is_err() {
                    break;
                }
            }
        }
        Ok(())
    }

    /// Call it under the write lock, so nothing changes between the check and the write.
    pub(crate) fn check_restore(&self, back: &Files) -> Result<()> {
        // What dangles already is not the fault of this undo.
        let now = self.dangling(&[])?;
        let mut added: Vec<String> = self.dangling(back)?.difference(&now).cloned().collect();
        added.sort();
        if added.is_empty() {
            return Ok(());
        }
        Err(Error::Conflict(format!(
            "a task sequence or machine would then use an application or image that is not in the catalog: {{{}}}",
            added.join("}, {")
        )))
    }

    /// Every application or image that a sequence or machine names and no catalog has, with `files`
    /// in place. A file that cannot be read as XML names nothing: it must not block the undo of another one.
    fn dangling(&self, files: &Files) -> Result<HashSet<String>> {
        let load = |path: &Path| -> Result<Option<Element>> {
            let text = match files.iter().find(|(changed, _)| *changed == path) {
                Some((_, None)) => return Ok(None),
                Some((_, Some(bytes))) => decode(path, bytes.to_vec()),
                None => read_text(path),
            };
            match text {
                Ok(text) => Ok(crate::xml::parse(&text).ok()),
                Err(Error::Io(e)) if matches!(e.kind(), io::ErrorKind::NotFound | io::ErrorKind::InvalidData) => {
                    Ok(None)
                }
                Err(error) => Err(error),
            }
        };
        let mut known = HashSet::new();
        for file in ["Applications.xml", "OperatingSystems.xml"] {
            let doc = load(&self.control_path(file))?;
            known.extend(doc.iter().flat_map(|doc| &doc.children).filter_map(|node| match node {
                Node::Element(e) => e.attr("guid").map(guid_key),
                _ => None,
            }));
        }
        let mut users = vec![self.control_path(MACHINES)];
        if let Some(index) = load(&self.control_path(TS_INDEX))? {
            let ids = index.children_named("ts").map(|entry| entry.child_text("ID"));
            users.extend(ids.filter_map(|id| self.ts_body_path(&id).ok()));
        }
        let mut named = HashSet::new();
        for path in users {
            if let Some(doc) = load(&path)? {
                collect(&doc, &mut named);
            }
        }
        named.retain(|guid| !known.contains(guid));
        Ok(named)
    }
}

/// Only where a reference can be: a machine also has a hardware UUID, and variables of its own.
fn collect(element: &Element, named: &mut HashSet<String>) {
    let holds = |variable: &str| {
        let variable = variable.trim().to_ascii_lowercase();
        matches!(variable.as_str(), "osguid" | "imagechoices") || variable.contains("application")
    };
    let name = |e: &Element| e.attr("name").unwrap_or_default().to_ascii_lowercase();
    // A "Set Task Sequence Variable" step has the name and the value in two elements.
    let sets = element
        .children_named("variable")
        .any(|e| name(e) == "variablename" && holds(&e.text()));
    for node in &element.children {
        let Node::Element(child) = node else { continue };
        let variable = name(child);
        if child.name == "application"
            || (child.name == "variable" && (holds(&variable) || (sets && variable == "variablevalue")))
        {
            let text = child.text();
            let parts = text.split([',', ';']).map(guid_key);
            named.extend(parts.filter(|part| Uuid::try_parse(part).is_ok()));
        }
        collect(child, named);
    }
}
