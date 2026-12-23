//! Build an offline media tree from a deployment share.

use rdt_core::profile::Profile;
use std::fs;
use std::io;
use std::path::{Component, Path, PathBuf};

use crate::media_catalog::{filter_catalogs, is_catalog};
use crate::media_copy::{CopyPlan, PENDING};
use crate::mutation::{ensure_plain, is_link, ShareLock};
use crate::passwords::{folder_from_env, Store};
use crate::share::{CopyStats, CONTENT_DIRS};

const MEDIA_BOOTSTRAP: &str = "[Settings]\r\nPriority=Default\r\n\r\n[Default]\r\n";
const MEDIA_OWNED: [&str; 3] = ["CustomSettings.ini", "Bootstrap.ini", "Settings.xml"];
/// An OS import extracts into a folder with this prefix and renames it once complete: media never copies it.
pub const IMPORT_PREFIX: &str = ".rdt-import-";
pub(crate) const SUPPORT: [&str; 5] = ["Scripts", "Tools", "DriverPacks", "Engine", "Boot"];

pub(crate) fn staging(name: &str) -> bool {
    let name = name.to_ascii_lowercase();
    [
        IMPORT_PREFIX,
        crate::mutation::ATOMIC_PREFIX,
        ".rdt-pack-",
        crate::drivers::PAYLOADS,
        ".rdt-copy-",
        ".rdt-wim-",
        ".rdt-iso-",
    ]
    .iter()
    .any(|prefix| name.starts_with(prefix))
}

#[derive(Debug, Clone)]
pub struct MediaUpdate {
    pub profile: String,
    pub content: CopyStats,
    pub deploy: CopyStats,
    pub boot_images: u64,
    pub reused_files: u64,
    pub warnings: Vec<String>,
}

/// Boot staging and ISO generation require a fully published media tree.
pub fn require_complete(media: &Path) -> io::Result<()> {
    if media.join(PENDING).try_exists()? {
        return Err(io::Error::other(format!(
            "{} contains an incomplete media update. Run rdt media update again.",
            media.display()
        )));
    }
    Ok(())
}

/// Build or refresh `media\Content`, resuming at completed files.
pub fn update_media(share: &Path, media: &Path, profile: &Profile) -> io::Result<MediaUpdate> {
    update_with_profile(share, media, |_| Ok(profile.clone()))
}

/// Read a named selection profile under the same lock used for its export.
pub fn update_media_profile(share: &Path, media: &Path, profile: &str) -> io::Result<MediaUpdate> {
    update_with_profile(share, media, |share| {
        let Some(path) = crate::media_catalog::find_entry_ci(&share.join("Control"), "SelectionProfiles.xml")? else {
            return Err(io::Error::new(
                io::ErrorKind::NotFound,
                format!(
                    "no selection profile named '{profile}': Control/SelectionProfiles.xml missing in {}",
                    share.display()
                ),
            ));
        };
        let relative = path.strip_prefix(share).map_err(io::Error::other)?;
        ensure_plain(share, relative)?;
        let xml = crate::settings::read_text(&path)
            .map_err(|error| io::Error::new(error.kind(), format!("cannot read {}: {error}", path.display())))?;
        let profiles = Profile::parse_all(&xml)
            .map_err(|error| io::Error::other(format!("cannot parse {}: {error}", path.display())))?;
        profiles
            .into_iter()
            .find(|candidate| candidate.name.eq_ignore_ascii_case(profile))
            .ok_or_else(|| {
                io::Error::new(
                    io::ErrorKind::NotFound,
                    format!("no selection profile named '{profile}' in {}", path.display()),
                )
            })
    })
}

fn update_with_profile(
    share: &Path,
    media: &Path,
    load_profile: impl FnOnce(&Path) -> io::Result<Profile>,
) -> io::Result<MediaUpdate> {
    let share = share.canonicalize()?;
    let media = resolve_media(media)?;
    let share_key = lock_key(&share);
    let media_key = lock_key(&media);
    if media_key.starts_with(&share_key) || share_key.starts_with(&media_key) {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "media and deployment share must be separate trees",
        ));
    }
    // Both paths use the same order even when their roles are reversed.
    let (_source, _destination) = if share_key < media_key {
        (ShareLock::acquire_source(&share)?, ShareLock::acquire(&media)?)
    } else {
        let destination = ShareLock::acquire(&media)?;
        (ShareLock::acquire_source(&share)?, destination)
    };
    let profile = load_profile(&share)?;
    publish_media(&share, &media, &profile)
}

