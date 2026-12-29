//! What somebody may do. A profile is a set of rights, and [`needed`] says which of them a call of the
//! API needs. A call that is in no list needs all of them, so a new one starts closed.

use axum::http::Method;
use serde_json::{json, Value};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Rights(u32);

pub(crate) const VIEW: Rights = Rights(1);
pub(crate) const SETTINGS_READ: Rights = Rights(1 << 1);
pub(crate) const AUDIT_READ: Rights = Rights(1 << 2);
pub(crate) const SECRETS_READ: Rights = Rights(1 << 3);
const MACHINES: Rights = Rights(1 << 4);
const APPS: Rights = Rights(1 << 5);
const DRIVERS: Rights = Rights(1 << 6);
const IMAGES: Rights = Rights(1 << 7);
const SEQUENCES: Rights = Rights(1 << 8);
const JOBS: Rights = Rights(1 << 9);
const SETTINGS: Rights = Rights(1 << 10);
const SITES: Rights = Rights(1 << 11);
const SERVER: Rights = Rights(1 << 12);
const DELETE: Rights = Rights(1 << 13);
pub(crate) const SCREEN: Rights = Rights(1 << 14);
const WIPE: Rights = Rights(1 << 15);
pub(crate) const USERS: Rights = Rights(1 << 16);

struct Right {
    key: &'static str,
    right: Rights,
    title: &'static str,
    group: &'static str,
    /// Shown with a warning: more than daily work.
    sensitive: bool,
    /// Of no use without these.
    with: Rights,
}

const fn right(
    key: &'static str,
    right: Rights,
    group: &'static str,
    title: &'static str,
    sensitive: bool,
    with: Rights,
) -> Right {
    Right {
        key,
        right,
        title,
        group,
        sensitive,
        with,
    }
}

const READ: &str = "Read";
const CHANGE: &str = "Change";
const SENSITIVE: &str = "Sensitive";
const RIGHTS: [Right; 17] = [
    right("view", VIEW, READ, "Deployments, history and catalog", false, VIEW),
    right(
        "settings:read",
        SETTINGS_READ,
        READ,
        "Rules, jobs, boot images and server settings",
        false,
        VIEW,
    ),
    right(
        "audit:read",
        AUDIT_READ,
        READ,
        "Audit trail, version history and users",
        false,
        VIEW,
    ),
    right(
        "machines:write",
        MACHINES,
        CHANGE,
        "PC records, model queue and printing labels",
        false,
        VIEW,
    ),
    right(
        "apps:write",
        APPS,
        CHANGE,
        "Applications and installers",
        false,
        SETTINGS_READ,
    ),
    right(
        "drivers:write",
        DRIVERS,
        CHANGE,
        "Drivers and driver packs",
        false,
        SETTINGS_READ,
    ),
    right(
        "images:write",
        IMAGES,
        CHANGE,
        "Windows images, updates and boot images",
        false,
        SETTINGS_READ,
    ),
    right(
        "sequences:write",
        SEQUENCES,
        CHANGE,
        "Task sequences",
        false,
        SETTINGS_READ,
    ),
    right(
        "jobs:write",
        JOBS,
        CHANGE,
        "Run and schedule jobs, check, clean up and back up",
        false,
        SETTINGS_READ,
    ),
    right(
        "settings:write",
        SETTINGS,
        CHANGE,
        "Rules, label templates, branding and domain joins",
        false,
        SETTINGS_READ,
    ),
    right(
        "sites:write",
        SITES,
        CHANGE,
        "Sites and what they get",
        false,
        SETTINGS_READ,
    ),
    right("secrets:read", SECRETS_READ, SENSITIVE, "See passwords", true, VIEW),
    right("delete", DELETE, SENSITIVE, "Delete from the catalog", true, VIEW),
    right(
        "screen:use",
        SCREEN,
        SENSITIVE,
        "View and control the screen of a PC",
        true,
        VIEW,
    ),
    right("wipe:write", WIPE, SENSITIVE, "Offer secure wipe", true, VIEW),
    right(
        "server:write",
        SERVER,
        SENSITIVE,
        "Tokens, alerts and the password store",
        true,
        SETTINGS_READ,
    ),
    right(
        "users:write",
        USERS,
        SENSITIVE,
        "Users, profiles and sign-in",
        true,
        AUDIT_READ,
    ),
];

impl Rights {
    pub const NONE: Rights = Rights(0);
    pub const ALL: Rights = Rights((1 << RIGHTS.len()) - 1);

