//! What master and agent send each other, as JSON over HTTPS.

use serde::{Deserialize, Serialize};

/// Raised when an older agent could no longer work with the master.
pub const API: u32 = 1;
/// Side file with the metadata of a Windows image, beside the path of the image.
pub const IMAGE_INFO: &str = ".rdt-image.xml";
/// Folder in the agent's share with the address and key of its local API.
pub const LOCAL_DIR: &str = ".rdt-agent";
pub const LOCAL_FILE: &str = "client.json";

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Area {
    /// A file of the deployment share.
    Share,
    /// A file the TFTP server hands out.
    Boot,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FileEntry {
    pub area: Area,
    /// Relative, with `/`.
    pub path: String,
    pub size: u64,
    /// SHA-256 as lower-case hex.
    pub hash: String,
    /// Kept current on every agent. Everything else is fetched for a deployment.
    pub always: bool,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct ManifestPage {
    pub api: u32,
    /// Random name of the index. Another one means another list: numbers and changes do not continue.
    #[serde(default)]
    pub index: String,
    /// 0 until the master has finished its first index.
    pub generation: u64,
    pub files: Vec<FileEntry>,
    /// Paths that are gone since the asked generation, as `(area, path)`.
    pub removed: Vec<(Area, String)>,
    /// Pass it on as `after` for the next page.
    pub next: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct JoinRequest {
    pub code: String,
    /// Name of the machine, for the admin who approves it.
    #[serde(default)]
    pub host: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct JoinReply {
    pub id: String,
    pub key: String,
    /// The name the admin gave the site.
    pub name: String,
}

/// A progress report (`event`) or finish summary (`summary`) of a PC, as the engine sends it.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Report {
    pub kind: String,
    pub body: serde_json::Value,
}

/// Which programs of the master an agent takes over by itself.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Updates {
    #[default]
    Off,
    /// Only one that is signed with the release key of the project.
    Signed,
    /// Also one the admin put there. The hash comes from the master, whose certificate is pinned.
    Any,
}

/// A program the master has for this kind of machine.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProgramOffer {
    pub size: u64,
    pub hash: String,
    #[serde(default)]
    pub signature: Option<crate::release::Signature>,
}

/// What an admin sets for one site.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct SiteSettings {
    /// Kilobytes per second, 0 for no limit.
    pub limit_kbps: u64,
    /// Hours of the day the limit applies, `[from, to)`. Equal values mean always.
    pub limit_from: u8,
    pub limit_to: u8,
    pub keep_admin_password: bool,
    pub update: Updates,
    /// `2011` or `2023`: the CA of the boot manager for this site. Empty for the choice of the main server.
    pub secure_boot_ca: String,
    /// Path prefixes that never expire.
    pub pins: Vec<String>,
    /// Paths to fetch before a PC asks for them. A preload counts as a download, not as a deployment.
    pub preload: Vec<String>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct CacheItem {
    /// Top folders of the path, such as `Operating Systems/Windows 11`.
    pub name: String,
    pub bytes: u64,
    pub files: u64,
    /// Unix time of the last new deployment, 0 for none.
    pub last_deployment: u64,
    pub expires: u64,
    pub in_use: bool,
    pub pinned: bool,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct StatusReport {
    pub api: u32,
    pub version: String,
    /// `x64` or `arm64`.
    pub machine: String,
    /// Hash of the running program, empty when it cannot be updated.
    pub program: String,
    /// What an update does right now.
    pub update: String,
    pub address: String,
    pub generation: u64,
    pub boot_image: String,
    pub free_bytes: u64,
    pub total_bytes: u64,
    pub cached_bytes: u64,
    pub dhcp: String,
    /// Empty, or what needs attention at the site.
    pub problems: Vec<String>,
    pub running: Vec<String>,
    pub cache: Vec<CacheItem>,
    pub preload_missing_bytes: u64,
}

/// The master's answer to a status report.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct Orders {
    /// The master's Unix time: an agent with a wrong clock must not expire anything.
    pub time: u64,
    pub settings: SiteSettings,
    pub generation: u64,
    /// Changes with the default administrator password. Empty when the site must not keep it.
    pub password: String,
    /// The names of the main share, such as `\\server\Deploy$`. The agent puts its own there.
    pub share_roots: Vec<String>,
    /// Set when the site may take it over. It can be the one the agent runs already.
    pub program: Option<ProgramOffer>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SecretsRequest {
    pub deployment: String,
}

/// One value the master took out of the rules.
pub use rdt_share::passwords::Secret;

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct SecretsReply {
    pub secrets: Vec<Secret>,
    /// Only the kept administrator password: the master did not answer.
    #[serde(default)]
    pub offline: bool,
}

/// The file [`LOCAL_FILE`]: only a client that can read the encrypted share gets it.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct LocalAccess {
    pub api: u32,
    pub site: String,
    pub address: String,
    pub port: u16,
    /// SHA-256 of the agent's certificate.
    pub fingerprint: String,
    pub key: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PrepareRequest {
    /// The engine's `LTIGUID`: the same for the whole deployment, also after restarts.
    pub deployment: String,
    #[serde(default)]
    pub computer: String,
    /// Files or folders, relative to the share.
    pub paths: Vec<String>,
    /// Fetched when the share has them, such as a folder that only some images come with.
    #[serde(default)]
    pub optional: Vec<String>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct PrepareStatus {
    /// `running`, `waiting`, `ready`, `failed` or `cancelled`.
    pub state: String,
    pub total_bytes: u64,
    pub done_bytes: u64,
    /// How much of the total comes from the master. The rest was in the cache.
    pub download_bytes: u64,
    pub bytes_per_second: u64,
    /// 0 when unknown.
    pub seconds_left: u64,
    pub message: String,
    /// The content is as old as this many seconds: the master did not answer since.
    pub age_seconds: u64,
}

/// The deployments whose screen an admin looks at.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct ScreensWanted {
    pub deployments: Vec<String>,
}

/// What a PC hears when it asks, or sends a picture.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct ScreenWanted {
    /// Somebody looks: go on sending.
    pub wanted: bool,
    /// The deployment is over: stop for good.
    pub finished: bool,
    /// Mouse and keyboard of the admin, in order.
    pub inputs: Vec<Input>,
}

/// Mouse and keyboard. Places are parts of the screen from 0 to 1.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "t", rename_all = "lowercase")]
pub enum Input {
    Move {
        x: f64,
        y: f64,
    },
    Down {
        b: u8,
        x: f64,
        y: f64,
    },
    Up {
        b: u8,
        x: f64,
        y: f64,
    },
    Wheel {
        d: i32,
    },
    /// A Windows virtual key, with the modifiers held down for it.
    Key {
        k: u8,
        m: Vec<Modifier>,
    },
    /// Characters as they are, whatever the keyboard layout of the PC.
    Text {
        s: String,
    },
    /// Put the progress screen aside, or back.
    Desktop {
        on: bool,
    },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Modifier {
    Ctrl,
    Alt,
    Shift,
    Win,
}

impl Input {
    pub fn is_valid(&self) -> bool {
        let part = |v: &f64| (0.0..=1.0).contains(v);
        match self {
            Input::Move { x, y } => part(x) && part(y),
            Input::Down { b, x, y } | Input::Up { b, x, y } => *b < 3 && part(x) && part(y),
            Input::Wheel { d } => d.unsigned_abs() <= 1200,
            Input::Key { k, m } => *k > 0 && *k < 255 && m.len() <= 4,
            Input::Text { s } => s.chars().count() <= 200 && !s.chars().any(char::is_control),
            Input::Desktop { .. } => true,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AliveRequest {
    pub deployment: String,
    #[serde(default)]
    pub finished: bool,
}
