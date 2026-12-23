//! What can be wrong in `CustomSettings.ini` and `Bootstrap.ini` without knowing any PC.

use super::{Finding, Severity};
use std::collections::{BTreeMap, BTreeSet};

/// One `Name=Value` with its place.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Line {
    pub number: usize,
    pub section: String,
    pub key: String,
    pub value: String,
}

/// The assignments of a rule file in their order, read as the engine reads them.
pub fn lines(text: &str) -> Vec<Line> {
    let mut section = String::new();
    let mut found = Vec::new();
    for (at, raw) in text.trim_start_matches('\u{feff}').lines().enumerate() {
        let line = raw.trim();
        if let Some(name) = line.strip_prefix('[').and_then(|l| l.split_once(']')) {
            section = name.0.trim().to_string();
        } else if !line.starts_with([';', '#']) && !section.is_empty() {
            if let Some((key, value)) = line.split_once('=').filter(|(key, _)| !key.trim().is_empty()) {
                found.push(Line {
                    number: at + 1,
                    section: section.clone(),
                    key: key.trim().to_string(),
                    value: value.trim().to_string(),
                });
            }
        }
    }
    found
}

/// What the engine finds out about a PC, so a rule may choose a section by it.
const GATHERED: [&str; 40] = [
    "make",
    "model",
    "serialnumber",
    "assettag",
    "uuid",
    "macaddress",
    "product",
    "systemskunumber",
    "manufacturer",
    "defaultgateway",
    "ipaddress",
    "hostname",
    "computername",
    "osdcomputername",
    "architecture",
    "osversion",
    "isdesktop",
    "islaptop",
    "isserver",
    "isuefi",
    "isvm",
    "vmplatform",
    "capablearchitecture",
    "processorspeed",
    "memory",
    "osskus",
    "oscurrentversion",
    "oscurrentbuild",
    "deploymenttype",
    "deploymentmethod",
    "phase",
    "tasksequenceid",
    "tasksequencename",
    "isonbattery",
    "supportsx64",
    "supportsx86",
    "issctm",
    "isbde",
    "iscdboot",
    "location",
];

/// Rules of MDT that this engine does not run, and what to use instead.
pub fn unsupported(key: &str, value: &str) -> Option<(&'static str, &'static str)> {
    let key = key.to_ascii_lowercase();
    let lower = value.to_ascii_lowercase();
    match key.as_str() {
        "sqlserver" | "database" | "netlib" | "sqlshare" | "sqldefault" | "parameters" | "parametercondition"
        | "storedprocedure" | "dbid" | "dbpwd" => Some((
            "The engine asks no database.",
            "Use machine records (page Machines, or a CSV import) or rules by make, model and serial number.",
        )),
        "webservice" => Some((
            "The engine asks no web service.",
            "Use machine records or a UserExit script in PowerShell.",
        )),
        "include" => Some((
            "The engine reads no included rule files.",
            "Copy their sections into this file.",
        )),
        "slshare" | "slsharedynamiclogging" => Some((
            "The engine writes no logs to this share.",
            "Set EventService and EventToken: the server keeps the log of every deployment.",
        )),
        "userexit" if !lower.is_empty() && !lower.ends_with(".ps1") => Some((
            "The engine runs UserExit scripts in PowerShell only.",
            "Rewrite the script as .ps1. It gets $RdtUserExitContext with the variables.",
        )),
        _ => None,
    }
}

