//! The agent replaces its own program with a newer one from the master.
//!
//! The admin allows it per site: only programs signed with the project's release key, or whatever the
//! master has in its folder. The switch happens while no PC is there. The old program stays beside
//! the new one, and a timer of the system runs it every minute: when the new program did not reach
//! the master after ten of these checks, the old one puts itself back. That works also when the new
//! program does not start at all, and after a restart of the box.

use std::fs::{File, OpenOptions};
use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};

use super::store::PRIVATE;
use super::{smb, Agent};
use crate::https::{percent_encode, Connection};
use crate::protocol::{ProgramOffer, Updates};
use crate::release;
use crate::util::{hash_file, unit_word, Hasher};

/// Name of the service, as `rdt service install agent` makes it.
pub const SERVICE: &str = "rdt-anywhere";
const GUARD: &str = "rdt-anywhere-guard";
const UNITS: &str = "/etc/systemd/system";
/// Checks of the guard, one a minute, until it goes back. A count and no time: the clock of a
/// Raspberry Pi jumps after a restart.
pub const CHECKS: u32 = 10;
/// A program that failed gets another try after a day, and no more than three in all.
const RETRY: u64 = 24 * 60 * 60;
const TRIES: u32 = 3;
const LOOK: Duration = Duration::from_secs(10);
/// A program is far smaller. Keeps a wrong file in the folder of the master from filling the disk.
const MAX_SIZE: u64 = 1024 * 1024 * 1024;

/// What an update needs from the box, replaced in tests.
pub trait Host: Send + Sync {
    /// The program the service runs, or why it cannot be replaced.
    fn program(&self) -> Result<PathBuf, String>;
    /// The keys that may sign a program.
    fn keys(&self) -> Vec<Vec<u8>>;
    /// Whether a PC is connected that did not ask for its build data yet.
    fn busy(&self, state: &Path) -> bool;
    /// Whether the new program runs on this box at all.
    fn try_out(&self, program: &Path) -> io::Result<()>;
    /// Run the old program every minute from now on, also after a restart.
    fn start_guard(&self, previous: &Path, state: &Path) -> io::Result<()>;
    fn end_guard(&self) -> io::Result<()>;
    fn restart(&self) -> io::Result<()>;
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
enum Phase {
    #[default]
    Idle,
    /// The new program is in its place and did not reach the master yet.
    Trial,
}

/// What the old and the new program tell each other, in a file.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
struct Record {
    phase: Phase,
    program: PathBuf,
    /// Hash of the new program.
    to: String,
    checks: u32,
    /// The last program that failed, how often, and when.
    failed: String,
    tries: u32,
    /// 0 until the agent, which knows the right time, looks at it.
    at: u64,
    why: String,
}

fn record_file(state: &Path) -> PathBuf {
    state.join(PRIVATE).join("update.json")
}

fn read_record(state: &Path) -> io::Result<Record> {
    match std::fs::read(record_file(state)) {
        Ok(bytes) => serde_json::from_slice(&bytes).map_err(io::Error::other),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(Record::default()),
        Err(error) => Err(error),
    }
}

fn write_record(state: &Path, record: &Record) -> io::Result<()> {
    rdt_share::mutation::write_atomic(&record_file(state), &serde_json::to_vec_pretty(record)?)
}

/// The old program, beside the one in use.
fn previous(program: &Path) -> PathBuf {
    let mut name = program.as_os_str().to_owned();
    name.push(".previous");
    name.into()
}

/// Copy a program beside `target` and put it there in one step. A running program cannot be
/// written to, but its name can go to another file.
fn put(source: &Path, target: &Path, expected: Option<&str>) -> io::Result<()> {
    let mut staged = target.as_os_str().to_owned();
    staged.push(".new");
    let staged = PathBuf::from(staged);
    stage(source, &staged, expected)?;
    std::fs::rename(&staged, target)
}

fn stage(source: &Path, staged: &Path, expected: Option<&str>) -> io::Result<()> {
    let _ = std::fs::remove_file(staged);
    let mut from = File::open(source)?;
    let mut to = File::create(staged)?;
    let mut hasher = Hasher::default();
    let mut buffer = vec![0u8; 256 * 1024];
    loop {
        let n = from.read(&mut buffer)?;
        if n == 0 {
            break;
        }
        hasher.update(&buffer[..n]);
        to.write_all(&buffer[..n])?;
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        to.set_permissions(std::fs::Permissions::from_mode(0o755))?;
    }
    to.sync_all()?;
    if expected.is_some_and(|hash| hasher.finish() != hash) {
        let _ = std::fs::remove_file(staged);
        return Err(io::Error::other("the program changed while it was copied"));
    }
    Ok(())
}

/// The updates of one agent.
pub struct Update {
    host: Box<dyn Host>,
    /// The program of this process and its hash, or why it stays as it is.
    own: Result<(PathBuf, String), String>,
    offer: Mutex<Option<ProgramOffer>>,
    text: Mutex<String>,
    restarting: AtomicBool,
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

impl Update {
    pub fn new(host: Box<dyn Host>) -> Self {
        // Now: later, the file of this name can be another program.
        let own = host.program().and_then(|path| match hash_file(&path) {
            Ok((_, hash)) => Ok((path, hash)),
            Err(error) => Err(format!("{}: {error}", path.display())),
        });
        Update {
            host,
            own,
            offer: Mutex::default(),
            text: Mutex::default(),
            restarting: AtomicBool::new(false),
        }
    }

