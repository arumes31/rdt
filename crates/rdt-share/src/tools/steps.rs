//! The steps of a sequence in the order a new computer runs them, with what the engine does for each.

use crate::media_catalog::{field, named};
use roxmltree::{Document, Node};

/// What `Get-RdtNativeHandler` of the engine picks for a step. Empty: a command line.
pub fn handler(kind: &str, action: &str) -> &'static str {
    let (kind, action) = (kind.to_ascii_lowercase(), action.to_ascii_lowercase());
    let runs = |script: &str| action.contains(script);
    let is = |names: &[&str]| names.contains(&kind.as_str());
    if kind.contains("rebootaction") {
        return "reboot";
    }
    if kind.contains("setvariableaction") {
        return "variable";
    }
    if kind.contains("partitiondiskaction") {
        return "partition";
    }
    if is(&[
        "bdd_installos",
        "bdd_applyimage",
        "sms_tasksequence_applyoperatingsystemimageaction",
    ]) {
        return "apply";
    }
    if kind.contains("capturesystemimageaction") || is(&["bdd_captureimage"]) {
        return "capture";
    }
    if is(&["bdd_gather"]) || runs("ztigather.wsf") {
        return "gather";
    }
    if runs("ztidiskpart.wsf") {
        return "partition";
    }
    if runs("ztibackup.wsf") {
        return "capture";
    }
    if is(&["bdd_installapplication", "sms_tasksequence_installapplicationaction"]) || runs("ztiapplications.wsf") {
        return "application";
    }
    if is(&["bdd_injectdrivers"]) || runs("ztidrivers.wsf") {
        return "drivers";
    }
    if is(&["bdd_installupdatesoffline"]) || runs("ztipatches.wsf") {
        return "patches";
    }
    if runs("ztiwindowsupdate.wsf") {
        return "windowsupdate";
    }
    if runs("ltiapply.wsf") {
        return match () {
            () if action.contains("/post") => "postapply",
            () if action.contains("/pe") => "bootpe",
            () if action.contains("/bcd") => "",
            () => "apply",
        };
    }
    if runs("ztiuserstate.wsf") {
        return if runs("/restore") {
            "userstate-restore"
        } else {
            "userstate-capture"
        };
    }
    if is(&["bdd_configure"]) {
        return "configure";
    }
    if is(&["bdd_recoverdomainjoin"]) {
        return "domainjoin";
    }
    if is(&["bdd_installroles", "bdd_uninstallroles"]) {
        return "osrole";
    }
    if is(&["bdd_runpowershellaction"]) {
        return "powershell";
    }
    if is(&["rdtvendorupdate"]) {
        return "vendorupdate";
    }
    const OWN: &[(&str, &str)] = &[
        ("rdtfirmwareupdate", "firmware"),
        ("rdtfirmwaresettings", "firmwaresettings"),
        ("rdtremoveapps", "removeapps"),
        ("rdtcompliance", "compliance"),
        ("rdtsecurewipe", "securewipe"),
    ];
    if let Some((_, name)) = OWN.iter().find(|(own, _)| kind == *own) {
        return name;
    }
    if is(&["rdtautopilothash"]) || runs("rdtautopilothash") {
        return "autopilot-hash";
    }
    const SCRIPTS: &[(&str, &str)] = &[
        ("ztiwipedisk.wsf", "wipedisk"),
        ("ztivalidate.wsf", "validate"),
        ("zticonfigure.wsf", "configure"),
        ("ztigroups.wsf", "groups"),
        ("ztidomainjoin.wsf", "domainjoin"),
        ("ztiosrole.wsf", "osrole"),
        ("ztilangpacksonline.wsf", "langpacks"),
        ("ztipowershell.wsf", "powershell"),
        ("ztinextphase.wsf", "nextphase"),
        ("ltisysprep.wsf", "sysprep"),
        ("lticopyscripts.wsf", "copyscripts"),
        ("ltioem.wsf", "oem"),
        ("ztisetuprollback.wsf", "setuprollback"),
        ("ztitatoo.wsf", "tattoo"),
        ("ztibde.wsf", "bitlocker"),
        ("ztidisablebdeprotectors.wsf", "bde-suspend"),
        ("ztinicconfig.wsf", "nicconfig"),
        ("ztioptin.wsf", "optin"),
        ("ztiapplygpopack.wsf", "gpopack"),
        ("ztibioscheck.wsf", "bioscheck"),
        ("ztiwinre.wsf", "winre"),
        ("ztiappxmlgen.wsf", "appxmlgen"),
        ("ztivhdcreate.wsf", "vhdcreate"),
    ];
    SCRIPTS
        .iter()
        .find(|(script, _)| runs(script))
        .map_or("", |(_, name)| name)
}

#[derive(Debug, Clone)]
pub struct Step {
    /// Position among all steps of the file, from 1.
    pub number: usize,
    pub name: String,
    pub handler: &'static str,
    pub action: String,
    /// `WinPE` or `FullOS`, from the step or its groups. Empty when it runs in both.
    pub run_in: String,
    /// False when a condition decides that only the PC can answer.
    pub certain: bool,
    /// A condition of the step or its groups is of a kind the engine does not know, so it counts as not met.
    pub unknown_condition: bool,
    pub continue_on_error: bool,
}

