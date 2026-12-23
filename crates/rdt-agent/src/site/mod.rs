//! The agent: a box at a remote site that boots and deploys PCs there.

pub mod api;
pub mod boot;
pub mod config;
pub mod dhcp;
mod expiry;
pub mod fetch;
pub mod network;
pub mod prepare;
pub mod rewrite;
pub mod screens;
pub mod secrets;
pub mod service;
pub mod smb;
pub mod store;
pub mod update;

use std::collections::{BTreeMap, HashSet};
use std::io;
use std::net::{SocketAddr, TcpListener};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU16, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};

use crate::cert::Identity;
use crate::https::{call, refused, serve, Endpoint, Limits, Request, Response};
use crate::protocol::{
    Area, LocalAccess, ManifestPage, Orders, Report, SecretsReply, SecretsRequest, SiteSettings, StatusReport, API,
    LOCAL_DIR, LOCAL_FILE,
};
use crate::util::now;
use config::{Membership, Settings};
use fetch::{Downloads, Priority};
use network::Network;
use prepare::Preparations;
use secrets::Vault;
use store::{Needed, Store, PRIVATE};

const EVERY: Duration = Duration::from_secs(60);
/// While an admin approves the agent, somebody waits in front of the page.
const SOON: Duration = Duration::from_secs(5);
/// A clock further off than this is wrong.
const CLOCK_TOLERANCE: u64 = 10 * 60;
/// Between two contacts, the content counts as current.
const FRESH: u64 = 10 * 60;
const MAX_BODY: usize = 9 * 1024 * 1024;

#[derive(Default)]
struct Contact {
    /// When the master last answered, by the master's clock.
    last: u64,
    /// The master's time and when it came. A steady clock counts on from there: this one can still jump.
    heard: Option<(u64, Instant)>,
    /// This clock when the agent started.
    started: u64,
    settings: SiteSettings,
    /// Changes with the default administrator password on the master.
    password: String,
}

pub struct Agent {
    pub membership: Membership,
    pub settings: Settings,
    pub store: Arc<Store>,
    pub downloads: Arc<Downloads>,
    pub preparations: Preparations,
    pub screens: screens::Screens,
    pub update: update::Update,
    endpoint: Endpoint,
    identity: Identity,
    contact: Arc<Mutex<Contact>>,
    /// One look at the master at a time.
    syncing: Mutex<()>,
    problems: Mutex<BTreeMap<&'static str, String>>,
    vault: Vault,
    patch: Box<boot::Patch>,
    find: Box<FindNetwork>,
    dhcp: Mutex<String>,
    /// Joined, but no admin approved it on the master yet.
    pending: AtomicBool,
    /// Port of the local API.
    port: AtomicU16,
    network: Mutex<Option<Network>>,
    stop: Arc<AtomicBool>,
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

fn corrected(contact: &Contact) -> u64 {
    match contact.heard {
        Some((time, at)) => time + at.elapsed().as_secs(),
        None => now(),
    }
}

pub type FindNetwork = dyn Fn(&Settings) -> io::Result<Network> + Send + Sync;

/// The tools of the box, replaced in tests.
pub struct Tools {
    pub seal: Box<dyn secrets::Seal>,
    pub patch: Box<boot::Patch>,
    pub network: Box<FindNetwork>,
    pub update: Box<dyn update::Host>,
}

impl Default for Tools {
    fn default() -> Self {
        Tools {
            seal: Box::new(secrets::SystemdCreds),
            patch: Box::new(boot::wimlib),
            network: Box::new(network::find),
            update: Box::new(update::Systemd),
        }
    }
}

impl Agent {
    pub fn open(settings: Settings, tools: Tools, stop: Arc<AtomicBool>) -> io::Result<Arc<Self>> {
        let membership = Membership::load(&settings.state)?;
        let store = Arc::new(Store::open(&settings.state)?);
        store.check()?;
        let private = settings.state.join(PRIVATE);
        let endpoint = membership.endpoint()?;
        let contact = Arc::new(Mutex::new(Contact {
            last: store.meta("contact")?.and_then(|v| v.parse().ok()).unwrap_or(0),
            heard: None,
            started: now(),
            password: String::new(),
            settings: store
                .meta("settings")?
                .and_then(|v| serde_json::from_str(&v).ok())
                .unwrap_or_default(),
        }));
        let clock = contact.clone();
        Ok(Arc::new(Agent {
            downloads: Downloads::new(
                store.clone(),
                endpoint.clone(),
                Box::new(move || corrected(&lock(&clock))),
            ),
            identity: Identity::load_or_create(&private, "rdt-agent")?,
            vault: Vault::new(private.join("admin.cred"), tools.seal),
            patch: tools.patch,
            find: tools.network,
            preparations: Preparations::default(),
            screens: screens::Screens::default(),
            update: update::Update::new(tools.update),
            syncing: Mutex::new(()),
            problems: Mutex::default(),
            dhcp: Mutex::default(),
            pending: AtomicBool::new(false),
            port: AtomicU16::new(settings.port),
            network: Mutex::default(),
            membership,
            settings,
            store,
            endpoint,
            contact,
            stop,
        }))
    }

