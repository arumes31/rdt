//! Pure-Rust PXE proxyDHCP responder (`UDP 67` + `UDP 4011`).
//!
//! Answers UEFI `x86-64` (`BC_EFI` arch 7 and `x86-64_EFI` arch 9) `PXEClient`
//! requests alongside an existing DHCP server without handing out IP leases
//! (`yiaddr` is always `0.0.0.0`). Runs natively on Linux and Windows with no
//! Docker or `dnsmasq` required.
//!
//! The boot filename is always written directly into the BOOTP `file` field
//! (never overloaded into options via option 52), because Microsoft's signed
//! `bootmgfw.efi` stops with `0xc0000225` if the BOOTP `file` field is empty.

use std::io;
use std::net::{IpAddr, Ipv4Addr, SocketAddr, UdpSocket};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::thread;
use std::time::Duration;

use crate::pxe_loader::{file_name, Loaders};

/// Standard DHCP server port (proxyDHCP answers `DHCPDISCOVER` here).
pub const DHCP_SERVER_PORT: u16 = 67;
/// PXE proxyDHCP unicast port (proxyDHCP answers `DHCPREQUEST` / `DHCPDISCOVER` here).
pub const PXE_PROXY_PORT: u16 = 4011;

const DHCP_CLIENT_PORT: u16 = 68;
const MAGIC_COOKIE: [u8; 4] = [99, 130, 83, 99];
const MIN_REPLY_LEN: usize = 300;
const BOOTP_HEADER_LEN: usize = 236;
const BOOTP_FILE_OFFSET: usize = 108;
const BOOTP_FILE_LEN: usize = 128;

const BOOTREQUEST: u8 = 1;
const BOOTREPLY: u8 = 2;

const MSG_DISCOVER: u8 = 1;
const MSG_OFFER: u8 = 2;
const MSG_REQUEST: u8 = 3;
const MSG_ACK: u8 = 5;

const OPT_PAD: u8 = 0;
const OPT_VENDOR_INFO: u8 = 43;
const OPT_MSG_TYPE: u8 = 53;
const OPT_SERVER_ID: u8 = 54;
const OPT_VENDOR_CLASS: u8 = 60;
const OPT_USER_CLASS: u8 = 77;
const OPT_CLIENT_ARCH: u8 = 93;
const OPT_CLIENT_NDI: u8 = 94;
const OPT_CLIENT_ID: u8 = 97;
const OPT_END: u8 = 255;

/// EFI Byte Code (arch 7, used by EDK2 / Hyper-V / OpenVMM).
pub const ARCH_EFI_BC: u16 = 7;
/// EFI x86-64 (arch 9).
pub const ARCH_EFI_X86_64: u16 = 9;
const ARCH_HTTP_X64: u16 = 16;

/// PXE discovery control bit: use boot file directly (skip boot menu / multicast).
const PXE_DISCOVERY_CONTROL: u8 = 6;
const PXE_USE_BOOTFILE: u8 = 0x08;

/// Runtime configuration for the proxyDHCP responder.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProxyDhcpConfig {
    pub server_ip: Ipv4Addr,
    pub ipxe: bool,
    /// Signed iPXE shim and site-local HTTP downloads.
    pub site_http: bool,
    /// Which signed boot manager a PC gets.
    pub loaders: Loaders,
}

/// Parsed subset of a UEFI `PXEClient` DHCP request.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DhcpRequest {
    pub htype: u8,
    pub hlen: u8,
    pub xid: [u8; 4],
    pub flags: u16,
    pub ciaddr: Ipv4Addr,
    pub giaddr: Ipv4Addr,
    pub chaddr: [u8; 16],
    pub msg_type: u8,
    pub client_arch: u16,
    pub client_ndi: [u8; 3],
    pub is_ipxe: bool,
    pub client_id: Vec<u8>,
}

