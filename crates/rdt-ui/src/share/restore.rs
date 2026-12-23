//! Refuse an undo that would leave a task sequence or machine pointing at nothing: an application
//! or image can be used, or deleted, after the change that is taken back.

use std::collections::HashSet;

use super::*;

/// What a file will hold once the undo went through; `None` removes it.
type Files<'a> = [(&'a Path, Option<&'a [u8]>)];

impl Share {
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

    /// Every GUID a sequence or machine names that no application or image has, with `files` in place.
    fn dangling(&self, files: &Files) -> Result<HashSet<String>> {
        let text = |path: &Path| match files.iter().find(|(changed, _)| *changed == path) {
            Some((_, None)) => Ok(None),
            Some((_, Some(bytes))) => Ok(Some(decode(path, bytes.to_vec())?)),
            None => match read_text(path) {
                Err(Error::Io(e)) if e.kind() == io::ErrorKind::NotFound => Ok(None),
                result => result.map(Some),
            },
        };
        let mut known = HashSet::new();
        for file in ["Applications.xml", "OperatingSystems.xml"] {
            if let Some(xml) = text(&self.control_path(file))? {
                let doc = crate::xml::parse(&xml).map_err(|e| Error::Xml(format!("Control/{file}: {e}")))?;
                known.extend(doc.children.iter().filter_map(|node| match node {
                    Node::Element(e) => e.attr("guid").map(guid_key),
                    _ => None,
                }));
            }
        }
        let mut users = vec![self.control_path(MACHINES)];
        if let Some(xml) = text(&self.control_path(TS_INDEX))? {
            let index = crate::xml::parse(&xml).map_err(|e| Error::Xml(format!("Control/{TS_INDEX}: {e}")))?;
            for entry in index.children_named("ts") {
                users.push(self.ts_body_path(&entry.child_text("ID"))?);
            }
        }
        let mut named = HashSet::new();
        for path in users {
            if let Some(xml) = text(&path)? {
                let doc = crate::xml::parse(&xml).map_err(|e| Error::Xml(format!("{}: {e}", path.display())))?;
                collect(&doc, &mut named);
            }
        }
        named.retain(|guid| !known.contains(guid));
        Ok(named)
    }
}

fn collect(element: &Element, named: &mut HashSet<String>) {
    let text = element.text();
    let parts = text.split([',', ';']).map(guid_key);
    named.extend(parts.filter(|part| Uuid::try_parse(part).is_ok()));
    for node in &element.children {
        if let Node::Element(child) = node {
            collect(child, named);
        }
    }
}
