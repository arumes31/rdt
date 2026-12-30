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
//!                                      DriverPacks folder.
//!   rdt drivers dell <share> <sku>     Same for a Dell system SKU (e.g. 0A6C).
//!   rdt drivers hp <share> <product>   Same for an HP baseboard product (e.g. 8B41).
//!   rdt drivers report <share>         Which models have their pack, as CSV.
//!   rdt os update <share>              Install the newest cumulative update into
//!                                      every Windows image of the share (elevated).
//!   rdt os hash <share>                Record the SHA-256 of every Windows image, which
//!                                      PCs check before they erase their disk.
//!   rdt serve <share>                  Run the web UI (default 127.0.0.1:8080).
//!   rdt user admin <name>              Make an admin of the web UI, or let one in again.
//!
//! Options:
//!   --templates <dir>    template directory (contains Distribution\)
//!   --profile <name>     Selection profile for media (default: Everything)
//!   --engine <dir>       PowerShell 7 engine (default: powershell/engine)
//!   --powershell <dir>   Self-contained PS7 runtime bundled into boot media
//!   --platform <x86|x64> Boot platform (default: x64)
//!   --driver <dir>       Driver folder added to the boot image (repeatable)
//!   --scratch <mb>       WinPE scratch space (default: share Settings.xml)
//!   --unpack <how>       Driver packs: auto (default), docker or local programs
//!   --work <dir>         Boot build work directory (default: %TEMP%\rdt-boot)
//!   --bind <addr>        UI listen address (default: 127.0.0.1:8080)

mod agent;
mod boot;
mod drivers;
mod os;
mod program;
mod pxe;
mod site;
mod tools;

use agent::*;
use boot::*;
use drivers::*;
use program::*;
use pxe::*;
use site::*;
use std::path::{Path, PathBuf};
use std::process::ExitCode;

