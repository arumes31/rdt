//! Applications (`Control\\Applications.xml`).

use super::*;

/// Folders of the share, as `Applications\Fonts`, without repeats.
fn checked_content_paths(paths: &[String]) -> Result<Vec<String>> {
    let mut out: Vec<String> = Vec::new();
    for path in paths.iter().map(|p| p.trim()).filter(|p| !p.is_empty()) {
        let clean = rdt_agent::util::clean_path(path)
            .ok_or_else(|| Error::Invalid(format!("'{path}' is not a path in the share")))?
            .replace('/', "\\");
        if !out.iter().any(|known| known.eq_ignore_ascii_case(&clean)) {
            out.push(clean);
        }
    }
    Ok(out)
}

impl Share {
    fn application_dto(&self, element: &Element) -> ApplicationDto {
        let short_name = element.child_text("ShortName");
        let source = element.child_text("Source");
        let working_directory = element.child_text("WorkingDirectory");
        let folder_exists = if !source.trim().is_empty() {
            self.resolve(&source).is_ok_and(|path| path.is_dir())
        } else if working_directory.starts_with(".\\") {
            self.resolve(&working_directory).is_ok_and(|path| path.is_dir())
        } else if !short_name.is_empty() {
            self.resolve(&format!("{APPLICATIONS}/{short_name}"))
                .is_ok_and(|path| path.is_dir())
        } else {
            false
        };
        let platforms: Vec<_> = element.children_named("SupportedPlatform").map(Element::text).collect();
        ApplicationDto {
            guid: element.attr("guid").unwrap_or_default().to_string(),
            name: element.child_text("Name"),
            short_name,
            display_name: element.child_text("DisplayName"),
            version: element.child_text("Version"),
            publisher: element.child_text("Publisher"),
            language: element.child_text("Language"),
            source,
            command_line: element.child_text("CommandLine"),
            working_directory,
            uninstall_key: element.child_text("UninstallKey"),
            comments: element.child_text("Comments"),
            reboot: parse_bool(&element.child_text("Reboot")),
            platforms: if platforms.is_empty() {
                crate::model::default_platforms()
            } else {
                platforms
            },
            dependencies: element.children_named("Dependency").map(Element::text).collect(),
            content_paths: element.children_named("ContentPath").map(Element::text).collect(),
            replaced_by: element.child_text("ReplacedBy"),
            uninstall_replaced: parse_bool(&element.child_text("UninstallReplaced")),
            uninstall_command: element.child_text("UninstallCommand"),
            winget_cache: element.child_text("WingetCache"),
            run_from_share: parse_bool(&element.child_text("RunFromShare")),
            folder_exists,
            sites: site_release::of(element).ids(),
            revision: revision(element),
        }
    }

    pub fn applications(&self) -> Result<Vec<ApplicationDto>> {
        let doc = self.load_doc("Applications.xml", "applications")?;
        Ok(doc
            .children_named("application")
            .map(|element| self.application_dto(element))
            .collect())
    }

    pub(crate) fn application_xml(&self, guid: &str) -> Result<String> {
        let doc = self.load_doc("Applications.xml", "applications")?;
        let element = doc
            .children_named("application")
            .find(|a| guid_key(a.attr("guid").unwrap_or_default()) == guid_key(guid))
            .ok_or_else(|| Error::NotFound(format!("application {guid} not found")))?;
        // The writer starts a document; this is one element of it.
        let text = element.write();
        Ok(text
            .split_once("?>")
            .map_or(text.as_str(), |(_, rest)| rest)
            .trim()
            .to_string())
    }

    pub fn add_application(&self, input: &ApplicationInput) -> Result<ApplicationDto> {
        let mut doc = self.load_doc("Applications.xml", "applications")?;
        let dto = self.append_application(&mut doc, input)?;
        self.save_doc("Applications.xml", &doc)?;
        Ok(dto)
    }

