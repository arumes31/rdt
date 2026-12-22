//! RDT (Rust Deployment Toolkit) CLI.
//!
//! Usage:
//!   rdt settings resolve <file.ini>    Resolve a CustomSettings.ini/Bootstrap.ini
//!                                      and print the resulting variable set.
//!   rdt share update <share-dir>       Refresh a share skeleton from legacy
//!                                      templates (--templates required).
//!   rdt media update <share> <media>   Build an offline media Content tree
//!                                      using a selection profile.
//!   rdt boot base <base.wim>           Build the WinPE base (packages, scratch)
//!                                      once per ADK with DISM; needs elevation.
//!   rdt boot wim <share> <out.wim>     Build a WinPE boot image via ADK DISM,
//!                                      or with --base <base.wim> by adding the
//!                                      share content with wimlib in Docker
//!                                      (no elevation).
//!   rdt boot stage <media> <wim>       Stage the ADK WinPE boot files and the
//!                                      boot image into a media Content tree.
//!   rdt boot iso <media> <out.iso>     Build an ISO from a media Content tree.
//!   rdt drivers lenovo <share> <type>  Download the Lenovo driver pack of a
//!                                      machine type (e.g. 21CB) into the share's
//!                                      DriverPacks folder (Docker, no elevation).
//!   rdt drivers dell <share> <sku>     Same for a Dell system SKU (e.g. 0A6C).
//!   rdt drivers hp <share> <product>   Same for an HP baseboard product (e.g. 8B41).
//!   rdt os update <share>              Install the newest cumulative update into
//!                                      every Windows image of the share (elevated).
//!   rdt serve <share>                  Run the web UI (default 127.0.0.1:8080).
//!
//! Options:
//!   --templates <dir>    template directory (contains Distribution\)
//!   --profile <name>     Selection profile for media (default: Everything)
//!   --engine <dir>       PowerShell 7 engine (default: powershell/engine)
//!   --powershell <dir>   Self-contained PS7 runtime bundled into boot media
//!   --platform <x86|x64> Boot platform (default: x64)
//!   --driver <dir>       Driver folder added to the boot image (repeatable)
//!   --scratch <mb>       WinPE scratch space (default: share Settings.xml)
//!   --work <dir>         Boot build work directory (default: %TEMP%\rdt-boot)
//!   --bind <addr>        UI listen address (default: 127.0.0.1:8080)

mod boot;
mod drivers;
mod os;

use boot::*;
use drivers::*;
use std::path::{Path, PathBuf};
use std::process::ExitCode;

use rdt_share::boot::{
    build_wim_in_docker, execute_plan, plan_iso, plan_litertouch_wim, stage_media_boot, Adk, MountContent,
    ProcessRunner, Runner, SecureBootCa,
};
use rdt_share::settings::Platform;
use rdt_share::{mutation::ShareLock, progress};

fn scratch_dir(work: Option<&str>) -> Result<tempfile::TempDir, ExitCode> {
    let dir = work.map(PathBuf::from).unwrap_or_else(std::env::temp_dir);
    std::fs::create_dir_all(&dir)
        .and_then(|_| tempfile::Builder::new().prefix("rdt-work-").tempdir_in(&dir))
        .map_err(|e| {
            eprintln!("rdt: {}: {e}", dir.display());
            ExitCode::FAILURE
        })
}

type ParsedArgs<'a> = (Vec<&'a str>, std::collections::BTreeMap<&'static str, Vec<&'a str>>);

