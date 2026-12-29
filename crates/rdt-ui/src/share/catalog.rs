//! Operating systems, drivers and packages.

use super::*;

impl Share {
    fn operating_system_dto(&self, element: &Element) -> OperatingSystemDto {
        let image_file = element.child_text("ImageFile");
        OperatingSystemDto {
            guid: element.attr("guid").unwrap_or_default().to_string(),
            name: element.child_text("Name"),
            description: element.child_text("Description"),
            platform: element.child_text("Platform"),
            image_file: image_file.clone(),
            image_index: element.child_text("ImageIndex"),
            image_name: element.child_text("ImageName"),
            exists: self.resolve(&image_file).map(|p| p.is_file()).unwrap_or(false),
        }
    }

    pub fn operating_systems(&self) -> Result<Vec<OperatingSystemDto>> {
        let doc = self.load_doc("OperatingSystems.xml", "operatingSystems")?;
        Ok(doc
            .children_named("os")
            .map(|element| self.operating_system_dto(element))
            .collect())
    }

    pub fn add_operating_system(&self, input: &OperatingSystemInput) -> Result<OperatingSystemDto> {
        let name = require_text(&input.name, "operating system name")?;
        let image_file = require_text(&input.image_file, "image file")?;
        let image_path = self.resolve(&image_file)?;
        if !image_path.is_file() {
            return Err(Error::Invalid(format!(
                "image '{image_file}' does not exist in the share"
            )));
        }
        // An ISO import still copying (or abandoned mid-copy) has no complete image yet.
        if image_path
            .parent()
            .is_some_and(|d| d.join(crate::osimport::IMPORTING).exists())
        {
            return Err(Error::Invalid(format!("image '{image_file}' is still being imported")));
        }
        let index = if input.image_index.trim().is_empty() {
            "1".to_string()
        } else {
            input.image_index.trim().to_string()
        };
        if index.parse::<u32>().map(|n| n == 0).unwrap_or(true) {
            return Err(Error::Invalid("image index must be a positive number".into()));
        }
        let platform = match input.platform.trim().to_ascii_lowercase().as_str() {
            "" | "x64" | "amd64" => "x64",
            "x86" => "x86",
            other => return Err(Error::Invalid(format!("unknown platform '{other}' (x86 or x64)"))),
        };
        let image_name = if input.image_name.trim().is_empty() {
            name.clone()
        } else {
            input.image_name.trim().to_string()
        };
        let source = image_path
            .parent()
            .and_then(|p| p.strip_prefix(&self.root).ok())
            .map(|p| Self::deploy_path(&p.to_string_lossy()))
            .unwrap_or_else(|| ".\\".to_string());
        let deploy_image = Self::deploy_path(&image_file);

        let mut doc = self.load_doc("OperatingSystems.xml", "operatingSystems")?;
        if doc
            .children_named("os")
            .any(|o| o.child_text("Name").eq_ignore_ascii_case(&name))
        {
            return Err(Error::Conflict(format!(
                "an operating system named '{name}' already exists"
            )));
        }

        let guid = new_guid();
        let mut element = Element::new("os");
        element.set_attr("guid", &guid);
        element.set_attr("enable", "True");
        element.set_attr("hide", "False");
        push_child(&mut element, "Name", &name);
        push_child(&mut element, "Comments", input.description.trim());
        push_child(&mut element, "Description", input.description.trim());
        push_child(&mut element, "Platform", platform);
        push_child(&mut element, "Build", "");
        push_child(&mut element, "OSType", "");
        push_child(&mut element, "Source", &source);
        push_child(&mut element, "IncludesSetup", "True");
        push_child(&mut element, "SMSImage", "");
        push_child(&mut element, "ImageFile", &deploy_image);
        push_child(&mut element, "ImageIndex", &index);
        push_child(&mut element, "ImageName", &image_name);

        let dto = self.operating_system_dto(&element);
        doc.children.push(Node::Element(element));
        self.save_doc("OperatingSystems.xml", &doc)?;
        Ok(dto)
    }

    pub fn delete_operating_system(&self, guid: &str) -> Result<()> {
        self.ensure_unreferenced(&[guid.to_string()], false)?;
        let mut doc = self.load_doc("OperatingSystems.xml", "operatingSystems")?;
        let before = doc.children.len();
        let key = guid_key(guid);
        doc.children.retain(|node| {
            !matches!(node, Node::Element(e)
                if e.name == "os"
                    && guid_key(e.attr("guid").unwrap_or_default()) == key)
        });
        if doc.children.len() == before {
            return Err(Error::NotFound(format!("operating system {guid} not found")));
        }
        self.save_doc("OperatingSystems.xml", &doc)
    }

