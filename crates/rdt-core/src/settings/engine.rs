//! Deployment CustomSettings.ini rules engine.
//!
//! Port of the resolution semantics in the `ZTIUtility.vbs` /
//! `ZTIGather.wsf` (v6.3.8456):
//!
//! * `[Settings]` supplies `Priority` (comma-separated rule list) plus custom
//!   property keys via `Properties`, `OSDVariableKeys`, `CustomKeysUserData`
//!   and `CustomKeysSysprep` (a `(*)` suffix marks a list property).
//! * Only sections named in `Priority` are processed, in order. An unlisted
//!   `[Default]` is *not* processed (stock samples always list `Default`).
//! * Each rule resolves to a section name:
//!   1. `DEFAULTGATEWAY` → network probe (stubbed offline),
//!   2. a known *list* property (or env list var) → each item is a section,
//!   3. else a non-empty env var of that name → its value is the section,
//!   4. else the rule itself is the section name.
//! * Ordinary keys are scalars. List properties read
//!   `Key1..Key100` (zero-padded `Key001..Key100` fallback) and accumulate;
//!   scalars are set first-wins unless the property is `overwrite`.
//! * Values pass through `%VAR%` substitution (case-insensitive, nested,
//!   recursion-guarded); unknown vars expand to empty.

use std::collections::BTreeMap;

use super::ini::Ini;
use super::variable::VariableStore;

const MAX_SUBST_DEPTH: usize = 32;

/// How to combine values for one deployment key.
#[derive(Debug, Clone)]
pub struct PropertyDef {
    pub id: String,
    pub list: bool,
    pub overwrite: bool,
}

impl PropertyDef {
    pub fn string(id: &str) -> Self {
        Self {
            id: id.to_string(),
            list: false,
            overwrite: false,
        }
    }
    pub fn list(id: &str) -> Self {
        Self {
            id: id.to_string(),
            list: true,
            overwrite: false,
        }
    }
    pub fn with_overwrite(mut self, overwrite: bool) -> Self {
        self.overwrite = overwrite;
        self
    }
}

/// Keys that require explicit merge behavior.
/// See [`super::catalog`].
pub fn builtin_properties() -> Vec<PropertyDef> {
    super::catalog::load()
}