    pub fn stopping(&self) -> bool {
        self.stop.load(Ordering::Relaxed)
    }

    /// The time, corrected by the master's clock: a Raspberry Pi can start years behind.
    pub fn time(&self) -> u64 {
        corrected(&lock(&self.contact))
    }

    /// Seconds since the master last answered, 0 while it does.
    pub fn age(&self) -> u64 {
        let contact = lock(&self.contact);
        let age = corrected(&contact).saturating_sub(contact.last);
        if age > FRESH {
            age
        } else {
            0
        }
    }

    pub fn site_settings(&self) -> SiteSettings {
        lock(&self.contact).settings.clone()
    }

    pub fn free_space(&self) -> io::Result<(u64, u64)> {
        crate::util::disk_space(self.store.root())
    }

    /// Note a problem for the page "Sites", or that it is gone.
    pub fn problem(&self, about: &'static str, text: Option<String>) {
        let mut problems = lock(&self.problems);
        match text {
            Some(text) => {
                if problems.get(about) != Some(&text) {
                    eprintln!("rdt-anywhere: {about}: {text}");
                }
                problems.insert(about, text);
            }
            None => {
                if problems.remove(about).is_some() {
                    eprintln!("rdt-anywhere: {about}: works again");
                }
            }
        }
    }

    fn note<T>(&self, about: &'static str, result: io::Result<T>) -> Option<T> {
        match result {
            Ok(value) => {
                self.problem(about, None);
                Some(value)
            }
            Err(error) => {
                self.problem(about, Some(error.to_string()));
                None
            }
        }
    }

    /// Take over the master's list of files if it has a new one.
    pub fn sync(&self) -> io::Result<()> {
        let _one = lock(&self.syncing);
        let mut since = self.store.generation()?;
        'again: loop {
            let (mut files, mut removed) = (Vec::new(), Vec::new());
            let mut after: Option<String> = None;
            let mut generation = 0;
            let index = loop {
                let cursor = after
                    .as_deref()
                    .map(|a| format!("&after={}", crate::https::percent_encode(a)))
                    .unwrap_or_default();
                let target = format!("/agent/v1/manifest?since={since}{cursor}");
                let page: ManifestPage = call::<(), _>(&self.endpoint, "GET", &target, None)?;
                if page.api != API {
                    return Err(io::Error::other(
                        "the master speaks another version: update rdt on this agent and on the master",
                    ));
                }
                if page.generation == 0 {
                    return Err(io::Error::other(
                        "the master is still reading its share for the first time",
                    ));
                }
                let known = self.store.meta("index")?.unwrap_or_default();
                if since > 0 && (page.index != known || page.generation < since) {
                    // Another master, or one that lost its index: only the whole list tells what is gone.
                    since = 0;
                    continue 'again;
                }
                if after.is_some() && page.generation != generation {
                    continue 'again;
                }
                generation = page.generation;
                files.extend(page.files);
                removed.extend(page.removed);
                after = page.next;
                if after.is_none() {
                    break page.index;
                }
            };
            if generation != since {
                self.store.apply(generation, &files, &removed, since == 0)?;
                self.store.set_meta("index", &index)?;
            }
            return Ok(());
        }
    }

