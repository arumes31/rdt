//! Task sequences (`Control\\TaskSequences.xml` and `Control\\<ID>\\TS.xml`).

use super::*;

impl Share {
    /// Copy `Templates\Unattend_<platform>.xml` (seeded by `rdt share update`)
    /// to `Control\<id>\Unattend.xml`, when creating a task
    /// sequence; ZTIConfigure fills it in at deploy time. Skipped when the
    /// share has no template or the task sequence already has an answer file.
    fn answer_template(&self, os_guid: &str) -> Result<Option<String>> {
        let platform = self
            .operating_systems()?
            .into_iter()
            .find(|o| guid_key(&o.guid) == guid_key(os_guid))
            .map(|o| o.platform.trim().to_ascii_lowercase())
            .filter(|p| p == "x86")
            .unwrap_or_else(|| "x64".to_string());
        let template = self.root.join("Templates").join(format!("Unattend_{platform}.xml"));
        if template.try_exists()? {
            return Ok(Some(modern_oobe(&read_text(&template)?)));
        }
        Ok(None)
    }

    pub(super) fn ensure_unreferenced(&self, guids: &[String], application: bool) -> Result<()> {
        let keys = guids.iter().map(|guid| guid_key(guid)).collect();
        let mut users = Vec::new();
        for entry in self.load_doc(TS_INDEX, "taskSequences")?.children_named("ts") {
            let id = entry.child_text("ID");
            let xml = match read_text(&self.ts_body_path(&id)?) {
                Ok(xml) => xml,
                Err(Error::Io(e)) if e.kind() == io::ErrorKind::NotFound => continue,
                Err(e) => return Err(e),
            };
            if detach::mentions(&xml, &keys).map_err(|e| Error::Xml(format!("{id}: {e}")))? {
                users.push(format!("task sequence {id}"));
            }
        }
        if application {
            for machine in self.machines()? {
                let variables = machine.variables.iter().map(|v| &v.value);
                if machine
                    .applications
                    .iter()
                    .chain(variables)
                    .any(|v| detach::names_any(v, &keys))
                {
                    users.push(format!("machine {}", machine.guid));
                }
            }
        }
        if !users.is_empty() {
            let what = match guids {
                [guid] => guid.as_str(),
                _ => "one of the selected applications",
            };
            return Err(Error::Conflict(format!("{what} is used by {}", users.join(", "))));
        }
        Ok(())
    }

    pub(super) fn ts_body_path(&self, id: &str) -> Result<PathBuf> {
        let id = validate_component(id)?;
        Ok(self.root.join("Control").join(id).join(TS_BODY))
    }