/// Hook for user-exit scripts (legacy `UserExit` VBS hooks become native hooks or
/// PowerShell in the modern engine).
pub trait UserExit {
    fn run(&mut self, kind: ExitKind, when: ExitWhen, detail: &str, section: &str) -> ExitOutcome {
        let _ = (kind, when, detail, section);
        ExitOutcome::Ok
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ExitKind {
    Section,
    Global,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ExitWhen {
    Before,
    After,
}

#[derive(Debug, Clone)]
pub enum ExitOutcome {
    Ok,
    SkipSection,
    Fail(String),
}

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
    UserExitSkip {
        section: String,
    },
    UserExitFail {
        section: String,
        error: String,
    },
    DataSourceDeclared {
        section: String,
        kind: String,
        target: String,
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
    KeyOverwritten {
        section: String,
        key: String,
        value: String,
    },
    KeySkippedAlreadySet {
        section: String,
        key: String,
    },
    ListAdded {
        section: String,
        key: String,
        value: String,
    },
    ListDuplicateSkipped {
        section: String,
        key: String,
        value: String,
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
            TraceEvent::UserExitSkip { section } => write!(
                f,
                "SKIP: user exit requested to skip processing this section [{section}]"
            ),
            TraceEvent::UserExitFail { section, error } => {
                write!(f, "ERROR: user exit failed for [{section}]: {error}")
            }
            TraceEvent::DataSourceDeclared { section, kind, target } => {
                write!(f, "DATASOURCE: [{section}] uses {kind} -> {target}")
            }
            TraceEvent::SubsectionEntered { parent, subsection } => {
                write!(f, "SUBSECTION: [{parent}] -> [{subsection}]")
            }
            TraceEvent::KeySet { section, key, value } => write!(f, "SET: [{section}] {key} = {value}"),
            TraceEvent::KeyOverwritten { section, key, value } => write!(f, "OVERWRITE: [{section}] {key} = {value}"),
            TraceEvent::KeySkippedAlreadySet { section, key } => write!(f, "KEEP: [{section}] {key} already set"),
            TraceEvent::ListAdded { section, key, value } => write!(f, "LIST+: [{section}] {key} += {value}"),
            TraceEvent::ListDuplicateSkipped { section, key, value } => {
                write!(f, "LIST=: [{section}] {key} already contains {value}")
            }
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
#[derive(Default)]
pub struct Engine {
    ini: Option<Ini>,
    properties: BTreeMap<String, PropertyDef>,
    env: VariableStore,
}

impl Engine {
    pub fn new(ini: Ini, properties: impl IntoIterator<Item = PropertyDef>) -> Self {
        let mut map = BTreeMap::new();
        for p in properties {
            map.insert(p.id.to_lowercase(), p);
        }
        Self {
            ini: Some(ini),
            properties: map,
            env: VariableStore::new(),
        }
    }

    pub fn env(&self) -> &VariableStore {
        &self.env
    }

    pub fn env_mut(&mut self) -> &mut VariableStore {
        &mut self.env
    }

    pub fn define_property(&mut self, def: PropertyDef) {
        self.properties.insert(def.id.to_lowercase(), def);
    }

    /// Resolve the INI into the environment.
    pub fn resolve(&mut self, mut user_exit: Option<&mut dyn UserExit>) -> Resolution {
        let mut trace = Vec::new();
        let Some(ini) = self.ini.clone() else {
            trace.push(TraceEvent::PriorityMissing);
            return Resolution {
                env: self.env.clone(),
                trace,
            };
        };

        self.ingest_settings_keys(&ini);

        // Priority rules — mirrors ZTIGather.wsf ProcessRules(): only sections
        // named in `Priority` are processed, in order.
        let Some(p) = ini.get("Settings", "Priority").map(str::to_string) else {
            trace.push(TraceEvent::PriorityMissing);
            return Resolution {
                env: self.env.clone(),
                trace,
            };
        };

        for rule in p.split(',') {
            let rule = rule.trim().to_uppercase();
            if rule.is_empty() {
                continue;
            }
            if rule == "DEFAULTGATEWAY" {
                trace.push(TraceEvent::DefaultGatewaySkipped);
                continue;
            }

            // List-property indirection.
            let is_list_prop = self
                .properties
                .get(&rule.to_lowercase())
                .map(|d| d.list)
                .unwrap_or(false);
            let env_list = self.env.list_items(&rule);
            if is_list_prop || !env_list.is_empty() {
                for item in env_list {
                    self.process_section(&ini, &item, &mut Vec::new(), &mut trace, &mut user_exit);
                }
                continue;
            }

            // Env-var indirection.
            if let Some(v) = self.env.get(&rule) {
                if !v.is_empty() {
                    let v = v.to_string();
                    self.process_section(&ini, &v, &mut Vec::new(), &mut trace, &mut user_exit);
                    continue;
                }
            }

            // Literal section name.
            self.process_section(&ini, &rule, &mut Vec::new(), &mut trace, &mut user_exit);
        }

        Resolution {
            env: self.env.clone(),
            trace,
        }
    }

    fn ingest_settings_keys(&mut self, ini: &Ini) {
        for key in [
            "Properties",
            "OSDVariableKeys",
            "CustomKeysUserData",
            "CustomKeysSysprep",
        ] {
            if let Some(raw) = ini.get("Settings", key) {
                for entry in raw.split(',') {
                    let mut name = entry.trim().to_string();
                    if name.is_empty() {
                        continue;
                    }
                    let mut is_list = false;
                    if name.ends_with("(*)") {
                        is_list = true;
                        name.truncate(name.len() - 3);
                    }
                    let lookup = name.to_lowercase();
                    if lookup.is_empty() || self.properties.contains_key(&lookup) {
                        continue;
                    }
                    self.properties.insert(
                        lookup,
                        PropertyDef {
                            id: name.to_uppercase(),
                            list: is_list,
                            overwrite: false,
                        },
                    );
                }
            }
        }
    }

    fn process_section(
        &mut self,
        ini: &Ini,
        name: &str,
        active: &mut Vec<String>,
        trace: &mut Vec<TraceEvent>,
        user_exit: &mut Option<&mut dyn UserExit>,
    ) {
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

        if let Some(ue) = user_exit.as_mut() {
            match ue.run(ExitKind::Section, ExitWhen::Before, name, name) {
                ExitOutcome::Ok => {}
                ExitOutcome::SkipSection => {
                    trace.push(TraceEvent::UserExitSkip {
                        section: name.to_string(),
                    });
                    return;
                }
                ExitOutcome::Fail(error) => {
                    trace.push(TraceEvent::UserExitFail {
                        section: name.to_string(),
                        error,
                    });
                    return;
                }
            }
        }

        let mut data_source = false;
        if let Some(v) = ini.get(name, "SQLServer") {
            if !v.is_empty() {
                data_source = true;
                trace.push(TraceEvent::DataSourceDeclared {
                    section: name.to_string(),
                    kind: "SQL".into(),
                    target: v.to_string(),
                });
            }
        }
        if let Some(v) = ini.get(name, "WebService") {
            if !v.is_empty() {
                data_source = true;
                trace.push(TraceEvent::DataSourceDeclared {
                    section: name.to_string(),
                    kind: "WebService".into(),
                    target: v.to_string(),
                });
            }
        }

        active.push(key);
        if let Some(v) = ini.get(name, "Subsection") {
            let sub = self.substitute(v, trace);
            trace.push(TraceEvent::SubsectionEntered {
                parent: name.to_string(),
                subsection: sub.clone(),
            });
            self.process_section(ini, &sub, active, trace, user_exit);
        }
        if let Some(v) = ini.get(name, "SQLDefault") {
            let sub = self.substitute(v, trace);
            trace.push(TraceEvent::SubsectionEntered {
                parent: name.to_string(),
                subsection: sub.clone(),
            });
            self.process_section(ini, &sub, active, trace, user_exit);
        }
        active.pop();

        if !data_source {
            // Iterate the section's own keys (like the dicSection loop).
            let keys: Vec<(String, String)> = section.entries.iter().map(|(k, v)| (k.clone(), v.clone())).collect();
            for (key, value) in keys {
                // Skip structural keys handled above.
                if matches!(
                    key.to_uppercase().as_str(),
                    "SQLSERVER" | "WEBSERVICE" | "SUBSECTION" | "SQLDEFAULT"
                ) {
                    continue;
                }
                // List property? e.g. OSDApplications12 -> base OSDApplications
                if let Some((base, _idx)) = split_list_key(&key) {
                    let base_upper = base.to_uppercase();
                    let is_list = self
                        .properties
                        .get(&base.to_lowercase())
                        .map(|d| d.list)
                        .unwrap_or(false);
                    if is_list {
                        let value = self.substitute(&value, trace);
                        if self.env.add_list_item(&base_upper, &value) {
                            trace.push(TraceEvent::ListAdded {
                                section: name.to_string(),
                                key: base_upper,
                                value,
                            });
                        } else {
                            trace.push(TraceEvent::ListDuplicateSkipped {
                                section: name.to_string(),
                                key: base_upper,
                                value,
                            });
                        }
                        continue;
                    }
                }

                let key_upper = key.to_uppercase();
                let overwrite = self
                    .properties
                    .get(&key.to_lowercase())
                    .map(|d| d.overwrite)
                    .unwrap_or(false);
                let current = self.env.get(&key_upper).unwrap_or("").to_string();
                if value.trim().is_empty() {
                    continue;
                }
                if current.is_empty() || overwrite {
                    let value = self.substitute(&value, trace);
                    self.env.set(&key_upper, &value);
                    if current.is_empty() {
                        trace.push(TraceEvent::KeySet {
                            section: name.to_string(),
                            key: key_upper,
                            value,
                        });
                    } else {
                        trace.push(TraceEvent::KeyOverwritten {
                            section: name.to_string(),
                            key: key_upper,
                            value,
                        });
                    }
                } else {
                    trace.push(TraceEvent::KeySkippedAlreadySet {
                        section: name.to_string(),
                        key: key_upper,
                    });
                }
            }
        }

        if let Some(ue) = user_exit.as_mut() {
            ue.run(ExitKind::Section, ExitWhen::After, name, name);
        }
    }

    fn substitute(&self, value: &str, trace: &mut Vec<TraceEvent>) -> String {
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
                    if seen.contains(&name) {
                        trace.push(TraceEvent::SubstitutionCycle {
                            token: inner.to_string(),
                        });
                        i += rel + 2;
                        continue;
                    }
                    let replacement = self.env.get(&name).unwrap_or("").to_string();
                    seen.push(name);
                    let expanded = self.expand(&replacement, seen, depth + 1, trace);
                    seen.pop();
                    out.push_str(&expanded);
                    i += rel + 2;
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

/// Split a list key like `OSDApplications12` into (`OSDApplications`, 12).
fn split_list_key(key: &str) -> Option<(&str, u32)> {
    let bytes = key.as_bytes();
    let mut split = bytes.len();
    while split > 0 && bytes[split - 1].is_ascii_digit() {
        split -= 1;
    }
    if split == bytes.len() || split == 0 {
        return None;
    }
    let idx: u32 = key[split..].parse().ok()?;
    Some((&key[..split], idx))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::settings::ini::Ini;

    fn eng(text: &str) -> Engine {
        Engine::new(Ini::parse(text), builtin_properties())
    }

    #[test]
    fn split_list_key_basics() {
        assert_eq!(split_list_key("OSDApplications12"), Some(("OSDApplications", 12)));
        assert_eq!(split_list_key("Apps1"), Some(("Apps", 1)));
        assert_eq!(split_list_key("OSDComputerName"), None);
        assert_eq!(split_list_key("123"), None);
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
    fn unknown_variable_expands_to_empty() {
        let e = eng("[Default]\nX=1\n");
        assert_eq!(e.substitute("a%Nope%b", &mut vec![]), "ab");
    }

    #[test]
    fn subsection_loops_stop_and_shared_sections_still_apply() {
        let mut e = eng(
            "[Settings]\nPriority=A,C\nProperties=X,Y,Z\n[A]\nSubsection=b\nSQLDefault=C\nX=1\n[B]\nSubsection=a\nY=2\n[C]\nSubsection=C\nZ=3\n",
        );
        let res = e.resolve(None);
        assert_eq!(
            (res.env.get("X"), res.env.get("Y"), res.env.get("Z")),
            (Some("1"), Some("2"), Some("3"))
        );
        let entered = res
            .trace
            .iter()
            .filter(|t| matches!(t, TraceEvent::SectionEntered { section } if section == "C"));
        assert_eq!(
            entered.count(),
            2,
            "a section reached twice from different places still runs"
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
