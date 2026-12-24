//! Task-sequence data model (TS XML v3.00, as shipped by version 3).
//!
//! Maps 1:1 onto the `sequence` / `group` / `step` / `condition` elements of
//! legacy task-sequence files (see `Templates\Client.xml` in the legacy tree).

/// A `<variable name="X" property="Y">value</variable>` entry.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Variable {
    pub name: String,
    pub property: String,
    pub value: String,
}

/// A parsed task sequence: the `<sequence>` root element.
#[derive(Debug, Clone, PartialEq)]
pub struct TaskSequence {
    pub version: String,
    pub name: String,
    pub description: String,
    pub global_vars: Vec<Variable>,
    pub nodes: Vec<Node>,
}

/// A `<group>` or `<step>` inside a sequence or another group.
#[derive(Debug, Clone, PartialEq)]
pub enum Node {
    Group(Group),
    Step(Step),
}

/// A `<group>` element. Groups nest and may carry a `<condition>`.
#[derive(Debug, Clone, PartialEq)]
pub struct Group {
    pub name: String,
    pub disable: bool,
    pub continue_on_error: bool,
    pub description: String,
    pub expand: bool,
    pub condition: Option<Condition>,
    pub nodes: Vec<Node>,
}

/// A `<step>` element. `type` is optional (bare steps exist, e.g. "Check BIOS").
#[derive(Debug, Clone, PartialEq)]
pub struct Step {
    pub step_type: Option<String>,
    pub name: String,
    pub disable: bool,
    pub continue_on_error: bool,
    /// `successCodeList`, e.g. `"0 3010"` → `vec![0, 3010]`.
    pub success_code_list: Vec<i32>,
    pub description: String,
    /// `startIn` attribute (kept as-is, including empty strings).
    pub start_in: Option<String>,
    /// `runIn` attribute (e.g. `WinPEandFullOS`); absent on most steps.
    pub run_in: Option<String>,
    /// Optional `<condition>` on the step itself (real legacy sequences put
    /// conditions on steps too, e.g. "Capture User State" on `USMTOfflineMigration`).
    pub condition: Option<Condition>,
    pub default_vars: Vec<Variable>,
    /// The `<action>` command line, e.g. `cscript.exe "%SCRIPTROOT%\ZTIGather.wsf"`.
    pub action: String,
}

/// A `<condition>` element: a list of items combined with implicit AND.
#[derive(Debug, Clone, PartialEq)]
pub struct Condition {
    pub items: Vec<CondItem>,
}

/// One child of a `<condition>`: a boolean operator or a single expression.
#[derive(Debug, Clone, PartialEq)]
pub enum CondItem {
    Or(Vec<CondItem>),
    And(Vec<CondItem>),
    Expr(VarExpr),
    Other(OtherItem),
}

/// Any other item, such as a registry or WMI expression or the operator `not`: kept as it is.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OtherItem {
    pub name: String,
    pub attrs: Vec<(String, String)>,
    pub children: Vec<OtherItem>,
    pub text: String,
}

/// `SMS_TaskSequence_VariableConditionExpression`: variable <op> value.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VarExpr {
    pub variable: String,
    pub operator: String,
    pub value: String,
}
