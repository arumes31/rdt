//! What the agent knows about itself: the settings from joining, and those of `/etc/rdt/anywhere.env`.

use std::io;
use std::net::Ipv4Addr;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use super::store::PRIVATE;
use crate::cert::client_config;
use crate::https::{call, Endpoint};
use crate::protocol::{JoinReply, JoinRequest, Updates};
use crate::util::{is_hash, private_dir, random_hex};

pub const LOCAL_PORT: u16 = 8444;
pub const MASTER_PORT: u16 = 8443;

/// Made by `rdt agent join`. Holds keys: only the agent may read it.
#[derive(Clone, Serialize, Deserialize)]
pub struct Membership {
    pub master: String,
    pub fingerprint: String,
    pub id: String,
    pub name: String,
    pub key: String,
    /// Password of the read-only account of the agent's share.
    pub share_password: String,
    /// Opens the local API to the PCs that can read the share.
    pub local_key: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DhcpMode {
    /// Assign addresses, unless another DHCP server is there.
    On,
    /// Only add the boot information.
    Proxy,
    Off,
}

#[derive(Debug, Clone)]
pub struct Settings {
    pub state: PathBuf,
    pub dhcp: DhcpMode,
    pub range: Option<(Ipv4Addr, Ipv4Addr)>,
    pub router: Option<Ipv4Addr>,
    pub dns: Vec<Ipv4Addr>,
    pub interface: Option<String>,
    pub address: Option<Ipv4Addr>,
    pub port: u16,
    /// Run Samba for the share.
    pub samba: bool,
    /// The site refuses to keep the administrator password, whatever the master allows.
    pub never_keep_password: bool,
    /// The most the site allows, whatever the master says.
    pub update: Updates,
}

pub fn default_state() -> PathBuf {
    if cfg!(windows) {
        let base = std::env::var_os("ProgramData").unwrap_or_else(|| r"C:\ProgramData".into());
        PathBuf::from(base).join("RDT").join("anywhere")
    } else {
        PathBuf::from("/var/lib/rdt-anywhere")
    }
}

fn invalid(message: String) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidInput, message)
}

pub fn parse_range(text: &str) -> io::Result<(Ipv4Addr, Ipv4Addr)> {
    let wrong = || {
        invalid(format!(
            "'{text}' is not an address range such as 10.20.0.100-10.20.0.199"
        ))
    };
    let (from, to) = text.split_once('-').ok_or_else(wrong)?;
    let from: Ipv4Addr = from.trim().parse().map_err(|_| wrong())?;
    let to: Ipv4Addr = to.trim().parse().map_err(|_| wrong())?;
    if u32::from(from) > u32::from(to) {
        return Err(wrong());
    }
    Ok((from, to))
}

fn no(value: &str) -> bool {
    matches!(value.to_ascii_lowercase().as_str(), "no" | "off" | "0" | "false")
}

impl Settings {
    /// Read the settings with `var`, which returns an environment variable.
    pub fn read(state: Option<PathBuf>, var: impl Fn(&str) -> Option<String>) -> io::Result<Self> {
        let get = |name: &str| {
            var(&format!("RDT_AGENT_{name}"))
                .map(|v| v.trim().to_string())
                .filter(|v| !v.is_empty())
        };
        let address = |name: &str| {
            get(name)
                .map(|v| {
                    v.parse()
                        .map_err(|_| invalid(format!("RDT_AGENT_{name}: '{v}' is not an IPv4 address")))
                })
                .transpose()
        };
        let dhcp = match get("DHCP").unwrap_or_default().to_ascii_lowercase().as_str() {
            "" | "on" => DhcpMode::On,
            "proxy" => DhcpMode::Proxy,
            "off" => DhcpMode::Off,
            other => return Err(invalid(format!("RDT_AGENT_DHCP: '{other}' is not on, proxy or off"))),
        };
        let update = match get("UPDATE").unwrap_or_default().to_ascii_lowercase().as_str() {
            "" | "any" => Updates::Any,
            "signed" => Updates::Signed,
            value if no(value) => Updates::Off,
            other => {
                return Err(invalid(format!(
                    "RDT_AGENT_UPDATE: '{other}' is not any, signed or off"
                )))
            }
        };
        let interface = get("INTERFACE");
        if let Some(name) = &interface {
            let valid = |b: u8| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'.' | b':' | b'-');
            if name.len() > 15 || !name.bytes().all(valid) {
                return Err(invalid(format!(
                    "RDT_AGENT_INTERFACE: '{name}' is not an interface name"
                )));
            }
        }
        Ok(Settings {
            state: state
                .or_else(|| get("STATE").map(PathBuf::from))
                .unwrap_or_else(default_state),
            dhcp,
            range: get("DHCP_RANGE").map(|v| parse_range(&v)).transpose()?,
            router: address("DHCP_ROUTER")?,
            dns: get("DHCP_DNS")
                .unwrap_or_default()
                .split([',', ' '])
                .filter(|p| !p.is_empty())
                .map(|p| {
                    p.parse()
                        .map_err(|_| invalid(format!("RDT_AGENT_DHCP_DNS: '{p}' is not an IPv4 address")))
                })
                .collect::<io::Result<_>>()?,
            interface,
            address: address("ADDRESS")?,
            port: get("PORT")
                .map(|v| {
                    v.parse()
                        .map_err(|_| invalid(format!("RDT_AGENT_PORT: '{v}' is not a port")))
                })
                .transpose()?
                .unwrap_or(LOCAL_PORT),
            samba: !no(&get("SAMBA").unwrap_or_default()),
            never_keep_password: no(&get("KEEP_ADMIN_PASSWORD").unwrap_or_default()),
            update,
        })
    }

    pub fn from_env(state: Option<PathBuf>) -> io::Result<Self> {
        Self::read(state, |name| std::env::var(name).ok())
    }
}

