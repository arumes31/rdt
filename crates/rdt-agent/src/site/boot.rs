//! The boot files of the site: complete new versions beside the current one, then a switch.
//!
//! The boot image learns this agent's address and account here: the agent writes its own
//! `Bootstrap.ini` into its copy. The master does not need a boot image per site.

use std::io;
use std::path::{Path, PathBuf};
use std::process::Command;

use super::store::{link_file, Needed, PRIVATE};
use crate::util::sha256;

pub const SHARE_NAME: &str = "Deploy$";
const IN_IMAGE: &str = "/Deploy/Scripts/Bootstrap.ini";
/// What only this agent can know. The rest of `Bootstrap.ini` stays as the admin wrote it.
const OWN: [&str; 4] = ["deployroot", "userid", "userdomain", "userpassword"];

/// Puts a file into the first image of a WIM.
pub type Patch = dyn Fn(&Path, &Path) -> io::Result<()> + Send + Sync;

pub fn wimlib(image: &Path, bootstrap: &Path) -> io::Result<()> {
    let command = format!("add '{}' '{IN_IMAGE}'", bootstrap.display());
    let output = Command::new("wimlib-imagex")
        .env("WIMLIB_IMAGEX_IGNORE_CASE", "1")
        .arg("update")
        .arg(image)
        .arg("1")
        .arg(format!("--command={command}"))
        // Without it, the replaced file with the account of the main share would stay in the image.
        .arg("--rebuild")
        .output()
        .map_err(|e| io::Error::new(e.kind(), format!("wimlib-imagex (package wimtools): {e}")))?;
    if output.status.success() {
        Ok(())
    } else {
        Err(io::Error::other(format!(
            "wimlib-imagex: {}",
            String::from_utf8_lossy(&output.stderr).trim()
        )))
    }
}

/// `Bootstrap.ini` of the master with this agent as the server.
pub fn bootstrap(original: &str, address: &str, user: &str, password: &str) -> String {
    let mut out = String::new();
    let mut section = String::new();
    let mut found = false;
    let own = format!(
        "DeployRoot=\\\\{address}\\{SHARE_NAME}\r\nUserID={user}\r\nUserDomain={address}\r\nUserPassword={password}\r\n"
    );
    let mut priority = false;
    for line in original.lines() {
        let line = line.trim_end();
        if let Some(name) = line.trim().strip_prefix('[').and_then(|l| l.strip_suffix(']')) {
            section = name.trim().to_ascii_lowercase();
            out.push_str(line);
            out.push_str("\r\n");
            if section == "default" && !found {
                out.push_str(&own);
                found = true;
            }
            continue;
        }
        let name = line.split_once('=').map(|(name, _)| name.trim().to_ascii_lowercase());
        if name.as_deref().is_some_and(|n| OWN.contains(&n)) {
            continue;
        }
        if section == "settings" && name.as_deref() == Some("priority") {
            priority = true;
            let listed = line
                .split_once('=')
                .is_some_and(|(_, v)| v.split(',').any(|p| p.trim().eq_ignore_ascii_case("default")));
            if !listed {
                out.push_str(&format!("{line},Default\r\n"));
                continue;
            }
        }
        out.push_str(line);
        out.push_str("\r\n");
    }
    if !found {
        out.push_str(&format!("[Default]\r\n{own}"));
    }
    if priority {
        out
    } else {
        // The engine merges sections of the same name.
        format!("[Settings]\r\nPriority=Default\r\n{out}")
    }
}

/// The folder TFTP serves. Its name stays, so that the running server follows the switch.
pub fn folder(state: &Path) -> PathBuf {
    state.join(PRIVATE).join("boot")
}

/// Changes whenever the boot files or the account in them change.
pub fn version(files: &[Needed], bootstrap: &str) -> String {
    let list: String = files
        .iter()
        .map(|f| format!("{}={}\n", f.path.to_lowercase(), f.hash))
        .collect();
    sha256(format!("{list}{bootstrap}").as_bytes())
}

pub fn is_image(path: &str) -> bool {
    path.to_lowercase().ends_with(".wim")
}

