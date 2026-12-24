//! Finds an order of steps that goes wrong, by reading a task sequence as a new computer runs it.
//!
//! A rule stays quiet when a condition decides that only the PC can answer.

use super::steps::{steps, Step};
use super::Severity;
use crate::media_catalog::{named, parse};
use roxmltree::Node;
use serde::Serialize;
use std::io;

#[derive(Debug, Serialize)]
pub struct Rule {
    pub id: &'static str,
    pub severity: Severity,
    pub title: &'static str,
    /// Why it matters, and what to do.
    pub explanation: &'static str,
}

const fn rule(id: &'static str, severity: Severity, title: &'static str, explanation: &'static str) -> Rule {
    Rule {
        id,
        severity,
        title,
        explanation,
    }
}

pub const RULES: [Rule; 17] = [
    rule("drivers-before-image", Severity::Error, "Drivers before the image",
        "The driver step runs before the operating system is on the disk, so it adds nothing. Move it behind the step that installs the operating system, or add a second one there."),
    rule("updates-before-image", Severity::Error, "Offline updates before the image",
        "Offline updates need the installed image. The deployment stops here after the disk was erased. Move the step behind the one that installs the operating system."),
    rule("disk-after-image", Severity::Error, "Disk erased after the image",
        "This step erases the disk that already holds the new Windows. Move it before the step that installs the operating system."),
    rule("image-without-answer-file", Severity::Warn, "No answer file before the image",
        "The step that installs the operating system copies the answer file that a Configure step prepared. Without one before it, Windows stops at its first questions. Add the Configure step (ZTIConfigure.wsf) before the image."),
    rule("missing-restart", Severity::Error, "No restart after the image",
        "This step needs the new Windows, but the PC is still in Windows PE. Add a restart between the image with its drivers and this step."),
    rule("wrong-phase", Severity::Error, "Step in the wrong phase",
        "The step works only in Windows PE or only in the installed Windows, and the sequence is in the other one at this point."),
    rule("never-runs", Severity::Warn, "Step that never runs",
        "The step is limited to a phase (runIn) that is over or not reached yet at its place, so the engine skips it. Move it or change the phase."),
    rule("join-before-network", Severity::Warn, "Domain join before the network settings",
        "The network settings are applied after the domain join. A PC that needs them cannot reach a domain controller yet. Move the network step first."),
    rule("bitlocker-before-firmware", Severity::Warn, "BitLocker before a firmware update",
        "A firmware update changes what the TPM measures, so Windows asks for the recovery key at the next start. Update the firmware first, or suspend BitLocker before it."),
    rule("apps-after-cleanup", Severity::Warn, "Applications after the cleanup",
        "The step before has removed the deployment files or prepared the PC for capture. Applications that come later can miss files they need, or do not become part of the image."),
    rule("updates-without-restart", Severity::Warn, "Updates without a restart",
        "This command installs Windows updates itself, and nothing restarts the PC afterwards. The next installation can fail while a restart is pending. Add a restart, or use the Windows Update step, which restarts by itself."),
    rule("capture-without-sysprep", Severity::Warn, "Capture without Sysprep",
        "The image is captured without Sysprep, so every PC made from it has the same identity. Add the Sysprep step before the restart into Windows PE."),
    rule("errors-ignored", Severity::Warn, "Errors of a critical step are ignored",
        "The deployment goes on when this step fails, and ends with a PC that does not start. Turn off \"continue on error\" for it and its groups."),
    rule("unsupported-script", Severity::Warn, "Script the engine does not replace",
        "The engine runs this script with cscript but does not provide the objects of the MDT scripts (ZTIUtility.vbs). A script that uses them fails. Rewrite it in PowerShell."),
    rule("no-image", Severity::Warn, "Disk erased without an image",
        "The sequence erases the disk but never installs an operating system."),
    rule("wipe-with-other-steps", Severity::Error, "Secure wipe among other steps",
        "The engine runs no sequence that mixes a secure wipe with other steps, not even disabled ones. Create a wipe sequence of its own on the page Wipe certificates."),
    rule("unknown-condition", Severity::Warn, "Condition the engine does not know",
        "A condition of the step or its group is a file, a folder, \"none of\" or another kind the engine does not know. It counts as not met, so the step may never run. Use a task sequence variable or a registry value instead."),
];