/// Parse a raw UDP DHCP packet and return `Some` only for supported UEFI x64 PXE clients.
pub fn parse_request(packet: &[u8]) -> Option<DhcpRequest> {
    if packet.len() < BOOTP_HEADER_LEN + MAGIC_COOKIE.len() {
        return None;
    }
    if packet[0] != BOOTREQUEST || packet[BOOT_HEADER_COOKIE_START..BOOT_HEADER_COOKIE_END] != MAGIC_COOKIE {
        return None;
    }
    let htype = packet[1];
    let hlen = packet[2];
    if hlen > 16 {
        return None;
    }
    let xid = [packet[4], packet[5], packet[6], packet[7]];
    let flags = u16::from_be_bytes([packet[10], packet[11]]);
    let ciaddr = Ipv4Addr::new(packet[12], packet[13], packet[14], packet[15]);
    let giaddr = Ipv4Addr::new(packet[24], packet[25], packet[26], packet[27]);
    let mut chaddr = [0u8; 16];
    chaddr.copy_from_slice(&packet[28..44]);

    let mut msg_type = None;
    let mut is_pxe = false;
    let mut http = false;
    let mut is_ipxe = false;
    let mut client_arch = None;
    let mut client_ndi = [1u8, 2, 1];
    let mut client_id = Vec::new();

    let mut i = BOOT_HEADER_COOKIE_END;
    while i < packet.len() {
        match packet[i] {
            OPT_PAD => i += 1,
            OPT_END => break,
            code => {
                let len = *packet.get(i + 1)? as usize;
                let start = i + 2;
                let end = start.checked_add(len)?;
                if end > packet.len() {
                    return None;
                }
                let data = &packet[start..end];
                match code {
                    OPT_MSG_TYPE if len == 1 => msg_type = Some(data[0]),
                    OPT_VENDOR_CLASS => {
                        is_pxe = data.starts_with(b"PXEClient");
                        http = data.starts_with(b"HTTPClient");
                    }
                    OPT_USER_CLASS => is_ipxe |= contains_ipxe_user_class(data),
                    175 => is_ipxe = true,
                    OPT_CLIENT_ARCH => {
                        if len == 0 || !len.is_multiple_of(2) {
                            return None;
                        }
                        // RFC 4578 allows multiple architecture values; pick the first supported UEFI x64 entry.
                        for pair in data.as_chunks::<2>().0 {
                            let arch = u16::from_be_bytes(*pair);
                            if matches!(arch, ARCH_EFI_BC | ARCH_EFI_X86_64 | ARCH_HTTP_X64) {
                                client_arch = Some(arch);
                                break;
                            }
                        }
                    }
                    OPT_CLIENT_NDI if len == 3 => client_ndi = [data[0], data[1], data[2]],
                    OPT_CLIENT_ID if len <= u8::MAX as usize => client_id = data.to_vec(),
                    _ => {}
                }
                i = end;
            }
        }
    }

    let msg_type = msg_type?;
    let client_arch = client_arch?;
    if !(http && client_arch == ARCH_HTTP_X64 || is_pxe && matches!(client_arch, ARCH_EFI_BC | ARCH_EFI_X86_64)) {
        return None;
    }

    Some(DhcpRequest {
        htype,
        hlen,
        xid,
        flags,
        ciaddr,
        giaddr,
        chaddr,
        msg_type,
        client_arch,
        client_ndi,
        is_ipxe,
        client_id,
    })
}

const BOOT_HEADER_COOKIE_START: usize = BOOTP_HEADER_LEN;
const BOOT_HEADER_COOKIE_END: usize = BOOTP_HEADER_LEN + MAGIC_COOKIE.len();

/// Accept both raw `"iPXE"` and RFC 3004 length-prefixed `[4, 'i', 'P', 'X', 'E']`.
fn contains_ipxe_user_class(data: &[u8]) -> bool {
    if data == b"iPXE" || data.starts_with(b"iPXE") {
        return true;
    }
    let mut i = 0;
    while i < data.len() {
        let len = data[i] as usize;
        let start = i + 1;
        let Some(end) = start.checked_add(len) else {
            return false;
        };
        if end > data.len() || len == 0 {
            return false;
        }
        if &data[start..end] == b"iPXE" {
            return true;
        }
        i = end;
    }
    false
}

/// Choose the boot filename for a parsed request.
pub fn boot_filename(req: &DhcpRequest, cfg: &ProxyDhcpConfig) -> String {
    if cfg.site_http && req.is_ipxe {
        format!("http://{}:8081/boot.ipxe", cfg.server_ip)
    } else if cfg.site_http && req.client_arch == ARCH_HTTP_X64 {
        format!("http://{}:8081/uefi/snponly-shim.efi", cfg.server_ip)
    } else if cfg.site_http && !cfg.loaders.choice().macs.contains_key(&format_mac(req)) {
        "uefi/snponly-shim.efi".into()
    } else if !cfg.ipxe {
        file_name(cfg.loaders.choice().for_mac(&format_mac(req))).to_string()
    } else if req.is_ipxe {
        format!("http://{}/boot.ipxe", cfg.server_ip)
    } else {
        "snponly.efi".to_string()
    }
}

