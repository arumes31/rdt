//! Test cases for the rules: what a PC is, and what the rules must make of it.
//!
//! ```json
//! [{ "name": "Lenovo notebook",
//!    "given": { "Make": "LENOVO", "Model": "21CB", "SerialNumber": "PF0001" },
//!    "expect": { "TaskSequenceID": "W11", "JoinDomain": null } }]
//! ```
//!
//! `null` expects that the variable is not set. Values are compared without regard to case.

use super::catalog::{mac_key, Catalog, Machine};
use super::{invalid, Finding};
use rdt_core::settings::engine::Engine;
use rdt_core::settings::ini::Ini;
use rdt_core::settings::variable::VariableStore;
use serde::Deserialize;
use std::collections::BTreeMap;
use std::io;
use std::path::Path;

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Case {
    pub name: String,
    #[serde(default)]
    pub given: BTreeMap<String, String>,
    pub expect: BTreeMap<String, Option<String>>,
}

pub fn load(path: &Path) -> io::Result<Vec<Case>> {
    let text = crate::settings::read_text(path).map_err(|e| super::named(path, e))?;
    serde_json::from_str(text.trim_start_matches('\u{feff}')).map_err(|e| {
        invalid(format!(
            "{} is no list of test cases ({e}). A case is {{\"name\": ..., \"given\": {{...}}, \"expect\": {{...}}}}",
            super::display(path)
        ))
    })
}

/// What the engine would know about this PC when the deployment begins, before the wizard.
pub fn resolve(catalog: &Catalog, given: &BTreeMap<String, String>) -> VariableStore {
    let mut first = Engine::new(Ini::parse(&catalog.bootstrap));
    let mut variables = first.resolve().env;
    // What Bootstrap.ini sets wins over what the PC says about itself.
    for (name, value) in given {
        if variables.get(name).unwrap_or_default().is_empty() {
            variables.set(name, value.as_str());
        }
    }
    let mut engine = Engine::new(Ini::parse(&catalog.rules));
    *engine.env_mut() = variables;
    let mut variables = engine.resolve().env;
    let matching: Vec<&Machine> = catalog
        .machines
        .iter()
        .filter(|m| is_record_of(m, &variables))
        .collect();
    // The engine stops when two records match. The reference check reports those.
    if let [machine] = matching[..] {
        for (name, value) in &machine.variables {
            variables.set(name, value.as_str());
        }
        let mut applications = variables.numbered_items("Applications");
        for application in &machine.applications {
            if !applications.iter().any(|a| a.eq_ignore_ascii_case(application)) {
                applications.push(application.clone());
            }
        }
        for (at, application) in applications.iter().enumerate() {
            variables.set(&format!("Applications{:03}", at + 1), application.as_str());
        }
    }
    variables
}

fn is_record_of(machine: &Machine, variables: &VariableStore) -> bool {
    let same = |value: &str, name: &str| {
        !value.is_empty()
            && variables
                .get(name)
                .is_some_and(|v| v.trim().eq_ignore_ascii_case(value))
    };
    let macs: Vec<String> = variables
        .numbered_items("MacAddress")
        .iter()
        .map(String::as_str)
        .chain(variables.get("MacAddress"))
        .map(mac_key)
        .collect();
    same(&machine.serial, "SerialNumber")
        || same(&machine.uuid, "UUID")
        || machine.macs.iter().any(|m| macs.contains(&mac_key(m)))
}

pub fn check(catalog: &Catalog, cases: &[Case], findings: &mut Vec<Finding>) {
    for case in cases {
        let variables = resolve(catalog, &case.given);
        // A variable with a harmless name can repeat a password: `Note=%AdminPassword%`.
        let secrets: Vec<&String> = variables
            .iter()
            .filter(|(name, value)| is_secret(name) && value.len() > 3)
            .map(|(_, value)| value)
            .collect();
        for (name, wanted) in &case.expect {
            let actual = variables.get(name).unwrap_or_default().trim();
            let wanted = wanted.as_deref().unwrap_or_default().trim();
            if actual.eq_ignore_ascii_case(wanted) {
                continue;
            }
            let message = if is_secret(name) || secrets.iter().any(|s| actual.contains(s.as_str())) {
                format!("{name} is not what the case expects")
            } else {
                let text = |value: &str| {
                    if value.is_empty() {
                        "not set".to_string()
                    } else {
                        format!("'{value}'")
                    }
                };
                format!("{name} is {}, expected {}", text(actual), text(wanted))
            };
            findings.push(
                Finding::error("case-failed", format!("test case '{}'", case.name), message)
                    .fix("Correct the rules or the test case. The rule simulator on the page Settings shows the way to a value."),
            );
        }
    }
}

/// Values of these never go into a report.
pub(super) fn is_secret(name: &str) -> bool {
    let name = name.to_ascii_lowercase();
    !name.starts_with("skip")
        && ([
            "password",
            "secret",
            "token",
            "productkey",
            "userdatakey",
            "api_key",
            "private_key",
        ]
        .iter()
        .any(|part| name.contains(part))
            || name.ends_with("pin"))
}

#[cfg(test)]
mod tests {
    use super::super::testing::{self, seed, APP};
    use super::*;

    #[test]
    fn cases_follow_bootstrap_rules_and_machine_records() {
        let dir = tempfile::tempdir().unwrap();
        testing::share(dir.path());
        let machines = format!(
            r#"<machines><machine guid="{{1}}"><MACAddress>00-11-22-33-44-55</MACAddress><variables><variable name="JoinDomain">example.com</variable></variables><applications><application>{APP}</application></applications></machine></machines>"#
        );
        seed(dir.path(), &[("Control/Machines.xml", &machines)]);
        let file = dir.path().join("cases.json");
        let text = format!(
            r#"[{{"name":"good","given":{{"Make":"LENOVO","MacAddress001":"00:11:22:33:44:55"}},"expect":{{"tasksequenceid":"w11","JoinDomain":"example.com","Applications001":"{APP}","UserID":"svc","OSDComputerName":null}}}},
               {{"name":"bad","given":{{"Make":"Dell Inc."}},"expect":{{"TaskSequenceID":"W11","JoinWorkgroup":null,"AdminPassword":"sample-value"}}}}]"#
        );
        std::fs::write(&file, text).unwrap();
        let mut findings = Vec::new();
        check(
            &Catalog::load(dir.path()).unwrap(),
            &load(&file).unwrap(),
            &mut findings,
        );
        let messages: Vec<_> = findings.iter().map(|f| f.message.as_str()).collect();
        assert_eq!(
            messages,
            [
                "AdminPassword is not what the case expects",
                "JoinWorkgroup is 'LAB', expected not set",
                "TaskSequenceID is not set, expected 'W11'",
            ]
        );
        assert!(findings.iter().all(|f| f.place == "test case 'bad'"));
        std::fs::write(&file, r#"[{"name":"x","expected":{}}]"#).unwrap();
        assert_eq!(load(&file).unwrap_err().kind(), io::ErrorKind::InvalidInput);
    }

    #[test]
    fn a_password_never_shows_in_a_failed_case() {
        let catalog = Catalog {
            rules: "[Settings]\nPriority=Default\n[Default]\nAdminPassword=sample-value\nNote=is %AdminPassword%\n"
                .into(),
            ..Catalog::default()
        };
        let case = Case {
            name: "leak".into(),
            given: BTreeMap::new(),
            expect: BTreeMap::from([("Note".into(), None)]),
        };
        let mut findings = Vec::new();
        check(&catalog, &[case], &mut findings);
        assert_eq!(findings[0].message, "Note is not what the case expects");
    }
}
