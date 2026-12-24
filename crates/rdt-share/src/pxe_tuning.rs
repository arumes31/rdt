//! Speed of the network boot: block and window size per PC, and a record of what each transfer really did.
//!
//! `tftp.conf` in the PXE root is optional. Without it every PC gets the values the boot files were staged with.
//! The sizes reach the boot manager through its boot settings (BCD), which the TFTP server changes for the PC that
//! asks. The PC is known by its address only, so its MAC address comes from the neighbour table.

use std::collections::{BTreeMap, HashMap};
use std::fs;
use std::io::{self, Write};
use std::net::{IpAddr, Ipv4Addr};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, MutexGuard};
use std::thread::JoinHandle;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};

use crate::pxe_loader::{LOADER, LOADER_2023};
use crate::pxe_tftp::{MAX_BLKSIZE, MAX_WINDOWSIZE};

pub const FILE: &str = "tftp.conf";
/// Hidden: agents of other sites do not get it, and TFTP does not hand it out.
const LOG: &str = ".transfers.jsonl";
const MAX_LOG: u64 = 512 * 1024;
/// Transfers from this size on are measured and recorded.
pub const MEASURED: u64 = 1024 * 1024;
/// A PC that trusts its boot manager asks for the boot settings within seconds.
const GOES_ON: Duration = Duration::from_secs(45);
const MIN_WINDOW: u16 = 4;
/// How long a PC keeps a smaller window. Its address belongs to another PC some day.
const LEARNED: Duration = Duration::from_secs(24 * 60 * 60);
/// PCs that are remembered at a time.
const MAX_KNOWN: usize = 4096;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Sizes {
    pub block: u32,
    pub window: u16,
}

impl Sizes {
    pub fn new(block: u32, window: u16) -> Result<Self, String> {
        if !(512..=MAX_BLKSIZE).contains(&block) {
            return Err(format!("the block size must be 512 to {MAX_BLKSIZE}, not {block}"));
        }
        if !(1..=MAX_WINDOWSIZE).contains(&window) {
            return Err(format!("the window size must be 1 to {MAX_WINDOWSIZE}, not {window}"));
        }
        Ok(Sizes { block, window })
    }

    fn parse(text: &str) -> Result<Self, String> {
        let wrong = || format!("'{}' is not <block size>,<window size> such as 4096,16", text.trim());
        let (block, window) = text.split_once(',').ok_or_else(wrong)?;
        Sizes::new(
            block.trim().parse().map_err(|_| wrong())?,
            window.trim().parse().map_err(|_| wrong())?,
        )
    }
}

/// The content of `tftp.conf`.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Rules {
    pub default: Option<Sizes>,
    /// Halve the window of a PC that lost many blocks, for its next transfers.
    pub adapt: bool,
    pub addresses: BTreeMap<Ipv4Addr, Sizes>,
    /// By MAC address, or its first bytes: PCs of one model mostly share them. Hex digits only.
    pub macs: BTreeMap<String, Sizes>,
}

fn mac_start(text: &str) -> Option<String> {
    let digits: String = text.trim().chars().filter(|c| !matches!(c, ':' | '-')).collect();
    let fits = matches!(digits.len(), 6 | 8 | 10 | 12) && digits.bytes().all(|b| b.is_ascii_hexdigit());
    fits.then(|| digits.to_ascii_lowercase())
}

fn colons(digits: &str) -> String {
    let pairs: Vec<&str> = (0..digits.len() / 2).map(|i| &digits[i * 2..i * 2 + 2]).collect();
    pairs.join(":")
}

impl Rules {
    pub fn parse(text: &str) -> Result<Self, String> {
        let mut rules = Rules::default();
        for line in text.trim_start_matches('\u{feff}').lines() {
            let line = line.split('#').next().unwrap_or_default().trim();
            if line.is_empty() {
                continue;
            }
            let (name, value) = line
                .split_once('=')
                .ok_or_else(|| format!("'{line}' is not <who>=<block size>,<window size>"))?;
            let name = name.trim();
            if name.eq_ignore_ascii_case("adapt") {
                rules.adapt = match value.trim().to_ascii_lowercase().as_str() {
                    "yes" => true,
                    "no" => false,
                    other => return Err(format!("adapt must be yes or no, not '{other}'")),
                };
            } else if name.eq_ignore_ascii_case("default") {
                rules.default = Some(Sizes::parse(value)?);
            } else if let Ok(address) = name.parse() {
                rules.addresses.insert(address, Sizes::parse(value)?);
            } else if let Some(start) = mac_start(name) {
                rules.macs.insert(start, Sizes::parse(value)?);
            } else {
                return Err(format!(
                    "'{name}' is not default, adapt, an IPv4 address or the start of a MAC address"
                ));
            }
        }
        Ok(rules)
    }