/// Build a proxyDHCP `DHCPOFFER` (port 67) or `DHCPACK` (port 4011), or `None` when ignored.
pub fn build_reply(req: &DhcpRequest, cfg: &ProxyDhcpConfig, is_proxy_port: bool) -> Option<Vec<u8>> {
    let http = req.client_arch == ARCH_HTTP_X64;
    if http && !cfg.site_http {
        return None;
    }
    let reply_type = if is_proxy_port {
        match req.msg_type {
            MSG_DISCOVER | MSG_REQUEST => MSG_ACK,
            _ => return None,
        }
    } else {
        // Port 67: answer only DISCOVER; the site DHCP server owns IP lease REQUEST/ACK.
        match req.msg_type {
            MSG_DISCOVER => MSG_OFFER,
            _ => return None,
        }
    };

    let filename = boot_filename(req, cfg);
    if filename.len() >= BOOTP_FILE_LEN {
        return None;
    }

    let mut pkt = vec![0u8; BOOTP_HEADER_LEN];
    pkt[0] = BOOTREPLY;
    pkt[1] = req.htype;
    pkt[2] = req.hlen;
    pkt[4..8].copy_from_slice(&req.xid);
    pkt[10..12].copy_from_slice(&req.flags.to_be_bytes());
    pkt[12..16].copy_from_slice(&req.ciaddr.octets());
    // yiaddr [16..20] stays 0.0.0.0: proxyDHCP never assigns a client IP address.
    pkt[20..24].copy_from_slice(&cfg.server_ip.octets());
    pkt[24..28].copy_from_slice(&req.giaddr.octets());
    pkt[28..44].copy_from_slice(&req.chaddr);
    // sname [44..108] stays zero; boot filename goes straight into BOOTP `file` (no option 52 overload).
    pkt[BOOTP_FILE_OFFSET..BOOTP_FILE_OFFSET + filename.len()].copy_from_slice(filename.as_bytes());

    pkt.extend_from_slice(&MAGIC_COOKIE);
    pkt.extend_from_slice(&[OPT_MSG_TYPE, 1, reply_type]);
    pkt.push(OPT_SERVER_ID);
    pkt.push(4);
    pkt.extend_from_slice(&cfg.server_ip.octets());
    pkt.push(OPT_VENDOR_CLASS);
    let vendor: &[u8] = if http { b"HTTPClient" } else { b"PXEClient" };
    pkt.push(vendor.len() as u8);
    pkt.extend_from_slice(vendor);
    if !req.client_id.is_empty() && req.client_id.len() <= u8::MAX as usize {
        pkt.push(OPT_CLIENT_ID);
        pkt.push(req.client_id.len() as u8);
        pkt.extend_from_slice(&req.client_id);
    }
    pkt.extend_from_slice(&[OPT_CLIENT_ARCH, 2]);
    pkt.extend_from_slice(&req.client_arch.to_be_bytes());
    pkt.extend_from_slice(&[
        OPT_CLIENT_NDI,
        3,
        req.client_ndi[0],
        req.client_ndi[1],
        req.client_ndi[2],
    ]);
    pkt.extend_from_slice(&[OPT_VENDOR_INFO, 4, PXE_DISCOVERY_CONTROL, 1, PXE_USE_BOOTFILE, OPT_END]);
    pkt.push(OPT_END);

    if pkt.len() < MIN_REPLY_LEN {
        pkt.resize(MIN_REPLY_LEN, 0);
    }
    Some(pkt)
}

/// The boot filename in a reply.
fn sent_filename(reply: &[u8]) -> String {
    let field = &reply[BOOTP_FILE_OFFSET..BOOTP_FILE_OFFSET + BOOTP_FILE_LEN];
    let end = field.iter().position(|byte| *byte == 0).unwrap_or(field.len());
    String::from_utf8_lossy(&field[..end]).into_owned()
}

