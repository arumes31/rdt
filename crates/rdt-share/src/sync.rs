//! Incremental deployment-share replication (`rdt share sync`).
//!
//! Copies content files first, then publishes all `Control\` updates and
//! deletions in one atomic journaled transaction via [`write_control`], so a
//! branch site never exposes catalog XML referencing half-copied payloads.
//! Site-local files (`Bootstrap.ini`, `CustomSettings.ini`, `Settings.xml`)
//! are preserved once present at the destination, and what belongs to one
//! server ([`NEVER_SYNC_TOP`]) is never replicated or pruned.

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::io;
use std::path::{Component, Path, PathBuf};
use std::time::{Duration, SystemTime};

use crate::mutation::{ensure_plain, is_link, is_own, write_control, ShareLock};
use crate::passwords::{folder_from_env, Store, MARKER};
use crate::progress;
use crate::share::{copy_file, make_writable, COPY_PREFIX};

/// Top-level directories never copied from source or deleted from destination.
/// PCs write their hardware hashes into `Autopilot` of the share they deploy from, and `ISO` holds uploads for imports.
pub const NEVER_SYNC_TOP: [&str; 5] = [".rdt-state", "logs", "captures", "autopilot", "iso"];

/// Control files preserved at the destination once present (seeded if missing).
pub const DEFAULT_PRESERVE: [&str; 3] = [
    "control/bootstrap.ini",
    "control/customsettings.ini",
    "control/settings.xml",
];

/// No copy takes that long: what is older was cut off.
const CUT_OFF: Duration = Duration::from_secs(2 * 24 * 60 * 60);
const MTIME_TOLERANCE: Duration = Duration::from_secs(2);

/// Options controlling [`sync_share`].
#[derive(Debug, Default, Clone)]
pub struct SyncOptions {
    pub delete: bool,
    pub dry_run: bool,
    pub preserve: Vec<String>,
}

/// Summary of work performed (or planned, when `dry_run` is true).
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct SyncStats {
    pub copied_files: u64,
    pub copied_bytes: u64,
    pub skipped_files: u64,
    pub preserved_files: u64,
    /// Files that go, relative to the share.
    pub deleted: Vec<PathBuf>,
    pub control_updated: u64,
    pub dry_run: bool,
}

fn normalize_rel(rel: &Path) -> String {
    rel.components()
        .filter_map(|c| match c {
            Component::Normal(s) => Some(s.to_string_lossy().to_ascii_lowercase()),
            _ => None,
        })
        .collect::<Vec<_>>()
        .join("/")
}

fn normalize_preserve_entry(raw: &str) -> io::Result<String> {
    let unified = raw.replace('\\', "/");
    let trimmed = unified.trim().trim_end_matches('/');
    if trimmed.is_empty() || trimmed.starts_with('/') {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            format!("--preserve path '{raw}' must be a relative path"),
        ));
    }
    let mut parts = Vec::new();
    for seg in trimmed.split('/') {
        if seg.is_empty() || seg == "." || seg == ".." || seg.contains(':') {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                format!("--preserve path '{raw}' contains an invalid segment"),
            ));
        }
        parts.push(seg.to_ascii_lowercase());
    }
    Ok(parts.join("/"))
}

fn is_never_sync(rel: &Path) -> bool {
    rel.components().next().is_some_and(|c| {
        matches!(c, Component::Normal(name) if NEVER_SYNC_TOP.contains(&name.to_string_lossy().to_ascii_lowercase().as_str()))
    })
}

fn is_control_rel(key: &str) -> bool {
    key.starts_with("control/")
}

fn is_preserved(key: &str, custom: &[String]) -> bool {
    if DEFAULT_PRESERVE.contains(&key) {
        return true;
    }
    custom.iter().any(|p| key == p || key.starts_with(&format!("{p}/")))
}

fn is_preserved_dir(key: &str, custom: &[String]) -> bool {
    custom
        .iter()
        .any(|p| key == p || key.starts_with(&format!("{p}/")) || p.starts_with(&format!("{key}/")))
}