    fn driver_dto(&self, element: &Element) -> DriverDto {
        let source = element.child_text("Source");
        DriverDto {
            guid: element.attr("guid").unwrap_or_default().to_string(),
            name: element.child_text("Name"),
            manufacturer: element.child_text("Manufacturer"),
            version: element.child_text("Version"),
            class: element.child_text("Class"),
            date: element.child_text("Date"),
            source: source.clone(),
            platforms: element.children_named("Platform").map(Element::text).collect(),
            folder_exists: self.resolve(&source).is_ok_and(|path| {
                path.is_dir() || (path.is_file() && path.extension().is_some_and(|ext| ext.eq_ignore_ascii_case("inf")))
            }),
            last_used: None,
        }
    }

    pub(crate) fn count_catalog(&self, file: &str, root: &str, child: &str) -> Result<usize> {
        let doc = self.load_doc(file, root)?;
        Ok(doc.children_named(child).count())
    }

    pub fn drivers(&self) -> Result<Vec<DriverDto>> {
        let doc = self.load_doc("Drivers.xml", "drivers")?;
        Ok(doc
            .children_named("driver")
            .map(|element| self.driver_dto(element))
            .collect())
    }

    pub fn add_driver_with_ids(&self, input: &DriverInput, hardware_ids: &[String]) -> Result<DriverDto> {
        let name = require_text(&input.name, "driver name")?;
        let folder = require_text(&input.folder, "driver folder")?;
        let path = self.resolve(&folder)?;
        if !path.is_dir() {
            return Err(Error::Invalid(format!(
                "driver folder '{folder}' does not exist in the share"
            )));
        }
        let source = Self::deploy_path(&folder);

        let mut doc = self.load_doc("Drivers.xml", "drivers")?;
        let guid = new_guid();
        let mut element = Element::new("driver");
        element.set_attr("guid", &guid);
        element.set_attr("enable", "True");
        element.set_attr("hide", "False");
        push_child(&mut element, "Name", &name);
        push_child(&mut element, "Comments", "");
        push_child(&mut element, "Manufacturer", "");
        push_child(&mut element, "Version", "");
        push_child(&mut element, "Date", "");
        push_child(&mut element, "Source", &source);
        push_child(&mut element, "Class", "");
        push_child(&mut element, "Hash", "");
        push_child(&mut element, "WHQLSigned", "");
        // List the INF hardware IDs so DriverInjectionMode=Auto can match devices.
        for id in hardware_ids {
            push_child(&mut element, "PNPID", id);
        }

        let dto = self.driver_dto(&element);
        doc.children.push(Node::Element(element));
        self.save_doc("Drivers.xml", &doc)?;
        Ok(dto)
    }

    pub fn delete_driver(&self, guid: &str) -> Result<()> {
        let mut doc = self.load_doc("Drivers.xml", "drivers")?;
        let before = doc.children.len();
        let key = guid_key(guid);
        doc.children.retain(|node| {
            !matches!(node, Node::Element(e)
                if e.name == "driver"
                    && guid_key(e.attr("guid").unwrap_or_default()) == key)
        });
        if doc.children.len() == before {
            return Err(Error::NotFound(format!("driver {guid} not found")));
        }
        self.save_doc("Drivers.xml", &doc)
    }