    pub fn text(&self) -> String {
        let mut text = String::from(
            "# TFTP block and window size: <who>=<block size>,<window size>\n# who: default, an IPv4 address, or a MAC address or its first three bytes or more\n",
        );
        let mut line = |who: &str, sizes: &Sizes| text.push_str(&format!("{who}={},{}\n", sizes.block, sizes.window));
        if let Some(sizes) = &self.default {
            line("default", sizes);
        }
        for (address, sizes) in &self.addresses {
            line(&address.to_string(), sizes);
        }
        for (start, sizes) in &self.macs {
            line(&colons(start), sizes);
        }
        text.push_str(if self.adapt { "adapt=yes\n" } else { "adapt=no\n" });
        text
    }

    pub fn load(root: &Path) -> io::Result<Self> {
        let path = root.join(FILE);
        match crate::settings::read_text(&path) {
            Ok(text) => Self::parse(&text)
                .map_err(|e| io::Error::new(io::ErrorKind::InvalidData, format!("{}: {e}", path.display()))),
            Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(Rules::default()),
            Err(error) => Err(error),
        }
    }

    pub fn save(&self, root: &Path) -> io::Result<()> {
        crate::mutation::write_atomic(&root.join(FILE), self.text().as_bytes())
    }

    /// The most exact rule wins: address, then the longest start of the MAC address, then the default.
    fn sizes(&self, address: IpAddr, mac: impl FnOnce() -> Option<String>) -> Option<Sizes> {
        if let IpAddr::V4(address) = address {
            if let Some(sizes) = self.addresses.get(&address) {
                return Some(*sizes);
            }
        }
        if !self.macs.is_empty() {
            let digits = mac().and_then(|mac| mac_start(&mac)).unwrap_or_default();
            let best = self
                .macs
                .iter()
                .filter(|(start, _)| digits.starts_with(start.as_str()))
                .max_by_key(|(start, _)| start.len());
            if let Some((_, sizes)) = best {
                return Some(*sizes);
            }
        }
        self.default
    }
}

/// The MAC address of a PC in the same network, as this computer knows it.
fn neighbour(address: IpAddr) -> Option<String> {
    let IpAddr::V4(address) = address else { return None };
    if address.is_loopback() {
        return None;
    }
    #[cfg(windows)]
    {
        #[link(name = "iphlpapi")]
        extern "system" {
            fn SendARP(address: u32, source: u32, mac: *mut u8, length: *mut u32) -> u32;
        }
        let (mut mac, mut length) = ([0u8; 8], 8u32);
        // SAFETY: `mac` has the 8 bytes that `length` says, and both live through the call.
        let status = unsafe { SendARP(u32::from_ne_bytes(address.octets()), 0, mac.as_mut_ptr(), &mut length) };
        let pairs: Vec<String> = mac[..6].iter().map(|byte| format!("{byte:02x}")).collect();
        (status == 0 && length == 6).then(|| pairs.join(":"))
    }
    #[cfg(not(windows))]
    {
        let table = fs::read_to_string("/proc/net/arp").ok()?;
        from_table(&table, address)
    }
}

#[cfg(any(test, not(windows)))]
fn from_table(table: &str, address: Ipv4Addr) -> Option<String> {
    table.lines().skip(1).find_map(|line| {
        let fields: Vec<&str> = line.split_whitespace().collect();
        let own = fields.first()?.parse() == Ok(address);
        let mac = fields.get(3).filter(|mac| **mac != "00:00:00:00:00:00")?;
        own.then(|| mac.to_ascii_lowercase())
    })
}

