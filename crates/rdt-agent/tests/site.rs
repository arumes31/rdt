//! A master and an agent on this machine, with a connection the test can cut.

use std::io::{self, Read, Write};
use std::net::{Ipv4Addr, Shutdown, SocketAddr, TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use rdt_agent::cert::client_config;
use rdt_agent::https::{call, refused, Endpoint};
use rdt_agent::master::{Master, Options};
use rdt_agent::protocol::{
    AliveRequest, LocalAccess, PrepareRequest, PrepareStatus, Report, SecretsReply, SecretsRequest, SiteSettings,
};
use rdt_agent::site::config::{join, Settings};
use rdt_agent::site::network::Network;
use rdt_agent::site::secrets::Seal;
use rdt_agent::site::{Agent, Tools};
use rdt_share::passwords::Store;

/// Stands for the VPN: passes bytes on, counts them, and can be cut.
struct Line {
    address: SocketAddr,
    cut: Arc<AtomicBool>,
    /// Cuts itself once after this many bytes from the master.
    cut_after: Arc<AtomicU64>,
    down: Arc<AtomicU64>,
}

impl Line {
    fn new(target: SocketAddr) -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let line = Line {
            address: listener.local_addr().unwrap(),
            cut: Arc::default(),
            cut_after: Arc::new(AtomicU64::new(u64::MAX)),
            down: Arc::default(),
        };
        let (cut, cut_after, down) = (line.cut.clone(), line.cut_after.clone(), line.down.clone());
        std::thread::spawn(move || {
            for client in listener.incoming().flatten() {
                if cut.load(Ordering::SeqCst) {
                    continue;
                }
                let server = TcpStream::connect(target).unwrap();
                let (cut, cut_after, down) = (cut.clone(), cut_after.clone(), down.clone());
                let (mut from_client, mut to_server) = (client.try_clone().unwrap(), server.try_clone().unwrap());
                std::thread::spawn(move || {
                    let _ = io::copy(&mut from_client, &mut to_server);
                    let _ = to_server.shutdown(Shutdown::Both);
                });
                std::thread::spawn(move || {
                    let (mut server, mut client) = (server, client);
                    let mut buffer = [0u8; 16 * 1024];
                    server.set_read_timeout(Some(Duration::from_millis(50))).unwrap();
                    loop {
                        if down.load(Ordering::SeqCst) >= cut_after.load(Ordering::SeqCst) {
                            cut.store(true, Ordering::SeqCst);
                        }
                        if cut.load(Ordering::SeqCst) {
                            break;
                        }
                        match server.read(&mut buffer) {
                            Ok(0) => break,
                            Ok(n) => {
                                down.fetch_add(n as u64, Ordering::SeqCst);
                                if client.write_all(&buffer[..n]).is_err() {
                                    break;
                                }
                            }
                            Err(e) if matches!(e.kind(), io::ErrorKind::WouldBlock | io::ErrorKind::TimedOut) => {}
                            Err(_) => break,
                        }
                    }
                    let _ = client.shutdown(Shutdown::Both);
                    let _ = server.shutdown(Shutdown::Both);
                });
            }
        });
        line
    }
}

struct Mirror;

impl Seal for Mirror {
    fn seal(&self, plain: &[u8]) -> io::Result<Vec<u8>> {
        Ok(plain.iter().map(|b| !b).collect())
    }

    fn open(&self, sealed: &[u8]) -> io::Result<Vec<u8>> {
        self.seal(sealed)
    }
}

struct Site {
    dir: tempfile::TempDir,
    master: Arc<Master>,
    line: Line,
    agent: Arc<Agent>,
    stop: Arc<AtomicBool>,
    reports: Arc<Mutex<Vec<(String, Report)>>>,
    /// The kind of report the master refuses, and its answer.
    refuse: Arc<Mutex<(String, u16)>>,
    /// How often the boot image was made.
    patched: Arc<AtomicU64>,
    audit: Arc<Mutex<Vec<String>>>,
}

impl Drop for Site {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        // Let the threads leave the folder before it is removed.
        std::thread::sleep(Duration::from_millis(700));
    }
}