    /// Take drivers out of the catalog and its groups. With `files` their folders go too, except for those that another
    /// driver still uses. Returns how many folders were deleted and what could not be.
    pub fn remove_drivers(&self, guids: &[String], files: bool) -> Result<(usize, Vec<String>)> {
        let gone: std::collections::BTreeSet<String> = guids.iter().map(|guid| guid_key(guid)).collect();
        let mut doc = self.load_doc("Drivers.xml", "drivers")?;
        let mut sources = Vec::new();
        doc.children.retain(|node| {
            let hit = matches!(node, Node::Element(e)
                if e.name == "driver" && gone.contains(&guid_key(e.attr("guid").unwrap_or_default())));
            if let (true, Node::Element(element)) = (hit, node) {
                sources.push(element.child_text("Source"));
            }
            !hit
        });
        if sources.is_empty() {
            return Err(Error::NotFound("these drivers are not in the catalog any more".into()));
        }
        let mut groups = self.load_doc("DriverGroups.xml", "groups")?;
        let mut left = false;
        for group in groups.children.iter_mut() {
            let Node::Element(group) = group else { continue };
            let before = group.children.len();
            group.children.retain(
                |node| !matches!(node, Node::Element(e) if e.name == "Member" && gone.contains(&guid_key(&e.text()))),
            );
            left |= group.children.len() != before;
        }
        let (drivers, groups) = (doc.write(), groups.write());
        let (path, group_path) = (self.control_path("Drivers.xml"), self.control_path("DriverGroups.xml"));
        let mut writes = vec![(path.as_path(), Some(drivers.as_bytes()))];
        if left {
            writes.push((group_path.as_path(), Some(groups.as_bytes())));
        }
        self.write_control(&writes)?;
        if !files {
            return Ok((0, Vec::new()));
        }

        // The folder of a driver: an entry from MDT names an INF file in it.
        let folder = |source: &str| -> Option<String> {
            let source = source.trim().trim_start_matches(".\\").replace('/', "\\");
            let source = source.trim_end_matches('\\');
            let folder = match source.rsplit_once('\\') {
                Some((folder, file)) if file.to_ascii_lowercase().ends_with(".inf") => folder,
                _ => source,
            };
            // Nothing above the folders of single drivers.
            let inside = folder.to_ascii_lowercase();
            (inside.starts_with("out-of-box drivers\\") && inside.matches('\\').count() >= 2)
                .then(|| folder.to_string())
        };
        let inside = |inner: &str, outer: &str| {
            format!("{inner}\\")
                .to_lowercase()
                .starts_with(&format!("{outer}\\").to_lowercase())
        };
        let kept: Vec<String> = doc
            .children_named("driver")
            .filter_map(|element| folder(&element.child_text("Source")))
            .collect();
        let mut wanted: Vec<String> = sources.iter().filter_map(|source| folder(source)).collect();
        wanted.sort_by_key(|path| path.to_lowercase());
        wanted.dedup_by(|a, b| a.eq_ignore_ascii_case(b));
        let (mut deleted, mut problems) = (0, Vec::new());
        for folder in wanted {
            if kept
                .iter()
                .any(|other| inside(other, &folder) || inside(&folder, other))
            {
                continue;
            }
            match self.resolve(&folder) {
                Ok(path) if path.is_dir() => match rdt_share::drivers::remove_tree(self.root(), &path) {
                    Ok(()) => deleted += 1,
                    Err(error) => problems.push(format!("{folder}: {error}")),
                },
                Ok(_) => {}
                Err(error) => problems.push(format!("{folder}: {error}")),
            }
        }
        Ok((deleted, problems))
    }

    fn package_dto(&self, element: &Element) -> PackageDto {
        let source = element.child_text("Source");
        PackageDto {
            guid: element.attr("guid").unwrap_or_default().to_string(),
            name: element.child_text("Name"),
            package_type: element.child_text("PackageType"),
            language: element.child_text("Language"),
            version: element.child_text("Version"),
            source: source.clone(),
            // MDT records the CAB itself. RDT-created entries use a folder.
            folder_exists: self.resolve(&source).is_ok_and(|path| {
                path.is_dir()
                    || (path.is_file()
                        && path
                            .extension()
                            .is_some_and(|ext| ext.eq_ignore_ascii_case("cab") || ext.eq_ignore_ascii_case("msu")))
            }),
        }
    }

    pub fn packages(&self) -> Result<Vec<PackageDto>> {
        let doc = self.load_doc("Packages.xml", "packages")?;
        Ok(doc
            .children_named("package")
            .map(|element| self.package_dto(element))
            .collect())
    }

