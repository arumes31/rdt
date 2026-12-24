//! An agent that replaces its own program, with a master on this machine. The program is a text file.

use std::io;
use std::path::{Path, PathBuf};
use std::sync::atomic::AtomicBool;
use std::sync::{Arc, Mutex};

use rdt_agent::master::{Master, Options};
use rdt_agent::protocol::{SiteSettings, Updates};
use rdt_agent::release;
use rdt_agent::site::config::{join, Settings};
use rdt_agent::site::network::Network;
use rdt_agent::site::update::{guard, step, Host, CHECKS};
use rdt_agent::site::{Agent, Tools};
use rdt_agent::util::{now, sha256, unhex};

#[derive(Clone, Default)]
struct Device {
    program: PathBuf,
    key: String,
    calls: Arc<Mutex<Vec<String>>>,
    connected: Arc<AtomicBool>,
}

impl Device {
    fn note(&self, text: &str) -> io::Result<()> {
        self.calls.lock().unwrap().push(text.to_string());
        Ok(())
    }

    fn calls(&self) -> Vec<String> {
        std::mem::take(&mut self.calls.lock().unwrap())
    }
}

impl Host for Device {
    fn program(&self) -> Result<PathBuf, String> {
        Ok(self.program.clone())
    }
    fn keys(&self) -> Vec<Vec<u8>> {
        unhex(&self.key).into_iter().collect()
    }
    fn busy(&self, _: &Path) -> bool {
        self.connected.load(std::sync::atomic::Ordering::Relaxed)
    }
    fn try_out(&self, program: &Path) -> io::Result<()> {
        match std::fs::read(program)?.starts_with(b"broken") {
            true => Err(io::Error::other("no such format")),
            false => self.note("try"),
        }
    }
    fn start_guard(&self, previous: &Path, _: &Path) -> io::Result<()> {
        assert_eq!(std::fs::read(previous).unwrap(), std::fs::read(&self.program).unwrap());
        self.note("guard")
    }
    fn end_guard(&self) -> io::Result<()> {
        self.note("end")
    }
    fn restart(&self) -> io::Result<()> {
        self.note("restart")
    }
}

struct Site {
    dir: tempfile::TempDir,
    master: Arc<Master>,
    host: Device,
    private: String,
    id: String,
    audit: Arc<Mutex<Vec<String>>>,
}

impl Site {
    fn new(update: Updates) -> Self {
        let dir = tempfile::tempdir().unwrap();
        for folder in ["share/Control", "programs"] {
            std::fs::create_dir_all(dir.path().join(folder)).unwrap();
        }
        let audit = Arc::new(Mutex::new(Vec::new()));
        let log = audit.clone();
        let master = Master::open(
            Options {
                share: dir.path().join("share"),
                state: dir.path().join("master"),
                passwords: dir.path().join("passwords"),
                boot: None,
                programs: dir.path().join("programs"),
                image: "registry.example/rdt:latest".into(),
                address: "127.0.0.1:1".into(),
                screens: Arc::default(),
                aliases: Vec::new(),
            },
            Box::new(|_, _| Ok(serde_json::Value::Null)),
            Box::new(move |site, action| log.lock().unwrap().push(format!("{site}: {action}"))),
        )
        .unwrap();
        // The listener ends with the process.
        let address = master
            .start("127.0.0.1:0".parse().unwrap(), Arc::new(AtomicBool::new(false)))
            .unwrap();
        let settings = SiteSettings {
            update,
            ..SiteSettings::default()
        };
        let (code, _) = master.new_code("Branch", settings, Default::default()).unwrap();
        join(&dir.path().join("agent"), &address.to_string(), &code, false).unwrap();
        let id = master.sites.list().unwrap()[0].id.clone();
        master.sites.approve(&id).unwrap();
        let (private, key) = release::new_pair().unwrap();
        let program = dir.path().join("rdt");
        std::fs::write(&program, b"old program").unwrap();
        Site {
            host: Device {
                program,
                key,
                ..Device::default()
            },
            dir,
            master,
            private,
            id,
            audit,
        }
    }

    /// The process that the service starts.
    fn agent(&self) -> Arc<Agent> {
        let tools = Tools {
            network: Box::new(|_| {
                Ok(Network {
                    interface: "test".into(),
                    address: std::net::Ipv4Addr::LOCALHOST,
                    prefix: 8,
                    gateway: None,
                    leased: true,
                })
            }),
            update: Box::new(self.host.clone()),
            ..Tools::default()
        };
        let settings = Settings::read(Some(self.dir.path().join("agent")), |_| None).unwrap();
        let agent = Agent::open(settings, tools, Arc::new(AtomicBool::new(false))).unwrap();
        agent.round();
        agent
    }

    /// Put a program into the folder of the master.
    fn offer(&self, bytes: &[u8], version: Option<&str>) {
        let file = self
            .dir
            .path()
            .join("programs")
            .join(format!("rdt-linux-{}", release::machine()));
        std::fs::write(&file, bytes).unwrap();
        if let Some(version) = version {
            release::write(&file, &release::sign(&file, &self.private, version).unwrap()).unwrap();
        }
    }

