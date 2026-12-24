//! A copy of a task sequence under a new ID: its body, the answer file and everything else in its
//! Control folder, and its catalog entry with the settings of the original.

use super::*;

/// A Control folder holds small text files. More than this is something else, put there by hand.
const MAX_COPY: usize = 32 * 1024 * 1024;

impl Share {
    pub(crate) fn duplicate_task_sequence(&self, source: &str, id: &str, name: &str) -> Result<TaskSequenceDetail> {
        let name = require_text(name, "task sequence name")?;
        crate::xml::reject_control_chars(&name).map_err(Error::Invalid)?;
        let mut doc = self.load_doc(TS_INDEX, "taskSequences")?;
        let mut entry = Self::find_ts(&doc, source)
            .ok_or_else(|| Error::NotFound(format!("task sequence {source} not found")))?
            .clone();
        let old = entry.child_text("ID");
        let id = if id.trim().is_empty() {
            self.auto_ts_id(&doc, &name)
        } else {
            validate_component(id)?
        };
        if Self::find_ts(&doc, &id).is_some() {
            return Err(Error::Conflict(format!(
                "a task sequence with ID '{id}' already exists"
            )));
        }
        let folder = self.root.join("Control").join(&id);
        // Also a file or folder that is no sequence: the copy must not mix with it.
        if folder.try_exists()? {
            return Err(Error::Conflict(format!("Control/{id} already exists")));
        }

        let body = self.ts_body_path(&old)?;
        let xml = match read_text(&body) {
            Err(Error::Io(e)) if e.kind() == io::ErrorKind::NotFound => {
                return Err(Error::NotFound(format!("Control/{old}/{TS_BODY} is missing")))
            }
            text => text?,
        };
        let xml = renamed(&xml, &name, &old, &id).map_err(|e| Error::Xml(format!("{old}: {e}")))?;

        let mut files: Vec<(PathBuf, Vec<u8>)> = vec![(folder.join(TS_BODY), xml.into_bytes())];
        let mut left = MAX_COPY;
        let from = body.parent().expect("the body has a folder");
        copy_folder(from, &folder, &mut files, &mut left)?;
        // The files of a share that keeps its passwords on the server have empty places. Filled here, the
        // write below stores the same passwords for the copy.
        if let Some(store) = self.store()? {
            for (path, bytes) in &mut files {
                let Ok(rest) = path.strip_prefix(&folder) else { continue };
                let source = format!("Control/{old}/{}", rest.to_string_lossy().replace('\\', "/"));
                *bytes = store.fill(&source, std::mem::take(bytes))?;
            }
        }

        entry.set_attr("guid", &new_guid());
        entry.set_child_text("Name", &name);
        entry.set_child_text("ID", &id);
        // Who gets the copy is a new decision.
        site_release::set(&mut entry, &Default::default());
        doc.children.push(Node::Element(entry));
        crate::xml::validate_element(&doc).map_err(Error::Invalid)?;
        // The catalog last: until it is written, nothing names the new folder.
        files.push((self.control_path(TS_INDEX), doc.write().into_bytes()));
        let changes: Vec<_> = files
            .iter()
            .map(|(path, bytes)| (path.as_path(), Some(bytes.as_slice())))
            .collect();
        self.write_control(&changes)?;
        self.task_sequence(&id)
    }
}

/// Everything in `from` but its TS.xml. Links are left out: they could lead out of the share.
fn copy_folder(from: &Path, to: &Path, files: &mut Vec<(PathBuf, Vec<u8>)>, left: &mut usize) -> Result<()> {
    for entry in fs::read_dir(from)? {
        let entry = entry?;
        let meta = fs::symlink_metadata(entry.path())?;
        let target = to.join(entry.file_name());
        if rdt_share::mutation::is_link(&meta) || files.iter().any(|(path, _)| same_file(path, &target)) {
            continue;
        }
        if meta.is_dir() {
            copy_folder(&entry.path(), &target, files, left)?;
            continue;
        }
        let bytes = fs::read(entry.path())?;
        *left = left.checked_sub(bytes.len()).ok_or_else(|| {
            Error::Invalid(format!(
                "the folder of the sequence holds more than {} MB; move what does not belong there first",
                MAX_COPY / 1024 / 1024
            ))
        })?;
        files.push((target, bytes));
    }
    Ok(())
}

fn same_file(a: &Path, b: &Path) -> bool {
    a.to_string_lossy().eq_ignore_ascii_case(&b.to_string_lossy())
}

/// The body with its new name. A sequence of the guided builder stays one; anything else keeps
/// what RDT does not know.
fn renamed(xml: &str, name: &str, old: &str, id: &str) -> std::result::Result<String, String> {
    let is_own_id = |variable: &str, value: &str| {
        variable.eq_ignore_ascii_case("TaskSequenceID") && value.trim().eq_ignore_ascii_case(old)
    };
    if let Ok(mut sequence) = rdt_core::ts::parse(xml) {
        if xml.trim() == rdt_core::ts::write(&sequence).trim() {
            sequence.name = name.to_string();
            for variable in &mut sequence.global_vars {
                if is_own_id(&variable.name, &variable.value) {
                    variable.value = id.to_string();
                }
            }
            return Ok(rdt_core::ts::write(&sequence));
        }
    }
    let mut doc = crate::xml::parse(xml)?;
    if doc.name != "sequence" {
        return Err(format!("the root element is <{}>, expected <sequence>", doc.name));
    }
    doc.set_attr("name", name);
    for node in &mut doc.children {
        let Node::Element(list) = node else { continue };
        if list.name != "globalVarList" {
            continue;
        }
        for node in &mut list.children {
            let Node::Element(variable) = node else { continue };
            if is_own_id(variable.attr("name").unwrap_or_default(), &variable.text()) {
                variable.set_text(id);
            }
        }
    }
    Ok(doc.write())
}
