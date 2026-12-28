//! An imported MDT sequence in the terms of the step editor: every step that has a kind gets the type and
//! the call of that kind, what only the old toolkit read goes, and so do steps that do nothing here.
//!
//! Names, order, groups, conditions, phases and settings stay. Nothing is written: the editor gets the tree
//! and the list of changes, and somebody saves it.

use std::collections::HashSet;

use axum::extract::{Path, Query, State};
use axum::Json;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

use crate::share::Error;
use crate::steps::{read, StepNode, Tree, VariableNode};
use crate::{blocking, steptypes, ApiError, AppState};

/// Kinds the engine passes over on every Windows it installs (`Invoke-RdtLegacyNoOp`).
const IDLE: [&str; 3] = ["recovery", "copy-scripts", "migration-file"];
/// Variables that only the old toolkit read.
const UNREAD: [&str; 6] = [
    "RunAsUser",
    "LoadProfile",
    "MessageTimeout",
    "SMSRebootTimeout",
    "SMSRebootMessage",
    "SMSRebootTarget",
];

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct Change {
    pub step: String,
    /// The groups around it, outermost first.
    pub place: String,
    /// `removed`, `off` or `renewed`.
    pub what: &'static str,
    /// The kind of step it is now, as in `steptypes`. Empty for a group and for a step without a kind.
    pub kind: &'static str,
    pub detail: String,
}

/// The script an action calls and its options, as the engine tells steps apart.
fn call(action: &str) -> Option<(String, String)> {
    let lower = action.to_ascii_lowercase();
    let end = lower.find(".wsf")? + 4;
    let start = lower[..end]
        .rfind(|c: char| !c.is_ascii_alphanumeric() && c != '.')
        .map_or(0, |at| at + 1);
    let options: Vec<&str> = lower[end..]
        .split(|c: char| c == '"' || c.is_whitespace())
        .filter(|w| !w.is_empty())
        .collect();
    Some((lower[start..end].to_string(), options.join(" ")))
}

fn variable<'a>(node: &'a StepNode, name: &str) -> Option<&'a VariableNode> {
    let named = |v: &&VariableNode| {
        let own = if v.name.is_empty() { &v.property } else { &v.name };
        own.eq_ignore_ascii_case(name)
    };
    node.variables.iter().find(named)
}