    pub const fn and(self, other: Rights) -> Rights {
        Rights(self.0 | other.0)
    }

    pub const fn only(self, other: Rights) -> Rights {
        Rights(self.0 & other.0)
    }

    pub const fn without(self, other: Rights) -> Rights {
        Rights(self.0 & !other.0)
    }

    pub const fn has(self, wanted: Rights) -> bool {
        self.0 & wanted.0 == wanted.0
    }

    pub fn count(self) -> u32 {
        self.0.count_ones()
    }

    pub fn keys(self) -> Vec<&'static str> {
        let own = RIGHTS.iter().filter(|r| self.has(r.right));
        own.map(|r| r.key).collect()
    }

    /// With everything the named rights are of no use without.
    pub fn parse<S: AsRef<str>>(keys: &[S]) -> Result<Rights, String> {
        let mut all = VIEW;
        for key in keys {
            let found = RIGHTS.iter().find(|r| r.key == key.as_ref());
            let found = found.ok_or_else(|| format!("'{}' is no right", key.as_ref()))?;
            all = all.and(found.right).and(found.with);
        }
        Ok(all)
    }

    /// The first right of these that `self` lacks, in words.
    pub fn lacks(self, wanted: Rights) -> &'static str {
        let missing = RIGHTS.iter().find(|r| wanted.has(r.right) && !self.has(r.right));
        missing.map_or("", |r| r.title)
    }
}

/// The rights with their texts, for the page Users.
pub(crate) fn describe() -> Vec<Value> {
    let one = |r: &Right| {
        json!({
            "key": r.key, "title": r.title, "group": r.group, "sensitive": r.sensitive,
            "with": r.with.without(r.right).keys(),
        })
    };
    RIGHTS.iter().map(one).collect()
}

pub(crate) struct BuiltIn {
    pub id: &'static str,
    pub name: &'static str,
    pub rights: Rights,
}

const LOOK: Rights = VIEW.and(SETTINGS_READ).and(AUDIT_READ);
pub(crate) const TECHNICIAN: Rights = VIEW.and(MACHINES);
const MANAGER: Rights = LOOK
    .and(MACHINES)
    .and(APPS)
    .and(DRIVERS)
    .and(IMAGES)
    .and(SEQUENCES)
    .and(JOBS)
    .and(DELETE);

/// Rules and all catalogs.
const EVERYTHING: Rights = SETTINGS.and(SEQUENCES).and(APPS).and(DRIVERS).and(IMAGES).and(MACHINES);

pub(crate) const ADMIN: &str = "admin";
pub(crate) const PROFILES: [BuiltIn; 5] = [
    BuiltIn {
        id: "viewer",
        name: "Viewer",
        rights: VIEW,
    },
    BuiltIn {
        id: "read-only-admin",
        name: "Read-only admin",
        rights: LOOK,
    },
    BuiltIn {
        id: "technician",
        name: "Technician",
        rights: TECHNICIAN,
    },
    BuiltIn {
        id: "manager",
        name: "Deployment manager",
        rights: MANAGER,
    },
    BuiltIn {
        id: ADMIN,
        name: "Admin",
        rights: Rights::ALL,
    },
];

pub(crate) fn built_in(id: &str) -> Option<&'static BuiltIn> {
    PROFILES.iter().find(|profile| profile.id == id)
}

/// Sections of the API that everybody with a sign-in may read.
const OPEN: [&str; 25] = [
    "state",
    "status",
    "task-sequences",
    "applications",
    "operating-systems",
    "os-import",
    "os-update",
    "winget",
    "drivers",
    "driver-packs",
    "packages",
    "machines",
    "autopilot",
    "ops",
    "monitoring",
    "finish",
    "statistics",
    "hardware",
    "labels",
    "sites",
    "site-content",
    "built-in-apps",
    "domain-join",
    "wipes",
    "compliance",
];

/// The rights that `(method, path)` needs. The path has no `/api` in front.
pub(crate) fn needed(method: &Method, path: &str) -> Rights {
    let parts: Vec<&str> = path.split('/').skip(1).collect();
    // A handler gets its part of the address decoded, so `clean%75p` must not look like something else here.
    let decoded: Vec<String> = parts.iter().map(|part| decode(part)).collect();
    let decoded: Vec<&str> = decoded.iter().map(String::as_str).collect();
    of_parts(method, &parts).and(of_parts(method, &decoded))
}