/// What a transfer did. Also written when a PC does not go on after its boot manager.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct Transfer {
    pub time: u64,
    pub address: String,
    pub mac: String,
    pub file: String,
    pub bytes: u64,
    pub block: u32,
    pub window: u16,
    pub seconds: f64,
    /// Blocks sent more than once.
    pub resent: u64,
    pub note: String,
}

fn locked<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(|e| e.into_inner())
}

/// What the TFTP server knows about its PCs while it runs.
pub(crate) struct Tuning {
    root: PathBuf,
    /// The largest window for PCs that lost many blocks, and since when.
    learned: Mutex<HashMap<IpAddr, (u16, SystemTime)>>,
    /// PCs that have their boot manager and asked for nothing since.
    waiting: Mutex<HashMap<IpAddr, (String, Instant)>>,
    log: Mutex<()>,
    neighbour: fn(IpAddr) -> Option<String>,
}

impl Tuning {
    pub fn new(root: &Path) -> Self {
        Tuning {
            root: root.to_path_buf(),
            learned: Mutex::default(),
            waiting: Mutex::default(),
            log: Mutex::default(),
            neighbour,
        }
    }

    fn rules(&self) -> Rules {
        Rules::load(&self.root).unwrap_or_else(|error| {
            eprintln!("rdt: {error}. PCs get the usual block and window size");
            Rules::default()
        })
    }

    /// The sizes for a PC. `None` leaves everything as the boot files and the PC have it.
    pub fn sizes(&self, address: IpAddr) -> Option<Sizes> {
        let rules = self.rules();
        let sizes = rules.sizes(address, || (self.neighbour)(address));
        let most = locked(&self.learned)
            .get(&address)
            .filter(|(_, since)| rules.adapt && recent_enough(since))
            .map(|(window, _)| *window);
        match (sizes, most) {
            (Some(sizes), Some(most)) => Some(Sizes {
                window: sizes.window.min(most),
                ..sizes
            }),
            (None, Some(most)) => Some(Sizes {
                block: MAX_BLKSIZE,
                window: most,
            }),
            (sizes, None) => sizes,
        }
    }

    /// The boot settings for this PC, when a rule changes them.
    pub fn boot_settings(&self, address: IpAddr, original: &[u8]) -> io::Result<Option<Vec<u8>>> {
        let rules = self.rules();
        match rules.sizes(address, || (self.neighbour)(address)) {
            Some(sizes) => {
                crate::pxe_bcd::patch_tftp_options(original, u64::from(sizes.block), u64::from(sizes.window))
            }
            None => Ok(None),
        }
    }

    /// `file` is about to go to a PC.
    pub fn asked(&self, address: IpAddr, file: &str) {
        if !is_loader(file) {
            locked(&self.waiting).remove(&address);
        }
    }

    pub fn done(&self, address: IpAddr, mut transfer: Transfer) {
        if is_loader(&transfer.file) {
            let mut waiting = locked(&self.waiting);
            if waiting.len() < MAX_KNOWN {
                waiting.insert(address, (transfer.file.clone(), Instant::now()));
            }
        }
        if transfer.bytes < MEASURED {
            return;
        }
        let blocks = transfer.bytes / u64::from(transfer.block.max(1)) + 1;
        if transfer.window > MIN_WINDOW && transfer.resent * 20 > blocks && self.rules().adapt {
            let window = (transfer.window / 2).max(MIN_WINDOW);
            transfer.note = format!("many blocks were lost: from now on a window of {window} for this PC");
            eprintln!("rdt: tftp {address}: {}", transfer.note);
            let mut learned = locked(&self.learned);
            learned.retain(|_, (_, since)| recent_enough(since));
            if learned.len() < MAX_KNOWN || learned.contains_key(&address) {
                learned.insert(address, (window, SystemTime::now()));
            }
        }
        self.write(address, transfer);
    }

    /// Note the PCs that loaded a boot manager and then went silent. The thread that accepts requests calls this:
    /// asking for a MAC address can take seconds, so that and the writing happen on a thread of their own.
    pub fn look(self: &Arc<Self>, now: Instant) -> Option<JoinHandle<()>> {
        let silent: Vec<(IpAddr, String)> = {
            let mut waiting = locked(&self.waiting);
            let over = |since: &Instant| now.saturating_duration_since(*since) > GOES_ON;
            let silent = waiting
                .iter()
                .filter(|(_, (_, since))| over(since))
                .map(|(address, (file, _))| (*address, file.clone()))
                .collect();
            waiting.retain(|_, (_, since)| !over(since));
            silent
        };
        if silent.is_empty() {
            return None;
        }
        let tuning = Arc::clone(self);
        Some(std::thread::spawn(move || tuning.note_silent(silent)))
    }