/// `true` with the attribute set to true, in any letter case.
fn flag(node: Node<'_, '_>, name: &str) -> bool {
    node.attribute(name).is_some_and(|v| v.eq_ignore_ascii_case("true"))
}

fn runnable<'a, 'i>(doc: &'a Document<'i>) -> impl Iterator<Item = (usize, Node<'a, 'i>)> {
    doc.descendants()
        .filter(|n| named(*n, "step"))
        .enumerate()
        .filter(|(_, n)| !n.ancestors().any(|a| flag(a, "disable")))
}

/// Name and value of the variables in the lists of a node.
pub fn variables(node: Node<'_, '_>) -> Vec<(String, String)> {
    node.children()
        .filter(|n| named(*n, "defaultVarList") || named(*n, "globalVarList") || named(*n, "variable"))
        .flat_map(|n| {
            if named(n, "variable") {
                vec![n]
            } else {
                n.children().filter(|c| named(*c, "variable")).collect()
            }
        })
        .map(|n| {
            let name = n
                .attribute("name")
                .filter(|v| !v.is_empty())
                .or_else(|| n.attribute("property"))
                .unwrap_or_default();
            (name.to_string(), n.text().unwrap_or_default().trim().to_string())
        })
        .collect()
}

/// The enabled steps, without those a new computer never runs.
pub fn steps(doc: &Document<'_>) -> Vec<Step> {
    let mut found = Vec::new();
    for (at, node) in runnable(doc) {
        let mut certain = true;
        let mut never = false;
        let mut run_in = String::new();
        let mut continue_on_error = false;
        let mut unknown_condition = false;
        for part in node.ancestors().filter(|n| named(*n, "step") || named(*n, "group")) {
            let condition = part.children().find(|n| named(*n, "condition"));
            unknown_condition |= condition.is_some_and(|c| c.descendants().skip(1).any(unknown));
            match condition.map(|c| all(c)) {
                Some(Some(false)) => never = true,
                Some(None) => certain = false,
                _ => {}
            }
            let phase = part.attribute("runIn").unwrap_or_default().trim();
            if run_in.is_empty() && !phase.eq_ignore_ascii_case("WinPEandFullOS") {
                run_in = phase.to_string();
            }
            continue_on_error |= flag(part, "continueOnError");
        }
        if never {
            continue;
        }
        let action = field(node, "action").to_string();
        found.push(Step {
            number: at + 1,
            name: node.attribute("name").unwrap_or_default().to_string(),
            handler: handler(node.attribute("type").unwrap_or_default(), &action),
            action,
            run_in,
            certain,
            unknown_condition,
            continue_on_error,
        });
    }
    found
}

/// Every variable the sequence sets, with the step it belongs to: `(step, name, value)`. The step is
/// empty for the variables of the whole sequence. Disabled steps are left out.
pub fn assigned(doc: &Document<'_>) -> Vec<(String, String, String)> {
    let mut found: Vec<_> = variables(doc.root_element())
        .into_iter()
        .map(|(name, value)| (String::new(), name, value))
        .collect();
    for (_, node) in runnable(doc) {
        let step = node.attribute("name").unwrap_or_default();
        found.extend(
            variables(node)
                .into_iter()
                .map(|(name, value)| (step.to_string(), name, value)),
        );
    }
    found
}

/// The command lines of the enabled steps: `(step, command)`.
pub fn commands(doc: &Document<'_>) -> Vec<(String, String)> {
    runnable(doc)
        .map(|(_, node)| {
            (
                node.attribute("name").unwrap_or_default().to_string(),
                field(node, "action").to_string(),
            )
        })
        .filter(|(_, command)| !command.is_empty())
        .collect()
}

/// Whether the engine does not know this part of a condition (`Get-RdtUnknownConditions`).
fn unknown(node: Node<'_, '_>) -> bool {
    let kind = node.attribute("type").unwrap_or_default().to_ascii_lowercase();
    if named(node, "operator") {
        return !matches!(kind.as_str(), "and" | "or");
    }
    if !named(node, "expression") {
        return false;
    }
    if kind == "sms_tasksequence_wmiconditionexpression" {
        return false;
    }
    let operator = read(node, "Operator").to_ascii_lowercase();
    !matches!(
        kind.as_str(),
        "" | "sms_tasksequence_variableconditionexpression" | "sms_tasksequence_registryconditionexpression"
    ) || !matches!(
        operator.as_str(),
        "equals" | "notequals" | "greaterthan" | "lessthan" | "greaterthanorequals" | "lessthanorequals"
    )
}

/// A field of an expression: an attribute, or a `<variable>` below it.
fn read(node: Node<'_, '_>, name: &str) -> String {
    node.attribute(name.to_ascii_lowercase().as_str())
        .map(String::from)
        .or_else(|| {
            node.children()
                .find(|n| n.attribute("name").is_some_and(|v| v.eq_ignore_ascii_case(name)))
                .map(|n| n.text().unwrap_or_default().trim().to_string())
        })
        .unwrap_or_default()
}

