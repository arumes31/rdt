//! The programs this server has for its agents: for new ones, and as updates.

use std::collections::HashMap;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, PoisonError};
use std::time::SystemTime;

use serde::Serialize;

use super::install::{program, MACHINES};
use crate::protocol::{ProgramOffer, Updates};
use crate::release;
use crate::util::hash_file;

type Known = (SystemTime, u64, String);

#[derive(Default)]
pub struct Programs(Mutex<HashMap<PathBuf, Known>>);

/// For the page "Sites".
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ProgramState {
    pub machine: String,
    pub hash: String,
    /// Known for a signed program only.
    pub version: String,
    pub signed: bool,
    /// Why it does not count as signed.
    pub problem: String,
}

impl Programs {
    /// The hash, worked out again only when the file changed.
    fn hash(&self, path: &Path) -> io::Result<(u64, String)> {
        let meta = std::fs::metadata(path)?;
        let (time, size) = (meta.modified()?, meta.len());
        let mut known = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        if let Some((_, _, hash)) = known.get(path).filter(|(t, s, _)| (*t, *s) == (time, size)) {
            return Ok((size, hash.clone()));
        }
        let (size, hash) = hash_file(path)?;
        known.insert(path.to_path_buf(), (time, size, hash.clone()));
        Ok((size, hash))
    }

    fn find(&self, folder: &Path, machine: &str) -> io::Result<Option<(PathBuf, ProgramOffer)>> {
        // The name comes from the agent.
        let Some(path) = MACHINES
            .into_iter()
            .find(|m| *m == machine)
            .and_then(|m| program(folder, m))
        else {
            return Ok(None);
        };
        let (size, hash) = self.hash(&path)?;
        let named = folder.join(format!("{}{machine}", release::PREFIX));
        let signature = release::read(&named)?.filter(|s| s.sha256 == hash);
        Ok(Some((path, ProgramOffer { size, hash, signature })))
    }

    /// What an agent of this kind may take over.
    pub fn offer(&self, folder: &Path, machine: &str, updates: Updates) -> io::Result<Option<ProgramOffer>> {
        if updates == Updates::Off {
            return Ok(None);
        }
        let found = self.find(folder, machine)?.map(|(_, offer)| offer);
        Ok(found.filter(|offer| updates == Updates::Any || offer.signature.is_some()))
    }

    /// The file an agent asked for by its hash.
    pub fn open(&self, folder: &Path, machine: &str, hash: &str) -> io::Result<Option<(std::fs::File, u64)>> {
        let Some((path, offer)) = self.find(folder, machine)?.filter(|(_, o)| o.hash == hash) else {
            return Ok(None);
        };
        Ok(Some((std::fs::File::open(path)?, offer.size)))
    }

    pub fn list(&self, folder: &Path) -> Vec<ProgramState> {
        let keys = release::keys();
        let state = |machine: &'static str| {
            let found = match self.find(folder, machine) {
                Ok(found) => found?.1,
                Err(error) => {
                    return Some(ProgramState {
                        machine: machine.into(),
                        problem: error.to_string(),
                        ..ProgramState::default()
                    })
                }
            };
            let checked = match &found.signature {
                Some(signature) => signature.check(&keys, machine, &found.hash),
                None => Err(format!(
                    "there is no {}{machine}{} that fits it",
                    release::PREFIX,
                    release::SIGNATURE
                )),
            };
            Some(ProgramState {
                machine: machine.into(),
                version: found
                    .signature
                    .filter(|_| checked.is_ok())
                    .map(|s| s.version)
                    .unwrap_or_default(),
                hash: found.hash,
                signed: checked.is_ok(),
                problem: checked.err().unwrap_or_default(),
            })
        };
        MACHINES.into_iter().filter_map(state).collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_program_is_offered_as_the_site_allows() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("rdt-linux-arm64");
        std::fs::write(&file, b"one").unwrap();
        let programs = Programs::default();
        let offer = |updates| programs.offer(dir.path(), "arm64", updates).unwrap();
        assert_eq!(offer(Updates::Off), None);
        assert_eq!(offer(Updates::Signed), None);
        let any = offer(Updates::Any).unwrap();
        assert_eq!((any.size, any.hash.as_str()), (3, crate::util::sha256(b"one").as_str()));
        assert!(programs.offer(dir.path(), "../x", Updates::Any).unwrap().is_none());

        let (private, _) = release::new_pair().unwrap();
        let signature = release::sign(&file, &private, "1.0.0").unwrap();
        release::write(&file, &signature).unwrap();
        assert_eq!(offer(Updates::Signed).unwrap().signature, Some(signature));
        // Somebody else's key: offered, but the page says what is wrong, and the agent refuses it.
        let list = programs.list(dir.path());
        let shown = list.iter().find(|p| p.machine == "arm64").unwrap();
        assert!(!shown.signed && !shown.problem.is_empty() && shown.version.is_empty());

        // A new file does not go with the old signature.
        std::fs::write(&file, b"second").unwrap();
        assert_eq!(offer(Updates::Signed), None);
        assert!(programs.open(dir.path(), "arm64", &any.hash).unwrap().is_none());
        let now = offer(Updates::Any).unwrap();
        assert_eq!(programs.open(dir.path(), "arm64", &now.hash).unwrap().unwrap().1, 6);
    }
}
