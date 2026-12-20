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
    let dest = share.join("Engine");
    let stats = engine_copy(engine, &dest, true)?;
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
    copy_engine_into(src, dest, true, checkpoint, &mut stats)?;
    Ok(stats)
}

fn copy_engine_into(
    src: &Path,
    dest: &Path,
    top_level: bool,
    checkpoint: bool,
    stats: &mut CopyStats,
) -> io::Result<()> {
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
            copy_engine_into(&entry.path(), &to, false, checkpoint, stats)?;
        } else if file_type.is_file() {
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

/// Copy a file through a temporary replacement on the same volume.
pub fn copy_file(src: impl AsRef<Path>, dest: impl AsRef<Path>) -> io::Result<u64> {
    let dest = dest.as_ref();
    let dir = dest
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or(Path::new("."));
    let mut temp = tempfile::Builder::new().prefix(".rdt-copy-").tempfile_in(dir)?;
    let bytes = copy_into(src.as_ref(), temp.as_file_mut(), None)?;
    make_writable(dest)?;
    temp.persist(dest)?;
    Ok(bytes)
}

pub(crate) fn make_writable(dest: &Path) -> io::Result<()> {
    if let Ok(meta) = fs::metadata(dest) {
        let mut perms = meta.permissions();
        if perms.readonly() {
            #[allow(clippy::permissions_set_readonly_false)]
            perms.set_readonly(false);
            fs::set_permissions(dest, perms)?;
        }
    }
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
    out.sync_all()?;
    Ok(bytes)
}

pub fn copy_tree(src: &Path, dest: &Path) -> io::Result<CopyStats> {
    let mut stats = CopyStats::default();
    copy_tree_into(src, dest, false, &mut stats)?;
    Ok(stats)
}

/// Copy into a published share, recording each replaced file as a checkpoint.
fn publish_tree(src: &Path, dest: &Path) -> io::Result<CopyStats> {
    let mut stats = CopyStats::default();
    copy_tree_into(src, dest, true, &mut stats)?;
    Ok(stats)
}

fn copy_tree_into(src: &Path, dest: &Path, checkpoint: bool, stats: &mut CopyStats) -> io::Result<()> {
    fs::create_dir_all(dest)?;
    stats.dirs += 1;
    for entry in fs::read_dir(src)? {
        let entry = entry?;
        let file_type = entry.file_type()?;
        let to = dest.join(entry.file_name());
        if file_type.is_dir() {
            copy_tree_into(&entry.path(), &to, checkpoint, stats)?;
        } else if file_type.is_file() {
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