fn parse_args<'a>(args: &'a [String]) -> Result<ParsedArgs<'a>, String> {
    const VALUE_FLAGS: &[&str] = &[
        "--templates",
        "--profile",
        "--engine",
        "--powershell",
        "--platform",
        "--scratch",
        "--work",
        "--bind",
        "--driver",
        "--secure-boot-ca",
        "--base",
        "--os",
        "--release",
        "--catalog",
        "--boot-wim",
        "--server",
        "--interface",
    ];
    const SWITCHES: &[&str] = &["--no-prompt", "--ipxe", "--no-run"];
    const REPEATABLE: &[&str] = &["--driver"];
    let mut pos = Vec::new();
    let mut flags: std::collections::BTreeMap<&'static str, Vec<&'a str>> = std::collections::BTreeMap::new();
    let mut i = 0;
    while i < args.len() {
        let arg = args[i].as_str();
        if let Some(&name) = SWITCHES.iter().find(|&&s| s == arg) {
            if flags.contains_key(name) {
                return Err(format!("duplicate flag {name}"));
            }
            flags.insert(name, vec!["true"]);
            i += 1;
        } else if let Some(&name) = VALUE_FLAGS.iter().find(|&&f| f == arg) {
            let value = args
                .get(i + 1)
                .map(String::as_str)
                .filter(|v| !v.trim().is_empty() && !v.starts_with("--"))
                .ok_or_else(|| format!("{name} requires a value"))?;
            if !REPEATABLE.contains(&name) && flags.contains_key(name) {
                return Err(format!("duplicate flag {name}"));
            }
            flags.entry(name).or_default().push(value);
            i += 2;
        } else if arg.starts_with("--") && arg != "--help" {
            return Err(format!("unknown flag {arg}"));
        } else {
            pos.push(arg);
            i += 1;
        }
    }
    Ok((pos, flags))
}

