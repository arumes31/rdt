//! The agents the master knows: joining, keys, settings and what they last reported.

use std::collections::HashMap;
use std::io;
use std::path::Path;
use std::sync::{Mutex, MutexGuard};

use rusqlite::{params, Connection, OptionalExtension};
use serde::{Deserialize, Serialize};

use super::index::{open_database, sql};
use super::install::Install;
use crate::protocol::{SiteSettings, StatusReport};
use crate::util::{now, random_hex, same_secret, sha256};

const SCHEMA: &str = "
CREATE TABLE IF NOT EXISTS sites (
  id TEXT PRIMARY KEY, name TEXT NOT NULL, key_hash TEXT NOT NULL UNIQUE, created INTEGER NOT NULL,
  blocked INTEGER NOT NULL DEFAULT 0, settings TEXT NOT NULL, last_seen INTEGER NOT NULL DEFAULT 0,
  status TEXT NOT NULL DEFAULT '{}') WITHOUT ROWID;
";
const CODE_SECONDS: u64 = 15 * 60;
const MAX_CODES: usize = 20;
/// An agent reports every minute.
const ONLINE_SECONDS: u64 = 180;

struct Code {
    secret: String,
    name: String,
    settings: SiteSettings,
    install: Install,
    expires: u64,
}

pub struct Sites {
    db: Mutex<Connection>,
    /// Only in memory: a restart of the master ends them.
    codes: Mutex<Vec<Code>>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Site {
    pub id: String,
    pub name: String,
    pub created: u64,
    pub blocked: bool,
    pub online: bool,
    pub last_seen: u64,
    pub settings: SiteSettings,
    pub status: StatusReport,
}

pub struct Joined {
    pub id: String,
    pub key: String,
    pub name: String,
}

fn invalid(message: &str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidInput, message)
}

pub fn check_name(name: &str) -> io::Result<String> {
    let name = name.trim();
    let valid = |c: char| c.is_alphanumeric() || matches!(c, ' ' | '-' | '_' | '.');
    if name.is_empty() || name.chars().count() > 40 || !name.chars().all(valid) {
        return Err(invalid(
            "a site name has 1 to 40 letters, digits, spaces, dots, dashes or underscores",
        ));
    }
    Ok(name.to_string())
}

pub fn check_settings(settings: &mut SiteSettings) -> io::Result<()> {
    if settings.limit_from > 24 || settings.limit_to > 24 {
        return Err(invalid("hours are from 0 to 24"));
    }
    for list in [&mut settings.pins, &mut settings.preload] {
        if list.len() > 500 {
            return Err(invalid("at most 500 paths"));
        }
        let mut clean = Vec::new();
        for path in list.iter().filter(|p| !p.trim().is_empty()) {
            let path = crate::util::clean_path(path.trim())
                .ok_or_else(|| invalid(&format!("'{path}' is not a path in the share")))?;
            if !clean.contains(&path) {
                clean.push(path);
            }
        }
        *list = clean;
    }
    Ok(())
}

impl Sites {
    pub fn open(path: &Path) -> io::Result<Self> {
        Ok(Sites {
            db: Mutex::new(open_database(path, SCHEMA)?),
            codes: Mutex::new(Vec::new()),
        })
    }

    fn db(&self) -> MutexGuard<'_, Connection> {
        self.db.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// The secret half of a code that lets one agent join within 15 minutes.
    pub fn new_code(&self, name: &str, mut settings: SiteSettings, install: Install) -> io::Result<(String, u64)> {
        let name = check_name(name)?;
        check_settings(&mut settings)?;
        install.check()?;
        if self.list()?.iter().any(|s| s.name.eq_ignore_ascii_case(&name)) {
            return Err(io::Error::new(
                io::ErrorKind::AlreadyExists,
                format!("site '{name}' exists already"),
            ));
        }
        let mut codes = self.codes.lock().unwrap_or_else(|e| e.into_inner());
        codes.retain(|c| c.expires > now() && !c.name.eq_ignore_ascii_case(&name));
        if codes.len() >= MAX_CODES {
            return Err(invalid("too many open codes: wait until some expire"));
        }
        let code = Code {
            secret: random_hex(16),
            name,
            settings,
            install,
            expires: now() + CODE_SECONDS,
        };
        let answer = (code.secret.clone(), code.expires);
        codes.push(code);
        Ok(answer)
    }

    /// How to install the agent this code is for. The code stays valid.
    pub fn install(&self, secret: &str) -> Option<Install> {
        let codes = self.codes.lock().unwrap_or_else(|e| e.into_inner());
        codes
            .iter()
            .find(|c| c.expires > now() && same_secret(&c.secret, secret))
            .map(|c| c.install.clone())
    }

    pub fn join(&self, secret: &str) -> io::Result<Option<Joined>> {
        let code = {
            let mut codes = self.codes.lock().unwrap_or_else(|e| e.into_inner());
            codes.retain(|c| c.expires > now());
            let Some(at) = codes.iter().position(|c| same_secret(&c.secret, secret)) else {
                return Ok(None);
            };
            codes.swap_remove(at)
        };
        let joined = Joined {
            id: random_hex(8),
            key: random_hex(32),
            name: code.name.clone(),
        };
        let settings = serde_json::to_string(&code.settings)?;
        self.db()
            .execute(
                "INSERT INTO sites (id, name, key_hash, created, settings) VALUES (?1,?2,?3,?4,?5)",
                params![
                    joined.id,
                    code.name,
                    sha256(joined.key.as_bytes()),
                    now() as i64,
                    settings
                ],
            )
            .map_err(sql)?;
        Ok(Some(joined))
    }

