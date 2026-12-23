//! Turnkey single-site deployment bundle generator (`rdt site init`).
//!
//! Creates a self-contained site directory with `docker-compose.site.yml`,
//! a Caddy HTTPS reverse-proxy `Caddyfile`, a reference native `smb.conf`,
//! mode-0600 `.env` secrets, and starter `Control\Bootstrap.ini` and
//! `Control\CustomSettings.ini` under the site's deployment share.

use std::fs;
use std::io::{self, Write};
use std::path::{Path, PathBuf};

use ring::rand::{SecureRandom, SystemRandom};

use crate::mutation::{ensure_plain, write_atomic, write_control, ShareLock};
use crate::share::CONTENT_DIRS;

/// Default SMB share name exposed read-only to booting clients.
pub const DEFAULT_SHARE_NAME: &str = "Deploy$";
/// Default read-only SMB account name for WinPE.
pub const DEFAULT_SMB_USER: &str = "svc-rdt-read";

/// Inputs for [`init_site`].
#[derive(Debug, Clone)]
pub struct SiteInitOptions<'a> {
    pub site_dir: &'a Path,
    pub server: &'a str,
    pub domain: Option<&'a str>,
    pub share_name: &'a str,
    pub smb_user: &'a str,
    pub share_dir: Option<&'a Path>,
    pub force: bool,
}

/// Summary of what [`init_site`] created or preserved.
#[derive(Debug, Clone)]
pub struct SiteInitResult {
    pub site_dir: PathBuf,
    pub share_dir: PathBuf,
    pub https_host: String,
    pub created: Vec<PathBuf>,
    pub skipped: Vec<PathBuf>,
    pub generated_secrets: bool,
}

fn validate_host(label: &str, value: &str) -> io::Result<()> {
    if value.is_empty() || value.len() > 253 {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            format!("{label} must be 1..=253 ASCII characters"),
        ));
    }
    if !value
        .bytes()
        .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'-' | b'_'))
    {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            format!("{label} '{value}' may only contain ASCII letters, digits, '.', '-', and '_'"),
        ));
    }
    Ok(())
}

fn validate_share_name(name: &str) -> io::Result<()> {
    if name.is_empty() || name.len() > 64 {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "share name must be 1..=64 ASCII characters",
        ));
    }
    if !name
        .bytes()
        .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'$'))
    {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            format!("share name '{name}' may only contain ASCII letters, digits, '-', '_', and '$'"),
        ));
    }
    Ok(())
}

fn validate_smb_user(user: &str) -> io::Result<()> {
    if user.is_empty() || user.len() > 32 {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "SMB user must be 1..=32 ASCII characters",
        ));
    }
    if !user
        .bytes()
        .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.'))
    {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            format!("SMB user '{user}' may only contain ASCII letters, digits, '-', '_', and '.'"),
        ));
    }
    Ok(())
}

fn validate_path_text(label: &str, text: &str) -> io::Result<()> {
    if text.is_empty() || text.bytes().any(|b| matches!(b, b'\0' | b'\r' | b'\n')) {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            format!("{label} must be non-empty and contain no NUL or newline characters"),
        ));
    }
    Ok(())
}

fn random_hex(bytes: usize) -> io::Result<String> {
    let rng = SystemRandom::new();
    let mut buf = vec![0u8; bytes];
    rng.fill(&mut buf)
        .map_err(|_| io::Error::other("system CSPRNG failed to generate site secret"))?;
    let mut out = String::with_capacity(bytes * 2);
    for b in buf {
        out.push_str(&format!("{b:02x}"));
    }
    Ok(out)
}

fn write_secret_file(path: &Path, data: &[u8]) -> io::Result<()> {
    let dir = path
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or(Path::new("."));
    fs::create_dir_all(dir)?;
    let mut builder = tempfile::Builder::new();
    builder.prefix(".rdt-atomic-");
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        builder.permissions(fs::Permissions::from_mode(0o600));
    }
    let mut temp = builder.tempfile_in(dir)?;
    temp.as_file_mut().write_all(data)?;
    temp.as_file_mut().sync_all()?;
    #[cfg(windows)]
    crate::share::make_writable(path)?;
    temp.persist(path)?;
    Ok(())
}

fn read_env_value(content: &str, key: &str) -> Option<String> {
    let prefix = format!("{key}=");
    for line in content.lines() {
        let trimmed = line.trim();
        if let Some(rest) = trimmed.strip_prefix(&prefix) {
            let val = rest.trim().trim_matches('"').trim_matches('\'');
            if !val.is_empty() {
                return Some(val.to_string());
            }
        }
    }
    None
}