fn check_allowed(flags: &std::collections::BTreeMap<&'static str, Vec<&str>>, allowed: &[&str]) -> Result<(), String> {
    for key in flags.keys() {
        if !allowed.contains(key) {
            return Err(format!("flag {key} does not apply to this command"));
        }
    }
    Ok(())
}

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let (pos, flags) = match parse_args(&args) {
        Ok(parsed) => parsed,
        Err(e) => {
            eprintln!("rdt: {e}");
            return ExitCode::FAILURE;
        }
    };
    let one = |name: &str| flags.get(name).and_then(|v| v.first().copied());
    let has = |name: &str| flags.contains_key(name);
    let drivers: Vec<String> = flags
        .get("--driver")
        .map(|v| v.iter().map(|s| s.to_string()).collect())
        .unwrap_or_default();

    let reports_progress = matches!(
        pos.first().copied(),
        Some("share" | "media" | "boot" | "drivers" | "os" | "pxe")
    );
    if reports_progress {
        if let Err(error) = ctrlc::set_handler(progress::interrupt) {
            eprintln!("rdt: cannot install Ctrl+C handler: {error}");
            return ExitCode::FAILURE;
        }
    }

    let allowed: &[&str] = match pos.as_slice() {
        ["settings", "resolve", _] => &[],
        ["share", "update", _] => &["--templates", "--engine"],
        ["media", "update", _, _] => &["--profile"],
        ["boot", "wim", _, _] => &[
            "--templates",
            "--platform",
            "--work",
            "--scratch",
            "--driver",
            "--powershell",
            "--engine",
            "--base",
        ],
        ["boot", "base", _] => &["--platform", "--work", "--scratch"],
        ["boot", "stage", _, _] => &["--platform"],
        ["boot", "iso", _, _] => &["--platform", "--no-prompt", "--secure-boot-ca"],
        ["drivers", "sync", _] => &["--os", "--release", "--work"],
        ["drivers", "lenovo" | "dell" | "hp", _, _] => &["--os", "--release", "--work", "--catalog"],
        ["os", "update", _] => &["--work"],
        ["pxe", "serve", _, _] => &["--boot-wim", "--server", "--interface", "--ipxe", "--no-run"],
        ["pxe", "tftp", _] => &["--bind"],
        ["serve", _] => &["--bind"],
        ["mcp", _] => &[],
        _ => &[],
    };
    if !pos.is_empty() && !matches!(pos.as_slice(), ["-h"] | ["--help"]) {
        if let Err(e) = check_allowed(&flags, allowed) {
            eprintln!("rdt: {e}");
            return ExitCode::FAILURE;
        }
    }

    let profile = one("--profile").unwrap_or("Everything");
    let platform = one("--platform").unwrap_or("x64");
    let status = match pos.as_slice() {
        ["settings", "resolve", path] => resolve(path),
        ["share", "update", share] => share_update(share, one("--templates"), one("--engine")),
        ["media", "update", share, media] => media_update(share, media, profile),
        ["boot", "wim", share, out] => boot_wim(
            share,
            out,
            one("--templates"),
            platform,
            one("--work"),
            one("--scratch"),
            &drivers,
            one("--powershell"),
            one("--engine"),
            one("--base"),
        ),
        ["boot", "base", out] => boot_base(out, platform, one("--work"), one("--scratch")),
        ["boot", "stage", media, wim] => boot_stage(media, wim, platform),
        ["boot", "iso", media, out] => boot_iso(media, out, platform, has("--no-prompt"), one("--secure-boot-ca")),
        ["drivers", "sync", share] => drivers_sync(
            share,
            one("--os").unwrap_or("win11"),
            one("--release").unwrap_or("24H2"),
            one("--work"),
        ),
        ["drivers", vendor @ ("lenovo" | "dell" | "hp"), share, machine_type] => drivers_fetch(
            vendor,
            share,
            machine_type,
            one("--os").unwrap_or("win11"),
            one("--release").unwrap_or("24H2"),
            one("--work"),
            one("--catalog"),
        ),
        ["os", "update", share] => os::os_update(share, one("--work")),
        ["pxe", "serve", media, root] => pxe_serve(
            media,
            root,
            one("--boot-wim"),
            one("--server"),
            one("--interface"),
            has("--ipxe"),
            has("--no-run"),
        ),
        ["pxe", "tftp", root] => pxe_tftp(root, one("--bind")),
        ["serve", share] => ui_serve(share, one("--bind")),
        ["mcp", share] => match rdt_ui::mcp::serve_stdio(Path::new(share)) {
            Ok(()) => ExitCode::SUCCESS,
            Err(e) => {
                eprintln!("rdt: {e}");
                ExitCode::FAILURE
            }
        },
        [] | ["-h"] | ["--help"] => {
            println!("rdt - Rust Deployment Toolkit\n");
            println!("usage:");
            println!("  rdt settings resolve <file.ini>");
            println!("  rdt share update <share-dir> --templates <template directory> [--engine <dir>]");
            println!("  rdt media update <share-dir> <media-dir> [--profile <name>]");
            println!("  rdt boot base <base.wim> [--platform x86|x64] [--scratch <MB>]   (elevated, once per ADK)");
            println!("  rdt boot wim <share-dir> <out.wim> --templates <dir> [--platform x86|x64] [--driver <dir>]... [--base <base.wim>]");
            println!("  rdt boot stage <media-dir> <boot.wim> [--platform x86|x64]");
            println!(
                "  rdt boot iso <media-dir> <out.iso> [--platform x86|x64] [--no-prompt] [--secure-boot-ca 2011|2023]"
            );
            println!("  rdt drivers sync <share-dir> [--os win11|win10] [--release 24H2]   (refresh all packs + DriverPacks\\Models.txt)");
            println!("  rdt drivers lenovo <share-dir> <machine-type> [--os win11|win10] [--release 24H2] [--catalog <catalogv2.xml>]");
            println!(
                "  rdt drivers dell <share-dir> <system-sku> [--os win11|win10] [--catalog <DriverPackCatalog.xml>]"
            );
            println!("  rdt drivers hp <share-dir> <baseboard-product> [--os win11|win10] [--release 24H2] [--catalog <HPClientDriverPackCatalog.xml>]");
            println!("  rdt os update <share-dir> [--work <dir>]   (elevated: newest cumulative update into every Windows image)");
            println!("  rdt pxe serve <media-dir> <pxe-root> --boot-wim <wim> --server <ip> [--interface <nic>] [--ipxe] [--no-run]   (Linux Docker host)");
            println!("  rdt pxe tftp <pxe-root> [--bind 0.0.0.0:69]   (read-only RFC 7440 TFTP server)");
            println!("  rdt serve <share-dir> [--bind 127.0.0.1:8080]");
            println!("  rdt mcp <share-dir>   (MCP server on stdio: create/update/build task sequences)");
            ExitCode::SUCCESS
        }
        _ => {
            eprintln!("rdt: unknown command: {}", args.join(" "));
            eprintln!("try: rdt --help");
            ExitCode::FAILURE
        }
    };
    if reports_progress && progress::interrupted() {
        eprintln!(
            "rdt: interrupted. Last completed checkpoint: {}.",
            progress::last_checkpoint().as_deref().unwrap_or("no changes published")
        );
        return ExitCode::from(130);
    }
    status
}
fn is_secret_key(key: &str) -> bool {
    let k = key.to_ascii_lowercase();
    if k.starts_with("skip") || k == "osdbitlockercreaterecoverypassword" {
        return false;
    }
    [
        "password",
        "secret",
        "token",
        "productkey",
        "userdatakey",
        "api_key",
        "private_key",
    ]
    .iter()
    .any(|part| k.contains(part))
        || k.ends_with("pin")
}