    fn installed(&self) -> Vec<u8> {
        std::fs::read(&self.host.program).unwrap()
    }

    fn change(&self, update: Updates) {
        let settings = SiteSettings {
            update,
            ..SiteSettings::default()
        };
        self.master.sites.set_settings(&self.id, settings).unwrap();
    }

    fn guard(&self) {
        guard(&self.dir.path().join("agent"), &self.host).unwrap();
    }
}

#[test]
fn a_signed_program_replaces_the_old_one_when_no_pc_is_there() {
    let site = Site::new(Updates::Signed);
    site.offer(b"new program", Some("9.0.0"));
    let agent = site.agent();
    assert_eq!(
        site.master.sites.get(&site.id).unwrap().unwrap().status.program,
        sha256(b"old program")
    );

    // A deployment runs, then a PC sits in the wizard.
    agent.store.use_files("{1}", "PC-1", &[], now()).unwrap();
    step(&agent).unwrap();
    assert_eq!(agent.update.text(), "waits until no PC is connected");
    agent.store.alive("{1}", true, now()).unwrap();
    site.host.connected.store(true, std::sync::atomic::Ordering::Relaxed);
    step(&agent).unwrap();
    assert!(!agent.update.restarting() && site.installed() == b"old program");
    site.host.connected.store(false, std::sync::atomic::Ordering::Relaxed);
    step(&agent).unwrap();
    assert!(agent.update.restarting());
    assert_eq!(site.installed(), b"new program");
    assert_eq!(site.host.calls(), ["try", "guard"]);
    assert_eq!(
        std::fs::read(site.dir.path().join("rdt.previous")).unwrap(),
        b"old program"
    );

    // The new program reaches the master: the guard ends, and nothing is left to do.
    site.guard();
    let agent = site.agent();
    assert_eq!(site.host.calls(), ["end"]);
    step(&agent).unwrap();
    assert!(!agent.update.restarting() && agent.update.text().is_empty());
    let status = site.master.sites.get(&site.id).unwrap().unwrap().status;
    assert_eq!(status.program, sha256(b"new program"));
    assert!(status.problems.iter().all(|p| !p.starts_with("update")), "{status:?}");
    assert!(site
        .audit
        .lock()
        .unwrap()
        .iter()
        .any(|l| l.contains("runs another program now")));
}

#[test]
fn a_new_program_that_stays_silent_makes_room_for_the_old_one() {
    let site = Site::new(Updates::Any);
    site.offer(b"new program", None);
    step(&site.agent()).unwrap();
    assert_eq!(site.installed(), b"new program");
    site.host.calls();
    for _ in 0..=CHECKS {
        site.guard();
    }
    assert_eq!(site.installed(), b"old program");
    assert_eq!(site.host.calls(), ["restart", "end"]);

    let agent = site.agent();
    let error = step(&agent).unwrap_err().to_string();
    assert!(error.contains("went back to the last program"), "{error}");
    assert!(!agent.update.restarting() && site.installed() == b"old program");
    // Another program is another chance. So is turning updates off and on.
    site.offer(b"newer program", None);
    agent.round();
    step(&agent).unwrap();
    assert_eq!(site.installed(), b"newer program");
}

#[test]
fn an_agent_refuses_what_the_site_does_not_allow() {
    let site = Site::new(Updates::Off);
    site.offer(b"new program", Some("9.0.0"));
    let agent = site.agent();
    step(&agent).unwrap();
    assert_eq!(site.installed(), b"old program");

    // Older than this version, signed by somebody else, or not at all.
    site.change(Updates::Signed);
    site.offer(b"first program", Some("0.0.1"));
    agent.round();
    let error = step(&agent).unwrap_err().to_string();
    assert!(error.contains("older than"), "{error}");
    let stranger = Site {
        private: release::new_pair().unwrap().0,
        ..site
    };
    stranger.offer(b"foreign program", Some("9.0.0"));
    agent.round();
    let error = step(&agent).unwrap_err().to_string();
    assert!(error.contains("not signed with the release key"), "{error}");
    stranger.offer(b"plain program", None);
    agent.round();
    step(&agent).unwrap();
    assert_eq!(stranger.installed(), b"old program");

    // A program that does not run here never gets into its place, and is not tried again.
    stranger.change(Updates::Any);
    stranger.offer(b"broken", None);
    agent.round();
    for _ in 0..2 {
        let error = step(&agent).unwrap_err().to_string();
        assert!(error.contains("does not run on this machine"), "{error}");
    }
    assert_eq!(stranger.installed(), b"old program");
    assert!(!stranger.dir.path().join("rdt.new").exists());
    assert!(stranger.host.calls().is_empty());
}

#[test]
fn a_power_failure_before_the_switch_does_not_end_updates() {
    let site = Site::new(Updates::Any);
    site.offer(b"new program", None);
    step(&site.agent()).unwrap();
    // The record is written, but the file is still the old one and nobody watches it.
    std::fs::write(&site.host.program, b"old program").unwrap();
    site.host.calls();
    let agent = site.agent();
    step(&agent).unwrap();
    assert_eq!(site.installed(), b"new program");
    assert_eq!(site.host.calls(), ["end", "try", "guard"]);
}