fn render_compose() -> &'static str {
    r#"services:
  rdt:
    image: ghcr.io/arumes31/rdt:latest
    container_name: rdt
    restart: unless-stopped
    cap_drop:
      - ALL
    security_opt:
      - no-new-privileges:true
    env_file: .env
    environment:
      RDT_BIND: "0.0.0.0:8080"
      RDT_TOKEN: ${RDT_TOKEN:?Set RDT_TOKEN in .env}
      RDT_EVENT_TOKEN: ${RDT_EVENT_TOKEN:?Set RDT_EVENT_TOKEN in .env}
      RDT_LEGACY_EVENTS: ${RDT_LEGACY_EVENTS:-0}
    volumes:
      - ${RDT_SHARE_DIR:-./share}:/data
      - rdt_state:/var/lib/rdt

  caddy:
    image: caddy:2-alpine
    container_name: rdt-caddy
    restart: unless-stopped
    cap_drop:
      - ALL
    cap_add:
      - NET_BIND_SERVICE
    security_opt:
      - no-new-privileges:true
    ports:
      - "80:80"
      - "443:443"
    volumes:
      - ./Caddyfile:/etc/caddy/Caddyfile:ro
      - caddy_data:/data
      - caddy_config:/config
    depends_on:
      - rdt

  samba:
    image: dockurr/samba:4.21
    container_name: rdt-smb
    restart: unless-stopped
    ports:
      - "445:445"
    environment:
      NAME: ${RDT_SHARE_NAME:-Deploy$}
      USER: ${RDT_SMB_USER:-svc-rdt-read}
      PASS: ${RDT_SMB_PASSWORD:?Set RDT_SMB_PASSWORD in .env}
      RW: "false"
    volumes:
      - ${RDT_SHARE_DIR:-./share}:/storage:ro

volumes:
  rdt_state:
  caddy_data:
  caddy_config:
"#
}

fn render_caddyfile(server: &str, domain: Option<&str>) -> String {
    match domain {
        None => format!("https://{server} {{\n    tls internal\n    reverse_proxy rdt:8080\n}}\n"),
        Some(host) => format!(
            "{host} {{\n    # Uncomment for private/internal DNS without public ACME:\n    # tls internal\n    reverse_proxy rdt:8080\n}}\n"
        ),
    }
}

fn render_smb_conf(share_name: &str, smb_user: &str, share_path: &str) -> String {
    let browseable = if share_name.ends_with('$') { "no" } else { "yes" };
    format!(
        "[global]\n   workgroup = WORKGROUP\n   server role = standalone server\n   server min protocol = SMB2_10\n   smb encrypt = desired\n   map to guest = never\n\n[{share_name}]\n   path = {share_path}\n   read only = yes\n   browseable = {browseable}\n   guest ok = no\n   valid users = {smb_user}\n"
    )
}

fn render_bootstrap_ini(server: &str, share_name: &str, smb_user: &str) -> String {
    format!(
        "[Settings]\nPriority=Default\n\n[Default]\nDeployRoot=\\\\{server}\\{share_name}\nUserID={smb_user}\n; Set UserDomain and UserPassword before building boot media if unattended SMB mount is desired\nSkipBDDWelcome=YES\n"
    )
}

fn render_custom_settings_ini(server: &str, https_host: &str, event_token: &str) -> String {
    format!(
        "[Settings]\nPriority=Default\nProperties=RdtSite\n\n[Default]\nOSInstall=Y\nRdtSite={server}\nEventService=https://{https_host}\nEventToken={event_token}\n"
    )
}

fn write_if_needed(
    path: &Path,
    data: &[u8],
    force: bool,
    secret: bool,
    created: &mut Vec<PathBuf>,
    skipped: &mut Vec<PathBuf>,
) -> io::Result<()> {
    if path.exists() && !force {
        skipped.push(path.to_path_buf());
        return Ok(());
    }
    if secret {
        write_secret_file(path, data)?;
    } else {
        write_atomic(path, data)?;
    }
    created.push(path.to_path_buf());
    Ok(())
}

