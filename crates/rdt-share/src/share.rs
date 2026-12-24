//! Deployment-share skeleton refresh (legacy `Update-DeploymentShare`).
//!
//! legacy seeds a share from `Templates\Distribution` plus the stock control
//! files in `Templates`. Re-running the update refreshes Scripts/Tools but
//! never overwrites `Control\*.ini`: those hold operator rules.

use std::fs;
use std::io::{self, Read, Write};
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
    for dir in CONTENT_DIRS
        .into_iter()
        .chain(["Boot", "Control", "Scripts", "Tools", "Templates"])
    {
        crate::mutation::ensure_plain(share, Path::new(dir))?;
    }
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

    let scripts = publish_tree(&distribution.join("Scripts"), &share.join("Scripts"))?;
    crate::progress::checkpoint(&share.join("Scripts"));
    let tools = publish_tree(&distribution.join("Tools"), &share.join("Tools"))?;
    crate::progress::checkpoint(&share.join("Tools"));

    let mut seeds = Vec::new();
    for name in CONTROL_TEMPLATES {
        crate::mutation::ensure_plain(share, &Path::new("Control").join(name))?;
        let dest = share.join("Control").join(name);
        let src = templates.join(name);
        if !dest.exists() && src.exists() {
            let mut input = fs::File::open(src)?;
            let permissions = input.metadata()?.permissions();
            let mut bytes = Vec::new();
            input.read_to_end(&mut bytes)?;
            seeds.push((dest, bytes, permissions));
        }
    }
    if !seeds.is_empty() {
        let changes: Vec<_> = seeds
            .iter()
            .map(|(path, bytes, permissions)| (path.as_path(), Some((bytes.as_slice(), Some(permissions)))))
            .collect();
        crate::mutation::write_control_with_permissions(share, &changes)?;
        crate::progress::checkpoint(&share.join("Control"));
    }

    fs::create_dir_all(share.join("Templates"))?;
    for name in UNATTEND_TEMPLATES {
        let src = templates.join(name);
        if src.exists() {
            crate::mutation::ensure_plain(share, &Path::new("Templates").join(name))?;
            let dest = share.join("Templates").join(name);
            copy_file(&src, &dest)?;
            crate::progress::checkpoint(&dest);
        }
    }

    crate::progress::checkpoint(&share.join("Templates"));
    Ok(ShareUpdate { scripts, tools })
}

/// Install the PowerShell 7 target engine at `<share>\Engine`.
pub fn install_engine(share: &Path, engine: &Path) -> io::Result<CopyStats> {
    crate::mutation::ensure_plain(share, Path::new("Engine"))?;
    let dest = share.join("Engine");
    let stats = engine_copy(engine, &dest, true)?;
    let src_rdt = engine.join("Rdt");
    let dest_rdt = dest.join("Rdt");
    if src_rdt.is_dir() && dest_rdt.is_dir() {
        crate::mutation::ensure_plain(share, &Path::new("Engine").join("Rdt"))?;
        let valid: std::collections::HashSet<String> = fs::read_dir(&src_rdt)?
            .filter_map(|e| e.ok())
            .filter(|e| e.file_type().is_ok_and(|t| t.is_file()))
            .filter_map(|e| e.file_name().to_str().map(|n| n.to_ascii_lowercase()))
            .collect();
        for entry in fs::read_dir(&dest_rdt)? {
            let entry = entry?;
            let name = entry.file_name();
            let path = entry.path();
            if fs::symlink_metadata(&path).is_ok_and(|m| m.is_file() && !crate::mutation::is_link(&m))
                && name.to_str().is_some_and(|n| {
                    n.to_ascii_lowercase().ends_with(".ps1") && !valid.contains(&n.to_ascii_lowercase())
                })
            {
                make_writable(&path)?;
                fs::remove_file(&path)?;
            }
        }
    }
    crate::progress::checkpoint(&dest);
    Ok(stats)
}

/// Copy an engine tree, skipping the engine's own `tests` directory.
pub fn copy_engine(src: &Path, dest: &Path) -> io::Result<CopyStats> {
    engine_copy(src, dest, false)
}

/// `checkpoint` records each replaced file, for copies into a published share.
fn engine_copy(src: &Path, dest: &Path, checkpoint: bool) -> io::Result<CopyStats> {
    if !src.is_dir() {
        return Err(io::Error::new(
            io::ErrorKind::NotFound,
            format!("no engine directory at {}", src.display()),
        ));
    }
    let mut stats = CopyStats::default();
    copy_into_tree(src, dest, true, checkpoint, &mut stats)?;
    Ok(stats)
}

/// Begins the name of a copy until it is complete.
pub(crate) const COPY_PREFIX: &str = ".rdt-copy-";

/// Copy a file through a temporary replacement on the same volume.
pub fn copy_file(src: impl AsRef<Path>, dest: impl AsRef<Path>) -> io::Result<u64> {
    let dest = dest.as_ref();
    let dir = dest
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or(Path::new("."));
    let mut temp = tempfile::Builder::new().prefix(COPY_PREFIX).tempfile_in(dir)?;
    let bytes = copy_into(src.as_ref(), temp.as_file_mut(), None)?;
    make_writable(dest)?;
    temp.persist(dest)?;
    Ok(bytes)
}

