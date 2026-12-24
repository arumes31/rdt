//! Pre-staged machine records (`Control\\Machines.xml`).

use super::*;

/// The catalog while records change. Nothing is written before [`Share::save_machines`].
pub(crate) struct MachineEdit {
    doc: Element,
    applications: Element,
    /// The records of `doc`.
    known: Vec<MachineDto>,
}

impl MachineEdit {
    pub(crate) fn known(&self) -> &[MachineDto] {
        &self.known
    }

    /// Validate `input` and insert it (guid `None`) or replace the record `guid`. Returns its GUID.
    pub(crate) fn put(&mut self, guid: Option<&str>, input: &MachineDto) -> Result<String> {
        let mut record = normalize_machine(input)?;
        for app in &mut record.applications {
            *app = self
                .applications
                .children_named("application")
                .find_map(|a| {
                    let g = a.attr("guid").unwrap_or_default();
                    (guid_key(g) == guid_key(app)).then(|| g.to_string())
                })
                .ok_or_else(|| Error::Invalid(format!("application {app} does not exist")))?;
        }
        let key = guid.map(guid_key);
        let own = |m: &MachineDto| Some(guid_key(&m.guid)) == key;
        let at = match guid {
            Some(g) => {
                let at = self.known.iter().position(own);
                Some(at.ok_or_else(|| Error::NotFound(format!("machine {g} not found")))?)
            }
            None => None,
        };
        if let Some(now) = at.map(|at| &self.known[at]) {
            if !input.revision.is_empty() && input.revision != now.revision {
                return Err(changed_since("machine"));
            }
        }
        for other in self.known.iter().filter(|m| !own(m)) {
            if let Some(id) = shared_identifier(&record, other) {
                return Err(Error::Conflict(format!(
                    "identifier {id} is already used by machine {}",
                    other.guid
                )));
            }
        }
        record.guid = guid.map_or_else(new_guid, |guid| format!("{{{}}}", guid_key(guid)));
        let element = machine_element(&record);
        crate::xml::validate_element(&element).map_err(Error::Invalid)?;
        match at {
            Some(at) => {
                let mut records = self.doc.children.iter_mut().filter_map(|node| match node {
                    Node::Element(e) if e.name == "machine" => Some(e),
                    _ => None,
                });
                let old = records.nth(at).expect("known has the records of the document in order");
                old.children.retain(|n| {
                    !matches!(n,Node::Element(e) if matches!(e.name.as_str(),
                    "Description"|"SerialNumber"|"UUID"|"AssetTag"|"MACAddress"|"variables"|"applications"))
                });
                old.children.extend(element.children);
                self.known[at] = Share::machine_dto(old);
            }
            None => {
                self.known.push(Share::machine_dto(&element));
                self.doc.children.push(Node::Element(element));
            }
        }
        Ok(record.guid)
    }
}

impl Share {
    fn machine_dto(element: &Element) -> MachineDto {
        MachineDto {
            revision: revision(element),
            guid: element.attr("guid").unwrap_or_default().to_string(),
            description: element.child_text("Description"),
            serial_number: element.child_text("SerialNumber"),
            uuid: element.child_text("UUID"),
            asset_tag: element.child_text("AssetTag"),
            mac_addresses: element.children_named("MACAddress").map(Element::text).collect(),
            variables: element
                .child("variables")
                .map(|v| {
                    v.children_named("variable")
                        .map(|e| MachineVariable {
                            name: e.attr("name").unwrap_or_default().to_string(),
                            value: e.text(),
                        })
                        .collect()
                })
                .unwrap_or_default(),
            applications: element
                .child("applications")
                .map(|a| a.children_named("application").map(Element::text).collect())
                .unwrap_or_default(),
            stored: Vec::new(),
        }
    }

    pub fn machines(&self) -> Result<Vec<MachineDto>> {
        let doc = self.load_doc(MACHINES, "machines")?;
        let mut machines: Vec<MachineDto> = doc.children_named("machine").map(Self::machine_dto).collect();
        // Without the store the list still opens. A save says why it fails.
        if let Ok(Some(store)) = self.store() {
            for (section, name) in store.names("Control/Machines.xml")? {
                let guid = section.trim_start_matches("machine:");
                if let Some(machine) = machines.iter_mut().find(|m| m.guid.eq_ignore_ascii_case(guid)) {
                    machine.stored.push(name);
                }
            }
        }
        Ok(machines)
    }

    pub fn machine(&self, guid: &str) -> Result<MachineDto> {
        self.machines()?
            .into_iter()
            .find(|m| guid_key(&m.guid) == guid_key(guid))
            .ok_or_else(|| Error::NotFound(format!("machine {guid} not found")))
    }

    pub fn add_machine(&self, input: &MachineDto) -> Result<MachineDto> {
        self.save_machine(None, input)
    }

    pub(crate) fn edit_machines(&self) -> Result<MachineEdit> {
        let doc = self.load_doc(MACHINES, "machines")?;
        Ok(MachineEdit {
            known: doc.children_named("machine").map(Self::machine_dto).collect(),
            applications: self.load_doc("Applications.xml", "applications")?,
            doc,
        })
    }

    pub(crate) fn save_machines(&self, edit: &MachineEdit) -> Result<()> {
        self.save_doc(MACHINES, &edit.doc)
    }

    pub fn update_machine(&self, guid: &str, input: &MachineDto) -> Result<MachineDto> {
        self.save_machine(Some(guid), input)
    }

