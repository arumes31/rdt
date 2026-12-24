//! Addresses and boot information for the PCs of the site.
//!
//! Two DHCP servers in one network can give the same address to two PCs. The agent therefore asks
//! the network before it assigns addresses, and keeps asking while it does.

use std::io;
use std::net::{IpAddr, Ipv4Addr, SocketAddr, UdpSocket};
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

use serde_json::{json, Value};

use super::config::{DhcpMode, Settings};
use super::network::Network;
use rdt_share::boot::SecureBootCa;
use rdt_share::pxe_loader::{file_name, Choice};

pub const ASK_EVERY: Duration = Duration::from_secs(5 * 60);
const WAIT: Duration = Duration::from_secs(4);
/// AppArmor allows Kea these names only. The name of its PID file comes from that of the configuration.
const KEA_CONFIG: &str = "/etc/kea/rdt-anywhere/kea-dhcp4.conf";
const KEA_LEASES: &str = "/var/lib/kea/kea-leases4.csv";
const KEA_SERVICE: &str = "kea-dhcp4-server";
const COOKIE: [u8; 4] = [99, 130, 83, 99];

/// A DHCPDISCOVER from `mac`, answered by broadcast.
fn discover(transaction: [u8; 4], mac: [u8; 6]) -> Vec<u8> {
    let mut packet = vec![0u8; 236];
    packet[..4].copy_from_slice(&[1, 1, 6, 0]);
    packet[4..8].copy_from_slice(&transaction);
    packet[10] = 0x80;
    packet[28..34].copy_from_slice(&mac);
    packet.extend(COOKIE);
    packet.extend([53, 1, 1, 55, 3, 1, 3, 6, 255]);
    packet.resize(300, 0);
    packet
}

/// The server that offers an address in answer to `transaction`.
fn offering_server(packet: &[u8], transaction: [u8; 4]) -> Option<Ipv4Addr> {
    if packet.len() < 240 || packet[0] != 2 || packet[4..8] != transaction || packet[236..240] != COOKIE {
        return None;
    }
    let address = |at: usize| Ipv4Addr::new(packet[at], packet[at + 1], packet[at + 2], packet[at + 3]);
    // A boot server without addresses offers 0.0.0.0. It is no rival.
    if address(16).is_unspecified() {
        return None;
    }
    let mut at = 240;
    let (mut offer, mut server) = (false, None);
    while at < packet.len() && packet[at] != 255 {
        if packet[at] == 0 {
            at += 1;
            continue;
        }
        let length = usize::from(*packet.get(at + 1)?);
        let value = packet.get(at + 2..at + 2 + length)?;
        match (packet[at], value) {
            (53, [2]) => offer = true,
            (54, [a, b, c, d]) => server = Some(Ipv4Addr::new(*a, *b, *c, *d)),
            _ => {}
        }
        at += 2 + length;
    }
    offer.then(|| server.unwrap_or_else(|| address(20)))
}