/// Whether every child is true. `None`: only the PC knows.
fn all(node: Node<'_, '_>) -> Option<bool> {
    let answers: Vec<_> = node.children().filter(Node::is_element).map(judge).collect();
    if answers.contains(&Some(false)) {
        Some(false)
    } else if answers.contains(&None) {
        None
    } else {
        Some(true)
    }
}

fn judge(node: Node<'_, '_>) -> Option<bool> {
    if named(node, "operator") {
        return match node.attribute("type").unwrap_or_default().to_ascii_lowercase().as_str() {
            "and" => all(node),
            "not" => all(node).map(|v| !v),
            _ => {
                let answers: Vec<_> = node.children().filter(Node::is_element).map(judge).collect();
                if answers.contains(&Some(true)) {
                    Some(true)
                } else if answers.contains(&None) {
                    None
                } else {
                    Some(false)
                }
            }
        };
    }
    let read = |name: &str| read(node, name);
    let actual = match read("Variable").to_ascii_lowercase().as_str() {
        // The groups of MDT templates follow the phases in the order of the file.
        "phase" => return Some(true),
        "deploymenttype" => "NEWCOMPUTER",
        _ => return None,
    };
    match read("Operator").to_ascii_lowercase().as_str() {
        "equals" => Some(read("Value").eq_ignore_ascii_case(actual)),
        "notequals" => Some(!read("Value").eq_ignore_ascii_case(actual)),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn handlers_match_the_engine() {
        for (kind, action, wanted) in [
            ("SMS_TaskSequence_PartitionDiskAction", "", "partition"),
            ("BDD_InstallOS", "", "apply"),
            ("", r#"cscript.exe "%SCRIPTROOT%\LTIApply.wsf""#, "apply"),
            ("", r#"cscript.exe "%SCRIPTROOT%\LTIApply.wsf" /post"#, "postapply"),
            ("", r#"cscript.exe "%SCRIPTROOT%\LTIApply.wsf" /PE /BCD"#, "bootpe"),
            ("", r#"cscript.exe "%SCRIPTROOT%\ZTIBde.wsf""#, "bitlocker"),
            ("SMS_TaskSequence_RunCommandLineAction", "setup.exe", ""),
            ("RDTVendorUpdate", "RDTVendorUpdate", "vendorupdate"),
            ("SMS_TaskSequence_RebootAction", "smsboot.exe", "reboot"),
        ] {
            assert_eq!(handler(kind, action), wanted, "{kind} {action}");
        }
    }

    /// The engine decides in one place; this list must not fall behind it.
    #[test]
    fn every_script_the_engine_replaces_is_known() {
        let engine = include_str!("../../../../powershell/engine/Rdt/StepHandlers.ps1");
        let start = engine.find("function Get-RdtNativeHandler").unwrap();
        let body = &engine[start..start + engine[start..].find("\nfunction ").unwrap_or(engine.len() - start)];
        let mut seen = 0;
        for (at, _) in body.match_indices(r"\.wsf'") {
            let name = body[..at].rsplit('\'').next().unwrap();
            assert_ne!(handler("", &format!("{name}.wsf")), "", "{name}.wsf");
            seen += 1;
        }
        assert!(seen > 25, "{seen}");
        for (at, start) in body.match_indices("$Type -eq '") {
            let kind = body[at + start.len()..].split('\'').next().unwrap();
            assert_ne!(handler(kind, ""), "", "{kind}");
        }
    }

    #[test]
    fn steps_a_new_computer_skips_are_left_out() {
        let doc = Document::parse(
            r#"<sequence>
              <group name="Refresh"><condition><expression type="SMS_TaskSequence_VariableConditionExpression"><variable name="Variable">DeploymentType</variable><variable name="Operator">equals</variable><variable name="Value">REFRESH</variable></expression></condition><step name="Restart" type="SMS_TaskSequence_RebootAction"/></group>
              <group name="Install" runIn="WinPE" continueOnError="true"><condition><expression><variable name="Variable">PHASE</variable><variable name="Operator">equals</variable><variable name="Value">INSTALL</variable></expression></condition>
                <step name="Image" type="BDD_InstallOS" runIn="WinPEandFullOS"><defaultVarList><variable property="OSGUID">{1}</variable></defaultVarList></step>
                <step name="Off" disable="TRUE"/></group>
              <step name="Maybe"><condition><operator type="or"><expression><variable name="Variable">Make</variable><variable name="Operator">equals</variable><variable name="Value">X</variable></expression></operator></condition><action>a.exe</action></step>
            </sequence>"#,
        )
        .unwrap();
        let found = steps(&doc);
        assert_eq!(found.len(), 2);
        assert_eq!(
            (found[0].number, found[0].handler, found[0].run_in.as_str()),
            (2, "apply", "WinPE")
        );
        assert!(found[0].certain && found[0].continue_on_error);
        assert!(!found[1].certain && found[1].number == 4);
    }
}