    fn note_silent(&self, silent: Vec<(IpAddr, String)>) {
        for (address, file) in silent {
            let (has, other) = if file == LOADER_2023 {
                ("2023", "2011")
            } else {
                ("2011", "2023")
            };
            let note = format!(
                "the PC loaded this boot manager and did not go on. Its firmware may not trust CA {has}: try {other} for it in loader.conf"
            );
            eprintln!("rdt: tftp {address}: {file}: {note}");
            let transfer = Transfer {
                file,
                note,
                ..Transfer::default()
            };
            self.write(address, transfer);
        }
    }

    /// The record helps to choose the sizes. A folder that cannot be written costs only the record.
    fn write(&self, address: IpAddr, mut transfer: Transfer) {
        transfer.time = SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |d| d.as_secs());
        transfer.address = address.to_string();
        transfer.mac = (self.neighbour)(address).unwrap_or_default();
        let _one = locked(&self.log);
        let path = self.root.join(LOG);
        if fs::symlink_metadata(&path).is_ok_and(|m| crate::mutation::is_link(&m)) {
            return;
        }
        if fs::metadata(&path).is_ok_and(|m| m.len() > MAX_LOG) {
            let _ = fs::rename(&path, path.with_extension("jsonl.1"));
        }
        let Ok(mut line) = serde_json::to_string(&transfer) else {
            return;
        };
        line.push('\n');
        let file = fs::File::options().create(true).append(true).open(&path);
        let _ = file.and_then(|mut file| file.write_all(line.as_bytes()));
    }
}

fn recent_enough(since: &SystemTime) -> bool {
    since.elapsed().is_ok_and(|age| age < LEARNED)
}

fn is_loader(file: &str) -> bool {
    file == LOADER || file == LOADER_2023
}

