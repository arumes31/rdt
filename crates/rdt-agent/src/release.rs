//! Signatures of programs. The project's release key signs what a release contains, and an agent
//! checks that before it replaces itself: whoever controls the master can then offer nothing else.

use std::io;
use std::path::{Path, PathBuf};

use ring::rand::SystemRandom;
use ring::signature::{Ed25519KeyPair, KeyPair, UnparsedPublicKey, ED25519};
use serde::{Deserialize, Serialize};

use crate::util::{hex, is_hash, unhex};

const KEYS: &str = include_str!("../release-keys.txt");
/// The program of an agent, before the kind of machine.
pub const PREFIX: &str = "rdt-linux-";
/// The signature lies beside the program, under its name with this at the end.
pub const SIGNATURE: &str = ".sig";

/// What the key signs: not only the bytes, but also which version they are and for which machine.
/// An old version cannot pass for a new one.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Signature {
    pub version: String,
    /// `x64` or `arm64`.
    pub machine: String,
    pub sha256: String,
    /// Ed25519, as hex.
    pub signature: String,
}

fn statement(version: &str, machine: &str, sha256: &str) -> String {
    format!("rdt program\nversion {version}\nmachine {machine}\nsha256 {sha256}\n")
}

/// The keys this program trusts. More than one while the project changes to a new key.
pub fn keys() -> Vec<Vec<u8>> {
    parse_keys(KEYS)
}

fn parse_keys(text: &str) -> Vec<Vec<u8>> {
    text.lines()
        .map(str::trim)
        .filter(|line| !line.is_empty() && !line.starts_with('#'))
        .filter_map(unhex)
        .filter(|key| key.len() == 32)
        .collect()
}

/// The kind of this machine, empty for one that has no agent.
pub fn machine() -> &'static str {
    match std::env::consts::ARCH {
        "x86_64" => "x64",
        "aarch64" => "arm64",
        _ => "",
    }
}

/// `1.2.3` as numbers. Anything else is no version of a release.
pub fn version(text: &str) -> Option<[u32; 3]> {
    let mut parts = text.split('.').map(|part| {
        let digits = !part.is_empty() && part.bytes().all(|b| b.is_ascii_digit());
        digits.then(|| part.parse().ok()).flatten()
    });
    let found = [parts.next()??, parts.next()??, parts.next()??];
    parts.next().is_none().then_some(found)
}

fn invalid(message: impl Into<String>) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidInput, message.into())
}

/// A new pair: the private half for a safe place, the public half for `release-keys.txt`.
pub fn new_pair() -> io::Result<(String, String)> {
    let private =
        Ed25519KeyPair::generate_pkcs8(&SystemRandom::new()).map_err(|_| io::Error::other("cannot create a key"))?;
    let pair = pair(&hex(private.as_ref()))?;
    Ok((hex(private.as_ref()), hex(pair.public_key().as_ref())))
}

fn pair(private: &str) -> io::Result<Ed25519KeyPair> {
    unhex(private.trim())
        .and_then(|bytes| Ed25519KeyPair::from_pkcs8(&bytes).ok())
        .ok_or_else(|| invalid("this is not a private key of `rdt program key`"))
}

/// Sign a program that is named as an agent's program, such as `rdt-linux-x64`.
pub fn sign(program: &Path, private: &str, release: &str) -> io::Result<Signature> {
    let pair = pair(private)?;
    let name = program.file_name().unwrap_or_default().to_string_lossy().into_owned();
    let machine = name
        .strip_prefix(PREFIX)
        .filter(|machine| crate::master::install::MACHINES.contains(machine))
        .ok_or_else(|| invalid(format!("{name}: name the program rdt-linux-x64 or rdt-linux-arm64")))?;
    let release = release.trim().trim_start_matches('v');
    if version(release).is_none() {
        return Err(invalid(format!("'{release}' is not a version such as 1.2.3")));
    }
    let (_, sha256) = crate::util::hash_file(program)?;
    let signature = pair.sign(statement(release, machine, &sha256).as_bytes());
    Ok(Signature {
        version: release.into(),
        machine: machine.into(),
        signature: hex(signature.as_ref()),
        sha256,
    })
}

