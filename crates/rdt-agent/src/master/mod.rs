//! The master side: index the share, admit agents, answer their requests.

pub mod content;
pub mod index;
pub mod install;
pub mod programs;
pub mod screens;
pub mod sites;
pub mod views;

use std::fs::File;
use std::io;
use std::net::{SocketAddr, TcpListener};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};

use rdt_share::passwords::{private_dir_outside, Store};
use serde_json::Value;

use crate::cert::Identity;
use crate::https::{serve, Body, Limits, Request, Response};
use crate::protocol::{
    JoinReply, JoinRequest, Orders, Report, ScreensWanted, Secret, SecretsReply, SecretsRequest, StatusReport,
};
use crate::util::{is_hash, now};
use index::{Index, Object, Scan};
use sites::{Access, Sites};

/// Rules, scripts and boot files.
const RULES: &str = "Control/CustomSettings.ini";
const QUICK_EVERY: Duration = Duration::from_secs(60);
/// The whole share.
const FULL_EVERY: Duration = Duration::from_secs(15 * 60);
/// The whole share again when something asks for it: not sooner, and never without a break.
const FULL_AGAIN: Duration = Duration::from_secs(2 * 60);
/// How long the question for wanted screens is held.
const HOLD: Duration = Duration::from_secs(20);
/// A finish summary comes with up to 2 MB of log, as JSON.
const MAX_BODY: usize = 9 * 1024 * 1024;

/// Takes the reports of the PCs at the sites, and returns what the PC gets as the answer.
pub type ReportSink = dyn Fn(&str, Report) -> Result<Value, (u16, String)> + Send + Sync;
/// Writes down what an agent did, as `(site, action)`.
pub type Audit = dyn Fn(&str, &str) + Send + Sync;

pub struct Options {
    pub share: PathBuf,
    /// Holds the key, the index and the sites. Never inside the share.
    pub state: PathBuf,
    /// Holds the passwords a share keeps out of its files.
    pub passwords: PathBuf,
    /// A prepared PXE folder, as `rdt pxe serve --no-run` makes it.
    pub boot: Option<PathBuf>,
    /// Holds `rdt-linux-x64` and `rdt-linux-arm64` for new agents.
    pub programs: PathBuf,
    /// Where a new agent gets the program from when it is not in `programs`.
    pub image: String,
    /// `host:port` under which the agents find this master. Empty: the bound address.
    pub address: String,
    /// Shared with the web server, which serves the PCs of the main share.
    pub screens: Arc<screens::Screens>,
    /// Further names of the share that scripts use, such as `\\alias\Deploy$`.
    pub aliases: Vec<String>,
}

pub struct Master {
    options: Options,
    pub identity: Identity,
    index: Mutex<Index>,
    views: views::Views,
    pub sites: Sites,
    known_programs: programs::Programs,
    pub screens: Arc<screens::Screens>,
    last: Mutex<ScanState>,
    /// A file no longer matches the index: look at the whole share now.
    stale: AtomicBool,
    reports: Box<ReportSink>,
    audit: Box<Audit>,
    /// Key of `password_mark`, new with each start.
    mark: String,
}

#[derive(Debug, Clone, Default)]
pub struct ScanState {
    pub scan: Scan,
    pub finished: u64,
    pub running: bool,
    pub error: String,
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

/// Whether to look at the whole share now. `last`: how long ago the last such look ended, and how long it took.
fn full_look(last: Option<(Duration, Duration)>, wanted: bool) -> bool {
    last.is_none_or(|(ago, took)| ago >= FULL_EVERY || (wanted && ago >= FULL_AGAIN.max(took * 2)))
}

/// Where the state is kept unless the operator says otherwise.
pub fn default_state() -> PathBuf {
    if cfg!(windows) {
        let base = std::env::var_os("ProgramData").unwrap_or_else(|| r"C:\ProgramData".into());
        PathBuf::from(base).join("RDT").join("site-agents")
    } else {
        PathBuf::from("/var/lib/rdt/site-agents")
    }
}

impl Master {
    pub fn open(options: Options, reports: Box<ReportSink>, audit: Box<Audit>) -> io::Result<Arc<Self>> {
        // It holds the key of this server.
        private_dir_outside(&options.state, std::slice::from_ref(&options.share))
            .map_err(|e| io::Error::new(e.kind(), format!("{}: {e}", options.state.display())))?;
        let index = Index::open(&options.state.join("index.db"), &options.share, options.boot.as_deref())?;
        Ok(Arc::new(Master {
            identity: Identity::load_or_create(&options.state, "rdt-master")?,
            sites: Sites::open(&options.state.join("sites.db"))?,
            index: Mutex::new(index),
            views: views::Views::default(),
            known_programs: programs::Programs::default(),
            screens: options.screens.clone(),
            last: Mutex::default(),
            stale: AtomicBool::new(false),
            options,
            reports,
            audit,
            mark: crate::util::random_hex(32),
        }))
    }

