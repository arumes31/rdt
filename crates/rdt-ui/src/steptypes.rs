//! The kinds of step that "Add step" offers, as the engine runs them (StepHandlers.ps1). The console
//! has the words and the fields for them in stepeditor.js, by the same IDs.

use rdt_core::ts::model::{Node, TaskSequence};

use crate::steps::{read, StepNode};
use crate::ts;

const COMMAND: Option<&str> = Some("SMS_TaskSequence_RunCommandLineAction");

/// A step without conditions that counts 0 and 3010 as success, as most do.
fn plain(kind: Option<&str>, name: &str, action: &str, phase: Option<&str>, variables: &[(&str, &str)]) -> Node {
    let variables = variables.iter().map(|(name, value)| ts::var(name, value)).collect();
    ts::step(kind, name, action, variables, None, phase, None, &[0, 3010])
}

fn script(name: &str, call: &str, phase: Option<&str>, variables: &[(&str, &str)]) -> Node {
    let (file, options) = call.split_once(' ').unwrap_or((call, ""));
    let action = format!("cscript.exe \"%SCRIPTROOT%\\{file}\" {options}");
    plain(COMMAND, name, action.trim_end(), phase, variables)
}

/// `(ID, step)`. The action of a script step names a script of the old toolkit: that is how the
/// engine and other tools know what to do. No such script runs.
pub(crate) fn all() -> Vec<(&'static str, StepNode)> {
    let (pe, full) = (Some("WinPE"), Some("FullOS"));
    let powershell = r#"cscript.exe "%SCRIPTROOT%\ZTIPowerShell.wsf""#;
    let variable = r#"cscript.exe "%SCRIPTROOT%\ZTISetVariable.wsf""#;
    let steps = vec![
        ("command", plain(COMMAND, "Run command line", "", None, &[])),
        (
            "powershell",
            plain(
                Some("BDD_RunPowerShellAction"),
                "Run PowerShell script",
                powershell,
                None,
                &[("ScriptName", ""), ("Parameters", "")],
            ),
        ),
        (
            "script",
            plain(
                Some("BDD_RunPowerShellAction"),
                "Run your own script",
                powershell,
                None,
                &[("ScriptText", ""), ("Parameters", "")],
            ),
        ),
        (
            "variable",
            plain(
                Some("SMS_TaskSequence_SetVariableAction"),
                "Set task sequence variable",
                variable,
                None,
                &[("VariableName", ""), ("VariableValue", "")],
            ),
        ),
        ("restart", ts::reboot_step()),
        ("gather", ts::gather_step()),
        ("nextphase", script("Next phase", "ZTINextPhase.wsf", None, &[])),
        (
            "validate",
            script(
                "Validate",
                "ZTIValidate.wsf",
                pe,
                &[
                    ("ImageMemory", "4096"),
                    ("ImageProcessorSpeed", "1000"),
                    ("ImageSize", "15000"),
                    ("VerifyOS", "CLIENT"),
                ],
            ),
        ),
        ("disk-uefi", ts::uefi_partition_step()),
        ("disk-bios", ts::bios_partition_step()),
        ("wipe", script("Wipe disk", "ZTIWipeDisk.wsf", pe, &[("WipeDisk", "")])),
        ("configure", ts::configure_step()),
        ("install-os", ts::install_step("")),
        ("drivers", ts::drivers_step("Nothing")),
        ("updates-offline", ts::offline_updates_step()),
        ("cleanup", ts::post_apply_step()),
        ("application", ts::application_step("application", "")),
        ("applications", ts::chosen_applications_step()),
        ("windows-update", ts::online_updates_step()),
        (
            "language-packs",
            script("Install language packs", "ZTILangPacksOnline.wsf", full, &[]),
        ),
        (
            "roles",
            plain(
                Some("BDD_InstallRoles"),
                "Install roles and features",
                r#"cscript.exe "%SCRIPTROOT%\ZTIOSRole.wsf""#,
                full,
                &[
                    ("OSRoleIndex", ""),
                    ("OSRoles", ""),
                    ("OSRoleServices", ""),
                    ("OSFeatures", ""),
                ],
            ),
        ),
        (
            "domain",
            plain(
                Some("BDD_RecoverDomainJoin"),
                "Recover from domain",
                r#"cscript.exe "%SCRIPTROOT%\ZTIDomainJoin.wsf""#,
                full,
                &[("DomainErrorRecovery", "AUTO")],
            ),
        ),
        ("bitlocker", script("Enable BitLocker", "ZTIBde.wsf", None, &[])),
        (
            "bitlocker-suspend",
            script("Suspend BitLocker", "ZTIDisableBDEProtectors.wsf", full, &[]),
        ),
        (
            "network",
            script("Apply network settings", "ZTINicConfig.wsf", full, &[]),
        ),
        (
            "policy",
            script(
                "Apply local GPO package",
                "ZTIApplyGPOPack.wsf",
                full,
                &[("GPOPackPath", "")],
            ),
        ),
        ("tattoo", script("Tattoo", "ZTITatoo.wsf", full, &[])),
        ("vendor-update", {
            let mut node = ts::vendor_update_step();
            if let Node::Step(step) = &mut node {
                step.disable = false;
            }
            node
        }),
        (
            "firmware",
            ts::engine_step("RDTFirmwareUpdate", "BIOS and firmware updates", false),
        ),
        (
            "firmware-settings",
            ts::engine_step("RDTFirmwareSettings", "BIOS settings", false),
        ),
        (
            "built-in-apps",
            ts::engine_step("RDTRemoveApps", "Remove built-in apps", true),
        ),
        (
            "compliance",
            ts::engine_step("RDTCompliance", "Check compliance", false),
        ),
        (
            "autopilot",
            plain(
                Some("RDTAutopilotHash"),
                "Collect Autopilot hash",
                "RDTAutopilotHash",
                full,
                &[],
            ),
        ),
        (
            "groups-capture",
            script("Capture groups", "ZTIGroups.wsf /capture", full, &[]),
        ),
        (
            "groups-restore",
            script("Restore groups", "ZTIGroups.wsf /restore", full, &[]),
        ),
        (
            "state-capture",
            script("Capture user state", "ZTIUserState.wsf /capture", None, &[]),
        ),
        (
            "state-restore",
            script("Restore user state", "ZTIUserState.wsf /restore", full, &[]),
        ),
        ("sysprep", script("Prepare to capture", "LTISysprep.wsf", full, &[])),
        (
            "winpe-stage",
            script("Apply Windows PE", "LTIApply.wsf /PE /STAGE", full, &[]),
        ),
        (
            "winpe-boot",
            script("Apply Windows PE (BCD)", "LTIApply.wsf /PE /BCD", full, &[]),
        ),
        ("capture", ts::capture_step()),
        (
            "roles-remove",
            plain(
                Some("BDD_UninstallRoles"),
                "Remove roles and features",
                r#"cscript.exe "%SCRIPTROOT%\ZTIOSRole.wsf" /uninstall"#,
                full,
                &[("OSRoles", ""), ("OSRoleServices", ""), ("OSFeatures", "")],
            ),
        ),
        ("winpe-start", script("Start Windows PE", "LTIApply.wsf /PE", full, &[])),
        ("oem", script("Copy OEM folders", "LTIOEM.wsf", pe, &[])),
        ("bios-check", script("Check BIOS", "ZTIBIOSCheck.wsf", None, &[])),
        // Only in sequences from MDT: the console names them, and does not offer them.
        (
            "reporting",
            script("Opt in to CEIP and WER", "ZTIOptIn.wsf /CEIP:YES /WER:YES", full, &[]),
        ),
        (
            "recovery",
            script("Add Windows Recovery (WinRE)", "ZTIWinRE.wsf", None, &[]),
        ),
        ("copy-scripts", script("Copy scripts", "LTICopyScripts.wsf", None, &[])),
        (
            "migration-file",
            script(
                "Generate application migration file",
                "ZTIAppXmlGen.wsf /capture",
                None,
                &[],
            ),
        ),
        ("rollback", script("Setup rollback", "ZTISetupRollback.wsf", None, &[])),
        ("vhd", script("Create virtual hard disk", "ZTIVHDCreate.wsf", None, &[])),
    ];
    let sequence = |node: Node| TaskSequence {
        version: "3.00".into(),
        name: "x".into(),
        description: String::new(),
        global_vars: Vec::new(),
        nodes: vec![node],
    };
    steps
        .into_iter()
        .filter_map(|(id, node)| {
            let xml = rdt_core::ts::write(&sequence(node));
            let mut node = read(&xml).ok()?.nodes.pop()?;
            // It is no element of the opened document.
            node.reference = None;
            node.xml = None;
            node.variables.iter_mut().for_each(|variable| variable.reference = None);
            Some((id, node))
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_kind_becomes_a_step_the_console_has_words_for() {
        let words = include_str!("../assets/js/stepeditor.js");
        let kinds = all();
        assert_eq!(kinds.len(), 51);
        for (id, node) in &kinds {
            let quoted = [format!("\n  '{id}': {{"), format!("\n  {id}: {{")];
            assert!(
                quoted.iter().any(|line| words.contains(line)),
                "{id} has no entry in stepeditor.js"
            );
            assert!(!node.name.is_empty() && node.reference.is_none());
            assert!(*id == "command" || !node.action.is_empty(), "{id}");
            assert_eq!(node.action.matches('"').count() % 2, 0, "{id}: {}", node.action);
        }
    }
}
