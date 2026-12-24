//! Deployment CustomSettings.ini rules engine.
//!
//! Port of the resolution semantics in `Settings.ps1`:
//!
//! * `[Settings]` supplies `Priority` (comma-separated rule list).
//! * Only sections named in `Priority` are processed, in order.
//! * Each rule resolves to section name(s):
//!   1. numbered env slots (`Rule001`.. / `Rule1`..) → each item is a section,
//!   2. else a non-empty scalar env var of that name → its unsplit value is the section,
//!   3. else the rule itself is the section name.
//! * `DefaultGateway` also names the section that `[DefaultGateway]` lists for the address.
//! * Each numbered slot and scalar uses the first nonempty value by priority.
//! * Values pass through `%VAR%` substitution (case-insensitive, repeated until nothing changes);
//!   unknown references stay literal.

use super::ini::Ini;
use super::variable::VariableStore;

/// As `Expand-RdtVariables`: values that name each other never come to an end.
const PASSES: usize = 10;
/// The simulator takes rules from the browser, and values can multiply.
const MAX_EXPANDED: usize = 1024 * 1024;

#[derive(Debug, Clone)]
pub enum TraceEvent {
    PriorityMissing,
    SectionMissing {
        section: String,
    },
    SectionEntered {
        section: String,
    },
    SubsectionEntered {
        parent: String,
        subsection: String,
    },
    KeySet {
        section: String,
        key: String,
        value: String,
    },
    KeySkippedAlreadySet {
        section: String,
        key: String,
    },
    SubstitutionCycle {
        token: String,
    },
}

impl std::fmt::Display for TraceEvent {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            TraceEvent::PriorityMissing => write!(f, "ERROR: rule Priority key not set in section [Settings]"),
            TraceEvent::SectionMissing { section } => write!(f, "SKIP: section [{section}] not found"),
            TraceEvent::SectionEntered { section } => write!(f, "------ Processing the [{section}] section ------"),
            TraceEvent::SubsectionEntered { parent, subsection } => {
                write!(f, "SUBSECTION: [{parent}] -> [{subsection}]")
            }
            TraceEvent::KeySet { section, key, value } => write!(f, "SET: [{section}] {key} = {value}"),
            TraceEvent::KeySkippedAlreadySet { section, key } => write!(f, "KEEP: [{section}] {key} already set"),
            TraceEvent::SubstitutionCycle { token } => write!(f, "WARN: variable substitution cycle at %{token}%"),
        }
    }
}

/// Result of a full settings resolution.
#[derive(Debug, Default)]
pub struct Resolution {
    pub env: VariableStore,
    pub trace: Vec<TraceEvent>,
}

/// The rules engine.
pub struct Engine {
    ini: Ini,
    env: VariableStore,
}

impl Engine {
    pub fn new(ini: Ini) -> Self {
        Self {
            ini,
            env: VariableStore::new(),
        }
    }

    pub fn env(&self) -> &VariableStore {
        &self.env
    }

    pub fn env_mut(&mut self) -> &mut VariableStore {
        &mut self.env
    }

    /// Resolve the INI into the environment.
    pub fn resolve(&mut self) -> Resolution {
        let mut trace = Vec::new();

        // Priority rules — mirrors Settings.ps1: only sections named in `Priority` are processed, in order.
        let Some(p) = self.ini.get("Settings", "Priority").map(str::to_string) else {
            trace.push(TraceEvent::PriorityMissing);
            return Resolution {
                env: self.env.clone(),
                trace,
            };
        };

        let ini = std::mem::take(&mut self.ini);
        for rule in p.split([',', ';']) {
            let rule = rule.trim().to_uppercase();
            if rule.is_empty() {
                continue;
            }
            // Numbered env slots take precedence; otherwise keep scalar values unsplit (e.g. "Dell, Inc.").
            let mut names = self.env.numbered_items(&rule);
            if names.is_empty() {
                names.extend(self.env.get(&rule).filter(|v| !v.trim().is_empty()).map(str::to_string));
            }
            if names.is_empty() {
                // Literal section name.
                let section = self.substitute(&rule, &mut trace);
                self.process_section(&ini, &section, &mut Vec::new(), &mut trace);
            }
            for name in names {
                self.process_section(&ini, &name, &mut Vec::new(), &mut trace);
                // The usual form for branches: `10.1.1.1=Berlin` in `[DefaultGateway]`.
                let listed = ini.get(&rule, &name).filter(|_| rule == "DEFAULTGATEWAY");
                if let Some(section) = listed.filter(|section| !section.is_empty()) {
                    let section = self.substitute(section, &mut trace);
                    self.process_section(&ini, &section, &mut Vec::new(), &mut trace);
                }
            }
        }
        self.ini = ini;

        Resolution {
            env: self.env.clone(),
            trace,
        }
    }