    fn save_machine(&self, guid: Option<&str>, input: &MachineDto) -> Result<MachineDto> {
        let mut edit = self.edit_machines()?;
        let guid = edit.put(guid, input)?;
        self.save_machines(&edit)?;
        self.machine(&guid)
    }

    pub fn delete_machine(&self, guid: &str) -> Result<()> {
        let mut doc = self.load_doc(MACHINES, "machines")?;
        let before = doc.children.len();
        doc.children.retain(|node| {
            !matches!(node, Node::Element(e)
                if e.name == "machine" && guid_key(e.attr("guid").unwrap_or_default()) == guid_key(guid))
        });
        if doc.children.len() == before {
            return Err(Error::NotFound(format!("machine {guid} not found")));
        }
        self.save_doc(MACHINES, &doc)
    }
}

/// Normalise a MAC address to `AA:BB:CC:DD:EE:FF`. Accepts `:`, `-`, `.` or no separators.
fn normalize_mac(value: &str) -> Result<String> {
    let hex: String = value.trim().chars().filter(|c| !matches!(c, ':' | '-' | '.')).collect();
    if hex.len() != 12 || !hex.chars().all(|c| c.is_ascii_hexdigit()) {
        return Err(Error::Invalid(format!("'{}' is not a MAC address", value.trim())));
    }
    let hex = hex.to_ascii_uppercase();
    if matches!(hex.as_str(), "000000000000" | "FFFFFFFFFFFF") {
        return Err(Error::Invalid(
            "zero and broadcast MAC addresses cannot identify a machine".into(),
        ));
    }
    Ok(hex
        .as_bytes()
        .chunks(2)
        .map(|pair| std::str::from_utf8(pair).unwrap_or_default())
        .collect::<Vec<_>>()
        .join(":"))
}

/// Trim and validate a machine record coming from the API.
fn normalize_machine(input: &MachineDto) -> Result<MachineDto> {
    let mut macs: Vec<String> = Vec::new();
    for mac in input.mac_addresses.iter().filter(|m| !m.trim().is_empty()) {
        let mac = normalize_mac(mac)?;
        if !macs.contains(&mac) {
            macs.push(mac);
        }
    }
    let mut variables: Vec<MachineVariable> = Vec::new();
    for var in &input.variables {
        let name = var.name.trim();
        if name.is_empty() && var.value.trim().is_empty() {
            continue;
        }
        if name.is_empty() || !name.chars().all(|c| c.is_ascii_alphanumeric() || c == '_') {
            return Err(Error::Invalid(format!("'{name}' is not a valid variable name")));
        }
        if variables.iter().any(|v| v.name.eq_ignore_ascii_case(name)) {
            return Err(Error::Invalid(format!("variable {name} is set twice")));
        }
        variables.push(MachineVariable {
            name: name.to_string(),
            value: var.value.trim().to_string(),
        });
    }
    let mut applications: Vec<String> = Vec::new();
    for app in input.applications.iter().map(|a| a.trim()).filter(|a| !a.is_empty()) {
        if !applications.iter().any(|a| guid_key(a) == guid_key(app)) {
            applications.push(app.to_string());
        }
    }
    let record = MachineDto {
        guid: String::new(),
        description: input.description.trim().to_string(),
        serial_number: input.serial_number.trim().to_string(),
        uuid: input.uuid.trim().to_string(),
        asset_tag: input.asset_tag.trim().to_string(),
        mac_addresses: macs,
        variables,
        applications,
        stored: Vec::new(),
        revision: String::new(),
    };
    if record.serial_number.is_empty() && record.uuid.is_empty() && record.mac_addresses.is_empty() {
        return Err(Error::Invalid(
            "a machine needs a serial number, UUID or usable MAC address".into(),
        ));
    }
    Ok(record)
}

/// The first identifier two records share, if any (compared case-insensitively).
fn shared_identifier(a: &MachineDto, b: &MachineDto) -> Option<String> {
    let same = |x: &str, y: &str| !x.is_empty() && x.eq_ignore_ascii_case(y);
    if same(&a.serial_number, &b.serial_number) {
        return Some(format!("serial number {}", a.serial_number));
    }
    if same(&a.uuid, &b.uuid) {
        return Some(format!("UUID {}", a.uuid));
    }
    if same(&a.asset_tag, &b.asset_tag) {
        return Some(format!("asset tag {}", a.asset_tag));
    }
    let mac_key = |m: &str| normalize_mac(m).ok().unwrap_or_else(|| m.trim().to_ascii_uppercase());
    a.mac_addresses
        .iter()
        .find(|mac| {
            let key = mac_key(mac);
            b.mac_addresses.iter().any(|other| mac_key(other) == key)
        })
        .map(|mac| format!("MAC address {mac}"))
}

fn machine_element(record: &MachineDto) -> Element {
    let mut element = Element::new("machine");
    element.set_attr("guid", &record.guid);
    push_child(&mut element, "Description", &record.description);
    push_child(&mut element, "SerialNumber", &record.serial_number);
    push_child(&mut element, "UUID", &record.uuid);
    push_child(&mut element, "AssetTag", &record.asset_tag);
    for mac in &record.mac_addresses {
        push_child(&mut element, "MACAddress", mac);
    }
    let mut variables = Element::new("variables");
    for var in &record.variables {
        let mut child = Element::new("variable");
        child.set_attr("name", &var.name);
        child.set_text(&var.value);
        variables.children.push(Node::Element(child));
    }
    element.children.push(Node::Element(variables));
    let mut applications = Element::new("applications");
    for app in &record.applications {
        push_child(&mut applications, "application", app);
    }
    element.children.push(Node::Element(applications));
    element
}
