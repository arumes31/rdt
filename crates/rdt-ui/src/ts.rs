//! Task-sequence generation and round-trip analysis for the guided builder.
//!
//! The generated XML uses the exact step types, variables and action strings
//! from a compatible `Templates\Client.xml`, so the PS7 engine and existing
//! external tools both understand it. `analyze` only accepts sequences the builder
//! fully understands; anything else stays in raw-XML mode and is never rewritten.

use std::collections::HashMap;

use rdt_core::ts::model::{CondItem, Condition, Node, Step, TaskSequence, VarExpr, Variable};

use crate::model::{StepDto, TaskSequenceRequest};

const SCRIPTROOT: &str = "%SCRIPTROOT%";

pub(crate) fn var(name: &str, value: &str) -> Variable {
    Variable {
        name: name.to_string(),
        property: name.to_string(),
        value: value.to_string(),
    }
}

fn var_p(name: &str, property: &str, value: &str) -> Variable {
    Variable {
        name: name.to_string(),
        property: property.to_string(),
        value: value.to_string(),
    }
}

#[allow(clippy::too_many_arguments)] // one positional per TS.xml step attribute
pub(crate) fn step(
    step_type: Option<&str>,
    name: &str,
    action: &str,
    vars: Vec<Variable>,
    condition: Option<Condition>,
    run_in: Option<&str>,
    start_in: Option<&str>,
    success: &[i32],
) -> Node {
    Node::Step(Step {
        step_type: step_type.map(str::to_string),
        name: name.to_string(),
        disable: false,
        continue_on_error: false,
        success_code_list: success.to_vec(),
        description: String::new(),
        start_in: start_in.map(str::to_string),
        run_in: run_in.map(str::to_string),
        condition,
        default_vars: vars,
        action: action.to_string(),
    })
}

fn uefi_condition(equal: bool) -> Condition {
    Condition {
        items: vec![CondItem::Expr(VarExpr {
            variable: "IsUEFI".to_string(),
            operator: if equal { "equals" } else { "notEquals" }.to_string(),
            value: "True".to_string(),
        })],
    }
}

/// BIOS layout from `Client.xml`: system reserved, OS, recovery.
pub(crate) fn bios_partition_step() -> Node {
    let vars = vec![
        var_p("OSDDiskIndex", "DiskIndex", "0"),
        var("OSDDiskPartitions1Type", "Recovery"),
        var("DONotCreateExtraPartition", ""),
        var_p("OSDPartitions0VolumeName", "Partitions0VolumeName", "System Reserved"),
        var_p("OSDPartitions0Type", "Partitions0Type", "Primary"),
        var_p("OSDPartitions0FileSystem", "Partitions0FileSystem", "NTFS"),
        var_p("OSDPartitions0Size", "Partitions0Size", "499"),
        var_p("OSDPartitions0SizeUnits", "Partitions0SizeUnits", "MB"),
        var_p("OSDPartitions0Bootable", "Partitions0Bootable", "True"),
        var_p("OSDPartitions0QuickFormat", "Partitions0QuickFormat", "True"),
        var_p(
            "OSDPartitions0VolumeLetterVariable",
            "Partitions0VolumeLetterVariable",
            "",
        ),
        var_p("OSDPartitions1Type", "Partitions1Type", "Primary"),
        var_p("OSDPartitions1FileSystem", "Partitions1FileSystem", "NTFS"),
        var_p("OSDPartitions1Bootable", "Partitions1Bootable", "False"),
        var_p("OSDPartitions1QuickFormat", "Partitions1QuickFormat", "True"),
        var_p("OSDPartitions1VolumeName", "Partitions1VolumeName", "Windows"),
        var_p("OSDPartitions1Size", "Partitions1Size", "99"),
        var_p("OSDPartitions1SizeUnits", "Partitions1SizeUnits", "%"),
        var_p(
            "OSDPartitions1VolumeLetterVariable",
            "Partitions1VolumeLetterVariable",
            "OSDisk",
        ),
        var_p("OSDPartitions2Type", "Partitions2Type", "Recovery"),
        var_p("OSDPartitions2FileSystem", "Partitions2FileSystem", "NTFS"),
        var_p("OSDPartitions2Bootable", "Partitions2Bootable", "False"),
        var_p("OSDPartitions2QuickFormat", "Partitions2QuickFormat", "True"),
        var_p("OSDPartitions2VolumeName", "Partitions2VolumeName", "Recovery"),
        var_p("OSDPartitions2Size", "Partitions2Size", "100"),
        var_p("OSDPartitions2SizeUnits", "Partitions2SizeUnits", "%"),
        var_p(
            "OSDPartitions2VolumeLetterVariable",
            "Partitions2VolumeLetterVariable",
            "",
        ),
        var_p("OSDPartitions", "Partitions", "3"),
        var_p("OSDPartitionStyle", "PartitionStyle", "MBR"),
    ];
    step(
        Some("SMS_TaskSequence_PartitionDiskAction"),
        "Format and Partition Disk (BIOS)",
        &format!("cscript.exe \"{SCRIPTROOT}\\ZTIDiskpart.wsf\""),
        vars,
        Some(uefi_condition(false)),
        Some("WinPEandFullOS"),
        None,
        &[0, 3010],
    )
}

