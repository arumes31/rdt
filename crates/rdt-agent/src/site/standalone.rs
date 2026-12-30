//! HTTP boot for native standalone PXE. Never widen access if the subnet is unknown.
use super::{boot_http, network::Network};
use std::io;
use std::net::{Ipv4Addr, TcpListener};
use std::path::Path;
use std::process::Command;
use std::sync::{atomic::AtomicBool, Arc};
use std::thread::JoinHandle;

fn prefix(address: Ipv4Addr, interface: Option<&str>) -> io::Result<u8> {
    let unknown = || io::Error::other("cannot determine the deployment subnet");
    let prefix = if cfg!(windows) {
        let out = Command::new("powershell.exe")
            .args(["-NoProfile", "-NonInteractive", "-Command"])
            .arg(format!(
                "(Get-NetIPAddress -AddressFamily IPv4 -IPAddress '{address}' -ErrorAction Stop).PrefixLength"
            ))
            .output()?;
        if !out.status.success() {
            return Err(unknown());
        }
        String::from_utf8_lossy(&out.stdout).trim().parse::<u8>().ok()
    } else {
        let mut cmd = Command::new("ip");
        cmd.args(["-j", "-4", "addr", "show"]);
        if let Some(name) = interface {
            cmd.args(["dev", name]);
        }
        let out = cmd.output()?;
        if !out.status.success() {
            return Err(unknown());
        }
        let devices: Vec<serde_json::Value> = serde_json::from_slice(&out.stdout).map_err(io::Error::other)?;
        let ip = address.to_string();
        devices
            .iter()
            .filter_map(|dev| dev["addr_info"].as_array())
            .flatten()
            .find(|a| a["local"] == ip)
            .and_then(|a| a["prefixlen"].as_u64())
            .and_then(|n| u8::try_from(n).ok())
    };
    prefix.filter(|p| (1..=32).contains(p)).ok_or_else(unknown)
}

/// Bind before offering HTTP boot. The caller keeps TFTP and proxyDHCP running on failure.
pub fn start(
    root: &Path,
    address: Ipv4Addr,
    interface: Option<&str>,
    stop: Arc<AtomicBool>,
) -> io::Result<JoinHandle<io::Result<()>>> {
    if !boot_http::complete(root) {
        return Err(io::Error::other(
            "incomplete HTTP boot set (check uefi/snponly-shim.efi, uefi/snponly.efi and wimboot)",
        ));
    }
    let network = Network {
        interface: interface.unwrap_or_default().into(),
        address,
        prefix: prefix(address, interface)?,
        gateway: None,
        leased: false,
    };
    let listener = TcpListener::bind((address, 8081))?;
    spawn(root, listener, network, stop)
}

fn spawn(
    root: &Path,
    listener: TcpListener,
    network: Network,
    stop: Arc<AtomicBool>,
) -> io::Result<JoinHandle<io::Result<()>>> {
    let handler = boot_http::handler(root.to_owned(), network);
    std::thread::Builder::new()
        .name("pxe-http".into())
        .spawn(move || crate::https::serve_boot(listener, handler, stop))
}

pub fn complete(root: &Path) -> bool {
    boot_http::complete(root)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::{Read, Write};
    use std::sync::atomic::Ordering;

    #[test]
    fn standalone_serves_the_boot_script_and_stops_with_pxe() {
        let root = tempfile::tempdir().unwrap();
        let stop = Arc::new(AtomicBool::new(false));
        let address = Ipv4Addr::LOCALHOST;
        assert!(start(root.path(), address, None, stop.clone()).is_err());
        let listener = TcpListener::bind((address, 0)).unwrap();
        let addr = listener.local_addr().unwrap();
        let network = Network {
            interface: String::new(),
            address,
            prefix: 8,
            gateway: None,
            leased: false,
        };
        let worker = spawn(root.path(), listener, network, stop.clone()).unwrap();
        let mut client = std::net::TcpStream::connect(addr).unwrap();
        client
            .set_read_timeout(Some(std::time::Duration::from_secs(3)))
            .unwrap();
        write!(client, "GET /boot.ipxe HTTP/1.1\r\nHost: localhost\r\n\r\n").unwrap();
        let mut response = String::new();
        client.read_to_string(&mut response).unwrap();
        stop.store(true, Ordering::Relaxed);
        worker.join().unwrap().unwrap();
        assert!(response.contains("http://127.0.0.1:8081"));
        assert!(response.contains("tftp://127.0.0.1/"));
    }
}
