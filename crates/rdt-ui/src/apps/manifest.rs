//! What a winget manifest says about installing a package: which installer fits, its hash and its silent options.

use serde_json::Value;

/// What the command line of the application asks for besides the package.
#[derive(Debug, Default, Clone, PartialEq)]
pub(super) struct Options {
    /// Only installers for a single user are left out unless the command line asks for them.
    pub user_scope: bool,
    /// Added to the silent options.
    pub custom: String,
    /// In the place of all options.
    pub replaced: String,
}

/// How the engine starts a file.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(super) enum Start {
    Exe,
    Msi,
    Msix,
}

impl Start {
    pub fn as_str(self) -> &'static str {
        match self {
            Start::Exe => "exe",
            Start::Msi => "msi",
            Start::Msix => "msix",
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub(super) struct Installer {
    pub architecture: String,
    pub url: String,
    pub sha256: String,
    pub start: Start,
    pub arguments: String,
    /// Exit codes that mean success, and those that mean success after a restart.
    pub success: Vec<i64>,
    pub restart: Vec<i64>,
    /// Packages winget would install first.
    pub needs: Vec<String>,
}

fn text<'a>(value: &'a Value, name: &str) -> &'a str {
    value.get(name).and_then(Value::as_str).unwrap_or_default().trim()
}

fn list<'a>(value: &'a Value, name: &str) -> &'a [Value] {
    value.get(name).and_then(Value::as_array).map_or(&[], Vec::as_slice)
}

/// The value of the installer, or else the one all installers share.
fn own<'a>(manifest: &'a Value, installer: &'a Value, name: &str) -> &'a str {
    Some(text(installer, name))
        .filter(|value| !value.is_empty())
        .unwrap_or_else(|| text(manifest, name))
}

fn own_list<'a>(manifest: &'a Value, installer: &'a Value, name: &str) -> &'a [Value] {
    Some(list(installer, name))
        .filter(|value| !value.is_empty())
        .unwrap_or_else(|| list(manifest, name))
}

/// The architectures a PC of this kind can run, the best first.
fn runs_on(architecture: &str) -> &'static [&'static str] {
    match architecture {
        "arm64" => &["arm64", "neutral", "x64", "x86"],
        "x86" => &["x86", "neutral"],
        _ => &["x64", "neutral", "x86"],
    }
}

/// The options winget itself uses for this type of installer (ManifestCommon.cpp in winget-cli).
fn silent(kind: &str) -> &'static str {
    match kind {
        "msi" | "wix" | "burn" => "/quiet /norestart",
        "nullsoft" => "/S",
        "inno" => "/SP- /VERYSILENT /SUPPRESSMSGBOXES /NORESTART",
        _ => "",
    }
}

fn start(kind: &str) -> Option<Start> {
    match kind {
        "msi" | "wix" => Some(Start::Msi),
        "exe" | "inno" | "nullsoft" | "burn" => Some(Start::Exe),
        "msix" | "appx" => Some(Start::Msix),
        _ => None,
    }
}