/// The last transfers from a PXE root, newest first.
pub fn recent(root: &Path, most: usize) -> Vec<Transfer> {
    let mut found = Vec::new();
    for name in [LOG.to_string(), format!("{LOG}.1")] {
        let text = fs::read_to_string(root.join(name)).unwrap_or_default();
        found.extend(text.lines().rev().filter_map(|line| serde_json::from_str(line).ok()));
    }
    found.truncate(most);
    found
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_most_exact_rule_wins() {
        let text = "default=4096,16 # all\n52-54-00=1456,8\r\n52:54:00:12:34:56=1024,4\n10.20.0.9=8192,32\nadapt=yes\n";
        let rules = Rules::parse(text).unwrap();
        assert_eq!(Rules::parse(&rules.text()).unwrap(), rules);
        let sizes = |address: &str, mac: Option<&str>| {
            rules
                .sizes(address.parse().unwrap(), || mac.map(String::from))
                .unwrap()
                .block
        };
        assert_eq!(sizes("10.20.0.9", Some("52:54:00:12:34:56")), 8192);
        assert_eq!(sizes("10.20.0.8", Some("52:54:00:12:34:56")), 1024);
        assert_eq!(sizes("10.20.0.8", Some("52:54:00:00:00:01")), 1456);
        assert_eq!(sizes("10.20.0.8", None), 4096);
        for bad in [
            "default=99999,16",
            "default=4096,0",
            "default=4096,65",
            "x=1,1",
            "52:54=4096,1",
            "adapt=maybe",
            "default",
        ] {
            assert!(Rules::parse(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn without_rules_nothing_changes() {
        let dir = tempfile::tempdir().unwrap();
        let tuning = Tuning::new(dir.path());
        let pc: IpAddr = "10.20.0.8".parse().unwrap();
        assert_eq!(tuning.sizes(pc), None);
        assert_eq!(tuning.boot_settings(pc, b"regf").unwrap(), None);
        // Also not after losses: that is a rule of its own.
        let lossy = Transfer {
            file: "boot/boot.sdi".into(),
            bytes: 3 * MEASURED,
            block: 4096,
            window: 16,
            resent: 400,
            ..Transfer::default()
        };
        tuning.done(pc, lossy.clone());
        assert_eq!(tuning.sizes(pc), None);
        assert_eq!(recent(dir.path(), 9).len(), 1);

        fs::write(dir.path().join(FILE), "adapt=yes").unwrap();
        tuning.done(pc, lossy.clone());
        assert_eq!(tuning.sizes(pc).unwrap().window, 8);
        tuning.done(pc, Transfer { resent: 1, ..lossy });
        assert_eq!(tuning.sizes(pc).unwrap().window, 8);
        assert_eq!(
            tuning.sizes("10.20.0.7".parse().unwrap()),
            None,
            "other PCs keep theirs"
        );
        // A day later the address can belong to another PC.
        locked(&tuning.learned).get_mut(&pc).unwrap().1 -= LEARNED;
        assert_eq!(tuning.sizes(pc), None);
        fs::write(dir.path().join(FILE), "nonsense").unwrap();
        assert_eq!(tuning.sizes(pc), None);
        let list = recent(dir.path(), 2);
        assert_eq!(list.len(), 2);
        assert!(list[0].note.is_empty() && list[1].note.contains("window of 8"));
    }

    #[test]
    fn the_boot_settings_follow_the_rule_of_the_pc() {
        use crate::pxe_bcd::tests::{minimal_bcd_hive, read_elem_u64};
        let dir = tempfile::tempdir().unwrap();
        fs::write(dir.path().join(FILE), "10.20.0.8=1456,32").unwrap();
        let tuning = Tuning::new(dir.path());
        let bcd = minimal_bcd_hive();
        let own = tuning
            .boot_settings("10.20.0.8".parse().unwrap(), &bcd)
            .unwrap()
            .unwrap();
        assert_eq!(
            (read_elem_u64(&own, "35000007"), read_elem_u64(&own, "35000008")),
            (1456, 32)
        );
        assert_eq!(tuning.boot_settings("10.20.0.9".parse().unwrap(), &bcd).unwrap(), None);
    }

    #[test]
    fn a_pc_that_stops_after_its_boot_manager_is_noted() {
        let dir = tempfile::tempdir().unwrap();
        // A PC that is off does not answer the question for its MAC address, which takes seconds.
        fn slow(_: IpAddr) -> Option<String> {
            std::thread::sleep(Duration::from_secs(2));
            None
        }
        let tuning = Arc::new(Tuning {
            neighbour: slow,
            ..Tuning::new(dir.path())
        });
        let loaded = |address: &str| {
            let transfer = Transfer {
                file: LOADER.into(),
                bytes: 10,
                ..Transfer::default()
            };
            tuning.done(address.parse().unwrap(), transfer);
        };
        loaded("10.20.0.8");
        loaded("10.20.0.9");
        tuning.asked("10.20.0.9".parse().unwrap(), "boot/bcd");
        assert!(tuning.look(Instant::now()).is_none());
        assert!(recent(dir.path(), 9).is_empty());
        let later = Instant::now() + GOES_ON + Duration::from_secs(1);
        let started = Instant::now();
        let writing = tuning.look(later).unwrap();
        assert!(started.elapsed() < Duration::from_secs(1), "other PCs wait meanwhile");
        writing.join().unwrap();
        assert!(tuning.look(later).is_none());
        let list = recent(dir.path(), 9);
        assert_eq!(list.len(), 1);
        assert_eq!(list[0].address, "10.20.0.8");
        assert!(list[0].note.contains("try 2023"), "{}", list[0].note);
    }

    #[test]
    fn linux_lists_its_neighbours() {
        let table = "IP address       HW type     Flags       HW address            Mask     Device\n\
10.20.0.8        0x1         0x2         52:54:00:AA:00:01     *        eth0\n\
10.20.0.9        0x1         0x0         00:00:00:00:00:00     *        eth0\n";
        assert_eq!(
            from_table(table, Ipv4Addr::new(10, 20, 0, 8)).as_deref(),
            Some("52:54:00:aa:00:01")
        );
        assert_eq!(from_table(table, Ipv4Addr::new(10, 20, 0, 9)), None);
    }
}
