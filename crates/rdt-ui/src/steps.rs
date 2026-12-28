//! The step editor: a task sequence as a tree of groups and steps, and the edited tree back into TS.xml.
//!
//! The browser gets what it has fields for, and names each element by its number in the document. A
//! save starts from the elements themselves and changes only what differs, so attributes, elements and
//! comments that RDT does not know stay where they are.

use axum::extract::{Path, State};
use axum::Json;
use rdt_agent::util::sha256;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

use crate::model::TaskSequenceDetail;
use crate::share::{changed_since, Error, Result, Share};
use crate::xml::{self, Element, Node};
use crate::{blocking, steptypes, ApiError, AppState};

const MAX_DEPTH: usize = 40;
const MAX_NODES: usize = 5000;
const PHASES: [&str; 4] = ["", "WinPE", "FullOS", "WinPEandFullOS"];

/// Attributes of a step or group that have a field of their own.
const KNOWN: [&str; 13] = [
    "type",
    "name",
    "description",
    "disable",
    "continueOnError",
    "successCodeList",
    "runIn",
    "startIn",
    "expand",
    "retryCount",
    "retryPauseSeconds",
    "timeLimitMinutes",
    "allowSkip",
];
/// Of a step: numbers for the engine, with the largest it takes. The same as in `rdt_core::ts`.
const LIMITS: [(&str, u32); 3] = [
    ("retryCount", 20),
    ("retryPauseSeconds", 3600),
    ("timeLimitMinutes", 10080),
];

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub(crate) struct StepNode {
    /// Number of the element in the document that was opened. A copy keeps the number of its
    /// original, a new one has none.
    #[serde(rename = "ref", skip_serializing_if = "Option::is_none")]
    pub reference: Option<usize>,
    pub group: bool,
    #[serde(rename = "type")]
    pub kind: String,
    pub name: String,
    pub description: String,
    pub disable: bool,
    pub continue_on_error: bool,
    pub success_codes: String,
    pub run_in: String,
    pub start_in: String,
    pub retry_count: String,
    pub retry_pause_seconds: String,
    pub time_limit_minutes: String,
    /// Nobody may leave the step out after it failed.
    pub required: bool,
    pub action: String,
    pub variables: Vec<VariableNode>,
    /// The `<condition>` element, or empty.
    pub condition: String,
    /// What the element has besides: shown, never changed by the fields.
    #[serde(skip_deserializing)]
    pub other: Vec<String>,
    /// Of a step: the whole element, to look at. When it is sent back, it replaces the step and the
    /// fields above do not count.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub xml: Option<String>,
    pub children: Vec<StepNode>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub(crate) struct VariableNode {
    #[serde(rename = "ref", skip_serializing_if = "Option::is_none")]
    pub reference: Option<usize>,
    pub name: String,
    pub property: String,
    pub value: String,
}

#[derive(Debug, Default, Clone, Serialize, Deserialize)]
#[serde(default)]
pub(crate) struct Tree {
    /// Hash of the TS.xml the edits started from.
    pub revision: String,
    pub name: String,
    pub description: String,
    /// The variables of the whole sequence.
    pub variables: Vec<VariableNode>,
    pub nodes: Vec<StepNode>,
}

impl StepNode {
    /// In the order of [`LIMITS`].
    fn limits(&self) -> [&str; 3] {
        [&self.retry_count, &self.retry_pause_seconds, &self.time_limit_minutes]
    }
}

fn is_node(element: &Element) -> bool {
    element.name == "group" || element.name == "step"
}

fn flag(element: &Element, name: &str) -> bool {
    element.attr(name).is_some_and(|v| v.eq_ignore_ascii_case("true"))
}

/// An element as text, without the XML declaration of a document.
fn text_of(element: &Element) -> String {
    let text = element.write();
    let body = text.split_once("?>").map_or(text.as_str(), |(_, rest)| rest);
    body.trim().to_string()
}

fn variables_of(list: Option<&Element>) -> Vec<VariableNode> {
    let elements = list.into_iter().flat_map(|list| list.children_named("variable"));
    elements
        .enumerate()
        .map(|(number, variable)| VariableNode {
            reference: Some(number),
            name: variable.attr("name").unwrap_or_default().to_string(),
            property: variable.attr("property").unwrap_or_default().to_string(),
            value: variable.text(),
        })
        .collect()
}

/// What the fields show of `element`. `next` counts the elements in document order.
pub(crate) fn describe(element: &Element, next: &mut usize) -> StepNode {
    let group = element.name == "group";
    let text = |name: &str| element.attr(name).unwrap_or_default().to_string();
    let mut node = StepNode {
        reference: Some(*next),
        group,
        kind: text("type"),
        name: text("name"),
        description: text("description"),
        disable: flag(element, "disable"),
        continue_on_error: flag(element, "continueOnError"),
        success_codes: text("successCodeList"),
        run_in: text("runIn"),
        start_in: text("startIn"),
        retry_count: text("retryCount"),
        retry_pause_seconds: text("retryPauseSeconds"),
        time_limit_minutes: text("timeLimitMinutes"),
        required: element
            .attr("allowSkip")
            .is_some_and(|v| v.eq_ignore_ascii_case("false")),
        action: element.child_text("action"),
        variables: variables_of(element.child("defaultVarList")),
        condition: element.child("condition").map(text_of).unwrap_or_default(),
        other: Vec::new(),
        xml: (!group).then(|| text_of(element)),
        children: Vec::new(),
    };
    *next += 1;
    for (name, value) in &element.attrs {
        if !KNOWN.contains(&name.as_str()) {
            node.other.push(format!("{name}=\"{value}\""));
        }
    }
    for child in &element.children {
        match child {
            Node::Element(child) if group && is_node(child) => node.children.push(describe(child, next)),
            Node::Element(child) if !matches!(child.name.as_str(), "action" | "defaultVarList" | "condition") => {
                node.other.push(format!("<{}>", child.name));
            }
            _ => {}
        }
    }
    node
}

pub(crate) fn read(text: &str) -> std::result::Result<Tree, String> {
    let root = xml::parse(text)?;
    if root.name != "sequence" {
        return Err(format!("the root element is <{}>, expected <sequence>", root.name));
    }
    let mut next = 0;
    let mut tree = Tree {
        revision: sha256(text.as_bytes()),
        name: root.attr("name").unwrap_or_default().to_string(),
        description: root.attr("description").unwrap_or_default().to_string(),
        variables: variables_of(root.child("globalVarList")),
        nodes: Vec::new(),
    };
    for child in &root.children {
        match child {
            Node::Element(child) if is_node(child) => tree.nodes.push(describe(child, &mut next)),
            _ => {}
        }
    }
    Ok(tree)
}

/// A step or group of the opened document, with what stands before it: its indentation and comments.
struct Original {
    lead: Vec<Node>,
    /// Of a group: what stands after its last step.
    tail: Vec<Node>,
    depth: usize,
    element: Element,
}

/// Take every group and step out of `parent`, in document order. What is left of a group is its own:
/// condition and unknown elements. The answer is what stands after its last step, up to its end.
fn take_apart(parent: &mut Element, depth: usize, out: &mut Vec<Original>) -> Vec<Node> {
    let before = out.len();
    let mut own = Vec::new();
    let mut lead = Vec::new();
    for node in std::mem::take(&mut parent.children) {
        match node {
            Node::Element(mut element) if is_node(&element) => {
                let at = out.len();
                out.push(Original {
                    lead: std::mem::take(&mut lead),
                    tail: Vec::new(),
                    depth,
                    element: Element::new(&element.name),
                });
                if element.name == "group" {
                    out[at].tail = take_apart(&mut element, depth + 1, out);
                }
                out[at].element = element;
            }
            Node::Element(_) => {
                own.append(&mut lead);
                own.push(node);
            }
            _ => lead.push(node),
        }
    }
    if out.len() == before {
        own.append(&mut lead);
    }
    parent.children = own;
    lead
}

fn blank(node: &Node) -> bool {
    matches!(node, Node::Text(text) if text.trim().is_empty())
}

struct Builder {
    originals: Vec<Original>,
    /// The document has one element per line, so new ones get a line as well.
    lines: bool,
    count: usize,
}

impl Builder {
    fn indent(&self, depth: usize) -> Option<Node> {
        self.lines.then(|| Node::Text(format!("\n{}", "  ".repeat(depth))))
    }

    /// Put the nodes into `parent`, after what is its own and before `tail`, or else the white space at its end.
    fn fill(&mut self, parent: &mut Element, nodes: &[StepNode], tail: Vec<Node>, depth: usize) -> Result<()> {
        if depth > MAX_DEPTH {
            return Err(Error::Invalid(format!("groups can be nested {MAX_DEPTH} deep at most")));
        }
        let end = match parent.children.last() {
            Some(last) if blank(last) => parent.children.pop(),
            _ => None,
        };
        for node in nodes {
            let element = self.build(node, depth)?;
            let original = node.reference.and_then(|number| self.originals.get(number));
            match original {
                Some(original) if original.depth == depth || !self.lines => {
                    parent.children.extend(original.lead.iter().cloned());
                }
                // Moved into or out of a group: new indentation, but the comments come along.
                Some(original) => {
                    for note in original.lead.iter().filter(|node| !blank(node)) {
                        parent.children.extend(self.indent(depth));
                        parent.children.push(note.clone());
                    }
                    parent.children.extend(self.indent(depth));
                }
                None => parent.children.extend(self.indent(depth)),
            }
            // The comments belong to one of them when a step was duplicated.
            if let Some(original) = node.reference.and_then(|number| self.originals.get_mut(number)) {
                original.lead.retain(blank);
            }
            parent.children.push(Node::Element(element));
        }
        match end {
            _ if !tail.is_empty() => parent.children.extend(tail),
            Some(end) => parent.children.push(end),
            None if !nodes.is_empty() => parent.children.extend(self.indent(depth - 1)),
            None => {}
        }
        Ok(())
    }

    fn build(&mut self, node: &StepNode, depth: usize) -> Result<Element> {
        self.count += 1;
        if self.count > MAX_NODES {
            return Err(Error::Invalid(format!("a sequence can have {MAX_NODES} steps at most")));
        }
        let title = if node.name.trim().is_empty() {
            format!("Step {}", self.count)
        } else {
            node.name.trim().to_string()
        };
        let fail = |message: String| Error::Invalid(format!("{title}: {message}"));
        if let Some(text) = node.xml.as_deref().filter(|_| !node.group) {
            let element = xml::parse(text.trim()).map_err(|e| fail(format!("the XML is not valid: {e}")))?;
            if element.name != "step" {
                return Err(fail(format!("the XML must be one <step>, not <{}>", element.name)));
            }
            check(&describe(&element, &mut 0), None).map_err(fail)?;
            return Ok(element);
        }
        let kind = if node.group { "group" } else { "step" };
        let original = match node.reference {
            Some(number) => {
                let found = self.originals.get(number).map(|original| original.element.clone());
                let found = found.filter(|element| element.name == kind);
                Some(found.ok_or_else(|| fail("it is not in the sequence that was opened".into()))?)
            }
            None => None,
        };
        let before = original.as_ref().map(|element| describe(element, &mut 0));
        check(node, before.as_ref()).map_err(fail)?;
        let known = original.is_some();
        let mut element = original.unwrap_or_else(|| blank_element(node.group));
        let before = before.unwrap_or_else(|| describe(&element, &mut 0));
        apply(&mut element, node, &before).map_err(fail)?;
        if node.group {
            let mut tail = Vec::new();
            if let Some(original) = node.reference.and_then(|number| self.originals.get_mut(number)) {
                tail = original.tail.clone();
                original.tail.retain(blank);
            }
            self.fill(&mut element, &node.children, tail, depth + 1)?;
        } else if !known && self.lines {
            lay_out(&mut element, depth);
        }
        Ok(element)
    }
}

/// A new element with its attributes in the order the other writers use.
fn blank_element(group: bool) -> Element {
    let mut element = Element::new(if group { "group" } else { "step" });
    if !group {
        element.set_attr("type", "");
    }
    for (name, value) in [("name", ""), ("disable", "false"), ("continueOnError", "false")] {
        element.set_attr(name, value);
    }
    if !group {
        element.set_attr("successCodeList", "");
    }
    element.set_attr("description", "");
    if group {
        element.set_attr("expand", "true");
    } else {
        element.ensure_child("action");
    }
    element
}

/// Give the children of a new step a line each.
fn lay_out(element: &mut Element, depth: usize) {
    let inner = element.children.iter().any(|node| matches!(node, Node::Element(_)));
    if !inner
        || element
            .children
            .iter()
            .any(|node| matches!(node, Node::Text(t) if !t.trim().is_empty()))
    {
        return;
    }
    let line = |depth: usize| Node::Text(format!("\n{}", "  ".repeat(depth)));
    let mut out = Vec::new();
    for mut node in std::mem::take(&mut element.children) {
        if let Node::Element(child) = &mut node {
            lay_out(child, depth + 1);
        }
        out.push(line(depth + 1));
        out.push(node);
    }
    out.push(line(depth));
    element.children = out;
}

/// What the engine would stumble over. Values that were there already may stay.
fn check(node: &StepNode, before: Option<&StepNode>) -> std::result::Result<(), String> {
    let same = |pick: fn(&StepNode) -> &str| before.is_some_and(|before| pick(before) == pick(node));
    if node.name.trim().is_empty() && !same(|n| &n.name) {
        return Err("it needs a name".into());
    }
    if let Some(bad) = node
        .success_codes
        .split_whitespace()
        .find(|c| c.parse::<i32>().is_err())
    {
        return Err(format!(
            "'{bad}' is not a success code; enter numbers with a space between them"
        ));
    }
    if !PHASES.iter().any(|p| p.eq_ignore_ascii_case(node.run_in.trim())) && !same(|n| &n.run_in) {
        return Err(format!("'{}' is not a phase", node.run_in));
    }
    for ((name, limit), value) in LIMITS.iter().zip(node.limits()) {
        let value = value.trim();
        if !value.is_empty() && !value.parse::<u32>().is_ok_and(|number| number <= *limit) {
            return Err(format!("{name} '{value}' is not a number from 0 to {limit}"));
        }
    }
    for variable in &node.variables {
        // An old one may have only its property.
        if variable.name.trim().is_empty() && variable.property.trim().is_empty() {
            return Err("every variable needs a name".into());
        }
    }
    Ok(())
}

fn apply(element: &mut Element, node: &StepNode, before: &StepNode) -> std::result::Result<(), String> {
    let mut text = |name: &str, new: &str, old: &str| {
        if new == old {
            return;
        }
        if new.is_empty()
            && (matches!(name, "type" | "runIn" | "startIn") || LIMITS.iter().any(|(limit, _)| *limit == name))
        {
            element.attrs.retain(|(key, _)| key != name);
        } else {
            element.set_attr(name, new);
        }
    };
    let codes = node.success_codes.split_whitespace().collect::<Vec<_>>().join(" ");
    let codes = if node.success_codes == before.success_codes {
        &before.success_codes
    } else {
        &codes
    };
    text("name", node.name.trim(), before.name.trim());
    text("description", &node.description, &before.description);
    text("runIn", node.run_in.trim(), before.run_in.trim());
    if !node.group {
        text("type", node.kind.trim(), before.kind.trim());
        text("successCodeList", codes, &before.success_codes);
        text("startIn", &node.start_in, &before.start_in);
        for (((name, _), new), old) in LIMITS.iter().zip(node.limits()).zip(before.limits()) {
            text(name, new.trim(), old);
        }
        match (node.required, before.required) {
            (true, false) => element.set_attr("allowSkip", "false"),
            (false, true) => element.attrs.retain(|(key, _)| key != "allowSkip"),
            _ => {}
        }
    }
    for (name, new, old) in [
        ("disable", node.disable, before.disable),
        ("continueOnError", node.continue_on_error, before.continue_on_error),
    ] {
        if new != old {
            element.set_attr(name, if new { "true" } else { "false" });
        }
    }
    if element.attr("type") == Some("") {
        element.attrs.retain(|(key, _)| key != "type");
    }
    if !node.group {
        set_variables(element, "defaultVarList", &node.variables, &before.variables);
        if node.action.trim() != before.action {
            element.set_child_text("action", node.action.trim());
        }
    }
    if node.condition.trim() != before.condition {
        set_condition(element, node.condition.trim())?;
    }
    Ok(())
}

fn set_condition(element: &mut Element, text: &str) -> std::result::Result<(), String> {
    let new = if text.is_empty() {
        None
    } else {
        let new = xml::parse(text).map_err(|e| format!("the condition is not valid XML: {e}"))?;
        if new.name != "condition" {
            return Err(format!("the condition must be a <condition>, not <{}>", new.name));
        }
        Some(Node::Element(new))
    };
    let at = element
        .children
        .iter()
        .position(|node| matches!(node, Node::Element(e) if e.name == "condition"));
    match (at, new) {
        (Some(at), Some(new)) => element.children[at] = new,
        (Some(at), None) => {
            element.children.remove(at);
        }
        (None, Some(new)) => element.children.insert(0, new),
        (None, None) => {}
    }
    Ok(())
}

/// Change the variables that differ. Each one names the element it came from, so what that has
/// besides a name and a value stays.
fn set_variables(element: &mut Element, list: &str, new: &[VariableNode], before: &[VariableNode]) {
    if new == before {
        return;
    }
    if element.child(list).is_none() {
        // Before the action, as in the templates.
        let at = element
            .children
            .iter()
            .position(|node| matches!(node, Node::Element(e) if e.name == "action" || is_node(e)))
            .unwrap_or(element.children.len());
        element.children.insert(at, Node::Element(Element::new(list)));
    }
    let list = element.ensure_child(list);
    let write = |variable: &mut Element, wanted: &VariableNode| {
        let name = wanted.name.trim();
        if variable.attr("name").unwrap_or_default() != name {
            variable.set_attr("name", name);
        }
        if variable.attr("property").unwrap_or_default() != wanted.property.trim() {
            variable.set_attr("property", wanted.property.trim());
        }
        if variable.text() != wanted.value {
            variable.set_text(&wanted.value);
        }
    };
    let mut number = 0;
    list.children.retain_mut(|node| {
        let Node::Element(variable) = node else { return true };
        if variable.name != "variable" {
            return true;
        }
        number += 1;
        let wanted = new.iter().find(|v| v.reference == Some(number - 1));
        if let Some(wanted) = wanted {
            write(variable, wanted);
        }
        wanted.is_some()
    });
    let indent = match list.children.first() {
        Some(Node::Text(text)) if text.trim().is_empty() => Some(text.clone()),
        _ => None,
    };
    let end = indent.is_some().then(|| list.children.pop()).flatten();
    for wanted in new.iter().filter(|v| v.reference.is_none()) {
        let mut variable = Element::new("variable");
        variable.set_attr("name", wanted.name.trim());
        let property = if wanted.property.trim().is_empty() {
            wanted.name.trim()
        } else {
            wanted.property.trim()
        };
        variable.set_attr("property", property);
        variable.set_text(&wanted.value);
        list.children.extend(indent.clone().map(Node::Text));
        list.children.push(Node::Element(variable));
    }
    list.children.extend(end);
}

/// The document with the edits of `tree`.
pub(crate) fn write(text: &str, tree: &Tree) -> Result<String> {
    let mut root = xml::parse(text).map_err(|e| Error::Xml(format!("TS.xml: {e}")))?;
    if tree.name.trim().is_empty() {
        return Err(Error::Invalid("the sequence needs a name".into()));
    }
    for (name, new) in [("name", &tree.name), ("description", &tree.description)] {
        if root.attr(name).unwrap_or_default() != new.trim() {
            root.set_attr(name, new.trim());
        }
    }
    if tree
        .variables
        .iter()
        .any(|v| v.name.trim().is_empty() && v.property.trim().is_empty())
    {
        return Err(Error::Invalid("every variable of the sequence needs a name".into()));
    }
    let before = variables_of(root.child("globalVarList"));
    set_variables(&mut root, "globalVarList", &tree.variables, &before);
    let mut builder = Builder {
        originals: Vec::new(),
        lines: root
            .children
            .iter()
            .any(|node| matches!(node, Node::Text(t) if t.contains('\n'))),
        count: 0,
    };
    let tail = take_apart(&mut root, 1, &mut builder.originals);
    builder.fill(&mut root, &tree.nodes, tail, 1)?;
    xml::validate_element(&root).map_err(Error::Invalid)?;
    let out = root.write();
    // The guided builder only takes what it could have written itself, down to the last blank. Give a
    // sequence that came from it that form again, unless that would lose something.
    let guided = |text: &str| rdt_core::ts::parse(text).ok().map(|ts| rdt_core::ts::write(&ts));
    if guided(text).is_some_and(|own| own.trim() == text.trim()) {
        if let Some(own) = guided(&out) {
            if xml::parse(&own).is_ok_and(|own| xml::same_content(&own, &root)) {
                return Ok(own);
            }
        }
    }
    Ok(out)
}

impl Share {
    pub(crate) fn save_steps(&self, id: &str, tree: &Tree) -> Result<TaskSequenceDetail> {
        let current = self.task_sequence(id)?;
        if current.revision != tree.revision {
            return Err(changed_since("sequence"));
        }
        let xml = write(&current.xml, tree)?;
        self.check_sequence(&current.summary.id, &xml)?;
        self.save_task_sequence_xml(id, &xml, None)
    }
}

pub(crate) async fn get(
    State(state): State<AppState>,
    Path(id): Path<String>,
) -> std::result::Result<Json<Value>, ApiError> {
    let share = state.share.clone();
    blocking(move || {
        let detail = share.task_sequence(&id)?;
        let tree =
            read(&detail.xml).map_err(|e| Error::Conflict(format!("open it as XML and correct it first: {e}")))?;
        // How much of an imported sequence the conversion would change.
        let old = if detail.summary.editable {
            0
        } else {
            crate::convert::convert(&mut tree.clone(), false).len()
        };
        let types: Vec<Value> = steptypes::all()
            .into_iter()
            .map(|(id, node)| json!({ "id": id, "node": node }))
            .collect();
        Ok(Json(json!({
            "id": detail.summary.id,
            "tree": tree,
            "guided": detail.summary.editable,
            "old": old,
            "summary": detail.summary,
            "types": types,
        })))
    })
    .await
}

pub(crate) async fn put(
    State(state): State<AppState>,
    Path(id): Path<String>,
    Json(tree): Json<Tree>,
) -> std::result::Result<Json<TaskSequenceDetail>, ApiError> {
    let lock = state.writable().await?;
    let share = state.share.clone();
    Ok(Json(
        blocking(move || {
            let _lock = lock;
            Ok(share.save_steps(&id, &tree)?)
        })
        .await?,
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    const IMPORTED: &str = r#"<?xml version="1.0" encoding="utf-8"?>
<sequence version="3.00" name="Imported" description="" custom="1">
  <globalVarList>
    <variable name="OSGUID" property="OSGUID" own="x">{1}</variable>
  </globalVarList>
  <!-- about the group -->
  <group name="Prepare" disable="FALSE" continueOnError="false" description="" expand="true" color="blue">
    <condition>
      <expression type="SMS_TaskSequence_VariableConditionExpression">
        <variable name="Variable">PHASE</variable>
        <variable name="Operator">equals</variable>
        <variable name="Value">PREINSTALL</variable>
      </expression>
    </condition>
    <action />
    <step type="A" name="First" disable="false" continueOnError="false" successCodeList="0 3010" description="" retry="3">
      <defaultVarList>
        <variable name="One" property="One" hint="kept">1</variable>
        <variable name="Two" property="Two">2</variable>
      </defaultVarList>
      <action>cmd /c "first" &amp; exit</action>
      <vendor:note xmlns:vendor="urn:x">kept</vendor:note>
    </step>
    <!-- about the second -->
    <step name="Second" disable="false" continueOnError="false" successCodeList="0" description=""><action>second</action></step>
  </group>
</sequence>
"#;

    fn tree() -> Tree {
        read(IMPORTED).unwrap()
    }

    /// The document as the writer puts it, without an edit.
    fn plain() -> String {
        xml::parse(IMPORTED).unwrap().write()
    }

    #[test]
    fn without_an_edit_nothing_changes() {
        assert_eq!(write(IMPORTED, &tree()).unwrap(), plain());
        let json = serde_json::to_string(&tree()).unwrap();
        let mut back: Tree = serde_json::from_str(&json).unwrap();
        // The browser sends the XML of a step back only when somebody edited it.
        for step in &mut back.nodes[0].children {
            step.xml = None;
        }
        assert_eq!(write(IMPORTED, &back).unwrap(), plain());
        assert_eq!(back.nodes[0].children[0].name, "First");
        assert_eq!(tree().nodes[0].children[0].other, ["retry=\"3\"", "<vendor:note>"]);
        assert_eq!(tree().nodes[0].other, ["color=\"blue\""]);
    }

    fn edited(edit: impl FnOnce(&mut Tree)) -> String {
        let mut tree = tree();
        for step in &mut tree.nodes[0].children {
            step.xml = None;
        }
        edit(&mut tree);
        write(IMPORTED, &tree).unwrap()
    }

    #[test]
    fn fields_change_only_what_they_stand_for() {
        let out = edited(|tree| {
            let step = &mut tree.nodes[0].children[0];
            step.name = "Renamed".into();
            step.disable = true;
            step.success_codes = " 0  1641 ".into();
            step.run_in = "WinPE".into();
            step.variables[0].value = "one".into();
            step.variables.remove(1);
            step.variables.push(VariableNode {
                name: "Three".into(),
                value: "3".into(),
                ..Default::default()
            });
        });
        let wanted = plain()
            .replace("name=\"First\" disable=\"false\"", "name=\"Renamed\" disable=\"true\"")
            .replace("successCodeList=\"0 3010\"", "successCodeList=\"0 1641\"")
            .replace("retry=\"3\"", "retry=\"3\" runIn=\"WinPE\"")
            .replace("hint=\"kept\">1<", "hint=\"kept\">one<")
            .replace(
                "<variable name=\"Two\" property=\"Two\">2<",
                "<variable name=\"Three\" property=\"Three\">3<",
            );
        let squeeze = |text: &str| text.split_whitespace().collect::<Vec<_>>().join(" ");
        assert_eq!(squeeze(&out), squeeze(&wanted));
        assert!(
            out.contains("disable=\"FALSE\""),
            "a value that means the same is not rewritten"
        );
        assert!(out.contains("own=\"x\""));
    }

    #[test]
    fn repeats_and_limits_are_checked_and_leave_no_empty_attribute() {
        let out = edited(|tree| {
            let step = &mut tree.nodes[0].children[0];
            step.retry_count = "2".into();
            step.time_limit_minutes = " 30 ".into();
            step.required = true;
        });
        assert!(out.contains(r#"retryCount="2""#) && out.contains(r#"timeLimitMinutes="30""#));
        assert!(out.contains(r#"allowSkip="false""#) && !out.contains("retryPauseSeconds"));
        rdt_core::ts::parse(&out.replace("vendor:note", "action")).unwrap();
        let mut again = read(&out).unwrap();
        for step in &mut again.nodes[0].children {
            step.xml = None;
        }
        let step = &mut again.nodes[0].children[0];
        assert_eq!((step.time_limit_minutes.as_str(), step.required), ("30", true));
        (step.retry_count, step.time_limit_minutes, step.required) = Default::default();
        assert_eq!(write(&out, &again).unwrap(), plain());
        let mut wrong = tree();
        wrong.nodes[0].children[0].xml = None;
        wrong.nodes[0].children[0].retry_count = "often".into();
        assert!(write(IMPORTED, &wrong).unwrap_err().to_string().contains("retryCount"));
    }

    #[test]
    fn a_comment_after_the_last_step_stays_there() {
        let text = "<sequence name=\"S\">\n  <group name=\"G\">\n    <step name=\"A\"/>\n    <!-- end of G -->\n  </group>\n  <!-- end -->\n</sequence>";
        let mut tree = read(text).unwrap();
        let plain = xml::parse(text).unwrap().write();
        assert_eq!(write(text, &tree).unwrap(), plain);
        let new = StepNode {
            name: "B".into(),
            ..Default::default()
        };
        tree.nodes[0].children.push(new);
        let out = write(text, &tree).unwrap();
        let at = |part: &str| out.find(part).unwrap_or_else(|| panic!("{part}: {out}"));
        assert!(
            at("name=\"B\"") < at("end of G") && at("</group>") < at("<!-- end -->"),
            "{out}"
        );
    }

    #[test]
    fn moving_and_copying_keeps_comments_and_unknown_parts() {
        let out = edited(|tree| {
            let second = tree.nodes[0].children.remove(1);
            tree.nodes.insert(0, second);
            let copy = tree.nodes[1].children[0].clone();
            tree.nodes[1].children.push(copy);
        });
        let at = |part: &str| out.find(part).unwrap_or_else(|| panic!("{part}: {out}"));
        assert!(at("about the second") < at("name=\"Second\"") && at("name=\"Second\"") < at("about the group"));
        assert!(
            out.contains("\n  <step name=\"Second\""),
            "indented for its new place: {out}"
        );
        assert_eq!(out.matches("about the").count(), 2);
        assert_eq!(out.matches("retry=\"3\"").count(), 2);
        assert_eq!(out.matches("<vendor:note").count(), 2);
        assert_eq!(out.matches("<condition>").count(), 1);
        rdt_core::ts::parse(&out.replace("vendor:note", "action")).unwrap();
    }

    #[test]
    fn new_steps_conditions_and_raw_xml() {
        let condition = "<condition><expression type=\"SMS_TaskSequence_VariableConditionExpression\"><variable name=\"Variable\">A</variable>\
             <variable name=\"Operator\">equals</variable><variable name=\"Value\">1</variable></expression></condition>";
        let out = edited(|tree| {
            tree.nodes[0].condition.clear();
            tree.nodes[0].children[1].condition = condition.into();
            tree.nodes[0].children[0].xml = Some("<step name=\"Raw\" own=\"1\"><action>x</action></step>".into());
            tree.nodes.push(StepNode {
                group: true,
                name: "New group".into(),
                children: vec![StepNode {
                    name: "New".into(),
                    action: "a & b".into(),
                    ..Default::default()
                }],
                ..Default::default()
            });
        });
        assert_eq!(out.matches("<condition>").count(), 1);
        assert!(out.contains("<step name=\"Raw\" own=\"1\"><action>x</action></step>") && !out.contains("First"));
        assert!(out.contains("\n    <step name=\"New\" disable=\"false\""), "{out}");
        assert!(out.contains("<action>a &amp; b</action>"));
        let read_back = rdt_core::ts::parse(&out).unwrap();
        assert_eq!(read_back.nodes.len(), 2);
        // Also in a document that is one long line.
        let short = "<sequence name=\"S\"><step name=\"A\"><action>a</action></step></sequence>";
        let mut tree = read(short).unwrap();
        tree.nodes.push(StepNode {
            name: "B".into(),
            ..Default::default()
        });
        assert!(!write(short, &tree)
            .unwrap()
            .trim_end()
            .trim_start_matches("<?xml")
            .contains('\n'));
    }

    #[test]
    fn an_edit_the_engine_cannot_run_names_its_step() {
        let refuse = |edit: fn(&mut StepNode)| {
            let mut tree = tree();
            tree.nodes[0].children[0].xml = None;
            edit(&mut tree.nodes[0].children[0]);
            write(IMPORTED, &tree).unwrap_err().to_string()
        };
        assert!(refuse(|s| s.name = " ".into()).contains("needs a name"));
        assert!(refuse(|s| s.success_codes = "0 x".into()).starts_with("First: 'x' is not a success code"));
        assert!(refuse(|s| s.run_in = "Later".into()).contains("not a phase"));
        assert!(refuse(|s| s.condition = "<x/>".into()).contains("must be a <condition>"));
        assert!(refuse(|s| s.condition = "<condition>".into()).contains("not valid XML"));
        assert!(refuse(|s| s.xml = Some("<group name=\"x\"/>".into())).contains("one <step>"));
        assert!(refuse(|s| s.xml = Some("<step name=\"x\" successCodeList=\"y\"/>".into())).contains("'y'"));
        assert!(refuse(|s| s.reference = Some(99)).contains("not in the sequence"));
        assert!(refuse(|s| s.variables.push(VariableNode::default())).contains("needs a name"));
        assert!(refuse(|s| {
            let mut node = s.clone();
            node.group = true;
            node.reference = None;
            for _ in 0..MAX_DEPTH {
                node.children = vec![node.clone()];
            }
            *s = node;
        })
        .contains("nested"));
    }
}