/// UEFI layout from `Client.xml`: EFI, MSR, OS, recovery.
pub(crate) fn uefi_partition_step() -> Node {
    let vars = vec![
        var_p("OSDDiskIndex", "DiskIndex", "0"),
        var("OSDDiskPartitions1Type", "Recovery"),
        var("DONotCreateExtraPartition", ""),
        var_p("OSDPartitions0VolumeName", "Partitions0VolumeName", "Boot"),
        var_p("OSDPartitions0Type", "Partitions0Type", "EFI"),
        var_p("OSDPartitions0FileSystem", "Partitions0FileSystem", "FAT32"),
        var_p("OSDPartitions0Size", "Partitions0Size", "499"),
        var_p("OSDPartitions0SizeUnits", "Partitions0SizeUnits", "MB"),
        var_p("OSDPartitions0Bootable", "Partitions0Bootable", "True"),
        var_p("OSDPartitions0QuickFormat", "Partitions0QuickFormat", "True"),
        var_p(
            "OSDPartitions0VolumeLetterVariable",
            "Partitions0VolumeLetterVariable",
            "",
        ),
        var_p("OSDPartitions1Type", "Partitions1Type", "MSR"),
        var_p("OSDPartitions1FileSystem", "Partitions1FileSystem", "NTFS"),
        var_p("OSDPartitions1Bootable", "Partitions1Bootable", "False"),
        var_p("OSDPartitions1QuickFormat", "Partitions1QuickFormat", "True"),
        var_p("OSDPartitions1VolumeName", "Partitions1VolumeName", ""),
        var_p("OSDPartitions1Size", "Partitions1Size", "128"),
        var_p("OSDPartitions1SizeUnits", "Partitions1SizeUnits", "MB"),
        var_p(
            "OSDPartitions1VolumeLetterVariable",
            "Partitions1VolumeLetterVariable",
            "",
        ),
        var_p("OSDPartitions2Type", "Partitions2Type", "Primary"),
        var_p("OSDPartitions2FileSystem", "Partitions2FileSystem", "NTFS"),
        var_p("OSDPartitions2Bootable", "Partitions2Bootable", "False"),
        var_p("OSDPartitions2QuickFormat", "Partitions2QuickFormat", "True"),
        var_p("OSDPartitions2VolumeName", "Partitions2VolumeName", "Windows"),
        var_p("OSDPartitions2Size", "Partitions2Size", "99"),
        var_p("OSDPartitions2SizeUnits", "Partitions2SizeUnits", "%"),
        var_p(
            "OSDPartitions2VolumeLetterVariable",
            "Partitions2VolumeLetterVariable",
            "OSDisk",
        ),
        var_p("OSDPartitions3Type", "Partitions3Type", "Recovery"),
        var_p("OSDPartitions3FileSystem", "Partitions3FileSystem", "NTFS"),
        var_p("OSDPartitions3Bootable", "Partitions3Bootable", "False"),
        var_p("OSDPartitions3QuickFormat", "Partitions3QuickFormat", "True"),
        var_p("OSDPartitions3VolumeName", "Partitions3VolumeName", "Recovery"),
        var_p("OSDPartitions3Size", "Partitions3Size", "100"),
        var_p("OSDPartitions3SizeUnits", "Partitions3SizeUnits", "%"),
        var_p(
            "OSDPartitions3VolumeLetterVariable",
            "Partitions3VolumeLetterVariable",
            "",
        ),
        var_p("OSDPartitions", "Partitions", "4"),
        var_p("OSDPartitionStyle", "PartitionStyle", "GPT"),
    ];
    step(
        Some("SMS_TaskSequence_PartitionDiskAction"),
        "Format and Partition Disk (UEFI)",
        &format!("cscript.exe \"{SCRIPTROOT}\\ZTIDiskpart.wsf\""),
        vars,
        Some(uefi_condition(true)),
        Some("WinPE"),
        None,
        &[0],
    )
}

