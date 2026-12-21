//! Task-sequence data model (TS XML v3.00, as shipped by version 3).
//!
//! Maps 1:1 onto the `sequence` / `group` / `step` / `condition` elements of
//! legacy task-sequence files (see `Templates\Client.xml` in the legacy tree).

use std::collections::HashMap;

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
    Registry(RegistryExpr),
}

/// `SMS_TaskSequence_RegistryConditionExpression`: preserves raw variables/attributes for roundtrip.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RegistryExpr {
    pub attrs: Vec<(String, String)>,
    pub vars: Vec<Variable>,
}

/// `SMS_TaskSequence_VariableConditionExpression`: variable <op> value.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VarExpr {
    pub variable: String,
    pub operator: String,
    pub value: String,
}

impl Condition {
    /// Evaluate against a task-sequence environment (e.g. the gathered
    /// `ZTIGather` variables). An empty condition list is true.
    pub fn evaluate(&self, env: &HashMap<String, String>) -> bool {
        self.items.iter().all(|item| item.evaluate(env))
    }
}

impl CondItem {
    fn evaluate(&self, env: &HashMap<String, String>) -> bool {
        match self {
            CondItem::Or(children) => children.iter().any(|c| c.evaluate(env)),
            CondItem::And(children) => children.iter().all(|c| c.evaluate(env)),
            CondItem::Expr(e) => e.evaluate(env),
            CondItem::Registry(_) => false,
        }
    }
}

impl VarExpr {
    fn evaluate(&self, env: &HashMap<String, String>) -> bool {
        // Task-sequence variables are case-insensitive, as in the engine's VariableStore.
        let actual = env
            .iter()
            .find(|(name, _)| name.eq_ignore_ascii_case(&self.variable))
            .map_or("", |(_, value)| value.as_str());
        match self.operator.to_ascii_lowercase().as_str() {
            "equals" => actual.eq_ignore_ascii_case(&self.value),
            "notequals" => !actual.eq_ignore_ascii_case(&self.value),
            "greaterthan" => compare(actual, &self.value) == Some(std::cmp::Ordering::Greater),
            "lessthan" => compare(actual, &self.value) == Some(std::cmp::Ordering::Less),
            "greaterthanorequals" => {
                matches!(
                    compare(actual, &self.value),
                    Some(std::cmp::Ordering::Greater) | Some(std::cmp::Ordering::Equal)
                )
            }
            "lessthanorequals" => {
                matches!(
                    compare(actual, &self.value),
                    Some(std::cmp::Ordering::Less) | Some(std::cmp::Ordering::Equal)
                )
            }
            _ => false,
        }
    }
}

/// Numeric comparison when both sides parse as numbers, otherwise ordinal
/// string comparison. `None` signals an incomparable pair (treated as false).
fn compare(a: &str, b: &str) -> Option<std::cmp::Ordering> {
    match (a.parse::<f64>(), b.parse::<f64>()) {
        (Ok(x), Ok(y)) => Some(x.partial_cmp(&y)?),
        _ => Some(a.cmp(b)),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn env(pairs: &[(&str, &str)]) -> HashMap<String, String> {
        pairs.iter().map(|(k, v)| (k.to_string(), v.to_string())).collect()
    }

    #[test]
    fn equals_case_insensitive() {
        let e = VarExpr {
            variable: "PHASE".into(),
            operator: "equals".into(),
            value: "VALIDATION".into(),
        };
        assert!(e.evaluate(&env(&[("PHASE", "validation")])));
        assert!(!e.evaluate(&env(&[("PHASE", "INSTALL")])));
        assert!(
            e.evaluate(&env(&[("Phase", "validation")])),
            "variable names ignore case"
        );
        assert!(!e.evaluate(&env(&[]))); // missing variable != value
    }

    #[test]
    fn numeric_ordering() {
        let e = VarExpr {
            variable: "OSVERSION".into(),
            operator: "greaterThan".into(),
            value: "6.1".into(),
        };
        assert!(e.evaluate(&env(&[("OSVERSION", "10.0")])));
        assert!(!e.evaluate(&env(&[("OSVERSION", "6.0")])));
    }

    #[test]
    fn or_and_combinators() {
        let cond = Condition {
            items: vec![
                CondItem::Or(vec![
                    CondItem::Expr(VarExpr {
                        variable: "A".into(),
                        operator: "equals".into(),
                        value: "1".into(),
                    }),
                    CondItem::Expr(VarExpr {
                        variable: "B".into(),
                        operator: "equals".into(),
                        value: "2".into(),
                    }),
                ]),
                CondItem::Expr(VarExpr {
                    variable: "C".into(),
                    operator: "notequals".into(),
                    value: "3".into(),
                }),
            ],
        };
        assert!(cond.evaluate(&env(&[("A", "1"), ("C", "9")])));
        assert!(cond.evaluate(&env(&[("B", "2"), ("C", "9")])));
        assert!(!cond.evaluate(&env(&[("A", "1"), ("C", "3")])));
        assert!(!cond.evaluate(&env(&[])));
    }
}
