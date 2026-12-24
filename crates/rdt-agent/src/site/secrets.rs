//! The default administrator password, kept for deployments while the master does not answer.
//!
//! `systemd-creds` encrypts it with the TPM chip where there is one, or else with a key only root of
//! this machine can read. Every other password stays in memory only.

use std::io::{self, Write};
use std::path::PathBuf;
use std::process::{Command, Stdio};

use crate::master::content::{ANSWER, BOOTSTRAP};
use crate::protocol::Secret;

const NAME: &str = "rdt-admin-password";

pub trait Seal: Send + Sync {
    fn seal(&self, plain: &[u8]) -> io::Result<Vec<u8>>;
    fn open(&self, sealed: &[u8]) -> io::Result<Vec<u8>>;
}

pub struct SystemdCreds;

impl SystemdCreds {
    fn run(arguments: &[&str], input: &[u8]) -> io::Result<Vec<u8>> {
        let mut child = Command::new("systemd-creds")
            .args(arguments)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .map_err(|e| io::Error::new(e.kind(), format!("systemd-creds: {e}")))?;
        child.stdin.take().expect("piped").write_all(input)?;
        let output = child.wait_with_output()?;
        if output.status.success() {
            Ok(output.stdout)
        } else {
            Err(io::Error::other(format!(
                "systemd-creds: {}",
                String::from_utf8_lossy(&output.stderr).trim()
            )))
        }
    }
}

impl Seal for SystemdCreds {
    fn seal(&self, plain: &[u8]) -> io::Result<Vec<u8>> {
        Self::run(
            &["encrypt", &format!("--name={NAME}"), "--with-key=auto", "-", "-"],
            plain,
        )
    }

    fn open(&self, sealed: &[u8]) -> io::Result<Vec<u8>> {
        Self::run(&["decrypt", &format!("--name={NAME}"), "-", "-"], sealed)
    }
}

pub struct Vault {
    file: PathBuf,
    seal: Box<dyn Seal>,
}

fn is_default_password(secret: &Secret) -> bool {
    secret.name.eq_ignore_ascii_case("AdminPassword")
        && !["machine:", BOOTSTRAP, ANSWER]
            .iter()
            .any(|kind| secret.section.starts_with(kind))
}

impl Vault {
    pub fn new(file: PathBuf, seal: Box<dyn Seal>) -> Self {
        Vault { file, seal }
    }

    /// Keep the administrator password among `secrets`, and nothing else.
    pub fn keep(&self, secrets: &[Secret]) -> io::Result<()> {
        let kept: Vec<&Secret> = secrets.iter().filter(|s| is_default_password(s)).collect();
        if kept.is_empty() {
            return self.forget();
        }
        let plain = serde_json::to_vec(&kept)?;
        rdt_share::mutation::write_atomic(&self.file, &self.seal.seal(&plain)?)?;
        crate::cert::restrict(&self.file)
    }

    /// Whether this machine can encrypt at all. Ask before fetching a password to keep.
    pub fn check(&self) -> io::Result<()> {
        self.seal.seal(b"check").map(drop)
    }

    pub fn forget(&self) -> io::Result<()> {
        match std::fs::remove_file(&self.file) {
            Err(error) if error.kind() != io::ErrorKind::NotFound => Err(error),
            _ => Ok(()),
        }
    }

    pub fn exists(&self) -> bool {
        self.file.is_file()
    }

    pub fn read(&self) -> io::Result<Vec<Secret>> {
        match std::fs::read(&self.file) {
            Ok(sealed) => serde_json::from_slice(&self.seal.open(&sealed)?).map_err(io::Error::other),
            Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(Vec::new()),
            Err(error) => Err(error),
        }
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    /// Not encryption: it only shows that the plain text goes through the sealer.
    pub(crate) struct Mirror;

    impl Seal for Mirror {
        fn seal(&self, plain: &[u8]) -> io::Result<Vec<u8>> {
            Ok(plain.iter().map(|b| !b).collect())
        }

        fn open(&self, sealed: &[u8]) -> io::Result<Vec<u8>> {
            self.seal(sealed)
        }
    }

    #[test]
    fn only_the_default_administrator_password_is_kept() {
        let dir = tempfile::tempdir().unwrap();
        let vault = Vault::new(dir.path().join("admin.cred"), Box::new(Mirror));
        let secret = |section: &str, name: &str| Secret {
            section: section.into(),
            name: name.into(),
            value: "Example-1".into(),
        };
        assert!(vault.read().unwrap().is_empty());
        vault
            .keep(&[
                secret("Default", "adminpassword"),
                secret("Default", "DomainAdminPassword"),
                secret("machine:{1}", "AdminPassword"),
            ])
            .unwrap();
        assert_eq!(vault.read().unwrap(), [secret("Default", "adminpassword")]);
        assert!(!String::from_utf8_lossy(&std::fs::read(dir.path().join("admin.cred")).unwrap()).contains("Example"));
        // The password was removed from the rules: the site must not go on with the old one.
        vault.keep(&[secret("Default", "DomainAdminPassword")]).unwrap();
        assert!(!vault.exists() && vault.read().unwrap().is_empty());
    }
}
