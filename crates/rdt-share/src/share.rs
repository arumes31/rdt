//! Deployment-share skeleton refresh (legacy `Update-DeploymentShare`).
//!
//! legacy seeds a share from `Templates\Distribution` plus the stock control
//! files in `Templates`. Re-running the update refreshes Scripts/Tools but
//! never overwrites `Control\*.ini`: those hold operator rules.

use std::fs;
use std::io;
use std::path::Path;

/// Content folders replicated by selection profiles.
pub const CONTENT_DIRS: [&str; 5] = [
    "Applications",
    "Operating Systems",
    "Out-of-Box Drivers",
    "Packages",
    "Task Sequences",
];

/// Control files seeded on first update. Existing files are kept.
const CONTROL_TEMPLATES: [&str; 4] = [
    "Bootstrap.ini",
    "CustomSettings.ini",
    "SelectionProfiles.xml",
    "Settings.xml",
];

/// Answer-file templates copied to `<share>\Templates`; a new task sequence
/// gets the one for its architecture as `Control\<ID>\Unattend.xml`.
pub const UNATTEND_TEMPLATES: [&str; 4] = [
    "Unattend_x64.xml",
    "Unattend_x86.xml",
    "Unattend_Core_x64.xml",
    "Unattend_Core_x86.xml",
];

/// What a copy operation wrote.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub struct CopyStats {
    pub dirs: u64,
    pub files: u64,
    pub bytes: u64,
}

impl CopyStats {
    pub fn merge(&mut self, other: CopyStats) {
        self.dirs += other.dirs;
        self.files += other.files;
        self.bytes += other.bytes;
    }
}

/// Result of refreshing a deployment share.
#[derive(Debug, Clone, Copy)]
pub struct ShareUpdate {
    pub scripts: CopyStats,
    pub tools: CopyStats,
}

/// Create the content/control layout and refresh Scripts/Tools from a legacy
/// `Templates` directory.
pub fn update_share(share: &Path, templates: &Path) -> io::Result<ShareUpdate> {
    for dir in CONTENT_DIRS {
        fs::create_dir_all(share.join(dir))?;
    }
    fs::create_dir_all(share.join("Boot"))?;
    fs::create_dir_all(share.join("Control"))?;

    let distribution = templates.join("Distribution");
    if !distribution.is_dir() {
        return Err(io::Error::new(
            io::ErrorKind::NotFound,
            format!("no deployment distribution templates at {}", distribution.display()),
        ));
    }

    let scripts = copy_tree(&distribution.join("Scripts"), &share.join("Scripts"))?;
    let tools = copy_tree(&distribution.join("Tools"), &share.join("Tools"))?;

    for name in CONTROL_TEMPLATES {
        let dest = share.join("Control").join(name);
        let src = templates.join(name);
        if !dest.exists() && src.exists() {
            copy_file(&src, &dest)?;
        }
    }

    fs::create_dir_all(share.join("Templates"))?;
    for name in UNATTEND_TEMPLATES {
        let src = templates.join(name);
        if src.exists() {
            copy_file(&src, share.join("Templates").join(name))?;
        }
    }

    Ok(ShareUpdate { scripts, tools })
}

/// Install the PowerShell 7 target engine at `<share>\Engine`.
pub fn install_engine(share: &Path, engine: &Path) -> io::Result<CopyStats> {
    copy_engine(engine, &share.join("Engine"))
}

/// Copy an engine tree, skipping the engine's own `tests` directory.
pub fn copy_engine(src: &Path, dest: &Path) -> io::Result<CopyStats> {
    if !src.is_dir() {
        return Err(io::Error::new(
            io::ErrorKind::NotFound,
            format!("no engine directory at {}", src.display()),
        ));
    }
    let mut stats = CopyStats::default();
    copy_engine_into(src, dest, true, &mut stats)?;
    Ok(stats)
}

fn copy_engine_into(src: &Path, dest: &Path, top_level: bool, stats: &mut CopyStats) -> io::Result<()> {
    fs::create_dir_all(dest)?;
    stats.dirs += 1;
    for entry in fs::read_dir(src)? {
        let entry = entry?;
        let file_type = entry.file_type()?;
        let name = entry.file_name();
        if top_level && file_type.is_dir() && name == "tests" {
            continue;
        }
        let to = dest.join(&name);
        if file_type.is_dir() {
            copy_engine_into(&entry.path(), &to, false, stats)?;
        } else if file_type.is_file() {
            stats.bytes += entry.metadata()?.len();
            stats.files += 1;
            copy_file(entry.path(), &to)?;
        }
    }
    Ok(())
}

/// Recursively copy `src` over `dest`, creating directories as needed.
/// `fs::copy` that also replaces a read-only destination: WIMs copied off an
/// ISO keep their read-only bit, so a plain copy fails on every refresh.
pub fn copy_file(src: impl AsRef<Path>, dest: impl AsRef<Path>) -> io::Result<u64> {
    let dest = dest.as_ref();
    if let Ok(meta) = fs::metadata(dest) {
        let mut perms = meta.permissions();
        if perms.readonly() {
            #[allow(clippy::permissions_set_readonly_false)]
            perms.set_readonly(false);
            fs::set_permissions(dest, perms)?;
        }
    }
    fs::copy(src, dest)
}

pub fn copy_tree(src: &Path, dest: &Path) -> io::Result<CopyStats> {
    let mut stats = CopyStats::default();
    copy_tree_into(src, dest, &mut stats)?;
    Ok(stats)
}

fn copy_tree_into(src: &Path, dest: &Path, stats: &mut CopyStats) -> io::Result<()> {
    fs::create_dir_all(dest)?;
    stats.dirs += 1;
    for entry in fs::read_dir(src)? {
        let entry = entry?;
        let file_type = entry.file_type()?;
        let to = dest.join(entry.file_name());
        if file_type.is_dir() {
            copy_tree_into(&entry.path(), &to, stats)?;
        } else if file_type.is_file() {
            stats.bytes += entry.metadata()?.len();
            stats.files += 1;
            copy_file(entry.path(), &to)?;
        }
    }
    Ok(())
}