    pub fn scan_state(&self) -> ScanState {
        lock(&self.last).clone()
    }

    pub fn totals(&self) -> io::Result<[(u64, u64); 2]> {
        lock(&self.index).totals()
    }

    fn view(&self, site: &str) -> io::Result<Arc<views::SiteView>> {
        self.views.get(&self.index, &self.options.share, site)
    }

    /// The applications, sequences and images this site gets. `None` before the first look at the share.
    pub fn received(&self, site: &str) -> io::Result<Option<views::Received>> {
        if lock(&self.index).generation()? == 0 {
            return Ok(None);
        }
        Ok(Some(self.view(site)?.received.clone()))
    }

    pub fn remove_site(&self, id: &str) -> io::Result<()> {
        self.sites.remove(id)?;
        self.views.forget(id);
        Ok(())
    }

    /// Hash of the boot image agents should have, empty for none.
    pub fn boot_image(&self) -> io::Result<String> {
        lock(&self.index).boot_image()
    }

    pub fn has_boot_files(&self) -> bool {
        self.options.boot.is_some()
    }

    /// The code an agent joins with: the certificate it must find, and a secret for one use.
    pub fn new_code(
        &self,
        name: &str,
        settings: crate::protocol::SiteSettings,
        install: install::Install,
    ) -> io::Result<(String, u64)> {
        let (secret, expires) = self.sites.new_code(name, settings, install)?;
        Ok((format!("{}-{secret}", self.identity.fingerprint()), expires))
    }

    /// The command that turns a fresh Linux machine into the agent of this code.
    pub fn install_command(&self, code: &str) -> io::Result<String> {
        let secret = code.rsplit('-').next().unwrap_or_default();
        Ok(install::command(
            &self.options.address,
            &self.identity.curl_pin()?,
            secret,
        ))
    }

    /// Kinds of machines this server has the program for.
    pub fn programs(&self) -> Vec<&'static str> {
        install::MACHINES
            .into_iter()
            .filter(|machine| install::program(&self.options.programs, machine).is_some())
            .collect()
    }

    /// The same with version and signature, for updates.
    pub fn program_states(&self) -> Vec<programs::ProgramState> {
        self.known_programs.list(&self.options.programs)
    }

    pub fn image(&self) -> &str {
        &self.options.image
    }

    fn install(&self, path: &str) -> Result<Response, Failure> {
        let (secret, machine) = path.split_once('/').unwrap_or((path, ""));
        let Some(wanted) = self.sites.install(secret) else {
            std::thread::sleep(Duration::from_secs(1));
            return Err(Response::error(403, "the code is wrong, used or older than 15 minutes").into());
        };
        if machine.is_empty() {
            let text = install::script(&self.options, &self.identity, secret, &wanted)?;
            return Ok(Response {
                status: 200,
                kind: "text/x-shellscript",
                body: Body::Bytes(text.into_bytes()),
            });
        }
        let found = install::MACHINES
            .into_iter()
            .find(|m| *m == machine)
            .and_then(|m| install::program(&self.options.programs, m));
        let Some(file) = found else {
            return Err(Response::error(404, "this server has no program for that machine").into());
        };
        let file = File::open(file)?;
        let size = file.metadata()?.len();
        Ok(Response {
            status: 200,
            kind: "application/octet-stream",
            body: Body::File(file, 0, size),
        })
    }