/// Select the destination socket address for a proxyDHCP reply.
pub fn reply_dest(req: &DhcpRequest, peer: SocketAddr, is_proxy_port: bool) -> SocketAddr {
    if is_proxy_port {
        return peer;
    }
    if req.giaddr != Ipv4Addr::UNSPECIFIED {
        SocketAddr::new(IpAddr::V4(req.giaddr), DHCP_SERVER_PORT)
    } else if req.ciaddr != Ipv4Addr::UNSPECIFIED {
        SocketAddr::new(IpAddr::V4(req.ciaddr), DHCP_CLIENT_PORT)
    } else {
        SocketAddr::new(IpAddr::V4(Ipv4Addr::BROADCAST), DHCP_CLIENT_PORT)
    }
}

fn format_mac(req: &DhcpRequest) -> String {
    let n = usize::from(req.hlen).min(6);
    req.chaddr[..n]
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect::<Vec<_>>()
        .join(":")
}

/// Pin a UDP socket to one network interface on Linux (`SO_BINDTODEVICE`) so
/// broadcast discovery replies leave the client NIC even when the default route
/// points elsewhere. Returns `Unsupported` on non-Linux targets (callers warn).
pub fn bind_to_interface(sock: &UdpSocket, interface: &str) -> io::Result<()> {
    #[cfg(target_os = "linux")]
    {
        use std::ffi::CString;
        use std::os::unix::io::AsRawFd;
        const SOL_SOCKET: i32 = 1;
        const SO_BINDTODEVICE: i32 = 25;
        extern "C" {
            fn setsockopt(fd: i32, level: i32, optname: i32, optval: *const std::ffi::c_void, optlen: u32) -> i32;
        }
        let name = CString::new(interface)
            .map_err(|_| io::Error::new(io::ErrorKind::InvalidInput, "NUL in interface name"))?;
        let bytes = name.as_bytes_with_nul();
        // SAFETY: `fd` is owned by `sock`, `bytes` is a live NUL-terminated buffer for the duration of the call.
        let rc = unsafe {
            setsockopt(
                sock.as_raw_fd(),
                SOL_SOCKET,
                SO_BINDTODEVICE,
                bytes.as_ptr().cast(),
                bytes.len() as u32,
            )
        };
        if rc != 0 {
            return Err(io::Error::last_os_error());
        }
        Ok(())
    }
    #[cfg(not(target_os = "linux"))]
    {
        let _ = (sock, interface);
        Err(io::Error::new(
            io::ErrorKind::Unsupported,
            "interface binding is only supported on Linux",
        ))
    }
}

fn serve_loop(
    mut cfg: ProxyDhcpConfig,
    sock: UdpSocket,
    is_proxy_port: bool,
    stop: Arc<AtomicBool>,
    available: impl Fn() -> bool,
) -> io::Result<()> {
    let prefer_http = cfg.site_http;
    sock.set_broadcast(true)?;
    sock.set_read_timeout(Some(Duration::from_millis(200)))?;
    let mut buf = [0u8; 4096];
    let label = if is_proxy_port { "DHCPACK" } else { "DHCPOFFER" };
    let port_num = if is_proxy_port {
        PXE_PROXY_PORT
    } else {
        DHCP_SERVER_PORT
    };
    while !stop.load(Ordering::Relaxed) {
        let (len, peer) = match sock.recv_from(&mut buf) {
            Ok(res) => res,
            Err(e) if crate::pxe::passing(&e) => continue,
            Err(e) => return Err(e),
        };
        let Some(req) = parse_request(&buf[..len]) else {
            continue;
        };
        cfg.site_http = prefer_http && available();
        let Some(reply) = build_reply(&req, &cfg, is_proxy_port) else {
            continue;
        };
        let dest = reply_dest(&req, peer, is_proxy_port);
        if let Err(e) = sock.send_to(&reply, dest) {
            eprintln!("rdt: pxe {label} send to {dest} failed: {e}");
            continue;
        }
        eprintln!(
            "rdt: pxe {label} (port {port_num}) to {dest} mac={} arch={} file={}",
            format_mac(&req),
            req.client_arch,
            sent_filename(&reply)
        );
    }
    Ok(())
}

/// Serve proxyDHCP on two pre-bound UDP sockets (port 67 discovery + port 4011 PXE unicast).
/// If either socket worker exits with an error or panics, `stop` is signaled so the peer stops too.
pub fn serve_sockets(
    cfg: ProxyDhcpConfig,
    dhcp_sock: UdpSocket,
    proxy_sock: UdpSocket,
    stop: Arc<AtomicBool>,
) -> io::Result<()> {
    serve_checked(cfg, dhcp_sock, proxy_sock, stop, || true)
}

