//! `CustomSettings.ini` and `Bootstrap.ini` of an MDT share as this engine reads them. A line that
//! means nothing here stays as a comment, with the reason above it.

use super::rules::{lines, unsupported};
use super::texts::Roots;
use serde::Serialize;
use std::collections::BTreeSet;

/// One line that is not taken over as it is. Never says what a value was: it can be a password.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct RuleChange {
    pub line: usize,
    pub section: String,
    pub key: String,
    /// `changed`, or `off` for a line that is now a comment.
    pub action: &'static str,
    pub why: String,
}

/// Put `with` in the place of every address of the old share that is followed by a path or the end.
pub fn replace_roots(text: &str, roots: &Roots, with: &str) -> String {
    let lower = text.to_ascii_lowercase();
    let mut out = String::with_capacity(text.len());
    let mut at = 0;
    while at < text.len() {
        let hit = roots
            .iter()
            .filter(|r| lower[at..].starts_with(r.as_str()))
            .max_by_key(|r| r.len());
        match hit {
            Some(root) if !lower[at + root.len()..].starts_with(|c: char| c.is_alphanumeric() || "-_.".contains(c)) => {
                out.push_str(with);
                at += root.len();
            }
            _ => {
                let c = text[at..].chars().next().unwrap_or_default();
                out.push(c);
                at += c.len_utf8();
            }
        }
    }
    out
}

/// Sections that only ask a database or web service. They leave the priority list.
fn queries(text: &str) -> BTreeSet<String> {
    let all = lines(text);
    all.iter()
        .filter(|l| {
            ["sqlserver", "database", "webservice", "storedprocedure"]
                .iter()
                .any(|k| l.key.eq_ignore_ascii_case(k))
        })
        .map(|l| l.section.to_lowercase())
        .filter(|section| section != "settings" && section != "default")
        .collect()
}

pub fn convert(text: &str, roots: &Roots, deploy_root: &str) -> (String, Vec<RuleChange>) {
    let queries = queries(text);
    let known = lines(text);
    let mut changes = Vec::new();
    let mut out = String::new();
    for (at, raw) in text.trim_start_matches('\u{feff}').lines().enumerate() {
        let Some(line) = known.iter().find(|l| l.number == at + 1) else {
            out.push_str(raw.trim_end());
            out.push_str("\r\n");
            continue;
        };
        let key = line.key.to_ascii_lowercase();
        let mut off = |why: &str, out: &mut String| {
            changes.push(RuleChange {
                line: line.number,
                section: line.section.clone(),
                key: line.key.clone(),
                action: "off",
                why: why.to_string(),
            });
            out.push_str(&format!("; Not used by RDT: {why}\r\n;{}\r\n", raw.trim()));
        };
        if queries.contains(&line.section.to_lowercase()) {
            off(
                "the engine asks no database or web service. Use machine records.",
                &mut out,
            );
            continue;
        }
        if let Some((why, instead)) = unsupported(&line.key, &line.value) {
            off(&format!("{why} {instead}"), &mut out);
            continue;
        }
        if key == "eventservice" {
            off(
                "it names the monitoring of MDT. Set the address of the RDT server and an EventToken.",
                &mut out,
            );
            continue;
        }
        let (value, why) = match key.as_str() {
            "deployroot" if deploy_root.is_empty() => {
                off("It names the old share. Set DeployRoot to the new one.", &mut out);
                continue;
            }
            "deployroot" => (deploy_root.to_string(), "It names the new share."),
            "priority" => {
                let left: Vec<&str> = line
                    .value
                    .split(',')
                    .map(str::trim)
                    .filter(|name| !queries.contains(&name.to_lowercase()))
                    .collect();
                (
                    left.join(","),
                    "The sections that ask a database or web service are left out.",
                )
            }
            _ => (
                replace_roots(&line.value, roots, "%DEPLOYROOT%"),
                "The address of the old share became %DEPLOYROOT%.",
            ),
        };
        // `Priority=A, B` is the same as `Priority=A,B`.
        if value.replace(' ', "") == line.value.replace(' ', "") {
            out.push_str(raw.trim_end());
        } else {
            out.push_str(&format!("{}={value}", line.key));
            changes.push(RuleChange {
                line: line.number,
                section: line.section.clone(),
                key: line.key.clone(),
                action: "changed",
                why: why.to_string(),
            });
        }
        out.push_str("\r\n");
    }
    (out, changes)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rules_are_converted_line_by_line() {
        let roots = vec![r"\\old01\deploymentshare$".to_string()];
        let text = "\u{feff}[Settings]\r\nPriority=CSettings, Model, Default\r\n; note\r\n[CSettings]\r\nSQLServer=DB01\r\nDBPwd=sample-value\r\n[Default]\r\nSLShare=\\\\old01\\Logs$\r\nEventService=http://old01:9800\r\nWallpaper=\\\\OLD01\\DeploymentShare$\\Scripts\\a.jpg\r\nOther=\\\\old01\\DeploymentShare$2\\x\r\nAdminPassword=sample-value\r\n";
        let (new, changes) = convert(text, &roots, r"\\deploy01\Deploy$");
        assert!(
            new.starts_with("[Settings]\r\nPriority=Model,Default\r\n; note\r\n[CSettings]\r\n; Not used by RDT: "),
            "{new}"
        );
        assert!(new.contains("\r\n;SQLServer=DB01\r\n") && new.contains("\r\n;SLShare="));
        assert!(new.contains("\r\nWallpaper=%DEPLOYROOT%\\Scripts\\a.jpg\r\n"));
        assert!(new.contains("\r\nOther=\\\\old01\\DeploymentShare$2\\x\r\nAdminPassword=sample-value\r\n"));
        let kinds: Vec<_> = changes.iter().map(|c| (c.line, c.key.as_str(), c.action)).collect();
        assert_eq!(
            kinds,
            [
                (2, "Priority", "changed"),
                (5, "SQLServer", "off"),
                (6, "DBPwd", "off"),
                (8, "SLShare", "off"),
                (9, "EventService", "off"),
                (10, "Wallpaper", "changed"),
            ]
        );
        assert!(!serde_json::to_string(&changes).unwrap().contains("sample-value"));
        // What is converted needs no second conversion.
        assert_eq!(convert(&new, &roots, r"\\deploy01\Deploy$").1, []);
    }

    #[test]
    fn the_new_share_takes_the_place_of_the_old_one() {
        let text = "[Settings]\nPriority=Default\n[Default]\nDeployRoot=\\\\old01\\DeploymentShare$\nUserID=svc\n";
        let (new, changes) = convert(text, &vec![], r"\\deploy01\Deploy$");
        assert!(new.contains("DeployRoot=\\\\deploy01\\Deploy$\r\nUserID=svc"));
        assert_eq!(changes.len(), 1);
        let (new, changes) = convert(text, &vec![], "");
        assert!(new.contains("\r\n;DeployRoot=") && changes[0].action == "off");
    }
}
