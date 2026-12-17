//! Selection-profile content replication.
//!
//! Copies the parts of a share's catalog folders selected by a profile,
//! preserving the share-relative layout. This is what `media update`
//! and linked-deployment-share updates use to decide what goes offline.

use std::fs;
use std::io;
use std::path::Path;

use rdt_core::profile::Profile;

use crate::share::{CopyStats, CONTENT_DIRS};

/// Replicate selected content from `share` into `dest`.
///
/// Every directory is visited because an excluded parent can contain an
/// included descendant (the stock `Sample` profile does exactly that), but
/// files are copied only for folders the profile selects.
pub fn replicate(share: &Path, dest: &Path, profile: &Profile) -> io::Result<CopyStats> {
    if dest.starts_with(share) {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "destination must not be inside the deployment share",
        ));
    }

    let mut stats = CopyStats::default();
    for dir in CONTENT_DIRS {
        let src = share.join(dir);
        if src.is_dir() {
            replicate_dir(&src, &dest.join(dir), dir, profile, &mut stats)?;
        }
    }
    Ok(stats)
}

fn replicate_dir(src: &Path, dest: &Path, rel: &str, profile: &Profile, stats: &mut CopyStats) -> io::Result<()> {
    if profile.is_included(rel) {
        fs::create_dir_all(dest)?;
        stats.dirs += 1;
        for entry in fs::read_dir(src)? {
            let entry = entry?;
            if entry.file_type()?.is_file() {
                stats.bytes += entry.metadata()?.len();
                stats.files += 1;
                crate::share::copy_file(entry.path(), dest.join(entry.file_name()))?;
            }
        }
    }

    for entry in fs::read_dir(src)? {
        let entry = entry?;
        if entry.file_type()?.is_dir() {
            let name = entry.file_name().to_string_lossy().into_owned();
            replicate_dir(
                &entry.path(),
                &dest.join(entry.file_name()),
                &format!("{rel}\\{name}"),
                profile,
                stats,
            )?;
        }
    }
    Ok(())
}