fn is_redactable_value(value: &str) -> bool {
    value.len() >= 4
        && !matches!(
            value.trim().to_ascii_lowercase().as_str(),
            "yes" | "no" | "true" | "false"
        )
}

fn resolve(path: &str) -> ExitCode {
    let text = match rdt_share::settings::read_text(Path::new(path)) {
        Ok(t) => t,
        Err(e) => {
            eprintln!("rdt: cannot read {path}: {e}");
            return ExitCode::FAILURE;
        }
    };

    let mut engine = rdt_core::settings::engine::Engine::new(rdt_core::settings::ini::Ini::parse(&text));
    // Resolve against the same environment as Gather without dumping inherited values.
    for (key, value) in std::env::vars_os() {
        if let (Some(key), Some(value)) = (key.to_str(), value.to_str()) {
            engine.env_mut().set(key, value);
        }
    }
    let inherited = engine.env().clone();
    let result = engine.resolve();
    let mut secrets: Vec<_> = result
        .env
        .iter()
        .filter(|(k, _)| is_secret_key(k))
        .flat_map(|(_, v)| [v.clone(), engine.substitute(v, &mut Vec::new())])
        .filter(|value| is_redactable_value(value))
        .collect();
    secrets.sort_by_key(|s| std::cmp::Reverse(s.len()));
    let redact = |line: String| secrets.iter().fold(line, |s, secret| s.replace(secret, "[redacted]"));

    for event in &result.trace {
        match event {
            rdt_core::settings::engine::TraceEvent::KeySet { section, key, .. } if is_secret_key(key) => {
                println!("SET: [{section}] {key} = [redacted]");
            }
            _ => println!("{}", redact(event.to_string())),
        }
    }
    let mut vars: Vec<(&String, &String)> = result.env.iter().collect();
    vars.sort();
    println!("; --- resolved variables ---");
    for (key, value) in vars {
        if inherited.get(key) != Some(value.as_str()) {
            if is_secret_key(key) {
                println!("{key}=[redacted]");
            } else {
                println!("{}", redact(format!("{key}={value}")));
            }
        }
    }
    ExitCode::SUCCESS
}

fn share_update(share: &str, templates: Option<&str>, engine: Option<&str>) -> ExitCode {
    let Some(templates) = templates else {
        eprintln!("rdt: --templates <template directory> is required");
        return ExitCode::FAILURE;
    };
    let share = Path::new(share);
    let _write = match write_lock(share) {
        Ok(write) => write,
        Err(status) => return status,
    };
    let result = match rdt_share::share::update_share(share, Path::new(templates)) {
        Ok(r) => r,
        Err(e) => {
            eprintln!("rdt: share update failed: {e}");
            return ExitCode::FAILURE;
        }
    };

    // Ship the PS7 engine when available; the repo-relative default keeps
    // `rdt share update` convenient during development.
    let engine = engine.map(PathBuf::from).or_else(|| {
        let default = Path::new("powershell").join("engine");
        default.is_dir().then_some(default)
    });
    let engine_stats = match engine {
        Some(dir) => match rdt_share::share::install_engine(share, &dir) {
            Ok(s) => Some(s),
            Err(e) => {
                eprintln!("rdt: engine install failed: {e}");
                return ExitCode::FAILURE;
            }
        },
        None => {
            eprintln!(
                "rdt: warning: no --engine given and powershell/engine not found; share Engine folder was not updated"
            );
            None
        }
    };

    println!(
        "share updated: scripts {} file(s) in {} dir(s), tools {} file(s) in {} dir(s)",
        result.scripts.files, result.scripts.dirs, result.tools.files, result.tools.dirs
    );
    if let Some(stats) = engine_stats {
        println!("engine installed: {} file(s) in {} dir(s)", stats.files, stats.dirs);
    }
    ExitCode::SUCCESS
}