fn canonicalize_or_ancestor(path: &Path) -> io::Result<PathBuf> {
    let abs = if path.is_absolute() {
        path.to_path_buf()
    } else {
        std::env::current_dir()?.join(path)
    };
    let mut tail = Vec::new();
    let mut cur = abs.as_path();
    while !cur.exists() {
        let Some(name) = cur.file_name() else {
            break;
        };
        tail.push(name.to_os_string());
        match cur.parent() {
            Some(parent) if !parent.as_os_str().is_empty() => cur = parent,
            _ => break,
        }
    }
    let mut resolved = fs::canonicalize(cur)?;
    for part in tail.into_iter().rev() {
        resolved.push(part);
    }
    Ok(resolved)
}

fn collect_files(
    root: &Path,
    rel: &Path,
    out: &mut BTreeMap<String, (PathBuf, fs::Metadata)>,
    dirs: Option<&mut BTreeSet<PathBuf>>,
) -> io::Result<()> {
    let mut dirs = dirs;
    let dir = root.join(rel);
    for entry in fs::read_dir(&dir)? {
        progress::check()?;
        let entry = entry?;
        let name = entry.file_name();
        if is_own(&name.to_string_lossy()) {
            continue;
        }
        let child_rel = if rel.as_os_str().is_empty() {
            PathBuf::from(&name)
        } else {
            rel.join(&name)
        };
        if is_never_sync(&child_rel) {
            continue;
        }
        let meta = fs::symlink_metadata(entry.path())?;
        if is_link(&meta) {
            continue;
        }
        if meta.is_dir() {
            if let Some(d) = dirs.as_deref_mut() {
                d.insert(child_rel.clone());
            }
            collect_files(root, &child_rel, out, dirs.as_deref_mut())?;
        } else if meta.is_file() {
            let key = normalize_rel(&child_rel);
            if let Some((prev, _)) = out.get(&key) {
                if prev != &child_rel {
                    return Err(io::Error::new(
                        io::ErrorKind::InvalidInput,
                        format!(
                            "source files differ only in letter case: {} and {}",
                            prev.display(),
                            child_rel.display()
                        ),
                    ));
                }
            }
            out.insert(key, (child_rel, meta));
        }
    }
    Ok(())
}

/// Remove copies that a power failure or a lost connection cut off before `before`: nothing else ever finds
/// them. Uploads are folders with such a name, and stay.
fn remove_cut_off(dest: &Path, rel: &Path, before: SystemTime) {
    for entry in fs::read_dir(dest.join(rel)).into_iter().flatten().flatten() {
        let (name, path) = (entry.file_name(), entry.path());
        let child = rel.join(&name);
        let Ok(meta) = entry.metadata() else { continue };
        if progress::interrupted() || is_link(&meta) || is_never_sync(&child) {
            continue;
        }
        let name = name.to_string_lossy();
        if meta.is_dir() {
            if !is_own(&name) {
                remove_cut_off(dest, &child, before);
            }
        // A complete copy already has the time of its source.
        } else if name.starts_with(COPY_PREFIX)
            && meta
                .created()
                .or_else(|_| meta.modified())
                .is_ok_and(|time| time < before)
        {
            match make_writable(&path).and_then(|()| fs::remove_file(&path)) {
                Ok(()) => eprintln!("rdt: removed {}, which an earlier copy left unfinished", path.display()),
                Err(error) => eprintln!("rdt: warning: {} is left over: {error}", path.display()),
            }
        }
    }
}

/// The source is not locked while it is copied: it must still be what the control files were read with.
fn check_unchanged(path: &Path, planned: &fs::Metadata) -> io::Result<()> {
    let same = match fs::metadata(path) {
        Ok(now) => now.len() == planned.len() && now.modified()? == planned.modified()?,
        Err(error) if error.kind() == io::ErrorKind::NotFound => false,
        Err(error) => return Err(error),
    };
    if same {
        return Ok(());
    }
    Err(io::Error::other(format!(
        "{} changed while the share was copied. Run the sync again: it goes on where it stopped",
        path.display()
    )))
}

fn mtime_close(a: SystemTime, b: SystemTime) -> bool {
    let diff = a.duration_since(b).or_else(|_| b.duration_since(a));
    diff.is_ok_and(|d| d <= MTIME_TOLERANCE)
}