fn read(manifest: &Value, installer: &Value, options: &Options) -> Result<Installer, String> {
    let kind = own(manifest, installer, "InstallerType").to_ascii_lowercase();
    let start = start(&kind).ok_or_else(|| {
        format!("winget has it as '{kind}' only, which cannot be installed from the share: leave it to winget")
    })?;
    let sha256 = text(installer, "InstallerSha256").to_ascii_lowercase();
    if sha256.len() != 64 || !sha256.bytes().all(|b| b.is_ascii_hexdigit()) {
        return Err("the manifest has no SHA-256 for the installer".into());
    }
    let switch = |name: &str| {
        let of = |value: &Value| {
            value
                .get("InstallerSwitches")
                .map_or(String::new(), |s| text(s, name).to_string())
        };
        Some(of(installer))
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| of(manifest))
    };
    let arguments = if start == Start::Msix {
        String::new()
    } else if !options.replaced.is_empty() {
        options.replaced.clone()
    } else {
        let quiet = Some(switch("Silent"))
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| silent(&kind).into());
        if quiet.is_empty() {
            return Err("the manifest names no option for a silent installation: leave it to winget".into());
        }
        let parts = [quiet, switch("Custom"), options.custom.clone()];
        parts
            .iter()
            .filter(|p| !p.is_empty())
            .cloned()
            .collect::<Vec<_>>()
            .join(" ")
    };
    let number = |value: &Value| value.as_str().and_then(|v| v.trim().parse::<i64>().ok());
    let mut success: Vec<i64> = own_list(manifest, installer, "InstallerSuccessCodes")
        .iter()
        .filter_map(number)
        .collect();
    let mut restart = Vec::new();
    for entry in own_list(manifest, installer, "ExpectedReturnCodes") {
        let Some(code) = entry.get("InstallerReturnCode").and_then(number) else {
            continue;
        };
        match text(entry, "ReturnResponse") {
            "alreadyInstalled" => success.push(code),
            "rebootRequiredToFinish" => restart.push(code),
            _ => {}
        }
    }
    let dependencies = [installer, manifest]
        .into_iter()
        .filter_map(|value| value.get("Dependencies"))
        .find(|value| value.is_object());
    let needs = dependencies
        .map(|value| list(value, "PackageDependencies"))
        .unwrap_or_default()
        .iter()
        .map(|entry| text(entry, "PackageIdentifier").to_string())
        .filter(|id| !id.is_empty())
        .collect();
    Ok(Installer {
        architecture: text(installer, "Architecture").to_ascii_lowercase(),
        url: text(installer, "InstallerUrl").to_string(),
        sha256,
        start,
        arguments,
        success,
        restart,
        needs,
    })
}

/// The installer winget would take on a PC of this architecture.
pub(super) fn select(
    manifest: &Value,
    id: &str,
    version: &str,
    architecture: &str,
    options: &Options,
) -> Result<Installer, String> {
    if !text(manifest, "PackageIdentifier").eq_ignore_ascii_case(id) || text(manifest, "PackageVersion") != version {
        return Err(format!("the manifest is not the one of {id} {version}"));
    }
    let fits = |installer: &&Value| {
        let user = own(manifest, installer, "Scope").eq_ignore_ascii_case("user");
        let refused = own_list(manifest, installer, "UnsupportedOSArchitectures")
            .iter()
            .any(|a| a.as_str().is_some_and(|a| a.eq_ignore_ascii_case(architecture)));
        (options.user_scope || !user) && !refused
    };
    let all = list(manifest, "Installers");
    let mut problem = None;
    for wanted in runs_on(architecture) {
        let candidates = all
            .iter()
            .filter(|i| text(i, "Architecture").eq_ignore_ascii_case(wanted))
            .filter(fits);
        for installer in candidates {
            match read(manifest, installer, options) {
                Ok(found) => return Ok(found),
                Err(error) => {
                    problem.get_or_insert(error);
                }
            }
        }
    }
    Err(problem.unwrap_or_else(|| {
        if all
            .iter()
            .any(|i| own(manifest, i, "Scope").eq_ignore_ascii_case("user"))
            && !options.user_scope
        {
            format!("winget has no installer for {architecture} that installs for all users")
        } else {
            format!("winget has no installer for {architecture}")
        }
    }))
}

#[cfg(test)]
mod tests {
    use super::super::yaml::parse;
    use super::*;

    const HASH: &str = "9B697F65ECC2D9B0152F5EE96D72DDE522A7827690349D9307935DACF40F42EC";

    fn manifest(root: &str, installers: &[&str]) -> Value {
        let entries: String = installers
            .iter()
            .map(|i| format!("- InstallerUrl: https://example.com/x\n  InstallerSha256: {HASH}\n  {i}\n"))
            .collect();
        parse(&format!(
            "PackageIdentifier: A.B\nPackageVersion: \"1.10\"\n{root}Installers:\n{entries}"
        ))
        .unwrap()
    }