/// Check the HTTP listener and boot set before each offer, including port 4011.
pub fn serve_checked(
    cfg: ProxyDhcpConfig,
    dhcp_sock: UdpSocket,
    proxy_sock: UdpSocket,
    stop: Arc<AtomicBool>,
    available: impl Fn() -> bool + Clone + Send + 'static,
) -> io::Result<()> {
    let proxy_available = available.clone();
    let proxy_stop = Arc::clone(&stop);
    let proxy_cfg = cfg.clone();
    let proxy_handle = thread::spawn(move || {
        let res = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            serve_loop(proxy_cfg, proxy_sock, true, Arc::clone(&proxy_stop), proxy_available)
        }));
        // Always wake the port-67 loop when the port-4011 worker stops.
        proxy_stop.store(true, Ordering::Relaxed);
        match res {
            Ok(inner) => inner,
            Err(_) => Err(io::Error::other("proxyDHCP port 4011 thread panicked")),
        }
    });
    let dhcp_res = serve_loop(cfg, dhcp_sock, false, Arc::clone(&stop), available);
    stop.store(true, Ordering::Relaxed);
    let proxy_res = proxy_handle
        .join()
        .map_err(|_| io::Error::other("proxyDHCP port 4011 thread panicked"))?;
    dhcp_res.and(proxy_res)
}

