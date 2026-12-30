//! PXE CLI subcommands: `rdt pxe serve`, `rdt pxe tftp`, and `rdt pxe dhcp`.

use super::*;

fn spawn_stop_watcher() -> (
    std::sync::Arc<std::sync::atomic::AtomicBool>,
    std::thread::JoinHandle<()>,
) {
    let stop = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
    let stop_watcher = std::sync::Arc::clone(&stop);
    let watcher = std::thread::spawn(move || {
        while !stop_watcher.load(std::sync::atomic::Ordering::Relaxed) {
            if progress::interrupted() {
                stop_watcher.store(true, std::sync::atomic::Ordering::Relaxed);
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(100));
        }
    });
    (stop, watcher)
}

fn parse_sockaddr(label: &str, value: &str) -> Result<std::net::SocketAddr, ExitCode> {
    value.parse().map_err(|e| {
        eprintln!("rdt: invalid {label} address '{value}': {e}");
        ExitCode::FAILURE
    })
}

fn bind_udp(label: &str, addr: std::net::SocketAddr) -> Result<std::net::UdpSocket, ExitCode> {
    std::net::UdpSocket::bind(addr).map_err(|e| {
        if e.kind() == std::io::ErrorKind::PermissionDenied {
            eprintln!(
                "rdt: cannot bind {label} on {addr}: {e} (privileged port requires root/Admin or CAP_NET_BIND_SERVICE)"
            );
        } else {
            eprintln!("rdt: cannot bind {label} on {addr}: {e}");
        }
        ExitCode::FAILURE
    })
}

/// Run the read-only native Rust RFC 7440 TFTP server until Ctrl+C.
pub(super) fn pxe_tftp(root: &str, bind: Option<&str>) -> ExitCode {
    let addr = match parse_sockaddr("--bind", bind.unwrap_or("0.0.0.0:69")) {
        Ok(a) => a,
        Err(code) => return code,
    };
    let (stop, watcher) = spawn_stop_watcher();
    eprintln!("rdt: serving TFTP (RFC 7440) from {root} on {addr}");
    let res = rdt_share::pxe_tftp::serve(Path::new(root), addr, std::sync::Arc::clone(&stop));
    stop.store(true, std::sync::atomic::Ordering::Relaxed);
    let _ = watcher.join();
    match res {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) if e.kind() == std::io::ErrorKind::PermissionDenied => {
            eprintln!("rdt: cannot bind {addr}: {e} (port 69 requires root/Admin or CAP_NET_BIND_SERVICE)");
            ExitCode::FAILURE
        }
        Err(e) => {
            eprintln!("rdt: tftp server failed on {addr}: {e}");
            ExitCode::FAILURE
        }
    }
}