fn write_lock(root: &Path) -> Result<ShareLock, ExitCode> {
    ShareLock::acquire(root).map_err(|error| {
        eprintln!("rdt: cannot lock deployment share: {error}");
        ExitCode::FAILURE
    })
}

/// Stage boot files into a media content tree so `rdt boot iso` can build a
/// bootable ISO: the ADK WinPE `Media` tree plus the boot image as
/// `sources\boot.wim` (what ADK `MakeWinPEMedia` produces).
/// Run the read-only native Rust RFC 7440 TFTP server until Ctrl+C.
fn pxe_tftp(root: &str, bind: Option<&str>) -> ExitCode {
    let addr_text = bind.unwrap_or("0.0.0.0:69");
    let addr: std::net::SocketAddr = match addr_text.parse() {
        Ok(a) => a,
        Err(e) => {
            eprintln!("rdt: invalid --bind address '{addr_text}': {e}");
            return ExitCode::FAILURE;
        }
    };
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
    eprintln!("rdt: serving TFTP (RFC 7440) from {root} on {addr}");
    let res = rdt_share::pxe_tftp::serve(Path::new(root), addr, std::sync::Arc::clone(&stop));
    stop.store(true, std::sync::atomic::Ordering::Relaxed);
    let _ = watcher.join();
    match res {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) if e.kind() == std::io::ErrorKind::PermissionDenied => {
            eprintln!("rdt: cannot bind {addr}: {e} (port 69 requires root or CAP_NET_BIND_SERVICE)");
            ExitCode::FAILURE
        }
        Err(e) => {
            eprintln!("rdt: tftp server failed on {addr}: {e}");
            ExitCode::FAILURE
        }
    }
}