/// Where a rule applies.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Hit {
    pub rule: &'static str,
    pub severity: Severity,
    pub title: &'static str,
    pub explanation: &'static str,
    /// Position of the step among all steps, from 1.
    pub number: usize,
    pub step: String,
}

#[derive(Clone, Copy, PartialEq)]
enum Phase {
    WinPe,
    FullOs,
    Unknown,
}

/// These do nothing useful, or harm, in Windows PE.
const IN_WINDOWS: [&str; 13] = [
    "application",
    "windowsupdate",
    "vendorupdate",
    "firmware",
    "compliance",
    "domainjoin",
    "osrole",
    "langpacks",
    "gpopack",
    "sysprep",
    "postapply",
    "userstate-restore",
    "autopilot-hash",
];
const IN_WINPE: [&str; 2] = ["partition", "apply"];

pub fn rule_by_id(id: &str) -> Option<&'static Rule> {
    RULES.iter().find(|r| r.id.eq_ignore_ascii_case(id.trim()))
}

fn mentions(step: &Step, words: &[&str]) -> bool {
    let text = format!("{} {}", step.name, step.action).to_ascii_lowercase();
    words.iter().any(|w| text.contains(w))
}

/// The steps `RDTFirmwareUpdate` and `RDTFirmwareSettings` suspend BitLocker themselves.
fn is_firmware(step: &Step) -> bool {
    step.handler == "vendorupdate"
        || (step.handler.is_empty()
            && mentions(step, &["firmware", "bios update", "bios-update", "flash", "biosupdate"]))
}

fn is_cleanup(step: &Step) -> bool {
    step.handler == "sysprep"
        || (step.handler.is_empty()
            && (mentions(step, &["lticleanup.wsf"])
                || (step.action.to_ascii_lowercase().contains("minint")
                    && mentions(step, &["rd ", "rmdir", "remove-item"]))
                || mentions(step, &["cleanup", "clean up", "clean-up"])))
}

fn is_own_update(step: &Step) -> bool {
    matches!(step.handler, "" | "powershell")
        && mentions(
            step,
            &[
                "wusa",
                ".msu",
                "install-windowsupdate",
                "pswindowsupdate",
                "usoclient",
                "get-windowsupdate",
            ],
        )
}

/// The rules a sequence breaks, except those it is exempt from.
pub fn lint(xml: &str, ignore: &[String]) -> io::Result<Vec<Hit>> {
    let doc = parse(xml, "TS.xml")?;
    let mut hits = inspect(&steps(&doc));
    let all = || doc.descendants().filter(|n| named(*n, "step"));
    let wipe = |node: &Node| {
        node.attribute("type")
            .is_some_and(|t| t.eq_ignore_ascii_case("RDTSecureWipe"))
    };
    if let Some(at) = all().position(|n| wipe(&n)).filter(|_| !all().all(|n| wipe(&n))) {
        let name = all().nth(at).and_then(|n| n.attribute("name")).unwrap_or_default();
        hits.push(hit("wipe-with-other-steps", at + 1, name));
    }
    hits.retain(|h| !ignore.iter().any(|id| id.trim().eq_ignore_ascii_case(h.rule)));
    hits.sort_by_key(|h| (h.number, h.severity));
    Ok(hits)
}

fn hit(id: &str, number: usize, step: &str) -> Hit {
    let rule = rule_by_id(id).expect("a rule of this file");
    Hit {
        rule: rule.id,
        severity: rule.severity,
        title: rule.title,
        explanation: rule.explanation,
        number,
        step: step.to_string(),
    }
}