fn decode(part: &str) -> String {
    let bytes = part.as_bytes();
    let (mut out, mut at) = (Vec::new(), 0);
    while at < bytes.len() {
        let hex = bytes.get(at + 1..at + 3).and_then(|hex| std::str::from_utf8(hex).ok());
        let coded = hex
            .filter(|_| bytes[at] == b'%')
            .and_then(|hex| u8::from_str_radix(hex, 16).ok());
        out.push(coded.unwrap_or(bytes[at]));
        at += if coded.is_some() { 3 } else { 1 };
    }
    String::from_utf8_lossy(&out).into_owned()
}

fn of_parts(method: &Method, parts: &[&str]) -> Rights {
    let (section, rest) = parts
        .split_first()
        .map_or(("", &[][..]), |(first, rest)| (*first, rest));
    // Whoever is signed in looks after their own account, and gets back their own change.
    if section == "account" || (section == "undo" && *method == Method::POST) {
        return VIEW;
    }
    match *method {
        Method::GET | Method::HEAD => match (section, rest) {
            ("monitoring", [_, "screen"]) => SCREEN,
            // They hold rules and settings.
            ("finish", [_, "bundle" | "ai"]) => SETTINGS_READ,
            ("audit" | "versions" | "users", _) => AUDIT_READ,
            ("settings" | "server" | "jobs" | "boot" | "tools" | "uploads" | "passwords", _) => SETTINGS_READ,
            ("compliance.csv" | "branding", _) => VIEW,
            _ if OPEN.contains(&section) => VIEW,
            _ => Rights::ALL,
        },
        Method::POST | Method::PUT | Method::DELETE => change(*method == Method::DELETE, section, rest),
        _ => Rights::ALL,
    }
}