pub(crate) fn gather_step() -> Node {
    step(
        Some("BDD_Gather"),
        "Gather local only",
        &format!("cscript.exe \"{SCRIPTROOT}\\ZTIGather.wsf\""),
        vec![var("GatherLocalOnly", "true"), var("RulesFile", "")],
        None,
        None,
        Some(""),
        &[0, 3010],
    )
}

pub(crate) fn install_step(os_guid: &str) -> Node {
    let vars = vec![
        var("OSGUID", os_guid),
        var("DestinationDisk", "0"),
        var("DestinationPartition", "1"),
        var("DestinationOSDriveLetter", ""),
        var("DestinationOSVariable", "OSDisk"),
        var("DestinationOSRefresh", ""),
        var("DestinationOSInstallType", "ByVariable"),
    ];
    step(
        Some("BDD_InstallOS"),
        "Install Operating System",
        &format!("cscript.exe \"{SCRIPTROOT}\\LTIApply.wsf\""),
        vars,
        None,
        Some("WinPEandFullOS"),
        None,
        &[0, 3010],
    )
}

pub(crate) fn drivers_step(profile: &str) -> Node {
    step(
        Some("BDD_InjectDrivers"),
        "Inject Drivers",
        &format!("cscript.exe \"{SCRIPTROOT}\\ZTIDrivers.wsf\""),
        vec![
            var("DriverSelectionProfile", profile),
            var("DriverInjectionMode", "AUTO"),
        ],
        None,
        Some("WinPEandFullOS"),
        None,
        &[0, 3010],
    )
}

pub(crate) fn offline_updates_step() -> Node {
    step(
        Some("BDD_InstallUpdatesOffline"),
        "Apply Patches",
        &format!("cscript.exe \"{SCRIPTROOT}\\ZTIPatches.wsf\""),
        vec![var("PackageSelectionProfile", "All Packages")],
        None,
        None,
        None,
        &[0, 3010],
    )
}

pub(crate) fn reboot_step() -> Node {
    step(
        Some("SMS_TaskSequence_RebootAction"),
        "Restart computer",
        "smsboot.exe /target:WinPE",
        vec![var("Message", ""), var("MessageTimeout", "60"), var("Target", "")],
        None,
        Some("WinPEandFullOS"),
        None,
        &[0, 3010],
    )
}

pub(crate) fn online_updates_step() -> Node {
    step(
        None,
        "Windows Update",
        &format!("cscript.exe \"{SCRIPTROOT}\\ZTIWindowsUpdate.wsf\""),
        Vec::new(),
        None,
        None,
        Some(""),
        &[0, 3010],
    )
}

pub(crate) fn application_step(name: &str, guid: &str) -> Node {
    step(
        Some("BDD_InstallApplication"),
        &format!("Install {name}"),
        &format!("cscript.exe \"{SCRIPTROOT}\\ZTIApplications.wsf\""),
        vec![var("ApplicationGUID", guid), var("ApplicationSuccessCodes", "0 3010")],
        None,
        None,
        Some(""),
        &[0, 3010],
    )
}

/// Fills in the answer file (computer name, administrator password, automatic
/// sign-in). It runs before the image is applied, because that step copies
/// the prepared file into the image. Without it Windows stops at its
/// first-run questions.
pub(crate) fn configure_step() -> Node {
    step(
        None,
        "Configure",
        &format!("cscript.exe \"{SCRIPTROOT}\\ZTIConfigure.wsf\""),
        Vec::new(),
        None,
        None,
        Some(""),
        &[0, 3010],
    )
}