    pub fn scan(&self, quick: bool, stop: &AtomicBool) -> io::Result<Scan> {
        lock(&self.last).running = true;
        // Its own connection: agents get answers from the last generation meanwhile.
        let result = Index::open(
            &self.options.state.join("index.db"),
            &self.options.share,
            self.options.boot.as_deref(),
        )
        .and_then(|mut index| index.scan(quick, stop));
        let mut last = lock(&self.last);
        last.running = false;
        match &result {
            Ok(scan) => {
                last.error.clear();
                last.finished = now();
                // A quick look says nothing about the rest of the share.
                if !quick || last.scan.generation == 0 {
                    last.scan = scan.clone();
                }
                last.scan.generation = scan.generation;
            }
            Err(error) => last.error = error.to_string(),
        }
        result
    }

    /// Scan now, then keep looking. Blocks the calling thread.
    pub fn watch(&self, stop: &AtomicBool) {
        let mut full: Option<(Instant, Duration)> = None;
        let mut quick = Instant::now();
        let mut folders = Vec::new();
        while !stop.load(Ordering::Relaxed) {
            let minute = quick.elapsed() >= QUICK_EVERY;
            // New content comes together with the catalog that names it.
            if minute && content::folders(&self.options.share) != folders {
                self.stale.store(true, Ordering::Release);
            }
            let last = full.map(|(ended, took)| (ended.elapsed(), took));
            let due = full_look(last, self.stale.load(Ordering::Acquire));
            if due || minute {
                let started = Instant::now();
                if due {
                    self.stale.store(false, Ordering::Release);
                    folders = content::folders(&self.options.share);
                }
                if let Err(error) = self.scan(!due, stop) {
                    eprintln!("rdt: site agents: cannot index the share: {error}");
                }
                quick = Instant::now();
                if due {
                    full = Some((quick, quick - started));
                }
            }
            std::thread::sleep(Duration::from_millis(500));
        }
    }

    /// Start indexing and answering. Returns the address it listens on.
    pub fn start(self: &Arc<Self>, bind: SocketAddr, stop: Arc<AtomicBool>) -> io::Result<SocketAddr> {
        let listener = TcpListener::bind(bind)
            .map_err(|e| io::Error::new(e.kind(), format!("cannot listen for site agents on {bind}: {e}")))?;
        let address = listener.local_addr()?;
        let config = self.identity.server_config()?;
        let (watcher, watching) = (self.clone(), stop.clone());
        std::thread::spawn(move || watcher.watch(&watching));
        let master = self.clone();
        std::thread::spawn(move || {
            let admitting = master.clone();
            let limits = Limits {
                body: MAX_BODY,
                admit: Box::new(move |request| {
                    matches!(admitting.sites.authenticate(request.bearer()), Ok(Access::Site(_)))
                }),
            };
            let handler = Arc::new(move |request: Request| master.answer(request));
            if let Err(error) = serve(listener, config, handler, limits, stop) {
                eprintln!("rdt: site agents: the listener stopped: {error}");
            }
        });
        Ok(address)
    }

    pub fn answer(&self, request: Request) -> Response {
        match self.route(&request) {
            Ok(response) | Err(Failure::Answer(response)) => response,
            Err(Failure::Error(error)) => {
                eprintln!("rdt: site agents: {} {}: {error}", request.method, request.path);
                // The reason can name paths of the server: it stays in its log.
                Response::error(500, "the master could not answer: see its log")
            }
        }
    }