    /// Fetch what must always be here, what is pinned, and what the admin asked to preload.
    fn want(&self) -> io::Result<()> {
        let missing = |files: Vec<Needed>| -> Vec<(String, u64)> {
            files
                .into_iter()
                .filter(|f| !f.present)
                .map(|f| (f.hash, f.size))
                .collect()
        };
        for area in [Area::Share, Area::Boot] {
            self.downloads
                .want(&missing(self.store.always(area)?), Priority::Current);
        }
        let settings = self.site_settings();
        let mut extra: Vec<(String, u64)> = Vec::new();
        for path in &settings.pins {
            let files = self.store.below(path)?;
            if files.iter().all(|f| f.present) {
                self.store.link(&files)?;
            } else {
                extra.extend(missing(files));
            }
        }
        for path in self.store.open_preloads(&settings.preload)? {
            let files = self.store.below(&path)?;
            if !files.is_empty() && files.iter().all(|f| f.present) {
                self.store.link(&files)?;
                self.store.preload_done(&path)?;
            } else {
                extra.extend(missing(files));
            }
        }
        let wanted: HashSet<&str> = extra.iter().map(|(hash, _)| hash.as_str()).collect();
        self.downloads
            .drop_waiting(Priority::Preload, |hash| wanted.contains(hash));
        let begun = self.store.begun(wanted.iter().copied());
        let bytes = extra.iter().map(|(_, size)| size).sum::<u64>().saturating_sub(begun);
        // A preload never takes the place of something else.
        let room = self.free_space()?.0.saturating_sub(self.downloads.reserved(&wanted));
        let fits = bytes == 0 || bytes + prepare::RESERVE <= room;
        self.problem(
            "preload",
            (!fits).then(|| {
                format!(
                    "{} do not fit on the disk, which has {} left",
                    prepare::size_text(bytes),
                    prepare::size_text(room.saturating_sub(prepare::RESERVE))
                )
            }),
        );
        if fits {
            self.downloads.want(&extra, Priority::Preload);
        }
        Ok(())
    }

    fn activate_boot(&self) -> io::Result<()> {
        let files = self.store.always(Area::Boot)?;
        if self.store.generation()? == 0 || files.iter().any(|f| !f.present) {
            return Ok(());
        }
        let Some(network) = lock(&self.network).clone() else {
            return Ok(());
        };
        let original = self.settings.state.join("share/Control/Bootstrap.ini");
        let original = rdt_share::settings::read_text(&original).unwrap_or_default();
        let address = network.address.to_string();
        let text = boot::bootstrap(&original, &address, smb::USER, &self.membership.share_password);
        let version = boot::version(&files, &text);
        let active = self.store.meta("boot")?.unwrap_or_default();
        let current = boot::folder(&self.settings.state);
        let images = || files.iter().filter(|f| boot::is_image(&f.path));
        if active == version && current.is_dir() {
            // Again, in case the power failed before: the originals hold the account of the main share.
            for file in images() {
                self.store.spend(&file.hash)?;
            }
            return Ok(());
        }
        for file in images() {
            let used = crate::util::under(&current, &file.path.to_lowercase())?;
            if !self.store.object(&file.hash).is_file() && !used.is_file() {
                // Neither the original nor the copy: fetch it again.
                self.store.drop_object(&file.hash)?;
                return Ok(());
            }
        }
        let object = |hash: &str| self.store.object(hash);
        boot::activate(&self.settings.state, &files, &object, &text, &*self.patch)?;
        self.store.set_meta("boot", &version)?;
        let active = images().next().map(|f| f.hash.clone()).unwrap_or_default();
        self.store.set_meta("boot image", &active)?;
        for file in images() {
            self.store.spend(&file.hash)?;
        }
        eprintln!("rdt-anywhere: boot files {} are active", &version[..12]);
        Ok(())
    }