/// Removes the temporary account and the staged driver folder in the installed OS.
pub(crate) fn post_apply_step() -> Node {
    step(
        None,
        "Post-Apply Cleanup",
        &format!("cscript.exe \"{SCRIPTROOT}\\LTIApply.wsf\" /post"),
        Vec::new(),
        None,
        None,
        Some(""),
        &[0, 3010],
    )
}

/// No out-of-box drivers: the driver step then only adds the vendor pack of the detected model.
const NO_DRIVER_PROFILE: &str = "Nothing";
/// Summary text of the step that installs what the technician picks in the wizard.
pub const WIZARD_APPLICATIONS: &str = "Applications chosen in the deployment wizard";

/// Installs what the deployment wizard and the rules chose: the customer
/// profile, `Applications` and `MandatoryApplications`.
pub(crate) fn chosen_applications_step() -> Node {
    step(
        Some("BDD_InstallApplication"),
        "Install Applications",
        &format!("cscript.exe \"{SCRIPTROOT}\\ZTIApplications.wsf\""),
        vec![var("ApplicationGUID", ""), var("ApplicationSuccessCodes", "0 3010")],
        None,
        None,
        Some(""),
        &[0, 3010],
    )
}

/// Vendor driver/BIOS/firmware update (engine handler `RDTVendorUpdate`).
/// Disabled; enabling it also needs `VendorUpdate=YES`.
pub(crate) fn vendor_update_step() -> Node {
    let mut node = step(
        Some("RDTVendorUpdate"),
        "Vendor driver and firmware updates",
        "RDTVendorUpdate",
        Vec::new(),
        None,
        None,
        Some(""),
        &[0, 3010],
    );
    if let Node::Step(s) = &mut node {
        s.disable = true;
    }
    node
}

/// Steps that only this engine knows: their action is their type.
pub(crate) fn engine_step(step_type: &str, name: &str, continue_on_error: bool) -> Node {
    let mut node = step(
        Some(step_type),
        name,
        step_type,
        Vec::new(),
        None,
        None,
        Some(""),
        &[0, 3010],
    );
    if let Node::Step(s) = &mut node {
        s.continue_on_error = continue_on_error;
    }
    node
}

pub(crate) fn capture_step() -> Node {
    step(
        None,
        "Capture image",
        &format!("cscript.exe \"{SCRIPTROOT}\\ZTIBackup.wsf\""),
        Vec::new(),
        None,
        None,
        Some(""),
        &[0, 3010],
    )
}

/// Build-and-capture tail from `Templates\CaptureOnly.xml`: sysprep, stage
/// WinPE, reboot, then capture from WinPE.
fn capture_tail() -> Vec<Node> {
    vec![
        step(
            None,
            "Prepare to capture",
            &format!("cscript.exe \"{SCRIPTROOT}\\LTISysprep.wsf\""),
            Vec::new(),
            None,
            None,
            Some(""),
            &[0, 3010],
        ),
        step(
            None,
            "Apply Windows PE",
            &format!("cscript.exe \"{SCRIPTROOT}\\LTIApply.wsf\" /PE /STAGE"),
            Vec::new(),
            None,
            None,
            Some(""),
            &[0, 3010],
        ),
        step(
            None,
            "Apply Windows PE (BCD)",
            &format!("cscript.exe \"{SCRIPTROOT}\\LTIApply.wsf\" /PE /BCD"),
            Vec::new(),
            None,
            None,
            Some(""),
            &[0, 3010],
        ),
        reboot_step(),
        gather_step(),
        capture_step(),
    ]
}

/// Build a complete linear sequence. `apps` carries `(display name, guid)`
/// pairs so step names stay readable in the deployment logs.
pub fn build(req: &TaskSequenceRequest, apps: &[(String, String)]) -> TaskSequence {
    build_sequence(req, apps, true)
}

