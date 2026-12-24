//! What a build has to do and whether this server can do it. No side effects, so that the page can tell before.

use std::path::PathBuf;

use rdt_share::boot::SecureBootCa;
use serde::{Deserialize, Serialize};

/// What an admin chose. Kept in `.rdt-state/boot.json` of the share.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub(crate) struct Settings {
    /// Folders of the share with drivers for WinPE.
    pub drivers: Vec<String>,
    /// Leave out what WinPE does not need.
    pub slim: bool,
    pub scratch: u32,
    /// `2011` or `2023`: what the ISO starts with.
    pub media_ca: String,
    pub iso: bool,
    /// "Press any key to boot from CD or DVD"
    pub prompt: bool,
    pub publish: bool,
}

pub(super) const SCRATCH: [u32; 5] = [32, 64, 128, 256, 512];

impl Default for Settings {
    fn default() -> Self {
        Settings {
            drivers: Vec::new(),
            slim: false,
            scratch: 128,
            media_ca: "2011".into(),
            iso: false,
            prompt: true,
            publish: true,
        }
    }
}

impl Settings {
    pub fn ca(&self) -> SecureBootCa {
        self.media_ca.parse().unwrap_or_default()
    }
}

/// What this server has.
#[derive(Debug, Clone, Default, PartialEq)]
pub(crate) struct Facts {
    pub windows: bool,
    pub elevated: bool,
    /// DISM of the ADK.
    pub adk: bool,
    /// The boot files of the Windows PE add-on.
    pub adk_media: bool,
    pub oscdimg: bool,
    /// The El Torito image of the chosen CA.
    pub efisys: bool,
    pub docker: bool,
    pub wimlib: bool,
    /// The base image exists already.
    pub base: bool,
    pub powershell: Option<PathBuf>,
    pub engine: bool,
    pub publish: Option<PathBuf>,
    /// The variable that names that folder for this share.
    pub publish_variable: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Step {
    Base,
    /// The image, with DISM.
    Dism,
    /// The image, with wimlib of this server.
    Wimlib,
    /// The image, with wimlib in a container.
    Docker,
    Stage,
    Iso,
    Publish,
}

impl Step {
    pub fn text(self) -> &'static str {
        match self {
            Step::Base => "Build WinPE with its packages",
            Step::Dism => "Add drivers and content with DISM",
            Step::Wimlib => "Add content with wimlib",
            Step::Docker => "Add content with wimlib in Docker",
            Step::Stage => "Prepare the boot files",
            Step::Iso => "Build the ISO",
            Step::Publish => "Publish for network boot",
        }
    }
}

const ADK: &str = "Install the Windows ADK (Deployment Tools) and its Windows PE add-on on this server, or set RDT_ADK_ROOT to its folder.";
const ELEVATED: &str =
    "Start the server from an elevated terminal, or as the system account with: rdt service install server <share>";

/// Why DISM cannot work here.
fn no_dism(facts: &Facts) -> Option<String> {
    if !facts.windows {
        return Some("DISM runs on Windows only.".into());
    }
    if !facts.adk {
        return Some(format!("The Windows ADK was not found. {ADK}"));
    }
    (!facts.elevated).then(|| format!("The server does not run as administrator, which DISM needs. {ELEVATED}"))
}