fn resolve_media(media: &Path) -> io::Result<PathBuf> {
    let media = std::path::absolute(media)?;
    for ancestor in media.ancestors() {
        if ancestor.try_exists()? {
            let suffix = media.strip_prefix(ancestor).map_err(io::Error::other)?;
            if suffix.components().any(|part| !matches!(part, Component::Normal(_))) {
                return Err(io::Error::new(io::ErrorKind::InvalidInput, "invalid media directory"));
            }
            return Ok(ancestor.canonicalize()?.join(suffix));
        }
    }
    Err(io::Error::other("media directory has no existing ancestor"))
}

fn lock_key(path: &Path) -> PathBuf {
    if cfg!(windows) {
        PathBuf::from(path.to_string_lossy().to_lowercase())
    } else {
        path.to_path_buf()
    }
}

fn publish_media(share: &Path, media: &Path, profile: &Profile) -> io::Result<MediaUpdate> {
    let deploy = Path::new("Content").join("Deploy");
    let control = deploy.join("Control");
    let mut plan = CopyPlan::default();
    plan.dir(control.clone());
    plan.dir(deploy.join("Boot"));
    for (name, data) in [
        ("CustomSettings.ini", None),
        ("Settings.xml", None),
        ("Bootstrap.ini", Some(MEDIA_BOOTSTRAP)),
    ] {
        let dest = control.join(name);
        ensure_plain(media, &dest)?;
        if !media.join(&dest).try_exists()? {
            if let Some(data) = data {
                plan.bytes(dest, data.as_bytes());
            } else if let Some(source) = crate::media_catalog::find_entry_ci(&share.join("Control"), name)? {
                let relative = source.strip_prefix(share).map_err(io::Error::other)?;
                ensure_plain(share, relative)?;
                if source.is_file() {
                    plan.file(source, dest);
                }
            }
        }
    }

    let mut content = CopyStats::default();
    for folder in CONTENT_DIRS {
        let source = share.join(folder);
        ensure_plain(share, Path::new(folder))?;
        if source.is_dir() {
            content.merge(plan.tree(
                &source,
                &deploy.join(folder),
                |relative| profile.is_included(&Path::new(folder).join(relative).to_string_lossy()),
                |_| true,
            )?);
        }
    }

    ensure_plain(share, Path::new("Control"))?;
    let mut directories = Vec::new();
    for entry in fs::read_dir(share.join("Control"))? {
        let entry = entry?;
        let name = entry.file_name();
        let text = name.to_string_lossy();
        if staging(&text) {
            continue;
        }
        let metadata = fs::symlink_metadata(entry.path())?;
        if is_link(&metadata) {
            continue;
        }
        if metadata.is_dir() {
            directories.push((text.into_owned(), entry.path()));
        } else if metadata.is_file()
            && !is_catalog(&text)
            && !MEDIA_OWNED.iter().any(|item| text.eq_ignore_ascii_case(item))
        {
            plan.file(entry.path(), control.join(name));
        }
    }
    let mut warnings = Vec::new();

    let mut deploy_stats = CopyStats::default();
    let mut boot_images = 0;
    for folder in SUPPORT {
        let source = share.join(folder);
        ensure_plain(share, Path::new(folder))?;
        if !source.is_dir() && matches!(folder, "DriverPacks" | "Engine" | "Boot") {
            continue;
        }
        let stats = plan.tree(
            &source,
            &deploy.join(folder),
            |relative| {
                (folder != "Engine" || !relative.starts_with("tests"))
                    && (folder != "Boot" || relative.as_os_str().is_empty())
            },
            |relative| folder != "Boot" || relative.extension().is_some_and(|ext| ext.eq_ignore_ascii_case("wim")),
        )?;
        if folder == "Boot" {
            boot_images = stats.files;
        }
        deploy_stats.merge(stats);
    }
    filter_catalogs(share, &deploy, &mut plan, &directories, profile, &mut warnings)?;
    plan.bytes(deploy.join("Scripts").join("Media.tag"), b"");
    let autorun = Path::new("Content").join("autorun.inf");
    ensure_plain(media, &autorun)?;
    if !media.join(&autorun).try_exists()? {
        if let Some(autorun_src) = crate::media_catalog::find_entry_ci(&share.join("Scripts"), "Autorun.inf")? {
            let relative = autorun_src.strip_prefix(share).map_err(io::Error::other)?;
            ensure_plain(share, relative)?;
            if autorun_src.is_file() {
                plan.file(autorun_src, autorun);
            }
        }
    }
    if let Some(store) = Store::open(share, &folder_from_env())? {
        plan.fill(&deploy, &store)?;
        warnings.push(
            "this media carries the passwords of the share in readable files: keep it as safe as the passwords".into(),
        );
    }
    let reused_files = plan.publish(media, &deploy)?;
    Ok(MediaUpdate {
        profile: profile.name.clone(),
        content,
        deploy: deploy_stats,
        boot_images,
        reused_files,
        warnings,
    })
}
