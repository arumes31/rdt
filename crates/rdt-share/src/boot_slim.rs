//! A smaller boot image: every PC loads all of it over the network before anything happens.
//!
//! Left out is only what WinPE cannot use: the languages and the WPF part of PowerShell (RDT draws with Windows
//! Forms), tools for other processors, installers for the new Windows, and drivers that have nothing to do with
//! reaching the network and the disk.

use std::collections::BTreeMap;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};

use crate::boot::{Adk, Invocation};
use crate::settings::Platform;

/// Device classes WinPE needs: network, storage, and what a keyboard hangs on.
pub const DRIVER_CLASSES: [&str; 7] = ["net", "scsiadapter", "hdc", "usb", "hidclass", "keyboard", "mouse"];
const MAX_INF: u64 = 8 * 1024 * 1024;
/// A command line has a limited length.
const DRIVERS_PER_CALL: usize = 40;

/// WPF, which nothing in the engine loads. PowerShell starts without it, checked with version 7.
fn is_wpf(name: &str) -> bool {
    const NAMES: [&str; 14] = [
        "presentationcore.dll",
        "presentationframework.dll",
        "presentationui.dll",
        "presentationnative_cor3.dll",
        "reachframework.dll",
        "system.windows.controls.ribbon.dll",
        "wpfgfx_cor3.dll",
        "d3dcompiler_47_cor3.dll",
        "penimc_cor3.dll",
        "windowsformsintegration.dll",
        "system.printing.dll",
        "directwriteforwarder.dll",
        "system.speech.dll",
        "microsoft.powershell.graphicalhost.dll",
    ];
    let name = name.to_ascii_lowercase();
    NAMES.contains(&name.as_str())
        || (name.ends_with(".dll") && (name.starts_with("presentationframework.") || name.starts_with("uiautomation")))
}

/// Only translated texts: `de\*.resources.dll`.
fn is_language(folder: &Path) -> io::Result<bool> {
    let mut any = false;
    for entry in fs::read_dir(folder)? {
        let name = entry?.file_name().to_string_lossy().to_ascii_lowercase();
        if !name.ends_with(".resources.dll") {
            return Ok(false);
        }
        any = true;
    }
    Ok(any)
}

fn names(folder: &Path) -> io::Result<Vec<(String, PathBuf, bool)>> {
    let entries = match fs::read_dir(folder) {
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(Vec::new()),
        entries => entries?,
    };
    entries
        .map(|entry| {
            let entry = entry?;
            let name = entry.file_name().to_string_lossy().to_ascii_lowercase();
            Ok((name, entry.path(), entry.file_type()?.is_dir()))
        })
        .collect()
}

/// Remove what WinPE does not need from the content that was just copied into `image`.
pub fn trim(image: &Path, platform: Platform) -> io::Result<()> {
    let deploy = image.join("Deploy");
    for (name, path, folder) in names(&deploy.join("PowerShell"))? {
        if folder && (matches!(name.as_str(), "assets" | "preview") || is_language(&path)?) {
            fs::remove_dir_all(path)?;
        } else if !folder && is_wpf(&name) {
            crate::share::make_writable(&path)?;
            fs::remove_file(path)?;
        }
    }
    let own: &[&str] = match platform {
        Platform::X64 => &["x64", "amd64"],
        Platform::X86 => &["x86"],
    };
    for (name, path, folder) in names(&deploy.join("Tools"))? {
        let foreign = matches!(name.as_str(), "x86" | "x64" | "amd64" | "arm64") && !own.contains(&name.as_str());
        if folder && (foreign || name == "vendorupdate") {
            fs::remove_dir_all(path)?;
        } else if folder && own.contains(&name.as_str()) {
            // The user state tools run from the share.
            for (name, path, folder) in names(&path)? {
                if folder && name.starts_with("usmt") {
                    fs::remove_dir_all(path)?;
                }
            }
        }
    }
    Ok(())
}

/// The device class of a driver, lower-case, and whether it has a part for `platform`.
fn class_of(text: &str, platform: Platform) -> Option<(String, bool)> {
    let mut version = false;
    let mut class = None;
    for line in text.lines() {
        let line = line.split(';').next().unwrap_or_default().trim();
        if line.starts_with('[') {
            version = line.eq_ignore_ascii_case("[version]");
        } else if version {
            if let Some((name, value)) = line.split_once('=') {
                if name.trim().eq_ignore_ascii_case("class") {
                    class = Some(value.trim().trim_matches('"').to_ascii_lowercase());
                }
            }
        }
    }
    let text = text.to_ascii_lowercase();
    let fits = match platform {
        Platform::X64 => text.contains("ntamd64"),
        Platform::X86 => text.contains("ntx86") || !text.contains("ntamd64"),
    };
    class.map(|class| (class, fits))
}

/// Drivers for a boot image and how many of each class stay out.
#[derive(Debug, Default, PartialEq, Eq)]
pub struct Drivers {
    pub infs: Vec<PathBuf>,
    pub skipped: BTreeMap<String, usize>,
}