    /// Hash of the running program, empty when it cannot be updated.
    pub fn own_hash(&self) -> String {
        self.own.as_ref().map(|(_, hash)| hash.clone()).unwrap_or_default()
    }

    /// What it does right now, for the page "Sites".
    pub fn text(&self) -> String {
        lock(&self.text).clone()
    }

    fn say(&self, text: &str) {
        let mut now = lock(&self.text);
        if *now != text {
            if !text.is_empty() {
                eprintln!("rdt-anywhere: update: {text}");
            }
            *now = text.to_string();
        }
    }

    /// The program was replaced: this process must end, and the service starts the new one.
    pub fn restarting(&self) -> bool {
        self.restarting.load(Ordering::Acquire)
    }

    /// The master answered. What it offers is looked at in the background: a download takes a while.
    pub(super) fn contacted(&self, state: &Path, offer: Option<ProgramOffer>) -> io::Result<()> {
        *lock(&self.offer) = offer;
        let mut record = read_record(state)?;
        if record.phase == Phase::Trial && record.to == self.own_hash() {
            record.phase = Phase::Idle;
            record.failed.clear();
            record.tries = 0;
            write_record(state, &record)?;
            self.host.end_guard()?;
            eprintln!(
                "rdt-anywhere: update: the new program {} works",
                env!("CARGO_PKG_VERSION")
            );
        }
        Ok(())
    }
}

/// Keep looking whether there is something to do.
pub(super) fn watch(agent: &Agent) {
    while !agent.stopping() && !agent.update.restarting() {
        let done = step(agent);
        if let Err(error) = &done {
            agent.update.say("");
            agent.problem("update", Some(error.to_string()));
        }
        let started = Instant::now();
        while started.elapsed() < LOOK && !agent.stopping() {
            std::thread::sleep(Duration::from_millis(250));
        }
    }
}

/// One look: download, wait for a quiet moment, replace.
pub fn step(agent: &Agent) -> io::Result<()> {
    let update = &agent.update;
    let state = &agent.settings.state;
    let allowed = agent.site_settings().update.min(agent.settings.update);
    let mut record = read_record(state)?;
    if record.phase == Phase::Trial && !update.own_hash().is_empty() && record.to != update.own_hash() {
        // The power failed between the record and the switch: the new program never started.
        record.phase = Phase::Idle;
        write_record(state, &record)?;
        update.host.end_guard()?;
    }
    if allowed == Updates::Off {
        // Turning it off and on again gives a program that failed another chance.
        if record.tries > 0 && record.phase != Phase::Trial {
            write_record(state, &Record::default())?;
        }
        update.say("");
        agent.problem("update", None);
        return Ok(());
    }
    let (program, own) = update.own.as_ref().map_err(|why| io::Error::other(why.clone()))?;
    let Some(offer) = lock(&update.offer).clone().filter(|offer| offer.hash != *own) else {
        update.say("");
        agent.problem("update", None);
        return Ok(());
    };
    if record.phase == Phase::Trial {
        // Not confirmed yet: one thing at a time.
        return Ok(());
    }
    if record.failed == offer.hash {
        if record.at == 0 {
            record.at = agent.time();
            write_record(state, &record)?;
        }
        if record.tries >= TRIES || agent.time() < record.at.saturating_add(RETRY) {
            update.say("");
            return Err(io::Error::other(record.why));
        }
    }
    check(agent, &offer, allowed)?;
    let file = download(agent, &offer)?;
    if !agent.store.running(agent.time())?.is_empty()
        || rdt_share::pxe_tftp::transfers() > 0
        || super::boot_http::busy()
        || update.host.busy(state)
    {
        update.say("waits until no PC is connected");
        agent.problem("update", None);
        return Ok(());
    }
    // Everything that can fail comes before the switch.
    let mut trial = program.as_os_str().to_owned();
    trial.push(".new");
    let trial = PathBuf::from(trial);
    stage(&file, &trial, Some(&offer.hash))?;
    if let Err(error) = update.host.try_out(&trial) {
        let _ = std::fs::remove_file(&trial);
        remember_failure(
            &mut record,
            &offer.hash,
            &format!("the new program does not run on this machine: {error}"),
        );
        // Another try on the same box would end the same way.
        record.tries = TRIES;
        write_record(state, &record)?;
        return Err(io::Error::other(record.why));
    }
    let old = previous(program);
    put(program, &old, Some(own))?;
    record.phase = Phase::Trial;
    record.program = program.clone();
    record.to = offer.hash.clone();
    record.checks = 0;
    write_record(state, &record)?;
    let switched = update
        .host
        .start_guard(&old, state)
        .and_then(|()| std::fs::rename(&trial, program));
    if let Err(error) = switched {
        record.phase = Phase::Idle;
        write_record(state, &record)?;
        let _ = std::fs::remove_file(&trial);
        let _ = update.host.end_guard();
        return Err(error);
    }
    let _ = std::fs::remove_file(&file);
    update.say("starts the new program");
    update.restarting.store(true, Ordering::Release);
    Ok(())
}

fn remember_failure(record: &mut Record, hash: &str, why: &str) {
    if record.failed != hash {
        record.failed = hash.to_string();
        record.tries = 0;
    }
    record.tries += 1;
    record.at = 0;
    record.why = why.to_string();
}

fn check(agent: &Agent, offer: &ProgramOffer, allowed: Updates) -> io::Result<()> {
    if offer.size == 0 || offer.size > MAX_SIZE {
        return Err(io::Error::other("the program on the server has an impossible size"));
    }
    if !crate::util::is_hash(&offer.hash) {
        return Err(io::Error::other("the server names no valid hash for its program"));
    }
    if allowed == Updates::Any {
        return Ok(());
    }
    let signature = offer
        .signature
        .as_ref()
        .ok_or_else(|| io::Error::other("the program on the server is not signed"))?;
    signature
        .check(&agent.update.host.keys(), release::machine(), &offer.hash)
        .map_err(io::Error::other)?;
    let own = env!("CARGO_PKG_VERSION");
    if release::version(&signature.version) < release::version(own) {
        return Err(io::Error::other(format!(
            "the signed program on the server is version {}, older than {own}",
            signature.version
        )));
    }
    Ok(())
}

/// Fetch the program unless it is there already. A cut download goes on where it stopped.
fn download(agent: &Agent, offer: &ProgramOffer) -> io::Result<PathBuf> {
    let folder = agent.settings.state.join(PRIVATE).join("update");
    std::fs::create_dir_all(&folder)?;
    let file = folder.join(&offer.hash);
    // What is left of other programs.
    for entry in std::fs::read_dir(&folder)?.flatten() {
        if entry.path() != file {
            let _ = std::fs::remove_file(entry.path());
        }
    }
    let have = std::fs::metadata(&file).map_or(0, |m| m.len());
    if have < offer.size {
        agent.update.say("downloads the new program");
        let mut connection = Connection::open(&agent.endpoint)?;
        let target = format!(
            "/agent/v1/program?machine={}&hash={}",
            release::machine(),
            percent_encode(&offer.hash)
        );
        let headers = [("Range", format!("bytes={have}-")), ("Connection", "close".into())];
        let answer = connection.send("GET", &target, &headers[usize::from(have == 0)..], b"")?;
        if !matches!(answer.status, 200 | 206) || answer.length != offer.size - have {
            let _ = std::fs::remove_file(&file);
            return Err(io::Error::other(format!(
                "the server does not hand out its program (HTTP {})",
                answer.status
            )));
        }
        let mut out = OpenOptions::new().create(true).append(true).open(&file)?;
        let mut piece = vec![0u8; 128 * 1024];
        loop {
            if agent.stopping() {
                return Err(io::Error::other("the agent is stopping"));
            }
            match connection.read_piece(&mut piece)? {
                0 => break,
                n => {
                    out.write_all(&piece[..n])?;
                    agent.downloads.wait_for_limit(n);
                }
            }
        }
        out.sync_all()?;
    }
    if hash_file(&file)?.1 != offer.hash {
        std::fs::remove_file(&file)?;
        return Err(io::Error::other(
            "the program arrived damaged. The next try is in a moment",
        ));
    }
    Ok(file)
}

/// `rdt agent guard`, run by the old program every minute: go back when the new one does not report.
pub fn guard(state: &Path, host: &dyn Host) -> io::Result<()> {
    let mut record = read_record(state)?;
    if record.phase != Phase::Trial {
        return host.end_guard();
    }
    record.checks += 1;
    write_record(state, &record)?;
    if record.checks <= CHECKS {
        return Ok(());
    }
    // Still a trial until the old program runs: when something fails here, the next minute tries again.
    put(&previous(&record.program), &record.program, None)?;
    host.restart()?;
    record.phase = Phase::Idle;
    let failed = record.to.clone();
    let why =
        format!("went back to the last program, because the new one did not reach the master within {CHECKS} minutes");
    remember_failure(&mut record, &failed, &why);
    write_record(state, &record)?;
    eprintln!("rdt-anywhere: update: {why}");
    host.end_guard()
}

/// The box with systemd.
pub struct Systemd;

fn systemctl(arguments: &[&str]) -> io::Result<String> {
    let output = Command::new("systemctl").args(arguments).output()?;
    if output.status.success() {
        return Ok(String::from_utf8_lossy(&output.stdout).trim().to_string());
    }
    Err(io::Error::other(format!(
        "systemctl {}: {}",
        arguments.join(" "),
        String::from_utf8_lossy(&output.stderr).trim()
    )))
}

fn units(previous: &Path, state: &Path) -> [(String, String); 2] {
    let word = |path: &Path| unit_word(&path.display().to_string());
    [
        (
            format!("{GUARD}.service"),
            format!(
                "[Unit]\nDescription=Goes back to the last rdt-anywhere program when the new one does not report\n\n\
                 [Service]\nType=oneshot\nExecStart={} agent guard --state {}\n",
                word(previous),
                word(state)
            ),
        ),
        (
            format!("{GUARD}.timer"),
            "[Unit]\nDescription=Checks every minute whether the new rdt-anywhere program reports\n\n\
             [Timer]\nOnActiveSec=60\nOnUnitActiveSec=60\nAccuracySec=5\n\n[Install]\nWantedBy=timers.target\n"
                .into(),
        ),
    ]
}

impl Host for Systemd {
    fn program(&self) -> Result<PathBuf, String> {
        let why = "only an agent that runs as the service rdt-anywhere can update itself";
        if !cfg!(target_os = "linux") || !Path::new("/run/systemd/system").is_dir() {
            return Err(why.into());
        }
        let id = systemctl(&["show", "--property=MainPID", "--value", SERVICE]).map_err(|e| e.to_string())?;
        if id != std::process::id().to_string() {
            return Err(why.into());
        }
        std::env::current_exe().map_err(|e| e.to_string())
    }