/// Ask the network for a DHCP server other than this agent.
pub fn other_server(network: &Network) -> io::Result<Option<Ipv4Addr>> {
    let socket = UdpSocket::bind(("0.0.0.0", 68))?;
    match rdt_share::pxe_dhcp::bind_to_interface(&socket, &network.interface) {
        Err(error) if error.kind() != io::ErrorKind::Unsupported => return Err(error),
        _ => {}
    }
    socket.set_broadcast(true)?;
    let random = crate::util::unhex(&crate::util::random_hex(9)).unwrap_or_default();
    let transaction = [random[0], random[1], random[2], random[3]];
    // A locally administered address that belongs to nobody.
    let mac = [0x02, random[4], random[5], random[6], random[7], random[8]];
    let started = Instant::now();
    let mut asked = 0;
    let mut buffer = [0u8; 1500];
    while started.elapsed() < WAIT {
        // The first question can get lost: a switch port may still be starting.
        if asked == 0 || (asked == 1 && started.elapsed() > WAIT / 2) {
            socket.send_to(&discover(transaction, mac), ("255.255.255.255", 67))?;
            asked += 1;
        }
        socket.set_read_timeout(Some(Duration::from_millis(250)))?;
        match socket.recv_from(&mut buffer) {
            Ok((length, _)) => {
                if let Some(server) = offering_server(&buffer[..length], transaction) {
                    if server != network.address {
                        return Ok(Some(server));
                    }
                }
            }
            Err(e) if matches!(e.kind(), io::ErrorKind::WouldBlock | io::ErrorKind::TimedOut) => {}
            Err(e) => return Err(e),
        }
    }
    Ok(None)
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Decision {
    Assign,
    /// Only the boot information, and why. With `true`, the reason can go away: ask again.
    Proxy(String, bool),
    Nothing,
}

/// What to do at the start. `ask` looks for another server.
pub fn decide(settings: &Settings, network: &Network, ask: impl FnOnce() -> io::Result<Option<Ipv4Addr>>) -> Decision {
    match settings.dhcp {
        DhcpMode::Off => return Decision::Nothing,
        DhcpMode::Proxy => return Decision::Proxy(String::new(), false),
        DhcpMode::On => {}
    }
    if network.leased {
        return Decision::Proxy("the agent's own address comes from another DHCP server".into(), false);
    }
    let Some((from, to)) = settings.range else {
        return Decision::Proxy(
            "RDT_AGENT_DHCP_RANGE is not set, so the agent assigns no addresses".into(),
            false,
        );
    };
    if !network.contains(from) || !network.contains(to) {
        return Decision::Proxy(
            format!(
                "RDT_AGENT_DHCP_RANGE is outside the agent's network {}",
                network.subnet()
            ),
            false,
        );
    }
    if (u32::from(from)..=u32::from(to)).contains(&u32::from(network.address)) {
        return Decision::Proxy("RDT_AGENT_DHCP_RANGE contains the agent's own address".into(), false);
    }
    match ask() {
        Ok(None) => Decision::Assign,
        Ok(Some(server)) => Decision::Proxy(format!("another DHCP server answers: {server}"), true),
        // Not knowing is no reason to risk a second server.
        Err(error) => Decision::Proxy(format!("the search for another DHCP server failed: {error}"), true),
    }
}

/// The classes that hand out the boot managers. One is enough unless some PCs get another one.
fn boot_classes(address: &str, choice: &Choice) -> Value {
    let uefi = "substring(option[60].hex,0,20) == 'PXEClient:Arch:00007' or substring(option[60].hex,0,20) == 'PXEClient:Arch:00009'";
    let class = |name: &str, test: String, ca: SecureBootCa| {
        json!({
            "name": name,
            "test": test,
            "next-server": address,
            "boot-file-name": file_name(ca),
            "option-data": [
                { "name": "tftp-server-name", "data": address },
                { "name": "boot-file-name", "data": file_name(ca) }
            ]
        })
    };
    let others: Vec<String> = choice
        .macs
        .iter()
        .filter(|(_, ca)| **ca != choice.default)
        .map(|(mac, _)| format!("pkt4.mac == 0x{}", mac.replace(':', "")))
        .collect();
    if others.is_empty() {
        return json!([class("rdt-uefi-x64", uefi.into(), choice.default)]);
    }
    let other = match choice.default {
        SecureBootCa::Pca2011 => SecureBootCa::Uefi2023,
        SecureBootCa::Uefi2023 => SecureBootCa::Pca2011,
    };
    let listed = others.join(" or ");
    json!([
        class("rdt-uefi-x64", format!("({uefi}) and not ({listed})"), choice.default),
        class("rdt-uefi-x64-other-ca", format!("({uefi}) and ({listed})"), other)
    ])
}

pub fn kea_config(settings: &Settings, network: &Network, dns: &[Ipv4Addr], choice: &Choice) -> Value {
    let (from, to) = settings.range.expect("the decision checked the range");
    let mut options = Vec::new();
    if let Some(router) = settings.router.or(network.gateway) {
        options.push(json!({ "name": "routers", "data": router.to_string() }));
    }
    if !dns.is_empty() {
        let list: Vec<String> = dns.iter().map(ToString::to_string).collect();
        options.push(json!({ "name": "domain-name-servers", "data": list.join(", ") }));
    }
    let address = network.address.to_string();
    json!({ "Dhcp4": {
        "interfaces-config": { "interfaces": [network.interface] },
        "lease-database": { "type": "memfile", "persist": true, "name": KEA_LEASES },
        "valid-lifetime": 3600,
        "client-classes": boot_classes(&address, choice),
        "subnet4": [{
            "id": 1,
            "subnet": network.subnet(),
            "pools": [{ "pool": format!("{from} - {to}") }],
            "option-data": options
        }],
        "loggers": [{ "name": "kea-dhcp4", "severity": "INFO", "output_options": [{ "output": "stderr" }] }]
    } })
}

/// User and environment of the service that comes with the package.
fn kea_service(shown: &str) -> (String, Vec<(String, String)>) {
    let value = |name: &str| {
        shown
            .lines()
            .find_map(|line| line.strip_prefix(name)?.strip_prefix('='))
            .unwrap_or_default()
            .trim()
            .to_string()
    };
    let user = Some(value("User"))
        .filter(|u| !u.is_empty())
        .unwrap_or_else(|| "_kea".into());
    let environment = value("Environment")
        .split_whitespace()
        .filter_map(|pair| pair.trim_matches('"').split_once('='))
        .map(|(name, value)| (name.to_string(), value.to_string()))
        .collect();
    (user, environment)
}

/// Start Kea as its own service does: as its user, with the right to open raw sockets and nothing else.
pub fn start_kea(config: &Value) -> io::Result<Child> {
    let missing = |what: &str, e: io::Error| io::Error::new(e.kind(), format!("{what} (package {KEA_SERVICE}): {e}"));
    let file = std::path::Path::new(KEA_CONFIG);
    std::fs::create_dir_all(file.parent().expect("the file has a folder"))
        .and_then(|()| std::fs::write(file, serde_json::to_vec_pretty(config)?))
        .map_err(|e| missing(KEA_CONFIG, e))?;
    let shown = Command::new("systemctl")
        .args(["show", KEA_SERVICE, "--property=User", "--property=Environment"])
        .output()?;
    let (user, environment) = kea_service(&String::from_utf8_lossy(&shown.stdout));
    // The service manager makes these for the service. Without it, they are missing after a restart.
    let folders = ["/run/kea"]
        .into_iter()
        .chain(environment.iter().map(|(_, value)| value.as_str()))
        .filter(|path| path.starts_with("/run/"));
    for folder in folders {
        std::fs::create_dir_all(folder)?;
        let done = Command::new("chown")
            .arg("-R")
            .arg(format!("{user}:"))
            .arg(folder)
            .output()?;
        if !done.status.success() {
            return Err(io::Error::other(format!(
                "chown {folder}: {}",
                String::from_utf8_lossy(&done.stderr).trim()
            )));
        }
    }
    let rights = "+net_bind_service,+net_raw";
    let mut kea = Command::new("setpriv");
    crate::util::own_group(&mut kea);
    kea.args(["--reuid", &user, "--regid", &user, "--init-groups"])
        .args(["--inh-caps", rights, "--ambient-caps", rights])
        .args(["kea-dhcp4", "-c", KEA_CONFIG])
        .envs(environment)
        .stdin(Stdio::null())
        .spawn()
        .map_err(|e| missing("kea-dhcp4", e))
}
/// The two sockets of the proxy: discovery, and the PXE service.
pub fn proxy_sockets(network: &Network) -> io::Result<(UdpSocket, UdpSocket)> {
    let open = |port: u16| -> io::Result<UdpSocket> {
        let socket = UdpSocket::bind(SocketAddr::new(IpAddr::V4(Ipv4Addr::UNSPECIFIED), port))
            .map_err(|e| io::Error::new(e.kind(), format!("UDP port {port}: {e}")))?;
        match rdt_share::pxe_dhcp::bind_to_interface(&socket, &network.interface) {
            Err(error) if error.kind() != io::ErrorKind::Unsupported => Err(error),
            _ => Ok(socket),
        }
    };
    Ok((
        open(rdt_share::pxe_dhcp::DHCP_SERVER_PORT)?,
        open(rdt_share::pxe_dhcp::PXE_PROXY_PORT)?,
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn network() -> Network {
        Network {
            interface: "eth0".into(),
            address: Ipv4Addr::new(10, 20, 0, 2),
            prefix: 24,
            gateway: Some(Ipv4Addr::new(10, 20, 0, 1)),
            leased: false,
        }
    }

    fn settings(mode: &str, range: &str) -> Settings {
        Settings::read(Some("x".into()), |name| match name {
            "RDT_AGENT_DHCP" => Some(mode.into()),
            "RDT_AGENT_DHCP_RANGE" => Some(range.into()),
            _ => None,
        })
        .unwrap()
    }

    fn offer(transaction: [u8; 4], address: [u8; 4], options: &[u8]) -> Vec<u8> {
        let mut packet = vec![0u8; 236];
        packet[0] = 2;
        packet[4..8].copy_from_slice(&transaction);
        packet[16..20].copy_from_slice(&address);
        packet.extend(COOKIE);
        packet.extend(options);
        packet.push(255);
        packet
    }

    #[test]
    fn only_an_offer_of_an_address_is_a_rival() {
        let id = [1, 2, 3, 4];
        let server = [54, 4, 10, 20, 0, 9];
        let full = [&[53, 1, 2][..], &server].concat();
        let found = offering_server(&offer(id, [10, 20, 0, 50], &full), id);
        assert_eq!(found, Some(Ipv4Addr::new(10, 20, 0, 9)));
        assert_eq!(offering_server(&offer(id, [0; 4], &full), id), None);
        assert_eq!(offering_server(&offer([9; 4], [10, 20, 0, 50], &full), id), None);
        let ack = [&[53, 1, 5][..], &server].concat();
        assert_eq!(offering_server(&offer(id, [10, 20, 0, 50], &ack), id), None);
        // Cut or nonsense packets must not end the agent.
        assert_eq!(offering_server(&offer(id, [10, 20, 0, 50], &[53, 200]), id), None);
        assert_eq!(offering_server(&[2; 100], id), None);
        assert_eq!(discover(id, [2; 6]).len(), 300);
    }

    #[test]
    fn the_agent_assigns_addresses_only_when_it_is_alone() {
        let range = "10.20.0.100-10.20.0.199";
        let alone = || Ok(None);
        assert_eq!(decide(&settings("on", range), &network(), alone), Decision::Assign);
        assert_eq!(decide(&settings("off", range), &network(), alone), Decision::Nothing);
        assert_eq!(
            decide(&settings("proxy", range), &network(), || panic!("must not ask")),
            Decision::Proxy(String::new(), false)
        );
        let proxy = |settings: Settings, network: Network, answer: io::Result<Option<Ipv4Addr>>| matches!(decide(&settings, &network, || answer), Decision::Proxy(why, _) if !why.is_empty());
        let leased = Network {
            leased: true,
            ..network()
        };
        assert!(proxy(settings("on", range), leased, Ok(None)));
        assert!(proxy(settings("on", ""), network(), Ok(None)));
        assert!(proxy(settings("on", "10.21.0.1-10.21.0.9"), network(), Ok(None)));
        assert!(proxy(settings("on", "10.20.0.1-10.20.0.9"), network(), Ok(None)));
        assert!(proxy(
            settings("on", range),
            network(),
            Ok(Some(Ipv4Addr::new(10, 20, 0, 1)))
        ));
        assert!(proxy(settings("on", range), network(), Err(io::Error::other("x"))));
    }

    #[test]
    fn kea_runs_as_its_service_does() {
        let shown = "User=_kea\nEnvironment=KEA_PIDFILE_DIR=/run/kea KEA_LOCKFILE_DIR=/run/lock/kea\n";
        let (user, environment) = kea_service(shown);
        assert_eq!(user, "_kea");
        assert_eq!(environment.len(), 2);
        assert_eq!(environment[1], ("KEA_LOCKFILE_DIR".into(), "/run/lock/kea".into()));
        assert_eq!(kea_service("User=\nEnvironment=\n"), ("_kea".into(), Vec::new()));
    }

    #[test]
    fn kea_gets_the_network_of_the_site() {
        let dns = [Ipv4Addr::new(10, 20, 0, 1), Ipv4Addr::new(9, 9, 9, 9)];
        let config = kea_config(
            &settings("on", "10.20.0.100-10.20.0.199"),
            &network(),
            &dns,
            &Choice::default(),
        );
        let subnet = &config["Dhcp4"]["subnet4"][0];
        assert_eq!(subnet["subnet"], "10.20.0.0/24");
        assert_eq!(subnet["pools"][0]["pool"], "10.20.0.100 - 10.20.0.199");
        assert_eq!(subnet["option-data"][0]["data"], "10.20.0.1");
        assert_eq!(subnet["option-data"][1]["data"], "10.20.0.1, 9.9.9.9");
        assert_eq!(config["Dhcp4"]["client-classes"][0]["next-server"], "10.20.0.2");
        assert_eq!(config["Dhcp4"]["client-classes"][0]["boot-file-name"], "bootmgfw.efi");
        assert_eq!(config["Dhcp4"]["client-classes"].as_array().unwrap().len(), 1);

        let choice = Choice::parse("default=2023\n52:54:00:12:34:56=2011\n52:54:00:12:34:57=2023").unwrap();
        let classes = boot_classes("10.20.0.2", &choice);
        assert_eq!(classes[0]["boot-file-name"], "bootmgfw-2023.efi");
        assert_eq!(classes[1]["boot-file-name"], "bootmgfw.efi");
        let test = classes[1]["test"].as_str().unwrap();
        assert!(test.ends_with("and (pkt4.mac == 0x525400123456)"), "{test}");
        assert!(classes[0]["test"]
            .as_str()
            .unwrap()
            .ends_with("and not (pkt4.mac == 0x525400123456)"));
    }
}