    /// The site a key belongs to. Blocked sites have none.
    pub fn authenticate(&self, key: &str) -> io::Result<Option<String>> {
        if key.is_empty() {
            return Ok(None);
        }
        self.db()
            .query_row(
                "SELECT id FROM sites WHERE key_hash = ?1 AND blocked = 0",
                [sha256(key.as_bytes())],
                |row| row.get(0),
            )
            .optional()
            .map_err(sql)
    }

    pub fn list(&self) -> io::Result<Vec<Site>> {
        let db = self.db();
        let mut statement = db
            .prepare("SELECT id, name, created, blocked, last_seen, settings, status FROM sites ORDER BY name COLLATE NOCASE")
            .map_err(sql)?;
        let time = now();
        let rows = statement
            .query_map([], |row| {
                let last_seen = row.get::<_, i64>(4)? as u64;
                let blocked: bool = row.get(3)?;
                Ok(Site {
                    id: row.get(0)?,
                    name: row.get(1)?,
                    created: row.get::<_, i64>(2)? as u64,
                    blocked,
                    online: !blocked && time.saturating_sub(last_seen) < ONLINE_SECONDS,
                    last_seen,
                    settings: serde_json::from_str(&row.get::<_, String>(5)?).unwrap_or_default(),
                    status: serde_json::from_str(&row.get::<_, String>(6)?).unwrap_or_default(),
                })
            })
            .map_err(sql)?;
        rows.collect::<Result<_, _>>().map_err(sql)
    }

    pub fn get(&self, id: &str) -> io::Result<Option<Site>> {
        Ok(self.list()?.into_iter().find(|s| s.id == id))
    }

    pub fn report(&self, id: &str, status: &StatusReport) -> io::Result<()> {
        self.db()
            .execute(
                "UPDATE sites SET last_seen = ?2, status = ?3 WHERE id = ?1",
                params![id, now() as i64, serde_json::to_string(status)?],
            )
            .map_err(sql)?;
        Ok(())
    }

    fn change(&self, sql_text: &str, values: impl rusqlite::Params) -> io::Result<()> {
        match self.db().execute(sql_text, values).map_err(sql)? {
            0 => Err(io::Error::new(io::ErrorKind::NotFound, "no such site")),
            _ => Ok(()),
        }
    }

    pub fn set_settings(&self, id: &str, mut settings: SiteSettings) -> io::Result<()> {
        check_settings(&mut settings)?;
        let text = serde_json::to_string(&settings)?;
        self.change("UPDATE sites SET settings = ?2 WHERE id = ?1", params![id, text])
    }

    pub fn set_blocked(&self, id: &str, blocked: bool) -> io::Result<()> {
        self.change("UPDATE sites SET blocked = ?2 WHERE id = ?1", params![id, blocked])
    }

    pub fn remove(&self, id: &str) -> io::Result<()> {
        self.change("DELETE FROM sites WHERE id = ?1", [id])
    }

    /// Names by id, for log lines.
    pub fn names(&self) -> io::Result<HashMap<String, String>> {
        Ok(self.list()?.into_iter().map(|s| (s.id, s.name)).collect())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_code_works_once_and_a_blocked_site_is_out() {
        let dir = tempfile::tempdir().unwrap();
        let sites = Sites::open(&dir.path().join("sites.db")).unwrap();
        let settings = SiteSettings {
            pins: vec![r".\Applications\A\".into(), "Applications/A".into(), " ".into()],
            ..SiteSettings::default()
        };
        let (code, _) = sites.new_code("Branch 1", settings, Install::default()).unwrap();
        assert!(sites.join("wrong").unwrap().is_none());
        let joined = sites.join(&code).unwrap().unwrap();
        assert!(sites.join(&code).unwrap().is_none());
        assert_eq!(sites.authenticate(&joined.key).unwrap(), Some(joined.id.clone()));
        assert_eq!(sites.authenticate("").unwrap(), None);
        assert!(sites
            .new_code("branch 1", SiteSettings::default(), Install::default())
            .is_err());

        let site = sites.get(&joined.id).unwrap().unwrap();
        assert_eq!(site.settings.pins, ["Applications/A"]);
        assert!(!site.online);
        sites.report(&joined.id, &StatusReport::default()).unwrap();
        assert!(sites.get(&joined.id).unwrap().unwrap().online);

        sites.set_blocked(&joined.id, true).unwrap();
        assert_eq!(sites.authenticate(&joined.key).unwrap(), None);
        assert!(!sites.get(&joined.id).unwrap().unwrap().online);
        sites.remove(&joined.id).unwrap();
        assert!(sites.set_blocked(&joined.id, false).is_err());

        // The key itself is nowhere on the disk.
        let stored = std::fs::read(dir.path().join("sites.db-wal")).unwrap_or_default();
        assert!(!stored.windows(joined.key.len()).any(|w| w == joined.key.as_bytes()));
    }

    #[test]
    fn a_code_expires_and_bad_values_are_refused() {
        let dir = tempfile::tempdir().unwrap();
        let sites = Sites::open(&dir.path().join("sites.db")).unwrap();
        let (code, expires) = sites
            .new_code("A", SiteSettings::default(), Install::default())
            .unwrap();
        assert!(expires > now() + 800);
        sites.codes.lock().unwrap()[0].expires = now();
        assert!(sites.join(&code).unwrap().is_none());
        for name in ["", "a/b", "<b>", &"x".repeat(41)] {
            assert!(
                sites
                    .new_code(name, SiteSettings::default(), Install::default())
                    .is_err(),
                "{name}"
            );
        }
        let outside = SiteSettings {
            preload: vec!["../x".into()],
            ..SiteSettings::default()
        };
        assert!(sites.new_code("B", outside, Install::default()).is_err());
    }
}