use rdt_share::boot::{
    execute_plan, plan_iso, plan_litertouch_wim, stage_media_boot, Adk, MountContent, ProcessRunner, Runner,
    SecureBootCa,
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
        "--bind-dhcp",
        "--bind-proxy",
        "--domain",
        "--share-name",
        "--smb-user",
        "--share-dir",
        "--preserve",
        "--master",
        "--code",
        "--state",
        "--dhcp",
        "--dhcp-range",
        "--env-file",
        "--unpack",
        "--key",
        "--block-size",
        "--window-size",
        "--root",
        "--image",
    ];
    const SWITCHES: &[&str] = &[
        "--no-prompt",
        "--ipxe",
        "--tftp-only",
        "--no-run",
        "--docker",
        "--force",
        "--delete",
        "--dry-run",
        "--print",
        "--slim",
        "--dotnet",
    ];
    const REPEATABLE: &[&str] = &["--driver", "--preserve", "--image"];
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
    if let Some(status) = tools::run(&args) {
        return status;
    }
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
    let preserve: Vec<String> = flags
        .get("--preserve")
        .map(|v| v.iter().map(|s| s.to_string()).collect())
        .unwrap_or_default();

    let reports_progress = matches!(
        pos.first().copied(),
        Some("share" | "media" | "boot" | "drivers" | "os" | "pxe" | "site" | "agent")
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
        ["share", "sync", _, _] => &["--delete", "--dry-run", "--preserve"],
        ["site", "init", _] => &[
            "--server",
            "--domain",
            "--share-name",
            "--smb-user",
            "--share-dir",
            "--force",
        ],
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
            "--slim",
        ],
        ["boot", "report", _] => &[],
        ["boot", "base", _] => &["--platform", "--work", "--scratch"],
        ["boot", "stage", _, _] => &["--platform", "--secure-boot-ca"],
        ["boot", "iso", _, _] => &["--platform", "--no-prompt", "--secure-boot-ca"],
        ["drivers", "sync" | "report", _] => &["--os", "--release", "--work", "--unpack"],
        ["drivers", "lenovo" | "dell" | "hp", _, _] => &["--os", "--release", "--work", "--catalog", "--unpack"],
        ["os", "update", _] => &["--work", "--image", "--dotnet"],
        ["os", "hash", _] => &[],
        ["pxe", "serve", _, _] => &[
            "--boot-wim",
            "--server",
            "--interface",
            "--ipxe",
            "--tftp-only",
            "--no-run",
            "--docker",
            "--secure-boot-ca",
            "--block-size",
            "--window-size",
        ],
        ["pxe", "tftp", _] => &["--bind"],
        ["pxe", "dhcp"] => &[
            "--server",
            "--bind-dhcp",
            "--bind-proxy",
            "--ipxe",
            "--root",
            "--secure-boot-ca",
        ],
        ["agent", "join"] => &[
            "--master",
            "--code",
            "--state",
            "--dhcp",
            "--dhcp-range",
            "--interface",
            "--force",
        ],
        ["agent", "run"] => &["--state"],
        ["agent", "guard"] => &["--state"],
        ["program", "sign", _] => &["--key", "--release"],
        ["service", "install", "agent"] => &["--state", "--print"],
        ["service", "install", "server", _] => &["--bind", "--env-file", "--print"],
        ["serve", _] => &["--bind", "--env-file"],
        ["user", "admin", _] => &["--env-file"],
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
    let driver_options = || drivers_options(one("--os"), one("--release"), one("--unpack"));
    let status = match pos.as_slice() {
        ["settings", "resolve", path] => resolve(path),
        ["share", "update", share] => share_update(share, one("--templates"), one("--engine")),
        ["share", "sync", source, dest] => share_sync(source, dest, has("--delete"), has("--dry-run"), &preserve),
        ["site", "init", site_dir] => site_init(
            site_dir,
            one("--server"),
            one("--domain"),
            one("--share-name").unwrap_or(rdt_share::site::DEFAULT_SHARE_NAME),
            one("--smb-user").unwrap_or(rdt_share::site::DEFAULT_SMB_USER),
            one("--share-dir"),
            has("--force"),
        ),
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
            has("--slim"),
        ),
        ["boot", "report", wim] => boot_report(wim),
        ["boot", "base", out] => boot_base(out, platform, one("--work"), one("--scratch")),
        ["boot", "stage", media, wim] => boot_stage(media, wim, platform, one("--secure-boot-ca")),
        ["boot", "iso", media, out] => boot_iso(media, out, platform, has("--no-prompt"), one("--secure-boot-ca")),
        ["drivers", "sync", share] => drivers_sync(share, driver_options(), one("--work")),
        ["drivers", "report", share] => drivers_report(share, driver_options(), one("--work")),
        ["drivers", vendor @ ("lenovo" | "dell" | "hp"), share, machine_type] => drivers_fetch(
            vendor,
            share,
            machine_type,
            driver_options(),
            one("--work"),
            one("--catalog"),
        ),
        ["os", "update", share] => os::os_update(
            share,
            one("--work"),
            flags.get("--image").map_or(&[], Vec::as_slice),
            has("--dotnet"),
        ),
        ["os", "hash", share] => os::os_hash(share),
        ["pxe", "serve", media, root] => pxe_serve(
            media,
            root,
            one("--boot-wim"),
            one("--server"),
            one("--interface"),
            has("--ipxe"),
            has("--no-run"),
            has("--docker"),
            PxeOptions {
                tftp_only: has("--tftp-only"),
                secure_boot_ca: one("--secure-boot-ca"),
                block_size: one("--block-size"),
                window_size: one("--window-size"),
            },
        ),
        ["pxe", "tftp", root] => pxe_tftp(root, one("--bind")),
        ["pxe", "dhcp"] => pxe_dhcp(
            one("--server"),
            one("--bind-dhcp"),
            one("--bind-proxy"),
            has("--ipxe"),
            one("--root"),
            one("--secure-boot-ca"),
        ),
        ["agent", "join"] => agent_join(
            one("--master"),
            one("--code"),
            one("--state"),
            one("--dhcp"),
            one("--dhcp-range"),
            one("--interface"),
            has("--force"),
        ),
        ["agent", "run"] => agent_run(one("--state")),
        ["agent", "guard"] => agent_guard(one("--state")),
        ["program", "key", file] => program_key(file),
        ["program", "sign", program] => program_sign(program, one("--key"), one("--release")),
        ["program", "check", program] => program_check(program),
        ["service", "install", "agent"] => service_agent(one("--state"), has("--print")),
        ["service", "install", "server", share] => {
            service_server(share, one("--bind"), one("--env-file"), has("--print"))
        }
        ["serve", share] => {
            if let Some(file) = one("--env-file") {
                std::env::set_var("RDT_ENV_FILE", file);
            }
            ui_serve(share, one("--bind"))
        }
        ["user", "admin", name] => {
            if let Some(file) = one("--env-file") {
                std::env::set_var("RDT_ENV_FILE", file);
            }
            user_admin(name)
        }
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
            println!("  rdt share sync <source-share> <dest-share> [--delete] [--dry-run] [--preserve <rel>]...");
            println!("  rdt site init <site-dir> --server <ip|host> [--domain <fqdn>] [--share-name <name>] [--smb-user <user>] [--share-dir <dir>] [--force]");
            println!("  rdt media update <share-dir> <media-dir> [--profile <name>]");
            println!("  rdt boot base <base.wim> [--platform x86|x64] [--scratch <MB>]   (elevated, once per ADK)");
            println!("  rdt boot wim <share-dir> <out.wim> --templates <dir> [--platform x86|x64] [--driver <dir>]... [--base <base.wim>] [--slim]");
            println!("  rdt boot report <boot.wim>   (what takes the room in it)");
            println!("  rdt boot stage <media-dir> <boot.wim> [--platform x86|x64] [--secure-boot-ca 2011|2023]");
            println!(
                "  rdt boot iso <media-dir> <out.iso> [--platform x86|x64] [--no-prompt] [--secure-boot-ca 2011|2023]"
            );
            println!("  rdt drivers sync <share-dir> [--os win11|win10] [--release 24H2]   (refresh all packs + DriverPacks\\Models.txt)");
            println!("  rdt drivers report <share-dir> [--os win11|win10] [--release 24H2]   (models of records, history and queue against the packs, CSV)");
            println!("  rdt drivers lenovo <share-dir> <machine-type> [--os win11|win10] [--release 24H2] [--catalog <catalogv2.xml>]");
            println!(
                "  rdt drivers dell <share-dir> <system-sku> [--os win11|win10] [--catalog <DriverPackCatalog.xml>]"
            );
            println!("  rdt drivers hp <share-dir> <baseboard-product> [--os win11|win10] [--release 24H2] [--catalog <HPClientDriverPackCatalog.xml>]");
            println!("      all of them: [--unpack auto|docker|local]   (what unpacks a pack, default auto)");
            println!("  rdt os update <share-dir> [--work <dir>] [--image <name|file>]... [--dotnet]   (elevated: newest cumulative update into every Windows 11 and Server image)");
            println!("  rdt os hash <share-dir>   (record the SHA-256 of every Windows image: PCs check it before they erase their disk)");
            println!("  rdt pxe serve <media-dir> <pxe-root> --boot-wim <wim> --server <ip> [--interface <nic>] [--tftp-only | --ipxe | --docker] [--no-run] [--secure-boot-ca 2011|2023] [--block-size <bytes>] [--window-size <blocks>]");
            println!("  rdt pxe tftp <pxe-root> [--bind 0.0.0.0:69]   (read-only RFC 7440 TFTP server)");
            println!("  rdt pxe dhcp --server <ip> [--bind-dhcp 0.0.0.0:67] [--bind-proxy 0.0.0.0:4011] [--ipxe] [--root <pxe-root>] [--secure-boot-ca 2011|2023]   (native proxyDHCP responder)");
            println!("  rdt serve <share-dir> [--bind 127.0.0.1:8080] [--env-file <file>]");
            println!("  rdt user admin <name> [--env-file <file>]");
            println!("  rdt service install server <share-dir> [--bind <addr>] [--env-file <file>] [--print]   (start with the computer)");
            println!("  rdt agent join --master <server> --code <code> [--dhcp on|proxy|off] [--dhcp-range <from>-<to>] [--interface <nic>] [--force]   (site agent, code from the page Sites)");
            println!("  rdt agent run [--state <dir>]");
            println!("  rdt service install agent [--state <dir>] [--print]");
            for line in tools::HELP {
                println!("  {line}");
            }
            println!("  rdt program key <new-key-file> | sign <program> --key <file> --release <version> | check <program>   (signatures for updates of site agents)");
            println!("  rdt mcp <share-dir>|<server address>   (MCP server on stdio, for AI clients)");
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
        .filter(|(k, _)| rdt_share::passwords::is_secret_name(k))
        .flat_map(|(_, v)| [v.clone(), engine.substitute(v, &mut Vec::new())])
        .filter(|value| is_redactable_value(value))
        .collect();
    secrets.sort_by_key(|s| std::cmp::Reverse(s.len()));
    let redact = |line: String| secrets.iter().fold(line, |s, secret| s.replace(secret, "[redacted]"));

    for event in &result.trace {
        match event {
            rdt_core::settings::engine::TraceEvent::KeySet { section, key, .. }
                if rdt_share::passwords::is_secret_name(key) =>
            {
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
            if rdt_share::passwords::is_secret_name(key) {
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
        .or_else(|| rdt_ui::config::var("RDT_BIND"))
        .unwrap_or_else(|| "127.0.0.1:8080".to_string());
    match rdt_ui::serve_blocking(Path::new(share), &bind) {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("rdt: {e}");
            ExitCode::FAILURE
        }
    }
}

/// On the server itself, for the first admin and for one who cannot sign in any more.
fn user_admin(name: &str) -> ExitCode {
    match rdt_ui::users::rescue(name) {
        Ok(password) => {
            // For whoever sits in front of it, and nowhere else: without this line nobody could sign in.
            let text = format!(
                "{name} is an admin. Password for the first sign-in, good for 7 days:\n\n  {password}\n\n\
                 The web UI then asks for a new one. An authenticator app has to be set up again.\n"
            );
            match std::io::Write::write_all(&mut std::io::stdout(), text.as_bytes()) {
                Ok(()) => ExitCode::SUCCESS,
                Err(_) => ExitCode::FAILURE,
            }
        }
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