/// Run the standalone pure-Rust PXE proxyDHCP responder (UDP 67 + UDP 4011) until Ctrl+C.
pub(super) fn pxe_dhcp(
    server: Option<&str>,
    bind_dhcp: Option<&str>,
    bind_proxy: Option<&str>,
    ipxe: bool,
    root: Option<&str>,
    secure_boot_ca: Option<&str>,
) -> ExitCode {
    let default = match parse_ca(secure_boot_ca) {
        Ok(ca) => ca,
        Err(code) => return code,
    };
    let Some(server) = server else {
        eprintln!("rdt: pxe dhcp needs --server <this host's IP on the client network>");
        return ExitCode::FAILURE;
    };
    let Ok(server_ip) = server.parse::<std::net::Ipv4Addr>() else {
        eprintln!("rdt: --server must be an IPv4 address");
        return ExitCode::FAILURE;
    };
    let dhcp_addr = match parse_sockaddr("--bind-dhcp", bind_dhcp.unwrap_or("0.0.0.0:67")) {
        Ok(a) => a,
        Err(code) => return code,
    };
    let proxy_addr = match parse_sockaddr("--bind-proxy", bind_proxy.unwrap_or("0.0.0.0:4011")) {
        Ok(a) => a,
        Err(code) => return code,
    };
    let loaders = rdt_share::pxe_loader::Loaders {
        root: root.map(PathBuf::from),
        default,
    };
    let cfg = rdt_share::pxe_dhcp::ProxyDhcpConfig {
        server_ip,
        ipxe,
        site_http: false,
        loaders,
    };
    let (stop, watcher) = spawn_stop_watcher();
    eprintln!(
        "rdt: serving proxyDHCP ({}) for {server_ip} on {dhcp_addr} and {proxy_addr}",
        if ipxe { "iPXE" } else { "signed bootmgr" }
    );
    let res = rdt_share::pxe_dhcp::serve(cfg, dhcp_addr, proxy_addr, std::sync::Arc::clone(&stop));
    stop.store(true, std::sync::atomic::Ordering::Relaxed);
    let _ = watcher.join();
    match res {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) if e.kind() == std::io::ErrorKind::PermissionDenied => {
            eprintln!("rdt: cannot bind proxyDHCP: {e} (port 67 requires root/Admin or CAP_NET_BIND_SERVICE)");
            ExitCode::FAILURE
        }
        Err(e) => {
            eprintln!("rdt: proxyDHCP server failed: {e}");
            ExitCode::FAILURE
        }
    }
}

/// Which boot manager and TFTP sizes to write into the PXE root. Without them it keeps what it has.
#[derive(Default)]
pub(super) struct PxeOptions<'a> {
    pub tftp_only: bool,
    pub secure_boot_ca: Option<&'a str>,
    pub block_size: Option<&'a str>,
    pub window_size: Option<&'a str>,
}

impl PxeOptions<'_> {
    fn save(&self, root: &Path) -> std::io::Result<()> {
        use rdt_share::{pxe_loader, pxe_tuning};
        let bad = |text: String| std::io::Error::new(std::io::ErrorKind::InvalidInput, text);
        if let Some(ca) = self.secure_boot_ca {
            let mut choice = pxe_loader::Choice::load(root)?;
            choice.default = ca.parse().map_err(bad)?;
            if choice.default == SecureBootCa::Uefi2023 && !pxe_loader::has_2023(root) {
                return Err(bad(
                    "the media have no boot manager signed by Windows UEFI CA 2023. Run rdt boot stage with a newer boot image"
                        .into(),
                ));
            }
            choice.save(root)?;
        }
        if self.block_size.is_some() || self.window_size.is_some() {
            let mut rules = pxe_tuning::Rules::load(root)?;
            let number = |name: &str, value: Option<&str>, usual: u32| match value {
                Some(text) => text.parse().map_err(|_| bad(format!("{name} must be a number"))),
                None => Ok(usual),
            };
            let now = rules.default;
            let block = number("--block-size", self.block_size, now.map_or(4096, |s| s.block))?;
            let window = number(
                "--window-size",
                self.window_size,
                now.map_or(16, |s| u32::from(s.window)),
            )?;
            let window = u16::try_from(window).unwrap_or(u16::MAX);
            rules.default = Some(pxe_tuning::Sizes::new(block, window).map_err(bad)?);
            rules.save(root)?;
        }
        Ok(())
    }
}

fn parse_ca(text: Option<&str>) -> Result<Option<SecureBootCa>, ExitCode> {
    text.map(str::parse).transpose().map_err(|e| {
        eprintln!("rdt: {e}");
        ExitCode::FAILURE
    })
}