    pub(crate) fn import_applications(
        &self,
        inputs: &[ApplicationInput],
    ) -> Result<(Vec<ApplicationDto>, Vec<String>)> {
        let mut doc = self.load_doc("Applications.xml", "applications")?;
        let mut known: std::collections::HashSet<_> = doc
            .children_named("application")
            .map(|a| a.child_text("Comments").to_ascii_lowercase())
            .collect();
        let mut added = Vec::new();
        let mut skipped = Vec::new();
        for input in inputs {
            if known.insert(input.comments.to_ascii_lowercase()) {
                added.push(self.append_application(&mut doc, input)?);
            } else {
                skipped.push(input.comments.trim_start_matches(crate::WINGET_MARKER).to_string());
            }
        }
        if !added.is_empty() {
            self.save_doc("Applications.xml", &doc)?;
        }
        Ok((added, skipped))
    }

    fn append_application(&self, doc: &mut Element, input: &ApplicationInput) -> Result<ApplicationDto> {
        let name = require_text(&input.name, "application name")?;
        let short = if input.short_name.trim().is_empty() {
            unique_short_name(doc, &name)
        } else {
            let short = validate_component(&input.short_name)?;
            if doc
                .children_named("application")
                .any(|a| a.child_text("ShortName").eq_ignore_ascii_case(&short))
            {
                return Err(Error::Conflict(format!(
                    "an application with short name '{short}' already exists"
                )));
            }
            short
        };

        let dependencies = checked_dependencies(doc, input.dependencies.as_deref().unwrap_or_default(), "")?;
        let guid = new_guid();
        let mut element = Element::new("application");
        element.set_attr("guid", &guid);
        element.set_attr("enable", "True");
        element.set_attr("hide", "False");
        push_child(&mut element, "Name", &name);
        push_child(&mut element, "Comments", input.comments.trim());
        if !input.publisher.trim().is_empty() {
            push_child(
                &mut element,
                "DisplayName",
                &format!("{} {}", input.publisher.trim(), name),
            );
        }
        push_child(&mut element, "ShortName", &short);
        push_child(&mut element, "Version", input.version.trim());
        push_child(&mut element, "Publisher", input.publisher.trim());
        push_child(&mut element, "Language", input.language.trim());
        push_child(
            &mut element,
            "Source",
            &Self::deploy_path(&format!("{APPLICATIONS}\\{short}")),
        );
        push_child(&mut element, "CommandLine", input.command_line.trim());
        push_child(&mut element, "WorkingDirectory", input.working_directory.trim());
        push_platforms(&mut element, &input.platforms)?;
        push_child(&mut element, "UninstallKey", input.uninstall_key.trim());
        push_child(&mut element, "Reboot", bool_text(input.reboot));
        element.set_child_list("Dependency", &dependencies);
        if let Some(paths) = &input.content_paths {
            element.set_child_list("ContentPath", &checked_content_paths(paths)?);
        }
        if let Some(sites) = &input.sites {
            site_release::set(&mut element, &site_release::parse(sites)?);
        }
        set_options(&mut element, input);

        if dependencies.is_empty() || !input.command_line.trim().is_empty() {
            fs::create_dir_all(self.resolve(&format!("{APPLICATIONS}/{short}"))?)?;
        }
        let dto = self.application_dto(&element);
        doc.children.push(Node::Element(element));
        Ok(dto)
    }