fn file(state: &Path) -> PathBuf {
    state.join(PRIVATE).join("agent.json")
}

impl Membership {
    pub fn load(state: &Path) -> io::Result<Self> {
        let path = file(state);
        let bytes = std::fs::read(&path).map_err(|error| match error.kind() {
            io::ErrorKind::NotFound => io::Error::new(
                error.kind(),
                "this agent has not joined a master yet: run `rdt agent join`",
            ),
            _ => io::Error::new(error.kind(), format!("{}: {error}", path.display())),
        })?;
        serde_json::from_slice(&bytes).map_err(io::Error::other)
    }

    pub fn endpoint(&self) -> io::Result<Endpoint> {
        Ok(Endpoint {
            address: self.master.clone(),
            config: client_config(&self.fingerprint)?,
            headers: vec![("Authorization".into(), format!("Bearer {}", self.key))],
        })
    }
}

/// `host` or `host:port` with the default port added.
pub fn with_port(master: &str, port: u16) -> io::Result<String> {
    let master = master.trim().trim_start_matches("https://").trim_end_matches('/');
    let (host, given) = match master.rsplit_once(':') {
        Some((host, given)) => (host, Some(given)),
        None => (master, None),
    };
    let valid = |b: u8| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'-' | b'_');
    let port = given.map_or(Ok(port), str::parse);
    match port {
        Ok(port) if !host.is_empty() && host.bytes().all(valid) => Ok(format!("{host}:{port}")),
        _ => Err(invalid(format!("'{master}' is not a server name or address"))),
    }
}

pub fn host_name() -> String {
    ["COMPUTERNAME", "HOSTNAME"]
        .iter()
        .find_map(|name| std::env::var(name).ok())
        .or_else(|| std::fs::read_to_string("/etc/hostname").ok())
        .map(|name| name.trim().to_string())
        .unwrap_or_default()
}

/// Exchange a one-time code for this agent's own key.
pub fn join(state: &Path, master: &str, code: &str, force: bool) -> io::Result<Membership> {
    let path = file(state);
    if path.exists() && !force {
        return Err(io::Error::new(
            io::ErrorKind::AlreadyExists,
            "this agent has joined already: use --force to join again",
        ));
    }
    let master = with_port(master, MASTER_PORT)?;
    let (fingerprint, secret) = code
        .trim()
        .split_once('-')
        .filter(|(fingerprint, secret)| is_hash(fingerprint) && !secret.is_empty())
        .ok_or_else(|| invalid("this is not a code from the page \"Sites\"".into()))?;
    let endpoint = Endpoint {
        address: master.clone(),
        config: client_config(fingerprint)?,
        headers: Vec::new(),
    };
    let reply: JoinReply = call(
        &endpoint,
        "POST",
        "/agent/v1/join",
        Some(&JoinRequest {
            code: secret.into(),
            host: host_name(),
        }),
    )?;
    let membership = Membership {
        master,
        fingerprint: fingerprint.into(),
        id: reply.id,
        name: reply.name,
        key: reply.key,
        share_password: random_hex(16),
        local_key: random_hex(32),
    };
    std::fs::create_dir_all(state)?;
    private_dir(&state.join(PRIVATE))?;
    rdt_share::mutation::write_atomic(&path, &serde_json::to_vec_pretty(&membership)?)?;
    crate::cert::restrict(&path)?;
    Ok(membership)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn read(pairs: &[(&str, &str)]) -> io::Result<Settings> {
        Settings::read(Some("x".into()), |name| {
            pairs
                .iter()
                .find(|(n, _)| format!("RDT_AGENT_{n}") == name)
                .map(|(_, v)| v.to_string())
        })
    }

    #[test]
    fn settings_have_defaults_and_refuse_nonsense() {
        let settings = read(&[]).unwrap();
        assert_eq!((settings.dhcp, settings.port), (DhcpMode::On, LOCAL_PORT));
        assert!(settings.samba && !settings.never_keep_password && settings.range.is_none());
        let settings = read(&[
            ("DHCP", "Proxy"),
            ("DHCP_RANGE", "10.20.0.100 - 10.20.0.199"),
            ("DHCP_DNS", "10.20.0.1, 10.20.0.2"),
            ("KEEP_ADMIN_PASSWORD", "no"),
            ("UPDATE", "signed"),
        ])
        .unwrap();
        assert_eq!(settings.dhcp, DhcpMode::Proxy);
        assert_eq!(settings.dns.len(), 2);
        assert!(settings.never_keep_password);
        assert_eq!(settings.update, Updates::Signed);
        assert_eq!(read(&[]).unwrap().update, Updates::Any);
        for (name, value) in [
            ("DHCP", "maybe"),
            ("DHCP_RANGE", "10.20.0.9-10.20.0.1"),
            ("DHCP_RANGE", "x"),
            ("DHCP_ROUTER", "gateway"),
            ("INTERFACE", "eth0; reboot"),
            ("PORT", "99999"),
            ("UPDATE", "maybe"),
        ] {
            assert!(read(&[(name, value)]).is_err(), "{name}={value}");
        }
    }

    #[test]
    fn a_master_is_a_name_with_a_port() {
        assert_eq!(with_port("https://rdt.example.com/", 1).unwrap(), "rdt.example.com:1");
        assert_eq!(with_port("10.0.0.1:9000", 1).unwrap(), "10.0.0.1:9000");
        for bad in ["", "a b", "a:b", "a/b"] {
            assert!(with_port(bad, 1).is_err(), "{bad}");
        }
    }
}