/// Build the new version from `files` and switch to it. Running transfers keep the old files open.
pub fn activate(
    state: &Path,
    files: &[Needed],
    object: &dyn Fn(&str) -> PathBuf,
    bootstrap: &str,
    patch: &Patch,
) -> io::Result<()> {
    let current = folder(state);
    let next = current.with_file_name("boot-next");
    let previous = current.with_file_name("boot-previous");
    if next.exists() {
        std::fs::remove_dir_all(&next)?;
    }
    std::fs::create_dir_all(&next)?;
    let settings = current.with_file_name("Bootstrap.ini");
    let mut images = 0;
    for file in files {
        // The TFTP server looks up lower-case names only.
        let target = crate::util::under(&next, &file.path.to_lowercase())?;
        if is_image(&file.path) {
            std::fs::create_dir_all(target.parent().expect("a file has a folder"))?;
            // The original is deleted once it was used. A new address goes into the copy made from it.
            let original = object(&file.hash);
            let source = if original.is_file() {
                original
            } else {
                crate::util::under(&current, &file.path.to_lowercase())?
            };
            std::fs::copy(source, &target)?;
            rdt_share::mutation::write_atomic(&settings, bootstrap.as_bytes())?;
            crate::cert::restrict(&settings)?;
            let patched = patch(&target, &settings);
            std::fs::remove_file(&settings)?;
            patched?;
            images += 1;
        } else {
            link_file(&object(&file.hash), &target)?;
        }
    }
    if images == 0 {
        return Err(io::Error::other(
            "the master offers no boot image: set RDT_SITES_BOOT there",
        ));
    }
    if current.exists() {
        if previous.exists() {
            std::fs::remove_dir_all(&previous)?;
        }
        std::fs::rename(&current, &previous)?;
    }
    if let Err(error) = std::fs::rename(&next, &current) {
        // Better the old files than none.
        let _ = std::fs::rename(&previous, &current);
        return Err(error);
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_boot_image_learns_its_agent_and_keeps_the_rest() {
        let original = "[Settings]\r\nPriority=Model\r\n[Model]\r\nDeployRoot=\\\\main\\Deploy$\r\n[Default]\r\nDeployRoot=\\\\main\\Deploy$\r\nUserID=main\r\nUserPassword=\r\nKeyboardLocalePE=0407:00000407\r\n";
        let password = crate::util::random_hex(4);
        let text = bootstrap(original, "10.20.0.2", "rdt-site", &password);
        assert_eq!(
            text.replace(&password, "SECRET"),
            "[Settings]\r\nPriority=Model,Default\r\n[Model]\r\n[Default]\r\nDeployRoot=\\\\10.20.0.2\\Deploy$\r\nUserID=rdt-site\r\nUserDomain=10.20.0.2\r\nUserPassword=SECRET\r\nKeyboardLocalePE=0407:00000407\r\n"
        );
        let empty = bootstrap("", "10.20.0.2", "u", &password);
        assert!(empty.starts_with("[Settings]\r\nPriority=Default\r\n[Default]\r\nDeployRoot="));
    }

    #[test]
    fn a_new_version_replaces_the_old_one_only_when_it_is_complete() {
        let dir = tempfile::tempdir().unwrap();
        let state = dir.path();
        std::fs::create_dir_all(state.join(PRIVATE)).unwrap();
        let object = |hash: &str| dir.path().join(hash);
        let needed = |path: &str, hash: &str| Needed {
            path: path.into(),
            size: 1,
            hash: hash.into(),
            present: true,
        };
        for (hash, content) in [("a", "manager"), ("b", "image 1"), ("c", "image 2")] {
            std::fs::write(object(hash), content).unwrap();
        }
        let patch = |image: &Path, settings: &Path| -> io::Result<()> {
            let text = format!(
                "{}+{}",
                std::fs::read_to_string(image)?,
                std::fs::read_to_string(settings)?
            );
            std::fs::write(image, text)
        };
        let first = [needed("bootmgfw.efi", "a"), needed("Sources/Boot.wim", "b")];
        activate(state, &first, &object, "ini", &patch).unwrap();
        let image = folder(state).join("sources/boot.wim");
        assert_eq!(std::fs::read_to_string(&image).unwrap(), "image 1+ini");
        assert_eq!(std::fs::read_to_string(object("b")).unwrap(), "image 1");

        let second = [needed("bootmgfw.efi", "a"), needed("sources/boot.wim", "c")];
        assert_ne!(version(&first, "ini"), version(&second, "ini"));
        assert_ne!(version(&first, "ini"), version(&first, "ini 2"));
        let broken = |_: &Path, _: &Path| Err(io::Error::other("no tool"));
        assert!(activate(state, &second, &object, "ini", &broken).is_err());
        assert_eq!(std::fs::read_to_string(&image).unwrap(), "image 1+ini");
        // The file with the password does not stay beside the image.
        assert!(!state.join(PRIVATE).join("Bootstrap.ini").exists());

        activate(state, &second, &object, "ini", &patch).unwrap();
        assert_eq!(std::fs::read_to_string(&image).unwrap(), "image 2+ini");
        let previous = state.join(PRIVATE).join("boot-previous/sources/boot.wim");
        assert_eq!(std::fs::read_to_string(previous).unwrap(), "image 1+ini");
        assert!(activate(state, &first[..1], &object, "ini", &patch).is_err());
        // The original is gone. A new address still finds its way into the image.
        std::fs::remove_file(object("c")).unwrap();
        activate(state, &second, &object, "new", &patch).unwrap();
        assert_eq!(std::fs::read_to_string(&image).unwrap(), "image 2+ini+new");
    }
}