    pub(super) fn find_ts<'a>(doc: &'a Element, id: &str) -> Option<&'a Element> {
        doc.children_named("ts")
            .find(|e| e.child_text("ID").eq_ignore_ascii_case(id))
    }

    pub(super) fn find_ts_mut<'a>(doc: &'a mut Element, id: &str) -> Option<&'a mut Element> {
        doc.children.iter_mut().find_map(|node| match node {
            Node::Element(e) if e.name == "ts" && e.child_text("ID").eq_ignore_ascii_case(id) => Some(e),
            _ => None,
        })
    }

    fn app_names(&self) -> HashMap<String, String> {
        self.load_doc("Applications.xml", "applications")
            .map(|doc| {
                doc.children_named("application")
                    .map(|a| (guid_key(a.attr("guid").unwrap_or_default()), a.child_text("Name")))
                    .collect()
            })
            .unwrap_or_default()
    }

    fn os_names(&self) -> HashMap<String, String> {
        self.load_doc("OperatingSystems.xml", "operatingSystems")
            .map(|doc| {
                doc.children_named("os")
                    .map(|o| (guid_key(o.attr("guid").unwrap_or_default()), o.child_text("Name")))
                    .collect()
            })
            .unwrap_or_default()
    }

    /// The summary of a task sequence with its TS.xml text and, when the
    /// guided builder can rewrite it, its builder request; TS.xml is read once.
    fn ts_read(
        &self,
        entry: &Element,
        apps: &HashMap<String, String>,
        os: &HashMap<String, String>,
    ) -> (TaskSequenceDto, Result<String>, Option<TaskSequenceRequest>) {
        let id = entry.child_text("ID");
        let mut dto = TaskSequenceDto {
            id: id.clone(),
            name: entry.child_text("Name"),
            description: entry.child_text("Comments"),
            version: entry.child_text("Version"),
            template: entry.child_text("TaskSequenceTemplate"),
            path: format!("Control/{id}/{TS_BODY}"),
            exists: false,
            parseable: false,
            editable: false,
            os_guid: String::new(),
            os_name: String::new(),
            application_count: 0,
            applications: Vec::new(),
            driver_profile: None,
            offline_updates: false,
            online_updates: false,
            capture: false,
            sites: site_release::of(entry).ids(),
            steps: Vec::new(),
        };

        let Ok(path) = self.ts_body_path(&id) else {
            return (dto, Ok(String::new()), None);
        };

        let xml = match read_text(&path) {
            Ok(xml) => xml,
            Err(Error::Io(e)) if e.kind() == io::ErrorKind::NotFound => return (dto, Ok(String::new()), None),
            Err(e) => return (dto, Err(e), None),
        };
        dto.exists = true;
        if roxmltree::Document::parse_with_options(
            &xml,
            roxmltree::ParsingOptions {
                allow_dtd: true,
                ..Default::default()
            },
        )
        .is_err()
        {
            return (dto, Ok(xml), None);
        }
        let Ok(ts) = rdt_core::ts::parse(&xml) else {
            return (dto, Ok(xml), None);
        };
        dto.parseable = true;
        dto.steps = ts::summarize(&ts, apps);
        dto.applications = ts::application_guids(&ts.nodes);
        let request = ts::analyze(&ts);
        if let Some(request) = &request {
            // Preserve unknown attributes, comments and other raw XML customizations.
            dto.editable = xml.trim() == rdt_core::ts::write(&ts).trim();
            dto.os_guid = request.os_guid.clone();
            dto.os_name = os.get(&guid_key(&request.os_guid)).cloned().unwrap_or_default();
            dto.application_count = request.applications.len();
            dto.driver_profile = request.driver_profile.clone();
            dto.offline_updates = request.offline_updates;
            dto.online_updates = request.online_updates;
            dto.capture = request.capture;
        }
        let request = request.filter(|_| dto.editable);
        (dto, Ok(xml), request)
    }

    pub fn task_sequences(&self) -> Result<Vec<TaskSequenceDto>> {
        let doc = self.load_doc(TS_INDEX, "taskSequences")?;
        let apps = self.app_names();
        let os = self.os_names();
        Ok(doc
            .children_named("ts")
            .map(|entry| self.ts_read(entry, &apps, &os).0)
            .collect())
    }

    pub(crate) fn checked_sequences(
        &self,
        systems: &[OperatingSystemDto],
        applications: &[ApplicationDto],
    ) -> Result<Vec<TaskSequenceDto>> {
        let doc = self.load_doc(TS_INDEX, "taskSequences")?;
        let apps = applications
            .iter()
            .map(|a| (guid_key(&a.guid), a.name.clone()))
            .collect();
        let os = systems.iter().map(|o| (guid_key(&o.guid), o.name.clone())).collect();
        doc.children_named("ts")
            .map(|entry| {
                let (dto, body, _) = self.ts_read(entry, &apps, &os);
                body.map_err(|e| Error::Xml(format!("{} unreadable: {e}", dto.path)))?;
                Ok(dto)
            })
            .collect()
    }

    pub fn task_sequence(&self, id: &str) -> Result<TaskSequenceDetail> {
        let doc = self.load_doc(TS_INDEX, "taskSequences")?;
        let entry = Self::find_ts(&doc, id).ok_or_else(|| Error::NotFound(format!("task sequence {id} not found")))?;
        let (summary, xml, request) = self.ts_read(entry, &self.app_names(), &self.os_names());
        let xml = xml?;
        Ok(TaskSequenceDetail {
            summary,
            revision: rdt_agent::util::sha256(xml.as_bytes()),
            xml,
            request,
        })
    }

    pub fn create_task_sequence(&self, request: &TaskSequenceRequest) -> Result<TaskSequenceDetail> {
        let (normalized, apps) = self.prepare_request(request)?;
        let mut doc = self.load_doc(TS_INDEX, "taskSequences")?;
        let id = if normalized.id.trim().is_empty() {
            self.auto_ts_id(&doc, &normalized.name)
        } else {
            validate_component(&normalized.id)?
        };
        if Self::find_ts(&doc, &id).is_some() {
            return Err(Error::Conflict(format!(
                "a task sequence with ID '{id}' already exists"
            )));
        }
        let body = self.ts_body_path(&id)?;
        if body.try_exists()? {
            return Err(Error::Conflict(format!("Control/{id}/{TS_BODY} already exists")));
        }

        let mut request = normalized;
        request.id = id.clone();
        let xml = rdt_core::ts::write(&ts::build(&request, &apps));
        let answer = body.with_file_name("Unattend.xml");
        let template = if answer.try_exists()? {
            None
        } else {
            self.answer_template(&request.os_guid)?
        };
        let mut entry = new_ts_entry(&id, &request);
        if let Some(sites) = &request.sites {
            site_release::set(&mut entry, &site_release::parse(sites)?);
        }
        doc.children.push(Node::Element(entry));
        let index = self.control_path(TS_INDEX);
        let catalog = doc.write();
        let mut changes = vec![(body.as_path(), Some(xml.as_bytes()))];
        if let Some(text) = &template {
            changes.push((answer.as_path(), Some(text.as_bytes())));
        }
        changes.push((&index, Some(catalog.as_bytes())));
        self.write_control(&changes)?;
        self.task_sequence(&id)
    }

    /// The body of a guided sequence with this request.
    pub(super) fn sequence_xml(&self, id: &str, request: &TaskSequenceRequest) -> Result<String> {
        let (mut normalized, apps) = self.prepare_request(request)?;
        normalized.id = id.to_string();
        Ok(rdt_core::ts::write(&ts::build(&normalized, &apps)))
    }

    /// Append applications to guided sequences. Read and written under the lock of the caller, so an
    /// edit made elsewhere meanwhile stays. All files change in one transaction.
    pub(crate) fn add_to_sequences(&self, ids: &[String], guids: &[String]) -> Result<()> {
        if ids.is_empty() || guids.is_empty() {
            return Err(Error::Invalid(
                "select at least one application and one task sequence".into(),
            ));
        }
        let mut bodies: Vec<(PathBuf, String)> = Vec::new();
        for id in ids {
            let existing = self.task_sequence(id)?;
            let Some(mut request) = existing.request else {
                return Err(Error::Conflict(format!("{id} can only be edited as XML")));
            };
            for guid in guids {
                if !request.applications.iter().any(|a| guid_key(a) == guid_key(guid)) {
                    request.applications.push(guid.clone());
                }
            }
            let (mut normalized, apps) = self.prepare_request(&request)?;
            normalized.id = existing.summary.id;
            let body = self.ts_body_path(&normalized.id)?;
            if bodies.iter().all(|(path, _)| *path != body) {
                bodies.push((body, rdt_core::ts::write(&ts::build(&normalized, &apps))));
            }
        }
        let changes: Vec<_> = bodies
            .iter()
            .map(|(path, xml)| (path.as_path(), Some(xml.as_bytes())))
            .collect();
        self.write_control(&changes)
    }

    pub fn update_task_sequence(&self, id: &str, request: &TaskSequenceRequest) -> Result<TaskSequenceDetail> {
        let existing = self.task_sequence(id)?;
        if !existing.summary.exists {
            return Err(Error::NotFound(format!(
                "Control/{}/{TS_BODY} is missing",
                existing.summary.id
            )));
        }
        if request.revision.as_ref().is_some_and(|r| *r != existing.revision) {
            return Err(changed_since("sequence"));
        }
        if existing.request.is_none() {
            return Err(Error::Conflict(
                "this task sequence was not created by the guided builder; edit its XML instead".into(),
            ));
        }
        let (mut normalized, apps) = self.prepare_request(request)?;
        normalized.id = existing.summary.id.clone();
        if normalized.name.is_empty() {
            normalized.name = existing.summary.name.clone();
        }

        let body = self.ts_body_path(&normalized.id)?;
        let xml = rdt_core::ts::write(&ts::build(&normalized, &apps));

        let mut doc = self.load_doc(TS_INDEX, "taskSequences")?;
        let entry = Self::find_ts_mut(&mut doc, &normalized.id)
            .ok_or_else(|| Error::NotFound(format!("task sequence {id} not found")))?;
        entry.set_child_text("Name", &normalized.name);
        entry.set_child_text("Comments", normalized.description.trim());
        if let Some(sites) = &normalized.sites {
            site_release::set(entry, &site_release::parse(sites)?);
        }
        let answer = body.with_file_name("Unattend.xml");
        let index = self.control_path(TS_INDEX);
        let catalog = doc.write();
        let mut changes = vec![(body.as_path(), Some(xml.as_bytes()))];
        let fresh;
        if guid_key(&existing.summary.os_guid) != guid_key(&normalized.os_guid) {
            let systems = self.load_doc("OperatingSystems.xml", "operatingSystems")?;
            let platform = |id: &str| {
                systems.children_named("os").find_map(|o| {
                    (guid_key(o.attr("guid").unwrap_or_default()) == guid_key(id)).then(|| {
                        match o.child_text("Platform").trim().to_ascii_lowercase().as_str() {
                            "" | "x64" | "amd64" => "x64".to_string(),
                            other => other.to_string(),
                        }
                    })
                })
            };
            if platform(&existing.summary.os_guid) != platform(&normalized.os_guid) {
                let old = self.answer_template(&existing.summary.os_guid)?;
                fresh = self.answer_template(&normalized.os_guid)?;
                if old.is_none() || fresh.is_none() || !answer.try_exists()? || Some(read_text(&answer)?) != old {
                    return Err(Error::Conflict("Platform change requires an unchanged stock Unattend.xml and both templates. Create a separate sequence for a custom answer file.".into()));
                }
                changes.push((answer.as_path(), fresh.as_deref().map(str::as_bytes)));
            }
        }
        changes.push((&index, Some(catalog.as_bytes())));
        self.write_control(&changes)?;
        self.task_sequence(&normalized.id)
    }

    /// `revision`: of the text the edits started from. Without it the body is replaced as it is.
    pub fn save_task_sequence_xml(&self, id: &str, xml: &str, revision: Option<&str>) -> Result<TaskSequenceDetail> {
        if xml.len() > 2 * 1024 * 1024 {
            return Err(Error::Invalid("task sequence XML is too large".into()));
        }
        crate::xml::reject_control_chars(xml).map_err(Error::Invalid)?;
        let xml = normalize_xml_decl(xml);
        let mut doc = self.load_doc(TS_INDEX, "taskSequences")?;
        let entry =
            Self::find_ts_mut(&mut doc, id).ok_or_else(|| Error::NotFound(format!("task sequence {id} not found")))?;
        let canonical = entry.child_text("ID");
        let body = self.ts_body_path(&canonical)?;
        // Missing or damaged: this is how it gets repaired.
        let old = read_text(&body).unwrap_or_default();
        if revision.is_some_and(|r| r != rdt_agent::util::sha256(old.as_bytes())) {
            return Err(changed_since("sequence"));
        }
        let parsed = crate::xml::parse(&xml).map_err(|e| Error::Invalid(format!("XML: {e}")))?;
        if parsed.name != "sequence" {
            return Err(Error::Invalid(
                "task sequence XML must have a <sequence> root element".into(),
            ));
        }
        // The list and the guided builder read TS.xml with this parser: refuse what it cannot read.
        let sequence = rdt_core::ts::parse(&xml).map_err(|e| Error::Invalid(format!("task sequence XML: {e}")))?;
        wipes::check_alone(&sequence)?;

        // The Workbench gives a sequence its name in the catalog and leaves that of the template in the
        // body: only an edit of the body's own name or description reaches the catalog.
        let old = crate::xml::parse(&old).ok();
        let edited = |attribute: &str| {
            let new = parsed.attr(attribute).unwrap_or_default().trim();
            let same = |old: &Element| old.attr(attribute).unwrap_or_default().trim() == new;
            (!old.as_ref().is_some_and(same)).then_some(new)
        };
        if let Some(name) = edited("name").filter(|name| !name.is_empty()) {
            entry.set_child_text("Name", name);
        }
        if let Some(description) = edited("description") {
            entry.set_child_text("Comments", description);
        }
        self.write_control(&[
            (&body, Some(xml.as_bytes())),
            (&self.control_path(TS_INDEX), Some(doc.write().as_bytes())),
        ])?;
        self.task_sequence(&canonical)
    }

    pub fn delete_task_sequence(&self, id: &str) -> Result<()> {
        let mut doc = self.load_doc(TS_INDEX, "taskSequences")?;
        let canonical = Self::find_ts(&doc, id)
            .map(|e| e.child_text("ID"))
            .ok_or_else(|| Error::NotFound(format!("task sequence {id} not found")))?;

        let body = self.ts_body_path(&canonical)?;
        doc.children.retain(|node| {
            !matches!(node, Node::Element(e)
                if e.name == "ts" && e.child_text("ID").eq_ignore_ascii_case(&canonical))
        });
        self.write_control(&[
            (&body, None),
            (&body.with_file_name("Unattend.xml"), None),
            (&self.control_path(TS_INDEX), Some(doc.write().as_bytes())),
        ])?;
        // Never remove unrelated files or report a committed delete as failed.
        if let Some(dir) = body.parent() {
            let _ = fs::remove_dir(dir);
        }
        Ok(())
    }

    fn prepare_request(&self, request: &TaskSequenceRequest) -> Result<(TaskSequenceRequest, Vec<(String, String)>)> {
        if !matches!(request.minimum_tpm_version.as_deref(), None | Some("1.2" | "2.0")) {
            return Err(Error::Invalid("Minimum TPM version must be 1.2 or 2.0".into()));
        }
        let name = require_text(&request.name, "task sequence name")?;
        let os_guid = require_text(&request.os_guid, "operating system")?;
        let systems = self.load_doc("OperatingSystems.xml", "operatingSystems")?;
        let os_canon = systems
            .children_named("os")
            .find_map(|o| {
                let g = o.attr("guid").unwrap_or_default();
                (guid_key(g) == guid_key(&os_guid)).then(|| g.to_string())
            })
            .ok_or_else(|| Error::Invalid(format!("operating system {os_guid} is not registered")))?;
        let applications = self.load_doc("Applications.xml", "applications")?;
        let mut apps = Vec::new();
        for guid in &request.applications {
            let app = applications
                .children_named("application")
                .find_map(|a| {
                    let g = a.attr("guid").unwrap_or_default();
                    (guid_key(g) == guid_key(guid)).then(|| (a.child_text("Name"), g.to_string()))
                })
                .ok_or_else(|| Error::Invalid(format!("application {guid} is not registered")))?;
            if apps
                .iter()
                .all(|(_, existing): &(String, String)| guid_key(existing) != guid_key(guid))
            {
                apps.push(app);
            }
        }
        let profile = match request
            .driver_profile
            .as_deref()
            .map(str::trim)
            .filter(|p| !p.is_empty())
        {
            None => None,
            Some(profile) if profile.eq_ignore_ascii_case("All Drivers") => Some("All Drivers".to_string()),
            Some(profile) => {
                let profiles = self.selection_profiles()?;
                if profiles.iter().any(|p| p.eq_ignore_ascii_case(profile)) {
                    Some(profile.to_string())
                } else {
                    return Err(Error::Invalid(format!("selection profile '{profile}' does not exist")));
                }
            }
        };

        let mut normalized = request.clone();
        normalized.name = name;
        normalized.os_guid = os_canon;
        normalized.description = normalized.description.trim().to_string();
        normalized.driver_profile = profile;
        Ok((normalized, apps))
    }

    pub(super) fn auto_ts_id(&self, doc: &Element, name: &str) -> String {
        let base: String = name
            .chars()
            .map(|c| {
                if c.is_ascii_alphanumeric() {
                    c.to_ascii_uppercase()
                } else {
                    '-'
                }
            })
            .collect();
        let base = base
            .split('-')
            .filter(|part| !part.is_empty())
            .collect::<Vec<_>>()
            .join("-");
        let mut base = if base.is_empty() {
            "TASK-SEQUENCE".to_string()
        } else {
            base
        };
        if base.len() > 40 {
            base.truncate(40);
            base = base.trim_end_matches('-').to_string();
        }
        if validate_component(&base).is_err() {
            base = "TASK-SEQUENCE".to_string();
        }
        let mut candidate = base.clone();
        let mut suffix = 2;
        while Self::find_ts(doc, &candidate).is_some()
            || self.ts_body_path(&candidate).map(|p| p.exists()).unwrap_or(false)
        {
            candidate = format!("{base}-{suffix}");
            suffix += 1;
        }
        candidate
    }
}