fn change(deletes: bool, section: &str, rest: &[&str]) -> Rights {
    let removes = deletes || matches!(rest, ["remove"]);
    let catalog = |right: Rights| if removes { right.and(DELETE) } else { right };
    match (section, rest) {
        ("machines", _) | ("ops", ["models", ..]) | ("labels", ["print"]) => MACHINES,
        ("monitoring", [_, "control" | "input"]) => SCREEN,
        ("monitoring", [_]) if deletes => MACHINES,
        ("applications", ["sequences"]) => SEQUENCES,
        ("applications", _) => catalog(APPS),
        ("winget" | "uploads", _) => APPS,
        ("drivers" | "driver-packs", _) => catalog(DRIVERS),
        ("operating-systems" | "packages", _) => catalog(IMAGES),
        ("os-import" | "os-update" | "built-in-apps" | "boot", _) => IMAGES,
        ("task-sequences", _) => catalog(SEQUENCES),
        ("tools", ["jobs", "cleanup" | "purge"]) => JOBS.and(DELETE),
        // They replace the rules and the catalog.
        ("tools", ["jobs", "mdt-import"] | ["archives", _, "restore"]) => JOBS.and(EVERYTHING),
        ("tools", ["jobs", "doctor" | "storage" | "backup" | "mdt-analysis"]) | ("jobs", _) => JOBS,
        // A version can hold any file of the catalog.
        ("versions", _) => EVERYTHING,
        // Asks only.
        ("settings", ["simulate"]) => SETTINGS_READ,
        ("labels", ["preview"]) => VIEW,
        ("settings" | "labels" | "branding" | "domain-join", _) => SETTINGS,
        // It leaves the server.
        ("finish", [_, "ai"]) => SETTINGS,
        ("sites" | "site-content", _) => SITES,
        ("wipes", ["sequence"]) => WIPE,
        ("server" | "passwords", _) => SERVER,
        ("users", _) => USERS,
        _ => Rights::ALL,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn may(rights: Rights, call: &str) -> bool {
        let (method, path) = call.split_once(' ').unwrap();
        rights.has(needed(&method.parse().unwrap(), path))
    }

    #[test]
    fn a_technician_has_what_the_technician_token_always_had() {
        for call in [
            "GET /state",
            "GET /status",
            "GET /machines",
            "GET /machines/export.csv",
            "GET /ops/status",
            "GET /autopilot/all.csv",
            "GET /finish",
            "GET /finish/1/details",
            "GET /driver-packs/report",
            "GET /task-sequences/WIN11/lint",
            "GET /monitoring/stream",
            "GET /compliance.csv",
            "GET /statistics/runs.csv",
            "GET /branding",
            "POST /undo/some-id",
            "POST /labels/print",
            "POST /machines",
            "POST /machines/import",
            "POST /ops/models",
            "POST /ops/models/remove",
            "PUT /machines/{abc}",
            "DELETE /machines/{abc}",
            "DELETE /monitoring/id1",
        ] {
            assert!(may(TECHNICIAN, call), "{call}");
        }
        for call in [
            "GET /server",
            "GET /server/alerts",
            "GET /jobs",
            "GET /audit",
            "GET /audit/recent",
            "GET /tools/jobs/doctor",
            "GET /versions",
            "GET /versions/1",
            "GET /uploads",
            "GET /settings",
            "GET /settings/customsettings",
            "GET /passwords",
            "GET /boot",
            "GET /users",
            "GET /finish/1/bundle",
            "GET /monitoring/1/screen",
            "PUT /server",
            "PUT /passwords",
            "PUT /labels",
            "PUT /jobs/drivers",
            "PUT /task-sequences/WIN11/lint",
            "PUT /settings/customsettings",
            "PUT /task-sequences/WIN11",
            "PUT /uploads/1/files/0",
            "POST /server/webhook-test",
            "POST /applications",
            "POST /applications/remove",
            "POST /applications/sequences",
            "POST /applications/pins",
            "POST /driver-packs/update",
            "POST /driver-packs/remove",
            "POST /winget/cache",
            "POST /tools/jobs/backup",
            "POST /versions/1/restore",
            "POST /settings/simulate",
            "POST /task-sequences",
            "POST /os-import",
            "POST /monitoring/1/control",
            "POST /users",
            "DELETE /task-sequences/WIN11",
            "DELETE /applications/{abc}",
        ] {
            assert!(!may(TECHNICIAN, call), "{call}");
        }
    }

    #[test]
    fn profiles_differ_where_they_should() {
        let of = |id| built_in(id).unwrap().rights;
        let (viewer, reader, manager) = (of("viewer"), of("read-only-admin"), of("manager"));
        for call in ["GET /settings/bootstrap", "GET /audit", "GET /users", "GET /server"] {
            assert!(may(reader, call) && !may(viewer, call), "{call}");
        }
        for call in [
            "POST /machines",
            "PUT /settings/bootstrap",
            "GET /monitoring/1/screen",
            "PATCH /state",
        ] {
            assert!(!may(reader, call), "{call}");
        }
        assert!(!reader.has(SECRETS_READ) && !manager.has(SECRETS_READ));
        for call in [
            "DELETE /applications/1",
            "POST /drivers/remove",
            "PUT /jobs/drivers",
            "POST /boot/build",
        ] {
            assert!(may(manager, call), "{call}");
        }
        for call in [
            "PUT /server",
            "POST /users",
            "POST /wipes/sequence",
            "PUT /settings/bootstrap",
            "POST /sites",
        ] {
            assert!(!may(manager, call), "{call}");
        }
        let no_delete = manager.without(DELETE);
        assert!(may(no_delete, "PUT /applications/1") && !may(no_delete, "DELETE /applications/1"));
        // However the address is written.
        for call in [
            "POST /tools/jobs/mdt%2Dimport",
            "POST /tools/jobs/mdt-import",
            "POST /tools/jobs/new",
            "POST /versions/1/restore",
        ] {
            assert!(!may(manager, call), "{call}");
        }
        for call in [
            "POST /tools/jobs/clean%75p",
            "POST /tools/jobs/purg%65",
            "DELETE /%61pplications/1",
        ] {
            assert!(!may(no_delete, call), "{call}");
        }
        assert!(may(manager, "PUT /machines/%7Babc%7D") && may(manager, "POST /tools/jobs/backup"));
        assert_eq!(decode("a%2"), "a%2");
        // A call nobody thought of is for admins only.
        for call in ["GET /new", "POST /new", "PATCH /machines"] {
            assert!(
                !may(Rights::ALL.without(USERS), call) && may(Rights::ALL, call),
                "{call}"
            );
        }
    }

    #[test]
    fn rights_bring_along_what_they_need() {
        assert_eq!(
            Rights::parse(&["apps:write"]).unwrap(),
            VIEW.and(SETTINGS_READ).and(APPS)
        );
        assert_eq!(Rights::parse::<&str>(&[]).unwrap(), VIEW);
        assert!(Rights::parse(&["root"]).is_err());
        assert_eq!(Rights::parse(&Rights::ALL.keys()).unwrap(), Rights::ALL);
        assert_eq!(VIEW.lacks(VIEW.and(SCREEN)), "View and control the screen of a PC");
        for (at, right) in RIGHTS.iter().enumerate() {
            let twice = RIGHTS[..at]
                .iter()
                .any(|r| r.right == right.right || r.key == right.key);
            assert!(!twice, "{}", right.key);
        }
    }
}