pub fn check(file: &str, text: &str, findings: &mut Vec<Finding>) {
    let place = |line: usize| format!("Control\\{file}, line {line}");
    if text.trim().is_empty() {
        findings.push(
            Finding::warn(
                "rules-missing",
                format!("Control\\{file}"),
                "The file is missing or empty",
            )
            .fix("Create it on the page Settings, or restore it from a backup."),
        );
        return;
    }
    let mut section: Option<String> = None;
    let mut sections: BTreeMap<String, usize> = BTreeMap::new();
    for (at, raw) in text.trim_start_matches('\u{feff}').lines().enumerate() {
        let line = raw.trim();
        if line.is_empty() || line.starts_with([';', '#']) {
            continue;
        }
        if let Some(rest) = line.strip_prefix('[') {
            let Some((name, _)) = rest.split_once(']') else {
                findings.push(Finding::error(
                    "rules-syntax",
                    place(at + 1),
                    "The name of the section has no closing bracket",
                ));
                continue;
            };
            let name = name.trim().to_lowercase();
            sections.entry(name.clone()).or_insert(at + 1);
            section = Some(name);
        } else if section.is_none() {
            findings.push(Finding::warn(
                "rules-syntax",
                place(at + 1),
                "The line stands before the first section, so nothing reads it",
            ));
        } else if !line.contains('=') {
            findings.push(Finding::warn(
                "rules-syntax",
                place(at + 1),
                "The line has no '=', so nothing reads it",
            ));
        }
    }
    let all = lines(text);
    let mut seen: BTreeMap<(String, String), usize> = BTreeMap::new();
    for line in &all {
        let name = (line.section.to_lowercase(), line.key.to_lowercase());
        if let Some(first) = seen.insert(name, line.number) {
            findings.push(Finding::warn(
                "rules-duplicate",
                place(line.number),
                format!(
                    "{} is already set in line {first} of [{}]; only this line counts",
                    line.key, line.section
                ),
            ));
        }
        if let Some((why, instead)) = unsupported(&line.key, &line.value) {
            findings.push(
                Finding::warn("rules-unsupported", place(line.number), format!("{}: {why}", line.key)).fix(instead),
            );
        }
    }
    let settings = |key: &str| {
        all.iter()
            .rev()
            .find(|l| l.section.eq_ignore_ascii_case("Settings") && l.key.eq_ignore_ascii_case(key))
    };
    let Some(priority) = settings("Priority").filter(|l| !l.value.is_empty()) else {
        findings.push(
            Finding::error(
                "rules-priority",
                format!("Control\\{file}"),
                "[Settings] has no Priority, so no section is read",
            )
            .fix("Add Priority=Default below [Settings]."),
        );
        return;
    };
    let mut variables: BTreeSet<String> = GATHERED.iter().map(|v| v.to_string()).collect();
    if let Some(own) = settings("Properties") {
        variables.extend(
            own.value
                .split([',', ';'])
                .map(|v| v.trim().trim_end_matches("(*)").to_lowercase()),
        );
    }
    variables.extend(
        all.iter()
            .map(|l| l.key.trim_end_matches(|c: char| c.is_ascii_digit()).to_lowercase()),
    );
    let mut literal_only = true;
    let mut reached: BTreeSet<String> = BTreeSet::from(["settings".to_string()]);
    for name in priority
        .value
        .split([',', ';'])
        .map(str::trim)
        .filter(|n| !n.is_empty())
    {
        let lower = name.to_lowercase();
        let is_section = sections.contains_key(&lower);
        let variable = variables.contains(&lower) || name.contains('%');
        literal_only &= !variable;
        if !is_section && !variable {
            findings.push(
                Finding::warn(
                    "rules-section",
                    place(priority.number),
                    format!("Priority names {name}, but there is no section [{name}] and no property of that name"),
                )
                .fix("Add the section, or take the name out of Priority."),
            );
        }
        reached.insert(lower);
    }
    for line in all.iter().filter(|l| l.key.eq_ignore_ascii_case("Subsection")) {
        literal_only &= !line.value.contains('%');
        reached.insert(line.value.to_lowercase());
    }
    // With a property in Priority, any section can be the value of one.
    if literal_only {
        for (name, line) in sections.iter().filter(|(name, _)| !reached.contains(*name)) {
            findings.push(
                Finding::new(
                    Severity::Warn,
                    "rules-unused",
                    place(*line),
                    format!("Nothing reads the section [{name}]: Priority does not name it"),
                )
                .fix("Add it to Priority, or remove it."),
            );
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ids(text: &str) -> Vec<(&'static str, String)> {
        let mut findings = Vec::new();
        check("CustomSettings.ini", text, &mut findings);
        findings
            .into_iter()
            .map(|f| (f.id, f.place.replace("Control\\CustomSettings.ini, line ", "")))
            .collect()
    }

    #[test]
    fn good_rules_have_no_findings() {
        assert_eq!(
            ids("[Settings]\nPriority=Site, Model, Default\nProperties=Site\n; note\n[Default]\nSkipWizard=NO\n[21CB]\nX=1\n"),
            []
        );
    }

    #[test]
    fn mistakes_are_named_with_their_line() {
        assert_eq!(ids(""), [("rules-missing", r"Control\CustomSettings.ini".into())]);
        assert_eq!(
            ids("[Default]\nA=1\n"),
            [("rules-priority", r"Control\CustomSettings.ini".into())]
        );
        assert_eq!(
            ids("stray=1\n[Settings]\nPriority=Default,Lost\n[Default]\nA=1\nnonsense\na=2\n[Never]\nB=1\n[broken\n"),
            [
                ("rules-syntax", "1".into()),
                ("rules-syntax", "6".into()),
                ("rules-syntax", "10".into()),
                ("rules-duplicate", "7".into()),
                ("rules-section", "3".into()),
                ("rules-unused", "8".into()),
            ]
        );
        assert_eq!(
            ids("[Settings]\nPriority=CSettings,Default\n[CSettings]\nSQLServer=DB01\n[Default]\nSLShare=\\\\srv\\logs\nUserExit=own.vbs\n"),
            [
                ("rules-unsupported", "4".into()),
                ("rules-unsupported", "6".into()),
                ("rules-unsupported", "7".into()),
            ]
        );
    }
}