pub fn make_writable(dest: &Path) -> io::Result<()> {
    #[cfg(windows)]
    if let Ok(meta) = fs::symlink_metadata(dest) {
        if crate::mutation::is_link(&meta) {
            return Err(io::Error::other(format!("linked destination {}", dest.display())));
        }
        let mut perms = meta.permissions();
        if perms.readonly() {
            #[allow(clippy::permissions_set_readonly_false)]
            perms.set_readonly(false);
            fs::set_permissions(dest, perms)?;
        }
    }
    // On Unix, replacing or deleting a file depends on directory permissions,
    // and set_readonly(false) would set 0o222 (world-writable).
    #[cfg(not(windows))]
    let _ = dest;
    Ok(())
}

pub(crate) fn copy_into(src: &Path, out: &mut fs::File, reserved: Option<u64>) -> io::Result<u64> {
    let mut input = fs::File::open(src)?;
    let before = input.metadata()?;
    crate::progress::check()?;
    if let Some(reserved) = reserved {
        if reserved != before.len() {
            return Err(io::Error::other(format!(
                "source size changed after planning {}",
                src.display()
            )));
        }
    } else {
        crate::mutation::reserve(out, before.len(), src)?;
    }
    let mut buffer = vec![0; 256 * 1024];
    let mut bytes = 0u64;
    loop {
        crate::progress::check()?;
        let count = input.read(&mut buffer)?;
        if count == 0 {
            break;
        }
        out.write_all(&buffer[..count])?;
        bytes += count as u64;
    }
    let after = input.metadata()?;
    if bytes != before.len() || before.modified()? != after.modified()? {
        return Err(io::Error::other(format!(
            "source changed while copying {}",
            src.display()
        )));
    }
    #[cfg(unix)]
    out.set_permissions(before.permissions())?;
    let _ = out.set_modified(after.modified()?);
    out.sync_all()?;
    Ok(bytes)
}

pub fn copy_tree(src: &Path, dest: &Path) -> io::Result<CopyStats> {
    let mut stats = CopyStats::default();
    copy_into_tree(src, dest, false, false, &mut stats)?;
    Ok(stats)
}

/// Copy into a published share, recording each replaced file as a checkpoint.
fn publish_tree(src: &Path, dest: &Path) -> io::Result<CopyStats> {
    let mut stats = CopyStats::default();
    copy_into_tree(src, dest, false, true, &mut stats)?;
    Ok(stats)
}

fn copy_into_tree(
    src: &Path,
    dest: &Path,
    skip_tests: bool,
    checkpoint: bool,
    stats: &mut CopyStats,
) -> io::Result<()> {
    fs::create_dir_all(dest)?;
    stats.dirs += 1;
    for entry in fs::read_dir(src)? {
        let entry = entry?;
        let file_type = entry.file_type()?;
        let name = entry.file_name();
        if skip_tests && file_type.is_dir() && name == "tests" {
            continue;
        }
        let to = dest.join(name);
        if file_type.is_dir() {
            copy_into_tree(&entry.path(), &to, false, checkpoint, stats)?;
        } else if file_type.is_file() {
            if checkpoint && fs::symlink_metadata(&to).is_ok_and(|m| crate::mutation::is_link(&m)) {
                return Err(io::Error::other(format!("linked destination {}", to.display())));
            }
            stats.bytes += entry.metadata()?.len();
            stats.files += 1;
            copy_file(entry.path(), &to)?;
            if checkpoint {
                crate::progress::checkpoint(&to);
            }
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::process::Command;

    #[test]
    fn checkpoint_child() {
        let Some(root) = std::env::var_os("RDT_TEST_CHECKPOINT_ROOT") else {
            return;
        };
        let root = Path::new(&root);
        let share = root.join("share");
        assert!(update_share(&share, &root.join("templates")).is_err());
        // The failing subfolder can be visited before or after the file.
        let copied = share.join("Scripts").join("a.vbs");
        let expected = copied.is_file().then(|| copied.display().to_string());
        assert_eq!(crate::progress::last_checkpoint(), expected);
    }

    #[test]
    fn a_failed_share_update_reports_the_last_replaced_file() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        let scripts = root.join("templates").join("Distribution").join("Scripts");
        fs::create_dir_all(scripts.join("sub")).unwrap();
        fs::write(scripts.join("a.vbs"), b"a").unwrap();
        fs::create_dir_all(root.join("share").join("Scripts")).unwrap();
        fs::write(root.join("share").join("Scripts").join("sub"), b"blocks the folder").unwrap();
        // Run alone in a child process: checkpoints are process-wide.
        let status = Command::new(std::env::current_exe().unwrap())
            .args(["--exact", "share::tests::checkpoint_child"])
            .env("RDT_TEST_CHECKPOINT_ROOT", root)
            .stdout(std::process::Stdio::null())
            .status()
            .unwrap();
        assert!(status.success());
    }
}