fn beside(program: &Path) -> PathBuf {
    let mut path = program.as_os_str().to_owned();
    path.push(SIGNATURE);
    path.into()
}

/// Put the signature beside its program. Returns the file.
pub fn write(program: &Path, signature: &Signature) -> io::Result<PathBuf> {
    let path = beside(program);
    rdt_share::mutation::write_atomic(&path, &serde_json::to_vec_pretty(signature)?)?;
    Ok(path)
}

/// The signature beside a program. `None` when there is none.
pub fn read(program: &Path) -> io::Result<Option<Signature>> {
    let path = beside(program);
    match std::fs::read(&path) {
        Ok(bytes) => serde_json::from_slice(&bytes)
            .map(Some)
            .map_err(|error| invalid(format!("{}: {error}", path.display()))),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(error) => Err(error),
    }
}

impl Signature {
    /// Whether one of `keys` signed exactly this program for this kind of machine.
    pub fn check(&self, keys: &[Vec<u8>], machine: &str, sha256: &str) -> Result<(), String> {
        if keys.is_empty() {
            return Err("this rdt program knows no release key, so it cannot check signatures".into());
        }
        if self.machine != machine || self.sha256 != sha256 || !is_hash(sha256) || version(&self.version).is_none() {
            return Err("the signature belongs to another program".into());
        }
        let text = statement(&self.version, &self.machine, &self.sha256);
        let signature = unhex(&self.signature).unwrap_or_default();
        let fits = |key: &Vec<u8>| {
            UnparsedPublicKey::new(&ED25519, key)
                .verify(text.as_bytes(), &signature)
                .is_ok()
        };
        if keys.iter().any(fits) {
            Ok(())
        } else {
            Err("the program is not signed with the release key of the project".into())
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_the_key_the_machine_and_the_bytes_that_were_signed_fit() {
        let dir = tempfile::tempdir().unwrap();
        let program = dir.path().join("rdt-linux-x64");
        std::fs::write(&program, b"program").unwrap();
        let (private, public) = new_pair().unwrap();
        let keys = parse_keys(&format!("# key\n\n{public}\nnonsense\n"));
        assert_eq!(keys.len(), 1);
        let good = sign(&program, &private, "v1.2.3").unwrap();
        assert_eq!((good.version.as_str(), good.machine.as_str()), ("1.2.3", "x64"));
        assert_eq!(good.check(&keys, "x64", &good.sha256), Ok(()));

        let (_, other) = new_pair().unwrap();
        assert!(good.check(&parse_keys(&other), "x64", &good.sha256).is_err());
        assert!(good.check(&[], "x64", &good.sha256).is_err());
        assert!(good.check(&keys, "arm64", &good.sha256).is_err());
        assert!(good.check(&keys, "x64", &crate::util::sha256(b"other")).is_err());
        // An old program does not become a new one by renaming.
        let newer = Signature {
            version: "9.0.0".into(),
            ..good.clone()
        };
        assert!(newer.check(&keys, "x64", &good.sha256).is_err());

        assert!(read(&program).unwrap().is_none());
        let beside = dir.path().join("rdt-linux-x64.sig");
        assert_eq!(write(&program, &good).unwrap(), beside);
        assert_eq!(read(&program).unwrap(), Some(good));
        std::fs::write(&beside, "x").unwrap();
        assert!(read(&program).is_err());

        assert!(sign(&program, "00", "1.2.3").is_err() && sign(&program, &private, "edge").is_err());
        let odd = dir.path().join("rdt.exe");
        std::fs::write(&odd, b"x").unwrap();
        assert!(sign(&odd, &private, "1.2.3").is_err());
    }

    #[test]
    fn versions_compare_as_numbers() {
        assert!(version("0.10.0") > version("0.9.9"));
        for bad in ["", "1", "1.2", "1.2.3.4", "1.2.x", "v1.2.3", "1.2.+3"] {
            assert_eq!(version(bad), None, "{bad}");
        }
        // Every line of the shipped file is a comment or a key.
        let lines = KEYS.lines().filter(|l| !l.trim().is_empty() && !l.starts_with('#'));
        assert_eq!(lines.count(), keys().len());
    }
}
