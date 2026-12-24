//! The network the agent serves, as `ip` describes it.

use std::io;
use std::net::Ipv4Addr;
use std::process::Command;

use serde_json::Value;

use super::config::Settings;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Network {
    pub interface: String,
    pub address: Ipv4Addr,
    pub prefix: u8,
    pub gateway: Option<Ipv4Addr>,
    /// The agent's own address comes from a DHCP server.
    pub leased: bool,
}

impl Network {
    pub fn mask(&self) -> u32 {
        u32::MAX.checked_shl(32 - u32::from(self.prefix)).unwrap_or(0)
    }

    pub fn contains(&self, address: Ipv4Addr) -> bool {
        u32::from(address) & self.mask() == u32::from(self.address) & self.mask()
    }

    pub fn subnet(&self) -> String {
        format!(
            "{}/{}",
            Ipv4Addr::from(u32::from(self.address) & self.mask()),
            self.prefix
        )
    }
}

fn ip(arguments: &[&str]) -> io::Result<Value> {
    let output = Command::new("ip")
        .arg("-j")
        .args(arguments)
        .output()
        .map_err(|e| io::Error::new(e.kind(), format!("ip (package iproute2): {e}")))?;
    if !output.status.success() {
        return Err(io::Error::other(format!(
            "ip {}: {}",
            arguments.join(" "),
            String::from_utf8_lossy(&output.stderr).trim()
        )));
    }
    let bytes = if output.stdout.is_empty() {
        b"[]".to_vec()
    } else {
        output.stdout
    };
    serde_json::from_slice(&bytes).map_err(io::Error::other)
}

/// The interface with the default route and its gateway.
fn default_route(routes: &Value) -> Option<(String, Option<Ipv4Addr>)> {
    let route = routes
        .as_array()?
        .iter()
        .filter(|r| r["dst"] == "default")
        .min_by_key(|r| r["metric"].as_u64().unwrap_or(0))?;
    let gateway = route["gateway"].as_str().and_then(|g| g.parse().ok());
    Some((route["dev"].as_str()?.to_string(), gateway))
}

fn pick(addresses: &Value, routes: &Value, settings: &Settings) -> io::Result<Network> {
    let missing = |what: &str| io::Error::new(io::ErrorKind::NotFound, what.to_string());
    let route = default_route(routes);
    let interface = match (&settings.interface, &route) {
        (Some(name), _) => name.clone(),
        (None, Some((name, _))) => name.clone(),
        _ => return Err(missing("no default route: set RDT_AGENT_INTERFACE")),
    };
    let info = addresses
        .as_array()
        .and_then(|all| {
            all.iter()
                .flat_map(|dev| dev["addr_info"].as_array().into_iter().flatten())
                .find(|a| {
                    a["family"] == "inet"
                        && settings
                            .address
                            .is_none_or(|want| a["local"].as_str() == Some(&want.to_string()))
                })
        })
        .ok_or_else(|| missing(&format!("{interface} has no IPv4 address yet")))?;
    Ok(Network {
        address: info["local"]
            .as_str()
            .and_then(|a| a.parse().ok())
            .ok_or_else(|| missing("ip reports no address"))?,
        prefix: info["prefixlen"]
            .as_u64()
            .and_then(|p| u8::try_from(p).ok())
            .filter(|p| *p <= 32)
            .unwrap_or(24),
        leased: info["dynamic"].as_bool().unwrap_or(false),
        gateway: route.filter(|(name, _)| *name == interface).and_then(|(_, g)| g),
        interface,
    })
}

pub fn find(settings: &Settings) -> io::Result<Network> {
    // Only for trying the agent out: the box itself runs Linux.
    if !cfg!(target_os = "linux") {
        return Ok(Network {
            interface: settings.interface.clone().unwrap_or_default(),
            address: settings.address.unwrap_or(Ipv4Addr::LOCALHOST),
            prefix: 24,
            gateway: None,
            leased: true,
        });
    }
    let routes = ip(&["-4", "route", "show", "default"])?;
    let interface = settings
        .interface
        .clone()
        .or_else(|| default_route(&routes).map(|(name, _)| name));
    let addresses = match &interface {
        Some(name) => ip(&["-4", "addr", "show", "dev", name])?,
        None => Value::Null,
    };
    pick(&addresses, &routes, settings)
}

/// The DNS servers the agent uses itself, without a resolver on the agent.
pub fn dns_servers(resolv_conf: &str) -> Vec<Ipv4Addr> {
    resolv_conf
        .lines()
        .filter_map(|line| line.trim().strip_prefix("nameserver"))
        .filter_map(|address| address.trim().parse().ok())
        .filter(|address: &Ipv4Addr| !address.is_loopback())
        .collect()
}

pub fn own_dns() -> Vec<Ipv4Addr> {
    ["/run/systemd/resolve/resolv.conf", "/etc/resolv.conf"]
        .iter()
        .filter_map(|path| std::fs::read_to_string(path).ok())
        .map(|text| dns_servers(&text))
        .find(|servers| !servers.is_empty())
        .unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn the_default_route_decides_which_network_is_served() {
        let settings = |pairs: &[(&str, &str)]| {
            Settings::read(Some("x".into()), |name| {
                pairs.iter().find(|(n, _)| *n == name).map(|(_, v)| v.to_string())
            })
            .unwrap()
        };
        let routes = json!([
            { "dst": "default", "gateway": "10.9.0.1", "dev": "wlan0", "metric": 600 },
            { "dst": "default", "gateway": "10.20.0.1", "dev": "eth0", "metric": 100 }
        ]);
        let addresses = json!([{ "ifname": "eth0", "addr_info": [
            { "family": "inet", "local": "10.20.0.2", "prefixlen": 23, "dynamic": true },
            { "family": "inet", "local": "10.20.0.3", "prefixlen": 23 }
        ] }]);
        let network = pick(&addresses, &routes, &settings(&[])).unwrap();
        assert_eq!((network.interface.as_str(), network.leased), ("eth0", true));
        assert_eq!(network.gateway, Some(Ipv4Addr::new(10, 20, 0, 1)));
        assert_eq!(network.subnet(), "10.20.0.0/23");
        assert!(network.contains(Ipv4Addr::new(10, 20, 1, 9)) && !network.contains(Ipv4Addr::new(10, 20, 2, 9)));
        let fixed = pick(&addresses, &routes, &settings(&[("RDT_AGENT_ADDRESS", "10.20.0.3")])).unwrap();
        assert!(!fixed.leased);
        assert!(pick(&json!([]), &routes, &settings(&[])).is_err());
        assert!(pick(&addresses, &json!([]), &settings(&[])).is_err());
    }

    #[test]
    fn a_resolver_on_the_agent_is_no_dns_server_for_pcs() {
        let text = "# x\nnameserver 127.0.0.53\nnameserver 10.20.0.1\nnameserver fe80::1\nsearch example.com\n";
        assert_eq!(dns_servers(text), [Ipv4Addr::new(10, 20, 0, 1)]);
    }
}
