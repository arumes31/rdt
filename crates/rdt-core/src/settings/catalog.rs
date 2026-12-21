//! Resolution policies for deployment rules. Ordinary scalar keys already
//! default to first-value-wins, including user-defined keys.
use super::engine::PropertyDef;

pub fn load() -> Vec<PropertyDef> {
    let append = [
        "Administrators",
        "Applications",
        "DomainOUs",
        "DriverGroup",
        "DriverPaths",
        "Groups",
        "LanguagePacks",
        "Location",
        "MandatoryApplications",
        "PackageGroup",
        "Packages",
        "PowerUsers",
        "Role",
        "StorageDriverGroup",
        "StorageDriverSysPrepGroup",
        "USMTMigFiles",
        "WUMU_ExcludeID",
        "WUMU_ExcludeKB",
    ];
    append.into_iter().map(PropertyDef::list).collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::settings::{engine::Engine, ini::Ini};

    #[test]
    fn deployment_rules_match_engine() {
        let rules = include_str!("../../tests/data/AuditSettings.ini");
        let mut engine = Engine::new(Ini::parse(rules), load());
        engine.env_mut().set("AuditEnv", "lab");
        let result = engine.resolve();
        assert_eq!(result.env.get("DeploymentType"), Some("REFRESH"));
        assert_eq!(result.env.get("Name"), Some("lab-%UnknownAudit% ; literal"));
        assert_eq!(result.env.list_items("Applications"), ["edit", "draw"]);
    }
}