/// The drivers below `folders` that WinPE needs.
pub fn drivers(folders: &[PathBuf], platform: Platform) -> io::Result<Drivers> {
    let mut found = Drivers::default();
    let mut open: Vec<PathBuf> = folders.to_vec();
    while let Some(folder) = open.pop() {
        for entry in
            fs::read_dir(&folder).map_err(|e| io::Error::new(e.kind(), format!("{}: {e}", folder.display())))?
        {
            let entry = entry?;
            let (path, meta) = (entry.path(), entry.metadata()?);
            if crate::mutation::is_link(&meta) {
                continue;
            }
            if meta.is_dir() {
                open.push(path);
            } else if path.extension().is_some_and(|ext| ext.eq_ignore_ascii_case("inf")) && meta.len() <= MAX_INF {
                let bytes = fs::read(&path)?;
                let text = crate::settings::decode_text(bytes.clone())
                    .unwrap_or_else(|_| String::from_utf8_lossy(&bytes).into_owned());
                match class_of(&text, platform) {
                    // Without a class it is no device driver, such as autorun.inf.
                    None => {}
                    Some((class, true)) if DRIVER_CLASSES.contains(&class.as_str()) => found.infs.push(path),
                    Some((_, false)) => *found.skipped.entry("other processor".into()).or_default() += 1,
                    Some((class, _)) => *found.skipped.entry(class).or_default() += 1,
                }
            }
        }
    }
    found.infs.sort();
    Ok(found)
}

/// The DISM calls that add single drivers to the mounted image.
pub fn driver_steps(adk: &Adk, mount: &Path, infs: &[PathBuf]) -> Vec<Invocation> {
    infs.chunks(DRIVERS_PER_CALL)
        .map(|part| {
            let mut args = vec![format!("/Image:{}", mount.display()), "/Add-Driver".into()];
            args.extend(part.iter().map(|inf| format!("/Driver:{}", inf.display())));
            Invocation {
                program: adk.dism(),
                args,
            }
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn write(root: &Path, files: &[&str]) {
        for file in files {
            let path = root.join(file);
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            fs::write(path, "x").unwrap();
        }
    }

    #[test]
    fn only_what_winpe_cannot_use_goes() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        let kept = [
            "Deploy/PowerShell/pwsh.exe",
            "Deploy/PowerShell/System.Windows.Forms.dll",
            "Deploy/PowerShell/WindowsBase.dll",
            "Deploy/PowerShell/en-US/default.help.txt",
            "Deploy/PowerShell/ref/System.Runtime.dll",
            "Deploy/PowerShell/Modules/A/A.psd1",
            "Deploy/Tools/x64/BDDRUN.exe",
            "Deploy/Tools/Own/tool.exe",
            "Deploy/Engine/Rdt.psm1",
        ];
        let gone = [
            "Deploy/PowerShell/de/System.Windows.Forms.resources.dll",
            "Deploy/PowerShell/zh-Hans/A.resources.dll",
            "Deploy/PowerShell/PresentationCore.dll",
            "Deploy/PowerShell/PresentationFramework.Aero2.dll",
            "Deploy/PowerShell/UIAutomationClient.dll",
            "Deploy/PowerShell/assets/a.ico",
            "Deploy/Tools/x86/BDDRUN.exe",
            "Deploy/Tools/arm64/a.exe",
            "Deploy/Tools/x64/USMT5/scanstate.exe",
            "Deploy/Tools/VendorUpdate/Dell/installer.msi",
        ];
        write(root, &kept);
        write(root, &gone);
        trim(root, Platform::X64).unwrap();
        for file in kept {
            assert!(root.join(file).is_file(), "{file}");
        }
        for file in gone {
            assert!(!root.join(file).exists(), "{file}");
        }
        // An image without PowerShell and tools has nothing to trim.
        trim(&root.join("empty"), Platform::X64).unwrap();
    }

    #[test]
    fn drivers_are_picked_by_class_and_processor() {
        let dir = tempfile::tempdir().unwrap();
        let inf = |name: &str, class: &str, model: &str| {
            let text = format!("; {name}\r\n[Version]\r\nSignature=\"$WINDOWS NT$\"\r\nClass = {class} ; note\r\n[Manufacturer]\r\n%X%=X,{model}\r\n");
            let path = dir.path().join(name);
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            fs::write(&path, text).unwrap();
            path
        };
        let net = inf("a/net.inf", "Net", "NTamd64.10.0");
        let disk = inf("b/c/disk.INF", "\"SCSIAdapter\"", "NTamd64");
        inf("display/gpu.inf", "Display", "NTamd64");
        inf("old/net.inf", "Net", "NTx86");
        fs::write(dir.path().join("autorun.inf"), "[autorun]\r\nopen=setup.exe").unwrap();
        let found = drivers(&[dir.path().to_path_buf()], Platform::X64).unwrap();
        assert_eq!(found.infs, [net, disk]);
        assert_eq!(
            found.skipped,
            BTreeMap::from([("display".into(), 1), ("other processor".into(), 1)])
        );
        assert!(drivers(&[dir.path().join("missing")], Platform::X64).is_err());

        let adk = Adk::from_root(Path::new("adk"), Platform::X64);
        let many: Vec<PathBuf> = (0..45).map(|i| PathBuf::from(format!("{i}.inf"))).collect();
        let steps = driver_steps(&adk, Path::new("mount"), &many);
        assert_eq!(steps.iter().map(|s| s.args.len() - 2).collect::<Vec<_>>(), [40, 5]);
        assert!(!steps[0].args.contains(&"/Recurse".to_string()));
    }
}