/// `wizard_steps` adds what an unattended technician deployment needs: the
/// answer file step, the driver step without a profile, the cleanup in the
/// installed OS and the step for the applications chosen at deployment time.
/// Sequences built before those existed are recognized without them, and gain
/// them when saved.
fn build_sequence(req: &TaskSequenceRequest, apps: &[(String, String)], wizard_steps: bool) -> TaskSequence {
    let mut nodes = vec![gather_step(), bios_partition_step(), uefi_partition_step()];
    if wizard_steps {
        nodes.push(configure_step());
    }
    nodes.push(install_step(&req.os_guid));

    match req.driver_profile.as_deref().filter(|p| !p.trim().is_empty()) {
        Some(profile) => nodes.push(drivers_step(profile)),
        None if wizard_steps => nodes.push(drivers_step(NO_DRIVER_PROFILE)),
        None => {}
    }
    if req.offline_updates {
        nodes.push(offline_updates_step());
    }
    if req.remove_apps {
        // An app that stays is no reason to stop a deployment.
        nodes.push(engine_step("RDTRemoveApps", "Remove built-in apps", true));
    }

    nodes.push(reboot_step());
    nodes.push(gather_step());
    if wizard_steps {
        nodes.push(post_apply_step());
    }

    if req.online_updates {
        nodes.push(online_updates_step());
    }
    for (name, guid) in apps {
        nodes.push(application_step(name, guid));
    }
    if wizard_steps {
        nodes.push(chosen_applications_step());
    }
    if req.firmware_update {
        // Mains power, BitLocker suspended, restart by RDT: see `RDTFirmwareUpdate` in the engine.
        nodes.push(engine_step("RDTFirmwareUpdate", "BIOS and firmware updates", false));
    }
    nodes.push(vendor_update_step());
    if req.compliance {
        nodes.push(engine_step("RDTCompliance", "Check compliance", false));
    }
    if req.capture {
        nodes.extend(capture_tail());
    }

    let mut sequence = TaskSequence {
        version: "3.00".to_string(),
        name: req.name.trim().to_string(),
        description: req.description.trim().to_string(),
        global_vars: vec![
            var("OSGUID", &req.os_guid),
            var("DestinationDisk", "0"),
            var("DestinationPartition", "1"),
            var("DestinationOSVariable", "OSDisk"),
            var("DestinationOSRefresh", ""),
            var("DestinationOSDriveLetter", ""),
            var("DestinationOSInstallType", "ByVariable"),
        ],
        nodes,
    };
    if let Some(minimum) = &req.minimum_tpm_version {
        sequence.global_vars.push(var("MinimumTpmVersion", minimum));
        // Older boot images accept unknown globals. Stop them before partitioning if
        // their runner did not confirm the requested TPM policy during preflight.
        sequence.nodes.insert(
            0,
            step(
                Some("SMS_TaskSequence_RunCommandLineAction"),
                "Stop if the deployment engine did not validate TPM",
                "cmd.exe /d /c exit 1",
                vec![],
                Some(Condition {
                    items: vec![CondItem::Expr(VarExpr {
                        variable: "RdtValidatedTpmVersion".to_string(),
                        operator: "notEquals".to_string(),
                        value: minimum.clone(),
                    })],
                }),
                None,
                None,
                &[0],
            ),
        );
    }
    sequence
}

fn step_var(step: &Step, name: &str) -> Option<String> {
    step.default_vars
        .iter()
        .find(|v| v.name.eq_ignore_ascii_case(name))
        .map(|v| v.value.clone())
}