    fn process_section(&mut self, ini: &Ini, name: &str, active: &mut Vec<String>, trace: &mut Vec<TraceEvent>) {
        // A Subsection loop ([A] Subsection=B, [B] Subsection=A) ends where it re-enters.
        let key = name.to_lowercase();
        if active.contains(&key) {
            return;
        }
        let Some(section) = ini.section(name) else {
            trace.push(TraceEvent::SectionMissing {
                section: name.to_string(),
            });
            return;
        };
        trace.push(TraceEvent::SectionEntered {
            section: name.to_string(),
        });

        active.push(key);
        if let Some(v) = ini.get(name, "Subsection") {
            let sub = self.substitute(v, trace);
            if !sub.trim().is_empty() {
                trace.push(TraceEvent::SubsectionEntered {
                    parent: name.to_string(),
                    subsection: sub.clone(),
                });
                self.process_section(ini, &sub, active, trace);
            }
        }
        active.pop();

        for (key, value) in &section.entries {
            // Skip structural keys handled above (and SQL/WebService directives ignored by Settings.ps1).
            if matches!(
                key.to_uppercase().as_str(),
                "PRIORITY"
                    | "PROPERTIES"
                    | "INCLUDE"
                    | "USEREXIT"
                    | "USEREXITSECTION"
                    | "SQLSERVER"
                    | "WEBSERVICE"
                    | "SUBSECTION"
                    | "SQLDEFAULT"
            ) {
                continue;
            }
            let key_upper = key.to_uppercase();
            if value.trim().is_empty() {
                continue;
            }
            let current = self.env.get(&key_upper).unwrap_or("");
            if current.is_empty() {
                let value = self.substitute(value, trace);
                if value.trim().is_empty() {
                    continue;
                }
                self.env.set(&key_upper, &value);
                trace.push(TraceEvent::KeySet {
                    section: name.to_string(),
                    key: key_upper,
                    value,
                });
            } else {
                trace.push(TraceEvent::KeySkippedAlreadySet {
                    section: name.to_string(),
                    key: key_upper,
                });
            }
        }
    }

    /// The same result as `Expand-RdtVariables` on the PC.
    pub fn substitute(&self, value: &str, trace: &mut Vec<TraceEvent>) -> String {
        let mut current = value.to_string();
        for _ in 0..PASSES {
            let next = self.expand(&current);
            if next == current {
                return current;
            }
            current = next;
            if current.len() > MAX_EXPANDED {
                break;
            }
        }
        trace.push(TraceEvent::SubstitutionCycle {
            token: value.trim_matches('%').to_string(),
        });
        current
    }

    /// One pass. The `%` signs pair up from the left, also around a name that nothing knows.
    fn expand(&self, value: &str) -> String {
        let mut out = String::with_capacity(value.len());
        let mut rest = value;
        while let Some(at) = rest.find('%') {
            let (before, tail) = rest.split_at(at);
            out.push_str(before);
            let Some(length) = tail[1..].find('%').filter(|_| out.len() <= MAX_EXPANDED) else {
                return out + tail;
            };
            if length == 0 {
                out.push('%');
                rest = &tail[1..];
                continue;
            }
            let token = &tail[..length + 2];
            out.push_str(self.env.get(&token[1..=length]).unwrap_or(token));
            rest = &tail[token.len()..];
        }
        out + rest
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::settings::ini::Ini;

    fn eng(text: &str) -> Engine {
        Engine::new(Ini::parse(text))
    }

    #[test]
    fn substitution_is_case_insensitive_and_nested() {
        let mut e = eng("[Default]\nName=%Model%-PC\n");
        e.env_mut().set("model", "x220");
        assert_eq!(e.substitute("%Model%", &mut vec![]), "x220");
        e.env_mut().set("brand", "%model%");
        assert_eq!(e.substitute("%Brand%", &mut vec![]), "x220");
    }

    #[test]
    fn unknown_variable_and_lone_percent_are_preserved() {
        let mut e = eng("[Default]\nX=1\n");
        e.env_mut().set("Model", "X1");
        assert_eq!(e.substitute("a%Nope%b", &mut vec![]), "a%Nope%b");
        // The first two signs are a pair, as on the PC.
        assert_eq!(e.substitute("100% %Model%", &mut vec![]), "100% %Model%");
        assert_eq!(e.substitute("%%Model%%", &mut vec![]), "%X1%");
    }

    #[test]
    fn a_gateway_names_its_section_and_the_one_it_is_listed_for() {
        let mut e = eng(
            "[Settings]\nPriority=DefaultGateway,Default\n[DefaultGateway]\n10.1.1.1=Berlin\n10.1.2.1=Nowhere\n[10.1.1.1]\nA=own\n[Berlin]\nA=listed\nB=listed\n[Default]\nB=x\nC=x\n",
        );
        e.env_mut().set("DefaultGateway001", "10.1.1.1");
        e.env_mut().set("DefaultGateway002", "10.1.2.1");
        let env = e.resolve().env;
        assert_eq!(
            (env.get("A"), env.get("B"), env.get("C")),
            (Some("own"), Some("listed"), Some("x"))
        );
    }

    #[test]
    fn scalar_priority_value_with_comma_is_not_split() {
        let mut e = eng("[Settings]\nPriority=Make\n[Dell, Inc.]\nTag=Matched\n");
        e.env_mut().set("Make", "Dell, Inc.");
        let res = e.resolve();
        assert_eq!(res.env.get("Tag"), Some("Matched"));
    }

    #[test]
    fn subsection_loops_stop_and_empty_subsection_is_skipped() {
        let mut e = eng(
            "[Settings]\nPriority=A,C\n[A]\nSubsection=b\nSQLServer=ignored\nX=1\n[B]\nSubsection=a\nY=2\n[C]\nSubsection=\nZ=3\n",
        );
        let res = e.resolve();
        assert_eq!(
            (res.env.get("X"), res.env.get("Y"), res.env.get("Z")),
            (Some("1"), Some("2"), Some("3"))
        );
    }

    #[test]
    fn cycle_is_guarded() {
        let mut e = eng("[Default]\nX=1\n");
        e.env_mut().set("a", "%b%");
        e.env_mut().set("b", "%a%");
        let mut trace = Vec::new();
        assert!(e.substitute("%a%", &mut trace).len() < 1000);
        assert!(matches!(&trace[..], [TraceEvent::SubstitutionCycle { token }] if token == "a"));
        // Values that multiply must not take the memory of the server.
        e.env_mut().set("a", "%a%".repeat(10_000));
        assert!(e.substitute("%a%", &mut vec![]).len() < 4 * MAX_EXPANDED);
    }
}