    pub fn add_package(&self, input: &PackageInput) -> Result<PackageDto> {
        let name = require_text(&input.name, "package name")?;
        let folder = require_text(&input.folder, "package folder")?;
        let path = self.resolve(&folder)?;
        if !path.is_dir() {
            return Err(Error::Invalid(format!(
                "package folder '{folder}' does not exist in the share"
            )));
        }
        let source = Self::deploy_path(&folder);
        let package_type = if input.package_type.trim().is_empty() {
            "Package"
        } else {
            input.package_type.trim()
        };

        let mut doc = self.load_doc("Packages.xml", "packages")?;
        let guid = new_guid();
        let mut element = Element::new("package");
        element.set_attr("guid", &guid);
        element.set_attr("enable", "True");
        element.set_attr("hide", "False");
        push_child(&mut element, "Name", &name);
        push_child(&mut element, "Comments", "");
        push_child(&mut element, "PackageType", package_type);
        push_child(&mut element, "ProcessorArchitecture", "x64");
        push_child(&mut element, "Language", input.language.trim());
        push_child(&mut element, "PublicKeyToken", "");
        push_child(&mut element, "Version", input.version.trim());
        push_child(&mut element, "ProductName", &name);
        push_child(&mut element, "ProductVersion", input.version.trim());
        push_child(&mut element, "Source", &source);

        let dto = self.package_dto(&element);
        doc.children.push(Node::Element(element));
        self.save_doc("Packages.xml", &doc)?;
        Ok(dto)
    }

    pub fn delete_package(&self, guid: &str) -> Result<()> {
        let mut doc = self.load_doc("Packages.xml", "packages")?;
        let before = doc.children.len();
        let key = guid_key(guid);
        doc.children.retain(|node| {
            !matches!(node, Node::Element(e)
                if e.name == "package"
                    && guid_key(e.attr("guid").unwrap_or_default()) == key)
        });
        if doc.children.len() == before {
            return Err(Error::NotFound(format!("package {guid} not found")));
        }
        self.save_doc("Packages.xml", &doc)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn drivers_go_with_the_folders_that_nobody_else_uses() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        let write = |path: &str, text: &str| {
            let path = root.join(path);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(path, text).unwrap();
        };
        let entries = [
            ("a", r".\Out-of-Box Drivers\Net\one\one.inf"),
            ("b", r".\Out-of-Box Drivers\Net\two\first.inf"),
            ("c", r".\Out-of-Box Drivers\Net\two\second.INF"),
            ("d", r".\Out-of-Box Drivers\Net"),
            ("e", r".\Applications\Tool"),
            ("f", r"Out-of-Box Drivers\Video\card"),
        ];
        let text: String = entries
            .iter()
            .map(|(guid, source)| {
                format!("<driver guid=\"{{{guid}}}\"><Name>{guid}</Name><Source>{source}</Source></driver>")
            })
            .collect();
        write("Control/Drivers.xml", &format!("<drivers>{text}</drivers>"));
        write(
            "Control/DriverGroups.xml",
            "<groups><group guid=\"{g}\"><Name>Net</Name><Member>{A}</Member><Member>{b}</Member></group></groups>",
        );
        for file in [
            "Net/one/one.inf",
            "Net/two/first.inf",
            "Net/two/second.INF",
            "Video/card/x.inf",
        ] {
            write(&format!("Out-of-Box Drivers/{file}"), "x");
        }
        write("Applications/Tool/x", "x");
        let share = Share::new(root).unwrap();
        let there = |path: &str| root.join(path).exists();
        let guids = |list: &[&str]| list.iter().map(|guid| format!("{{{guid}}}")).collect::<Vec<_>>();

        // Without the choice every file stays.
        assert_eq!(share.remove_drivers(&guids(&["d", "e"]), false).unwrap().0, 0);
        assert!(there("Out-of-Box Drivers/Net/one") && there("Applications/Tool"));
        let groups = std::fs::read_to_string(root.join("Control/DriverGroups.xml")).unwrap();
        // The folder `two` is still used by the driver c.
        let (deleted, problems) = share.remove_drivers(&guids(&["A", "b", "gone"]), true).unwrap();
        assert_eq!((deleted, problems.len()), (1, 0));
        assert!(!there("Out-of-Box Drivers/Net/one") && there("Out-of-Box Drivers/Net/two/first.inf"));
        let after = std::fs::read_to_string(root.join("Control/DriverGroups.xml")).unwrap();
        assert!(groups.contains("<Member>") && !after.contains("<Member>") && after.contains("<Name>Net</Name>"));
        assert_eq!(share.remove_drivers(&guids(&["c", "f"]), true).unwrap().0, 2);
        assert!(
            there("Out-of-Box Drivers/Net")
                && !there("Out-of-Box Drivers/Net/two")
                && !there("Out-of-Box Drivers/Video/card")
        );
        assert!(share.drivers().unwrap().is_empty());
        assert!(
            share.remove_drivers(&guids(&["c"]), true).is_err(),
            "nothing of it is there"
        );
    }
}