    fn route(&self, request: &Request) -> Result<Response, Failure> {
        if let ("GET", Some(path)) = (request.method.as_str(), request.path.strip_prefix("/install/")) {
            return self.install(path);
        }
        let path = request
            .path
            .strip_prefix("/agent/v1/")
            .ok_or_else(|| Response::error(404, "not found"))?;
        if (request.method.as_str(), path) == ("POST", "join") {
            return self.join(request);
        }
        let id = match self.sites.authenticate(request.bearer())? {
            Access::Site(id) => id,
            Access::Unknown => return Err(Response::error(401, "this agent is unknown or blocked").into()),
            Access::Pending => {
                return Err(
                    Response::error(403, "an administrator must approve this agent on the page \"Sites\"").into(),
                )
            }
        };
        match (request.method.as_str(), path) {
            ("GET", "manifest") => {
                let since = request.query.get("since").and_then(|s| s.parse().ok()).unwrap_or(0);
                let after = request.query.get("after").map(String::as_str);
                if lock(&self.index).generation()? == 0 {
                    return Ok(Response::json(200, &lock(&self.index).unfinished()?));
                }
                let view = self.view(&id)?;
                let page = lock(&self.index).manifest(since, after, &view)?;
                Ok(Response::json(200, &page))
            }
            ("GET", path) if path.starts_with("objects/") => {
                self.object(&path["objects/".len()..], request, &*self.view(&id)?)
            }
            ("POST", "status") => {
                let status: StatusReport = request.json()?;
                let site = self
                    .sites
                    .get(&id)?
                    .ok_or_else(|| Response::error(401, "this agent is unknown or blocked"))?;
                self.sites.report(&id, &status)?;
                let before = &site.status.program;
                if is_hash(before) && is_hash(&status.program) && *before != status.program {
                    let version: String = status
                        .version
                        .chars()
                        .filter(|c| c.is_ascii_graphic())
                        .take(40)
                        .collect();
                    let hash = &status.program[..12];
                    (self.audit)(&site.name, &format!("runs another program now: rdt {version} ({hash})"));
                }
                let offer = self
                    .known_programs
                    .offer(&self.options.programs, &status.machine, site.settings.update);
                let password = self.password_mark(site.settings.keep_admin_password);
                Ok(Response::json(
                    200,
                    &Orders {
                        time: now(),
                        settings: site.settings,
                        generation: lock(&self.index).generation()?,
                        password,
                        share_roots: self.share_roots(),
                        // Everything else goes on when its file cannot be read. The page tells why.
                        program: offer.unwrap_or_default(),
                    },
                ))
            }
            ("GET", "program") => {
                let get = |name: &str| request.query.get(name).map_or("", String::as_str);
                let found = self
                    .known_programs
                    .open(&self.options.programs, get("machine"), get("hash"))?;
                let Some((file, size)) = found else {
                    return Err(Response::error(409, "this version of the program is gone").into());
                };
                let start = request.range_start().unwrap_or(0);
                if start >= size {
                    return Err(Response::error(416, "behind the end of the file").into());
                }
                Ok(Response {
                    status: 200,
                    kind: "application/octet-stream",
                    body: Body::File(file, start, size),
                })
            }
            ("POST", "events") => {
                let report: Report = request.json()?;
                Ok(match (self.reports)(&self.name(&id)?, report) {
                    Ok(value) => Response::json(200, &value),
                    Err((status, message)) => Response::error(status, &message),
                })
            }
            ("GET", "screens") => {
                // Answered when it changes, or after a while: the agent asks again at once.
                let known = request.query.get("known").map_or("", String::as_str);
                let site = self.name(&id)?;
                let started = Instant::now();
                loop {
                    let deployments = self.screens.wanted(&site);
                    if deployments.join(",") != known || started.elapsed() > HOLD {
                        return Ok(Response::json(200, &ScreensWanted { deployments }));
                    }
                    std::thread::sleep(Duration::from_millis(250));
                }
            }
            ("POST", "screen") => {
                let get = |name: &str| request.query.get(name).map_or("", String::as_str);
                let control = get("control") == "1";
                let site = self.name(&id)?;
                let answer = self
                    .screens
                    .put(&site, get("deployment"), &request.body, get("note"), control);
                Ok(Response::json(200, &answer))
            }
            ("POST", "secrets") => {
                let asked: SecretsRequest = request.json()?;
                let reason = if asked.deployment.is_empty() {
                    "read the administrator password to keep it".to_string()
                } else {
                    let id: String = asked.deployment.chars().filter(|c| !c.is_control()).take(80).collect();
                    format!("read the passwords of the rules for deployment {id}")
                };
                (self.audit)(&self.name(&id)?, &reason);
                Ok(Response::json(
                    200,
                    &SecretsReply {
                        secrets: self.secrets(&*self.view(&id)?)?,
                        offline: false,
                    },
                ))
            }
            _ => Err(Response::error(404, "not found").into()),
        }
    }