    fn keys(&self) -> Vec<Vec<u8>> {
        release::keys()
    }

    fn busy(&self, state: &Path) -> bool {
        // A PC in the wizard has a connection to the share, and nothing else shows it.
        let file = state.join(PRIVATE).join("samba").join("smb.conf");
        Command::new("smbstatus")
            .arg(format!("--configfile={}", file.display()))
            .arg("--processes")
            .output()
            .is_ok_and(|o| String::from_utf8_lossy(&o.stdout).contains(smb::USER))
    }

    fn try_out(&self, program: &Path) -> io::Result<()> {
        let mut child = Command::new(program)
            .arg("--help")
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()?;
        let mut out = child.stdout.take().expect("piped");
        let reader = std::thread::spawn(move || {
            let mut text = String::new();
            out.read_to_string(&mut text).map(|_| text)
        });
        let started = Instant::now();
        let status = loop {
            if let Some(status) = child.try_wait()? {
                break status;
            }
            if started.elapsed() > Duration::from_secs(20) {
                child.kill()?;
                child.wait()?;
                return Err(io::Error::other("it does not answer"));
            }
            std::thread::sleep(Duration::from_millis(100));
        };
        let text = reader.join().unwrap_or_else(|_| Ok(String::new()))?;
        if status.success() && text.contains("rdt agent run") {
            Ok(())
        } else {
            Err(io::Error::other(format!("it ends with {status} and knows no agent")))
        }
    }