fn new_ts_entry(id: &str, request: &TaskSequenceRequest) -> Element {
    let mut entry = Element::new("ts");
    entry.set_attr("guid", &new_guid());
    entry.set_attr("enable", "True");
    entry.set_attr("hide", "False");
    push_child(&mut entry, "Name", &request.name);
    push_child(&mut entry, "Comments", request.description.trim());
    push_child(&mut entry, "ID", id);
    push_child(&mut entry, "Version", "1.0");
    push_child(&mut entry, "TaskSequenceTemplate", "Client.xml");
    push_child(&mut entry, "SupportedPlatform", "x86");
    push_child(&mut entry, "SupportedPlatform", "x64");
    entry
}

/// Older templates predate Windows 11, whose OOBE stops at the network and
/// account pages unless told to hide them; older Windows ignores the extra
/// settings. Templates that already say anything about it are left alone.
fn modern_oobe(xml: &str) -> String {
    if xml.contains("HideOnlineAccountScreens") {
        return xml.to_string();
    }
    xml.replacen(
        "<OOBE>",
        "<OOBE>\n                <HideLocalAccountScreen>true</HideLocalAccountScreen>\n                <HideOEMRegistrationScreen>true</HideOEMRegistrationScreen>\n                <HideOnlineAccountScreens>true</HideOnlineAccountScreens>\n                <HideWirelessSetupInOOBE>true</HideWirelessSetupInOOBE>",
        1,
    )
}

#[cfg(test)]
mod tests {
    #[test]
    fn modern_oobe_hides_windows_11_network_and_account_pages() {
        let out = super::modern_oobe("<OOBE>\n<HideEULAPage>true</HideEULAPage>\n</OOBE>");
        assert!(out.contains("<HideWirelessSetupInOOBE>true</HideWirelessSetupInOOBE>"));
        assert!(out.contains("<HideOnlineAccountScreens>true</HideOnlineAccountScreens>"));
        assert!(out.contains("<HideEULAPage>true</HideEULAPage>"));
        let done = "<OOBE><HideOnlineAccountScreens>false</HideOnlineAccountScreens></OOBE>";
        assert_eq!(super::modern_oobe(done), done);
    }
}
