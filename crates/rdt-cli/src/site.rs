//! Site provisioning and share replication CLI commands:
//! `rdt site init` and `rdt share sync`.

use super::*;

pub(super) fn site_init(
    site_dir: &str,
    server: Option<&str>,
    domain: Option<&str>,
    share_name: &str,
    smb_user: &str,
    share_dir: Option<&str>,
    force: bool,
) -> ExitCode {
    let Some(server) = server else {
        eprintln!("rdt: site init needs --server <IP or hostname>");
        return ExitCode::FAILURE;
    };
    let opts = rdt_share::site::SiteInitOptions {
        site_dir: Path::new(site_dir),
        server,
        domain,
        share_name,
        smb_user,
        share_dir: share_dir.map(Path::new),
        force,
    };
    match rdt_share::site::init_site(&opts) {
        Ok(res) => {
            println!(
                "site initialized: {} (HTTPS: https://{}, share: {})",
                res.site_dir.display(),
                res.https_host,
                res.share_dir.display()
            );
            println!("files created: {}, preserved: {}", res.created.len(), res.skipped.len());
            if res.generated_secrets {
                println!("generated new secrets in {}/.env", res.site_dir.display());
            }
            println!(
                "next: docker compose -f {}/docker-compose.site.yml up -d",
                res.site_dir.display()
            );
            ExitCode::SUCCESS
        }
        Err(e) => {
            eprintln!("rdt: site init failed: {e}");
            ExitCode::FAILURE
        }
    }
}

pub(super) fn share_sync(source: &str, dest: &str, delete: bool, dry_run: bool, preserve: &[String]) -> ExitCode {
    let opts = rdt_share::sync::SyncOptions {
        delete,
        dry_run,
        preserve: preserve.to_vec(),
    };
    match rdt_share::sync::sync_share(Path::new(source), Path::new(dest), &opts) {
        Ok(stats) => {
            let prefix = if stats.dry_run { "dry-run" } else { "share synced" };
            if stats.dry_run {
                for file in &stats.deleted {
                    println!("would delete {}", file.display());
                }
            }
            println!(
                "{prefix}: {} copied ({} B), {} skipped, {} preserved, {} deleted, {} control updated",
                stats.copied_files,
                stats.copied_bytes,
                stats.skipped_files,
                stats.preserved_files,
                stats.deleted.len(),
                stats.control_updated
            );
            ExitCode::SUCCESS
        }
        Err(e) => {
            eprintln!("rdt: share sync failed: {e}");
            ExitCode::FAILURE
        }
    }
}
