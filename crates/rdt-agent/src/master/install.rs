//! Installing a new agent with one command: a script made for one code, and the program it installs.

use std::io;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use super::Options;
use crate::cert::Identity;
use crate::site::config::parse_range;

pub const MACHINES: [&str; 2] = ["x64", "arm64"];
/// The image of the project's main branch, which carries the program for both kinds of machines.
pub const IMAGE: &str = "ghcr.io/arumes31/rdt:edge";
const SCRIPT: &str = include_str!("install.sh");

/// What the admin chose for the new agent.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct Install {
    /// `on`, `proxy` or `off`. Empty means `on`.
    pub dhcp: String,
    /// Such as `10.20.0.100-10.20.0.199`.
    pub range: String,
    /// The network card that serves the PCs. Empty: the one with the default route.
    pub interface: String,
}

impl Install {
    /// Everything here ends up in a script that root runs.
    pub fn check(&self) -> io::Result<()> {
        let wrong = |text: &str| Err(io::Error::new(io::ErrorKind::InvalidInput, text.to_string()));
        if !["", "on", "proxy", "off"].contains(&self.dhcp.as_str()) {
            return wrong("DHCP is on, proxy or off");
        }
        if !self.range.is_empty() {
            parse_range(&self.range)?;
        }
        let valid = |b: u8| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'.' | b'-');
        if self.interface.len() > 15 || self.interface.starts_with('-') || !self.interface.bytes().all(valid) {
            return wrong("this is not the name of a network interface");
        }
        Ok(())
    }

    /// The choices as options of `rdt agent join`.
    pub fn options(&self) -> io::Result<String> {
        self.check()?;
        let mut words = Vec::new();
        if !self.dhcp.is_empty() {
            words.push(format!("--dhcp {}", self.dhcp));
        }
        if !self.range.is_empty() {
            let (from, to) = parse_range(&self.range)?;
            words.push(format!("--dhcp-range {from}-{to}"));
        }
        if !self.interface.is_empty() {
            words.push(format!("--interface {}", self.interface));
        }
        Ok(words.join(" "))
    }
}

pub fn command(address: &str, pin: &str, secret: &str) -> String {
    format!("curl -fsSk --pinnedpubkey '{pin}' https://{address}/install/{secret} | sudo bash")
}

pub fn program(folder: &Path, machine: &str) -> Option<PathBuf> {
    let named = folder.join(format!("rdt-linux-{machine}"));
    if named.is_file() {
        return Some(named);
    }
    // A master on Linux has the program for its own kind of machine.
    let own =
        (cfg!(target_arch = "x86_64") && machine == "x64") || (cfg!(target_arch = "aarch64") && machine == "arm64");
    std::env::current_exe()
        .ok()
        .filter(|path| cfg!(target_os = "linux") && own && path.is_file())
}

pub fn script(options: &Options, identity: &Identity, secret: &str, install: &Install) -> io::Result<String> {
    // Between single quotes in the script.
    let plain = |text: &str| -> io::Result<String> {
        let valid =
            |b: u8| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'-' | b'_' | b':' | b'/' | b'@' | b'=' | b'+');
        if text.is_empty() || !text.bytes().all(valid) {
            return Err(io::Error::other(format!("'{text}' cannot be used in the script")));
        }
        Ok(text.to_string())
    };
    Ok(SCRIPT
        .replace("@MASTER@", &plain(&options.address)?)
        .replace("@PIN@", &plain(&identity.curl_pin()?)?)
        .replace("@SECRET@", &plain(secret)?)
        .replace("@CODE@", &format!("{}-{}", identity.fingerprint(), plain(secret)?))
        .replace("@IMAGE@", &plain(&options.image)?)
        .replace("@OPTIONS@", &install.options()?))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn options(address: &str) -> Options {
        Options {
            share: "share".into(),
            state: "state".into(),
            passwords: "passwords".into(),
            boot: None,
            programs: "none".into(),
            image: IMAGE.into(),
            address: address.into(),
            screens: Default::default(),
            aliases: Vec::new(),
        }
    }

    #[test]
    fn the_script_carries_the_choices_and_nothing_harmful() {
        let identity = Identity::generate("rdt-master").unwrap();
        let install = Install {
            dhcp: "on".into(),
            range: "10.20.0.100 - 10.20.0.199".into(),
            interface: "eth0".into(),
        };
        let text = script(&options("rdt.example.com:8443"), &identity, "abc123", &install).unwrap();
        assert!(text.contains("master='rdt.example.com:8443'\n"));
        assert!(text.contains(&format!("code='{}-abc123'\n", identity.fingerprint())));
        assert!(text.contains("join_options=(--dhcp on --dhcp-range 10.20.0.100-10.20.0.199 --interface eth0)\n"));
        assert!(["=@", "'@", "(@"].iter().all(|mark| !text.contains(mark)));
        assert!(text.starts_with("#!/usr/bin/env bash\n") && !text.contains('\r'));
        assert!(script(&options("a'; reboot; '"), &identity, "abc", &install).is_err());

        for (dhcp, range, interface) in [
            ("maybe", "", ""),
            ("", "$(reboot)", ""),
            ("", "", "eth0; reboot"),
            ("", "", "--force"),
            ("", "", "a name that is far too long"),
        ] {
            let install = Install {
                dhcp: dhcp.into(),
                range: range.into(),
                interface: interface.into(),
            };
            assert!(install.check().is_err(), "{install:?}");
        }
    }

    #[test]
    fn a_program_in_the_folder_is_offered() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("rdt-linux-arm64"), "x").unwrap();
        assert!(program(dir.path(), "arm64").is_some());
        assert!(cfg!(target_os = "linux") || program(dir.path(), "x64").is_none());
        let command = command("rdt.example.com:8443", "sha256//abc=", "s1");
        assert_eq!(
            command,
            "curl -fsSk --pinnedpubkey 'sha256//abc=' https://rdt.example.com:8443/install/s1 | sudo bash"
        );
    }
}