/// Recover the wizard fields from a sequence. Returns `None` when the sequence
/// contains anything the builder did not create, so raw XML is never clobbered.
pub fn analyze(ts: &TaskSequence) -> Option<TaskSequenceRequest> {
    let mut os_guid = String::new();
    let mut applications = Vec::new();
    let mut apps = Vec::new();
    let mut seen = std::collections::HashSet::new();
    let mut driver_profile = None;
    let mut offline_updates = false;
    let mut online_updates = false;
    let mut firmware_update = false;
    let mut capture = false;
    let mut remove_apps = false;
    let mut compliance = false;
    let mut apply_count = 0;

    for node in &ts.nodes {
        let Node::Step(step) = node else {
            return None; // groups are outside the builder's model
        };
        let step_type = step.step_type.as_deref().unwrap_or_default();
        let action = step.action.to_ascii_lowercase();

        match step_type {
            "SMS_TaskSequence_RunCommandLineAction" if action == "cmd.exe /d /c exit 1" => {}
            "BDD_Gather" | "SMS_TaskSequence_PartitionDiskAction" | "SMS_TaskSequence_RebootAction" => {}
            "BDD_InstallOS" => {
                apply_count += 1;
                let guid = step_var(step, "OSGUID")?;
                if guid.trim().is_empty() {
                    return None;
                }
                os_guid = guid;
            }
            "BDD_InjectDrivers" => {
                let profile = step_var(step, "DriverSelectionProfile").unwrap_or_default();
                driver_profile = match profile.trim() {
                    "" => Some("All Drivers".to_string()),
                    NO_DRIVER_PROFILE => None,
                    _ => Some(profile),
                };
            }
            "BDD_InstallUpdatesOffline" => offline_updates = true,
            "RDTVendorUpdate" => {}
            "RDTFirmwareUpdate" => firmware_update = true,
            "RDTRemoveApps" => remove_apps = true,
            "RDTCompliance" => compliance = true,
            "BDD_InstallApplication" => {
                let guid = step_var(step, "ApplicationGUID")?;
                if guid.trim().is_empty() {
                    continue; // the step for the applications chosen at deployment time
                }
                if !seen.insert(crate::share::guid_key(&guid)) {
                    return None;
                }
                apps.push((step.name.strip_prefix("Install ")?.to_owned(), guid.clone()));
                applications.push(guid);
            }
            _ if action.contains("ztiwindowsupdate.wsf") => online_updates = true,
            _ if action.contains("zticonfigure.wsf")
                || (action.contains("ltiapply.wsf") && action.contains("/post")) => {}
            _ if action.contains("ztibackup.wsf") => capture = true,
            // The build-and-capture tail: sysprep and WinPE staging.
            _ if action.contains("ltisysprep.wsf") || (action.contains("ltiapply.wsf") && action.contains("/pe")) => {}
            _ => return None,
        }
    }

    if apply_count != 1 {
        return None;
    }
    let request = TaskSequenceRequest {
        minimum_tpm_version: ts
            .global_vars
            .iter()
            .find(|v| v.name == "MinimumTpmVersion")
            .map(|v| v.value.clone()),
        name: ts.name.clone(),
        id: String::new(),
        description: ts.description.clone(),
        os_guid,
        applications,
        driver_profile,
        offline_updates,
        online_updates,
        firmware_update,
        capture,
        remove_apps,
        compliance,
        sites: None,
        revision: None,
    };
    let original = rdt_core::ts::write(ts);
    let same = |request: &TaskSequenceRequest, wizard_steps| {
        rdt_core::ts::write(&build_sequence(request, &apps, wizard_steps)) == original
    };
    if same(&request, true) || same(&request, false) {
        return Some(request);
    }
    // Before the wizard steps, a driver step with "Nothing" was that selection profile picked by hand.
    let by_hand = TaskSequenceRequest {
        driver_profile: Some(NO_DRIVER_PROFILE.to_string()),
        ..request
    };
    same(&by_hand, false).then_some(by_hand)
}

/// The applications a sequence names itself, in installation order. The step for the applications
/// chosen in the deployment wizard has no GUID.
pub fn application_guids(nodes: &[Node]) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    for node in nodes {
        match node {
            Node::Group(group) => out.extend(application_guids(&group.nodes)),
            Node::Step(step) => out.extend(application_guid(step)),
        }
    }
    out
}

fn application_guid(step: &Step) -> Option<String> {
    (step.step_type.as_deref() == Some("BDD_InstallApplication"))
        .then(|| step_var(step, "ApplicationGUID"))
        .flatten()
        .filter(|guid| !guid.trim().is_empty())
}

/// Drop the steps that install one of `keys` (as `share::guid_key` writes them).
pub(crate) fn remove_applications(nodes: &mut Vec<Node>, keys: &std::collections::HashSet<String>) {
    nodes.retain_mut(|node| match node {
        Node::Group(group) => {
            remove_applications(&mut group.nodes, keys);
            true
        }
        Node::Step(step) => !application_guid(step).is_some_and(|guid| keys.contains(&crate::share::guid_key(&guid))),
    });
}

/// Human-readable step list for the UI. Unknown steps show their command line
/// so imported sequences still render usefully.
pub fn summarize(ts: &TaskSequence, apps: &HashMap<String, String>) -> Vec<StepDto> {
    let mut out = Vec::new();
    summarize_nodes(&ts.nodes, apps, &mut out);
    out
}

fn summarize_nodes(nodes: &[Node], apps: &HashMap<String, String>, out: &mut Vec<StepDto>) {
    for node in nodes {
        match node {
            Node::Group(group) => {
                out.push(StepDto {
                    kind: "group".into(),
                    name: group.name.clone(),
                    detail: String::new(),
                });
                summarize_nodes(&group.nodes, apps, out);
            }
            Node::Step(step) => out.push(summarize_step(step, apps)),
        }
    }
}

