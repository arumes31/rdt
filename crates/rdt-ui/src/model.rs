//! JSON shapes exchanged with the SPA. Field names are camelCase so the
//! browser code stays idiomatic; the legacy XML underneath keeps its own names.

use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct StateDto {
    pub share: String,
    pub ok: bool,
    pub read_only: bool,
    /// The profile of the user, or whose token it is.
    pub role: String,
    pub role_name: String,
    /// May look at the console the way others see it.
    pub can_view: bool,
    pub rights: Vec<&'static str>,
    /// The name of whoever signed in. `None` with a token of the server.
    pub user: Option<String>,
    pub version: String,
    pub counts: Counts,
    pub checks: Vec<CheckDto>,
    pub selection_profiles: Vec<String>,
    /// The shares of the switcher; empty or one entry when there is nothing to switch to.
    pub shares: Vec<crate::shares::ShareLink>,
    pub current_share: String,
}

#[derive(Debug, Clone, Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Counts {
    pub task_sequences: usize,
    pub applications: usize,
    pub drivers: usize,
    pub packages: usize,
    pub operating_systems: usize,
}

#[derive(Debug, Clone, Serialize)]
pub struct CheckDto {
    pub level: &'static str,
    /// The page of the UI where it can be fixed, or empty.
    pub page: &'static str,
    pub message: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ApplicationDto {
    pub guid: String,
    pub name: String,
    #[serde(default)]
    pub short_name: String,
    #[serde(default)]
    pub display_name: String,
    #[serde(default)]
    pub version: String,
    #[serde(default)]
    pub publisher: String,
    #[serde(default)]
    pub language: String,
    #[serde(default)]
    pub source: String,
    #[serde(default)]
    pub command_line: String,
    #[serde(default)]
    pub working_directory: String,
    #[serde(default)]
    pub uninstall_key: String,
    #[serde(default)]
    pub comments: String,
    #[serde(default)]
    pub reboot: bool,
    #[serde(default)]
    pub platforms: Vec<String>,
    /// GUIDs this application installs first. A customer profile is an application
    /// that only has dependencies (a bundle).
    #[serde(default)]
    pub dependencies: Vec<String>,
    /// Further folders of the share it reads. A site agent fetches them with the application.
    #[serde(default)]
    pub content_paths: Vec<String>,
    /// GUID of the application that takes its place. The engine follows it.
    #[serde(default)]
    pub replaced_by: String,
    /// Remove this version from a PC before the one in `replaced_by` is installed.
    #[serde(default)]
    pub uninstall_replaced: bool,
    /// How to remove it. Without one the engine asks Windows by `uninstall_key`.
    #[serde(default)]
    pub uninstall_command: String,
    /// Whether its winget installer is kept on the share: `prefer`, `only` or empty.
    #[serde(default)]
    pub winget_cache: String,
    /// It needs the path of the share and is never run from a copy on the PC.
    #[serde(default)]
    pub run_from_share: bool,
    #[serde(default)]
    pub folder_exists: bool,
    /// Sites that get it besides the main share: none, `all`, or their IDs.
    #[serde(default)]
    pub sites: Vec<String>,
    /// Changes with the entry. Sent back with an edit, it keeps that from undoing somebody else's.
    #[serde(default)]
    pub revision: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ApplicationInput {
    pub name: String,
    #[serde(default)]
    pub short_name: String,
    #[serde(default)]
    pub version: String,
    #[serde(default)]
    pub publisher: String,
    #[serde(default)]
    pub language: String,
    #[serde(default)]
    pub command_line: String,
    #[serde(default)]
    pub working_directory: String,
    #[serde(default)]
    pub uninstall_key: String,
    #[serde(default)]
    pub comments: String,
    #[serde(default)]
    pub reboot: bool,
    #[serde(default = "default_platforms")]
    pub platforms: Vec<String>,
    /// Left out, an update keeps the dependencies the application has.
    #[serde(default)]
    pub dependencies: Option<Vec<String>>,
    /// Left out, an update keeps the paths the application has.
    #[serde(default)]
    pub content_paths: Option<Vec<String>>,
    /// Left out, an update keeps what the application has. The same goes for `run_from_share`.
    #[serde(default)]
    pub uninstall_command: Option<String>,
    #[serde(default)]
    pub run_from_share: Option<bool>,
    /// Left out, an update keeps the sites, and a new application stays on the main share.
    #[serde(default)]
    pub sites: Option<Vec<String>>,
    /// Of the entry the edits started from. Left out, an update replaces whatever is there.
    #[serde(default)]
    pub revision: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct OperatingSystemDto {
    pub guid: String,
    pub name: String,
    #[serde(default)]
    pub description: String,
    #[serde(default)]
    pub platform: String,
    #[serde(default)]
    pub image_file: String,
    #[serde(default)]
    pub image_index: String,
    #[serde(default)]
    pub image_name: String,
    #[serde(default)]
    pub exists: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct OperatingSystemInput {
    pub name: String,
    #[serde(default)]
    pub description: String,
    #[serde(default)]
    pub platform: String,
    pub image_file: String,
    pub image_index: String,
    #[serde(default)]
    pub image_name: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DriverDto {
    pub guid: String,
    pub name: String,
    #[serde(default)]
    pub manufacturer: String,
    #[serde(default)]
    pub version: String,
    #[serde(default)]
    pub class: String,
    #[serde(default)]
    pub date: String,
    #[serde(default)]
    pub source: String,
    #[serde(default)]
    pub platforms: Vec<String>,
    #[serde(default)]
    pub folder_exists: bool,
    /// When a PC last needed it. Only the list says so.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_used: Option<u64>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DriverInput {
    pub name: String,
    pub folder: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PackageDto {
    pub guid: String,
    pub name: String,
    #[serde(default)]
    pub package_type: String,
    #[serde(default)]
    pub language: String,
    #[serde(default)]
    pub version: String,
    #[serde(default)]
    pub source: String,
    #[serde(default)]
    pub folder_exists: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PackageInput {
    pub name: String,
    pub folder: String,
    #[serde(default)]
    pub version: String,
    #[serde(default)]
    pub language: String,
    #[serde(default)]
    pub package_type: String,
}

/// Wizard payload. `driverProfile` mirrors legacy: null/empty means no driver
/// step, `"All Drivers"` means every driver, anything else a selection profile.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TaskSequenceRequest {
    #[serde(default)]
    pub minimum_tpm_version: Option<String>,
    pub name: String,
    #[serde(default)]
    pub id: String,
    #[serde(default)]
    pub description: String,
    pub os_guid: String,
    #[serde(default)]
    pub applications: Vec<String>,
    #[serde(default)]
    pub driver_profile: Option<String>,
    #[serde(default)]
    pub offline_updates: bool,
    #[serde(default)]
    pub online_updates: bool,
    /// BIOS and firmware updates with the vendor's tool, after the applications.
    #[serde(default)]
    pub firmware_update: bool,
    #[serde(default)]
    pub capture: bool,
    /// Remove the built-in Windows apps chosen for the image.
    #[serde(default)]
    pub remove_apps: bool,
    /// Check the finished PC against the Compliance rules.
    #[serde(default)]
    pub compliance: bool,
    /// Left out, an update keeps the sites, and a new sequence stays on the main share.
    #[serde(default, skip_serializing)]
    pub sites: Option<Vec<String>>,
    /// Of the sequence the edits started from. Left out, an update replaces whatever is there.
    #[serde(default, skip_serializing)]
    pub revision: Option<String>,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct StepDto {
    pub kind: String,
    pub name: String,
    pub detail: String,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct TaskSequenceDto {
    pub id: String,
    pub name: String,
    #[serde(default)]
    pub description: String,
    #[serde(default)]
    pub version: String,
    #[serde(default)]
    pub template: String,
    pub path: String,
    pub exists: bool,
    pub parseable: bool,
    pub editable: bool,
    #[serde(default)]
    pub os_guid: String,
    #[serde(default)]
    pub os_name: String,
    pub application_count: usize,
    /// GUIDs in installation order, for imported sequences too.
    pub applications: Vec<String>,
    #[serde(default)]
    pub driver_profile: Option<String>,
    pub offline_updates: bool,
    pub online_updates: bool,
    pub capture: bool,
    /// Sites that get it besides the main share: none, `all`, or their IDs.
    pub sites: Vec<String>,
    pub steps: Vec<StepDto>,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct TaskSequenceDetail {
    #[serde(flatten)]
    pub summary: TaskSequenceDto,
    pub xml: String,
    /// Hash of `xml`, to send back with an edit.
    pub revision: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub request: Option<TaskSequenceRequest>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TaskSequenceXmlInput {
    pub xml: String,
    #[serde(default)]
    pub revision: Option<String>,
}

/// A pre-staged machine record (`Control\Machines.xml`). The same shape is
/// used for input (guid ignored) and output.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MachineDto {
    #[serde(default)]
    pub guid: String,
    #[serde(default)]
    pub description: String,
    #[serde(default)]
    pub serial_number: String,
    #[serde(default)]
    pub uuid: String,
    #[serde(default)]
    pub asset_tag: String,
    #[serde(default)]
    pub mac_addresses: Vec<String>,
    #[serde(default)]
    pub variables: Vec<MachineVariable>,
    #[serde(default)]
    pub applications: Vec<String>,
    /// Names of the variables whose value is in the store of the server and empty here.
    #[serde(default, skip_deserializing, skip_serializing_if = "Vec::is_empty")]
    pub stored: Vec<String>,
    /// Changes with the record. Sent back with an edit, it keeps that from undoing somebody else's.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub revision: String,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct MachineVariable {
    pub name: String,
    #[serde(default)]
    pub value: String,
}

pub(crate) fn default_platforms() -> Vec<String> {
    vec!["x86".into(), "x64".into()]
}