    fn name(&self, id: &str) -> io::Result<String> {
        Ok(self.sites.names()?.remove(id).unwrap_or_else(|| id.to_string()))
    }

    fn join(&self, request: &Request) -> Result<Response, Failure> {
        let asked: JoinRequest = request.json()?;
        let secret = asked.code.rsplit('-').next().unwrap_or_default();
        let Some(joined) = self.sites.join(secret, &request.peer.to_string(), &asked.host)? else {
            // Makes guessing slow. Codes are too long to guess anyway.
            std::thread::sleep(Duration::from_secs(1));
            return Err(Response::error(403, "the code is wrong, used or older than 15 minutes").into());
        };
        (self.audit)(&joined.name, &format!("joined from {}", request.peer));
        Ok(Response::json(
            201,
            &JoinReply {
                id: joined.id,
                key: joined.key,
                name: joined.name,
            },
        ))
    }

    fn object(&self, hash: &str, request: &Request, view: &views::SiteView) -> Result<Response, Failure> {
        if !is_hash(hash) {
            return Err(Response::error(400, "not a hash").into());
        }
        let object = lock(&self.index).object(hash, view)?;
        let start = request.range_start().unwrap_or(0);
        let kind = "application/octet-stream";
        match object {
            None => {
                self.stale.store(true, Ordering::Release);
                Err(Response::error(409, "this version of the file is gone").into())
            }
            // Said the same way: the agent then asks for its list, which does not have it any more.
            Some(Object::Withheld) => Err(Response::error(409, "this version of the file is gone").into()),
            Some(Object::Bytes(bytes)) if start <= bytes.len() as u64 => Ok(Response {
                status: if start == 0 { 200 } else { 206 },
                kind,
                body: Body::Bytes(bytes[start as usize..].to_vec()),
            }),
            Some(Object::File(path, size)) if start < size || start == 0 => match File::open(&path) {
                Ok(file) => Ok(Response {
                    status: 200,
                    kind,
                    body: Body::File(file, start, size),
                }),
                Err(error) => {
                    // The master answers, only this file is out of reach. The next scan names it on the page.
                    eprintln!("rdt: site agents: {}: {error}", path.display());
                    lock(&self.index).forget(hash)?;
                    self.stale.store(true, Ordering::Release);
                    Err(Response::error(409, "the master cannot read this file").into())
                }
            },
            Some(_) => Err(Response::error(416, "behind the end of the file").into()),
        }
    }

    /// Every name of this share in its own settings, and those the operator listed.
    fn share_roots(&self) -> Vec<String> {
        let read = |name: &str| rdt_share::settings::read_text(&self.options.share.join("Control").join(name));
        let rules = read("Bootstrap.ini").unwrap_or_default();
        let settings = read("Settings.xml").unwrap_or_default();
        let mut found: Vec<String> = self.options.aliases.clone();
        found.extend(
            rules
                .lines()
                .filter_map(|line| line.split_once('='))
                .filter(|(name, _)| name.trim().eq_ignore_ascii_case("DeployRoot"))
                .map(|(_, value)| value.to_string()),
        );
        if let Ok(document) = roxmltree::Document::parse(settings.trim_start_matches('\u{feff}')) {
            found.extend(
                document
                    .descendants()
                    .filter(|n| n.has_tag_name("UNCPath"))
                    .filter_map(|n| n.text().map(str::to_string)),
            );
        }
        let mut roots: Vec<String> = found
            .iter()
            .filter_map(|r| crate::site::rewrite::share_root(r))
            .collect();
        roots.sort_by_key(|r| r.to_lowercase());
        roots.dedup_by(|a, b| a.eq_ignore_ascii_case(b));
        roots
    }