fn write(root: &Path, path: &str, bytes: &[u8]) {
    let path = root.join(path);
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(path, bytes).unwrap();
}

/// The catalogs of the test share: applications A and B and the sequence W, each with the sites that get it.
fn release(share: &Path, a: &str, b: &str, w: &str) {
    let app = |name: &str, sites: &str| {
        format!(
            r#"<application guid="{{{name}}}" enable="True"><Name>{name}</Name><Source>.\Applications\{name}</Source><CommandLine>setup.exe</CommandLine><Sites>{sites}</Sites></application>"#
        )
    };
    let apps = format!("<applications>{}{}</applications>", app("a", a), app("b", b));
    write(share, "Control/Applications.xml", apps.as_bytes());
    let systems =
        br#"<oss><os guid="{1}"><Name>W</Name><ImageFile>.\Operating Systems\W\install.wim</ImageFile></os></oss>"#;
    write(share, "Control/OperatingSystems.xml", systems);
    let sequences = format!(r#"<tss><ts guid="{{2}}"><Name>W</Name><ID>W</ID><Sites>{w}</Sites></ts></tss>"#);
    write(share, "Control/TaskSequences.xml", sequences.as_bytes());
    let body = br#"<sequence><step type="BDD_InstallOS" name="I"><defaultVarList><variable name="OSGUID">{1}</variable></defaultVarList></step></sequence>"#;
    write(share, "Control/W/TS.xml", body);
}

fn content(size: usize, seed: u8) -> Vec<u8> {
    (0..size).map(|i| (i % 251) as u8 ^ seed).collect()
}

fn until(what: &str, mut done: impl FnMut() -> bool) {
    let started = Instant::now();
    while !done() {
        assert!(started.elapsed() < Duration::from_secs(40), "{what} takes too long");
        std::thread::sleep(Duration::from_millis(50));
    }
}

impl Site {
    fn new(settings: SiteSettings) -> Self {
        let dir = tempfile::tempdir().unwrap();
        let share = dir.path().join("share");
        let boot = dir.path().join("pxe");
        write(
            &share,
            "Control/CustomSettings.ini",
            b"[Default]\r\nAdminPassword=Example-1\r\nDomainAdminPassword=Example-2\r\n",
        );
        write(
            &share,
            "Control/Bootstrap.ini",
            b"[Settings]\r\nPriority=Default\r\n[Default]\r\nDeployRoot=\\\\main\\Deploy$\r\nUserPassword=Example-3\r\n",
        );
        write(
            &share,
            "Control/W/Unattend.xml",
            b"<unattend><AdministratorPassword><Value>Example-4</Value></AdministratorPassword></unattend>",
        );
        release(&share, "all", "all", "all");
        write(&share, "Scripts/a.ps1", b"script");
        write(&share, "Operating Systems/W/install.wim", &content(6_000_000, 1));
        write(&share, "Applications/A/setup.exe", &content(400_000, 2));
        write(
            &share,
            "Applications/A/run.cmd",
            br"start \\ALIAS\Deploy$\Applications\B\setup.exe",
        );
        write(
            &share,
            "Scripts/b.cmd",
            br"start \\main\Deploy$\Applications\B\setup.exe",
        );
        write(&share, "Applications/B/setup.exe", &content(300_000, 3));
        write(&share, "DriverPacks/Lenovo/21AB/DriverPack.txt", b"pack");
        write(&share, "DriverPacks/Lenovo/21AB/net/e.inf", b"inf");
        write(&share, "DriverPacks/Lenovo/21AB/net/e.sys", &content(100_000, 4));
        write(&boot, "bootmgfw.efi", b"manager");
        write(&boot, "sources/boot.wim", b"image 1 Example-5");

        let (reports, audit) = (Arc::new(Mutex::new(Vec::new())), Arc::new(Mutex::new(Vec::new())));
        let (sink, log) = (reports.clone(), audit.clone());
        let refuse: Arc<Mutex<(String, u16)>> = Arc::default();
        let refusing = refuse.clone();
        let master = Master::open(
            Options {
                share,
                state: dir.path().join("master"),
                passwords: dir.path().join("passwords"),
                boot: Some(boot),
                programs: dir.path().join("programs"),
                image: "registry.example/rdt:latest".into(),
                address: "127.0.0.1:1".into(),
                screens: Arc::default(),
                aliases: vec![r"\\alias\Deploy$".into()],
            },
            Box::new(move |site, report| {
                let (kind, status) = refusing.lock().unwrap().clone();
                if kind == report.kind {
                    return Err((status, "not now".into()));
                }
                sink.lock().unwrap().push((site.to_string(), report));
                Ok(serde_json::json!({ "id": "1" }))
            }),
            Box::new(move |site, action| log.lock().unwrap().push(format!("{site}: {action}"))),
        )
        .unwrap();
        let stop = Arc::new(AtomicBool::new(false));
        let address = master.start("127.0.0.1:0".parse().unwrap(), stop.clone()).unwrap();
        until("the first index", || master.scan_state().scan.generation == 1);

        let line = Line::new(address);
        let (code, _) = master.new_code("Branch", settings, Default::default()).unwrap();
        let state = dir.path().join("agent");
        join(&state, &line.address.to_string(), &code, false).unwrap();
        assert!(join(&state, &line.address.to_string(), &code, false).is_err());
        let patched = Arc::new(AtomicU64::new(0));
        let patching = patched.clone();
        let tools = Tools {
            seal: Box::new(Mirror),
            patch: Box::new(move |image, settings| {
                patching.fetch_add(1, Ordering::SeqCst);
                // Like the real tool, it leaves nothing of the replaced file in the image.
                let text = String::from_utf8(std::fs::read(image)?).unwrap();
                if text.starts_with("broken") {
                    return Err(io::Error::other("wimlib cannot read it"));
                }
                let mut bytes = text.replace("Example-5", "").into_bytes();
                bytes.extend(std::fs::read(settings)?);
                std::fs::write(image, bytes)
            }),
            network: Box::new(|_| {
                Ok(Network {
                    interface: "test".into(),
                    address: Ipv4Addr::LOCALHOST,
                    prefix: 8,
                    gateway: None,
                    leased: true,
                })
            }),
            ..Tools::default()
        };
        let id = master.sites.list().unwrap()[0].id.clone();
        master.sites.approve(&id).unwrap();
        let settings = Settings::read(Some(state), |_| None).unwrap();
        let agent = Agent::open(settings, tools, stop.clone()).unwrap();
        agent.start("127.0.0.1:0".parse().unwrap()).unwrap();
        let site = Site {
            dir,
            master,
            line,
            agent,
            stop,
            reports,
            refuse,
            patched,
            audit,
        };
        until("the first synchronization", || {
            site.shared("Scripts/a.ps1").is_file()
                && site.shared(".rdt-agent/client.json").is_file()
                && site.agent.boot_folder().is_dir()
        });
        site
    }

    fn shared(&self, path: &str) -> PathBuf {
        self.dir.path().join("agent/share").join(path)
    }

    /// Connect as a PC does: with nothing but the file on the share.
    fn local(&self) -> Endpoint {
        let access: LocalAccess =
            serde_json::from_slice(&std::fs::read(self.shared(".rdt-agent/client.json")).unwrap()).unwrap();
        Endpoint {
            address: format!("{}:{}", access.address, access.port),
            config: client_config(&access.fingerprint).unwrap(),
            headers: vec![("Authorization".into(), format!("Bearer {}", access.key))],
        }
    }

    fn prepare(&self, id: &str, paths: &[&str]) -> PrepareStatus {
        let request = PrepareRequest {
            deployment: id.into(),
            computer: "PC-1".into(),
            paths: paths.iter().map(ToString::to_string).collect(),
            optional: vec![r"Operating Systems\W\$OEM$".into()],
        };
        call(&self.local(), "POST", "/prepare", Some(&request)).unwrap()
    }

    fn state(&self, id: &str) -> PrepareStatus {
        call::<(), _>(&self.local(), "GET", &format!("/prepare?deployment={id}"), None).unwrap()
    }

    fn finished(&self, id: &str) -> PrepareStatus {
        until("the preparation", || {
            !matches!(self.state(id).state.as_str(), "running" | "waiting")
        });
        self.state(id)
    }

    fn same(&self, path: &str) -> bool {
        std::fs::read(self.shared(path)).unwrap() == std::fs::read(self.dir.path().join("share").join(path)).unwrap()
    }

    fn secrets(&self) -> io::Result<SecretsReply> {
        let request = SecretsRequest {
            deployment: "{1}".into(),
        };
        call(&self.local(), "POST", "/secrets", Some(&request))
    }
}

/// Every file of a folder, to look for passwords in it.
fn all_bytes(folder: &Path, out: &mut Vec<u8>) {
    for entry in std::fs::read_dir(folder).unwrap().flatten() {
        if entry.path().is_dir() {
            all_bytes(&entry.path(), out);
        } else {
            out.extend(std::fs::read(entry.path()).unwrap_or_default());
        }
    }
}

#[test]
fn a_site_fetches_what_a_deployment_needs_and_nothing_twice() {
    let site = Site::new(SiteSettings::default());
    // Rules and metadata are there, content is not.
    assert!(site.shared("DriverPacks/Lenovo/21AB/net/e.inf").is_file());
    assert!(!site.shared("DriverPacks/Lenovo/21AB/net/e.sys").exists());
    assert!(!site.shared("Applications").exists() && !site.shared("Operating Systems").exists());
    let boot = std::fs::read_to_string(site.agent.boot_folder().join("sources/boot.wim")).unwrap();
    assert!(boot.starts_with("image 1") && boot.contains(r"DeployRoot=\\127.0.0.1\Deploy$"));

    // The line is cut in the middle of the image, and comes back.
    let before = site.line.down.load(Ordering::SeqCst);
    site.line.cut_after.store(before + 2_000_000, Ordering::SeqCst);
    let first = site.prepare(
        "{1}",
        &[
            r"Operating Systems\W\install.wim",
            "Applications/A",
            r".\DriverPacks\Lenovo\21AB",
        ],
    );
    assert_eq!(first.state, "running");
    until("the wait", || site.state("{1}").state == "waiting");
    let waiting = site.state("{1}");
    assert!(
        waiting.message.contains("Operating Systems/W/install.wim"),
        "{waiting:?}"
    );
    assert_eq!((waiting.total_bytes, waiting.download_bytes), (6_500_053, 6_500_046));
    assert!(!site.shared("Operating Systems/W/install.wim").exists());
    site.line.cut_after.store(u64::MAX, Ordering::SeqCst);
    site.line.cut.store(false, Ordering::SeqCst);
    let done = site.finished("{1}");
    assert_eq!((done.state.as_str(), done.done_bytes), ("ready", 6_500_053), "{done:?}");
    for path in [
        "Operating Systems/W/install.wim",
        "Applications/A/setup.exe",
        "DriverPacks/Lenovo/21AB/net/e.sys",
    ] {
        assert!(site.same(path), "{path}");
    }
    assert!(!site.shared("Applications/B").exists());
    // Scripts name the share they are in, whatever name of the main share they were written with.
    for path in ["Applications/A/run.cmd", "Scripts/b.cmd"] {
        assert_eq!(
            std::fs::read_to_string(site.shared(path)).unwrap(),
            r"start \\127.0.0.1\Deploy$\Applications\B\setup.exe"
        );
    }
    let used = site.line.down.load(Ordering::SeqCst) - before;
    assert!(used < 6_500_000 * 13 / 10, "resumed instead of started again: {used}");

    // The second PC needs no download, also without the master.
    site.line.cut.store(true, Ordering::SeqCst);
    site.prepare("{2}", &["Operating Systems/W", "Applications/A"]);
    let second = site.finished("{2}");
    assert_eq!((second.state.as_str(), second.download_bytes), ("ready", 0));
    site.line.cut.store(false, Ordering::SeqCst);

    site.prepare("{3}", &["Applications/None"]);
    let unknown = site.finished("{3}");
    assert_eq!(unknown.state, "failed");
    assert!(unknown.message.contains("Applications/None"));

    // Cancelling names no error, and keeps the PC's list from being asked again.
    call::<_, ()>(
        &site.local(),
        "POST",
        "/alive",
        Some(&AliveRequest {
            deployment: "{1}".into(),
            finished: true,
        }),
    )
    .unwrap();
    let error = call::<(), PrepareStatus>(&site.local(), "GET", "/prepare?deployment=%7B1%7D", None).unwrap_err();
    assert_eq!(refused(&error), Some(404));
}

#[test]
fn a_site_gets_only_what_is_released_for_it() {
    let site = Site::new(SiteSettings::default());
    let share = site.dir.path().join("share");
    let id = site.master.sites.list().unwrap()[0].id.clone();
    let release = |a: &str, b: &str, w: &str| {
        release(&share, a, b, w);
        site.master.scan(false, &AtomicBool::new(false)).unwrap();
        site.agent.round();
    };
    let catalog = |name: &str| std::fs::read_to_string(site.shared(&format!("Control/{name}.xml"))).unwrap();
    let answers = |site: &Site| {
        let all = site.secrets().unwrap().secrets;
        all.iter().filter(|s| s.section.starts_with("answer:")).count()
    };
    assert_eq!(answers(&site), 1);

    // B goes to another site only, and nobody gets the sequence.
    release(&id, "0123456789abcdef", "");
    until("the new catalog", || !catalog("Applications").contains("{b}"));
    until("the end of the sequence", || !site.shared("Control/W").exists());
    assert!(catalog("Applications").contains("{a}") && !catalog("Applications").contains("Sites"));
    until("the other catalogs", || {
        !catalog("TaskSequences").contains("<ID>") && !catalog("OperatingSystems").contains("{1}")
    });
    assert_eq!(answers(&site), 0);
    let received = site.master.received(&id).unwrap().unwrap();
    assert_eq!(
        (received.applications, received.bytes),
        (vec!["a".to_string()], 400_046)
    );
    for path in ["Applications/B", "Operating Systems/W"] {
        site.prepare("{1}", &[path]);
        let refused = site.finished("{1}");
        assert!(refused.message.contains("does not have"), "{refused:?}");
    }

    // The agent itself asks the master, past its own list.
    let master = site.agent.membership.endpoint().unwrap();
    let list: serde_json::Value = call::<(), _>(&master, "GET", "/agent/v1/manifest?since=0", None).unwrap();
    let list = list.to_string();
    assert!(list.contains("Applications/A/setup.exe"));
    for hidden in ["Applications/B", "Operating Systems", "Control/W/"] {
        assert!(!list.contains(hidden), "{hidden}");
    }
    let hash_of = |path: &str| rdt_agent::util::sha256(&std::fs::read(share.join(path)).unwrap());
    for hidden in [
        "Applications/B/setup.exe",
        "Control/Applications.xml",
        "Control/W/TS.xml",
    ] {
        let target = format!("/agent/v1/objects/{}", hash_of(hidden));
        let error = call::<(), serde_json::Value>(&master, "GET", &target, None).unwrap_err();
        assert_eq!(refused(&error), Some(409), "{hidden}");
    }

    // A deployment runs with A when it is taken back: it keeps what it began with, and nobody else gets it.
    site.prepare("{2}", &["Applications/A"]);
    assert_eq!(site.finished("{2}").state, "ready");
    release("", "", "");
    until("the catalog without A", || !catalog("Applications").contains("{a}"));
    let running = site
        .shared(".rdt-agent/running")
        .join(&rdt_agent::util::sha256(b"{2}")[..32]);
    let kept = std::fs::read_to_string(running.join("Applications.xml")).unwrap();
    assert!(kept.contains("{a}") && site.same("Applications/A/setup.exe"));
    site.prepare("{3}", &["Applications/A"]);
    assert_eq!(site.finished("{3}").state, "failed");
    site.agent.store.alive("{2}", true, rdt_agent::util::now()).unwrap();
    site.agent.store.alive("{3}", true, rdt_agent::util::now()).unwrap();
    until("the end of A", || {
        site.agent.round();
        !site.shared("Applications/A").exists() && !running.exists()
    });
}

#[test]
fn what_the_master_cannot_do_now_is_done_later() {
    let site = Site::new(SiteSettings::default());
    let share = site.dir.path().join("share");

    // A file was replaced since the last look at the share. The PC waits until the master looked again.
    write(&share, "Applications/A/setup.exe", &content(500_000, 9));
    site.prepare("{1}", &["Applications/A"]);
    until("the wait", || site.state("{1}").state == "waiting");
    std::thread::sleep(Duration::from_secs(3));
    assert_eq!(site.state("{1}").state, "waiting");
    site.master.scan(false, &AtomicBool::new(false)).unwrap();
    assert_eq!(site.finished("{1}").state, "ready");
    assert!(site.same("Applications/A/setup.exe"));

    // The master waits for something, then it is read-only: nothing is lost, and nothing holds up the rest.
    let send = |kind: &str| {
        let report = Report {
            kind: kind.into(),
            body: serde_json::json!({ "uniqueID": "{1}" }),
        };
        call::<_, serde_json::Value>(&site.local(), "POST", "/reports", Some(&report))
    };
    let arrived = || -> Vec<String> {
        site.reports
            .lock()
            .unwrap()
            .iter()
            .map(|(_, r)| r.kind.clone())
            .collect()
    };
    let waiting = || site.agent.store.waiting_reports().unwrap().len();
    *site.refuse.lock().unwrap() = ("wipe".into(), 403);
    assert_eq!(send("wipe").unwrap()["queued"], true);
    send("event").unwrap();
    std::thread::sleep(Duration::from_secs(3));
    assert!(arrived().is_empty() && waiting() == 2);
    *site.refuse.lock().unwrap() = ("wipe".into(), 503);
    until("the event", || arrived() == ["event"]);
    assert_eq!(waiting(), 1);
    // What the master refuses for good, the PC hears at once.
    *site.refuse.lock().unwrap() = ("wipe".into(), 409);
    assert_eq!(refused(&send("wipe").unwrap_err()), Some(502));
    assert_eq!(waiting(), 1);

    // A boot image that cannot be made is not copied again with every look.
    write(&site.dir.path().join("pxe"), "sources/boot.wim", b"broken image");
    site.master.scan(false, &AtomicBool::new(false)).unwrap();
    let before = site.patched.load(Ordering::SeqCst);
    site.agent.round();
    until("the first try", || site.patched.load(Ordering::SeqCst) > before);
    site.agent.round();
    site.agent.round();
    assert_eq!(site.patched.load(Ordering::SeqCst), before + 1);
    let boot = std::fs::read(site.agent.boot_folder().join("sources/boot.wim")).unwrap();
    assert!(boot.starts_with(b"image 1"), "the last good one stays");
}

#[test]
fn passwords_come_from_the_master_and_only_one_is_kept() {
    let site = Site::new(SiteSettings {
        keep_admin_password: true,
        ..SiteSettings::default()
    });
    let rules = std::fs::read_to_string(site.shared("Control/CustomSettings.ini")).unwrap();
    assert!(rules.contains("AdminPassword=\r\n") && !rules.contains("Example"));
    let reply = site.secrets().unwrap();
    assert_eq!((reply.secrets.len(), reply.offline), (3, false));
    assert!(reply
        .secrets
        .iter()
        .any(|s| s.section == "answer:Control/W/Unattend.xml" && s.name == "0/1" && s.value == "Example-4"));
    assert!(site
        .audit
        .lock()
        .unwrap()
        .iter()
        .any(|l| l.contains("for deployment {1}")));

    // Every example value of this test starts like this. The original boot image, with the account of
    // the main share, goes a moment after its copy came into use.
    until("an agent without passwords in plain text", || {
        let mut disk = Vec::new();
        all_bytes(&site.dir.path().join("agent"), &mut disk);
        !disk.windows(8).any(|w| w == b"Example-")
    });

    site.line.cut.store(true, Ordering::SeqCst);
    let offline = site.secrets().unwrap();
    assert!(offline.offline);
    assert_eq!(offline.secrets.len(), 1);
    assert_eq!(offline.secrets[0].value, "Example-1");
    site.line.cut.store(false, Ordering::SeqCst);

    // Passwords on request: the main share loses them too, and the PC at the site gets the same ones.
    let main = site.dir.path().join("share");
    let mut store = Store::create(&main, &site.dir.path().join("passwords")).unwrap();
    let changes = store.collect().unwrap();
    let writes: Vec<_> = changes.iter().map(|(p, d)| (p.as_path(), d.as_deref())).collect();
    store
        .publish(|| rdt_share::mutation::write_control(&main, &writes))
        .unwrap();
    assert!(!std::fs::read_to_string(main.join("Control/CustomSettings.ini"))
        .unwrap()
        .contains("Example"));
    let mut stored = site.secrets().unwrap().secrets;
    let mut before = reply.secrets.clone();
    for list in [&mut stored, &mut before] {
        list.sort_by(|a, b| (&a.section, &a.name).cmp(&(&b.section, &b.name)));
    }
    assert_eq!(stored, before);

    // The key in the file on the share is needed for everything.
    let mut stranger = site.local();
    stranger.headers.clear();
    let error = call::<(), PrepareStatus>(&stranger, "GET", "/prepare?deployment=x", None).unwrap_err();
    assert_eq!(refused(&error), Some(401));

    let id = site.master.sites.list().unwrap()[0].id.clone();
    site.master.sites.set_blocked(&id, true).unwrap();
    assert!(site.secrets().is_err());
    site.prepare("{9}", &["Applications/B"]);
    let blocked = site.finished("{9}");
    assert!(blocked.message.contains("blocked"), "{blocked:?}");
}

#[test]
fn changes_on_the_master_reach_the_site() {
    let site = Site::new(SiteSettings::default());
    let id = site.master.sites.list().unwrap()[0].id.clone();
    until("the report", || {
        site.master.sites.list().unwrap()[0].status.generation == 0
    });
    let share = site.dir.path().join("share");
    write(&site.dir.path().join("pxe"), "sources/boot.wim", b"image two");
    write(&share, "Scripts/a.ps1", b"script two");
    std::fs::remove_file(share.join("Applications/A/setup.exe")).unwrap();
    site.master
        .sites
        .set_settings(
            &id,
            SiteSettings {
                preload: vec!["Applications/B".into()],
                pins: vec!["DriverPacks/Lenovo/21AB".into()],
                ..SiteSettings::default()
            },
        )
        .unwrap();
    site.master.scan(false, &AtomicBool::new(false)).unwrap();
    site.agent.round();
    until("the new boot image", || {
        std::fs::read(site.agent.boot_folder().join("sources/boot.wim")).is_ok_and(|b| b.starts_with(b"image two"))
    });
    until("the new script", || {
        std::fs::read(site.shared("Scripts/a.ps1")).is_ok_and(|b| b == b"script two")
    });
    until("the preload", || {
        site.agent.round();
        site.shared("Applications/B/setup.exe").is_file() && site.shared("DriverPacks/Lenovo/21AB/net/e.sys").is_file()
    });
    site.agent.round();
    let status = site.master.sites.get(&id).unwrap().unwrap();
    assert!(
        status.online && status.status.problems.is_empty(),
        "{:?}",
        status.status
    );
    assert_eq!(status.status.generation, 2);
    let cache: Vec<_> = status
        .status
        .cache
        .iter()
        .map(|c| (c.name.as_str(), c.pinned))
        .collect();
    assert_eq!(cache, [("Applications/B", false), ("DriverPacks/Lenovo/21AB", true)]);

    // A report waits while the line is cut.
    site.line.cut.store(true, Ordering::SeqCst);
    let report = Report {
        kind: "event".into(),
        body: serde_json::json!({ "uniqueID": "{1}", "messageID": "41001" }),
    };
    call::<_, serde_json::Value>(&site.local(), "POST", "/reports", Some(&report)).unwrap();
    std::thread::sleep(Duration::from_millis(300));
    assert!(site.reports.lock().unwrap().is_empty());
    site.line.cut.store(false, Ordering::SeqCst);
    until("the report", || !site.reports.lock().unwrap().is_empty());
    assert_eq!(site.reports.lock().unwrap()[0].0, "Branch");
}