/// Stage a PXE root from a media tree and run native TFTP plus the dnsmasq/HTTP container.
fn pxe_serve(
    media: &str,
    root: &str,
    boot_wim: Option<&str>,
    server: Option<&str>,
    interface: Option<&str>,
    ipxe: bool,
    no_run: bool,
) -> ExitCode {
    let (Some(boot_wim), Some(server)) = (boot_wim, server) else {
        eprintln!("rdt: pxe serve needs --boot-wim <wim> and --server <this host's IP on the client network>");
        return ExitCode::FAILURE;
    };
    let Ok(server_ip) = server.parse::<std::net::Ipv4Addr>() else {
        eprintln!("rdt: --server must be an IPv4 address");
        return ExitCode::FAILURE;
    };
    if let Some(nic) = interface {
        if nic.is_empty()
            || nic.len() > 15
            || !nic
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'.' | b':' | b'-'))
        {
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
        .and_then(|n| rdt_share::pxe::write_config(root_path, server, interface, ipxe).map(|_| n));
    drop(_media_lock);
    match staged {
        Ok(n) => {
            progress::checkpoint(root_path);
            println!(
                "pxe root staged: {root} ({n} file(s), {} path)",
                if ipxe { "iPXE" } else { "signed bootmgr" }
            );
        }
        Err(e) => {
            eprintln!("rdt: {e}");
            return ExitCode::FAILURE;
        }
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
    let tftp_bind = std::net::SocketAddr::new(std::net::IpAddr::V4(server_ip), 69);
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
    let tftp_sock = match std::net::UdpSocket::bind(tftp_bind) {
        Ok(s) => s,
        Err(e) if e.kind() == std::io::ErrorKind::PermissionDenied => {
            eprintln!("rdt: cannot bind TFTP on {tftp_bind}: {e} (port 69 requires root or CAP_NET_BIND_SERVICE)");
            return ExitCode::FAILURE;
        }
        Err(e) => {
            eprintln!("rdt: cannot bind TFTP on {tftp_bind}: {e}");
            return ExitCode::FAILURE;
        }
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
    // The id of the container this run created: another run's container may hold the name. The folder is
    // private: in a shared temp folder another user could plant the id of a container for this run to stop.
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
                // Killing the docker client leaves the container running. Once the client is reaped,
                // a container it never recorded was never started.
                let Some(id) = std::fs::read_to_string(&cidfile).ok().filter(|id| !id.trim().is_empty()) else {
                    return;
                };
                let id = id.trim();
                // rm, not stop: a container created but never started keeps the name rdt-pxe, and --rm only removes a
                // started one. With --rm it may already be gone: Ctrl+C reaches it through the client too.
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

/// Wait for `child`; once `cancelled` turns true, kill and reap the child, then run `stop`.
fn wait_or_stop(
    mut child: std::process::Child,
    cancelled: impl Fn() -> bool,
    stop: impl FnOnce(),
) -> std::io::Result<Option<std::process::ExitStatus>> {
    loop {
        if let Some(status) = child.try_wait()? {
            return Ok(Some(status));
        }
        if cancelled() {
            let _ = child.kill();
            child.wait()?;
            stop();
            return Ok(None);
        }
        std::thread::sleep(std::time::Duration::from_millis(100));
    }
}

fn media_update(share: &str, media: &str, profile_name: &str) -> ExitCode {
    match rdt_share::media::update_media_profile(Path::new(share), Path::new(media), profile_name) {
        Ok(r) => {
            println!(
                "media updated: profile '{}', content {} file(s), deploy {} file(s), {} boot image(s), {} verified and reused file(s)",
                r.profile, r.content.files, r.deploy.files, r.boot_images, r.reused_files
            );
            for warning in r.warnings {
                eprintln!("rdt: {warning}");
            }
            ExitCode::SUCCESS
        }
        Err(e) => {
            eprintln!("rdt: media update failed: {e}");
            ExitCode::FAILURE
        }
    }
}

/// `shared` for commands that only read `Content`, so read-only media works and readers run side by side.
fn lock_complete_media(media: &Path, shared: bool) -> std::io::Result<ShareLock> {
    if !media.join("Content").is_dir() {
        return Err(std::io::Error::other(format!(
            "no media Content tree at {}; run rdt media update first",
            media.join("Content").display()
        )));
    }
    let lock = if shared {
        ShareLock::acquire_source(media)?
    } else {
        ShareLock::acquire(media)?
    };
    rdt_share::media::require_complete(media)?;
    Ok(lock)
}

fn ui_serve(share: &str, bind: Option<&str>) -> ExitCode {
    let bind = bind
        .map(str::to_string)
        .or_else(|| std::env::var("RDT_BIND").ok())
        .unwrap_or_else(|| "127.0.0.1:8080".to_string());
    match rdt_ui::serve_blocking(Path::new(share), &bind) {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("rdt: {e}");
            ExitCode::FAILURE
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn long_running() -> std::process::Child {
        let mut command = if cfg!(windows) {
            let mut c = std::process::Command::new("ping");
            c.args(["-n", "60", "127.0.0.1"]);
            c
        } else {
            let mut c = std::process::Command::new("sleep");
            c.arg("60");
            c
        };
        command.stdout(std::process::Stdio::null()).spawn().unwrap()
    }

    #[test]
    fn cancelled_wait_stops_and_reaps_the_child() {
        let started = std::time::Instant::now();
        let mut stopped = false;
        let status = wait_or_stop(long_running(), || true, || stopped = true).unwrap();
        assert!(status.is_none() && stopped);
        assert!(started.elapsed() < std::time::Duration::from_secs(30));
    }

    #[test]
    fn read_only_commands_share_the_media_lock() {
        let media = std::env::temp_dir().join(format!("rdt-media-lock-{}", std::process::id()));
        std::fs::create_dir_all(media.join("Content")).unwrap();
        let lock_file = || std::fs::File::open(media.join(".rdt-state").join("write.lock")).unwrap();
        let exclusive = lock_complete_media(&media, false).unwrap();
        assert!(matches!(
            lock_file().try_lock_shared(),
            Err(std::fs::TryLockError::WouldBlock)
        ));
        drop(exclusive);
        let shared = lock_complete_media(&media, true).unwrap();
        lock_file().try_lock_shared().expect("a second reader gets in");
        drop(shared);
        let _ = std::fs::remove_dir_all(&media);
    }
}