    /// Read when asked, never stored: the index holds the files without them. Only of files the site has.
    fn secrets(&self, view: &views::SiteView) -> io::Result<Vec<Secret>> {
        // Whatever the filter takes out of a file must be handed out here, or a deployment misses it.
        let mut secrets = Vec::new();
        let mut names = rdt_share::passwords::files(&self.options.share)?;
        names.retain(|name| view.shows(name));
        for name in names.clone() {
            let found = match std::fs::read(self.options.share.join(Path::new(&name))) {
                Err(error) if error.kind() == io::ErrorKind::NotFound => continue,
                Err(error) => Err(error),
                Ok(bytes) => content::filter(&name, bytes).map(|(_, found)| found),
            };
            let found = match found {
                Ok(found) => found,
                // Without the rules nothing works. A broken old answer file must not stop every deployment.
                Err(error) if name.eq_ignore_ascii_case(RULES) => return Err(error),
                Err(error) => {
                    eprintln!("rdt: site agents: no passwords from {name}: {error}");
                    continue;
                }
            };
            if !name.eq_ignore_ascii_case("Control/Bootstrap.ini") {
                secrets.extend(found);
                continue;
            }
            // The PC signs in at the agent with the agent's own account.
            secrets.extend(
                found
                    .into_iter()
                    .filter(|s| !s.name.eq_ignore_ascii_case("UserPassword"))
                    .map(|s| Secret {
                        section: format!("{}{}", content::BOOTSTRAP, s.section),
                        ..s
                    }),
            );
        }
        // With passwords on request the files are empty, and the values are in the store of the server.
        if let Some(store) = Store::open(&self.options.share, &self.options.passwords)? {
            for name in names {
                match store.secrets(|stored| name.eq_ignore_ascii_case(stored)) {
                    Ok(found) => secrets.extend(found),
                    Err(error) if name.eq_ignore_ascii_case(RULES) => return Err(error),
                    Err(error) => eprintln!("rdt: site agents: no passwords for {name}: {error}"),
                }
            }
        }
        Ok(secrets)
    }

    /// Changes with the default administrator password, and tells nothing about it.
    fn password_mark(&self, keep: bool) -> String {
        if !keep {
            return String::new();
        }
        let rules = std::fs::read(self.options.share.join(RULES)).unwrap_or_default();
        let mut found = content::filter(RULES, rules)
            .map(|(_, found)| found)
            .unwrap_or_default();
        if let Ok(Some(store)) = Store::open(&self.options.share, &self.options.passwords) {
            found.extend(
                store
                    .secrets(|stored| RULES.eq_ignore_ascii_case(stored))
                    .unwrap_or_default(),
            );
        }
        let kept: Vec<Secret> = found
            .into_iter()
            .filter(|s| s.name.eq_ignore_ascii_case("AdminPassword"))
            .collect();
        crate::util::screen_token(&self.mark, &serde_json::to_string(&kept).unwrap_or_default())
    }
}

/// An answer that ends the request, or an error that only the log explains.
enum Failure {
    Answer(Response),
    Error(io::Error),
}

impl From<Response> for Failure {
    fn from(response: Response) -> Self {
        Failure::Answer(response)
    }
}

impl From<io::Error> for Failure {
    fn from(error: io::Error) -> Self {
        Failure::Error(error)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_whole_share_is_read_when_it_helps_and_not_all_the_time() {
        let (second, minute) = (Duration::from_secs(1), Duration::from_secs(60));
        assert!(full_look(None, false));
        assert!(!full_look(Some((minute * 14, second)), false) && full_look(Some((minute * 15, second)), false));
        // A file that is always open makes every agent ask every minute.
        assert!(!full_look(Some((minute, second)), true) && full_look(Some((minute * 2, second)), true));
        assert!(!full_look(Some((minute * 9, minute * 5)), true) && full_look(Some((minute * 10, minute * 5)), true));
    }
}