fn inspect(steps: &[Step]) -> Vec<Hit> {
    let mut hits: Vec<Hit> = Vec::new();
    let mut hit = |id: &str, step: &Step| {
        if !hits.iter().any(|h| h.rule == id && h.number == step.number) {
            hits.push(self::hit(id, step.number, &step.name));
        }
    };
    let at = |name: &str| steps.iter().position(|s| s.handler == name);
    let last = |name: &str| steps.iter().rposition(|s| s.handler == name);
    let image = at("apply");

    if let Some(image) = image {
        for (name, id) in [("drivers", "drivers-before-image"), ("patches", "updates-before-image")] {
            // MDT templates have the step twice: the one behind the image does the work.
            if last(name).is_some_and(|l| l < image) {
                hit(id, &steps[at(name).unwrap_or(image)]);
            }
        }
        if at("configure").is_none_or(|c| c > image) {
            hit("image-without-answer-file", &steps[image]);
        }
        for step in &steps[image + 1..] {
            if matches!(step.handler, "partition" | "wipedisk") {
                hit("disk-after-image", step);
            }
        }
    } else if let Some(disk) = at("partition") {
        hit("no-image", &steps[disk]);
    }
    if let (Some(join), Some(network)) = (at("domainjoin"), last("nicconfig")) {
        if network > join {
            hit("join-before-network", &steps[join]);
        }
    }
    if let Some(capture) = at("capture") {
        if !steps[..capture].iter().any(|s| s.handler == "sysprep") {
            hit("capture-without-sysprep", &steps[capture]);
        }
    }

    // A sequence without an image refreshes or captures a running Windows, or does something of its own.
    let mut phase = if image.is_some() { Phase::WinPe } else { Phase::Unknown };
    let mut applied = false;
    let mut winpe_next = false;
    let mut encrypted: Option<&Step> = None;
    let mut cleaned = false;
    for (index, step) in steps.iter().enumerate() {
        if step.unknown_condition {
            hit("unknown-condition", step);
        }
        if !step.run_in.is_empty() {
            let here = match phase {
                Phase::WinPe => "WinPE",
                Phase::FullOs => "FullOS",
                Phase::Unknown => step.run_in.as_str(),
            };
            if !step.run_in.eq_ignore_ascii_case(here) {
                hit("never-runs", step);
                continue;
            }
        }
        match step.handler {
            "reboot" => {
                phase = match (step.certain, phase) {
                    (false, Phase::FullOs) if !winpe_next => Phase::FullOs,
                    (false, _) => Phase::Unknown,
                    (true, _) if winpe_next => Phase::WinPe,
                    (true, _) if applied || phase == Phase::FullOs => Phase::FullOs,
                    _ => Phase::Unknown,
                };
                winpe_next = false;
                continue;
            }
            "bootpe" => winpe_next = true,
            "apply" => {
                if phase == Phase::FullOs {
                    hit("wrong-phase", step);
                }
                applied = true;
            }
            name if phase == Phase::WinPe && IN_WINDOWS.contains(&name) => {
                hit(if applied { "missing-restart" } else { "wrong-phase" }, step);
                // Everything behind it has the same cause.
                phase = Phase::Unknown;
            }
            name if phase == Phase::FullOs && IN_WINPE.contains(&name) => hit("wrong-phase", step),
            _ => {}
        }
        if step.continue_on_error && matches!(step.handler, "partition" | "apply") {
            hit("errors-ignored", step);
        }
        let action = step.action.to_ascii_lowercase();
        if step.handler.is_empty() && (action.contains(".wsf") || action.contains(".vbs")) {
            hit("unsupported-script", step);
        }
        match step.handler {
            "bitlocker" if phase != Phase::WinPe => encrypted = Some(step),
            "bde-suspend" => encrypted = None,
            _ if is_firmware(step) => {
                if let Some(encryption) = encrypted.take() {
                    hit("bitlocker-before-firmware", encryption);
                }
            }
            _ => {}
        }
        if is_cleanup(step) {
            cleaned = true;
        } else if cleaned && step.handler == "application" {
            hit("apps-after-cleanup", step);
        }
        if is_own_update(step) && phase != Phase::WinPe {
            let restarts = steps[index + 1..]
                .iter()
                .take_while(|s| !matches!(s.handler, "application" | "sysprep" | "capture" | "bitlocker"))
                .any(|s| matches!(s.handler, "reboot" | "windowsupdate"));
            if !restarts {
                hit("updates-without-restart", step);
            }
        }
    }
    hits
}

#[cfg(test)]
mod tests {
    use super::super::testing;
    use super::*;

