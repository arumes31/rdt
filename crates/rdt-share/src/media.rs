//! Offline media layout (legacy `media update`).
//!
//! Media keeps its own rules in `Content\Deploy\Control` and replicates
//! selected content into `Content\Deploy`, the media's deployment root, so the
//! resulting `Content` folder is the ISO/USB root. `Deploy\Scripts\Media.tag`
//! lets the engine (like LiteTouch) find that root on any drive letter.

use std::fs;
use std::io;
use std::path::Path;

use rdt_core::profile::Profile;

use crate::content;
use crate::share::{copy_engine, copy_tree, CopyStats};

/// Stock media rules. `DeployRoot` is deliberately absent: on boot media
/// LiteTouch resolves it to the media's own `Deploy` folder.
const MEDIA_BOOTSTRAP: &str = "[Settings]\r\nPriority=Default\r\n\r\n[Default]\r\n";

/// Media rules seeded once and then left to the operator.
const MEDIA_OWNED: [&str; 3] = ["CustomSettings.ini", "Bootstrap.ini", "Settings.xml"];

/// Result of updating a media item.
#[derive(Debug, Clone)]
pub struct MediaUpdate {
    pub profile: String,
    pub content: CopyStats,
    pub deploy: CopyStats,
    pub boot_images: u64,
}

/// Build/refresh `media\Content` from `share` using `profile`.
pub fn update_media(share: &Path, media: &Path, profile: &Profile) -> io::Result<MediaUpdate> {
    let content_root = media.join("Content");
    let deploy = content_root.join("Deploy");
    fs::create_dir_all(deploy.join("Control"))?;
    fs::create_dir_all(deploy.join("Boot"))?;

    // Media items have their own rules: seed missing files from the share but
    // never overwrite operator edits.
    for name in ["CustomSettings.ini", "Settings.xml"] {
        let dest = deploy.join("Control").join(name);
        let src = share.join("Control").join(name);
        if !dest.exists() && src.exists() {
            crate::share::copy_file(src, dest)?;
        }
    }
    let bootstrap = deploy.join("Control").join("Bootstrap.ini");
    if !bootstrap.exists() {
        fs::write(&bootstrap, MEDIA_BOOTSTRAP)?;
    }

    // The catalogs and per-task-sequence folders the engine reads.
    // shortcut: copied whole, not filtered by the profile does;
    // filter when media must hide items the profile excludes.
    for entry in fs::read_dir(share.join("Control"))? {
        let entry = entry?;
        let name = entry.file_name();
        let dest = deploy.join("Control").join(&name);
        if entry.file_type()?.is_dir() {
            copy_tree(&entry.path(), &dest)?;
        } else if !MEDIA_OWNED.iter().any(|m| name.eq_ignore_ascii_case(m)) {
            crate::share::copy_file(entry.path(), dest)?;
        }
    }

    let mut deploy_stats = copy_tree(&share.join("Scripts"), &deploy.join("Scripts"))?;
    fs::write(deploy.join("Scripts").join("Media.tag"), b"")?;
    deploy_stats.merge(copy_tree(&share.join("Tools"), &deploy.join("Tools"))?);
    // Vendor driver packs (rdt drivers): media deployments have no network.
    let packs = share.join("DriverPacks");
    if packs.is_dir() {
        deploy_stats.merge(copy_tree(&packs, &deploy.join("DriverPacks"))?);
    }
    let share_engine = share.join("Engine");
    if share_engine.is_dir() {
        deploy_stats.merge(copy_engine(&share_engine, &deploy.join("Engine"))?);
    }

    let boot = copy_boot_images(&share.join("Boot"), &deploy.join("Boot"))?;
    deploy_stats.merge(boot);

    let content_stats = content::replicate(share, &deploy, profile)?;

    // autorun starts the wizard when the media is opened on a running Windows.
    let autorun = content_root.join("autorun.inf");
    let autorun_src = share.join("Scripts").join("Autorun.inf");
    if !autorun.exists() && autorun_src.exists() {
        crate::share::copy_file(autorun_src, autorun)?;
    }

    Ok(MediaUpdate {
        profile: profile.name.clone(),
        content: content_stats,
        boot_images: boot.files,
        deploy: deploy_stats,
    })
}

/// Copy the share's boot images (WIMs only; ISOs are outputs, not inputs).
fn copy_boot_images(src: &Path, dest: &Path) -> io::Result<CopyStats> {
    let mut stats = CopyStats::default();
    if !src.is_dir() {
        return Ok(stats);
    }
    fs::create_dir_all(dest)?;
    for entry in fs::read_dir(src)? {
        let entry = entry?;
        if !entry.file_type()?.is_file() {
            continue;
        }
        let is_wim = entry
            .path()
            .extension()
            .and_then(|ext| ext.to_str())
            .is_some_and(|ext| ext.eq_ignore_ascii_case("wim"));
        if is_wim {
            stats.bytes += entry.metadata()?.len();
            stats.files += 1;
            crate::share::copy_file(entry.path(), dest.join(entry.file_name()))?;
        }
    }
    Ok(stats)
}