fn summarize_step(step: &Step, apps: &HashMap<String, String>) -> StepDto {
    let step_type = step.step_type.as_deref().unwrap_or_default();
    let action = step.action.to_ascii_lowercase();
    let (kind, detail) = match step_type {
        "SMS_TaskSequence_PartitionDiskAction" => {
            let style = step_var(step, "OSDPartitionStyle")
                .filter(|v| !v.trim().is_empty())
                .unwrap_or_else(|| "MBR".into());
            ("partition", style.to_ascii_uppercase())
        }
        "BDD_InstallOS" => ("install-os", "Apply operating system image".into()),
        "BDD_InjectDrivers" => (
            "drivers",
            match step_var(step, "DriverSelectionProfile").filter(|v| !v.trim().is_empty()) {
                Some(profile) if profile == NO_DRIVER_PROFILE => "Vendor driver pack of the detected model".into(),
                Some(profile) => profile,
                None => "All Drivers".into(),
            },
        ),
        "BDD_InstallUpdatesOffline" => (
            "updates-offline",
            step_var(step, "PackageSelectionProfile")
                .filter(|v| !v.trim().is_empty())
                .unwrap_or_else(|| "All Packages".into()),
        ),
        "BDD_InstallApplication" => {
            let guid = step_var(step, "ApplicationGUID").unwrap_or_default();
            let name = match guid.trim() {
                "" => WIZARD_APPLICATIONS.to_string(),
                _ => apps
                    .get(&crate::share::guid_key(&guid))
                    .cloned()
                    .unwrap_or_else(|| guid.clone()),
            };
            ("application", name)
        }
        "SMS_TaskSequence_RebootAction" => ("reboot", "Restart computer".into()),
        "RDTRemoveApps" => ("built-in-apps", "Built-in Windows apps chosen for the image".into()),
        "RDTCompliance" => ("compliance", "Compare the PC with the Compliance rules".into()),
        "RDTSecureWipe" => ("wipe", "Erase every internal disk, with a certificate".into()),
        "BDD_Gather" => ("gather", "Collect local deployment information".into()),
        "RDTFirmwareUpdate" => ("firmware", "BIOS and firmware with the vendor's tool".into()),
        "RDTFirmwareSettings" => ("firmware", "Compare or change BIOS settings".into()),
        _ if action.contains("ztiwindowsupdate.wsf") => {
            ("updates-online", "Install updates from Windows Update".into())
        }
        _ if action.contains("ztibackup.wsf") => ("capture", "Capture image to WIM".into()),
        _ if action.contains("ltisysprep.wsf") => ("sysprep", "Run Sysprep".into()),
        _ if action.contains("ltiapply.wsf") && action.contains("/pe") => ("boot-image", "Apply Windows PE".into()),
        _ => ("command", truncate(step.action.trim(), 120)),
    };
    StepDto {
        kind: kind.into(),
        name: step.name.clone(),
        detail,
    }
}