    fn pick(value: &Value, architecture: &str, options: &Options) -> Result<Installer, String> {
        select(value, "a.b", "1.10", architecture, options)
    }

    #[test]
    fn the_best_architecture_for_all_users_wins() {
        let value = manifest(
            "InstallerType: nullsoft\n",
            &[
                "Architecture: x86",
                "Architecture: x64\n  Scope: user",
                "Architecture: x64\n  InstallerType: zip",
                "Architecture: x64\n  InstallerType: wix\n  InstallerSwitches:\n    Custom: ADDLOCAL=ALL",
                "Architecture: arm64",
            ],
        );
        let x64 = pick(&value, "x64", &Options::default()).unwrap();
        assert_eq!(
            (x64.start, x64.arguments.as_str()),
            (Start::Msi, "/quiet /norestart ADDLOCAL=ALL")
        );
        assert_eq!(x64.sha256, HASH.to_lowercase());
        let user = Options {
            user_scope: true,
            custom: "/L=1".into(),
            ..Options::default()
        };
        let own = pick(&value, "x64", &user).unwrap();
        assert_eq!((own.start, own.arguments.as_str()), (Start::Exe, "/S /L=1"));
        assert_eq!(
            pick(&value, "arm64", &Options::default()).unwrap().architecture,
            "arm64"
        );
        assert_eq!(pick(&value, "x86", &Options::default()).unwrap().architecture, "x86");
        let own = Options {
            replaced: "/Q".into(),
            ..Options::default()
        };
        assert_eq!(pick(&value, "x86", &own).unwrap().arguments, "/Q");
    }

    #[test]
    fn codes_and_needs_come_from_the_installer_or_the_top() {
        let value = manifest(
            "InstallerType: exe\nInstallerSwitches:\n  Silent: /s\nInstallerSuccessCodes:\n- 3\nExpectedReturnCodes:\n- InstallerReturnCode: 1638\n  ReturnResponse: alreadyInstalled\n- InstallerReturnCode: 5\n  ReturnResponse: rebootRequiredToFinish\n- InstallerReturnCode: 6\n  ReturnResponse: packageInUse\nDependencies:\n  PackageDependencies:\n  - PackageIdentifier: C.D\n    MinimumVersion: 1\n",
            &["Architecture: x64\n  UnsupportedOSArchitectures:\n  - arm64", "Architecture: x86"],
        );
        let x64 = pick(&value, "x64", &Options::default()).unwrap();
        assert_eq!(
            (x64.success, x64.restart, x64.needs),
            (vec![3, 1638], vec![5], vec!["C.D".to_string()])
        );
        assert_eq!(pick(&value, "arm64", &Options::default()).unwrap().architecture, "x86");
    }

    #[test]
    fn what_cannot_be_installed_says_why() {
        let zip = manifest("InstallerType: zip\n", &["Architecture: x64"]);
        assert!(pick(&zip, "x64", &Options::default()).unwrap_err().contains("'zip'"));
        let loud = manifest("InstallerType: exe\n", &["Architecture: x64"]);
        assert!(pick(&loud, "x64", &Options::default()).unwrap_err().contains("silent"));
        let user = manifest("InstallerType: msi\nScope: user\n", &["Architecture: x64"]);
        assert!(pick(&user, "x64", &Options::default())
            .unwrap_err()
            .contains("all users"));
        assert!(select(&user, "A.B", "1.1", "x64", &Options::default())
            .unwrap_err()
            .contains("not the one"));
        let arm = manifest("InstallerType: msi\n", &["Architecture: arm64"]);
        assert!(pick(&arm, "x64", &Options::default())
            .unwrap_err()
            .contains("no installer for x64"));
    }
}
