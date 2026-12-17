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
    let replace = [
        "DeployDrive",
        "DeployRoot",
        "DeploymentMethod",
        "DeploymentType",
        "DestinationDisk",
        "DestinationOSInstallType",
        "DestinationOSVariable",
        "DestinationPartition",
        "Phase",
        "ResourceDrive",
        "ResourceRoot",
    ];
    append
        .into_iter()
        .map(PropertyDef::list)
        .chain(
            replace
                .into_iter()
                .map(|key| PropertyDef::string(key).with_overwrite(true)),
        )
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::settings::{engine::Engine, ini::Ini};

    #[test]
    fn priorities_merge_lists_update_roots_and_preserve_scalars() {
        let rules = "[Settings]\nPriority=A,B\n[A]\nUserID=alice\nDeployRoot=old\nApplications1=edit\n[B]\nUserID=bob\nDeployRoot=new\nApplications1=draw";
        let result = Engine::new(Ini::parse(rules), load()).resolve(None);
        assert_eq!(result.env.get("UserID"), Some("alice"));
        assert_eq!(result.env.get("DeployRoot"), Some("new"));
        assert_eq!(result.env.list_items("Applications"), ["edit", "draw"]);
    }
}