    fn ids(body: &str) -> Vec<(&'static str, usize)> {
        let xml = format!("<sequence>{body}</sequence>");
        lint(&xml, &[]).unwrap().iter().map(|h| (h.rule, h.number)).collect()
    }

    fn run(name: &str) -> String {
        match name {
            "disk" => r#"<step name="Disk" type="SMS_TaskSequence_PartitionDiskAction"/>"#.into(),
            "image" => r#"<step name="Image" type="BDD_InstallOS"/>"#.into(),
            "drivers" => r#"<step name="Drivers" type="BDD_InjectDrivers"/>"#.into(),
            "patches" => r#"<step name="Patches" type="BDD_InstallUpdatesOffline"/>"#.into(),
            "restart" => r#"<step name="Restart" type="SMS_TaskSequence_RebootAction"/>"#.into(),
            "app" => r#"<step name="App" type="BDD_InstallApplication"/>"#.into(),
            "vendor" => r#"<step name="Vendor" type="RDTVendorUpdate"/>"#.into(),
            script if script.contains('.') || script.contains(' ') => {
                format!(r#"<step name="Command"><action>{script}</action></step>"#)
            }
            script => format!(r#"<step name="{script}"><action>cscript "%SCRIPTROOT%\{script}.wsf"</action></step>"#),
        }
    }

    fn order(steps: &[&str]) -> Vec<(&'static str, usize)> {
        ids(&steps.iter().map(|s| run(s)).collect::<String>())
    }

    #[test]
    fn the_generated_order_and_disabled_steps_are_fine() {
        assert_eq!(lint(&testing::sequence(""), &[]).unwrap(), []);
        assert_eq!(
            order(&[
                "disk",
                "ZTIConfigure",
                "drivers",
                "image",
                "drivers",
                "patches",
                "restart",
                "ZTIWindowsUpdate",
                "app"
            ]),
            []
        );
        // Build and capture: the second restart goes to Windows PE.
        assert_eq!(
            order(&[
                "disk",
                "ZTIConfigure",
                "image",
                "restart",
                "app",
                "LTISysprep",
                r#"cscript "%SCRIPTROOT%\LTIApply.wsf" /PE"#,
                "restart",
                "ZTIBackup",
            ]),
            []
        );
        assert_eq!(ids(r#"<step type="BDD_InstallOS" disable="true"/>"#), []);
    }

    #[test]
    fn each_risky_order_is_found_at_its_step() {
        assert_eq!(
            order(&["disk", "ZTIConfigure", "drivers", "patches", "image"]),
            [("drivers-before-image", 3), ("updates-before-image", 4)]
        );
        assert_eq!(order(&["ZTIConfigure", "image", "disk"]), [("disk-after-image", 3)]);
        assert_eq!(
            order(&["disk", "image", "ZTIConfigure"]),
            [("image-without-answer-file", 2)]
        );
        assert_eq!(
            order(&["disk", "ZTIConfigure", "image", "app", "app"]),
            [("missing-restart", 4)]
        );
        assert_eq!(order(&["app", "ZTIConfigure", "image"]), [("wrong-phase", 1)]);
        // Every client sequence of MDT has this step before the disk is formatted. In Windows PE it does nothing.
        assert_eq!(order(&["ZTIGroups", "ZTIConfigure", "image"]), []);
        // Neither does the recovery step, which MDT puts between the image and the restart.
        assert_eq!(order(&["disk", "ZTIConfigure", "image", "ZTIWinRE"]), []);
        assert_eq!(
            order(&["ZTIConfigure", "image", "restart", "ZTIDomainJoin", "ZTINicConfig"]),
            [("join-before-network", 4)]
        );
        assert_eq!(
            order(&["ZTIConfigure", "image", "restart", "ZTIBde", "app", "vendor"]),
            [("bitlocker-before-firmware", 4)]
        );
        assert_eq!(
            order(&[
                "ZTIConfigure",
                "image",
                "restart",
                "ZTIBde",
                "ZTIDisableBDEProtectors",
                "vendor"
            ]),
            []
        );
        assert_eq!(
            order(&["ZTIConfigure", "image", "restart", "cmd /c rd /s /q C:\\MININT", "app"]),
            [("apps-after-cleanup", 5)]
        );
        assert_eq!(
            order(&[
                "ZTIConfigure",
                "image",
                "restart",
                "wusa.exe update.msu /quiet",
                "app",
                "restart"
            ]),
            [("updates-without-restart", 4)]
        );
        assert_eq!(
            order(&[
                "ZTIConfigure",
                "image",
                "restart",
                "wusa.exe update.msu /quiet",
                "restart",
                "app"
            ]),
            []
        );
        // The firmware step suspends BitLocker itself. In Windows PE it does nothing.
        let firmware = r#"<step name="BIOS and firmware updates" type="RDTFirmwareUpdate"><action>RDTFirmwareUpdate</action></step>"#;
        let begin = run("ZTIConfigure") + &run("image");
        assert_eq!(
            ids(&format!("{begin}{}{}{firmware}", run("restart"), run("ZTIBde"))),
            []
        );
        assert_eq!(ids(&format!("{begin}{firmware}")), [("missing-restart", 3)]);
        let wipe = r#"<step name="Erase" type="RDTSecureWipe" runIn="WinPE"/>"#;
        assert_eq!(ids(wipe), []);
        assert_eq!(
            ids(&format!(r#"<step name="Off" disable="true"/>{wipe}"#)),
            [("wipe-with-other-steps", 2)]
        );
        assert_eq!(order(&["ZTIBackup"]), [("capture-without-sysprep", 1)]);
        assert_eq!(order(&["disk"]), [("no-image", 1)]);
        assert_eq!(
            order(&["ZTIConfigure", "image", "restart", "cscript own.wsf"]),
            [("unsupported-script", 4)]
        );
    }

    #[test]
    fn phases_errors_and_exemptions() {
        let body = format!(
            r#"{}<step name="Image" type="BDD_InstallOS" continueOnError="true"/>{}<step name="Late" runIn="WinPE"><action>a.exe</action></step>"#,
            run("ZTIConfigure"),
            run("restart")
        );
        assert_eq!(ids(&body), [("errors-ignored", 2), ("never-runs", 4)]);
        let left = lint(&format!("<sequence>{body}</sequence>"), &["Never-Runs".into()]).unwrap();
        assert_eq!(left.len(), 1);
        assert_eq!(left[0].rule, "errors-ignored");
        // A restart that only some PCs make leaves the phase open.
        let maybe = format!(
            r#"{}{}<step type="SMS_TaskSequence_RebootAction" name="Maybe"><condition><expression><variable name="Variable">Make</variable><variable name="Operator">equals</variable><variable name="Value">X</variable></expression></condition></step>{}"#,
            run("ZTIConfigure"),
            run("image"),
            run("app")
        );
        assert_eq!(ids(&maybe), []);
        // A condition the engine does not know, on the step or its group.
        let odd = format!(
            r#"<group name="G"><condition><expression type="SMS_TaskSequence_FileConditionExpression"><variable name="Path">q</variable></expression></condition>{}</group><step name="Not"><condition><operator type="not"><expression variable="Make" operator="equals" value="X"/></operator></condition><action>a.exe</action></step><step name="Exists"><condition><expression variable="A" operator="exists"/></condition><action>a.exe</action></step>"#,
            run("app")
        );
        assert_eq!(ids(&odd), [1, 2, 3].map(|n| ("unknown-condition", n)));
        let maker = r#"<step name="Maker"><condition><expression type="SMS_TaskSequence_WMIConditionExpression"><variable name="Query">q</variable></expression></condition><action>a.exe</action></step>"#;
        assert_eq!(ids(maker), []);
        assert!(lint("<sequence", &[]).is_err());
    }

    #[test]
    fn rules_have_their_own_ids_and_a_full_text() {
        for (at, rule) in RULES.iter().enumerate() {
            assert!(
                rule.explanation.ends_with('.') && !rule.title.ends_with('.'),
                "{}",
                rule.id
            );
            assert!(RULES[..at].iter().all(|other| other.id != rule.id), "{}", rule.id);
        }
        assert!(rule_by_id(" Missing-Restart ").is_some() && rule_by_id("x").is_none());
    }
}