/// The steps of a build, or everything that is missing and what to do about it.
pub(crate) fn steps(facts: &Facts, settings: &Settings, new_base: bool) -> Result<Vec<Step>, Vec<String>> {
    let (mut steps, mut missing) = (Vec::new(), Vec::new());
    if !facts.engine {
        missing.push(
            "The share has no Engine folder. Run: rdt share update <share> --templates <template directory>".into(),
        );
    }
    if facts.powershell.is_none() {
        missing.push("PowerShell 7 for WinPE was not found. Install PowerShell 7 on this server, or unpack its win-x64 zip file and set RDT_BOOT_POWERSHELL to that folder.".into());
    }
    let dism = no_dism(facts);
    if new_base || !facts.base {
        steps.push(Step::Base);
        if let Some(why) = &dism {
            missing.push(format!(
                "WinPE with its packages must be built once with DISM. {why} Or build it on a Windows PC with rdt boot base <base.wim> and copy it to the folder of the boot images as base-x64.wim."
            ));
        }
    }
    match &dism {
        None => steps.push(Step::Dism),
        Some(why) if !settings.drivers.is_empty() => missing.push(format!("Drivers need DISM. {why}")),
        Some(_) if facts.wimlib => steps.push(Step::Wimlib),
        Some(_) if facts.docker => steps.push(Step::Docker),
        Some(why) => missing.push(format!(
            "Nothing here can put the content into the image. {why} Without administrator rights, start Docker with Linux containers{}.",
            if facts.windows { "" } else { " or install the package wimtools" }
        )),
    }
    steps.push(Step::Stage);
    if !facts.adk_media {
        missing.push(format!("The boot files of the Windows PE add-on were not found. {ADK}"));
    }
    if settings.iso {
        steps.push(Step::Iso);
        if !facts.windows || !facts.oscdimg {
            missing.push(format!(
                "An ISO needs oscdimg of the Windows ADK, which runs on Windows only. {ADK} Or turn the ISO off."
            ));
        } else if !facts.efisys {
            missing.push(format!(
                "This ADK has no ISO boot file for CA {}. Install a newer ADK (10.1.26100.2454 or later) or choose the other CA.",
                settings.ca().year()
            ));
        }
    }
    if settings.publish {
        steps.push(Step::Publish);
        if facts.publish.is_none() {
            missing.push(if facts.publish_variable == "RDT_PXE_ROOT" {
                "There is no folder to publish to. Set RDT_PXE_ROOT to the folder of rdt pxe serve, or RDT_SITES_BOOT for other sites, and restart the server. Or turn publishing off.".into()
            } else {
                format!("This share has no folder of its own to publish to, and that of the main share stays as it is. Set {} and restart the server, or turn publishing off.", facts.publish_variable)
            });
        }
    }
    if missing.is_empty() {
        Ok(steps)
    } else {
        Err(missing)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn windows() -> Facts {
        Facts {
            windows: true,
            elevated: true,
            adk: true,
            adk_media: true,
            oscdimg: true,
            efisys: true,
            base: true,
            powershell: Some("pwsh".into()),
            engine: true,
            publish: Some("pxe".into()),
            ..Facts::default()
        }
    }

    #[test]
    fn an_elevated_windows_server_does_everything_with_dism() {
        let settings = Settings {
            drivers: vec!["DriverPacks/Lenovo/21CB".into()],
            iso: true,
            ..Settings::default()
        };
        let all = [Step::Base, Step::Dism, Step::Stage, Step::Iso, Step::Publish];
        assert_eq!(steps(&windows(), &settings, true).unwrap(), all);
        assert_eq!(steps(&windows(), &settings, false).unwrap(), all[1..]);
        let first = Facts {
            base: false,
            ..windows()
        };
        assert_eq!(steps(&first, &settings, false).unwrap(), all);
    }

    #[test]
    fn without_elevation_docker_takes_over_but_not_for_drivers() {
        let facts = Facts {
            elevated: false,
            docker: true,
            ..windows()
        };
        let mut settings = Settings::default();
        assert_eq!(
            steps(&facts, &settings, false).unwrap(),
            [Step::Docker, Step::Stage, Step::Publish]
        );
        let missing = steps(&facts, &settings, true).unwrap_err();
        assert!(
            missing[0].contains("administrator") && missing[0].contains("rdt boot base"),
            "{missing:?}"
        );
        settings.drivers.push("x".into());
        assert!(steps(&facts, &settings, false).unwrap_err()[0].contains("Drivers need DISM"));
        settings.drivers.clear();
        let nothing = Facts { docker: false, ..facts };
        assert!(steps(&nothing, &settings, false).unwrap_err()[0].contains("Docker"));
    }

    #[test]
    fn everything_missing_is_said_at_once() {
        let settings = Settings {
            iso: true,
            ..Settings::default()
        };
        let nothing = Facts {
            publish_variable: "RDT_PXE_ROOT".into(),
            ..Facts::default()
        };
        let missing = steps(&nothing, &settings, false).unwrap_err();
        for word in [
            "Engine",
            "PowerShell 7",
            "DISM runs on Windows",
            "wimtools",
            "add-on",
            "oscdimg",
            "RDT_PXE_ROOT",
        ] {
            assert!(missing.iter().any(|text| text.contains(word)), "{word}: {missing:?}");
        }
        let linux = Facts {
            wimlib: true,
            base: true,
            adk_media: true,
            engine: true,
            powershell: Some("pwsh".into()),
            publish: Some("pxe".into()),
            ..Facts::default()
        };
        assert_eq!(
            steps(&linux, &Settings::default(), false).unwrap(),
            [Step::Wimlib, Step::Stage, Step::Publish]
        );
        let old = Facts {
            efisys: false,
            ..windows()
        };
        assert!(steps(&old, &settings, false).unwrap_err()[0].contains("newer ADK"));
    }
}
