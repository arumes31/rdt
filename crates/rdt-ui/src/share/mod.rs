//! Deployment-share access for the UI: deployment control files, task sequences and
//! safe share-relative paths. The share on disk stays the only source of truth.
//!
//! Every write goes through [`write_atomic`]; unknown XML elements and
//! attributes are preserved because control documents are edited as a DOM.

use std::collections::HashMap;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};

use uuid::Uuid;

use crate::model::{
    ApplicationDto, ApplicationInput, CheckDto, DriverDto, DriverInput, MachineDto, MachineVariable,
    OperatingSystemDto, OperatingSystemInput, PackageDto, PackageInput, TaskSequenceDetail, TaskSequenceDto,
    TaskSequenceRequest,
};
use crate::ts;
use crate::xml::{Element, Node};

mod applications;
mod catalog;
mod detach;
mod duplicate;
mod lint;
mod machines;
mod replace;
mod restore;
mod site_release;
mod task_sequences;
mod wipes;

const APPLICATIONS: &str = "Applications";
const MACHINES: &str = "Machines.xml";
const TS_BODY: &str = "TS.xml";
const TS_INDEX: &str = "TaskSequences.xml";

#[derive(Debug)]
pub enum Error {
    Io(io::Error),
    Invalid(String),
    Xml(String),
    NotFound(String),
    Conflict(String),
}

impl std::fmt::Display for Error {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Error::Io(e) => write!(f, "{e}"),
            Error::Invalid(m) | Error::Xml(m) | Error::NotFound(m) | Error::Conflict(m) => f.write_str(m),
        }
    }
}

impl std::error::Error for Error {}

impl From<io::Error> for Error {
    fn from(e: io::Error) -> Self {
        Error::Io(e)
    }
}

pub type Result<T> = std::result::Result<T, Error>;

/// A legacy deployment share rooted at a local directory.
#[derive(Debug, Clone)]
pub struct Share {
    root: PathBuf,
    /// Holds the passwords the share keeps out of its files, when that is turned on.
    passwords: PathBuf,
}