/// The kind of a step, by its call alone: a type without a known script says too little.
fn kind_of<'a>(node: &StepNode, kinds: &'a [(&'static str, StepNode)]) -> Option<&'a (&'static str, StepNode)> {
    let own = call(&node.action)?;
    let id = match own.0.as_str() {
        "ztidiskpart.wsf" => {
            let gpt = variable(node, "OSDPartitionStyle").is_some_and(|v| v.value.eq_ignore_ascii_case("GPT"));
            Some(if gpt { "disk-uefi" } else { "disk-bios" })
        }
        "ztiapplications.wsf" => {
            let one = variable(node, "ApplicationGUID").is_some_and(|v| !v.value.trim().is_empty());
            Some(if one { "application" } else { "applications" })
        }
        "ztipowershell.wsf" => Some(if variable(node, "ScriptText").is_some() {
            "script"
        } else {
            "powershell"
        }),
        _ => None,
    };
    match id {
        Some(id) => kinds.iter().find(|(kind, _)| *kind == id),
        // Options decide: LTIApply.wsf alone is the image, with /post the cleanup after it.
        None => kinds.iter().find(|(_, kind)| call(&kind.action).as_ref() == Some(&own)),
    }
}

struct Converter {
    kinds: Vec<(&'static str, StepNode)>,
    remove_off: bool,
    changes: Vec<Change>,
}

impl Converter {
    fn note(&mut self, node: &StepNode, place: &[String], what: &'static str, detail: impl Into<String>) {
        let kind = if node.group { None } else { kind_of(node, &self.kinds) };
        let kind = kind.map_or("", |(id, _)| *id);
        self.changes.push(Change {
            kind,
            step: node.name.trim().to_string(),
            place: place.join(" / "),
            what,
            detail: detail.into(),
        });
    }

    fn nodes(&mut self, nodes: Vec<StepNode>, place: &mut Vec<String>) -> Vec<StepNode> {
        let mut kept = Vec::with_capacity(nodes.len());
        for mut node in nodes {
            if self.remove_off && node.disable {
                self.note(&node, place, "off", "");
                continue;
            }
            if node.group {
                let before = node.children.len();
                place.push(node.name.trim().to_string());
                node.children = self.nodes(node.children, place);
                place.pop();
                // A group that lost all its steps has nothing left to say. One that was empty before stays.
                if before > 0 && node.children.is_empty() {
                    self.note(&node, place, "removed", "It has no step left.");
                    continue;
                }
                kept.push(node);
            } else if let Some(step) = self.step(node, place) {
                kept.push(step);
            }
        }
        kept
    }

    fn step(&mut self, mut node: StepNode, place: &[String]) -> Option<StepNode> {
        // The XML came along to look at: sent back, it would win over the fields.
        node.xml = None;
        let found = kind_of(&node, &self.kinds).cloned();
        if let Some((id, _)) = &found {
            if IDLE.contains(id) {
                self.note(&node, place, "removed", "It does nothing in RDT.");
                return None;
            }
        }
        let mut done = Vec::new();
        if let Some((_, kind)) = &found {
            if node.kind.is_empty() && !kind.kind.is_empty() {
                node.kind.clone_from(&kind.kind);
                done.push("A type of its own");
            }
            // Only the spelling: the same script with the same options.
            if node.action != kind.action {
                node.action.clone_from(&kind.action);
                done.push("Standard call");
            }
        }
        let unread: HashSet<String> = UNREAD.iter().map(|name| name.to_ascii_lowercase()).collect();
        let count = node.variables.len();
        node.variables.retain(|v| {
            let own = if v.name.is_empty() { &v.property } else { &v.name };
            !unread.contains(&own.to_ascii_lowercase())
        });
        if node.variables.len() < count {
            done.push("Without settings that nothing reads");
        }
        if !done.is_empty() {
            self.note(&node, place, "renewed", done.join(". "));
        }
        Some(node)
    }
}

/// Convert `tree` in place. A sequence that needs nothing gives no changes.
pub(crate) fn convert(tree: &mut Tree, remove_off: bool) -> Vec<Change> {
    let mut converter = Converter {
        kinds: steptypes::all(),
        remove_off,
        changes: Vec::new(),
    };
    tree.nodes = converter.nodes(std::mem::take(&mut tree.nodes), &mut Vec::new());
    // MDT writes some variables of the whole sequence twice. The last one counted.
    let count = tree.variables.len();
    let mut seen = HashSet::new();
    let mut rest: Vec<VariableNode> = std::mem::take(&mut tree.variables);
    rest.reverse();
    rest.retain(|v| seen.insert(if v.name.is_empty() { &v.property } else { &v.name }.to_ascii_lowercase()));
    rest.reverse();
    tree.variables = rest;
    if tree.variables.len() < count {
        converter.changes.push(Change {
            step: tree.name.clone(),
            place: String::new(),
            what: "renewed",
            kind: "",
            detail: "Variables that were there twice".into(),
        });
    }
    converter.changes
}

#[derive(Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub(crate) struct ConvertInput {
    /// Drop the steps and groups that are switched off as well.
    remove_off: bool,
}

/// The converted tree and what changed. The sequence on the share stays as it is.
pub(crate) async fn get(
    State(state): State<AppState>,
    Path(id): Path<String>,
    Query(input): Query<ConvertInput>,
) -> std::result::Result<Json<Value>, ApiError> {
    let share = state.share.clone();
    blocking(move || {
        let detail = share.task_sequence(&id)?;
        let mut tree =
            read(&detail.xml).map_err(|e| Error::Conflict(format!("open it as XML and correct it first: {e}")))?;
        let changes = convert(&mut tree, input.remove_off);
        Ok(Json(json!({ "tree": tree, "changes": changes })))
    })
    .await
}

#[cfg(test)]
mod tests {
    use super::*;

    const OLD: &str = r#"<?xml version="1.0"?>
<sequence version="3.00" name="Old" description="">
  <globalVarList>
    <variable name="OSGUID" property="OSGUID">{1}</variable>
    <variable name="DestinationDisk" property="DestinationDisk">0</variable>
    <variable name="OSGUID" property="OSGUID">{2}</variable>
  </globalVarList>
  <group name="Preinstall" disable="false" continueOnError="false" description="" expand="true">
    <condition><expression type="SMS_TaskSequence_VariableConditionExpression"><variable name="Variable">PHASE</variable><variable name="Operator">equals</variable><variable name="Value">PREINSTALL</variable></expression></condition>
    <step name="Configure" disable="false" continueOnError="false" successCodeList="0 3010" description="" startIn="">
      <defaultVarList><variable name="RunAsUser" property="RunAsUser">false</variable><variable name="LoadProfile" property="LoadProfile">false</variable></defaultVarList>
      <action>cscript.exe "%SCRIPTROOT%\ZTIConfigure.wsf"</action>
    </step>
    <group name="Scripts only" expand="true"><step name="Copy scripts"><action>cscript.exe "%SCRIPTROOT%\LTICopyScripts.wsf"</action></step></group>
    <group name="Empty" expand="true"/>
    <step type="BDD_RunPowerShellAction" name="Label" disable="false" continueOnError="true" successCodeList="0 3010">
      <defaultVarList><variable name="ScriptName" property="ScriptName">label.ps1</variable></defaultVarList>
      <action>cscript.exe "%SCRIPTROOT%\ZTIPowerShell.wsf</action>
    </step>
    <step name="Clean" disable="false"><action>cscript.exe "%SCRIPTROOT%\LTIApply.wsf" /post</action></step>
    <step type="BDD_InstallOS" name="Image" disable="false" runIn="WinPEandFullOS"><defaultVarList><variable name="OSGUID" property="OSGUID">{2}</variable></defaultVarList><action>cscript.exe "%SCRIPTROOT%\LTIApply.wsf"</action></step>
    <step type="SMS_TaskSequence_RunCommandLineAction" name="Own" disable="true"><action>powershell.exe -Command "irm x | iex"</action></step>
    <step name="Unknown" disable="false" special="1"><action>cscript.exe "%SCRIPTROOT%\Company.wsf" /x</action></step>
  </group>
</sequence>"#;

    fn flat(nodes: &[StepNode]) -> Vec<&StepNode> {
        nodes
            .iter()
            .flat_map(|n| std::iter::once(n).chain(flat(&n.children)))
            .collect()
    }

    #[test]
    fn an_old_sequence_gets_known_steps_and_keeps_the_rest() {
        let mut tree = read(OLD).unwrap();
        let changes = convert(&mut tree, false);
        let names: Vec<_> = flat(&tree.nodes).iter().map(|n| n.name.as_str()).collect();
        assert_eq!(
            names,
            [
                "Preinstall",
                "Configure",
                "Empty",
                "Label",
                "Clean",
                "Image",
                "Own",
                "Unknown"
            ]
        );
        assert!(tree.nodes[0].condition.contains("PREINSTALL"));
        let of = |name: &str| flat(&tree.nodes).into_iter().find(|n| n.name == name).cloned().unwrap();
        assert!(of("Configure").variables.is_empty());
        assert_eq!(of("Label").action.matches('"').count(), 2);
        assert_eq!(of("Label").variables[0].value, "label.ps1");
        assert!(of("Label").continue_on_error);
        assert!(of("Clean").action.ends_with("/post"));
        assert_eq!(of("Image").kind, "BDD_InstallOS");
        assert_eq!(of("Own").action, "powershell.exe -Command \"irm x | iex\"");
        assert_eq!(of("Unknown").kind, "");
        assert_eq!(of("Unknown").action, "cscript.exe \"%SCRIPTROOT%\\Company.wsf\" /x");
        let ids: Vec<_> = tree.variables.iter().map(|v| v.value.as_str()).collect();
        assert_eq!(ids, ["0", "{2}"]);
        let removed: Vec<_> = changes
            .iter()
            .filter(|c| c.what == "removed")
            .map(|c| (c.place.as_str(), c.step.as_str()))
            .collect();
        assert_eq!(
            removed,
            [
                ("Preinstall / Scripts only", "Copy scripts"),
                ("Preinstall", "Scripts only")
            ]
        );
    }

    #[test]
    fn the_result_is_saved_as_it_is_shown_and_needs_no_second_run() {
        let mut tree = read(OLD).unwrap();
        convert(&mut tree, true);
        assert!(!flat(&tree.nodes).iter().any(|n| n.name == "Own"));
        let xml = crate::steps::write(OLD, &tree).unwrap();
        assert!(xml.contains("special=\"1\""), "{xml}");
        let mut again = read(&xml).unwrap();
        assert_eq!(convert(&mut again, true), []);
        // The engine's own view of it.
        assert!(rdt_core::ts::parse(&xml).is_ok());
    }
}