    pub fn update_application(&self, guid: &str, input: &ApplicationInput) -> Result<ApplicationDto> {
        let name = require_text(&input.name, "application name")?;
        let mut doc = self.load_doc("Applications.xml", "applications")?;
        let dependencies = match &input.dependencies {
            Some(wanted) => Some(checked_dependencies(&doc, wanted, guid)?),
            None => None,
        };
        let content_paths = input.content_paths.as_deref().map(checked_content_paths).transpose()?;
        let sites = input.sites.as_deref().map(site_release::parse).transpose()?;
        let element = doc
            .children
            .iter_mut()
            .find_map(|node| match node {
                Node::Element(e)
                    if e.name == "application" && guid_key(e.attr("guid").unwrap_or_default()) == guid_key(guid) =>
                {
                    Some(e)
                }
                _ => None,
            })
            .ok_or_else(|| Error::NotFound(format!("application {guid} not found")))?;
        if input.revision.as_ref().is_some_and(|r| *r != revision(element)) {
            return Err(changed_since("application"));
        }

        // The short name is the payload folder that <Source> points at, so it stays as created.
        let short = element.child_text("ShortName");
        if !input.short_name.trim().is_empty() && !input.short_name.trim().eq_ignore_ascii_case(&short) {
            return Err(Error::Invalid(format!(
                "the short name of an application cannot change (it is '{short}')"
            )));
        }
        // Refresh a DisplayName that add_application generated; keep one written by hand.
        let generated = |publisher: &str, name: &str| match publisher {
            "" => String::new(),
            _ => format!("{publisher} {name}"),
        };
        if element.child_text("DisplayName") == generated(&element.child_text("Publisher"), &element.child_text("Name"))
        {
            let display = generated(input.publisher.trim(), &name);
            if !display.is_empty() || element.child("DisplayName").is_some() {
                element.set_child_text("DisplayName", &display);
            }
        }
        element.set_child_text("Name", &name);
        element.set_child_text("Comments", input.comments.trim());
        element.set_child_text("Version", input.version.trim());
        element.set_child_text("Publisher", input.publisher.trim());
        element.set_child_text("Language", input.language.trim());
        element.set_child_text("CommandLine", input.command_line.trim());
        element.set_child_text("WorkingDirectory", input.working_directory.trim());
        element.set_child_text("UninstallKey", input.uninstall_key.trim());
        element.set_child_text("Reboot", bool_text(input.reboot));
        push_platforms(element, &input.platforms)?;
        if let Some(dependencies) = &dependencies {
            element.set_child_list("Dependency", dependencies);
        }
        if let Some(paths) = &content_paths {
            element.set_child_list("ContentPath", paths);
        }
        if let Some(sites) = &sites {
            site_release::set(element, sites);
        }
        set_options(element, input);
        if dependencies.is_some() && super::replace::needs_itself(&doc, guid) {
            return Err(Error::Invalid(
                "a prerequisite is replaced by this application, or by one that needs it: choose another one".into(),
            ));
        }
        let element = doc
            .children_named("application")
            .find(|e| guid_key(e.attr("guid").unwrap_or_default()) == guid_key(guid))
            .ok_or_else(|| Error::NotFound(format!("application {guid} not found")))?;
        let has_dependencies = element.children_named("Dependency").next().is_some();
        if !has_dependencies || !input.command_line.trim().is_empty() {
            let short = validate_component(&short)?;
            fs::create_dir_all(self.resolve(&format!("{APPLICATIONS}/{short}"))?)?;
        }

        let dto = self.application_dto(element);
        self.save_doc("Applications.xml", &doc)?;
        Ok(dto)
    }

    pub fn delete_application(&self, guid: &str) -> Result<()> {
        self.remove_applications(&[guid.to_string()], false).map(drop)
    }

    /// Whether the installers of these winget applications are kept on the share; an empty `mode` ends it.
    pub(crate) fn set_winget_cache(&self, guids: &[String], mode: &str) -> Result<()> {
        let mut doc = self.load_doc("Applications.xml", "applications")?;
        for node in &mut doc.children {
            let Node::Element(e) = node else { continue };
            let key = guid_key(e.attr("guid").unwrap_or_default());
            if !guids.iter().any(|guid| guid_key(guid) == key) {
                continue;
            }
            if mode.is_empty() {
                e.children
                    .retain(|n| !matches!(n, Node::Element(c) if c.name == "WingetCache"));
            } else {
                e.set_child_text("WingetCache", mode);
            }
        }
        self.save_doc("Applications.xml", &doc)
    }