fn truncate(value: &str, limit: usize) -> String {
    if value.chars().count() <= limit {
        return value.to_string();
    }
    let mut out: String = value.chars().take(limit.saturating_sub(1)).collect();
    out.push('…');
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use rdt_core::ts::{parse, write};

    fn request() -> TaskSequenceRequest {
        TaskSequenceRequest {
            minimum_tpm_version: Some("2.0".into()),
            name: "Windows 10 Standard".into(),
            id: "WIN10-STD".into(),
            description: "lab".into(),
            os_guid: "{ABC}".into(),
            applications: vec!["{APP1}".into()],
            driver_profile: Some("All Drivers".into()),
            offline_updates: true,
            online_updates: true,
            firmware_update: true,
            capture: false,
            remove_apps: true,
            compliance: true,
            sites: None,
            revision: None,
        }
    }

    #[test]
    fn builds_round_trip_and_analyzes() {
        let apps = vec![("7-Zip".to_string(), "{APP1}".to_string())];
        let ts = build(&request(), &apps);
        let xml = write(&ts);
        let parsed = parse(&xml).unwrap();
        let recovered = analyze(&parsed).expect("builder output must analyze");
        assert_eq!(recovered.minimum_tpm_version.as_deref(), Some("2.0"));
        let Node::Step(first) = &parsed.nodes[0] else {
            panic!("missing TPM guard")
        };
        assert_eq!(first.action, "cmd.exe /d /c exit 1");
        assert!(xml.contains("RdtValidatedTpmVersion"));
        assert_eq!(recovered.name, "Windows 10 Standard");
        assert_eq!(recovered.os_guid, "{ABC}");
        assert_eq!(recovered.applications, vec!["{APP1}"]);
        assert_eq!(recovered.driver_profile.as_deref(), Some("All Drivers"));
        assert!(recovered.offline_updates && recovered.online_updates && recovered.firmware_update);
        let without = TaskSequenceRequest {
            firmware_update: false,
            ..request()
        };
        let xml = write(&build(&without, &apps));
        assert!(!xml.contains("RDTFirmwareUpdate"), "only added when chosen");
        assert!(!analyze(&parse(&xml).unwrap()).unwrap().firmware_update);
        assert!(recovered.remove_apps && recovered.compliance);
        assert!(!recovered.capture);
        let vendor = ts.nodes.iter().find_map(|n| match n {
            Node::Step(s) if s.step_type.as_deref() == Some("RDTVendorUpdate") => Some(s),
            _ => None,
        });
        assert!(vendor.expect("vendor update step").disable);
    }

    #[test]
    fn every_sequence_installs_drivers_and_the_wizard_choices() {
        let plain = TaskSequenceRequest {
            applications: Vec::new(),
            driver_profile: None,
            ..request()
        };
        let ts = build(&plain, &[]);
        let has = |kind: &str, variable: &str, value: &str| {
            ts.nodes.iter().any(|n| match n {
                Node::Step(s) => {
                    s.step_type.as_deref() == Some(kind) && step_var(s, variable).as_deref() == Some(value)
                }
                _ => false,
            })
        };
        assert!(has("BDD_InjectDrivers", "DriverSelectionProfile", "Nothing"));
        assert!(has("BDD_InstallApplication", "ApplicationGUID", ""));
        let actions: Vec<String> = ts
            .nodes
            .iter()
            .filter_map(|n| match n {
                Node::Step(s) => Some(s.action.to_ascii_lowercase()),
                _ => None,
            })
            .collect();
        let at = |part: &str| actions.iter().position(|a| a.contains(part)).expect(part);
        assert!(
            at("zticonfigure.wsf") < at("ltiapply.wsf"),
            "the answer file is ready when the image is applied"
        );
        assert!(at("smsboot.exe") < at("/post"), "cleanup runs in the installed OS");
        let recovered = analyze(&parse(&write(&ts)).unwrap()).expect("still editable");
        assert!(recovered.driver_profile.is_none() && recovered.applications.is_empty());

        // A sequence from before these steps existed stays editable.
        let old = build_sequence(&plain, &[], false);
        assert!(analyze(&parse(&write(&old)).unwrap()).is_some());
        let wizard_apps = |ts| {
            summarize(ts, &HashMap::new())
                .iter()
                .any(|s| s.detail == WIZARD_APPLICATIONS)
        };
        assert!(
            wizard_apps(&ts) && !wizard_apps(&old),
            "the share check tells them apart"
        );
        let nothing = TaskSequenceRequest {
            driver_profile: Some("Nothing".into()),
            ..plain.clone()
        };
        let old = build_sequence(&nothing, &[], false);
        assert!(
            analyze(&parse(&write(&old)).unwrap()).is_some(),
            "also with the Nothing profile"
        );
    }

    #[test]
    fn rejects_unrepresentable_changes() {
        let mut ts = build(&request(), &[]);
        let Node::Step(install) = &mut ts.nodes[3] else {
            panic!()
        };
        install.disable = true;
        assert!(analyze(&ts).is_none());
        let apps = [("Editor".into(), "{APP1}".into()), ("Editor".into(), "app1".into())];
        assert!(analyze(&build(&request(), &apps)).is_none());
    }

    #[test]
    fn rejects_imported_groups() {
        let ts = parse(
            r#"<sequence version="3.00" name="Imported" description="">
  <group name="Validation" disable="false" continueOnError="false" description="" expand="false"></group>
</sequence>"#,
        )
        .unwrap();
        assert!(analyze(&ts).is_none());
    }
}