    fn start_guard(&self, previous: &Path, state: &Path) -> io::Result<()> {
        for (name, text) in units(previous, state) {
            rdt_share::mutation::write_atomic(&Path::new(UNITS).join(name), text.as_bytes())?;
        }
        systemctl(&["daemon-reload"])?;
        systemctl(&["enable", "--now", &format!("{GUARD}.timer")]).map(drop)
    }

    fn end_guard(&self) -> io::Result<()> {
        let timer = format!("{GUARD}.timer");
        if !Path::new(UNITS).join(&timer).exists() {
            return Ok(());
        }
        systemctl(&["disable", "--now", &timer])?;
        for end in ["timer", "service"] {
            std::fs::remove_file(Path::new(UNITS).join(format!("{GUARD}.{end}")))?;
        }
        systemctl(&["daemon-reload"]).map(drop)
    }

    fn restart(&self) -> io::Result<()> {
        systemctl(&["restart", SERVICE]).map(drop)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Arc;

    #[derive(Default)]
    struct Quiet(Arc<Mutex<Vec<&'static str>>>);

    impl Host for Quiet {
        fn program(&self) -> Result<PathBuf, String> {
            Err("a test".into())
        }
        fn keys(&self) -> Vec<Vec<u8>> {
            Vec::new()
        }
        fn busy(&self, _: &Path) -> bool {
            false
        }
        fn try_out(&self, _: &Path) -> io::Result<()> {
            Ok(())
        }
        fn start_guard(&self, _: &Path, _: &Path) -> io::Result<()> {
            Ok(())
        }
        fn end_guard(&self) -> io::Result<()> {
            lock(&self.0).push("end");
            Ok(())
        }
        fn restart(&self) -> io::Result<()> {
            lock(&self.0).push("restart");
            Ok(())
        }
    }

    #[test]
    fn the_guard_goes_back_after_ten_silent_minutes_and_not_before() {
        let dir = tempfile::tempdir().unwrap();
        let state = dir.path().join("state");
        std::fs::create_dir_all(state.join(PRIVATE)).unwrap();
        let program = dir.path().join("rdt");
        std::fs::write(&program, b"new").unwrap();
        std::fs::write(previous(&program), b"old").unwrap();
        let trial = Record {
            phase: Phase::Trial,
            program: program.clone(),
            to: "n".into(),
            ..Record::default()
        };
        write_record(&state, &trial).unwrap();
        let host = Quiet::default();
        for _ in 0..CHECKS {
            guard(&state, &host).unwrap();
        }
        assert_eq!(std::fs::read(&program).unwrap(), b"new");
        assert!(lock(&host.0).is_empty());
        guard(&state, &host).unwrap();
        assert_eq!(std::fs::read(&program).unwrap(), b"old");
        assert_eq!(*lock(&host.0), ["restart", "end"]);
        let record = read_record(&state).unwrap();
        assert_eq!(
            (record.phase, record.failed.as_str(), record.tries),
            (Phase::Idle, "n", 1)
        );
        // Nothing left to do: it only ends itself.
        guard(&state, &host).unwrap();
        assert_eq!(*lock(&host.0), ["restart", "end", "end"]);
        assert_eq!(std::fs::read(&program).unwrap(), b"old");
    }

    #[test]
    fn a_failure_counts_per_program() {
        let mut record = Record::default();
        remember_failure(&mut record, "a", "one");
        record.at = 5;
        remember_failure(&mut record, "a", "two");
        assert_eq!((record.tries, record.at, record.why.as_str()), (2, 0, "two"));
        remember_failure(&mut record, "b", "three");
        assert_eq!((record.failed.as_str(), record.tries), ("b", 1));
    }

    #[test]
    fn the_timer_runs_the_old_program() {
        let [service, timer] = units(Path::new("/opt/my rdt.previous"), Path::new("/var/lib/x%"));
        assert_eq!(service.0, "rdt-anywhere-guard.service");
        assert!(service
            .1
            .contains("ExecStart=\"/opt/my rdt.previous\" agent guard --state \"/var/lib/x%%\"\n"));
        assert!(timer.1.contains("OnUnitActiveSec=60\n") && timer.1.contains("WantedBy=timers.target"));
    }
}
