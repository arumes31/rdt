//! Deployment CustomSettings.ini rules engine.
//!
//! Port of the resolution semantics in `Settings.ps1`:
//!
//! * `[Settings]` supplies `Priority` (comma-separated rule list).
//! * Only sections named in `Priority` are processed, in order.
//! * Each rule resolves to section name(s):
//!   1. `DEFAULTGATEWAY` → network probe (skipped offline),
//!   2. numbered env slots (`Rule001`.. / `Rule1`..) → each item is a section,
//!   3. else a non-empty scalar env var of that name → its unsplit value is the section,
//!   4. else the rule itself is the section name.
//! * Each numbered slot and scalar uses the first nonempty value by priority.
//! * Values pass through `%VAR%` substitution (case-insensitive, nested,
//!   recursion-guarded); unknown references stay literal.

use super::ini::Ini;
use super::variable::VariableStore;

const MAX_SUBST_DEPTH: usize = 32;

#[derive(Debug, Clone)]
pub enum TraceEvent {
    PriorityMissing,
    DefaultGatewaySkipped,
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
            TraceEvent::DefaultGatewaySkipped => {
                write!(f, "SKIP: DefaultGateway section (network probe unavailable offline)")
            }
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
            if rule == "DEFAULTGATEWAY" {
                trace.push(TraceEvent::DefaultGatewaySkipped);
                continue;
            }

            // Numbered env slots take precedence; otherwise keep scalar values unsplit (e.g. "Dell, Inc.").
            let numbered = self.env.numbered_items(&rule);
            if !numbered.is_empty() {
                for item in numbered {
                    self.process_section(&ini, &item, &mut Vec::new(), &mut trace);
                }
                continue;
            }

            if let Some(v) = self.env.get(&rule).filter(|v| !v.trim().is_empty()) {
                let v = v.to_string();
                self.process_section(&ini, &v, &mut Vec::new(), &mut trace);
                continue;
            }

            // Literal section name.
            let section = self.substitute(&rule, &mut trace);
            self.process_section(&ini, &section, &mut Vec::new(), &mut trace);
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

    pub fn substitute(&self, value: &str, trace: &mut Vec<TraceEvent>) -> String {
        self.expand(value, &mut Vec::new(), 0, trace)
    }

    fn expand(&self, value: &str, seen: &mut Vec<String>, depth: usize, trace: &mut Vec<TraceEvent>) -> String {
        if depth > MAX_SUBST_DEPTH {
            return value.to_string();
        }
        let bytes = value.as_bytes();
        let mut out = String::with_capacity(value.len());
        let mut i = 0;
        while i < bytes.len() {
            if bytes[i] == b'%' {
                if let Some(rel) = value[i + 1..].find('%') {
                    let inner = &value[i + 1..i + 1 + rel];
                    let name = inner.to_lowercase();
                    if !inner.is_empty() && !inner.chars().any(char::is_whitespace) {
                        if seen.contains(&name) {
                            trace.push(TraceEvent::SubstitutionCycle {
                                token: inner.to_string(),
                            });
                            i += rel + 2;
                            continue;
                        }
                        if let Some(replacement) = self.env.get(&name) {
                            seen.push(name);
                            let expanded = self.expand(replacement, seen, depth + 1, trace);
                            seen.pop();
                            out.push_str(&expanded);
                            i += rel + 2;
                            continue;
                        }
                    }
                    // Unmatched token: advance by one byte so a lone '%' before %VAR% does not swallow it.
                    out.push('%');
                    i += 1;
                    continue;
                }
            }
            let ch = value[i..].chars().next().unwrap_or('\0');
            out.push(ch);
            i += ch.len_utf8();
        }
        out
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
        assert_eq!(e.substitute("100% %Model%", &mut vec![]), "100% X1");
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
        let v = e.substitute("%a%", &mut vec![]);
        assert!(v.len() < 1000);
    }
}