/// Replicate a deployment share from `source` to `dest`, preserving site-local
/// configuration files and never touching runtime logs, captures, or lock state.
pub fn sync_share(source: &Path, dest: &Path, opts: &SyncOptions) -> io::Result<SyncStats> {
    sync_watched(source, dest, opts, &|_| {})
}

/// `copying` hears of each content file before it is copied.
fn sync_watched(source: &Path, dest: &Path, opts: &SyncOptions, copying: &dyn Fn(&Path)) -> io::Result<SyncStats> {
    if !source.is_dir() {
        return Err(io::Error::new(
            io::ErrorKind::NotFound,
            format!("no source share at {}", source.display()),
        ));
    }
    let custom_preserve: Vec<String> = opts
        .preserve
        .iter()
        .map(|s| normalize_preserve_entry(s))
        .collect::<io::Result<_>>()?;

    let canon_src = fs::canonicalize(source)?;
    let canon_dest = if opts.dry_run {
        canonicalize_or_ancestor(dest)?
    } else {
        fs::create_dir_all(dest)?;
        fs::canonicalize(dest)?
    };
    if canon_dest == canon_src || canon_dest.starts_with(&canon_src) || canon_src.starts_with(&canon_dest) {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "source and destination shares must not be the same or nested inside each other",
        ));
    }

    let source_lock = if opts.dry_run {
        ShareLock::acquire_source_for_preview(source)?
    } else {
        ShareLock::acquire_source(source)?
    };
    let _dest_lock = if opts.dry_run {
        None
    } else {
        Some(ShareLock::acquire(dest)?)
    };
    if !opts.dry_run {
        if let Some(before) = SystemTime::now().checked_sub(CUT_OFF) {
            remove_cut_off(dest, Path::new(""), before);
        }
    }

    let mut source_files = BTreeMap::new();
    collect_files(source, Path::new(""), &mut source_files, None)?;
    // The copy has another server, which does not know the passwords of this one: it gets them in its files.
    let store = Store::open(source, &folder_from_env())?;
    let marker = MARKER.to_ascii_lowercase();
    source_files.remove(&marker);

    let mut stats = SyncStats {
        dry_run: opts.dry_run,
        ..SyncStats::default()
    };
    let mut content_copies: Vec<(PathBuf, PathBuf, &fs::Metadata)> = Vec::new();
    let mut control_changes: Vec<(PathBuf, Option<Vec<u8>>)> = Vec::new();

    for (key, (rel, meta)) in &source_files {
        progress::check()?;
        let src_path = source.join(rel);
        let dst_path = dest.join(rel);
        let dst_meta = if opts.dry_run && !dest.exists() {
            None
        } else {
            ensure_plain(dest, rel)?;
            match fs::symlink_metadata(&dst_path) {
                Ok(m) if !is_link(&m) && m.is_file() => Some(m),
                Ok(_) => {
                    return Err(io::Error::other(format!(
                        "destination {} is not a regular file",
                        dst_path.display()
                    )));
                }
                Err(e) if e.kind() == io::ErrorKind::NotFound => None,
                Err(e) => return Err(e),
            }
        };

        if is_preserved(key, &custom_preserve) && dst_meta.is_some() {
            stats.preserved_files += 1;
            continue;
        }

        if is_control_rel(key) {
            let mut src_bytes = fs::read(&src_path)?;
            if let Some(store) = &store {
                src_bytes = store.fill(&rel.to_string_lossy().replace('\\', "/"), src_bytes)?;
            }
            if dst_meta.is_some() && fs::read(&dst_path)? == src_bytes {
                stats.skipped_files += 1;
            } else {
                stats.copied_files += 1;
                stats.copied_bytes += src_bytes.len() as u64;
                stats.control_updated += 1;
                control_changes.push((dst_path, Some(src_bytes)));
            }
        } else if let Some(dm) = dst_meta {
            if dm.len() == meta.len() && mtime_close(dm.modified()?, meta.modified()?) {
                stats.skipped_files += 1;
            } else {
                stats.copied_files += 1;
                stats.copied_bytes += meta.len();
                content_copies.push((src_path, dst_path, meta));
            }
        } else {
            stats.copied_files += 1;
            stats.copied_bytes += meta.len();
            content_copies.push((src_path, dst_path, meta));
        }
    }
    // The control files are in memory. Copying can take hours, in which people at the source go on working.
    drop(source_lock);

    let mut content_deletes: Vec<PathBuf> = Vec::new();
    let mut candidate_dirs: BTreeSet<PathBuf> = BTreeSet::new();
    if opts.delete && dest.exists() {
        let mut dest_files = BTreeMap::new();
        collect_files(dest, Path::new(""), &mut dest_files, Some(&mut candidate_dirs))?;
        for (key, (rel, _)) in dest_files {
            if source_files.contains_key(&key) || key == marker || is_preserved(&key, &custom_preserve) {
                continue;
            }
            let dst_path = dest.join(&rel);
            ensure_plain(dest, &rel)?;
            stats.deleted.push(rel);
            if is_control_rel(&key) {
                stats.control_updated += 1;
                control_changes.push((dst_path, None));
            } else {
                content_deletes.push(dst_path);
            }
        }
    }

    if !opts.dry_run {
        for (src_path, dst_path, planned) in &content_copies {
            progress::check()?;
            copying(src_path);
            check_unchanged(src_path, planned)?;
            let rel = dst_path.strip_prefix(dest).map_err(io::Error::other)?;
            ensure_plain(dest, rel)?;
            if let Some(parent) = dst_path.parent() {
                fs::create_dir_all(parent)?;
            }
            copy_file(src_path, dst_path)?;
            progress::checkpoint(dst_path);
        }

        if !control_changes.is_empty() {
            let refs: Vec<(&Path, Option<&[u8]>)> = control_changes
                .iter()
                .map(|(p, data)| (p.as_path(), data.as_deref()))
                .collect();
            write_control(dest, &refs)?;
            progress::checkpoint(&dest.join("Control"));
        }

        for path in &content_deletes {
            progress::check()?;
            make_writable(path)?;
            match fs::remove_file(path) {
                Ok(()) => {}
                Err(e) if e.kind() == io::ErrorKind::NotFound => {}
                Err(e) => return Err(e),
            }
        }

        // Prune empty non-Control stale directories deepest-first.
        let mut dirs: Vec<PathBuf> = candidate_dirs
            .into_iter()
            .filter(|rel| {
                let key = normalize_rel(rel);
                !is_control_rel(&key) && !is_preserved_dir(&key, &custom_preserve)
            })
            .collect();
        dirs.sort_by_key(|p| std::cmp::Reverse(p.components().count()));
        for rel in dirs {
            let dir_path = dest.join(&rel);
            if ensure_plain(dest, &rel).is_err() {
                continue;
            }
            if fs::read_dir(&dir_path).is_ok_and(|mut it| it.next().is_none()) {
                let _ = fs::remove_dir(&dir_path);
            }
        }
    }

    Ok(stats)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn seed_source(src: &Path) {
        fs::create_dir_all(src.join("Control")).unwrap();
        fs::create_dir_all(src.join("Applications/AppA")).unwrap();
        fs::create_dir_all(src.join("Logs/Deployments")).unwrap();
        fs::create_dir_all(src.join("Captures")).unwrap();
        fs::write(
            src.join("Control/Bootstrap.ini"),
            b"[Default]\nDeployRoot=\\\\HQ\\Deploy$\n",
        )
        .unwrap();
        fs::write(src.join("Control/CustomSettings.ini"), b"[Default]\nRdtSite=HQ\n").unwrap();
        fs::write(
            src.join("Control/Settings.xml"),
            b"<Settings><Site>HQ</Site></Settings>",
        )
        .unwrap();
        fs::write(src.join("Control/Applications.xml"), b"<Applications v='1'/>").unwrap();
        fs::write(src.join("Applications/AppA/install.msi"), b"msi-payload-1").unwrap();
        fs::write(src.join("Logs/Deployments/hq.log"), b"hq log").unwrap();
        fs::write(src.join("Captures/hq.wim"), b"hq capture").unwrap();
        let pool = src.join("DriverPacks/.rdt-payloads/sha256/ab");
        fs::create_dir_all(&pool).unwrap();
        fs::write(pool.join("abcd"), b"driver").unwrap();
    }

    #[test]
    fn initial_and_incremental_sync_preserve_site_overrides_and_skip_runtime_dirs() {
        let tmp = tempfile::tempdir().unwrap();
        let src = tmp.path().join("hq");
        let dst = tmp.path().join("branch");
        seed_source(&src);

        let first = sync_share(&src, &dst, &SyncOptions::default()).unwrap();
        assert_eq!(first.copied_files, 5);
        assert_eq!(first.control_updated, 4);
        assert!(!dst.join("Logs").exists());
        assert!(!dst.join("Captures").exists());
        assert!(!dst.join("DriverPacks/.rdt-payloads").exists());
        assert_eq!(
            fs::read_to_string(dst.join("Control/CustomSettings.ini")).unwrap(),
            "[Default]\nRdtSite=HQ\n"
        );

        // Customize branch-local files and add local logs/captures.
        fs::write(
            dst.join("Control/Bootstrap.ini"),
            b"[Default]\nDeployRoot=\\\\BR\\Deploy$\n",
        )
        .unwrap();
        fs::write(dst.join("Control/CustomSettings.ini"), b"[Default]\nRdtSite=BR\n").unwrap();
        fs::write(
            dst.join("Control/Settings.xml"),
            b"<Settings><Site>BR</Site></Settings>",
        )
        .unwrap();
        fs::create_dir_all(dst.join("Logs")).unwrap();
        fs::write(dst.join("Logs/branch.log"), b"keep").unwrap();
        fs::create_dir_all(dst.join("Captures")).unwrap();
        fs::write(dst.join("Captures/branch.wim"), b"keep").unwrap();

        // Update HQ side.
        fs::write(src.join("Control/CustomSettings.ini"), b"[Default]\nRdtSite=HQ-v2\n").unwrap();
        fs::write(src.join("Control/Applications.xml"), b"<Applications v='2'/>").unwrap();

        let second = sync_share(&src, &dst, &SyncOptions::default()).unwrap();
        assert_eq!(second.preserved_files, 3);
        assert_eq!(second.copied_files, 1);
        assert_eq!(second.control_updated, 1);
        assert_eq!(second.skipped_files, 1);
        assert_eq!(
            fs::read_to_string(dst.join("Control/CustomSettings.ini")).unwrap(),
            "[Default]\nRdtSite=BR\n"
        );
        assert_eq!(
            fs::read_to_string(dst.join("Control/Applications.xml")).unwrap(),
            "<Applications v='2'/>"
        );
        assert!(dst.join("Logs/branch.log").is_file());
        assert!(dst.join("Captures/branch.wim").is_file());
    }

    #[test]
    fn preserve_prefix_and_delete_mode_and_dry_run() {
        let tmp = tempfile::tempdir().unwrap();
        let src = tmp.path().join("hq");
        let dst = tmp.path().join("branch");
        seed_source(&src);
        sync_share(&src, &dst, &SyncOptions::default()).unwrap();

        // Branch-only files: one preserved folder, one stale content file, one stale Control file.
        fs::create_dir_all(dst.join("LocalOverrides/sub")).unwrap();
        fs::write(dst.join("LocalOverrides/sub/note.txt"), b"site-only").unwrap();
        fs::create_dir_all(dst.join("Applications/OldApp")).unwrap();
        fs::write(dst.join("Applications/OldApp/old.exe"), b"old").unwrap();
        fs::write(dst.join("Control/Old.xml"), b"<Old/>").unwrap();
        fs::create_dir_all(dst.join("Logs")).unwrap();
        fs::write(dst.join("Logs/keep.log"), b"log").unwrap();

        let opts = SyncOptions {
            delete: true,
            dry_run: true,
            preserve: vec!["LocalOverrides".to_string()],
        };
        let dry = sync_share(&src, &dst, &opts).unwrap();
        assert!(dry.dry_run);
        let names: Vec<String> = dry.deleted.iter().map(|rel| normalize_rel(rel)).collect();
        assert_eq!(names, ["applications/oldapp/old.exe", "control/old.xml"]);
        assert!(dst.join("Applications/OldApp/old.exe").is_file());
        assert!(dst.join("Control/Old.xml").is_file());

        let live = sync_share(
            &src,
            &dst,
            &SyncOptions {
                delete: true,
                dry_run: false,
                preserve: vec!["LocalOverrides".to_string()],
            },
        )
        .unwrap();
        assert_eq!(live.deleted, dry.deleted);
        assert!(!dst.join("Applications/OldApp").exists());
        assert!(!dst.join("Control/Old.xml").exists());
        assert!(dst.join("LocalOverrides/sub/note.txt").is_file());
        assert!(dst.join("Logs/keep.log").is_file());
    }

    #[test]
    fn what_belongs_to_one_server_is_neither_copied_nor_deleted() {
        let tmp = tempfile::tempdir().unwrap();
        let (src, dst) = (tmp.path().join("hq"), tmp.path().join("branch"));
        seed_source(&src);
        let write = |root: &Path, name: &str| {
            let path = root.join(name);
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            fs::write(path, b"x").unwrap();
        };
        let hq = [
            "Autopilot/HQ-1.csv",
            "ISO/W11.iso",
            "Operating Systems/.rdt-import-abc123/install.wim",
            "DriverPacks/Lenovo/.rdt-pack-abc123/a.inf",
            "DriverPacks/Lenovo/.rdt-pack-previous-21CB/a.inf",
            "Boot/.rdt-wim-abc123/export.wim",
        ];
        let branch = [
            "Autopilot/BR-1.csv",
            "iso/own.iso",
            "Operating Systems/.rdt-import-def456/install.wim",
            "Applications/.rdt-copy-upload-1/0",
            "Applications/.rdt-copy-abc123",
        ];
        hq.iter().for_each(|name| write(&src, name));
        branch.iter().for_each(|name| write(&dst, name));
        let opts = SyncOptions {
            delete: true,
            ..SyncOptions::default()
        };
        let done = sync_share(&src, &dst, &opts).unwrap();
        assert_eq!(done.deleted, Vec::<PathBuf>::new());
        assert!(hq.iter().all(|name| !dst.join(name).exists()));
        assert!(branch.iter().all(|name| dst.join(name).exists()));

        // Only a copy that is old enough goes, and only the file.
        remove_cut_off(&dst, Path::new(""), SystemTime::now() + Duration::from_secs(60));
        assert!(!dst.join("Applications/.rdt-copy-abc123").exists());
        assert!(branch[..4].iter().all(|name| dst.join(name).exists()));
    }

    #[test]
    fn the_source_is_free_while_it_is_copied_and_a_change_stops_the_sync() {
        let tmp = tempfile::tempdir().unwrap();
        let (src, dst) = (tmp.path().join("hq"), tmp.path().join("branch"));
        seed_source(&src);
        let copied = std::cell::Cell::new(0);
        sync_watched(&src, &dst, &SyncOptions::default(), &|_| {
            copied.set(copied.get() + 1);
            drop(ShareLock::acquire_within(&src, Duration::ZERO).unwrap());
            assert!(ShareLock::acquire_within(&dst, Duration::ZERO).is_err());
        })
        .unwrap();
        assert_eq!(copied.get(), 1);

        fs::write(src.join("Applications/AppA/install.msi"), b"msi-payload-22").unwrap();
        fs::write(src.join("Control/Applications.xml"), b"<Applications v='2'/>").unwrap();
        let error = sync_watched(&src, &dst, &SyncOptions::default(), &|path| {
            fs::write(path, b"replaced meanwhile").unwrap();
        })
        .unwrap_err();
        assert!(error.to_string().contains("changed while"), "{error}");
        let catalog = dst.join("Control/Applications.xml");
        assert_eq!(fs::read(&catalog).unwrap(), b"<Applications v='1'/>");
        sync_share(&src, &dst, &SyncOptions::default()).unwrap();
        assert_eq!(fs::read(&catalog).unwrap(), b"<Applications v='2'/>");
        assert_eq!(
            fs::read(dst.join("Applications/AppA/install.msi")).unwrap(),
            b"replaced meanwhile"
        );
    }

    // Include empty directories and all file bytes, including internal state.
    fn snapshot(root: &Path) -> BTreeMap<PathBuf, Option<Vec<u8>>> {
        fn visit(root: &Path, dir: &Path, out: &mut BTreeMap<PathBuf, Option<Vec<u8>>>) {
            for entry in fs::read_dir(dir).unwrap() {
                let entry = entry.unwrap();
                let path = entry.path();
                let dir = entry.file_type().unwrap().is_dir();
                out.insert(
                    path.strip_prefix(root).unwrap().to_path_buf(),
                    if dir { None } else { Some(fs::read(&path).unwrap()) },
                );
                if dir {
                    visit(root, &path, out);
                }
            }
        }
        let mut out = BTreeMap::new();
        visit(root, root, &mut out);
        out
    }

    #[test]
    fn preview_preserves_both_trees_with_pending_control_transactions() {
        for name in ["ready.json", "preparing.json"] {
            let tmp = tempfile::tempdir().unwrap();
            let src = tmp.path().join("hq");
            let dst = tmp.path().join("branch");
            seed_source(&src);
            fs::create_dir(&dst).unwrap();
            fs::write(dst.join("local.txt"), b"keep locally").unwrap();
            drop(ShareLock::acquire(&src).unwrap());
            let opts = SyncOptions {
                dry_run: true,
                ..SyncOptions::default()
            };
            let clean = snapshot(&src);
            let branch = snapshot(&dst);
            sync_share(&src, &dst, &opts).unwrap();
            assert_eq!(snapshot(&src), clean);
            assert_eq!(snapshot(&dst), branch);

            let journal = src.join(".rdt-state/control");
            fs::create_dir(&journal).unwrap();
            fs::write(journal.join("0"), b"recovered catalog").unwrap();
            fs::write(
                journal.join(name),
                br#"[{"path":"Control/Applications.xml","replace":true}]"#,
            )
            .unwrap();

            let pending = snapshot(&src);
            let err = sync_share(&src, &dst, &opts).unwrap_err();
            assert!(err.to_string().contains("source control transaction requires recovery"));
            assert_eq!(snapshot(&src), pending);
            assert_eq!(snapshot(&dst), branch);

            if name == "ready.json" {
                sync_share(&src, &dst, &SyncOptions::default()).unwrap();
                for root in [&src, &dst] {
                    assert_eq!(
                        fs::read(root.join("Control/Applications.xml")).unwrap(),
                        b"recovered catalog"
                    );
                }
                assert!(!journal.exists());
            }
        }
    }

    #[test]
    fn dry_run_creates_nothing_and_rejects_self_nested_or_bad_preserve() {
        let tmp = tempfile::tempdir().unwrap();
        let src = tmp.path().join("hq");
        let dst = tmp.path().join("new-branch");
        seed_source(&src);
        let fresh = snapshot(&src);
        let opts = SyncOptions {
            dry_run: true,
            ..SyncOptions::default()
        };
        let err = sync_share(&src, &dst, &opts).unwrap_err();
        assert_eq!(err.kind(), io::ErrorKind::NotFound);
        assert!(err.to_string().contains("source lock is missing"));
        assert_eq!(snapshot(&src), fresh);
        assert!(!dst.exists());

        drop(ShareLock::acquire(&src).unwrap());
        let initialized = snapshot(&src);
        let dry = sync_share(
            &src,
            &dst,
            &SyncOptions {
                dry_run: true,
                ..SyncOptions::default()
            },
        )
        .unwrap();
        assert_eq!(dry.copied_files, 5);
        assert_eq!(snapshot(&src), initialized);
        assert!(!dst.exists());

        assert!(sync_share(&src, &src, &SyncOptions::default()).is_err());
        assert!(sync_share(&src, &src.join("nested"), &SyncOptions::default()).is_err());
        assert!(sync_share(
            &src,
            &dst,
            &SyncOptions {
                preserve: vec!["../escape".to_string()],
                ..SyncOptions::default()
            },
        )
        .is_err());
        assert!(sync_share(
            &src,
            &dst,
            &SyncOptions {
                preserve: vec!["/abs/path".to_string()],
                ..SyncOptions::default()
            },
        )
        .is_err());
    }
}