    /// The file that lets the PCs use the local API.
    fn publish_access(&self, network: &Network) -> io::Result<()> {
        let port = self.port.load(Ordering::Relaxed);
        let access = LocalAccess {
            api: API,
            site: self.membership.name.clone(),
            address: network.address.to_string(),
            port,
            fingerprint: self.identity.fingerprint(),
            key: self.membership.local_key.clone(),
        };
        let path = self.store.share().join(LOCAL_DIR).join(LOCAL_FILE);
        let bytes = serde_json::to_vec_pretty(&access)?;
        if std::fs::read(&path).is_ok_and(|old| old == bytes) {
            return Ok(());
        }
        std::fs::create_dir_all(path.parent().expect("the file has a folder"))?;
        rdt_share::mutation::write_atomic(&path, &bytes)?;
        #[cfg(unix)]
        {
            // Samba reads it as the account of the share. Nobody else logs in on the box.
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o644))?;
        }
        Ok(())
    }

    fn status_report(&self) -> io::Result<StatusReport> {
        let time = self.time();
        let settings = self.site_settings();
        let (free_bytes, total_bytes) = self.free_space()?;
        let mut preload_missing_bytes = 0;
        for path in settings.pins.iter().chain(&settings.preload) {
            let files = self.store.below(path)?;
            preload_missing_bytes += files.iter().filter(|f| !f.present).map(|f| f.size).sum::<u64>();
        }
        Ok(StatusReport {
            api: API,
            version: env!("CARGO_PKG_VERSION").into(),
            machine: crate::release::machine().into(),
            program: self.update.own_hash(),
            update: self.update.text(),
            address: lock(&self.network)
                .as_ref()
                .map(|n| n.address.to_string())
                .unwrap_or_default(),
            generation: self.store.generation()?,
            boot_image: self.store.meta("boot image")?.unwrap_or_default(),
            free_bytes,
            total_bytes,
            cached_bytes: self.store.cached_bytes()?,
            dhcp: lock(&self.dhcp).clone(),
            problems: lock(&self.problems)
                .iter()
                .map(|(about, text)| format!("{about}: {text}"))
                .collect(),
            running: self.store.running(time)?,
            cache: self.store.cache(&settings.pins, time)?,
            preload_missing_bytes,
        })
    }

    /// Report to the master and take its orders.
    fn contact(&self) -> io::Result<()> {
        let status = self.status_report()?;
        let answer = call(&self.endpoint, "POST", "/agent/v1/status", Some(&status));
        let pending = matches!(&answer, Err(error) if refused(error) == Some(403));
        self.pending.store(pending, Ordering::Relaxed);
        let orders: Orders = answer?;
        self.store.set_meta("contact", &orders.time.to_string())?;
        self.store
            .set_meta("settings", &serde_json::to_string(&orders.settings)?)?;
        self.store
            .set_meta("share roots", &serde_json::to_string(&orders.share_roots)?)?;
        let mut contact = lock(&self.contact);
        let first = contact.heard.is_none();
        let offset = orders.time as i64 - now() as i64;
        let off = offset.unsigned_abs() > CLOCK_TOLERANCE;
        if first && off {
            self.store.correct_times(contact.started, now(), offset)?;
        }
        contact.last = orders.time;
        contact.heard = Some((orders.time, Instant::now()));
        contact.password = orders.password;
        contact.settings = orders.settings;
        drop(contact);
        self.note(
            "update guard",
            self.update.contacted(&self.settings.state, orders.program),
        );
        self.problem(
            "clock",
            off.then(|| "this agent's clock is wrong. It uses the master's time instead".into()),
        );
        Ok(())
    }

    fn may_keep_password(&self) -> bool {
        self.site_settings().keep_admin_password && !self.settings.never_keep_password
    }

    /// The passwords for a deployment: from the master, or else the kept one.
    pub fn secrets(&self, request: &SecretsRequest) -> io::Result<SecretsReply> {
        match call::<_, SecretsReply>(&self.endpoint, "POST", "/agent/v1/secrets", Some(request)) {
            Ok(reply) => {
                if self.may_keep_password() {
                    self.note("administrator password", self.vault.keep(&reply.secrets));
                }
                Ok(reply)
            }
            // The master is there and says no: a blocked agent gets nothing from the vault either.
            Err(error) if refused(&error).is_some() => Err(error),
            Err(error) => {
                eprintln!("rdt-anywhere: the master gives no passwords: {error}");
                Ok(SecretsReply {
                    secrets: if self.may_keep_password() {
                        self.vault.read()?
                    } else {
                        Vec::new()
                    },
                    offline: true,
                })
            }
        }
    }

    /// Keep the password current, or remove it when the site may no longer have it.
    fn refresh_password(&self) -> io::Result<()> {
        if !self.may_keep_password() {
            self.store.set_meta("password", "")?;
            return self.vault.forget();
        }
        let mark = lock(&self.contact).password.clone();
        if self.store.meta("password")?.as_ref() == Some(&mark) {
            return Ok(());
        }
        self.vault.check()?;
        let asked = SecretsRequest {
            deployment: String::new(),
        };
        let reply: SecretsReply = call(&self.endpoint, "POST", "/agent/v1/secrets", Some(&asked))?;
        self.vault.keep(&reply.secrets)?;
        self.store.set_meta("password", &mark)
    }

    /// Pass on a report of a PC. The summary wants an answer now, everything else can wait.
    pub fn report(&self, report: &Report) -> io::Result<Response> {
        let deployment = ["uniqueID", "uniqueId"]
            .iter()
            .find_map(|name| report.body[*name].as_str())
            .or_else(|| report.body["summary"]["UniqueId"].as_str())
            .unwrap_or_default();
        self.store.alive(deployment, false, self.time())?;
        // A PC waits for its domain join: keeping the question for later would lose the answer.
        let now_or_never = report.kind == "offline-join";
        if report.kind == "summary" || now_or_never {
            match call::<_, serde_json::Value>(&self.endpoint, "POST", "/agent/v1/events", Some(report)) {
                Ok(answer) => return Ok(Response::json(200, &answer)),
                Err(error) if refused(&error).is_some_and(|s| s < 500) => {
                    return Ok(Response::error(502, &error.to_string()))
                }
                Err(error) if now_or_never => {
                    return Ok(Response::error(502, &format!("the master does not answer: {error}")))
                }
                Err(_) => {}
            }
        }
        self.store.queue_report(&serde_json::to_string(report)?)?;
        Ok(Response::json(202, &serde_json::json!({ "queued": true })))
    }

    fn flush_reports(&self) -> io::Result<()> {
        while let Some((id, body)) = self.store.next_report()? {
            let report: Report = serde_json::from_str(&body)?;
            match call::<_, serde_json::Value>(&self.endpoint, "POST", "/agent/v1/events", Some(&report)) {
                Ok(_) => {}
                // The master will never take this one: do not hold up the rest.
                Err(error) if refused(&error).is_some_and(|s| s < 500 && s != 401) => {}
                Err(error) => return Err(error),
            }
            self.store.report_done(id)?;
        }
        Ok(())
    }

    fn set_limit(&self) {
        let settings = self.site_settings();
        let (from, to, hour) = (settings.limit_from, settings.limit_to, local_hour());
        self.downloads.set_limit(if limited(from, to, hour) {
            settings.limit_kbps * 1024
        } else {
            0
        });
    }

    /// What the agent does every minute.
    pub fn round(&self) {
        if let Some(network) = self.note("network", (self.find)(&self.settings)) {
            *lock(&self.network) = Some(network);
        }
        let reached = self.note("master", self.contact()).is_some();
        if reached {
            self.note("list of files", self.sync());
            self.note("administrator password", self.refresh_password());
        }
        self.set_limit();
        self.settle();
        self.note("downloads", self.want());
        // Without the master, nothing tells a wrong clock from a month without deployments.
        if reached {
            let time = self.time();
            self.note("cache", self.store.tidy(time));
            let pins = self.site_settings().pins;
            if let Some(freed) = self.note("cache", self.store.expire(&pins, time)) {
                if freed > 0 {
                    eprintln!(
                        "rdt-anywhere: removed {} that no new deployment used for 30 days",
                        prepare::size_text(freed)
                    );
                }
            }
        }
    }

    /// Put to use what arrived.
    fn settle(&self) {
        // Without the names of the main share, a script could show up with the far address in it.
        let roots = self.store.meta("share roots").ok().flatten();
        let roots: Option<Vec<String>> = roots.and_then(|v| serde_json::from_str(&v).ok());
        let (Some(roots), Some(network)) = (roots, self.network()) else {
            return;
        };
        // First of all: without this file, a PC takes the share for the main one and misses its passwords.
        if self.note("access file", self.publish_access(&network)).is_none() {
            return;
        }
        self.store.set_rewriter(rewrite::Rewriter::new(&roots, network.address));
        self.note("share", self.store.switch_current(self.time()));
        self.note("boot files", self.activate_boot());
    }

    /// Start everything but the network services of the box. Returns the address of the local API.
    pub fn start(self: &Arc<Self>, bind: SocketAddr) -> io::Result<SocketAddr> {
        let listener = TcpListener::bind(bind)
            .map_err(|e| io::Error::new(e.kind(), format!("cannot listen for the PCs on {bind}: {e}")))?;
        let address = listener.local_addr()?;
        self.port.store(address.port(), Ordering::Relaxed);
        let config = self.identity.server_config()?;
        let (agent, stop) = (self.clone(), self.stop.clone());
        std::thread::spawn(move || {
            let answering = agent.clone();
            let admitting = agent.clone();
            let limits = Limits {
                body: MAX_BODY,
                admit: Box::new(move |request| api::knows(&admitting, request)),
            };
            let handler = Arc::new(move |request: Request| api::answer(&answering, request));
            if let Err(error) = serve(listener, config, handler, limits, stop) {
                agent.problem("local API", Some(error.to_string()));
            }
        });
        self.downloads.start(&self.stop);
        let agent = self.clone();
        std::thread::spawn(move || {
            while !agent.stopping() {
                let started = Instant::now();
                agent.round();
                // Between two rounds, only look whether something became complete.
                let pending = agent.pending.load(Ordering::Relaxed);
                let every = if pending { SOON } else { EVERY };
                while started.elapsed() < every && !agent.stopping() {
                    std::thread::sleep(Duration::from_secs(2));
                    agent.settle();
                }
            }
        });
        let agent = self.clone();
        std::thread::spawn(move || screens::watch(&agent));
        let agent = self.clone();
        std::thread::spawn(move || update::watch(&agent));
        let agent = self.clone();
        std::thread::spawn(move || {
            while !agent.stopping() {
                let _ = agent.flush_reports();
                std::thread::sleep(Duration::from_secs(2));
            }
        });
        Ok(address)
    }

    pub fn network(&self) -> Option<Network> {
        lock(&self.network).clone()
    }

    pub fn set_dhcp(&self, text: String) {
        *lock(&self.dhcp) = text;
    }

    pub fn boot_folder(&self) -> PathBuf {
        boot::folder(&self.settings.state)
    }
}

fn limited(from: u8, to: u8, hour: u8) -> bool {
    match from.cmp(&to) {
        std::cmp::Ordering::Equal => true,
        std::cmp::Ordering::Less => (from..to).contains(&hour),
        // Over midnight.
        std::cmp::Ordering::Greater => hour >= from || hour < to,
    }
}

fn local_hour() -> u8 {
    let utc = (now() / 3600 % 24) as u8;
    if cfg!(windows) {
        return utc;
    }
    std::process::Command::new("date")
        .arg("+%H")
        .output()
        .ok()
        .and_then(|o| String::from_utf8_lossy(&o.stdout).trim().parse().ok())
        .unwrap_or(utc)
}

#[cfg(test)]
mod tests {
    use super::limited;

    #[test]
    fn a_limit_can_go_over_midnight() {
        assert!(limited(8, 18, 8) && !limited(8, 18, 18));
        assert!(limited(22, 6, 23) && limited(22, 6, 5) && !limited(22, 6, 6));
        assert!(limited(0, 0, 12));
    }
}