/// Canonical paths on Windows carry a `\\?\` verbatim prefix; strip it for
/// display so the UI shows the path users recognise.
pub(crate) fn display_path(path: &Path) -> String {
    let text = path.display().to_string();
    text.strip_prefix(r"\\?\UNC\")
        .map(|rest| format!(r"\\{rest}"))
        .unwrap_or_else(|| text.strip_prefix(r"\\?\").unwrap_or(&text).to_string())
}

impl Share {
    pub fn new(root: &Path) -> Result<Self> {
        let root = root.canonicalize()?;
        if !root.is_dir() {
            return Err(Error::Invalid(format!("{} is not a directory", root.display())));
        }
        let passwords = crate::config::path("RDT_PASSWORDS_DIR").unwrap_or_else(rdt_share::passwords::default_folder);
        Ok(Share { root, passwords })
    }

    pub fn with_password_folder(mut self, folder: PathBuf) -> Self {
        self.passwords = folder;
        self
    }

    pub(crate) fn password_folder(&self) -> &Path {
        &self.passwords
    }

    pub(crate) fn store(&self) -> Result<Option<rdt_share::passwords::Store>> {
        Ok(rdt_share::passwords::Store::open(&self.root, &self.passwords)?)
    }

    pub fn root(&self) -> &Path {
        &self.root
    }

    pub fn display_root(&self) -> String {
        display_path(&self.root)
    }

    /// Resolve a share-relative path, rejecting absolute paths, drive letters
    /// and `..` segments. Backslashes are accepted for legacy-style input.
    pub fn resolve(&self, relative: &str) -> Result<PathBuf> {
        let trimmed = relative.trim();
        if trimmed.is_empty() {
            return Err(Error::Invalid("path is empty".into()));
        }
        if trimmed.starts_with('/') || trimmed.starts_with('\\') || trimmed.contains(':') {
            return Err(Error::Invalid(format!(
                "'{trimmed}' must be relative to the share root"
            )));
        }
        let mut path = self.root.clone();
        let mut segments = 0;
        for part in trimmed.split(['/', '\\']) {
            if part.is_empty() || part == "." {
                continue;
            }
            if part == ".." {
                return Err(Error::Invalid(format!("'{trimmed}' must not leave the share root")));
            }
            path.push(part);
            segments += 1;
        }
        if segments == 0 {
            return Err(Error::Invalid("path is empty".into()));
        }
        let rel = path
            .strip_prefix(&self.root)
            .map_err(|_| Error::Invalid("path left share root".into()))?;
        rdt_share::mutation::ensure_plain(&self.root, rel).map_err(|e| Error::Invalid(format!("'{trimmed}': {e}")))?;
        Ok(path)
    }

    fn deploy_path(relative: &str) -> String {
        let normalized = relative.replace('\\', "/");
        let parts: Vec<&str> = normalized.split('/').filter(|p| !p.is_empty() && *p != ".").collect();
        if parts.is_empty() {
            ".\\".to_string()
        } else {
            format!(".\\{}", parts.join("\\"))
        }
    }

    fn control_path(&self, file: &str) -> PathBuf {
        self.root.join("Control").join(file)
    }

    fn load_doc(&self, file: &str, root: &str) -> Result<Element> {
        let path = self.control_path(file);
        let text = match read_text(&path) {
            Err(Error::Io(e)) if e.kind() == io::ErrorKind::NotFound => return Ok(Element::new(root)),
            result => result?,
        };
        let doc = crate::xml::parse(&text).map_err(|e| Error::Xml(format!("Control/{file}: {e}")))?;
        let legacy_root = matches!(
            (file, root, doc.name.as_str()),
            ("TaskSequences.xml", "taskSequences", "tss") | ("OperatingSystems.xml", "operatingSystems", "oss")
        );
        if doc.name != root && !legacy_root {
            return Err(Error::Xml(format!(
                "Control/{file}: root element is <{}>, expected <{root}>",
                doc.name
            )));
        }
        Ok(doc)
    }

    fn save_doc(&self, file: &str, doc: &Element) -> Result<()> {
        crate::xml::validate_element(doc).map_err(Error::Invalid)?;
        self.write_control(&[(&self.control_path(file), Some(doc.write().as_bytes()))])?;
        Ok(())
    }

    pub(crate) fn write_control(&self, changes: &[(&Path, Option<&[u8]>)]) -> Result<()> {
        crate::passwords::write(self, changes)
    }

    // ----- selection profiles and settings ------------------------------

    pub fn selection_profiles(&self) -> Result<Vec<String>> {
        let doc = self.load_doc("SelectionProfiles.xml", "selectionProfiles")?;
        Ok(doc
            .children_named("selectionProfile")
            .map(|e| e.child_text("Name"))
            .filter(|name| !name.is_empty())
            .collect())
    }

    pub fn settings(&self, file: SettingFile) -> Result<String> {
        let path = self.control_path(file.name());
        match read_text(&path) {
            Err(Error::Io(e)) if e.kind() == io::ErrorKind::NotFound => Ok(String::new()),
            result => result,
        }
    }

    /// `section\nname` of the values in the store. Without the store the page still opens: a save says why it fails.
    pub(crate) fn stored_settings(&self, file: SettingFile) -> Result<Vec<String>> {
        let Ok(Some(store)) = self.store() else {
            return Ok(Vec::new());
        };
        let names = store.names(&format!("Control/{}", file.name()))?;
        let plain = |section: &str| section.trim_start_matches(rdt_share::passwords::BOOTSTRAP).to_string();
        Ok(names
            .iter()
            .map(|(section, name)| format!("{}\n{name}", plain(section)).to_lowercase())
            .collect())
    }

    /// Stored passwords whose line is missing in `content`.
    pub(crate) fn lost_settings(&self, file: SettingFile, content: &str) -> Result<Vec<String>> {
        match self.store()? {
            Some(store) => Ok(store.lost(&format!("Control/{}", file.name()), content)?),
            None => Ok(Vec::new()),
        }
    }

    pub fn save_settings(&self, file: SettingFile, content: &str) -> Result<()> {
        if content.len() > 1024 * 1024 {
            return Err(Error::Invalid("settings file is too large".into()));
        }
        let normalized = content.replace("\r\n", "\n").replace('\n', "\r\n");
        self.write_control(&[(&self.control_path(file.name()), Some(normalized.as_bytes()))])?;
        Ok(())
    }

    // ----- dashboard health ---------------------------------------------

    pub(crate) fn checks(&self, os: &[OperatingSystemDto], ts: &[TaskSequenceDto]) -> Vec<CheckDto> {
        let mut checks = Vec::new();
        if !self.root.join("Control").is_dir() {
            checks.push(CheckDto {
                level: "error",
                page: "",
                message: "Control folder is missing; this does not look like a deployment share".into(),
            });
        }
        if !self.root.join("Scripts").is_dir() {
            checks.push(CheckDto {
                level: "warn",
                page: "",
                message: "Scripts folder is missing; run `rdt share update` before deploying".into(),
            });
        }
        if !self.root.join("Control").join("CustomSettings.ini").is_file() {
            checks.push(CheckDto {
                level: "warn",
                page: "settings",
                message: "CustomSettings.ini is missing; default rules will be used".into(),
            });
        }
        if os.is_empty() {
            checks.push(CheckDto {
                level: "warn",
                page: "operating-systems",
                message: "No operating systems are registered yet".into(),
            });
        } else {
            let missing = os.iter().filter(|o| !o.exists).count();
            if missing > 0 {
                checks.push(CheckDto {
                    level: "warn",
                    page: "operating-systems",
                    message: format!("{missing} operating system image(s) are missing from the share"),
                });
            }
        }
        if ts.is_empty() {
            checks.push(CheckDto {
                level: "warn",
                page: "task-sequences",
                message: "No task sequences yet. Create one to start deploying".into(),
            });
        } else {
            for sequence in ts.iter().filter(|t| !t.parseable) {
                let issue = if sequence.exists {
                    "invalid XML"
                } else {
                    "missing TS.xml"
                };
                checks.push(CheckDto {
                    level: "error",
                    page: "task-sequences",
                    message: format!("{}: {issue}", sequence.path),
                });
            }
            // Built before the wizard steps: the deployment succeeds and installs none of the chosen applications.
            let old = ts
                .iter()
                .filter(|t| t.editable && !t.steps.iter().any(|s| s.detail == ts::WIZARD_APPLICATIONS))
                .count();
            if old > 0 {
                checks.push(CheckDto {
                        level: "warn",
                        page: "task-sequences",
                        message: format!(
                            "{old} task sequence(s) do not install the applications chosen in the deployment wizard; open and save them once"
                        ),
                    });
            }
        }
        if checks.is_empty() {
            checks.push(CheckDto {
                level: "ok",
                page: "",
                message: "Share layout looks healthy".into(),
            });
        }
        checks
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SettingFile {
    CustomSettings,
    Bootstrap,
}

impl SettingFile {
    pub fn parse(name: &str) -> Option<Self> {
        match name.to_ascii_lowercase().as_str() {
            "customsettings" | "customsettings.ini" => Some(SettingFile::CustomSettings),
            "bootstrap" | "bootstrap.ini" => Some(SettingFile::Bootstrap),
            _ => None,
        }
    }

    pub fn name(self) -> &'static str {
        match self {
            SettingFile::CustomSettings => "CustomSettings.ini",
            SettingFile::Bootstrap => "Bootstrap.ini",
        }
    }
}

/// Rewrite a `utf-16`, `utf-16le` or `utf-16be` XML declaration to `utf-8`.
pub(crate) fn normalize_xml_decl(text: &str) -> String {
    let text = text.strip_prefix('\u{feff}').unwrap_or(text);
    let decl_end = if text.starts_with("<?xml") {
        text.find("?>").unwrap_or(0)
    } else {
        return text.to_string();
    };
    let lower = text[..decl_end].to_ascii_lowercase();
    for enc in ["utf-16le", "utf-16be", "utf-16"] {
        if let Some(at) = lower.find(enc) {
            return format!("{}utf-8{}", &text[..at], &text[at + enc.len()..]);
        }
    }
    text.to_string()
}

/// Read a share file that Deployment Workbench may have saved as UTF-16; RDT writes it back as UTF-8.
fn read_text(path: &Path) -> Result<String> {
    decode(path, fs::read(path)?)
}

fn decode(path: &Path, bytes: Vec<u8>) -> Result<String> {
    let text = rdt_share::settings::decode_text(bytes)
        .map_err(|e| Error::Io(io::Error::new(e.kind(), format!("{}: {e}", path.display()))))?;
    Ok(normalize_xml_decl(&text))
}

fn new_guid() -> String {
    format!("{{{}}}", Uuid::new_v4().to_string().to_uppercase())
}

/// Tells two versions of a catalog entry apart.
fn revision(element: &Element) -> String {
    rdt_agent::util::sha256(element.write().as_bytes())[..16].to_string()
}

pub(crate) fn changed_since(what: &str) -> Error {
    Error::Conflict(format!(
        "somebody else changed this {what} since you opened it; copy what you need and open it again"
    ))
}

pub(crate) fn guid_key(value: &str) -> String {
    value.trim().trim_matches(['{', '}']).to_ascii_uppercase()
}

fn parse_bool(value: &str) -> bool {
    matches!(value.trim().to_ascii_lowercase().as_str(), "true" | "yes" | "1")
}

fn bool_text(value: bool) -> &'static str {
    if value {
        "True"
    } else {
        "False"
    }
}

fn require_text(value: &str, what: &str) -> Result<String> {
    let value = value.trim();
    if value.is_empty() {
        return Err(Error::Invalid(format!("{what} is required")));
    }
    Ok(value.to_string())
}

/// Validate a single directory-name component used in `Control\<ID>` or
/// `Applications\<name>`. Rejects traversal, separators and Windows-reserved
/// names so the UI can never create an unusable or escaping path.
pub fn validate_component(value: &str) -> Result<String> {
    let value = require_text(value, "name")?;
    if value.len() > 80 {
        return Err(Error::Invalid("name is longer than 80 characters".into()));
    }
    if value.ends_with('.') || value.ends_with(' ') {
        return Err(Error::Invalid("name must not end with a dot or space".into()));
    }
    if let Some(bad) = value.chars().find(|c| c.is_control() || "<>:\"/\\|?*".contains(*c)) {
        return Err(Error::Invalid(format!("name contains an invalid character '{bad}'")));
    }
    let stem = value.split('.').next().unwrap_or(&value).to_ascii_uppercase();
    const RESERVED: &[&str] = &[
        "CON", "PRN", "AUX", "NUL", "COM1", "COM2", "COM3", "COM4", "COM5", "COM6", "COM7", "COM8", "COM9", "LPT1",
        "LPT2", "LPT3", "LPT4", "LPT5", "LPT6", "LPT7", "LPT8", "LPT9",
    ];
    if RESERVED.contains(&stem.as_str()) {
        return Err(Error::Invalid(format!("'{value}' is a reserved name")));
    }
    Ok(value)
}

fn push_child(parent: &mut Element, name: &str, value: &str) {
    let mut element = Element::new(name);
    element.set_text(value);
    parent.children.push(Node::Element(element));
}

fn push_platforms(parent: &mut Element, platforms: &[String]) -> Result<()> {
    if platforms.is_empty()
        || platforms
            .iter()
            .any(|p| !matches!(p.to_ascii_lowercase().as_str(), "x64" | "x86"))
    {
        return Err(Error::Invalid(
            "select at least one supported platform (x86 or x64)".into(),
        ));
    }
    parent.set_child_list("SupportedPlatform", platforms);
    Ok(())
}

pub use detach::Removed;
pub use rdt_share::mutation::write_atomic;
pub use replace::Replaced;

#[cfg(test)]
mod tests {
    use super::*;

    fn utf16(text: &str) -> Vec<u8> {
        [0xFF, 0xFE]
            .into_iter()
            .chain(text.encode_utf16().flat_map(u16::to_le_bytes))
            .collect()
    }

    #[test]
    fn mdt_package_sources_can_point_to_a_cab() {
        let dir = tempfile::tempdir().unwrap();
        let control = dir.path().join("Control");
        let packages = dir.path().join("Packages");
        fs::create_dir_all(&control).unwrap();
        fs::create_dir_all(&packages).unwrap();
        fs::write(packages.join("present.cab"), "").unwrap();
        fs::write(
            control.join("Packages.xml"),
            r#"<packages>
<package guid="{1}"><Source>.\Packages\present.cab</Source></package>
<package guid="{2}"><Source>.\Packages\missing.cab</Source></package>
<package guid="{3}"><Source>.\Packages</Source></package>
</packages>"#,
        )
        .unwrap();
        let share = Share::new(dir.path()).unwrap();

        assert_eq!(
            share
                .packages()
                .unwrap()
                .iter()
                .map(|package| package.folder_exists)
                .collect::<Vec<_>>(),
            [true, false, true]
        );
    }

    #[test]
    fn driver_availability_accepts_imported_inf_paths() {
        let dir = tempfile::tempdir().unwrap();
        let drivers = dir.path().join("Out-of-Box Drivers");
        fs::create_dir_all(dir.path().join("Control")).unwrap();
        fs::create_dir_all(drivers.join("package")).unwrap();
        fs::write(drivers.join("package/driver.INF"), "").unwrap();
        fs::write(drivers.join("package/driver.sys"), "").unwrap();
        fs::write(
            dir.path().join("Control/Drivers.xml"),
            r#"<drivers>
<driver guid="{1}"><Source>.\Out-of-Box Drivers\package\driver.INF</Source></driver>
<driver guid="{2}"><Source>.\Out-of-Box Drivers\package\missing.inf</Source></driver>
<driver guid="{3}"><Source>.\Out-of-Box Drivers\package\driver.sys</Source></driver>
<driver guid="{4}"><Source>.\Out-of-Box Drivers\package</Source></driver>
</drivers>"#,
        )
        .unwrap();
        let share = Share::new(dir.path()).unwrap();

        assert_eq!(
            share
                .drivers()
                .unwrap()
                .iter()
                .map(|driver| driver.folder_exists)
                .collect::<Vec<_>>(),
            [true, false, false, true]
        );
    }

    #[test]
    fn application_availability_uses_source_or_working_directory() {
        let dir = tempfile::tempdir().unwrap();
        fs::create_dir_all(dir.path().join("Control")).unwrap();
        for folder in ["nested/installer", "short-name"] {
            fs::create_dir_all(dir.path().join("Applications").join(folder)).unwrap();
        }
        fs::write(
            dir.path().join("Control/Applications.xml"),
            r#"<applications>
<application guid="{1}"><ShortName>other-name</ShortName><Source>.\Applications\nested\installer</Source></application>
<application guid="{2}"><ShortName>short-name</ShortName><Source>.\Applications\missing</Source></application>
<application guid="{3}"><ShortName>short-name</ShortName></application>
<application guid="{4}"><ShortName>other-name</ShortName><WorkingDirectory>.\Applications\nested\installer</WorkingDirectory></application>
<application guid="{5}"><ShortName>short-name</ShortName><WorkingDirectory>.\Applications\missing</WorkingDirectory></application>
</applications>"#,
        )
        .unwrap();
        let share = Share::new(dir.path()).unwrap();

        assert_eq!(
            share
                .applications()
                .unwrap()
                .iter()
                .map(|app| app.folder_exists)
                .collect::<Vec<_>>(),
            [true, false, true, true, false]
        );
    }

    #[test]
    fn removing_an_application_also_removes_its_folder_membership() {
        let dir = tempfile::tempdir().unwrap();
        let control = dir.path().join("Control");
        fs::create_dir_all(&control).unwrap();
        fs::write(
            control.join("Applications.xml"),
            r#"<applications><application guid="{1}"/><application guid="{2}"/></applications>"#,
        )
        .unwrap();
        fs::write(
            control.join("ApplicationGroups.xml"),
            r#"<groups><group guid="{3}"><Name>Utilities</Name><Member>{1}</Member><Member>{2}</Member></group></groups>"#,
        )
        .unwrap();
        let share = Share::new(dir.path()).unwrap();

        share.delete_application("{1}").unwrap();

        let groups = share.load_doc("ApplicationGroups.xml", "groups").unwrap();
        let members: Vec<_> = groups
            .children_named("group")
            .next()
            .unwrap()
            .children_named("Member")
            .map(Element::text)
            .collect();
        assert_eq!(members, ["{2}"]);
    }

    #[test]
    fn legacy_mdt_catalog_roots_are_read_and_preserved() {
        let dir = tempfile::tempdir().unwrap();
        let control = dir.path().join("Control");
        fs::create_dir_all(&control).unwrap();
        fs::write(
            control.join("TaskSequences.xml"),
            r#"<tss><ts guid="{1}"><ID>LAB</ID><Name>Lab sequence</Name></ts></tss>"#,
        )
        .unwrap();
        fs::write(
            control.join("OperatingSystems.xml"),
            r#"<oss><os guid="{2}"><Name>Lab image</Name><ImageIndex>1</ImageIndex></os></oss>"#,
        )
        .unwrap();
        let share = Share::new(dir.path()).unwrap();

        assert_eq!(share.task_sequences().unwrap()[0].id, "LAB");
        assert_eq!(share.operating_systems().unwrap()[0].name, "Lab image");

        for (file, expected, legacy) in [
            ("TaskSequences.xml", "taskSequences", "tss"),
            ("OperatingSystems.xml", "operatingSystems", "oss"),
        ] {
            let doc = share.load_doc(file, expected).unwrap();
            share.save_doc(file, &doc).unwrap();
            let saved = fs::read_to_string(control.join(file)).unwrap();
            assert_eq!(crate::xml::parse(&saved).unwrap().name, legacy);
        }
        assert!(share.load_doc("OperatingSystems.xml", "taskSequences").is_err());
    }

    #[test]
    fn utf16_share_files_are_read_and_saved_back_as_utf8() {
        let dir = tempfile::tempdir().unwrap();
        let control = dir.path().join("Control");
        fs::create_dir_all(control.join("SEQ")).unwrap();
        fs::write(
            control.join("CustomSettings.ini"),
            utf16("[Settings]\r\nPriority=Default\r\n"),
        )
        .unwrap();
        let apps = "<?xml version=\"1.0\" encoding=\"utf-16\"?>\r\n<applications><application guid=\"{1}\"><Name>7-Zip</Name><ShortName>7-Zip</ShortName></application></applications>";
        fs::write(control.join("Applications.xml"), utf16(apps)).unwrap();
        let index = "<?xml version=\"1.0\" encoding=\"utf-16\"?><taskSequences><ts guid=\"{2}\"><ID>SEQ</ID><Name>Seq</Name></ts></taskSequences>";
        fs::write(control.join("TaskSequences.xml"), utf16(index)).unwrap();
        let body = "<?xml version=\"1.0\" encoding=\"utf-16\"?><sequence name=\"Seq\"></sequence>";
        fs::write(control.join("SEQ").join("TS.xml"), utf16(body)).unwrap();
        let share = Share::new(dir.path()).unwrap();

        assert!(share
            .settings(SettingFile::CustomSettings)
            .unwrap()
            .starts_with("[Settings]"));
        assert!(share.task_sequences().unwrap()[0].parseable);
        let detail = share.task_sequence("SEQ").unwrap();
        assert!(detail.xml.contains("encoding=\"utf-8\""), "{}", detail.xml);
        assert_eq!(share.applications().unwrap()[0].name, "7-Zip");
        let input: ApplicationInput = serde_json::from_str("{\"name\":\"Notepad++\"}").unwrap();
        share.add_application(&input).unwrap();
        assert_eq!(share.applications().unwrap().len(), 2);
        let saved = fs::read_to_string(control.join("Applications.xml")).unwrap();
        assert!(saved.starts_with("<?xml version=\"1.0\" encoding=\"utf-8\"?>"));
    }
}