/// Bind `dhcp_bind` (`0.0.0.0:67`) and `proxy_bind` (`0.0.0.0:4011`) and serve until `stop` turns true.
pub fn serve(
    cfg: ProxyDhcpConfig,
    dhcp_bind: SocketAddr,
    proxy_bind: SocketAddr,
    stop: Arc<AtomicBool>,
) -> io::Result<()> {
    let dhcp_sock = UdpSocket::bind(dhcp_bind)?;
    let proxy_sock = UdpSocket::bind(proxy_bind)?;
    serve_sockets(cfg, dhcp_sock, proxy_sock, stop)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn make_packet(msg_type: u8, vendor: &[u8], arch: Option<u16>, user_class: Option<&[u8]>, uuid: &[u8]) -> Vec<u8> {
        let mut p = vec![0u8; BOOTP_HEADER_LEN];
        p[0] = BOOTREQUEST;
        p[1] = 1; // Ethernet
        p[2] = 6;
        p[4..8].copy_from_slice(&[0xde, 0xad, 0xbe, 0xef]);
        p[10..12].copy_from_slice(&0x8000u16.to_be_bytes());
        p[28..34].copy_from_slice(&[0x52, 0x54, 0x00, 0x12, 0x34, 0x56]);
        p.extend_from_slice(&MAGIC_COOKIE);
        p.extend_from_slice(&[OPT_MSG_TYPE, 1, msg_type]);
        if !vendor.is_empty() {
            p.push(OPT_VENDOR_CLASS);
            p.push(vendor.len() as u8);
            p.extend_from_slice(vendor);
        }
        if let Some(a) = arch {
            p.push(OPT_CLIENT_ARCH);
            p.push(2);
            p.extend_from_slice(&a.to_be_bytes());
        }
        if let Some(uc) = user_class {
            p.push(OPT_USER_CLASS);
            p.push(uc.len() as u8);
            p.extend_from_slice(uc);
        }
        if !uuid.is_empty() {
            p.push(OPT_CLIENT_ID);
            p.push(uuid.len() as u8);
            p.extend_from_slice(uuid);
        }
        p.push(OPT_END);
        p
    }

    fn read_option(pkt: &[u8], want: u8) -> Option<&[u8]> {
        let mut i = BOOT_HEADER_COOKIE_END;
        while i < pkt.len() {
            match pkt[i] {
                OPT_PAD => i += 1,
                OPT_END => return None,
                code => {
                    let len = *pkt.get(i + 1)? as usize;
                    let data = pkt.get(i + 2..i + 2 + len)?;
                    if code == want {
                        return Some(data);
                    }
                    i += 2 + len;
                }
            }
        }
        None
    }

    fn read_file(pkt: &[u8]) -> String {
        let raw = &pkt[BOOTP_FILE_OFFSET..BOOTP_FILE_OFFSET + BOOTP_FILE_LEN];
        let nul = raw.iter().position(|&b| b == 0).unwrap_or(raw.len());
        String::from_utf8(raw[..nul].to_vec()).unwrap()
    }

    #[test]
    fn signed_offer_and_ack_keep_bootfile_in_bootp_header() {
        let cfg = ProxyDhcpConfig {
            server_ip: Ipv4Addr::new(10, 77, 0, 10),
            ipxe: false,
            site_http: false,
            loaders: Loaders::default(),
        };
        let uuid = [0u8; 17];
        for arch in [ARCH_EFI_BC, ARCH_EFI_X86_64] {
            let discover = make_packet(
                MSG_DISCOVER,
                b"PXEClient:Arch:00007:UNDI:003016",
                Some(arch),
                None,
                &uuid,
            );
            let req = parse_request(&discover).unwrap();
            let offer = build_reply(&req, &cfg, false).unwrap();
            assert!(offer.len() >= MIN_REPLY_LEN);
            assert_eq!(offer[0], BOOTREPLY);
            assert_eq!(&offer[4..8], &[0xde, 0xad, 0xbe, 0xef]);
            assert_eq!(&offer[16..20], &[0, 0, 0, 0]);
            assert_eq!(&offer[20..24], &[10, 77, 0, 10]);
            assert_eq!(read_file(&offer), "bootmgfw.efi");
            assert_eq!(read_option(&offer, OPT_MSG_TYPE), Some(&[MSG_OFFER][..]));
            assert_eq!(read_option(&offer, OPT_SERVER_ID), Some(&[10, 77, 0, 10][..]));
            assert_eq!(read_option(&offer, OPT_VENDOR_CLASS), Some(&b"PXEClient"[..]));
            assert_eq!(read_option(&offer, OPT_CLIENT_ID), Some(&uuid[..]));
            assert_eq!(read_option(&offer, OPT_CLIENT_ARCH), Some(&arch.to_be_bytes()[..]));
            assert_eq!(read_option(&offer, OPT_CLIENT_NDI), Some(&[1u8, 2, 1][..]));
            assert_eq!(read_option(&offer, OPT_VENDOR_INFO), Some(&[6, 1, 0x08, 255][..]));
            assert!(read_option(&offer, 52).is_none());

            let request = make_packet(
                MSG_REQUEST,
                b"PXEClient:Arch:00009:UNDI:003016",
                Some(arch),
                None,
                &uuid,
            );
            let req2 = parse_request(&request).unwrap();
            assert!(build_reply(&req2, &cfg, false).is_none());
            let ack = build_reply(&req2, &cfg, true).unwrap();
            assert_eq!(read_option(&ack, OPT_MSG_TYPE), Some(&[MSG_ACK][..]));
            assert_eq!(read_option(&ack, OPT_CLIENT_ARCH), Some(&arch.to_be_bytes()[..]));
            assert_eq!(read_option(&ack, OPT_CLIENT_NDI), Some(&[1u8, 2, 1][..]));
            assert_eq!(read_file(&ack), "bootmgfw.efi");
        }

        // RFC 4578: option 93 may list multiple architectures; reject odd-length lists.
        let mut multi = make_packet(MSG_DISCOVER, b"PXEClient", None, None, &[]);
        multi.pop(); // remove OPT_END
        multi.extend_from_slice(&[OPT_CLIENT_ARCH, 4, 0, 6, 0, 9, OPT_END]);
        assert_eq!(parse_request(&multi).unwrap().client_arch, ARCH_EFI_X86_64);
        let mut odd = make_packet(MSG_DISCOVER, b"PXEClient", None, None, &[]);
        odd.pop();
        odd.extend_from_slice(&[OPT_CLIENT_ARCH, 3, 0, 9, 1, OPT_END]);
        assert!(parse_request(&odd).is_none());
    }

    #[test]
    fn a_pc_gets_the_boot_manager_chosen_for_it() {
        let dir = tempfile::tempdir().unwrap();
        let cfg = ProxyDhcpConfig {
            server_ip: Ipv4Addr::new(10, 77, 0, 10),
            ipxe: false,
            site_http: false,
            loaders: Loaders {
                root: Some(dir.path().to_path_buf()),
                default: None,
            },
        };
        let packet = make_packet(MSG_DISCOVER, b"PXEClient", Some(ARCH_EFI_X86_64), None, &[]);
        let request = parse_request(&packet).unwrap();
        let file = |cfg: &ProxyDhcpConfig| sent_filename(&build_reply(&request, cfg, false).unwrap());
        assert_eq!(file(&cfg), "bootmgfw.efi");
        std::fs::write(dir.path().join("loader.conf"), "52:54:00:12:34:56=2023").unwrap();
        assert_eq!(file(&cfg), "bootmgfw.efi", "not staged yet");
        std::fs::write(dir.path().join("bootmgfw-2023.efi"), "x").unwrap();
        assert_eq!(file(&cfg), "bootmgfw-2023.efi");
        std::fs::write(dir.path().join("loader.conf"), "default=2023\n52:54:00:12:34:56=2011").unwrap();
        assert_eq!(file(&cfg), "bootmgfw.efi");
    }

    #[test]
    fn site_boot_chain_uses_the_local_http_server() {
        let cfg = ProxyDhcpConfig {
            server_ip: Ipv4Addr::new(10, 0, 0, 5),
            ipxe: false,
            site_http: true,
            loaders: Loaders::default(),
        };
        let request = |vendor: &[u8], arch, user: Option<&[u8]>| {
            parse_request(&make_packet(MSG_DISCOVER, vendor, Some(arch), user, &[])).unwrap()
        };
        let http = request(b"HTTPClient", ARCH_HTTP_X64, None);
        let offer = build_reply(&http, &cfg, false).unwrap();
        assert_eq!(read_option(&offer, OPT_VENDOR_CLASS), Some(b"HTTPClient".as_slice()));
        assert_eq!(read_file(&offer), "http://10.0.0.5:8081/uefi/snponly-shim.efi");
        assert_eq!(
            boot_filename(&request(b"PXEClient", ARCH_EFI_BC, None), &cfg),
            "uefi/snponly-shim.efi"
        );
        assert_eq!(
            boot_filename(&request(b"PXEClient", ARCH_EFI_BC, Some(b"iPXE")), &cfg),
            "http://10.0.0.5:8081/boot.ipxe"
        );
    }

    #[test]
    fn ignores_non_pxe_and_bios_clients() {
        let non_pxe = make_packet(MSG_DISCOVER, b"MSFT 5.0", Some(ARCH_EFI_BC), None, &[]);
        assert!(parse_request(&non_pxe).is_none());
        let bios = make_packet(MSG_DISCOVER, b"PXEClient:Arch:00000:UNDI:002001", Some(0), None, &[]);
        assert!(parse_request(&bios).is_none());
        assert!(parse_request(&[0u8; 50]).is_none());
    }

    #[test]
    fn ipxe_mode_handles_raw_and_rfc3004_user_class() {
        let cfg = ProxyDhcpConfig {
            server_ip: Ipv4Addr::new(10, 0, 0, 5),
            ipxe: true,
            site_http: false,
            loaders: Loaders::default(),
        };
        let stage1 = parse_request(&make_packet(MSG_DISCOVER, b"PXEClient", Some(ARCH_EFI_BC), None, &[])).unwrap();
        assert_eq!(read_file(&build_reply(&stage1, &cfg, false).unwrap()), "snponly.efi");

        let raw = parse_request(&make_packet(
            MSG_DISCOVER,
            b"PXEClient",
            Some(ARCH_EFI_X86_64),
            Some(b"iPXE"),
            &[],
        ))
        .unwrap();
        assert_eq!(
            read_file(&build_reply(&raw, &cfg, false).unwrap()),
            "http://10.0.0.5/boot.ipxe"
        );

        let rfc = parse_request(&make_packet(
            MSG_DISCOVER,
            b"PXEClient",
            Some(ARCH_EFI_BC),
            Some(b"\x04iPXE"),
            &[],
        ))
        .unwrap();
        assert_eq!(
            read_file(&build_reply(&rfc, &cfg, false).unwrap()),
            "http://10.0.0.5/boot.ipxe"
        );
    }

    #[test]
    fn proxy_falls_back_when_http_goes_away_and_recovers() {
        let cfg = ProxyDhcpConfig {
            server_ip: Ipv4Addr::LOCALHOST,
            ipxe: false,
            site_http: true,
            loaders: Loaders::default(),
        };
        let socket = || UdpSocket::bind("127.0.0.1:0").unwrap();
        let proxy = socket();
        let addr = proxy.local_addr().unwrap();
        let stop = Arc::new(AtomicBool::new(false));
        let stopping = stop.clone();
        let ready = Arc::new(AtomicBool::new(true));
        let monitor = ready.clone();
        let worker = thread::spawn(move || {
            serve_checked(cfg, socket(), proxy, stopping, move || monitor.load(Ordering::SeqCst))
        });
        let client = socket();
        client.set_read_timeout(Some(Duration::from_secs(3))).unwrap();
        let packet = make_packet(MSG_REQUEST, b"PXEClient", Some(ARCH_EFI_BC), None, &[]);
        let mut buf = [0; 1024];
        for (up, file) in [
            (true, "uefi/snponly-shim.efi"),
            (false, "bootmgfw.efi"),
            (true, "uefi/snponly-shim.efi"),
        ] {
            ready.store(up, Ordering::SeqCst);
            client.send_to(&packet, addr).unwrap();
            let n = client.recv(&mut buf).unwrap();
            assert_eq!(read_file(&buf[..n]), file);
        }
        stop.store(true, Ordering::Relaxed);
        worker.join().unwrap().unwrap();
    }

    #[test]
    fn loopback_round_trip_serves_offer_and_ack() {
        let cfg = ProxyDhcpConfig {
            server_ip: Ipv4Addr::new(127, 0, 0, 1),
            ipxe: false,
            site_http: false,
            loaders: Loaders::default(),
        };
        let dhcp_sock = UdpSocket::bind("127.0.0.1:0").unwrap();
        let proxy_sock = UdpSocket::bind("127.0.0.1:0").unwrap();
        let dhcp_addr = dhcp_sock.local_addr().unwrap();
        let proxy_addr = proxy_sock.local_addr().unwrap();
        let stop = Arc::new(AtomicBool::new(false));
        let stop_c = Arc::clone(&stop);
        let server = thread::spawn(move || serve_sockets(cfg, dhcp_sock, proxy_sock, stop_c));

        let client = UdpSocket::bind("127.0.0.1:0").unwrap();
        client.set_read_timeout(Some(Duration::from_secs(2))).unwrap();
        let client_addr = client.local_addr().unwrap();

        // A PC that asks and is gone, and a packet larger than any DHCP message: the server goes on.
        let gone = UdpSocket::bind("127.0.0.1:0").unwrap();
        let ask = make_packet(MSG_REQUEST, b"PXEClient", Some(ARCH_EFI_BC), None, &[]);
        gone.send_to(&ask, proxy_addr).unwrap();
        drop(gone);
        client.send_to(&[0; 6000], proxy_addr).unwrap();
        thread::sleep(Duration::from_millis(300));

        // Port 4011 unicast reply directly back to client_addr.
        let req_pkt = make_packet(MSG_REQUEST, b"PXEClient", Some(ARCH_EFI_BC), None, &[]);
        client.send_to(&req_pkt, proxy_addr).unwrap();
        let mut buf = [0u8; 1024];
        let (n, _) = client.recv_from(&mut buf).unwrap();
        assert_eq!(read_option(&buf[..n], OPT_MSG_TYPE), Some(&[MSG_ACK][..]));
        assert_eq!(read_file(&buf[..n]), "bootmgfw.efi");

        // Port 67 reply destination helper honors giaddr, ciaddr, then broadcast.
        let mut req = parse_request(&req_pkt).unwrap();
        assert_eq!(
            reply_dest(&req, client_addr, false),
            SocketAddr::new(IpAddr::V4(Ipv4Addr::BROADCAST), DHCP_CLIENT_PORT)
        );
        req.ciaddr = Ipv4Addr::new(10, 0, 0, 20);
        assert_eq!(
            reply_dest(&req, client_addr, false),
            SocketAddr::new(IpAddr::V4(req.ciaddr), DHCP_CLIENT_PORT)
        );
        req.giaddr = Ipv4Addr::new(10, 0, 0, 1);
        assert_eq!(
            reply_dest(&req, client_addr, false),
            SocketAddr::new(IpAddr::V4(req.giaddr), DHCP_SERVER_PORT)
        );
        // Verify port 67 is alive and safely ignores REQUEST without hanging.
        let _ = client.send_to(&req_pkt, dhcp_addr);

        stop.store(true, Ordering::Relaxed);
        server.join().unwrap().unwrap();
    }
}