    /// Set `<Version>` of each application in `versions` (GUID, version). A command line that pins a
    /// winget version follows; the generated one always installs the newest and stays as it is.
    pub(crate) fn set_application_versions(&self, versions: &[(String, String)]) -> Result<Vec<ApplicationDto>> {
        let mut doc = self.load_doc("Applications.xml", "applications")?;
        let mut updated = Vec::new();
        for node in &mut doc.children {
            let Node::Element(e) = node else { continue };
            let key = guid_key(e.attr("guid").unwrap_or_default());
            let Some((_, version)) = versions.iter().find(|(guid, _)| guid_key(guid) == key) else {
                continue;
            };
            let command = e.child_text("CommandLine");
            let Some(pinned) = crate::winget::repin(&command, version) else {
                continue; // PCs would keep installing the old version.
            };
            if pinned != command {
                e.set_child_text("CommandLine", &pinned);
            }
            e.set_child_text("Version", version);
            updated.push(self.application_dto(e));
        }
        self.save_doc("Applications.xml", &doc)?;
        Ok(updated)
    }
}

/// What only some applications have. A request that leaves it out keeps it.
fn set_options(element: &mut Element, input: &ApplicationInput) {
    let run_from_share = input.run_from_share.map(|on| if on { bool_text(true) } else { "" });
    for (name, value) in [
        ("UninstallCommand", input.uninstall_command.as_deref()),
        ("RunFromShare", run_from_share),
    ] {
        let Some(value) = value.map(str::trim) else { continue };
        if value.is_empty() {
            element
                .children
                .retain(|node| !matches!(node, Node::Element(e) if e.name == name));
        } else {
            element.set_child_text(name, value);
        }
    }
}

/// The dependency GUIDs of an application: each must be another application of the catalog.
fn checked_dependencies(doc: &Element, wanted: &[String], own_guid: &str) -> Result<Vec<String>> {
    let own_key = guid_key(own_guid);
    let mut out: Vec<String> = Vec::new();
    for guid in wanted.iter().map(|g| g.trim()).filter(|g| !g.is_empty()) {
        let key = guid_key(guid);
        if !own_key.is_empty() && key == own_key {
            return Err(Error::Invalid("an application cannot depend on itself".into()));
        }
        let known = doc
            .children_named("application")
            .any(|a| guid_key(a.attr("guid").unwrap_or_default()) == key);
        if !known {
            return Err(Error::Invalid(format!("application {guid} is not in the catalog")));
        }
        if !out.iter().any(|g| guid_key(g) == key) {
            out.push(guid.to_string());
        }
    }
    if own_key.is_empty() {
        return Ok(out);
    }
    let mut pending = out.clone();
    let mut seen = std::collections::HashSet::new();
    while let Some(id) = pending.pop() {
        let key = guid_key(&id);
        if key == own_key {
            return Err(Error::Invalid(format!("cyclic dependency through {id}")));
        }
        if !seen.insert(key.clone()) {
            continue;
        }
        if let Some(app) = doc
            .children_named("application")
            .find(|e| guid_key(e.attr("guid").unwrap_or_default()) == key)
        {
            pending.extend(app.children_named("Dependency").map(Element::text));
        }
    }
    Ok(out)
}

fn unique_short_name(doc: &Element, name: &str) -> String {
    let base: String = name
        .trim()
        .chars()
        .map(|c| {
            if c.is_control() || "<>:\"/\\|?*".contains(c) {
                '-'
            } else {
                c
            }
        })
        .collect();
    let trimmed = base[..base.floor_char_boundary(80.min(base.len()))].trim_matches([' ', '.']);
    let base = validate_component(trimmed).unwrap_or_else(|_| "Application".to_string());
    let mut candidate = base.clone();
    let mut suffix = 2;
    while doc
        .children_named("application")
        .any(|a| a.child_text("ShortName").eq_ignore_ascii_case(&candidate))
    {
        let tail = format!("-{suffix}");
        let end = base.floor_char_boundary((80 - tail.len()).min(base.len()));
        candidate = format!("{}{tail}", &base[..end]);
        if validate_component(&candidate).is_err() {
            candidate = format!("Application{tail}");
        }
        suffix += 1;
    }
    candidate
}
