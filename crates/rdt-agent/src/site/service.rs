//! The network services of the box: TFTP, DHCP and the share. Each is started again when it ends.

use std::io;
use std::net::{IpAddr, SocketAddr, UdpSocket};
use std::process::Child;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

use super::dhcp::{self, Decision};
use super::network::Network;
use super::{smb, Agent};
use rdt_share::pxe_loader::Loaders;

const RESTART: Duration = Duration::from_secs(15);
const LOOK: Duration = Duration::from_secs(1);

/// Ends the program with it.
struct Running(Child);

impl Running {
    fn ended(&mut self) -> Option<String> {
        match self.0.try_wait() {
            Ok(None) => None,
            Ok(Some(status)) => Some(status.to_string()),
            Err(error) => Some(error.to_string()),
        }
    }
}

impl Drop for Running {
    fn drop(&mut self) {
        #[cfg(unix)]
        {
            // Kea and Samba clean up on SIGTERM. Give them a moment.
            let id = self.0.id().to_string();
            let _ = std::process::Command::new("kill").arg(id).status();
            for _ in 0..20 {
                if self.ended().is_some() {
                    return;
                }
                std::thread::sleep(Duration::from_millis(100));
            }
        }
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

fn wait(agent: &Agent, time: Duration) {
    let started = Instant::now();
    while started.elapsed() < time && !agent.stopping() {
        std::thread::sleep(LOOK.min(time));
    }
}

/// Wait for the network and, with `boot`, for the first boot files.
fn ready(agent: &Agent, boot: bool) -> Option<Network> {
    while !agent.stopping() {
        if let Some(network) = agent.network() {
            if !boot || agent.boot_folder().is_dir() {
                return Some(network);
            }
        }
        std::thread::sleep(LOOK);
    }
    None
}

type Service = fn(&Arc<Agent>) -> io::Result<()>;

/// Start all services in the background.
pub fn start(agent: &Arc<Agent>) {
    let jobs: [(&'static str, Service); 4] = [("TFTP", tftp), ("HTTP boot", http), ("DHCP", assign), ("Samba", share)];
    for (name, job) in jobs {
        if name == "Samba" && !agent.settings.samba {
            continue;
        }
        let agent = agent.clone();
        std::thread::spawn(move || {
            while !agent.stopping() {
                match job(&agent) {
                    Ok(()) => {}
                    Err(error) => agent.problem(name, Some(error.to_string())),
                }
                wait(&agent, RESTART);
            }
        });
    }
}

/// Runs `work` until the agent stops or its address changes.
fn while_same(agent: &Arc<Agent>, network: &Network, mut work: impl FnMut() -> io::Result<bool>) -> io::Result<()> {
    while !agent.stopping() && agent.network().as_ref() == Some(network) {
        if !work()? {
            break;
        }
        std::thread::sleep(LOOK);
    }
    Ok(())
}

fn tftp(agent: &Arc<Agent>) -> io::Result<()> {
    let Some(network) = ready(agent, true) else {
        return Ok(());
    };
    let bind = SocketAddr::new(IpAddr::V4(network.address), 69);
    let socket = UdpSocket::bind(bind).map_err(|e| io::Error::new(e.kind(), format!("{bind}: {e}")))?;
    let stop = Arc::new(AtomicBool::new(false));
    let (root, stopping) = (agent.boot_folder(), stop.clone());
    let server = std::thread::spawn(move || rdt_share::pxe_tftp::serve_socket(&root, socket, stopping));
    agent.problem("TFTP", None);
    while_same(agent, &network, || Ok(!server.is_finished()))?;
    stop.store(true, Ordering::Relaxed);
    server
        .join()
        .unwrap_or_else(|_| Err(io::Error::other("the server failed")))
}

fn http(agent: &Arc<Agent>) -> io::Result<()> {
    let Some(network) = ready(agent, true) else {
        return Ok(());
    };
    let root = agent.boot_folder();
    while_same(agent, &network, || Ok(!super::boot_http::complete(&root)))?;
    if agent.stopping() || agent.network().as_ref() != Some(&network) {
        return Ok(());
    }
    let listener = std::net::TcpListener::bind((network.address, 8081))?;
    let stop = Arc::new(AtomicBool::new(false));
    let stopping = stop.clone();
    let handler = super::boot_http::handler(root, network.clone());
    let server = std::thread::spawn(move || crate::https::serve_boot(listener, handler, stopping));
    *super::lock(&agent.boot_http_network) = Some(network.clone());
    agent.problem("HTTP boot", None);
    while_same(agent, &network, || Ok(!server.is_finished()))?;
    *super::lock(&agent.boot_http_network) = None;
    stop.store(true, Ordering::Relaxed);
    server
        .join()
        .unwrap_or_else(|_| Err(io::Error::other("HTTP boot server failed")))
}

fn share(agent: &Arc<Agent>) -> io::Result<()> {
    let Some(network) = ready(agent, false) else {
        return Ok(());
    };
    let child = smb::start(
        &agent.settings.state,
        &network.interface,
        &agent.membership.share_password,
    )?;
    let mut server = Running(child);
    let started = Instant::now();
    while_same(agent, &network, || match server.ended() {
        Some(status) => Err(io::Error::other(format!(
            "smbd ended with {status}. Another Samba on this machine must be off: systemctl disable --now smbd"
        ))),
        None => {
            if started.elapsed() > Duration::from_secs(5) {
                agent.problem("Samba", None);
            }
            Ok(true)
        }
    })
}

/// Who gets which boot manager at this site: the choice in the boot files, and the site's own default.
fn loaders(agent: &Agent) -> Loaders {
    Loaders {
        root: Some(agent.boot_folder()),
        default: agent.site_settings().secure_boot_ca.parse().ok(),
    }
}

fn assign(agent: &Arc<Agent>) -> io::Result<()> {
    let Some(network) = ready(agent, true) else {
        return Ok(());
    };
    let mut decision = dhcp::decide(&agent.settings, &network, || dhcp::other_server(&network));
    let available = || {
        super::lock(&agent.boot_http_network).as_ref() == Some(&network)
            && super::boot_http::complete(&agent.boot_folder())
    };
    let site_http = available();
    if decision == Decision::Assign {
        let dns = if agent.settings.dns.is_empty() {
            super::network::own_dns()
        } else {
            agent.settings.dns.clone()
        };
        let (choice, problem) = loaders(agent).read();
        agent.problem("boot manager", problem);
        let mut config = dhcp::kea_config(&agent.settings, &network, &dns, &choice);
        if site_http {
            config["Dhcp4"]["client-classes"] = super::boot_http::classes(network.address, &choice);
        }
        let mut kea = Running(dhcp::start_kea(&config)?);
        let started = Instant::now();
        let mut asked = Instant::now();
        let mut rival = None;
        let mut again = false;
        while_same(agent, &network, || {
            if let Some(status) = kea.ended() {
                agent.set_dhcp("assigns no addresses: Kea does not run".into());
                return Err(io::Error::other(format!(
                    "kea-dhcp4 ended with {status}, see journalctl -u rdt-anywhere"
                )));
            }
            if started.elapsed() > Duration::from_secs(5) {
                agent.set_dhcp("assigns addresses".into());
                agent.problem("DHCP", None);
            }
            if asked.elapsed() >= dhcp::ASK_EVERY {
                asked = Instant::now();
                // Kea answers too. Only another server counts.
                rival = dhcp::other_server(&network)?;
            }
            // Kea reads its settings at the start only.
            again = loaders(agent).read().0 != choice || site_http != available();
            Ok(rival.is_none() && !again)
        })?;
        let Some(server) = rival else { return Ok(()) };
        drop(kea);
        decision = Decision::Proxy(format!("another DHCP server appeared: {server}"), true);
    }
    match decision {
        Decision::Proxy(why, again) => {
            let (discovery, service) = dhcp::proxy_sockets(&network)?;
            let stop = Arc::new(AtomicBool::new(false));
            let chosen = loaders(agent);
            agent.problem("boot manager", chosen.read().1);
            let config = rdt_share::pxe_dhcp::ProxyDhcpConfig {
                server_ip: network.address,
                ipxe: false,
                site_http,
                loaders: chosen.clone(),
            };
            let stopping = stop.clone();
            let server =
                std::thread::spawn(move || rdt_share::pxe_dhcp::serve_sockets(config, discovery, service, stopping));
            agent.problem("DHCP", None);
            agent.set_dhcp(if why.is_empty() {
                "adds the boot information".into()
            } else {
                format!("adds the boot information only: {why}")
            });
            let mut asked = Instant::now();
            while_same(agent, &network, || {
                if again && asked.elapsed() >= dhcp::ASK_EVERY {
                    asked = Instant::now();
                    // The other server is gone: decide anew, or nobody gives addresses here.
                    if matches!(dhcp::other_server(&network), Ok(None)) {
                        return Ok(false);
                    }
                }
                Ok(!server.is_finished() && loaders(agent) == chosen && site_http == available())
            })?;
            stop.store(true, Ordering::Relaxed);
            server
                .join()
                .unwrap_or_else(|_| Err(io::Error::other("the proxy failed")))
        }
        _ => {
            agent.set_dhcp("off".into());
            while_same(agent, &network, || Ok(true))
        }
    }
}