/// Stage a PXE root from a media tree and serve it natively (pure-Rust TFTP +
/// proxyDHCP) for signed UEFI PXE, or via Docker/dnsmasq for `--ipxe` / `--docker`.
#[allow(clippy::too_many_arguments)]
pub(super) fn pxe_serve(
    media: &str,
    root: &str,
    boot_wim: Option<&str>,
    server: Option<&str>,
    interface: Option<&str>,
    ipxe: bool,
    no_run: bool,
    use_docker: bool,
    options: PxeOptions,
) -> ExitCode {
    use rdt_agent::site::standalone;
    use std::sync::Arc;
    if options.tftp_only && (ipxe || use_docker) {
        eprintln!("rdt: --tftp-only is for native PXE and conflicts with --ipxe and --docker");
        return ExitCode::FAILURE;
    }
    let (Some(boot_wim), Some(server)) = (boot_wim, server) else {
        eprintln!("rdt: pxe serve needs --boot-wim <wim> and --server <this host's IP on the client network>");
        return ExitCode::FAILURE;
    };
    let Ok(server_ip) = server.parse::<std::net::Ipv4Addr>() else {
        eprintln!("rdt: --server must be an IPv4 address");
        return ExitCode::FAILURE;
    };
    if let Some(nic) = interface {
        if !rdt_share::pxe::valid_interface(nic) {
            eprintln!("rdt: --interface must be a single interface name");
            return ExitCode::FAILURE;
        }
    }
    let media = Path::new(media);
    let _media_lock = match lock_complete_media(media, true) {
        Ok(lock) => lock,
        Err(error) => {
            eprintln!("rdt: {error}");
            return ExitCode::FAILURE;
        }
    };
    let root_path = Path::new(root);
    let staged = rdt_share::pxe::stage_root(&media.join("Content"), Path::new(boot_wim), root_path)
        .and_then(|n| rdt_share::boot_publish::forget(root_path).map(|()| n))
        .and_then(|n| options.save(root_path).map(|()| n))
        .and_then(|n| rdt_share::pxe::write_config(root_path, server, interface, ipxe).map(|_| n));
    drop(_media_lock);
    match staged {
        Ok(n) => {
            progress::checkpoint(root_path);
            println!(
                "pxe root staged: {root} ({n} file(s), {} path)",
                if ipxe {
                    "iPXE"
                } else if !use_docker && !options.tftp_only && standalone::complete(root_path) {
                    "signed iPXE with TFTP fallback"
                } else {
                    "signed bootmgr"
                }
            );
        }
        Err(e) => {
            eprintln!("rdt: {e}");
            return ExitCode::FAILURE;
        }
    }
    let tftp_bind = std::net::SocketAddr::new(std::net::IpAddr::V4(server_ip), 69);
    let native = !ipxe && !use_docker;
    if native {
        if no_run {
            if !options.tftp_only && standalone::complete(root_path) {
                println!("Run this command without --no-run for HTTP boot on TCP 8081. TFTP-only commands follow.");
            }
            let quoted_root = root.replace('\'', "'\\''");
            println!("rdt pxe tftp '{quoted_root}' --bind {tftp_bind} &");
            println!("rdt pxe dhcp --server {server_ip} --root '{quoted_root}'");
            return ExitCode::SUCCESS;
        }
        if progress::interrupted() {
            return ExitCode::from(130);
        }
        let tftp_sock = match bind_udp("TFTP", tftp_bind) {
            Ok(s) => s,
            Err(code) => return code,
        };
        let dhcp_bind = std::net::SocketAddr::from(([0, 0, 0, 0], rdt_share::pxe_dhcp::DHCP_SERVER_PORT));
        let proxy_bind = std::net::SocketAddr::from(([0, 0, 0, 0], rdt_share::pxe_dhcp::PXE_PROXY_PORT));
        let dhcp_sock = match bind_udp("proxyDHCP", dhcp_bind) {
            Ok(s) => s,
            Err(code) => return code,
        };
        let proxy_sock = match bind_udp("proxyDHCP", proxy_bind) {
            Ok(s) => s,
            Err(code) => return code,
        };
        if let Some(nic) = interface {
            for (label, sock) in [("proxyDHCP port 67", &dhcp_sock), ("proxyDHCP port 4011", &proxy_sock)] {
                match rdt_share::pxe_dhcp::bind_to_interface(sock, nic) {
                    Ok(()) => {}
                    Err(e) if e.kind() == std::io::ErrorKind::Unsupported => {
                        eprintln!("rdt: warning: --interface {nic} is not supported on this OS; using routing table for {server_ip}");
                        break;
                    }
                    Err(e) => {
                        eprintln!("rdt: cannot bind {label} to interface '{nic}': {e}");
                        return ExitCode::FAILURE;
                    }
                }
            }
        }
        let (stop, watcher) = spawn_stop_watcher();
        let tftp_root = root_path.to_path_buf();
        let tftp_stop = std::sync::Arc::clone(&stop);
        let tftp_thread = std::thread::spawn(move || {
            let res = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                rdt_share::pxe_tftp::serve_socket(&tftp_root, tftp_sock, std::sync::Arc::clone(&tftp_stop))
            }));
            // Stop proxyDHCP immediately if the TFTP worker exits or panics.
            tftp_stop.store(true, std::sync::atomic::Ordering::Relaxed);
            match res {
                Ok(inner) => inner,
                Err(_) => Err(std::io::Error::other("TFTP thread panicked")),
            }
        });
        eprintln!("rdt: serving TFTP (RFC 7440) from {root} on {tftp_bind}");
        let http = if options.tftp_only {
            None
        } else {
            match standalone::start(root_path, server_ip, interface, stop.clone()) {
                Ok(worker) => {
                    eprintln!("rdt: serving signed iPXE and HTTP boot on {server_ip}:8081 with TFTP fallback");
                    Some(Arc::new(worker))
                }
                Err(error) => {
                    eprintln!("rdt: HTTP boot unavailable ({error}), using Windows TFTP boot");
                    None
                }
            }
        };
        eprintln!("rdt: serving native proxyDHCP for {server_ip} on {dhcp_bind} and {proxy_bind}");
        let cfg = rdt_share::pxe_dhcp::ProxyDhcpConfig {
            server_ip,
            ipxe: false,
            site_http: http.is_some(),
            loaders: rdt_share::pxe_loader::Loaders {
                root: Some(root_path.to_path_buf()),
                default: None,
            },
        };
        let boot_root = root_path.to_owned();
        let monitor = http.clone();
        let dhcp_res = rdt_share::pxe_dhcp::serve_checked(cfg, dhcp_sock, proxy_sock, stop.clone(), move || {
            monitor.as_ref().is_some_and(|worker| !worker.is_finished()) && standalone::complete(&boot_root)
        });
        stop.store(true, std::sync::atomic::Ordering::Relaxed);
        if let Some(worker) = http.and_then(Arc::into_inner) {
            if !matches!(worker.join(), Ok(Ok(()))) {
                eprintln!("rdt: HTTP boot worker exited unexpectedly");
            }
        }
        let tftp_res = tftp_thread
            .join()
            .unwrap_or_else(|_| Err(std::io::Error::other("TFTP thread panicked")));
        let _ = watcher.join();
        if let Err(e) = tftp_res {
            eprintln!("rdt: tftp server failed on {tftp_bind}: {e}");
            return ExitCode::FAILURE;
        }
        return match dhcp_res {
            Ok(()) => ExitCode::SUCCESS,
            Err(e) => {
                eprintln!("rdt: proxyDHCP server failed: {e}");
                ExitCode::FAILURE
            }
        };
    }

    let abs = std::fs::canonicalize(root_path).unwrap_or_else(|_| root_path.to_path_buf());
    // Docker rejects Windows' verbatim \\?\ prefix in volume paths.
    let raw = abs.to_string_lossy();
    let abs = if let Some(rest) = raw.strip_prefix(r"\\?\UNC\") {
        format!(r"\\{rest}")
    } else {
        raw.strip_prefix(r"\\?\").unwrap_or(&raw).to_string()
    };
    let run = rdt_share::pxe::docker_run_args(&abs);
    if no_run {
        println!(
            "docker build -t {} - <<'EOF'\n{}EOF",
            rdt_share::pxe::IMAGE,
            rdt_share::pxe::DOCKERFILE
        );
        let quoted: Vec<String> = run
            .iter()
            .map(|a| {
                if a.chars().any(char::is_whitespace) {
                    format!("'{}'", a.replace('\'', "'\\''"))
                } else {
                    a.clone()
                }
            })
            .collect();
        println!("rdt pxe tftp '{}' --bind {tftp_bind} &", root.replace('\'', "'\\''"));
        println!("docker {}", quoted.join(" "));
        return ExitCode::SUCCESS;
    }
    if cfg!(windows) {
        eprintln!("rdt: warning: Docker Desktop's VM does not see the clients' DHCP broadcasts; run this on a Linux Docker host on the client network");
    }
    if progress::interrupted() {
        return ExitCode::from(130);
    }
    let built = std::process::Command::new("docker")
        .args(["build", "-t", rdt_share::pxe::IMAGE, "-"])
        .stdin(std::process::Stdio::piped())
        .spawn()
        .and_then(|mut child| {
            use std::io::Write;
            child
                .stdin
                .take()
                .expect("piped stdin")
                .write_all(rdt_share::pxe::DOCKERFILE.as_bytes())?;
            wait_or_stop(child, progress::interrupted, || {})
        });
    if progress::interrupted() {
        return ExitCode::from(130);
    }
    if !matches!(built, Ok(Some(s)) if s.success()) {
        eprintln!("rdt: docker build of {} failed", rdt_share::pxe::IMAGE);
        return ExitCode::FAILURE;
    }
    // Start native RFC 7440 TFTP before dnsmasq so clients always find UDP 69 ready.
    let tftp_sock = match bind_udp("TFTP", tftp_bind) {
        Ok(s) => s,
        Err(code) => return code,
    };
    let tftp_stop = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
    let tftp_root = root_path.to_path_buf();
    let tftp_stop_c = std::sync::Arc::clone(&tftp_stop);
    let tftp_thread = std::thread::spawn(move || {
        if let Err(e) = rdt_share::pxe_tftp::serve_socket(&tftp_root, tftp_sock, tftp_stop_c) {
            eprintln!("rdt: tftp server failed on {tftp_bind}: {e}");
        }
    });
    eprintln!("rdt: serving TFTP (RFC 7440) from {root} on {tftp_bind}");
    let cid_dir = match tempfile::Builder::new().prefix("rdt-pxe-").tempdir() {
        Ok(dir) => dir,
        Err(error) => {
            tftp_stop.store(true, std::sync::atomic::Ordering::Relaxed);
            let _ = tftp_thread.join();
            eprintln!("rdt: cannot create a temporary folder: {error}");
            return ExitCode::FAILURE;
        }
    };
    let cidfile = cid_dir.path().join("container.cid");
    let served = std::process::Command::new("docker")
        .args(&run[..1])
        .arg("--cidfile")
        .arg(&cidfile)
        .args(&run[1..])
        .spawn()
        .and_then(|child| {
            wait_or_stop(child, progress::interrupted, || {
                let Some(id) = std::fs::read_to_string(&cidfile).ok().filter(|id| !id.trim().is_empty()) else {
                    return;
                };
                let id = id.trim();
                let removed = std::process::Command::new("docker").args(["rm", "-f", id]).output();
                let gone = |out: &std::process::Output| {
                    let error = String::from_utf8_lossy(&out.stderr);
                    error.contains("No such container") || error.contains("already in progress")
                };
                if !matches!(&removed, Ok(out) if out.status.success() || gone(out)) {
                    eprintln!("rdt: PXE container {id} may still be serving DHCP and boot files; remove it with: docker rm -f {id}");
                }
            })
        });
    tftp_stop.store(true, std::sync::atomic::Ordering::Relaxed);
    let _ = tftp_thread.join();
    let _ = std::fs::remove_file(&cidfile);
    match served {
        Ok(Some(s)) if s.success() => ExitCode::SUCCESS,
        _ => ExitCode::FAILURE,
    }
}