/// Generate a turnkey site directory and deployment-share skeleton.
/// Existing files are preserved unless `opts.force` is set.
pub fn init_site(opts: &SiteInitOptions<'_>) -> io::Result<SiteInitResult> {
    validate_host("--server", opts.server)?;
    if let Some(domain) = opts.domain {
        validate_host("--domain", domain)?;
    }
    validate_share_name(opts.share_name)?;
    validate_smb_user(opts.smb_user)?;

    let share_dir = opts
        .share_dir
        .map(Path::to_path_buf)
        .unwrap_or_else(|| opts.site_dir.join("share"));
    let compose_share_dir = if let Some(custom) = opts.share_dir {
        let text = custom.to_string_lossy().into_owned();
        validate_path_text("--share-dir", &text)?;
        text
    } else {
        "./share".to_string()
    };

    fs::create_dir_all(opts.site_dir)?;
    fs::create_dir_all(&share_dir)?;

    for dir in CONTENT_DIRS
        .into_iter()
        .chain(["Boot", "Control", "Scripts", "Tools", "Templates"])
    {
        ensure_plain(&share_dir, Path::new(dir))?;
        fs::create_dir_all(share_dir.join(dir))?;
    }
    let logs_deployments = Path::new("Logs").join("Deployments");
    ensure_plain(&share_dir, &logs_deployments)?;
    fs::create_dir_all(share_dir.join(logs_deployments))?;

    let https_host = opts.domain.unwrap_or(opts.server).to_string();
    let mut created = Vec::new();
    let mut skipped = Vec::new();

    let env_path = opts.site_dir.join(".env");
    let (event_token, generated_secrets) = if env_path.exists() && !opts.force {
        let existing = fs::read_to_string(&env_path)?;
        let token = read_env_value(&existing, "RDT_EVENT_TOKEN").unwrap_or_default();
        skipped.push(env_path.clone());
        (token, false)
    } else {
        let rdt_token = random_hex(32)?;
        let evt_token = random_hex(32)?;
        let smb_pass = random_hex(18)?;
        let env_body = format!(
            "RDT_TOKEN={rdt_token}\nRDT_EVENT_TOKEN={evt_token}\nRDT_LEGACY_EVENTS=0\nRDT_SHARE_DIR={compose_share_dir}\nRDT_SHARE_NAME={}\nRDT_SMB_USER={}\nRDT_SMB_PASSWORD={smb_pass}\n",
            opts.share_name, opts.smb_user
        );
        write_secret_file(&env_path, env_body.as_bytes())?;
        created.push(env_path);
        (evt_token, true)
    };

    write_if_needed(
        &opts.site_dir.join("docker-compose.site.yml"),
        render_compose().as_bytes(),
        opts.force,
        false,
        &mut created,
        &mut skipped,
    )?;
    write_if_needed(
        &opts.site_dir.join("Caddyfile"),
        render_caddyfile(opts.server, opts.domain).as_bytes(),
        opts.force,
        false,
        &mut created,
        &mut skipped,
    )?;
    let smb_share_path = opts
        .share_dir
        .map(|p| p.to_string_lossy().into_owned())
        .unwrap_or_else(|| share_dir.to_string_lossy().into_owned());
    write_if_needed(
        &opts.site_dir.join("smb.conf"),
        render_smb_conf(opts.share_name, opts.smb_user, &smb_share_path).as_bytes(),
        opts.force,
        false,
        &mut created,
        &mut skipped,
    )?;

    let bootstrap_path = share_dir.join("Control").join("Bootstrap.ini");
    let custom_path = share_dir.join("Control").join("CustomSettings.ini");
    let bootstrap_body = render_bootstrap_ini(opts.server, opts.share_name, opts.smb_user);
    let custom_body = render_custom_settings_ini(opts.server, &https_host, &event_token);

    let _lock = ShareLock::acquire(&share_dir)?;
    let mut control_writes: Vec<(&Path, Option<&[u8]>)> = Vec::new();
    if !bootstrap_path.exists() || opts.force {
        control_writes.push((&bootstrap_path, Some(bootstrap_body.as_bytes())));
    } else {
        skipped.push(bootstrap_path.clone());
    }
    if !custom_path.exists() || opts.force {
        control_writes.push((&custom_path, Some(custom_body.as_bytes())));
    } else {
        skipped.push(custom_path.clone());
    }
    if !control_writes.is_empty() {
        write_control(&share_dir, &control_writes)?;
        for (path, _) in control_writes {
            created.push(path.to_path_buf());
        }
    }
    crate::progress::checkpoint(&opts.site_dir.join("docker-compose.site.yml"));

    Ok(SiteInitResult {
        site_dir: opts.site_dir.to_path_buf(),
        share_dir,
        https_host,
        created,
        skipped,
        generated_secrets,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn opts<'a>(site_dir: &'a Path, server: &'a str) -> SiteInitOptions<'a> {
        SiteInitOptions {
            site_dir,
            server,
            domain: None,
            share_name: DEFAULT_SHARE_NAME,
            smb_user: DEFAULT_SMB_USER,
            share_dir: None,
            force: false,
        }
    }

    #[test]
    fn fresh_init_creates_bundle_with_matching_event_token() {
        let tmp = tempfile::tempdir().unwrap();
        let site = tmp.path().join("branch01");
        let res = init_site(&opts(&site, "10.20.0.5")).unwrap();
        assert!(res.generated_secrets);
        assert_eq!(res.https_host, "10.20.0.5");
        assert!(site.join("docker-compose.site.yml").is_file());
        assert!(site.join("Caddyfile").is_file());
        assert!(site.join("smb.conf").is_file());
        assert!(site.join("share/Logs/Deployments").is_dir());
        assert!(site.join("share/Applications").is_dir());

        let env_text = fs::read_to_string(site.join(".env")).unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = fs::metadata(site.join(".env")).unwrap().permissions().mode() & 0o777;
            assert_eq!(mode, 0o600);
        }
        let evt = read_env_value(&env_text, "RDT_EVENT_TOKEN").unwrap();
        assert_eq!(evt.len(), 64);
        assert_eq!(read_env_value(&env_text, "RDT_TOKEN").unwrap().len(), 64);
        assert_eq!(read_env_value(&env_text, "RDT_SMB_PASSWORD").unwrap().len(), 36);

        let custom = fs::read_to_string(site.join("share/Control/CustomSettings.ini")).unwrap();
        assert!(custom.contains("EventService=https://10.20.0.5\n"));
        assert!(custom.contains(&format!("EventToken={evt}\n")));

        let boot = fs::read_to_string(site.join("share/Control/Bootstrap.ini")).unwrap();
        assert!(boot.contains(r"DeployRoot=\\10.20.0.5\Deploy$"));
        assert!(boot.contains("UserID=svc-rdt-read"));

        let caddy = fs::read_to_string(site.join("Caddyfile")).unwrap();
        assert!(caddy.contains("https://10.20.0.5 {"));
        assert!(caddy.contains("tls internal"));

        let smb = fs::read_to_string(site.join("smb.conf")).unwrap();
        assert!(smb.contains("read only = yes"));
        assert!(smb.contains("browseable = no"));
        assert!(smb.contains("server min protocol = SMB2_10"));

        let compose = fs::read_to_string(site.join("docker-compose.site.yml")).unwrap();
        assert!(!compose.contains("8080:8080"));
        assert!(compose.contains("443:443"));
        // Beside the share, which Samba shows to every PC.
        assert!(compose.contains("- rdt_state:/var/lib/rdt\n") && compose.contains("\n  rdt_state:\n"));
        assert!(compose.contains("RW: \"false\""));
    }

    #[test]
    fn rerun_preserves_existing_files_and_force_regenerates() {
        let tmp = tempfile::tempdir().unwrap();
        let site = tmp.path().join("branch02");
        init_site(&opts(&site, "10.20.0.6")).unwrap();

        let env_before = fs::read_to_string(site.join(".env")).unwrap();
        let custom_path = site.join("share/Control/CustomSettings.ini");
        fs::remove_file(&custom_path).unwrap();

        let second = init_site(&opts(&site, "10.20.0.6")).unwrap();
        assert!(!second.generated_secrets);
        assert_eq!(fs::read_to_string(site.join(".env")).unwrap(), env_before);
        // Re-created CustomSettings.ini reuses the preserved RDT_EVENT_TOKEN.
        let evt = read_env_value(&env_before, "RDT_EVENT_TOKEN").unwrap();
        assert!(fs::read_to_string(&custom_path)
            .unwrap()
            .contains(&format!("EventToken={evt}\n")));
        assert!(second.skipped.contains(&site.join("docker-compose.site.yml")));

        let mut forced = opts(&site, "10.20.0.6");
        forced.force = true;
        forced.domain = Some("deploy.branch.example");
        let third = init_site(&forced).unwrap();
        assert!(third.generated_secrets);
        assert_eq!(third.https_host, "deploy.branch.example");
        assert_ne!(fs::read_to_string(site.join(".env")).unwrap(), env_before);
        let caddy = fs::read_to_string(site.join("Caddyfile")).unwrap();
        assert!(caddy.starts_with("deploy.branch.example {"));
        assert!(caddy.contains("# tls internal"));
    }

    #[test]
    fn rejects_unsafe_inputs() {
        let tmp = tempfile::tempdir().unwrap();
        let site = tmp.path().join("bad");
        assert!(init_site(&opts(&site, "10.0.0.1;rm")).is_err());
        assert!(init_site(&opts(&site, "")).is_err());
        let mut bad_domain = opts(&site, "10.0.0.1");
        bad_domain.domain = Some("https://deploy.example");
        assert!(init_site(&bad_domain).is_err());
        let mut bad_share = opts(&site, "10.0.0.1");
        bad_share.share_name = "Deploy/../bad";
        assert!(init_site(&bad_share).is_err());
        let mut bad_user = opts(&site, "10.0.0.1");
        bad_user.smb_user = "svc read";
        assert!(init_site(&bad_user).is_err());
        let bad_dir = PathBuf::from("/srv/share\nevil");
        let mut bad_share_dir = opts(&site, "10.0.0.1");
        bad_share_dir.share_dir = Some(&bad_dir);
        assert!(init_site(&bad_share_dir).is_err());
    }
}
